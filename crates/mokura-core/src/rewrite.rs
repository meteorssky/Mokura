//! 改名或移動時更新指向它的相對連結與 `[[wikilink]]`（COR-13、E15、T20）。
//!
//! 只替換連結的目標那幾個位元組：BOM、換行、程式碼區塊與其他內容原樣保留。
//! 路徑一律是筆記庫內用 `/` 分隔的相對路徑。

use std::ops::Range;
use std::path::{Path, PathBuf};

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag};

use crate::links::{self, Link};

/// 一批改名：（舊路徑, 新路徑）。資料夾移動時把裡面每個檔案都列出來。
pub struct Moves<'a> {
    pub moves: &'a [(String, String)],
    /// 改名前筆記庫裡的所有筆記，用來解析 wikilink
    pub notes: &'a [String],
}

impl Moves<'_> {
    fn after<'b>(&'b self, path: &'b str) -> &'b str {
        self.moves
            .iter()
            .find(|(from, _)| from == path)
            .map_or(path, |(_, to)| to.as_str())
    }
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn resolve(base: &str, url: &str) -> Option<String> {
    links::resolve_local(Path::new(base), Path::new(""), url)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
}

/// 從 `base` 資料夾走到 `target` 的相對路徑
fn relative(base: &str, target: &str) -> String {
    let base: Vec<&str> = base.split('/').filter(|p| !p.is_empty()).collect();
    let target: Vec<&str> = target.split('/').collect();
    let shared = base
        .iter()
        .zip(&target[..target.len() - 1])
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts = vec![".."; base.len() - shared];
    parts.extend(&target[shared..]);
    parts.join("/")
}

/// 網址中路徑結束、`#` 或 `?` 開始的位置
fn path_end(url: &str) -> usize {
    url.find(['#', '?']).unwrap_or(url.len())
}

/// 在一段原文中找出連結目標的位置；`after` 是目標前的分隔（`](` 或 `]:`）
fn destination(source: &str, span: Range<usize>, after: &str) -> Option<Range<usize>> {
    let text = &source[span.clone()];
    let marker = if after == "](" {
        text.rfind(after)
    } else {
        text.find(after)
    }?;
    let mut start = marker + after.len();
    start += text[start..].len() - text[start..].trim_start().len();
    let rest = &text[start..];
    let length = if let Some(inner) = rest.strip_prefix('<') {
        start += 1;
        inner.find('>')?
    } else {
        let mut depth = 0usize;
        let mut end = rest.len();
        for (index, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                ')' => {
                    end = index;
                    break;
                }
                c if c.is_whitespace() => {
                    end = index;
                    break;
                }
                _ => {}
            }
        }
        end
    };
    Some(span.start + start..span.start + start + length)
}

/// 需要替換的位置與新內容
struct Edit(Range<usize>, String);

fn markdown_edits(
    source: &str,
    note: &str,
    moves: &Moves<'_>,
    code: &mut Vec<Range<usize>>,
) -> Vec<Edit> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    let body = crate::frontmatter::parse(source).1;
    let parser = Parser::new_ext(&source[body..], options);
    let definitions: Vec<Range<usize>> = parser
        .reference_definitions()
        .iter()
        .map(|(_, definition)| definition.span.start + body..definition.span.end + body)
        .collect();
    let mut spans: Vec<(Range<usize>, &str)> =
        definitions.into_iter().map(|span| (span, "]:")).collect();
    for (event, range) in parser.into_offset_iter() {
        let range = range.start + body..range.end + body;
        match event {
            Event::Code(_) | Event::Start(Tag::CodeBlock(_)) => code.push(range),
            Event::Start(Tag::Link { link_type, .. } | Tag::Image { link_type, .. })
                if link_type == LinkType::Inline =>
            {
                spans.push((range, "]("));
            }
            _ => {}
        }
    }
    let new_note = moves.after(note);
    spans
        .into_iter()
        .filter_map(|(span, after)| {
            let at = destination(source, span, after)?;
            let url = &source[at.clone()];
            let (path, suffix) = url.split_at(path_end(url));
            if !matches!(links::classify(path), Link::Relative(_)) {
                return None;
            }
            let target = resolve(folder(note), path)?;
            let wanted = moves.after(&target);
            // 從新位置照原樣解析仍然正確就不動
            if resolve(folder(new_note), path).as_deref() == Some(wanted) {
                return None;
            }
            let mut replacement = links::encode(&relative(folder(new_note), wanted));
            replacement.push_str(suffix);
            Some(Edit(at, replacement))
        })
        .collect()
}

fn wiki_edits(source: &str, moves: &Moves<'_>, code: &[Range<usize>]) -> Vec<Edit> {
    let before: Vec<PathBuf> = moves.notes.iter().map(PathBuf::from).collect();
    let after: Vec<PathBuf> = moves
        .notes
        .iter()
        .map(|note| PathBuf::from(moves.after(note)))
        .collect();
    let root = Path::new("");
    let text = |path: &PathBuf| path.to_string_lossy().replace('\\', "/");
    let mut edits = Vec::new();
    let mut from = 0;
    while let Some(found) = source[from..].find("[[") {
        let open = from + found + 2;
        let Some(length) = source[open..].find("]]") else {
            break;
        };
        let inner = &source[open..open + length];
        if inner.contains(['[', '\n']) {
            from = open - 1;
            continue;
        }
        from = open + length + 2;
        if code.iter().any(|range| range.contains(&(open - 2))) {
            continue;
        }
        // 表格中的 `\|` 保留反斜線
        let end = inner
            .find(['|', '#'])
            .map_or(inner.len(), |i| i - usize::from(inner[..i].ends_with('\\')));
        let target = inner[..end].trim();
        if target.is_empty() {
            continue;
        }
        let Some(resolved) = links::resolve_wiki(&before, root, target).map(text) else {
            continue;
        };
        let wanted = moves.after(&resolved);
        if links::resolve_wiki(&after, root, target)
            .map(text)
            .as_deref()
            == Some(wanted)
        {
            continue;
        }
        let has_extension = target.to_lowercase().ends_with(".md");
        let full = wanted.strip_suffix(".md").unwrap_or(wanted);
        let short = full.rsplit('/').next().unwrap_or(full);
        // 原本只寫名稱、而新名稱仍能唯一找到時維持短寫法
        let name = if !target.contains('/')
            && links::resolve_wiki(&after, root, short)
                .map(text)
                .as_deref()
                == Some(wanted)
        {
            short
        } else {
            full
        };
        let name = if has_extension {
            format!("{name}.md")
        } else {
            name.to_owned()
        };
        let start = open + (inner[..end].len() - inner[..end].trim_start().len());
        edits.push(Edit(start..start + target.len(), name));
    }
    edits
}

/// 一篇需要改寫的筆記
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// 改名前的路徑
    pub from: String,
    /// 改名後的路徑（沒被移動時與 `from` 相同）
    pub to: String,
    pub content: String,
}

fn notes_in(root: &Path) -> std::io::Result<Vec<String>> {
    let vault = crate::vault::Vault::open(root)?;
    Ok(vault
        .notes()?
        .iter()
        .map(|file| {
            file.strip_prefix(vault.root())
                .unwrap_or(file)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect())
}

/// 改名前：列出這批改名會改寫哪些筆記。只規劃，不寫入。
pub fn plan(root: &Path, moves: &[(String, String)]) -> std::io::Result<Vec<Change>> {
    changes(root, moves, notes_in(root)?, false)
}

/// 同 [`plan`]，但檔案已經搬到新位置（桌面版先改名再詢問是否更新連結）
pub fn plan_applied(root: &Path, moves: &[(String, String)]) -> std::io::Result<Vec<Change>> {
    let before = notes_in(root)?
        .into_iter()
        .map(|note| {
            moves
                .iter()
                .find(|(_, to)| *to == note)
                .map_or(note, |(from, _)| from.clone())
        })
        .collect();
    changes(root, moves, before, true)
}

fn changes(
    root: &Path,
    moves: &[(String, String)],
    notes: Vec<String>,
    applied: bool,
) -> std::io::Result<Vec<Change>> {
    let context = Moves {
        moves,
        notes: &notes,
    };
    Ok(notes
        .iter()
        .filter_map(|note| {
            let to = context.after(note);
            let file = root.join(if applied { to } else { note });
            let text = std::fs::read_to_string(file).ok()?;
            Some(Change {
                content: rewrite(&text, note, &context)?,
                from: note.clone(),
                to: to.to_owned(),
            })
        })
        .collect())
}

/// 回傳改寫後的內容；不需要改時回傳 `None`。`note` 是這篇在改名前的路徑。
pub fn rewrite(source: &str, note: &str, moves: &Moves<'_>) -> Option<String> {
    let mut code = Vec::new();
    let mut edits = markdown_edits(source, note, moves, &mut code);
    edits.extend(wiki_edits(source, moves, &code));
    if edits.is_empty() {
        return None;
    }
    // 由後往前替換，位置才不會跑掉
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.0.start));
    let mut out = source.to_owned();
    let mut limit = source.len();
    for Edit(range, replacement) in edits {
        if range.end <= limit {
            limit = range.start;
            out.replace_range(range, &replacement);
        }
    }
    (out != source).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn run(source: &str, note: &str, from: &str, to: &str) -> Option<String> {
        let moves = [(from.to_owned(), to.to_owned())];
        let notes: Vec<String> = ["甲/舊.md", "甲/鄰.md", "首頁.md", "乙/同名.md"]
            .map(str::to_owned)
            .to_vec();
        rewrite(
            source,
            note,
            &Moves {
                moves: &moves,
                notes: &notes,
            },
        )
    }

    /// T20：改名與跨資料夾移動；BOM、CRLF、程式碼區塊不變。
    #[test]
    fn t20_rewrites_only_link_targets() {
        let source = "\u{feff}見 [[舊]]、[[舊#章|別名]]、[文](甲/%E8%88%8A.md#x \"題\")\r\n`[[舊]]`\r\n```\r\n[x](甲/舊.md)\r\n```\r\n| [[舊\\|表]] |\r\n| --- |\r\n\r\n[參]: 甲/舊.md\r\n外部 [e](https://x/舊.md) [[不相干]]\r\n";
        let expected = "\u{feff}見 [[新名]]、[[新名#章|別名]]、[文](乙/新名.md#x \"題\")\r\n`[[舊]]`\r\n```\r\n[x](甲/舊.md)\r\n```\r\n| [[新名\\|表]] |\r\n| --- |\r\n\r\n[參]: 乙/新名.md\r\n外部 [e](https://x/舊.md) [[不相干]]\r\n";
        assert_eq!(
            run(source, "首頁.md", "甲/舊.md", "乙/新名.md").as_deref(),
            Some(expected)
        );
        assert_eq!(run("沒有連結", "首頁.md", "甲/舊.md", "新.md"), None);
    }

    /// 被移動的筆記自己的相對連結仍指向原本的檔案。
    #[test]
    fn t20_moved_note_keeps_its_own_links() {
        let source = "[鄰](鄰.md) ![圖](../attachments/a%20b.png) [首](<../首頁.md>)";
        assert_eq!(
            run(source, "甲/舊.md", "甲/舊.md", "深/層/舊.md").as_deref(),
            Some("[鄰](../../甲/鄰.md) ![圖](../../attachments/a%20b.png) [首](<../../首頁.md>)")
        );
        // 同資料夾改名不影響它往外的連結
        assert_eq!(run(source, "甲/舊.md", "甲/舊.md", "甲/新.md"), None);
    }

    /// 新名稱撞到別的筆記時改用完整路徑。
    #[test]
    fn t20_ambiguous_names_use_full_path() {
        assert_eq!(
            run("[[舊]]", "首頁.md", "甲/舊.md", "甲/深/同名.md").as_deref(),
            Some("[[甲/深/同名]]")
        );
        assert_eq!(
            run("[[舊.md]]", "首頁.md", "甲/舊.md", "甲/新.md").as_deref(),
            Some("[[新.md]]")
        );
    }

    /// 先改名再規劃與改名前規劃的結果相同。
    #[test]
    fn cor13_plan_before_and_after_moving() {
        let dir = crate::testutil::TempDir::new("plan");
        std::fs::create_dir(dir.0.join("甲")).unwrap();
        std::fs::write(dir.0.join("甲/舊.md"), "[首](../首.md)").unwrap();
        std::fs::write(dir.0.join("首.md"), "[[舊]]").unwrap();
        let moves = [("甲/舊.md".to_owned(), "新.md".to_owned())];
        let before = plan(&dir.0, &moves).unwrap();
        std::fs::rename(dir.0.join("甲/舊.md"), dir.0.join("新.md")).unwrap();
        let mut after = plan_applied(&dir.0, &moves).unwrap();
        after.sort_by(|a, b| a.from.cmp(&b.from));
        let mut before = before;
        before.sort_by(|a, b| a.from.cmp(&b.from));
        assert_eq!(before, after);
        assert_eq!(after.len(), 2);
    }

    #[test]
    fn relative_paths() {
        assert_eq!(relative("", "a/b.md"), "a/b.md");
        assert_eq!(relative("a", "a/b.md"), "b.md");
        assert_eq!(relative("a/c", "a/b.md"), "../b.md");
        assert_eq!(relative("x/y", "z.md"), "../../z.md");
    }

    proptest! {
        /// 任意內容都不 panic；沒指到被改名檔案的內容原樣不動。
        #[test]
        fn cor13_never_panics(source in "(\\[|\\]|\\(|\\)|<|>|`|\\||#|舊|甲/|\\.md|\r\n| |a|%){0,60}") {
            if let Some(out) = run(&source, "首頁.md", "甲/舊.md", "乙/新.md") {
                prop_assert!(source.contains('舊') || source.contains('%'), "{source:?} -> {out:?}");
            }
        }
    }
}
