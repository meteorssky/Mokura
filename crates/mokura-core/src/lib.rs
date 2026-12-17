//! Mokura 的筆記資料處理。不依賴 UI 與網路。

pub mod assist;
pub mod attachments;
pub mod collections;
pub mod created;
mod document;
pub mod draft;
pub mod format;
pub mod frontmatter;
pub mod hash;
#[cfg(feature = "sqlite-index")]
pub mod index;
pub mod inventory;
pub mod links;
#[cfg(feature = "logging")]
pub mod logging;
pub mod markdown;
pub mod memo;
mod notepath;
pub mod pins;
pub mod query;
pub mod render;
pub mod rewrite;
pub mod search;
pub mod tokenize;
pub mod vault;
pub mod versions;

pub use document::{Document, Format, LineEnding, SaveError, replace_if, write_atomic};
pub use notepath::NotePath;

#[cfg(test)]
mod testutil {
    use std::path::PathBuf;

    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("mokura-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
