//! 主機管理指令接資料庫（DBM-12、DL-029）：用真的執行檔。

mod common;

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

use common::TempDir;
use mokura_server::db::{Backend, testing};

/// 依這一輪的後端寫設定檔。`password` 只用於 PostgreSQL；`None` 是正確的密碼。
fn write_config(dir: &TempDir, password: Option<&str>, extra: &str) -> std::path::PathBuf {
    let database = match testing::backend() {
        Backend::Sqlite => "[database]\nbackend = \"sqlite\"\n".to_owned(),
        Backend::Postgres => {
            let settings = testing::for_directory(&dir.0);
            let tls = serde_json::to_value(match settings.tls {
                mokura_server::db::TlsMode::VerifyFull => "verify-full",
                mokura_server::db::TlsMode::Require => "require",
                mokura_server::db::TlsMode::Disable => "disable",
            })
            .unwrap();
            let password = password.unwrap_or(&settings.password.0);
            std::fs::write(dir.0.join("password"), format!("{password}\n")).unwrap();
            format!(
                "[database]\nhost = \"{}\"\nport = {}\ndatabase = \"{}\"\n\
                 user = \"{}\"\npassword_file = \"password\"\ntls = {tls}\nschema_prefix = \"{}\"\n",
                settings.host,
                settings.port,
                settings.database,
                settings.user,
                settings.schema_prefix,
            )
        }
    };
    let file = dir.0.join("mokura.toml");
    std::fs::write(&file, format!("data_dir = \"data\"\n{database}{extra}")).unwrap();
    file
}

fn run(config: &std::path::Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_mokura-server"))
        .arg("--config")
        .arg(config)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn dbm12_management_commands() {
    let dir = TempDir::new();
    let config = write_config(&dir, None, "");

    let created = run(
        &config,
        &[
            "token", "create", "daily", "--kind", "user", "--scope", "read",
        ],
        "",
    );
    assert!(created.status.success(), "{}", text(&created.stderr));
    assert!(text(&created.stdout).starts_with("mok_"));
    let listed = run(&config, &["token", "list"], "");
    assert!(text(&listed.stdout).contains("daily"));
    assert!(
        run(&config, &["token", "revoke", "daily"], "")
            .status
            .success()
    );
    assert!(
        !run(&config, &["token", "revoke", "daily"], "")
            .status
            .success()
    );

    let set = run(&config, &["user", "set-password"], "correct horse\n");
    assert!(set.status.success(), "{}", text(&set.stderr));
    let metrics = run(&config, &["metrics"], "");
    assert!(text(&metrics.stdout).starts_with("day,name,count"));
}

/// 連不上時說得出要檢查什麼，而且不把密碼印出來。
#[test]
fn dbm12_connection_errors_are_actionable() {
    let dir = TempDir::new();
    let config = write_config(&dir, Some("not-the-password-ZZZ"), "");
    if testing::backend() == Backend::Postgres {
        connection_errors(&config);
    }

    // 指定日誌資料夾，開發版的預設是專案根目錄的 logs/
    std::fs::write(&config, "data_dir = \"data\"\nlog_dir = \"logs\"\n").unwrap();
    let missing = run(&config, &["serve"], "");
    assert!(text(&missing.stderr).contains("[database]"));
    // 改用 SQLite 時漏刪 PostgreSQL 的欄位：拒絕，而不是默默換庫
    std::fs::write(
        &config,
        "data_dir = \"data\"\n[database]\nbackend = \"sqlite\"\nhost = \"h\"\n",
    )
    .unwrap();
    let mixed = run(&config, &["token", "list"], "");
    assert!(!mixed.status.success());
    assert!(
        text(&mixed.stderr).contains("sqlite"),
        "{}",
        text(&mixed.stderr)
    );
}

fn connection_errors(config: &std::path::Path) {
    let denied = run(config, &["token", "list"], "");
    assert!(!denied.status.success());
    let message = text(&denied.stderr);
    assert!(
        message.contains("password_file") && !message.contains("ZZZ"),
        "{message}"
    );

    std::fs::write(
        config,
        "data_dir = \"data\"\n[database]\nhost = \"127.0.0.1\"\nport = 1\n\
         database = \"x\"\nuser = \"y\"\npassword_file = \"password\"\n",
    )
    .unwrap();
    let unreachable = run(config, &["token", "list"], "");
    let message = text(&unreachable.stderr);
    assert!(message.contains("host、port"), "{message}");
}

/// IDX-02、IDX-03、MIG-03：停服務期間的改動啟動時補齊；`reindex` 與 `import` 後查得到。
#[test]
fn dbm16_catch_up_reindex_and_import() {
    use mokura_server::app::{App, lock};
    use mokura_server::search::Filter;

    let dir = TempDir::new();
    let file = write_config(&dir, None, "");
    let config = || mokura_server::config::Config::load(&file).unwrap();
    let vault = dir.0.join("data").join("vault");
    std::fs::create_dir_all(&vault).unwrap();
    // 超過全量建立的門檻（500 篇）
    for n in 0..620 {
        std::fs::write(vault.join(format!("n{n}.md")), format!("第{n}篇的內容\n")).unwrap();
    }
    let all = Filter {
        include_hidden: true,
        ..Filter::default()
    };
    let hits = |app: &App, query: &str| lock(&app.index).search(query, &all, 1000).unwrap().len();
    {
        let app = App::open(config()).unwrap();
        assert_eq!(lock(&app.index).count().unwrap(), 620);
        assert_eq!(hits(&app, "內容"), 620);
    }
    std::fs::write(vault.join("n1.md"), "改成鳳梨酥\n").unwrap();
    std::fs::remove_file(vault.join("n2.md")).unwrap();
    std::fs::write(vault.join("新.md"), "外面新增的鳳梨酥\n").unwrap();
    {
        let app = App::open(config()).unwrap();
        assert_eq!(hits(&app, "鳳梨酥"), 2);
        assert_eq!(lock(&app.index).count().unwrap(), 620);
    }

    let rebuilt = run(&file, &["reindex"], "");
    assert!(rebuilt.status.success(), "{}", text(&rebuilt.stderr));
    assert!(
        text(&rebuilt.stdout).contains("620"),
        "{}",
        text(&rebuilt.stdout)
    );

    let source = dir.0.join("匯入來源");
    std::fs::create_dir_all(&source).unwrap();
    for n in 0..30 {
        std::fs::write(source.join(format!("m{n}.md")), "匯入的芒果冰\n").unwrap();
    }
    let imported = run(&file, &["import", source.to_str().unwrap()], "");
    assert!(imported.status.success(), "{}", text(&imported.stderr));
    let app = App::open(config()).unwrap();
    assert_eq!(hits(&app, "芒果冰"), 30);
}

/// DL-079：`backup`／`restore` 指令在這一輪的後端可用；還原只灌空的資料庫。
#[test]
fn dl079_backup_and_restore_commands() {
    let dir = TempDir::new();
    let config = write_config(&dir, None, "");
    let created = run(
        &config,
        &["token", "create", "甲", "--kind", "user", "--scope", "read"],
        "",
    );
    assert!(created.status.success(), "{}", text(&created.stderr));
    let backups = dir.0.join("備份");
    let saved = run(&config, &["backup", backups.to_str().unwrap()], "");
    assert!(saved.status.success(), "{}", text(&saved.stderr));
    let file = text(&saved.stdout).trim().to_owned();
    let refused = run(&config, &["restore", &file], "");
    assert!(!refused.status.success());
    assert!(
        text(&refused.stderr).contains("已有資料"),
        "{}",
        text(&refused.stderr)
    );

    let other = TempDir::new();
    let fresh = write_config(&other, None, "");
    let restored = run(&fresh, &["restore", &file], "");
    assert!(restored.status.success(), "{}", text(&restored.stderr));
    assert!(text(&run(&fresh, &["token", "list"], "").stdout).contains("甲"));
}

/// DL-080：`mokura-server config show` 列出各欄位生效值與來源，不讀出也不印出密碼。
#[test]
fn dl080_config_show_hides_secrets_and_shows_sources() {
    let dir = TempDir::new();
    let pw_file = dir.0.join("pw");
    std::fs::write(&pw_file, "file-secret-do-not-print-777\n").unwrap();
    let cfg_file = dir.0.join("mokura.toml");
    std::fs::write(
        &cfg_file,
        "data_dir = \"data\"\n[database]\nhost = \"toml.lan\"\ndatabase = \"mokuradb\"\n\
         user = \"mokurauser\"\npassword_file = \"pw\"\n",
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_mokura-server"))
        .arg("--config")
        .arg(&cfg_file)
        .args(["config", "show"])
        .env("MOKURA_DB_HOST", "env.lan")
        .env("MOKURA_DB_PORT", "6432")
        .env("MOKURA_DB_PASSWORD", "env-secret-do-not-print-888")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let stderr = text(&output.stderr);
    assert!(stdout.contains("host\tenv.lan\tenv"), "{stdout}");
    assert!(stdout.contains("port\t6432\tenv"), "{stdout}");
    assert!(stdout.contains("database\tmokuradb\t檔案"), "{stdout}");
    assert!(stdout.contains("backend\tpostgres\t預設"), "{stdout}");
    assert!(
        stdout.contains("password\t已設定來源（password_file）\t檔案"),
        "{stdout}"
    );
    assert!(!stdout.contains("file-secret-do-not-print-777"), "{stdout}");
    assert!(!stdout.contains("env-secret-do-not-print-888"), "{stdout}");
    assert!(!stderr.contains("file-secret-do-not-print-777"), "{stderr}");
    assert!(!stderr.contains("env-secret-do-not-print-888"), "{stderr}");

    // TOML 無 [database] 時由 MOKURA_DB_BACKEND=sqlite 提供
    let bare_cfg = dir.0.join("bare.toml");
    std::fs::write(&bare_cfg, "data_dir = \"data\"\n").unwrap();
    let sqlite_out = Command::new(env!("CARGO_BIN_EXE_mokura-server"))
        .arg("--config")
        .arg(&bare_cfg)
        .args(["config", "show"])
        .env("MOKURA_DB_BACKEND", "sqlite")
        .output()
        .unwrap();
    assert!(sqlite_out.status.success(), "{}", text(&sqlite_out.stderr));
    let sqlite_stdout = text(&sqlite_out.stdout);
    assert!(
        sqlite_stdout.contains("backend\tsqlite\tenv"),
        "{sqlite_stdout}"
    );
    assert!(
        sqlite_stdout.contains("password\t不使用\t預設"),
        "{sqlite_stdout}"
    );
}

/// N1（issue #84）：`mokura-server import` 在報告輸出略過的非 Markdown、無副檔名（空與非空）、
/// 巢狀資料夾與彙總隱藏資料夾，並明顯標示非空檔。
#[test]
fn n1_cli_import_prints_skipped_non_markdown_and_hidden_summary() {
    let dir = TempDir::new();
    let cfg = write_config(&dir, None, "");
    let source = dir.0.join("export");
    std::fs::create_dir_all(source.join("sub")).unwrap();
    std::fs::create_dir_all(source.join(".meta")).unwrap();
    std::fs::write(source.join("ok.md"), "# 正常筆記\n").unwrap();
    std::fs::write(source.join("empty_no_ext"), b"").unwrap();
    std::fs::write(source.join("sub/README"), b"important").unwrap();
    std::fs::write(source.join("sub/extra.csv"), b"a,b\n").unwrap();
    std::fs::write(source.join(".meta/a.json"), b"{}").unwrap();
    std::fs::write(source.join(".meta/b.json"), b"[1]").unwrap();

    let imported = run(&cfg, &["import", source.to_str().unwrap()], "");
    assert!(imported.status.success(), "{}", text(&imported.stderr));
    let stdout = text(&imported.stdout);
    assert!(
        stdout.contains("匯入筆記 1、圖片 0、略過 5 個檔案"),
        "{stdout}"
    );
    assert!(stdout.contains("  empty_no_ext\t0 位元組"), "{stdout}");
    assert!(stdout.contains("  [非空] sub/README\t9 位元組"), "{stdout}");
    assert!(
        stdout.contains("  [非空] sub/extra.csv\t4 位元組"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  [非空] .meta/\t5 位元組（含 2 個檔案）"),
        "{stdout}"
    );
}
