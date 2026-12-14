//! 右側即時預覽（E4）。不連網：遠端圖片不載入，只有本機圖片會顯示。

use std::path::{Path, PathBuf};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::{FrontmatterPlugin, MarkdownExtensions, TextView};
use gpui_kit::*;

use mokura_core::links::{self, Link};
use mokura_core::render::ALERTS;

use crate::workspace::Workspace;

/// 不存在的內嵌資源：讓元件顯示替代文字
const NO_IMAGE: &str = "mokura/no-image";

fn image_source(url: &str, folders: Option<&(PathBuf, PathBuf)>) -> ImageSource {
    folders
        .and_then(|(base, root)| links::resolve_local_file(base, root, url))
        .map(ImageSource::from)
        .unwrap_or_else(|| ImageSource::from(SharedString::from(NO_IMAGE)))
}

/// 提示區塊的邊線與底色；與 `web/src/callout.css` 一致
fn alert_colors(kind: &str, dark: bool) -> (u32, u32) {
    match (kind, dark) {
        ("note", false) => (0x1d4ed8, 0xeff5ff),
        ("tip", false) => (0x15803d, 0xecfdf3),
        ("important", false) => (0x6d28d9, 0xf5f0ff),
        ("warning", false) => (0x92400e, 0xfff8e6),
        (_, false) => (0xb91c1c, 0xfef0f0),
        ("note", true) => (0x73b0ff, 0x172235),
        ("tip", true) => (0x4ade80, 0x142a20),
        ("important", true) => (0xc4b5fd, 0x221c36),
        ("warning", true) => (0xfbbf24, 0x2c2413),
        (_, true) => (0xf87171, 0x311b1d),
    }
}

/// 預覽用的 Markdown 擴充。提示區塊（E29）由元件判定：只認最外層、標記單獨一行。
fn extensions() -> MarkdownExtensions {
    let base = MarkdownExtensions::default()
        .frontmatter()
        .plugin(FrontmatterPlugin);
    ALERTS.iter().fold(base, |extensions, &(kind, title)| {
        extensions.block_surface(kind, move |_, cx| {
            let (accent, background) = alert_colors(kind, cx.theme().is_dark());
            div()
                .px_4()
                .py_2()
                .border_l_4()
                .border_color(rgb(accent))
                .bg(rgb(background))
                .rounded_r_md()
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(accent))
                        .child(title),
                )
        })
    })
}

impl Workspace {
    /// 目前筆記的資料夾，以及本機連結不可超出的範圍
    pub(crate) fn link_folders(&self) -> Option<(PathBuf, PathBuf)> {
        let path = self.document_path()?;
        let base = path.parent()?.to_path_buf();
        let root = self
            .vault
            .as_ref()
            .filter(|vault| vault.contains(&path))
            .map(|vault| vault.root().to_path_buf())
            .unwrap_or_else(|| base.clone());
        Some((base, root))
    }

    pub(crate) fn follow_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        match links::classify(url) {
            Link::External(url) => cx.open_url(url),
            Link::Wiki(target) => {
                let found = self.vault.as_ref().and_then(|vault| {
                    let notes = vault.notes().ok()?;
                    links::resolve_wiki(&notes, vault.root(), &target).cloned()
                });
                match found {
                    Some(path) => self.follow_to(&path, window, cx),
                    None => self.message = Some(format!("找不到筆記「{target}」").into()),
                }
            }
            Link::Relative(_) => {
                let found = self
                    .link_folders()
                    .and_then(|(base, root)| links::resolve_local_file(&base, &root, url))
                    .filter(|path| mokura_core::vault::is_note(path));
                match found {
                    Some(path) => self.follow_to(&path, window, cx),
                    None => self.message = Some("只能開啟筆記庫內的筆記連結".into()),
                }
            }
            Link::Blocked => self.message = Some(format!("基於安全，不開啟此連結：{url}").into()),
        }
        cx.notify();
    }

    fn follow_to(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if self.ready_to_switch(window, cx) {
            self.reveal(path);
            self.load(path, window, cx);
        }
    }

    pub(crate) fn preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let source = links::preview_markdown(&self.editor.read(cx).value());
        let folders = self.link_folders();
        let workspace = cx.entity().downgrade();

        div().size_full().p_4().child(
            TextView::markdown("preview", source)
                .selectable(true)
                .scrollable(true)
                .markdown_extensions(extensions())
                .image_source(move |url| image_source(url, folders.as_ref()))
                .on_link_click(move |url, event, window, cx| {
                    // 右鍵不開啟
                    if matches!(event, ClickEvent::Mouse(c) if c.up.button == MouseButton::Right) {
                        return;
                    }
                    let _ = workspace.update(cx, |this, cx| this.follow_link(url, window, cx));
                }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::extensions;
    use gpui_kit::component::text::{TextView, TextViewState};
    use gpui_kit::{AppContext as _, Context, Entity, IntoElement, Render, TestAppContext, Window};

    struct Sample(Entity<TextViewState>);

    impl Render for Sample {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            TextView::new(&self.0).markdown_extensions(extensions())
        }
    }

    /// E29、T36：認得的類型標記不算內文；其他寫法原樣顯示（一般引言）。
    #[gpui_kit::test]
    fn e29_desktop_alert_markers(cx: &mut TestAppContext) {
        let source = "> [!NOTE]\n> 一\n\n> [!Caution]\n\n> [!UNKNOWN]\n> 二\n\n\
                      > [!TIP] 標題\n\n> > [!WARNING]\n> > 三\n";
        cx.update(gpui_kit::component::init);
        let (view, cx) =
            cx.add_window_view(|_, cx| Sample(cx.new(|cx| TextViewState::markdown(source, cx))));
        cx.run_until_parked();
        let text = view.read_with(cx, |view, cx| {
            view.0.read(cx).rendered_text().as_str().to_owned()
        });
        for marker in ["[!NOTE]", "[!Caution]"] {
            assert!(!text.contains(marker), "{text}");
        }
        for kept in ["一", "[!UNKNOWN]", "[!TIP] 標題", "[!WARNING]", "三"] {
            assert!(text.contains(kept), "{text}");
        }
    }
}
