//! 單一寫入器（F16、WRT-01..06、08..10、12、15、API-11）。
//!
//! 所有來源的寫入都經過 [`Store`]，並由同一把鎖序列化（DL-031）。每次寫入的順序固定：
//! 先把磁碟上尚未進歷程的外部修改 commit 起來，比對 `base_hash`，原子寫入，commit。
//! 因此任何被覆蓋的內容都一定在歷程裡（N1）。

use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use mokura_core::hash::content_hash;
use mokura_core::memo::{DailyFile, MAX_MEMO_BYTES, MemoTime, validate_content};
use mokura_core::pins::{PINS_FILE, PinEntry, PinKind, PinsFile};
use mokura_core::vault::VaultError;
use mokura_core::{NotePath, frontmatter, markdown, replace_if, rewrite, write_atomic};
use serde::Serialize;

use crate::error::{Code, Error, Result};
use crate::git::{Git, Revision};

pub const ATTACHMENTS: &str = "attachments";
pub const ATTACHMENT_TYPES: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "pdf"];

/// 寫入來源，記在 commit 的 `Mokura-Source` trailer
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Web,
    Desktop,
    /// token 標籤
    Api(String),
    /// agent 名稱
    Mcp(String),
    External,
    Recovery,
    Import,
}

impl std::fmt::Display for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Web => f.write_str("web"),
            Self::Desktop => f.write_str("desktop"),
            Self::Api(label) => write!(f, "api:{}", clean(label)),
            Self::Mcp(agent) => write!(f, "mcp:{}", clean(agent)),
            Self::External => f.write_str("external"),
            Self::Recovery => f.write_str("recovery"),
            Self::Import => f.write_str("import"),
        }
    }
}

impl Source {
    /// 統計與日誌用的分類，不含標籤
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Desktop => "desktop",
            Self::Api(_) => "api",
            Self::Mcp(_) => "mcp",
            Self::External => "external",
            Self::Recovery => "recovery",
            Self::Import => "import",
        }
    }
}

/// 標籤不得帶換行或其他會破壞 trailer、檔名的字元
fn clean(label: &str) -> String {
    label
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(40)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Written {
    pub path: String,
    /// 寫入後的內容 hash；刪除時是被刪內容的 hash
    pub hash: String,
    /// 沒有變更或 `dry_run` 時沒有 commit
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub changed: bool,
    pub dry_run: bool,
    /// 改名時一併改寫了連結的筆記（`dry_run` 時是會被改寫的）
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub note_bytes: usize,
    pub attachment_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            note_bytes: 1024 * 1024,
            attachment_bytes: 10 * 1024 * 1024,
        }
    }
}

/// 寫入完成事件（WRT-13）：變動的檔案相對路徑；檔案不存在代表移除
type Observer = Box<dyn Fn(&[String]) + Send + Sync>;

fn valid_attachment_magic(extension: &str, bytes: &[u8]) -> bool {
    match extension {
        "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "bmp" => bytes.starts_with(b"BM"),
        "pdf" => bytes.starts_with(b"%PDF-"),
        "svg" => valid_svg(bytes),
        _ => false,
    }
}

fn valid_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    for _ in 0..32 {
        if let Some(after) = rest.strip_prefix("<?")
            && let Some(end) = after.find("?>")
        {
            rest = after[end + 2..].trim_start();
        } else if let Some(after) = rest.strip_prefix("<!--")
            && let Some(end) = after.find("-->")
        {
            rest = after[end + 3..].trim_start();
        } else if rest
            .as_bytes()
            .get(..9)
            .is_some_and(|head| head.eq_ignore_ascii_case(b"<!doctype"))
            && let Some(end) = rest.find('>')
        {
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    let starts_svg = rest
        .as_bytes()
        .get(..4)
        .is_some_and(|head| head.eq_ignore_ascii_case(b"<svg"))
        && rest
            .as_bytes()
            .get(4)
            .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'));
    if !starts_svg {
        return false;
    }
    let lower = rest.to_ascii_lowercase();
    if lower.contains("<script")
        || lower.contains("<foreignobject")
        || lower.contains("javascript:")
        || lower.contains("data:text/html")
    {
        return false;
    }
    !has_svg_event_handler(lower.as_bytes())
}

fn has_svg_event_handler(bytes: &[u8]) -> bool {
    let mut in_tag = false;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'<' => in_tag = true,
            b'>' => in_tag = false,
            b'"' | b'\'' if in_tag => quote = Some(b),
            _ => {}
        }
        if in_tag
            && i > 0
            && bytes[i] == b'o'
            && bytes.get(i + 1) == Some(&b'n')
            && (bytes[i - 1].is_ascii_whitespace() || bytes[i - 1] == b'/')
        {
            let mut j = i + 2;
            while bytes.get(j).is_some_and(u8::is_ascii_lowercase) {
                j += 1;
            }
            if j > i + 2 {
                while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'=') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

pub struct Store {
    vault: PathBuf,
    git: Git,
    limits: Limits,
    lock: Mutex<()>,
    /// 上次 commit 失敗，索引需要先還原
    index_dirty: AtomicBool,
    observer: Observer,
    /// 測試用：在檔案寫好、尚未 commit 的那一刻插入外部修改
    #[cfg(test)]
    before_commit: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Store {
    /// 開啟筆記庫並做啟動復原（WRT-10）：上次來不及 commit 的內容以 `recovery` 補記；
    /// 第一次啟動時既有的檔案以 `import` 記錄。
    pub fn open(
        vault: &Path,
        git_dir: &Path,
        limits: Limits,
        observer: impl Fn(&[String]) + Send + Sync + 'static,
    ) -> Result<Self> {
        fs::create_dir_all(vault)?;
        let vault = std::path::absolute(vault)?;
        let git = Git::open(std::path::absolute(git_dir)?, vault.clone())?;
        if vanished(&vault, &git) {
            return Err(Error::invalid(
                "筆記庫是空的，但歷程裡有筆記。若是還原或搬移，先執行 mokura-server restore-vault；\
                 若磁碟或掛載點沒有掛上，請先處理。",
            ));
        }
        let first = git.head().is_none();
        git.reset_index()?;
        remove_temp_files(&vault, 0);
        let store = Self {
            vault,
            git,
            limits,
            lock: Mutex::new(()),
            index_dirty: AtomicBool::new(false),
            observer: Box::new(observer),
            #[cfg(test)]
            before_commit: Mutex::new(None),
        };
        let source = if first {
            Source::Import
        } else {
            Source::Recovery
        };
        let recovered = store.reconcile(&source)?;
        if !recovered.is_empty() {
            tracing::warn!(files = recovered.len(), source = %source, "啟動時補記未進歷程的檔案");
        }
        Ok(store)
    }

    pub fn vault(&self) -> &Path {
        &self.vault
    }

    pub fn git(&self) -> &Git {
        &self.git
    }

    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// 等進行中的寫入完成（SRV-10）
    pub fn drain(&self) {
        drop(self.lock());
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|poisoned| {
            self.index_dirty.store(true, Ordering::SeqCst);
            poisoned.into_inner()
        })
    }

    pub fn read(&self, path: &NotePath) -> Result<Option<Vec<u8>>> {
        let Some(file) = path.find(&self.vault)? else {
            return Ok(None);
        };
        if !file.is_file() {
            return Ok(None);
        }
        match fs::read(file) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn require(&self, path: &NotePath) -> Result<(PathBuf, Vec<u8>)> {
        let file = path.find(&self.vault)?.ok_or_else(Error::not_found)?;
        if !file.is_file() {
            return Err(Error::not_found());
        }
        let bytes = fs::read(&file)?;
        Ok((file, bytes))
    }

    fn relative(&self, file: &Path) -> String {
        file.strip_prefix(&self.vault)
            .unwrap_or(file)
            .to_string_lossy()
            .replace('\\', "/")
    }

    fn check_note(&self, path: &NotePath, content: &[u8]) -> Result<()> {
        if !path.is_note() {
            return Err(Error::new(Code::InvalidName, "筆記必須以 .md 結尾"));
        }
        if content.len() > self.limits.note_bytes {
            return Err(Error::new(
                Code::TooLarge,
                format!("筆記超過 {} 位元組", self.limits.note_bytes),
            ));
        }
        if std::str::from_utf8(content).is_err() {
            return Err(Error::invalid("內容必須是 UTF-8"));
        }
        Ok(())
    }

    fn commit(
        &self,
        removed: &[String],
        changed: &[String],
        written: &[(&str, &[u8])],
        verb: &str,
        subject: &str,
        source: &Source,
    ) -> Result<Option<String>> {
        if self.index_dirty.swap(false, Ordering::SeqCst) {
            self.git.reset_index()?;
        }
        let message = format!("{verb} {subject}\n\nMokura-Source: {source}\n");
        #[cfg(test)]
        if let Some(hook) = self
            .before_commit
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            hook();
        }
        self.git
            .commit(
                removed,
                changed,
                written,
                &message,
                &format!("Mokura ({source})"),
            )
            .inspect_err(|_| self.index_dirty.store(true, Ordering::SeqCst))
    }

    /// 覆蓋、移動或刪除之前，先把外部修改記進歷程
    fn capture(&self, relative: &str) -> Result<()> {
        let pending = self.git.pending(Some(relative))?;
        if !pending.is_empty() {
            self.commit(&[], &pending, &[], "external", relative, &Source::External)?;
            (self.observer)(&pending);
        }
        Ok(())
    }

    /// 把工作目錄中所有未進歷程的變更記下來（F19、WRT-10、WRT-11）
    pub fn reconcile(&self, source: &Source) -> Result<Vec<String>> {
        let _guard = self.lock();
        let pending = self.git.pending(None)?;
        // 整個筆記庫忽然空掉多半是掛載點不見了，不能記成「全部刪除」再推送出去。
        // 要在列出變更**之後**才判斷：先判斷的話，兩者之間消失的檔案仍會被記成刪除。
        if vanished(&self.vault, &self.git) {
            return Err(Error::invalid("筆記庫是空的，暫不記錄刪除"));
        }
        if pending.is_empty() {
            return Ok(Vec::new());
        }
        let subject = match pending.as_slice() {
            [one] => one.clone(),
            many => format!("{} files", many.len()),
        };
        self.commit(&[], &pending, &[], &source.to_string(), &subject, source)?;
        (self.observer)(&pending);
        Ok(pending)
    }

    fn written(path: &str, content: &[u8], commit: Option<String>, dry_run: bool) -> Written {
        Written {
            path: path.to_owned(),
            hash: content_hash(content),
            changed: true,
            commit,
            dry_run,
            links: Vec::new(),
        }
    }

    /// `expected` 是目標此刻應有的內容（`None` 表示不該存在）。改名取代前一刻再比對一次，
    /// 外部工具在這之間改過就回傳 `Ok(None)`、什麼都不寫。
    fn put(
        &self,
        file: &Path,
        expected: Option<&[u8]>,
        content: &[u8],
        verb: &str,
        source: &Source,
    ) -> Result<Option<(String, Option<String>)>> {
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent)?;
        }
        let written = replace_if(file, content, || match fs::read(file) {
            Ok(current) => Ok(expected == Some(current.as_slice())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(expected.is_none()),
            Err(error) => Err(error),
        })?;
        if !written {
            return Ok(None);
        }
        let relative = self.relative(file);
        let changed = [relative.clone()];
        let commit = self.commit(
            &[],
            &[],
            &[(relative.as_str(), content)],
            verb,
            &relative,
            source,
        )?;
        (self.observer)(&changed);
        Ok(Some((relative, commit)))
    }

    pub fn create(
        &self,
        path: &NotePath,
        content: &[u8],
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        let _guard = self.lock();
        self.create_locked(path, content, source, dry_run)
    }

    fn create_locked(
        &self,
        path: &NotePath,
        content: &[u8],
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        self.check_note(path, content)?;
        let file = path.new_target(&self.vault, None)?;
        if dry_run {
            return Ok(Self::written(path.as_str(), content, None, true));
        }
        // 檔案可能剛被外部刪掉但還沒記錄
        self.capture(&self.relative(&file))?;
        let (relative, commit) = self
            .put(&file, None, content, "create", source)?
            .ok_or_else(|| Error::new(Code::AlreadyExists, "剛剛被其他程式建立了"))?;
        Ok(Self::written(&relative, content, commit, false))
    }

    /// 建立資料夾並放入 `.gitkeep` 留下 Git 歷程（DL-100、W20）
    pub fn create_folder(&self, path: &NotePath, source: &Source) -> Result<Written> {
        let _guard = self.lock();
        let dir = path.new_target(&self.vault, None)?;
        let relative = self.relative(&dir);
        self.capture(&relative)?;
        let keep = dir.join(".gitkeep");
        let (_, commit) = self
            .put(&keep, None, b"", "mkdir", source)?
            .ok_or_else(|| Error::new(Code::AlreadyExists, "剛剛被其他程式建立了"))?;
        Ok(Self::written(&relative, b"", commit, false))
    }

    pub fn update(
        &self,
        path: &NotePath,
        base_hash: &str,
        content: &[u8],
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        let _guard = self.lock();
        self.check_note(path, content)?;
        let (file, current) = self.require(path)?;
        let relative = self.relative(&file);
        // 內容已經一樣（例如上次寫入成功但回應沒送到），不算衝突
        if current == content {
            return Ok(Written {
                changed: false,
                ..Self::written(&relative, content, None, dry_run)
            });
        }
        if content_hash(&current) != base_hash {
            return Err(Error::conflict(&current));
        }
        if dry_run {
            return Ok(Self::written(&relative, content, None, true));
        }
        self.capture(&relative)?;
        // 記錄外部修改花了時間，寫入前再確認一次
        let now = fs::read(&file)?;
        if content_hash(&now) != base_hash {
            return Err(Error::conflict(&now));
        }
        let Some((relative, commit)) = self.put(&file, Some(&now), content, "update", source)?
        else {
            return Err(Error::conflict(&fs::read(&file)?));
        };
        Ok(Self::written(&relative, content, commit, false))
    }

    /// 追加到檔尾或某個章節末尾（API-11）。不需要 `base_hash`；檔案不存在就建立。
    pub fn append(
        &self,
        path: &NotePath,
        text: &str,
        heading: Option<&str>,
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        if text.is_empty() {
            return Err(Error::invalid("沒有要追加的內容"));
        }
        let _guard = self.lock();
        let Some(current) = self.read(path)? else {
            if heading.is_some() {
                return Err(Error::not_found());
            }
            let content = format!("{}\n", text.trim_end_matches(['\r', '\n']));
            return self.create_locked(path, content.as_bytes(), source, dry_run);
        };
        drop(current);
        let (file, _) = self.require(path)?;
        let relative = self.relative(&file);
        for _ in 0..5 {
            if !dry_run {
                self.capture(&relative)?;
            }
            let current = fs::read(&file)?;
            let text_now = std::str::from_utf8(&current)
                .map_err(|_| Error::invalid("檔案不是 UTF-8，無法追加"))?;
            let content = appended(text_now, text, heading)?;
            self.check_note(path, content.as_bytes())?;
            if dry_run {
                return Ok(Self::written(&relative, content.as_bytes(), None, true));
            }
            if let Some((relative, commit)) =
                self.put(&file, Some(&current), content.as_bytes(), "append", source)?
            {
                return Ok(Self::written(&relative, content.as_bytes(), commit, false));
            }
        }
        Err(Error::new(
            Code::Conflict,
            "檔案一直被其他程式修改，沒有追加",
        ))
    }

    /// 改名或移動筆記或資料夾（WRT-09），一個 commit
    pub fn rename(
        &self,
        from: &NotePath,
        to: &NotePath,
        base_hash: Option<&str>,
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        self.rename_with(from, to, base_hash, false, source, dry_run)
    }

    /// `update_links`：同一個 commit 內改寫指向它的連結（WRT-16、E15）
    pub fn rename_with(
        &self,
        from: &NotePath,
        to: &NotePath,
        base_hash: Option<&str>,
        update_links: bool,
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        self.rename_inner(from, to, base_hash, update_links, None, source, dry_run)
    }

    /// 改名時不改寫也不回傳私密或排除資料夾內的筆記連結（DL-093、F22）。
    #[allow(clippy::too_many_arguments)]
    pub fn rename_visible_with(
        &self,
        from: &NotePath,
        to: &NotePath,
        base_hash: Option<&str>,
        update_links: bool,
        excluded: &[String],
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        self.rename_inner(
            from,
            to,
            base_hash,
            update_links,
            Some(excluded),
            source,
            dry_run,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn rename_inner(
        &self,
        from: &NotePath,
        to: &NotePath,
        base_hash: Option<&str>,
        update_links: bool,
        exclude_private: Option<&[String]>,
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        let _guard = self.lock();
        let old = from.find(&self.vault)?.ok_or_else(Error::not_found)?;
        let folder = old.is_dir();
        let content = if folder { Vec::new() } else { fs::read(&old)? };
        if let Some(base) = base_hash
            && !folder
            && content_hash(&content) != base
        {
            return Err(Error::conflict(&content));
        }
        if !folder && from.is_note() != to.is_note() {
            return Err(Error::new(Code::InvalidName, "改名不可改變是否為筆記"));
        }
        if to.as_str() != from.as_str() && to.is_under(from.as_str()) {
            return Err(Error::new(Code::InvalidName, "不可移到自己裡面"));
        }
        let new = to.new_target(&self.vault, Some(&old))?;
        let (old_relative, new_relative) = (self.relative(&old), self.relative(&new));
        if old_relative == new_relative {
            return Ok(Written {
                changed: false,
                ..Self::written(&new_relative, &content, None, dry_run)
            });
        }
        let before = files_under(&old);
        let moves: Vec<(String, String)> = before
            .iter()
            .map(|tail| {
                (
                    format!("{old_relative}{tail}"),
                    format!("{new_relative}{tail}"),
                )
            })
            .collect();
        let mut rewrites = if update_links {
            rewrite::plan(&self.vault, &moves)?
        } else {
            Vec::new()
        };
        if let Some(excluded) = exclude_private {
            rewrites
                .retain(|change| Self::visible_for_rewrite(&self.vault, &change.from, excluded));
        }
        if dry_run {
            return Ok(Written {
                links: rewrites.into_iter().map(|change| change.from).collect(),
                ..Self::written(&new_relative, &content, None, true)
            });
        }
        self.capture(&old_relative)?;
        for change in &rewrites {
            self.capture(&change.from)?;
        }
        // 記錄完外部修改後用最新內容重新規劃
        let mut rewrites = if update_links {
            rewrite::plan(&self.vault, &moves)?
        } else {
            rewrites
        };
        if let Some(excluded) = exclude_private {
            rewrites
                .retain(|change| Self::visible_for_rewrite(&self.vault, &change.from, excluded));
        }
        let pins_update = self.plan_pin_relocate(&old_relative, &new_relative, folder)?;
        if let Some(parent) = new.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(&old, &new)?;
        // 被移動的筆記自己要改寫時另開一個 commit：同一個 commit 內又改名又改內容，
        // 小檔案會超過 Git 的改名偵測門檻，歷程就斷了（DL-044）
        let (own, others): (Vec<_>, Vec<_>) =
            rewrites.iter().partition(|change| change.from != change.to);
        let changed = vec![new_relative.clone()];
        for change in &others {
            write_atomic(&self.vault.join(&change.to), change.content.as_bytes())?;
        }
        let rewritten = |changes: &[&rewrite::Change]| -> Vec<(String, Vec<u8>)> {
            changes
                .iter()
                .map(|change| (change.to.clone(), change.content.clone().into_bytes()))
                .collect()
        };
        let mut linked = rewritten(&others);
        if let Some(bytes) = pins_update {
            // 檔案已經搬移，釘選寫不進去不可讓整個改名失敗
            match write_atomic(&self.vault.join(PINS_FILE), &bytes) {
                Ok(()) => linked.push((PINS_FILE.to_owned(), bytes)),
                Err(_) => tracing::warn!("pins.toml 寫入失敗，改名未更新釘選"),
            }
        }
        let linked: Vec<(&str, &[u8])> = linked
            .iter()
            .map(|(path, content)| (path.as_str(), content.as_slice()))
            .collect();
        let subject = format!("{old_relative} -> {new_relative}");
        let mut commit = self.commit(
            std::slice::from_ref(&old_relative),
            &changed,
            &linked,
            "rename",
            &subject,
            source,
        )?;
        if !own.is_empty() {
            for change in &own {
                write_atomic(&self.vault.join(&change.to), change.content.as_bytes())?;
            }
            let own = rewritten(&own);
            let own: Vec<(&str, &[u8])> = own
                .iter()
                .map(|(path, content)| (path.as_str(), content.as_slice()))
                .collect();
            commit = self.commit(&[], &[], &own, "links", &subject, source)?;
        }
        let links: Vec<String> = rewrites.iter().map(|change| change.to.clone()).collect();
        let mut touched: Vec<String> = moves
            .into_iter()
            .flat_map(|(from, to)| [from, to])
            .collect();
        touched.extend(links.iter().cloned());
        (self.observer)(&touched);
        // 被移動的筆記自己也可能改寫過
        let content = if folder { content } else { fs::read(&new)? };
        Ok(Written {
            links,
            ..Self::written(&new_relative, &content, commit, false)
        })
    }

    fn visible_for_rewrite(vault: &Path, relative: &str, excluded: &[String]) -> bool {
        let Ok(path) = NotePath::parse(relative) else {
            return false;
        };
        let Ok(text) = fs::read_to_string(vault.join(relative)) else {
            return false;
        };
        let matter = frontmatter::parse(&text).0;
        !mokura_core::collections::is_private(&path, &matter, excluded)
    }

    /// 刪除一個檔案（WRT-08）。內容留在歷程，可從「最近刪除」還原。
    pub fn delete(
        &self,
        path: &NotePath,
        base_hash: Option<&str>,
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        let _guard = self.lock();
        let (file, current) = self.require(path)?;
        if let Some(base) = base_hash
            && content_hash(&current) != base
        {
            return Err(Error::conflict(&current));
        }
        let relative = self.relative(&file);
        if dry_run {
            return Ok(Self::written(&relative, &current, None, true));
        }
        self.capture(&relative)?;
        let current = fs::read(&file)?;
        fs::remove_file(&file)?;
        let changed = [relative.clone()];
        let commit = self.commit(&[], &changed, &[], "delete", &relative, source)?;
        (self.observer)(&changed);
        Ok(Self::written(&relative, &current, commit, false))
    }

    /// `base_hash` 不符時把使用者的版本另存在原檔旁（WRT-06、DL-004）
    pub fn conflict_copy(
        &self,
        original: &NotePath,
        content: &[u8],
        source: &Source,
    ) -> Result<Written> {
        let _guard = self.lock();
        let text = std::str::from_utf8(content).map_err(|_| Error::invalid("內容必須是 UTF-8"))?;
        let content = mark_conflict(text, original.as_str()).into_bytes();
        let stamp = jiff::Zoned::now().strftime("%Y-%m-%d %H%M").to_string();
        let label = source.to_string().replace(':', "-");
        let stem: String = original.stem().chars().take(100).collect();
        let folder = match original.folder() {
            "" => String::new(),
            folder => format!("{folder}/"),
        };
        for attempt in 1..100 {
            let suffix = if attempt == 1 {
                String::new()
            } else {
                format!(" {attempt}")
            };
            let name = format!("{folder}{stem} (衝突 {stamp} {label}){suffix}.md");
            let path = NotePath::parse(&name)?;
            // 標記會多幾個位元組，不能因此丟掉使用者的版本
            let file = match path.new_target(&self.vault, None) {
                Ok(file) => file,
                Err(VaultError::AlreadyExists) => continue,
                Err(error) => return Err(error.into()),
            };
            let Some((relative, commit)) = self.put(&file, None, &content, "conflict", source)?
            else {
                continue;
            };
            return Ok(Self::written(&relative, &content, commit, false));
        }
        Err(Error::new(Code::AlreadyExists, "衝突副本太多"))
    }

    /// 附件存到 `attachments/`，不覆蓋同名（API-07）；並驗證 Magic Bytes 與格式相符（L4）
    pub fn attach(&self, extension: &str, content: &[u8], source: &Source) -> Result<Written> {
        let extension = extension.trim_start_matches('.').to_ascii_lowercase();
        if !ATTACHMENT_TYPES.contains(&extension.as_str()) {
            return Err(Error::invalid(format!(
                "只接受 {}",
                ATTACHMENT_TYPES.join("、")
            )));
        }
        if content.len() > self.limits.attachment_bytes {
            return Err(Error::new(
                Code::TooLarge,
                format!("附件超過 {} 位元組", self.limits.attachment_bytes),
            ));
        }
        if !valid_attachment_magic(&extension, content) {
            return Err(Error::invalid("附件內容與副檔名格式不符"));
        }
        let _guard = self.lock();
        let stamp = jiff::Timestamp::now().as_millisecond();
        for attempt in 0..1000 {
            let suffix = if attempt == 0 {
                String::new()
            } else {
                format!("-{attempt}")
            };
            let path =
                NotePath::parse(&format!("{ATTACHMENTS}/image-{stamp}{suffix}.{extension}"))?;
            let file = match path.new_target(&self.vault, None) {
                Ok(file) => file,
                Err(VaultError::AlreadyExists) => continue,
                Err(error) => return Err(error.into()),
            };
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut created = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&file)?;
            created.write_all(content)?;
            created.sync_all()?;
            let relative = self.relative(&file);
            let changed = [relative.clone()];
            let commit = self.commit(
                &[],
                &[],
                &[(relative.as_str(), content)],
                "attach",
                &relative,
                source,
            )?;
            (self.observer)(&changed);
            return Ok(Self::written(&relative, content, commit, false));
        }
        Err(Error::new(Code::AlreadyExists, "附件太多"))
    }

    pub fn history(&self, path: &NotePath, limit: usize) -> Result<Vec<Revision>> {
        let _guard = self.lock();
        self.git.history(path.as_str(), limit)
    }

    /// 某個版本的內容；改過名也能用現在的路徑查
    pub fn version(&self, path: &NotePath, rev: &str) -> Result<Vec<u8>> {
        crate::git::check_rev(rev)?;
        let history = self.history(path, 10_000)?;
        let found = history
            .iter()
            .find(|r| r.commit.starts_with(rev) && r.change != 'D')
            .ok_or_else(Error::not_found)?;
        self.git.blob(&found.commit, &found.path)
    }

    pub fn diff(&self, path: &NotePath, from: &str, to: &str) -> Result<String> {
        let history = self.history(path, 10_000)?;
        let find = |rev: &str| {
            crate::git::check_rev(rev)?;
            history
                .iter()
                .find(|r| r.commit.starts_with(rev) && r.change != 'D')
                .ok_or_else(Error::not_found)
        };
        let (from, to) = (find(from)?, find(to)?);
        self.git
            .diff((&from.commit, &from.path), (&to.commit, &to.path))
    }

    /// 最近刪除且目前不存在的筆記（WRT-08）
    pub fn deleted(&self, limit: usize) -> Result<Vec<Revision>> {
        let _guard = self.lock();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for revision in self.git.deletions(500)? {
            let Ok(path) = NotePath::parse(&revision.path) else {
                continue;
            };
            if seen.insert(revision.path.clone()) && path.find(&self.vault)?.is_none() {
                out.push(revision);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// 還原是一次新的儲存，不改寫歷史（WRT-15）。`rev` 是「刪除」那個版本時取刪除前的內容。
    pub fn restore(
        &self,
        path: &NotePath,
        rev: &str,
        source: &Source,
        dry_run: bool,
    ) -> Result<Written> {
        let history = self.history(path, 10_000)?;
        crate::git::check_rev(rev)?;
        let index = history
            .iter()
            .position(|r| r.commit.starts_with(rev))
            .ok_or_else(Error::not_found)?;
        let wanted = if history[index].change == 'D' {
            history.get(index + 1).ok_or_else(Error::not_found)?
        } else {
            &history[index]
        };
        let content = self.git.blob(&wanted.commit, &wanted.path)?;
        let _guard = self.lock();
        if path.find(&self.vault)?.is_none() {
            return self.create_locked(path, &content, source, dry_run);
        }
        self.check_note(path, &content)?;
        let (file, current) = self.require(path)?;
        let relative = self.relative(&file);
        if current == content {
            return Ok(Written {
                changed: false,
                ..Self::written(&relative, &content, None, dry_run)
            });
        }
        if dry_run {
            return Ok(Self::written(&relative, &content, None, true));
        }
        self.capture(&relative)?;
        let current = fs::read(&file)?;
        let Some((relative, commit)) =
            self.put(&file, Some(&current), &content, "restore", source)?
        else {
            return Err(Error::conflict(&fs::read(&file)?));
        };
        Ok(Self::written(&relative, &content, commit, false))
    }

    /// 新增一則短記錄至每日檔（F36、F34）。鎖內決定時間槽並先呼叫 `before_write` 記錄待定冪等鍵，再寫入磁碟與 Git。
    pub fn append_memo(
        &self,
        path: &NotePath,
        requested_time: MemoTime,
        content: &str,
        source: &Source,
        allow_hidden: bool,
        before_write: impl FnOnce(MemoTime) -> Result<()>,
    ) -> Result<(Written, MemoTime, String)> {
        if content.len() > MAX_MEMO_BYTES {
            return Err(Error::new(
                Code::TooLarge,
                format!("短記錄超過 {MAX_MEMO_BYTES} 位元組上限"),
            ));
        }
        validate_content(content)?;

        let _guard = self.lock();
        if self.read(path)?.is_some() {
            let (file, _) = self.require(path)?;
            let relative = self.relative(&file);
            let existing = fs::read(&file)?;
            let existing_text = std::str::from_utf8(&existing)
                .map_err(|_| Error::invalid("檔案不是 UTF-8，無法寫入短記錄"))?;
            if !allow_hidden && frontmatter::parse(existing_text).0.hidden_from_agents() {
                return Err(Error::not_found());
            }
            self.capture(&relative)?;
            let current = fs::read(&file)?;
            let text_now = std::str::from_utf8(&current)
                .map_err(|_| Error::invalid("檔案不是 UTF-8，無法寫入短記錄"))?;
            if !allow_hidden && frontmatter::parse(text_now).0.hidden_from_agents() {
                return Err(Error::not_found());
            }
            let mut daily = DailyFile::parse(text_now);
            let assigned = daily.allocate_time(requested_time)?;
            daily.append_block(assigned, content)?;
            let new_text = daily.serialize();
            self.check_note(path, new_text.as_bytes())?;
            before_write(assigned)?;
            let Some((relative, commit)) = self.put(
                &file,
                Some(&current),
                new_text.as_bytes(),
                "journal",
                source,
            )?
            else {
                return Err(Error::conflict(&fs::read(&file)?));
            };
            let block_content = daily
                .blocks()
                .last()
                .map_or_else(|| content.to_owned(), |b| b.content());
            return Ok((
                Self::written(&relative, new_text.as_bytes(), commit, false),
                assigned,
                block_content,
            ));
        }

        let file = path.new_target(&self.vault, None)?;
        self.capture(&self.relative(&file))?;
        let mut daily = DailyFile::new_daily();
        let assigned = daily.allocate_time(requested_time)?;
        daily.append_block(assigned, content)?;
        let new_text = daily.serialize();
        self.check_note(path, new_text.as_bytes())?;
        before_write(assigned)?;
        let (relative, commit) = self
            .put(&file, None, new_text.as_bytes(), "journal", source)?
            .ok_or_else(|| Error::new(Code::AlreadyExists, "剛剛被其他程式建立了"))?;
        let block_content = daily
            .blocks()
            .last()
            .map_or_else(|| content.to_owned(), |b| b.content());
        Ok((
            Self::written(&relative, new_text.as_bytes(), commit, false),
            assigned,
            block_content,
        ))
    }

    /// 修改每日檔內指定時間的短記錄區塊（必須帶整檔 `base_hash`）
    pub fn update_memo(
        &self,
        path: &NotePath,
        time: MemoTime,
        base_hash: &str,
        content: &str,
        source: &Source,
    ) -> Result<(Written, String)> {
        if content.len() > MAX_MEMO_BYTES {
            return Err(Error::new(
                Code::TooLarge,
                format!("短記錄超過 {MAX_MEMO_BYTES} 位元組上限"),
            ));
        }
        validate_content(content)?;

        let _guard = self.lock();
        let (file, current) = self.require(path)?;
        let relative = self.relative(&file);
        if content_hash(&current) != base_hash {
            return Err(Error::conflict(&current));
        }
        let text_now = std::str::from_utf8(&current)
            .map_err(|_| Error::invalid("檔案不是 UTF-8，無法修改短記錄"))?;
        let mut daily = DailyFile::parse(text_now);
        daily.update_block(time, content)?;
        let block_content = daily.block(time)?.content();
        let new_text = daily.serialize();
        self.check_note(path, new_text.as_bytes())?;
        if new_text.as_bytes() == current {
            return Ok((
                Written {
                    changed: false,
                    ..Self::written(&relative, &current, None, false)
                },
                block_content,
            ));
        }
        self.capture(&relative)?;
        let now = fs::read(&file)?;
        if content_hash(&now) != base_hash {
            return Err(Error::conflict(&now));
        }
        let Some((relative, commit)) =
            self.put(&file, Some(&now), new_text.as_bytes(), "journal", source)?
        else {
            return Err(Error::conflict(&fs::read(&file)?));
        };
        Ok((
            Self::written(&relative, new_text.as_bytes(), commit, false),
            block_content,
        ))
    }

    /// 刪除每日檔內指定時間的短記錄區塊（必須帶整檔 `base_hash`；刪到無區塊時保留檔案）
    pub fn delete_memo(
        &self,
        path: &NotePath,
        time: MemoTime,
        base_hash: &str,
        source: &Source,
    ) -> Result<Written> {
        let _guard = self.lock();
        let (file, current) = self.require(path)?;
        let relative = self.relative(&file);
        if content_hash(&current) != base_hash {
            return Err(Error::conflict(&current));
        }
        let text_now = std::str::from_utf8(&current)
            .map_err(|_| Error::invalid("檔案不是 UTF-8，無法刪除短記錄"))?;
        let mut daily = DailyFile::parse(text_now);
        daily.delete_block(time)?;
        let new_text = daily.serialize();
        self.check_note(path, new_text.as_bytes())?;
        self.capture(&relative)?;
        let now = fs::read(&file)?;
        if content_hash(&now) != base_hash {
            return Err(Error::conflict(&now));
        }
        let Some((relative, commit)) =
            self.put(&file, Some(&now), new_text.as_bytes(), "journal", source)?
        else {
            return Err(Error::conflict(&fs::read(&file)?));
        };
        Ok(Self::written(&relative, new_text.as_bytes(), commit, false))
    }

    fn pins_file_path(&self) -> Result<PathBuf> {
        let dir = self.vault.join(".mokura");
        match fs::symlink_metadata(&dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(Error::new(Code::Unprocessable, ".mokura 不可為符號連結"));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(Error::new(Code::Unprocessable, ".mokura 必須是資料夾"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let file = self.vault.join(PINS_FILE);
        match fs::symlink_metadata(&file) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(Error::new(
                    Code::Unprocessable,
                    ".mokura/pins.toml 不可為符號連結",
                ));
            }
            Ok(meta) if !meta.is_file() => {
                return Err(Error::new(
                    Code::Unprocessable,
                    ".mokura/pins.toml 必須是檔案",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(file)
    }

    fn read_pins_file(&self) -> Result<Option<(PathBuf, Vec<u8>, PinsFile)>> {
        let file = self.pins_file_path()?;
        let bytes = match fs::read(&file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| Error::new(Code::Unprocessable, ".mokura/pins.toml 不是有效的 UTF-8"))?;
        let parsed = PinsFile::parse(text).map_err(|error| {
            tracing::warn!("pins.toml 格式錯誤");
            tracing::debug!("pins.toml：{error}");
            Error::new(
                Code::Unprocessable,
                ".mokura/pins.toml 格式錯誤，已保留原檔",
            )
        })?;
        Ok(Some((file, bytes, parsed)))
    }

    fn plan_pin_relocate(&self, from: &str, to: &str, is_folder: bool) -> Result<Option<Vec<u8>>> {
        let Ok(file) = self.pins_file_path() else {
            return Ok(None);
        };
        if !file.exists() {
            return Ok(None);
        }
        // 外部修改還沒進歷程就不能覆寫（N1）：保存失敗時不動釘選
        if self.capture(PINS_FILE).is_err() {
            tracing::warn!("pins.toml 無法先保存到歷程，改名未更新釘選");
            return Ok(None);
        }
        match self.read_pins_file() {
            Ok(Some((_, _, mut pins))) => {
                if !pins.relocate(from, to, is_folder) {
                    return Ok(None);
                }
                match pins.to_toml() {
                    Ok(text) => Ok(Some(text.into_bytes())),
                    Err(_) => Ok(None),
                }
            }
            Ok(None) => Ok(None),
            Err(_) => {
                tracing::warn!("pins.toml 格式錯誤，改名未更新釘選");
                Ok(None)
            }
        }
    }

    pub fn read_pins(&self) -> Result<PinsFile> {
        let _guard = self.lock();
        Ok(self
            .read_pins_file()?
            .map_or_else(PinsFile::default, |(_, _, pins)| pins))
    }

    pub fn add_pin(
        &self,
        path: &NotePath,
        kind: PinKind,
        pinned_at: i64,
        source: &Source,
    ) -> Result<(PinEntry, bool, Option<String>)> {
        let _guard = self.lock();
        let file = self.pins_file_path()?;
        if file.exists() {
            self.capture(PINS_FILE)?;
        }
        let (expected, mut pins) = match self.read_pins_file()? {
            Some((_, bytes, pins)) => (Some(bytes), pins),
            None => (None, PinsFile::default()),
        };
        let (entry, changed) = pins
            .add(path.as_str().to_owned(), kind, pinned_at)
            .map_err(Error::invalid)?;
        if !changed {
            return Ok((entry, false, None));
        }
        let next = pins.to_toml().map_err(Error::internal)?;
        let Some((_, commit)) =
            self.put(&file, expected.as_deref(), next.as_bytes(), "pin", source)?
        else {
            return Err(Error::conflict(&fs::read(&file)?));
        };
        Ok((entry, true, commit))
    }

    pub fn remove_pin(
        &self,
        path: &NotePath,
        kind: PinKind,
        source: &Source,
    ) -> Result<Option<String>> {
        let _guard = self.lock();
        let file = self.pins_file_path()?;
        if !file.exists() {
            return Err(Error::not_found());
        }
        self.capture(PINS_FILE)?;
        let (_, current, mut pins) = self.read_pins_file()?.ok_or_else(Error::not_found)?;
        if !pins.remove(path.as_str(), kind) {
            return Err(Error::not_found());
        }
        let next = pins.to_toml().map_err(Error::internal)?;
        let Some((_, commit)) =
            self.put(&file, Some(&current), next.as_bytes(), "unpin", source)?
        else {
            return Err(Error::conflict(&fs::read(&file)?));
        };
        Ok(commit)
    }
}

/// 工作目錄完全沒有東西，而歷程裡有檔案
fn vanished(vault: &Path, git: &Git) -> bool {
    let empty = fs::read_dir(vault).map_or(true, |mut entries| entries.next().is_none());
    empty && git.has_files()
}

/// 資料夾內所有檔案相對於它的尾段（`/a.md`）；本身是檔案時回傳空字串
fn files_under(path: &Path) -> Vec<String> {
    if !path.is_dir() {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(path) else {
        return out;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type().is_ok_and(|kind| !kind.is_symlink()) {
            out.extend(
                files_under(&entry.path())
                    .into_iter()
                    .map(|tail| format!("/{name}{tail}")),
            );
        }
    }
    out
}

fn remove_temp_files(dir: &Path, depth: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() && depth < 32 && !name.starts_with('.') {
            remove_temp_files(&entry.path(), depth + 1);
        } else if kind.is_file() && name.starts_with('.') && name.ends_with(".mokura-tmp") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// 在檔尾或章節末尾插入，換行格式跟著原檔，原有位元組不變
fn appended(current: &str, text: &str, heading: Option<&str>) -> Result<String> {
    let newline = if current.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let text = text.replace("\r\n", "\n");
    let text = text.trim_end_matches('\n').replace('\n', newline);
    let at = match heading {
        None => current.len(),
        Some(title) => {
            let headings = markdown::outline(current);
            markdown::section(&headings, title)
                .ok_or_else(|| Error::new(Code::NotFound, "找不到這個標題"))?
                .range
                .end
        }
    };
    // 放在章節尾端的空行之前
    let head = current[..at].trim_end_matches(['\r', '\n']);
    let tail = &current[at..];
    let mut out = String::with_capacity(current.len() + text.len() + 8);
    if head.is_empty() {
        out.push_str(&current[..at]);
    } else {
        out.push_str(head);
        out.push_str(newline);
    }
    out.push_str(&text);
    out.push_str(newline);
    if !tail.is_empty() {
        out.push_str(newline);
        out.push_str(tail);
    }
    Ok(out)
}

fn mark_conflict(content: &str, original: &str) -> String {
    let (matter, body) = frontmatter::parse(content);
    if matter.conflict_of.is_some() {
        return content.to_owned();
    }
    let bom = if content.starts_with('\u{feff}') {
        3
    } else {
        0
    };
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let line = format!("conflict_of: {}{newline}", frontmatter::quote(original));
    let mut out = content.to_owned();
    if body > bom && matter.error.is_none() {
        let after_first = bom + content[bom..].find('\n').map_or(0, |i| i + 1);
        out.insert_str(after_first, &line);
    } else {
        out.insert_str(bom, &format!("---{newline}{line}---{newline}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api11_append_keeps_existing_bytes() {
        assert_eq!(
            appended("a\r\nb", "c\nd\n", None).unwrap(),
            "a\r\nb\r\nc\r\nd\r\n"
        );
        assert_eq!(appended("", "x", None).unwrap(), "x\n");
        let source = "# 甲\n一\n\n## 子\n二\n\n# 乙\n三\n";
        assert_eq!(
            appended(source, "新", Some("甲")).unwrap(),
            "# 甲\n一\n\n## 子\n二\n新\n\n# 乙\n三\n"
        );
        assert!(appended(source, "x", Some("丙")).is_err());
    }

    #[test]
    fn wrt06_conflict_mark_keeps_content() {
        let marked = mark_conflict("\u{feff}---\r\ntitle: x\r\n---\r\n內文\r\n", "a/b.md");
        assert_eq!(
            marked,
            "\u{feff}---\r\nconflict_of: \"a/b.md\"\r\ntitle: x\r\n---\r\n內文\r\n"
        );
        assert_eq!(
            mark_conflict("內文", "b.md"),
            "---\nconflict_of: \"b.md\"\n---\n內文"
        );
        assert_eq!(mark_conflict(&marked, "c.md"), marked);
    }

    #[test]
    fn trailer_labels_cannot_inject() {
        let source = Source::Api("a\nMokura-Source: web/../x".into());
        assert_eq!(source.to_string(), "api:aMokura-Sourceweb..x");
    }

    /// N1：寫入器寫完、commit 之前被外部改掉，兩邊的內容都要進歷程。
    #[test]
    fn n1_external_write_between_write_and_commit_keeps_both() {
        let dir = std::env::temp_dir().join(format!("mokura-window-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::open(
            &dir.join("vault"),
            &dir.join("git"),
            Limits::default(),
            |_| {},
        )
        .unwrap();
        let path = NotePath::parse("a.md").unwrap();
        let first = store.create(&path, b"one\n", &Source::Web, false).unwrap();
        let file = store.vault().join("a.md");
        *store.before_commit.lock().unwrap() = Some(Box::new(move || {
            fs::write(&file, "external\n").unwrap();
        }));
        store
            .update(&path, &first.hash, b"mine\n", &Source::Web, false)
            .unwrap();
        store.reconcile(&Source::External).unwrap();
        let versions: Vec<String> = store
            .history(&path, 10)
            .unwrap()
            .iter()
            .map(|revision| {
                String::from_utf8(store.version(&path, &revision.commit).unwrap()).unwrap()
            })
            .collect();
        assert_eq!(versions, ["external\n", "mine\n", "one\n"]);
        let _ = fs::remove_dir_all(&dir);
    }
}
