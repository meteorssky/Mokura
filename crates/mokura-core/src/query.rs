//! 兩種索引引擎（桌面版的 SQLite、服務端的 PostgreSQL）共用的部分（DBM-06）：
//! 查詢範圍、結果、筆記欄位拆解與反向連結判定。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::markdown::{self, NoteLink};
use crate::{NotePath, frontmatter, links, tokenize};

/// 查詢範圍。預設是「整個筆記庫，不含 agent 看不到的筆記」。
#[derive(Debug, Clone, Default)]
pub struct Filter<'a> {
    /// 使用者本人為 true；agent 一律 false（F22）
    pub include_hidden: bool,
    /// 對 agent 隱藏的資料夾
    pub excluded: &'a [String],
    pub folder: Option<&'a str>,
    /// 知識庫名稱與它對應的資料夾
    pub collection: Option<(&'a str, &'a [String])>,
    /// 非空時，只看得到屬於其中任一知識庫的筆記（受限的 token，MCP-06）
    pub within: &'a [(&'a str, &'a [String])],
    /// 只列出這個時間（Unix 秒）之後修改的
    pub since: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub path: String,
    pub title: String,
    pub hash: String,
    /// Unix 秒
    pub modified: i64,
    pub tags: Vec<String>,
    pub kb: Vec<String>,
    /// 標記私密（front matter）
    pub hidden: bool,
    pub conflict_of: Option<String>,
    pub source: Option<String>,
    /// 越大越相關；列出時為 0
    pub score: f64,
}

impl Filter<'_> {
    pub fn accepts(&self, row: &Row) -> bool {
        let Ok(path) = NotePath::parse(&row.path) else {
            return false;
        };
        if !self.include_hidden
            && (row.hidden
                || self
                    .excluded
                    .iter()
                    .any(|f| !f.is_empty() && path.is_under(f)))
        {
            return false;
        }
        let member = |(name, folders): (&str, &[String])| {
            row.kb.iter().any(|kb| kb == name) || folders.iter().any(|f| path.is_under(f))
        };
        self.folder.is_none_or(|folder| path.is_under(folder))
            && self.since.is_none_or(|since| row.modified >= since)
            && self.collection.is_none_or(member)
            && (self.within.is_empty() || self.within.iter().any(|one| member(*one)))
    }
}

/// 比對資料夾用的寫法，與 [`NotePath::is_under`] 一致（NFC、小寫）
pub fn fold_path(path: &str) -> String {
    crate::vault::fold(path)
}

/// 一篇筆記中要進索引的內容
#[derive(Debug)]
pub struct Document<'a> {
    /// front matter 的 `title`，沒有就用檔名
    pub title: String,
    /// 標題、檔名與別名；用標題的權重搜尋
    pub names: String,
    /// 不含 front matter 的內文
    pub body: &'a str,
    pub tags: Vec<String>,
    pub kb: Vec<String>,
    pub hidden: bool,
    pub conflict_of: Option<String>,
    pub source: Option<String>,
    pub links: Vec<NoteLink>,
}

impl<'a> Document<'a> {
    pub fn parse(path: &NotePath, content: &'a str) -> Self {
        let (matter, body) = frontmatter::parse(content);
        let title = matter
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| path.stem().to_owned());
        Self {
            names: format!("{title}\n{}\n{}", path.stem(), matter.aliases.join("\n")),
            title,
            body: &content[body..],
            hidden: matter.hidden_from_agents(),
            tags: matter.tags,
            kb: matter.kb,
            conflict_of: matter.conflict_of,
            source: matter.source,
            links: markdown::note_links(content),
        }
    }
}

/// 把 `tag:名稱` 從查詢中分出來（E17）。回傳（正規化後的標籤, 其餘文字）。
pub fn split_tags(query: &str) -> (Vec<String>, String) {
    let (tags, words): (Vec<&str>, Vec<&str>) = query.split_whitespace().partition(|term| {
        term.len() > 4
            && term
                .get(..4)
                .is_some_and(|p| p.eq_ignore_ascii_case("tag:"))
    });
    (
        tags.iter().map(|t| tokenize::normalize(&t[4..])).collect(),
        words.join(" "),
    )
}

/// `links`（來源路徑, 是否 wikilink, 目標）中，哪些來源連到 `target`（F8）。
/// `paths` 是全部筆記，供解析 wikilink。
pub fn linking_to(
    target: &NotePath,
    paths: &[&str],
    links: impl IntoIterator<Item = (String, bool, String)>,
) -> HashSet<String> {
    let notes: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let wanted = PathBuf::from(target.as_str());
    let mut sources = HashSet::new();
    for (source, wiki, link) in links {
        let hit = if wiki {
            links::resolve_wiki(&notes, Path::new(""), &link) == Some(&wanted)
        } else {
            let base = Path::new(&source).parent().unwrap_or(Path::new(""));
            links::resolve_local(base, Path::new(""), &links::encode(&link))
                .is_some_and(|path| path.to_string_lossy().replace('\\', "/") == target.as_str())
        };
        if hit && source != target.as_str() {
            sources.insert(source);
        }
    }
    sources
}

/// 檔案修改時間（Unix 微秒）：同一秒內的兩次修改也要分得出來
pub fn modified(file: &Path) -> i64 {
    std::fs::metadata(file)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |elapsed| elapsed.as_micros() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MCP-06、DBM-08：受限的 token 只看得到它的知識庫（資料夾或 front matter `kb`）。
    #[test]
    fn dbm08_within_limits_to_allowed_collections() {
        let row = |path: &str, kb: &[&str]| Row {
            path: path.into(),
            title: String::new(),
            hash: String::new(),
            modified: 0,
            tags: Vec::new(),
            kb: kb.iter().map(|k| (*k).to_owned()).collect(),
            hidden: false,
            conflict_of: None,
            source: None,
            score: 0.0,
        };
        let folders = vec!["工作".to_owned()];
        let within: [(&str, &[String]); 2] = [("work", &folders), ("read", &[])];
        let filter = Filter {
            within: &within,
            ..Filter::default()
        };
        assert!(filter.accepts(&row("工作/a.md", &[])));
        assert!(filter.accepts(&row("x.md", &["read"])));
        assert!(!filter.accepts(&row("x.md", &["other"])));
        assert!(!filter.accepts(&row("工作本.md", &[])));
    }
}
