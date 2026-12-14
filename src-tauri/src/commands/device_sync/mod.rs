mod crypto;
mod data;
mod github;
mod migrate;
mod segments;
use crate::config::{atomic_write_private, get_home_dir};
use anyhow::{ensure, Context, Result};
use chrono::Utc;
use crypto::{local_bytes, Key};
use data::{collect, legacy, memory, Report, Screen, LOCAL, PEER};
use github::{Login, INBOX, PRIVATE};
use ring::pbkdf2;
use segments::{Changes, Stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    num::NonZeroU32,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::sync::Mutex;

const LIMIT: usize = 8 * 1024 * 1024;
static GENERATION: AtomicU64 = AtomicU64::new(0);
static SYNC: Mutex<Option<Changes>> = Mutex::const_new(None);
static LAST: std::sync::Mutex<(i64, String)> = std::sync::Mutex::new((0, String::new()));

pub(crate) fn usage_changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}
fn root() -> PathBuf {
    get_home_dir().join(".cc-switch-multi")
}
fn pair_path() -> PathBuf {
    legacy().join(if cfg!(windows) { "key.dpapi" } else { "key" })
}
fn credentials() -> PathBuf {
    root().join("github.bin")
}
pub(crate) fn enabled() -> bool {
    credentials().is_file()
}

#[derive(Serialize, Deserialize)]
enum Role {
    Personal {
        login: Login,
        key: Key,
        memory: bool,
    },
    Upload {
        login: Login,
        recipient: Key,
    },
}
impl Role {
    fn read() -> Result<Option<Self>> {
        let path = credentials();
        if !path.try_exists()? {
            return Ok(None);
        }
        Ok(Some(serde_json::from_slice(&local_bytes(
            &fs::read(path)?,
            false,
        )?)?))
    }
    fn save(&self) -> Result<()> {
        atomic_write_private(
            &credentials(),
            &local_bytes(&serde_json::to_vec(self)?, true)?,
        )?;
        Ok(())
    }
}

pub(crate) fn allow_config_sync() -> Result<(), crate::error::AppError> {
    if matches!(
        Role::read().map_err(|e| crate::error::AppError::Message(e.to_string()))?,
        Some(Role::Upload { .. })
    ) {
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
    memory: bool,
    last_at: i64,
    message: String,
}
#[tauri::command]
pub(crate) fn device_sync_status() -> Result<Status, String> {
    let (mode, mem) = match Role::read().map_err(|e| e.to_string())? {
        Some(Role::Personal { memory, .. }) => ("personal", memory),
        Some(Role::Upload { .. }) => ("upload", false),
        None => ("off", false),
    };
    let (last_at, message) = LAST.lock().map_err(|e| e.to_string())?.clone();
    Ok(Status {
        mode,
        paired: pair_path().is_file(),
        memory: mem,
        last_at,
        message,
    })
}

fn personal_key(login: &Login, passphrase: &str) -> Result<Key> {
    if let Some(Role::Personal {
        key, login: old, ..
    }) = Role::read()?
    {
        if old.owner == login.owner && passphrase.is_empty() {
            return Ok(key);
        }
    }
    if passphrase.is_empty() && pair_path().is_file() {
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
        format!("cc-switch-multi/{}", login.owner.to_ascii_lowercase()).as_bytes(),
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
        token: String,
        passphrase: String,
        memory: bool,
        migrate: bool,
    },
    Upload {
        token: String,
    },
}

async fn setup(input: Setup) -> Result<()> {
    let mut guard = SYNC.lock().await;
    let mut changes = Changes::default();
    let generation = GENERATION.load(Ordering::Relaxed);
    let role = match input {
        Setup::Off => {
            if credentials().try_exists()? {
                fs::remove_file(credentials())?
            }
            *guard = None;
            return Ok(());
        }
        Setup::Upload { token } => {
            let login = Login::connect(token).await?;
            login.check_upload_scope().await?;
            login.verify(INBOX).await?;
            let recipient = login.recipient().await?;
            let report = local_report().await?;
            Stream {
                client: &login,
                device: "windows2",
                key: recipient,
            }
            .publish(&mut changes, &report, None)
            .await?;
            Role::Upload { login, recipient }
        }
        Setup::Personal {
            token,
            passphrase,
            memory: include,
            migrate: take_over,
        } => {
            let login = if token.is_empty() {
                match Role::read()? {
                    Some(Role::Personal { login, .. }) => login,
                    _ => anyhow::bail!("请填写个人设备的细粒度令牌"),
                }
            } else {
                Login::connect(token).await?
            };
            login.verify(PRIVATE).await?;
            login.verify(INBOX).await?;
            let key = personal_key(&login, &passphrase)?;
            login
                .provision(crypto::public(crypto::inbox_secret(&key)))
                .await?;
            let mut view = Screen::current();
            let report = local_report().await?;
            let summary = if include { Some(memory()?.0) } else { None };
            Stream {
                client: &login,
                device: LOCAL,
                key,
            }
            .publish(&mut changes, &report, summary.as_deref())
            .await?;
            changes.memory_hash = summary.map(|s| Sha256::digest(s.as_bytes()).into());
            view.put(LOCAL, report)?;
            Stream {
                client: &login,
                device: PEER,
                key,
            }
            .receive(&mut changes, &mut view, include)
            .await?;
            Stream {
                client: &login,
                device: "windows2",
                key: crypto::inbox_secret(&key),
            }
            .receive(&mut changes, &mut view, false)
            .await?;
            view.save()?;
            let role = Role::Personal {
                login,
                key,
                memory: include,
            };
            role.save()?;
            if take_over && pair_path().is_file() {
                migrate::retire()?
            }
            role
        }
    };
    if matches!(role, Role::Upload { .. }) {
        role.save()?
    }
    changes.generation = Some(generation);
    changes.save()?;
    *guard = Some(changes);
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

async fn cycle(force: bool) -> Result<bool> {
    let mut guard = SYNC.lock().await;
    let Some(role) = Role::read()? else {
        return Ok(false);
    };
    if guard.is_none() {
        *guard = Some(Changes::load()?);
    }
    let changes = guard.as_mut().unwrap();
    let generation = GENERATION.load(Ordering::Relaxed);
    let dirty = force || changes.generation != Some(generation);
    match role {
        Role::Upload { login, recipient } => {
            if dirty {
                login.verify(INBOX).await?;
                let report = local_report().await?;
                Stream {
                    client: &login,
                    device: "windows2",
                    key: recipient,
                }
                .publish(changes, &report, None)
                .await?;
                changes.save()?;
                changes.generation = Some(generation);
            }
            Ok(false)
        }
        Role::Personal {
            login,
            key,
            memory: include,
        } => {
            let summary = if include { Some(memory()?.0) } else { None };
            let hash = summary
                .as_ref()
                .map(|s| Sha256::digest(s.as_bytes()).into());
            let mut view = Screen::load()?;
            let old_notice = std::mem::take(&mut view.notice);
            let old_third_notice = std::mem::take(&mut view.third_notice);
            let mut changed = dirty || hash != changes.memory_hash;
            let personal = Stream {
                client: &login,
                device: PEER,
                key,
            };
            let inbox = Stream {
                client: &login,
                device: "windows2",
                key: crypto::inbox_secret(&key),
            };
            let own = async {
                login.verify(PRIVATE).await?;
                if changed {
                    let report = local_report().await?;
                    Stream {
                        client: &login,
                        device: LOCAL,
                        key,
                    }
                    .publish(changes, &report, summary.as_deref())
                    .await?;
                    changes.save()?;
                    view.put(LOCAL, report)?;
                    changes.generation = Some(generation);
                    changes.memory_hash = hash;
                }
                personal.receive(changes, &mut view, include).await
            }
            .await;
            let third = async {
                login.verify(INBOX).await?;
                inbox.receive(changes, &mut view, false).await
            }
            .await;
            if let Err(ref e) = own {
                view.notice = e.to_string()
            }
            if let Err(ref e) = third {
                view.third_notice = e.to_string()
            }
            changed |= matches!(own, Ok(true)) || matches!(third, Ok(true));
            changed |= view.notice != old_notice || view.third_notice != old_third_notice;
            if changed {
                if let Err(e) = view.save() {
                    *guard = None;
                    return Err(e);
                }
            }
            own?;
            third?;
            Ok(changed)
        }
    }
}

#[tauri::command]
pub(crate) async fn sync_device_usage() -> Result<(), String> {
    recorded(cycle(true).await.map(|_| ()))
}

pub(crate) async fn tick(app: &tauri::AppHandle) {
    use tauri::Emitter;
    let result = cycle(false).await;
    let refresh = !matches!(result, Ok(false));
    let _ = recorded(result.map(|_| ()));
    if refresh {
        let _ = app.emit("multi-usage-updated", ());
    }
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
