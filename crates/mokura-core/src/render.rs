//! Web 預覽的渲染（COR-06、W5）：wikilink 前處理、Markdown 轉 HTML、連結改寫、HTML 過濾。
//!
//! 連結分類與路徑檢查沿用 [`crate::links`]，與桌面版是同一份規則（DL-003）。
//! 輸出不含腳本與任何會自動對外連線的資源：遠端圖片只顯示成連結。

use std::borrow::Cow;
use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::ops::Range;
use std::path::Path;

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

use crate::links::{self, Link};
use crate::{NotePath, frontmatter};

/// 預覽內指向另一篇筆記的連結前綴
pub const NOTE_PREFIX: &str = "#note=";

/// 提示區塊（E29）的類型與標題，桌面版共用
pub const ALERTS: [(&str, &str); 5] = [
    ("note", "註記"),
    ("tip", "提示"),
    ("important", "重要"),
    ("warning", "警告"),
    ("caution", "危險"),
];

pub struct Context<'a> {
    /// 目前筆記的路徑，用來解析相對連結
    pub note: &'a NotePath,
    /// 筆記庫中的筆記路徑，用來解析 wikilink
    pub notes: &'a [std::path::PathBuf],
    /// 附件網址前綴，例如 `/api/v1/files/`
    pub files: &'a str,
}

fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

impl Context<'_> {
    /// 相對路徑解析成筆記庫內路徑；超出筆記庫回傳 `None`
    fn local(&self, url: &str) -> Option<String> {
        let base = Path::new(self.note.folder());
        let path = links::resolve_local(base, Path::new(""), url)?;
        let path = NotePath::parse(&path.to_string_lossy().replace('\\', "/")).ok()?;
        Some(path.as_str().to_owned())
    }

    fn link(&self, url: &str) -> Option<String> {
        if url.starts_with('#') {
            return Some(url.to_owned());
        }
        match links::classify(url) {
            Link::External(url) => Some(url.to_owned()),
            Link::Wiki(target) => {
                let found = links::resolve_wiki(self.notes, Path::new(""), &target)?;
                let path = found.to_string_lossy().replace('\\', "/");
                Some(format!("{NOTE_PREFIX}{}", encode_path(&path)))
            }
            Link::Relative(_) => {
                let path = self.local(url)?;
                if crate::vault::is_note(Path::new(&path)) {
                    Some(format!("{NOTE_PREFIX}{}", encode_path(&path)))
                } else {
                    Some(format!("{}{}", self.files, encode_path(&path)))
                }
            }
            Link::Blocked => None,
        }
    }

    fn image(&self, url: &str) -> Option<String> {
        match links::classify(url) {
            Link::Relative(_) => Some(format!("{}{}", self.files, encode_path(&self.local(url)?))),
            _ => None,
        }
    }
}

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH
}

/// 標題的錨點：保留文字與數字，空白換成 `-`
fn slug(title: &str) -> String {
    title
        .trim()
        .chars()
        .filter_map(|c| match c {
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c.to_ascii_lowercase()),
            c if c.is_whitespace() => Some('-'),
            _ => None,
        })
        .collect()
}

/// 提示區塊開頭的 `[!類型]`：回傳類型、標題，以及要略過的事件數。
///
/// 判定與桌面版元件（`block_surface`）相同：標記原樣寫在引言第一段的第一行，且該行沒有別的字。
fn alert_marker(
    source: &str,
    events: &[(Event<'_>, Range<usize>)],
) -> Option<(&'static str, &'static str, usize)> {
    let [(Event::Start(Tag::Paragraph), _), rest @ ..] = events else {
        return None;
    };
    let mut line = String::new();
    let mut span: Option<Range<usize>> = None;
    for (index, (event, range)) in rest.iter().enumerate() {
        let skip = match event {
            Event::Text(text) => {
                line.push_str(text);
                span = Some(span.map_or(range.start, |span| span.start)..range.end);
                continue;
            }
            // 段落還有內容：保留段落開頭，略過標記與換行
            Event::SoftBreak | Event::HardBreak => index + 2,
            // 整段只有標記：連段落一起略過
            Event::End(TagEnd::Paragraph) => index + 2,
            _ => return None,
        };
        // 跳脫字元或字元參照寫的是字面文字，不是標記
        let span = span?;
        if source.get(..span.start)?.ends_with('\\') || source.get(span)? != line {
            return None;
        }
        let name = line.strip_prefix("[!")?.strip_suffix(']')?;
        let (kind, title) = ALERTS
            .iter()
            .find(|(kind, _)| kind.eq_ignore_ascii_case(name))?;
        return Some((kind, title, skip));
    }
    None
}

/// 把最外層的提示引言換成帶類別的標籤；巢狀在引言或清單內的維持原樣。
///
/// 類別值以 `token` 開頭，由 [`sanitize`] 換成正式名稱，筆記內的原始 HTML 猜不到。
fn mark_alerts<'a>(source: &'a str, token: &str) -> Vec<Event<'a>> {
    let parsed: Vec<_> = Parser::new_ext(source, options())
        .into_offset_iter()
        .collect();
    let mut out = Vec::with_capacity(parsed.len());
    let mut depth = 0usize;
    let mut alert = false;
    let mut index = 0;
    while index < parsed.len() {
        let event = &parsed[index].0;
        index += 1;
        match event {
            Event::Start(Tag::BlockQuote(_)) => {
                depth += 1;
                if depth == 1
                    && let Some((kind, title, skip)) = alert_marker(source, &parsed[index..])
                {
                    alert = true;
                    out.push(Event::Html(
                        format!(
                            "<blockquote class=\"{token}{kind}\">\n<p class=\"{token}title\">{title}</p>\n"
                        )
                        .into(),
                    ));
                    // 標記行之後若還有同一段的文字，要補回段落開頭
                    let continues = !matches!(parsed[index + skip - 1].0, Event::End(_));
                    index += skip;
                    if continues {
                        out.push(Event::Start(Tag::Paragraph));
                    }
                    continue;
                }
            }
            Event::Start(Tag::List(_)) => depth += 1,
            Event::End(TagEnd::List(_)) => depth -= 1,
            Event::End(TagEnd::BlockQuote(_)) => {
                depth -= 1;
                if depth == 0 && std::mem::take(&mut alert) {
                    out.push(Event::Html("</blockquote>\n".into()));
                    continue;
                }
            }
            _ => {}
        }
        out.push(event.clone());
    }
    out
}

fn events<'a>(
    source: &'a str,
    context: &Context<'_>,
    token: &str,
) -> (Vec<Event<'a>>, HashSet<String>) {
    let mut out: Vec<Event<'a>> = Vec::new();
    // 每個開啟中的連結或圖片要怎麼收尾
    let mut closing: Vec<Option<&'static str>> = Vec::new();
    for event in mark_alerts(source, token) {
        match event {
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => match context.link(&dest_url) {
                Some(url) => {
                    closing.push(None);
                    out.push(Event::Start(Tag::Link {
                        link_type,
                        dest_url: CowStr::from(url),
                        title,
                        id,
                    }));
                }
                // 不能點的連結只留文字
                None => {
                    closing.push(Some("</span>"));
                    out.push(Event::InlineHtml("<span class=\"blocked\">".into()));
                }
            },
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => match context.image(&dest_url) {
                Some(url) => {
                    closing.push(None);
                    out.push(Event::Start(Tag::Image {
                        link_type,
                        dest_url: CowStr::from(url),
                        title,
                        id,
                    }));
                }
                None => match links::classify(&dest_url) {
                    // 遠端圖片不載入，顯示為連結
                    Link::External(_) => {
                        closing.push(Some("</a>"));
                        out.push(Event::Start(Tag::Link {
                            link_type,
                            dest_url,
                            title,
                            id,
                        }));
                        out.push(Event::Text("遠端圖片：".into()));
                        if let Some(last) = closing.last_mut() {
                            *last = Some("link");
                        }
                    }
                    _ => {
                        closing.push(Some("</span>"));
                        out.push(Event::InlineHtml("<span class=\"blocked\">".into()));
                    }
                },
            },
            Event::End(end @ (TagEnd::Link | TagEnd::Image)) => match closing.pop().flatten() {
                None => out.push(Event::End(end)),
                Some("link") => out.push(Event::End(TagEnd::Link)),
                Some(html) => out.push(Event::InlineHtml(html.into())),
            },
            other => out.push(other),
        }
    }
    add_heading_ids(out)
}

fn add_heading_ids(mut events: Vec<Event<'_>>) -> (Vec<Event<'_>>, HashSet<String>) {
    let mut used: HashMap<String, usize> = HashMap::new();
    let mut generated: HashSet<String> = HashSet::new();
    for index in 0..events.len() {
        if !matches!(events[index], Event::Start(Tag::Heading { .. })) {
            continue;
        }
        let title: String = events[index + 1..]
            .iter()
            .take_while(|e| !matches!(e, Event::End(TagEnd::Heading(_))))
            .filter_map(|e| match e {
                Event::Text(text) | Event::Code(text) => Some(text.as_ref()),
                _ => None,
            })
            .collect();
        let base = slug(&title);
        if base.is_empty() {
            continue;
        }
        let count = used.entry(base.clone()).or_default();
        let anchor = if *count == 0 {
            base
        } else {
            format!("{base}-{count}")
        };
        *count += 1;
        generated.insert(anchor.clone());
        if let Event::Start(Tag::Heading { id, .. }) = &mut events[index] {
            *id = Some(CowStr::from(anchor));
        }
    }
    (events, generated)
}

fn is_safe_attachment_url(value: &str, files: &str) -> bool {
    let Some(rest) = value.strip_prefix(files) else {
        return false;
    };
    if rest.contains('?') {
        return false;
    }
    let path_part = rest.split('#').next().unwrap_or_default();
    let decoded = links::decode(path_part);
    NotePath::parse(&decoded).is_ok()
}

fn sanitize(html: &str, files: &str, heading_ids: HashSet<String>, token: &str) -> String {
    let files = files.to_owned();
    let token = token.to_owned();
    let mut builder = ammonia::Builder::default();
    builder
        // 影像地圖的連結不經過下面的 `a` 規則
        .rm_tags(["area", "map"])
        .add_tags(["input"])
        .add_tag_attributes("input", ["checked", "disabled", "type"])
        .add_tag_attributes("code", ["class"])
        .add_tag_attributes("span", ["class"])
        .add_tag_attributes("blockquote", ["class"])
        .add_tag_attributes("p", ["class"])
        .add_generic_attributes(["id"])
        .id_prefix(None)
        .url_schemes(HashSet::from(["http", "https", "mailto"]))
        .link_rel(Some("noopener noreferrer"))
        .attribute_filter(move |element, attribute, value| {
            if attribute == "id" {
                let is_heading = matches!(element, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
                    && heading_ids.contains(value);
                if is_heading || value.starts_with("user-content-") {
                    return Some(Cow::Borrowed(value));
                }
                return Some(Cow::Owned(format!("user-content-{value}")));
            }
            // 引言與段落的類別只有本程式產生的提示區塊能用
            if attribute == "class" && matches!(element, "blockquote" | "p") {
                let name = value.strip_prefix(&token)?;
                return match element {
                    "p" => (name == "title").then_some(Cow::Borrowed("alert-title")),
                    _ => ALERTS
                        .iter()
                        .any(|(kind, _)| *kind == name)
                        .then(|| Cow::Owned(format!("alert alert-{name}"))),
                };
            }
            let keep = match (element, attribute) {
                // 只有本服務的附件能自動載入，且不得含穿越或百分號編碼逃逸
                ("img", "src") => is_safe_attachment_url(value, &files),
                ("img", "srcset") => false,
                ("a", "href") => {
                    value.starts_with('#')
                        || is_safe_attachment_url(value, &files)
                        || matches!(links::classify(value), Link::External(_))
                }
                ("input", "type") => value == "checkbox",
                _ => true,
            };
            keep.then_some(Cow::Borrowed(value))
        })
        .set_tag_attribute_value("input", "disabled", "");
    builder.clean(html).to_string()
}

fn has_external_href(attrs: &str) -> bool {
    let mut rest = attrs.trim_start();
    while !rest.is_empty() {
        let split = rest
            .find(|c: char| c == '=' || c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let name = &rest[..split];
        rest = rest[split..].trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            let value = if let Some(quoted) = after_eq.strip_prefix('"') {
                let end = quoted.find('"').unwrap_or(quoted.len());
                rest = quoted[end..].trim_start_matches('"').trim_start();
                &quoted[..end]
            } else {
                let end = after_eq
                    .find(|c: char| c.is_ascii_whitespace())
                    .unwrap_or(after_eq.len());
                rest = after_eq[end..].trim_start();
                &after_eq[..end]
            };
            if name.eq_ignore_ascii_case("href") {
                let lower = value.to_ascii_lowercase();
                if lower.starts_with("http://") || lower.starts_with("https://") {
                    return true;
                }
            }
        }
    }
    false
}

/// 僅針對實質含有 `href="http..."` 的 `<a>` 起始標籤補上 `target="_blank"`，
/// 不受屬性排列順序影響。
fn add_target_blank(html: &str) -> String {
    let mut out = String::with_capacity(html.len() + 32);
    let mut cursor = 0;
    while let Some(rel) = html[cursor..].find("<a ") {
        let start = cursor + rel;
        out.push_str(&html[cursor..start + 3]);
        let rest = &html[start + 3..];
        let mut in_quotes = false;
        let mut tag_end = rest.len();
        for (idx, b) in rest.bytes().enumerate() {
            match b {
                b'"' => in_quotes = !in_quotes,
                b'>' if !in_quotes => {
                    tag_end = idx;
                    break;
                }
                _ => {}
            }
        }
        let attrs = &rest[..tag_end];
        if has_external_href(attrs) {
            out.push_str("target=\"_blank\" ");
        }
        out.push_str(attrs);
        cursor = start + 3 + tag_end;
    }
    out.push_str(&html[cursor..]);
    out
}

pub fn to_html(source: &str, context: &Context<'_>) -> String {
    to_html_with_warning(source, context).0
}

pub fn to_html_with_warning(source: &str, context: &Context<'_>) -> (String, Option<String>) {
    let (matter, body_start) = frontmatter::parse(source);
    let html = body_to_html(&source[body_start..], context);
    (html, matter.error)
}

/// 渲染已知不含 front matter 的 Markdown 本文（供短記錄單則預覽共用）
pub fn body_to_html(body: &str, context: &Context<'_>) -> String {
    let converted = links::preview_markdown(body);
    // 每次渲染不同的隨機前綴，筆記內容無法事先寫出
    let token = format!("mk{:016x}-", RandomState::new().build_hasher().finish());
    let (ev, heading_ids) = events(&converted, context, &token);
    let mut out = String::with_capacity(converted.len() * 2);
    html::push_html(&mut out, ev.into_iter());
    let clean = sanitize(&out, context.files, heading_ids, &token);
    add_target_blank(&clean)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SAMPLE: &str = include_str!("../samples/preview.md");

    fn render(source: &str) -> String {
        let note = NotePath::parse("樣本/preview.md").unwrap();
        let notes = [PathBuf::from("目標.md"), PathBuf::from("樣本/sub/內.md")];
        to_html(
            source,
            &Context {
                note: &note,
                notes: &notes,
                files: "/api/v1/files/",
            },
        )
    }

    /// DEC-05、COR-06：樣本中「應顯示什麼」逐項比對。
    #[test]
    fn cor06_sample_shows_expected_elements() {
        let html = render(SAMPLE);
        for expected in [
            "<h1 id=\"標題一\">標題一</h1>",
            "<h2 id=\"標題二\">",
            "<strong>粗體</strong>",
            "<em>斜體</em>",
            "<del>刪除線</del>",
            "<code>行內程式</code>",
            "<ol>",
            "type=\"checkbox\"",
            "<blockquote>",
            "<table>",
            "[[程式碼內不是連結]]",
            "<hr>",
            // wikilink 解析成筆記連結；找不到的只留文字
            "href=\"#note=%E7%9B%AE%E6%A8%99.md\"",
            "<span class=\"blocked\">不存在的筆記</span>",
            ">別名</a>",
            "href=\"#note=%E6%A8%A3%E6%9C%AC/sub/%E5%85%A7.md\"",
            "href=\"/api/v1/files/%E6%A8%A3%E6%9C%AC/attachments/a.pdf\"",
            "href=\"#%E6%A8%99%E9%A1%8C%E4%BA%8C\"",
            "src=\"/api/v1/files/%E6%A8%A3%E6%9C%AC/attachments/pic.png\"",
            "%E5%9C%96%202.png",
            "遠端圖片：",
            "<a target=\"_blank\" href=\"https://example.com/page\"",
            "href=\"mailto:a@b.c\"",
            "帶樣式的區塊",
        ] {
            assert!(html.contains(expected), "缺少 {expected}\n{html}");
        }
    }

    /// W5、T30：惡意與會連外的內容全部被擋。
    #[test]
    fn cor06_sample_blocks_scripts_and_remote_loads() {
        let html = render(SAMPLE).to_ascii_lowercase();
        for forbidden in [
            "<script",
            "alert(",
            "onerror",
            "onclick",
            "javascript:",
            "file:",
            "c:/",
            "<iframe",
            "<style",
            "style=",
            "<form",
            "type=\"text\"",
            "secret",
            "src=\"http",
            "src=\"x\"",
            "action=",
            "<area",
            "<map",
        ] {
            assert!(!html.contains(forbidden), "不該出現 {forbidden}\n{html}");
        }
        // 唯一會自動載入的是本服務的附件
        for source in html.split("src=\"").skip(1) {
            assert!(source.starts_with("/api/v1/files/"), "{source}");
        }
    }

    #[test]
    fn heading_ids_are_unique() {
        let html = render("# A b\n# a b\n# !!\n");
        assert!(html.contains("id=\"a-b\"") && html.contains("id=\"a-b-1\""));
        assert!(html.contains("<h1>!!</h1>"));
    }

    /// E29、T36：五種類型、大小寫、巢狀內容。
    #[test]
    fn e29_alerts_get_title_and_class() {
        for (kind, title) in ALERTS {
            for name in [kind.to_owned(), kind.to_uppercase()] {
                let html = render(&format!("> [!{name}]\n> 內文\n"));
                assert_eq!(
                    html,
                    format!(
                        "<blockquote class=\"alert alert-{kind}\">\n<p class=\"alert-title\">{title}</p>\n<p>內文</p>\n</blockquote>\n"
                    ),
                );
            }
        }
        let html = render("> [!Note]  \r\n>\r\n> - [[目標]]\r\n>\r\n> > 內層\r\n\r\n> 一般\r\n");
        for expected in [
            "alert alert-note",
            "<li>",
            "href=\"#note=",
            "<blockquote>\n<p>內層",
        ] {
            assert!(html.contains(expected), "缺少 {expected}\n{html}");
        }
        assert!(!html.contains("[!"), "{html}");
        assert!(
            html.contains("</blockquote>\n<blockquote>\n<p>一般"),
            "{html}"
        );
        // 只有標記也算
        assert!(render("> [!TIP]\n").contains("alert alert-tip"));
    }

    /// E29、T36：其他寫法照一般引言。
    #[test]
    fn e29_other_forms_stay_blockquotes() {
        for source in [
            "> [!UNKNOWN]\n> x\n",
            "> [!NOTE] 自訂標題\n> x\n",
            "> [!NOTE]- \n> x\n",
            "> [!NOTE]**粗**\n",
            "> \\[!NOTE]\n> x\n",
            "> [!NOTE\\]\n> x\n",
            "> &#91;!NOTE]\n> x\n",
            "> 前文\n> [!NOTE]\n",
            "> > [!NOTE]\n> > x\n",
            "- > [!NOTE]\n  > x\n",
            "> `[!NOTE]`\n",
        ] {
            let html = render(source);
            assert!(html.contains("<blockquote>"), "{source:?}\n{html}");
            assert!(!html.contains("class=\"alert"), "{source:?}\n{html}");
        }
    }

    /// E29、W5：原始 HTML 不能借提示區塊帶入類別或樣式，區塊內的過濾規則不變。
    #[test]
    fn e29_raw_html_gets_no_class_or_style() {
        let html = render(concat!(
            "<blockquote class=\"alert alert-caution\" style=\"color:red\">a</blockquote>\n",
            "<p class=\"alert-title\" style=\"x\">b</p>\n",
            "<blockquote class=\"mk0000000000000000-note\">c</blockquote>\n",
            "<div class=\"alert\">d</div>\n",
            "\n",
            "> [!NOTE]\n",
            "> <p class=\"evil\" style=\"x\" onclick=\"y()\">e</p>\n",
            "> <script>alert(1)</script>\n",
            "> <img src=\"https://example.com/a.png\">\n",
            "> ![圖](https://example.com/b.png)\n",
        ));
        // 唯一的類別是本程式產生的那一組
        assert_eq!(
            html.matches("class=").count(),
            2,
            "只有真正的提示區塊與標題\n{html}"
        );
        assert!(
            html.contains("<blockquote class=\"alert alert-note\">"),
            "{html}"
        );
        for forbidden in ["style=", "onclick", "<script", "src=\"http", "mk0"] {
            assert!(!html.contains(forbidden), "不該出現 {forbidden}\n{html}");
        }
    }

    proptest::proptest! {
        /// 任意輸入都不會產生腳本或事件屬性
        #[test]
        fn cor06_no_script_survives(input in "(<|>|script|img |src=|on|=|\"|'|a |href=|javascript:|\\[|\\]|\\(|\\)|!| |\n|https://x){0,60}") {
            let html = render(&input).to_ascii_lowercase();
            proptest::prop_assert!(!html.contains("<script"));
            for tag in html.split('<').skip(1) {
                let tag = tag.split('>').next().unwrap_or_default();
                proptest::prop_assert!(!tag.contains(" on"), "{}", tag);
                proptest::prop_assert!(!tag.contains("href=\"javascript"), "{}", tag);
                proptest::prop_assert!(!tag.contains("src=\"http"), "{}", tag);
            }
        }
    }

    /// M3：封鎖附件網址 %2e%2e 穿越、強制移除惡意 target、外部連結固定 target=_blank，並為任意 id 加上前綴。
    #[test]
    fn m3_sanitize_hardens_links_targets_and_ids() {
        let evil = concat!(
            "<a href=\"/api/v1/files/%2e%2e/secrets\">x</a>\n",
            "<a href=\"/api/v1/files/../tokens\">y</a>\n",
            "<img src=\"/api/v1/files/%2e%2e/a.png\">\n",
            "<a target=\"_top\" title=\"&gt;\" href=\"https://example.com\">ext</a>\n",
            "<a href=\"#標題\" target=\"_top\">loc</a>\n",
            "<div id=\"csrf\">d</div><a id=\"標題\">a</a>\n",
            // 空行結束 HTML 區塊，下一行才是 Markdown 標題
            "\n",
            "# 標題\n"
        );
        let html = render(evil);
        assert!(!html.contains("/api/v1/files/"), "{html}");
        assert!(!html.contains("target=\"_top\""), "{html}");
        assert!(
            html.contains("<a target=\"_blank\"") && html.contains("href=\"https://example.com\""),
            "{html}"
        );
        assert!(html.contains("id=\"user-content-csrf\""), "{html}");
        assert!(html.contains("<h1 id=\"標題\">標題</h1>"), "{html}");
        assert!(html.contains("<a id=\"user-content-標題\""), "{html}");
    }
}
