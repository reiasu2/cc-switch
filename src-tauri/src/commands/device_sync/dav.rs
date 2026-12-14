use super::{
    crypto::{self, Key},
    data::*,
    LIMIT,
};
use anyhow::{bail, ensure, Context, Result};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

const DAV: &str = "https://dav.jianguoyun.com/dav/";
const RECEIVER: &str = "CodexUsage-Win2/receiver-v1.pub";
const UPLOAD: &str = "CodexUsage-Win2/usage-v2.bin";

#[derive(Serialize, Deserialize)]
pub(super) struct Login {
    pub username: String,
    pub password: String,
}

impl Login {
    pub fn configured() -> Result<Self> {
        let c = crate::settings::get_webdav_sync_settings()
            .context("请先在 CC Switch 的数据设置中连接坚果云")?;
        ensure!(
            c.enabled
                && c.base_url.trim_end_matches('/') == DAV.trim_end_matches('/')
                && !c.username.trim().is_empty()
                && !c.password.is_empty(),
            "请先配置坚果云 WebDAV"
        );
        Ok(Self {
            username: c.username,
            password: c.password,
        })
    }
    pub fn account(&self) -> Key {
        Sha256::digest(self.username.trim().to_lowercase().as_bytes()).into()
    }
}

pub(super) struct Dav {
    client: Client,
    login: Login,
}
impl Dav {
    pub fn into_login(self) -> Login {
        self.login
    }
    pub fn new(login: Login) -> Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("CC-Switch-Multi/1")
            .build()?;
        Ok(Self { client, login })
    }
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        create: bool,
    ) -> Result<Option<Vec<u8>>> {
        let mut req = self
            .client
            .request(method.clone(), format!("{DAV}{path}"))
            .basic_auth(&self.login.username, Some(&self.login.password))
            .header("Cache-Control", "no-cache");
        if create {
            req = req.header("If-None-Match", "*")
        }
        if let Some(data) = body {
            req = req
                .header("Content-Type", "application/octet-stream")
                .body(data)
        }
        let mut resp = req.send().await.context("连接坚果云失败")?;
        match resp.status() {
            StatusCode::NOT_FOUND if method == Method::GET => return Ok(None),
            StatusCode::METHOD_NOT_ALLOWED if method.as_str() == "MKCOL" => {
                return Ok(Some(vec![]))
            }
            StatusCode::PRECONDITION_FAILED if create => return Ok(None),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                bail!("坚果云拒绝访问，请核对账号和应用密码")
            }
            StatusCode::TOO_MANY_REQUESTS => bail!("坚果云请求频繁，下次自动重试"),
            s if !s.is_success() => bail!("坚果云返回 HTTP {}", s.as_u16()),
            _ => {}
        }
        let mut b = Vec::new();
        if method == Method::GET {
            while let Some(chunk) = resp.chunk().await? {
                ensure!(b.len() + chunk.len() <= LIMIT, "云端文件过大");
                b.extend_from_slice(&chunk);
            }
        }
        Ok(Some(b))
    }
    async fn get(&self, path: &str) -> Result<Option<Vec<u8>>> {
        self.request(Method::GET, path, None, false).await
    }
    async fn put(&self, path: &str, data: Vec<u8>) -> Result<()> {
        self.request(Method::PUT, path, Some(data), false).await?;
        Ok(())
    }
    async fn ensure_collection(&self, path: &str) -> Result<()> {
        self.request(Method::from_bytes(b"MKCOL")?, path, None, false)
            .await?;
        Ok(())
    }
    // This is the only download in upload-only mode. A pinned recipient cannot be silently replaced.
    pub async fn recipient(&self) -> Result<Key> {
        let blob = self
            .get(RECEIVER)
            .await?
            .context("请先在自己的电脑启用汇总设备，再连接这台电脑")?;
        Ok(blob
            .as_slice()
            .try_into()
            .context("专用目录中的接收公钥无效")?)
    }
    pub async fn send_only(&self, pinned: Key, report: &Report) -> Result<()> {
        let data = crypto::wrap(pinned, &serde_json::to_vec(report)?)?;
        self.put(UPLOAD, data).await
    }
    pub async fn receive_only(&self, key: &Key, screen: &mut Screen) -> Result<()> {
        let sk = crypto::inbox_secret(key);
        let pk = crypto::public(sk);
        let stored = match self.get(RECEIVER).await? {
            Some(v) => v,
            None => {
                self.ensure_collection("CodexUsage-Win2").await?;
                self.request(Method::PUT, RECEIVER, Some(pk.to_vec()), true)
                    .await?;
                self.get(RECEIVER).await?.context("无法创建用量接收公钥")?
            }
        };
        ensure!(stored == pk, "专用目录属于另一组设备，未覆盖");
        if let Some(blob) = self.get(UPLOAD).await? {
            let report: Report = serde_json::from_slice(&crypto::unwrap_report(sk, &blob)?)?;
            screen.put("windows2", report)?;
        } else if screen.devices.iter().any(|d| d.id == "windows2") {
            bail!("Windows 2 文件暂不可用，显示上次数据")
        }
        Ok(())
    }
    pub async fn exchange(
        &self,
        key: &Key,
        send_memory: bool,
        local: &PrivateSnapshot,
        screen: &mut Screen,
    ) -> Result<()> {
        let id = Sha256::new()
            .chain_update(b"CodexBridge/1/folder/")
            .chain_update(key)
            .finalize();
        let hex: String = id[..10].iter().map(|v| format!("{v:02x}")).collect();
        let folder = format!("cc-switch-sync/CodexBridge-{hex}");
        let peer_path = format!("{folder}/{PEER}.bin");
        let own_path = format!("{folder}/{LOCAL}.bin");
        let blob = self.get(&peer_path).await?;
        if blob.is_none() && self.get(&own_path).await?.is_none() {
            self.ensure_collection("cc-switch-sync").await?;
            self.ensure_collection(&folder).await?;
        }
        let raw = serde_json::to_vec(local)?;
        let tag = format!("CodexBridge-v1:{LOCAL}");
        let sealed = crypto::seal(key, tag.as_bytes(), &raw)?;
        self.put(&own_path, sealed).await?;
        if let Some(blob) = blob {
            let tag = format!("CodexBridge-v1:{PEER}");
            let s: PrivateSnapshot =
                serde_json::from_slice(&crypto::open(key, tag.as_bytes(), &blob)?)?;
            ensure!(s.version == 1 && s.device == PEER, "对端数据来源不匹配");
            if send_memory
                && screen
                    .devices
                    .iter()
                    .all(|d| d.id != PEER || d.report.at <= s.at)
            {
                save_memory(&s)?;
            }
            screen.put(
                PEER,
                Report {
                    at: s.at,
                    rows: s.rows,
                },
            )?;
        } else if screen.devices.iter().any(|d| d.id == PEER) {
            bail!("对端暂不可用，显示上次数据")
        }
        Ok(())
    }
}
