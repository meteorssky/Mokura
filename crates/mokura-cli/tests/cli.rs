//! T32：每個指令對臨時服務跑正常與錯誤案例，直接執行 `mokura` 執行檔。

use std::io::Write as _;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use mokura_server::app::{App, lock};
use mokura_server::config::Config;
use mokura_server::state::{Kind, NewToken, Scope};
use serde_json::Value;

struct Env {
    dir: std::path::PathBuf,
    url: String,
    token: String,
    app: Arc<App>,
}

fn setup(name: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("mokura-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let data = dir.join("data").to_string_lossy().replace('\\', "/");
    let mut config = Config::parse(&format!("data_dir = \"{data}\"")).unwrap();
    config.database = Some(mokura_server::db::testing::database(&dir));
    let app = App::open(config).unwrap();
    let token = lock(&app.state)
        .issue(&NewToken {
            label: "cli".into(),
            kind: Kind::User,
            scope: Scope::Write,
            days: Some(1),
        })
        .unwrap()
        .0;
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let serving = app.clone();
    std::thread::spawn(move || {
        runtime
            .block_on(mokura_server::serve(
                serving,
                listener,
                std::future::pending(),
            ))
            .unwrap();
    });
    Env {
        dir,
        url,
        token,
        app,
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        mokura_server::db::testing::release_under(&self.dir);
    }
}

impl Env {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mokura"));
        command
            .args(args)
            .env("MOKURA_URL", &self.url)
            .env("MOKURA_TOKEN", &self.token)
            .env("MOKURA_CLI_CONFIG", self.dir.join("cli.toml"));
        command
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .command(args)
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

    #[track_caller]
    fn ok(&self, args: &[&str], input: &str) -> String {
        let output = self.run(args, input);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    #[track_caller]
    fn fails(&self, args: &[&str], input: &str, exit: i32) -> String {
        let output = self.run(args, input);
        assert_eq!(output.status.code(), Some(exit), "{args:?}");
        String::from_utf8(output.stderr).unwrap()
    }

    fn file(&self, path: &str) -> String {
        std::fs::read_to_string(self.app.store.vault().join(path)).unwrap()
    }
}

#[test]
fn t32_commands_succeed_and_fail_as_documented() {
    let env = setup("commands");
    assert_eq!(
        env.ok(&["new", "工作/週報.md"], "# 週報\n\n## 進度\n完成部署\n"),
        "工作/週報.md\n"
    );
    env.fails(&["new", "工作/週報.md"], "x", 3);
    env.fails(&["new", "../x.md"], "x", 2);
    assert_eq!(
        env.ok(&["get", "工作/週報.md"], ""),
        "# 週報\n\n## 進度\n完成部署\n"
    );
    assert_eq!(
        env.ok(&["get", "工作/週報.md", "--section", "進度"], ""),
        "## 進度\n完成部署\n"
    );
    assert!(env.fails(&["get", "沒有.md"], "", 4).contains("提示"));
    assert_eq!(
        env.ok(&["outline", "工作/週報.md"], ""),
        "# 週報\n## 進度\n"
    );
    assert!(env.ok(&["ls", "工作"], "").contains("工作/週報.md"));
    assert!(env.ok(&["search", "部署"], "").contains("完成部署"));

    env.ok(
        &["append", "工作/週報.md", "第二件事", "--heading", "進度"],
        "",
    );
    assert!(env.file("工作/週報.md").ends_with("完成部署\n第二件事\n"));
    env.ok(&["append", "工作/週報.md"], "從標準輸入\n");
    assert!(env.file("工作/週報.md").ends_with("第二件事\n從標準輸入\n"));

    let before = env.file("工作/週報.md");
    assert!(
        env.ok(&["put", "工作/週報.md", "--dry-run"], "新\n")
            .contains("試跑")
    );
    assert_eq!(env.file("工作/週報.md"), before);
    let conflict = env.fails(
        &["put", "工作/週報.md", "--base-hash", "0000"],
        "我的版本\n",
        3,
    );
    assert!(
        conflict.contains("+我的版本") && conflict.contains("-# 週報"),
        "{conflict}"
    );
    env.ok(&["put", "工作/週報.md"], "覆寫後\n");
    assert_eq!(env.file("工作/週報.md"), "覆寫後\n");

    let log: Value = serde_json::from_str(&env.ok(&["--json", "log", "工作/週報.md"], "")).unwrap();
    let versions = log["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 4);
    let newest = versions[0]["commit"].as_str().unwrap();
    let oldest = versions[3]["commit"].as_str().unwrap();
    // DL-093：user key 拿不到舊版本內容與差異、也不能還原（退出碼 5）；device token 才行
    env.fails(&["diff", "工作/週報.md", oldest, newest], "", 5);
    env.fails(&["restore", "工作/週報.md", oldest], "", 5);
    let device_token = lock(&env.app.state)
        .issue(&NewToken {
            label: "cli-device".into(),
            kind: Kind::Device,
            scope: Scope::Write,
            days: Some(1),
        })
        .unwrap()
        .0;
    let diff_out = env
        .command(&["diff", "工作/週報.md", oldest, newest])
        .env("MOKURA_TOKEN", &device_token)
        .output()
        .unwrap();
    assert!(diff_out.status.success());
    assert!(
        String::from_utf8(diff_out.stdout)
            .unwrap()
            .contains("+覆寫後")
    );
    assert!(env.ok(&["log", "工作/週報.md"], "").contains("api:cli"));
    let restore_out = env
        .command(&["restore", "工作/週報.md", oldest])
        .env("MOKURA_TOKEN", &device_token)
        .output()
        .unwrap();
    assert!(restore_out.status.success());
    assert!(env.file("工作/週報.md").starts_with("# 週報"));

    env.ok(&["new", "索引.md"], "[週](工作/週報.md)\n");
    let preview = env.ok(
        &["mv", "工作/週報.md", "歸檔/週報.md", "--links", "--dry-run"],
        "",
    );
    assert!(preview.contains("更新連結：索引.md"), "{preview}");
    env.ok(&["mv", "工作/週報.md", "歸檔/週報.md", "--links"], "");
    assert_eq!(env.file("索引.md"), "[週](歸檔/週報.md)\n");
    assert!(
        env.ok(&["rm", "歸檔/週報.md", "--dry-run"], "")
            .contains("試跑")
    );
    env.file("歸檔/週報.md");
    env.ok(&["rm", "歸檔/週報.md"], "");
    env.fails(&["get", "歸檔/週報.md"], "", 4);

    let first = env.ok(&["capture", "靈感一"], "");
    let second = env.ok(&["capture", "靈感二"], "");
    assert!(first.starts_with("_agent_inbox/記錄 ") && first != second);
    env.ok(&["capture", "寫到指定處", "--to", "隨手.md"], "");
    assert_eq!(env.file("隨手.md"), "寫到指定處\n");

    env.ok(
        &["new", "連結.md"],
        "[[隨手]] [[不存在]] [壞](沒有.md) [好](隨手.md) ![圖](a.png)\n",
    );
    let broken: Value = serde_json::from_str(&env.ok(&["--json", "check-links"], "")).unwrap();
    let targets: Vec<&str> = broken["broken"]
        .as_array()
        .unwrap()
        .iter()
        .map(|link| link["target"].as_str().unwrap())
        .collect();
    // 第一個是前面改名時更新過、之後目標又被刪掉的連結
    assert_eq!(targets, ["歸檔/週報.md", "不存在", "沒有.md"]);

    // token 子指令已移除；說明指向 Web 設定頁與服務端主機指令
    env.fails(&["token", "list"], "", 2);
    let help = env.ok(&["--help"], "");
    assert!(
        help.contains("Web 設定頁") && help.contains("mokura-server token"),
        "{help}"
    );

    let readonly = lock(&env.app.state)
        .issue(&NewToken {
            label: "cli-read".into(),
            kind: Kind::User,
            scope: Scope::Read,
            days: Some(1),
        })
        .unwrap()
        .0;
    let output = env
        .command(&["new", "x.md"])
        .env("MOKURA_TOKEN", readonly)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(5));
    assert!(env.ok(&["status"], "").contains("索引筆數"));
    env.fails(&["nonsense"], "", 2);

    let output = env
        .command(&["--url", "http://127.0.0.1:9", "status"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
}

/// T32：兩個行程同時 append 同一篇，不遺失任何一筆。
#[test]
fn t32_parallel_append_processes() {
    let env = setup("append");
    env.ok(&["new", "日報.md"], "# 日報\n");
    let env = Arc::new(env);
    let workers: Vec<_> = ["甲", "乙", "丙"]
        .into_iter()
        .map(|who| {
            let env = env.clone();
            std::thread::spawn(move || {
                for n in 0..8 {
                    env.ok(&["append", "日報.md", &format!("{who}{n}")], "");
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let content = env.file("日報.md");
    for who in ["甲", "乙", "丙"] {
        for n in 0..8 {
            assert!(content.contains(&format!("\n{who}{n}\n")), "{content}");
        }
    }
}

/// Windows PowerShell 用管線傳 token 會帶 BOM 與 CRLF。會寫入認證管理員，需手動執行：
/// `cargo test -p mokura-cli --test cli -- --ignored`
#[test]
#[ignore]
fn login_accepts_token_with_bom() {
    let env = setup("login");
    let input = format!("\u{feff}{}\r\n", env.token);
    let output = env.run(&["login", &env.url], &input);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    env.ok(&["logout"], "");
}
