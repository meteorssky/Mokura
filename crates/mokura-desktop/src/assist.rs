//! 編輯輔助（E26–E29、DL-072、DL-073）：`/` 指令選單（含提示區塊）、`[[` 自動完成、表格輔助；
//! 專注與打字機模式在 `focus.rs`。
//! 本機與連線模式共用；文字運算在 `mokura_core::assist`，這裡只管選單、按鍵與套用。
//!
//! gpui-kit 0.13 的 `CompletionProvider` 需要 `lsp-types` 的型別而它沒有重新匯出，
//! 用它就得新增相依；因此選單自己畫，按鍵在編輯區外層的 capture 階段攔下。
//! 輸入法組字中一律不攔 Enter／Tab／Esc，也不開選單。

use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    EditorState, Enter, Escape, IndentInline, InputEvent, MoveDown, MoveUp, OutdentInline,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use mokura_core::assist::{
    self, Edit, NoteEntry, SlashAction, SlashItem, TableOp, Trigger, WikiCandidate,
};

use crate::focus::Writing;
use crate::panels::{everything, with_index};
use crate::remote::RemoteWorkspace;
use crate::theme::palette;
use crate::ui;
use crate::workspace::Workspace;

/// `[[` 選單最多列幾篇
const WIKI_LIMIT: usize = 10;

/// 在背景取得筆記清單；沒有筆記庫時回傳 `None`
pub type NoteLoader = Rc<dyn Fn(&mut App) -> Option<Task<Vec<NoteEntry>>>>;

#[derive(Debug, Clone, PartialEq)]
pub enum MenuItems {
    Slash(Vec<SlashItem>),
    Wiki(Vec<WikiCandidate>),
}

impl MenuItems {
    fn len(&self) -> usize {
        match self {
            MenuItems::Slash(items) => items.len(),
            MenuItems::Wiki(items) => items.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    /// `/` 或 `[[` 的位置
    pub start: usize,
    /// 開啟或更新選單時的游標
    pub cursor: usize,
    pub items: MenuItems,
    pub selected: usize,
}

pub struct EditAssist {
    editor: Entity<EditorState>,
    pub menu: Option<Menu>,
    /// 按 Esc 關掉的觸發位置：在同一個觸發點繼續打字不再開啟
    dismissed: Option<usize>,
    /// 游標在表格內時顯示表格工具列
    pub in_table: bool,
    loader: NoteLoader,
    notes: Vec<NoteEntry>,
    /// 清單是為哪一個 `[[` 取得的；每次新的 `[[` 重新取得一次
    loaded_for: Option<usize>,
    loading: Option<Task<()>>,
    /// 上次檢查時的選取範圍，用來發現單純的游標移動
    last_selection: Range<usize>,
    /// 選單已經以這個位置算過座標（第一次開啟時編輯區還沒排版到新字）
    anchored_at: Option<usize>,
    /// 專注與打字機模式（E30）
    pub writing: Writing,
    _subscriptions: Vec<Subscription>,
}

impl EditAssist {
    pub fn new(
        editor: Entity<EditorState>,
        loader: NoteLoader,
        config_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let changed = cx.subscribe_in(
            &editor,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.refresh(cx);
                    if !this.editor.read(cx).is_composing() {
                        this.after_move(window, cx);
                    }
                }
                InputEvent::Blur => this.close(cx),
                _ => {}
            },
        );
        // 游標移動不會發出 Change
        let moved = cx.observe_in(&editor, window, |this, editor, window, cx| {
            let editor = editor.read(cx);
            // 組字中游標會跟著未確定的字移動，不算離開
            if editor.is_composing() {
                return;
            }
            let selection = editor.selected_range();
            if selection != this.last_selection {
                this.last_selection = selection.clone();
                if this
                    .menu
                    .as_ref()
                    .is_some_and(|menu| selection != (menu.cursor..menu.cursor))
                {
                    this.menu = None;
                }
                this.update_table(cx);
                this.after_move(window, cx);
                cx.notify();
            }
        });
        Self {
            editor,
            menu: None,
            dismissed: None,
            in_table: false,
            loader,
            notes: Vec::new(),
            loaded_for: None,
            loading: None,
            last_selection: 0..0,
            anchored_at: None,
            writing: Writing::load(config_path),
            _subscriptions: vec![changed, moved],
        }
    }

    pub(crate) fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn update_table(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let cursor = editor.cursor();
        let text = editor.value();
        // 先看這一行有沒有 `|`，沒有就不必解析
        let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[cursor..].find('\n').map_or(text.len(), |i| cursor + i);
        self.in_table = text[line_start..line_end].contains('|') && assist::in_table(&text, cursor);
    }

    /// 文字改變後重新判斷選單
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        // 組字中的文字還沒確定：保持原狀，確定後的 Change 再判斷
        if editor.is_composing() {
            return;
        }
        let selection = editor.selected_range();
        let text = editor.value();
        self.last_selection = selection.clone();
        self.update_table(cx);
        let cursor = selection.end;
        if !selection.is_empty() {
            self.menu = None;
            cx.notify();
            return;
        }
        let slash = assist::slash_trigger(&text, cursor);
        let wiki = slash
            .is_none()
            .then(|| assist::wiki_trigger(&text, cursor))
            .flatten();
        let trigger: Option<(&Trigger, bool)> = slash
            .as_ref()
            .map(|t| (t, true))
            .or(wiki.as_ref().map(|t| (t, false)));
        let Some((trigger, is_slash)) = trigger.filter(|(t, _)| self.dismissed != Some(t.start))
        else {
            if trigger.is_none() {
                self.dismissed = None;
            }
            self.menu = None;
            cx.notify();
            return;
        };
        let items = if is_slash {
            MenuItems::Slash(assist::slash_items(&trigger.query))
        } else {
            if self.loaded_for != Some(trigger.start) {
                self.load_notes(trigger.start, cx);
            }
            MenuItems::Wiki(assist::wiki_candidates(
                &self.notes,
                &trigger.query,
                WIKI_LIMIT,
            ))
        };
        let loading = !is_slash && self.loading.is_some();
        if items.is_empty() && !loading {
            // 沒有相符：關閉，文字原樣保留
            self.menu = None;
        } else {
            let selected = self
                .menu
                .as_ref()
                .filter(|menu| menu.start == trigger.start)
                .map_or(0, |menu| menu.selected)
                .min(items.len().saturating_sub(1));
            self.menu = Some(Menu {
                start: trigger.start,
                cursor,
                items,
                selected,
            });
        }
        cx.notify();
    }

    fn load_notes(&mut self, start: usize, cx: &mut Context<Self>) {
        self.loaded_for = Some(start);
        let Some(task) = (self.loader)(cx) else {
            self.notes.clear();
            self.loading = None;
            return;
        };
        self.loading = Some(cx.spawn(async move |this, cx| {
            let notes = task.await;
            let _ = this.update(cx, |this, cx| {
                this.notes = notes;
                this.loading = None;
                this.refresh(cx);
            });
        }));
    }

    fn is_composing(&self, cx: &App) -> bool {
        self.editor.read(cx).is_composing()
    }

    /// 選單開著且有項目時的按鍵
    fn menu_ready(&self, cx: &App) -> bool {
        !self.is_composing(cx) && self.menu.as_ref().is_some_and(|m| !m.items.is_empty())
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.menu {
            let count = menu.items.len() as isize;
            if count > 0 {
                menu.selected = (menu.selected as isize + delta).rem_euclid(count) as usize;
                cx.notify();
            }
        }
    }

    /// 套用選單項目。回傳是否已處理。
    pub fn confirm(
        &mut self,
        index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_composing(cx) {
            return false;
        }
        let Some(menu) = self.menu.take() else {
            return false;
        };
        let text = self.editor.read(cx).value();
        let cursor = self.editor.read(cx).cursor();
        let index = index.unwrap_or(menu.selected);
        // 文字在選單開啟後被改過就不套用
        if cursor != menu.cursor {
            cx.notify();
            return false;
        }
        let edit = match &menu.items {
            MenuItems::Slash(items) => items
                .get(index)
                .map(|item| assist::slash_apply(&text, menu.start..cursor, item.action)),
            MenuItems::Wiki(items) => items
                .get(index)
                .map(|item| assist::wiki_apply(&text, menu.start, cursor, &item.target)),
        };
        let Some(edit) = edit else {
            cx.notify();
            return false;
        };
        self.dismissed = None;
        self.apply(edit, window, cx);
        cx.notify();
        true
    }

    /// Esc：關閉選單，文字不動
    fn dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.menu.take() else {
            return false;
        };
        self.dismissed = Some(menu.start);
        cx.notify();
        true
    }

    fn apply(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            if !(edit.range.is_empty() && edit.insert.is_empty()) {
                // 單一次取代，復原一步回到操作前
                editor.set_selected_range(edit.range, cx);
                editor.replace(edit.insert, window, cx);
            }
            editor.set_selected_range(edit.selection, cx);
            editor.focus(window, cx);
        });
    }

    /// 表格操作；游標不在表格內回傳 `false`，按鍵照原本的行為
    pub fn table_op(&mut self, op: TableOp, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_composing(cx) {
            return false;
        }
        let editor = self.editor.read(cx);
        let text = editor.value();
        let Some(edit) = assist::table_edit(&text, editor.selected_range(), op) else {
            return false;
        };
        self.apply(edit, window, cx);
        self.update_table(cx);
        cx.notify();
        true
    }

    fn menu_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let start = self.menu.as_ref()?.start;
        let bounds = self.editor.read(cx).range_to_bounds(&(start..start));
        // 剛打下觸發字的那一格，編輯區下一幀才排版好；位置變了就再畫一次
        if self.anchored_at != Some(start) {
            self.anchored_at = Some(start);
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let bounds = bounds?;
        let menu = self.menu.as_ref()?;
        let pal = palette(cx);
        let (selected_bg, hover_bg) = (pal.accent_soft, pal.bg_hover);
        let entity = cx.entity().downgrade();
        let row = |index: usize, selected: bool| {
            let entity = entity.clone();
            div()
                .id(("assist-item", index))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected, |row| row.bg(selected_bg))
                .hover(|row| row.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    let _ = entity.update(cx, |this, cx| this.confirm(Some(index), window, cx));
                })
        };
        let mut list = div().flex().flex_col().gap(px(2.)).p_1();
        match &menu.items {
            MenuItems::Slash(items) => {
                for (index, item) in items.iter().enumerate() {
                    let (icon, detail) = match item.action {
                        SlashAction::Format(kind) => (
                            ui::FORMAT_GROUPS
                                .iter()
                                .flat_map(|group| group.iter())
                                .find(|(other, ..)| *other == kind)
                                .map(|(_, _, path, _)| *path),
                            None,
                        ),
                        SlashAction::Alert(name) => {
                            (Some("icons/text-quote.svg"), Some(format!("> [!{name}]")))
                        }
                    };
                    list = list.child(
                        row(index, index == menu.selected)
                            .children(icon.map(|path| ui::icon(path, px(14.), pal.text_secondary)))
                            .child(div().flex_1().text_sm().child(item.label))
                            .children(detail.map(|detail| {
                                div().text_xs().text_color(pal.text_muted).child(detail)
                            })),
                    );
                }
            }
            MenuItems::Wiki(items) if items.is_empty() => {
                list = list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_sm()
                        .text_color(pal.text_muted)
                        .child("載入筆記清單…"),
                );
            }
            MenuItems::Wiki(items) => {
                for (index, item) in items.iter().enumerate() {
                    let name = item.target.rsplit('/').next().unwrap_or(&item.target);
                    let detail = if item.title.is_empty() || item.title == name {
                        item.path.clone()
                    } else {
                        format!("{}　{}", item.title, item.path)
                    };
                    list = list.child(
                        row(index, index == menu.selected)
                            .child(div().text_sm().child(name.to_owned()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .truncate()
                                    .child(detail),
                            ),
                    );
                }
            }
        }
        let hint = match menu.items {
            MenuItems::Slash(_) => "↑↓ 選擇　Enter 插入　Esc 關閉",
            MenuItems::Wiki(_) => "↑↓ 選擇筆記　Enter 插入連結　Esc 關閉",
        };
        let popup = div()
            .id("assist-menu")
            .min_w(px(220.))
            .max_w(px(420.))
            .mt_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(pal.border_strong)
            .bg(pal.bg_elevated)
            .text_color(pal.text_primary)
            .shadow_lg()
            .occlude()
            .child(list)
            .child(
                div()
                    .px_2()
                    .py_1()
                    .border_t_1()
                    .border_color(pal.border_subtle)
                    .text_xs()
                    .text_color(pal.text_muted)
                    .child(hint),
            );
        Some(
            deferred(
                anchored()
                    .position(bounds.bottom_left())
                    .snap_to_window_with_margin(px(8.))
                    .child(popup),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    fn table_bar(&self, cx: &mut Context<Self>) -> Option<Div> {
        if !self.in_table {
            return None;
        }
        let pal = palette(cx);
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_0p5()
            .border_b_1()
            .border_color(pal.border_subtle)
            .bg(pal.bg_subtle)
            .child(
                div()
                    .text_xs()
                    .text_color(pal.text_muted)
                    .mr_1()
                    .child("表格"),
            );
        for (op, id, label) in TABLE_ACTIONS {
            bar = bar.child(
                Button::new(id)
                    .ghost()
                    .xsmall()
                    .label(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.table_op(op, window, cx);
                    })),
            );
        }
        Some(bar)
    }
}

/// 表格工具列的操作，與 Web 版相同順序
pub const TABLE_ACTIONS: [(TableOp, &str, &str); 5] = [
    (TableOp::InsertRowBelow, "table-row-insert", "插入列"),
    (TableOp::DeleteRow, "table-row-delete", "刪除列"),
    (TableOp::InsertColumnRight, "table-column-insert", "插入欄"),
    (TableOp::DeleteColumn, "table-column-delete", "刪除欄"),
    (TableOp::Align, "table-align", "對齊"),
];

impl Render for EditAssist {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_full()
            .children(self.table_bar(cx))
            .children(self.menu_view(window, cx))
    }
}

/// 把編輯區包起來：上方放表格工具列，攔下選單與表格要用的按鍵
pub fn wrap(assist: &Entity<EditAssist>, editor: impl IntoElement) -> Div {
    let on = |assist: &Entity<EditAssist>| assist.clone();
    let enter = on(assist);
    let escape = on(assist);
    let up = on(assist);
    let down = on(assist);
    let tab = on(assist);
    let back = on(assist);
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .capture_action(move |action: &Enter, window, cx| {
            if action.secondary || action.shift || !enter.read(cx).menu_ready(cx) {
                return;
            }
            enter.update(cx, |this, cx| {
                if this.confirm(None, window, cx) {
                    cx.stop_propagation();
                }
            });
        })
        .capture_action(move |_: &Escape, _, cx| {
            if escape.read(cx).is_composing(cx) {
                return;
            }
            escape.update(cx, |this, cx| {
                if this.dismiss(cx) {
                    cx.stop_propagation();
                }
            });
        })
        .capture_action(move |_: &MoveUp, _, cx| {
            if up.read(cx).menu_ready(cx) {
                up.update(cx, |this, cx| this.move_selection(-1, cx));
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &MoveDown, _, cx| {
            if down.read(cx).menu_ready(cx) {
                down.update(cx, |this, cx| this.move_selection(1, cx));
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &IndentInline, window, cx| {
            let handled = tab.update(cx, |this, cx| {
                if this.menu_ready(cx) {
                    this.confirm(None, window, cx)
                } else {
                    this.table_op(TableOp::NextCell, window, cx)
                }
            });
            if handled {
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &OutdentInline, window, cx| {
            if back.update(cx, |this, cx| {
                this.table_op(TableOp::PreviousCell, window, cx)
            }) {
                cx.stop_propagation();
            }
        })
        .child(assist.clone())
        .child(div().flex_1().min_h_0().child(editor))
}

/// 本機模式：從記憶體索引取得路徑與標題（背景執行緒）
pub fn local(
    editor: &Entity<EditorState>,
    workspace: WeakEntity<Workspace>,
    config_path: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EditAssist> {
    let loader: NoteLoader = Rc::new(move |cx: &mut App| {
        let workspace = workspace.upgrade()?;
        let workspace = workspace.read(cx);
        let root = workspace.vault.as_ref()?.root().to_path_buf();
        let index = workspace.index.clone();
        Some(cx.background_executor().spawn(async move {
            with_index(&index, &root, |index| index.list(&everything()))
                .unwrap_or_default()
                .into_iter()
                .map(|row| NoteEntry {
                    path: row.path,
                    title: row.title,
                })
                .collect()
        }))
    });
    let editor = editor.clone();
    cx.new(|cx| EditAssist::new(editor, loader, config_path, window, cx))
}

/// 連線模式：用已取得的筆記清單，不另外連線
pub fn remote(
    editor: &Entity<EditorState>,
    workspace: WeakEntity<RemoteWorkspace>,
    config_path: Option<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<EditAssist> {
    let loader: NoteLoader = Rc::new(move |cx: &mut App| {
        let workspace = workspace.upgrade()?;
        let notes = workspace
            .read(cx)
            .paths
            .iter()
            .filter(|path| path.ends_with(".md"))
            .map(|path| NoteEntry {
                title: path
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.strip_suffix(".md"))
                    .unwrap_or(path)
                    .to_owned(),
                path: path.clone(),
            })
            .collect();
        Some(Task::ready(notes))
    });
    let editor = editor.clone();
    cx.new(|cx| EditAssist::new(editor, loader, config_path, window, cx))
}

#[cfg(test)]
mod tests;
