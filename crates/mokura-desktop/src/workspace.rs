//! 主視窗：檔案樹、Markdown 原始碼與即時預覽（E1、E2、E4）。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, InputEvent, InputState};
use gpui_kit::component::tree::{TreeEvent, TreeState};
use gpui_kit::component::{Sizable as _, h_resizable, resizable_panel};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use mokura_core::format::FormatKind;

use mokura_core::draft::{Draft, Drafts};
use mokura_core::vault::{Entry, Vault};
use mokura_core::versions::{Kind, Versions};
use mokura_core::{Document, SaveError};

use crate::config::{Config, ThemePref};
use crate::home::{self, HomeActions, HomeItem, HomePreview};
use crate::panels::{History, Info, SharedIndex};
use crate::quick_open::QuickOpen;
use crate::shell::SwitchMode;
use crate::sidebar::NameAction;
use crate::theme::{self, Palette, palette};
use crate::ui::{self, ResponsiveTier, StatusKind, ViewMode};

actions!(
    mokura,
    [
        Open,
        OpenFolder,
        New,
        Save,
        SaveAs,
        Reload,
        CycleView,
        ViewEdit,
        ViewBoth,
        ViewPreview,
        ToggleSidebar,
        ShowShortcuts,
        OpenSettings,
        CommandPalette,
        Rename,
        Cancel,
        QuickSearch,
        Connect,
        SelectNext,
        SelectPrevious
    ]
);

const CONTEXT: &str = "Workspace";
/// 停止輸入多久後寫入草稿（E5：自動存檔不動筆記）
const AUTOSAVE_DELAY: Duration = Duration::from_millis(1500);
/// 檢查檔案是否被其他程式修改的間隔
const DISK_POLL: Duration = Duration::from_secs(2);
/// 檔案連續幾次檢查都不在，才當成被刪除（E11）
const MISSING_POLLS: u8 = 3;
/// 存檔遇到暫時性錯誤時的重試間隔（秒）
const SAVE_RETRIES: [u64; 3] = [1, 2, 4];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Conflict {
    /// 磁碟在編輯期間被改掉或刪掉；內容恢復一致時自動解除
    External,
    /// 草稿的起點比磁碟上的版本舊
    StaleDraft,
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", ui::FormatBold, Some(CONTEXT)),
        KeyBinding::new("ctrl-i", ui::FormatItalic, Some(CONTEXT)),
        KeyBinding::new("ctrl-o", Open, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-o", OpenFolder, Some(CONTEXT)),
        KeyBinding::new("ctrl-n", New, Some(CONTEXT)),
        KeyBinding::new("alt-n", New, Some(CONTEXT)),
        KeyBinding::new("ctrl-s", Save, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-s", SaveAs, Some(CONTEXT)),
        KeyBinding::new("ctrl-r", Reload, Some(CONTEXT)),
        KeyBinding::new("ctrl-e", CycleView, Some(CONTEXT)),
        KeyBinding::new("alt-1", ViewEdit, Some(CONTEXT)),
        KeyBinding::new("alt-2", ViewBoth, Some(CONTEXT)),
        KeyBinding::new("alt-3", ViewPreview, Some(CONTEXT)),
        KeyBinding::new("alt-b", ToggleSidebar, Some(CONTEXT)),
        KeyBinding::new("alt-/", ShowShortcuts, Some(CONTEXT)),
        KeyBinding::new("ctrl-,", OpenSettings, Some(CONTEXT)),
        KeyBinding::new("ctrl-k", CommandPalette, Some(CONTEXT)),
        KeyBinding::new("f2", Rename, Some(CONTEXT)),
        KeyBinding::new("escape", Cancel, Some(CONTEXT)),
        KeyBinding::new("ctrl-p", QuickSearch, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-f", QuickSearch, Some(CONTEXT)),
        // 搜尋框是單行輸入，方向鍵交給結果清單
        KeyBinding::new("down", SelectNext, Some("QuickOpen > Input")),
        KeyBinding::new("up", SelectPrevious, Some("QuickOpen > Input")),
    ]);
}

pub struct Workspace {
    pub(crate) editor: Entity<EditorState>,
    pub(crate) document: Option<Document>,
    pub(crate) vault: Option<Vault>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) expanded: HashSet<PathBuf>,
    pub(crate) tree: Entity<TreeState>,
    pub(crate) naming: Option<NameAction>,
    pub(crate) name_input: Entity<InputState>,
    pub(crate) quick_open: Option<QuickOpen>,
    pub(crate) query_input: Entity<InputState>,
    pub(crate) message: Option<SharedString>,
    pub(crate) versions: Option<Versions>,
    pub(crate) index: SharedIndex,
    pub(crate) info: Option<Info>,
    pub(crate) history: Option<History>,
    pub(crate) sidebar_open: bool,
    pub(crate) show_shortcuts: bool,
    pub(crate) settings_open: bool,
    pub(crate) home_open: bool,
    pub(crate) home_folder: String,
    pub(crate) home_items: Vec<HomeItem>,
    pub(crate) home_previews: HashMap<String, HomePreview>,
    home_task: Option<Task<()>>,
    /// 目前的專案或群組（W14）；只影響檔案樹、首頁與搜尋
    pub(crate) projects: crate::projects::ProjectScope,
    pub(crate) projects_task: Option<Task<()>>,
    pub(crate) projects_loaded: Option<std::time::Instant>,
    pub(crate) more_menu_open: bool,
    focus_handle: FocusHandle,
    ime_composing_enter: bool,
    ime_composing_escape: bool,
    /// `/` 選單、`[[` 自動完成、表格輔助（E26–E28）
    pub(crate) assist: Entity<crate::assist::EditAssist>,
    pub(crate) config_path: Option<PathBuf>,
    pub(crate) view: ViewMode,
    dirty: bool,
    /// 磁碟上的檔案與編輯中的內容分歧，不能直接儲存
    conflict: Option<Conflict>,
    drafts: Option<Drafts>,
    /// 檔案連續不存在的次數
    missing: u8,
    autosave: Option<Task<()>>,
    retry: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    _disk_watch: Task<()>,
}

impl EventEmitter<SwitchMode> for Workspace {}

impl Workspace {
    /// `argument` 是命令列給的檔案或資料夾；`config_path` 為 `None` 時不讀寫設定；
    /// `drafts` 是草稿資料夾，沒有時未儲存的內容不能離開編輯區。
    pub fn new(
        argument: Option<PathBuf>,
        config_path: Option<PathBuf>,
        drafts: Option<PathBuf>,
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
                .map(|item| PathBuf::from(item.id.to_string()))
            else {
                return;
            };
            if path.is_file() && this.document_path().as_ref() != Some(&path) {
                if this.ready_to_switch(window, cx) {
                    this.load(&path, window, cx);
                } else {
                    this.rebuild_tree(cx);
                }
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
                InputEvent::Change => this.run_search(cx),
                InputEvent::PressEnter { .. } => {
                    if std::mem::take(&mut this.ime_composing_enter)
                        || this.is_any_input_composing(cx)
                    {
                        return;
                    }
                    let selected = this.quick_open.as_ref().map_or(0, |p| p.selected);
                    this.open_hit(selected, window, cx);
                }
                _ => {}
            },
        );

        let disk_watch = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(DISK_POLL).await;
                let Ok(vault) = this.update_in(cx, |this, window, cx| {
                    this.check_disk(window, cx);
                    this.vault.clone()
                }) else {
                    break;
                };
                let Some(vault) = vault else {
                    continue;
                };
                let root = vault.root().to_path_buf();
                let entries = cx
                    .background_executor()
                    .spawn(async move { vault.scan() })
                    .await;
                if let Ok(entries) = entries {
                    let _ = this.update(cx, |this, cx| {
                        // 掃描期間可能已換了資料夾
                        if this.vault.as_ref().is_some_and(|v| v.root() == root) {
                            this.apply_entries(entries, cx);
                            // 設定檔與 front matter `kb` 改了也要更新專案
                            this.refresh_projects_if_stale(cx);
                        }
                    });
                }
            }
        });

        // 關閉視窗前先寫草稿，再問使用者
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.confirm_close(window, cx))
                .unwrap_or(true)
        });

        let assist =
            crate::assist::local(&editor, cx.weak_entity(), config_path.clone(), window, cx);
        let mut this = Self {
            editor,
            document: None,
            vault: None,
            entries: Vec::new(),
            expanded: HashSet::new(),
            tree,
            naming: None,
            name_input,
            quick_open: None,
            query_input,
            message: None,
            // 版本紀錄和草稿放在同一個本機資料夾
            versions: drafts
                .as_ref()
                .and_then(|dir| dir.parent())
                .map(|dir| Versions::new(dir.join("versions"))),
            index: SharedIndex::default(),
            info: None,
            history: None,
            sidebar_open: true,
            show_shortcuts: false,
            settings_open: false,
            home_open: false,
            home_folder: String::new(),
            home_items: Vec::new(),
            home_previews: HashMap::new(),
            home_task: None,
            projects: crate::projects::ProjectScope::new(crate::projects::Scope::parse(
                config_path
                    .as_deref()
                    .map(Config::load)
                    .and_then(|config| config.local_scope)
                    .as_deref(),
            )),
            projects_task: None,
            projects_loaded: None,
            more_menu_open: false,
            focus_handle: cx.focus_handle(),
            ime_composing_enter: false,
            ime_composing_escape: false,
            assist,
            config_path,
            view: ViewMode::Both,
            dirty: false,
            conflict: None,
            drafts: drafts.map(Drafts::new),
            missing: 0,
            autosave: None,
            retry: None,
            _subscriptions: vec![changed, selected, toggled, named, queried],
            _disk_watch: disk_watch,
        };
        crate::focus::restore(&mut this, cx);
        this.restore(argument, window, cx);
        if this.home_open {
            this.focus_handle.focus(window, cx);
        } else {
            this.focus_editor(window, cx);
        }
        this
    }

    /// 依命令列參數與上次的狀態開啟資料夾和檔案
    fn restore(&mut self, argument: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let config = self
            .config_path
            .as_deref()
            .map(Config::load)
            .unwrap_or_default();
        let argument = argument.and_then(|path| std::path::absolute(path).ok());
        let (folder, file) = match argument {
            Some(path) if path.is_dir() => (Some(path), None),
            Some(path) => (config.vault, Some(path)),
            None => (config.vault, config.file.filter(|file| file.is_file())),
        };
        self.vault = folder.and_then(|folder| Vault::open(folder).ok());
        match file {
            Some(file) => {
                self.reveal(&file);
                self.load(&file, window, cx);
            }
            None => self.restore_untitled(window, cx),
        }
        self.refresh_tree(cx);
        if self.vault.is_some() && self.document.is_none() && !self.dirty {
            self.home_open = true;
            self.refresh_home(cx);
        }
        self.update_title(window);
    }

    /// 記住目前的資料夾與檔案
    pub(crate) fn remember(&mut self) {
        let Some(path) = &self.config_path else {
            return;
        };
        // 只改本機模式的欄位，連線模式的設定原樣保留
        let mut config = Config::load(path);
        config.vault = self.vault.as_ref().map(|v| v.root().to_path_buf());
        config.file = self.document_path();
        if let Err(error) = config.save(path) {
            tracing::error!(%error, "無法儲存設定");
            self.message = Some(format!("無法儲存設定：{error}").into());
        }
    }

    /// 重新掃描筆記庫，有變化才更新樹狀清單
    pub(crate) fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let entries = match &self.vault {
            Some(vault) => vault.scan().unwrap_or_default(),
            None => Vec::new(),
        };
        self.apply_entries(entries, cx);
    }

    fn apply_entries(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        if entries != self.entries {
            self.entries = entries;
            self.rebuild_tree(cx);
            if self.home_open {
                self.refresh_home(cx);
            }
            self.refresh_projects(cx);
        }
    }

    fn open_vault(&mut self, folder: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready_to_switch(window, cx) {
            return;
        }
        match Vault::open(&folder) {
            Ok(vault) => {
                self.close_document(window, cx);
                self.vault = Some(vault);
                self.expanded.clear();
                self.entries.clear();
                self.naming = None;
                self.home_folder.clear();
                self.home_previews.clear();
                self.home_open = true;
                self.projects.data = None;
                self.refresh_tree(cx);
                self.refresh_projects(cx);
                self.rebuild_tree(cx);
                self.refresh_home(cx);
                self.remember();
            }
            Err(error) => {
                tracing::error!(%error, "無法開啟筆記庫");
                self.message = Some(format!("無法開啟 {}：{error}", folder.display()).into());
            }
        }
        cx.notify();
    }

    pub(crate) fn has_unsaved(&self) -> bool {
        self.dirty
    }

    pub(crate) fn relocate_drafts(&mut self, from: &Path, to: &Path) {
        if let Some(drafts) = &self.drafts
            && let Err(error) = drafts.relocate(from, to)
        {
            self.message = Some(format!("草稿沒有跟著改名：{error}").into());
        }
    }

    pub(crate) fn document_path(&self) -> Option<PathBuf> {
        self.document.as_ref().map(|d| d.path().to_path_buf())
    }

    pub(crate) fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
    }

    fn text(&self, cx: &App) -> String {
        self.editor.read(cx).value().to_string()
    }

    fn set_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_value(text, window, cx));
    }

    pub(crate) fn load(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        match Document::open(path) {
            Ok((document, mut text)) => {
                self.reset_state();
                // 有未儲存的草稿就接著編輯；起點不同代表磁碟版本比較新
                if let Some((draft, stale)) = self.draft_for(&document, &text) {
                    text = draft;
                    self.dirty = true;
                    self.conflict = stale.then_some(Conflict::StaleDraft);
                    self.message = Some(
                        if stale {
                            "找到舊版本上的草稿，磁碟上已有較新的內容。可「另存新檔」保留草稿，或「重新載入」放棄。"
                        } else {
                            "已還原未儲存的草稿。按 Ctrl+S 儲存，或「重新載入」放棄。"
                        }
                        .into(),
                    );
                }
                self.set_text(text, window, cx);
                self.document = Some(document);
                self.settings_open = false;
                self.home_open = false;
                self.history = None;
                self.remember();
                self.rebuild_tree(cx);
                self.refresh_backlinks(cx);
            }
            Err(error) => {
                tracing::error!(%error, "無法開啟筆記");
                self.message = Some(format!("無法開啟 {}：{error}", path.display()).into());
            }
        }
        self.update_title(window);
        cx.notify();
    }

    fn reset_state(&mut self) {
        self.dirty = false;
        self.conflict = None;
        self.missing = 0;
        self.message = None;
        self.autosave = None;
        self.retry = None;
    }

    /// 回傳（草稿內容, 起點是否過時）。起點相符的優先；與磁碟一樣的草稿直接清掉。
    fn draft_for(&self, document: &Document, disk_text: &str) -> Option<(String, bool)> {
        let drafts = self.drafts.as_ref()?;
        let base = document.base_hash();
        let mut found = drafts.find(Some(document.path()));
        found.retain(|draft| {
            let same = draft.text == disk_text;
            if same {
                let _ = drafts.remove(Some(document.path()), &draft.base);
            }
            !same
        });
        let index = found
            .iter()
            .position(|draft| draft.base == base)
            .unwrap_or(0);
        let draft = found.into_iter().nth(index)?;
        let stale = draft.base != base;
        Some((draft.text, stale))
    }

    fn restore_untitled(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self
            .drafts
            .as_ref()
            .and_then(|d| d.find(None).into_iter().next())
        else {
            return;
        };
        self.set_text(draft.text, window, cx);
        self.dirty = true;
        self.message = Some("已還原未命名文件的草稿。按 Ctrl+S 另存。".into());
    }

    /// 目前文件的草稿鍵
    fn draft_key(&self) -> (Option<PathBuf>, String) {
        match &self.document {
            Some(document) => (Some(document.path().to_path_buf()), document.base_hash()),
            None => (None, String::new()),
        }
    }

    /// 把編輯中的內容寫進草稿。回傳是否成功。
    pub(crate) fn flush_draft(&mut self, cx: &App) -> bool {
        let text = self.text(cx);
        let (path, mut base) = self.draft_key();
        let Some(drafts) = &self.drafts else {
            return false;
        };
        // 過時草稿保留它原本的起點，重開後仍會判為衝突
        if self.conflict == Some(Conflict::StaleDraft)
            && let Some(old) = drafts
                .find(path.as_deref())
                .into_iter()
                .find(|d| d.base != base)
        {
            base = old.base;
        }
        match drafts.write(&Draft { path, base, text }) {
            Ok(()) => true,
            Err(error) => {
                tracing::error!(%error, "草稿寫入失敗");
                self.message = Some(format!("草稿寫入失敗：{error}").into());
                false
            }
        }
    }

    /// 內容已落地或使用者決定放棄時清掉草稿
    pub(crate) fn drop_draft(&mut self) {
        let (path, base) = self.draft_key();
        let Some(drafts) = &self.drafts else {
            return;
        };
        let _ = drafts.remove(path.as_deref(), &base);
        if self.conflict == Some(Conflict::StaleDraft)
            && let Some(old) = drafts.find(path.as_deref()).first()
        {
            let _ = drafts.remove(path.as_deref(), &old.base);
        }
    }

    /// 清空編輯區（呼叫前必須已確認內容不需保留，或已寫成草稿）
    pub(crate) fn close_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.document = None;
        self.reset_state();
        self.set_text(String::new(), window, cx);
        self.update_title(window);
        self.remember();
        cx.notify();
    }

    fn on_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        let was_dirty = self.dirty;
        self.dirty = match &self.document {
            Some(document) => self.conflict.is_some() || document.is_modified(&text),
            None => !text.is_empty(),
        };
        // 改回與磁碟相同就不需要草稿了
        if was_dirty && !self.dirty {
            self.drop_draft();
        }
        // 重新排程；舊的計時工作被丟棄即取消
        self.autosave = self.dirty.then(|| {
            cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(AUTOSAVE_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    if this.dirty {
                        this.flush_draft(cx);
                        cx.notify();
                    }
                });
            })
        });
        self.update_title(window);
        cx.notify();
    }

    /// 使用者按下儲存：寫回目前的檔案。回傳是否已沒有未存的內容。
    fn save_current(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.retry = None;
        self.save_attempt(0, window, cx)
    }

    fn save_attempt(
        &mut self,
        attempt: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let text = self.text(cx);
        if self.document.is_none() {
            return !self.dirty;
        }
        let saved = if self.conflict == Some(Conflict::StaleDraft) {
            self.message = Some("磁碟上有較新的版本。請「另存新檔」或「重新載入」。".into());
            false
        } else {
            let before = self.draft_key();
            if let Some(path) = &before.0
                && self.document.as_ref().is_some_and(|d| d.is_modified(&text))
                && matches!(
                    self.document.as_ref().map(Document::changed_on_disk),
                    Some(Ok(false))
                )
                && let Ok(old) = std::fs::read(path)
            {
                self.record(path, Kind::BeforeSave, &old);
            }
            let result = self.document.as_mut().map(|document| document.save(&text));
            match result {
                Some(Ok(())) => {
                    if let Some(drafts) = &self.drafts {
                        let _ = drafts.remove(before.0.as_deref(), &before.1);
                    }
                    self.autosave = None;
                    self.dirty = false;
                    self.conflict = None;
                    self.missing = 0;
                    self.message = None;
                    true
                }
                Some(Err(SaveError::ExternallyChanged)) => {
                    tracing::warn!("檔案已被其他程式修改，沒有覆蓋");
                    self.conflict = Some(Conflict::External);
                    self.dirty = true;
                    self.flush_draft(cx);
                    self.message = Some(
                        "檔案已被其他程式修改，未覆蓋。可「另存新檔」保留你的版本，或「重新載入」放棄。"
                            .into(),
                    );
                    false
                }
                Some(Err(SaveError::Io(error))) => {
                    tracing::error!(%error, attempt, "存檔失敗");
                    self.flush_draft(cx);
                    self.message = Some(format!("存檔失敗：{error}").into());
                    self.schedule_retry(attempt, text, window, cx);
                    false
                }
                None => false,
            }
        };
        self.update_title(window);
        cx.notify();
        saved
    }

    /// 檔案被占用等暫時性錯誤：稍後再試。期間又打了字就不代替使用者儲存。
    fn schedule_retry(
        &mut self,
        attempt: usize,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(&seconds) = SAVE_RETRIES.get(attempt) else {
            return;
        };
        let path = self.document_path();
        self.retry = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(seconds))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.document_path() == path && this.text(cx) == text {
                    this.save_attempt(attempt + 1, window, cx);
                }
            });
        }));
    }

    /// 外部改檔：沒有未存內容就跟著更新，有的話保留兩邊（E6、E10、E11）。
    pub(crate) fn check_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = &self.document else {
            return;
        };
        let path = document.path().to_path_buf();
        // 讀不到（被占用）就下次再看
        let Ok(changed) = document.changed_on_disk() else {
            return;
        };
        if !changed {
            self.missing = 0;
            // 暫時的分歧消失了（例如同步工具又改回來）
            if self.conflict == Some(Conflict::External) {
                self.conflict = None;
                self.message = None;
                let text = self.text(cx);
                self.dirty = self.document.as_ref().is_some_and(|d| d.is_modified(&text));
                self.update_title(window);
                cx.notify();
            }
            return;
        }
        if !path.exists() {
            // 同步工具常以「刪除再建立」更新檔案
            self.missing = self.missing.saturating_add(1);
            if self.missing == MISSING_POLLS && self.conflict.is_none() {
                self.conflict = Some(Conflict::External);
                self.dirty = true;
                self.flush_draft(cx);
                self.message = Some("檔案已在外部被刪除。可「另存新檔」保留內容。".into());
                self.update_title(window);
                cx.notify();
            }
            return;
        }
        self.missing = 0;
        // 兩邊改成一樣就沒有衝突可言
        if let Ok((disk, disk_text)) = Document::open(&path)
            && disk_text == self.text(cx)
        {
            self.drop_draft();
            self.reset_state();
            self.document = Some(disk);
        } else if !self.dirty {
            self.reload_keeping_position(&path, window, cx);
        } else if self.conflict.is_none() {
            self.conflict = Some(Conflict::External);
            self.flush_draft(cx);
            self.message =
                Some("檔案已在外部被修改。可「另存新檔」保留你的版本，或「重新載入」放棄。".into());
        }
        self.update_title(window);
        cx.notify();
    }

    /// 保留游標、捲動位置與復原紀錄（E10）
    fn reload_keeping_position(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok((document, text)) = Document::open(path) else {
            return;
        };
        let previous = self.text(cx);
        self.record(path, Kind::BeforeSave, previous.as_bytes());
        self.record(path, Kind::External, text.as_bytes());
        self.reset_state();
        self.document = Some(document);
        let focused = window.focused(cx);
        self.editor.update(cx, |editor, cx| {
            let cursor = editor.cursor_position();
            let scroll = editor.scroll_offset();
            editor.replace_all(text, window, cx);
            editor.set_cursor_position(cursor, window, cx);
            editor.set_scroll_offset(scroll, cx);
        });
        // 移動游標會搶走焦點，還給原本的輸入框
        if let Some(focused) = focused {
            focused.focus(window, cx);
        }
        self.message = Some("檔案在外部被修改，已重新載入（Ctrl+Z 可回到原本的內容）".into());
    }

    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.dirty {
            return true;
        }
        let kept = self.flush_draft(cx);
        let (detail, buttons): (&str, &[&str]) = if kept {
            (
                "草稿已保留在這台電腦，下次開啟會還原。",
                &["取消", "儲存並關閉", "保留草稿並關閉"],
            )
        } else {
            (
                "草稿寫不進去，關閉後這些內容會遺失。",
                &["取消", "儲存並關閉", "放棄並關閉"],
            )
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            "尚未儲存到筆記",
            Some(detail),
            buttons,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let choice = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let close = match choice {
                    // 未命名文件的儲存要選檔名，留在視窗裡處理
                    Ok(1) if this.document.is_none() => {
                        this.save_as(&SaveAs, window, cx);
                        false
                    }
                    Ok(1) => this.save_current(window, cx),
                    Ok(2) => true,
                    _ => false,
                };
                if close {
                    this.dirty = false;
                    window.remove_window();
                }
            });
        })
        .detach();
        false
    }

    /// 切換到其他文件前確保目前內容已落地：有名字的寫成草稿，下次開啟時還原
    pub(crate) fn ready_to_switch(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.dirty {
            return true;
        }
        let kept = self.flush_draft(cx);
        if self.document.is_none() {
            self.message = Some("請先用「另存新檔」(Ctrl+Shift+S) 儲存目前內容".into());
            cx.notify();
            return false;
        }
        self.update_title(window);
        kept
    }

    fn open(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(path) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    // 對話框開啟期間可能又打了字，所以選完才檢查
                    if this.ready_to_switch(window, cx) {
                        this.load(&path, window, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn ask_open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("開啟筆記資料夾".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(folder) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| this.open_vault(folder, window, cx));
            }
        })
        .detach();
    }

    fn open_folder(&mut self, _: &OpenFolder, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_open_folder(window, cx);
    }

    /// 有筆記庫時直接建檔（先命名），否則開一份未命名文件
    fn new_file(&mut self, _: &New, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        if self.vault.is_some() {
            self.ask_new_note(window, cx);
        } else if self.ready_to_switch(window, cx) {
            self.close_document(window, cx);
        }
    }

    fn rename(&mut self, _: &Rename, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_rename_current(window, cx);
    }

    pub(crate) fn is_any_input_composing(&self, cx: &App) -> bool {
        self.editor.read(cx).is_composing()
            || self.name_input.read(cx).is_composing()
            || self.query_input.read(cx).is_composing()
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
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
            self.cancel_name(window, cx);
        } else if self.history.is_some() {
            self.history = None;
            cx.notify();
        } else if self.info.is_some() {
            self.info = None;
            cx.notify();
        } else if self.settings_open {
            self.close_settings(window, cx);
        } else {
            cx.propagate();
        }
    }

    pub(crate) fn save_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save(&Save, window, cx);
    }

    fn save(&mut self, _: &Save, window: &mut Window, cx: &mut Context<Self>) {
        if self.document.is_some() {
            self.save_current(window, cx);
        } else {
            self.save_as(&SaveAs, window, cx);
        }
    }

    fn save_as(&mut self, _: &SaveAs, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        let directory = self
            .document
            .as_ref()
            .and_then(|document| document.path().parent().map(Path::to_path_buf))
            .or_else(|| self.vault.as_ref().map(|v| v.root().to_path_buf()))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_default();
        let target = cx.prompt_for_new_path(&directory, Some("untitled.md"));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = target.await {
                let _ = this.update_in(cx, |this, window, cx| this.create_at(path, window, cx));
            }
        })
        .detach();
    }

    /// 另存新檔只建立新檔，不覆蓋既有檔案
    fn create_at(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        match Document::create(&path, &text) {
            Ok(document) => {
                // 內容已經存到新檔，舊的草稿可以清掉
                self.drop_draft();
                self.reset_state();
                self.document = Some(document);
                self.remember();
                self.refresh_tree(cx);
                self.rebuild_tree(cx);
            }
            Err(error) => {
                tracing::error!(%error, "另存失敗");
                self.message = Some(
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        "目標檔案已存在，請換一個檔名".to_string()
                    } else {
                        format!("另存失敗：{error}")
                    }
                    .into(),
                );
            }
        }
        self.update_title(window);
        cx.notify();
    }

    fn reload(&mut self, _: &Reload, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        let Some(path) = self.document_path() else {
            return;
        };
        if !self.dirty {
            self.load(&path, window, cx);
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
                    let discarded = this.text(cx);
                    this.record(&path, Kind::Discarded, discarded.as_bytes());
                    this.drop_draft();
                    this.load(&path, window, cx);
                });
            }
        })
        .detach();
    }

    /// 切到連線模式（DSK-20）：先保住目前內容
    pub(crate) fn connect_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        if self.ready_to_switch(window, cx) {
            cx.emit(SwitchMode);
        }
    }

    fn cycle_view(&mut self, _: &CycleView, window: &mut Window, cx: &mut Context<Self>) {
        let next = match self.view {
            ViewMode::Edit => ViewMode::Both,
            ViewMode::Both => ViewMode::Preview,
            ViewMode::Preview => ViewMode::Edit,
        };
        self.set_view(next, window, cx);
    }

    pub(crate) fn set_view(&mut self, view: ViewMode, window: &mut Window, cx: &mut Context<Self>) {
        self.view = view;
        self.more_menu_open = false;
        if view == ViewMode::Preview {
            self.focus_handle.focus(window, cx);
        } else {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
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

    pub(crate) fn open_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        self.show_shortcuts = true;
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
        if self.view != ViewMode::Preview && !self.home_open {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn go_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.more_menu_open = false;
        self.home_folder.clear();
        if self.dirty {
            self.flush_draft(cx);
        }
        if self.document.is_some() {
            self.close_document(window, cx);
        }
        self.home_open = true;
        self.focus_handle.focus(window, cx);
        self.refresh_home(cx);
        cx.notify();
    }

    pub(crate) fn refresh_home(&mut self, cx: &mut Context<Self>) {
        let Some(vault) = &self.vault else {
            self.home_items.clear();
            self.home_task = None;
            cx.notify();
            return;
        };
        let root = vault.root().to_path_buf();
        let entries = self.entries.clone();
        let folder = self.home_folder.clone();
        let cached = self.home_previews.clone();
        let members = self.projects.members();
        let task = cx.spawn(async move |this, cx| {
            let (items, loaded) = cx
                .background_executor()
                .spawn(async move {
                    fn walk(
                        entries: &[Entry],
                        root: &Path,
                        out: &mut Vec<(HomeItem, PathBuf, String)>,
                    ) {
                        for entry in entries {
                            if let Some(children) = &entry.children {
                                walk(children, root, out);
                            } else {
                                let rel = entry
                                    .path
                                    .strip_prefix(root)
                                    .unwrap_or(&entry.path)
                                    .to_string_lossy()
                                    .replace('\\', "/");
                                let meta = std::fs::metadata(&entry.path).ok();
                                let modified = meta
                                    .as_ref()
                                    .and_then(|m| m.modified().ok())
                                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                    .map_or(0, |d| d.as_secs() as i64);
                                let len = meta.as_ref().map_or(0, |m| m.len());
                                let stamp = format!("{modified}:{len}");
                                let title = entry
                                    .path
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| rel.clone());
                                out.push((
                                    HomeItem {
                                        path: rel,
                                        title,
                                        modified,
                                        tags: Vec::new(),
                                        stamp: stamp.clone(),
                                    },
                                    entry.path.clone(),
                                    stamp,
                                ));
                            }
                        }
                    }

                    let mut pairs = Vec::new();
                    walk(&entries, &root, &mut pairs);
                    // 只顯示目前專案範圍內的筆記（W14）
                    if let Some(members) = &members {
                        pairs.retain(|(item, _, _)| members.contains(&item.path));
                    }
                    let items: Vec<HomeItem> = pairs.iter().map(|(i, _, _)| i.clone()).collect();
                    let by_rel: HashMap<String, (PathBuf, String)> = pairs
                        .into_iter()
                        .map(|(item, path, stamp)| (item.path, (path, stamp)))
                        .collect();

                    let targets = home::visible_preview_targets(&items, &folder);
                    let mut loaded = Vec::new();
                    for target in targets {
                        let Some((full_path, stamp)) = by_rel.get(&target.path) else {
                            continue;
                        };
                        if cached.get(&target.path).is_some_and(|p| p.stamp == *stamp) {
                            continue;
                        }
                        let Ok(content) = std::fs::read_to_string(full_path) else {
                            continue;
                        };
                        let (excerpt, img_path) = home::extract_preview(&content, |url| {
                            home::resolve_local_image(&root, full_path, url)
                                .map(|p| p.to_string_lossy().into_owned())
                        });
                        let image = img_path.and_then(|p| {
                            let format = home::image_format_for_path(&p)?;
                            let bytes = std::fs::read(&p).ok()?;
                            Some(Arc::new(Image::from_bytes(format, bytes)))
                        });
                        loaded.push((
                            target.path,
                            HomePreview {
                                stamp: stamp.clone(),
                                excerpt,
                                image,
                            },
                        ));
                    }
                    (items, loaded)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.home_items = items;
                for (path, preview) in loaded {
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
        let root = self.vault.as_ref().map(|v| v.root().to_path_buf());
        home::home_view(
            &self.home_items,
            &self.home_folder,
            &self.home_previews,
            workspace_width,
            pal,
            HomeActions {
                open_note: Box::new(cx.listener(move |this, rel: &String, window, cx| {
                    if let Some(root) = &root {
                        let path = root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                        if this.ready_to_switch(window, cx) {
                            this.reveal(&path);
                            this.load(&path, window, cx);
                        }
                    }
                })),
                open_folder: Box::new(cx.listener(|this, folder: &String, _, cx| {
                    this.home_folder = folder.clone();
                    this.refresh_home(cx);
                    cx.notify();
                })),
                create_note: Box::new(cx.listener(|this, _, window, cx| {
                    this.new_file(&New, window, cx);
                })),
                quick_open: Box::new(cx.listener(|this, _, window, cx| {
                    this.show_command_palette(window, cx);
                })),
            },
        )
    }

    pub(crate) fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_open {
            self.close_settings(window, cx);
        } else {
            self.open_settings(window, cx);
        }
    }

    fn handle_settings_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_input_composing(cx) || self.show_shortcuts || self.quick_open.is_some() {
            return;
        }
        self.toggle_settings(window, cx);
    }

    fn settings_view(&self, tier: ResponsiveTier, pal: &Palette, cx: &mut Context<Self>) -> Div {
        let vault = self.vault.as_ref().map(|v| v.root().display().to_string());
        crate::settings::settings_page(
            theme::current_pref(cx),
            crate::settings::SettingsConnection::Local {
                vault,
                on_open_folder: Box::new(cx.listener(|this, _, window, cx| {
                    this.ask_open_folder(window, cx);
                })),
                on_switch_remote: Box::new(cx.listener(|this, _, window, cx| {
                    this.connect_mode(window, cx);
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

    fn file_name(&self) -> String {
        self.document
            .as_ref()
            .and_then(|document| document.path().file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未命名".to_string())
    }

    pub(crate) fn update_title(&self, window: &mut Window) {
        let mark = if self.dirty { "● " } else { "" };
        window.set_window_title(&format!("{mark}{} - Mokura", self.file_name()));
    }

    fn status_info(&self) -> (StatusKind, &'static str) {
        match (self.conflict, self.dirty) {
            (Some(Conflict::External), _) => (StatusKind::External, "外部變更衝突"),
            (Some(Conflict::StaleDraft), _) => (StatusKind::Conflict, "草稿版本衝突"),
            (None, true) => (StatusKind::Dirty, "未儲存（草稿）"),
            (None, false) => {
                if self.document.is_some() {
                    (StatusKind::Saved, "已儲存")
                } else {
                    (StatusKind::Idle, "未命名筆記")
                }
            }
        }
    }

    fn toolbar(
        &self,
        tier: ResponsiveTier,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let wide = tier == ResponsiveTier::Wide;
        let narrow = tier == ResponsiveTier::Narrow;
        let theme_pref = theme::current_pref(cx);

        div()
            .id("local-toolbar")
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
                                .bg(pal.bg_subtle)
                                .border_1()
                                .border_color(pal.border_subtle)
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child("本機"),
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
                                    this.show_command_palette(window, cx)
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
                        cx.listener(|this, _, window, cx| this.new_file(&New, window, cx)),
                    ))
                    .child(ui::save_button(
                        self.dirty,
                        self.conflict.is_some(),
                        true,
                        narrow,
                        pal,
                        cx.listener(|this, _, window, cx| this.save(&Save, window, cx)),
                    )),
            )
            .child(div().mx_2().w(px(1.)).h(px(20.)).bg(pal.border_subtle))
            .child(ui::view_mode_segmented(
                self.view,
                narrow,
                pal,
                cx.listener(|this, mode: &ViewMode, window, cx| {
                    this.set_view(*mode, window, cx);
                }),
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
                        .child(ui::toolbar_button(
                            "open-folder",
                            Some("資料夾"),
                            "icons/folder-open.svg",
                            ui::ToolbarTone::Normal,
                            "開啟筆記資料夾（Ctrl+Shift+O）",
                            pal,
                            cx.listener(|this, _, window, cx| this.ask_open_folder(window, cx)),
                        ))
                        .child(ui::toolbar_button(
                            "info",
                            Some("大綱"),
                            "icons/menu.svg",
                            if self.info.is_some() {
                                ui::ToolbarTone::Active
                            } else {
                                ui::ToolbarTone::Normal
                            },
                            "大綱與反向連結",
                            pal,
                            cx.listener(|this, _, _, cx| this.toggle_info(cx)),
                        ))
                        .child(ui::toolbar_button(
                            "history",
                            Some("版本"),
                            "icons/gallery-vertical-end.svg",
                            if self.history.is_some() {
                                ui::ToolbarTone::Active
                            } else {
                                ui::ToolbarTone::Normal
                            },
                            "本機版本紀錄",
                            pal,
                            cx.listener(|this, _, _, cx| this.show_history(cx)),
                        )),
                )
                .child(
                    div()
                        .pl_2()
                        .border_l_1()
                        .border_color(pal.border_subtle)
                        .child(ui::theme_toggle(
                            theme_pref,
                            pal,
                            cx.listener(|this, pref: &ThemePref, window, cx| {
                                this.choose_theme(*pref, window, cx);
                            }),
                        )),
                )
                .child(ui::toolbar_button(
                    "connect",
                    Some("連線"),
                    "icons/globe.svg",
                    ui::ToolbarTone::Normal,
                    "切換至連線模式",
                    pal,
                    cx.listener(|this, _, window, cx| this.connect_mode(window, cx)),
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
        let item = |id: &'static str,
                    label: &'static str,
                    icon_path: &'static str,
                    shortcut: Option<&'static str>,
                    active: bool,
                    run: fn(&mut Self, &mut Window, &mut Context<Self>),
                    cx: &mut Context<Self>| {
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
                .when(!active, |r| r.hover(|h| h.bg(pal.bg_hover)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(ui::icon(
                            icon_path,
                            px(14.),
                            if active {
                                pal.accent
                            } else {
                                pal.text_secondary
                            },
                        ))
                        .child(
                            div()
                                .text_sm()
                                .text_color(pal.text_primary)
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
                .id("more-menu-backdrop")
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
                            |t, w, cx| t.show_command_palette(w, cx),
                            cx,
                        ))
                        .child(item(
                            "menu-open-folder",
                            "開啟筆記資料夾",
                            "icons/folder-open.svg",
                            Some("Ctrl+Shift+O"),
                            false,
                            |t, w, cx| t.ask_open_folder(w, cx),
                            cx,
                        ))
                        .child(item(
                            "menu-open-file",
                            "開啟單一檔案",
                            "icons/file-text.svg",
                            Some("Ctrl+O"),
                            false,
                            |t, w, cx| t.open(&Open, w, cx),
                            cx,
                        ))
                        .child(item(
                            "menu-save-as",
                            "另存新檔",
                            "icons/check.svg",
                            Some("Ctrl+Shift+S"),
                            false,
                            |t, w, cx| t.save_as(&SaveAs, w, cx),
                            cx,
                        ))
                        .child(item(
                            "menu-reload",
                            "從磁碟重新載入",
                            "icons/rotate-cw.svg",
                            Some("Ctrl+R"),
                            false,
                            |t, w, cx| t.reload(&Reload, w, cx),
                            cx,
                        ))
                        .child(div().my_1().h(px(1.)).bg(pal.border_subtle))
                        .child(item(
                            "menu-info",
                            "大綱與反向連結",
                            "icons/menu.svg",
                            None,
                            self.info.is_some(),
                            |t, _, cx| t.toggle_info(cx),
                            cx,
                        ))
                        .child(item(
                            "menu-history",
                            "本機版本紀錄",
                            "icons/gallery-vertical-end.svg",
                            None,
                            self.history.is_some(),
                            |t, _, cx| t.show_history(cx),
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
                            |t, w, cx| t.toggle_settings(w, cx),
                            cx,
                        ))
                        .child(item(
                            "menu-shortcuts",
                            "鍵盤快捷鍵說明",
                            "icons/square-terminal.svg",
                            Some("Alt+/"),
                            false,
                            |t, _, cx| t.open_shortcuts(cx),
                            cx,
                        ))
                        .child(item(
                            "menu-connect",
                            "切換至連線模式",
                            "icons/globe.svg",
                            None,
                            false,
                            |t, w, cx| t.connect_mode(w, cx),
                            cx,
                        )),
                ),
        )
    }

    fn status_bar(
        &self,
        tier: ResponsiveTier,
        pal: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let position = self.editor.read(cx).cursor_position();
        let characters = self.editor.read(cx).text().chars().count();
        let (_, state_label) = self.status_info();
        let path = self
            .document_path()
            .and_then(|p| self.relative_path(&p))
            .or_else(|| {
                self.document
                    .as_ref()
                    .map(|d| d.path().display().to_string())
            })
            .unwrap_or_else(|| "未命名筆記".to_string());

        div()
            .id("local-status-bar")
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
                    .child(path),
            )
            .when(tier == ResponsiveTier::Wide, |bar| {
                bar.child("草稿僅存本機・Ctrl+S 寫入檔案・Ctrl+K 指令面板")
            })
            .child(format!(
                "第 {} 行，第 {} 欄",
                position.line + 1,
                position.character + 1
            ))
            .child(format!("{characters} 字元"))
            .child(state_label)
    }

    fn preview_or_empty(&self, pal: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.document.is_none() && self.editor.read(cx).value().is_empty() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .bg(pal.bg_surface)
                .child(
                    div()
                        .max_w(px(380.))
                        .p_6()
                        .rounded(px(14.))
                        .border_1()
                        .border_color(pal.border_subtle)
                        .bg(pal.bg_sidebar)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(ui::brand_logo(px(40.)))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child("開始撰寫或開啟筆記"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child("可直接於左側輸入 Markdown 內容；自動存檔會先寫入本機草稿，按 Ctrl+S 才會寫回筆記檔。"),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .pt_1()
                                .when(self.vault.is_some(), |row| {
                                    row.child(
                                        Button::new("empty-new-note")
                                            .primary()
                                            .small()
                                            .label("新增筆記")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.ask_new_note(window, cx)
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("empty-open-folder")
                                        .ghost()
                                        .small()
                                        .label("開啟資料夾")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.ask_open_folder(window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element();
        }
        div()
            .size_full()
            .bg(pal.bg_surface)
            .child(self.preview(cx))
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let tier = ResponsiveTier::from_width(window.viewport_size().width);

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
        let preview = (self.view != ViewMode::Edit).then(|| self.preview_or_empty(&pal, cx));

        let body = match (self.view, preview) {
            (ViewMode::Both, Some(preview)) => h_resizable("split")
                .child(resizable_panel().child(div().size_full().bg(pal.bg_surface).child(editor)))
                .child(resizable_panel().child(preview))
                .into_any_element(),
            (ViewMode::Preview, Some(preview)) => preview,
            _ => div()
                .size_full()
                .bg(pal.bg_surface)
                .child(editor)
                .into_any_element(),
        };

        let (status_kind, status_label) = self.status_info();
        let context_path: SharedString = self
            .document_path()
            .and_then(|p| self.relative_path(&p))
            .or_else(|| {
                self.document
                    .as_ref()
                    .map(|d| d.path().display().to_string())
            })
            .unwrap_or_else(|| "未命名筆記".to_string())
            .into();
        let external_reloaded = self.conflict.is_none()
            && self
                .message
                .as_deref()
                .is_some_and(|m| m.contains("外部被修改"));
        let context_extra = external_reloaded.then(|| SharedString::from("外部變更已重新載入"));
        let workspace_pane = if self.settings_open {
            self.settings_view(tier, &pal, cx).into_any_element()
        } else if self.home_open {
            self.render_home_view(window, &pal, cx).into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .size_full()
                .bg(pal.bg_surface)
                .child(ui::context_bar(
                    context_path,
                    context_extra,
                    false,
                    ui::status_pill("local-status-pill", status_kind, status_label, &pal),
                    &pal,
                ))
                .child(div().flex_1().min_h_0().child(body))
                .into_any_element()
        };

        let main = if self.sidebar_open {
            h_resizable("main")
                .child(
                    resizable_panel()
                        .size(px(250.))
                        .size_range(px(170.)..px(480.))
                        .child(self.sidebar(cx)),
                )
                .child(resizable_panel().child(workspace_pane))
                .into_any_element()
        } else {
            workspace_pane.into_any_element()
        };

        div()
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
            .on_action(cx.listener(|this, _: &ui::FormatBold, window, cx| {
                ui::apply_format(&this.editor, FormatKind::Bold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ui::FormatItalic, window, cx| {
                ui::apply_format(&this.editor, FormatKind::Italic, window, cx);
            }))
            .on_action(cx.listener(Self::open))
            .on_action(cx.listener(Self::open_folder))
            .on_action(cx.listener(Self::new_file))
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::save_as))
            .on_action(cx.listener(Self::reload))
            .on_action(cx.listener(Self::cycle_view))
            .on_action(
                cx.listener(|this, _: &ViewEdit, w, cx| this.set_view(ViewMode::Edit, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ViewBoth, w, cx| this.set_view(ViewMode::Both, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ViewPreview, w, cx| this.set_view(ViewMode::Preview, w, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| this.toggle_sidebar(cx)))
            .on_action(cx.listener(|this, _: &ShowShortcuts, _, cx| this.open_shortcuts(cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                this.handle_settings_shortcut(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CommandPalette, window, cx| {
                this.show_command_palette(window, cx)
            }))
            .on_action(cx.listener(Self::rename))
            .on_action(cx.listener(Self::cancel))
            .on_action(
                cx.listener(|this, _: &QuickSearch, window, cx| this.show_quick_open(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_selection(-1, cx)))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(pal.bg_app)
            .text_color(pal.text_primary)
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
                    .children(self.right_panel(cx)),
            )
            .child(self.status_bar(tier, &pal, cx))
            .children(self.more_menu_overlay(&pal, cx))
            .children(self.quick_open_panel(cx))
            .when(self.show_shortcuts, |this| {
                this.child(ui::shortcuts_modal(
                    false,
                    &pal,
                    cx.listener(|this, _, _, cx| {
                        this.show_shortcuts = false;
                        cx.notify();
                    }),
                ))
            })
    }
}

#[cfg(test)]
mod tests;
