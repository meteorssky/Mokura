//! 首頁：資料夾與紙張預覽卡片（DL-068、DL-071）。本機／連線模式共用。
//! 預覽不連網：只讀取筆記庫內的本機圖片，遠端圖片一律不載入。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use mokura_core::frontmatter;
use mokura_core::links;

use crate::theme::Palette;
use crate::ui;

const RECENT: usize = 8;
const PREVIEW_TAGS: usize = 3;
const FOLDER_SHEETS: usize = 3;
pub const MAX_CONCURRENT_PREVIEWS: usize = 4;
/// 一次首頁最多讀幾篇做預覽（與 Web 版相同），避免大資料夾用掉服務端的每分鐘請求額度
const MAX_PREVIEWS: usize = 48;

#[derive(Clone)]
pub struct HomeItem {
    pub path: String,
    pub title: String,
    pub modified: i64,
    pub tags: Vec<String>,
    pub stamp: String,
}

#[derive(Clone, Default)]
pub struct HomePreview {
    pub stamp: String,
    pub excerpt: String,
    pub image: Option<Arc<Image>>,
}

type OpenNoteHandler = Box<dyn Fn(&String, &mut Window, &mut App)>;
type OpenFolderHandler = Box<dyn Fn(&String, &mut Window, &mut App)>;
type ClickAction = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub struct HomeActions {
    pub open_note: OpenNoteHandler,
    pub open_folder: OpenFolderHandler,
    pub create_note: ClickAction,
    pub quick_open: ClickAction,
}

pub fn image_format_for_path(path: &str) -> Option<ImageFormat> {
    match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

fn strip_frontmatter(content: &str) -> &str {
    let offset = frontmatter::parse(content).1;
    content.get(offset..).unwrap_or(content)
}

fn strip_markdown_link_syntax(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // ![[target|alias]] or [[target|alias]]
        let is_wiki_img =
            i + 2 < chars.len() && chars[i] == '!' && chars[i + 1] == '[' && chars[i + 2] == '[';
        let is_wiki = i + 1 < chars.len() && chars[i] == '[' && chars[i + 1] == '[';
        if is_wiki_img || is_wiki {
            let start = i + if is_wiki_img { 3 } else { 2 };
            if let Some(end_rel) = chars[start..].windows(2).position(|w| w == [']', ']']) {
                let inner: String = chars[start..start + end_rel].iter().collect();
                let display = inner
                    .split_once('|')
                    .map(|(_, alias)| alias)
                    .unwrap_or(&inner);
                out.push_str(display);
                i = start + end_rel + 2;
                continue;
            }
        }
        // ![alt](url) or [text](url)
        let is_md_img = i + 1 < chars.len() && chars[i] == '!' && chars[i + 1] == '[';
        let is_md_link = chars[i] == '[';
        if is_md_img || is_md_link {
            let start = i + if is_md_img { 2 } else { 1 };
            if let Some(close_bracket_rel) = chars[start..].iter().position(|&c| c == ']') {
                let after_bracket = start + close_bracket_rel + 1;
                if after_bracket < chars.len()
                    && chars[after_bracket] == '('
                    && let Some(close_paren_rel) =
                        chars[after_bracket + 1..].iter().position(|&c| c == ')')
                {
                    let label: String = chars[start..start + close_bracket_rel].iter().collect();
                    out.push_str(&label);
                    i = after_bracket + 1 + close_paren_rel + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// 擷取 Markdown 圖像語法中的 URL（支援 `![alt](url)` 與 `![[target]]`）
fn extract_image_urls(line: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut rest = line;
    while let Some(pos) = rest.find("![") {
        rest = &rest[pos + 2..];
        if let Some(wiki) = rest.strip_prefix('[') {
            if let Some(end) = wiki.find("]]") {
                let target = wiki[..end].split('|').next().unwrap_or("").trim();
                if !target.is_empty() {
                    urls.push(target.to_owned());
                }
                rest = &wiki[end + 2..];
            }
        } else if let Some(close_bracket) = rest.find("](") {
            let after = &rest[close_bracket + 2..];
            if let Some(close_paren) = after.find(')') {
                let mut raw = after[..close_paren].trim();
                if let Some(stripped) = raw.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
                    raw = stripped.trim();
                } else if let Some((first, _)) = raw.split_once(char::is_whitespace) {
                    raw = first;
                }
                if !raw.is_empty() {
                    urls.push(raw.to_owned());
                }
                rest = &after[close_paren + 1..];
            }
        }
    }
    urls
}

/// 去掉 front matter 與 Markdown 標記取出純文字摘要，同時依安全檢查找出第一張本機圖片
pub fn extract_preview(
    content: &str,
    mut resolve_local_image: impl FnMut(&str) -> Option<String>,
) -> (String, Option<String>) {
    let normalized = content
        .strip_prefix('\u{feff}')
        .unwrap_or(content)
        .replace("\r\n", "\n");
    let body = strip_frontmatter(&normalized);

    let mut image: Option<String> = None;
    let mut in_fence = false;
    let mut lines = Vec::new();

    for raw_line in body.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && image.is_none() {
            for candidate in extract_image_urls(raw_line) {
                if let Some(resolved) = resolve_local_image(&candidate) {
                    image = Some(resolved);
                    break;
                }
            }
        }
        if trimmed.is_empty() {
            continue;
        }
        if !in_fence
            && trimmed.len() >= 3
            && (trimmed.chars().all(|c| c == '-')
                || trimmed.chars().all(|c| c == '*')
                || trimmed.chars().all(|c| c == '_'))
        {
            continue;
        }

        let cleaned = if in_fence {
            trimmed.to_owned()
        } else {
            let mut s = strip_markdown_link_syntax(raw_line);
            let t = s.trim_start();
            // 標題前綴 `# `
            let stripped_heading = t.trim_start_matches('#');
            if stripped_heading.len() < t.len() && stripped_heading.starts_with(' ') {
                s = stripped_heading.trim_start().to_owned();
            } else {
                s = t.to_owned();
            }
            if let Some(after_quote) = s.strip_prefix('>') {
                s = after_quote.trim_start().to_owned();
            }
            // 清單前綴 `- `, `* `, `+ `, `1. `, `- [ ] `
            if let Some(rest) = s
                .strip_prefix("- [ ] ")
                .or_else(|| s.strip_prefix("- [x] "))
                .or_else(|| s.strip_prefix("- [X] "))
                .or_else(|| s.strip_prefix("- "))
                .or_else(|| s.strip_prefix("* "))
                .or_else(|| s.strip_prefix("+ "))
            {
                s = rest.to_owned();
            } else if let Some((num, rest)) = s.split_once(". ")
                && !num.is_empty()
                && num.chars().all(|c| c.is_ascii_digit())
            {
                s = rest.to_owned();
            }
            s.replace(['`', '*', '_', '~'], "")
        };
        let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            lines.push(collapsed);
            if lines.len() >= 6 {
                break;
            }
        }
    }

    let excerpt: String = lines.join("\n").chars().take(240).collect();
    (excerpt, image)
}

/// 連線模式用：把筆記內的相對路徑解析為安全的筆記庫路徑（遠端網址與越界一律回傳 `None`）
pub fn resolve_remote_image(note_path: &str, url: &str) -> Option<String> {
    let base = Path::new(note_path).parent().unwrap_or(Path::new(""));
    let target = links::resolve_local(base, Path::new(""), url)?;
    let path = target.to_string_lossy().replace('\\', "/");
    image_format_for_path(&path)?;
    Some(path)
}

/// 本機模式用：把筆記內的相對路徑解析為安全的磁碟檔案路徑（遠端網址、越界與符號連結一律回傳 `None`）
pub fn resolve_local_image(vault_root: &Path, note_path: &Path, url: &str) -> Option<PathBuf> {
    let base = note_path.parent()?;
    let target = links::resolve_local_file(base, vault_root, url)?;
    let path_str = target.to_string_lossy();
    image_format_for_path(&path_str)?;
    Some(target)
}

fn title_of(item: &HomeItem) -> String {
    if !item.title.is_empty() {
        return item.title.clone();
    }
    let file = item.path.rsplit('/').next().unwrap_or(&item.path);
    file.strip_suffix(".md")
        .or_else(|| file.strip_suffix(".markdown"))
        .unwrap_or(file)
        .to_owned()
}

fn ago(seconds: i64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let elapsed = now.saturating_sub(seconds);
    if elapsed < 60 {
        "剛剛".to_owned()
    } else if elapsed < 3600 {
        format!("{} 分鐘前", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("{} 小時前", elapsed / 3600)
    } else if elapsed < 86_400 * 7 {
        format!("{} 天前", elapsed / 86_400)
    } else {
        let days = elapsed / 86_400;
        format!("{days} 天前")
    }
}

struct FolderNode {
    subfolders: BTreeMap<String, ()>,
    notes: Vec<HomeItem>,
}

fn build_folder_view(items: &[HomeItem], folder: &str) -> FolderNode {
    let mut subfolders = BTreeMap::new();
    let mut notes = Vec::new();
    for item in items {
        let Some(rest) = item.path.strip_prefix(folder) else {
            continue;
        };
        if let Some((dir, _)) = rest.split_once('/') {
            subfolders.insert(dir.to_owned(), ());
        } else {
            notes.push(item.clone());
        }
    }
    notes.sort_by_key(|a| std::cmp::Reverse(a.modified));
    FolderNode { subfolders, notes }
}

/// 算出目前首頁畫面真正需要預覽的筆記（最多最近 8 篇 + 每個直接子資料夾最新 1 篇 + 本層筆記），已去重
pub fn visible_preview_targets(items: &[HomeItem], folder: &str) -> Vec<HomeItem> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut push = |item: &HomeItem| {
        if seen.insert(item.path.clone()) {
            out.push(item.clone());
        }
    };

    let mut newest = items.to_vec();
    newest.sort_by_key(|a| std::cmp::Reverse(a.modified));
    if folder.is_empty() {
        for item in newest.iter().take(RECENT) {
            push(item);
        }
    }
    let node = build_folder_view(items, folder);
    for sub in node.subfolders.keys() {
        let prefix = format!("{folder}{sub}/");
        if let Some(top) = newest.iter().find(|item| item.path.starts_with(&prefix)) {
            push(top);
        }
    }
    for item in &node.notes {
        push(item);
    }
    out.truncate(MAX_PREVIEWS);
    out
}

fn paper_surface(pal: &Palette) -> Hsla {
    if pal.is_dark {
        // 深色模式紙張不可使用刺眼的純白
        Hsla::from(rgb(0x1d212b))
    } else {
        pal.bg_elevated
    }
}

fn flap_colors(pal: &Palette) -> (Hsla, Hsla) {
    if pal.is_dark {
        (Hsla::from(rgba(0x1b1f29dc)), Hsla::from(rgba(0xffffff18)))
    } else {
        (Hsla::from(rgba(0xf8f9fbd6)), Hsla::from(rgba(0xffffffa0)))
    }
}

fn columns_for_width(workspace_width: Pixels) -> usize {
    if workspace_width >= px(920.) {
        4
    } else if workspace_width >= px(680.) {
        3
    } else if workspace_width >= px(460.) {
        2
    } else {
        1
    }
}

pub fn home_view(
    items: &[HomeItem],
    folder: &str,
    previews: &HashMap<String, HomePreview>,
    workspace_width: Pixels,
    pal: &Palette,
    actions: HomeActions,
) -> Div {
    let mut newest = items.to_vec();
    newest.sort_by_key(|a| std::cmp::Reverse(a.modified));
    let node = build_folder_view(items, folder);
    let inside_count = items.iter().filter(|i| i.path.starts_with(folder)).count();
    let folder_names: Vec<String> = node.subfolders.keys().cloned().collect();
    let cols = columns_for_width(workspace_width);
    let paper_bg = paper_surface(pal);
    let (flap_bg, flap_border) = flap_colors(pal);

    let open_note = std::rc::Rc::new(actions.open_note);
    let open_folder = std::rc::Rc::new(actions.open_folder);

    let note_card = |id_prefix: &'static str, index: usize, item: &HomeItem| {
        let where_text = item
            .path
            .strip_prefix(folder)
            .unwrap_or(&item.path)
            .rsplit_once('/')
            .map(|(dir, _)| dir.replace('/', " › "))
            .unwrap_or_default();
        let title = title_of(item);
        let preview = previews.get(&item.path);
        let excerpt = preview.map(|p| p.excerpt.as_str()).unwrap_or("");
        let image = preview.and_then(|p| p.image.clone());
        let path = item.path.clone();
        let open_note = open_note.clone();

        div()
            .id((id_prefix, index))
            .h(px(210.))
            .p_4()
            .rounded(px(14.))
            .border_1()
            .border_color(pal.border_subtle)
            .bg(paper_bg)
            .cursor_pointer()
            .hover(|s| s.border_color(pal.accent).bg(pal.bg_hover))
            .flex()
            .flex_col()
            .gap_2()
            .overflow_hidden()
            .on_click(move |_, window, cx| open_note(&path, window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .overflow_hidden()
                    .when(!where_text.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(where_text),
                        )
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(title),
                    )
                    .when(!excerpt.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .overflow_hidden()
                                .child(excerpt.to_owned()),
                        )
                    })
                    .when_some(image, |col, image| {
                        col.child(
                            div()
                                .w_full()
                                .h(px(66.))
                                .rounded(px(6.))
                                .overflow_hidden()
                                .border_1()
                                .border_color(pal.border_subtle)
                                .bg(pal.bg_subtle)
                                .child(
                                    img(ImageSource::from(image))
                                        .w_full()
                                        .h_full()
                                        .object_fit(ObjectFit::Cover),
                                ),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(18.))
                            .bg(gpui_kit::linear_gradient(
                                180.,
                                gpui_kit::linear_color_stop(paper_bg.opacity(0.), 0.),
                                gpui_kit::linear_color_stop(paper_bg, 1.),
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(pal.text_muted)
                    .child(ago(item.modified))
                    .children(item.tags.iter().take(PREVIEW_TAGS).map(|tag| {
                        div()
                            .px(px(6.))
                            .rounded_full()
                            .bg(pal.bg_hover)
                            .text_color(pal.text_muted)
                            .child(tag.clone())
                    })),
            )
    };

    let folder_card = |index: usize, name: &str| {
        let sub_path = format!("{folder}{name}/");
        let within: Vec<&HomeItem> = newest
            .iter()
            .filter(|item| item.path.starts_with(&sub_path))
            .collect();
        let sheet_count = within.len().clamp(1, FOLDER_SHEETS);
        let top_note = within.first().copied();
        let top_title = top_note
            .map(title_of)
            .unwrap_or_else(|| "空資料夾".to_owned());
        let top_preview = top_note.and_then(|n| previews.get(&n.path));
        let top_excerpt = top_preview.map(|p| p.excerpt.as_str()).unwrap_or("");
        let top_image = top_preview.and_then(|p| p.image.clone());
        let open_folder = open_folder.clone();
        let target_folder = sub_path.clone();

        let mut sheets_container = div().relative().flex_1().min_h_0().mx(px(10.)).mt(px(10.));
        if sheet_count >= 3 {
            sheets_container = sheets_container.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(10.))
                    .right(px(10.))
                    .bottom(px(-10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(pal.border_subtle)
                    .bg(paper_bg.opacity(0.75)),
            );
        }
        if sheet_count >= 2 {
            sheets_container = sheets_container.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left(px(5.))
                    .right(px(5.))
                    .bottom(px(-12.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(pal.border_subtle)
                    .bg(paper_bg.opacity(0.9)),
            );
        }
        sheets_container = sheets_container.child(
            div()
                .absolute()
                .top(px(8.))
                .left_0()
                .right_0()
                .bottom(px(-14.))
                .p(px(10.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border_subtle)
                .bg(paper_bg)
                .flex()
                .flex_col()
                .gap(px(4.))
                .overflow_hidden()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(top_title),
                )
                .when(!top_excerpt.is_empty(), |col| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .overflow_hidden()
                            .child(top_excerpt.to_owned()),
                    )
                })
                .when_some(top_image, |col, image| {
                    col.child(
                        div()
                            .w_full()
                            .h(px(40.))
                            .rounded(px(4.))
                            .overflow_hidden()
                            .child(
                                img(ImageSource::from(image))
                                    .w_full()
                                    .h_full()
                                    .object_fit(ObjectFit::Cover),
                            ),
                    )
                }),
        );

        div()
            .id(("home-folder", index))
            .relative()
            .h(px(210.))
            .pt(px(12.))
            .cursor_pointer()
            .flex()
            .flex_col()
            .on_click(move |_, window, cx| open_folder(&target_folder, window, cx))
            .child(
                // 檔案夾左上頁籤
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(76.))
                    .h(px(18.))
                    .rounded_t(px(8.))
                    .border_1()
                    .border_b_0()
                    .border_color(pal.border_subtle)
                    .bg(pal.bg_hover),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .rounded_tr(px(14.))
                    .rounded_b(px(14.))
                    .border_1()
                    .border_color(pal.border_subtle)
                    .bg(pal.bg_hover)
                    .hover(|s| s.border_color(pal.accent))
                    .overflow_hidden()
                    .child(sheets_container)
                    .child(
                        div()
                            .px_3()
                            .py(px(10.))
                            .border_t_1()
                            .border_color(flap_border)
                            .bg(flap_bg)
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(ui::icon("icons/folder.svg", px(14.), pal.accent))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_sm()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text_primary)
                                            .child(name.to_owned()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(format!("{} 篇筆記", within.len())),
                            ),
                    ),
            )
    };

    let parts: Vec<&str> = folder.split('/').filter(|s| !s.is_empty()).collect();
    let mut crumbs = div().flex().flex_wrap().items_center().gap_2().text_xs();
    let crumb_click = open_folder.clone();
    crumbs = crumbs.child(if folder.is_empty() {
        div()
            .text_color(pal.text_primary)
            .font_weight(FontWeight::SEMIBOLD)
            .child("首頁")
            .into_any_element()
    } else {
        div()
            .id("crumb-root")
            .text_color(pal.text_muted)
            .cursor_pointer()
            .hover(|s| s.text_color(pal.accent))
            .on_click(move |_, window, cx| crumb_click(&String::new(), window, cx))
            .child("首頁")
            .into_any_element()
    });
    for (idx, part) in parts.iter().enumerate() {
        let target = format!("{}/", parts[..=idx].join("/"));
        let is_current = target == folder;
        let crumb_click = open_folder.clone();
        crumbs = crumbs
            .child(div().text_color(pal.text_muted).child("›"))
            .child(if is_current {
                div()
                    .text_color(pal.text_primary)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child((*part).to_owned())
                    .into_any_element()
            } else {
                div()
                    .id(("crumb", idx))
                    .text_color(pal.text_muted)
                    .cursor_pointer()
                    .hover(|s| s.text_color(pal.accent))
                    .on_click(move |_, window, cx| crumb_click(&target, window, cx))
                    .child((*part).to_owned())
                    .into_any_element()
            });
    }

    let heading = parts.last().copied().unwrap_or("Mokura").to_owned();
    let subtitle = if items.is_empty() {
        "還沒有筆記。按「新增筆記」開始。".to_owned()
    } else {
        format!("{inside_count} 篇筆記・{} 個資料夾", folder_names.len())
    };

    let section = |title: &'static str, icon_path: &'static str, cards: Vec<AnyElement>| {
        (!cards.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_secondary)
                        .child(ui::icon(icon_path, px(14.), pal.text_secondary))
                        .child(title),
                )
                .child(div().grid().grid_cols(cols as u16).gap_4().children(cards))
        })
    };

    let recent_section = if folder.is_empty() {
        section(
            "最近修改",
            "icons/gallery-vertical-end.svg",
            newest
                .iter()
                .take(RECENT)
                .enumerate()
                .map(|(i, item)| note_card("home-recent", i, item).into_any_element())
                .collect(),
        )
    } else {
        None
    };

    let folder_section = section(
        "資料夾",
        "icons/folder.svg",
        folder_names
            .iter()
            .enumerate()
            .map(|(i, name)| folder_card(i, name).into_any_element())
            .collect(),
    );

    let notes_section = section(
        "筆記",
        "icons/file-text.svg",
        node.notes
            .iter()
            .enumerate()
            .map(|(i, item)| note_card("home-note", i, item).into_any_element())
            .collect(),
    );

    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(pal.bg_surface)
        .child(
            div()
                .id("home-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_6()
                .child(
                    div()
                        .id("home-page")
                        .max_w(px(1080.))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .gap_6()
                        .child(crumbs)
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_end()
                                .justify_between()
                                .gap_4()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .text_2xl()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.text_primary)
                                                .child(heading),
                                        )
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(pal.text_secondary)
                                                .child(subtitle),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new("home-quick-open")
                                                .ghost()
                                                .small()
                                                .icon(ui::icon(
                                                    "icons/search.svg",
                                                    px(14.),
                                                    pal.text_secondary,
                                                ))
                                                .label("快速開啟（Ctrl+K）")
                                                .on_click(actions.quick_open),
                                        )
                                        .child(
                                            Button::new("home-new")
                                                .primary()
                                                .small()
                                                .icon(ui::icon(
                                                    "icons/plus.svg",
                                                    px(14.),
                                                    pal.text_on_accent,
                                                ))
                                                .label("新增筆記")
                                                .on_click(actions.create_note),
                                        ),
                                ),
                        )
                        .children(recent_section)
                        .children(folder_section)
                        .children(notes_section)
                        .child(
                            div().text_xs().text_color(pal.text_muted).child(
                                "輸入內容會自動存為本機草稿，按下儲存才會寫入正本並建立版本。",
                            ),
                        ),
                ),
        )
}
