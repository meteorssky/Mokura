//! 設定頁：主工作區的整頁檢視（外觀、連線與資料、鍵盤快捷鍵、關於）。
//! 分區名稱、順序與用詞與 Web 版一致（DL-068）。

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::config::ThemePref;
use crate::theme::Palette;
use crate::ui;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type ThemeHandler = Box<dyn Fn(&ThemePref, &mut Window, &mut App)>;

pub enum SettingsConnection {
    Local {
        vault: Option<String>,
        on_open_folder: ClickHandler,
        on_switch_remote: ClickHandler,
    },
    Remote {
        server: String,
        on_switch_local: ClickHandler,
        on_logout: ClickHandler,
    },
}

impl SettingsConnection {
    fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }
}

fn section_title(title: &'static str, pal: &Palette) -> Div {
    div()
        .text_xs()
        .font_weight(FontWeight::BOLD)
        .text_color(pal.text_secondary)
        .child(title)
}

fn kv_row(label: &'static str, value: impl Into<SharedString>, pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(div().text_sm().text_color(pal.text_secondary).child(label))
        .child(
            div()
                .min_w_0()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text_primary)
                .child(value.into()),
        )
}

pub fn settings_page(
    theme_pref: ThemePref,
    connection: SettingsConnection,
    pal: &Palette,
    on_close: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_theme: ThemeHandler,
) -> Div {
    let is_remote = connection.is_remote();
    let on_theme = std::rc::Rc::new(on_theme);
    let theme_options = [
        (
            ThemePref::System,
            "settings-theme-system",
            "跟隨系統",
            "依 Windows 深／淺色設定自動切換",
            "icons/monitor.svg",
        ),
        (
            ThemePref::Light,
            "settings-theme-light",
            "淺色",
            "固定使用 Mokura 淺色外觀",
            "icons/sun.svg",
        ),
        (
            ThemePref::Dark,
            "settings-theme-dark",
            "深色",
            "固定使用 Mokura 深色外觀",
            "icons/moon.svg",
        ),
    ];

    let theme_cards = div()
        .grid()
        .grid_cols(3)
        .gap_3()
        .children(
            theme_options
                .into_iter()
                .map(|(pref, id, label, desc, icon_path)| {
                    let selected = theme_pref == pref;
                    let on_theme = on_theme.clone();
                    div()
                        .id(id)
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p_3()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(if selected {
                            pal.accent
                        } else {
                            pal.border_subtle
                        })
                        .bg(if selected {
                            pal.accent_soft
                        } else {
                            pal.bg_sidebar
                        })
                        .cursor_pointer()
                        .when(!selected, |card| card.hover(|s| s.bg(pal.bg_hover)))
                        .on_click(move |_, window, cx| on_theme(&pref, window, cx))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(ui::icon(
                                    icon_path,
                                    px(15.),
                                    if selected {
                                        pal.accent
                                    } else {
                                        pal.text_primary
                                    },
                                ))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if selected {
                                            pal.accent
                                        } else {
                                            pal.text_primary
                                        })
                                        .child(label),
                                ),
                        )
                        .child(div().text_xs().text_color(pal.text_muted).child(desc))
                }),
        );

    let connection_card = match connection {
        SettingsConnection::Local {
            vault,
            on_open_folder,
            on_switch_remote,
        } => {
            let folder_label = vault.unwrap_or_else(|| "尚未開啟資料夾".to_owned());
            div()
                .flex()
                .flex_col()
                .gap_3()
                .p_4()
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border_subtle)
                .bg(pal.bg_sidebar)
                .child(kv_row("目前模式", "本機資料夾模式", pal))
                .child(kv_row("資料夾位置", folder_label, pal))
                .child(
                    div()
                        .pt_2()
                        .border_t_1()
                        .border_color(pal.border_subtle)
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("settings-open-folder")
                                .outline()
                                .small()
                                .icon(ui::icon(
                                    "icons/folder-open.svg",
                                    px(14.),
                                    pal.text_secondary,
                                ))
                                .label("開啟資料夾")
                                .on_click(move |event, window, cx| {
                                    on_open_folder(event, window, cx)
                                }),
                        )
                        .child(
                            Button::new("settings-switch-remote")
                                .outline()
                                .small()
                                .icon(ui::icon("icons/globe.svg", px(14.), pal.text_secondary))
                                .label("切換至連線模式")
                                .on_click(move |event, window, cx| {
                                    on_switch_remote(event, window, cx)
                                }),
                        ),
                )
        }
        SettingsConnection::Remote {
            server,
            on_switch_local,
            on_logout,
        } => div()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .rounded(px(10.))
            .border_1()
            .border_color(pal.border_subtle)
            .bg(pal.bg_sidebar)
            .child(kv_row("目前模式", "連線模式", pal))
            .child(kv_row("伺服器網址", server, pal))
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(pal.border_subtle)
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("settings-switch-local")
                            .outline()
                            .small()
                            .icon(ui::icon(
                                "icons/hard-drive.svg",
                                px(14.),
                                pal.text_secondary,
                            ))
                            .label("切換至本機資料夾模式")
                            .on_click(move |event, window, cx| on_switch_local(event, window, cx)),
                    )
                    .child(
                        Button::new("settings-logout")
                            .danger()
                            .small()
                            .icon(ui::icon("icons/log-out.svg", px(14.), pal.text_on_accent))
                            .label("登出")
                            .on_click(move |event, window, cx| on_logout(event, window, cx)),
                    ),
            ),
    };

    let shortcut_list = ui::shortcut_rows(is_remote);
    let shortcuts_card = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_4()
        .rounded(px(10.))
        .border_1()
        .border_color(pal.border_subtle)
        .bg(pal.bg_sidebar)
        .children(shortcut_list.into_iter().map(|(keys, desc)| {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .py(px(5.))
                .border_b_1()
                .border_color(pal.border_subtle)
                .child(div().text_sm().text_color(pal.text_primary).child(desc))
                .child(ui::kbd_chip(keys, pal))
        }))
        .child(
            div()
                .pt_2()
                .text_xs()
                .text_color(pal.text_muted)
                .child("中文輸入法組字期間，或有對話框開啟時，全域快捷鍵不會觸發。"),
        );

    let about_card = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(10.))
        .border_1()
        .border_color(pal.border_subtle)
        .bg(pal.bg_sidebar)
        .child(kv_row("版本", env!("CARGO_PKG_VERSION"), pal))
        .child(kv_row("授權", env!("CARGO_PKG_LICENSE"), pal));

    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(pal.bg_surface)
        .child(
            div()
                .id("settings-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_6()
                .child(
                    div()
                        .id("settings-page")
                        .max_w(px(760.))
                        .mx_auto()
                        .flex()
                        .flex_col()
                        .gap_6()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_4()
                                .pb_4()
                                .border_b_1()
                                .border_color(pal.border_subtle)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_3()
                                        .child(ui::icon("icons/settings.svg", px(22.), pal.accent))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .text_xl()
                                                        .font_weight(FontWeight::BOLD)
                                                        .text_color(pal.text_primary)
                                                        .child("設定"),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(pal.text_secondary)
                                                        .child(
                                                            "外觀、連線與資料、鍵盤快捷鍵與關於",
                                                        ),
                                                ),
                                        ),
                                )
                                .child(
                                    Button::new("settings-close")
                                        .ghost()
                                        .small()
                                        .icon(ui::icon(
                                            "icons/close.svg",
                                            px(14.),
                                            pal.text_secondary,
                                        ))
                                        .label("關閉")
                                        .tooltip("關閉設定（Esc）")
                                        .on_click(on_close),
                                ),
                        )
                        .child(
                            div()
                                .id("settings-appearance")
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(section_title("外觀", pal))
                                .child(theme_cards),
                        )
                        .child(
                            div()
                                .id("settings-connection")
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(section_title("連線與資料", pal))
                                .child(connection_card),
                        )
                        .child(
                            div()
                                .id("settings-shortcuts")
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(section_title("鍵盤快捷鍵", pal))
                                .child(shortcuts_card),
                        )
                        .child(
                            div()
                                .id("settings-about")
                                .flex()
                                .flex_col()
                                .gap_3()
                                .child(section_title("關於", pal))
                                .child(about_card),
                        ),
                ),
        )
}
