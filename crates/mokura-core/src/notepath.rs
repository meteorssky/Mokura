//! 筆記庫內的相對路徑（COR-03、COR-04）。服務端收到的任何路徑都先經過這裡。
//!
//! 只接受符合命名規則的路徑，因此 `..`、絕對路徑、磁碟代號、反斜線與隱藏資料夾一律被拒。
//! 對照磁碟時逐層以目錄清單比對名稱，不依賴檔案系統是否分大小寫，也不跟隨符號連結。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization as _;

use crate::vault::{VaultError, fold, validate_name};

/// 用 `/` 分隔、已做 NFC 正規化的相對路徑。
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NotePath(String);

impl std::fmt::Display for NotePath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl NotePath {
    pub fn parse(path: &str) -> Result<Self, VaultError> {
        if path.len() > 1000 {
            return Err(VaultError::InvalidName("路徑太長"));
        }
        let parts = path
            .split('/')
            .map(validate_name)
            .collect::<Result<Vec<_>, _>>()?;
        if parts.len() > 32 {
            return Err(VaultError::InvalidName("資料夾層數太多"));
        }
        Ok(Self(parts.join("/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    /// 不含副檔名的檔名
    pub fn stem(&self) -> &str {
        let name = self.name();
        name.rsplit_once('.').map_or(name, |(stem, _)| stem)
    }

    /// 所在資料夾；根目錄為空字串
    pub fn folder(&self) -> &str {
        self.0.rsplit_once('/').map_or("", |(folder, _)| folder)
    }

    pub fn is_note(&self) -> bool {
        crate::vault::is_note(Path::new(&self.0))
    }

    /// 是否在某個資料夾之下（空字串代表整個筆記庫）。不分大小寫。
    pub fn is_under(&self, folder: &str) -> bool {
        let normalized = folder.replace('\\', "/");
        let folder = fold(normalized.trim_matches('/'));
        folder.is_empty()
            || fold(&self.0)
                .strip_prefix(&folder)
                .is_some_and(|rest| rest.starts_with('/'))
    }

    /// 磁碟上既有的檔案；不存在回傳 `Ok(None)`。路徑中有符號連結一律拒絕。
    pub fn find(&self, root: &Path) -> Result<Option<PathBuf>, VaultError> {
        let mut current = root.to_path_buf();
        let mut parts = self.0.split('/').peekable();
        while let Some(part) = parts.next() {
            let Some((name, _)) = lookup(&current, part)? else {
                return Ok(None);
            };
            current.push(name);
            // 列出資料夾之後、查屬性之前，檔案可能剛被改名或刪除：視為不存在
            let kind = match fs::symlink_metadata(&current) {
                Ok(meta) => meta.file_type(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if kind.is_symlink() {
                return Err(VaultError::OutsideVault);
            }
            if parts.peek().is_some() && !kind.is_dir() {
                return Ok(None);
            }
        }
        Ok(Some(current))
    }

    /// 建立或改名的目標。任何一層都不得與既有項目「只差大小寫或 Unicode 形式」，
    /// 最後一層必須不存在（`replacing` 是即將被改名的來源，不算占用）。
    pub fn new_target(&self, root: &Path, replacing: Option<&Path>) -> Result<PathBuf, VaultError> {
        let mut current = root.to_path_buf();
        let mut parts = self.0.split('/').peekable();
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            match lookup(&current, part)? {
                Some((name, exact)) => {
                    let existing = current.join(&name);
                    let kind = fs::symlink_metadata(&existing)?.file_type();
                    if kind.is_symlink() {
                        return Err(VaultError::OutsideVault);
                    }
                    let is_source = replacing == Some(existing.as_path());
                    if last && !is_source {
                        return Err(VaultError::AlreadyExists);
                    }
                    if !last && (!exact || !kind.is_dir()) {
                        return Err(VaultError::AlreadyExists);
                    }
                    if last {
                        current.push(part);
                    } else {
                        current.push(&name);
                    }
                }
                None => current.push(part),
            }
        }
        Ok(current)
    }
}

/// 在資料夾中找同名項目：先找完全相符（NFC 後），否則找只差大小寫的。
fn lookup(dir: &Path, name: &str) -> io::Result<Option<(std::ffi::OsString, bool)>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let wanted = fold(name);
    let mut similar = None;
    for entry in entries {
        let raw = entry?.file_name();
        let text = raw.to_string_lossy();
        if text.nfc().eq(name.chars()) {
            return Ok(Some((raw, true)));
        }
        if fold(&text) == wanted {
            similar = Some(raw);
        }
    }
    Ok(similar.map(|raw| (raw, false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use proptest::prelude::*;

    /// 一邊建立刪除、一邊尋找：不可回傳 I/O 錯誤（Windows 刪除中的檔案行為不同，只在 Unix 跑）
    #[cfg(unix)]
    #[test]
    fn find_tolerates_concurrent_removal() {
        let dir = TempDir::new("find-race");
        let file = dir.0.join("a.md");
        let path = NotePath::parse("a.md").unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    fs::write(&file, "x").unwrap();
                    fs::remove_file(&file).unwrap();
                }
            });
            let failed = (0..50_000).find_map(|_| path.find(&dir.0).err());
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(failed.is_none(), "{failed:?}");
        });
    }

    /// COR-04：逃逸案例清單。
    #[test]
    fn cor04_rejects_escapes_and_hidden() {
        for bad in [
            "",
            "/etc/passwd",
            "../a.md",
            "a/../b.md",
            "a/./b.md",
            "a//b.md",
            "a/",
            "C:/x.md",
            "a\\b.md",
            "\\\\server\\share",
            ".git/config",
            "a/.hidden/b.md",
            ".mokura/collections.toml",
            "a /b.md",
            "a./b.md",
            "nul.md",
            "a\0b",
        ] {
            assert!(NotePath::parse(bad).is_err(), "{bad:?}");
        }
        let path = NotePath::parse("工作/e\u{301}.md").unwrap();
        assert_eq!(path.as_str(), "工作/\u{e9}.md");
        assert_eq!((path.folder(), path.stem()), ("工作", "é"));
        assert!(path.is_under("工作") && path.is_under("") && !path.is_under("工"));
        // L2：反斜線在比對層級亦應正規化為 /
        assert!(
            NotePath::parse("日記/私密/a.md")
                .unwrap()
                .is_under("日記\\私密")
        );
    }

    /// COR-03：不分大小寫唯一，在區分大小寫的檔案系統上也由程式強制。
    #[test]
    fn cor03_case_insensitive_uniqueness() {
        let dir = TempDir::new("notepath-case");
        fs::create_dir(dir.0.join("Sub")).unwrap();
        fs::write(dir.0.join("Sub/Note.md"), "x").unwrap();
        let path = |p: &str| NotePath::parse(p).unwrap();
        assert!(path("Sub/Note.md").find(&dir.0).unwrap().is_some());
        assert!(path("Sub/new.md").new_target(&dir.0, None).is_ok());
        for taken in [
            "Sub/Note.md",
            "Sub/NOTE.md",
            "sub/other.md",
            "SUB",
            "Sub/Note.md/x.md",
        ] {
            assert!(
                matches!(
                    path(taken).new_target(&dir.0, None),
                    Err(VaultError::AlreadyExists)
                ),
                "{taken}"
            );
        }
        // 只改大小寫：來源本身不算占用
        let source = path("Sub/Note.md").find(&dir.0).unwrap().unwrap();
        let target = path("Sub/NOTE.md")
            .new_target(&dir.0, Some(&source))
            .unwrap();
        assert_eq!(target.file_name().unwrap(), "NOTE.md");
    }

    /// COR-04：符號連結不得帶出筆記庫（需要建立連結的權限，失敗就略過）。
    #[test]
    fn cor04_symlinks_are_rejected() {
        let dir = TempDir::new("notepath-link");
        let outside = TempDir::new("notepath-outside");
        fs::write(outside.0.join("secret.md"), "x").unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside.0, dir.0.join("link"));
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&outside.0, dir.0.join("link"));
        if made.is_err() {
            return;
        }
        let path = NotePath::parse("link/secret.md").unwrap();
        assert!(matches!(path.find(&dir.0), Err(VaultError::OutsideVault)));
    }

    proptest! {
        /// COR-03、COR-04：任意字串要嘛被拒，要嘛是不含逃逸成分的相對路徑。
        #[test]
        fn cor04_parsed_paths_stay_relative(input in "[a-z./\\\\: \u{4e2d}]{0,40}") {
            if let Ok(path) = NotePath::parse(&input) {
                let fs_path = Path::new(path.as_str());
                prop_assert!(fs_path.is_relative());
                prop_assert!(fs_path.components().all(|c| matches!(c, std::path::Component::Normal(_))));
                prop_assert_eq!(NotePath::parse(path.as_str()).unwrap(), path);
            }
        }
    }
}
