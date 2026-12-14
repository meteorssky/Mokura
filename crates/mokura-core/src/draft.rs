//! 本機復原草稿（E5、E12、DSK-01、DSK-02）：自動存檔只寫這裡，不動筆記。
//!
//! 一份草稿以「路徑＋編輯起點的內容 hash」為鍵：起點不同就是另一份，舊草稿不會被蓋掉。
//! 草稿放在各機的本機資料夾（`%LOCALAPPDATA%`），不放進筆記庫。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::hash::content_hash;
use crate::write_atomic;

const HEADER: &str = "mokura-draft 1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    /// 未命名文件為 `None`
    pub path: Option<PathBuf>,
    /// 編輯起點的 [`content_hash`]；未命名文件為空字串
    pub base: String,
    /// 編輯器中的文字（換行為 `\n`）
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Drafts {
    dir: PathBuf,
}

/// Windows 路徑不分大小寫，`/` 與 `\` 也相同
fn key(path: Option<&Path>) -> String {
    let text = path
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    if cfg!(windows) {
        text.to_lowercase().replace('/', "\\")
    } else {
        text
    }
}

impl Drafts {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn file(&self, path: Option<&Path>, base: &str) -> PathBuf {
        let name = content_hash(key(path).as_bytes());
        let base: String = base.chars().take(16).collect();
        self.dir.join(format!("{}-{base}.draft", &name[..24]))
    }

    pub fn write(&self, draft: &Draft) -> io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = draft
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let body = format!("{HEADER}\n{}\n{path}\n{}", draft.base, draft.text);
        write_atomic(
            &self.file(draft.path.as_deref(), &draft.base),
            body.as_bytes(),
        )
    }

    pub fn remove(&self, path: Option<&Path>, base: &str) -> io::Result<()> {
        match fs::remove_file(self.file(path, base)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// 全部草稿，新的在前。讀不懂的檔案略過（不刪除）。
    fn all(&self) -> Vec<(PathBuf, Draft)> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut found: Vec<(SystemTime, PathBuf, Draft)> = entries
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|e| e == "draft"))
            .filter_map(|entry| {
                let modified = entry.metadata().and_then(|m| m.modified()).ok()?;
                let draft = parse(&fs::read_to_string(entry.path()).ok()?)?;
                Some((modified, entry.path(), draft))
            })
            .collect();
        found.sort_by_key(|entry| std::cmp::Reverse(entry.0));
        found
            .into_iter()
            .map(|(_, file, draft)| (file, draft))
            .collect()
    }

    /// 某個檔案（或未命名）的草稿，新的在前
    pub fn find(&self, path: Option<&Path>) -> Vec<Draft> {
        let wanted = key(path);
        self.all()
            .into_iter()
            .map(|(_, draft)| draft)
            .filter(|draft| key(draft.path.as_deref()) == wanted)
            .collect()
    }

    /// 檔案或資料夾改名、移動後，草稿跟著走
    pub fn relocate(&self, from: &Path, to: &Path) -> io::Result<()> {
        for (file, mut draft) in self.all() {
            let Some(path) = &draft.path else { continue };
            let Ok(rest) = path.strip_prefix(from) else {
                continue;
            };
            draft.path = Some(if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            });
            self.write(&draft)?;
            if file != self.file(draft.path.as_deref(), &draft.base) {
                fs::remove_file(file)?;
            }
        }
        Ok(())
    }
}

fn parse(content: &str) -> Option<Draft> {
    let rest = content.strip_prefix(HEADER)?.strip_prefix('\n')?;
    let (base, rest) = rest.split_once('\n')?;
    let (path, text) = rest.split_once('\n')?;
    Some(Draft {
        path: (!path.is_empty()).then(|| PathBuf::from(path)),
        base: base.to_owned(),
        text: text.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn draft(path: &str, base: &str, text: &str) -> Draft {
        Draft {
            path: (!path.is_empty()).then(|| PathBuf::from(path)),
            base: base.into(),
            text: text.into(),
        }
    }

    /// E12：寫入、讀回、不同起點各自保留。
    #[test]
    fn e12_drafts_keyed_by_path_and_base() {
        let dir = TempDir::new("drafts");
        let drafts = Drafts::new(dir.0.join("d"));
        let path = Path::new("/v/a.md");
        assert!(drafts.find(Some(path)).is_empty());
        drafts
            .write(&draft("/v/a.md", "base1", "一\n二\n"))
            .unwrap();
        drafts.write(&draft("/v/a.md", "base2", "新起點")).unwrap();
        drafts.write(&draft("", "", "未命名內容")).unwrap();
        let found = drafts.find(Some(path));
        assert_eq!(found.len(), 2);
        assert!(
            found
                .iter()
                .any(|d| d.base == "base1" && d.text == "一\n二\n")
        );
        assert_eq!(drafts.find(None)[0].text, "未命名內容");
        drafts.remove(Some(path), "base1").unwrap();
        drafts.remove(Some(path), "base1").unwrap();
        assert_eq!(
            drafts.find(Some(path)),
            [draft("/v/a.md", "base2", "新起點")]
        );
    }

    #[test]
    fn e12_drafts_follow_rename() {
        let dir = TempDir::new("drafts-move");
        let drafts = Drafts::new(&dir.0);
        drafts.write(&draft("/v/old/a.md", "h", "內容")).unwrap();
        drafts.write(&draft("/v/older.md", "h", "不相干")).unwrap();
        drafts
            .relocate(Path::new("/v/old"), Path::new("/v/new"))
            .unwrap();
        assert!(drafts.find(Some(Path::new("/v/old/a.md"))).is_empty());
        let moved = drafts.find(Some(&Path::new("/v/new").join("a.md")));
        assert_eq!(moved[0].text, "內容");
        assert_eq!(drafts.find(Some(Path::new("/v/older.md"))).len(), 1);
        drafts
            .relocate(Path::new("/v/older.md"), Path::new("/v/x.md"))
            .unwrap();
        assert_eq!(drafts.find(Some(Path::new("/v/x.md")))[0].text, "不相干");
    }
}
