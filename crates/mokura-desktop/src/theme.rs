//! Mokura 設計系統：色彩、圓角、狀態語意與淺／深色切換。
//! 與 `web/src/style.css` 維持同一套設計語言。

use std::path::Path;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::*;

use crate::config::{Config, ThemePref};

/// 應用程式目前的視覺主題偏好（全域狀態，確保本機／連線模式與系統外觀監聽同步）
#[derive(Clone, Copy, Default)]
pub struct AppThemePref(pub ThemePref);

impl Global for AppThemePref {}

fn hex(value: u32) -> Hsla {
    Hsla::from(rgb(value))
}

fn hex_a(value: u32) -> Hsla {
    Hsla::from(rgba(value))
}

/// 狀態膠囊與橫幅的三色組
#[derive(Clone, Copy)]
pub struct Tone {
    pub bg: Hsla,
    pub fg: Hsla,
    pub border: Hsla,
}

/// Mokura 語意色票（供自訂容器、狀態膠囊、差分檢視、警告按鈕使用）
#[derive(Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub bg_app: Hsla,
    pub bg_sidebar: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_subtle: Hsla,
    pub bg_hover: Hsla,
    pub bg_active: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub border_subtle: Hsla,
    pub border_strong: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_soft: Hsla,
    pub text_on_accent: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub saved: Tone,
    pub dirty: Tone,
    pub conflict: Tone,
    pub offline: Tone,
    pub info: Tone,
    pub idle: Tone,
    pub dirty_save_bg: Hsla,
    pub dirty_save_hover: Hsla,
    pub dirty_save_fg: Hsla,
    pub backdrop: Hsla,
}

pub fn light_palette() -> Palette {
    Palette {
        is_dark: false,
        bg_app: hex(0xf3f5f8),
        bg_sidebar: hex(0xf8f9fb),
        bg_surface: hex(0xffffff),
        bg_elevated: hex(0xffffff),
        bg_subtle: hex(0xf1f4f9),
        bg_hover: hex(0xeaeff5),
        bg_active: hex(0xdfe8f8),
        text_primary: hex(0x181c23),
        text_secondary: hex(0x4a5568),
        text_muted: hex(0x647084),
        border_subtle: hex(0xe2e6ee),
        border_strong: hex(0xc8d0dc),
        accent: hex(0x1d4ed8),
        accent_hover: hex(0x1e40af),
        accent_soft: hex(0xe8efff),
        text_on_accent: hex(0xffffff),
        danger: hex(0xc81e1e),
        danger_soft: hex(0xfde8e8),
        saved: Tone {
            bg: hex(0xe7f6ec),
            fg: hex(0x14532d),
            border: hex(0xa7e3bc),
        },
        dirty: Tone {
            bg: hex(0xfef3c7),
            fg: hex(0x78350f),
            border: hex(0xf59e0b),
        },
        conflict: Tone {
            bg: hex(0xfee2e2),
            fg: hex(0x7f1d1d),
            border: hex(0xef4444),
        },
        offline: Tone {
            bg: hex(0xe5e7eb),
            fg: hex(0x1f2937),
            border: hex(0x9ca3af),
        },
        info: Tone {
            bg: hex(0xe8efff),
            fg: hex(0x1e3a8a),
            border: hex(0x93c5fd),
        },
        idle: Tone {
            bg: hex(0xf1f5f9),
            fg: hex(0x475569),
            border: hex(0xcbd5e1),
        },
        dirty_save_bg: hex(0xf59e0b),
        dirty_save_hover: hex(0xfbbf24),
        dirty_save_fg: hex(0x181204),
        backdrop: hex_a(0x0f172a59),
    }
}

pub fn dark_palette() -> Palette {
    Palette {
        is_dark: true,
        bg_app: hex(0x101216),
        bg_sidebar: hex(0x15181e),
        bg_surface: hex(0x181b21),
        bg_elevated: hex(0x20242c),
        bg_subtle: hex(0x1d2129),
        bg_hover: hex(0x252a34),
        bg_active: hex(0x1f3354),
        text_primary: hex(0xeceff4),
        text_secondary: hex(0xb4bece),
        text_muted: hex(0x8b96a8),
        border_subtle: hex(0x282d38),
        border_strong: hex(0x3b4252),
        accent: hex(0x73b0ff),
        accent_hover: hex(0x96c5ff),
        accent_soft: hex(0x1a2d4a),
        text_on_accent: hex(0x0b1220),
        danger: hex(0xf87171),
        danger_soft: hex(0x3b191d),
        saved: Tone {
            bg: hex(0x132a1c),
            fg: hex(0x86efac),
            border: hex(0x22543d),
        },
        dirty: Tone {
            bg: hex(0x36250a),
            fg: hex(0xfcd34d),
            border: hex(0xb45309),
        },
        conflict: Tone {
            bg: hex(0x3c1518),
            fg: hex(0xfca5a5),
            border: hex(0xb91c1c),
        },
        offline: Tone {
            bg: hex(0x262a33),
            fg: hex(0xd1d5db),
            border: hex(0x4b5563),
        },
        info: Tone {
            bg: hex(0x1a2d4a),
            fg: hex(0x93c5fd),
            border: hex(0x2563eb),
        },
        idle: Tone {
            bg: hex(0x1e222b),
            fg: hex(0x9ca3af),
            border: hex(0x374151),
        },
        dirty_save_bg: hex(0xf59e0b),
        dirty_save_hover: hex(0xfbbf24),
        dirty_save_fg: hex(0x181204),
        backdrop: hex_a(0x00000099),
    }
}

pub fn palette(cx: &App) -> Palette {
    if cx.theme().is_dark() {
        dark_palette()
    } else {
        light_palette()
    }
}

pub fn current_pref(cx: &App) -> ThemePref {
    cx.try_global::<AppThemePref>()
        .map(|pref| pref.0)
        .unwrap_or_default()
}

fn resolve_mode(pref: ThemePref, window: Option<&Window>, cx: &App) -> ThemeMode {
    match pref {
        ThemePref::System => {
            let appearance = window
                .map(|w| w.appearance())
                .unwrap_or_else(|| cx.window_appearance());
            appearance.into()
        }
        ThemePref::Light => ThemeMode::Light,
        ThemePref::Dark => ThemeMode::Dark,
    }
}

/// 套用指定的主題偏好，並把 Mokura 色票同步至 `gpui_kit::component::Theme`。
pub fn apply_theme(pref: ThemePref, window: Option<&mut Window>, cx: &mut App) {
    cx.set_global(AppThemePref(pref));
    let mode = resolve_mode(pref, window.as_deref(), cx);
    Theme::change(mode, window, cx);
    let pal = if mode.is_dark() {
        dark_palette()
    } else {
        light_palette()
    };

    Theme::update(cx, |theme| {
        theme.radius = px(6.);
        theme.radius_lg = px(12.);
        theme.font_size = px(14.);
        theme.mono_font_size = px(13.5);

        let c = &mut theme.colors;
        c.background = pal.bg_surface;
        c.foreground = pal.text_primary;
        c.muted = pal.bg_subtle;
        c.muted_foreground = pal.text_muted;
        c.popover = pal.bg_elevated;
        c.popover_foreground = pal.text_primary;
        c.accent = pal.bg_hover;
        c.accent_foreground = pal.text_primary;
        c.border = pal.border_subtle;
        c.input = pal.border_strong;
        c.ring = pal.accent;
        c.caret = pal.accent;
        c.selection = if pal.is_dark {
            hex_a(0x26426e99)
        } else {
            hex_a(0xcfe0ffaa)
        };

        c.primary = pal.accent;
        c.primary_hover = pal.accent_hover;
        c.primary_active = pal.accent_hover;
        c.primary_foreground = pal.text_on_accent;
        c.button_primary = pal.accent;
        c.button_primary_hover = pal.accent_hover;
        c.button_primary_active = pal.accent_hover;
        c.button_primary_foreground = pal.text_on_accent;

        c.secondary = pal.bg_subtle;
        c.secondary_hover = pal.bg_hover;
        c.secondary_active = pal.bg_active;
        c.secondary_foreground = pal.text_secondary;
        c.button = pal.bg_elevated;
        c.button_hover = pal.bg_hover;
        c.button_active = pal.bg_active;
        c.button_foreground = pal.text_primary;

        c.danger = pal.danger;
        c.danger_foreground = pal.text_on_accent;
        c.button_danger = pal.danger;
        c.button_danger_foreground = pal.text_on_accent;

        c.link = pal.accent;
        c.link_hover = pal.accent_hover;
        c.link_active = pal.accent_hover;

        c.sidebar = pal.bg_sidebar;
        c.sidebar_foreground = pal.text_primary;
        c.sidebar_border = pal.border_subtle;
        c.sidebar_accent = pal.bg_active;
        c.sidebar_accent_foreground = pal.text_primary;
        c.sidebar_primary = pal.accent;
        c.sidebar_primary_foreground = pal.text_on_accent;

        c.list = pal.bg_sidebar;
        c.list_even = pal.bg_sidebar;
        c.list_head = pal.bg_subtle;
        c.list_hover = pal.bg_hover;
        c.list_active = pal.bg_active;
        c.list_active_border = pal.accent;
        c.list_highlight_foreground = pal.accent;

        c.title_bar = pal.bg_sidebar;
        c.title_bar_border = pal.border_subtle;
        c.status_bar = pal.bg_sidebar;
        c.status_bar_border = pal.border_subtle;
        c.tab_bar = pal.bg_subtle;
        c.tab_bar_segmented = pal.bg_subtle;
        c.tab_active = pal.bg_surface;
        c.tab_active_foreground = pal.text_primary;
        c.tab_foreground = pal.text_secondary;
        c.group_box = pal.bg_sidebar;
        c.group_box_foreground = pal.text_primary;
        c.overlay = pal.backdrop;

        c.warning = pal.dirty.bg;
        c.warning_foreground = pal.dirty.fg;
        c.button_warning = pal.dirty_save_bg;
        c.button_warning_hover = pal.dirty_save_hover;
        c.button_warning_active = pal.dirty_save_hover;
        c.button_warning_foreground = pal.dirty_save_fg;
        c.info = pal.info.bg;
        c.info_foreground = pal.info.fg;
        c.success = pal.saved.bg;
        c.success_foreground = pal.saved.fg;

        let hl = Arc::make_mut(&mut theme.highlight_theme);
        hl.style.editor_background = Some(pal.bg_surface);
        hl.style.editor_gutter_background = Some(pal.bg_surface);
        hl.style.editor_foreground = Some(pal.text_primary);
        hl.style.editor_active_line = Some(if pal.is_dark {
            hex(0x1f242e)
        } else {
            hex(0xf4f7fc)
        });
        hl.style.editor_line_number = Some(pal.text_muted);
        hl.style.editor_active_line_number = Some(pal.text_primary);
    });
}

/// 系統外觀變更時，僅在目前為 `ThemePref::System` 時同步切換
pub fn sync_system_appearance(window: Option<&mut Window>, cx: &mut App) {
    let pref = current_pref(cx);
    if pref == ThemePref::System {
        apply_theme(pref, window, cx);
    }
}

/// 單一按鈕的輪替順序，與 Web 版相同：跟隨系統 → 與系統相反 → 與系統相同 → 跟隨系統
pub fn next_pref(current: ThemePref, system_dark: bool) -> ThemePref {
    let (first, second) = if system_dark {
        (ThemePref::Light, ThemePref::Dark)
    } else {
        (ThemePref::Dark, ThemePref::Light)
    };
    match current {
        ThemePref::System => first,
        pref if pref == first => second,
        _ => ThemePref::System,
    }
}

pub fn next_pref_now(current: ThemePref, cx: &App) -> ThemePref {
    next_pref(
        current,
        ThemeMode::from(cx.window_appearance()) == ThemeMode::Dark,
    )
}

/// 切換主題偏好並寫入設定檔（`config_path` 為 `None` 時只套用在記憶體）
pub fn set_theme_pref(
    pref: ThemePref,
    config_path: Option<&Path>,
    window: Option<&mut Window>,
    cx: &mut App,
) {
    apply_theme(pref, window, cx);
    if let Some(path) = config_path {
        let mut config = Config::load(path);
        config.theme = pref;
        if let Err(error) = config.save(path) {
            tracing::error!(%error, "無法儲存外觀主題設定");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ThemePref, next_pref};

    #[test]
    fn 單一按鈕的輪替順序與_web_版相同() {
        use ThemePref::{Dark, Light, System};
        for (system_dark, cycle) in [
            (false, [Dark, Light, System]),
            (true, [Light, Dark, System]),
        ] {
            let mut pref = System;
            for expected in cycle {
                pref = next_pref(pref, system_dark);
                assert_eq!(pref, expected);
            }
        }
    }
}
