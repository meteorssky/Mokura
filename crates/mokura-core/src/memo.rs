//! 短記錄（memos）每日檔純函式解析與輸出（F36、DL-099）。
//!
//! 格式約定：
//! - 每日檔路徑為 `journal/YYYY/YYYY-MM-DD.md`，front matter 含 `type: daily`。
//! - 區塊分界：fenced code（```` ``` ```` 與 `~~~`）之外、整行符合 `## HH:mm` 或 `## HH:mm:ss`
//!   （`00`–`23`、`00`–`59`，允許行尾空白）。其餘 `##` 標題視為內容。
//! - 解析再輸出位元組完全相同（含 BOM、CRLF、混合換行、結尾換行與第一個區塊前的內容）。
//! - 新增、修改、刪除單一區塊時，其餘位元組原樣不動；新寫入內容沿用檔案既有換行格式。

use std::cmp::Ordering;
use std::fmt;

use crate::document::detect_ending;
use crate::{LineEnding, NotePath, frontmatter};

/// 單則短記錄內容上限（64 KiB）
pub const MAX_MEMO_BYTES: usize = 64 * 1024;

/// 新建每日檔時的預設 front matter
pub const DAILY_FRONTMATTER: &str = "---\ntype: daily\n---\n\n";

/// 短記錄解析與操作錯誤
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoError {
    EmptyContent,
    ContainsDelimiter,
    UnclosedCodeFence,
    InvalidDate,
    InvalidTime,
    BlockNotFound,
    DuplicateBlockTime,
    DayFull,
}

impl fmt::Display for MemoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyContent => f.write_str("短記錄內容不可為空白"),
            Self::ContainsDelimiter => {
                f.write_str("短記錄內容不可在程式碼區塊外包含 ## HH:mm 分界行")
            }
            Self::UnclosedCodeFence => f.write_str("短記錄內容的程式碼區塊（code fence）未閉合"),
            Self::InvalidDate => f.write_str("日期格式必須為有效的 YYYY-MM-DD"),
            Self::InvalidTime => f.write_str("時間格式必須為有效的 HH:mm 或 HH:mm:ss"),
            Self::BlockNotFound => f.write_str("找不到指定的短記錄區塊"),
            Self::DuplicateBlockTime => f.write_str("這個時間出現多個重複區塊，請直接編輯檔案"),
            Self::DayFull => f.write_str("當日可用時間槽已滿"),
        }
    }
}

impl std::error::Error for MemoError {}

/// 區塊時間（`HH:mm` 或 `HH:mm:ss`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MemoTime {
    pub hour: u8,
    pub minute: u8,
    pub second: Option<u8>,
}

impl MemoTime {
    /// 解析 `HH:mm` 或 `HH:mm:ss`（不接受前後空白）
    pub fn parse(raw: &str) -> Result<Self, MemoError> {
        let bytes = raw.as_bytes();
        match bytes.len() {
            5 if bytes[2] == b':' => {
                let hour = parse_two_digits(&bytes[0..2], 23)?;
                let minute = parse_two_digits(&bytes[3..5], 59)?;
                Ok(Self {
                    hour,
                    minute,
                    second: None,
                })
            }
            8 if bytes[2] == b':' && bytes[5] == b':' => {
                let hour = parse_two_digits(&bytes[0..2], 23)?;
                let minute = parse_two_digits(&bytes[3..5], 59)?;
                let second = parse_two_digits(&bytes[6..8], 59)?;
                Ok(Self {
                    hour,
                    minute,
                    second: Some(second),
                })
            }
            _ => Err(MemoError::InvalidTime),
        }
    }

    /// 排序鍵；同分鐘無秒（`## HH:mm`）排在 `:00` 之前以維持全序
    pub fn sort_key(self) -> (u8, u8, i16) {
        (self.hour, self.minute, self.second.map_or(-1, i16::from))
    }

    fn occupies_second(self) -> (u8, u8, u8) {
        (self.hour, self.minute, self.second.unwrap_or(0))
    }
}

impl Ord for MemoTime {
    fn cmp(&self, other: &Self) -> Ordering {
        self.sort_key().cmp(&other.sort_key())
    }
}

impl PartialOrd for MemoTime {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for MemoTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.second {
            Some(sec) => write!(f, "{:02}:{:02}:{sec:02}", self.hour, self.minute),
            None => write!(f, "{:02}:{:02}", self.hour, self.minute),
        }
    }
}

fn parse_two_digits(bytes: &[u8], max: u8) -> Result<u8, MemoError> {
    if bytes.len() != 2 || !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() {
        return Err(MemoError::InvalidTime);
    }
    let val = (bytes[0] - b'0') * 10 + (bytes[1] - b'0');
    if val > max {
        return Err(MemoError::InvalidTime);
    }
    Ok(val)
}

/// 驗證 `YYYY-MM-DD` 為合法西曆日期並回傳 `(year, month, day)`
pub fn parse_date(raw: &str) -> Result<(u16, u8, u8), MemoError> {
    let bytes = raw.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return Err(MemoError::InvalidDate);
    }
    let year: u16 = raw[0..4].parse().map_err(|_| MemoError::InvalidDate)?;
    let month: u8 = raw[5..7].parse().map_err(|_| MemoError::InvalidDate)?;
    let day: u8 = raw[8..10].parse().map_err(|_| MemoError::InvalidDate)?;
    if !(1..=12).contains(&month) {
        return Err(MemoError::InvalidDate);
    }
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap =
                (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
            if leap { 29 } else { 28 }
        }
        _ => return Err(MemoError::InvalidDate),
    };
    if day == 0 || day > max_day {
        return Err(MemoError::InvalidDate);
    }
    Ok((year, month, day))
}

/// 依日期計算每日檔路徑 `journal/YYYY/YYYY-MM-DD.md`
pub fn daily_path(date: &str) -> Result<NotePath, MemoError> {
    let (year, _, _) = parse_date(date)?;
    NotePath::parse(&format!("journal/{year:04}/{date}.md")).map_err(|_| MemoError::InvalidDate)
}

/// 若該行符合 `## HH:mm` 或 `## HH:mm:ss`（允許行尾空白），回傳時間
pub fn parse_delimiter_line(line: &str) -> Option<MemoTime> {
    let without_eol = line.trim_end_matches(['\r', '\n']);
    let rest = without_eol.strip_prefix("## ")?;
    let trimmed = rest.trim_end_matches([' ', '\t']);
    MemoTime::parse(trimmed).ok()
}

/// CommonMark fenced code 判斷：最多 3 個前導空白、至少 3 個 `` ` `` 或 `~`
fn fence_marker(line: &str) -> Option<(char, usize, &str)> {
    let no_eol = line.trim_end_matches(['\r', '\n']);
    let spaces = no_eol.bytes().take_while(|&b| b == b' ').count();
    if spaces > 3 {
        return None;
    }
    let trimmed = &no_eol[spaces..];
    let marker = trimmed.chars().next().filter(|&c| matches!(c, '`' | '~'))?;
    let run = trimmed.chars().take_while(|&c| c == marker).count();
    if run < 3 {
        return None;
    }
    Some((marker, run, &trimmed[run * marker.len_utf8()..]))
}

fn next_fence(fence: Option<(char, usize)>, line: &str) -> Option<(char, usize)> {
    match (fence, fence_marker(line)) {
        (Some((open, length)), Some((marker, run, rest))) => {
            if marker == open && run >= length && rest.chars().all(|c| matches!(c, ' ' | '\t')) {
                None
            } else {
                fence
            }
        }
        (Some(_), None) => fence,
        (None, Some((marker, run, rest))) => {
            // 反引號開頭圍欄的 info string 不可含反引號（否則視為單行行內程式碼）
            if marker == '`' && rest.contains('`') {
                None
            } else {
                Some((marker, run))
            }
        }
        (None, None) => None,
    }
}

/// 驗證單則短記錄內容：不可空白、不可含分界行、不可有未閉合的 code fence
pub fn validate_content(content: &str) -> Result<(), MemoError> {
    if content.trim().is_empty() {
        return Err(MemoError::EmptyContent);
    }
    let mut fence: Option<(char, usize)> = None;
    for line in content.split_inclusive('\n') {
        if fence.is_none() && parse_delimiter_line(line).is_some() {
            return Err(MemoError::ContainsDelimiter);
        }
        fence = next_fence(fence, line);
    }
    if fence.is_some() {
        return Err(MemoError::UnclosedCodeFence);
    }
    Ok(())
}

fn encode_with_ending(text: &str, ending: LineEnding) -> String {
    let lf = text.replace("\r\n", "\n");
    match ending {
        LineEnding::Lf => lf,
        LineEnding::CrLf => lf.replace('\n', "\r\n"),
    }
}

fn eol_str(ending: LineEnding) -> &'static str {
    match ending {
        LineEnding::Lf => "\n",
        LineEnding::CrLf => "\r\n",
    }
}

/// 每日檔中的一則短記錄區塊
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoBlock {
    time: MemoTime,
    header_line: String,
    raw_body: String,
}

impl MemoBlock {
    pub fn time(&self) -> MemoTime {
        self.time
    }

    /// 取出可編輯／渲染的短記錄內容（統一使用 `\n`，不含區塊前後分隔空行）
    pub fn content(&self) -> String {
        let (_, body, _) = split_raw_body(&self.raw_body);
        body.replace("\r\n", "\n")
    }
}

/// 將輸入的短記錄文字正規化為區塊內容格式（統一 `\n` 並去除頭尾空行）
pub fn normalize_content(content: &str) -> String {
    content.trim_matches(['\r', '\n']).replace("\r\n", "\n")
}

fn split_raw_body(raw_body: &str) -> (&str, &str, &str) {
    let core = raw_body.trim_end_matches(['\r', '\n']);
    let trailing_ws = &raw_body[core.len()..];
    let body = core.trim_start_matches(['\r', '\n']);
    let leading_ws = &core[..core.len() - body.len()];
    (leading_ws, body, trailing_ws)
}

/// 已解析的每日短記錄檔案
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyFile {
    preamble: String,
    blocks: Vec<MemoBlock>,
    ending: LineEnding,
}

impl DailyFile {
    /// 建立新的空白每日檔（含 `type: daily` front matter）
    pub fn new_daily() -> Self {
        Self {
            preamble: DAILY_FRONTMATTER.to_owned(),
            blocks: Vec::new(),
            ending: LineEnding::Lf,
        }
    }

    /// 從 UTF-8 原文解析每日檔；再輸出時位元組完全相同
    pub fn parse(source: &str) -> Self {
        let ending = detect_ending(source);
        let body_start = frontmatter::parse(source).1;
        let mut delims: Vec<(usize, &str, MemoTime)> = Vec::new();
        let mut fence: Option<(char, usize)> = None;
        let mut offset = body_start;

        for line in source[body_start..].split_inclusive('\n') {
            if fence.is_none()
                && let Some(time) = parse_delimiter_line(line)
            {
                delims.push((offset, line, time));
            }
            fence = next_fence(fence, line);
            offset += line.len();
        }

        if delims.is_empty() {
            return Self {
                preamble: source.to_owned(),
                blocks: Vec::new(),
                ending,
            };
        }

        let preamble = source[..delims[0].0].to_owned();
        let mut blocks = Vec::with_capacity(delims.len());
        for (i, &(start, header_line, time)) in delims.iter().enumerate() {
            let body_begin = start + header_line.len();
            let body_end = delims.get(i + 1).map_or(source.len(), |next| next.0);
            blocks.push(MemoBlock {
                time,
                header_line: header_line.to_owned(),
                raw_body: source[body_begin..body_end].to_owned(),
            });
        }

        Self {
            preamble,
            blocks,
            ending,
        }
    }

    pub fn blocks(&self) -> &[MemoBlock] {
        &self.blocks
    }

    pub fn block(&self, time: MemoTime) -> Result<&MemoBlock, MemoError> {
        let mut found = None;
        for block in &self.blocks {
            if block.time == time {
                if found.is_some() {
                    return Err(MemoError::DuplicateBlockTime);
                }
                found = Some(block);
            }
        }
        found.ok_or(MemoError::BlockNotFound)
    }

    /// 依規則配置新區塊時間：同分鐘無人用則用 `HH:mm`，否則改用 `HH:mm:ss` 並往後找空位
    pub fn allocate_time(&self, requested: MemoTime) -> Result<MemoTime, MemoError> {
        let same_minute = self
            .blocks
            .iter()
            .any(|b| b.time.hour == requested.hour && b.time.minute == requested.minute);
        if !same_minute {
            return Ok(MemoTime {
                hour: requested.hour,
                minute: requested.minute,
                second: None,
            });
        }

        let start = u32::from(requested.hour) * 3600
            + u32::from(requested.minute) * 60
            + u32::from(requested.second.unwrap_or(0));

        for total in start..86_400 {
            let h = (total / 3600) as u8;
            let m = ((total % 3600) / 60) as u8;
            let s = (total % 60) as u8;
            let conflicts = self
                .blocks
                .iter()
                .any(|b| b.time.occupies_second() == (h, m, s));
            if !conflicts {
                return Ok(MemoTime {
                    hour: h,
                    minute: m,
                    second: Some(s),
                });
            }
        }
        Err(MemoError::DayFull)
    }

    /// 檢查既有檔案末尾是否有未閉合的 code fence，避免附加的新區塊被吞掉
    pub fn has_unclosed_trailing_fence(&self) -> bool {
        let body_start = frontmatter::parse(&self.preamble).1;
        let mut fence: Option<(char, usize)> = None;
        for line in self.preamble[body_start..].split_inclusive('\n') {
            fence = next_fence(fence, line);
        }
        for block in &self.blocks {
            for line in block.raw_body.split_inclusive('\n') {
                fence = next_fence(fence, line);
            }
        }
        fence.is_some()
    }

    /// 在檔尾附加一則短記錄，保留前面所有位元組不動；新內容沿用檔案既有換行格式
    pub fn append_block(&mut self, time: MemoTime, content: &str) -> Result<(), MemoError> {
        validate_content(content)?;
        if self.has_unclosed_trailing_fence() {
            return Err(MemoError::UnclosedCodeFence);
        }
        let eol = eol_str(self.ending);
        let clean_body = encode_with_ending(content.trim_end_matches(['\r', '\n']), self.ending);
        let tail = self
            .blocks
            .last()
            .map_or(self.preamble.as_str(), |b| b.raw_body.as_str());

        let sep = if tail.is_empty() || tail.ends_with("\r\n\r\n") || tail.ends_with("\n\n") {
            String::new()
        } else if tail.ends_with('\n') {
            eol.to_owned()
        } else {
            format!("{eol}{eol}")
        };

        // 保持既有最後一塊（或 preamble）完全不動，將分隔換行置於新區塊之前
        // 但若以 header_line 直接起始會影響下次 parse 的 preamble/raw_body 歸屬，
        // 實際上只在序列化時與上一段末尾連接即可——把分隔附在上一段結尾最能反映真實邊界；
        // 但這樣不會更動前面的任何舊位元組，只多出尾端空行。
        if !sep.is_empty() {
            if let Some(last) = self.blocks.last_mut() {
                last.raw_body.push_str(&sep);
            } else {
                self.preamble.push_str(&sep);
            }
        }

        self.blocks.push(MemoBlock {
            time,
            header_line: format!("## {time}{eol}"),
            raw_body: format!("{clean_body}{eol}"),
        });
        Ok(())
    }

    /// 修改指定時間的區塊內容，其餘區塊與 preamble 位元組原樣不動
    pub fn update_block(&mut self, time: MemoTime, content: &str) -> Result<(), MemoError> {
        validate_content(content)?;
        let mut target_idx = None;
        for (i, block) in self.blocks.iter().enumerate() {
            if block.time == time {
                if target_idx.is_some() {
                    return Err(MemoError::DuplicateBlockTime);
                }
                target_idx = Some(i);
            }
        }
        let idx = target_idx.ok_or(MemoError::BlockNotFound)?;
        let is_last = idx + 1 >= self.blocks.len();
        let block = &mut self.blocks[idx];
        let (leading_ws, _, trailing_ws) = split_raw_body(&block.raw_body);
        let encoded = encode_with_ending(content.trim_end_matches(['\r', '\n']), self.ending);
        let trailing = if trailing_ws.is_empty() && !is_last {
            eol_str(self.ending)
        } else {
            trailing_ws
        };
        block.raw_body = format!("{leading_ws}{encoded}{trailing}");
        Ok(())
    }

    /// 刪除指定時間的區塊，其餘區塊與 preamble 位元組原樣不動
    pub fn delete_block(&mut self, time: MemoTime) -> Result<(), MemoError> {
        let mut target_idx = None;
        for (i, block) in self.blocks.iter().enumerate() {
            if block.time == time {
                if target_idx.is_some() {
                    return Err(MemoError::DuplicateBlockTime);
                }
                target_idx = Some(i);
            }
        }
        let idx = target_idx.ok_or(MemoError::BlockNotFound)?;
        self.blocks.remove(idx);
        Ok(())
    }

    /// 序列化回完整字串
    pub fn serialize(&self) -> String {
        let mut out = String::with_capacity(
            self.preamble.len()
                + self
                    .blocks
                    .iter()
                    .map(|b| b.header_line.len() + b.raw_body.len())
                    .sum::<usize>(),
        );
        out.push_str(&self.preamble);
        for block in &self.blocks {
            out.push_str(&block.header_line);
            out.push_str(&block.raw_body);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn f36_parse_roundtrip_preserves_bom_crlf_and_preamble() {
        let raw = concat!(
            "\u{feff}",
            "---\r\ntype: daily\r\ntitle: \"每日短記錄\"\r\n---\r\n",
            "前導說明文字\r\n\r\n",
            "## 09:15  \t\r\n",
            "第一則中文與 emoji 🎉\r\n",
            "## 非分界標題\r\n\r\n",
            "## 09:15:30\r\n",
            "```md\r\n## 10:00\r\n```\r\n",
            "~~~\r\n## 11:00\r\n~~~\r\n",
            "結尾沒有換行"
        );
        let parsed = DailyFile::parse(raw);
        assert_eq!(parsed.blocks().len(), 2);
        assert_eq!(parsed.blocks()[0].time().to_string(), "09:15");
        assert!(parsed.blocks()[0].content().contains("## 非分界標題"));
        assert_eq!(parsed.blocks()[1].time().to_string(), "09:15:30");
        assert_eq!(parsed.serialize(), raw);
    }

    #[test]
    fn f36_mutations_preserve_other_bytes_and_line_ending() {
        let raw =
            "\u{feff}---\r\ntype: daily\r\n---\r\n\r\n## 08:00\r\n甲   \r\n\r\n## 09:00\r\n乙\r\n";
        let mut doc = DailyFile::parse(raw);

        // 修改第一則：第二則位元組不動，且新內容使用 CRLF
        doc.update_block(MemoTime::parse("08:00").unwrap(), "甲改\n第二行")
            .unwrap();
        let after_update = doc.serialize();
        assert_eq!(
            after_update,
            "\u{feff}---\r\ntype: daily\r\n---\r\n\r\n## 08:00\r\n甲改\r\n第二行\r\n\r\n## 09:00\r\n乙\r\n"
        );

        // 新增一則：前面所有位元組不動，使用 CRLF
        let t3 = doc
            .allocate_time(MemoTime::parse("09:00").unwrap())
            .unwrap();
        assert_eq!(t3.to_string(), "09:00:01");
        doc.append_block(t3, "丙\n多行").unwrap();
        let after_append = doc.serialize();
        assert!(after_append.starts_with(&after_update));
        assert!(after_append.ends_with("\r\n## 09:00:01\r\n丙\r\n多行\r\n"));

        // 刪除第二則：第一則與第三則位元組不動
        doc.delete_block(MemoTime::parse("09:00").unwrap()).unwrap();
        assert_eq!(
            doc.serialize(),
            "\u{feff}---\r\ntype: daily\r\n---\r\n\r\n## 08:00\r\n甲改\r\n第二行\r\n\r\n## 09:00:01\r\n丙\r\n多行\r\n"
        );

        // 刪到沒有區塊時保留檔案 preamble
        doc.delete_block(MemoTime::parse("08:00").unwrap()).unwrap();
        doc.delete_block(MemoTime::parse("09:00:01").unwrap())
            .unwrap();
        assert!(doc.blocks().is_empty());
        assert_eq!(doc.serialize(), "\u{feff}---\r\ntype: daily\r\n---\r\n\r\n");
    }

    #[test]
    fn f36_validate_rejects_empty_delimiter_and_unclosed_fence() {
        assert_eq!(validate_content("   \n\t "), Err(MemoError::EmptyContent));
        assert_eq!(
            validate_content("前文\n## 12:34\n後文"),
            Err(MemoError::ContainsDelimiter)
        );
        assert_eq!(
            validate_content("前文\n## 23:59:59   \n"),
            Err(MemoError::ContainsDelimiter)
        );
        assert_eq!(
            validate_content("```rust\nlet x = 1;"),
            Err(MemoError::UnclosedCodeFence)
        );
        assert_eq!(
            validate_content("~~~~\n```\n~~~~\n```"),
            Err(MemoError::UnclosedCodeFence)
        );
        // 合法：閉合圍欄內含分界行、單行行內反引號、無效時間標題
        assert!(validate_content("```\n## 12:34\n```").is_ok());
        assert!(validate_content("~~~\n## 12:34:56\n~~~").is_ok());
        assert!(validate_content("單行 ```inline``` 沒問題").is_ok());
        assert!(validate_content("## 24:00\n## 12:60\n## 一般標題").is_ok());
    }

    #[test]
    fn f36_time_allocation_and_date_validation() {
        assert_eq!(
            daily_path("2024-02-29").unwrap().as_str(),
            "journal/2024/2024-02-29.md"
        );
        assert_eq!(daily_path("2025-02-29"), Err(MemoError::InvalidDate));
        assert_eq!(daily_path("2026-13-01"), Err(MemoError::InvalidDate));

        let mut doc = DailyFile::new_daily();
        let req = MemoTime::parse("09:15:10").unwrap();
        let t1 = doc.allocate_time(req).unwrap();
        assert_eq!(t1.to_string(), "09:15");
        doc.append_block(t1, "a").unwrap();

        let t2 = doc.allocate_time(req).unwrap();
        assert_eq!(t2.to_string(), "09:15:10");
        doc.append_block(t2, "b").unwrap();

        let t3 = doc.allocate_time(req).unwrap();
        assert_eq!(t3.to_string(), "09:15:11");
        doc.append_block(t3, "c").unwrap();

        // 若請求無秒且 09:15 已存在，避開 09:15 改取 09:15:01
        let t4 = doc
            .allocate_time(MemoTime::parse("09:15").unwrap())
            .unwrap();
        assert_eq!(t4.to_string(), "09:15:01");
    }

    proptest! {
        #[test]
        fn t43_roundtrip_arbitrary_text_is_byte_identical(
            bom in prop::bool::ANY,
            crlf in prop::bool::ANY,
            preamble in "[\\PC\\n]{0,80}",
            bodies in proptest::collection::vec(
                (
                    0u8..24,
                    0u8..60,
                    prop::option::of(0u8..60),
                    prop::bool::ANY,
                    "[a-zA-Z0-9 中文🎉\\n`~#>]{1,60}"
                ),
                0..6
            )
        ) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut raw = String::new();
            if bom {
                raw.push('\u{feff}');
            }
            raw.push_str("---");
            raw.push_str(eol);
            raw.push_str("type: daily");
            raw.push_str(eol);
            raw.push_str("---");
            raw.push_str(eol);
            raw.push_str(&preamble.replace('\r', ""));
            if !raw.ends_with('\n') {
                raw.push_str(eol);
            }
            for (h, m, s, trail_ws, body) in &bodies {
                let t = MemoTime { hour: *h, minute: *m, second: *s };
                raw.push_str(&format!("## {t}"));
                if *trail_ws {
                    raw.push_str("  \t");
                }
                raw.push_str(eol);
                raw.push_str(&body.replace("\r\n", "\n").replace('\n', eol));
                raw.push_str(eol);
            }

            let parsed = DailyFile::parse(&raw);
            prop_assert_eq!(parsed.serialize(), raw);
        }

        #[test]
        fn t43_append_never_modifies_existing_prefix(
            bom in prop::bool::ANY,
            crlf in prop::bool::ANY,
            existing_body in "a[a-zA-Z0-9 中文🚀]{0,39}",
            new_body in "b[a-zA-Z0-9 中文🎉]{0,39}"
        ) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut raw = String::new();
            if bom {
                raw.push('\u{feff}');
            }
            raw.push_str(&format!("---{eol}type: daily{eol}---{eol}{eol}## 10:00{eol}{existing_body}{eol}"));
            let mut parsed = DailyFile::parse(&raw);
            let t = parsed.allocate_time(MemoTime::parse("10:00").unwrap()).unwrap();
            parsed.append_block(t, &new_body).unwrap();
            let out = parsed.serialize();
            prop_assert!(out.starts_with(&raw));
            if crlf {
                prop_assert!(!out.replace("\r\n", "").contains('\n'));
            }
        }
    }
}
