//! 主機管理指令接資料庫（DBM-12、DL-029）：用真的執行檔。

mod common;

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

use common::TempDir;
use mokura_server::db::testing;

fn write_config(dir: &TempDir, password: &str, extra: &str) -> std::path::PathBuf {
    let settings = testing::for_directory(&dir.0);
    let tls = serde_json::to_value(match settings.tls {
        mokura_server::db::TlsMode::VerifyFull => "verify-full",
        mokura_server::db::TlsMode::Require => "require",
        mokura_server::db::TlsMode::Disable => "disable",
    })
    .unwrap();
    std::fs::write(dir.0.join("password"), format!("{password}\n")).unwrap();
    let file = dir.0.join("mokura.toml");
    std::fs::write(
        &file,
        format!(
            "data_dir = \"data\"\n[database]\nhost = \"{}\"\nport = {}\ndatabase = \"{}\"\n\
             user = \"{}\"\npassword_file = \"password\"\ntls = {tls}\nschema_prefix = \"{}\"\n{extra}",
            settings.host, settings.port, settings.database, settings.user, settings.schema_prefix,
        ),
    )
    .unwrap();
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
    let password = testing::for_directory(&dir.0).password.0;
    let config = write_config(&dir, &password, "");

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
    let config = write_config(&dir, "not-the-password-ZZZ", "");
    let denied = run(&config, &["token", "list"], "");
    assert!(!denied.status.success());
    let message = text(&denied.stderr);
    assert!(
        message.contains("password_file") && !message.contains("ZZZ"),
        "{message}"
    );

    std::fs::write(
        &config,
        "data_dir = \"data\"\n[database]\nhost = \"127.0.0.1\"\nport = 1\n\
         database = \"x\"\nuser = \"y\"\npassword_file = \"password\"\n",
    )
    .unwrap();
    let unreachable = run(&config, &["token", "list"], "");
    let message = text(&unreachable.stderr);
    assert!(message.contains("host、port"), "{message}");

    // 指定日誌資料夾，開發版的預設是專案根目錄的 logs/
    std::fs::write(&config, "data_dir = \"data\"\nlog_dir = \"logs\"\n").unwrap();
    let missing = run(&config, &["serve"], "");
    assert!(text(&missing.stderr).contains("[database]"));
}

/// IDX-02、IDX-03、MIG-03：停服務期間的改動啟動時補齊；`reindex` 與 `import` 後查得到。
#[test]
fn dbm16_catch_up_reindex_and_import() {
    use mokura_server::app::{App, lock};
    use mokura_server::search::Filter;

    let dir = TempDir::new();
    let password = testing::for_directory(&dir.0).password.0;
    let file = write_config(&dir, &password, "");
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
