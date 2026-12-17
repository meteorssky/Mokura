//! 首頁釘選清單（W21、DL-105）：存於 `.mokura/pins.toml`，依釘選時間排列。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::NotePath;
use crate::vault::fold;

pub const PINS_FILE: &str = ".mokura/pins.toml";
pub const MAX_PINS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PinKind {
    Note,
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinEntry {
    pub path: String,
    pub kind: PinKind,
    pub pinned_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinsFile {
    #[serde(default)]
    pub pins: Vec<PinEntry>,
}

impl PinsFile {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parsed: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        for entry in &mut parsed.pins {
            let note_path = NotePath::parse(&entry.path).map_err(|error| error.to_string())?;
            if entry.kind == PinKind::Note && !note_path.is_note() {
                return Err("筆記釘選必須以 .md 結尾".to_owned());
            }
            entry.path = note_path.as_str().to_owned();
        }
        Ok(parsed)
    }

    pub fn to_toml(&self) -> Result<String, String> {
        toml::to_string_pretty(self).map_err(|error| error.to_string())
    }

    /// 依釘選時間由舊到新排序（同秒維持檔內順序），並去除重複項目
    pub fn ordered(&self) -> Vec<PinEntry> {
        let mut sorted = self.pins.clone();
        sorted.sort_by_key(|entry| entry.pinned_at);
        let mut seen = HashSet::new();
        sorted.retain(|entry| seen.insert((fold(&entry.path), entry.kind)));
        sorted
    }

    pub fn find(&self, path: &str, kind: PinKind) -> Option<&PinEntry> {
        let target = fold(path);
        self.pins
            .iter()
            .find(|entry| entry.kind == kind && fold(&entry.path) == target)
    }

    /// 加入釘選（重複為冪等，超過上限回傳 Err）。回傳 `(項目, 是否有新增)`
    pub fn add(
        &mut self,
        path: String,
        kind: PinKind,
        pinned_at: i64,
    ) -> Result<(PinEntry, bool), String> {
        let note_path = NotePath::parse(&path).map_err(|error| error.to_string())?;
        if kind == PinKind::Note && !note_path.is_note() {
            return Err("筆記釘選必須以 .md 結尾".to_owned());
        }
        let normalized = note_path.as_str().to_owned();
        if let Some(existing) = self.find(&normalized, kind) {
            return Ok((existing.clone(), false));
        }
        if self.pins.len() >= MAX_PINS {
            return Err(format!("釘選數量已達 {MAX_PINS} 個上限"));
        }
        let entry = PinEntry {
            path: normalized,
            kind,
            pinned_at,
        };
        self.pins.push(entry.clone());
        Ok((entry, true))
    }

    /// 移除釘選；有移除回傳 `true`
    pub fn remove(&mut self, path: &str, kind: PinKind) -> bool {
        let target = fold(path);
        let before = self.pins.len();
        self.pins
            .retain(|entry| !(entry.kind == kind && fold(&entry.path) == target));
        self.pins.len() != before
    }

    /// 筆記或資料夾改名／搬移時更新對應的釘選路徑；有更動回傳 `true`
    pub fn relocate(&mut self, from: &str, to: &str, is_folder: bool) -> bool {
        let from_fold = fold(from);
        let from_parts = from.split('/').count();
        let mut changed = false;
        for entry in &mut self.pins {
            if !is_folder {
                if entry.kind == PinKind::Note && fold(&entry.path) == from_fold {
                    entry.path = to.to_owned();
                    changed = true;
                }
                continue;
            }
            if fold(&entry.path) == from_fold {
                if entry.kind == PinKind::Folder {
                    entry.path = to.to_owned();
                    changed = true;
                }
            } else if NotePath::parse(&entry.path).is_ok_and(|parsed| parsed.is_under(from)) {
                let tail: Vec<&str> = entry.path.split('/').skip(from_parts).collect();
                if !tail.is_empty() {
                    entry.path = format!("{to}/{}", tail.join("/"));
                    changed = true;
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_validates_and_orders_pins() {
        let raw = r#"
[[pins]]
path = "工作/週報.md"
kind = "note"
pinned_at = 200

[[pins]]
path = "專案"
kind = "folder"
pinned_at = 100

[[pins]]
path = "a.md"
kind = "note"
pinned_at = 100
"#;
        let parsed = PinsFile::parse(raw).unwrap();
        let ordered = parsed.ordered();
        assert_eq!(ordered.len(), 3);
        assert_eq!(ordered[0].path, "專案");
        assert_eq!(ordered[1].path, "a.md");
        assert_eq!(ordered[2].path, "工作/週報.md");
    }

    #[test]
    fn rejects_invalid_toml_unknown_fields_and_bad_paths() {
        assert!(PinsFile::parse("[[pins]\nbroken").is_err());
        assert!(PinsFile::parse("extra = 1\n").is_err());
        assert!(
            PinsFile::parse(
                "[[pins]]\npath = \"a.md\"\nkind = \"note\"\npinned_at = 1\nwho = \"x\"\n"
            )
            .is_err()
        );
        assert!(
            PinsFile::parse("[[pins]]\npath = \"../escape.md\"\nkind = \"note\"\npinned_at = 1\n")
                .is_err()
        );
        assert!(
            PinsFile::parse("[[pins]]\npath = \"not-markdown\"\nkind = \"note\"\npinned_at = 1\n")
                .is_err()
        );
    }

    #[test]
    fn add_is_idempotent_and_enforces_limit() {
        let mut pins = PinsFile::default();
        for i in 0..MAX_PINS {
            let (_, changed) = pins
                .add(format!("n{i}.md"), PinKind::Note, i as i64)
                .unwrap();
            assert!(changed);
        }
        // 已釘選的項目再釘選仍為冪等成功
        let (existing, changed) = pins.add("N0.md".into(), PinKind::Note, 999).unwrap();
        assert!(!changed);
        assert_eq!(existing.path, "n0.md");
        // 新項目超過上限被拒
        assert!(pins.add("extra.md".into(), PinKind::Note, 100).is_err());
    }

    #[test]
    fn relocate_updates_notes_folders_and_descendants() {
        let mut pins = PinsFile {
            pins: vec![
                PinEntry {
                    path: "舊夾".into(),
                    kind: PinKind::Folder,
                    pinned_at: 10,
                },
                PinEntry {
                    path: "舊夾/子夾".into(),
                    kind: PinKind::Folder,
                    pinned_at: 20,
                },
                PinEntry {
                    path: "舊夾/子夾/筆記.md".into(),
                    kind: PinKind::Note,
                    pinned_at: 30,
                },
                PinEntry {
                    path: "其他.md".into(),
                    kind: PinKind::Note,
                    pinned_at: 40,
                },
            ],
        };
        assert!(pins.relocate("舊夾", "新位置/資料夾", true));
        assert_eq!(pins.pins[0].path, "新位置/資料夾");
        assert_eq!(pins.pins[1].path, "新位置/資料夾/子夾");
        assert_eq!(pins.pins[2].path, "新位置/資料夾/子夾/筆記.md");
        assert_eq!(pins.pins[3].path, "其他.md");

        assert!(pins.relocate("其他.md", "搬走.md", false));
        assert_eq!(pins.pins[3].path, "搬走.md");
    }
}
