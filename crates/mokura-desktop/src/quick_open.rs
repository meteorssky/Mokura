//! Ctrl+K / Ctrl+P：快速開啟筆記、全文搜尋（E9）與指令面板。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use mokura_core::vault::Entry;
use mokura_core::{frontmatter, tokenize};

use crate::config::ThemePref;
use crate::panels;
use crate::projects::{ProjectScope, Scope};
use crate::theme::palette;
use crate::ui::{self, ViewMode};
use crate::workspace::Workspace;

const LIMIT: usize = 12;
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalHit {
    pub path: PathBuf,
    /// 相對於根目錄，用 `/` 分隔
    pub name: String,
    /// 內文命中的那一行；只命中檔名時為空
    pub snippet: String,
    pub conflict_of: Option<String>,
}

#[derive(Clone)]
pub struct PaletteCommand {
    pub label: &'static str,
    pub detail: &'static str,
    pub shortcut: Option<&'static str>,
    pub icon_path: &'static str,
    pub run: fn(&mut Workspace, &mut Window, &mut Context<Workspace>),
}

#[derive(Default)]
pub struct QuickOpen {
    pub hits: Vec<LocalHit>,
    pub selected: usize,
    pub searching: bool,
    pub search_error: Option<SharedString>,
    pub search_seq: u64,
    /// 進行中的搜尋；換一個就取消前一個
    task: Option<Task<()>>,
}

fn local_commands() -> Vec<PaletteCommand> {
    vec![
        PaletteCommand {
            label: "新增筆記",
            detail: "在目前資料夾建立新的 Markdown 筆記",
            shortcut: Some("Alt+N"),
            icon_path: "icons/plus.svg",
            run: |t, w, cx| t.ask_new_note(w, cx),
        },
        PaletteCommand {
            label: "儲存筆記",
            detail: "將目前內容寫入檔案（或另存新檔）",
            shortcut: Some("Ctrl+S"),
            icon_path: "icons/check.svg",
            run: |t, w, cx| t.save_action(w, cx),
        },
        PaletteCommand {
            label: "開啟筆記資料夾",
            detail: "切換至另一個本機筆記庫",
            shortcut: Some("Ctrl+Shift+O"),
            icon_path: "icons/folder-open.svg",
            run: |t, w, cx| t.ask_open_folder(w, cx),
        },
        PaletteCommand {
            label: "收合／展開側邊欄",
            detail: "切換左側檔案樹顯示",
            shortcut: Some("Alt+B"),
            icon_path: "icons/panel-left.svg",
            run: |t, _, cx| t.toggle_sidebar(cx),
        },
        PaletteCommand {
            label: "切換至僅編輯模式",
            detail: "專注編輯 Markdown 原始碼",
            shortcut: Some("Alt+1"),
            icon_path: "icons/replace.svg",
            run: |t, w, cx| t.set_view(ViewMode::Edit, w, cx),
        },
        PaletteCommand {
            label: "切換至並排模式",
            detail: "編輯與即時預覽同時並排",
            shortcut: Some("Alt+2"),
            icon_path: "icons/layout-dashboard.svg",
            run: |t, w, cx| t.set_view(ViewMode::Both, w, cx),
        },
        PaletteCommand {
            label: "切換至僅預覽模式",
            detail: "專注閱讀渲染後的預覽畫面",
            shortcut: Some("Alt+3"),
            icon_path: "icons/eye.svg",
            run: |t, w, cx| t.set_view(ViewMode::Preview, w, cx),
        },
        PaletteCommand {
            label: "切換專注模式",
            detail: "淡化目前段落以外的文字並收起側欄（E30）",
            shortcut: None,
            icon_path: "icons/eye.svg",
            run: |t, w, cx| crate::focus::toggle_focus(t, w, cx),
        },
        PaletteCommand {
            label: "切換打字機模式",
            detail: "游標所在行維持在編輯區中段（E30）",
            shortcut: None,
            icon_path: "icons/replace.svg",
            run: |t, w, cx| crate::focus::toggle_typewriter(t, w, cx),
        },
        PaletteCommand {
            label: "大綱與反向連結",
            detail: "檢視標題大綱與引用此筆記的文件",
            shortcut: None,
            icon_path: "icons/menu.svg",
            run: |t, _, cx| t.toggle_info(cx),
        },
        PaletteCommand {
            label: "本機版本紀錄",
            detail: "檢視、比較與還原本機歷史快照",
            shortcut: None,
            icon_path: "icons/gallery-vertical-end.svg",
            run: |t, _, cx| t.show_history(cx),
        },
        PaletteCommand {
            label: "外觀主題：跟隨系統",
            detail: "依 Windows 深／淺色設定自動切換",
            shortcut: None,
            icon_path: "icons/palette.svg",
            run: |t, w, cx| t.choose_theme(ThemePref::System, w, cx),
        },
        PaletteCommand {
            label: "外觀主題：淺色模式",
            detail: "固定使用 Mokura 淺色外觀",
            shortcut: None,
            icon_path: "icons/sun.svg",
            run: |t, w, cx| t.choose_theme(ThemePref::Light, w, cx),
        },
        PaletteCommand {
            label: "外觀主題：深色模式",
            detail: "固定使用 Mokura 深色外觀",
            shortcut: None,
            icon_path: "icons/moon.svg",
            run: |t, w, cx| t.choose_theme(ThemePref::Dark, w, cx),
        },
        PaletteCommand {
            label: "連線到 Mokura 伺服器",
            detail: "切換至連線模式，與服務端共用正本",
            shortcut: None,
            icon_path: "icons/globe.svg",
            run: |t, w, cx| t.connect_mode(w, cx),
        },
        PaletteCommand {
            label: "設定",
            detail: "外觀、連線與資料、鍵盤快捷鍵與關於",
            shortcut: Some("Ctrl+,"),
            icon_path: "icons/settings.svg",
            run: |t, w, cx| t.open_settings(w, cx),
        },
        PaletteCommand {
            label: "鍵盤快捷鍵說明",
            detail: "查看所有快捷鍵一覽",
            shortcut: Some("Alt+/"),
            icon_path: "icons/square-terminal.svg",
            run: |t, _, cx| t.open_shortcuts(cx),
        },
    ]
}

fn collect_notes(entries: &[Entry], root: &Path, out: &mut Vec<(String, PathBuf)>) {
    for entry in entries {
        if let Some(children) = &entry.children {
            collect_notes(children, root, out);
        } else {
            let rel = entry
                .path
                .strip_prefix(root)
                .unwrap_or(&entry.path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, entry.path.clone()));
        }
    }
}

/// 符合查詢的切換專案項目（W14）
pub(crate) fn scope_commands(state: &ProjectScope, q: &str) -> Vec<(Scope, String, String)> {
    state
        .commands()
        .into_iter()
        .filter(|(_, label, detail)| {
            q.is_empty() || label.to_lowercase().contains(q) || detail.to_lowercase().contains(q)
        })
        .collect()
}

/// 指令面板中的一個切換專案項目；本機與連線模式共用
pub(crate) fn scope_row(
    index: usize,
    active: bool,
    current: bool,
    label: &str,
    detail: &str,
    pal: &crate::theme::Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(("scope-hit", index))
        .flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(px(6.))
        .cursor_pointer()
        .when(active, |row| row.bg(pal.bg_active))
        .when(!active, |row| row.hover(|h| h.bg(pal.bg_hover)))
        .child(ui::icon(
            "icons/folder.svg",
            px(15.),
            if active { pal.accent } else { pal.text_muted },
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(label.to_owned()),
                )
                .when(!detail.is_empty(), |col| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(pal.text_muted)
                            .child(detail.to_owned()),
                    )
                }),
        )
        .when(current, |row| {
            row.child(ui::icon("icons/check.svg", px(14.), pal.accent))
        })
        .on_click(on_click)
        .into_any_element()
}

fn format_snippet(conflict_of: Option<&str>, snippet: &str) -> String {
    if conflict_of.is_some() {
        format!("［衝突副本］{snippet}")
    } else {
        snippet.to_owned()
    }
}

struct PaletteGroups {
    path_notes: Vec<LocalHit>,
    content_hits: Vec<LocalHit>,
    commands: Vec<PaletteCommand>,
    /// 切換專案（W14）：（範圍, 標題, 說明）
    scopes: Vec<(Scope, String, String)>,
    command_mode: bool,
    query: String,
}

impl Workspace {
    fn filtered_commands(&self, query: &str) -> Vec<PaletteCommand> {
        let q = query.trim().to_lowercase();
        let mut matched: Vec<(u8, PaletteCommand)> = local_commands()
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
        matched.sort_by_key(|(rank, _)| *rank);
        matched.into_iter().map(|(_, cmd)| cmd).collect()
    }

    fn palette_groups(&self, cx: &App) -> PaletteGroups {
        let Some(panel) = &self.quick_open else {
            return PaletteGroups {
                path_notes: Vec::new(),
                content_hits: Vec::new(),
                commands: Vec::new(),
                scopes: Vec::new(),
                command_mode: false,
                query: String::new(),
            };
        };
        let raw = self.query_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        let command_mode = trimmed.starts_with('>');
        let q = trimmed
            .strip_prefix('>')
            .unwrap_or(trimmed)
            .trim()
            .to_lowercase();

        let hit_by_name: HashMap<&str, &LocalHit> = panel
            .hits
            .iter()
            .map(|hit| (hit.name.as_str(), hit))
            .collect();

        let path_notes: Vec<LocalHit> = if command_mode {
            Vec::new()
        } else if let Some(vault) = &self.vault {
            let mut all = Vec::new();
            collect_notes(&self.entries, vault.root(), &mut all);
            let limit = if q.is_empty() { 6 } else { LIMIT };
            all.into_iter()
                .filter(|(rel, _)| self.projects.contains(rel))
                .filter(|(rel, _)| q.is_empty() || rel.to_lowercase().contains(&q))
                .take(limit)
                .map(|(rel, path)| {
                    let matched = (!q.is_empty())
                        .then(|| hit_by_name.get(rel.as_str()))
                        .flatten();
                    LocalHit {
                        path,
                        name: rel,
                        snippet: matched
                            .map(|h| format_snippet(h.conflict_of.as_deref(), &h.snippet))
                            .unwrap_or_default(),
                        conflict_of: matched.and_then(|h| h.conflict_of.clone()),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let displayed: HashSet<&str> = path_notes.iter().map(|h| h.name.as_str()).collect();
        let content_hits: Vec<LocalHit> = if command_mode || q.is_empty() {
            Vec::new()
        } else {
            panel
                .hits
                .iter()
                .filter(|hit| !displayed.contains(hit.name.as_str()))
                .cloned()
                .collect()
        };

        let commands = self.filtered_commands(&q);
        let scopes = scope_commands(&self.projects, &q);
        PaletteGroups {
            path_notes,
            content_hits,
            commands,
            scopes,
            command_mode,
            query: q,
        }
    }

    pub(crate) fn show_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_palette_with("", window, cx);
    }

    pub(crate) fn show_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_palette_with("", window, cx);
    }

    fn show_palette_with(&mut self, initial: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        self.quick_open = Some(QuickOpen::default());
        self.query_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn hide_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_open = None;
        if !self.settings_open && self.view != ViewMode::Preview {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    /// 在背景讀檔與查詢全文索引，避免打字時卡住介面
    pub(crate) fn run_search(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.quick_open else {
            return;
        };
        let query = self.query_input.read(cx).value().to_string();
        let trimmed = query.trim();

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
        let Some(vault) = self.vault.clone() else {
            panel.hits.clear();
            panel.searching = false;
            panel.search_error = None;
            panel.task = None;
            cx.notify();
            return;
        };

        let index = self.index.clone();
        let query_owned = trimmed.to_owned();
        // 限定專案時多取一些再篩選（本機沒有請求次數限制）
        let members = self.projects.members();
        let wanted = if members.is_some() { LIMIT * 20 } else { LIMIT };
        panel.hits.clear();
        panel.searching = true;
        panel.search_error = None;

        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let result = cx
                .background_executor()
                .spawn(async move {
                    let root = vault.root().to_path_buf();
                    let rows = panels::with_index(&index, &root, |index| {
                        index.search(&query_owned, &panels::everything(), wanted)
                    })?;
                    Some(
                        rows.into_iter()
                            .filter(|row| members.as_ref().is_none_or(|m| m.contains(&row.path)))
                            .take(LIMIT)
                            .map(|row| {
                                let path = root.join(&row.path);
                                let content = std::fs::read_to_string(&path).unwrap_or_default();
                                let body = &content[frontmatter::parse(&content).1..];
                                LocalHit {
                                    snippet: tokenize::snippet(body, &query_owned),
                                    name: row.path,
                                    path,
                                    conflict_of: row.conflict_of,
                                }
                            })
                            .collect(),
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(panel) = &mut this.quick_open
                    && panel.search_seq == seq
                {
                    panel.searching = false;
                    match result {
                        Some(hits) => {
                            panel.hits = hits;
                            panel.search_error = None;
                        }
                        None => {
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

    fn palette_count(&self, cx: &App) -> usize {
        let groups = self.palette_groups(cx);
        groups.path_notes.len()
            + groups.content_hits.len()
            + groups.commands.len()
            + groups.scopes.len()
    }

    pub(crate) fn move_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.palette_count(cx) as isize;
        if let Some(panel) = &mut self.quick_open
            && count > 0
        {
            panel.selected = (panel.selected as isize + step).rem_euclid(count) as usize;
            cx.notify();
        }
    }

    pub(crate) fn open_hit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let groups = self.palette_groups(cx);
        let note_count = groups.path_notes.len() + groups.content_hits.len();
        if index < note_count {
            let hit = if index < groups.path_notes.len() {
                &groups.path_notes[index]
            } else {
                &groups.content_hits[index - groups.path_notes.len()]
            };
            let path = hit.path.clone();
            if self.ready_to_switch(window, cx) {
                self.hide_quick_open(window, cx);
                self.reveal(&path);
                self.load(&path, window, cx);
            }
        } else if let Some(cmd) = groups.commands.get(index - note_count) {
            let run = cmd.run;
            self.hide_quick_open(window, cx);
            run(self, window, cx);
        } else if let Some((scope, _, _)) = groups
            .scopes
            .get(index - note_count - groups.commands.len())
        {
            let scope = scope.clone();
            self.hide_quick_open(window, cx);
            self.set_project_scope(scope, window, cx);
        }
    }

    pub(crate) fn quick_open_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let panel = self.quick_open.as_ref()?;
        let pal = palette(cx);
        let groups = self.palette_groups(cx);
        let total = groups.path_notes.len()
            + groups.content_hits.len()
            + groups.commands.len()
            + groups.scopes.len();

        let mut list_content: Vec<AnyElement> = Vec::new();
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

        let render_note_row = |id_prefix: &'static str,
                               index: usize,
                               hit: &LocalHit,
                               icon_path: &'static str| {
            let active = index == panel.selected;
            let snippet = if id_prefix == "content-hit" {
                format_snippet(hit.conflict_of.as_deref(), &hit.snippet)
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
                .when(active, |row| row.bg(pal.bg_active))
                .when(!active, |row| row.hover(|h| h.bg(pal.bg_hover)))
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
                                .child(hit.name.clone()),
                        )
                        .when(!snippet.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .child(snippet),
                            )
                        }),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.open_hit(index, window, cx)))
                .into_any_element()
        };

        if !groups.path_notes.is_empty() {
            list_content.push(group_header(if groups.query.is_empty() {
                "筆記"
            } else {
                "檔名／路徑符合"
            }));
            for hit in &groups.path_notes {
                list_content.push(render_note_row(
                    "path-hit",
                    cursor,
                    hit,
                    "icons/file-text.svg",
                ));
                cursor += 1;
            }
        }

        if !groups.command_mode && !groups.query.is_empty() {
            let show_content_group =
                !groups.content_hits.is_empty() || panel.searching || panel.search_error.is_some();
            if show_content_group {
                list_content.push(group_header("內文命中"));
            }
            for hit in &groups.content_hits {
                list_content.push(render_note_row(
                    "content-hit",
                    cursor,
                    hit,
                    "icons/search.svg",
                ));
                cursor += 1;
            }
            if panel.searching && groups.content_hits.is_empty() {
                list_content.push(
                    div()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child("搜尋內文中…")
                        .into_any_element(),
                );
            } else if let Some(err) = &panel.search_error {
                list_content.push(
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

        if !groups.commands.is_empty() {
            list_content.push(group_header("指令"));
            for cmd in &groups.commands {
                let index = cursor;
                cursor += 1;
                let active = index == panel.selected;
                list_content.push(
                    div()
                        .id(("cmd-hit", index))
                        .flex()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |row| row.bg(pal.bg_active))
                        .when(!active, |row| row.hover(|h| h.bg(pal.bg_hover)))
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
                                .gap(px(1.))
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
                        .when_some(cmd.shortcut, |row, sc| row.child(ui::kbd_chip(sc, &pal)))
                        .on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.open_hit(index, window, cx)
                            }),
                        )
                        .into_any_element(),
                );
            }
        }

        if !groups.scopes.is_empty() {
            list_content.push(group_header("切換專案"));
            for (scope, label, detail) in &groups.scopes {
                let index = cursor;
                cursor += 1;
                list_content.push(scope_row(
                    index,
                    index == panel.selected,
                    *scope == self.projects.scope,
                    label,
                    detail,
                    &pal,
                    cx.listener(move |this, _, window, cx| this.open_hit(index, window, cx)),
                ));
            }
        }

        if list_content.is_empty() && total == 0 {
            list_content.push(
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
                .id("quick-open-backdrop")
                .key_context("QuickOpen")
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
                        .id("quick-open-dialog")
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
                                .when(!groups.command_mode, |row| {
                                    row.child(
                                        Button::new("switch-to-commands")
                                            .ghost()
                                            .xsmall()
                                            .label("> 指令")
                                            .tooltip("切換至指令模式")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.query_input.update(cx, |input, cx| {
                                                    input.set_value(">", window, cx);
                                                    input.focus(window, cx);
                                                });
                                                this.run_search(cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("close-quick-open")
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
                                .id("quick-open-list")
                                .max_h(px(360.))
                                .overflow_y_scroll()
                                .p_2()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .children(list_content),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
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
}
