mod crypto;
mod data;
mod dav;
mod migrate;
use crate::config::{atomic_write_private, get_home_dir};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use crypto::{local_bytes, Key};
use data::{collect, legacy, memory, PrivateSnapshot, Report, Screen, LOCAL};
use dav::{Dav, Login};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};
use std::{fs, num::NonZeroU32, path::PathBuf, time::Duration};
use tokio::sync::Mutex;

const LIMIT: usize = 8 * 1024 * 1024;
static SYNC: Mutex<()> = Mutex::const_new(());
static LAST: std::sync::Mutex<(i64, String)> = std::sync::Mutex::new((0, String::new()));

// This directory is outside the database and settings exported by normal CC Switch sync.
fn root() -> PathBuf {
    get_home_dir().join(".cc-switch-multi")
}
fn pair_path() -> PathBuf {
    legacy().join(if cfg!(windows) { "key.dpapi" } else { "key" })
}

#[derive(Serialize, Deserialize)]
enum Role {
    Personal {
        account: Key,
        key: Key,
        memory: bool,
    },
    Upload {
        account: Key,
        login: Option<Login>,
        recipient: Key,
    },
}
impl Role {
    fn read() -> Result<Option<Self>> {
        let path = root().join("connection.bin");
        if !path.try_exists()? {
            return Ok(None);
        }
        let raw = local_bytes(&fs::read(path)?, false)?;
        Ok(Some(serde_json::from_slice(&raw)?))
    }
    fn save(&self) -> Result<()> {
        let blob = local_bytes(&serde_json::to_vec(self)?, true)?;
        atomic_write_private(&root().join("connection.bin"), &blob)?;
        Ok(())
    }
}

pub(crate) fn allow_config_sync() -> Result<(), crate::error::AppError> {
    let role = Role::read().map_err(|e| crate::error::AppError::Message(e.to_string()))?;
    if matches!(role, Some(Role::Upload { .. })) {
        return Err(crate::error::AppError::Message(
            "当前设备仅上传用量，已暂停 WebDAV 配置同步。如需恢复，请先在用量统计页停止设备同步。"
                .into(),
        ));
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    mode: &'static str,
    paired: bool,
    configured: bool,
    memory: bool,
    reuse: bool,
    last_at: i64,
    message: String,
}
#[tauri::command]
pub(crate) fn device_sync_status() -> Result<Status, String> {
    let role = Role::read().map_err(|e| e.to_string())?;
    let (mode, mem, reuse) = match role {
        Some(Role::Personal { memory, .. }) => ("personal", memory, true),
        Some(Role::Upload { login, .. }) => ("upload", false, login.is_none()),
        None => ("off", false, false),
    };
    let (last_at, message) = LAST.lock().map_err(|e| e.to_string())?.clone();
    Ok(Status {
        mode,
        paired: pair_path().is_file(),
        configured: Login::configured().is_ok(),
        memory: mem,
        reuse,
        last_at,
        message,
    })
}

fn personal_key(login: &Login, passphrase: &str) -> Result<Key> {
    if let Some(Role::Personal { key, account, .. }) = Role::read()? {
        if account == login.account() && passphrase.is_empty() {
            return Ok(key);
        }
    }
    if passphrase.is_empty() && pair_path().is_file() {
        let previous = legacy().join("account.sha256");
        if previous.try_exists()? {
            ensure!(
                fs::read(previous)? == login.account(),
                "原配对使用了另一个坚果云账号"
            )
        }
        let bytes = local_bytes(&fs::read(pair_path())?, false)?;
        return bytes.as_slice().try_into().context("已有配对数据不可读");
    }
    ensure!(
        passphrase.chars().count() >= 12,
        "两台个人设备请填写相同的配对口令，至少 12 个字符"
    );
    let mut key = [0; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(600_000).unwrap(),
        &login.account(),
        passphrase.as_bytes(),
        &mut key,
    );
    Ok(key)
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Setup {
    Off,
    Personal {
        passphrase: String,
        memory: bool,
        migrate: bool,
    },
    Upload {
        reuse: bool,
        username: String,
        password: String,
    },
}

async fn setup(input: Setup) -> Result<()> {
    let _guard = SYNC.lock().await;
    let config = root().join("connection.bin");
    match input {
        Setup::Off => {
            if config.try_exists()? {
                fs::remove_file(config)?
            }
            return Ok(());
        }
        Setup::Upload {
            reuse,
            username,
            password,
        } => {
            let login = if reuse {
                Login::configured()?
            } else {
                ensure!(
                    !username.trim().is_empty() && !password.is_empty(),
                    "请填写坚果云账号和应用密码"
                );
                Login {
                    username: username.trim().to_owned(),
                    password,
                }
            };
            let account = login.account();
            let client = Dav::new(login)?;
            let recipient = client.recipient().await?;
            let report = local_report().await?;
            client.send_only(recipient, &report).await?;
            let login = if reuse {
                None
            } else {
                Some(client.into_login())
            };
            Role::Upload {
                account,
                login,
                recipient,
            }
            .save()?;
        }
        Setup::Personal {
            passphrase,
            memory: sync_memory,
            migrate: take_over,
        } => {
            let login = Login::configured()?;
            let account = login.account();
            let key = personal_key(&login, &passphrase)?;
            let client = Dav::new(login)?;
            let mut view = Screen::current();
            // Verify ownership of the dedicated inbox before sending anything private.
            client.receive_only(&key, &mut view).await?;
            let report = local_report().await?;
            exchange(&client, &key, sync_memory, report, &mut view).await?;
            view.save()?;
            Role::Personal {
                account,
                key,
                memory: sync_memory,
            }
            .save()?;
            if take_over && pair_path().is_file() {
                migrate::retire()?
            }
        }
    }
    Ok(())
}

fn recorded(result: Result<()>) -> Result<(), String> {
    let message = result.err().map(|e| e.to_string()).unwrap_or_default();
    *LAST.lock().map_err(|e| e.to_string())? = (Utc::now().timestamp(), message.clone());
    if !message.is_empty() {
        Err(message)
    } else {
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn configure_device_sync(input: Setup) -> Result<(), String> {
    recorded(setup(input).await)
}

async fn local_report() -> Result<Report> {
    tauri::async_runtime::spawn_blocking(collect).await?
}

async fn exchange(
    client: &Dav,
    key: &Key,
    sync_memory: bool,
    report: Report,
    view: &mut Screen,
) -> Result<()> {
    let (summary, summary_at) = if sync_memory {
        memory()?
    } else {
        (String::new(), 0)
    };
    let snapshot = PrivateSnapshot {
        version: 1,
        device: LOCAL.to_owned(),
        at: report.at,
        rows: report.rows,
        summary,
        summary_at,
    };
    let result = client.exchange(key, sync_memory, &snapshot, view).await;
    view.put(
        LOCAL,
        Report {
            at: snapshot.at,
            rows: snapshot.rows,
        },
    )?;
    result
}

async fn run_once() -> Result<bool> {
    let _guard = SYNC.lock().await;
    let Some(role) = Role::read()? else {
        return Ok(false);
    };
    let report = local_report().await?;
    match role {
        Role::Upload {
            account,
            login,
            recipient,
        } => {
            let login = match login {
                Some(l) => l,
                None => Login::configured()?,
            };
            ensure!(
                login.account() == account,
                "坚果云账号已更换，单向上传已暂停"
            );
            Dav::new(login)?.send_only(recipient, &report).await?;
        }
        Role::Personal {
            account,
            key,
            memory,
        } => {
            let login = Login::configured()?;
            ensure!(
                login.account() == account,
                "坚果云账号已更换，汇总同步已暂停"
            );
            let client = Dav::new(login)?;
            let mut view = Screen::load()?;
            let regular = exchange(&client, &key, memory, report, &mut view).await;
            if let Err(ref e) = regular {
                view.notice = e.to_string()
            }
            let third = client.receive_only(&key, &mut view).await;
            if let Err(ref e) = third {
                view.third_notice = e.to_string()
            }
            view.save()?;
            regular?;
            third?;
        }
    }
    Ok(true)
}

#[tauri::command]
pub(crate) async fn sync_device_usage() -> Result<(), String> {
    match run_once().await {
        Ok(false) => Ok(()),
        result => recorded(result.map(|_| ())),
    }
}

pub(crate) fn start() {
    tauri::async_runtime::spawn(async {
        loop {
            let _ = sync_device_usage().await;
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    });
}

#[tauri::command]
pub(crate) async fn get_device_usage() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<Option<String>> {
        if !matches!(Role::read()?, Some(Role::Personal { .. })) {
            return Ok(None);
        }
        let path = root().join("usage.json");
        if !path.try_exists()? {
            return Ok(None);
        }
        let st = path.symlink_metadata()?;
        ensure!(
            st.is_file() && st.len() <= 3 * LIMIT as u64,
            "多设备统计文件异常"
        );
        Ok(Some(fs::read_to_string(path)?))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}
