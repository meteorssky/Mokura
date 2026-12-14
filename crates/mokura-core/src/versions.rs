//! 本機版本紀錄（E13、DSK-15、T18）：保留存檔前的舊版、外部讀入的版本與放棄的修改。
//!
//! 只補本機資料夾模式的缺口，不取代服務端的 Git 歷程。放在各機的本機資料夾，不進筆記庫。
//! 超過數量或容量上限時只清最舊的版本。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::hash::content_hash;
use crate::write_atomic;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 存檔前磁碟上的內容
    BeforeSave,
    /// 其他程式寫入、被本程式讀進來的內容
    External,
    /// 使用者放棄的修改
    Discarded,
}

impl Kind {
    fn code(self) -> &'static str {
        match self {
            Self::BeforeSave => "save",
            Self::External => "external",
            Self::Discarded => "discarded",
        }
    }

    fn parse(code: &str) -> Option<Self> {
        [Self::BeforeSave, Self::External, Self::Discarded]
            .into_iter()
            .find(|kind| kind.code() == code)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::BeforeSave => "覆蓋前",
            Self::External => "外部修改",
            Self::Discarded => "放棄的修改",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub file: PathBuf,
    pub kind: Kind,
    /// Unix 毫秒
    pub time: u128,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct Versions {
    dir: PathBuf,
    /// 每篇最多幾版
    pub max_count: usize,
    /// 每篇最多占多少位元組
    pub max_bytes: u64,
}

impl Versions {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            max_count: 50,
            max_bytes: 20 * 1024 * 1024,
        }
    }

    fn folder(&self, note: &Path) -> PathBuf {
        let text = note.to_string_lossy();
        let key = if cfg!(windows) {
            text.to_lowercase().replace('/', "\\")
        } else {
            text.into_owned()
        };
        self.dir.join(&content_hash(key.as_bytes())[..24])
    }

    /// 新到舊
    pub fn list(&self, note: &Path) -> Vec<Version> {
        let Ok(entries) = fs::read_dir(self.folder(note)) else {
            return Vec::new();
        };
        let mut found: Vec<Version> = entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let (time, kind) = name.strip_suffix(".ver")?.split_once('-')?;
                Some(Version {
                    file: entry.path(),
                    kind: Kind::parse(kind)?,
                    time: time.parse().ok()?,
                    bytes: entry.metadata().ok()?.len(),
                })
            })
            .collect();
        found.sort_by_key(|version| std::cmp::Reverse(version.time));
        found
    }

    /// 記一版。與最新一版內容相同就不重複記。
    pub fn add(&self, note: &Path, kind: Kind, content: &[u8]) -> io::Result<()> {
        if content.is_empty() {
            return Ok(());
        }
        let existing = self.list(note);
        if existing
            .first()
            .and_then(|latest| fs::read(&latest.file).ok())
            .is_some_and(|latest| latest == content)
        {
            return Ok(());
        }
        let folder = self.folder(note);
        fs::create_dir_all(&folder)?;
        let mut time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        // 同一毫秒內的第二版往後排
        if let Some(latest) = existing.first() {
            time = time.max(latest.time + 1);
        }
        write_atomic(
            &folder.join(format!("{time:020}-{}.ver", kind.code())),
            content,
        )?;
        self.prune(note)
    }

    /// 只清最舊的；最新的一版就算超過容量也保留
    fn prune(&self, note: &Path) -> io::Result<()> {
        let mut total = 0;
        for (index, version) in self.list(note).into_iter().enumerate() {
            total += version.bytes;
            if index > 0 && (index >= self.max_count || total > self.max_bytes) {
                fs::remove_file(version.file)?;
            }
        }
        Ok(())
    }

    /// 改名或移動後版本跟著走
    pub fn relocate(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (old, new) = (self.folder(from), self.folder(to));
        if old == new || !old.is_dir() {
            return Ok(());
        }
        fs::create_dir_all(&new)?;
        for entry in fs::read_dir(&old)? {
            let entry = entry?;
            match fs::rename(entry.path(), new.join(entry.file_name())) {
                // 剛清掉的舊版本可能還列在目錄裡
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        // 空資料夾清不掉（例如 Windows 上檔案還在待刪除狀態）不影響結果
        let _ = fs::remove_dir(old);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn contents(versions: &Versions, note: &Path) -> Vec<String> {
        versions
            .list(note)
            .into_iter()
            .map(|v| fs::read_to_string(v.file).unwrap())
            .collect()
    }

    /// T18：三種來源都找得到；超過上限只清舊版。
    #[test]
    fn t18_keeps_all_kinds_and_prunes_oldest() {
        let dir = TempDir::new("versions");
        let mut versions = Versions::new(dir.0.join("v"));
        let note = Path::new("/n/a.md");
        versions.add(note, Kind::BeforeSave, b"1").unwrap();
        versions.add(note, Kind::External, b"2").unwrap();
        versions.add(note, Kind::External, b"2").unwrap();
        versions.add(note, Kind::Discarded, b"3").unwrap();
        versions.add(note, Kind::BeforeSave, b"").unwrap();
        assert_eq!(contents(&versions, note), ["3", "2", "1"]);
        let kinds: Vec<Kind> = versions.list(note).iter().map(|v| v.kind).collect();
        assert_eq!(kinds, [Kind::Discarded, Kind::External, Kind::BeforeSave]);

        versions.max_count = 2;
        versions.add(note, Kind::BeforeSave, b"4").unwrap();
        assert_eq!(contents(&versions, note), ["4", "3"]);
        versions.max_bytes = 3;
        versions.add(note, Kind::BeforeSave, b"large").unwrap();
        assert_eq!(contents(&versions, note), ["large"]);

        versions.relocate(note, Path::new("/n/b.md")).unwrap();
        assert!(versions.list(note).is_empty());
        assert_eq!(contents(&versions, Path::new("/n/b.md")), ["large"]);
    }
}
