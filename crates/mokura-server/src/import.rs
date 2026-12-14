//! 一次性匯入（MIG-03、T5、N5）：把一個資料夾裡的 Markdown 筆記搬進筆記庫。
//!
//! - 檔名依命名規則轉換，原名與新名列在報告中。
//! - 筆記引用的本機圖片複製到 `attachments/` 並改寫連結；其他位元組不變。
//! - 遠端圖片**不下載**（服務端不主動對外連線），列在報告中。
//! - 既有檔案一律不覆蓋。HackMD 的版本歷程不搬移（DL-002）。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use mokura_core::links::{self, Link};
use mokura_core::{NotePath, markdown, rewrite};

use crate::error::{Error, Result};
use crate::ops::file_stem;
use crate::writer::{ATTACHMENT_TYPES, ATTACHMENTS, Limits};

#[derive(Debug, Default)]
pub struct Report {
    pub notes: usize,
    pub images: usize,
    /// 改過名的檔案：（來源, 筆記庫中的路徑）
    pub renamed: Vec<(String, String)>,
    /// 沒有匯入的檔案與原因
    pub skipped: Vec<(String, String)>,
    /// 仍指向外部網址的圖片：（筆記, 網址）
    pub remote_images: Vec<(String, String)>,
    /// 找不到的本機圖片：（筆記, 路徑）
    pub missing_images: Vec<(String, String)>,
}

enum SourceFile {
    Ok,
    Missing,
    Symlink,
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
            return Ok(SourceFile::Symlink);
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
    for file in &files {
        let from = relative(&source, file);
        let Ok(bytes) = read_source_bytes(&source, file, limits.note_bytes) else {
            report
                .skipped
                .push((from, format!("無法讀取或超過 {} 位元組", limits.note_bytes)));
            continue;
        };
        let Ok(content) = String::from_utf8(bytes) else {
            report.skipped.push((from, "不是 UTF-8".into()));
            continue;
        };
        let to = target(&vault, &from, &taken)?;
        taken.insert(to.as_str().to_lowercase(), ());
        if to.as_str() != from {
            report.renamed.push((from.clone(), to.as_str().to_owned()));
        }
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
                SourceFile::Symlink => {
                    report.skipped.push((path, "符號連結不匯入".into()));
                    continue;
                }
                SourceFile::Ok => {}
            }
            let origin = relative(&source, &found);
            let ext = found
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            if !ext
                .as_deref()
                .is_some_and(|e| ATTACHMENT_TYPES.contains(&e))
            {
                report.skipped.push((origin, "不支援的附件類型".into()));
                continue;
            }
            let size = fs::symlink_metadata(&found)?.len();
            if size > limits.attachment_bytes as u64 {
                report
                    .skipped
                    .push((origin, format!("超過 {} 位元組", limits.attachment_bytes)));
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
