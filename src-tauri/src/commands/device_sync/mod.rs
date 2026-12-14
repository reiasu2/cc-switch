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
        // Immutable live blob from the old computer, retained across restarts.
        #[serde(default)]
        recovered_from: Option<String>,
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

fn export_code(role: Option<Role>) -> Result<String> {
    let Some(Role::Personal { key, .. }) = role else {
        anyhow::bail!("只有已连接的个人汇总设备可以导出恢复码")
    };
    Ok(crypto::recovery_code(&key))
}

#[tauri::command]
pub(crate) async fn copy_device_recovery_code(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("请在主窗口导出恢复码".into());
    }
    let _guard = SYNC.lock().await;
    tauri::async_runtime::spawn_blocking(|| -> Result<()> {
        let code = export_code(Role::read()?)?;
        let mut clipboard = arboard::Clipboard::new().context("无法访问系统剪贴板")?;
        let set = clipboard.set();
        #[cfg(windows)]
        let set = {
            use arboard::SetExtWindows;
            set.exclude_from_monitoring().exclude_from_history().exclude_from_cloud()
        };
        #[cfg(target_os = "macos")]
        let set = {
            use arboard::SetExtApple;
            set.exclude_from_history()
        };
        set.text(code).context("无法复制恢复码")?;
        Ok(())
    })
    .await
    .map_err(|_| "恢复码复制任务失败".to_string())?
    .map_err(|e| e.to_string())
}

fn personal_key(
    login: &Login,
    passphrase: &str,
    previous: Option<Role>,
) -> Result<(Key, Option<String>)> {
    if let Some(Role::Personal { key, login: old, recovered_from, .. }) = previous {
        if old.owner.eq_ignore_ascii_case(&login.owner) && passphrase.is_empty() {
            return Ok((key, recovered_from));
        }
    }
    if passphrase.is_empty() && pair_path().is_file() {
        let bytes = local_bytes(&fs::read(pair_path())?, false)?;
        let key = bytes.as_slice().try_into().context("已有配对数据不可读")?;
        return Ok((key, None));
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
    Ok((key, None))
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum Setup {
    Off,
    Personal {
        token: String,
        passphrase: String,
        #[serde(rename = "recoveryCode")]
        recovery_code: Option<String>,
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
    let restoring = matches!(&input, Setup::Personal { recovery_code: Some(_), .. });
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
            recovery_code,
            memory: include,
            migrate: take_over,
        } => {
            let previous = Role::read()?;
            if recovery_code.is_some() {
                ensure!(previous.is_none(), "请先停止本机同步，再导入恢复码");
                ensure!(passphrase.is_empty(), "恢复码和配对口令只能选一种");
            }
            let restored_key = recovery_code.as_deref().map(crypto::recover).transpose()?;
            let login = if token.is_empty() {
                match &previous {
                    Some(Role::Personal { login, .. }) => login.clone(),
                    _ => anyhow::bail!("请填写个人设备的细粒度令牌"),
                }
            } else {
                Login::connect(token).await?
            };
            login.verify(PRIVATE).await?;
            login.verify(INBOX).await?;
            let (key, recovered_from) = if let Some(key) = restored_key {
                // Recovery is read-only until all existing snapshots can be opened.
                ensure!(
                    login.recipient().await? == crypto::public(crypto::inbox_secret(&key)),
                    "恢复码与已有配对不匹配，请核对 GitHub 账号和恢复码"
                );
                let revision = login.revision(PRIVATE, &format!("{LOCAL}-live.bin")).await?;
                (key, revision)
            } else {
                let pair = personal_key(&login, &passphrase, previous)?;
                login.provision(crypto::public(crypto::inbox_secret(&pair.0))).await?;
                pair
            };
            let mut view = Screen::current();
            let local = Stream {
                client: &login,
                device: LOCAL,
                key,
            };
            let summary = if include { Some(memory()?.0) } else { None };
            changes.memory_hash = summary.as_ref().map(|s| Sha256::digest(s.as_bytes()).into());
            let (report, summary) = local_snapshot(&local, recovered_from.as_deref(), summary).await?;
            if restored_key.is_none() {
                local.publish(&mut changes, &report, summary.as_deref()).await?;
            }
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
                recovered_from,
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
    changes.generation = (!restoring).then_some(generation);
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

async fn local_snapshot(
    stream: &Stream<'_>,
    recovered_from: Option<&str>,
    mut summary: Option<String>,
) -> Result<(Report, Option<String>)> {
    let mut report = local_report().await?;
    if let Some(revision) = recovered_from {
        let missing_summary = summary.as_deref() == Some("");
        let (old, memo) = stream.snapshot(revision, missing_summary).await?;
        report.carry_over(old);
        if missing_summary {
            summary = memo;
        }
    }
    Ok((report, summary))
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
            recovered_from,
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
                    let local = Stream { client: &login, device: LOCAL, key };
                    let (report, summary) =
                        local_snapshot(&local, recovered_from.as_deref(), summary).await?;
                    local.publish(changes, &report, summary.as_deref()).await?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_export_requires_a_personal_key() -> Result<()> {
        let login = || serde_json::from_str::<Login>(r#"{"owner":"test","token":"not-a-token"}"#);
        assert!(export_code(None).is_err());
        assert!(export_code(Some(Role::Upload { login: login()?, recipient: [1; 32] })).is_err());
        let key = [7u8; 32];
        let old = serde_json::json!({"Personal":{"login":login()?,"key":key,"memory":true}});
        let role = serde_json::from_value::<Role>(old)?;
        assert_eq!(crypto::recover(&export_code(Some(role))?)?, [7; 32]);
        Ok(())
    }
}
