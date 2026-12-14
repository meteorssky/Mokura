//! 本機資料夾模式與連線模式共用的介面元件、狀態膠囊、工具列分組與快捷鍵說明。

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::ThemePref;
use crate::theme::{Palette, Tone};
use gpui_kit::component::input::EditorState;
use mokura_core::format::{self, FormatKind};

/// 比照 Web 與 HackMD 的三種檢視模式
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ViewMode {
    Edit,
    Both,
    Preview,
}

/// 視窗寬度分級：確保視窗縮小時工具列不裁切主要按鈕
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResponsiveTier {
    /// `>= 1080px`：完整工具列
    Wide,
    /// `740px..1080px`：次要功能收納至「⋯ 更多」，主題維持單一按鈕
    Compact,
    /// `< 740px`：只保留最核心動作與「⋯ 更多」，確保不水平溢出
    Narrow,
}

impl ResponsiveTier {
    pub fn from_width(width: Pixels) -> Self {
        if width >= px(1080.) {
            Self::Wide
        } else if width >= px(740.) {
            Self::Compact
        } else {
            Self::Narrow
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusKind {
    Saved,
    Dirty,
    Conflict,
    External,
    Offline,
    Saving,
    Idle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoticeKind {
    Info,
    Success,
    Warn,
    Error,
}

pub fn classify_notice(message: &str) -> NoticeKind {
    if message.contains("失敗")
        || message.contains("無法")
        || message.contains("衝突")
        || message.contains("不開啟")
        || message.contains("只能開啟")
        || message.contains("已存在")
        || message.contains("失效")
        || message.contains("遺失")
    {
        NoticeKind::Error
    } else if message.contains("未儲存")
        || message.contains("外部")
        || message.contains("連不到")
        || message.contains("舊版本")
        || message.contains("另存新檔")
        || message.contains("別處")
    {
        NoticeKind::Warn
    } else if message.contains("已接受")
        || message.contains("已更新")
        || message.contains("已儲存")
        || message.contains("已載入")
    {
        NoticeKind::Success
    } else {
        NoticeKind::Info
    }
}

pub fn icon(path: &'static str, size: Pixels, color: Hsla) -> Icon {
    Icon::default().path(path).w(size).h(size).text_color(color)
}

pub fn brand_logo(size: Pixels) -> Img {
    img("icons/mokura-logo.png")
        .w(size)
        .h(size)
        .object_fit(ObjectFit::Contain)
}

/// 鍵盤快捷鍵標籤（如 `Ctrl+K`）
pub fn kbd_chip(label: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(5.))
        .border_1()
        .border_color(pal.border_strong)
        .bg(pal.bg_subtle)
        .text_color(pal.text_secondary)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

/// 狀態膠囊（色彩 + 圖示 + 文字三合一，WCAG AA 對比）
pub fn status_pill(
    id: &'static str,
    kind: StatusKind,
    label: impl Into<SharedString>,
    pal: &Palette,
) -> Stateful<Div> {
    let (tone, icon_path): (Tone, &'static str) = match kind {
        StatusKind::Saved => (pal.saved, "icons/circle-check.svg"),
        StatusKind::Dirty => (pal.dirty, "icons/triangle-alert.svg"),
        StatusKind::Conflict | StatusKind::External => (pal.conflict, "icons/triangle-alert.svg"),
        StatusKind::Offline => (pal.offline, "icons/ban.svg"),
        StatusKind::Saving => (pal.info, "icons/refresh-cw.svg"),
        StatusKind::Idle => (pal.idle, "icons/file-text.svg"),
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(10.))
        .py(px(2.))
        .rounded_full()
        .border_1()
        .border_color(tone.border)
        .bg(tone.bg)
        .text_color(tone.fg)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(icon(icon_path, px(13.), tone.fg))
        .child(label.into())
}

/// 可關閉的語意通知橫幅
pub fn notice_banner(
    message: SharedString,
    pal: &Palette,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let kind = classify_notice(message.as_ref());
    let (tone, icon_path) = match kind {
        NoticeKind::Info => (pal.info, "icons/info.svg"),
        NoticeKind::Success => (pal.saved, "icons/circle-check.svg"),
        NoticeKind::Warn => (pal.dirty, "icons/triangle-alert.svg"),
        NoticeKind::Error => (pal.conflict, "icons/circle-x.svg"),
    };
    div()
        .id("notice-banner")
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py(px(6.))
        .border_b_1()
        .border_color(tone.border)
        .bg(tone.bg)
        .text_color(tone.fg)
        .text_sm()
        .child(icon(icon_path, px(15.), tone.fg))
        .child(div().flex_1().min_w_0().child(message))
        .child(
            div()
                .id("dismiss-notice")
                .flex()
                .items_center()
                .justify_center()
                .w(px(24.))
                .h(px(24.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(pal.bg_hover))
                .on_click(on_close)
                .child(icon("icons/close.svg", px(14.), tone.fg)),
        )
}

/// 筆記脈絡列：顯示目前開啟的筆記路徑與醒目儲存狀態膠囊
pub fn context_bar(
    path: SharedString,
    extra: Option<SharedString>,
    extra_alert: bool,
    status: Stateful<Div>,
    pal: &Palette,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .min_h(px(36.))
        .px_4()
        .py(px(4.))
        .bg(pal.bg_surface)
        .border_b_1()
        .border_color(pal.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(icon("icons/file-text.svg", px(14.), pal.text_muted))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(path),
                )
                .when_some(extra, |row, text| {
                    let tone = if extra_alert { pal.conflict } else { pal.idle };
                    row.child(
                        div()
                            .px(px(8.))
                            .py(px(1.))
                            .rounded_full()
                            .border_1()
                            .border_color(tone.border)
                            .bg(tone.bg)
                            .text_color(tone.fg)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .whitespace_nowrap()
                            .child(text),
                    )
                }),
        )
        .child(status)
}

/// 工具列分段控制容器
pub fn segmented_group(pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(6.))
        .bg(pal.bg_subtle)
        .border_1()
        .border_color(pal.border_subtle)
}

/// 分段按鈕（檢視模式用）
pub fn segment_button(
    id: &'static str,
    label: &'static str,
    icon_path: Option<&'static str>,
    active: bool,
    pal: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let fg = if active {
        pal.accent
    } else {
        pal.text_secondary
    };
    let mut btn = Button::new(id)
        .ghost()
        .xsmall()
        .selected(active)
        .label(label)
        .on_click(on_click);
    if let Some(path) = icon_path {
        btn = btn.icon(icon(path, px(13.), fg));
    }
    btn
}

/// 檢視模式分段切換（編輯 / 並排 / 預覽）
pub fn view_mode_segmented(
    current: ViewMode,
    compact: bool,
    pal: &Palette,
    on_select: impl Fn(&ViewMode, &mut Window, &mut App) + 'static,
) -> Div {
    let on_select = std::rc::Rc::new(on_select);
    let modes = [
        (ViewMode::Edit, "view-edit", "編輯", "編"),
        (ViewMode::Both, "view-both", "並排", "並"),
        (ViewMode::Preview, "view-preview", "預覽", "預"),
    ];
    let mut group = segmented_group(pal);
    for (mode, id, full, short) in modes {
        let label = if compact { short } else { full };
        let on_select = on_select.clone();
        group = group.child(segment_button(
            id,
            label,
            None,
            current == mode,
            pal,
            move |_, w, cx| on_select(&mode, w, cx),
        ));
    }
    group
}

/// 主題切換：與 Web 版相同的單一按鈕，按一下輪到下一個（DL-066）
pub fn theme_toggle(
    current: ThemePref,
    pal: &Palette,
    on_select: impl Fn(&ThemePref, &mut Window, &mut App) + 'static,
) -> Button {
    Button::new("theme-toggle")
        .ghost()
        .xsmall()
        .icon(icon(theme_icon(current), px(14.), pal.text_secondary))
        .tooltip(format!("外觀主題：{}（按一下切換）", current.label()))
        .on_click(move |_, w, cx| on_select(&crate::theme::next_pref_now(current, cx), w, cx))
}

pub fn theme_icon(pref: ThemePref) -> &'static str {
    match pref {
        ThemePref::System => "icons/monitor.svg",
        ThemePref::Light => "icons/sun.svg",
        ThemePref::Dark => "icons/moon.svg",
    }
}

actions!(mokura_format, [FormatBold, FormatItalic]);

/// 格式工具列的分組、順序與名稱，和 Web 版一致（DL-070）
pub const FORMAT_GROUPS: [&[(FormatKind, &str, &str, &str)]; 3] = [
    &[
        (
            FormatKind::Heading,
            "format-heading",
            "icons/heading.svg",
            "標題",
        ),
        (
            FormatKind::Bold,
            "format-bold",
            "icons/bold.svg",
            "粗體（Ctrl+B）",
        ),
        (
            FormatKind::Italic,
            "format-italic",
            "icons/italic.svg",
            "斜體（Ctrl+I）",
        ),
        (
            FormatKind::Strike,
            "format-strike",
            "icons/strikethrough.svg",
            "刪除線",
        ),
    ],
    &[
        (
            FormatKind::Bullet,
            "format-bullet",
            "icons/list.svg",
            "項目清單",
        ),
        (
            FormatKind::Ordered,
            "format-ordered",
            "icons/list-ordered.svg",
            "編號清單",
        ),
        (
            FormatKind::Task,
            "format-task",
            "icons/list-todo.svg",
            "待辦清單",
        ),
        (
            FormatKind::Quote,
            "format-quote",
            "icons/text-quote.svg",
            "引言",
        ),
    ],
    &[
        (
            FormatKind::Code,
            "format-code",
            "icons/code.svg",
            "行內程式碼",
        ),
        (
            FormatKind::CodeBlock,
            "format-codeblock",
            "icons/square-code.svg",
            "程式碼區塊",
        ),
        (FormatKind::Link, "format-link", "icons/link.svg", "連結"),
        (FormatKind::Table, "format-table", "icons/table.svg", "表格"),
        (FormatKind::Rule, "format-rule", "icons/minus.svg", "分隔線"),
    ],
];

/// 編輯區上方的 Markdown 格式工具列
pub fn format_bar(
    pal: &Palette,
    on_select: impl Fn(&FormatKind, &mut Window, &mut App) + 'static,
) -> Div {
    let on_select = std::rc::Rc::new(on_select);
    let mut bar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(pal.border_subtle);
    for (index, group) in FORMAT_GROUPS.iter().enumerate() {
        let mut row = div().flex().gap_0p5();
        if index > 0 {
            row = row.pl_2().border_l_1().border_color(pal.border_subtle);
        }
        for &(kind, id, path, label) in group.iter() {
            let on_select = on_select.clone();
            row = row.child(
                Button::new(id)
                    .ghost()
                    .small()
                    .icon(icon(path, px(14.), pal.text_secondary))
                    .tooltip(label)
                    .on_click(move |_, w, cx| on_select(&kind, w, cx)),
            );
        }
        bar = bar.child(row);
    }
    bar
}

/// 對編輯區的選取範圍套用格式
pub fn apply_format(
    editor: &Entity<EditorState>,
    kind: FormatKind,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |editor, cx| {
        if editor.is_composing() {
            return;
        }
        let edit = format::format(kind, &editor.value(), editor.selected_range());
        editor.set_selected_range(edit.range, cx);
        editor.replace(edit.insert, window, cx);
        editor.set_selected_range(edit.selection, cx);
        editor.focus(window, cx);
    });
}

/// 儲存主行動鈕（有未儲存草稿或衝突時採琥珀高亮，否則為主色樣式）
pub fn save_button(
    dirty: bool,
    conflict: bool,
    enabled: bool,
    compact: bool,
    pal: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let highlight = dirty || conflict;
    // 與 Web 版相同：有未儲存的修改才亮起
    let enabled = enabled && highlight;
    let icon_color = if enabled {
        pal.dirty_save_fg
    } else {
        pal.text_muted
    };
    let mut btn = Button::new("save")
        .small()
        .icon(icon("icons/check.svg", px(14.), icon_color))
        .tooltip("儲存筆記（Ctrl+S）")
        .disabled(!enabled)
        .on_click(on_click);
    btn = if highlight {
        btn.warning()
    } else {
        btn.outline()
    };
    if !compact || highlight {
        btn = btn.label("儲存");
    }
    btn
}

/// 工具列按鈕狀態色調
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToolbarTone {
    Normal,
    Active,
    Danger,
}

/// 工具列標準 Ghost 圖示按鈕
pub fn toolbar_button(
    id: &'static str,
    label: Option<&'static str>,
    icon_path: &'static str,
    tone: ToolbarTone,
    tooltip: &'static str,
    pal: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Button {
    let icon_color = match tone {
        ToolbarTone::Danger => pal.danger,
        ToolbarTone::Active => pal.accent,
        ToolbarTone::Normal => pal.text_secondary,
    };
    let mut btn = Button::new(id)
        .ghost()
        .small()
        .icon(icon(icon_path, px(14.), icon_color))
        .tooltip(tooltip)
        .selected(tone == ToolbarTone::Active)
        .on_click(on_click);
    if let Some(label) = label {
        btn = btn.label(label);
    }
    btn
}

/// 差異比對區塊（紅綠高對比行標記）
pub fn diff_block(diff_text: &str, pal: &Palette) -> Stateful<Div> {
    let lines = diff_text.lines().map(|line| {
        let (bg, fg) = if line.starts_with("- ") {
            (pal.conflict.bg, pal.conflict.fg)
        } else if line.starts_with("+ ") {
            (pal.saved.bg, pal.saved.fg)
        } else {
            (gpui_kit::transparent_black(), pal.text_secondary)
        };
        div()
            .px_2()
            .py(px(1.))
            .bg(bg)
            .text_color(fg)
            .text_xs()
            .child(line.to_owned())
    });
    div()
        .id("diff-view")
        .flex()
        .flex_col()
        .w_full()
        .max_h(px(240.))
        .overflow_y_scroll()
        .p_2()
        .rounded(px(6.))
        .border_1()
        .border_color(pal.border_strong)
        .bg(pal.bg_surface)
        .children(lines)
}

/// 右側輔助側面板外框
pub fn side_panel_shell(
    title: impl Into<SharedString>,
    width: Pixels,
    pal: &Palette,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    body: Div,
) -> Stateful<Div> {
    div()
        .id("side-panel")
        .w(width)
        .flex_none()
        .h_full()
        .flex()
        .flex_col()
        .bg(pal.bg_sidebar)
        .border_l_1()
        .border_color(pal.border_subtle)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(pal.border_subtle)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(title.into()),
                )
                .child(
                    Button::new("close-side-panel")
                        .ghost()
                        .xsmall()
                        .icon(icon("icons/close.svg", px(14.), pal.text_muted))
                        .on_click(on_close),
                ),
        )
        .child(
            div()
                .id("side-panel-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_3()
                .child(body),
        )
}

/// 側欄上方點擊開啟 Ctrl+K 的搜尋觸發器（本機／連線模式共用）
pub fn search_trigger(
    id: &'static str,
    pal: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .w_full()
        .px(px(8.))
        .py(px(5.))
        .rounded(px(6.))
        .border_1()
        .border_color(pal.border_strong)
        .bg(pal.bg_surface)
        .cursor_pointer()
        .hover(|s| s.border_color(pal.accent).bg(pal.bg_elevated))
        .on_click(on_click)
        .child(icon("icons/search.svg", px(14.), pal.text_muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_xs()
                .text_color(pal.text_muted)
                .child("搜尋筆記或指令…"),
        )
        .child(kbd_chip("Ctrl+K", pal))
}

/// 快捷鍵一覽（本機／連線模式共用，設定頁與快捷鍵說明視窗同源）
pub fn shortcut_rows(is_remote: bool) -> Vec<(&'static str, &'static str)> {
    if is_remote {
        vec![
            ("Ctrl + K / Ctrl + P", "快速開啟筆記、全文搜尋或執行指令"),
            ("Ctrl + S", "儲存目前筆記到伺服器"),
            ("Ctrl + ,", "開啟或關閉設定"),
            ("Alt + N / Ctrl + N", "新增筆記"),
            ("Alt + B", "收合／展開筆記庫側邊欄"),
            ("Alt + 1 / 2 / 3", "切換「編輯」「並排」「預覽」"),
            ("Ctrl + E", "輪替檢視模式"),
            ("F2", "改名或移動目前筆記"),
            ("Ctrl + R", "從伺服器重新載入"),
            ("Ctrl + B / I", "粗體／斜體（編輯區內）"),
            ("Ctrl + F", "在編輯器內尋找與取代"),
            ("Alt + /", "開啟鍵盤快捷鍵說明"),
            ("Esc", "關閉對話框、指令面板、設定頁或側面板"),
        ]
    } else {
        vec![
            ("Ctrl + K / Ctrl + P", "快速開啟筆記、全文搜尋或執行指令"),
            ("Ctrl + S", "儲存目前筆記（未命名時另存）"),
            ("Ctrl + Shift + S", "另存新檔"),
            ("Ctrl + ,", "開啟或關閉設定"),
            ("Alt + N / Ctrl + N", "新增筆記"),
            ("Ctrl + O / Ctrl + Shift + O", "開啟檔案／開啟筆記資料夾"),
            ("Alt + B", "收合／展開筆記庫側邊欄"),
            ("Alt + 1 / 2 / 3", "切換「編輯」「並排」「預覽」"),
            ("Ctrl + E", "輪替檢視模式"),
            ("F2", "改名選取項目"),
            ("Ctrl + R", "從磁碟重新載入"),
            ("Ctrl + B / I", "粗體／斜體（編輯區內）"),
            ("Ctrl + F", "在編輯器內尋找與取代"),
            ("Alt + /", "開啟鍵盤快捷鍵說明"),
            ("Esc", "關閉對話框、指令面板、設定頁或浮出選單"),
        ]
    }
}

/// 快捷鍵說明對話框（本機／連線模式共用）
pub fn shortcuts_modal(
    is_remote: bool,
    pal: &Palette,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let rows = shortcut_rows(is_remote);

    div()
        .id("shortcuts-modal-backdrop")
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
                .id("shortcuts-modal")
                .w(px(480.))
                .max_w_full()
                .flex()
                .flex_col()
                .rounded(px(12.))
                .border_1()
                .border_color(pal.border_strong)
                .bg(pal.bg_elevated)
                .shadow_lg()
                .occlude()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(pal.border_subtle)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(icon("icons/square-terminal.svg", px(16.), pal.accent))
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(pal.text_primary)
                                        .child("鍵盤快捷鍵"),
                                ),
                        )
                        .child(
                            Button::new("close-shortcuts")
                                .ghost()
                                .xsmall()
                                .icon(icon("icons/close.svg", px(14.), pal.text_muted))
                                .on_click(on_close),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_4()
                        .children(rows.into_iter().map(|(keys, desc)| {
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .py(px(4.))
                                .border_b_1()
                                .border_color(pal.border_subtle)
                                .child(div().text_sm().text_color(pal.text_primary).child(desc))
                                .child(kbd_chip(keys, pal))
                        }))
                        .child(
                            div()
                                .pt_2()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("提示：中文輸入法組字期間的 Enter 與 Esc 不會誤觸發動作。"),
                        ),
                ),
        )
}
