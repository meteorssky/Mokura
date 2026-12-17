//! 大綱與章節（COR-07）、連結擷取（COR-10）。以 CommonMark 解析，程式碼區塊內的內容不算。

use std::ops::Range;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::{frontmatter, links};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub title: String,
    /// 整個章節（標題行起，到下一個同級或更高級標題前）在原文中的位元組範圍
    pub range: Range<usize>,
}

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH
}

pub fn outline(source: &str) -> Vec<Heading> {
    let body = frontmatter::parse(source).1;
    let mut headings: Vec<Heading> = Vec::new();
    let mut current: Option<Heading> = None;
    for (event, range) in Parser::new_ext(&source[body..], options()).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                current = Some(Heading {
                    level: depth(level),
                    title: String::new(),
                    range: body + range.start..source.len(),
                });
            }
            Event::End(TagEnd::Heading(_)) => headings.extend(current.take()),
            Event::Text(text) | Event::Code(text) => {
                if let Some(heading) = &mut current {
                    heading.title.push_str(&text);
                }
            }
            _ => {}
        }
    }
    for index in 0..headings.len() {
        let level = headings[index].level;
        if let Some(next) = headings[index + 1..].iter().find(|h| h.level <= level) {
            headings[index].range.end = next.range.start;
        }
    }
    headings
}

fn depth(level: HeadingLevel) -> u8 {
    level as u8
}

/// 依標題文字找章節（先完全相符，再不分大小寫）
pub fn section<'a>(headings: &'a [Heading], title: &str) -> Option<&'a Heading> {
    let title = title.trim().trim_start_matches('#').trim();
    headings
        .iter()
        .find(|h| h.title.trim() == title)
        .or_else(|| {
            let lower = title.to_lowercase();
            headings
                .iter()
                .find(|h| h.title.trim().to_lowercase() == lower)
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteLink {
    /// `[[目標]]`
    Wiki(String),
    /// 相對路徑（已解碼）
    Relative(String),
}

/// 筆記指向的本機目標；外部網址與被封鎖的協定不列入。
pub fn note_links(source: &str) -> Vec<NoteLink> {
    let body = &source[frontmatter::parse(source).1..];
    let converted = links::preview_markdown(body);
    Parser::new_ext(&converted, options())
        .filter_map(|event| match event {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                match links::classify(&dest_url) {
                    links::Link::Wiki(target) => Some(NoteLink::Wiki(target)),
                    links::Link::Relative(path) => Some(NoteLink::Relative(path)),
                    links::Link::External(_) | links::Link::Blocked => None,
                }
            }
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// COR-07：層級與範圍；程式碼區塊與 front matter 內的 `#` 不算。
    #[test]
    fn cor07_outline_and_sections() {
        let source = "---\ntitle: # x\n---\n# 總\n前言\n## 甲 `code`\n```\n# 不是標題\n```\n### 細\n## 乙\n尾\n";
        let headings = outline(source);
        let titles: Vec<_> = headings
            .iter()
            .map(|h| (h.level, h.title.as_str()))
            .collect();
        assert_eq!(titles, [(1, "總"), (2, "甲 code"), (3, "細"), (2, "乙")]);
        let a = section(&headings, "## 甲 code").unwrap();
        assert_eq!(
            &source[a.range.clone()],
            "## 甲 `code`\n```\n# 不是標題\n```\n### 細\n"
        );
        assert_eq!(headings[0].range.end, source.len());
        assert!(section(&headings, "沒有").is_none());
        assert!(outline("\u{feff}# 有 BOM\n")[0].range.start == 3);
    }

    /// COR-10：wikilink 與相對連結；程式碼區塊、外部網址不算。
    #[test]
    fn cor10_extracts_local_links() {
        let source = "見 [[會議|紀錄]]、[b](sub/b%20c.md#x)、![圖](../attachments/a.png)\n`[[no]]`\n```\n[x](no.md)\n```\n[外](https://x.y) [壞](file:///c:/a)\n";
        assert_eq!(
            note_links(source),
            [
                NoteLink::Wiki("會議".into()),
                NoteLink::Relative("sub/b c.md".into()),
                NoteLink::Relative("../attachments/a.png".into()),
            ]
        );
    }

    /// DL-095 待重現（12）：內容以空行開頭、其後接 `---` 時，outline 會不會把 front matter 當成 setext 標題。
    /// 僅記錄重現結果，不修改行為。
    #[test]
    fn repro_dl095_outline_leading_blank_line_frontmatter() {
        let source = "\n---\ntitle: 假標題\nsource: agent\n---\n# 真正標題\n內文\n";
        let headings = outline(source);
        // 目前 frontmatter::parse 要求 `---` 在第一行，因此整段被當成內文，第二個 `---` 把 YAML 解析成 level 2 setext 標題。
        assert_eq!(headings.len(), 2, "{headings:?}");
        assert_eq!(headings[0].level, 2);
        assert!(headings[0].title.contains("title: 假標題"), "{headings:?}");
        assert_eq!(
            (headings[1].level, headings[1].title.as_str()),
            (1, "真正標題")
        );
    }
}
