//! 連線模式中一篇開啟的筆記（DSK-24、DSK-25、E23、E24、N1）。不依賴 UI。
//!
//! 規則與 Web 版相同：編輯只寫本機草稿；使用者按儲存才送出 `base_hash`；
//! 不符時兩份都保留，由使用者決定。連不上時什麼都不在背景自動送出。

use std::path::PathBuf;

use mokura_core::Format;
use mokura_core::draft::{Draft, Drafts};
use serde_json::json;

use crate::{Client, Error, Result, encode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    None,
    /// 草稿起點就是目前版本
    Current,
    /// 伺服器上已有較新的版本
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    Unchanged,
    Conflict {
        content: String,
        hash: String,
    },
    /// 在別處被改名或刪除
    Gone,
}

#[derive(Debug, Clone)]
pub struct RemoteNote {
    pub path: String,
    /// 編輯起點的 hash
    pub base: String,
    pub format: Format,
    /// 起點的文字
    saved: String,
    /// 草稿用的鍵，包含伺服器網址
    key: PathBuf,
}

pub fn draft_key(url: &str, path: &str) -> PathBuf {
    PathBuf::from(format!("{url}#{path}"))
}

impl RemoteNote {
    /// 回傳（狀態, 編輯器文字, 是否還原了草稿）
    pub fn open(client: &Client, drafts: &Drafts, path: &str) -> Result<(Self, String, Restored)> {
        let (content, hash) = client.read(path)?;
        let (format, text) = Format::decode(&content);
        let key = draft_key(client.url(), path);
        let mut found = drafts.find(Some(&key));
        found.retain(|draft| {
            let same = draft.text == text;
            if same {
                let _ = drafts.remove(Some(&key), &draft.base);
            }
            !same
        });
        let index = found.iter().position(|d| d.base == hash).unwrap_or(0);
        let draft = found.into_iter().nth(index);
        let restored = match &draft {
            None => Restored::None,
            Some(draft) if draft.base == hash => Restored::Current,
            Some(_) => Restored::Stale,
        };
        let (base, editing) = match draft {
            // 過時草稿沿用它的起點，儲存時伺服器自然回報衝突
            Some(draft) => (draft.base, draft.text),
            None => (hash, text.clone()),
        };
        let note = Self {
            path: path.to_owned(),
            base,
            format,
            saved: text,
            key,
        };
        Ok((note, editing, restored))
    }

    pub fn is_modified(&self, text: &str) -> bool {
        text != self.saved
    }

    /// 寫草稿；沒有變更就清掉
    pub fn persist(&self, drafts: &Drafts, text: &str) -> std::io::Result<()> {
        if self.is_modified(text) {
            drafts.write(&Draft {
                path: Some(self.key.clone()),
                base: self.base.clone(),
                text: text.to_owned(),
            })
        } else {
            drafts.remove(Some(&self.key), &self.base)
        }
    }

    pub fn discard(&self, drafts: &Drafts) -> std::io::Result<()> {
        drafts.remove(Some(&self.key), &self.base)
    }

    fn body(&self, text: &str) -> String {
        String::from_utf8(self.format.encode(text)).unwrap_or_default()
    }

    /// 使用者按下儲存
    pub fn save(&mut self, client: &Client, drafts: &Drafts, text: &str) -> Result<SaveOutcome> {
        if !self.is_modified(text) {
            return Ok(SaveOutcome::Unchanged);
        }
        let base = self.base.clone();
        self.send(client, drafts, text, &base)
    }

    /// 衝突後選「以我的版本為準」
    pub fn overwrite(
        &mut self,
        client: &Client,
        drafts: &Drafts,
        text: &str,
        server_hash: &str,
    ) -> Result<SaveOutcome> {
        self.send(client, drafts, text, server_hash)
    }

    fn send(
        &mut self,
        client: &Client,
        drafts: &Drafts,
        text: &str,
        base: &str,
    ) -> Result<SaveOutcome> {
        // 送出前先確保本機有一份
        self.persist(drafts, text)
            .map_err(|error| Error::Local(format!("草稿寫入失敗：{error}")))?;
        let body = json!({"content": self.body(text), "base_hash": base});
        match client.put(&format!("/notes/{}", encode(&self.path)), &body) {
            Ok(written) => {
                let _ = drafts.remove(Some(&self.key), &self.base);
                self.base = written["hash"].as_str().unwrap_or_default().to_owned();
                self.saved = text.to_owned();
                Ok(SaveOutcome::Saved)
            }
            Err(Error::Server {
                status: 409,
                current_content,
                current_hash,
                ..
            }) => Ok(SaveOutcome::Conflict {
                content: current_content.unwrap_or_default(),
                hash: current_hash.unwrap_or_default(),
            }),
            Err(Error::Server { status: 404, .. }) => Ok(SaveOutcome::Gone),
            Err(error) => Err(error),
        }
    }

    /// 另存衝突副本；回傳伺服器的說明（含副本路徑）
    pub fn save_copy(&self, client: &Client, drafts: &Drafts, text: &str) -> Result<String> {
        let body =
            json!({"content": self.body(text), "base_hash": self.base, "on_conflict": "copy"});
        let message = match client.put(&format!("/notes/{}", encode(&self.path)), &body) {
            Ok(_) => "沒有衝突，已直接儲存".to_owned(),
            Err(Error::Server {
                status: 409,
                message,
                ..
            }) => message,
            Err(error) => return Err(error),
        };
        let _ = self.discard(drafts);
        Ok(message)
    }

    /// 以目前內容在原路徑重新建立
    pub fn recreate(&mut self, client: &Client, drafts: &Drafts, text: &str) -> Result<()> {
        let written = client.post(
            "/notes",
            &json!({"path": self.path, "content": self.body(text)}),
        )?;
        let _ = self.discard(drafts);
        self.base = written["hash"].as_str().unwrap_or_default().to_owned();
        self.saved = text.to_owned();
        Ok(())
    }
}
