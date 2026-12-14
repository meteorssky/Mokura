//! 格式工具列的文字轉換（位移是位元組）。
//! 與 `web/src/format.ts` 同一套規則，改一邊要改另一邊（DL-068、DL-070）。

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Heading,
    Bold,
    Italic,
    Strike,
    Bullet,
    Ordered,
    Task,
    Quote,
    Code,
    CodeBlock,
    Link,
    Table,
    Rule,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    /// 要取代的範圍
    pub range: Range<usize>,
    pub insert: String,
    /// 套用後的選取範圍
    pub selection: Range<usize>,
}

fn edit(range: Range<usize>, insert: String, selection: Range<usize>) -> Edit {
    Edit {
        range,
        insert,
        selection,
    }
}

/// `selection` 必須落在字元邊界上
pub fn format(kind: FormatKind, text: &str, selection: Range<usize>) -> Edit {
    let Range {
        start: from,
        end: to,
    } = selection;
    match kind {
        FormatKind::Bold => inline("**", text, from, to),
        FormatKind::Italic => inline("*", text, from, to),
        FormatKind::Strike => inline("~~", text, from, to),
        FormatKind::Code => inline("`", text, from, to),
        FormatKind::Link => link(text, from, to),
        _ => lines(kind, text, from, to),
    }
}

fn inline(marker: &str, text: &str, mut from: usize, mut to: usize) -> Edit {
    // 前後的空白不包進標記，否則不會被解析
    let picked = &text[from..to];
    if !picked.trim().is_empty() {
        from += picked.len() - picked.trim_start().len();
        to -= picked.len() - picked.trim_end().len();
    }
    let selected = &text[from..to];
    let size = marker.len();
    let symbol = marker.chars().next().unwrap_or('*');
    let leading = |s: &str| s.chars().take_while(|c| *c == symbol).count();
    let trailing = |s: &str| s.chars().rev().take_while(|c| *c == symbol).count();
    // 單一 * 與 ** 要分清楚：奇數個星號才含斜體
    let marked = |n: usize| if marker == "*" { n % 2 == 1 } else { n >= size };
    if marked(trailing(&text[..from])) && marked(leading(&text[to..])) {
        let start = from - size;
        return edit(
            start..to + size,
            selected.to_owned(),
            start..start + selected.len(),
        );
    }
    if selected.len() >= size * 2 && marked(leading(selected)) && marked(trailing(selected)) {
        let inner = &selected[size..selected.len() - size];
        return edit(from..to, inner.to_owned(), from..from + inner.len());
    }
    edit(
        from..to,
        format!("{marker}{selected}{marker}"),
        from + size..from + size + selected.len(),
    )
}

fn link(text: &str, from: usize, to: usize) -> Edit {
    let label = if from == to {
        "連結文字"
    } else {
        &text[from..to]
    };
    let selection = if from == to {
        from + 1..from + 1 + label.len()
    } else {
        let url = from + label.len() + 3;
        url..url + "https://".len()
    };
    edit(from..to, format!("[{label}](https://)"), selection)
}

/// 以整行為單位的格式
fn lines(kind: FormatKind, text: &str, from: usize, to: usize) -> Edit {
    let start = text[..from].rfind('\n').map_or(0, |i| i + 1);
    let last = if to > from && text[..to].ends_with('\n') {
        to - 1
    } else {
        to
    };
    let end = text[last..].find('\n').map_or(text.len(), |i| last + i);
    let block = &text[start..end];
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let body = block.strip_suffix('\r').unwrap_or(block);
    let cr = &block[body.len()..];

    match kind {
        FormatKind::CodeBlock => {
            let all: Vec<&str> = body.split('\n').collect();
            if all.len() >= 2 && all[0].starts_with("```") && all[all.len() - 1].trim() == "```" {
                let inner = all[1..all.len() - 1].join("\n");
                let inner = inner.strip_suffix('\r').unwrap_or(&inner);
                return edit(
                    start..end,
                    format!("{inner}{cr}"),
                    start..start + inner.len(),
                );
            }
            let inner = start + 3 + eol.len();
            edit(
                start..end,
                format!("```{eol}{body}{eol}```{cr}"),
                inner..inner + body.len(),
            )
        }
        FormatKind::Table | FormatKind::Rule => {
            let rule = kind == FormatKind::Rule;
            let content = if rule {
                "---".to_owned()
            } else {
                ["| 欄位 | 欄位 |", "| --- | --- |", "|      |      |"].join(eol)
            };
            let at = start + body.len();
            let previous = text[..start]
                .strip_suffix('\n')
                .map_or("", |head| head.rsplit('\n').next().unwrap_or(""));
            // 緊接在文字下一行的 --- 會被當成標題底線，需要空行
            let (lead, begin) = if !body.trim().is_empty() {
                (eol.repeat(2), at)
            } else if !previous.trim().is_empty() {
                (eol.to_owned(), start)
            } else {
                (String::new(), start)
            };
            let inside = begin + lead.len();
            let selection = if rule {
                inside + 3..inside + 3
            } else {
                inside + 2..inside + 2 + "欄位".len()
            };
            edit(begin..at, format!("{lead}{content}"), selection)
        }
        _ => prefix(kind, block, start, end, cr, from, to),
    }
}

fn heading_level(line: &str) -> usize {
    let level = line.len() - line.trim_start_matches('#').len();
    if (1..=6).contains(&level) && line[level..].starts_with(' ') {
        level
    } else {
        0
    }
}

/// 清單標記：（種類, 標記長度）
fn list_marker(rest: &str) -> Option<(FormatKind, usize)> {
    let bytes = rest.as_bytes();
    if matches!(bytes.first(), Some(b'-' | b'*' | b'+')) && bytes.get(1) == Some(&b' ') {
        let task = bytes.len() >= 6
            && bytes[2] == b'['
            && matches!(bytes[3], b' ' | b'x' | b'X')
            && bytes[4] == b']'
            && bytes[5] == b' ';
        return Some(if task {
            (FormatKind::Task, 6)
        } else {
            (FormatKind::Bullet, 2)
        });
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    let ordered = digits > 0
        && matches!(bytes.get(digits), Some(b'.' | b')'))
        && bytes.get(digits + 1) == Some(&b' ');
    ordered.then_some((FormatKind::Ordered, digits + 2))
}

fn split_indent(line: &str) -> (&str, &str) {
    let rest = line.trim_start_matches([' ', '\t']);
    (&line[..line.len() - rest.len()], rest)
}

fn prefix(
    kind: FormatKind,
    block: &str,
    start: usize,
    end: usize,
    cr: &str,
    from: usize,
    to: usize,
) -> Edit {
    let all: Vec<&str> = block.split('\n').collect();
    let all_blank = all.iter().all(|line| line.trim().is_empty());
    let considered = |line: &str| all_blank || !line.trim().is_empty();
    let targets: Vec<&str> = all.iter().copied().filter(|l| considered(l)).collect();
    let level = targets.first().map_or(0, |line| heading_level(line));
    let remove = match kind {
        FormatKind::Quote => targets.iter().all(|line| line.starts_with('>')),
        FormatKind::Heading => level >= 3,
        _ => targets
            .iter()
            .all(|line| list_marker(split_indent(line).1).is_some_and(|(k, _)| k == kind)),
    };
    let mut count = 0;
    let changed: Vec<String> = all
        .iter()
        .map(|&line| {
            if !considered(line) {
                return line.to_owned();
            }
            count += 1;
            match kind {
                FormatKind::Heading => {
                    let old = heading_level(line);
                    let bare = if old > 0 { &line[old + 1..] } else { line };
                    if remove {
                        bare.to_owned()
                    } else {
                        format!("{} {bare}", "#".repeat(level + 1))
                    }
                }
                FormatKind::Quote if remove => {
                    let rest = &line[1..];
                    rest.strip_prefix(' ').unwrap_or(rest).to_owned()
                }
                FormatKind::Quote => format!("> {line}"),
                _ => {
                    let (indent, rest) = split_indent(line);
                    let bare = list_marker(rest).map_or(rest, |(_, size)| &rest[size..]);
                    let marker = match kind {
                        _ if remove => String::new(),
                        FormatKind::Bullet => "- ".to_owned(),
                        FormatKind::Task => "- [ ] ".to_owned(),
                        _ => format!("{count}. "),
                    };
                    format!("{indent}{marker}{bare}")
                }
            }
        })
        .collect();
    let insert = changed.join("\n");
    let selection = if from == to {
        let delta = changed[0].len() as isize - all[0].len() as isize;
        let max = start + changed[0].len() - cr.len();
        let mut cursor = from.saturating_add_signed(delta).clamp(start, max);
        // 刪掉前綴時游標可能落在多位元組字元中間
        while !insert.is_char_boundary(cursor - start) {
            cursor -= 1;
        }
        cursor..cursor
    } else {
        start..start + insert.len() - cr.len()
    };
    edit(start..end, insert, selection)
}

#[cfg(test)]
mod tests {
    use super::{FormatKind::*, format};

    // 選取範圍用 ⟨⟩ 標示，游標用 |；案例與 web/src/format.test.ts 相同
    fn run(kind: super::FormatKind, marked: &str) -> String {
        let (text, selection) = match marked.find('|').filter(|_| !marked.contains('⟨')) {
            // 表格本身含 |，只有沒有 ⟨⟩ 的輸入才把 | 當游標
            Some(at) => (marked.replacen('|', "", 1), at..at),
            None => {
                let from = marked.find('⟨').unwrap();
                let to = marked.find('⟩').unwrap() - '⟨'.len_utf8();
                (marked.replace(['⟨', '⟩'], ""), from..to)
            }
        };
        let edit = format(kind, &text, selection);
        let mut out = text;
        out.replace_range(edit.range, &edit.insert);
        let selection = edit.selection;
        if selection.is_empty() {
            out.insert(selection.start, '|');
        } else {
            out.insert(selection.end, '⟩');
            out.insert(selection.start, '⟨');
        }
        out
    }

    #[test]
    fn 格式工具列() {
        let cases = [
            (Bold, "一⟨二⟩三", "一**⟨二⟩**三"),
            (Bold, "一**⟨二⟩**三", "一⟨二⟩三"),
            (Bold, "⟨**二**⟩", "⟨二⟩"),
            (Bold, "一|", "一**|**"),
            (Bold, "⟨字 ⟩後", "**⟨字⟩** 後"),
            (Italic, "**⟨字⟩**", "***⟨字⟩***"),
            (Italic, "***⟨字⟩***", "**⟨字⟩**"),
            (Strike, "⟨字⟩", "~~⟨字⟩~~"),
            (Code, "`⟨x⟩`", "⟨x⟩"),
            (Heading, "標|題", "# 標|題"),
            (Heading, "# 標|題", "## 標|題"),
            (Heading, "### 標|題", "標|題"),
            (Bullet, "|", "- |"),
            (Bullet, "⟨甲\n\n乙⟩", "⟨- 甲\n\n- 乙⟩"),
            (Bullet, "⟨- 甲\n- 乙⟩", "⟨甲\n乙⟩"),
            (Ordered, "⟨- 甲\n- 乙⟩", "⟨1. 甲\n2. 乙⟩"),
            (Task, "  - 甲|", "  - [ ] 甲|"),
            (Task, "- [x] 甲|", "甲|"),
            (Quote, "⟨甲\n乙⟩", "⟨> 甲\n> 乙⟩"),
            (Quote, "> 甲|", "甲|"),
            (CodeBlock, "前\n甲|\n後", "前\n```\n⟨甲⟩\n```\n後"),
            (CodeBlock, "⟨```\n甲\n```⟩", "⟨甲⟩"),
            (CodeBlock, "甲|\r\n乙", "```\r\n⟨甲⟩\r\n```\r\n乙"),
            (Link, "|", "[⟨連結文字⟩](https://)"),
            (Link, "⟨官網⟩", "[官網](⟨https://⟩)"),
            (Rule, "字|", "字\n\n---|"),
            (Rule, "字\n|", "字\n\n---|"),
            (
                Table,
                "|",
                "| ⟨欄位⟩ | 欄位 |\n| --- | --- |\n|      |      |",
            ),
        ];
        for (kind, before, after) in cases {
            assert_eq!(run(kind, before), after, "{kind:?} {before:?}");
        }
    }
}
