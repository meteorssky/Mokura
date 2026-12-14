//! 貼上圖片（E8）。文字貼上交回編輯器處理。

use std::io::Cursor;

use gpui_kit::*;

use mokura_core::attachments;

use crate::workspace::Workspace;

fn extension(format: gpui_kit::ImageFormat) -> Option<&'static str> {
    use gpui_kit::ImageFormat::*;
    match format {
        Png => Some("png"),
        Jpeg => Some("jpg"),
        Gif => Some("gif"),
        Webp => Some("webp"),
        Svg => Some("svg"),
        _ => None,
    }
}

/// 截圖常以 BMP 進剪貼簿，轉成 PNG 以免檔案過大
fn bmp_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Bmp).ok()?;
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}

/// 剪貼簿裡要存成附件的圖片：（內容, 副檔名）
pub(crate) fn images(item: &ClipboardItem) -> Vec<(Vec<u8>, String)> {
    // 同時有文字時（例如從網頁或試算表複製）以文字為主
    if item.text().is_some_and(|text| !text.is_empty()) {
        return Vec::new();
    }
    let mut found = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) => match extension(image.format) {
                Some(ext) => found.push((image.bytes.clone(), ext.to_string())),
                None => {
                    if let Some(png) = bmp_to_png(&image.bytes) {
                        found.push((png, "png".to_string()));
                    }
                }
            },
            ClipboardEntry::ExternalPaths(paths) => {
                for path in paths.paths() {
                    let ext = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_ascii_lowercase);
                    if let Some(ext) = ext
                        && ["png", "jpg", "jpeg", "gif", "webp", "svg"].contains(&ext.as_str())
                        && let Ok(bytes) = std::fs::read(path)
                    {
                        found.push((bytes, ext));
                    }
                }
            }
            ClipboardEntry::String(_) => {}
        }
    }
    found
}

impl Workspace {
    /// 回傳 `true` 表示已處理，編輯器不需再貼文字
    pub(crate) fn paste_images(
        &mut self,
        item: &ClipboardItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let images = images(item);
        if images.is_empty() {
            return false;
        }
        let (Some(note), Some((_, root))) = (self.document_path(), self.link_folders()) else {
            self.message = Some("先儲存筆記才能貼上圖片".into());
            cx.notify();
            return true;
        };
        let mut links = Vec::new();
        for (bytes, ext) in images {
            match attachments::save_image(&note, &root, &bytes, &ext) {
                Ok(link) => links.push(link),
                Err(error) => self.message = Some(format!("無法儲存圖片：{error}").into()),
            }
        }
        if !links.is_empty() {
            self.editor
                .update(cx, |editor, cx| editor.insert(links.join("\n"), window, cx));
            self.refresh_tree(cx);
        }
        cx.notify();
        true
    }
}
