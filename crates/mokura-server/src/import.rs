//! 一次性匯入（MIG-03、T5、N5）：把一個資料夾裡的 Markdown 筆記搬進筆記庫。
//!
//! - 檔名依命名規則轉換，原名與新名列在報告中。
//! - 筆記引用的本機圖片複製到 `attachments/` 並改寫連結；其他位元組不變。
//! - 遠端圖片**不下載**（服務端不主動對外連線），列在報告中。
//! - 未匯入的檔案（含非 Markdown、無副檔名、超過上限、非 UTF-8、點開頭、符號連結等）全部列在報告中，包含相對路徑、大小、原因與非空標示；隱藏資料夾彙總為一行並附檔數。
//! - 既有檔案一律不覆蓋。HackMD 的版本歷程不搬移（DL-002）。

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use mokura_core::links::{self, Link};
use mokura_core::{NotePath, markdown, rewrite};

use crate::error::{Error, Result};
use crate::ops::file_stem;
use crate::writer::{ATTACHMENT_TYPES, ATTACHMENTS, Limits};

/// 未匯入的項目（單一檔案／符號連結，或彙總的隱藏資料夾）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// 相對來源根目錄的路徑（以 `/` 分隔；彙總的隱藏資料夾以 `/` 結尾）
    pub path: String,
    /// 位元組大小（隱藏資料夾為內含略過檔案總位元組數；符號連結取連結本身 metadata 大小）
    pub bytes: u64,
    /// 彙總的隱藏資料夾內含略過檔案數；單一項目為 `None`
    pub files: Option<usize>,
    /// 略過原因
    pub reason: String,
}

impl Skipped {
    /// 是否為非空檔案（或內含非空檔案的隱藏資料夾）
    pub fn is_non_empty(&self) -> bool {
        self.bytes > 0
    }

    /// 此項目涵蓋的來源檔案數（單一項目為 1；隱藏資料夾為內含檔案數）
    pub fn file_count(&self) -> usize {
        self.files.unwrap_or(1)
    }
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let marker = if self.is_non_empty() { "[非空] " } else { "" };
        let count = self
            .files
            .map_or_else(String::new, |n| format!("（含 {n} 個檔案）"));
        write!(
            f,
            "{marker}{}\t{} 位元組{count}\t{}",
            self.path, self.bytes, self.reason
        )
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub notes: usize,
    pub images: usize,
    /// 改過名的檔案：（來源, 筆記庫中的路徑）
    pub renamed: Vec<(String, String)>,
    /// 沒有匯入的檔案（或彙總的隱藏資料夾）
    pub skipped: Vec<Skipped>,
    /// 仍指向外部網址的圖片：（筆記, 網址）
    pub remote_images: Vec<(String, String)>,
    /// 找不到的本機圖片：（筆記, 路徑）
    pub missing_images: Vec<(String, String)>,
}

impl Report {
    /// 略過清單涵蓋的來源檔案總數（隱藏資料夾計入其內含檔數）
    pub fn skipped_files(&self) -> usize {
        self.skipped.iter().map(Skipped::file_count).sum()
    }

    /// 略過清單中非空項目的數量
    pub fn skipped_non_empty(&self) -> usize {
        self.skipped
            .iter()
            .filter(|item| item.is_non_empty())
            .count()
    }
}

fn write_pairs(
    f: &mut std::fmt::Formatter<'_>,
    title: &str,
    items: &[(String, String)],
) -> std::fmt::Result {
    if !items.is_empty() {
        writeln!(f, "\n{title}（{}）", items.len())?;
        for (left, right) in items {
            writeln!(f, "  {left}\t{right}")?;
        }
    }
    Ok(())
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.skipped.is_empty() {
            writeln!(f, "匯入筆記 {}、圖片 {}", self.notes, self.images)?;
        } else {
            writeln!(
                f,
                "匯入筆記 {}、圖片 {}、略過 {} 個檔案（非空 {} 項）",
                self.notes,
                self.images,
                self.skipped_files(),
                self.skipped_non_empty()
            )?;
        }
        write_pairs(f, "改名", &self.renamed)?;
        if !self.skipped.is_empty() {
            let total_files = self.skipped_files();
            let non_empty = self.skipped_non_empty();
            if self.skipped.iter().any(|item| item.files.is_some()) {
                writeln!(
                    f,
                    "\n略過（{} 項，共 {total_files} 個檔案；非空 {non_empty} 項）",
                    self.skipped.len()
                )?;
            } else {
                writeln!(
                    f,
                    "\n略過（{} 個檔案；非空 {non_empty} 項）",
                    self.skipped.len()
                )?;
            }
            for item in &self.skipped {
                writeln!(f, "  {item}")?;
            }
        }
        write_pairs(f, "仍指向外部的圖片（沒有下載）", &self.remote_images)?;
        write_pairs(f, "找不到的圖片", &self.missing_images)?;
        Ok(())
    }
}

enum SourceFile {
    Ok,
    Missing,
    Symlink(PathBuf),
}

fn check_source_file(source: &Path, candidate: &Path) -> std::io::Result<SourceFile> {
    let Ok(relative) = candidate.strip_prefix(source) else {
        return Ok(SourceFile::Missing);
    };
    let mut current = source.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let std::path::Component::Normal(part) = component else {
            return Ok(SourceFile::Missing);
        };
        current.push(part);
        let meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SourceFile::Missing);
            }
            Err(error) => return Err(error),
        };
        if meta.file_type().is_symlink() {
            return Ok(SourceFile::Symlink(current));
        }
        if components.peek().is_some() && !meta.is_dir() {
            return Ok(SourceFile::Missing);
        }
        if components.peek().is_none() && !meta.is_file() {
            return Ok(SourceFile::Missing);
        }
    }
    Ok(SourceFile::Ok)
}

fn read_source_bytes(source: &Path, path: &Path, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    if !matches!(check_source_file(source, path)?, SourceFile::Ok) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "來源檔案不存在或是符號連結",
        ));
    }
    let before = fs::symlink_metadata(path)?;
    if before.file_type().is_symlink() || !before.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "拒絕讀取符號連結",
        ));
    }
    let file = fs::File::open(path)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "拒絕讀取符號連結",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if (before.dev(), before.ino()) != (meta.dev(), meta.ino()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "檔案在檢查期間被替換",
            ));
        }
    }
    if meta.len() > max_bytes as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "檔案超過大小上限",
        ));
    }
    let mut bytes = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "檔案超過大小上限",
        ));
    }
    Ok(bytes)
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let kind = entry.file_type()?;
        if entry.file_name().to_string_lossy().starts_with('.') || kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            collect(&entry.path(), out)?;
        } else if mokura_core::vault::is_note(&entry.path()) {
            out.push(entry.path());
        }
    }
    Ok(())
}

fn relative(root: &Path, file: &Path) -> String {
    file.strip_prefix(root)
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}

fn path_key(relative: &str) -> String {
    if cfg!(windows) {
        relative.to_lowercase()
    } else {
        relative.to_owned()
    }
}

fn file_size(path: &Path) -> u64 {
    if let Ok(meta) = fs::symlink_metadata(path) {
        meta.len()
    } else {
        0
    }
}

fn symlink_reason(path: &Path) -> &'static str {
    if path
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
    {
        "點開頭符號連結不匯入"
    } else {
        "符號連結不匯入"
    }
}

fn non_note_reason(path: &Path) -> String {
    if mokura_core::vault::is_note(path) {
        return "未匯入的 Markdown 檔案".into();
    }
    match path.extension().map(|ext| ext.to_string_lossy()) {
        None => "無副檔名，非 Markdown 檔案".into(),
        Some(ext) if ext.is_empty() => "無副檔名，非 Markdown 檔案".into(),
        Some(ext) if ATTACHMENT_TYPES.contains(&ext.to_ascii_lowercase().as_str()) => {
            format!("非 Markdown 副檔名（.{ext}），且未被已匯入筆記引用")
        }
        Some(ext) => format!("非 Markdown 副檔名（.{ext}）"),
    }
}

struct HiddenSummary {
    files: usize,
    non_empty_files: usize,
    bytes: u64,
}

fn summarize_hidden_dir(
    root: &Path,
    dir: &Path,
    imported: &HashSet<String>,
    already_skipped: &BTreeMap<String, Skipped>,
) -> std::io::Result<HiddenSummary> {
    let mut summary = HiddenSummary {
        files: 0,
        non_empty_files: 0,
        bytes: 0,
    };
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let rel = relative(root, &path);
            if already_skipped.contains_key(&path_key(&rel)) {
                continue;
            }
            summary.files += 1;
            summary.bytes = summary.bytes.saturating_add(file_size(&path));
            continue;
        }
        if kind.is_dir() {
            let sub = summarize_hidden_dir(root, &path, imported, already_skipped)?;
            summary.files += sub.files;
            summary.non_empty_files += sub.non_empty_files;
            summary.bytes = summary.bytes.saturating_add(sub.bytes);
            continue;
        }
        let rel = relative(root, &path);
        let key = path_key(&rel);
        if imported.contains(&key) || already_skipped.contains_key(&key) {
            continue;
        }
        let len = fs::symlink_metadata(&path)?.len();
        summary.files += 1;
        if len > 0 {
            summary.non_empty_files += 1;
        }
        summary.bytes = summary.bytes.saturating_add(len);
    }
    Ok(summary)
}

fn insert_skipped(
    skipped: &mut BTreeMap<String, Skipped>,
    path: String,
    bytes: u64,
    files: Option<usize>,
    reason: impl FnOnce() -> String,
) {
    if let Entry::Vacant(slot) = skipped.entry(path_key(&path)) {
        slot.insert(Skipped {
            path,
            bytes,
            files,
            reason: reason(),
        });
    }
}

fn collect_skipped(
    root: &Path,
    dir: &Path,
    imported: &HashSet<String>,
    skipped: &mut BTreeMap<String, Skipped>,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<std::io::Result<_>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let rel = relative(root, &path);
        let key = path_key(&rel);
        let kind = entry.file_type()?;
        let hidden = entry.file_name().to_string_lossy().starts_with('.');

        if kind.is_symlink() {
            let bytes = file_size(&path);
            insert_skipped(skipped, rel, bytes, None, || symlink_reason(&path).into());
            continue;
        }

        if hidden {
            if kind.is_dir() {
                let summary = summarize_hidden_dir(root, &path, imported, skipped)?;
                if summary.files > 0 {
                    let folder_rel = format!("{rel}/");
                    insert_skipped(
                        skipped,
                        folder_rel,
                        summary.bytes,
                        Some(summary.files),
                        || {
                            if summary.non_empty_files > 0 {
                                format!(
                                    "點開頭資料夾不匯入（內含 {} 個非空檔）",
                                    summary.non_empty_files
                                )
                            } else {
                                "點開頭資料夾不匯入".into()
                            }
                        },
                    );
                }
            } else if !imported.contains(&key) {
                let bytes = fs::symlink_metadata(&path)?.len();
                insert_skipped(skipped, rel, bytes, None, || "點開頭檔案不匯入".into());
            }
            continue;
        }

        if kind.is_dir() {
            collect_skipped(root, &path, imported, skipped)?;
            continue;
        }

        if imported.contains(&key) {
            continue;
        }

        let bytes = fs::symlink_metadata(&path)?.len();
        insert_skipped(skipped, rel, bytes, None, || {
            if kind.is_file() {
                non_note_reason(&path)
            } else {
                "不是一般檔案，不匯入".into()
            }
        });
    }
    Ok(())
}

/// 把來源相對路徑轉成筆記庫內合法且沒被占用的路徑
fn target(vault: &Path, source: &str, taken: &HashMap<String, ()>) -> Result<NotePath> {
    let mut parts: Vec<&str> = source.split('/').collect();
    let name = parts.pop().unwrap_or_default();
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "md"));
    let folders: Vec<String> = parts.iter().map(|part| file_stem(part)).collect();
    let stem = file_stem(stem);
    for attempt in 1..1000 {
        let name = if attempt == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} {attempt}.{extension}")
        };
        let mut path = folders.clone();
        path.push(name);
        let path = NotePath::parse(&path.join("/"))?;
        if !taken.contains_key(&path.as_str().to_lowercase())
            && path.new_target(vault, None).is_ok()
        {
            return Ok(path);
        }
    }
    Err(Error::invalid("同名檔案太多"))
}

/// 複製到 `vault`；呼叫端之後以來源 `import` 記一個版本。
pub fn import(source: &Path, vault: &Path) -> Result<Report> {
    import_with_limits(source, vault, Limits::default())
}

pub fn import_with_limits(source: &Path, vault: &Path, limits: Limits) -> Result<Report> {
    let source = std::path::absolute(source)?;
    let vault = std::path::absolute(vault)?;
    if !source.is_dir() || source.starts_with(&vault) || vault.starts_with(&source) {
        return Err(Error::invalid("來源必須是筆記庫以外的資料夾"));
    }
    let mut files = Vec::new();
    collect(&source, &mut files)?;
    fs::create_dir_all(&vault)?;

    let mut report = Report::default();
    let mut taken = HashMap::new();
    let mut planned = Vec::new();
    let mut imported = HashSet::new();
    let mut skipped_map: BTreeMap<String, Skipped> = BTreeMap::new();
    for file in &files {
        let from = relative(&source, file);
        let key = path_key(&from);
        let bytes = match read_source_bytes(&source, file, limits.note_bytes) {
            Ok(bytes) => bytes,
            Err(error) => {
                let size = file_size(file);
                let reason = if error.kind() == std::io::ErrorKind::InvalidInput
                    || size > limits.note_bytes as u64
                {
                    format!("超過筆記大小上限（{} 位元組）", limits.note_bytes)
                } else {
                    format!("無法讀取：{error}")
                };
                skipped_map.insert(
                    key,
                    Skipped {
                        path: from,
                        bytes: size,
                        files: None,
                        reason,
                    },
                );
                continue;
            }
        };
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(error) => {
                let size = error.as_bytes().len() as u64;
                skipped_map.insert(
                    key,
                    Skipped {
                        path: from,
                        bytes: size,
                        files: None,
                        reason: "不是 UTF-8".into(),
                    },
                );
                continue;
            }
        };
        let to = target(&vault, &from, &taken)?;
        taken.insert(to.as_str().to_lowercase(), ());
        if to.as_str() != from {
            report.renamed.push((from.clone(), to.as_str().to_owned()));
        }
        imported.insert(key);
        planned.push((from, to, content));
    }

    // 圖片：來源路徑 → 附件路徑（同一張只複製一次）
    let mut images: BTreeMap<String, String> = BTreeMap::new();
    for (from, to, content) in &planned {
        let base = Path::new(from).parent().unwrap_or(Path::new(""));
        for link in markdown::note_links(content) {
            let markdown::NoteLink::Relative(path) = link else {
                continue;
            };
            if mokura_core::vault::is_note(Path::new(&path)) {
                continue;
            }
            let Some(found) =
                links::resolve_local(&source.join(base), &source, &links::encode(&path))
            else {
                continue;
            };
            match check_source_file(&source, &found)? {
                SourceFile::Missing => {
                    report.missing_images.push((to.as_str().to_owned(), path));
                    continue;
                }
                SourceFile::Symlink(sym_path) => {
                    let sym_rel = relative(&source, &sym_path);
                    insert_skipped(
                        &mut skipped_map,
                        sym_rel,
                        file_size(&sym_path),
                        None,
                        || symlink_reason(&sym_path).into(),
                    );
                    continue;
                }
                SourceFile::Ok => {}
            }
            let origin = relative(&source, &found);
            let origin_key = path_key(&origin);
            let size = fs::symlink_metadata(&found)?.len();
            let ext = found
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            if !ext
                .as_deref()
                .is_some_and(|e| ATTACHMENT_TYPES.contains(&e))
            {
                insert_skipped(&mut skipped_map, origin, size, None, || {
                    match found.extension().map(|e| e.to_string_lossy()) {
                        Some(raw) if !raw.is_empty() => {
                            format!("不支援的附件類型（.{raw}）")
                        }
                        _ => "無副檔名，非 Markdown 檔案且不支援作為附件".into(),
                    }
                });
                continue;
            }
            if size > limits.attachment_bytes as u64 {
                insert_skipped(&mut skipped_map, origin, size, None, || {
                    format!("超過附件大小上限（{} 位元組）", limits.attachment_bytes)
                });
                continue;
            }
            if images.contains_key(&origin) {
                continue;
            }
            let name = found
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let attachment = target(&vault, &format!("{ATTACHMENTS}/{name}"), &taken)?;
            taken.insert(attachment.as_str().to_lowercase(), ());
            imported.insert(origin_key);
            images.insert(origin, attachment.as_str().to_owned());
        }
        for url in remote_images(content) {
            report.remote_images.push((to.as_str().to_owned(), url));
        }
    }

    // 筆記改名與圖片搬移用同一套連結改寫
    let moves: Vec<(String, String)> = planned
        .iter()
        .map(|(from, to, _)| (from.clone(), to.as_str().to_owned()))
        .chain(images.iter().map(|(from, to)| (from.clone(), to.clone())))
        .collect();
    let notes: Vec<String> = planned.iter().map(|(from, _, _)| from.clone()).collect();
    let context = rewrite::Moves {
        moves: &moves,
        notes: &notes,
    };
    for (from, to, content) in &planned {
        let updated = rewrite::rewrite(content, from, &context);
        write_new(
            &vault.join(to.as_str()),
            updated.as_deref().unwrap_or(content).as_bytes(),
        )?;
        report.notes += 1;
    }
    for (from, to) in &images {
        let bytes = read_source_bytes(&source, &source.join(from), limits.attachment_bytes)?;
        write_new(&vault.join(to), &bytes)?;
        report.images += 1;
    }
    collect_skipped(&source, &source, &imported, &mut skipped_map)?;
    report.skipped = skipped_map.into_values().collect();
    Ok(report)
}

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn remote_images(content: &str) -> Vec<String> {
    // 以預覽用的解析結果找 `![](http…)`
    let mut found = Vec::new();
    for part in content.split("![").skip(1) {
        let Some(url) = part
            .split_once("](")
            .and_then(|(_, rest)| rest.split([')', ' ']).next())
        else {
            continue;
        };
        if matches!(links::classify(url), Link::External(_)) {
            found.push(url.to_owned());
        }
    }
    found
}
