//! 本機模式的導覽與紀錄：大綱與反向連結（E16、E17）、版本紀錄（E13）、改名後更新連結（E15）。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Position;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use mokura_core::index::{Filter, Index};
use mokura_core::rewrite::{self, Change};
use mokura_core::versions::{Kind, Version};
use mokura_core::{Format, NotePath, markdown, write_atomic};

use crate::theme::palette;
use crate::ui;
use crate::workspace::Workspace;

/// 目前筆記庫的記憶體索引；換資料夾就重建
pub type SharedIndex = Arc<Mutex<Option<(PathBuf, Index)>>>;

/// 補齊索引後執行查詢。在背景執行緒呼叫。
pub fn with_index<T>(
    shared: &SharedIndex,
    root: &Path,
    work: impl FnOnce(&Index) -> mokura_core::index::Result<T>,
) -> Option<T> {
    let mut guard = shared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.as_ref().is_none_or(|(indexed, _)| indexed != root) {
        *guard = Some((root.to_path_buf(), Index::in_memory().ok()?));
    }
    let (_, index) = guard.as_mut()?;
    index.sync(root).ok()?;
    work(index).ok()
}

/// 本機使用者看得到自己的全部筆記
pub fn everything() -> Filter<'static> {
    Filter {
        include_hidden: true,
        ..Filter::default()
    }
}

#[derive(Default)]
pub struct Info {
    /// 指向目前筆記的筆記
    pub backlinks: Vec<String>,
    task: Option<Task<()>>,
}

pub struct History {
    pub versions: Vec<Version>,
    /// 正在比較的版本與目前內容的差異
    pub detail: String,
}

fn ago(millis: u128) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let seconds = now.saturating_sub(millis) / 1000;
    match seconds {
        0..60 => "剛剛".into(),
        60..3600 => format!("{} 分鐘前", seconds / 60),
        3600..86_400 => format!("{} 小時前", seconds / 3600),
        _ => format!("{} 天前", seconds / 86_400),
    }
}

impl Workspace {
    /// 目前筆記在筆記庫內的相對路徑
    pub(crate) fn relative_path(&self, path: &Path) -> Option<String> {
        let root = self.vault.as_ref()?.root();
        Some(
            path.strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/"),
        )
    }

    /// 記一版本機紀錄；失敗只提示，不影響原本的操作
    pub(crate) fn record(&mut self, path: &Path, kind: Kind, content: &[u8]) {
        if let Some(versions) = &self.versions
            && let Err(error) = versions.add(path, kind, content)
        {
            tracing::error!(%error, "版本紀錄寫入失敗");
            self.message = Some(format!("版本紀錄寫入失敗：{error}").into());
        }
    }

    pub(crate) fn toggle_info(&mut self, cx: &mut Context<Self>) {
        self.info = match self.info.take() {
            Some(_) => None,
            None => Some(Info::default()),
        };
        self.refresh_backlinks(cx);
        cx.notify();
    }

    /// 背景找出指向目前筆記的筆記
    pub(crate) fn refresh_backlinks(&mut self, cx: &mut Context<Self>) {
        if self.info.is_none() {
            return;
        }
        let root = self.vault.as_ref().map(|v| v.root().to_path_buf());
        let target = self
            .document_path()
            .and_then(|path| self.relative_path(&path))
            .and_then(|path| NotePath::parse(&path).ok());
        let (Some(root), Some(target)) = (root, target) else {
            if let Some(info) = &mut self.info {
                info.backlinks.clear();
            }
            return;
        };
        let index = self.index.clone();
        let found = cx.background_executor().spawn(async move {
            with_index(&index, &root, |index| {
                index.backlinks(&target, &everything())
            })
            .unwrap_or_default()
        });
        let task = cx.spawn(async move |this, cx| {
            let rows = found.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(info) = &mut this.info {
                    info.backlinks = rows.into_iter().map(|row| row.path).collect();
                    cx.notify();
                }
            });
        });
        if let Some(info) = &mut self.info {
            info.task = Some(task);
        }
    }

    /// 大綱：（層級, 標題, 行號）
    pub(crate) fn headings(&self, cx: &App) -> Vec<(u8, String, u32)> {
        let text = self.editor.read(cx).value();
        markdown::outline(&text)
            .into_iter()
            .map(|heading| {
                let line = text[..heading.range.start].matches('\n').count() as u32;
                (heading.level, heading.title, line)
            })
            .collect()
    }

    pub(crate) fn go_to_line(&mut self, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.set_cursor_position(Position { line, character: 0 }, window, cx);
        });
    }

    fn open_relative(&mut self, relative: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.vault.as_ref().map(|v| v.root().join(relative)) else {
            return;
        };
        if self.ready_to_switch(window, cx) {
            self.reveal(&path);
            self.load(&path, window, cx);
        }
    }

    pub(crate) fn info_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let info = self.info.as_ref()?;
        let pal = palette(cx);
        let headings = self.headings(cx);
        let has_headings = !headings.is_empty();
        let outline = headings
            .into_iter()
            .enumerate()
            .map(|(index, (level, title, line))| {
                div()
                    .id(("heading", index))
                    .pl(px(8. * f32::from(level.saturating_sub(1)) + 8.))
                    .pr_2()
                    .py(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(pal.text_primary)
                    .hover(|s| s.bg(pal.bg_hover))
                    .child(title)
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.go_to_line(line, window, cx)),
                    )
            });
        let links = info.backlinks.iter().enumerate().map(|(index, path)| {
            let path = path.clone();
            div()
                .id(("backlink", index))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py(px(6.))
                .rounded(px(6.))
                .border_1()
                .border_color(pal.border_subtle)
                .bg(pal.bg_surface)
                .cursor_pointer()
                .text_xs()
                .text_color(pal.text_primary)
                .hover(|s| s.bg(pal.bg_hover))
                .child(ui::icon("icons/file-text.svg", px(13.), pal.accent))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(path.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_relative(&path, window, cx);
                }))
        });

        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_muted)
                            .child("大綱"),
                    )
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
                    .children(outline),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_muted)
                            .child("反向連結"),
                    )
                    .when(info.backlinks.is_empty(), |this| {
                        this.child(
                            div()
                                .p_3()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(pal.border_subtle)
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("沒有其他筆記連向這裡"),
                        )
                    })
                    .children(links),
            );

        Some(ui::side_panel_shell(
            "大綱與反向連結",
            px(280.),
            &pal,
            cx.listener(|this, _, _, cx| {
                this.info = None;
                cx.notify();
            }),
            body,
        ))
    }

    pub(crate) fn show_history(&mut self, cx: &mut Context<Self>) {
        let (Some(versions), Some(path)) = (&self.versions, self.document_path()) else {
            self.message = Some("先開啟一篇筆記".into());
            cx.notify();
            return;
        };
        self.history = Some(History {
            versions: versions.list(&path),
            detail: String::new(),
        });
        cx.notify();
    }

    fn version_text(&self, index: usize) -> Option<String> {
        let version = self.history.as_ref()?.versions.get(index)?;
        let bytes = std::fs::read(&version.file).ok()?;
        let content = String::from_utf8(bytes).ok()?;
        Some(Format::decode(&content).1)
    }

    pub(crate) fn compare_version(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(old) = self.version_text(index) else {
            return;
        };
        let detail = crate::remote::changes(&old, &self.editor.read(cx).value());
        if let Some(history) = &mut self.history {
            history.detail = detail;
        }
        cx.notify();
    }

    /// 還原成編輯中的內容（可復原），要按儲存才寫入筆記
    pub(crate) fn restore_version(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.version_text(index) else {
            return;
        };
        self.history = None;
        self.editor
            .update(cx, |editor, cx| editor.replace_all(text, window, cx));
        self.message = Some("已載入舊版本到編輯區；按 Ctrl+S 才寫入，Ctrl+Z 可取消。".into());
        cx.notify();
    }

    pub(crate) fn history_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let history = self.history.as_ref()?;
        let pal = palette(cx);
        let rows = history.versions.iter().enumerate().map(|(index, version)| {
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
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_primary)
                                .child(ago(version.time)),
                        )
                        .child(
                            div()
                                .px(px(7.))
                                .py(px(1.))
                                .rounded_full()
                                .border_1()
                                .border_color(pal.border_subtle)
                                .bg(pal.bg_subtle)
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(version.kind.label()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_1()
                        .child(
                            Button::new(("compare", index))
                                .ghost()
                                .xsmall()
                                .label("比較")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.compare_version(index, cx)
                                })),
                        )
                        .child(
                            Button::new(("restore", index))
                                .primary()
                                .xsmall()
                                .label("載入還原")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.restore_version(index, window, cx);
                                })),
                        ),
                )
        });

        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(history.versions.is_empty(), |this| {
                this.child(
                    div()
                        .p_4()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(pal.border_subtle)
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child("這篇還沒有本機版本紀錄。儲存或外部更新時會自動保留快照。"),
                )
            })
            .children(rows)
            .when(!history.detail.is_empty(), |this| {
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
                                .child("版本差異"),
                        )
                        .child(ui::diff_block(&history.detail, &pal)),
                )
            });

        let width = if history.detail.is_empty() {
            px(320.)
        } else {
            px(400.)
        };

        Some(ui::side_panel_shell(
            "本機版本紀錄",
            width,
            &pal,
            cx.listener(|this, _, _, cx| {
                this.history = None;
                cx.notify();
            }),
            body,
        ))
    }

    pub(crate) fn right_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(panel) = self.history_panel(cx) {
            return Some(panel.into_any_element());
        }
        self.info_panel(cx).map(IntoElement::into_any_element)
    }

    /// 檔案或資料夾已搬到 `to`：算出哪些筆記的連結需要跟著改
    pub(crate) fn plan_links(&self, from: &Path, to: &Path) -> Vec<Change> {
        let Some(vault) = &self.vault else {
            return Vec::new();
        };
        let (Some(old), Some(new)) = (self.relative_path(from), self.relative_path(to)) else {
            return Vec::new();
        };
        let moves: Vec<(String, String)> = if to.is_dir() {
            let prefix = format!("{new}/");
            vault
                .notes()
                .unwrap_or_default()
                .iter()
                .filter_map(|note| self.relative_path(note))
                .filter_map(|note| {
                    let rest = note.strip_prefix(&prefix)?.to_owned();
                    Some((format!("{old}/{rest}"), note))
                })
                .collect()
        } else {
            vec![(old, new)]
        };
        rewrite::plan_applied(vault.root(), &moves).unwrap_or_default()
    }

    /// 改名完成後詢問是否更新連結（E15）
    pub(crate) fn offer_link_update(
        &mut self,
        changes: Vec<Change>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if changes.is_empty() {
            return;
        }
        let list: Vec<&str> = changes.iter().take(12).map(|c| c.to.as_str()).collect();
        let more = changes.len().saturating_sub(list.len());
        let mut detail = list.join("\n");
        if more > 0 {
            detail.push_str(&format!("\n…另外 {more} 篇"));
        }
        let answer = window.prompt(
            PromptLevel::Info,
            &format!("更新 {} 篇筆記中的連結？", changes.len()),
            Some(&detail),
            &["不更新", "更新連結"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.apply_links(changes, window, cx);
                });
            }
        })
        .detach();
    }

    fn apply_links(&mut self, changes: Vec<Change>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.vault.as_ref().map(|v| v.root().to_path_buf()) else {
            return;
        };
        let open = self.document_path();
        let mut skipped = Vec::new();
        for change in changes {
            let path = root.join(&change.to);
            // 正在編輯且有未存內容的那篇不動，避免兩邊分歧
            if open.as_deref() == Some(path.as_path()) && self.has_unsaved() {
                skipped.push(change.to);
                continue;
            }
            if let Ok(old) = std::fs::read(&path) {
                self.record(&path, Kind::BeforeSave, &old);
            }
            if let Err(error) = write_atomic(&path, change.content.as_bytes()) {
                tracing::error!(%error, "改名後更新連結失敗");
                self.message = Some(format!("{} 更新失敗：{error}", change.to).into());
                skipped.push(change.to);
            }
        }
        if !skipped.is_empty() {
            self.message = Some(format!("以下筆記的連結沒有更新：{}", skipped.join("、")).into());
        }
        self.check_disk(window, cx);
        cx.notify();
    }
}
