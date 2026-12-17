//! 檔案表（DL-111）：附件上傳、改名、刪除、外部新增與改檔、重啟、reindex 後表與磁碟一致；
//! `verify` 重算雜湊，修改內容但保留修改時間也抓得到。

mod common;

use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Server, TempDir, config};
use mokura_server::db::{Backend, testing};
use mokura_server::state::{Kind, Scope};
use mokura_server::verify;
use mokura_server::writer::Source;
use serde_json::json;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x01\x02\x03";

fn start() -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    (dir, server)
}

/// 以 verify 的同一套程式比對，回傳報告（與 CLI 相同的路徑）
fn report(dir: &Path) -> verify::Report {
    verify::run(&config(dir, "")).unwrap()
}

fn assert_clean(dir: &Path, step: &str) {
    let report = report(dir);
    assert!(
        report.is_clean(),
        "{step} 之後檔案表與磁碟不一致：\n{report}"
    );
}

/// 改寫檔案內容但把修改時間設回原值（模擬保留時間戳的外部工具）
fn rewrite_keeping_mtime(file: &Path, bytes: &[u8]) {
    let before = std::fs::metadata(file).unwrap().modified().unwrap();
    let mut handle = OpenOptions::new().write(true).open(file).unwrap();
    handle.write_all(bytes).unwrap();
    handle.set_len(bytes.len() as u64).unwrap();
    handle.set_modified(before).unwrap();
}

/// DL-111：寫入器的附件上傳、改名、筆記改名與刪除都維護檔案表
#[test]
fn dl111_attachments_rename_and_delete_keep_table_in_step() {
    let (dir, server) = start();
    let client = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    assert_clean(&dir.0, "服務啟動時");

    let uploaded = client
        .send(
            "POST",
            "/api/v1/attachments?extension=png",
            &[],
            PNG.to_vec(),
        )
        .expect(201);
    let attachment = uploaded["path"].as_str().unwrap().to_owned();
    assert!(attachment.starts_with("attachments/"));
    assert_clean(&dir.0, "附件上傳後");

    client
        .post(
            "/api/v1/move",
            json!({"from": attachment, "to": "attachments/改名.png"}),
        )
        .expect(200);
    assert_clean(&dir.0, "附件改名後");
    assert!(dir.0.join("data/vault/attachments/改名.png").is_file());

    client.create("工作/週報.md", "第一版\n");
    assert_clean(&dir.0, "新增筆記後");
    client
        .post(
            "/api/v1/move",
            json!({"from": "工作/週報.md", "to": "工作/週報改.md"}),
        )
        .expect(200);
    assert_clean(&dir.0, "筆記改名後");

    client.delete("/api/v1/notes/工作/週報改.md").expect(200);
    assert_clean(&dir.0, "筆記刪除後");
}

/// DL-111：外部新增與改檔經寫入器的監看路徑補上；保留修改時間的改檔 verify 抓得到，reindex 後修好
#[test]
fn dl111_external_add_and_same_mtime_edit_are_caught_by_verify() {
    let (dir, server) = start();
    let vault = server.vault();
    std::fs::create_dir_all(vault.join("attachments")).unwrap();
    std::fs::create_dir_all(vault.join("資料")).unwrap();
    std::fs::write(vault.join("attachments/手動.png"), PNG).unwrap();
    std::fs::write(vault.join("資料/說明.pdf"), b"%PDF-1.4 sample").unwrap();
    std::fs::write(vault.join("外部.md"), "# 外部\n").unwrap();

    // 監看執行緒做的事：比對 Git 的未進歷程變更，再交給寫入器的完成事件
    server.app.store.reconcile(&Source::External).unwrap();
    assert_clean(&dir.0, "外部新增後");

    // 改內容，修改時間與大小不變：Git 與監看都看不出來，只有 verify 抓得到
    let manual = vault.join("attachments/手動.png");
    let mut changed = PNG.to_vec();
    changed[PNG.len() - 1] = 0xFF;
    rewrite_keeping_mtime(&manual, &changed);
    let report = report(&dir.0);
    assert!(!report.is_clean(), "保留修改時間的改檔應被 verify 抓到");
    assert_eq!(report.mismatched, ["attachments/手動.png"]);
    assert!(report.missing.is_empty() && report.extra.is_empty());

    // reindex 會重算雜湊，之後一致
    server.app.rebuild_index().unwrap();
    assert_clean(&dir.0, "reindex 後");

    // 一般的外部改檔（修改時間會變）由監看補上
    std::fs::write(vault.join("資料/說明.pdf"), b"%PDF-1.7 changed longer").unwrap();
    server.app.store.reconcile(&Source::External).unwrap();
    assert_clean(&dir.0, "外部改檔後");

    // 外部刪除
    std::fs::remove_file(vault.join("外部.md")).unwrap();
    server.app.store.reconcile(&Source::External).unwrap();
    assert_clean(&dir.0, "外部刪除後");
}

/// DL-111：重啟後的啟動比對補上停機期間的外部變更；資料夾改名帶走其中的檔案
#[test]
fn dl111_restart_backfills_offline_changes_and_folder_move_carries_files() {
    let (dir, server) = start();
    let client = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    client.create("專案/第一篇.md", "內容\n");
    std::fs::write(server.vault().join("專案/圖.png"), PNG).unwrap();
    server.app.store.reconcile(&Source::External).unwrap();
    assert_clean(&dir.0, "專案資料夾建立後");

    client
        .post("/api/v1/move", json!({"from": "專案", "to": "封存"}))
        .expect(200);
    assert_clean(&dir.0, "資料夾改名後");

    server.stop();
    // 停機期間的外部變更
    let vault: PathBuf = dir.0.join("data/vault");
    std::fs::write(vault.join("封存/新增.txt"), b"offline").unwrap();
    std::fs::remove_file(vault.join("封存/圖.png")).unwrap();

    let server = Server::start(config(&dir.0, ""));
    assert_clean(&dir.0, "重啟後");
    drop(server);
}

/// DL-111：`verify` 是唯讀 CLI：無差異結束碼 0；有差異非零且只列路徑與種類，不印內容。
/// 只在 SQLite 那一輪執行（CLI 測試用 TOML 設定；PostgreSQL 的 CLI 路徑由建置機另行驗證）。
#[test]
fn dl111_verify_cli_exit_codes_and_read_only() {
    if testing::backend() != Backend::Sqlite {
        eprintln!("dl111_verify_cli_exit_codes_and_read_only：只在 SQLite 這一輪執行");
        return;
    }
    let (dir, server) = start();
    let client = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    client.create("筆記.md", "秘密內容 ABC\n");
    let vault = server.vault();
    std::fs::create_dir_all(vault.join("attachments")).unwrap();
    std::fs::write(vault.join("attachments/a.png"), PNG).unwrap();
    server.app.store.reconcile(&Source::External).unwrap();

    let data = dir.0.join("data").to_string_lossy().replace('\\', "/");
    let file = dir.0.join("verify.toml");
    std::fs::write(
        &file,
        format!("data_dir = \"{data}\"\n[database]\nbackend = \"sqlite\"\n"),
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_mokura-server"))
            .arg("--config")
            .arg(&file)
            .arg("verify")
            .output()
            .unwrap()
    };

    let clean = run();
    let stdout = String::from_utf8_lossy(&clean.stdout).into_owned();
    assert_eq!(clean.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("無差異"), "{stdout}");

    // 保留修改時間的改檔 → 不符，結束碼 1
    let mut changed = PNG.to_vec();
    changed[PNG.len() - 1] = 0xEE;
    rewrite_keeping_mtime(&vault.join("attachments/a.png"), &changed);
    let dirty = run();
    let stdout = String::from_utf8_lossy(&dirty.stdout).into_owned();
    assert_eq!(dirty.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("不符\tattachments/a.png"), "{stdout}");
    assert!(!stdout.contains("秘密內容"), "{stdout}");
    assert!(!String::from_utf8_lossy(&dirty.stderr).contains("秘密內容"));

    // 唯讀：verify 不改動檔案表與磁碟（同一次執行前後的檔案表內容相同）
    let before = std::fs::read(vault.join("attachments/a.png")).unwrap();
    let _ = run();
    assert_eq!(
        std::fs::read(vault.join("attachments/a.png")).unwrap(),
        before
    );
    assert!(
        report(&dir.0).mismatched == ["attachments/a.png"],
        "verify 不應修正檔案表"
    );

    // 修好後 reindex，結束碼回到 0
    server.app.rebuild_index().unwrap();
    assert_eq!(run().status.code(), Some(0));
}
