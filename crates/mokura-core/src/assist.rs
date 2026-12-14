//! 編輯輔助的文字運算（E26–E28、DL-072）：`/` 指令選單、`[[` 自動完成、表格輔助。
//! 位移一律是位元組，且必須落在字元邊界上。不依賴 UI；Web 版有同一套規則（DL-068）。
//!
//! 共同原則：只改到使用者操作的那一段；換行格式沿用原文；
//! 程式碼區塊、行內程式碼與 front matter 內不觸發。

use std::ops::Range;

pub use crate::format::Edit;
use crate::format::{self, FormatKind};
use crate::frontmatter;

// ───────────────────────── 不觸發的範圍 ─────────────────────────

/// `offset` 是否在 front matter、圍欄程式碼區塊（含圍欄行）或行內程式碼內
pub fn is_protected(text: &str, offset: usize) -> bool {
    let body = frontmatter::parse(text).1;
    if offset < body {
        return true;
    }
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let mut fence: Option<(char, usize)> = None;
    for line in text[body..line_start.max(body)].split_inclusive('\n') {
        fence = fence_after(fence, line);
    }
    let line_end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let line = &text[line_start.max(body)..line_end];
    if fence.is_some() || fence_marker(line).is_some() {
        return true;
    }
    in_code_span(line, offset - line_start.max(body))
}

/// 圍欄行的（字元, 長度）
fn fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let marker = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = trimmed.chars().take_while(|&c| c == marker).count();
    (run >= 3).then_some((marker, run))
}

/// 與 `links::preview_markdown` 相同的圍欄判斷
fn fence_after(fence: Option<(char, usize)>, line: &str) -> Option<(char, usize)> {
    match (fence, fence_marker(line)) {
        (Some((open, length)), Some((marker, run))) => {
            let rest = &line.trim_start()[run * marker.len_utf8()..];
            if marker == open && run >= length && rest.trim().is_empty() {
                None
            } else {
                fence
            }
        }
        (Some(_), None) => fence,
        (None, marker) => marker,
    }
}

/// 行內程式碼：同長度的反引號成對才算（與 `links::preview_markdown` 一致）
fn in_code_span(line: &str, offset: usize) -> bool {
    let mut at = 0;
    while let Some(found) = line[at..].find('`') {
        let open = at + found;
        let length = line[open..].len() - line[open..].trim_start_matches('`').len();
        let ticks = &line[open..open + length];
        let Some(close) = line[open + length..].find(ticks) else {
            // 沒有收尾的反引號只是普通字元
            at = open + length;
            continue;
        };
        let end = open + length + close + length;
        if open < offset && offset < end {
            return true;
        }
        if offset < end {
            return false;
        }
        at = end;
    }
    false
}

/// 一行的範圍（不含換行字元）
fn line_bounds(text: &str, offset: usize) -> Range<usize> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let end = if text[start..end].ends_with('\r') {
        end - 1
    } else {
        end
    };
    start..end
}

/// 打字觸發的位置與目前的過濾字
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trigger {
    /// `/` 或 `[[` 的位置
    pub start: usize,
    pub query: String,
}

// ───────────────────────── `/` 指令選單（E26） ─────────────────────────

/// 過濾字的最多字數；超過就不再當成指令
const SLASH_QUERY_LIMIT: usize = 16;

/// `/` 選單項目的動作
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashAction {
    /// 與格式工具列相同的格式
    Format(FormatKind),
    /// 提示區塊（E29）：`> [!NOTE]` 等，值是大寫的類型名稱
    Alert(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashItem {
    pub action: SlashAction,
    /// 格式項目與格式工具列的名稱相同（不含快捷鍵說明）
    pub label: &'static str,
    /// 也可用來過濾的英文字
    pub keywords: &'static [&'static str],
}

/// 前 13 項與格式工具列同名同序（DL-070），之後是五種提示區塊，
/// 類型與中文名稱同 `render::ALERTS`（DL-073）。Web 版 `slash.ts` 相同。
pub const SLASH_ITEMS: [SlashItem; 18] = [
    item(FormatKind::Heading, "標題", &["heading", "title", "h"]),
    item(FormatKind::Bold, "粗體", &["bold", "strong", "b"]),
    item(FormatKind::Italic, "斜體", &["italic", "em", "i"]),
    item(FormatKind::Strike, "刪除線", &["strike", "del", "s"]),
    item(FormatKind::Bullet, "項目清單", &["bullet", "list", "ul"]),
    item(
        FormatKind::Ordered,
        "編號清單",
        &["ordered", "number", "ol"],
    ),
    item(FormatKind::Task, "待辦清單", &["task", "todo", "check"]),
    item(FormatKind::Quote, "引言", &["quote", "blockquote"]),
    item(FormatKind::Code, "行內程式碼", &["code", "inline"]),
    item(
        FormatKind::CodeBlock,
        "程式碼區塊",
        &["codeblock", "fence", "pre"],
    ),
    item(FormatKind::Link, "連結", &["link", "url"]),
    item(FormatKind::Table, "表格", &["table"]),
    item(FormatKind::Rule, "分隔線", &["rule", "hr", "divider"]),
    alert("NOTE", "提示區塊：註記", &["note", "callout", "alert"]),
    alert("TIP", "提示區塊：提示", &["tip", "callout", "alert"]),
    alert(
        "IMPORTANT",
        "提示區塊：重要",
        &["important", "callout", "alert"],
    ),
    alert(
        "WARNING",
        "提示區塊：警告",
        &["warning", "callout", "alert"],
    ),
    alert(
        "CAUTION",
        "提示區塊：危險",
        &["caution", "callout", "alert"],
    ),
];

const fn item(
    kind: FormatKind,
    label: &'static str,
    keywords: &'static [&'static str],
) -> SlashItem {
    SlashItem {
        action: SlashAction::Format(kind),
        label,
        keywords,
    }
}

const fn alert(
    name: &'static str,
    label: &'static str,
    keywords: &'static [&'static str],
) -> SlashItem {
    SlashItem {
        action: SlashAction::Alert(name),
        label,
        keywords,
    }
}

/// 游標前是否是一個 `/` 指令：`/` 在行首或空白後，過濾字不含空白與 `/`
pub fn slash_trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let line = line_bounds(text, cursor);
    let before = &text[line.start..cursor];
    let slash = before.rfind('/')?;
    let query = &before[slash + 1..];
    if query.chars().count() > SLASH_QUERY_LIMIT
        || query.chars().any(|c| c.is_whitespace() || c == '\\')
    {
        return None;
    }
    // 網址與路徑中間的 `/` 前面不是空白
    if before[..slash]
        .chars()
        .next_back()
        .is_some_and(|c| !c.is_whitespace())
    {
        return None;
    }
    let start = line.start + slash;
    if is_protected(text, start) {
        return None;
    }
    Some(Trigger {
        start,
        query: query.to_owned(),
    })
}

/// 依過濾字列出項目（不分大小寫，比對名稱或英文字開頭）；沒有相符就回傳空的，選單應關閉
pub fn slash_items(query: &str) -> Vec<SlashItem> {
    let query = query.to_lowercase();
    SLASH_ITEMS
        .iter()
        .filter(|item| {
            query.is_empty()
                || item.label.to_lowercase().contains(&query)
                || item.keywords.iter().any(|word| word.starts_with(&query))
        })
        .copied()
        .collect()
}

/// 刪掉 `/` 與過濾字，再於原處套用項目；回傳以原文為準的單一編輯
pub fn slash_apply(text: &str, trigger: Range<usize>, action: SlashAction) -> Edit {
    let at = trigger.start;
    let removed = trigger.len();
    let mut stripped = String::with_capacity(text.len());
    stripped.push_str(&text[..at]);
    stripped.push_str(&text[trigger.end..]);
    let edit = match action {
        SlashAction::Format(kind) => format::format(kind, &stripped, at..at),
        SlashAction::Alert(name) => alert_block(name, &stripped, at),
    };
    // 合併成一個編輯：涵蓋被刪的 `/…` 與格式改到的範圍（`low <= at <= high`）
    let low = edit.range.start.min(at);
    let high = edit.range.end.max(at);
    let insert = [
        &stripped[low..edit.range.start],
        &edit.insert,
        &stripped[edit.range.end..high],
    ]
    .concat();
    // 套用後的全文與在 `stripped` 上套用格式相同，選取範圍可直接沿用
    Edit {
        range: low..high + removed,
        insert,
        selection: edit.selection,
    }
}

/// 把游標所在行變成提示區塊：`> [!NOTE]` 換行，原本的文字成為第一行內容
fn alert_block(name: &str, text: &str, at: usize) -> Edit {
    let line = line_bounds(text, at);
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let head = format!("> [!{name}]{eol}> ");
    let cursor = line.start + head.len() + (at - line.start);
    Edit {
        insert: format!("{head}{}", &text[line.clone()]),
        range: line,
        selection: cursor..cursor,
    }
}

// ───────────────────────── 專注模式（E30） ─────────────────────────

/// 專注模式保留不淡化的段落：游標所在行連同上下相鄰的非空白行（不含行尾換行）。
/// 游標在空白行時只有那一行。Web 版 `focus.ts` 相同。
pub fn paragraph_at(text: &str, offset: usize) -> Range<usize> {
    let current = line_bounds(text, offset);
    if text[current.clone()].trim().is_empty() {
        return current;
    }
    let mut range = current.clone();
    while range.start > 0 {
        let previous = line_bounds(text, range.start - 1);
        if text[previous.clone()].trim().is_empty() {
            break;
        }
        range.start = previous.start;
    }
    let mut end = current.end;
    while let Some(newline) = text[end..].find('\n') {
        let next = end + newline + 1;
        let line = line_bounds(text, next.min(text.len()));
        if next >= text.len() || text[line.clone()].trim().is_empty() {
            break;
        }
        end = line.end;
    }
    range.end = end;
    range
}

// ───────────────────────── `[[` 自動完成（E27） ─────────────────────────

/// 過濾字的最多字數
const WIKI_QUERY_LIMIT: usize = 100;

/// 自動完成的資料來源
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteEntry {
    /// 筆記庫內的相對路徑，以 `/` 分隔，含 `.md`
    pub path: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiCandidate {
    pub path: String,
    pub title: String,
    /// 寫進 `[[…]]` 的目標：名稱不重複時用檔名，否則用完整路徑（不含 `.md`）
    pub target: String,
}

/// 游標前是否是未收尾的 `[[過濾字`
pub fn wiki_trigger(text: &str, cursor: usize) -> Option<Trigger> {
    let line = line_bounds(text, cursor);
    let before = &text[line.start..cursor];
    let open = before.rfind("[[")?;
    let query = &before[open + 2..];
    if query.chars().count() > WIKI_QUERY_LIMIT || query.contains(['[', ']', '|', '#']) {
        return None;
    }
    let start = line.start + open;
    if is_protected(text, start) {
        return None;
    }
    Some(Trigger {
        start,
        query: query.to_owned(),
    })
}

fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".md").unwrap_or(name)
}

/// 依檔名與標題找筆記。名稱相同的筆記以完整路徑插入，與 `links::resolve_wiki` 的解析一致。
pub fn wiki_candidates(notes: &[NoteEntry], query: &str, limit: usize) -> Vec<WikiCandidate> {
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for note in notes {
        *counts.entry(stem(&note.path).to_lowercase()).or_default() += 1;
    }
    let query = query.trim().to_lowercase();
    let mut found: Vec<(u8, &NoteEntry)> = notes
        .iter()
        .filter(|note| note.path.ends_with(".md"))
        .filter_map(|note| {
            let name = stem(&note.path).to_lowercase();
            let title = note.title.to_lowercase();
            let rank = if query.is_empty() || name == query {
                0
            } else if name.starts_with(&query) {
                1
            } else if title.starts_with(&query) {
                2
            } else if name.contains(&query) {
                3
            } else if title.contains(&query) {
                4
            } else if note.path.to_lowercase().contains(&query) {
                5
            } else {
                return None;
            };
            Some((rank, note))
        })
        .collect();
    found.sort_by(|(a, x), (b, y)| {
        a.cmp(b)
            .then_with(|| {
                x.path
                    .matches('/')
                    .count()
                    .cmp(&y.path.matches('/').count())
            })
            .then_with(|| x.path.cmp(&y.path))
    });
    found
        .into_iter()
        .filter_map(|(_, note)| {
            let name = stem(&note.path);
            let unique = counts.get(&name.to_lowercase()) == Some(&1);
            let target = if unique {
                name
            } else {
                note.path.strip_suffix(".md").unwrap_or(&note.path)
            };
            // 這些字元在 `[[…]]` 內有其他意思，寫進去會指錯
            (!target.contains(['[', ']', '|', '#'])).then(|| WikiCandidate {
                path: note.path.clone(),
                title: note.title.clone(),
                target: target.to_owned(),
            })
        })
        .take(limit)
        .collect()
}

/// 以 `[[目標]]` 取代 `[[過濾字`；游標後若已有編輯器自動補上的 `]`（最多兩個）一併取代
pub fn wiki_apply(text: &str, start: usize, cursor: usize, target: &str) -> Edit {
    let closing = text[cursor..]
        .bytes()
        .take(2)
        .take_while(|&b| b == b']')
        .count();
    let end = cursor + closing;
    let insert = format!("[[{target}]]");
    let after = start + insert.len();
    Edit {
        range: start..end,
        insert,
        selection: after..after,
    }
}

// ───────────────────────── 表格輔助（E28） ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableOp {
    /// `Tab`：下一格；最後一格新增一列
    NextCell,
    /// `Shift+Tab`：上一格
    PreviousCell,
    InsertRowBelow,
    DeleteRow,
    InsertColumnRight,
    DeleteColumn,
    /// 依顯示寬度對齊
    Align,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Align {
    None,
    Left,
    Center,
    Right,
}

/// 一行的儲存格
struct Row {
    /// 不含換行字元
    line: Range<usize>,
    /// 每格在原文中的範圍（兩個 `|` 之間，含空白）
    cells: Vec<Range<usize>>,
}

struct Table {
    /// 第 0 列是標題列，第 1 列是分隔列
    rows: Vec<Row>,
    aligns: Vec<Align>,
    indent: String,
    eol: &'static str,
}

/// 沒有被 `\` 跳脫的 `|` 位置（相對於 `line`）
fn pipes(line: &str) -> Vec<usize> {
    let mut found = Vec::new();
    let mut escaped = false;
    for (index, c) in line.char_indices() {
        match c {
            '\\' => escaped = !escaped,
            '|' if !escaped => found.push(index),
            _ => escaped = false,
        }
    }
    found
}

fn parse_row(text: &str, line: Range<usize>) -> Option<Row> {
    let content = &text[line.clone()];
    let bars = pipes(content);
    if bars.is_empty() || content.trim().is_empty() {
        return None;
    }
    let trimmed_start = content.len() - content.trim_start().len();
    let trimmed_end = content.trim_end().len();
    let leading = bars[0] == trimmed_start;
    let trailing =
        bars.last().is_some_and(|&last| last + 1 == trimmed_end) && (bars.len() > 1 || !leading);
    let mut bounds = Vec::with_capacity(bars.len() + 2);
    if !leading {
        bounds.push(None);
    }
    bounds.extend(bars.iter().map(|&b| Some(b)));
    if !trailing {
        bounds.push(None);
    }
    let cells = bounds
        .windows(2)
        .map(|pair| {
            let from = pair[0].map_or(trimmed_start, |b| b + 1);
            let to = pair[1].unwrap_or(trimmed_end);
            line.start + from..line.start + to
        })
        .collect();
    Some(Row { line, cells })
}

fn delimiter_align(cell: &str) -> Option<Align> {
    let cell = cell.trim();
    let left = cell.starts_with(':');
    let right = cell.ends_with(':') && cell.len() > 1;
    let dashes = cell.trim_start_matches(':').trim_end_matches(':');
    if dashes.is_empty() || !dashes.chars().all(|c| c == '-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => Align::Center,
        (true, false) => Align::Left,
        (false, true) => Align::Right,
        (false, false) => Align::None,
    })
}

fn table_at(text: &str, cursor: usize) -> Option<Table> {
    if is_protected(text, cursor) {
        return None;
    }
    let current = line_bounds(text, cursor);
    let row_at = |line: Range<usize>| parse_row(text, line);
    parse_row(text, current.clone())?;
    // 往上、往下找連續含 `|` 的行
    let mut lines = vec![current.clone()];
    let mut start = current.start;
    while start > 0 {
        let previous = line_bounds(text, start - 1);
        if row_at(previous.clone()).is_none() {
            break;
        }
        start = previous.start;
        lines.insert(0, previous);
    }
    let cursor_index = lines.len() - 1;
    let mut end = current.end;
    while let Some(newline) = text[end..].find('\n') {
        let next = end + newline + 1;
        if next >= text.len() {
            break;
        }
        let line = line_bounds(text, next);
        if row_at(line.clone()).is_none() {
            break;
        }
        end = line.end;
        lines.push(line);
    }
    let rows: Vec<Row> = lines.into_iter().filter_map(row_at).collect();
    // 第一個前一行欄數相同的分隔列
    let delimiter = (1..rows.len()).find(|&d| {
        let cells = &rows[d].cells;
        cells.len() == rows[d - 1].cells.len()
            && cells
                .iter()
                .all(|c| delimiter_align(&text[c.clone()]).is_some())
    })?;
    let header = delimiter - 1;
    if cursor_index < header || is_protected(text, rows[header].line.start) {
        return None;
    }
    let aligns = rows[delimiter]
        .cells
        .iter()
        .map(|c| delimiter_align(&text[c.clone()]).unwrap_or(Align::None))
        .collect();
    let first = &rows[header].line;
    let indent_len = text[first.clone()].len() - text[first.clone()].trim_start().len();
    let indent = text[first.start..first.start + indent_len].to_owned();
    let eol = if text[first.end..].starts_with("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    Some(Table {
        rows: rows.into_iter().skip(header).collect(),
        aligns,
        indent,
        eol,
    })
}

/// 游標是否在 Markdown 表格內
pub fn in_table(text: &str, cursor: usize) -> bool {
    table_at(text, cursor).is_some()
}

/// 中日韓全形字算兩格，組合字元與零寬字元不佔格
pub fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    let code = c as u32;
    match code {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0x303E
        | 0x3041..=0x33FF
        | 0x3400..=0x4DBF
        | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

/// 格內文字（去掉前後空白）的範圍
fn content(text: &str, cell: &Range<usize>) -> Range<usize> {
    let raw = &text[cell.clone()];
    let start = cell.start + (raw.len() - raw.trim_start().len());
    let end = (cell.start + raw.trim_end().len()).max(start);
    start..end
}

/// 游標所在的格：（列, 欄）。列 0 是標題、1 是分隔列。
fn locate(table: &Table, cursor: usize) -> (usize, usize) {
    let row = table
        .rows
        .iter()
        .position(|row| row.line.start <= cursor && cursor <= row.line.end)
        .unwrap_or(0);
    let cells = &table.rows[row].cells;
    let column = cells
        .iter()
        .position(|cell| cursor <= cell.end)
        .unwrap_or(cells.len().saturating_sub(1));
    (row, column)
}

/// 跳到某格時的選取範圍：有字就選取文字，空格就放在格中
fn cell_selection(text: &str, cell: &Range<usize>) -> Range<usize> {
    let inner = content(text, cell);
    if inner.is_empty() {
        let at = (cell.start + 1).min(cell.end);
        at..at
    } else {
        inner
    }
}

/// 表格操作。游標不在表格內回傳 `None`（呼叫端維持原本的按鍵行為）。
/// 只移動游標時 `range` 是空的、`insert` 是空字串；其餘操作重排整個表格。
pub fn table_edit(text: &str, selection: Range<usize>, op: TableOp) -> Option<Edit> {
    let table = table_at(text, selection.start)?;
    let (row, column) = locate(&table, selection.start);
    let columns = table.aligns.len();
    let column = column.min(columns - 1);
    // 可以停留的列：標題與內容列（分隔列不算），索引等於資料列序號
    let order: Vec<usize> = std::iter::once(0).chain(2..table.rows.len()).collect();
    let data = order.iter().position(|&r| r == row);
    let move_to = |index: usize, column: usize| -> Edit {
        match table.rows[order[index]].cells.get(column) {
            Some(cell) => {
                let selection = cell_selection(text, cell);
                Edit {
                    range: selection.start..selection.start,
                    insert: String::new(),
                    selection,
                }
            }
            // 這一列的格數不夠：補齊後再移過去
            None => Model::read(text, &table).write(&table, index, column),
        }
    };
    match op {
        TableOp::NextCell => {
            // 在分隔列上視同標題列最後一格
            let (index, column) = data.map_or((0, columns - 1), |i| (i, column));
            let (index, column) = if column + 1 < columns {
                (index, column + 1)
            } else {
                (index + 1, 0)
            };
            if index < order.len() {
                return Some(move_to(index, column));
            }
            // 最後一格：新增一列
            let mut model = Model::read(text, &table);
            model.rows.push(vec![String::new(); columns]);
            let target = model.rows.len() - 1;
            Some(model.write(&table, target, 0))
        }
        TableOp::PreviousCell => {
            // 在分隔列上視同第一個內容列的第一格
            let (index, column) = data.map_or((1, 0), |i| (i, column));
            let (index, column) = match (index, column) {
                (0, 0) => (0, 0),
                (index, 0) => (index - 1, columns - 1),
                (index, column) => (index, column - 1),
            };
            Some(move_to(index, column))
        }
        TableOp::InsertRowBelow => {
            let mut model = Model::read(text, &table);
            let at = data.unwrap_or(0) + 1;
            model.rows.insert(at, vec![String::new(); columns]);
            Some(model.write(&table, at, column))
        }
        TableOp::DeleteRow => {
            let at = data.filter(|&i| i > 0)?;
            let mut model = Model::read(text, &table);
            model.rows.remove(at);
            let target = at.min(model.rows.len() - 1);
            Some(model.write(&table, target, column))
        }
        TableOp::InsertColumnRight => {
            let mut model = Model::read(text, &table);
            let at = (column + 1).min(columns);
            for cells in &mut model.rows {
                let index = at.min(cells.len());
                cells.insert(index, String::new());
            }
            model.aligns.insert(at, Align::None);
            Some(model.write(&table, data.unwrap_or(0), at))
        }
        TableOp::DeleteColumn => {
            if columns <= 1 {
                return None;
            }
            let mut model = Model::read(text, &table);
            for cells in &mut model.rows {
                if column < cells.len() {
                    cells.remove(column);
                }
            }
            model.aligns.remove(column);
            let target = column.min(model.aligns.len() - 1);
            Some(model.write(&table, data.unwrap_or(0), target))
        }
        TableOp::Align => {
            let model = Model::read(text, &table);
            Some(model.write(&table, data.unwrap_or(0), column))
        }
    }
}

/// 表格內容（不含分隔列）
struct Model {
    rows: Vec<Vec<String>>,
    aligns: Vec<Align>,
}

impl Model {
    fn read(text: &str, table: &Table) -> Self {
        let rows = table
            .rows
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != 1)
            .map(|(_, row)| {
                row.cells
                    .iter()
                    .map(|cell| text[content(text, cell)].to_owned())
                    .collect()
            })
            .collect();
        Self {
            rows,
            aligns: table.aligns.clone(),
        }
    }

    /// 重排整個表格；游標放在（資料列, 欄）
    fn write(mut self, table: &Table, row: usize, column: usize) -> Edit {
        // 欄數取最多的一列，短的補空格，不丟任何內容
        let columns = self
            .rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(self.aligns.len())
            .max(1);
        self.aligns.resize(columns, Align::None);
        for cells in &mut self.rows {
            cells.resize(columns, String::new());
        }
        let widths: Vec<usize> = (0..columns)
            .map(|c| {
                self.rows
                    .iter()
                    .map(|cells| display_width(&cells[c]))
                    .max()
                    .unwrap_or(0)
                    .max(3)
            })
            .collect();
        let start = table.rows[0].line.start;
        let end = table.rows.last().map_or(start, |r| r.line.end);
        let row = row.min(self.rows.len() - 1);
        let column = column.min(columns - 1);
        let mut out = String::new();
        let mut target = start..start;
        let mut put_row = |out: &mut String, cells: &[String], is_target: bool| {
            out.push_str(&table.indent);
            out.push('|');
            for (c, cell) in cells.iter().enumerate() {
                let pad = widths[c] - display_width(cell);
                let (left, right) = match self.aligns[c] {
                    Align::Right => (pad, 0),
                    Align::Center => (pad / 2, pad - pad / 2),
                    Align::None | Align::Left => (0, pad),
                };
                out.push(' ');
                out.push_str(&" ".repeat(left));
                if is_target && c == column {
                    let at = start + out.len();
                    target = if cell.is_empty() {
                        at..at
                    } else {
                        at..at + cell.len()
                    };
                }
                out.push_str(cell);
                out.push_str(&" ".repeat(right));
                out.push_str(" |");
            }
        };
        for (index, cells) in self.rows.iter().enumerate() {
            if index > 0 {
                out.push_str(table.eol);
            }
            put_row(&mut out, cells, index == row);
            if index == 0 {
                out.push_str(table.eol);
                out.push_str(&table.indent);
                out.push('|');
                for (c, align) in self.aligns.iter().enumerate() {
                    let w = widths[c];
                    let cell = match align {
                        Align::None => "-".repeat(w),
                        Align::Left => format!(":{}", "-".repeat(w - 1)),
                        Align::Right => format!("{}:", "-".repeat(w - 1)),
                        Align::Center => format!(":{}:", "-".repeat(w - 2)),
                    };
                    out.push(' ');
                    out.push_str(&cell);
                    out.push_str(" |");
                }
            }
        }
        Edit {
            range: start..end,
            insert: out,
            selection: target,
        }
    }
}

#[cfg(test)]
mod tests;
