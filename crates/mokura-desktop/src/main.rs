// 發行版不開主控台視窗
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assist;
mod config;
mod focus;
mod home;
mod panels;
mod paste;
mod preview;
mod projects;
mod quick_open;
mod remote;
mod settings;
mod shell;
mod sidebar;
mod theme;
mod ui;
mod workspace;

use std::path::{Path, PathBuf};

use gpui_kit::*;

use config::Config;
use shell::Shell;

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Monitor,
        Heading,
        Bold,
        Italic,
        Strikethrough,
        List,
        ListOrdered,
        ListTodo,
        TextQuote,
        Code,
        SquareCode,
        Link,
        Table,
        Minus,
        LogOut,
        Keyboard
    ]
);

/// 內嵌 Mokura 品牌 Logo
const BRAND_LOGO: &[u8] = include_bytes!("../../../assets/logo/mokura-logo-b.png");

/// 元件內建圖示加上 Web 版也用到的圖示
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "icons/mokura-logo.png" {
            return Ok(Some(std::borrow::Cow::Borrowed(BRAND_LOGO)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        if path.is_empty() || path == "icons" {
            paths.push("icons/mokura-logo.png".into());
        }
        Ok(paths)
    }
}

fn main() {
    let argument = std::env::args_os().nth(1).map(PathBuf::from);
    // 測試或多組設定時可指定設定檔位置
    let config_path = std::env::var_os("MOKURA_CONFIG")
        .map(PathBuf::from)
        .or_else(Config::default_path);
    // 指定了設定檔時草稿跟著放在旁邊，手動測試不會動到使用者的草稿
    let drafts = match std::env::var_os("MOKURA_CONFIG") {
        Some(file) => PathBuf::from(file).parent().map(|dir| dir.join("drafts")),
        None => dirs::data_local_dir().map(|dir| dir.join("Mokura").join("drafts")),
    };

    // 日誌和草稿放在同一層；建不起來不影響使用
    if let Some(dir) = drafts.as_deref().and_then(Path::parent)
        && let Err(message) = mokura_core::logging::init(
            &mokura_core::logging::default_dir(dir.join("logs")),
            "warn,mokura_desktop=info",
        )
    {
        eprintln!("{message}");
    }
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "桌面版啟動");

    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            workspace::bind_keys(cx);
            remote::bind_keys(cx);
            let initial_theme = config_path
                .as_deref()
                .map(Config::load)
                .map(|c| c.theme)
                .unwrap_or_default();
            theme::apply_theme(initial_theme, None, cx);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                theme::sync_system_appearance(Some(window), cx);
                window
                    .observe_window_appearance(|window, cx| {
                        theme::sync_system_appearance(Some(window), cx)
                    })
                    .detach();
                cx.new(|cx| Shell::new(argument, config_path, drafts, window, cx))
            })
            .detach_and_log_err(cx);
            cx.activate(true);
        });
    tracing::info!("桌面版結束");
}

#[cfg(test)]
mod tests {
    use super::{AppAssets, AssetSource as _, config, ui};

    #[test]
    fn 主題按鈕用到的圖示都有內嵌() {
        for pref in [
            config::ThemePref::System,
            config::ThemePref::Light,
            config::ThemePref::Dark,
        ] {
            assert!(AppAssets.load(ui::theme_icon(pref)).unwrap().is_some());
        }
        for &(_, _, path, _) in ui::FORMAT_GROUPS.iter().flat_map(|group| group.iter()) {
            assert!(AppAssets.load(path).unwrap().is_some(), "{path}");
        }
    }
}
