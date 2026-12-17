//! 首頁釘選端點、權限、私密隔離、改名跟隨、並行寫入與壞檔保護整合測試（W21、DL-105）。

mod common;

use std::sync::{Arc, Barrier};

use common::{Client, Server, TempDir, config};
use mokura_server::app::lock;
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

    fn delete(&self, path: &str) -> common::Reply {
        self.client.send(
            "DELETE",
            path,
            &[
                ("cookie", self.cookie.as_str()),
                ("x-mokura-csrf", self.csrf.as_str()),
            ],
            Vec::new(),
        )
    }
}

#[test]
fn w21_dl105_pins_permissions_idempotency_limit_and_git() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse pins");
    let anon = server.client("");
    let user_read = server.client(&server.token("u-read", Kind::User, Scope::Read));
    let user_write = server.client(&server.token("u-write", Kind::User, Scope::Write));
    let device_read = server.client(&server.token("d-read", Kind::Device, Scope::Read));
    let device_write = server.client(&server.token("d-write", Kind::Device, Scope::Write));
    let agent_read = server.client(&server.token("a-read", Kind::Agent, Scope::Read));
    let agent_write = server.client(&server.token("a-write", Kind::Agent, Scope::Write));

    web.post(
        "/api/v1/notes",
        json!({"path": "工作/週報.md", "content": "# 週報\n"}),
    )
    .expect(201);
    web.post("/api/v1/folders", json!({"path": "專案"}))
        .expect(201);

    // 未登入一概 401
    anon.get("/api/v1/pins").expect(401);
    anon.post(
        "/api/v1/pins",
        json!({"path": "工作/週報.md", "kind": "note"}),
    )
    .expect(401);
    anon.delete("/api/v1/pins?path=工作/週報.md&kind=note")
        .expect(401);

    // 唯讀與 agent key 不可寫入（403）
    for forbidden in [&user_read, &device_read, &agent_read, &agent_write] {
        forbidden
            .post(
                "/api/v1/pins",
                json!({"path": "工作/週報.md", "kind": "note"}),
            )
            .expect(403);
        forbidden
            .delete("/api/v1/pins?path=%E5%B7%A5%E4%BD%9C/%E9%80%B1%E5%A0%B1.md&kind=note")
            .expect(403);
        forbidden.get("/api/v1/pins").expect(200);
    }

    // 路徑與型別驗證
    for bad in [
        "",
        "/",
        "../escape.md",
        "C:/abs.md",
        "a\\b.md",
        ".mokura/pins.toml",
        "專案/",
        "con.md",
    ] {
        web.post("/api/v1/pins", json!({"path": bad, "kind": "note"}))
            .expect(400);
    }
    web.post("/api/v1/pins", json!({"path": "not-md", "kind": "note"}))
        .expect(400);
    web.post("/api/v1/pins", json!({"path": "不存在.md", "kind": "note"}))
        .expect(404);
    web.post(
        "/api/v1/pins",
        json!({"path": "不存在夾", "kind": "folder"}),
    )
    .expect(404);

    // Web 會話釘選筆記，並寫入 .mokura/pins.toml 與 Git commit
    let created = web
        .post(
            "/api/v1/pins",
            json!({"path": "工作/週報.md", "kind": "note"}),
        )
        .expect(201);
    assert_eq!(created["changed"], true);
    assert_eq!(created["pin"]["path"], "工作/週報.md");
    assert_eq!(created["pin"]["kind"], "note");
    assert!(created["commit"].as_str().is_some());
    assert!(server.vault().join(".mokura/pins.toml").is_file());
    let log = server.git(&["log", "-1", "--format=%B"]);
    assert!(log.contains("Mokura-Source: web"), "{log}");

    // 重複釘選為冪等，不重複新增也不多出 commit
    let head_before = server.git(&["rev-parse", "HEAD"]);
    let again = web
        .post(
            "/api/v1/pins",
            json!({"path": "工作/週報.md", "kind": "note"}),
        )
        .expect(200);
    assert_eq!(again["changed"], false);
    assert_eq!(again["pin"]["pinned_at"], created["pin"]["pinned_at"]);
    assert_eq!(server.git(&["rev-parse", "HEAD"]), head_before);

    // 非 agent 可寫 key 與裝置 key 亦可釘選，來源標示正確
    let by_user = user_write
        .post("/api/v1/pins", json!({"path": "專案", "kind": "folder"}))
        .expect(201);
    assert_eq!(by_user["pin"]["kind"], "folder");
    let log = server.git(&["log", "-1", "--format=%B"]);
    assert!(log.contains("Mokura-Source: api:u-write"), "{log}");

    let list = user_read.get("/api/v1/pins").expect(200)["pins"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0]["path"], "工作/週報.md");
    assert_eq!(list[1]["path"], "專案");

    // 取消釘選
    let removed = device_write
        .delete("/api/v1/pins?path=%E5%B0%88%E6%A1%88&kind=folder")
        .expect(200);
    assert_eq!(removed["changed"], true);
    assert!(removed["commit"].as_str().is_some());
    let log = server.git(&["log", "-1", "--format=%B"]);
    assert!(log.contains("Mokura-Source: desktop"), "{log}");

    // 再刪一次回 404
    device_write
        .delete("/api/v1/pins?path=%E5%B0%88%E6%A1%88&kind=folder")
        .expect(404);

    // 上限 50 個
    for i in 1..50 {
        let p = format!("limit-{i}.md");
        user_write.create(&p, "# x\n");
        user_write
            .post("/api/v1/pins", json!({"path": p, "kind": "note"}))
            .expect(201);
    }
    user_write.create("limit-over.md", "# over\n");
    user_write
        .post(
            "/api/v1/pins",
            json!({"path": "limit-over.md", "kind": "note"}),
        )
        .expect(400);
    // 已達上限時，重複釘選既有項目仍為冪等 200
    web.post(
        "/api/v1/pins",
        json!({"path": "工作/週報.md", "kind": "note"}),
    )
    .expect(200);

    // MCP 工具清單未新增釘選工具
    let tools = agent_write.mcp("tools/list", json!({})).expect(200)["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(!tools.iter().any(|name| name.contains("pin")));

    server.stop();
}

#[test]
fn w21_dl105_private_and_excluded_isolation() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\", \"工作/祕密\"]\n");
    let web = WebSession::login(&server, "correct horse priv pins");
    let device = server.client(&server.token("dev", Kind::Device, Scope::Write));
    let user_w = server.client(&server.token("u-w", Kind::User, Scope::Write));
    let user_r = server.client(&server.token("u-r", Kind::User, Scope::Read));
    let agent_r = server.client(&server.token("a-r", Kind::Agent, Scope::Read));

    web.post(
        "/api/v1/notes",
        json!({"path": "公開.md", "content": "# 公開\n"}),
    )
    .expect(201);
    web.post(
        "/api/v1/notes",
        json!({"path": "私密筆記.md", "content": "---\nprivate: true\n---\nsecret\n"}),
    )
    .expect(201);
    web.post("/api/v1/folders", json!({"path": "日記/旅行"}))
        .expect(201);
    web.post(
        "/api/v1/notes",
        json!({"path": "純私密夾/機密.md", "content": "---\nprivate: true\n---\nsecret\n"}),
    )
    .expect(201);

    // Web 釘選公開與私密／排除項目
    for (path, kind) in [
        ("公開.md", "note"),
        ("私密筆記.md", "note"),
        ("日記/旅行", "folder"),
        ("純私密夾", "folder"),
    ] {
        web.post("/api/v1/pins", json!({"path": path, "kind": kind}))
            .expect(201);
    }

    // Web 與 Device 看得見全部 4 項
    for owner in [web.get("/api/v1/pins"), device.get("/api/v1/pins")] {
        let items = owner.expect(200)["pins"].as_array().unwrap().clone();
        assert_eq!(items.len(), 4);
    }

    // 所有 key 只看得到公開.md
    for key in [&user_w, &user_r, &agent_r] {
        let items = key.get("/api/v1/pins").expect(200)["pins"]
            .as_array()
            .unwrap()
            .clone();
        let paths: Vec<_> = items
            .iter()
            .map(|v| v["path"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(paths, vec!["公開.md"]);
    }

    // key 嘗試釘選或刪除私密／排除項目一律回 404，且不可影響 owner 的釘選
    user_w
        .post(
            "/api/v1/pins",
            json!({"path": "私密筆記.md", "kind": "note"}),
        )
        .expect(404);
    user_w
        .post(
            "/api/v1/pins",
            json!({"path": "日記/旅行", "kind": "folder"}),
        )
        .expect(404);
    user_w
        .post(
            "/api/v1/pins",
            json!({"path": "純私密夾", "kind": "folder"}),
        )
        .expect(404);
    user_w
        .delete("/api/v1/pins?path=%E7%A7%81%E5%AF%86%E7%AD%86%E8%A8%98.md&kind=note")
        .expect(404);
    user_w
        .delete("/api/v1/pins?path=%E6%97%A5%E8%A8%98/%E6%97%85%E8%A1%8C&kind=folder")
        .expect(404);
    user_w
        .delete("/api/v1/pins?path=%E7%B4%94%E7%A7%81%E5%AF%86%E5%A4%BE&kind=folder")
        .expect(404);

    assert_eq!(
        web.get("/api/v1/pins").expect(200)["pins"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    server.stop();
}

#[test]
fn w21_dl105_rename_follows_and_deleted_target_omitted() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse move pins");

    web.post(
        "/api/v1/notes",
        json!({"path": "專題/筆記.md", "content": "# 筆記\n"}),
    )
    .expect(201);
    web.post("/api/v1/folders", json!({"path": "專題/子夾"}))
        .expect(201);
    web.post(
        "/api/v1/notes",
        json!({"path": "獨立.md", "content": "# 獨立\n"}),
    )
    .expect(201);

    web.post("/api/v1/pins", json!({"path": "專題", "kind": "folder"}))
        .expect(201);
    web.post(
        "/api/v1/pins",
        json!({"path": "專題/子夾", "kind": "folder"}),
    )
    .expect(201);
    web.post(
        "/api/v1/pins",
        json!({"path": "專題/筆記.md", "kind": "note"}),
    )
    .expect(201);
    web.post("/api/v1/pins", json!({"path": "獨立.md", "kind": "note"}))
        .expect(201);

    // 單篇筆記改名／搬移
    web.post(
        "/api/v1/move",
        json!({"from": "獨立.md", "to": "搬家/新筆記.md"}),
    )
    .expect(200);

    // 資料夾搬移（本身與底下的子資料夾、筆記一併更新）
    web.post("/api/v1/move", json!({"from": "專題", "to": "歸檔/舊專題"}))
        .expect(200);

    let pins: Vec<(String, String)> = web.get("/api/v1/pins").expect(200)["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["kind"].as_str().unwrap().to_owned(),
                v["path"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        pins,
        vec![
            ("folder".to_owned(), "歸檔/舊專題".to_owned()),
            ("folder".to_owned(), "歸檔/舊專題/子夾".to_owned()),
            ("note".to_owned(), "歸檔/舊專題/筆記.md".to_owned()),
            ("note".to_owned(), "搬家/新筆記.md".to_owned()),
        ]
    );

    // 刪除筆記後不回傳該項，但不刪 pins.toml 條目；還原後重新出現
    let note = web.get("/api/v1/notes/搬家/新筆記.md").expect(200);
    let hash = note["hash"].as_str().unwrap();
    web.delete(&format!("/api/v1/notes/搬家/新筆記.md?base_hash={hash}"))
        .expect(200);

    let after_delete: Vec<String> = web.get("/api/v1/pins").expect(200)["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        after_delete,
        vec!["歸檔/舊專題", "歸檔/舊專題/子夾", "歸檔/舊專題/筆記.md"]
    );
    let raw_toml = std::fs::read_to_string(server.vault().join(".mokura/pins.toml")).unwrap();
    assert!(raw_toml.contains("搬家/新筆記.md"));

    // 從最近刪除還原後，釘選自動恢復
    let deleted = web.get("/api/v1/deleted").expect(200)["deleted"]
        .as_array()
        .unwrap()
        .clone();
    let rev = deleted[0]["commit"].as_str().unwrap();
    web.post(
        "/api/v1/restore",
        json!({"path": "搬家/新筆記.md", "rev": rev}),
    )
    .expect(200);

    let after_restore: Vec<String> = web.get("/api/v1/pins").expect(200)["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        after_restore,
        vec![
            "歸檔/舊專題",
            "歸檔/舊專題/子夾",
            "歸檔/舊專題/筆記.md",
            "搬家/新筆記.md"
        ]
    );

    server.stop();
}

#[test]
fn w21_dl105_concurrent_adds_do_not_lose_entries() {
    let (_dir, server) = start("");
    let writer = server.client(&server.token("writer", Kind::User, Scope::Write));
    let n = 10;
    for i in 0..n {
        writer.create(&format!("p{i}.md"), &format!("# {i}\n"));
    }

    let barrier = Arc::new(Barrier::new(n));
    let mut handles = Vec::new();
    for i in 0..n {
        let client = server.client(&server.token(&format!("w-{i}"), Kind::User, Scope::Write));
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            client
                .post(
                    "/api/v1/pins",
                    json!({"path": format!("p{i}.md"), "kind": "note"}),
                )
                .expect(201);
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }

    let pins = writer.get("/api/v1/pins").expect(200)["pins"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(pins.len(), n);
    let mut paths: Vec<String> = pins
        .iter()
        .map(|v| v["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    let expected: Vec<String> = (0..n).map(|i| format!("p{i}.md")).collect();
    assert_eq!(paths, expected);

    server.stop();
}

#[test]
fn w21_dl105_corrupt_file_returns_error_and_preserves_contents() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse corrupt pins");

    web.post(
        "/api/v1/notes",
        json!({"path": "正常.md", "content": "# 正常\n"}),
    )
    .expect(201);
    std::fs::create_dir_all(server.vault().join(".mokura")).unwrap();
    let broken = "[[pins]\nthis is broken toml = = =\n";
    let pins_path = server.vault().join(".mokura/pins.toml");
    std::fs::write(&pins_path, broken).unwrap();

    // 讀、寫、刪釘選皆回錯誤，且不覆蓋原本檔案
    web.get("/api/v1/pins").expect(422);
    web.post("/api/v1/pins", json!({"path": "正常.md", "kind": "note"}))
        .expect(422);
    web.delete("/api/v1/pins?path=%E6%AD%A3%E5%B8%B8.md&kind=note")
        .expect(422);
    assert_eq!(std::fs::read_to_string(&pins_path).unwrap(), broken);

    // 服務與其他筆記操作（含改名）仍正常運作，也不覆蓋壞掉的 pins.toml
    assert_eq!(
        web.get("/api/v1/notes").expect(200)["notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    web.post(
        "/api/v1/move",
        json!({"from": "正常.md", "to": "正常改名.md"}),
    )
    .expect(200);
    assert_eq!(std::fs::read_to_string(&pins_path).unwrap(), broken);

    server.stop();
}
