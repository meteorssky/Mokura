//! 本機快速搜尋：逐檔比對子字串，中文兩字詞可命中。

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// 相對於根目錄，用 `/` 分隔
    pub name: String,
    /// 內文命中的那一行；只命中檔名時為空
    pub snippet: String,
}

/// 空白分隔的每個詞都要出現在檔名或內文。檔名全中的排在前面。
pub fn search(notes: &[PathBuf], root: &Path, query: &str, limit: usize) -> Vec<Hit> {
    let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut by_name = Vec::new();
    let mut by_body = Vec::new();
    for path in notes {
        if by_name.len() >= limit {
            break;
        }
        let name = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let lower_name = name.to_lowercase();
        let hit = |snippet: String| Hit {
            path: path.clone(),
            name: name.clone(),
            snippet,
        };
        if terms.iter().all(|term| lower_name.contains(term)) {
            by_name.push(hit(String::new()));
            continue;
        }
        if by_body.len() >= limit {
            continue;
        }
        let Ok(body) = std::fs::read_to_string(path) else {
            continue;
        };
        let lower = body.to_lowercase();
        if !terms
            .iter()
            .all(|term| lower_name.contains(term) || lower.contains(term))
        {
            continue;
        }
        let snippet = body
            .lines()
            .find(|line| {
                let line = line.to_lowercase();
                terms.iter().any(|term| line.contains(term))
            })
            .unwrap_or_default()
            .trim()
            .chars()
            .take(80)
            .collect();
        by_body.push(hit(snippet));
    }
    by_name.extend(by_body);
    by_name.truncate(limit);
    by_name
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn matches_two_character_chinese_words() {
        let dir = TempDir::new("search");
        let a = dir.0.join("週報.md");
        let b = dir.0.join("雜記.md");
        std::fs::write(&a, "本週進度").unwrap();
        std::fs::write(&b, "第一行\n下次會議討論週報\nRust GPUI").unwrap();
        let notes = [b.clone(), a.clone()];

        let hits = search(&notes, &dir.0, "週報", 10);
        assert_eq!(hits[0].path, a);
        assert_eq!(hits[1].snippet, "下次會議討論週報");
        assert_eq!(search(&notes, &dir.0, "rust 會議", 10).len(), 1);
        assert!(search(&notes, &dir.0, "不存在", 10).is_empty());
        assert_eq!(search(&notes, &dir.0, "", 1).len(), 1);
    }
}
