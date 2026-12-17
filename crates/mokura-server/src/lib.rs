//! Mokura 服務端：單一寫入器、服務端 Git 歷程、索引、REST API、MCP、HackMD 相容層。

pub mod api;
pub mod app;
pub mod authlog;
pub mod backup;
pub mod config;
pub mod db;
pub mod docs;
pub mod error;
pub mod git;
pub mod hackmd;
pub mod import;
pub mod mcp;
pub mod ops;
pub mod projects;
pub mod search;
pub mod state;
pub mod verify;
pub mod web;
pub mod writer;

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// 把 Git 目錄最後一個版本寫回空的筆記庫（BKP-04）
pub fn restore_vault(config: &config::Config) -> error::Result<()> {
    let vault = config.vault_dir();
    std::fs::create_dir_all(&vault)?;
    if std::fs::read_dir(&vault)?.next().is_some() {
        return Err(error::Error::invalid("筆記庫不是空的，不覆蓋任何東西"));
    }
    if !git::exists(&config.git_dir()) {
        return Err(error::Error::invalid(
            "找不到 Git 目錄；先用 git clone --bare 從遠端取回",
        ));
    }
    let git = git::Git::open(
        std::path::absolute(config.git_dir())?,
        std::path::absolute(&vault)?,
    )?;
    if git.head().is_none() {
        return Err(error::Error::invalid("Git 目錄裡沒有任何版本"));
    }
    git.checkout_all()
}

/// 啟動 HTTP 服務與背景工作，直到 `shutdown` 完成。結束前等寫入完成並補推一次（SRV-10）。
pub async fn serve(
    app: Arc<app::App>,
    listener: tokio::net::TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let stop = Arc::new(AtomicBool::new(false));
    let workers = app.background(stop.clone());
    let router = api::router(app.clone());
    let result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await;
    stop.store(true, Ordering::SeqCst);
    let _ = tokio::task::spawn_blocking(move || {
        for worker in workers {
            worker.thread().unpark();
            let _ = worker.join();
        }
        app.store.drain();
        let _ = app.push_once();
    })
    .await;
    result
}
