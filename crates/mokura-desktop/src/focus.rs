//! 專注模式與打字機模式（E30、T37、DL-073）。只改畫面，不改文件內容。
//!
//! - 專注模式：目前段落（`mokura_core::assist::paragraph_at`）以外的文字淡化，並收起側欄；
//!   關閉時側欄回到開啟前的狀態。
//! - 打字機模式：游標移動或打字後把游標行捲到編輯區中段；輸入法組字中不捲動。
//!
//! 兩者各自開關，記在本機設定檔（`Config::focus_mode`、`Config::typewriter_mode`）。
//! Web 版 `focus.ts` 行為相同。

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::input::{EditorState, TextDecoration, TextDecorationCollection};
use gpui_kit::*;

use mokura_core::assist::paragraph_at;

use crate::assist::EditAssist;
use crate::config::Config;
use crate::remote::RemoteWorkspace;
use crate::workspace::Workspace;

/// 淡化的程度（GPUI `fade_out`：0 不變，1 完全透明）
const FADE: f32 = 0.6;

/// 等編輯區排版好新游標再置中（約兩幀）
pub const CENTER_DELAY: Duration = Duration::from_millis(32);

pub struct Writing {
    pub focus: bool,
    pub typewriter: bool,
    config_path: Option<PathBuf>,
    dim: Option<TextDecorationCollection>,
    /// 專注模式開啟前側欄是否開著
    sidebar_before: Option<bool>,
    /// 排定的置中；新的移動取代舊的
    centering: Option<Task<()>>,
}

impl Writing {
    /// `config_path` 為 `None` 時不讀寫設定（測試）
    pub fn load(config_path: Option<PathBuf>) -> Self {
        let config = config_path.as_deref().map(Config::load).unwrap_or_default();
        Self {
            focus: config.focus_mode,
            typewriter: config.typewriter_mode,
            config_path,
            dim: None,
            sidebar_before: None,
            centering: None,
        }
    }

    fn save(&self) {
        let Some(path) = &self.config_path else {
            return;
        };
        let mut config = Config::load(path);
        config.focus_mode = self.focus;
        config.typewriter_mode = self.typewriter;
        if let Err(error) = config.save(path) {
            tracing::warn!("無法寫入設定：{error}");
        }
    }

    /// 依游標更新淡化範圍
    pub fn update_dim(&mut self, editor: &Entity<EditorState>, cx: &mut App) {
        if !self.focus {
            if let Some(dim) = &self.dim {
                dim.clear(cx);
            }
            return;
        }
        let (text, cursor) = {
            let editor = editor.read(cx);
            (editor.value(), editor.cursor())
        };
        let keep = paragraph_at(&text, cursor.min(text.len()));
        let style = HighlightStyle {
            fade_out: Some(FADE),
            ..HighlightStyle::default()
        };
        let mut ranges = Vec::new();
        if keep.start > 0 {
            ranges.push(TextDecoration::new(0..keep.start, style));
        }
        if keep.end < text.len() {
            ranges.push(TextDecoration::new(keep.end..text.len(), style));
        }
        match &self.dim {
            Some(dim) => dim.set(ranges, cx),
            None => {
                let dim = editor.update(cx, |editor, cx| {
                    editor.create_decorations_collection(ranges, cx)
                });
                self.dim = Some(dim);
            }
        }
    }

    /// 打字機模式：把游標行捲到中段。須在編輯區排版好新游標之後呼叫。
    pub fn center(&self, editor: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
        if !self.typewriter {
            return;
        }
        let state = editor.read(cx);
        if state.is_composing() || !state.selected_range().is_empty() {
            return;
        }
        let cursor = state.cursor();
        let (Some(caret), view) = (
            state.range_to_bounds(&(cursor..cursor)),
            state.input_bounds(),
        ) else {
            return;
        };
        let height = f32::from(view.size.height);
        let line = f32::from(caret.size.height).max(1.0);
        if height <= line {
            return;
        }
        let delta = f32::from(caret.center().y - view.center().y);
        // 最後幾行也要能捲到中段
        let rows = (height / line / 2.0) as usize;
        editor.update(cx, |editor, cx| {
            editor.set_scroll_beyond_last_line(Some(rows), window, cx);
            if delta.abs() >= 1.0 {
                editor.scroll_by_y_f64(-f64::from(delta), cx);
            }
        });
    }
}

impl EditAssist {
    /// 游標或文字改變後：更新淡化，並在下一幀置中游標行
    pub(crate) fn after_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor().clone();
        self.writing.update_dim(&editor, cx);
        if self.writing.typewriter {
            self.writing.centering = Some(cx.spawn_in(window, async move |this, cx| {
                cx.background_executor().timer(CENTER_DELAY).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    let editor = this.editor().clone();
                    this.writing.center(&editor, window, cx);
                });
            }));
        }
    }

    fn set_typewriter(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.writing.typewriter = on;
        self.writing.save();
        if !on {
            self.editor().update(cx, |editor, cx| {
                editor.set_scroll_beyond_last_line(None, window, cx);
            });
        }
        self.after_move(window, cx);
        cx.notify();
    }

    /// 回傳側欄應有的狀態
    fn set_focus(
        &mut self,
        on: bool,
        sidebar: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.writing.focus = on;
        self.writing.save();
        self.after_move(window, cx);
        cx.notify();
        if on {
            self.writing.sidebar_before = Some(sidebar);
            false
        } else {
            self.writing.sidebar_before.take().unwrap_or(sidebar)
        }
    }
}

/// 掛有編輯輔助與側欄的畫面
pub trait Host: Sized + 'static {
    fn assist(&self) -> &Entity<EditAssist>;
    fn sidebar(&mut self) -> &mut bool;
}

impl Host for Workspace {
    fn assist(&self) -> &Entity<EditAssist> {
        &self.assist
    }
    fn sidebar(&mut self) -> &mut bool {
        &mut self.sidebar_open
    }
}

impl Host for RemoteWorkspace {
    fn assist(&self) -> &Entity<EditAssist> {
        &self.assist
    }
    fn sidebar(&mut self) -> &mut bool {
        &mut self.sidebar_open
    }
}

/// 啟動時套用上次的專注模式（收起側欄）
pub fn restore<H: Host>(host: &mut H, cx: &mut App) {
    let sidebar = *host.sidebar();
    let focus = host.assist().update(cx, |assist, _| {
        if assist.writing.focus {
            assist.writing.sidebar_before = Some(sidebar);
        }
        assist.writing.focus
    });
    if focus {
        *host.sidebar() = false;
    }
}

pub fn toggle_focus<H: Host>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    let sidebar = *host.sidebar();
    let next = host.assist().update(cx, |assist, cx| {
        let on = !assist.writing.focus;
        assist.set_focus(on, sidebar, window, cx)
    });
    *host.sidebar() = next;
    cx.notify();
}

pub fn toggle_typewriter<H: Host>(host: &mut H, window: &mut Window, cx: &mut Context<H>) {
    host.assist().update(cx, |assist, cx| {
        let on = !assist.writing.typewriter;
        assist.set_typewriter(on, window, cx);
    });
    cx.notify();
}
