//! 連線模式（E23、E24、DSK-20..29）：經 API 開檔與儲存，多台桌機共用服務端的正本。
//!
//! 儲存規則在 `mokura_client::note`；這裡只是畫面。網路請求都在背景執行。
//! 連不上時照常寫本機草稿，絕不在背景自動送出。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Input, InputEvent, InputState, Position};
use gpui_kit::component::text::{FrontmatterPlugin, MarkdownExtensions, TextView};
use gpui_kit::component::tree::{TreeEvent, TreeState, tree};
use gpui_kit::component::{Sizable as _, h_resizable, resizable_panel};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mokura_core::format::FormatKind;

use mokura_client::note::{RemoteNote, Restored, SaveOutcome};
use mokura_client::{Client, Error, credential, encode, query, update};
use mokura_core::draft::Drafts;
use mokura_core::links::{self, Link};
use mokura_core::markdown::{self, NoteLink};
use mokura_core::vault::Entry;
use serde_json::{Value, json};

use crate::config::{Config, ThemePref};
use crate::home::{self, HomeActions, HomeItem, HomePreview};
use crate::shell::SwitchMode;
use crate::sidebar::{id_of, render_tree_item, tree_items};
use crate::theme::{self, Palette, palette};
use crate::ui::{self, ResponsiveTier, StatusKind, ViewMode};

actions!(
    mokura_remote,
    [
        RemoteSave,
        RemoteReload,
        RemoteNew,
        RemoteRename,
        RemoteCommandPalette,
        RemoteToggleSidebar,
        RemoteViewEdit,
        RemoteViewBoth,
        RemoteViewPreview,
        RemoteCycleView,
        RemoteShowShortcuts,
        RemoteOpenSettings,
        RemoteCancel,
        RemoteSelectNext,
        RemoteSelectPrevious
    ]
);

const CONTEXT: &str = "Remote";
const AUTOSAVE_DELAY: Duration = Duration::from_millis(1500);
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);
/// 更新清單與開啟中提示的間隔
pub const HEARTBEAT: Duration = Duration::from_secs(10);
const CLIENT_NAME: &str = concat!("desktop/", env!("CARGO_PKG_VERSION"));
const NO_IMAGE: &str = "mokura/no-image";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", ui::FormatBold, Some(CONTEXT)),
        KeyBinding::new("ctrl-i", ui::FormatItalic, Some(CONTEXT)),
        KeyBinding::new("ctrl-s", RemoteSave, Some(CONTEXT)),
        KeyBinding::new("ctrl-r", RemoteReload, Some(CONTEXT)),
        KeyBinding::new("ctrl-n", RemoteNew, Some(CONTEXT)),
        KeyBinding::new("alt-n", RemoteNew, Some(CONTEXT)),
        KeyBinding::new("f2", RemoteRename, Some(CONTEXT)),
        KeyBinding::new("ctrl-k", RemoteCommandPalette, Some(CONTEXT)),
        KeyBinding::new("ctrl-p", RemoteCommandPalette, Some(CONTEXT)),
        KeyBinding::new("alt-b", RemoteToggleSidebar, Some(CONTEXT)),
        KeyBinding::new("alt-1", RemoteViewEdit, Some(CONTEXT)),
        KeyBinding::new("alt-2", RemoteViewBoth, Some(CONTEXT)),
        KeyBinding::new("alt-3", RemoteViewPreview, Some(CONTEXT)),
        KeyBinding::new("ctrl-e", RemoteCycleView, Some(CONTEXT)),
        KeyBinding::new("alt-/", RemoteShowShortcuts, Some(CONTEXT)),
        KeyBinding::new("ctrl-,", RemoteOpenSettings, Some(CONTEXT)),
        KeyBinding::new("escape", RemoteCancel, Some(CONTEXT)),
        KeyBinding::new("down", RemoteSelectNext, Some("RemoteQuickOpen > Input")),
        KeyBinding::new("up", RemoteSelectPrevious, Some("RemoteQuickOpen > Input")),
    ]);
}

/// 名稱輸入列正在做的事
#[derive(Clone, PartialEq)]
pub enum Naming {
    New,
    Move(String),
}

/// 覆蓋在畫面上的面板
pub enum Panel {
    Conflict { content: String, hash: String },
    Proposals { list: Vec<Value>, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHit {
    pub path: String,
    pub snippet: String,
    pub conflict_of: Option<String>,
}

#[derive(Default)]
pub struct RemoteQuickOpen {
    pub selected: usize,
    pub hits: Vec<RemoteHit>,
    pub searching: bool,
    pub search_error: Option<SharedString>,
    pub search_seq: u64,
    task: Option<Task<()>>,
}

#[derive(Clone)]
struct RemoteCommand {
    label: &'static str,
    detail: &'static str,
    shortcut: Option<&'static str>,
    icon_path: &'static str,
    run: fn(&mut RemoteWorkspace, &mut Window, &mut Context<RemoteWorkspace>),
}

pub struct RemoteWorkspace {
    pub(crate) editor: Entity<EditorState>,
    pub(crate) client: Option<Client>,
    pub(crate) database_backend: Option<String>,
    pub(crate) database_config: Vec<(&'static str, String)>,
    drafts: Drafts,
    pub(crate) config_path: Option<PathBuf>,
    /// 把 token 存進認證管理員（測試時關閉）
    persist_token: bool,
    pub(crate) paths: Vec<String>,
    tree: Entity<TreeState>,
    expanded: HashSet<PathBuf>,
    pub(crate) note: Option<RemoteNote>,
    pub(crate) dirty: bool,
    pub(crate) offline: bool,
    saving: bool,
    pub(crate) message: Option<SharedString>,
    pub(crate) panel: Option<Panel>,
    pub(crate) naming: Option<Naming>,
    pub(crate) name_input: Entity<InputState>,
    pub(crate) query_input: Entity<InputState>,
    pub(crate) quick_open: Option<RemoteQuickOpen>,
    pub(crate) view: ViewMode,
    pub(crate) sidebar_open: bool,
    pub(crate) show_shortcuts: bool,
    pub(crate) settings_open: bool,
    pub(crate) home_folder: String,
    pub(crate) home_items: Vec<HomeItem>,
    pub(crate) home_previews: HashMap<String, HomePreview>,
    home_task: Option<Task<()>>,
    /// 目前的專案或群組（W14）；只影響檔案樹、首頁與搜尋
    pub(crate) projects: crate::projects::ProjectScope,
    pub(crate) projects_loaded: Option<std::time::Instant>,
    pub(crate) more_menu_open: bool,
    pub(crate) info_open: bool,
    focus_handle: FocusHandle,
    ime_composing_enter: bool,
    ime_composing_escape: bool,
    url_input: Entity<InputState>,
    password_input: Entity<InputState>,
    images: HashMap<String, Arc<Image>>,
    others: Vec<String>,
    autosave: Option<Task<()>>,
    /// `/` 選單、`[[` 自動完成、表格輔助（E26–E28）
    pub(crate) assist: Entity<crate::assist::EditAssist>,
    _subscriptions: Vec<Subscription>,
    _heartbeat: Task<()>,
}

impl EventEmitter<SwitchMode> for RemoteWorkspace {}

fn image_format(path: &str) -> Option<ImageFormat> {
    match path.rsplit('.').next()?.to_ascii_lowercase().as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::Webp),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

/// 筆記庫內的相對目標；超出範圍回傳 `None`
fn resolve(note: &str, url: &str) -> Option<String> {
    let base = Path::new(note).parent().unwrap_or(Path::new(""));
    links::resolve_local(base, Path::new(""), url)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
}

fn entries(paths: &[String]) -> Vec<Entry> {
    fn insert(entries: &mut Vec<Entry>, prefix: &str, rest: &str) {
        let (name, tail) = match rest.split_once('/') {
            Some((name, tail)) => (name, Some(tail)),
            None => (rest, None),
        };
        let path = format!("{prefix}{name}");
        match tail {
            Some(tail) => {
                let index = entries
                    .iter()
                    .position(|e| e.name == name && e.children.is_some())
                    .unwrap_or_else(|| {
                        entries.push(Entry {
                            path: PathBuf::from(&path),
                            name: name.to_owned(),
                            children: Some(Vec::new()),
                        });
                        entries.len() - 1
                    });
                if let Some(children) = &mut entries[index].children {
                    insert(children, &format!("{path}/"), tail);
                }
            }
            None => entries.push(Entry {
                path: PathBuf::from(path),
                name: name.to_owned(),
                children: None,
            }),
        }
    }
    fn sort(entries: &mut [Entry]) {
        entries.sort_by_cached_key(|e| (e.children.is_none(), e.name.to_lowercase()));
        for entry in entries {
            if let Some(children) = &mut entry.children {
                sort(children);
            }
        }
    }
    let mut out = Vec::new();
    for path in paths {
        insert(&mut out, "", path);
    }
    sort(&mut out);
    out
}

/// 去掉相同的開頭與結尾，列出不同的行
pub(crate) fn changes(theirs: &str, mine: &str) -> String {
    let theirs: Vec<&str> = theirs.lines().collect();
    let mine: Vec<&str> = mine.lines().collect();
    let head = theirs.iter().zip(&mine).take_while(|(a, b)| a == b).count();
    let tail = theirs[head..]
        .iter()
        .rev()
        .zip(mine[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = format!("第 {} 行起（- 伺服器　+ 你的）", head + 1);
    for line in theirs[head..theirs.len() - tail].iter().take(40) {
        out.push_str(&format!("\n- {line}"));
    }
    for line in mine[head..mine.len() - tail].iter().take(40) {
        out.push_str(&format!("\n+ {line}"));
    }
    out
}

fn parse_summaries(value: &Value) -> (Vec<String>, Vec<HomeItem>) {
    let mut paths = Vec::new();
    let mut items = Vec::new();
    for note in value["notes"].as_array().into_iter().flatten() {
        let path = note["path"].as_str().unwrap_or("").to_owned();
        if path.is_empty() {
            continue;
        }
        let title = note["title"].as_str().unwrap_or("").to_owned();
        let hash = note["hash"].as_str().unwrap_or("").to_owned();
        let modified = note["modified"].as_i64().unwrap_or(0);
        let tags = note["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        paths.push(path.clone());
        items.push(HomeItem {
            path,
            title,
            modified,
            tags,
            stamp: format!("{hash}:{modified}"),
        });
    }
    (paths, items)
}

impl RemoteWorkspace {
    /// `client` 為 `None` 時依設定與認證管理員連線，沒有 token 就顯示登入畫面。
    pub fn new(
        client: Option<Client>,
        config_path: Option<PathBuf>,
        drafts: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language("markdown")
                .line_number(true)
                .searchable(true)
                .soft_wrap(true)
        });
        let changed = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.on_edit(window, cx);
                }
            },
        );
        let tree = cx.new(|cx| TreeState::new(cx));
        let selected = cx.observe_in(&tree, window, |this, tree, window, cx| {
            let Some(path) = tree
                .read(cx)
                .selected_item()
                .map(|item| item.id.to_string())
            else {
                return;
            };
            if this.paths.contains(&path) && this.current_path() != Some(path.as_str()) {
                this.open(path, window, cx);
            }
        });
        let toggled = cx.subscribe(&tree, |this, _, event: &TreeEvent, _| match event {
            TreeEvent::Expanded(id) => {
                this.expanded.insert(PathBuf::from(id.to_string()));
            }
            TreeEvent::Collapsed(id) => {
                this.expanded.remove(&PathBuf::from(id.to_string()));
            }
        });
        let name_input = cx.new(|cx| InputState::new(window, cx));
        let named = cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    if std::mem::take(&mut this.ime_composing_enter)
                        || this.is_any_input_composing(cx)
                    {
                        return;
                    }
                    this.confirm_name(window, cx);
                }
            },
        );
        let query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜尋檔名、筆記內文，或輸入 > 執行指令…")
        });
        let queried = cx.subscribe_in(
            &query_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.run_quick_search(cx);
                }
                InputEvent::PressEnter { .. } => {
                    if std::mem::take(&mut this.ime_composing_enter)
                        || this.is_any_input_composing(cx)
                    {
                        return;
                    }
                    let selected = this.quick_open.as_ref().map_or(0, |p| p.selected);
                    this.activate_quick_open(selected, window, cx);
                }
                _ => {}
            },
        );
        let config = config_path.as_deref().map(Config::load).unwrap_or_default();
        let server = config.server.clone().unwrap_or_default();
        let url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mokura.example.com"));
        url_input.update(cx, |input, cx| input.set_value(server.clone(), window, cx));
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Web 登入密碼")
        });
        let submitted = cx.subscribe_in(
            &password_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    if std::mem::take(&mut this.ime_composing_enter)
                        || this.is_any_input_composing(cx)
                    {
                        return;
                    }
                    this.login(window, cx);
                }
            },
        );

        let heartbeat = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(HEARTBEAT).await;
                if this
                    .update_in(cx, |this, window, cx| this.beat(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.confirm_close(window, cx))
                .unwrap_or(true)
        });

        let persist_token = client.is_none();
        let client = client.or_else(|| {
            let token = credential::load(&server).ok().flatten()?;
            Some(Client::new(&server, &token, CLIENT_NAME))
        });
        let assist =
            crate::assist::remote(&editor, cx.weak_entity(), config_path.clone(), window, cx);
        let mut this = Self {
            editor,
            client,
            database_backend: None,
            database_config: Vec::new(),
            drafts: Drafts::new(drafts),
            config_path,
            persist_token,
            paths: Vec::new(),
            tree,
            expanded: HashSet::new(),
            note: None,
            dirty: false,
            offline: false,
            saving: false,
            message: None,
            panel: None,
            naming: None,
            name_input,
            query_input,
            quick_open: None,
            view: ViewMode::Both,
            sidebar_open: true,
            show_shortcuts: false,
            settings_open: false,
            home_folder: String::new(),
            home_items: Vec::new(),
            home_previews: HashMap::new(),
            home_task: None,
            projects: crate::projects::ProjectScope::new(crate::projects::Scope::parse(
                config.remote_scope.as_deref(),
            )),
            projects_loaded: None,
            more_menu_open: false,
            info_open: false,
            focus_handle: cx.focus_handle(),
            ime_composing_enter: false,
            ime_composing_escape: false,
            url_input,
            password_input,
            images: HashMap::new(),
            others: Vec::new(),
            autosave: None,
            assist,
            _subscriptions: vec![changed, selected, toggled, named, queried, submitted],
            _heartbeat: heartbeat,
        };
        crate::focus::restore(&mut this, cx);
        if this.client.is_some() {
            this.connected(config.remote_file, window, cx);
        }
        this
    }

    pub(crate) fn current_path(&self) -> Option<&str> {
        self.note.as_ref().map(|note| note.path.as_str())
    }

    fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
    }

    /// 在背景執行一個請求，完成後回到畫面。連線狀態與錯誤訊息統一在這裡處理。
    fn request<T: Send + 'static>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl FnOnce(Client) -> Result<T, Error> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let task = cx.background_executor().spawn(async move { work(client) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(value) => {
                        this.offline = false;
                        done(this, value, window, cx);
                    }
                    Err(error) => this.failed(&error, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn failed(&mut self, error: &Error, cx: &mut Context<Self>) {
        self.offline = matches!(error, Error::Offline(_));
        self.saving = false;
        match error {
            Error::Offline(_) => tracing::warn!("連不到伺服器"),
            Error::Server { status, .. } => tracing::error!(status, "伺服器回報錯誤"),
            _ => tracing::error!("伺服器請求失敗"),
        }
        tracing::debug!(%error, "請求失敗詳情");
        self.message = Some(match error {
            Error::Offline(_) => {
                "連不到伺服器。內容留在本機草稿，尚未儲存到服務端；恢復後請再按儲存。".into()
            }
            Error::Server { status: 401, .. } => {
                // token 被撤銷或過期：回到登入畫面，草稿不受影響
                self.client = None;
                "token 已失效，請重新登入。未儲存的內容在本機草稿。".into()
            }
            other => other.to_string().into(),
        });
        cx.notify();
    }

    fn login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.url_input.read(cx).value().trim().to_string();
        let password = self.password_input.read(cx).value().to_string();
        if url.is_empty() || password.is_empty() {
            self.message = Some("請填伺服器網址與密碼".into());
            cx.notify();
            return;
        }
        let label: String = std::env::var("COMPUTERNAME")
            .unwrap_or_else(|_| "desktop".into())
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .take(40)
            .collect();
        let server = url.clone();
        let task = cx
            .background_executor()
            .spawn(async move { Client::device_login(&server, &password, &label) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(token) => {
                    if this.persist_token
                        && let Err(error) = credential::save(&url, &token)
                    {
                        this.message = Some(error.to_string().into());
                    }
                    this.client = Some(Client::new(&url, &token, CLIENT_NAME));
                    this.password_input
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.remember();
                    this.connected(None, window, cx);
                }
                Err(error) => this.failed(&error, cx),
            });
        })
        .detach();
    }

    fn remember(&self) {
        let Some(path) = &self.config_path else {
            return;
        };
        let mut config = Config::load(path);
        config.mode = Some(crate::config::REMOTE.into());
        if let Some(client) = &self.client {
            config.server = Some(client.url().to_owned());
        }
        config.remote_file = self.current_path().map(str::to_owned);
        let _ = config.save(path);
    }

    /// 剛連上：取清單、開回上次的筆記、查有沒有新版
    fn connected(&mut self, last: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.remember();
        self.refresh_projects(cx);
        self.request(
            window,
            cx,
            |client| client.get("/notes"),
            move |this, value, window, cx| {
                this.message = None;
                let (paths, items) = parse_summaries(&value);
                this.set_summaries(paths, items, cx);
                if let Some(last) = last.filter(|path| this.paths.contains(path)) {
                    this.open(last, window, cx);
                } else {
                    this.schedule_home_previews(cx);
                }
            },
        );
        self.request(
            window,
            cx,
            |client| client.get("/status"),
            |this, value, _, _| {
                this.database_backend = match value["database"].as_str() {
                    Some("sqlite") => Some("SQLite".to_owned()),
                    Some("postgres") => Some("PostgreSQL".to_owned()),
                    _ => None,
                };
                this.database_config = parse_database_config(&value["database_config"]);
            },
        );
        self.request(
            window,
            cx,
            |client| update::check(&client, env!("CARGO_PKG_VERSION")),
            |this, release, _, _| {
                if let Some(release) = release {
                    this.message = Some(
                        format!(
                            "伺服器上有新版桌面程式 {}（下載方式見使用說明）",
                            release.version
                        )
                        .into(),
                    );
                }
            },
        );
    }

    fn set_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths != self.paths {
            self.paths = paths;
            self.rebuild_tree(cx);
        }
    }

    fn set_summaries(&mut self, paths: Vec<String>, items: Vec<HomeItem>, cx: &mut Context<Self>) {
        self.home_items = items;
        self.set_paths(paths, cx);
    }

    pub(crate) fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
        let items = tree_items(&entries(&self.shown_paths()), &self.expanded);
        let current = self.current_path().map(|path| id_of(Path::new(path)));
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = current.and_then(|id| tree.index_of(&id));
            tree.set_selected_index(index, cx);
        });
    }

    /// 離開目前筆記前把內容寫成草稿
    pub(crate) fn flush_draft(&mut self, cx: &App) -> bool {
        let text = self.text(cx);
        match &self.note {
            Some(note) => match note.persist(&self.drafts, &text) {
                Ok(()) => true,
                Err(error) => {
                    tracing::error!(%error, "草稿寫入失敗");
                    self.message = Some(format!("草稿寫入失敗：{error}").into());
                    false
                }
            },
            None => true,
        }
    }

    pub(crate) fn open(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || !self.flush_draft(cx) {
            return;
        }
        let drafts = self.drafts.clone();
        let wanted = path.clone();
        self.request(
            window,
            cx,
            move |client| RemoteNote::open(&client, &drafts, &wanted),
            move |this, (note, text, restored), window, cx| {
                // 等回應期間又打了字就先存起來
                if !this.flush_draft(cx) {
                    return;
                }
                this.message = match restored {
                    Restored::None => None,
                    Restored::Current => Some("已還原未儲存的草稿".into()),
                    Restored::Stale => {
                        Some("找到舊版本上的草稿；伺服器上有較新的內容，儲存時會讓你比較。".into())
                    }
                };
                this.dirty = note.is_modified(&text);
                this.note = Some(note);
                this.panel = None;
                this.settings_open = false;
                this.others.clear();
                this.autosave = None;
                this.set_text(text, window, cx);
                this.remember();
                this.rebuild_tree(cx);
                this.load_images(window, cx);
                this.update_title(window);
                this.editor
                    .update(cx, |editor, cx| editor.focus(window, cx));
            },
        );
    }

    fn update_title(&self, window: &mut Window) {
        let mark = if self.dirty { "● " } else { "" };
        let name = self.current_path().unwrap_or("連線模式");
        window.set_window_title(&format!("{mark}{name} - Mokura"));
    }

    fn on_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let Some(note) = &self.note else {
            return;
        };
        self.dirty = note.is_modified(&text);
        if !self.dirty {
            let _ = note.discard(&self.drafts);
        }
        self.autosave = self.dirty.then(|| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(AUTOSAVE_DELAY).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.dirty {
                        this.flush_draft(cx);
                    }
                    this.load_images(window, cx);
                    cx.notify();
                });
            })
        });
        self.update_title(window);
        cx.notify();
    }

    /// 使用者按下儲存
    pub(crate) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_with(None, window, cx);
    }

    fn save_with(
        &mut self,
        overwrite: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mut note) = self.note.clone() else {
            return;
        };
        if self.saving || !self.flush_draft(cx) {
            return;
        }
        if self.client.is_none() {
            self.message = Some("尚未登入；內容在本機草稿。".into());
            cx.notify();
            return;
        }
        self.saving = true;
        let drafts = self.drafts.clone();
        let text = self.text(cx);
        let sent = text.clone();
        self.request(
            window,
            cx,
            move |client| {
                let outcome = match &overwrite {
                    Some(hash) => note.overwrite(&client, &drafts, &text, hash),
                    None => note.save(&client, &drafts, &text),
                }?;
                Ok((note, outcome))
            },
            move |this, (note, outcome), window, cx| {
                this.saving = false;
                if this.current_path() != Some(note.path.as_str()) {
                    return;
                }
                this.note = Some(note);
                this.saved(outcome, &sent, window, cx);
            },
        );
    }

    fn saved(
        &mut self,
        outcome: SaveOutcome,
        sent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            SaveOutcome::Saved | SaveOutcome::Unchanged => {
                self.panel = None;
                self.message = None;
                let text = self.text(cx);
                self.dirty = self.note.as_ref().is_some_and(|n| n.is_modified(&text));
                // 送出期間又打了字：留成新起點的草稿
                if text != sent {
                    self.flush_draft(cx);
                }
            }
            SaveOutcome::Conflict { content, hash } => {
                self.message = Some("版本衝突：沒有任何內容被覆蓋".into());
                self.panel = Some(Panel::Conflict { content, hash });
            }
            SaveOutcome::Gone => {
                self.message = Some("這篇在別處被改名或刪除；按「重新建立」或另開新筆記。".into());
                self.panel = Some(Panel::Conflict {
                    content: String::new(),
                    hash: String::new(),
                });
            }
        }
        self.update_title(window);
    }

    /// 衝突面板的選擇
    pub(crate) fn resolve_conflict(
        &mut self,
        choice: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Panel::Conflict { hash, .. }) = self.panel.take() else {
            return;
        };
        let Some(note) = self.note.clone() else {
            return;
        };
        let text = self.text(cx);
        let drafts = self.drafts.clone();
        match choice {
            Choice::Later => {
                self.message = Some("尚未儲存；你的內容留在本機草稿。".into());
            }
            Choice::Mine if hash.is_empty() => {
                let mut note = note;
                self.request(
                    window,
                    cx,
                    move |client| {
                        note.recreate(&client, &drafts, &text)?;
                        Ok(note)
                    },
                    |this, note, window, cx| {
                        this.note = Some(note);
                        this.dirty = false;
                        this.message = None;
                        this.update_title(window);
                        this.beat(window, cx);
                    },
                );
            }
            Choice::Mine => self.save_with(Some(hash), window, cx),
            Choice::Discard => {
                let _ = note.discard(&self.drafts);
                self.note = None;
                self.dirty = false;
                self.open(note.path, window, cx);
            }
            Choice::Copy => {
                let path = note.path.clone();
                self.request(
                    window,
                    cx,
                    move |client| note.save_copy(&client, &drafts, &text),
                    move |this, message, window, cx| {
                        // 這份編輯已另存，重開前不可再寫回草稿
                        this.note = None;
                        this.dirty = false;
                        this.open(path, window, cx);
                        this.message = Some(message.into());
                        this.beat(window, cx);
                    },
                );
            }
        }
        cx.notify();
    }

    pub(crate) fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.current_path().map(str::to_owned) else {
            return;
        };
        if !self.dirty {
            self.note = None;
            self.open(path, window, cx);
            return;
        }
        let answer = window.prompt(
            PromptLevel::Warning,
            "重新載入會放棄尚未儲存的修改",
            None,
            &["取消", "放棄修改並重新載入"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Some(note) = this.note.take() {
                        let _ = note.discard(&this.drafts);
                    }
                    this.dirty = false;
                    this.open(path, window, cx);
                });
            }
        })
        .detach();
    }

    pub(crate) fn ask_name(&mut self, action: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let initial = match &action {
            Naming::New => String::new(),
            Naming::Move(from) => from.clone(),
        };
        self.naming = Some(action);
        self.name_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn confirm_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.naming.clone() else {
            return;
        };
        let mut path = self.name_input.read(cx).value().trim().to_string();
        if path.is_empty() {
            return;
        }
        if !mokura_core::vault::is_note(Path::new(&path)) {
            path.push_str(".md");
        }
        if !self.flush_draft(cx) {
            return;
        }
        let drafts = self.drafts.clone();
        let url = self.client.as_ref().map(|c| c.url().to_owned());
        self.request(
            window,
            cx,
            move |client| {
                let written = match &action {
                    Naming::New => client.post("/notes", &json!({"path": path, "content": ""}))?,
                    Naming::Move(from) => {
                        let body = json!({"from": from, "to": path, "update_links": true});
                        let written = client.post("/move", &body)?;
                        if let Some(url) = &url {
                            use mokura_client::note::draft_key;
                            let to = written["path"].as_str().unwrap_or(&path);
                            let _ = drafts.relocate(&draft_key(url, from), &draft_key(url, to));
                        }
                        written
                    }
                };
                let target = written["path"].as_str().unwrap_or_default().to_owned();
                let updated = written["links"].as_array().map_or(0, Vec::len);
                Ok((client.get("/notes")?, target, updated))
            },
            |this, (notes, target, updated), window, cx| {
                this.naming = None;
                this.note = None;
                this.dirty = false;
                let (paths, items) = parse_summaries(&notes);
                this.set_summaries(paths, items, cx);
                this.open(target, window, cx);
                if updated > 0 {
                    this.message = Some(format!("已更新 {updated} 篇筆記中的連結").into());
                }
            },
        );
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = self.note.clone() else {
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("刪除「{}」？", note.path),
            Some("可以從 Web 版的「最近刪除」還原。未儲存的修改留在本機草稿。"),
            &["取消", "刪除"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(1) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.flush_draft(cx) {
                    return;
                }
                this.request(
                    window,
                    cx,
                    move |client| {
                        let path = format!(
                            "/notes/{}{}",
                            encode(&note.path),
                            query(&[("base_hash", Some(&note.base))])
                        );
                        client.delete(&path)?;
                        client.get("/notes")
                    },
                    |this, notes, window, cx| {
                        this.note = None;
                        this.dirty = false;
                        this.set_text(String::new(), window, cx);
                        let (paths, items) = parse_summaries(&notes);
                        this.set_summaries(paths, items, cx);
                        this.update_title(window);
                        this.schedule_home_previews(cx);
                    },
                );
            });
        })
        .detach();
    }

    pub(crate) fn show_proposals(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request(
            window,
            cx,
            |client| client.get("/proposals"),
            |this, value, _, _| {
                this.panel = Some(Panel::Proposals {
                    list: value["proposals"].as_array().cloned().unwrap_or_default(),
                    detail: String::new(),
                });
            },
        );
    }

    /// 顯示提案與原文的差異（E14）
    pub(crate) fn inspect_proposal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Panel::Proposals { list, .. }) = &self.panel else {
            return;
        };
        let Some(proposal) = list.get(index).cloned() else {
            return;
        };
        self.request(
            window,
            cx,
            move |client| {
                let path = proposal["path"].as_str().unwrap_or_default();
                let (content, _) = client.read(path)?;
                let body = &content[mokura_core::frontmatter::parse(&content).1..];
                let body = body.strip_prefix('\n').unwrap_or(body).to_owned();
                let original = match proposal["proposal_for"].as_str() {
                    Some(target) => client.read(target)?.0,
                    None => String::new(),
                };
                Ok(changes(&original, &body))
            },
            |this, text, _, _| {
                if let Some(Panel::Proposals { detail, .. }) = &mut this.panel {
                    *detail = text;
                }
            },
        );
    }

    /// 接受或拒絕。原筆記已改變時伺服器會拒絕接受，不覆蓋。
    pub(crate) fn decide_proposal(
        &mut self,
        index: usize,
        accept: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Panel::Proposals { list, .. }) = &self.panel else {
            return;
        };
        let Some(path) = list
            .get(index)
            .and_then(|p| p["path"].as_str())
            .map(str::to_owned)
        else {
            return;
        };
        // 新筆記接受後放到根目錄，檔名沿用提案
        let is_new = list[index]["proposal_for"].is_null();
        let current = self.current_path().map(str::to_owned);
        let dirty = self.dirty;
        self.request(
            window,
            cx,
            move |client| {
                let mut body = json!({"path": path});
                if accept && is_new {
                    body["to"] = json!(path.rsplit('/').next().unwrap_or(&path));
                }
                let action = if accept { "accept" } else { "reject" };
                client.post(&format!("/proposals/{action}"), &body)?;
                Ok((client.get("/proposals")?, client.get("/notes")?))
            },
            move |this, (value, notes), window, cx| {
                let (paths, items) = parse_summaries(&notes);
                this.set_summaries(paths, items, cx);
                this.panel = Some(Panel::Proposals {
                    list: value["proposals"].as_array().cloned().unwrap_or_default(),
                    detail: String::new(),
                });
                this.message = Some(if accept { "已接受" } else { "已拒絕" }.into());
                // 目前開著且沒有未存內容就跟著更新
                if accept
                    && !dirty
                    && let Some(current) = current
                {
                    this.note = None;
                    this.open(current, window, cx);
                }
            },
        );
    }

    /// 定期：更新清單、回報開啟中、告知別處的新版本（W10、DSK-28）
    pub(crate) fn beat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.note.as_ref().map(|n| (n.path.clone(), n.base.clone()));
        let id = format!("pid-{}", std::process::id());
        let Some(client) = self.client.clone() else {
            return;
        };
        let task = cx.background_executor().spawn(async move {
            let notes = client.get("/notes")?;
            let presence = match &current {
                Some((path, _)) => {
                    Some(client.post("/presence", &json!({"path": path, "client": id}))?)
                }
                None => None,
            };
            Ok::<_, Error>((notes, current, presence))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((notes, current, presence)) => {
                        this.offline = false;
                        let changed = this.paths.len()
                            != notes["notes"].as_array().map_or(0, Vec::len)
                            || parse_summaries(&notes)
                                .1
                                .iter()
                                .map(|i| (&i.path, &i.stamp))
                                .collect::<Vec<_>>()
                                != this
                                    .home_items
                                    .iter()
                                    .map(|i| (&i.path, &i.stamp))
                                    .collect::<Vec<_>>();
                        if changed {
                            let (paths, items) = parse_summaries(&notes);
                            this.set_summaries(paths, items, cx);
                            if this.note.is_none() {
                                this.schedule_home_previews(cx);
                            }
                            this.refresh_projects(cx);
                        } else {
                            // 設定檔不是筆記，清單不變時也定期重新取得專案
                            this.refresh_projects_if_stale(cx);
                        }
                        this.others.clear();
                        if let (Some((path, base)), Some(presence)) = (current, presence)
                            && this.current_path() == Some(path.as_str())
                        {
                            this.others = presence["others"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect();
                            let newer = presence["hash"].as_str() != Some(base.as_str());
                            if newer && this.note.as_ref().is_some_and(|n| n.base == base) {
                                this.message =
                                    Some("這篇在別處有新版本（儲存時會讓你比較）".into());
                            }
                        }
                    }
                    // 背景檢查失敗只標示離線，不蓋掉其他訊息
                    Err(error) => this.offline = matches!(error, Error::Offline(_)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 把預覽用到的本機圖片從伺服器取回（DSK-26）。遠端圖片不載入。
    fn load_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.current_path().map(str::to_owned) else {
            return;
        };
        let wanted: Vec<String> = markdown::note_links(&self.text(cx))
            .into_iter()
            .filter_map(|link| match link {
                NoteLink::Relative(target) => resolve(&path, &links::encode(&target)),
                NoteLink::Wiki(_) => None,
            })
            .filter(|target| image_format(target).is_some() && !self.images.contains_key(target))
            .take(50)
            .collect();
        if wanted.is_empty() {
            return;
        }
        self.request(
            window,
            cx,
            move |client| {
                Ok(wanted
                    .into_iter()
                    .filter_map(|target| {
                        let bytes = client.bytes(&format!("/files/{}", encode(&target))).ok()?;
                        Some((target, bytes))
                    })
                    .collect::<Vec<_>>())
            },
            |this, found, _, _| {
                for (target, bytes) in found {
                    if let Some(format) = image_format(&target) {
                        this.images
                            .insert(target, Arc::new(Image::from_bytes(format, bytes)));
                    }
                }
            },
        );
    }

    /// 貼上圖片：上傳後插入相對連結（DSK-27）
    pub(crate) fn paste_images(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let images = crate::paste::images(item);
        if images.is_empty() {
            return false;
        }
        let Some(path) = self.current_path().map(str::to_owned) else {
            self.message = Some("先開啟筆記才能貼上圖片".into());
            cx.notify();
            return true;
        };
        let depth = path.matches('/').count();
        self.request(
            window,
            cx,
            move |client| {
                images
                    .into_iter()
                    .map(|(bytes, extension)| {
                        let stored = client.attach(&extension, bytes)?;
                        let relative = format!("{}{stored}", "../".repeat(depth));
                        Ok(format!("![]({})", links::encode(&relative)))
                    })
                    .collect::<Result<Vec<_>, Error>>()
            },
            move |this, inserted, window, cx| {
                if this.current_path() == Some(path.as_str()) {
                    this.editor.update(cx, |editor, cx| {
                        editor.insert(inserted.join("\n"), window, cx)
                    });
                    this.load_images(window, cx);
                } else {
                    this.message = Some("圖片已上傳，但你已切換筆記，沒有插入連結".into());
                }
            },
        );
        true
    }

    pub(crate) fn follow_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = match links::classify(url) {
            Link::External(url) => {
                cx.open_url(url);
                return;
            }
            Link::Wiki(target) => {
                let notes: Vec<PathBuf> = self.paths.iter().map(PathBuf::from).collect();
                links::resolve_wiki(&notes, Path::new(""), &target)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
            }
            Link::Relative(_) => self
                .current_path()
                .and_then(|note| resolve(note, url))
                .filter(|target| self.paths.contains(target)),
            Link::Blocked => None,
        };
        match found {
            Some(path) => self.open(path, window, cx),
            None => {
                self.message = Some(format!("不開啟此連結：{url}").into());
                cx.notify();
            }
        }
    }

    /// 切回本機模式或關閉前：內容寫成草稿
    fn leave(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.flush_draft(cx) {
            cx.emit(SwitchMode);
        }
    }

    pub(crate) fn logout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.flush_draft(cx) {
            return;
        }
        if self.persist_token
            && let Some(client) = &self.client
            && let Err(error) = credential::remove(client.url())
        {
            tracing::warn!(%error, "無法清除認證管理員中的 token");
        }
        self.autosave = None;
        self.client = None;
        self.database_backend = None;
        self.database_config.clear();
        self.note = None;
        self.dirty = false;
        self.offline = false;
        self.saving = false;
        self.panel = None;
        self.naming = None;
        self.quick_open = None;
        self.settings_open = false;
        self.info_open = false;
        self.more_menu_open = false;
        self.paths.clear();
        self.home_folder.clear();
        self.home_items.clear();
        self.home_previews.clear();
        self.home_task = None;
        self.others.clear();
        self.message = None;
        self.set_text(String::new(), window, cx);
        self.rebuild_tree(cx);
        self.update_title(window);
        cx.notify();
    }

    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.dirty {
            return true;
        }
        let kept = self.flush_draft(cx);
        let (detail, button) = if kept {
            ("尚未儲存到服務端；草稿保留在這台電腦。", "保留草稿並關閉")
        } else {
            ("草稿寫不進去，關閉後這些內容會遺失。", "放棄並關閉")
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "尚未儲存",
            Some(detail),
            &["取消", button],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, window, _| {
                    this.dirty = false;
                    window.remove_window();
                });
            }
        })
        .detach();
        false
    }

    pub(crate) fn is_any_input_composing(&self, cx: &App) -> bool {
        self.editor.read(cx).is_composing()
            || self.name_input.read(cx).is_composing()
            || self.query_input.read(cx).is_composing()
            || self.url_input.read(cx).is_composing()
            || self.password_input.read(cx).is_composing()
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    pub(crate) fn set_view(&mut self, view: ViewMode, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        self.more_menu_open = false;
        if view == ViewMode::Preview || self.note.is_none() {
            self.focus_handle.focus(window, cx);
        } else {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn cycle_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.view {
            ViewMode::Edit => ViewMode::Both,
            ViewMode::Both => ViewMode::Preview,
            ViewMode::Preview => ViewMode::Edit,
        };
        self.set_view(next, window, cx);
    }

    pub(crate) fn choose_theme(
        &mut self,
        pref: ThemePref,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        theme::set_theme_pref(pref, self.config_path.as_deref(), Some(window), cx);
        self.more_menu_open = false;
        cx.notify();
    }

    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        self.settings_open = true;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings_open {
            return;
        }
        self.settings_open = false;
        if self.view != ViewMode::Preview && self.note.is_some() {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(window, cx);
        } else {
            self.open_settings(window, cx);
        }
    }

    fn handle_settings_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing(cx)
            || self.show_shortcuts
            || self.quick_open.is_some()
            || matches!(self.panel, Some(Panel::Conflict { .. }))
        {
            return;
        }
        self.toggle_settings(window, cx);
    }

    fn settings_view(&self, tier: ResponsiveTier, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let server = self
            .client
            .as_ref()
            .map(|c| c.url().to_owned())
            .unwrap_or_default();
        crate::settings::settings_page(
            theme::current_pref(cx),
            crate::settings::SettingsConnection::Remote {
                server,
                database: self.database_backend.clone(),
                database_details: self.database_config.clone(),
                on_switch_local: Box::new(cx.listener(|this, _, window, cx| {
                    this.leave(window, cx);
                })),
                on_logout: Box::new(cx.listener(|this, _, window, cx| {
                    this.logout(window, cx);
                })),
            },
            tier,
            pal,
            cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
            Box::new(cx.listener(|this, pref: &ThemePref, window, cx| {
                this.choose_theme(*pref, window, cx);
            })),
        )
    }

    pub(crate) fn go_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.more_menu_open = false;
        self.home_folder.clear();
        if !self.flush_draft(cx) {
            return;
        }
        if self.note.is_some() {
            self.note = None;
            self.dirty = false;
            self.panel = None;
            self.others.clear();
            self.set_text(String::new(), window, cx);
            self.rebuild_tree(cx);
            self.update_title(window);
        }
        self.focus_handle.focus(window, cx);
        self.schedule_home_previews(cx);
        cx.notify();
    }

    pub(crate) fn schedule_home_previews(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let folder = self.home_folder.clone();
        let targets: Vec<HomeItem> =
            home::visible_preview_targets(&self.shown_home_items(), &folder)
                .into_iter()
                .filter(|item| {
                    self.home_previews
                        .get(&item.path)
                        .is_none_or(|p| p.stamp != item.stamp)
                })
                .collect();
        if targets.is_empty() {
            return;
        }
        let cached_images = self.images.clone();
        let task = cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let queue = std::sync::Mutex::new(targets.into_iter());
                    let results = std::sync::Mutex::new(Vec::new());
                    let workers = home::MAX_CONCURRENT_PREVIEWS.min(4);
                    std::thread::scope(|scope| {
                        for _ in 0..workers {
                            let client = &client;
                            let queue = &queue;
                            let results = &results;
                            let cached_images = &cached_images;
                            scope.spawn(move || {
                                loop {
                                    let next = {
                                        let mut guard = queue
                                            .lock()
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                        guard.next()
                                    };
                                    let Some(item) = next else {
                                        break;
                                    };
                                    let Ok((content, _)) = client.read(&item.path) else {
                                        continue;
                                    };
                                    let (excerpt, img_target) =
                                        home::extract_preview(&content, |url| {
                                            home::resolve_remote_image(&item.path, url)
                                        });
                                    let mut new_image = None;
                                    let image = img_target.and_then(|target| {
                                        if let Some(existing) = cached_images.get(&target) {
                                            return Some(existing.clone());
                                        }
                                        let format = image_format(&target)?;
                                        let bytes = client
                                            .bytes(&format!("/files/{}", encode(&target)))
                                            .ok()?;
                                        let arc = Arc::new(Image::from_bytes(format, bytes));
                                        new_image = Some((target, arc.clone()));
                                        Some(arc)
                                    });
                                    results
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                                        .push((
                                            item.path,
                                            HomePreview {
                                                stamp: item.stamp,
                                                excerpt,
                                                image,
                                            },
                                            new_image,
                                        ));
                                }
                            });
                        }
                    });
                    results
                        .into_inner()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                for (path, preview, new_image) in loaded {
                    if let Some((img_path, arc)) = new_image {
                        this.images.insert(img_path, arc);
                    }
                    this.home_previews.insert(path, preview);
                }
                cx.notify();
            });
        });
        self.home_task = Some(task);
    }

    fn render_home_view(&self, window: &Window, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let sidebar_w = if self.sidebar_open { px(250.) } else { px(0.) };
        let workspace_width = (window.viewport_size().width - sidebar_w).max(px(280.));
        let items: Vec<HomeItem> = if self.home_items.is_empty() && !self.paths.is_empty() {
            self.shown_paths()
                .iter()
                .map(|path| HomeItem {
                    path: path.clone(),
                    title: String::new(),
                    modified: 0,
                    tags: Vec::new(),
                    stamp: String::new(),
                })
                .collect()
        } else {
            self.shown_home_items()
        };
        home::home_view(
            &items,
            &self.home_folder,
            &self.home_previews,
            workspace_width,
            pal,
            HomeActions {
                open_note: Box::new(cx.listener(|this, path: &String, window, cx| {
                    this.open(path.clone(), window, cx);
                })),
                open_folder: Box::new(cx.listener(|this, folder: &String, _, cx| {
                    this.home_folder = folder.clone();
                    this.schedule_home_previews(cx);
                    cx.notify();
                })),
                create_note: Box::new(cx.listener(|this, _, window, cx| {
                    this.ask_name(Naming::New, window, cx);
                })),
                quick_open: Box::new(cx.listener(|this, _, window, cx| {
                    this.show_quick_open(window, cx);
                })),
            },
        )
    }

    pub(crate) fn toggle_info(&mut self, cx: &mut Context<Self>) {
        self.info_open = !self.info_open;
        if self.info_open && !matches!(self.panel, Some(Panel::Conflict { .. })) {
            self.panel = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_all_folders(&mut self, cx: &mut Context<Self>) {
        fn collect(entries: &[Entry], out: &mut Vec<PathBuf>) {
            for entry in entries {
                if let Some(children) = &entry.children {
                    out.push(entry.path.clone());
                    collect(children, out);
                }
            }
        }
        let mut folders = Vec::new();
        collect(&entries(&self.paths), &mut folders);
        if folders.is_empty() {
            return;
        }
        let any_expanded = folders.iter().any(|dir| self.expanded.contains(dir));
        if any_expanded {
            self.expanded.clear();
        } else {
            self.expanded.extend(folders);
        }
        self.rebuild_tree(cx);
        cx.notify();
    }

    pub(crate) fn show_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        self.quick_open = Some(RemoteQuickOpen::default());
        self.query_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn hide_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_open = None;
        if !self.settings_open && self.view != ViewMode::Preview && self.note.is_some() {
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn run_quick_search(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.quick_open else {
            return;
        };
        let raw = self.query_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        panel.search_seq = panel.search_seq.wrapping_add(1);
        let seq = panel.search_seq;
        panel.selected = 0;

        if trimmed.is_empty() || trimmed.starts_with('>') {
            panel.hits.clear();
            panel.searching = false;
            panel.search_error = None;
            panel.task = None;
            cx.notify();
            return;
        }
        let Some(client) = self.client.clone() else {
            panel.hits.clear();
            panel.searching = false;
            panel.search_error = Some("尚未連線，內文搜尋暫不可用".into());
            panel.task = None;
            cx.notify();
            return;
        };

        let wanted = trimmed.to_owned();
        // 只搜目前專案範圍內的筆記（W14）
        let collections = self.projects.search_collections();
        let members = self.projects.members();
        panel.hits.clear();
        panel.searching = true;
        panel.search_error = None;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::projects::remote_search(&client, &wanted, collections, members)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(panel) = &mut this.quick_open
                    && panel.search_seq == seq
                {
                    panel.searching = false;
                    match result {
                        Ok(value) => {
                            panel.hits = value
                                .iter()
                                .map(|hit| RemoteHit {
                                    path: hit["path"].as_str().unwrap_or("").to_owned(),
                                    snippet: hit["snippet"].as_str().unwrap_or("").to_owned(),
                                    conflict_of: hit["conflict_of"].as_str().map(str::to_owned),
                                })
                                .collect();
                            panel.search_error = None;
                        }
                        Err(Error::Offline(_)) => {
                            this.offline = true;
                            panel.hits.clear();
                            panel.search_error = Some("離線中，內文搜尋暫不可用".into());
                        }
                        Err(_) => {
                            panel.hits.clear();
                            panel.search_error = Some("內文搜尋失敗".into());
                        }
                    }
                    cx.notify();
                }
            });
        });
        if let Some(panel) = &mut self.quick_open {
            panel.task = Some(task);
        }
        cx.notify();
    }

    fn remote_commands(&self) -> Vec<RemoteCommand> {
        let mut cmds = vec![RemoteCommand {
            label: "新增筆記",
            detail: "在伺服器建立新的 Markdown 筆記",
            shortcut: Some("Alt+N"),
            icon_path: "icons/plus.svg",
            run: |t, w, cx| t.ask_name(Naming::New, w, cx),
        }];
        if self.note.is_some() {
            cmds.push(RemoteCommand {
                label: "儲存目前筆記",
                detail: "送出儲存請求並於服務端建立 Git 版本",
                shortcut: Some("Ctrl+S"),
                icon_path: "icons/check.svg",
                run: |t, w, cx| t.save(w, cx),
            });
            cmds.push(RemoteCommand {
                label: "改名／移動筆記",
                detail: "更名或搬移路徑並更新連結",
                shortcut: Some("F2"),
                icon_path: "icons/replace.svg",
                run: |t, w, cx| {
                    if let Some(path) = t.current_path().map(str::to_owned) {
                        t.ask_name(Naming::Move(path), w, cx);
                    }
                },
            });
            cmds.push(RemoteCommand {
                label: "重新載入筆記",
                detail: "從伺服器重新讀取目前筆記",
                shortcut: Some("Ctrl+R"),
                icon_path: "icons/rotate-cw.svg",
                run: |t, w, cx| t.reload(w, cx),
            });
            cmds.push(RemoteCommand {
                label: "刪除筆記",
                detail: "建立刪除 commit（可由 Web 版還原）",
                shortcut: None,
                icon_path: "icons/delete.svg",
                run: |t, w, cx| t.delete(w, cx),
            });
        }
        cmds.extend([
            RemoteCommand {
                label: "切換至僅編輯模式",
                detail: "專注編輯 Markdown 原始碼",
                shortcut: Some("Alt+1"),
                icon_path: "icons/replace.svg",
                run: |t, w, cx| t.set_view(ViewMode::Edit, w, cx),
            },
            RemoteCommand {
                label: "切換至並排模式",
                detail: "編輯與即時預覽同時並排",
                shortcut: Some("Alt+2"),
                icon_path: "icons/layout-dashboard.svg",
                run: |t, w, cx| t.set_view(ViewMode::Both, w, cx),
            },
            RemoteCommand {
                label: "切換至僅預覽模式",
                detail: "專注閱讀渲染後的預覽畫面",
                shortcut: Some("Alt+3"),
                icon_path: "icons/eye.svg",
                run: |t, w, cx| t.set_view(ViewMode::Preview, w, cx),
            },
            RemoteCommand {
                label: "收合／展開側邊欄",
                detail: "切換左側檔案樹顯示",
                shortcut: Some("Alt+B"),
                icon_path: "icons/panel-left.svg",
                run: |t, _, cx| t.toggle_sidebar(cx),
            },
            RemoteCommand {
                label: "切換專注模式",
                detail: "淡化目前段落以外的文字並收起側欄（E30）",
                shortcut: None,
                icon_path: "icons/eye.svg",
                run: |t, w, cx| crate::focus::toggle_focus(t, w, cx),
            },
            RemoteCommand {
                label: "切換打字機模式",
                detail: "游標所在行維持在編輯區中段（E30）",
                shortcut: None,
                icon_path: "icons/replace.svg",
                run: |t, w, cx| crate::focus::toggle_typewriter(t, w, cx),
            },
            RemoteCommand {
                label: "筆記大綱",
                detail: "檢視標題層級並點擊跳轉",
                shortcut: None,
                icon_path: "icons/menu.svg",
                run: |t, _, cx| t.toggle_info(cx),
            },
            RemoteCommand {
                label: "檢視 Agent 提案",
                detail: "列出與審核 _agent_inbox/ 提案",
                shortcut: None,
                icon_path: "icons/bot.svg",
                run: |t, w, cx| t.show_proposals(w, cx),
            },
            RemoteCommand {
                label: "外觀主題：跟隨系統",
                detail: "依 Windows 深／淺色設定自動切換",
                shortcut: None,
                icon_path: "icons/palette.svg",
                run: |t, w, cx| t.choose_theme(ThemePref::System, w, cx),
            },
            RemoteCommand {
                label: "外觀主題：淺色模式",
                detail: "固定使用 Mokura 淺色外觀",
                shortcut: None,
                icon_path: "icons/sun.svg",
                run: |t, w, cx| t.choose_theme(ThemePref::Light, w, cx),
            },
            RemoteCommand {
                label: "外觀主題：深色模式",
                detail: "固定使用 Mokura 深色外觀",
                shortcut: None,
                icon_path: "icons/moon.svg",
                run: |t, w, cx| t.choose_theme(ThemePref::Dark, w, cx),
            },
            RemoteCommand {
                label: "改用本機資料夾",
                detail: "保留草稿並切換回本機資料夾模式",
                shortcut: None,
                icon_path: "icons/hard-drive.svg",
                run: |t, w, cx| t.leave(w, cx),
            },
            RemoteCommand {
                label: "設定",
                detail: "外觀、連線與資料、鍵盤快捷鍵與關於",
                shortcut: Some("Ctrl+,"),
                icon_path: "icons/settings.svg",
                run: |t, w, cx| t.open_settings(w, cx),
            },
            RemoteCommand {
                label: "鍵盤快捷鍵說明",
                detail: "查看所有快捷鍵一覽",
                shortcut: Some("Alt+/"),
                icon_path: "icons/square-terminal.svg",
                run: |t, _, cx| {
                    t.show_shortcuts = true;
                    cx.notify();
                },
            },
        ]);
        cmds
    }

    fn palette_groups(
        &self,
        cx: &App,
    ) -> (
        Vec<RemoteHit>,
        Vec<RemoteHit>,
        Vec<RemoteCommand>,
        bool,
        String,
    ) {
        let raw = self.query_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        let command_only = trimmed.starts_with('>');
        let q = trimmed
            .strip_prefix('>')
            .unwrap_or(trimmed)
            .trim()
            .to_lowercase();
        let hits = self
            .quick_open
            .as_ref()
            .map(|p| p.hits.as_slice())
            .unwrap_or(&[]);
        let hit_by_path: HashMap<&str, &RemoteHit> =
            hits.iter().map(|h| (h.path.as_str(), h)).collect();

        let path_notes: Vec<RemoteHit> = if command_only {
            Vec::new()
        } else {
            let limit = if q.is_empty() { 6 } else { 12 };
            self.paths
                .iter()
                .filter(|p| self.projects.contains(p))
                .filter(|p| q.is_empty() || p.to_lowercase().contains(&q))
                .take(limit)
                .map(|path| {
                    let matched = (!q.is_empty())
                        .then(|| hit_by_path.get(path.as_str()))
                        .flatten();
                    RemoteHit {
                        path: path.clone(),
                        snippet: matched.map(|h| h.snippet.clone()).unwrap_or_default(),
                        conflict_of: matched.and_then(|h| h.conflict_of.clone()),
                    }
                })
                .collect()
        };
        let displayed: HashSet<&str> = path_notes.iter().map(|h| h.path.as_str()).collect();
        let content_hits: Vec<RemoteHit> = if command_only || q.is_empty() {
            Vec::new()
        } else {
            hits.iter()
                .filter(|h| !displayed.contains(h.path.as_str()))
                .cloned()
                .collect()
        };
        let mut ranked_commands: Vec<(u8, RemoteCommand)> = self
            .remote_commands()
            .into_iter()
            .filter_map(|cmd| {
                if q.is_empty() {
                    return Some((0, cmd));
                }
                let label = cmd.label.to_lowercase();
                if label == q {
                    Some((0, cmd))
                } else if label.contains(&q) {
                    Some((1, cmd))
                } else if cmd.detail.to_lowercase().contains(&q) {
                    Some((2, cmd))
                } else {
                    None
                }
            })
            .collect();
        ranked_commands.sort_by_key(|(rank, _)| *rank);
        let commands: Vec<RemoteCommand> =
            ranked_commands.into_iter().map(|(_, cmd)| cmd).collect();
        (path_notes, content_hits, commands, command_only, q)
    }

    fn move_quick_open(&mut self, step: isize, cx: &mut Context<Self>) {
        let (path_notes, content_hits, commands, _, q) = self.palette_groups(cx);
        let scopes = crate::quick_open::scope_commands(&self.projects, &q);
        let count =
            (path_notes.len() + content_hits.len() + commands.len() + scopes.len()) as isize;
        if let Some(panel) = &mut self.quick_open
            && count > 0
        {
            panel.selected = (panel.selected as isize + step).rem_euclid(count) as usize;
            cx.notify();
        }
    }

    fn activate_quick_open(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (path_notes, content_hits, commands, _, q) = self.palette_groups(cx);
        let scopes = crate::quick_open::scope_commands(&self.projects, &q);
        let note_count = path_notes.len() + content_hits.len();
        if index < note_count {
            let path = if index < path_notes.len() {
                path_notes[index].path.clone()
            } else {
                content_hits[index - path_notes.len()].path.clone()
            };
            self.hide_quick_open(window, cx);
            self.open(path, window, cx);
        } else if let Some(cmd) = commands.get(index - note_count) {
            let run = cmd.run;
            self.hide_quick_open(window, cx);
            run(self, window, cx);
        } else if let Some((scope, _, _)) = scopes.get(index - note_count - commands.len()) {
            let scope = scope.clone();
            self.hide_quick_open(window, cx);
            self.set_project_scope(scope, window, cx);
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.ime_composing_escape) || self.is_any_input_composing(cx) {
            return;
        }
        if self.show_shortcuts {
            self.show_shortcuts = false;
            cx.notify();
        } else if self.more_menu_open {
            self.more_menu_open = false;
            cx.notify();
        } else if self.quick_open.is_some() {
            self.hide_quick_open(window, cx);
        } else if self.naming.is_some() {
            self.naming = None;
            self.editor
                .update(cx, |editor, cx| editor.focus(window, cx));
            cx.notify();
        } else if matches!(self.panel, Some(Panel::Proposals { .. })) {
            self.panel = None;
            cx.notify();
        } else if self.info_open {
            self.info_open = false;
            cx.notify();
        } else if self.settings_open {
            self.close_settings(window, cx);
        } else {
            cx.propagate();
        }
    }

    fn status_info(&self) -> (StatusKind, &'static str) {
        if self.offline {
            (StatusKind::Offline, "離線（草稿保留本機）")
        } else if matches!(self.panel, Some(Panel::Conflict { .. })) {
            (StatusKind::Conflict, "版本衝突")
        } else if self.saving {
            (StatusKind::Saving, "儲存中…")
        } else if self.note.is_none() {
            (StatusKind::Idle, "未開啟筆記")
        } else if self.dirty {
            (StatusKind::Dirty, "未儲存（草稿）")
        } else {
            (StatusKind::Saved, "已儲存")
        }
    }

    fn login_view(&mut self, pal: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let pref = theme::current_pref(cx);
        div()
            .id("remote-login")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .items_center()
            .p_6()
            .bg(pal.bg_app)
            .child(
                div()
                    .absolute()
                    .top(px(16.))
                    .right(px(16.))
                    .child(ui::theme_toggle(
                        pref,
                        pal,
                        cx.listener(|this, pref: &ThemePref, window, cx| {
                            this.choose_theme(*pref, window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .w(px(400.))
                    .max_w_full()
                    .p_6()
                    .rounded(px(14.))
                    .border_1()
                    .border_color(pal.border_strong)
                    .bg(pal.bg_elevated)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(ui::brand_logo(px(36.)))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_lg()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text_primary)
                                            .child("連線到 Mokura 伺服器"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child("墨藏區網筆記工作台・使用裝置 Token"),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_secondary)
                                    .child("伺服器網址"),
                            )
                            .child(Input::new(&self.url_input)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_secondary)
                                    .child("Web 登入密碼"),
                            )
                            .child(Input::new(&self.password_input)),
                    )
                    .when_some(self.message.clone(), |this, message| {
                        this.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .p_2()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(pal.conflict.border)
                                .bg(pal.conflict.bg)
                                .text_color(pal.conflict.fg)
                                .text_xs()
                                .child(ui::icon("icons/circle-x.svg", px(14.), pal.conflict.fg))
                                .child(div().flex_1().child(message)),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(Button::new("login").primary().label("登入並連線").on_click(
                                cx.listener(|this, _, window, cx| this.login(window, cx)),
                            ))
                            .child(
                                Button::new("local")
                                    .ghost()
                                    .small()
                                    .label("改用本機資料夾模式")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.leave(window, cx)),
                                    ),
                            ),
                    ),
            )
    }

    fn conflict_modal(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let Some(Panel::Conflict { content, hash }) = &self.panel else {
            return None;
        };
        let gone = hash.is_empty();
        let diff = if gone {
            "原路徑上已經沒有這篇筆記。".to_owned()
        } else {
            changes(content, &self.text(cx))
        };
        let choice = |id: &'static str,
                      label: &'static str,
                      choice: Choice,
                      primary: bool,
                      danger: bool,
                      cx: &mut Context<Self>| {
            let mut btn = Button::new(id).small().label(label);
            if primary {
                btn = btn.primary();
            } else if danger {
                btn = btn.danger();
            } else {
                btn = btn.ghost();
            }
            btn.on_click(cx.listener(move |this, _, window, cx| {
                this.resolve_conflict(choice, window, cx);
            }))
        };

        Some(
            div()
                .id("remote-conflict-backdrop")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(pal.backdrop)
                .occlude()
                .child(
                    div()
                        .id("remote-conflict-modal")
                        .w(px(640.))
                        .max_w_full()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(pal.conflict.border)
                        .bg(pal.bg_elevated)
                        .shadow_lg()
                        .occlude()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_4()
                                .py_3()
                                .border_b_1()
                                .border_color(pal.border_subtle)
                                .child(ui::icon("icons/triangle-alert.svg", px(18.), pal.danger))
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text_primary)
                                        .child(if gone {
                                            "這篇筆記在別處被改名或刪除"
                                        } else {
                                            "版本衝突：伺服器上的內容比較新"
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_3()
                                .p_4()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(pal.text_secondary)
                                        .child("沒有任何內容被覆蓋。請選擇保留方式（- 為伺服器目前版本，+ 為你的修改）："),
                                )
                                .child(ui::diff_block(&diff, pal)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_end()
                                .gap_2()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(pal.border_subtle)
                                .child(choice("later", "稍後再說", Choice::Later, false, false, cx))
                                .when(!gone, |row| {
                                    row.child(choice(
                                        "discard",
                                        "放棄我的修改",
                                        Choice::Discard,
                                        false,
                                        true,
                                        cx,
                                    ))
                                    .child(choice(
                                        "copy",
                                        "另存衝突副本",
                                        Choice::Copy,
                                        false,
                                        false,
                                        cx,
                                    ))
                                })
                                .child(choice(
                                    "mine",
                                    if gone {
                                        "重新建立"
                                    } else {
                                        "以我的版本為準"
                                    },
                                    Choice::Mine,
                                    true,
                                    false,
                                    cx,
                                )),
                        ),
                ),
        )
    }

    fn right_side_panel(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        match &self.panel {
            Some(Panel::Proposals { list, detail }) => {
                let width = if detail.is_empty() {
                    px(360.)
                } else {
                    px(440.)
                };
                let body = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(list.is_empty(), |this| {
                        this.child(
                            div()
                                .p_4()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(pal.border_subtle)
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("目前沒有待審核的 Agent 提案。"),
                        )
                    })
                    .children(list.iter().enumerate().map(|(index, proposal)| {
                        let text = |key: &str| proposal[key].as_str().unwrap_or("").to_owned();
                        let target = match text("proposal_for") {
                            target if target.is_empty() => format!("新筆記 {}", text("path")),
                            target => format!("修改 {target}"),
                        };
                        let stale = proposal["stale"] == true;
                        let reason = text("reason");
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_3()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(pal.border_subtle)
                            .bg(pal.bg_surface)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .child(target),
                                    )
                                    .when(stale, |row| {
                                        row.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded_full()
                                                .bg(pal.dirty.bg)
                                                .border_1()
                                                .border_color(pal.dirty.border)
                                                .text_color(pal.dirty.fg)
                                                .text_xs()
                                                .child("原筆記已改變"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(format!("來源：{}　{reason}", text("agent"))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_1()
                                    .child(
                                        Button::new(("view", index))
                                            .ghost()
                                            .xsmall()
                                            .label("查看")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.inspect_proposal(index, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(("accept", index))
                                            .primary()
                                            .xsmall()
                                            .label("接受")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.decide_proposal(index, true, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(("reject", index))
                                            .danger()
                                            .xsmall()
                                            .label("拒絕")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.decide_proposal(index, false, window, cx);
                                            })),
                                    ),
                            )
                    }))
                    .when(!detail.is_empty(), |this| {
                        this.child(
                            div()
                                .pt_2()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text_muted)
                                        .child("提案差異"),
                                )
                                .child(ui::diff_block(detail, pal)),
                        )
                    });
                Some(ui::side_panel_shell(
                    "Agent 提案審核",
                    width,
                    pal,
                    cx.listener(|this, _, _, cx| {
                        this.panel = None;
                        cx.notify();
                    }),
                    body,
                ))
            }
            _ if self.info_open => {
                let text = self.editor.read(cx).value();
                let headings: Vec<(u8, String, u32)> = markdown::outline(&text)
                    .into_iter()
                    .map(|heading| {
                        let line = text[..heading.range.start].matches('\n').count() as u32;
                        (heading.level, heading.title, line)
                    })
                    .collect();
                let has_headings = !headings.is_empty();
                let body = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(!has_headings, |this| {
                        this.child(
                            div()
                                .p_3()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(pal.border_subtle)
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("此筆記尚無標題層級"),
                        )
                    })
                    .children(headings.into_iter().enumerate().map(
                        |(index, (level, title, line))| {
                            div()
                                .id(("remote-heading", index))
                                .pl(px(8. * f32::from(level.saturating_sub(1)) + 8.))
                                .pr_2()
                                .py(px(4.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .text_sm()
                                .text_color(pal.text_primary)
                                .hover(|s| s.bg(pal.bg_hover))
                                .child(title)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.editor.update(cx, |editor, cx| {
                                        editor.set_cursor_position(
                                            Position { line, character: 0 },
                                            window,
                                            cx,
                                        );
                                    });
                                }))
                        },
                    ));
                Some(ui::side_panel_shell(
                    "筆記大綱",
                    px(260.),
                    pal,
                    cx.listener(|this, _, _, cx| {
                        this.info_open = false;
                        cx.notify();
                    }),
                    body,
                ))
            }
            _ => None,
        }
    }

    fn quick_open_overlay(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let panel = self.quick_open.as_ref()?;
        let (path_notes, content_hits, commands, command_only, q) = self.palette_groups(cx);
        let scopes = crate::quick_open::scope_commands(&self.projects, &q);
        let current = self.current_path();
        let total = path_notes.len() + content_hits.len() + commands.len() + scopes.len();

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut cursor = 0usize;
        let group_header = |title: &'static str| -> AnyElement {
            div()
                .px_3()
                .pt_2()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_muted)
                .child(title)
                .into_any_element()
        };
        let render_note =
            |id_prefix: &'static str, index: usize, hit: &RemoteHit, icon_path: &'static str| {
                let active = index == panel.selected;
                let meta = if current == Some(hit.path.as_str()) {
                    format!("{}（目前開啟）", hit.path)
                } else {
                    hit.path.clone()
                };
                let title = hit
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&hit.path)
                    .strip_suffix(".md")
                    .unwrap_or(&hit.path)
                    .to_owned();
                let snippet = if hit.conflict_of.is_some() && !hit.snippet.is_empty() {
                    format!("［衝突副本］{}", hit.snippet)
                } else if hit.conflict_of.is_some() && id_prefix == "remote-palette-content" {
                    "［衝突副本］".to_owned()
                } else {
                    hit.snippet.clone()
                };
                div()
                    .id((id_prefix, index))
                    .flex()
                    .items_start()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |r| r.bg(pal.bg_active))
                    .when(!active, |r| r.hover(|h| h.bg(pal.bg_hover)))
                    .child(div().pt(px(2.)).child(ui::icon(
                        icon_path,
                        px(15.),
                        if active { pal.accent } else { pal.text_muted },
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(title),
                            )
                            .child(div().text_xs().text_color(pal.text_muted).child(meta))
                            .when(!snippet.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(pal.text_secondary)
                                        .child(snippet),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_quick_open(index, window, cx)
                    }))
                    .into_any_element()
            };

        if !path_notes.is_empty() {
            rows.push(group_header(if q.is_empty() {
                "筆記"
            } else {
                "檔名／路徑符合"
            }));
            for hit in &path_notes {
                rows.push(render_note(
                    "remote-palette-note",
                    cursor,
                    hit,
                    "icons/file-text.svg",
                ));
                cursor += 1;
            }
        }

        if !command_only && !q.is_empty() {
            let show_content_group =
                !content_hits.is_empty() || panel.searching || panel.search_error.is_some();
            if show_content_group {
                rows.push(group_header("內文命中"));
            }
            for hit in &content_hits {
                rows.push(render_note(
                    "remote-palette-content",
                    cursor,
                    hit,
                    "icons/search.svg",
                ));
                cursor += 1;
            }
            if panel.searching && content_hits.is_empty() {
                rows.push(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child("搜尋內文中…")
                        .into_any_element(),
                );
            } else if let Some(err) = &panel.search_error {
                rows.push(
                    div()
                        .mx_2()
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .bg(pal.conflict.bg)
                        .text_color(pal.conflict.fg)
                        .text_xs()
                        .child(err.clone())
                        .into_any_element(),
                );
            }
        }

        if !commands.is_empty() {
            rows.push(group_header("指令"));
            for cmd in &commands {
                let index = cursor;
                cursor += 1;
                let active = index == panel.selected;
                rows.push(
                    div()
                        .id(("remote-palette-cmd", index))
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |r| r.bg(pal.bg_active))
                        .when(!active, |r| r.hover(|h| h.bg(pal.bg_hover)))
                        .child(ui::icon(
                            cmd.icon_path,
                            px(15.),
                            if active { pal.accent } else { pal.text_muted },
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text_primary)
                                        .child(cmd.label),
                                )
                                .child(
                                    div().text_xs().text_color(pal.text_muted).child(cmd.detail),
                                ),
                        )
                        .when_some(cmd.shortcut, |r, sc| r.child(ui::kbd_chip(sc, pal)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.activate_quick_open(index, window, cx)
                        }))
                        .into_any_element(),
                );
            }
        }

        if !scopes.is_empty() {
            rows.push(group_header("切換專案"));
            for (scope, label, detail) in &scopes {
                let index = cursor;
                cursor += 1;
                rows.push(crate::quick_open::scope_row(
                    index,
                    index == panel.selected,
                    *scope == self.projects.scope,
                    label,
                    detail,
                    pal,
                    cx.listener(move |this, _, window, cx| {
                        this.activate_quick_open(index, window, cx)
                    }),
                ));
            }
        }

        if rows.is_empty() && total == 0 {
            rows.push(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(pal.text_muted)
                    .child("沒有符合的筆記或指令")
                    .into_any_element(),
            );
        }

        Some(
            div()
                .id("remote-quick-open-backdrop")
                .key_context("RemoteQuickOpen")
                .absolute()
                .inset_0()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(64.))
                .px_4()
                .bg(pal.backdrop)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.hide_quick_open(window, cx)),
                )
                .child(
                    div()
                        .id("remote-quick-open-dialog")
                        .w(px(580.))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .rounded(px(12.))
                        .border_1()
                        .border_color(pal.border_strong)
                        .bg(pal.bg_elevated)
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(pal.border_subtle)
                                .child(ui::icon("icons/search.svg", px(16.), pal.text_muted))
                                .child(div().flex_1().child(Input::new(&self.query_input).small()))
                                .when(!command_only, |row| {
                                    row.child(
                                        Button::new("remote-switch-commands")
                                            .ghost()
                                            .xsmall()
                                            .label("> 指令")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.query_input.update(cx, |input, cx| {
                                                    input.set_value(">", window, cx);
                                                    input.focus(window, cx);
                                                });
                                                this.run_quick_search(cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("remote-close-palette")
                                        .ghost()
                                        .xsmall()
                                        .icon(ui::icon("icons/close.svg", px(14.), pal.text_muted))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.hide_quick_open(window, cx)
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .id("remote-quick-open-list")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .p_2()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .children(rows),
                        )
                        .child(
                            div()
                                .px_3()
                                .py(px(6.))
                                .border_t_1()
                                .border_color(pal.border_subtle)
                                .bg(pal.bg_subtle)
                                .rounded_b(px(12.))
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("↑↓ 選擇　Enter 開啟／執行　輸入 > 只顯示指令　Esc 關閉"),
                        ),
                ),
        )
    }

    fn toolbar(
        &self,
        tier: ResponsiveTier,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let wide = tier == ResponsiveTier::Wide;
        let narrow = tier == ResponsiveTier::Narrow;
        let has_note = self.note.is_some();
        let has_conflict = matches!(self.panel, Some(Panel::Conflict { .. }));
        let pref = theme::current_pref(cx);

        div()
            .id("remote-toolbar")
            .flex()
            .items_center()
            .gap(if narrow { px(4.) } else { px(6.) })
            .min_h(px(46.))
            .px(if narrow { px(8.) } else { px(12.) })
            .py(px(6.))
            .bg(pal.bg_sidebar)
            .border_b_1()
            .border_color(pal.border_subtle)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pr(if narrow { px(4.) } else { px(8.) })
                    .border_r_1()
                    .border_color(pal.border_subtle)
                    .child(ui::toolbar_button(
                        "toggle-sidebar",
                        None,
                        if self.sidebar_open {
                            "icons/panel-left-close.svg"
                        } else {
                            "icons/panel-left-open.svg"
                        },
                        if self.sidebar_open {
                            ui::ToolbarTone::Active
                        } else {
                            ui::ToolbarTone::Normal
                        },
                        "收合／展開側邊欄（Alt+B）",
                        pal,
                        cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)),
                    ))
                    .child(
                        Button::new("go-home")
                            .ghost()
                            .small()
                            .tooltip("回首頁")
                            .on_click(cx.listener(|this, _, window, cx| this.go_home(window, cx)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1p5()
                                    .child(ui::brand_logo(px(18.)))
                                    .when(wide, |row| row.child("Mokura")),
                            ),
                    )
                    .when(wide, |group| {
                        group.child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent)
                                .child("連線"),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when(!narrow, |group| {
                        group.child(
                            Button::new("quick-open")
                                .ghost()
                                .small()
                                .icon(ui::icon("icons/search.svg", px(14.), pal.text_secondary))
                                .when(wide, |b| b.label("快速開啟"))
                                .tooltip("快速開啟或執行指令（Ctrl+K）")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_quick_open(window, cx)
                                })),
                        )
                    })
                    .child(ui::toolbar_button(
                        "new",
                        (!narrow).then_some("新增"),
                        "icons/plus.svg",
                        ui::ToolbarTone::Normal,
                        "新增筆記（Alt+N）",
                        pal,
                        cx.listener(|this, _, window, cx| this.ask_name(Naming::New, window, cx)),
                    ))
                    .child(ui::save_button(
                        self.dirty,
                        has_conflict,
                        has_note && !self.saving,
                        narrow,
                        pal,
                        cx.listener(|this, _, window, cx| this.save(window, cx)),
                    )),
            )
            .child(div().mx_2().w(px(1.)).h(px(20.)).bg(pal.border_subtle))
            .child(ui::view_mode_segmented(
                self.view,
                narrow,
                pal,
                cx.listener(|this, mode: &ViewMode, window, cx| this.set_view(*mode, window, cx)),
            ))
            .child(div().flex_1().min_w_0())
            .when(wide, |bar| {
                bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .pl_2()
                        .border_l_1()
                        .border_color(pal.border_subtle)
                        .when(has_note, |group| {
                            group
                                .child(ui::toolbar_button(
                                    "move",
                                    Some("改名"),
                                    "icons/replace.svg",
                                    ui::ToolbarTone::Normal,
                                    "改名或移動（F2）",
                                    pal,
                                    cx.listener(|this, _, window, cx| {
                                        if let Some(path) = this.current_path().map(str::to_owned) {
                                            this.ask_name(Naming::Move(path), window, cx);
                                        }
                                    }),
                                ))
                                .child(ui::toolbar_button(
                                    "delete",
                                    Some("刪除"),
                                    "icons/delete.svg",
                                    ui::ToolbarTone::Danger,
                                    "刪除目前筆記",
                                    pal,
                                    cx.listener(|this, _, window, cx| this.delete(window, cx)),
                                ))
                        })
                        .child(ui::toolbar_button(
                            "info",
                            Some("大綱"),
                            "icons/menu.svg",
                            if self.info_open && self.panel.is_none() {
                                ui::ToolbarTone::Active
                            } else {
                                ui::ToolbarTone::Normal
                            },
                            "筆記大綱",
                            pal,
                            cx.listener(|this, _, _, cx| this.toggle_info(cx)),
                        ))
                        .child(ui::toolbar_button(
                            "proposals",
                            Some("提案"),
                            "icons/bot.svg",
                            if matches!(self.panel, Some(Panel::Proposals { .. })) {
                                ui::ToolbarTone::Active
                            } else {
                                ui::ToolbarTone::Normal
                            },
                            "Agent 提案審核",
                            pal,
                            cx.listener(|this, _, window, cx| this.show_proposals(window, cx)),
                        )),
                )
                .child(
                    div()
                        .pl_2()
                        .border_l_1()
                        .border_color(pal.border_subtle)
                        .child(ui::theme_toggle(
                            pref,
                            pal,
                            cx.listener(|this, pref: &ThemePref, window, cx| {
                                this.choose_theme(*pref, window, cx);
                            }),
                        )),
                )
                .child(ui::toolbar_button(
                    "local",
                    Some("本機"),
                    "icons/hard-drive.svg",
                    ui::ToolbarTone::Normal,
                    "改用本機資料夾模式",
                    pal,
                    cx.listener(|this, _, window, cx| this.leave(window, cx)),
                ))
                .child(ui::toolbar_button(
                    "settings",
                    None,
                    "icons/settings.svg",
                    if self.settings_open {
                        ui::ToolbarTone::Active
                    } else {
                        ui::ToolbarTone::Normal
                    },
                    "設定（Ctrl+,）",
                    pal,
                    cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)),
                ))
            })
            .child(ui::toolbar_button(
                "more-menu-toggle",
                None,
                "icons/ellipsis.svg",
                if self.more_menu_open {
                    ui::ToolbarTone::Active
                } else {
                    ui::ToolbarTone::Normal
                },
                "更多工具與設定",
                pal,
                cx.listener(|this, _, _, cx| {
                    this.more_menu_open = !this.more_menu_open;
                    cx.notify();
                }),
            ))
    }

    fn more_menu_overlay(&self, pal: &Palette, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.more_menu_open {
            return None;
        }
        let pref = theme::current_pref(cx);
        let has_note = self.note.is_some();
        let item = |id: &'static str,
                    label: &'static str,
                    icon_path: &'static str,
                    shortcut: Option<&'static str>,
                    active: bool,
                    danger: bool,
                    run: fn(&mut Self, &mut Window, &mut Context<Self>),
                    cx: &mut Context<Self>| {
            let fg = if danger {
                pal.danger
            } else if active {
                pal.accent
            } else {
                pal.text_secondary
            };
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(active, |r| r.bg(pal.bg_active))
                .when(!active, |r| {
                    r.hover(move |h| {
                        h.bg(if danger {
                            pal.danger_soft
                        } else {
                            pal.bg_hover
                        })
                    })
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(ui::icon(icon_path, px(14.), fg))
                        .child(
                            div()
                                .text_sm()
                                .text_color(if danger { pal.danger } else { pal.text_primary })
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .child(label),
                        ),
                )
                .when_some(shortcut, |r, sc| r.child(ui::kbd_chip(sc, pal)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.more_menu_open = false;
                    run(this, window, cx);
                }))
        };

        Some(
            div()
                .id("remote-more-backdrop")
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.more_menu_open = false;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("more-menu")
                        .absolute()
                        .top(px(48.))
                        .right(px(12.))
                        .w(px(264.))
                        .p_2()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(pal.border_strong)
                        .bg(pal.bg_elevated)
                        .shadow_lg()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(item(
                            "menu-quick-open",
                            "快速開啟／指令",
                            "icons/search.svg",
                            Some("Ctrl+K"),
                            false,
                            false,
                            Self::show_quick_open,
                            cx,
                        ))
                        .when(has_note, |menu| {
                            menu.child(item(
                                "menu-move",
                                "改名／移動筆記",
                                "icons/replace.svg",
                                Some("F2"),
                                false,
                                false,
                                |t, w, cx| {
                                    if let Some(path) = t.current_path().map(str::to_owned) {
                                        t.ask_name(Naming::Move(path), w, cx);
                                    }
                                },
                                cx,
                            ))
                            .child(item(
                                "menu-reload",
                                "重新載入筆記",
                                "icons/rotate-cw.svg",
                                Some("Ctrl+R"),
                                false,
                                false,
                                Self::reload,
                                cx,
                            ))
                            .child(item(
                                "menu-delete",
                                "刪除筆記",
                                "icons/delete.svg",
                                None,
                                false,
                                true,
                                Self::delete,
                                cx,
                            ))
                        })
                        .child(div().my_1().h(px(1.)).bg(pal.border_subtle))
                        .child(item(
                            "menu-info",
                            "筆記大綱",
                            "icons/menu.svg",
                            None,
                            self.info_open && self.panel.is_none(),
                            false,
                            |t, _, cx| t.toggle_info(cx),
                            cx,
                        ))
                        .child(item(
                            "menu-proposals",
                            "Agent 提案審核",
                            "icons/bot.svg",
                            None,
                            matches!(self.panel, Some(Panel::Proposals { .. })),
                            false,
                            Self::show_proposals,
                            cx,
                        ))
                        .child(div().my_1().h(px(1.)).bg(pal.border_subtle))
                        .child(item(
                            "menu-theme-toggle",
                            match pref {
                                ThemePref::System => "主題：跟隨系統",
                                ThemePref::Light => "主題：淺色",
                                ThemePref::Dark => "主題：深色",
                            },
                            ui::theme_icon(pref),
                            None,
                            false,
                            false,
                            |t, w, cx| {
                                let next = theme::next_pref_now(theme::current_pref(cx), cx);
                                t.choose_theme(next, w, cx);
                            },
                            cx,
                        ))
                        .child(div().my_1().h(px(1.)).bg(pal.border_subtle))
                        .child(item(
                            "menu-settings",
                            "設定",
                            "icons/settings.svg",
                            Some("Ctrl+,"),
                            self.settings_open,
                            false,
                            Self::toggle_settings,
                            cx,
                        ))
                        .child(item(
                            "menu-shortcuts",
                            "鍵盤快捷鍵說明",
                            "icons/square-terminal.svg",
                            Some("Alt+/"),
                            false,
                            false,
                            |t, _, cx| {
                                t.show_shortcuts = true;
                                cx.notify();
                            },
                            cx,
                        ))
                        .child(item(
                            "menu-local",
                            "改用本機資料夾模式",
                            "icons/hard-drive.svg",
                            None,
                            false,
                            false,
                            Self::leave,
                            cx,
                        )),
                ),
        )
    }

    fn sidebar(&self, pal: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let scope_empty = !self.paths.iter().any(|p| self.projects.contains(p));
        let files = tree(&self.tree, |index, entry, selected, _, cx| {
            render_tree_item(index, entry, selected, cx)
        });

        div()
            .id("remote-sidebar")
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.bg_sidebar)
            .border_r_1()
            .border_color(pal.border_subtle)
            .child(
                div()
                    .p_2()
                    .border_b_1()
                    .border_color(pal.border_subtle)
                    .child(ui::search_trigger(
                        "remote-search-trigger",
                        pal,
                        cx.listener(|this, _, window, cx| this.show_quick_open(window, cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(pal.border_subtle)
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_muted)
                            .child("筆記庫"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("remote-toggle-folders")
                                    .ghost()
                                    .xsmall()
                                    .icon(ui::icon(
                                        "icons/chevrons-up-down.svg",
                                        px(13.),
                                        pal.text_muted,
                                    ))
                                    .tooltip("全部展開／收合資料夾")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_all_folders(cx);
                                    })),
                            )
                            .child(
                                Button::new("remote-sidebar-new")
                                    .ghost()
                                    .xsmall()
                                    .icon(ui::icon("icons/plus.svg", px(13.), pal.text_muted))
                                    .tooltip("新增筆記（Alt+N）")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ask_name(Naming::New, window, cx)
                                    })),
                            ),
                    ),
            )
            .when_some(self.naming.clone(), |column, naming| {
                let label = match naming {
                    Naming::New => "新筆記路徑（Enter 確認）",
                    Naming::Move(_) => "改名或移動到（Enter 確認）",
                };
                column.child(
                    div()
                        .m_2()
                        .p_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(pal.border_strong)
                        .bg(pal.bg_surface)
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_secondary)
                                .child(label),
                        )
                        .child(Input::new(&self.name_input).small())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_1()
                                .child(
                                    Button::new("cancel-remote-name")
                                        .ghost()
                                        .xsmall()
                                        .label("取消（Esc）")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.naming = None;
                                            this.editor.update(cx, |e, cx| e.focus(window, cx));
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("confirm-remote-name")
                                        .primary()
                                        .xsmall()
                                        .label("確定")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_name(window, cx);
                                        })),
                                ),
                        ),
                )
            })
            .when(self.paths.is_empty(), |column| {
                column.child(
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
                                .child("筆記庫目前是空的"),
                        )
                        .child(
                            Button::new("remote-empty-create")
                                .primary()
                                .small()
                                .label("建立第一篇筆記")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ask_name(Naming::New, window, cx)
                                })),
                        ),
                )
            })
            .children(self.project_selector(cx))
            .when(!self.paths.is_empty() && scope_empty, |column| {
                column.child(crate::projects::empty_scope(
                    pal,
                    cx.listener(|this, _, window, cx| {
                        this.set_project_scope(crate::projects::Scope::All, window, cx)
                    }),
                ))
            })
            .when(!self.paths.is_empty() && !scope_empty, |column| {
                column.child(div().flex_1().min_h_0().p_1().child(files))
            })
    }

    fn preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let source = links::preview_markdown(&self.editor.read(cx).value());
        let note = self.current_path().unwrap_or_default().to_owned();
        let images = self.images.clone();
        let workspace = cx.entity().downgrade();
        div().size_full().p_4().child(
            TextView::markdown("remote-preview", source)
                .selectable(true)
                .scrollable(true)
                .markdown_extensions(
                    MarkdownExtensions::default()
                        .frontmatter()
                        .plugin(FrontmatterPlugin),
                )
                .image_source(move |url| {
                    resolve(&note, url)
                        .and_then(|target| images.get(&target).cloned())
                        .map(ImageSource::from)
                        .unwrap_or_else(|| ImageSource::from(SharedString::from(NO_IMAGE)))
                })
                .on_link_click(move |url, event, window, cx| {
                    if matches!(event, ClickEvent::Mouse(c) if c.up.button == MouseButton::Right) {
                        return;
                    }
                    let _ = workspace.update(cx, |this, cx| this.follow_link(url, window, cx));
                }),
        )
    }
}

/// 衝突時使用者的選擇
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Choice {
    Later,
    Discard,
    Copy,
    Mine,
}

impl Render for RemoteWorkspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let tier = ResponsiveTier::from_width(window.viewport_size().width);

        let base = div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .capture_action(
                cx.listener(|this, _: &gpui_kit::component::input::Enter, _, cx| {
                    this.ime_composing_enter = this.is_any_input_composing(cx);
                }),
            )
            .capture_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| {
                    this.ime_composing_escape = this.is_any_input_composing(cx);
                    this.ime_composing_enter = false;
                }),
            )
            .size_full()
            .bg(pal.bg_app)
            .text_color(pal.text_primary);
        if self.client.is_none() {
            return base.child(self.login_view(&pal, cx));
        }

        let paste = cx.entity().downgrade();
        let editor = Editor::new(&self.editor)
            .size_full()
            .bordered(false)
            .on_paste(move |item, window, cx| {
                paste
                    .update(cx, |this, cx| this.paste_images(item, window, cx))
                    .unwrap_or(false)
            });
        let editor = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.bg_surface)
            .child(ui::format_bar(
                &pal,
                cx.listener(|this, kind: &FormatKind, window, cx| {
                    ui::apply_format(&this.editor, *kind, window, cx);
                }),
            ))
            .child(crate::assist::wrap(&self.assist, editor));

        let (status_kind, status_label) = self.status_info();
        let others = (!self.others.is_empty())
            .then(|| SharedString::from(format!("也在別處開啟：{}", self.others.join("、"))));
        let others_alert = self
            .message
            .as_deref()
            .is_some_and(|m| m.contains("別處有新版本"));
        let workspace_pane = if self.settings_open {
            self.settings_view(tier, &pal, cx).into_any_element()
        } else if self.note.is_none() {
            self.render_home_view(window, &pal, cx).into_any_element()
        } else {
            let preview = (self.view != ViewMode::Edit)
                .then(|| div().size_full().bg(pal.bg_surface).child(self.preview(cx)));
            let workspace_content = match (self.view, preview) {
                (ViewMode::Both, Some(preview)) => h_resizable("remote-split")
                    .child(
                        resizable_panel().child(div().size_full().bg(pal.bg_surface).child(editor)),
                    )
                    .child(resizable_panel().child(preview))
                    .into_any_element(),
                (ViewMode::Preview, Some(preview)) => preview.into_any_element(),
                _ => div()
                    .size_full()
                    .bg(pal.bg_surface)
                    .child(editor)
                    .into_any_element(),
            };
            div()
                .flex()
                .flex_col()
                .size_full()
                .bg(pal.bg_surface)
                .child(ui::context_bar(
                    SharedString::from(self.current_path().unwrap_or("沒有開啟筆記")),
                    others,
                    others_alert,
                    ui::status_pill("remote-status-pill", status_kind, status_label, &pal),
                    &pal,
                ))
                .child(div().flex_1().min_h_0().child(workspace_content))
                .into_any_element()
        };

        let main = if self.sidebar_open {
            h_resizable("remote-main")
                .child(
                    resizable_panel()
                        .size(px(250.))
                        .size_range(px(170.)..px(480.))
                        .child(self.sidebar(&pal, cx)),
                )
                .child(resizable_panel().child(workspace_pane))
                .into_any_element()
        } else {
            workspace_pane.into_any_element()
        };

        let position = self.editor.read(cx).cursor_position();
        let characters = self.editor.read(cx).text().chars().count();
        let server_url = self
            .client
            .as_ref()
            .map(|c| c.url().to_owned())
            .unwrap_or_default();
        let status = div()
            .id("remote-status-bar")
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(28.))
            .px_3()
            .py(px(3.))
            .text_xs()
            .bg(pal.bg_sidebar)
            .border_t_1()
            .border_color(pal.border_subtle)
            .text_color(pal.text_muted)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(format!(
                        "{server_url}　{}",
                        self.current_path().unwrap_or("沒有開啟筆記")
                    )),
            )
            .when(tier == ResponsiveTier::Wide, |bar| {
                bar.child("草稿僅存本機・Ctrl+S 寫入伺服器・Ctrl+K 指令面板")
            })
            .when(self.note.is_some(), |bar| {
                bar.child(format!(
                    "第 {} 行，第 {} 欄",
                    position.line + 1,
                    position.character + 1
                ))
                .child(format!("{characters} 字元"))
            })
            .child(status_label);

        base.relative()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &ui::FormatBold, window, cx| {
                ui::apply_format(&this.editor, FormatKind::Bold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ui::FormatItalic, window, cx| {
                ui::apply_format(&this.editor, FormatKind::Italic, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteSave, window, cx| this.save(window, cx)))
            .on_action(cx.listener(|this, _: &RemoteReload, window, cx| this.reload(window, cx)))
            .on_action(cx.listener(|this, _: &RemoteNew, window, cx| {
                this.ask_name(Naming::New, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteRename, window, cx| {
                if let Some(path) = this.current_path().map(str::to_owned) {
                    this.ask_name(Naming::Move(path), window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &RemoteCommandPalette, window, cx| {
                this.show_quick_open(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteToggleSidebar, _, cx| {
                this.toggle_sidebar(cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteViewEdit, window, cx| {
                this.set_view(ViewMode::Edit, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteViewBoth, window, cx| {
                this.set_view(ViewMode::Both, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteViewPreview, window, cx| {
                this.set_view(ViewMode::Preview, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteCycleView, window, cx| {
                this.cycle_view(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteShowShortcuts, _, cx| {
                this.show_shortcuts = true;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &RemoteOpenSettings, window, cx| {
                this.handle_settings_shortcut(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteCancel, window, cx| {
                this.cancel(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteSelectNext, _, cx| {
                this.move_quick_open(1, cx);
            }))
            .on_action(cx.listener(|this, _: &RemoteSelectPrevious, _, cx| {
                this.move_quick_open(-1, cx);
            }))
            .child(self.toolbar(tier, &pal, cx))
            .when_some(self.message.clone(), |this, message| {
                this.child(ui::notice_banner(
                    message,
                    &pal,
                    cx.listener(|this, _, _, cx| {
                        this.message = None;
                        cx.notify();
                    }),
                ))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(div().flex_1().min_w_0().h_full().child(main))
                    .children(self.right_side_panel(&pal, cx)),
            )
            .child(status)
            .children(self.more_menu_overlay(&pal, cx))
            .children(self.quick_open_overlay(&pal, cx))
            .children(self.conflict_modal(&pal, cx))
            .when(self.show_shortcuts, |this| {
                this.child(ui::shortcuts_modal(
                    true,
                    &pal,
                    cx.listener(|this, _, _, cx| {
                        this.show_shortcuts = false;
                        cx.notify();
                    }),
                ))
            })
    }
}

fn parse_database_config(value: &serde_json::Value) -> Vec<(&'static str, String)> {
    let Some(obj) = value.as_object() else {
        return Vec::new();
    };
    let backend = obj.get("backend").and_then(|v| v.as_str()).unwrap_or("");
    let password_source = obj
        .get("password_source")
        .and_then(|v| v.as_str())
        .unwrap_or("未設定")
        .to_owned();
    if backend == "sqlite" {
        let data_dir = obj
            .get("data_dir")
            .and_then(|v| v.as_str())
            .unwrap_or("(未設定)")
            .to_owned();
        return vec![("資料目錄", data_dir), ("密碼", password_source)];
    }
    if backend == "postgres" {
        let host = obj.get("host").and_then(|v| v.as_str());
        let port = obj.get("port").and_then(|v| v.as_u64());
        let host_display = match (host, port) {
            (Some(h), Some(p)) if !h.is_empty() => format!("{h}:{p}"),
            (Some(h), _) if !h.is_empty() => h.to_owned(),
            _ => "(未設定)".to_owned(),
        };
        let mut rows = vec![
            ("資料庫主機", host_display),
            (
                "資料庫名稱",
                obj.get("database")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(未設定)")
                    .to_owned(),
            ),
            (
                "資料庫帳號",
                obj.get("user")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(未設定)")
                    .to_owned(),
            ),
            (
                "TLS 模式",
                obj.get("tls")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(未設定)")
                    .to_owned(),
            ),
        ];
        if let Some(ca) = obj
            .get("ca_file")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            rows.push(("CA 憑證", ca.to_owned()));
        }
        if let Some(prefix) = obj
            .get("schema_prefix")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            rows.push(("Schema 前綴", prefix.to_owned()));
        }
        rows.push(("密碼來源", password_source));
        return rows;
    }
    Vec::new()
}

#[cfg(test)]
mod tests;
