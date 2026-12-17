//! 共用操作層（API-02）：REST、MCP、HackMD 相容 API 都呼叫這裡，權限檢查（AUT-08）只寫一次。

use std::time::Duration;

use crate::search::{Filter, Row, modified};
use mokura_core::collections::{Collections, is_private};
use mokura_core::frontmatter::{self, AgentStamp, FrontMatter};
use mokura_core::hash::content_hash;
use mokura_core::memo::{DailyFile, MemoTime, daily_path, normalize_content, parse_date};
use mokura_core::pins::PinKind;
use mokura_core::{NotePath, markdown, tokenize};
use serde::{Deserialize, Serialize};

use crate::app::{App, lock};
use crate::error::{Code, Error, Result};
use crate::git::Revision;
use crate::state::{IdempotencyLookup, NewToken, Principal, Share, TokenInfo};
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

#[derive(Debug, Clone, Serialize)]
pub struct TokenQuota {
    pub used: u32,
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenStatus {
    #[serde(flatten)]
    pub info: TokenInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<TokenQuota>,
}

/// 單則短記錄（F36）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoItem {
    pub date: String,
    pub time: String,
    pub path: String,
    pub content: String,
    pub html: String,
    /// 所在每日檔的整檔 SHA-256 hash
    pub hash: String,
}

/// 短記錄分頁結果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoPage {
    pub entries: Vec<MemoItem>,
    pub has_more: bool,
    pub next_before: Option<String>,
    pub next_before_time: Option<String>,
}

/// 新增／修改短記錄的回應
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoWriteResult {
    pub entry: MemoItem,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// 刪除短記錄的回應
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoDeleteResult {
    pub path: String,
    pub hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// 單一釘選項目（W21、DL-105）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinItem {
    pub path: String,
    pub kind: PinKind,
    pub pinned_at: i64,
}

/// 新增釘選回應
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinWriteResult {
    pub pin: PinItem,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

/// 移除釘選回應
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinDeleteResult {
    pub path: String,
    pub kind: PinKind,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

fn agent_write_key(id: &str) -> String {
    format!("agent_write:{id}")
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
    fn allows(&self, path: &NotePath, matter: &FrontMatter) -> bool {
        self.who.sees_hidden() || !is_private(path, matter, self.excluded())
    }

    fn is_excluded_folder(&self, path: &NotePath) -> bool {
        let p = mokura_core::query::fold_path(path.as_str());
        self.excluded().iter().any(|folder| {
            let normalized = folder.replace('\\', "/");
            let f = mokura_core::query::fold_path(normalized.trim_matches('/'));
            if f.is_empty() {
                return !folder.is_empty();
            }
            p == f || p.strip_prefix(&f).is_some_and(|rest| rest.starts_with('/'))
        })
    }

    fn is_excluded_path(&self, path: &NotePath) -> bool {
        if self.is_excluded_folder(path) {
            return true;
        }
        let p = mokura_core::query::fold_path(path.as_str());
        self.excluded().iter().any(|folder| {
            let normalized = folder.replace('\\', "/");
            let f = mokura_core::query::fold_path(normalized.trim_matches('/'));
            !f.is_empty() && f.strip_prefix(&p).is_some_and(|rest| rest.starts_with('/'))
        })
    }

    fn dir_has_hidden(&self, dir: &std::path::Path) -> Result<bool> {
        let vault = self.app.store.vault();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(current) = stack.pop() {
            for entry in std::fs::read_dir(&current)? {
                let entry = entry?;
                let path = entry.path();
                let kind = std::fs::symlink_metadata(&path)?.file_type();
                if kind.is_symlink() {
                    return Ok(true);
                }
                if kind.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.file_name().and_then(|n| n.to_str()) == Some(".gitkeep") {
                    continue;
                }
                let relative = path
                    .strip_prefix(vault)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let Ok(note_path) = NotePath::parse(&relative) else {
                    return Ok(true);
                };
                if !note_path.is_note() {
                    return Ok(true);
                }
                let bytes = std::fs::read(&path)?;
                let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
                if is_private(&note_path, &matter, self.excluded()) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// 讀取一篇看得到的筆記。看不到與不存在回傳相同錯誤。
    fn visible(&self, path: &str) -> Result<(NotePath, Vec<u8>, FrontMatter)> {
        let path = NotePath::parse(path)?;
        if !path.is_note() {
            return Err(Error::not_found());
        }
        if !self.who.sees_hidden() && self.is_excluded_path(&path) {
            return Err(Error::not_found());
        }
        let bytes = self.app.store.read(&path)?.ok_or_else(Error::not_found)?;
        let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
        if !self.allows(&path, &matter) {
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

    fn require_delete(&self) -> Result<()> {
        if self.who.scope != crate::state::Scope::Write {
            return Err(Error::forbidden());
        }
        Ok(())
    }

    /// 短記錄寫入權限（DL-099）：僅 Web 會話與非 agent 的可寫 key
    fn require_memo_write(&self) -> Result<()> {
        if !self.who.can_write() || self.who.kind == crate::state::Kind::Agent {
            return Err(Error::forbidden());
        }
        Ok(())
    }

    fn limit_folder_write(&self) -> Result<()> {
        self.app.limiter.take(
            &format!("folder_write:{}", self.who.id),
            self.app.config.limits.agent_writes_per_hour,
            Duration::from_secs(3600),
        )
    }

    /// 遞迴掃描資料夾；回傳（對目前呼叫者是否可見, 是否列入清單）。
    /// 清單只收裡面有筆記或明確建立（`.gitkeep`）的目錄：刪除、搬移後留下的
    /// 空資料夾與只放附件的資料夾不列出
    fn scan_folders(
        &self,
        dir: &std::path::Path,
        prefix: &str,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<(bool, bool)> {
        if depth > 32 {
            return Ok((false, false));
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok((false, false));
            }
            Err(error) => return Err(error.into()),
        };
        let mut has_visible_note = false;
        let mut has_private_note = false;
        let mut has_visible_child = false;
        let mut has_hidden_child = false;
        let mut has_gitkeep = false;
        let mut has_listed_child = false;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let kind = meta.file_type();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_file() && name == ".gitkeep" {
                has_gitkeep = true;
                continue;
            }
            if name.starts_with('.') {
                continue;
            }
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let Ok(note_path) = NotePath::parse(&rel) else {
                continue;
            };
            if kind.is_dir() {
                if !self.who.sees_hidden() && self.is_excluded_folder(&note_path) {
                    has_hidden_child = true;
                    continue;
                }
                let (child_visible, child_listed) =
                    self.scan_folders(&path, &rel, depth + 1, out)?;
                has_listed_child |= child_listed;
                if child_visible {
                    has_visible_child = true;
                } else {
                    has_hidden_child = true;
                }
            } else if kind.is_file() && note_path.is_note() {
                if self.who.sees_hidden() {
                    has_visible_note = true;
                } else if let Ok(bytes) = std::fs::read(&path) {
                    let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
                    if is_private(&note_path, &matter, self.excluded()) {
                        has_private_note = true;
                    } else {
                        has_visible_note = true;
                    }
                }
            }
        }
        if prefix.is_empty() {
            return Ok((true, true));
        }
        let visible = self.who.sees_hidden()
            || has_visible_note
            || has_visible_child
            || (!has_private_note && (has_gitkeep || !has_hidden_child));
        let listed = visible && (has_gitkeep || has_visible_note || has_listed_child);
        if listed {
            out.push(prefix.to_owned());
        }
        Ok((visible, listed))
    }

    pub fn list_folders(&self) -> Result<Vec<String>> {
        let mut folders = Vec::new();
        self.scan_folders(self.app.store.vault(), "", 0, &mut folders)?;
        folders.sort();
        Ok(folders)
    }

    pub fn create_folder(&self, path: &str) -> Result<Written> {
        self.require_memo_write()?;
        let path = NotePath::parse(path)?;
        if !self.who.sees_hidden() {
            if self.is_excluded_folder(&path) {
                return Err(Error::not_found());
            }
            let vault = self.app.store.vault();
            let mut prefix = String::new();
            for (depth, part) in path.as_str().split('/').enumerate() {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(part);
                let sub = NotePath::parse(&prefix)?;
                if let Some(existing) = sub.find(vault)? {
                    if existing.is_dir() {
                        let (visible, _) =
                            self.scan_folders(&existing, sub.as_str(), depth + 1, &mut Vec::new())?;
                        if !visible {
                            return Err(Error::not_found());
                        }
                    } else if existing.is_file() && sub.is_note() {
                        let bytes = std::fs::read(&existing)?;
                        let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
                        if !self.allows(&sub, &matter) {
                            return Err(Error::not_found());
                        }
                    }
                }
            }
        }
        // 每小時寫入上限只計 key；Web 登入者不受限
        if !self.who.session {
            self.limit_folder_write()?;
        }
        self.saved(self.app.store.create_folder(&path, &self.who.source()))
    }

    fn limit_agent_write(&self, dry_run: bool) -> Result<()> {
        if dry_run || self.who.kind != crate::state::Kind::Agent {
            return Ok(());
        }
        self.app.limiter.take(
            &agent_write_key(&self.who.id),
            self.app.config.limits.agent_writes_per_hour,
            Duration::from_secs(3600),
        )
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
        let found = markdown::section(&headings, heading).ok_or_else(|| {
            const MAX_LISTED: usize = 30;
            let hint = if headings.is_empty() {
                "這篇筆記沒有任何標題，請不帶 section 直接讀取。".to_owned()
            } else {
                let shown: Vec<&str> = headings
                    .iter()
                    .take(MAX_LISTED)
                    .map(|h| h.title.as_str())
                    .collect();
                let mut text = format!("可用標題：{}", shown.join("、"));
                if headings.len() > MAX_LISTED {
                    text.push_str(&format!("……等共 {} 個", headings.len()));
                }
                text
            };
            Error::new(Code::NotFound, "找不到這個標題").with_hint(hint)
        })?;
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
        let filter = Filter {
            within: &[],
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

    /// 舊版本內容與差異不給 API／MCP key：過去的版本可能曾是私密的
    fn require_owner(&self) -> Result<()> {
        if self.who.sees_hidden() {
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
    /// 遇到私密、排除資料夾、刪除或非 UTF-8 的版本就停，更早的一律當作不存在，
    /// 因為使用者把筆記設為私密時，要藏的內容往往在更早的版本就寫進去了。
    /// 回傳與 `revs` 同序的（版本、內容）。
    fn readable(&self, path: &str, revs: &[&str]) -> Result<Vec<(Revision, String)>> {
        let (current, _, _) = self.visible(path)?;
        for rev in revs {
            crate::git::check_rev(rev)?;
        }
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
            if !self.allows(&then, &frontmatter::parse(&content).0) {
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
                    token = %self.who.label,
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
        if !path.is_note() {
            return Err(Error::new(Code::InvalidName, "筆記必須以 .md 結尾"));
        }
        if !self.who.sees_hidden() && self.is_excluded_path(&path) {
            return Err(Error::not_found());
        }
        let limit = self.app.config.limits.note_bytes;
        let stamped;
        let body = if self.who.kind == crate::state::Kind::Agent {
            if content.len() > limit {
                return Err(Error::new(
                    Code::TooLarge,
                    format!("筆記超過 {limit} 位元組"),
                ));
            }
            stamped = frontmatter::ensure_agent_fields(content, &self.who.label, &rfc3339());
            stamped.as_str()
        } else {
            content
        };
        if body.len() > limit {
            return Err(Error::new(
                Code::TooLarge,
                format!("筆記超過 {limit} 位元組"),
            ));
        }
        self.limit_agent_write(dry_run)?;
        self.saved(
            self.app
                .store
                .create(&path, body.as_bytes(), &self.who.source(), dry_run),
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
        let limit = self.app.config.limits.note_bytes;
        if content.len() > limit {
            return Err(Error::new(
                Code::TooLarge,
                format!("筆記超過 {limit} 位元組"),
            ));
        }
        // agent 整篇更新時沿用舊筆記的來源欄位（DL-117）
        let kept;
        let mut body = content;
        if self.who.kind == crate::state::Kind::Agent
            && let Some(old) = self.app.store.read(&path)?
            && content_hash(&old) == base_hash
            && let Ok(old) = std::str::from_utf8(&old)
        {
            kept = frontmatter::keep_agent_fields(old, content);
            body = kept.as_str();
            if body.len() > limit {
                return Err(Error::new(
                    Code::TooLarge,
                    format!("筆記超過 {limit} 位元組"),
                ));
            }
        }
        self.limit_agent_write(dry_run)?;
        let source = self.who.source();
        let result =
            self.saved(
                self.app
                    .store
                    .update(&path, base_hash, body.as_bytes(), &source, dry_run),
            );
        match result {
            Err(mut error) if error.code == Code::Conflict && save_copy && !dry_run => {
                // 副本是 agent 新增的檔案，要帶來源欄位（寫入安全規則 4）
                let stamped;
                let mut copied = content;
                if self.who.kind == crate::state::Kind::Agent {
                    stamped =
                        frontmatter::ensure_agent_fields(content, &self.who.label, &rfc3339());
                    copied = stamped.as_str();
                }
                let copy = self
                    .app
                    .store
                    .conflict_copy(&path, copied.as_bytes(), &source)?;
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
        if !path.is_note() {
            return Err(Error::new(Code::InvalidName, "筆記必須以 .md 結尾"));
        }
        if !self.who.sees_hidden() && self.is_excluded_path(&path) {
            return Err(Error::not_found());
        }
        if text.is_empty() {
            return Err(Error::invalid("沒有要追加的內容"));
        }
        match self.app.store.read(&path)? {
            Some(_) => {
                self.visible(path.as_str())?;
            }
            None if heading.is_some() => return Err(Error::not_found()),
            None if self.who.kind == crate::state::Kind::Agent => {
                let content = format!("{}\n", text.trim_end_matches(['\r', '\n']));
                match self.create(path.as_str(), &content, dry_run) {
                    Err(error) if error.code == Code::AlreadyExists => {
                        self.visible(path.as_str())?;
                    }
                    other => return other,
                }
            }
            None => {}
        }
        self.limit_agent_write(dry_run)?;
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
        let from = NotePath::parse(from)?;
        let to = NotePath::parse(to)?;
        if !self.who.sees_hidden() {
            if self.is_excluded_path(&from) || self.is_excluded_path(&to) {
                return Err(Error::not_found());
            }
            let Some(old) = from.find(self.app.store.vault())? else {
                return Err(Error::not_found());
            };
            if old.is_dir() {
                if self.dir_has_hidden(&old)? {
                    return Err(Error::not_found());
                }
            } else if from.is_note() {
                self.visible(from.as_str())?;
            } else {
                return Err(Error::not_found());
            }
        }
        let written = self.saved(if self.who.sees_hidden() {
            self.app.store.rename_with(
                &from,
                &to,
                base_hash,
                update_links,
                &self.who.source(),
                dry_run,
            )
        } else {
            self.app.store.rename_visible_with(
                &from,
                &to,
                base_hash,
                update_links,
                self.excluded(),
                &self.who.source(),
                dry_run,
            )
        })?;
        if written.commit.is_some() {
            self.app.revoke_shares(from.as_str());
        }
        Ok(written)
    }

    pub fn delete(&self, path: &str, base_hash: Option<&str>, dry_run: bool) -> Result<Written> {
        self.require_delete()?;
        let path = NotePath::parse(path)?;
        if !self.who.sees_hidden() && self.is_excluded_path(&path) {
            return Err(Error::not_found());
        }
        if path.is_note() {
            self.visible(path.as_str())?;
        } else {
            self.require_owner()?;
        }
        // agent 刪除要帶 base_hash（DL-097），並計入寫入頻率上限
        if self.who.kind == crate::state::Kind::Agent {
            if base_hash.is_none() {
                return Err(Error::invalid("agent 刪除筆記必須帶 base_hash"));
            }
            self.limit_agent_write(dry_run)?;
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
        self.limit_agent_write(false)?;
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
        let notes = self.visible_note_paths()?;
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

    fn visible_note_paths(&self) -> Result<Vec<std::path::PathBuf>> {
        Ok(self
            .list(&ListQuery::default())?
            .into_iter()
            .map(|note| note.path.into())
            .collect())
    }

    fn render_memo_html(
        &self,
        path: &NotePath,
        content: &str,
        notes: &[std::path::PathBuf],
    ) -> String {
        mokura_core::render::body_to_html(
            content,
            &mokura_core::render::Context {
                note: path,
                notes,
                files: "/api/v1/files/",
            },
        )
    }

    fn scan_daily_files(
        &self,
        before: Option<&str>,
        include_before_date: bool,
    ) -> Result<Vec<(String, NotePath)>> {
        let memos_root = self.app.store.vault().join("journal");
        let Ok(years) = std::fs::read_dir(&memos_root) else {
            return Ok(Vec::new());
        };
        let mut files = Vec::new();
        for year_entry in years {
            let Ok(year_entry) = year_entry else {
                continue;
            };
            let Ok(ft) = year_entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let year_name = year_entry.file_name().to_string_lossy().into_owned();
            if year_name.len() != 4 || !year_name.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(days) = std::fs::read_dir(year_entry.path()) else {
                continue;
            };
            for day_entry in days {
                let Ok(day_entry) = day_entry else {
                    continue;
                };
                let Ok(ft) = day_entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() || !ft.is_file() {
                    continue;
                }
                let file_name = day_entry.file_name().to_string_lossy().into_owned();
                let Some(date_str) = file_name.strip_suffix(".md") else {
                    continue;
                };
                let Ok((year, _, _)) = parse_date(date_str) else {
                    continue;
                };
                if format!("{year:04}") != year_name {
                    continue;
                }
                if let Some(bound) = before {
                    if include_before_date {
                        if date_str > bound {
                            continue;
                        }
                    } else if date_str >= bound {
                        continue;
                    }
                }
                let Ok(note_path) = NotePath::parse(&format!("journal/{year_name}/{file_name}"))
                else {
                    continue;
                };
                files.push((date_str.to_owned(), note_path));
            }
        }
        files.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(files)
    }

    /// 依日期、時間倒序取得短記錄分頁（F36）
    pub fn list_memos(
        &self,
        before: Option<&str>,
        before_time: Option<&str>,
        limit: Option<usize>,
    ) -> Result<MemoPage> {
        if let Some(date) = before {
            parse_date(date)?;
        }
        let parsed_before_time = match before_time {
            Some(raw) => {
                if before.is_none() {
                    return Err(Error::invalid("before_time 必須搭配 before 一起使用"));
                }
                Some(MemoTime::parse(raw)?)
            }
            None => None,
        };
        let limit = limit.unwrap_or(20).clamp(1, 100);
        let daily_files = self.scan_daily_files(before, parsed_before_time.is_some())?;
        let notes = self.visible_note_paths()?;

        let mut collected: Vec<MemoItem> = Vec::with_capacity(limit);
        let mut has_more = false;

        'outer: for (date_str, note_path) in daily_files {
            if !self.who.sees_hidden() && self.is_excluded_path(&note_path) {
                continue;
            }
            let Some(bytes) = self.app.store.read(&note_path)? else {
                continue;
            };
            let Ok(text) = std::str::from_utf8(&bytes) else {
                continue;
            };
            let matter = frontmatter::parse(text).0;
            if !self.allows(&note_path, &matter) {
                continue;
            }
            let file_hash = content_hash(&bytes);
            let daily = DailyFile::parse(text);
            let mut blocks: Vec<_> = daily.blocks().iter().collect();
            blocks.reverse();
            blocks.sort_by_key(|b| std::cmp::Reverse(b.time().sort_key()));

            for block in blocks {
                if let (Some(bound_date), Some(bound_time)) = (before, parsed_before_time)
                    && date_str == bound_date
                    && block.time().sort_key() >= bound_time.sort_key()
                {
                    continue;
                }
                if collected.len() >= limit {
                    has_more = true;
                    break 'outer;
                }
                let content = block.content();
                let html = self.render_memo_html(&note_path, &content, &notes);
                collected.push(MemoItem {
                    date: date_str.clone(),
                    time: block.time().to_string(),
                    path: note_path.as_str().to_owned(),
                    content,
                    html,
                    hash: file_hash.clone(),
                });
            }
        }

        let (next_before, next_before_time) = if has_more {
            collected.last().map_or((None, None), |last| {
                (Some(last.date.clone()), Some(last.time.clone()))
            })
        } else {
            (None, None)
        };

        Ok(MemoPage {
            entries: collected,
            has_more,
            next_before,
            next_before_time,
        })
    }

    /// 新增短記錄（F34、F36、DL-099），要求冪等鍵並防當機重送重複
    pub fn create_memo(
        &self,
        idempotency_key: &str,
        date: &str,
        time: &str,
        content: &str,
    ) -> Result<(u16, serde_json::Value)> {
        self.require_memo_write()?;
        if idempotency_key.is_empty()
            || idempotency_key.len() > 256
            || idempotency_key.chars().any(char::is_control)
        {
            return Err(Error::invalid(
                "Idempotency-Key 不可空白、超過 256 位元組或含控制字元",
            ));
        }
        let path = daily_path(date)?;
        let req_time = MemoTime::parse(time)?;
        if content.len() > mokura_core::memo::MAX_MEMO_BYTES {
            return Err(Error::new(
                Code::TooLarge,
                format!(
                    "短記錄超過 {} 位元組上限",
                    mokura_core::memo::MAX_MEMO_BYTES
                ),
            ));
        }
        mokura_core::memo::validate_content(content)?;

        if !self.who.sees_hidden() {
            if self.is_excluded_path(&path) {
                return Err(Error::not_found());
            }
            if let Some(bytes) = self.app.store.read(&path)? {
                let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
                if !self.allows(&path, &matter) {
                    return Err(Error::not_found());
                }
            }
        }

        let request_hash =
            content_hash(format!("POST /api/v1/journal\0{date}\0{time}\0{content}").as_bytes());
        let key_lock = self.app.memo_key_lock(idempotency_key);
        let _key_guard = lock(&key_lock);

        let existing = lock(&self.app.state).lookup_idempotency(idempotency_key, &request_hash)?;
        match existing {
            IdempotencyLookup::Mismatch => {
                return Err(Error::new(
                    Code::Unprocessable,
                    "Idempotency-Key 已用於不同的請求內容",
                ));
            }
            IdempotencyLookup::Completed {
                status,
                path: stored_path,
                time: assigned_time,
                hash,
                commit,
            } => {
                let stored_note_path = NotePath::parse(&stored_path)?;
                let block_content = normalize_content(content);
                let value = self.memo_write_value(
                    &stored_note_path,
                    date,
                    assigned_time,
                    block_content,
                    hash,
                    commit,
                )?;
                return Ok((status, value));
            }
            IdempotencyLookup::Pending {
                target_path,
                assigned_time,
            } => {
                // 若先前於寫檔後、紀錄結果前當機，檢查指定區塊是否已存在於檔案中
                if target_path == path.as_str()
                    && let Ok(assigned) = MemoTime::parse(&assigned_time)
                    && let Some(bytes) = self.app.store.read(&path)?
                    && let Ok(text) = std::str::from_utf8(&bytes)
                {
                    let daily = DailyFile::parse(text);
                    if let Ok(block) = daily.block(assigned)
                        && normalize_content(&block.content()) == normalize_content(content)
                    {
                        let file_hash = content_hash(&bytes);
                        lock(&self.app.state).complete_idempotency(
                            idempotency_key,
                            &request_hash,
                            201,
                            &file_hash,
                            None,
                        )?;
                        let value = self.memo_write_value(
                            &path,
                            date,
                            assigned.to_string(),
                            block.content(),
                            file_hash,
                            None,
                        )?;
                        return Ok((201, value));
                    }
                }
            }
            IdempotencyLookup::New => {}
        }

        let (written, assigned_time, block_content) = self.app.store.append_memo(
            &path,
            req_time,
            content,
            &self.who.source(),
            self.who.sees_hidden(),
            |assigned| {
                lock(&self.app.state).record_pending_idempotency(
                    idempotency_key,
                    &request_hash,
                    path.as_str(),
                    &assigned.to_string(),
                )
            },
        )?;
        let written = self.saved(Ok(written))?;
        lock(&self.app.state).complete_idempotency(
            idempotency_key,
            &request_hash,
            201,
            &written.hash,
            written.commit.as_deref(),
        )?;
        let written_path = NotePath::parse(&written.path)?;
        let value = self.memo_write_value(
            &written_path,
            date,
            assigned_time.to_string(),
            block_content,
            written.hash,
            written.commit,
        )?;
        Ok((201, value))
    }

    fn memo_write_value(
        &self,
        note_path: &NotePath,
        date: &str,
        time: String,
        content: String,
        hash: String,
        commit: Option<String>,
    ) -> Result<serde_json::Value> {
        let notes = self.visible_note_paths()?;
        let html = self.render_memo_html(note_path, &content, &notes);
        let result = MemoWriteResult {
            entry: MemoItem {
                date: date.to_owned(),
                time,
                path: note_path.as_str().to_owned(),
                content,
                html,
                hash,
            },
            commit,
        };
        serde_json::to_value(&result).map_err(Error::internal)
    }

    /// 修改單則短記錄（必須帶整檔 `base_hash`）
    pub fn update_memo(
        &self,
        date: &str,
        time: &str,
        base_hash: &str,
        content: &str,
    ) -> Result<MemoWriteResult> {
        self.require_memo_write()?;
        let path = daily_path(date)?;
        let memo_time = MemoTime::parse(time)?;
        self.visible(path.as_str())?;
        let (written, block_content) =
            self.app
                .store
                .update_memo(&path, memo_time, base_hash, content, &self.who.source())?;
        let written = self.saved(Ok(written))?;
        let notes = self.visible_note_paths()?;
        let html = self.render_memo_html(&path, &block_content, &notes);
        Ok(MemoWriteResult {
            entry: MemoItem {
                date: date.to_owned(),
                time: memo_time.to_string(),
                path: written.path,
                content: block_content,
                html,
                hash: written.hash,
            },
            commit: written.commit,
        })
    }

    /// 刪除單則短記錄（必須帶整檔 `base_hash`，刪到無區塊時保留檔案）
    pub fn delete_memo(
        &self,
        date: &str,
        time: &str,
        base_hash: Option<&str>,
    ) -> Result<MemoDeleteResult> {
        self.require_memo_write()?;
        let base_hash = base_hash
            .filter(|h| !h.is_empty())
            .ok_or_else(|| Error::invalid("刪除短記錄必須帶 base_hash"))?;
        let path = daily_path(date)?;
        let memo_time = MemoTime::parse(time)?;
        self.visible(path.as_str())?;
        let written = self.saved(self.app.store.delete_memo(
            &path,
            memo_time,
            base_hash,
            &self.who.source(),
        ))?;
        Ok(MemoDeleteResult {
            path: written.path,
            hash: written.hash,
            commit: written.commit,
        })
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
        let key = if self.who.kind == crate::state::Kind::Agent {
            agent_write_key(&self.who.id)
        } else {
            format!("propose:{}", self.who.id)
        };
        self.app.limiter.take(
            &key,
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

    pub fn tokens(&self) -> Result<Vec<TokenStatus>> {
        self.require_admin()?;
        let limit = self.app.config.limits.agent_writes_per_hour;
        let window = Duration::from_secs(3600);
        let tokens = lock(&self.app.state).tokens()?;
        Ok(tokens
            .into_iter()
            .map(|info| {
                let quota = (info.kind == crate::state::Kind::Agent).then(|| TokenQuota {
                    used: self.app.limiter.used(&agent_write_key(&info.id), window),
                    limit,
                });
                TokenStatus { info, quota }
            })
            .collect())
    }

    pub fn issue_token(&self, new: &NewToken) -> Result<(String, TokenInfo)> {
        self.require_admin()?;
        // device 類能看私密筆記（DL-093），只能由桌面版登入或服務端主機的指令取得，
        // 不能從設定頁或 API 發給腳本，否則等於繞過「私密筆記對所有 key 不可見」
        if new.kind == crate::state::Kind::Device {
            return Err(Error::invalid(
                "device token 只能由桌面版登入取得，或在服務端主機用 mokura-server token 發行",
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
            // 後端種類與唯讀設定值（不含密碼）只給登入會話與裝置 token，不給 API／MCP key
            "database": if self.who.sees_hidden() {
                serde_json::Value::String(self.app.database_backend().as_str().to_owned())
            } else {
                serde_json::Value::Null
            },
            "database_config": if self.who.sees_hidden() {
                if let Some(db_cfg) = &self.app.config.database {
                    db_cfg.public_view(&self.app.config.data_dir)
                } else {
                    let backend = self.app.database_backend();
                    serde_json::json!({
                        "backend": backend.as_str(),
                        "host": serde_json::Value::Null,
                        "port": serde_json::Value::Null,
                        "database": serde_json::Value::Null,
                        "user": serde_json::Value::Null,
                        "tls": serde_json::Value::Null,
                        "ca_file": serde_json::Value::Null,
                        "schema_prefix": serde_json::Value::Null,
                        "data_dir": (backend == crate::db::Backend::Sqlite)
                            .then(|| self.app.config.data_dir.display().to_string()),
                        "password_source": if backend == crate::db::Backend::Sqlite { "不使用" } else { "未設定" },
                    })
                }
            } else {
                serde_json::Value::Null
            },
        }))
    }

    fn record_pin_commit(&self, path: &str, commit: &Option<String>) {
        if commit.is_some() {
            let source = self.who.source();
            self.count(&format!("save:{}", source.kind()));
            tracing::info!(
                path = %content_hash(path.as_bytes()),
                source = %source,
                token = %self.who.label,
                "已更新釘選"
            );
        }
    }

    /// 列出存在且目前呼叫者看得到的釘選，依釘選時間排列（W21、DL-105）
    pub fn list_pins(&self) -> Result<Vec<PinItem>> {
        let file = self.app.store.read_pins()?;
        let ordered = file.ordered();
        if ordered.is_empty() {
            return Ok(Vec::new());
        }
        let has_folders = ordered.iter().any(|entry| entry.kind == PinKind::Folder);
        let folders_by_fold: std::collections::HashMap<String, String> = if has_folders {
            self.list_folders()?
                .into_iter()
                .map(|folder| (mokura_core::query::fold_path(&folder), folder))
                .collect()
        } else {
            std::collections::HashMap::new()
        };

        let mut out = Vec::new();
        for entry in ordered {
            match entry.kind {
                PinKind::Note => {
                    if let Ok((visible_path, _, _)) = self.visible(&entry.path) {
                        out.push(PinItem {
                            path: visible_path.as_str().to_owned(),
                            kind: PinKind::Note,
                            pinned_at: entry.pinned_at,
                        });
                    }
                }
                PinKind::Folder => {
                    if let Some(canonical) =
                        folders_by_fold.get(&mokura_core::query::fold_path(&entry.path))
                    {
                        out.push(PinItem {
                            path: canonical.clone(),
                            kind: PinKind::Folder,
                            pinned_at: entry.pinned_at,
                        });
                    }
                }
            }
        }
        Ok(out)
    }

    /// 新增釘選（重複為冪等；僅 Web 會話與非 agent 可寫 key）
    pub fn add_pin(&self, path: &str, kind: PinKind) -> Result<(u16, PinWriteResult)> {
        self.require_memo_write()?;
        let parsed = NotePath::parse(path)?;
        let canonical = match kind {
            PinKind::Note => {
                if !parsed.is_note() {
                    return Err(Error::new(Code::InvalidName, "筆記必須以 .md 結尾"));
                }
                let (visible_path, _, _) = self.visible(parsed.as_str())?;
                visible_path
            }
            PinKind::Folder => {
                let target = mokura_core::query::fold_path(parsed.as_str());
                let found = self
                    .list_folders()?
                    .into_iter()
                    .find(|folder| mokura_core::query::fold_path(folder) == target)
                    .ok_or_else(Error::not_found)?;
                NotePath::parse(&found)?
            }
        };
        let now = jiff::Timestamp::now().as_second();
        let (entry, changed, commit) =
            self.app
                .store
                .add_pin(&canonical, kind, now, &self.who.source())?;
        self.record_pin_commit(&entry.path, &commit);
        let status = if changed { 201 } else { 200 };
        Ok((
            status,
            PinWriteResult {
                pin: PinItem {
                    path: entry.path,
                    kind: entry.kind,
                    pinned_at: entry.pinned_at,
                },
                changed,
                commit,
            },
        ))
    }

    /// 取消釘選（僅 Web 會話與非 agent 可寫 key；私密與排除項目對 key 視為不存在）
    pub fn remove_pin(&self, path: &str, kind: PinKind) -> Result<PinDeleteResult> {
        self.require_memo_write()?;
        let parsed = NotePath::parse(path)?;
        if kind == PinKind::Note && !parsed.is_note() {
            return Err(Error::new(Code::InvalidName, "筆記必須以 .md 結尾"));
        }
        if !self.who.sees_hidden() {
            if self.is_excluded_path(&parsed) {
                return Err(Error::not_found());
            }
            match kind {
                PinKind::Note => {
                    if let Some(bytes) = self.app.store.read(&parsed)? {
                        let matter = frontmatter::parse(&String::from_utf8_lossy(&bytes)).0;
                        if !self.allows(&parsed, &matter) {
                            return Err(Error::not_found());
                        }
                    }
                }
                PinKind::Folder => {
                    if let Some(existing) = parsed.find(self.app.store.vault())?
                        && existing.is_dir()
                    {
                        let (visible, _) =
                            self.scan_folders(&existing, parsed.as_str(), 0, &mut Vec::new())?;
                        if !visible {
                            return Err(Error::not_found());
                        }
                    }
                }
            }
        }
        let commit = self
            .app
            .store
            .remove_pin(&parsed, kind, &self.who.source())?;
        self.record_pin_commit(parsed.as_str(), &commit);
        Ok(PinDeleteResult {
            path: parsed.as_str().to_owned(),
            kind,
            changed: true,
            commit,
        })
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

/// 主檔名的位元組上限（DL-118）：留空間給副檔名、序號與衝突副本後綴
const STEM_BYTES: usize = 200;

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
        .collect();
    let cleaned = mokura_core::vault::truncate_name(&cleaned, STEM_BYTES);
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
        // DL-118：146 位元組不截；超過 200 位元組切在字元邊界，不拆開附加符號
        let long = format!("2026-12-17 {}", "記".repeat(45));
        assert_eq!(long.len(), 146);
        assert_eq!(file_stem(&long), long);
        assert_eq!(file_stem(&"長".repeat(500)), "長".repeat(66));
        let marked = format!("{}q\u{301}", "a".repeat(198));
        assert_eq!(file_stem(&marked), "a".repeat(198));
        for title in ["x", "..hidden", "尾巴. ", &"長".repeat(500)] {
            let path = format!("{INBOX}/{}.md", file_stem(title));
            assert!(NotePath::parse(&path).is_ok(), "{title}");
        }
    }
}
