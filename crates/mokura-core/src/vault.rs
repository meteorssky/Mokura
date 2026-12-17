//! 筆記庫：一個普通資料夾上的瀏覽、新增、改名、移動與刪除（E1）。
//!
//! 所有操作限制在根目錄內，且從不覆蓋既有檔案。

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization as _;
use unicode_normalization::char::is_combining_mark;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    /// `None` 表示筆記檔
    pub children: Option<Vec<Entry>>,
}

#[derive(Debug)]
pub enum VaultError {
    /// 名稱不符命名規則，附原因
    InvalidName(&'static str),
    AlreadyExists,
    OutsideVault,
    Io(io::Error),
}

impl std::fmt::Display for VaultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidName(reason) => write!(f, "名稱不可用：{reason}"),
            Self::AlreadyExists => f.write_str("同名的項目已存在（不分大小寫）"),
            Self::OutsideVault => f.write_str("目標不在筆記庫內"),
            Self::Io(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for VaultError {}

impl From<io::Error> for VaultError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn is_note(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
}

/// 先正規化為 NFC，再依位元組上限截短；不切開字元，也不把附加符號和前面的字拆開。
pub fn truncate_name(name: &str, max_bytes: usize) -> String {
    let name: String = name.nfc().collect();
    if name.len() <= max_bytes {
        return name;
    }
    let mut end = max_bytes;
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    while name[end..].chars().next().is_some_and(is_combining_mark) {
        end -= name[..end].chars().next_back().map_or(0, char::len_utf8);
        if end == 0 {
            break;
        }
    }
    name[..end].to_owned()
}

/// 依筆記庫的命名規則檢查，回傳 NFC 正規化後的名稱。
pub fn validate_name(name: &str) -> Result<String, VaultError> {
    use VaultError::InvalidName;
    let name: String = name.nfc().collect();
    if name.trim().is_empty() {
        return Err(InvalidName("不可空白"));
    }
    if name.starts_with('.') {
        return Err(InvalidName("不可用點開頭"));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(InvalidName("不可用點或空白結尾"));
    }
    if name
        .chars()
        .any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
    {
        return Err(InvalidName("含有 / \\ : * ? \" < > | 或控制字元"));
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.ends_with(|c: char| c.is_ascii_digit()));
    if reserved {
        return Err(InvalidName("是 Windows 保留名稱"));
    }
    if name.encode_utf16().count() > 200 {
        return Err(InvalidName("太長"));
    }
    Ok(name)
}

pub(crate) fn fold(name: &str) -> String {
    name.nfc().flat_map(char::to_lowercase).collect()
}

/// 資料夾內是否已有同名項目（不分大小寫與 Unicode 形式）
fn taken(dir: &Path, name: &str, except: Option<&Path>) -> io::Result<bool> {
    let wanted = fold(name);
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if except.is_some_and(|path| path.file_name() == Some(&entry.file_name())) {
            continue;
        }
        if fold(&entry.file_name().to_string_lossy()) == wanted {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug, Clone)]
pub struct Vault {
    root: PathBuf,
}

impl Vault {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = std::path::absolute(root.into())?;
        if !root.is_dir() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "不是資料夾"));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn contains(&self, path: &Path) -> bool {
        crate::links::has_no_symlink_under(&self.root, path, false)
    }

    fn check(&self, path: &Path) -> Result<(), VaultError> {
        if self.contains(path) {
            Ok(())
        } else {
            Err(VaultError::OutsideVault)
        }
    }

    /// 掃描整個筆記庫。略過點開頭的項目與捷徑連結；資料夾排在前面。
    pub fn scan(&self) -> io::Result<Vec<Entry>> {
        scan_dir(&self.root, 0)
    }

    /// 所有筆記檔，依掃描順序
    pub fn notes(&self) -> io::Result<Vec<PathBuf>> {
        fn collect(entries: Vec<Entry>, out: &mut Vec<PathBuf>) {
            for entry in entries {
                match entry.children {
                    Some(children) => collect(children, out),
                    None => out.push(entry.path),
                }
            }
        }
        let mut out = Vec::new();
        collect(self.scan()?, &mut out);
        Ok(out)
    }

    /// 在 `dir` 建立空白筆記；沒寫副檔名就補 `.md`。
    pub fn create_note(&self, dir: &Path, name: &str) -> Result<PathBuf, VaultError> {
        self.check(dir)?;
        let name = note_name(name)?;
        if taken(dir, &name, None)? {
            return Err(VaultError::AlreadyExists);
        }
        let path = dir.join(name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok(path)
    }

    pub fn create_folder(&self, dir: &Path, name: &str) -> Result<PathBuf, VaultError> {
        self.check(dir)?;
        let name = validate_name(name)?;
        if taken(dir, &name, None)? {
            return Err(VaultError::AlreadyExists);
        }
        let path = dir.join(name);
        fs::create_dir(&path)?;
        Ok(path)
    }

    /// 在原資料夾內改名。筆記沒寫副檔名就保留原副檔名。
    pub fn rename(&self, path: &Path, name: &str) -> Result<PathBuf, VaultError> {
        self.check(path)?;
        let parent = path.parent().ok_or(VaultError::OutsideVault)?;
        let mut name = validate_name(name)?;
        if path.is_file() && is_note(path) && !is_note(Path::new(&name)) {
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("md");
            name = format!("{name}.{ext}");
        }
        if taken(parent, &name, Some(path))? {
            return Err(VaultError::AlreadyExists);
        }
        let target = parent.join(name);
        fs::rename(path, &target)?;
        Ok(target)
    }

    /// 移到另一個資料夾（可以是根目錄）
    pub fn move_into(&self, path: &Path, dir: &Path) -> Result<PathBuf, VaultError> {
        self.check(path)?;
        self.check(dir)?;
        if path == self.root || dir.starts_with(path) {
            return Err(VaultError::InvalidName("不可移到自己裡面"));
        }
        let name = path.file_name().ok_or(VaultError::OutsideVault)?;
        if taken(dir, &name.to_string_lossy(), None)? {
            return Err(VaultError::AlreadyExists);
        }
        let target = dir.join(name);
        fs::rename(path, &target)?;
        Ok(target)
    }

    /// 移到資源回收筒，不做永久刪除。
    pub fn delete(&self, path: &Path) -> Result<(), VaultError> {
        self.check(path)?;
        if path == self.root {
            return Err(VaultError::OutsideVault);
        }
        trash::delete(path).map_err(|error| VaultError::Io(io::Error::other(error.to_string())))
    }
}

fn note_name(name: &str) -> Result<String, VaultError> {
    let name = validate_name(name)?;
    Ok(if is_note(Path::new(&name)) {
        name
    } else {
        format!("{name}.md")
    })
}

fn scan_dir(dir: &Path, depth: usize) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for item in fs::read_dir(dir)? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        let kind = item.file_type()?;
        if name.starts_with('.') || kind.is_symlink() {
            continue;
        }
        let path = item.path();
        if kind.is_dir() {
            // 單一資料夾讀不到不影響其他部分
            let children = if depth < 32 {
                scan_dir(&path, depth + 1).unwrap_or_default()
            } else {
                Vec::new()
            };
            entries.push(Entry {
                path,
                name,
                children: Some(children),
            });
        } else if is_note(&path) {
            entries.push(Entry {
                path,
                name,
                children: None,
            });
        }
    }
    entries.sort_by_cached_key(|e| (e.children.is_none(), fold(&e.name)));
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn rejects_bad_names_and_normalizes() {
        for bad in [
            "",
            "  ",
            ".x",
            "a.",
            "a ",
            "a/b",
            "a\\b",
            "a:b",
            "a?",
            "con",
            "CONIN$.md",
            "conout$",
            "COM1.md",
            "a\tb",
        ] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
        assert_eq!(validate_name("會議紀錄 2026").unwrap(), "會議紀錄 2026");
        assert_eq!(validate_name("e\u{301}").unwrap(), "\u{e9}");
    }

    #[test]
    fn scan_lists_folders_first_and_skips_hidden() {
        let dir = TempDir::new("scan");
        for path in ["b.md", "a.txt", ".git/x.md", "sub/c.MD"] {
            let path = dir.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let vault = Vault::open(&dir.0).unwrap();
        let names: Vec<_> = vault.scan().unwrap().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["sub", "b.md"]);
        assert_eq!(vault.notes().unwrap().len(), 2);
    }

    #[test]
    fn never_overwrites() {
        let dir = TempDir::new("overwrite");
        let vault = Vault::open(&dir.0).unwrap();
        let a = vault.create_note(vault.root(), "Note").unwrap();
        fs::write(&a, "keep").unwrap();
        let b = vault.create_note(vault.root(), "other").unwrap();
        assert!(matches!(
            vault.create_note(vault.root(), "note.md"),
            Err(VaultError::AlreadyExists)
        ));
        assert!(matches!(
            vault.rename(&b, "NOTE"),
            Err(VaultError::AlreadyExists)
        ));
        let sub = vault.create_folder(vault.root(), "sub").unwrap();
        fs::write(sub.join("Note.md"), "theirs").unwrap();
        assert!(matches!(
            vault.move_into(&a, &sub),
            Err(VaultError::AlreadyExists)
        ));
        assert_eq!(fs::read_to_string(&a).unwrap(), "keep");
    }

    #[test]
    fn rename_and_move() {
        let dir = TempDir::new("rename");
        let vault = Vault::open(&dir.0).unwrap();
        let a = vault.create_note(vault.root(), "a").unwrap();
        // 只改大小寫也要成功
        let a = vault.rename(&a, "A").unwrap();
        assert_eq!(a.file_name().unwrap(), "A.md");
        let sub = vault.create_folder(vault.root(), "sub").unwrap();
        assert!(vault.move_into(&sub, &sub).is_err());
        let moved = vault.move_into(&a, &sub).unwrap();
        assert!(moved.is_file() && !a.exists());
    }

    #[test]
    fn scans_thirty_one_folder_levels() {
        let temp = TempDir::new("deep");
        let dir = temp.0.clone();
        // 名稱取長一點，整條路徑超過 Windows 傳統的 260 字元上限
        let folder = "folder-level/".repeat(31);
        std::fs::create_dir_all(dir.join(&folder)).unwrap();
        std::fs::write(dir.join(&folder).join("deep.md"), "x").unwrap();
        assert!(dir.join(&folder).as_os_str().len() > 260);

        let mut entries = super::scan_dir(&dir, 0).unwrap();
        for _ in 0..31 {
            entries = entries.remove(0).children.unwrap();
        }
        assert_eq!(entries.len(), 1);
        assert!(crate::NotePath::parse(&format!("{folder}deep.md")).is_ok());
        assert!(crate::NotePath::parse(&format!("x/{folder}deep.md")).is_err());
    }

    #[test]
    fn stays_inside_vault() {
        let dir = TempDir::new("inside");
        let vault = Vault::open(&dir.0).unwrap();
        let outside = dir.0.parent().unwrap();
        assert!(matches!(
            vault.create_note(outside, "x"),
            Err(VaultError::OutsideVault)
        ));
        assert!(!vault.contains(&dir.0.join("..").join("x.md")));
        assert!(vault.delete(vault.root()).is_err());

        // M5：Vault::contains 必須拒絕含符號連結的路徑
        let link_outside = TempDir::new("inside-outside");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&link_outside.0, dir.0.join("link"));
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&link_outside.0, dir.0.join("link"));
        if made.is_ok() {
            assert!(!vault.contains(&dir.0.join("link").join("x.md")));
            assert!(matches!(
                vault.create_note(&dir.0.join("link"), "x"),
                Err(VaultError::OutsideVault)
            ));
        }
    }

    /// 會在資源回收筒留下一個小檔案，需手動執行：`cargo test -p mokura-core -- --ignored`
    #[test]
    #[ignore]
    fn delete_moves_to_recycle_bin() {
        let dir = TempDir::new("trash");
        let vault = Vault::open(&dir.0).unwrap();
        let note = vault
            .create_note(vault.root(), "mokura-delete-test")
            .unwrap();
        vault.delete(&note).unwrap();
        assert!(!note.exists());
    }
}
