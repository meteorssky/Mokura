//! 左側檔案樹與其上的新增、改名、移動、刪除（E1）。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::tree::{TreeEntry, TreeItem, tree};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use mokura_core::vault::{Entry, VaultError};

use crate::theme::palette;
use crate::ui;
use crate::workspace::Workspace;

/// 側欄上方名稱輸入框正在做的事
#[derive(Clone)]
pub enum NameAction {
    NewNote(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
}

impl NameAction {
    fn label(&self) -> &'static str {
        match self {
            Self::NewNote(_) => "新筆記名稱（Enter 確認）",
            Self::NewFolder(_) => "新資料夾名稱（Enter 確認）",
            Self::Rename(_) => "新名稱（Enter 確認）",
        }
    }
}

/// 右鍵選單項目要執行的動作
type MenuRun = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;

pub fn id_of(path: &Path) -> SharedString {
    path.to_string_lossy().into_owned().into()
}

pub(crate) fn render_tree_item(
    index: usize,
    entry: &TreeEntry,
    selected: bool,
    cx: &App,
) -> ListItem {
    let pal = palette(cx);
    let indent = px(8. + 14. * entry.depth() as f32);
    if entry.item().is_disabled() {
        return ListItem::new(index)
            .disabled(true)
            .pl(indent + px(18.))
            .child(
                div()
                    .text_xs()
                    .text_color(pal.text_muted)
                    .child(entry.item().label.clone()),
            );
    }

    let is_folder = entry.is_folder();
    let is_expanded = entry.is_expanded();
    let icon_color = if selected && !is_folder {
        pal.accent
    } else {
        pal.text_muted
    };
    let label_color = if selected && !is_folder {
        pal.text_primary
    } else if is_folder {
        pal.text_secondary
    } else {
        pal.text_primary
    };

    let row = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .w_full()
        .min_w_0()
        .py(px(2.))
        .when(is_folder, |r| {
            r.child(ui::icon(
                if is_expanded {
                    "icons/chevron-down.svg"
                } else {
                    "icons/chevron-right.svg"
                },
                px(13.),
                pal.text_muted,
            ))
            .child(ui::icon(
                if is_expanded {
                    "icons/folder-open.svg"
                } else {
                    "icons/folder.svg"
                },
                px(14.),
                pal.text_muted,
            ))
        })
        .when(!is_folder, |r| {
            r.pl(px(17.))
                .child(ui::icon("icons/file-text.svg", px(14.), icon_color))
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_sm()
                .text_color(label_color)
                .font_weight(if selected && !is_folder {
                    FontWeight::SEMIBOLD
                } else if is_folder {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .child(entry.item().label.clone()),
        );

    ListItem::new(index)
        .selected(selected)
        .pl(indent)
        .pr_2()
        .rounded(px(6.))
        .when(selected && !is_folder, |item| {
            item.bg(pal.bg_active)
                .border_l(px(3.))
                .border_color(pal.accent)
        })
        .child(row)
}

pub(crate) fn tree_items(entries: &[Entry], expanded: &HashSet<PathBuf>) -> Vec<TreeItem> {
    entries
        .iter()
        .map(|entry| match &entry.children {
            Some(children) => {
                // 空資料夾也要有子項目，樹狀元件才會當它是資料夾
                let mut items = tree_items(children, expanded);
                if items.is_empty() {
                    let id = format!("{}\u{0}empty", entry.path.display());
                    items.push(TreeItem::new(id, "（空）").disabled(true));
                }
                TreeItem::new(id_of(&entry.path), entry.name.clone())
                    .expanded(expanded.contains(&entry.path))
                    .children(items)
            }
            None => TreeItem::new(id_of(&entry.path), entry.name.clone()),
        })
        .collect()
}

impl Workspace {
    /// 重建樹狀清單，保留展開狀態並選取目前的檔案
    pub(crate) fn rebuild_tree(&mut self, cx: &mut Context<Self>) {
        // 只列目前專案範圍內的筆記（W14）
        let items = match (self.projects.members(), &self.vault) {
            (Some(members), Some(vault)) => tree_items(
                &crate::projects::filter_entries(&self.entries, vault.root(), &members),
                &self.expanded,
            ),
            _ => tree_items(&self.entries, &self.expanded),
        };
        let current = self.document_path().map(|path| id_of(&path));
        self.tree.update(cx, |tree, cx| {
            tree.set_items(items, cx);
            let index = current.and_then(|id| tree.index_of(&id));
            tree.set_selected_index(index, cx);
        });
    }

    /// 新項目要放在哪個資料夾：選取的資料夾，或選取檔案的所在資料夾
    fn target_dir(&self, cx: &App) -> Option<PathBuf> {
        let vault = self.vault.as_ref()?;
        let selected = self
            .tree
            .read(cx)
            .selected_item()
            .map(|item| PathBuf::from(item.id.to_string()))
            .or_else(|| self.document_path());
        let dir = match selected {
            Some(path) if path.is_dir() => path,
            Some(path) => path.parent().map(Path::to_path_buf).unwrap_or_default(),
            None => vault.root().to_path_buf(),
        };
        Some(if vault.contains(&dir) {
            dir
        } else {
            vault.root().to_path_buf()
        })
    }

    pub(crate) fn ask_name(
        &mut self,
        action: NameAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match &action {
            NameAction::Rename(path) => path
                .file_stem()
                .filter(|_| path.is_file())
                .or_else(|| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.naming = Some(action);
        self.name_input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn ask_new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dir) = self.target_dir(cx) {
            self.ask_name(NameAction::NewNote(dir), window, cx);
        }
    }

    pub(crate) fn ask_rename_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self
            .tree
            .read(cx)
            .selected_item()
            .map(|item| PathBuf::from(item.id.to_string()))
            .or_else(|| self.document_path());
        if let Some(path) = selected
            && self.vault.as_ref().is_some_and(|v| v.contains(&path))
        {
            self.ask_name(NameAction::Rename(path), window, cx);
        }
    }

    pub(crate) fn cancel_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.naming = None;
        self.focus_editor(window, cx);
        cx.notify();
    }

    pub(crate) fn confirm_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.naming.clone() else {
            return;
        };
        let name = self.name_input.read(cx).value().to_string();
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let result: Result<(), VaultError> = match &action {
            NameAction::NewNote(dir) => {
                if !self.ready_to_switch(window, cx) {
                    return;
                }
                vault.create_note(dir, &name).map(|path| {
                    self.reveal(&path);
                    self.load(&path, window, cx);
                })
            }
            NameAction::NewFolder(dir) => vault.create_folder(dir, &name).map(|path| {
                self.reveal(&path);
            }),
            NameAction::Rename(from) => vault.rename(from, &name).map(|to| {
                self.moved(from, &to, window);
                let changes = self.plan_links(from, &to);
                self.offer_link_update(changes, window, cx);
            }),
        };
        match result {
            Ok(()) => {
                self.naming = None;
                self.focus_editor(window, cx);
            }
            // 保留輸入框讓使用者改名稱
            Err(error) => self.message = Some(error.to_string().into()),
        }
        self.refresh_tree(cx);
        cx.notify();
    }

    /// 展開到看得見該路徑
    pub(crate) fn reveal(&mut self, path: &Path) {
        let mut dir = path.parent();
        while let Some(parent) = dir {
            self.expanded.insert(parent.to_path_buf());
            dir = parent.parent();
        }
    }

    /// 檔案或資料夾換了路徑，讓開啟中的文件跟著走
    fn moved(&mut self, from: &Path, to: &Path, window: &mut Window) {
        if let Some(document) = &mut self.document
            && let Ok(rest) = document.path().strip_prefix(from)
        {
            let path = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            document.relocate(path);
        }
        self.relocate_drafts(from, to);
        if let Some(versions) = &self.versions {
            let _ = versions.relocate(from, to);
        }
        self.expanded = self
            .expanded
            .drain()
            .map(|dir| match dir.strip_prefix(from) {
                Ok(rest) => to.join(rest),
                Err(_) => dir,
            })
            .collect();
        self.reveal(to);
        self.update_title(window);
        self.remember();
    }

    pub(crate) fn move_to_dir(
        &mut self,
        from: &Path,
        dir: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(vault) = self.vault.clone() else {
            return;
        };
        match vault.move_into(from, dir) {
            Ok(to) => {
                self.moved(from, &to, window);
                let changes = self.plan_links(from, &to);
                self.offer_link_update(changes, window, cx);
            }
            Err(error) => self.message = Some(error.to_string().into()),
        }
        self.refresh_tree(cx);
        cx.notify();
    }

    fn pick_destination(&mut self, from: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("移到這裡".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = paths.await
                && let Some(dir) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.move_to_dir(&from, &dir, window, cx)
                });
            }
        })
        .detach();
    }

    pub(crate) fn delete(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let affects_open = self.document_path().is_some_and(|p| p.starts_with(&path));
        // 尚未儲存的修改先寫成草稿，刪除後仍找得回來
        if affects_open && !self.ready_to_switch(window, cx) {
            return;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let detail = if affects_open && self.has_unsaved() {
            Some("回收筒裡是上次儲存的版本；尚未儲存的修改留在本機草稿。")
        } else {
            path.is_dir().then_some("資料夾內的所有檔案會一起移過去。")
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("把「{name}」移到資源回收筒？"),
            detail,
            &["取消", "移到資源回收筒"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(1) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let affects_open = this.document_path().is_some_and(|p| p.starts_with(&path));
                // 確認期間又打了字就再寫一次草稿，寫不了則不刪
                if affects_open && !this.ready_to_switch(window, cx) {
                    return;
                }
                let Some(vault) = this.vault.clone() else {
                    return;
                };
                match vault.delete(&path) {
                    Ok(()) if affects_open => this.close_document(window, cx),
                    Ok(()) => {}
                    Err(error) => this.message = Some(format!("刪除失敗：{error}").into()),
                }
                this.refresh_tree(cx);
                cx.notify();
            });
        })
        .detach();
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
        collect(&self.entries, &mut folders);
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

    pub(crate) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let pal = palette(cx);
        let title = self
            .vault
            .as_ref()
            .and_then(|v| v.root().file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "尚未開啟資料夾".into());
        let has_vault = self.vault.is_some();
        let empty_vault = has_vault && self.entries.is_empty();
        let scope_empty = match (self.projects.members(), &self.vault) {
            (Some(members), Some(vault)) => {
                crate::projects::filter_entries(&self.entries, vault.root(), &members).is_empty()
            }
            _ => false,
        };
        let workspace = cx.entity().downgrade();
        let menu_workspace = workspace.clone();
        let root = self.vault.as_ref().map(|v| v.root().to_path_buf());

        let files = tree(&self.tree, |index, entry, selected, _, cx| {
            render_tree_item(index, entry, selected, cx)
        })
        .context_menu(move |_, entry, mut menu, _, _| {
            let path = PathBuf::from(entry.item().id.to_string());
            let dir = if entry.is_folder() {
                path.clone()
            } else {
                path.parent().map(Path::to_path_buf).unwrap_or_default()
            };
            let item = |label: &'static str, icon_path: &'static str, run: MenuRun| {
                let workspace = menu_workspace.clone();
                PopupMenuItem::new(label)
                    .icon(gpui_kit::component::Icon::default().path(icon_path))
                    .on_click(move |_, window, cx| {
                        let _ = workspace.update(cx, |this, cx| run(this, window, cx));
                    })
            };
            let (d1, d2) = (dir.clone(), dir);
            let (p1, p2, p3) = (path.clone(), path.clone(), path);
            menu = menu
                .item(item(
                    "新增筆記",
                    "icons/plus.svg",
                    Box::new(move |t, w, cx| t.ask_name(NameAction::NewNote(d1.clone()), w, cx)),
                ))
                .item(item(
                    "新增資料夾",
                    "icons/folder.svg",
                    Box::new(move |t, w, cx| t.ask_name(NameAction::NewFolder(d2.clone()), w, cx)),
                ))
                .separator()
                .item(item(
                    "改名（F2）",
                    "icons/replace.svg",
                    Box::new(move |t, w, cx| t.ask_name(NameAction::Rename(p1.clone()), w, cx)),
                ))
                .item(item(
                    "移動到…",
                    "icons/folder-open.svg",
                    Box::new(move |t, w, cx| t.pick_destination(p2.clone(), w, cx)),
                ))
                .item(
                    item(
                        "移到資源回收筒",
                        "icons/delete.svg",
                        Box::new(move |t, w, cx| t.delete(p3.clone(), w, cx)),
                    )
                    .danger(),
                );
            menu
        });

        div()
            .id("local-sidebar")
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
                        "local-search-trigger",
                        &pal,
                        cx.listener(|this, _, window, cx| this.show_command_palette(window, cx)),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(pal.border_subtle)
                    .child(ui::icon("icons/hard-drive.svg", px(14.), pal.text_muted))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_secondary)
                            .child(title),
                    )
                    .when(has_vault, |row| {
                        let (r1, r2) = (root.clone(), root.clone());
                        row.child(
                            Button::new("toggle-folders")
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
                            Button::new("add-note")
                                .ghost()
                                .xsmall()
                                .icon(ui::icon("icons/plus.svg", px(13.), pal.text_muted))
                                .tooltip("新增筆記（Alt+N）")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let dir = this.target_dir(cx).or_else(|| r1.clone());
                                    if let Some(dir) = dir {
                                        this.ask_name(NameAction::NewNote(dir), window, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new("add-folder")
                                .ghost()
                                .xsmall()
                                .icon(ui::icon("icons/folder.svg", px(13.), pal.text_muted))
                                .tooltip("新增資料夾")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let dir = this.target_dir(cx).or_else(|| r2.clone());
                                    if let Some(dir) = dir {
                                        this.ask_name(NameAction::NewFolder(dir), window, cx);
                                    }
                                })),
                        )
                    }),
            )
            .when_some(self.naming.as_ref(), |column, action| {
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
                                .child(action.label()),
                        )
                        .child(Input::new(&self.name_input).small())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap_1()
                                .child(
                                    Button::new("cancel-name")
                                        .ghost()
                                        .xsmall()
                                        .label("取消（Esc）")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.cancel_name(window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("confirm-name")
                                        .primary()
                                        .xsmall()
                                        .label("確定")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.confirm_name(window, cx)
                                        })),
                                ),
                        ),
                )
            })
            .when(!has_vault, |column| {
                column.child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .p_4()
                        .child(ui::icon("icons/folder-open.svg", px(28.), pal.text_muted))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_primary)
                                .child("尚未開啟筆記資料夾"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("選擇本機資料夾即可瀏覽與搜尋筆記"),
                        )
                        .child(
                            Button::new("sidebar-open-vault")
                                .primary()
                                .small()
                                .label("開啟資料夾")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ask_open_folder(window, cx);
                                })),
                        ),
                )
            })
            .when(empty_vault, |column| {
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
                                .child("此資料夾還沒有 Markdown 筆記"),
                        )
                        .child(
                            Button::new("sidebar-first-note")
                                .primary()
                                .small()
                                .label("建立第一篇筆記")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ask_new_note(window, cx);
                                })),
                        ),
                )
            })
            .when(has_vault, |column| {
                column.children(self.project_selector(cx))
            })
            .when(has_vault && !empty_vault && scope_empty, |column| {
                column.child(crate::projects::empty_scope(
                    &pal,
                    cx.listener(|this, _, window, cx| {
                        this.set_project_scope(crate::projects::Scope::All, window, cx)
                    }),
                ))
            })
            .when(has_vault && !empty_vault && !scope_empty, |column| {
                column.child(div().flex_1().min_h_0().p_1().child(files))
            })
    }
}
