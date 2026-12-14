use super::{
    crypto::{self, Key},
    data::{self, Report, Row, Screen},
    github::{Login, INBOX, PRIVATE},
    root,
};
use crate::config::atomic_write_private;
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs};

#[derive(Default)]
pub(super) struct Changes {
    pub generation: Option<u64>,
    pub memory_hash: Option<Key>,
    sent: HashMap<String, (Key, String)>,
    received: HashMap<String, String>,
}

impl Changes {
    pub fn load() -> Result<Self> {
        let path = root().join("sent.json");
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        Ok(Self {
            sent: serde_json::from_slice(&fs::read(path)?)?,
            ..Self::default()
        })
    }
    pub fn save(&self) -> Result<()> {
        atomic_write_private(&root().join("sent.json"), &serde_json::to_vec(&self.sent)?)?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Live {
    history: String,
    earlier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<String>,
    now: Report,
}

struct Parts {
    history: Vec<Row>,
    earlier: Vec<Row>,
    now: Report,
}
fn split(report: Report) -> Result<Parts> {
    let time = chrono::DateTime::from_timestamp(report.at, 0)
        .ok_or_else(|| anyhow::anyhow!("用量时间无效"))?
        + chrono::Duration::hours(8);
    let day = time.date_naive();
    let hour = time.format("%H").to_string();
    let mut parts = Parts {
        history: vec![],
        earlier: vec![],
        now: Report {
            at: report.at,
            rows: vec![],
        },
    };
    for row in report.rows {
        if row.d != day || row.h.is_empty() {
            parts.history.push(row)
        } else if row.h != hour {
            parts.earlier.push(row)
        } else {
            parts.now.rows.push(row)
        }
    }
    Ok(parts)
}

pub(super) struct Stream<'a> {
    pub client: &'a Login,
    pub device: &'static str,
    pub key: Key,
}

impl Stream<'_> {
    fn repo(&self) -> &'static str {
        if self.device == "windows2" {
            INBOX
        } else {
            PRIVATE
        }
    }
    fn file(&self, part: &str) -> String {
        format!("{}-{part}.bin", self.device)
    }
    fn encrypt(&self, name: &str, plain: &[u8]) -> Result<Vec<u8>> {
        if self.repo() == INBOX {
            crypto::wrap(self.key, plain)
        } else {
            crypto::seal(&self.key, name.as_bytes(), plain)
        }
    }
    fn decrypt(&self, name: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        if self.repo() == INBOX {
            crypto::unwrap_report(self.key, bytes)
        } else {
            crypto::open(&self.key, name.as_bytes(), bytes)
        }
    }
    async fn send(
        &self,
        cache: &mut Changes,
        part: &str,
        plain: Vec<u8>,
        fingerprint: Key,
    ) -> Result<String> {
        let name = self.file(part);
        let previous = match cache.sent.get(&name) {
            Some((hash, sha)) if *hash == fingerprint => return Ok(sha.clone()),
            Some((_, sha)) => Some(sha.clone()),
            None => self.client.revision(self.repo(), &name).await?,
        };
        let encrypted = self.encrypt(&name, &plain)?;
        let revision = match self
            .client
            .put(self.repo(), &name, previous.as_deref(), &encrypted)
            .await
        {
            Ok(sha) => sha,
            Err(e) => {
                cache.sent.remove(&name);
                return Err(e);
            }
        };
        cache.sent.insert(name, (fingerprint, revision.clone()));
        Ok(revision)
    }
    async fn part(&self, cache: &mut Changes, part: &str, rows: &[Row]) -> Result<String> {
        if rows.is_empty() {
            return Ok(String::new());
        }
        let bytes = serde_json::to_vec(rows)?;
        let hash = Sha256::digest(&bytes).into();
        self.send(cache, part, bytes, hash).await
    }

    // Publish the live file last. Its Git blob IDs pin a consistent snapshot during updates.
    pub async fn publish(
        &self,
        cache: &mut Changes,
        report: &Report,
        summary: Option<&str>,
    ) -> Result<()> {
        ensure!(
            self.repo() != INBOX || summary.is_none(),
            "仅上传设备不能传输记忆"
        );
        let copy = Report {
            at: report.at,
            rows: report.rows.clone(),
        };
        let parts = split(copy)?;
        let history = self.part(cache, "history", &parts.history).await?;
        let earlier = self.part(cache, "today", &parts.earlier).await?;
        let memory = if let Some(s) = summary.filter(|s| !s.is_empty()) {
            Some(
                self.send(
                    cache,
                    "memo",
                    s.as_bytes().to_vec(),
                    Sha256::digest(s.as_bytes()).into(),
                )
                .await?,
            )
        } else {
            None
        };
        let mut head = Live {
            history,
            earlier,
            memory,
            now: parts.now,
        };
        // The timestamp alone is never a reason to create a commit.
        head.now.at = 0;
        let hash = Sha256::digest(serde_json::to_vec(&head)?).into();
        head.now.at = report.at;
        self.send(cache, "live", serde_json::to_vec(&head)?, hash)
            .await?;
        Ok(())
    }

    async fn cached(&self, part: &str, sha: &str) -> Result<Vec<u8>> {
        let name = self.file(part);
        let path = root().join(&name);
        if let Ok(raw) = fs::read(&path) {
            if raw.len() >= 40 && &raw[..40] == sha.as_bytes() {
                if let Ok(plain) = self.decrypt(&name, &raw[40..]) {
                    return Ok(plain);
                }
            }
        }
        let bytes = self.client.blob(self.repo(), sha).await?;
        let plain = self.decrypt(&name, &bytes)?;
        atomic_write_private(&path, &[sha.as_bytes(), bytes.as_slice()].concat())?;
        Ok(plain)
    }
    pub async fn snapshot(&self, revision: &str, memory: bool) -> Result<(Report, Option<String>)> {
        let live: Live = serde_json::from_slice(&self.cached("live", revision).await?)?;
        ensure!(
            self.repo() != INBOX || live.memory.is_none(),
            "仅上传设备发来了非用量字段"
        );
        let mut rows = vec![];
        for (part, sha) in [("history", live.history), ("today", live.earlier)] {
            if !sha.is_empty() {
                let data = self.cached(part, &sha).await?;
                rows.extend(serde_json::from_slice::<Vec<Row>>(&data)?);
            }
        }
        rows.extend(live.now.rows);
        let report = Report { at: live.now.at, rows };
        report.validate()?;
        let summary = match (memory, live.memory) {
            (true, Some(sha)) => Some(String::from_utf8(self.cached("memo", &sha).await?)?),
            (true, None) => Some(String::new()),
            _ => None,
        };
        Ok((report, summary))
    }

    pub async fn receive(
        &self,
        cache: &mut Changes,
        view: &mut Screen,
        memory: bool,
    ) -> Result<bool> {
        let name = self.file("live");
        let Some(revision) = self.client.revision(self.repo(), &name).await? else {
            ensure!(
                !view.devices.iter().any(|d| d.id == self.device),
                "{} 暂时不可用，已保留上次数据",
                self.device
            );
            return Ok(false);
        };
        if cache.received.get(&name) == Some(&revision) {
            return Ok(false);
        }
        let (report, summary) = self.snapshot(&revision, memory).await?;
        view.put(self.device, report)?;
        if let Some(summary) = summary {
            data::save_memory(&summary)?;
        }
        cache.received.insert(name, revision);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn segments_are_disjoint_across_beijing_midnight() -> Result<()> {
        let rows = serde_json::from_value(serde_json::json!([
            {"d":"2024-12-31","h":"23","a":"codex","m":"x","n":1,"ok":1,"i":0,"o":0,"r":0,"w":0,"usd":0},
            {"d":"2025-01-01","h":"16","a":"codex","m":"x","n":1,"ok":1,"i":0,"o":0,"r":0,"w":0,"usd":0},
            {"d":"2025-01-01","h":"17","a":"codex","m":"x","n":1,"ok":1,"i":0,"o":0,"r":0,"w":0,"usd":0}
        ]))?;
        let p = split(Report {
            at: 1735722000,
            rows,
        })?;
        assert_eq!(
            (p.history.len(), p.earlier.len(), p.now.rows.len()),
            (1, 1, 1)
        );
        Ok(())
    }
}
