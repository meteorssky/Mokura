//! 建立日期三順位解析（F32、DL-085）。
//!
//! 順序：front matter `created` → Git 首次 commit 時間 → 檔案修改時間。
//! 本模組只有純函式：不讀檔案系統、不查 Git、不連網路；Git 時間與檔案時間由呼叫端帶入。
//! 解析結果只供索引使用，不寫回筆記（DL-085）。

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// [`parse_created`] 接受的最長字元數。最長合法形式
/// `9999-12-31T23:59:59.999999999-23:59` 為 35 字元，預留餘地；
/// 超過即拒，避免對超長輸入做多餘掃描。
const MAX_INPUT_LEN: usize = 64;

/// `created` 無法解析的原因；呼叫端據此記警告（F32、DL-085）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreatedError {
    /// 格式不符合 `YYYY-MM-DD` 或 ISO 8601（字元、長度或分隔符錯誤）
    Malformed,
    /// 格式正確但數值不存在（如 2026-02-30、25:00、閏秒 60）
    Nonexistent,
}

impl fmt::Display for CreatedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => f.write_str("格式不符合 YYYY-MM-DD 或 ISO 8601"),
            Self::Nonexistent => f.write_str("日期或時間不存在"),
        }
    }
}

impl std::error::Error for CreatedError {}

/// 建立日期的來源順位（DL-085），由優先至退路
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CreatedSource {
    /// front matter `created` 欄位
    FrontMatter,
    /// Git 首次 commit 時間
    GitFirstCommit,
    /// 檔案修改時間
    FileModified,
}

/// 建立日期解析結果。三個順位都不可用時 `at` 與 `source` 皆為 `None`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCreated {
    /// 建立時間；三個順位都不可用時為 `None`
    pub at: Option<SystemTime>,
    /// `at` 的來源順位；`at` 為 `None` 時為 `None`
    pub source: Option<CreatedSource>,
    /// front matter `created` 有值但無法解析時的原因，呼叫端據此記警告；
    /// 解析成功或沒有此欄位時為 `None`
    pub created_error: Option<CreatedError>,
}

/// 依 DL-085 的順序解析建立日期：front matter `created` → Git 首次 commit → 檔案修改時間。
///
/// - `created` 是 front matter `created` 的原字串，可為 `None`（欄位不存在）。
/// - `created` 有值但無法解析時退回下一順位，原因記在 [`ResolvedCreated::created_error`]。
/// - `git_first_commit` 與 `file_modified` 由呼叫端提供（查 Git 與讀檔案不是本純函式的範圍）。
/// - 三個順位都不可用時回傳全 `None`，但 `created_error` 仍可能帶原因。
pub fn resolve_created(
    created: Option<&str>,
    git_first_commit: Option<SystemTime>,
    file_modified: Option<SystemTime>,
) -> ResolvedCreated {
    let mut created_error = None;
    if let Some(raw) = created {
        match parse_created(raw) {
            Ok(at) => {
                return ResolvedCreated {
                    at: Some(at),
                    source: Some(CreatedSource::FrontMatter),
                    created_error: None,
                };
            }
            Err(error) => created_error = Some(error),
        }
    }
    let fallback = git_first_commit
        .map(|at| (at, CreatedSource::GitFirstCommit))
        .or_else(|| file_modified.map(|at| (at, CreatedSource::FileModified)));
    match fallback {
        Some((at, source)) => ResolvedCreated {
            at: Some(at),
            source: Some(source),
            created_error,
        },
        None => ResolvedCreated {
            at: None,
            source: None,
            created_error,
        },
    }
}

/// 解析 front matter `created`，回傳對應的 UTC 時間。
///
/// 接受的形式：
/// - `YYYY-MM-DD`：視為當日 00:00:00 UTC。
/// - `YYYY-MM-DDTHH:MM[:SS[.fraction]]`：秒與小數秒可省略；小數秒取前 9 位（奈秒），多餘截斷。
/// - 時區偏移 `Z`、`±HH:MM` 或 `±HHMM`（也接受只有時數的 `±HH`）；省略時視為 UTC。
///
/// 其他約定：
/// - 前後空白會修剪；長度超過 [`MAX_INPUT_LEN`] 直接判 [`CreatedError::Malformed`]。
/// - 只接受西曆（proleptic Gregorian），年分限 4 位數（0000–9999）。
/// - `T` 與 `Z` 須大寫；秒不得為 60（不接受閏秒）。
/// - 格式（字元、長度、分隔符）錯誤回 [`CreatedError::Malformed`]；
///   格式正確但日期或時間數值不存在回 [`CreatedError::Nonexistent`]。
pub fn parse_created(raw: &str) -> Result<SystemTime, CreatedError> {
    let text = raw.trim();
    if text.len() < 10 || text.len() > MAX_INPUT_LEN {
        return Err(CreatedError::Malformed);
    }
    let bytes = text.as_bytes();
    let (year, month, day) = parse_date_part(bytes)?;
    if bytes.len() == 10 {
        let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
        let secs = days.checked_mul(86_400).ok_or(CreatedError::Nonexistent)?;
        return Ok(to_system_time(secs, 0));
    }
    if bytes[10] != b'T' {
        return Err(CreatedError::Malformed);
    }
    let (hour, minute, second, nanos, pos) = parse_time_part(bytes, 11)?;
    let offset_secs = if pos == bytes.len() {
        0 // 無時區偏移：視為 UTC
    } else {
        parse_offset_part(bytes, pos)?
    };
    let days = days_from_civil(i64::from(year), i64::from(month), i64::from(day));
    let secs = days
        .checked_mul(86_400)
        .and_then(|base| {
            base.checked_add(i64::from(hour) * 3_600)
                .and_then(|t| t.checked_add(i64::from(minute) * 60))
                .and_then(|t| t.checked_add(i64::from(second)))
                .and_then(|t| t.checked_sub(offset_secs))
        })
        .ok_or(CreatedError::Nonexistent)?;
    Ok(to_system_time(secs, nanos))
}

/// 解析並驗證起頭的 `YYYY-MM-DD`，回傳 `(年, 月, 日)`。
fn parse_date_part(bytes: &[u8]) -> Result<(u16, u8, u8), CreatedError> {
    if bytes.len() < 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return Err(CreatedError::Malformed);
    }
    let year = digits_value(&bytes[0..4]) as u16;
    let month = digits_value(&bytes[5..7]) as u8;
    let day = digits_value(&bytes[8..10]) as u8;
    if !(1..=12).contains(&month) {
        return Err(CreatedError::Nonexistent);
    }
    let max_day = if month == 2 {
        let leap =
            (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
        if leap { 29 } else { 28 }
    } else if matches!(month, 4 | 6 | 9 | 11) {
        30
    } else {
        31
    };
    if day == 0 || day > max_day {
        return Err(CreatedError::Nonexistent);
    }
    Ok((year, month, day))
}

/// 解析 `pos` 起的 `HH:MM[:SS[.fraction]]`，回傳 `(時, 分, 秒, 奈秒, 結束位置)`。
fn parse_time_part(bytes: &[u8], pos: usize) -> Result<(u8, u8, u8, u32, usize), CreatedError> {
    let end = bytes.len();
    if pos + 5 > end
        || !bytes[pos..pos + 2].iter().all(u8::is_ascii_digit)
        || bytes[pos + 2] != b':'
        || !bytes[pos + 3..pos + 5].iter().all(u8::is_ascii_digit)
    {
        return Err(CreatedError::Malformed);
    }
    let hour = digits_value(&bytes[pos..pos + 2]) as u8;
    let minute = digits_value(&bytes[pos + 3..pos + 5]) as u8;
    if hour > 23 || minute > 59 {
        return Err(CreatedError::Nonexistent);
    }
    let mut next = pos + 5;
    let mut second = 0u8;
    let mut nanos = 0u32;
    if next < end && bytes[next] == b':' {
        if next + 3 > end || !bytes[next + 1..next + 3].iter().all(u8::is_ascii_digit) {
            return Err(CreatedError::Malformed);
        }
        second = digits_value(&bytes[next + 1..next + 3]) as u8;
        if second > 59 {
            return Err(CreatedError::Nonexistent);
        }
        next += 3;
        if next < end && bytes[next] == b'.' {
            let dot = next;
            next += 1;
            let mut scale = 100_000_000u32; // 第 1 位小數的奈秒權重 10^8
            while next < end && bytes[next].is_ascii_digit() {
                if scale > 0 {
                    nanos += u32::from(bytes[next] - b'0') * scale;
                    scale /= 10;
                }
                next += 1;
            }
            if next == dot + 1 {
                // 小數點後沒有任何數字
                return Err(CreatedError::Malformed);
            }
        }
    }
    Ok((hour, minute, second, nanos, next))
}

/// 解析 `pos` 起的時區偏移：`Z`、`±HH:MM` 或 `±HHMM`（含只有時數的 `±HH`）。
/// 回傳偏移秒數； UTC 以東為正。
fn parse_offset_part(bytes: &[u8], pos: usize) -> Result<i64, CreatedError> {
    let end = bytes.len();
    if bytes[pos] == b'Z' {
        if pos + 1 != end {
            return Err(CreatedError::Malformed);
        }
        return Ok(0);
    }
    let sign = match bytes[pos] {
        b'+' => 1,
        b'-' => -1,
        _ => return Err(CreatedError::Malformed),
    };
    if pos + 3 > end || !bytes[pos + 1..pos + 3].iter().all(u8::is_ascii_digit) {
        return Err(CreatedError::Malformed);
    }
    let hour = digits_value(&bytes[pos + 1..pos + 3]) as u8;
    let mut minute = 0u8;
    let mut next = pos + 3;
    if next < end {
        match bytes[next] {
            b':' => {
                if next + 3 > end || !bytes[next + 1..next + 3].iter().all(u8::is_ascii_digit) {
                    return Err(CreatedError::Malformed);
                }
                minute = digits_value(&bytes[next + 1..next + 3]) as u8;
                next += 3;
            }
            digit if digit.is_ascii_digit() => {
                if next + 2 > end || !bytes[next..next + 2].iter().all(u8::is_ascii_digit) {
                    return Err(CreatedError::Malformed);
                }
                minute = digits_value(&bytes[next..next + 2]) as u8;
                next += 2;
            }
            _ => return Err(CreatedError::Malformed),
        }
    }
    if next != end {
        return Err(CreatedError::Malformed);
    }
    if hour > 23 || minute > 59 {
        return Err(CreatedError::Nonexistent);
    }
    Ok(sign * (i64::from(hour) * 3_600 + i64::from(minute) * 60))
}

/// 定寬且全為數字的 ASCII 字串轉數值。呼叫端已驗證過格式，不會溢位。
fn digits_value(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0, |acc, &b| acc * 10 + u32::from(b - b'0'))
}

/// 1970-01-01 起算的天數（proleptic Gregorian； epochs 前為負值）。
/// Howard Hinnant 的 `days_from_civil` 演算法。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = (month + 9) % 12; // [0, 11]，以三月為年始
    let doy = (153 * mp + 2) / 5 + day - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 將 Unix 紀元秒（可為負）加奈秒轉成 [`SystemTime`]，不 panic。
///
/// 紀元前的日期以 [`UNIX_EPOCH`] 減去時間跨度表示。[`parse_created`] 的輸出
/// 限在 0000–9999 年，任何平台都表得到；若呼叫端直接給超出平台範圍的值
/// （如 Windows 上早於 1601 年），退為 [`UNIX_EPOCH`]。
fn to_system_time(secs: i64, nanos: u32) -> SystemTime {
    let whole = Duration::from_secs(secs.unsigned_abs());
    let fraction = Duration::from_nanos(u64::from(nanos));
    if secs >= 0 {
        UNIX_EPOCH
            .checked_add(whole)
            .and_then(|base| base.checked_add(fraction))
            .unwrap_or(UNIX_EPOCH)
    } else {
        UNIX_EPOCH
            .checked_sub(whole)
            .and_then(|base| base.checked_sub(fraction))
            .unwrap_or(UNIX_EPOCH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    // 已知錨點（ independently 計算，不用本模組的演算法）：
    const EPOCH_2000_01_01: i64 = 946_684_800; // 2000-01-01T00:00:00Z
    const EPOCH_2024_02_29: i64 = 1_709_164_800; // 2024-02-29T00:00:00Z
    const EPOCH_2026_12_15: i64 = 1_797_292_800; // 2026-12-15T00:00:00Z
    const EPOCH_1969_07_20: i64 = -14_256_000; // 1969-07-20T00:00:00Z（紀元前 165 天）

    fn at(secs: i64) -> SystemTime {
        to_system_time(secs, 0)
    }

    fn secs_of(time: SystemTime) -> i64 {
        match time.duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_secs()).unwrap(),
            Err(e) => -i64::try_from(e.duration().as_secs()).unwrap(),
        }
    }

    #[test]
    fn f32_date_only_is_midnight_utc() {
        assert_eq!(parse_created("2026-12-15").unwrap(), at(EPOCH_2026_12_15));
        assert_eq!(
            parse_created("2026-12-15").unwrap(),
            parse_created("2026-12-15T00:00:00Z").unwrap()
        );
    }

    #[test]
    fn f32_iso8601_with_z() {
        assert_eq!(
            parse_created("2026-12-15T12:30:45Z").unwrap(),
            at(EPOCH_2026_12_15 + 12 * 3_600 + 30 * 60 + 45)
        );
        assert_eq!(
            parse_created("2000-01-01T00:00:00Z").unwrap(),
            at(EPOCH_2000_01_01)
        );
    }

    #[test]
    fn f32_timezone_offsets() {
        // +08:00 的 08:00 即 UTC 00:00
        assert_eq!(
            parse_created("2026-12-15T08:00:00+08:00").unwrap(),
            at(EPOCH_2026_12_15)
        );
        // -05:00 的 00:00 即 UTC 05:00
        assert_eq!(
            parse_created("2026-12-15T00:00:00-05:00").unwrap(),
            at(EPOCH_2026_12_15 + 5 * 3_600)
        );
        // 緊湊形式與只有時數的形式
        assert_eq!(
            parse_created("2026-12-15T08:00:00+0800").unwrap(),
            at(EPOCH_2026_12_15)
        );
        assert_eq!(
            parse_created("2026-12-15T08:00:00+08").unwrap(),
            at(EPOCH_2026_12_15)
        );
        // 偏移跨日：+14:00 的 02:00 是前一日 UTC 12:00
        assert_eq!(
            parse_created("2026-12-16T02:00:00+14:00").unwrap(),
            at(EPOCH_2026_12_15 + 12 * 3_600)
        );
    }

    #[test]
    fn f32_missing_offset_and_seconds_mean_utc() {
        assert_eq!(
            parse_created("2026-12-15T00:00:00").unwrap(),
            at(EPOCH_2026_12_15)
        );
        assert_eq!(
            parse_created("2026-12-15T23:59").unwrap(),
            at(EPOCH_2026_12_15 + 86_340)
        );
    }

    #[test]
    fn f32_fractional_seconds() {
        let base = "2026-12-15T00:00:00";
        assert_eq!(
            parse_created(&format!("{base}.5Z")).unwrap(),
            parse_created(&format!("{base}.500000000Z")).unwrap()
        );
        assert_eq!(
            parse_created(&format!("{base}.25Z")).unwrap(),
            parse_created(&format!("{base}.250Z")).unwrap()
        );
        // 超過 9 位截斷；全零等價於無小數
        assert_eq!(
            parse_created(&format!("{base}.1234567890123Z")).unwrap(),
            parse_created(&format!("{base}.123456789Z")).unwrap()
        );
        assert_eq!(
            parse_created(&format!("{base}.000Z")).unwrap(),
            parse_created(&format!("{base}Z")).unwrap()
        );
        // 小數秒不影響整秒數
        assert_eq!(
            secs_of(parse_created(&format!("{base}.999Z")).unwrap()),
            EPOCH_2026_12_15
        );
    }

    #[test]
    fn f32_leap_years() {
        assert_eq!(parse_created("2024-02-29").unwrap(), at(EPOCH_2024_02_29));
        // 2000 年是閏年（400 的倍數）
        assert_eq!(
            parse_created("2000-02-29").unwrap(),
            at(EPOCH_2000_01_01 + 59 * 86_400)
        );
        // 1900 與 2100 不是閏年（100 的倍數但非 400）
        assert_eq!(parse_created("1900-02-29"), Err(CreatedError::Nonexistent));
        assert_eq!(parse_created("2100-02-29"), Err(CreatedError::Nonexistent));
        assert_eq!(parse_created("2026-02-29"), Err(CreatedError::Nonexistent));
    }

    #[test]
    fn f32_pre_epoch_dates() {
        // 1969-07-20 在 Unix 紀元前
        assert_eq!(parse_created("1969-07-20").unwrap(), at(EPOCH_1969_07_20));
        assert!(parse_created("1969-07-20").unwrap() < UNIX_EPOCH);
        assert_eq!(
            secs_of(parse_created("1969-07-20T12:00:00Z").unwrap()),
            EPOCH_1969_07_20 + 43_200
        );
    }

    #[test]
    fn f32_malformed_inputs() {
        let cases = [
            "",
            "   ",
            "\t\n",
            "2026-12-1",
            "26-12-15",
            "2026-12-155",
            "2026/12/15",
            "2026-12-15T",
            "2026-12-15 00:00:00",
            "2026-12-15t00:00:00Z",
            "2026-12-15T00:00:00z",
            "2026-12-15T00:00:",
            "2026-12-15T00:00:0",
            "2026-12-15T00:00:00.",
            "2026-12-15T00:00:00.+08:00",
            "2026-12-15T00:00:00+",
            "2026-12-15T00:00:00+08:0",
            "2026-12-15T00:00:00+8:00",
            "2026-12-15T00:00:00Zz",
            "2026-12-15T00:00:00Z+08:00",
            "2026-12-15T00:00:00+08:00extra",
            "not-a-date-at-all",
            "２０２６-１２-１５",
            "2026-12-15T00:0a:00Z",
        ];
        for case in cases {
            assert_eq!(
                parse_created(case),
                Err(CreatedError::Malformed),
                "應判為格式錯誤：{case:?}"
            );
        }
    }

    #[test]
    fn f32_nonexistent_dates() {
        let cases = [
            "2026-00-10",
            "2026-13-01",
            "2026-01-00",
            "2026-02-30",
            "2026-04-31",
            "2026-12-00",
            "2025-02-29",
        ];
        for case in cases {
            assert_eq!(
                parse_created(case),
                Err(CreatedError::Nonexistent),
                "應判為日期不存在：{case:?}"
            );
        }
    }

    #[test]
    fn f32_nonexistent_times() {
        let cases = [
            "2026-12-15T24:00",
            "2026-12-15T23:60",
            "2026-12-15T12:00:60",
            "2026-12-15T12:00:00+24:00",
            "2026-12-15T12:00:00+08:60",
        ];
        for case in cases {
            assert_eq!(
                parse_created(case),
                Err(CreatedError::Nonexistent),
                "應判為數值不存在：{case:?}"
            );
        }
    }

    #[test]
    fn f32_bounds_and_oversized() {
        // 最長合法形式（35 字元）
        assert!(parse_created("9999-12-31T23:59:59.999999999-23:59").is_ok());
        // 超過上限直接拒絕，不掃內文
        assert_eq!(
            parse_created(&"2026-12-15".repeat(10)),
            Err(CreatedError::Malformed)
        );
        assert_eq!(
            parse_created(&"x".repeat(1_000_000)),
            Err(CreatedError::Malformed)
        );
        // 恰好 64 字元但內容無效
        assert_eq!(
            parse_created(&format!("2026-12-15{}", "x".repeat(MAX_INPUT_LEN - 10))),
            Err(CreatedError::Malformed)
        );
    }

    #[test]
    fn f32_trims_surrounding_whitespace() {
        assert_eq!(
            parse_created("  2026-12-15  ").unwrap(),
            at(EPOCH_2026_12_15)
        );
        assert_eq!(
            parse_created("\t2026-12-15T00:00:00Z\n").unwrap(),
            at(EPOCH_2026_12_15)
        );
    }

    #[test]
    fn f32_front_matter_wins_over_git_and_file() {
        let git = at(100);
        let file = at(200);
        let resolved = resolve_created(Some("2026-12-15"), Some(git), Some(file));
        assert_eq!(resolved.at, Some(at(EPOCH_2026_12_15)));
        assert_eq!(resolved.source, Some(CreatedSource::FrontMatter));
        assert_eq!(resolved.created_error, None);
    }

    #[test]
    fn f32_fallback_to_git() {
        let git = at(100);
        let resolved = resolve_created(None, Some(git), Some(at(200)));
        assert_eq!(resolved.at, Some(git));
        assert_eq!(resolved.source, Some(CreatedSource::GitFirstCommit));
        assert_eq!(resolved.created_error, None);
    }

    #[test]
    fn f32_fallback_to_file() {
        let file = at(200);
        let resolved = resolve_created(None, None, Some(file));
        assert_eq!(resolved.at, Some(file));
        assert_eq!(resolved.source, Some(CreatedSource::FileModified));
        assert_eq!(resolved.created_error, None);
    }

    #[test]
    fn f32_all_missing() {
        let resolved = resolve_created(None, None, None);
        assert_eq!(resolved.at, None);
        assert_eq!(resolved.source, None);
        assert_eq!(resolved.created_error, None);
    }

    #[test]
    fn f32_bad_created_reports_error_and_falls_back() {
        let git = at(100);
        let file = at(200);
        for raw in ["", "  ", "not-a-date", "2026-02-30", "2026-12-15T25:00"] {
            let expected = if raw == "2026-02-30" || raw == "2026-12-15T25:00" {
                CreatedError::Nonexistent
            } else {
                CreatedError::Malformed
            };
            let resolved = resolve_created(Some(raw), Some(git), Some(file));
            assert_eq!(resolved.at, Some(git), "應退回 Git：{raw:?}");
            assert_eq!(resolved.source, Some(CreatedSource::GitFirstCommit));
            assert_eq!(resolved.created_error, Some(expected), "{raw:?}");
        }
    }

    #[test]
    fn f32_bad_created_without_git_or_file() {
        let resolved = resolve_created(Some("2026-13-01"), None, None);
        assert_eq!(resolved.at, None);
        assert_eq!(resolved.source, None);
        assert_eq!(resolved.created_error, Some(CreatedError::Nonexistent));
    }

    #[test]
    fn f32_bad_created_falls_back_to_file_when_no_git() {
        let file = at(200);
        let resolved = resolve_created(Some("garbage"), None, Some(file));
        assert_eq!(resolved.at, Some(file));
        assert_eq!(resolved.source, Some(CreatedSource::FileModified));
        assert_eq!(resolved.created_error, Some(CreatedError::Malformed));
    }

    #[test]
    fn f32_valid_created_without_git_or_file() {
        let resolved = resolve_created(Some("2026-12-15"), None, None);
        assert_eq!(resolved.at, Some(at(EPOCH_2026_12_15)));
        assert_eq!(resolved.source, Some(CreatedSource::FrontMatter));
        assert_eq!(resolved.created_error, None);
    }

    #[test]
    fn f32_to_system_time_extreme_values_do_not_panic() {
        // 防禦性：parse_created 的輸出有界（0000–9999 年），
        // 但即使直接給超出平台範圍的值也不應 panic。
        let _ = to_system_time(i64::MAX, 999_999_999);
        let _ = to_system_time(i64::MIN, 0);
    }

    #[test]
    fn f32_error_display_is_message_ready() {
        assert_eq!(
            CreatedError::Malformed.to_string(),
            "格式不符合 YYYY-MM-DD 或 ISO 8601"
        );
        assert_eq!(CreatedError::Nonexistent.to_string(), "日期或時間不存在");
    }

    proptest! {
        #[test]
        fn f32_parse_never_panics(raw in "\\PC*") {
            let _ = parse_created(&raw);
        }

        #[test]
        fn f32_resolve_keeps_source_and_time_consistent(
            created in prop::option::of("\\PC*"),
            // 限制在筆記日期可能的範圍（約 0000–9999 年），避開平台無法表示的值
            git in prop::option::of(-63_000_000_000i64..=254_000_000_000),
            file in prop::option::of(-63_000_000_000i64..=254_000_000_000),
        ) {
            let resolved = resolve_created(
                created.as_deref(),
                git.map(at),
                file.map(at),
            );
            prop_assert_eq!(resolved.at.is_some(), resolved.source.is_some());
        }
    }
}
