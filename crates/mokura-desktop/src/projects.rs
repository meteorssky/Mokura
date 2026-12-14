//! 依群組與專案瀏覽（W14、F29、DL-062、DL-076）。本機與連線模式共用，介面對齊 Web 版（DL-068）。
//!
//! 只做整理與篩選：不影響權限、開啟中的筆記、草稿與儲存。連線模式用 `GET /api/v1/projects`，
//! 本機資料夾模式用 [`mokura_core::collections`] 自行整理成同樣的資料。

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use mokura_client::{Client, Error, query};
use mokura_core::NotePath;
use mokura_core::collections::{self, Collections};
use mokura_core::frontmatter::FrontMatter;
use mokura_core::vault::Entry;
use serde::Deserialize;
use serde_json::Value;

use crate::config::Config;
use crate::home::HomeItem;
use crate::remote::RemoteWorkspace;
use crate::theme::Palette;
use crate::ui;
use crate::workspace::Workspace;

/// 全文搜尋最多回傳幾筆（與 Web 版相同）
pub const SEARCH_LIMIT: usize = 20;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Project {
    pub name: String,
    pub folders: Vec<String>,
    pub group: Option<String>,
    pub notes: usize,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ProjectGroup {
    pub name: String,
    pub projects: Vec<String>,
}

/// 與 `GET /api/v1/projects` 的回應相同
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ProjectsData {
    pub projects: Vec<Project>,
    pub groups: Vec<ProjectGroup>,
    pub uncategorized: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Scope {
    #[default]
    All,
    Group(String),
    Project(String),
    /// 不屬於任何專案的筆記
    Uncategorized,
}

impl Scope {
    /// 存進設定檔的寫法，與 Web 版的 localStorage 相同
    pub fn key(&self) -> String {
        match self {
            Self::All => "all".into(),
            Self::Uncategorized => "none".into(),
            Self::Group(name) => format!("group:{name}"),
            Self::Project(name) => format!("project:{name}"),
        }
    }

    pub fn parse(key: Option<&str>) -> Self {
        match key {
            Some("none") => Self::Uncategorized,
            Some(key) => match key.split_once(':') {
                Some(("group", name)) if !name.is_empty() => Self::Group(name.into()),
                Some(("project", name)) if !name.is_empty() => Self::Project(name.into()),
                _ => Self::All,
            },
            None => Self::All,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::All => "全部筆記".into(),
            Self::Uncategorized => "未分類".into(),
            Self::Group(name) => format!("群組：{name}"),
            Self::Project(name) => name.clone(),
        }
    }
}

/// 本機資料夾模式：依設定檔與每篇的 front matter `kb` 整理（與服務端給不受限使用者的結果相同）
pub fn compute(
    config: Result<Collections, String>,
    notes: impl IntoIterator<Item = (String, Vec<String>)>,
) -> ProjectsData {
    let (config, warnings) = match config {
        Ok(config) => {
            let warnings = config.group_warnings.clone();
            (config, warnings)
        }
        Err(error) => (
            Collections::default(),
            vec![format!(
                "{} 格式錯誤，暫時沒有任何專案（筆記仍可瀏覽）：{error}",
                collections::FILE
            )],
        ),
    };
    let mut members: BTreeMap<String, Vec<String>> = config
        .collections
        .keys()
        .map(|name| (name.clone(), Vec::new()))
        .collect();
    let mut uncategorized = 0;
    for (path, kb) in notes {
        let Ok(parsed) = NotePath::parse(&path) else {
            continue;
        };
        let matter = FrontMatter {
            kb,
            ..FrontMatter::default()
        };
        let names = config.of(&parsed, &matter);
        if names.is_empty() {
            uncategorized += 1;
        }
        for name in names {
            members.entry(name).or_default().push(path.clone());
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
        .map(|(name, mut paths)| {
            paths.sort();
            Project {
                folders: config.folders(&name).to_vec(),
                group: config.group_of(&name).map(str::to_owned),
                notes: paths.len(),
                paths,
                name,
            }
        })
        .collect();
    ProjectsData {
        projects,
        groups,
        uncategorized,
        warnings,
    }
}

/// 本機：讀設定檔與索引。會讀磁碟，只在背景執行緒呼叫
pub fn load_local(root: &Path, index: &crate::panels::SharedIndex) -> Option<ProjectsData> {
    let rows = crate::panels::with_index(index, root, |index| {
        index.list(&crate::panels::everything())
    })?;
    Some(compute(
        Collections::load(root),
        rows.into_iter().map(|row| (row.path, row.kb)),
    ))
}

/// 依群組排列的專案：（群組名稱或 `None`＝其他, 專案名稱）；群組照資料順序，「其他」放最後
pub fn arrange(data: &ProjectsData) -> Vec<(Option<String>, Vec<String>)> {
    let known: HashSet<&str> = data.projects.iter().map(|p| p.name.as_str()).collect();
    let mut out: Vec<(Option<String>, Vec<String>)> = data
        .groups
        .iter()
        .map(|group| {
            (
                Some(group.name.clone()),
                group
                    .projects
                    .iter()
                    .filter(|name| known.contains(name.as_str()))
                    .cloned()
                    .collect(),
            )
        })
        .collect();
    let others: Vec<String> = data
        .projects
        .iter()
        .filter(|p| p.group.is_none())
        .map(|p| p.name.clone())
        .collect();
    if !others.is_empty() {
        out.push((None, others));
    }
    out
}

/// 範圍內的路徑
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    Only(HashSet<String>),
    Except(HashSet<String>),
}

impl Membership {
    pub fn contains(&self, path: &str) -> bool {
        match self {
            Self::Only(set) => set.contains(path),
            Self::Except(set) => !set.contains(path),
        }
    }
}

/// 設定變了（專案或群組不見了）就回到「全部」
pub fn valid(scope: Scope, data: &ProjectsData) -> Scope {
    let ok = match &scope {
        Scope::All => true,
        Scope::Project(name) => data.projects.iter().any(|p| &p.name == name),
        Scope::Group(name) => data.groups.iter().any(|g| &g.name == name),
        Scope::Uncategorized => !data.projects.is_empty(),
    };
    if ok { scope } else { Scope::All }
}

pub fn membership(scope: &Scope, data: &ProjectsData) -> Option<Membership> {
    let paths_of = |names: &[String]| -> HashSet<String> {
        data.projects
            .iter()
            .filter(|p| names.contains(&p.name))
            .flat_map(|p| p.paths.iter().cloned())
            .collect()
    };
    match scope {
        Scope::All => None,
        Scope::Project(name) => Some(Membership::Only(paths_of(std::slice::from_ref(name)))),
        Scope::Group(name) => {
            let group = data.groups.iter().find(|g| &g.name == name);
            Some(Membership::Only(paths_of(
                group.map_or(&[][..], |g| g.projects.as_slice()),
            )))
        }
        Scope::Uncategorized => Some(Membership::Except(
            data.projects
                .iter()
                .flat_map(|p| p.paths.iter().cloned())
                .collect(),
        )),
    }
}

/// 目前的範圍與專案資料
#[derive(Debug, Default)]
pub struct ProjectScope {
    pub data: Option<ProjectsData>,
    pub scope: Scope,
    members: Option<Arc<Membership>>,
}

impl ProjectScope {
    pub fn new(scope: Scope) -> Self {
        Self {
            scope,
            ..Self::default()
        }
    }

    /// 換上新資料；有變化時回傳 true
    pub fn set_data(&mut self, data: ProjectsData) -> bool {
        if self.data.as_ref() == Some(&data) {
            return false;
        }
        self.scope = valid(std::mem::take(&mut self.scope), &data);
        self.data = Some(data);
        self.recompute();
        true
    }

    pub fn set_scope(&mut self, scope: Scope) {
        self.scope = match &self.data {
            Some(data) => valid(scope, data),
            None => scope,
        };
        self.recompute();
    }

    fn recompute(&mut self) {
        self.members = self
            .data
            .as_ref()
            .and_then(|data| membership(&self.scope, data))
            .map(Arc::new);
    }

    /// 還沒載入或選「全部」時不篩選
    pub fn members(&self) -> Option<Arc<Membership>> {
        self.members.clone()
    }

    pub fn contains(&self, path: &str) -> bool {
        self.members.as_ref().is_none_or(|m| m.contains(path))
    }

    /// 連線模式的全文搜尋要查哪些專案；`None` 表示不限定（之後依範圍篩選）
    pub fn search_collections(&self) -> Option<Vec<String>> {
        match &self.scope {
            Scope::Project(name) => Some(vec![name.clone()]),
            Scope::Group(name) => Some(
                self.data
                    .as_ref()
                    .and_then(|d| d.groups.iter().find(|g| &g.name == name))
                    .map(|g| g.projects.clone())
                    .unwrap_or_default(),
            ),
            Scope::All | Scope::Uncategorized => None,
        }
    }

    /// 指令面板（Ctrl+K）的切換項目：（範圍, 標題, 說明），用詞與 Web 版相同
    pub fn commands(&self) -> Vec<(Scope, String, String)> {
        let Some(data) = self.data.as_ref().filter(|d| !d.projects.is_empty()) else {
            return Vec::new();
        };
        let item = |scope: Scope, detail: &str| {
            let label = format!("切換專案：{}", scope.label());
            (scope, label, detail.to_owned())
        };
        let mut out = vec![item(Scope::All, "")];
        for (group, names) in arrange(data) {
            if let Some(group) = &group {
                out.push(item(Scope::Group(group.clone()), "整個群組"));
            }
            for name in names {
                out.push(item(
                    Scope::Project(name),
                    group.as_deref().unwrap_or("其他"),
                ));
            }
        }
        out.push(item(Scope::Uncategorized, "不屬於任何專案的筆記"));
        out
    }
}

/// 只留範圍內的筆記；篩選時拿掉因此變空的資料夾。`root` 是 `path` 要去掉的開頭（連線模式為空）
pub fn filter_entries(entries: &[Entry], root: &Path, members: &Membership) -> Vec<Entry> {
    entries
        .iter()
        .filter_map(|entry| match &entry.children {
            Some(children) => {
                let kept = filter_entries(children, root, members);
                (!kept.is_empty()).then(|| Entry {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    children: Some(kept),
                })
            }
            None => {
                let rel = entry
                    .path
                    .strip_prefix(root)
                    .unwrap_or(&entry.path)
                    .to_string_lossy()
                    .replace('\\', "/");
                members.contains(&rel).then(|| entry.clone())
            }
        })
        .collect()
}

/// 連線模式的全文搜尋，限定在目前範圍。群組是各專案分別查詢後依分數合併；
/// 「未分類」沒有服務端篩選，只從前 20 筆中挑（DL-076）。阻塞，只在背景執行緒呼叫。
pub fn remote_search(
    client: &Client,
    text: &str,
    collections: Option<Vec<String>>,
    members: Option<Arc<Membership>>,
) -> Result<Vec<Value>, Error> {
    let limit = SEARCH_LIMIT.to_string();
    let one = |collection: Option<&str>| -> Result<Vec<Value>, Error> {
        let value = client.get(&format!(
            "/search{}",
            query(&[
                ("q", Some(text)),
                ("limit", Some(&limit)),
                ("collection", collection),
            ])
        ))?;
        Ok(value["results"].as_array().cloned().unwrap_or_default())
    };
    let mut hits = match collections {
        None => one(None)?,
        Some(names) => {
            let mut all = Vec::new();
            for name in &names {
                all.extend(one(Some(name))?);
            }
            all.sort_by(|a, b| {
                let score = |v: &Value| v["score"].as_f64().unwrap_or(0.);
                score(b).total_cmp(&score(a))
            });
            let mut seen = HashSet::new();
            all.retain(|hit| seen.insert(hit["path"].as_str().unwrap_or("").to_owned()));
            all
        }
    };
    if let Some(members) = members {
        hits.retain(|hit| members.contains(hit["path"].as_str().unwrap_or("")));
    }
    hits.truncate(SEARCH_LIMIT);
    Ok(hits)
}

pub type OnScope = Rc<dyn Fn(Scope, &mut Window, &mut App)>;
pub type OnWarnings = Rc<dyn Fn(Vec<String>, &mut Window, &mut App)>;

/// 側欄的專案切換器。沒有任何專案也沒有設定問題時不顯示（與以前相同）
pub fn selector(
    state: &ProjectScope,
    pal: &Palette,
    on_scope: OnScope,
    on_warnings: OnWarnings,
) -> Option<AnyElement> {
    let data = state.data.as_ref()?;
    if data.projects.is_empty() && data.warnings.is_empty() {
        return None;
    }
    let current = state.scope.clone();
    let label = match &current {
        Scope::Project(name) => {
            let count = data
                .projects
                .iter()
                .find(|p| &p.name == name)
                .map_or(0, |p| p.notes);
            format!("{name}（{count}）")
        }
        Scope::Group(name) => format!("{name}（整個群組）"),
        Scope::Uncategorized => format!("未分類（{}）", data.uncategorized),
        Scope::All => "全部筆記".into(),
    };
    let menu_data = data.clone();
    let has_projects = !data.projects.is_empty();
    let picker = Button::new("project-scope")
        .small()
        .w_full()
        .justify_start()
        .icon(ui::icon("icons/folder.svg", px(14.), pal.text_muted))
        .label(label)
        .tooltip("只顯示這個專案或群組的筆記；不影響開啟中的筆記")
        .disabled(!has_projects)
        .dropdown_menu(move |mut menu, _, _| {
            let entry = |scope: Scope, text: String| {
                let on_scope = on_scope.clone();
                let checked = scope == current;
                PopupMenuItem::new(text)
                    .checked(checked)
                    .on_click(move |_, window, cx| on_scope(scope.clone(), window, cx))
            };
            menu = menu.item(entry(Scope::All, "全部筆記".into()));
            for (group, names) in arrange(&menu_data) {
                menu = menu
                    .separator()
                    .label(group.clone().unwrap_or_else(|| "其他".into()));
                if let Some(group) = group {
                    menu = menu.item(entry(
                        Scope::Group(group.clone()),
                        format!("{group}（整個群組）"),
                    ));
                }
                for name in names {
                    let count = menu_data
                        .projects
                        .iter()
                        .find(|p| p.name == name)
                        .map_or(0, |p| p.notes);
                    menu = menu.item(entry(
                        Scope::Project(name.clone()),
                        format!("{name}（{count}）"),
                    ));
                }
            }
            menu.separator().item(entry(
                Scope::Uncategorized,
                format!("未分類（{}）", menu_data.uncategorized),
            ))
        });

    let mut column = div()
        .id("project-scope-box")
        .flex()
        .flex_col()
        .gap(px(2.))
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(pal.border_subtle)
        .child(picker);
    if !data.warnings.is_empty() {
        let warnings = data.warnings.clone();
        column = column.child(
            Button::new("project-scope-warnings")
                .ghost()
                .xsmall()
                .justify_start()
                .icon(ui::icon("icons/triangle-alert.svg", px(13.), pal.dirty.fg))
                .label(format!("專案設定有 {} 個問題", warnings.len()))
                .text_color(pal.dirty.fg)
                .on_click(move |_, window, cx| on_warnings(warnings.clone(), window, cx)),
        );
    }
    Some(column.into_any_element())
}

/// 說明設定問題的訊息（顯示在訊息列）
pub fn warnings_message(warnings: &[String]) -> SharedString {
    format!(
        "專案設定有問題（.mokura/collections.toml 中被略過的部分，筆記不受影響）：{}",
        warnings.join("；")
    )
    .into()
}

/// 篩選後沒有任何筆記時的側欄提示（與 Web 版相同）
pub fn empty_scope(
    pal: &Palette,
    show_all: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .child(
            div()
                .text_xs()
                .text_color(pal.text_muted)
                .child("這個範圍沒有筆記"),
        )
        .child(
            Button::new("project-scope-show-all")
                .small()
                .icon(ui::icon("icons/folder.svg", px(14.), pal.text_muted))
                .label("顯示全部筆記")
                .on_click(show_all),
        )
}

/// 專案資料多久重新整理一次（設定檔與 front matter `kb` 的修改不一定改變檔案清單）
pub const STALE: Duration = Duration::from_secs(30);

fn save_scope(config_path: Option<&Path>, remote: bool, scope: &Scope) {
    let Some(path) = config_path else {
        return;
    };
    let mut config = Config::load(path);
    let value = (*scope != Scope::All).then(|| scope.key());
    if remote {
        config.remote_scope = value;
    } else {
        config.local_scope = value;
    }
    if let Err(error) = config.save(path) {
        tracing::warn!(%error, "無法儲存專案範圍");
    }
}

impl Workspace {
    /// 在背景重新整理專案，不阻塞介面
    pub(crate) fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let root = vault.root().to_path_buf();
        let index = self.index.clone();
        self.projects_loaded = Some(Instant::now());
        self.projects_task = Some(cx.spawn(async move |this, cx| {
            let loading = root.clone();
            let data = cx
                .background_executor()
                .spawn(async move { load_local(&loading, &index) })
                .await;
            let Some(data) = data else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                // 載入期間可能已換了資料夾
                if this.vault.as_ref().is_some_and(|v| v.root() == root)
                    && this.projects.set_data(data)
                {
                    this.project_scope_changed(cx);
                }
            });
        }));
    }

    pub(crate) fn refresh_projects_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.projects_loaded.is_none_or(|at| at.elapsed() >= STALE) {
            self.refresh_projects(cx);
        }
    }

    fn project_scope_changed(&mut self, cx: &mut Context<Self>) {
        self.rebuild_tree(cx);
        if self.home_open {
            self.refresh_home(cx);
        }
        if self.quick_open.is_some() {
            self.run_search(cx);
        }
        cx.notify();
    }

    /// 切換範圍。開啟中的筆記、草稿與儲存都不受影響
    pub(crate) fn set_project_scope(
        &mut self,
        scope: Scope,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects.set_scope(scope);
        save_scope(self.config_path.as_deref(), false, &self.projects.scope);
        self.project_scope_changed(cx);
    }

    pub(crate) fn project_selector(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = crate::theme::palette(cx);
        let (pick, warn) = (cx.entity().downgrade(), cx.entity().downgrade());
        selector(
            &self.projects,
            &pal,
            Rc::new(move |scope, window, cx| {
                let _ = pick.update(cx, |this, cx| this.set_project_scope(scope, window, cx));
            }),
            Rc::new(move |warnings, _, cx| {
                let _ = warn.update(cx, |this, cx| {
                    this.message = Some(warnings_message(&warnings));
                    cx.notify();
                });
            }),
        )
    }
}

impl RemoteWorkspace {
    /// 在背景取得 `GET /api/v1/projects`。舊版服務端沒有這個端點或請求失敗時，
    /// 保留上一份（沒有就不顯示切換器），不打擾使用者
    pub(crate) fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.projects_loaded = Some(Instant::now());
        let server = client.url().to_owned();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { client.get("/projects") })
                .await;
            let data = match result.map(serde_json::from_value::<ProjectsData>) {
                Ok(Ok(data)) => data,
                Ok(Err(error)) => {
                    tracing::warn!(%error, "專案資料格式不符");
                    return;
                }
                Err(error) => {
                    tracing::debug!(%error, "無法取得專案");
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                // 期間可能已登出或換了伺服器
                if this.client.as_ref().is_some_and(|c| c.url() == server)
                    && this.projects.set_data(data)
                {
                    this.project_scope_changed(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn refresh_projects_if_stale(&mut self, cx: &mut Context<Self>) {
        if self.projects_loaded.is_none_or(|at| at.elapsed() >= STALE) {
            self.refresh_projects(cx);
        }
    }

    /// 目前範圍內的筆記路徑
    pub(crate) fn shown_paths(&self) -> Vec<String> {
        self.paths
            .iter()
            .filter(|path| self.projects.contains(path))
            .cloned()
            .collect()
    }

    pub(crate) fn shown_home_items(&self) -> Vec<HomeItem> {
        self.home_items
            .iter()
            .filter(|item| self.projects.contains(&item.path))
            .cloned()
            .collect()
    }

    fn project_scope_changed(&mut self, cx: &mut Context<Self>) {
        self.rebuild_tree(cx);
        if self.note.is_none() {
            self.schedule_home_previews(cx);
        }
        if self.quick_open.is_some() {
            self.run_quick_search(cx);
        }
        cx.notify();
    }

    /// 切換範圍。開啟中的筆記、草稿與儲存都不受影響
    pub(crate) fn set_project_scope(
        &mut self,
        scope: Scope,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.projects.set_scope(scope);
        save_scope(self.config_path.as_deref(), true, &self.projects.scope);
        self.project_scope_changed(cx);
    }

    pub(crate) fn project_selector(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pal = crate::theme::palette(cx);
        let (pick, warn) = (cx.entity().downgrade(), cx.entity().downgrade());
        selector(
            &self.projects,
            &pal,
            Rc::new(move |scope, window, cx| {
                let _ = pick.update(cx, |this, cx| this.set_project_scope(scope, window, cx));
            }),
            Rc::new(move |warnings, _, cx| {
                let _ = warn.update(cx, |this, cx| {
                    this.message = Some(warnings_message(&warnings));
                    cx.notify();
                });
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    // 不用 `super::*`：其中的 `gpui_kit::*` 帶有同名的 `test` 巨集
    use std::path::Path;

    use super::{ProjectScope, ProjectsData, Scope, arrange, compute, filter_entries};
    use mokura_core::collections::Collections;
    use mokura_core::vault::Entry;

    fn sample() -> ProjectsData {
        let config = Collections::parse(
            "[collections]\nhomelab = [\"Lab\", \"Net\"]\nmokura = [\"Mokura\"]\n\"日記\" = [\"日記\"]\n\n\
             [groups]\n\"工作\" = [\"mokura\", \"homelab\"]\n\"生活\" = []\n",
        );
        compute(
            config,
            [
                ("Lab/a.md".to_owned(), vec![]),
                ("Net/b.md".to_owned(), vec!["mokura".to_owned()]),
                ("Mokura/c.md".to_owned(), vec![]),
                ("日記/d.md".to_owned(), vec![]),
                ("雜記.md".to_owned(), vec![]),
            ],
        )
    }

    /// T33：本機整理的結果與服務端相同
    #[test]
    fn t33_local_projects() {
        let data = sample();
        let names: Vec<_> = data.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["homelab", "mokura", "日記"]);
        assert_eq!(data.projects[0].group.as_deref(), Some("工作"));
        assert_eq!(data.projects[1].paths, ["Mokura/c.md", "Net/b.md"]);
        assert_eq!(data.projects[2].group, None);
        assert_eq!(data.uncategorized, 1);
        assert!(data.warnings.is_empty());
        assert_eq!(
            arrange(&data),
            [
                (
                    Some("工作".to_owned()),
                    vec!["mokura".to_owned(), "homelab".to_owned()]
                ),
                (Some("生活".to_owned()), vec![]),
                (None, vec!["日記".to_owned()]),
            ]
        );
    }

    #[test]
    fn t33_broken_config_still_lists_notes() {
        let data = compute(
            Collections::parse("[collections]\na = [\"A\"\n"),
            [
                ("A/x.md".to_owned(), vec![]),
                ("y.md".to_owned(), vec!["k".to_owned()]),
            ],
        );
        assert_eq!(data.projects.len(), 1);
        assert_eq!(data.projects[0].name, "k");
        assert_eq!(data.uncategorized, 1);
        assert!(data.warnings[0].contains("格式錯誤"));
    }

    /// W14：依專案、群組、未分類篩選；不存在的範圍回到全部
    #[test]
    fn w14_scope_filters() {
        let mut state = ProjectScope::new(Scope::parse(Some("project:已刪除")));
        assert!(state.contains("任何.md"));
        assert!(state.set_data(sample()));
        assert!(!state.set_data(sample()));
        assert_eq!(state.scope, Scope::All);

        let paths = [
            "Lab/a.md",
            "Net/b.md",
            "Mokura/c.md",
            "日記/d.md",
            "雜記.md",
        ];
        let mut pick = |key: &str| {
            state.set_scope(Scope::parse(Some(key)));
            paths
                .iter()
                .copied()
                .filter(|p| state.contains(p))
                .collect::<Vec<_>>()
        };
        assert_eq!(pick("project:homelab"), ["Lab/a.md", "Net/b.md"]);
        assert_eq!(pick("group:工作"), ["Lab/a.md", "Net/b.md", "Mokura/c.md"]);
        assert!(pick("group:生活").is_empty());
        assert_eq!(pick("none"), ["雜記.md"]);
        assert_eq!(pick("all"), paths);
        assert_eq!(pick("group:沒有"), paths);

        for key in ["all", "none", "group:工作", "project:a:b"] {
            assert_eq!(Scope::parse(Some(key)).key(), key);
        }
        assert_eq!(Scope::parse(Some("project:")), Scope::All);
        assert_eq!(Scope::parse(None), Scope::All);
    }

    #[test]
    fn w14_commands_and_tree() {
        let mut state = ProjectScope::default();
        assert!(state.commands().is_empty());
        state.set_data(sample());
        let labels: Vec<String> = state.commands().into_iter().map(|c| c.1).collect();
        assert_eq!(
            labels,
            [
                "切換專案：全部筆記",
                "切換專案：群組：工作",
                "切換專案：mokura",
                "切換專案：homelab",
                "切換專案：群組：生活",
                "切換專案：日記",
                "切換專案：未分類",
            ]
        );
        state.set_scope(Scope::Group("工作".into()));
        assert_eq!(
            state.search_collections(),
            Some(vec!["mokura".to_owned(), "homelab".to_owned()])
        );

        let root = Path::new("C:/vault");
        let file = |p: &str| Entry {
            path: root.join(p),
            name: p.rsplit('/').next().unwrap().to_owned(),
            children: None,
        };
        let folder = |name: &str, children: Vec<Entry>| Entry {
            path: root.join(name),
            name: name.to_owned(),
            children: Some(children),
        };
        let tree = vec![
            folder("Lab", vec![file("Lab/a.md")]),
            folder("日記", vec![file("日記/d.md")]),
            file("雜記.md"),
        ];
        let kept = filter_entries(&tree, root, &state.members().unwrap());
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].name, "Lab");
    }
}
