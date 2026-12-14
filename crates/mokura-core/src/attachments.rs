//! 貼上或拖入的圖片（E8）：存進附件資料夾，回傳可寫進筆記的相對連結。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::links;

const FOLDER: &str = "attachments";
const IMAGE_EXTENSIONS: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

/// 圖片寫到 `root/attachments`，不覆蓋既有檔案；`note` 必須位於 `root` 內且不可經過符號連結。
pub fn save_image(note: &Path, root: &Path, bytes: &[u8], extension: &str) -> io::Result<String> {
    let extension = extension.trim_start_matches('.').to_ascii_lowercase();
    if !IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "不支援的圖片副檔名",
        ));
    }
    if !links::has_no_symlink_under(root, note, false) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "筆記不在根目錄內",
        ));
    }
    let depth = note
        .strip_prefix(root)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "筆記不在根目錄內"))?
        .components()
        .count()
        .saturating_sub(1);
    let dir = root.join(FOLDER);
    if let Ok(meta) = fs::symlink_metadata(&dir)
        && (meta.file_type().is_symlink() || !meta.is_dir())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "attachments 不可是符號連結",
        ));
    }
    fs::create_dir_all(&dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());

    let mut counter = 0;
    let name = loop {
        let name = match counter {
            0 => format!("image-{stamp}.{extension}"),
            _ => format!("image-{stamp}-{counter}.{extension}"),
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&name))
        {
            Ok(mut file) => {
                file.write_all(bytes)?;
                break name;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => counter += 1,
            Err(error) => return Err(error),
        }
    };
    let relative = format!("{}{FOLDER}/{name}", "../".repeat(depth));
    Ok(format!("![]({})", links::encode(&relative)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn link_resolves_back_to_saved_file() {
        let dir = TempDir::new("attach");
        let note = dir.0.join("a").join("b").join("n.md");
        fs::create_dir_all(note.parent().unwrap()).unwrap();
        let first = save_image(&note, &dir.0, b"1", "png").unwrap();
        let second = save_image(&note, &dir.0, b"2", "png").unwrap();
        assert!(first.starts_with("![](../../attachments/image-"));
        assert_ne!(first, second);
        for (link, bytes) in [(first, b"1"), (second, b"2")] {
            let url = &link[4..link.len() - 1];
            let path = links::resolve_local(note.parent().unwrap(), &dir.0, url).unwrap();
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
        assert!(save_image(Path::new("C:/elsewhere/n.md"), &dir.0, b"", "png").is_err());
        // M5：副檔名必須是允許的圖片格式，不可夾帶路徑或執行檔副檔名
        for bad_ext in ["", "exe", "../evil", "png/evil", "png\0"] {
            assert!(
                save_image(&note, &dir.0, b"1", bad_ext).is_err(),
                "{bad_ext:?}"
            );
        }
    }
}
