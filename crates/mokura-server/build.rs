//! 把 `web/dist` 的建置產物內嵌進執行檔（SRV-07）。沒有建置前端時放一個說明頁，
//! 讓只改服務端的人不需要 Node。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

const PLACEHOLDER: &str = "<!doctype html><meta charset=\"utf-8\"><title>Mokura</title>\
<p>這個執行檔沒有內嵌 Web 前端。請先在 web/ 執行 npm ci 與 npm run build，再重新建置服務端。";

fn collect(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            collect(&entry.path(), &format!("{name}/"), out);
        } else {
            out.push((name, entry.path()));
        }
    }
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist = manifest.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let mut files = Vec::new();
    collect(&dist, "", &mut files);
    files.sort();
    if !files.iter().any(|(name, _)| name == "index.html") {
        let placeholder = out_dir.join("placeholder.html");
        fs::write(&placeholder, PLACEHOLDER).expect("write placeholder");
        files = vec![("index.html".to_owned(), placeholder)];
    }
    let entries: String = files
        .iter()
        .map(|(name, path)| {
            let path = std::path::absolute(path).expect("absolute path");
            format!(
                "    ({name:?}, {:?}, include_bytes!({:?}) as &[u8]),\n",
                content_type(name),
                path.display().to_string()
            )
        })
        .collect();
    fs::write(out_dir.join("assets.rs"), format!("&[\n{entries}]")).expect("write assets.rs");
}
