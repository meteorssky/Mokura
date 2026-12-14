//! 搜尋用的切詞與正規化（COR-08、F2、F23）。
//!
//! 正規化：NFKC（全形轉半形）、小寫、繁體轉簡體（逐字）。
//! 中日韓文字切成雙字（bigram）序列，另存單字供一個字的查詢；英數字照詞切。
//! 查詢另外展開兩岸用詞（資料 ↔ 数据），所以任一寫法都找得到。

use std::sync::OnceLock;

use ferrous_opencc::{OpenCC, config::BuiltinConfig};
use unicode_normalization::UnicodeNormalization as _;

fn converter(
    cell: &'static OnceLock<Option<OpenCC>>,
    config: BuiltinConfig,
) -> Option<&'static OpenCC> {
    cell.get_or_init(|| OpenCC::from_config(config).ok())
        .as_ref()
}

fn convert(cell: &'static OnceLock<Option<OpenCC>>, config: BuiltinConfig, text: &str) -> String {
    converter(cell, config).map_or_else(|| text.to_owned(), |cc| cc.convert(text))
}

fn simplify(text: &str) -> String {
    static T2S: OnceLock<Option<OpenCC>> = OnceLock::new();
    convert(&T2S, BuiltinConfig::T2s, text)
}

/// 索引與查詢共用的正規化
pub fn normalize(text: &str) -> String {
    let folded: String = text.nfkc().flat_map(char::to_lowercase).collect();
    simplify(&folded)
}

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}'    // 假名
        | '\u{3100}'..='\u{312f}'  // 注音
        | '\u{3400}'..='\u{4dbf}'
        | '\u{4e00}'..='\u{9fff}'
        | '\u{ac00}'..='\u{d7af}'  // 韓文
        | '\u{f900}'..='\u{faff}'
        | '\u{20000}'..='\u{3ffff}')
}

#[derive(Debug, PartialEq, Eq)]
enum Run {
    Cjk(Vec<char>),
    Word(String),
}

fn runs(normalized: &str) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut open = false;
    for c in normalized.chars() {
        if is_cjk(c) {
            match out.last_mut() {
                Some(Run::Cjk(chars)) if open => chars.push(c),
                _ => out.push(Run::Cjk(vec![c])),
            }
            open = true;
        } else if c.is_alphanumeric() {
            match out.last_mut() {
                Some(Run::Word(word)) if open => word.push(c),
                _ => out.push(Run::Word(c.to_string())),
            }
            open = true;
        } else {
            open = false;
        }
    }
    out
}

fn bigrams(chars: &[char]) -> Vec<String> {
    if chars.len() < 2 {
        return chars.iter().map(char::to_string).collect();
    }
    chars.windows(2).map(|pair| pair.iter().collect()).collect()
}

/// 回傳（雙字與詞的序列、單字序列），以空白分隔，直接交給 FTS。
pub fn index_text(text: &str) -> (String, String) {
    let mut stream = Vec::new();
    let mut singles = Vec::new();
    for run in runs(&normalize(text)) {
        match run {
            Run::Cjk(chars) => {
                stream.extend(bigrams(&chars));
                singles.extend(chars.iter().map(char::to_string));
            }
            Run::Word(word) => stream.push(word),
        }
    }
    (stream.join(" "), singles.join(" "))
}

/// 一個查詢詞的各種寫法（已正規化、不重複）
pub fn variants(term: &str) -> Vec<String> {
    static TW2SP: OnceLock<Option<OpenCC>> = OnceLock::new();
    static S2TWP: OnceLock<Option<OpenCC>> = OnceLock::new();
    let folded: String = term.nfkc().flat_map(char::to_lowercase).collect();
    let mut out = vec![simplify(&folded)];
    for other in [
        normalize(&convert(&TW2SP, BuiltinConfig::Tw2sp, &folded)),
        normalize(&convert(&S2TWP, BuiltinConfig::S2twp, &folded)),
    ] {
        if !out.contains(&other) {
            out.push(other);
        }
    }
    out
}

/// 查詢的最小比對單位（DBM-06）。兩種索引引擎各自轉成自己的語法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Atom {
    /// 一個中日韓單字
    Single(String),
    /// 連續的雙字：一個就是兩字詞，多個是詞組
    Phrase(Vec<String>),
    /// 英數字詞的開頭
    Prefix(String),
}

/// 一個空白分隔的查詢詞：任一寫法命中即可，寫法內的每個單位都要命中
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub alternatives: Vec<Vec<Atom>>,
}

/// 解析使用者輸入。所有詞要全部命中；沒有可搜尋的字回傳空清單。
pub fn parse_query(input: &str) -> Vec<Term> {
    let mut terms = Vec::new();
    for term in input.split_whitespace().take(16) {
        let alternatives: Vec<Vec<Atom>> = variants(term)
            .into_iter()
            .map(|variant| {
                runs(&variant)
                    .into_iter()
                    .map(|run| match run {
                        Run::Cjk(chars) if chars.len() == 1 => Atom::Single(chars[0].to_string()),
                        Run::Cjk(chars) => Atom::Phrase(bigrams(&chars)),
                        Run::Word(word) => Atom::Prefix(word),
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|atoms| !atoms.is_empty())
            .collect();
        if !alternatives.is_empty() {
            terms.push(Term { alternatives });
        }
    }
    terms
}

/// 把使用者輸入轉成 FTS5 查詢。輸入中的 FTS 語法一律當成一般文字。
pub fn fts_query(input: &str) -> Option<String> {
    let atom = |atom: &Atom| match atom {
        Atom::Single(c) => format!("uni : \"{c}\""),
        Atom::Phrase(grams) => format!("{{title tags body}} : \"{}\"", grams.join(" ")),
        Atom::Prefix(word) => format!("{{title tags body}} : \"{word}\" *"),
    };
    let terms: Vec<String> = parse_query(input)
        .iter()
        .map(|term| {
            let alternatives: Vec<String> = term
                .alternatives
                .iter()
                .map(|atoms| {
                    let atoms: Vec<String> = atoms.iter().map(atom).collect();
                    format!("({})", atoms.join(" AND "))
                })
                .collect();
            format!("({})", alternatives.join(" OR "))
        })
        .collect();
    (!terms.is_empty()).then(|| terms.join(" AND "))
}

/// 摘要：第一個含任一查詢詞的行。沒有就回傳空字串。
pub fn snippet(body: &str, query: &str) -> String {
    let wanted: Vec<String> = query
        .split_whitespace()
        .take(16)
        .flat_map(variants)
        .filter(|v| !v.is_empty())
        .collect();
    for line in body.lines() {
        let normalized = normalize(line);
        let found = wanted
            .iter()
            .filter_map(|term| normalized.find(term.as_str()))
            .min();
        if let Some(position) = found {
            // 正規化後字數與原文大致一致，往前留一點上下文
            let skip = normalized[..position].chars().count().saturating_sub(30);
            return line.trim().chars().skip(skip).take(120).collect();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn cor08_bigrams_words_and_width() {
        let (stream, singles) = index_text("會議紀錄 ＧＰＵＩ編輯器，v0.13 的");
        assert_eq!(stream, "会议 议纪 纪录 gpui 编辑 辑器 v0 13 的");
        assert_eq!(singles, "会 议 纪 录 编 辑 器 的");
        assert_eq!(index_text("，。！"), (String::new(), String::new()));
    }

    /// F23：兩岸用詞與繁簡互通。
    #[test]
    fn cor08_variants_cross_traditional_and_simplified() {
        assert!(variants("資料").contains(&normalize("数据")));
        assert!(variants("数据").contains(&normalize("資料")));
        assert!(variants("軟體").contains(&"软件".to_owned()));
    }

    #[test]
    fn cor08_query_syntax_is_not_injectable() {
        assert_eq!(fts_query("  \"*() : - "), None);
        let query = fts_query("a\" OR b NEAR(").unwrap();
        assert!(!query.contains("NEAR("), "{query}");
    }

    /// DBM-06：與引擎無關的查詢結構。
    #[test]
    fn dbm06_parse_query_structure() {
        let terms = parse_query("紀 會議紀 Rust*");
        assert_eq!(terms[0].alternatives[0], [Atom::Single("纪".into())]);
        assert_eq!(
            terms[1].alternatives[0],
            [Atom::Phrase(vec!["会议".into(), "议纪".into()])]
        );
        assert_eq!(terms[2].alternatives, [[Atom::Prefix("rust".into())]]);
        assert!(parse_query(" \"*() ").is_empty());
    }

    #[test]
    fn snippet_shows_matching_line() {
        assert_eq!(
            snippet("# 標題\n這裡有数据分析\n", "資料"),
            "這裡有数据分析"
        );
        assert_eq!(snippet("abc", "z"), "");
    }

    proptest! {
        #[test]
        fn cor08_any_input_is_safe(text in "\\PC{0,60}") {
            let _ = index_text(&text);
            let _ = fts_query(&text);
            let _ = snippet(&text, &text);
        }
    }
}
