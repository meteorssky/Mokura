//! 專案分區與群組（F29、W14、DL-062）。
//!
//! 專案就是知識庫（F3）；群組只是專案的一層分類。這裡只整理呼叫者本來就看得到的筆記，
//! 不做任何權限判斷：可見範圍仍由 [`Ops::list`] 決定，群組不會擴大它。

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, State};
use mokura_core::NotePath;
use mokura_core::collections::Collections;
use mokura_core::frontmatter::FrontMatter;
use serde::Serialize;

use crate::api::{Failure, run};
use crate::app::App;
use crate::error::Result;
use crate::ops::{ListQuery, Ops};
use crate::state::Principal;

#[derive(Debug, Serialize)]
pub struct Project {
    pub name: String,
    pub folders: Vec<String>,
    /// 所屬群組；沒有時為 null（介面列在「其他」）
    pub group: Option<String>,
    pub notes: usize,
    /// 屬於這個專案、且呼叫者看得到的筆記
    pub paths: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ProjectGroup {
    pub name: String,
    pub projects: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Projects {
    pub projects: Vec<Project>,
    pub groups: Vec<ProjectGroup>,
    /// 看得到、但不屬於任何專案的筆記數（「未分類」）
    pub uncategorized: usize,
    /// 設定檔的問題。只給 Web 登入與裝置 token
    pub warnings: Vec<String>,
}

impl Ops<'_> {
    pub fn projects(&self) -> Result<Projects> {
        let (config, mut warnings) = match Collections::load(self.app.store.vault()) {
            Ok(config) => {
                let warnings = config.group_warnings.clone();
                (config, warnings)
            }
            Err(error) => (
                Collections::default(),
                vec![format!(
                    "{} 格式錯誤，暫時沒有任何專案（筆記仍可瀏覽）：{error}",
                    mokura_core::collections::FILE
                )],
            ),
        };
        if !self.who.sees_hidden() {
            warnings.clear();
        }

        let mut members: BTreeMap<String, Vec<String>> = config
            .collections
            .keys()
            .map(|name| (name.clone(), Vec::new()))
            .collect();
        let mut uncategorized = 0;
        for note in self.list(&ListQuery::default())? {
            let Ok(path) = NotePath::parse(&note.path) else {
                continue;
            };
            let matter = FrontMatter {
                kb: note.kb,
                ..FrontMatter::default()
            };
            let names = config.of(&path, &matter);
            if names.is_empty() {
                uncategorized += 1;
            }
            for name in names {
                members.entry(name).or_default().push(note.path.clone());
            }
        }

        let groups = config
            .groups
            .iter()
            .map(|group| ProjectGroup {
                name: group.name.clone(),
                projects: group.collections.clone(),
            })
            .collect();
        let projects = members
            .into_iter()
            .map(|(name, paths)| Project {
                folders: config.folders(&name).to_vec(),
                group: config.group_of(&name).map(str::to_owned),
                notes: paths.len(),
                paths,
                name,
            })
            .collect();
        Ok(Projects {
            projects,
            groups,
            uncategorized,
            warnings,
        })
    }
}

/// `GET /api/v1/projects`
pub async fn list(
    State(app): State<Arc<App>>,
    Extension(who): Extension<Principal>,
) -> std::result::Result<Json<Projects>, Failure> {
    run(app, who, |ops| ops.projects()).await.map(Json)
}
