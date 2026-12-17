//! 檔案清單（DL-111）：筆記庫內所有檔案的路徑、SHA-256、大小、修改時間與種類。
//!
//! 收錄範圍：筆記庫內所有一般檔案，但不收點開頭的項目（含 `.mokura/`）與符號連結。
//! 只記中繼資料與雜湊，不存內容；雜湊一律串流計算。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization as _;

use crate::hash::file_hash;
use crate::links::has_no_symlink_under;
use crate::query::modified;
use crate::vault::is_note;

/// 附件資料夾（寫入器與匯入共用的約定）
pub const ATTACHMENTS: &str = "attachments";

/// 資料夾深度上限，與筆記掃描相同
const MAX_DEPTH: usize = 32;

/// 檔案種類：筆記、附件（`attachments/` 底下的其餘檔案）、其他
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Note,
    Attachment,
    Other,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Attachment => "attachment",
            Self::Other => "other",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "note" => Some(Self::Note),
            "attachment" => Some(Self::Attachment),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// 依路徑（`/` 分隔）決定種類：`.md` 是筆記；頂層 `attachments/` 底下是附件；其餘是其他。
pub fn kind_of(relative: &str) -> Kind {
    if is_note(Path::new(relative)) {
        Kind::Note
    } else if relative.contains('/') && relative.split('/').next() == Some(ATTACHMENTS) {
        Kind::Attachment
    } else {
        Kind::Other
    }
}

/// 資料表使用的路徑鍵：`/` 分隔、NFC 正規化（與筆記檔名規則一致）
pub fn key(relative: &str) -> String {
    relative.replace('\\', "/").nfc().collect()
}

/// 檔案的大小與修改時間。兩者都相同時視為內容未變（啟動比對用，與筆記相同的做法）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    pub size: i64,
    pub modified: i64,
}

impl Stamp {
    pub fn of(file: &Path) -> io::Result<Self> {
        let meta = fs::metadata(file)?;
        Ok(Self {
            size: meta.len() as i64,
            modified: modified(file),
        })
    }
}

/// 一筆檔案紀錄
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub path: String,
    pub sha256: String,
    pub size: i64,
    pub modified: i64,
    pub kind: Kind,
}

/// 筆記庫內應收錄的檔案：`(路徑鍵, 絕對路徑)`，依路徑排序。
/// 讀不到的子資料夾略過，與筆記掃描相同。
pub fn walk(root: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    fn collect(
        root: &Path,
        dir: &Path,
        depth: usize,
        out: &mut Vec<(String, PathBuf)>,
    ) -> io::Result<()> {
        for item in fs::read_dir(dir)? {
            let item = item?;
            if item.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let kind = item.file_type()?;
            if kind.is_symlink() {
                continue;
            }
            let path = item.path();
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    let _ = collect(root, &path, depth + 1, out);
                }
            } else if kind.is_file() {
                let relative = path.strip_prefix(root).unwrap_or(&path).to_string_lossy();
                out.push((key(&relative), path));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    collect(root, root, 0, &mut out)?;
    out.sort();
    Ok(out)
}

/// 相對路徑是否應收錄，是的話回傳絕對路徑：每一層都不是點開頭、不是符號連結，且最後是一般檔案。
/// 檔案不存在也回傳 `None`。
pub fn locate(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || relative.contains('\0') {
        return None;
    }
    let parts: Vec<&str> = relative.split('/').collect();
    if parts
        .iter()
        .any(|part| part.is_empty() || part.starts_with('.'))
    {
        return None;
    }
    let file = root.join(relative);
    has_no_symlink_under(root, &file, true).then_some(file)
}

/// 讀取並算出完整紀錄（串流雜湊）。先取得大小與修改時間再雜湊：讀取途中若又被改寫，
/// 下次比對時時間對不上，會重算。
pub fn record(path: String, file: &Path) -> io::Result<Record> {
    let stamp = Stamp::of(file)?;
    let sha256 = file_hash(file)?;
    Ok(Record {
        kind: kind_of(&path),
        path,
        sha256,
        size: stamp.size,
        modified: stamp.modified,
    })
}

/// 啟動比對（DL-111，SQLite 與 PostgreSQL 共用）。`known` 是檔案表現有的 路徑鍵 → 大小與修改時間；
/// 回傳需要寫入的紀錄（新增，或大小、修改時間不同者才重算雜湊）與應移除的路徑鍵。
/// 雜湊在這裡算，呼叫端應在開啟寫入交易之前呼叫，免得大檔案拖住交易。
pub fn pending_changes(
    root: &Path,
    mut known: HashMap<String, Stamp>,
) -> io::Result<(Vec<Record>, Vec<String>)> {
    let mut changed = Vec::new();
    for (key, file) in walk(root)? {
        let Ok(stamp) = Stamp::of(&file) else {
            continue;
        };
        if known.remove(&key) == Some(stamp) {
            continue;
        }
        if let Ok(record) = record(key, &file) {
            changed.push(record);
        }
    }
    Ok((changed, known.into_keys().collect()))
}

/// 寫入完成或外部變更後，依磁碟現況算出這個路徑的紀錄；不存在、不收錄時回傳 `None`。
pub fn probe(root: &Path, relative: &str) -> io::Result<Option<Record>> {
    let Some(file) = locate(root, relative) else {
        return Ok(None);
    };
    match record(key(relative), &file) {
        Ok(record) => Ok(Some(record)),
        // 剛被刪除或移走：視同不存在
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// DL-111：種類依路徑決定；點開頭與符號連結不收
    #[test]
    fn dl111_kinds_and_exclusions() {
        assert_eq!(kind_of("a/b.md"), Kind::Note);
        assert_eq!(kind_of("attachments/image-1.png"), Kind::Attachment);
        assert_eq!(kind_of("attachments"), Kind::Other);
        assert_eq!(kind_of("docs/report.pdf"), Kind::Other);
        assert_eq!(kind_of("docs/attachments/x.png"), Kind::Other);
        assert_eq!(Kind::parse("attachment"), Some(Kind::Attachment));
        assert_eq!(Kind::parse("bogus"), None);

        let dir = TempDir::new("inventory");
        let root = &dir.0;
        fs::create_dir_all(root.join(".mokura")).unwrap();
        fs::create_dir_all(root.join("attachments")).unwrap();
        fs::write(root.join(".mokura/collections.toml"), "x").unwrap();
        fs::write(root.join(".hidden.md"), "x").unwrap();
        fs::write(root.join("attachments/a.png"), b"x").unwrap();
        fs::write(root.join("note.md"), "x").unwrap();
        let listed: Vec<String> = walk(root)
            .unwrap()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(listed, ["attachments/a.png", "note.md"]);

        assert!(locate(root, ".mokura/collections.toml").is_none());
        assert!(locate(root, "../etc/passwd").is_none());
        assert!(locate(root, "attachments/missing.png").is_none());
        assert!(locate(root, "attachments").is_none());
        assert!(locate(root, "attachments/a.png").is_some());
        assert!(probe(root, "note.md").unwrap().is_some());
        assert!(probe(root, "gone.md").unwrap().is_none());
    }

    /// DL-111：NFC 正規化與符號連結（非 Windows 才能建立，失敗時略過）
    #[test]
    fn dl111_keys_are_nfc_and_links_are_skipped() {
        // e + 組合用重音符號 → 單一 é
        assert_eq!(key("cafe\u{301}.md"), "caf\u{e9}.md");
        assert_eq!(key("a\\b.md"), "a/b.md");

        let dir = TempDir::new("inventory-link");
        let root = &dir.0;
        fs::create_dir_all(root.join("real")).unwrap();
        fs::write(root.join("real/x.md"), "x").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("real"), root.join("linked")).unwrap();
            std::os::unix::fs::symlink(root.join("real/x.md"), root.join("link.md")).unwrap();
        }
        let listed: Vec<String> = walk(root)
            .unwrap()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        assert_eq!(listed, ["real/x.md"]);
        assert!(locate(root, "linked/x.md").is_none());
    }
}
