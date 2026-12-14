//! 預覽用的連結處理（E4）。筆記內容視為不可信：
//! 只有 `http`、`https`、`mailto` 能交給系統開啟，本機檔案不得超出筆記庫。

use std::path::{Component, Path, PathBuf};

/// `[[目標]]` 轉成一般連結時使用的協定
const WIKI: &str = "mokura-wiki:";

#[derive(Debug, PartialEq, Eq)]
pub enum Link<'a> {
    /// 交給系統開啟
    External(&'a str),
    /// `[[目標]]`
    Wiki(String),
    /// 相對路徑（已解碼，尚未檢查範圍）
    Relative(String),
    /// 不處理
    Blocked,
}

pub fn classify(url: &str) -> Link<'_> {
    let lower = url.to_ascii_lowercase();
    if ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return Link::External(url);
    }
    if let Some(target) = url.strip_prefix(WIKI) {
        return Link::Wiki(decode(target));
    }
    let path = decode(url.split(['#', '?']).next().unwrap_or_default());
    // 冒號涵蓋其他協定與磁碟代號；開頭斜線涵蓋絕對路徑與 UNC
    if path.is_empty() || path.contains(':') || path.starts_with(['/', '\\']) {
        Link::Blocked
    } else {
        Link::Relative(path)
    }
}

/// 把相對路徑接到筆記所在資料夾，結果必須仍在 `root` 內。
pub fn resolve_local(base: &Path, root: &Path, url: &str) -> Option<PathBuf> {
    let Link::Relative(relative) = classify(url) else {
        return None;
    };
    let mut path = base.to_path_buf();
    for component in Path::new(&relative).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    path.starts_with(root).then_some(path)
}

/// 把相對路徑接到筆記所在資料夾，結果必須仍在 `root` 內，且沿途不含符號連結；最後一層必須是一般檔案。
pub fn resolve_local_file(base: &Path, root: &Path, url: &str) -> Option<PathBuf> {
    let path = resolve_local(base, root, url)?;
    (path != root && has_no_symlink_under(root, &path, true)).then_some(path)
}

/// 確認 `candidate` 位於 `root` 內且從 `root` 起每一層皆非符號連結；
/// `require_file` 為真時最後一層必須為一般檔案，否則允許尚未建立的純相對路徑成分。
pub fn has_no_symlink_under(root: &Path, candidate: &Path, require_file: bool) -> bool {
    let Ok(relative) = candidate.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            return false;
        };
        current.push(part);
        let meta = match std::fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && !require_file => {
                return components.all(|c| matches!(c, Component::Normal(_)));
            }
            Err(_) => return false,
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        if components.peek().is_some() && !meta.is_dir() {
            return false;
        }
        if components.peek().is_none() && require_file && !meta.is_file() {
            return false;
        }
    }
    true
}

/// 依檔名（或結尾路徑）找 `[[目標]]` 指向的筆記；多個相符時取路徑最淺的。
pub fn resolve_wiki<'a>(notes: &'a [PathBuf], root: &Path, target: &str) -> Option<&'a PathBuf> {
    let target = target.split('#').next()?.trim().replace('\\', "/");
    if target.is_empty() {
        return None;
    }
    let wanted = target.to_lowercase();
    let wanted = wanted.strip_suffix(".md").unwrap_or(&wanted);
    notes
        .iter()
        .filter(|note| {
            let relative = note.strip_prefix(root).unwrap_or(note);
            let name = relative
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/")
                .to_lowercase();
            name == wanted || name.ends_with(&format!("/{wanted}"))
        })
        .min_by_key(|note| note.components().count())
}

/// 把 `[[…]]` 與 `![[…]]` 換成標準 Markdown，只供預覽使用，不寫回檔案。
/// 程式碼區塊與行內程式碼保持原樣。
pub fn preview_markdown(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut fence: Option<(char, usize)> = None;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = marker.map_or(0, |m| trimmed.chars().take_while(|&c| c == m).count());
        match fence {
            Some((open, length)) => {
                if marker == Some(open) && run >= length && trimmed[run..].trim().is_empty() {
                    fence = None;
                }
                out.push_str(line);
            }
            None if run >= 3 => {
                fence = marker.map(|m| (m, run));
                out.push_str(line);
            }
            None => convert_line(line, &mut out),
        }
    }
    out
}

fn convert_line(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(index) = rest.find(['`', '[', '!']) {
        out.push_str(&rest[..index]);
        rest = &rest[index..];
        if rest.starts_with('`') {
            // 找同長度的結束反引號，中間原樣輸出
            let length = rest.len() - rest.trim_start_matches('`').len();
            let ticks = &rest[..length];
            let end = rest[length..]
                .find(ticks)
                .map_or(length, |found| length + found + length);
            out.push_str(&rest[..end]);
            rest = &rest[end..];
            continue;
        }
        let embed = rest.starts_with("![[");
        let open = if embed { 3 } else { 2 };
        if (embed || rest.starts_with("[["))
            && let Some(close) = rest[open..].find("]]")
        {
            let inner = &rest[open..open + close];
            if !inner.is_empty() && !inner.contains(['[', ']']) {
                push_link(inner, embed, out);
                rest = &rest[open + close + 2..];
                continue;
            }
        }
        out.push_str(&rest[..1]);
        rest = &rest[1..];
    }
    out.push_str(rest);
}

fn push_link(inner: &str, embed: bool, out: &mut String) {
    let (target, label) = match inner.split_once('|') {
        // 表格裡的 `\|` 會留下反斜線
        Some((target, label)) => (target.trim_end_matches('\\'), label),
        None => (inner, inner),
    };
    let is_image = embed
        && Path::new(target)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"]
                    .contains(&e.to_ascii_lowercase().as_str())
            });
    if is_image {
        out.push_str(&format!("![{target}]({})", encode(target)));
    } else {
        out.push_str(&format!("[{label}]({WIKI}{})", encode(target)));
    }
}

/// 讓路徑能放進 Markdown 連結
pub fn encode(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        match c {
            ' ' | '(' | ')' | '<' | '>' | '%' | '#' | '?' => {
                out.push_str(&format!("%{:02X}", c as u32))
            }
            _ => out.push(c),
        }
    }
    out
}

pub(crate) fn decode(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = bytes.get(index + 1..index + 3)
            && hex.iter().all(u8::is_ascii_hexdigit)
            && let Ok(byte) = u8::from_str_radix(std::str::from_utf8(hex).unwrap_or(""), 16)
        {
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_safe_schemes_are_external() {
        assert_eq!(classify("https://a.b/c"), Link::External("https://a.b/c"));
        assert_eq!(classify("MAILTO:a@b.c"), Link::External("MAILTO:a@b.c"));
        for url in [
            "file:///c:/windows/system32/calc.exe",
            "C:\\x.exe",
            "\\\\server\\share",
            "//server/share",
            "%5C%5Cserver%5Cshare",
            "ms-settings:about",
            "javascript:alert(1)",
            "/etc/passwd",
            "",
        ] {
            assert_eq!(classify(url), Link::Blocked, "{url}");
        }
    }

    #[test]
    fn local_paths_cannot_leave_root() {
        let root = Path::new("C:/vault");
        let base = Path::new("C:/vault/sub");
        assert_eq!(
            resolve_local(base, root, "../img/a%20b.png"),
            Some(PathBuf::from("C:/vault").join("img").join("a b.png"))
        );
        assert_eq!(resolve_local(base, root, "../../secret.png"), None);
        assert_eq!(resolve_local(base, root, "%2e%2e/%2e%2e/secret"), None);
        assert_eq!(resolve_local(base, root, "https://x/a.png"), None);
    }

    #[test]
    fn m5_resolve_local_file_rejects_symlinks() {
        let root_dir = crate::testutil::TempDir::new("links-root");
        let out_dir = crate::testutil::TempDir::new("links-out");
        std::fs::create_dir_all(root_dir.0.join("sub")).unwrap();
        std::fs::write(root_dir.0.join("ok.png"), b"ok").unwrap();
        std::fs::write(out_dir.0.join("secret.png"), b"secret").unwrap();
        assert_eq!(
            resolve_local_file(&root_dir.0.join("sub"), &root_dir.0, "../ok.png"),
            Some(root_dir.0.join("ok.png"))
        );
        #[cfg(unix)]
        let made_dir = std::os::unix::fs::symlink(&out_dir.0, root_dir.0.join("escape"));
        #[cfg(windows)]
        let made_dir = std::os::windows::fs::symlink_dir(&out_dir.0, root_dir.0.join("escape"));
        if made_dir.is_ok() {
            assert_eq!(
                resolve_local_file(&root_dir.0.join("sub"), &root_dir.0, "../escape/secret.png"),
                None
            );
        }
        #[cfg(unix)]
        let made_file =
            std::os::unix::fs::symlink(out_dir.0.join("secret.png"), root_dir.0.join("link.png"));
        #[cfg(windows)]
        let made_file = std::os::windows::fs::symlink_file(
            out_dir.0.join("secret.png"),
            root_dir.0.join("link.png"),
        );
        if made_file.is_ok() {
            assert_eq!(
                resolve_local_file(&root_dir.0.join("sub"), &root_dir.0, "../link.png"),
                None
            );
        }
    }

    #[test]
    fn wiki_targets_resolve_by_name() {
        let root = Path::new("C:/v");
        let notes = [
            PathBuf::from("C:/v/deep/er/會議.md"),
            PathBuf::from("C:/v/deep/會議.md"),
            PathBuf::from("C:/v/Other.md"),
        ];
        assert_eq!(resolve_wiki(&notes, root, "會議#結論"), Some(&notes[1]));
        assert_eq!(resolve_wiki(&notes, root, "er/會議"), Some(&notes[0]));
        assert_eq!(resolve_wiki(&notes, root, "other.md"), Some(&notes[2]));
        assert_eq!(resolve_wiki(&notes, root, "議"), None);
    }

    #[test]
    fn converts_wikilinks_outside_code() {
        assert_eq!(
            preview_markdown("見 [[會議 紀錄|紀錄]] 和 [[a]]\n"),
            "見 [紀錄](mokura-wiki:會議%20紀錄) 和 [a](mokura-wiki:a)\n"
        );
        assert_eq!(preview_markdown("![[圖 1.png]]"), "![圖 1.png](圖%201.png)");
        let code = "`[[a]]` ``x ` [[b]]``\n```\n[[c]]\n```\n~~~~\n```\n[[d]]\n~~~~\n";
        assert_eq!(preview_markdown(code), code);
        let plain = "[一般](x.md) [[]] [[a [b]] ! [ `未結束";
        assert_eq!(preview_markdown(plain), plain);
    }
}
