//! 知識庫歸屬（COR-09、DL-006）、專案群組（F29、DL-062）與私密判定（COR-12、F22）。
//!
//! 專案就是知識庫。`[groups]` 把專案歸成一層分類，只用於整理與篩選，不進入任何權限判斷。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use crate::NotePath;
use crate::frontmatter::FrontMatter;

pub const FILE: &str = ".mokura/collections.toml";

#[derive(Debug, Clone, Default)]
pub struct Collections {
    /// 知識庫名稱 → 資料夾清單
    pub collections: BTreeMap<String, Vec<String>>,
    /// 驗證後的群組，依名稱排序；每個專案最多屬於一個群組，只含 `[collections]` 裡的專案
    pub groups: Vec<Group>,
    /// `[groups]` 中被略過的部分。群組寫錯不影響知識庫本身
    pub group_warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub collections: Vec<String>,
}

/// `[groups]` 以外的部分維持嚴格解析：拼錯的欄位仍要報錯
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Strict {
    #[serde(default)]
    collections: BTreeMap<String, Vec<String>>,
}

impl Collections {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut table: toml::Table = toml::from_str(text).map_err(|error| error.to_string())?;
        let groups = table.remove("groups");
        let strict: Strict = table.try_into().map_err(|error| error.to_string())?;
        let mut config = Self {
            collections: strict.collections,
            ..Self::default()
        };
        if let Some(groups) = groups {
            config.set_groups(groups);
        }
        Ok(config)
    }

    /// 沒有設定檔時為空清單
    pub fn load(root: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(root.join(FILE)) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    fn set_groups(&mut self, value: toml::Value) {
        let toml::Value::Table(table) = value else {
            self.group_warnings.push(
                "[groups] 必須是表格，例如 \"工作\" = [\"mokura\"]；已略過所有群組".to_owned(),
            );
            return;
        };
        let mut taken: BTreeMap<String, String> = BTreeMap::new();
        // toml::Table 的順序依編譯功能而不同，一律依名稱排序，結果才穩定
        let table: BTreeMap<String, toml::Value> = table.into_iter().collect();
        for (name, members) in table {
            if name.trim().is_empty() {
                self.group_warnings
                    .push("群組名稱不可空白；已略過".to_owned());
                continue;
            }
            let Some(members) = members.as_array().and_then(|items| {
                items
                    .iter()
                    .map(|item| item.as_str().map(str::to_owned))
                    .collect::<Option<Vec<String>>>()
            }) else {
                self.group_warnings.push(format!(
                    "群組「{name}」的值必須是專案名稱的陣列；已略過這個群組"
                ));
                continue;
            };
            let mut seen = BTreeSet::new();
            let mut collections = Vec::new();
            for member in members {
                if !seen.insert(member.clone()) {
                    continue;
                }
                if !self.collections.contains_key(&member) {
                    self.group_warnings.push(format!(
                        "群組「{name}」指到不存在的專案「{member}」（[collections] 裡沒有）；已略過"
                    ));
                } else if let Some(first) = taken.get(&member) {
                    self.group_warnings.push(format!(
                        "專案「{member}」同時列在群組「{first}」與「{name}」，一個專案只能屬於一個群組；歸在「{first}」"
                    ));
                } else {
                    taken.insert(member.clone(), name.clone());
                    collections.push(member);
                }
            }
            self.groups.push(Group { name, collections });
        }
    }

    pub fn folders(&self, name: &str) -> &[String] {
        self.collections.get(name).map_or(&[], Vec::as_slice)
    }

    /// 專案所屬的群組；沒列到的回傳 `None`（介面列在「其他」）
    pub fn group_of(&self, collection: &str) -> Option<&str> {
        self.groups
            .iter()
            .find(|group| group.collections.iter().any(|name| name == collection))
            .map(|group| group.name.as_str())
    }

    /// 資料夾規則加上 front matter `kb`
    pub fn of(&self, path: &NotePath, matter: &FrontMatter) -> Vec<String> {
        let mut names: Vec<String> = self
            .collections
            .iter()
            .filter(|(_, folders)| folders.iter().any(|folder| path.is_under(folder)))
            .map(|(name, _)| name.clone())
            .chain(matter.kb.iter().cloned())
            .collect();
        names.sort();
        names.dedup();
        names
    }
}

/// agent 看不到：front matter 標記（或壞掉）、或位於排除資料夾。
pub fn is_private(path: &NotePath, matter: &FrontMatter, excluded: &[String]) -> bool {
    matter.hidden_from_agents()
        || excluded
            .iter()
            .any(|folder| !folder.trim_matches('/').is_empty() && path.is_under(folder))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontmatter;

    #[test]
    fn cor09_folder_rules_plus_front_matter() {
        let config = Collections::parse(
            "[collections]\nwork = [\"工作\", \"Projects/x\"]\nhome = [\"家\"]\n",
        )
        .unwrap();
        let (matter, _) = frontmatter::parse("---\nkb: [read, work]\n---\n");
        let path = |p: &str| NotePath::parse(p).unwrap();
        assert_eq!(config.of(&path("工作/a.md"), &matter), ["read", "work"]);
        assert_eq!(
            config.of(&path("projects/X/b.md"), &matter),
            ["read", "work"]
        );
        assert!(config.of(&path("其他.md"), &Default::default()).is_empty());
        assert!(Collections::parse("[colections]\n").is_err());
    }

    /// T33、F29：沒有 `[groups]` 時與舊版相同
    #[test]
    fn t33_without_groups_unchanged() {
        let config = Collections::parse("[collections]\nwork = [\"工作\"]\n").unwrap();
        assert!(config.groups.is_empty());
        assert!(config.group_warnings.is_empty());
        assert_eq!(config.group_of("work"), None);
        assert!(Collections::parse("").unwrap().collections.is_empty());
        // 其他未知欄位仍是錯誤
        assert!(Collections::parse("[collections]\n[group]\n").is_err());
    }

    /// T33、F29：群組是一層分類，專案最多屬於一個群組
    #[test]
    fn t33_groups_classify_projects() {
        let config = Collections::parse(
            "[collections]\nmokura = [\"Mokura\"]\nhomelab = [\"Lab\", \"Net\"]\n\"日記\" = [\"日記\"]\n\n\
             [groups]\n\"工作\" = [\"mokura\", \"homelab\", \"mokura\"]\n\"生活\" = []\n",
        )
        .unwrap();
        assert_eq!(
            config.groups,
            [
                Group {
                    name: "工作".into(),
                    collections: vec!["mokura".into(), "homelab".into()],
                },
                Group {
                    name: "生活".into(),
                    collections: vec![],
                },
            ]
        );
        assert!(config.group_warnings.is_empty());
        assert_eq!(config.group_of("homelab"), Some("工作"));
        assert_eq!(config.group_of("日記"), None);
        // 群組不改變歸屬
        let path = NotePath::parse("Lab/a.md").unwrap();
        assert_eq!(config.of(&path, &Default::default()), ["homelab"]);
    }

    /// T33：寫錯 `[groups]` 只略過群組，知識庫照常
    #[test]
    fn t33_bad_groups_keep_collections() {
        let wrong_type = Collections::parse("groups = 3\n[collections]\na = [\"A\"]\n").unwrap();
        assert_eq!(wrong_type.folders("a"), ["A"]);
        assert!(wrong_type.groups.is_empty());
        assert_eq!(wrong_type.group_warnings.len(), 1);

        let config = Collections::parse(
            "[collections]\na = [\"A\"]\nb = [\"B\"]\n\n\
             [groups]\n\"甲\" = [\"a\", \"不存在\"]\n\"乙\" = [\"a\", \"b\"]\n\"丙\" = \"b\"\n\"丁\" = [1]\n\"  \" = [\"b\"]\n",
        )
        .unwrap();
        assert_eq!(config.folders("a"), ["A"]);
        let names: Vec<_> = config.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["乙", "甲"]);
        // 依名稱排序後「乙」在前，所以 a 歸在「乙」
        assert_eq!(config.group_of("a"), Some("乙"));
        assert_eq!(config.group_of("b"), Some("乙"));
        assert_eq!(config.groups[1].collections, Vec::<String>::new());
        let warnings = config.group_warnings.join("\n");
        assert!(warnings.contains("不存在"), "{warnings}");
        assert!(warnings.contains("同時列在"), "{warnings}");
        assert!(warnings.contains("「丙」"), "{warnings}");
        assert!(warnings.contains("「丁」"), "{warnings}");
        assert!(warnings.contains("不可空白"), "{warnings}");

        // TOML 語法錯誤仍是整份錯誤（由呼叫端提示）
        assert!(Collections::parse("[collections]\na = [\"A\"]\n[groups]\n\"甲\" = [\n").is_err());
    }

    #[test]
    fn cor12_private_by_flag_or_folder() {
        let excluded = vec!["日記/".to_owned(), String::new()];
        let path = |p: &str| NotePath::parse(p).unwrap();
        let public = FrontMatter::default();
        assert!(is_private(&path("日記/a.md"), &public, &excluded));
        assert!(!is_private(&path("日記本.md"), &public, &excluded));
        let (marked, _) = frontmatter::parse("---\nprivate: true\n---\n");
        assert!(is_private(&path("a.md"), &marked, &[]));
    }
}
