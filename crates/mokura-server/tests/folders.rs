//! 目錄端點、權限、隱藏隔離、Git 復原與限流整合測試（W20、DL-100）。

mod common;

use common::{Client, Server, TempDir, config};
use mokura_server::app::lock;
use mokura_server::restore_vault;
use mokura_server::state::{Kind, Scope};
use serde_json::{Value, json};

fn start(extra: &str) -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, extra));
    (dir, server)
}

struct WebSession {
    client: Client,
    cookie: String,
    csrf: String,
}

impl WebSession {
    fn login(server: &Server, password: &str) -> Self {
        lock(&server.app.state).set_password(password).unwrap();
        let client = server.client("");
        let reply = client.post("/web/login", json!({"password": password}));
        let cookie = reply
            .header("set-cookie")
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let csrf = reply.expect(200)["csrf"].as_str().unwrap().to_owned();
        Self {
            client,
            cookie,
            csrf,
        }
    }

    fn get(&self, path: &str) -> common::Reply {
        self.client
            .send("GET", path, &[("cookie", self.cookie.as_str())], Vec::new())
    }

    fn post(&self, path: &str, body: Value) -> common::Reply {
        self.client.send(
            "POST",
            path,
            &[
                ("cookie", self.cookie.as_str()),
                ("x-mokura-csrf", self.csrf.as_str()),
                ("content-type", "application/json"),
            ],
            serde_json::to_vec(&body).unwrap(),
        )
    }
}

#[test]
fn w20_dl100_folders_permissions_validation_and_git() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse folder");
    let anon = server.client("");
    let user_read = server.client(&server.token("u-read", Kind::User, Scope::Read));
    let user_write = server.client(&server.token("u-write", Kind::User, Scope::Write));
    let device_read = server.client(&server.token("d-read", Kind::Device, Scope::Read));
    let device_write = server.client(&server.token("d-write", Kind::Device, Scope::Write));
    let agent_read = server.client(&server.token("a-read", Kind::Agent, Scope::Read));
    let agent_write = server.client(&server.token("a-write", Kind::Agent, Scope::Write));

    anon.get("/api/v1/folders").expect(401);
    anon.post("/api/v1/folders", json!({"path": "x"}))
        .expect(401);

    for forbidden in [&user_read, &device_read, &agent_read, &agent_write] {
        forbidden
            .post("/api/v1/folders", json!({"path": "不可建"}))
            .expect(403);
    }

    let created = web
        .post("/api/v1/folders", json!({"path": "專案/子目錄"}))
        .expect(201);
    assert_eq!(created["path"], "專案/子目錄");
    assert!(created["commit"].as_str().is_some());
    assert!(server.vault().join("專案/子目錄/.gitkeep").is_file());
    let log = server.git(&["log", "-1", "--format=%B"]);
    assert!(log.contains("Mokura-Source: web"), "{log}");

    let by_user = user_write
        .post("/api/v1/folders", json!({"path": "ScriptFolder/e\u{301}"}))
        .expect(201);
    assert_eq!(by_user["path"], "ScriptFolder/\u{e9}");
    let log = server.git(&["log", "-1", "--format=%B"]);
    assert!(log.contains("Mokura-Source: api:u-write"), "{log}");

    device_write
        .post("/api/v1/folders", json!({"path": "裝置資料夾"}))
        .expect(201);

    // 不分大小寫重名、已有目錄、已有筆記、不合法路徑
    web.post("/api/v1/folders", json!({"path": "專案/子目錄"}))
        .expect(409);
    web.post("/api/v1/folders", json!({"path": "scriptfolder/é"}))
        .expect(409);
    web.post("/api/v1/folders", json!({"path": "SCRIPTFOLDER/新"}))
        .expect(409);
    user_write.create("既有筆記.md", "# 內容\n");
    web.post("/api/v1/folders", json!({"path": "既有筆記.md"}))
        .expect(409);

    for bad in [
        "",
        "/",
        "../escape",
        "a/../b",
        "C:/abs",
        "a\\b",
        ".hidden",
        "a/.hidden",
        "con",
        "trailing ",
        "trailing.",
        "a/",
    ] {
        web.post("/api/v1/folders", json!({"path": bad}))
            .expect(400);
    }

    let listed = web.get("/api/v1/folders").expect(200)["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        listed,
        vec![
            "ScriptFolder",
            "ScriptFolder/\u{e9}",
            "專案",
            "專案/子目錄",
            "裝置資料夾"
        ]
    );

    // MCP 工具清單未新增目錄工具
    let tools = agent_write.mcp("tools/list", json!({})).expect(200)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(!tools.iter().any(|name| name.contains("folder")));
    server.stop();
}

#[test]
fn w20_dl100_private_and_excluded_folders_hidden_from_keys() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\", \"工作/祕密\"]\n");
    let web = WebSession::login(&server, "correct horse priv");
    let device = server.client(&server.token("dev", Kind::Device, Scope::Write));
    let user_w = server.client(&server.token("u-w", Kind::User, Scope::Write));
    let user_r = server.client(&server.token("u-r", Kind::User, Scope::Read));
    let agent_r = server.client(&server.token("a-r", Kind::Agent, Scope::Read));

    web.post("/api/v1/folders", json!({"path": "日記/旅行"}))
        .expect(201);
    web.post("/api/v1/folders", json!({"path": "工作/公開空夾"}))
        .expect(201);
    web.post("/api/v1/folders", json!({"path": "工作/祕密"}))
        .expect(201);
    device.create("純私密夾/機密.md", "---\nprivate: true\n---\nsecret\n");
    device.create("混合夾/公開.md", "# 公開\n");
    device.create("混合夾/私密.md", "---\nprivate: true\n---\nsecret\n");
    device.create(
        "只含私密子夾/內層/機密.md",
        "---\nprivate: true\n---\nsecret\n",
    );

    // Web 與 Device 看得見所有資料夾
    for owner in [web.get("/api/v1/folders"), device.get("/api/v1/folders")] {
        let list = owner.expect(200)["folders"].to_string();
        for expected in ["日記", "日記/旅行", "工作/祕密", "純私密夾", "只含私密子夾"]
        {
            assert!(list.contains(expected), "{expected} missing from {list}");
        }
    }

    // 所有 key 都看不到排除資料夾、純私密資料夾、只含私密子夾的父資料夾
    for key in [&user_w, &user_r, &agent_r] {
        let list = key.get("/api/v1/folders").expect(200)["folders"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(list, vec!["工作", "工作/公開空夾", "混合夾"]);
    }

    // User write key 嘗試在排除或私密資料夾建立目錄時一律回 404（不洩漏存在與否）
    for hidden_path in ["日記", "日記/新", "工作/祕密", "純私密夾", "純私密夾/子夾"]
    {
        assert_eq!(
            user_w
                .post("/api/v1/folders", json!({"path": hidden_path}))
                .expect(404),
            user_w
                .post("/api/v1/folders", json!({"path": "日記/不存在的子夾"}))
                .expect(404),
            "{hidden_path}"
        );
    }

    // 可見資料夾已存在仍回 409；在可見資料夾下新建子目錄成功
    user_w
        .post("/api/v1/folders", json!({"path": "工作"}))
        .expect(409);
    user_w
        .post("/api/v1/folders", json!({"path": "混合夾/新子夾"}))
        .expect(201);
    server.stop();
}

#[test]
fn w20_dl100_restart_recovery_external_gitkeep_and_restore() {
    let dir = TempDir::new();
    let cfg = config(&dir.0, "");
    let server = Server::start(cfg.clone());
    let web = WebSession::login(&server, "correct horse recover");

    web.post("/api/v1/folders", json!({"path": "保留空夾/深層"}))
        .expect(201);
    let commits_before = server.commits();

    // 外部新增未 commit 的 .gitkeep：reconcile 應正常記進歷程且索引不出錯
    let ext_dir = server.vault().join("外部空夾");
    std::fs::create_dir_all(&ext_dir).unwrap();
    std::fs::write(ext_dir.join(".gitkeep"), b"").unwrap();
    let reconciled = server
        .app
        .store
        .reconcile(&mokura_server::writer::Source::External)
        .unwrap();
    assert_eq!(reconciled, vec!["外部空夾/.gitkeep"]);
    assert_eq!(server.commits(), commits_before + 1);

    // 外部刪除 .gitkeep：reconcile 應正常記進歷程
    std::fs::remove_file(ext_dir.join(".gitkeep")).unwrap();
    let removed = server
        .app
        .store
        .reconcile(&mokura_server::writer::Source::External)
        .unwrap();
    assert_eq!(removed, vec!["外部空夾/.gitkeep"]);

    // 外部寫入未 commit 的資料夾後重啟：recovery 應自動補記且不把 .gitkeep 寫入索引
    let rec_dir = server.vault().join("重啟復原夾");
    std::fs::create_dir_all(&rec_dir).unwrap();
    std::fs::write(rec_dir.join(".gitkeep"), b"").unwrap();
    server.stop();

    let reopened = Server::start(cfg.clone());
    let folders = reopened
        .client(&reopened.token("dev", Kind::Device, Scope::Read))
        .get("/api/v1/folders")
        .expect(200)["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(folders.contains(&"保留空夾/深層".to_owned()), "{folders:?}");
    assert!(folders.contains(&"重啟復原夾".to_owned()), "{folders:?}");
    // 索引不存 .gitkeep
    let notes = reopened
        .client(&reopened.token("dev2", Kind::Device, Scope::Read))
        .get("/api/v1/notes")
        .expect(200)["notes"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(notes, 0);
    reopened.stop();

    // 清空筆記庫後執行 restore_vault：空資料夾必須透過 .gitkeep 還原
    let vault_dir = cfg.vault_dir();
    std::fs::remove_dir_all(&vault_dir).unwrap();
    std::fs::create_dir_all(&vault_dir).unwrap();
    restore_vault(&cfg).unwrap();
    assert!(vault_dir.join("保留空夾/深層/.gitkeep").is_file());
    assert!(vault_dir.join("重啟復原夾/.gitkeep").is_file());
}

#[test]
fn w20_dl100_folder_write_rate_limited() {
    let (_dir, server) = start("[limits]\nagent_writes_per_hour = 2\n");
    let user_w = server.client(&server.token("u-limit", Kind::User, Scope::Write));
    user_w
        .post("/api/v1/folders", json!({"path": "f1"}))
        .expect(201);
    user_w
        .post("/api/v1/folders", json!({"path": "f2"}))
        .expect(201);
    let limited = user_w.post("/api/v1/folders", json!({"path": "f3"}));
    assert_eq!(limited.status, 429);
    assert!(
        limited
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("retry-after")),
        "{:?}",
        limited.headers
    );
    server.stop();
}

#[test]
fn w20_dl100_leftover_and_attachment_folders_not_listed() {
    let (_dir, server) = start("[limits]\nagent_writes_per_hour = 1\n");
    let web = WebSession::login(&server, "correct horse folder");
    std::fs::create_dir_all(server.vault().join("attachments")).unwrap();
    std::fs::write(server.vault().join("attachments/a.png"), b"png").unwrap();
    std::fs::create_dir_all(server.vault().join("刪光了/子層")).unwrap();
    // Web 登入者不受每小時寫入上限
    for name in ["甲", "乙/丙"] {
        web.post("/api/v1/folders", json!({"path": name}))
            .expect(201);
    }
    let listed = web.get("/api/v1/folders").expect(200)["folders"].clone();
    assert_eq!(listed, json!(["乙", "乙/丙", "甲"]));
    server.stop();
}
