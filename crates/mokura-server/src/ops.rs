//! 共用操作層（API-02）：REST、MCP、HackMD 相容 API 都呼叫這裡，權限檢查（AUT-08）只寫一次。

use std::time::Duration;

use crate::search::{Filter, Row, modified};
use mokura_core::collections::{Collections, is_private};
use mokura_core::frontmatter::{self, AgentStamp, FrontMatter};
use mokura_core::hash::content_hash;
use mokura_core::{NotePath, markdown, tokenize};
use serde::{Deserialize, Serialize};

use crate::app::{App, lock};
use crate::error::{Code, Error, Result};
use crate::git::Revision;
use crate::state::{NewToken, Principal, Share, TokenInfo};
use crate::writer::Written;

pub const INBOX: &str = "_agent_inbox";
pub const SEARCH_LIMIT: usize = 20;
/// 讀舊版本時最多往回看幾版（每一版都要取出內容檢查權限）
const VERSION_SCAN: usize = 500;
const TAG_COUNT: usize = 20;
const TAG_CHARS: usize = 50;

#[derive(Debug, Serialize)]
pub struct Note {
    pub path: String,
    pub content: String,
    /// 修改時帶回這個值作為 `base_hash`
    pub hash: String,
    pub title: String,
    pub tags: Vec<String>,
    pub kb: Vec<String>,
    /// Unix 秒
    pub modified: i64,
    pub private: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    /// front matter 格式錯誤的說明
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Summary {
    pub path: String,
    pub title: String,
    pub hash: String,
    pub modified: i64,
    pub tags: Vec<String>,
    pub kb: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Hit {
    #[serde(flatten)]
    pub note: Summary,
    pub snippet: String,
    pub score: f64,
}

#[derive(Debug, Serialize)]
pub struct Section {
    pub level: u8,
    pub title: String,
    pub bytes: usize,
}

#[derive(Debug, Serialize)]
pub struct Collection {
    pub name: String,
    pub folders: Vec<String>,
    pub notes: usize,
}

#[derive(Debug, Serialize)]
pub struct Proposal {
    pub path: String,
    pub agent: Option<String>,
    pub reason: Option<String>,
    pub created: Option<String>,
    /// 修改提案的目標；新筆記沒有
    pub proposal_for: Option<String>,
    pub base_hash: Option<String>,
    /// 目標在提案之後已經改過或消失
    pub stale: bool,
}

#[derive(Debug, Serialize)]
pub struct Rendered {
    pub html: String,
    /// front matter 格式錯誤的說明
    pub warning: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Presence {
    /// 其他正在開啟這篇的來源（web、desktop、api:標籤）
    pub others: Vec<String>,
    /// 目前版本；已刪除時為 null
    pub hash: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListQuery {
    pub folder: Option<String>,
    pub collection: Option<String>,
    /// Unix 秒
    pub since: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposeNote {
    pub title: String,
    pub content: String,
    pub collection: Option<String>,
    pub reason: String,
    /// 目前只有 MCP 帶得進來（F31）；REST 合約不變
    #[serde(skip)]
    pub tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposeEdit {
    pub path: String,
    pub base_hash: String,
    pub content: String,
    pub reason: String,
}

pub struct Ops<'a> {
    pub app: &'a App,
    pub who: &'a Principal,
}

impl Ops<'_> {
    fn count(&self, name: &str) {
        if lock(&self.app.state).count(name).is_err() {
            tracing::warn!("使用統計寫入失敗");
        }
    }

    fn collections(&self) -> Result<Collections> {
        match Collections::load(self.app.store.vault()) {
            Ok(config) => Ok(config),
            Err(error) => {
                tracing::warn!("collections.toml 格式錯誤");
                tracing::debug!("collections.toml：{error}");
                // 限定知識庫的 token 在設定壞掉時什麼都看不到
                Ok(Collections::default())
            }
        }
    }

    fn excluded(&self) -> &[String] {
        &self.app.config.exclude_from_agents
    }

    /// 呼叫者是否看得到這篇
    fn allows(&self, path: &NotePath, matter: &FrontMatter, collections: &Collections) -> bool {
        if !self.who.sees_hidden() && is_private(path, matter, self.excluded()) {
            return false;
        }
        self.who.collections.is_empty()
            || collections
                .of(path, matter)
                .iter()
                .any(|name| self.who.collections.contains(name))
    }

    /// 讀取一篇看得到的筆記。看不到與不存在回傳相同錯誤。
    fn visible(&self, path: &str) -> Result<(NotePath, Vec<u8>, FrontMatter)> {
        let path = NotePath::parse(path)?;
        if !path.is_note() {
            return Err(Error::not_found());
        }
        let bytes = self.app.store.read(&path)?.ok_or_else(Error::not_found)?;
        let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
        if !self.allows(&path, &matter, &self.collections()?) {
            return Err(Error::not_found());
        }
        Ok((path, bytes, matter))
    }

    fn require_write(&self) -> Result<()> {
        if self.who.can_write() {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }

    /// 直接寫入的目標也不能超出這個 token 的知識庫範圍
    fn require_scope(&self, path: &NotePath, content: &[u8]) -> Result<()> {
        let matter = frontmatter::parse(&String::from_utf8_lossy(content)).0;
        if self.allows(path, &matter, &self.collections()?) {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }

    pub fn read(&self, path: &str) -> Result<Note> {
        let (path, bytes, matter) = self.visible(path)?;
        let hash = content_hash(&bytes);
        let content =
            String::from_utf8(bytes).map_err(|_| Error::invalid("檔案不是 UTF-8 編碼"))?;
        let file = path.find(self.app.store.vault())?;
        Ok(Note {
            title: matter
                .title
                .clone()
                .unwrap_or_else(|| path.stem().to_owned()),
            kb: self.collections()?.of(&path, &matter),
            private: is_private(&path, &matter, self.excluded()),
            modified: file.map_or(0, |file| modified(&file) / 1_000_000),
            path: path.as_str().to_owned(),
            tags: matter.tags,
            conflict_of: matter.conflict_of,
            warning: matter.error,
            content,
            hash,
        })
    }

    pub fn outline(&self, path: &str) -> Result<Vec<Section>> {
        let note = self.read(path)?;
        Ok(markdown::outline(&note.content)
            .into_iter()
            .map(|heading| Section {
                level: heading.level,
                title: heading.title,
                bytes: heading.range.len(),
            })
            .collect())
    }

    /// 只取某個標題的章節；`content` 換成章節內容，`hash` 仍是整篇的
    pub fn section(&self, path: &str, heading: &str) -> Result<Note> {
        let mut note = self.read(path)?;
        let headings = markdown::outline(&note.content);
        let found = markdown::section(&headings, heading)
            .ok_or_else(|| Error::new(Code::NotFound, "找不到這個標題"))?;
        note.content = note.content[found.range.clone()].to_owned();
        Ok(note)
    }

    fn query<T>(
        &self,
        folder: Option<&str>,
        collection: Option<&str>,
        since: Option<i64>,
        work: impl FnOnce(&Filter<'_>) -> Result<T>,
    ) -> Result<T> {
        let collections = self.collections()?;
        let within: Vec<(&str, &[String])> = self
            .who
            .collections
            .iter()
            .map(|name| (name.as_str(), collections.folders(name)))
            .collect();
        let filter = Filter {
            within: &within,
            include_hidden: self.who.sees_hidden(),
            excluded: self.excluded(),
            folder,
            collection: collection.map(|name| (name, collections.folders(name))),
            since: since.map(|seconds| seconds.saturating_mul(1_000_000)),
        };
        work(&filter)
    }

    pub fn list(&self, query: &ListQuery) -> Result<Vec<Summary>> {
        self.query(
            query.folder.as_deref(),
            query.collection.as_deref(),
            query.since,
            |filter| {
                Ok(lock(&self.app.index)
                    .list(filter)?
                    .into_iter()
                    .map(summary)
                    .collect())
            },
        )
    }

    pub fn search(
        &self,
        query: &str,
        collection: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<Hit>> {
        self.search_in(query, None, collection, limit)
    }

    /// 可限定資料夾的搜尋（F31）
    pub fn search_in(
        &self,
        query: &str,
        folder: Option<&str>,
        collection: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<Hit>> {
        self.count("search");
        let limit = limit.unwrap_or(10).clamp(1, SEARCH_LIMIT);
        // 多取幾筆：索引落後時，下面的磁碟複查可能濾掉一些
        let rows = self.query(folder, collection, None, |filter| {
            lock(&self.app.index).search(query, filter, limit * 3)
        })?;
        let mut hits = Vec::new();
        for row in rows {
            if hits.len() >= limit {
                break;
            }
            // 以磁碟上的現況再確認一次權限（索引可能落後幾秒）
            let Ok((_, bytes, _)) = self.visible(&row.path) else {
                continue;
            };
            let content = String::from_utf8_lossy(&bytes);
            let body = &content[frontmatter::parse(&content).1..];
            hits.push(Hit {
                snippet: tokenize::snippet(body, query),
                score: row.score,
                note: summary(row),
            });
        }
        Ok(hits)
    }

    pub fn list_collections(&self) -> Result<Vec<Collection>> {
        let notes = self.list(&ListQuery::default())?;
        let config = self.collections()?;
        let mut names: std::collections::BTreeMap<String, usize> = config
            .collections
            .keys()
            .map(|name| (name.clone(), 0))
            .collect();
        for note in &notes {
            let Ok(path) = NotePath::parse(&note.path) else {
                continue;
            };
            let matter = FrontMatter {
                kb: note.kb.clone(),
                ..FrontMatter::default()
            };
            for name in config.of(&path, &matter) {
                *names.entry(name).or_default() += 1;
            }
        }
        Ok(names
            .into_iter()
            .filter(|(name, _)| {
                self.who.collections.is_empty() || self.who.collections.contains(name)
            })
            .map(|(name, notes)| Collection {
                folders: config.folders(&name).to_vec(),
                name,
                notes,
            })
            .collect())
    }

    pub fn backlinks(&self, path: &str) -> Result<Vec<Summary>> {
        let (path, _, _) = self.visible(path)?;
        let rows = self.query(None, None, None, |filter| {
            lock(&self.app.index).backlinks(&path, filter)
        })?;
        // 同搜尋：索引可能落後，以磁碟現況再確認一次
        Ok(rows
            .into_iter()
            .filter(|row| self.visible(&row.path).is_ok())
            .map(summary)
            .collect())
    }

    /// 歷程清單。agent 只拿到時間、來源、commit，不含舊路徑（舊路徑可能在私密資料夾）。
    pub fn history(&self, path: &str, limit: Option<usize>) -> Result<Vec<Revision>> {
        let parsed = NotePath::parse(path)?;
        // 已刪除的筆記只有使用者本人查得到歷程
        let current = match self.visible(path) {
            Ok((path, _, _)) => path,
            Err(error)
                if self.require_owner().is_ok() && self.app.store.read(&parsed)?.is_none() =>
            {
                let history = self.app.store.history(&parsed, limit.unwrap_or(50))?;
                return if history.is_empty() {
                    Err(error)
                } else {
                    Ok(history)
                };
            }
            Err(error) => return Err(error),
        };
        let mut history = self
            .app
            .store
            .history(&current, limit.unwrap_or(50).clamp(1, 500))?;
        if !self.who.sees_hidden() {
            for revision in &mut history {
                revision.path = current.as_str().to_owned();
            }
        }
        Ok(history)
    }

    /// 舊版本內容與差異不給 agent：過去的版本可能曾是私密的
    fn require_owner(&self) -> Result<()> {
        if self.who.sees_hidden() && self.who.collections.is_empty() {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }

    pub fn version(&self, path: &str, rev: &str) -> Result<String> {
        self.require_owner()?;
        let bytes = self.app.store.version(&NotePath::parse(path)?, rev)?;
        String::from_utf8(bytes).map_err(|_| Error::invalid("這個版本不是 UTF-8 文字"))
    }

    pub fn diff(&self, path: &str, from: &str, to: &str) -> Result<String> {
        self.require_owner()?;
        self.app.store.diff(&NotePath::parse(path)?, from, to)
    }

    /// 不限使用者本人的舊版本讀取（F31、F22）。只認「從最新版往回連續看得到」的那一段：
    /// 遇到私密、排除資料夾、知識庫範圍外、刪除或非 UTF-8 的版本就停，更早的一律當作不存在，
    /// 因為使用者把筆記設為私密時，要藏的內容往往在更早的版本就寫進去了。
    /// 回傳與 `revs` 同序的（版本、內容）。
    fn readable(&self, path: &str, revs: &[&str]) -> Result<Vec<(Revision, String)>> {
        let (current, _, _) = self.visible(path)?;
        for rev in revs {
            crate::git::check_rev(rev)?;
        }
        let collections = self.collections()?;
        let mut found: Vec<Option<(Revision, String)>> = vec![None; revs.len()];
        for revision in self.app.store.history(&current, VERSION_SCAN)? {
            if revision.change == 'D' {
                break;
            }
            let bytes = self
                .app
                .store
                .git()
                .blob(&revision.commit, &revision.path)?;
            let (Ok(content), Ok(then)) =
                (String::from_utf8(bytes), NotePath::parse(&revision.path))
            else {
                break;
            };
            if !self.allows(&then, &frontmatter::parse(&content).0, &collections) {
                break;
            }
            for (slot, rev) in found.iter_mut().zip(revs) {
                if slot.is_none() && revision.commit.starts_with(rev) {
                    *slot = Some((revision.clone(), content.clone()));
                }
            }
            if found.iter().all(Option::is_some) {
                break;
            }
        }
        found
            .into_iter()
            .map(|slot| slot.ok_or_else(Error::not_found))
            .collect()
    }

    pub fn shared_version(&self, path: &str, rev: &str) -> Result<String> {
        let mut found = self.readable(path, &[rev])?;
        found
            .pop()
            .map(|(_, content)| content)
            .ok_or_else(Error::not_found)
    }

    /// 只回傳 `@@` 起的差異區塊：檔頭含舊路徑，不給出去
    pub fn shared_diff(&self, path: &str, from: &str, to: &str) -> Result<String> {
        let found = self.readable(path, &[from, to])?;
        let [(from, _), (to, _)] = found.as_slice() else {
            return Err(Error::not_found());
        };
        let diff = self
            .app
            .store
            .git()
            .diff((&from.commit, &from.path), (&to.commit, &to.path))?;
        Ok(diff
            .split_inclusive('\n')
            .skip_while(|line| !line.starts_with("@@"))
            .collect())
    }

    pub fn deleted(&self) -> Result<Vec<Revision>> {
        self.require_owner()?;
        self.app.store.deleted(100)
    }

    fn saved(&self, result: Result<Written>) -> Result<Written> {
        match &result {
            Ok(written) if written.commit.is_some() => {
                let source = self.who.source();
                self.count(&format!("save:{}", source.kind()));
                tracing::info!(
                    path = %content_hash(written.path.as_bytes()),
                    hash = %written.hash,
                    source = %source,
                    "已寫入"
                );
                tracing::debug!(path = %written.path, "已寫入");
            }
            Err(error) if error.code == Code::Conflict => self.count("conflict"),
            _ => {}
        }
        result
    }

    pub fn create(&self, path: &str, content: &str, dry_run: bool) -> Result<Written> {
        self.require_write()?;
        let path = NotePath::parse(path)?;
        self.require_scope(&path, content.as_bytes())?;
        self.saved(
            self.app
                .store
                .create(&path, content.as_bytes(), &self.who.source(), dry_run),
        )
    }

    /// `save_copy`：衝突時把這份內容另存成衝突副本（W4）
    pub fn update(
        &self,
        path: &str,
        base_hash: &str,
        content: &str,
        dry_run: bool,
        save_copy: bool,
    ) -> Result<Written> {
        self.require_write()?;
        let (path, _, _) = self.visible(path)?;
        self.require_scope(&path, content.as_bytes())?;
        let source = self.who.source();
        let result = self.saved(self.app.store.update(
            &path,
            base_hash,
            content.as_bytes(),
            &source,
            dry_run,
        ));
        match result {
            Err(mut error) if error.code == Code::Conflict && save_copy && !dry_run => {
                let copy = self
                    .app
                    .store
                    .conflict_copy(&path, content.as_bytes(), &source)?;
                error.message = format!("版本不符；你的內容另存為 {}", copy.path);
                Err(error)
            }
            other => other,
        }
    }

    pub fn append(
        &self,
        path: &str,
        text: &str,
        heading: Option<&str>,
        dry_run: bool,
    ) -> Result<Written> {
        self.require_write()?;
        let path = NotePath::parse(path)?;
        match self.app.store.read(&path)? {
            Some(_) => {
                self.visible(path.as_str())?;
            }
            None => self.require_scope(&path, text.as_bytes())?,
        }
        self.saved(
            self.app
                .store
                .append(&path, text, heading, &self.who.source(), dry_run),
        )
    }

    pub fn rename(
        &self,
        from: &str,
        to: &str,
        base_hash: Option<&str>,
        update_links: bool,
        dry_run: bool,
    ) -> Result<Written> {
        self.require_write()?;
        // 限定知識庫的 token 不能搬移，避免把筆記搬進或搬出範圍
        if !self.who.collections.is_empty() {
            return Err(Error::forbidden());
        }
        let from = NotePath::parse(from)?;
        let written = self.saved(self.app.store.rename_with(
            &from,
            &NotePath::parse(to)?,
            base_hash,
            update_links,
            &self.who.source(),
            dry_run,
        ))?;
        if written.commit.is_some() {
            self.app.revoke_shares(from.as_str());
        }
        Ok(written)
    }

    pub fn delete(&self, path: &str, base_hash: Option<&str>, dry_run: bool) -> Result<Written> {
        self.require_write()?;
        let path = NotePath::parse(path)?;
        if path.is_note() {
            self.visible(path.as_str())?;
        } else {
            self.require_owner()?;
        }
        let written = self.saved(self.app.store.delete(
            &path,
            base_hash,
            &self.who.source(),
            dry_run,
        ))?;
        if written.commit.is_some() {
            self.app.revoke_shares(path.as_str());
        }
        Ok(written)
    }

    pub fn restore(&self, path: &str, rev: &str, dry_run: bool) -> Result<Written> {
        self.require_write()?;
        self.require_owner()?;
        self.saved(self.app.store.restore(
            &NotePath::parse(path)?,
            rev,
            &self.who.source(),
            dry_run,
        ))
    }

    pub fn attach(&self, extension: &str, content: &[u8]) -> Result<Written> {
        self.require_write()?;
        self.saved(
            self.app
                .store
                .attach(extension, content, &self.who.source()),
        )
    }

    /// 非筆記檔（附件）
    pub fn file(&self, path: &str) -> Result<Vec<u8>> {
        self.require_owner()?;
        let path = NotePath::parse(path)?;
        self.app.store.read(&path)?.ok_or_else(Error::not_found)
    }

    /// Web 預覽（COR-06、W5）
    pub fn render(&self, path: &str, content: &str) -> Result<Rendered> {
        let path = NotePath::parse(path)?;
        if content.len() > self.app.config.limits.note_bytes {
            return Err(Error::new(Code::TooLarge, "內容太大，無法預覽"));
        }
        let notes: Vec<std::path::PathBuf> = self
            .list(&ListQuery::default())?
            .into_iter()
            .map(|note| note.path.into())
            .collect();
        let (html, warning) = mokura_core::render::to_html_with_warning(
            content,
            &mokura_core::render::Context {
                note: &path,
                notes: &notes,
                files: "/api/v1/files/",
            },
        );
        Ok(Rendered { html, warning })
    }

    /// 同一篇在別處開啟的提示（W10），附目前版本讓客戶端知道是否已被改過（F19）
    pub fn presence(&self, path: &str, client: &str, leaving: bool) -> Result<Presence> {
        if client.is_empty() || client.len() > 64 {
            return Err(Error::invalid("client 長度限 1–64"));
        }
        // 不能用開啟狀態探測看不到的筆記；限定知識庫的 token 只允許探測看得到的既有筆記（L1）
        let (path, bytes) = match self.visible(path) {
            Ok((path, bytes, _)) => (path, Some(bytes)),
            Err(error) if error.code == Code::NotFound && self.require_owner().is_ok() => {
                (NotePath::parse(path)?, None)
            }
            Err(error) => return Err(error),
        };
        let others = self.app.presence(
            path.as_str(),
            &format!("{}/{client}", self.who.id),
            &self.who.source().to_string(),
            leaving,
        );
        Ok(Presence {
            others,
            hash: bytes.map(|bytes| content_hash(&bytes)),
        })
    }

    fn limit_proposals(&self) -> Result<()> {
        if !self.who.can_propose() {
            return Err(Error::forbidden());
        }
        self.app.limiter.take(
            &format!("propose:{}", self.who.id),
            self.app.config.limits.agent_writes_per_hour,
            Duration::from_secs(3600),
        )
    }

    /// 在收件匣建立新檔；同名就換名稱，永遠不覆蓋（5.4）
    fn create_in_inbox(&self, stem: &str, content: &str) -> Result<Written> {
        let source = self.who.source();
        for attempt in 1..200 {
            let name = if attempt == 1 {
                format!("{INBOX}/{stem}.md")
            } else {
                format!("{INBOX}/{stem} {attempt}.md")
            };
            let path = NotePath::parse(&name)?;
            match self
                .app
                .store
                .create(&path, content.as_bytes(), &source, false)
            {
                Err(error) if error.code == Code::AlreadyExists => continue,
                result => return self.saved(result),
            }
        }
        Err(Error::new(Code::AlreadyExists, "收件匣裡同名檔案太多"))
    }

    pub fn propose_note(&self, proposal: &ProposeNote) -> Result<Written> {
        if !self.who.can_propose() {
            return Err(Error::forbidden());
        }
        if proposal.content.len() > self.app.config.limits.note_bytes {
            return Err(Error::new(
                Code::TooLarge,
                format!("筆記超過 {} 位元組", self.app.config.limits.note_bytes),
            ));
        }
        if proposal.title.len() > 1000 || proposal.reason.len() > 2000 {
            return Err(Error::invalid("title 或 reason 超過長度上限"));
        }
        if let Some(collection) = &proposal.collection {
            crate::state::validate_collections(std::slice::from_ref(collection))?;
            if !self.who.collections.is_empty() && !self.who.collections.contains(collection) {
                return Err(Error::forbidden());
            }
        } else if !self.who.collections.is_empty() {
            return Err(Error::new(
                Code::Forbidden,
                "限定知識庫的 token 必須在 collection 指定授權的知識庫",
            ));
        }
        let tags = validate_tags(&proposal.tags)?;
        self.limit_proposals()?;
        let created = rfc3339();
        let stamp = AgentStamp {
            agent: &self.who.label,
            created: &created,
            reason: &proposal.reason,
        };
        let title = proposal.title.trim();
        let mut extra = vec![("title", title)];
        if let Some(collection) = &proposal.collection {
            extra.push(("kb", collection.as_str()));
        }
        let mut content = frontmatter::agent_note_tagged(&stamp, &extra, &tags, &proposal.content)
            .map_err(Error::invalid)?;
        if !content.ends_with('\n') {
            content.push('\n');
        }
        self.create_in_inbox(&file_stem(title), &content)
    }

    pub fn propose_edit(&self, proposal: &ProposeEdit) -> Result<Written> {
        if !self.who.can_propose() {
            return Err(Error::forbidden());
        }
        if proposal.content.len() > self.app.config.limits.note_bytes {
            return Err(Error::new(
                Code::TooLarge,
                format!("筆記超過 {} 位元組", self.app.config.limits.note_bytes),
            ));
        }
        if proposal.reason.len() > 2000 {
            return Err(Error::invalid("reason 超過長度上限"));
        }
        self.limit_proposals()?;
        let (path, bytes, _) = self.visible(&proposal.path)?;
        if content_hash(&bytes) != proposal.base_hash {
            let mut error = Error::new(Code::Conflict, "原筆記已經改變，提案沒有建立");
            error.current_hash = Some(content_hash(&bytes));
            return Err(error);
        }
        let created = rfc3339();
        let stamp = AgentStamp {
            agent: &self.who.label,
            created: &created,
            reason: &proposal.reason,
        };
        let extra = [
            ("proposal_for", path.as_str()),
            ("base_hash", proposal.base_hash.as_str()),
        ];
        let content =
            frontmatter::agent_note(&stamp, &extra, &proposal.content).map_err(Error::invalid)?;
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d %H%M").to_string();
        let stem: String = path.stem().chars().take(60).collect();
        self.create_in_inbox(&format!("提案 {stem} {stamp}"), &content)
    }

    pub fn proposals(&self) -> Result<Vec<Proposal>> {
        self.require_owner()?;
        let inbox = self.list(&ListQuery {
            folder: Some(INBOX.to_owned()),
            ..ListQuery::default()
        })?;
        let mut out = Vec::new();
        for entry in inbox {
            let Ok((_, bytes, matter)) = self.visible(&entry.path) else {
                continue;
            };
            drop(bytes);
            let stale = match (&matter.proposal_for, &matter.base_hash) {
                (Some(target), Some(base)) => self
                    .visible(target)
                    .map_or(true, |(_, current, _)| content_hash(&current) != *base),
                _ => false,
            };
            out.push(Proposal {
                path: entry.path,
                agent: matter.agent,
                reason: matter.reason,
                created: matter.created,
                proposal_for: matter.proposal_for,
                base_hash: matter.base_hash,
                stale,
            });
        }
        Ok(out)
    }

    fn proposal(&self, path: &str) -> Result<(NotePath, String, FrontMatter)> {
        let (path, bytes, matter) = self.visible(path)?;
        if !path.is_under(INBOX) {
            return Err(Error::invalid("只能處理收件匣裡的提案"));
        }
        let content = String::from_utf8(bytes).map_err(|_| Error::invalid("提案不是 UTF-8"))?;
        Ok((path, content, matter))
    }

    /// 接受提案（W13、E14）。修改提案：原筆記沒變才套用；新筆記：移到 `to`。
    pub fn accept(&self, path: &str, to: Option<&str>) -> Result<Written> {
        self.require_write()?;
        self.require_owner()?;
        let (path, content, matter) = self.proposal(path)?;
        let hash = content_hash(content.as_bytes());
        match (&matter.proposal_for, &matter.base_hash) {
            (Some(target), Some(base)) => {
                let body = &content[frontmatter::parse(&content).1..];
                let body = body.strip_prefix('\n').unwrap_or(body);
                let written = self.update(target, base, body, false, false)?;
                self.delete(path.as_str(), Some(&hash), false)?;
                Ok(written)
            }
            _ => {
                let to = to.ok_or_else(|| Error::invalid("新筆記要指定放到哪裡（to）"))?;
                self.rename(path.as_str(), to, Some(&hash), false, false)
            }
        }
    }

    /// 拒絕只刪除提案檔，不動原筆記
    pub fn reject(&self, path: &str) -> Result<Written> {
        self.require_write()?;
        self.require_owner()?;
        let (path, content, _) = self.proposal(path)?;
        self.delete(
            path.as_str(),
            Some(&content_hash(content.as_bytes())),
            false,
        )
    }

    /// 建立唯讀分享連結（W9、SHR-01）。回傳完整路徑與資料。
    pub fn share(&self, path: &str, days: Option<u32>) -> Result<(String, Share)> {
        self.require_write()?;
        self.require_owner()?;
        let (path, _, _) = self.visible(path)?;
        let (secret, share) = lock(&self.app.state).share(path.as_str(), days)?;
        Ok((format!("/s/{secret}"), share))
    }

    pub fn shares(&self) -> Result<Vec<Share>> {
        self.require_write()?;
        self.require_owner()?;
        lock(&self.app.state).shares()
    }

    pub fn revoke_share(&self, id: &str) -> Result<()> {
        self.require_write()?;
        self.require_owner()?;
        lock(&self.app.state).revoke_share(id)
    }

    fn require_admin(&self) -> Result<()> {
        if self.who.can_manage_tokens() {
            Ok(())
        } else {
            Err(Error::forbidden())
        }
    }

    pub fn tokens(&self) -> Result<Vec<TokenInfo>> {
        self.require_admin()?;
        lock(&self.app.state).tokens()
    }

    pub fn issue_token(&self, new: &NewToken) -> Result<(String, TokenInfo)> {
        self.require_admin()?;
        if new.scope == crate::state::Scope::Admin {
            return Err(Error::new(
                Code::Forbidden,
                "admin token 只能在服務端主機發行",
            ));
        }
        lock(&self.app.state).issue(new)
    }

    pub fn revoke_token(&self, which: &str) -> Result<()> {
        self.require_admin()?;
        lock(&self.app.state).revoke(which)
    }

    pub fn status(&self) -> Result<serde_json::Value> {
        let notes = lock(&self.app.index).count()?;
        let push = lock(&self.app.push).clone();
        Ok(serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "indexed_notes": notes,
            "remote_configured": self.app.config.git.remote.is_some(),
            "unpushed_commits": self.app.store.git().unpushed()?,
            "index_pending": self.app.index_pending(),
            // 錯誤訊息可能含遠端位置，只給使用者本人
            "push": if self.who.sees_hidden() { serde_json::to_value(push).unwrap_or_default() } else { serde_json::Value::Null },
        }))
    }
}

fn summary(row: Row) -> Summary {
    Summary {
        path: row.path,
        title: row.title,
        hash: row.hash,
        modified: row.modified / 1_000_000,
        tags: row.tags,
        kb: row.kb,
        conflict_of: row.conflict_of,
    }
}

/// 標籤只接受文字、數字與 `-_/+.#`，不能以 `#` 開頭；重複的只留一個
fn validate_tags(tags: &[String]) -> Result<Vec<&str>> {
    let mut out: Vec<&str> = Vec::new();
    for tag in tags {
        let valid = !tag.is_empty()
            && !tag.starts_with('#')
            && tag.chars().count() <= TAG_CHARS
            && tag
                .chars()
                .all(|c| c.is_alphanumeric() || "-_/+.#".contains(c));
        if !valid {
            return Err(Error::invalid(format!(
                "標籤格式不對：1–{TAG_CHARS} 字，只能用文字、數字與 - _ / + . #，不含空白、逗號，不以 # 開頭"
            )));
        }
        if !out.contains(&tag.as_str()) {
            out.push(tag);
        }
    }
    if out.len() > TAG_COUNT {
        return Err(Error::invalid(format!("標籤最多 {TAG_COUNT} 個")));
    }
    Ok(out)
}

pub fn rfc3339() -> String {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

/// 把標題變成合法的檔名
pub fn file_stem(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if c.is_control() || "/\\:*?\"<>|".contains(c) {
                '-'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    let cleaned = cleaned.trim_matches([' ', '.']);
    match mokura_core::vault::validate_name(cleaned) {
        Ok(name) => name,
        Err(_) => "未命名".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_become_safe_file_names() {
        assert_eq!(file_stem("a/b: c?"), "a-b- c-");
        assert_eq!(file_stem("../.."), "-");
        assert_eq!(file_stem("   "), "未命名");
        assert_eq!(file_stem("CON"), "未命名");
        for title in ["x", "..hidden", "尾巴. ", &"長".repeat(500)] {
            let path = format!("{INBOX}/{}.md", file_stem(title));
            assert!(NotePath::parse(&path).is_ok(), "{title}");
        }
    }
}
