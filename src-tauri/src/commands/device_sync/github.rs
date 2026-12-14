use super::{crypto::Key, LIMIT};
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::{sync::OnceLock, time::Duration};

pub(super) const PRIVATE: &str = "cc-switch-private";
pub(super) const INBOX: &str = "cc-switch-usage-win2";
const API: &str = "https://api.github.com";
const RECEIVER: &str = "receiver-v1.pub";
// The default branch is reserved for the repository overview.
const DATA_BRANCH: &str = "main";

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Login {
    pub owner: String,
    token: String,
}

#[derive(Deserialize)]
struct Owner {
    login: String,
}
#[derive(Deserialize)]
struct Repository {
    private: bool,
    full_name: String,
}
#[derive(Deserialize)]
struct Object {
    sha: String,
    content: String,
    encoding: String,
}
#[derive(Deserialize)]
struct Receipt {
    content: Revision,
}
#[derive(Deserialize)]
struct Revision {
    sha: String,
}

fn client() -> Result<&'static Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("CC-Switch-Multi")
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(CLIENT.get_or_init(|| c))
}

impl Login {
    pub async fn connect(token: String) -> Result<Self> {
        let token = token.trim().to_owned();
        ensure!(
            token.starts_with("github_pat_") && !token.contains(char::is_whitespace),
            "请使用仅授权指定仓库的 GitHub 细粒度令牌"
        );
        let mut login = Self {
            token,
            owner: String::new(),
        };
        let user = login
            .get("user")
            .await?
            .context("请检查 GitHub 账号")?
            .json::<Owner>()
            .await?;
        ensure!(
            !user.login.is_empty()
                && user
                    .login
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "账号名称无效"
        );
        login.owner = user.login;
        Ok(login)
    }

    async fn get(&self, path: &str) -> Result<Option<reqwest::Response>> {
        let r = client()?
            .get(format!("{API}/{path}"))
            .bearer_auth(&self.token)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await
            .context("连接 GitHub 失败")?;
        match r.status() {
            StatusCode::NOT_FOUND => Ok(None),
            StatusCode::UNAUTHORIZED => bail!("GitHub 令牌无效或已过期"),
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => {
                bail!("GitHub 暂时拒绝访问，请核对令牌权限和请求额度")
            }
            status if !status.is_success() => bail!("GitHub 读取失败 HTTP {}", status.as_u16()),
            _ => Ok(Some(r)),
        }
    }

    pub async fn verify(&self, repo: &str) -> Result<()> {
        let full = format!("{}/{repo}", self.owner);
        let info = self
            .get(&format!("repos/{full}"))
            .await?
            .with_context(|| format!("找不到 {repo}，请确认该令牌已获仓库授权"))?
            .json::<Repository>()
            .await?;
        ensure!(
            info.private && info.full_name.eq_ignore_ascii_case(&full),
            "仓库不是指定私有仓库，已暂停同步"
        );
        Ok(())
    }

    pub async fn check_upload_scope(&self) -> Result<()> {
        // Refuse a broad token without requesting a single private repository file.
        ensure!(
            self.get(&format!("repos/{}/{PRIVATE}", self.owner))
                .await?
                .is_none(),
            "这个令牌也能访问个人仓库，请改用只授权 cc-switch-usage-win2 的令牌"
        );
        Ok(())
    }

    // GET /contents can transcode short binary files. Only use it for the object ID.
    pub async fn revision(&self, repo: &str, path: &str) -> Result<Option<String>> {
        let Some(response) = self
            .get(&format!(
                "repos/{}/{repo}/contents/{path}?ref={DATA_BRANCH}",
                self.owner
            ))
            .await?
        else {
            return Ok(None);
        };
        Ok(Some(response.json::<Revision>().await?.sha))
    }

    pub async fn blob(&self, repo: &str, sha: &str) -> Result<Vec<u8>> {
        ensure!(
            sha.len() == 40 && sha.bytes().all(|v| v.is_ascii_hexdigit()),
            "用量分片标识无效"
        );
        let r = self
            .get(&format!("repos/{}/{repo}/git/blobs/{sha}", self.owner))
            .await?
            .context("仓库缺少用量分片")?;
        let obj = r.json::<Object>().await?;
        ensure!(obj.sha == sha, "分片版本不匹配");
        decode(&obj)
    }
    pub async fn put(
        &self,
        repo: &str,
        path: &str,
        previous: Option<&str>,
        data: &[u8],
    ) -> Result<String> {
        ensure!(data.len() <= LIMIT, "同步分片过大");
        let mut body = serde_json::json!({
            "message": "Update encrypted snapshot on data branch",
            "content": STANDARD.encode(data),
            "branch": DATA_BRANCH
        });
        if let Some(sha) = previous {
            body["sha"] = sha.into()
        }
        let r = client()?
            .put(format!("{API}/repos/{}/{repo}/contents/{path}", self.owner))
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .context("上传 GitHub 失败")?;
        match r.status() {
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED => {
                bail!("无法写入 {repo}，请确认 Contents 读写权限")
            }
            StatusCode::CONFLICT | StatusCode::UNPROCESSABLE_ENTITY => {
                bail!("仓库同时发生更新，下一轮重新核对版本")
            }
            s if !s.is_success() => bail!("GitHub 写入失败 HTTP {}", s.as_u16()),
            _ => Ok(r.json::<Receipt>().await?.content.sha),
        }
    }
    pub async fn recipient(&self) -> Result<Key> {
        let revision = self
            .revision(INBOX, RECEIVER)
            .await?
            .context("先在个人 Windows 或 Mac 启用汇总设备")?;
        let bytes = self.blob(INBOX, &revision).await?;
        bytes.as_slice().try_into().with_context(|| {
            format!("接收公钥应为 32 字节，实际为 {} 字节", bytes.len())
        })
    }
    pub async fn provision(&self, public: Key) -> Result<()> {
        match self.revision(INBOX, RECEIVER).await? {
            Some(revision) => ensure!(
                self.blob(INBOX, &revision).await? == public,
                "已有其他配对，未替换公钥。请核对个人配对口令。"
            ),
            None => {
                self.put(INBOX, RECEIVER, None, &public).await?;
            }
        }
        Ok(())
    }
}
fn decode(obj: &Object) -> Result<Vec<u8>> {
    ensure!(
        obj.encoding == "base64" && obj.content.len() < LIMIT * 2,
        "GitHub 用量文件格式或大小不符"
    );
    let bytes = STANDARD.decode(obj.content.replace('\n', ""))?;
    ensure!(bytes.len() <= LIMIT, "用量文件过大");
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn use_raw_git_blob_even_if_contents_api_reencodes_bytes() -> Result<()> {
        let original = [0xbf; 32];
        let metadata: Revision = serde_json::from_value(serde_json::json!({
            "sha": "abc",
            "size": 32,
            "encoding": "base64",
            "content": STANDARD.encode([0xcc; 54])
        }))?;
        let blob = Object {
            sha: metadata.sha,
            encoding: "base64".into(),
            content: format!("{}\n", STANDARD.encode(original)),
        };
        assert_eq!(decode(&blob)?, original);
        Ok(())
    }
}
