//! 短記錄與冪等鍵整合測試（F34、F36、DL-087、DL-099）。

mod common;

use std::sync::{Arc, Barrier};

use common::{Client, Server, TempDir, config};
use mokura_core::hash::content_hash;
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

    fn post_memo(&self, key: &str, body: Value) -> common::Reply {
        self.client.send(
            "POST",
            "/api/v1/journal",
            &[
                ("cookie", self.cookie.as_str()),
                ("x-mokura-csrf", self.csrf.as_str()),
                ("content-type", "application/json"),
                ("idempotency-key", key),
            ],
            serde_json::to_vec(&body).unwrap(),
        )
    }

    fn get(&self, path: &str) -> common::Reply {
        self.client
            .send("GET", path, &[("cookie", self.cookie.as_str())], Vec::new())
    }

    fn patch(&self, path: &str, body: Value) -> common::Reply {
        self.client.send(
            "PATCH",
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

fn post_memo(client: &Client, key: &str, body: Value) -> common::Reply {
    client.send(
        "POST",
        "/api/v1/journal",
        &[
            ("content-type", "application/json"),
            ("idempotency-key", key),
        ],
        serde_json::to_vec(&body).unwrap(),
    )
}

#[test]
fn f36_dl099_permission_matrix_and_private_exclusion() {
    let (_dir, server) = start("exclude_from_agents = [\"私密夾\"]\n");
    let web = WebSession::login(&server, "correct horse memo");
    let anon = server.client("");
    let user_read = server.client(&server.token("u-read", Kind::User, Scope::Read));
    let user_write = server.client(&server.token("u-write", Kind::User, Scope::Write));
    let device_read = server.client(&server.token("d-read", Kind::Device, Scope::Read));
    let device_write = server.client(&server.token("d-write", Kind::Device, Scope::Write));
    let agent_read = server.client(&server.token("a-read", Kind::Agent, Scope::Read));
    let agent_write = server.client(&server.token("a-write", Kind::Agent, Scope::Write));

    // 未登入回 401
    anon.get("/api/v1/journal").expect(401);
    post_memo(
        &anon,
        "k0",
        json!({"date": "2026-12-16", "time": "09:00", "content": "hi"}),
    )
    .expect(401);

    // Web 會話、Device 可寫、User 可寫可新增；唯讀與 Agent key 一律 403
    let created = web
        .post_memo(
            "web-1",
            json!({"date": "2026-12-16", "time": "09:00", "content": "Web 短記錄"}),
        )
        .expect(201);
    let hash = created["entry"]["hash"].as_str().unwrap().to_owned();

    post_memo(
        &device_write,
        "dev-1",
        json!({"date": "2026-12-16", "time": "09:05", "content": "Device 短記錄"}),
    )
    .expect(201);
    let u_created = post_memo(
        &user_write,
        "usr-1",
        json!({"date": "2026-12-16", "time": "09:10", "content": "User 短記錄"}),
    )
    .expect(201);
    let u_hash = u_created["entry"]["hash"].as_str().unwrap().to_owned();

    for forbidden in [&user_read, &device_read, &agent_read, &agent_write] {
        post_memo(
            forbidden,
            "forbid-post",
            json!({"date": "2026-12-16", "time": "09:20", "content": "nope"}),
        )
        .expect(403);
        forbidden
            .call(
                "PATCH",
                "/api/v1/journal/2026-12-16/09:00",
                json!({"content": "x", "base_hash": hash}),
            )
            .expect(403);
        forbidden
            .delete(&format!(
                "/api/v1/journal/2026-12-16/09:00?base_hash={hash}"
            ))
            .expect(403);
    }

    // 每日檔標記 private: true 後，對 User/Agent key 讀寫皆視為不存在（404／不回傳），Web 與 Device 仍可存取
    std::fs::write(
        server.vault().join("journal/2026/2026-12-15.md"),
        "---\ntype: daily\nprivate: true\n---\n\n## 20:00\n私密短記錄\n",
    )
    .unwrap();

    let web_list = web.get("/api/v1/journal?limit=20").expect(200);
    assert!(
        web_list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["date"] == "2026-12-15")
    );
    let user_list = user_write.get("/api/v1/journal?limit=20").expect(200);
    assert!(
        !user_list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["date"] == "2026-12-15")
    );
    let agent_list = agent_read.get("/api/v1/journal?limit=20").expect(200);
    assert!(
        !agent_list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["date"] == "2026-12-15")
    );

    // User 可寫 key 對私密每日檔的寫、改、刪一律 404（不洩漏存在與否）
    post_memo(
        &user_write,
        "priv-post",
        json!({"date": "2026-12-15", "time": "21:00", "content": "probe"}),
    )
    .expect(404);
    user_write
        .call(
            "PATCH",
            "/api/v1/journal/2026-12-15/20:00",
            json!({"content": "probe", "base_hash": u_hash}),
        )
        .expect(404);
    user_write
        .delete(&format!(
            "/api/v1/journal/2026-12-15/20:00?base_hash={u_hash}"
        ))
        .expect(404);

    // 排除資料夾 memos：所有一般 API key 視為不存在
    let (_d2, excluded_server) = start("exclude_from_agents = [\"journal\"]\n");
    let ex_web = WebSession::login(&excluded_server, "correct horse memo");
    let ex_user = excluded_server.client(&excluded_server.token("u-w", Kind::User, Scope::Write));
    ex_web
        .post_memo(
            "ex-w",
            json!({"date": "2026-12-16", "time": "10:00", "content": "隱藏在排除夾"}),
        )
        .expect(201);
    assert!(
        ex_user.get("/api/v1/journal").expect(200)["entries"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    post_memo(
        &ex_user,
        "ex-u",
        json!({"date": "2026-12-16", "time": "10:05", "content": "不可寫"}),
    )
    .expect(404);

    // commit 來源標示在 Git trailer
    let log = server.git(&["log", "--format=%B", "-n", "1"]);
    assert!(log.contains("Mokura-Source: api:u-write"), "{log}");
}

#[test]
fn f36_validation_conflict_pagination_and_html_sanitization() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse memo");

    // 缺少 Idempotency-Key -> 400
    web.client
        .send(
            "POST",
            "/api/v1/journal",
            &[
                ("cookie", web.cookie.as_str()),
                ("x-mokura-csrf", web.csrf.as_str()),
                ("content-type", "application/json"),
            ],
            serde_json::to_vec(&json!({"date": "2026-12-16", "time": "09:00", "content": "x"}))
                .unwrap(),
        )
        .expect(400);

    // 空白、含分界行、未閉合 code fence -> 422
    for bad in ["   \n", "a\n## 12:34\nb", "```\ncode"] {
        web.post_memo(
            &format!("bad-{}", content_hash(bad.as_bytes())),
            json!({"date": "2026-12-16", "time": "09:00", "content": bad}),
        )
        .expect(422);
    }

    // 超過 64 KB -> 413
    let huge = "a".repeat(64 * 1024 + 1);
    web.post_memo(
        "too-big",
        json!({"date": "2026-12-16", "time": "09:00", "content": huge}),
    )
    .expect(413);

    // 同分鐘用秒、秒重複往後找空位，並測試 XSS 過濾與倒序分頁
    let r1 = web
        .post_memo(
            "m1",
            json!({"date": "2026-12-16", "time": "10:00:05", "content": "第一則 <script>alert(1)</script>"}),
        )
        .expect(201);
    assert_eq!(r1["entry"]["time"], "10:00");
    assert!(!r1["entry"]["html"].as_str().unwrap().contains("<script"));

    let r2 = web
        .post_memo(
            "m2",
            json!({"date": "2026-12-16", "time": "10:00:05", "content": "第二則"}),
        )
        .expect(201);
    assert_eq!(r2["entry"]["time"], "10:00:05");

    let r3 = web
        .post_memo(
            "m3",
            json!({"date": "2026-12-16", "time": "10:00:05", "content": "第三則"}),
        )
        .expect(201);
    assert_eq!(r3["entry"]["time"], "10:00:06");

    web.post_memo(
        "m4",
        json!({"date": "2026-12-15", "time": "22:00", "content": "昨天"}),
    )
    .expect(201);

    // 分頁 limit=2：不重複、不遺漏
    let p1 = web.get("/api/v1/journal?limit=2").expect(200);
    assert_eq!(p1["has_more"], true);
    assert_eq!(p1["entries"].as_array().unwrap().len(), 2);

    let p2 = web
        .get(&format!(
            "/api/v1/journal?before={}&before_time={}&limit=2",
            p1["next_before"].as_str().unwrap(),
            p1["next_before_time"].as_str().unwrap(),
        ))
        .expect(200);
    assert_eq!(p2["has_more"], false);
    let mut all_ids = Vec::new();
    for page in [&p1, &p2] {
        for item in page["entries"].as_array().unwrap() {
            all_ids.push(format!(
                "{} {}",
                item["date"].as_str().unwrap(),
                item["time"].as_str().unwrap()
            ));
        }
    }
    assert_eq!(
        all_ids,
        [
            "2026-12-16 10:00:06",
            "2026-12-16 10:00:05",
            "2026-12-16 10:00",
            "2026-12-15 22:00",
        ]
    );

    // before=2026-12-16（不帶 before_time）只回傳該日之前
    let before_day = web
        .get("/api/v1/journal?before=2026-12-16&limit=10")
        .expect(200);
    assert_eq!(before_day["entries"].as_array().unwrap().len(), 1);
    assert_eq!(before_day["entries"][0]["date"], "2026-12-15");

    // PATCH 錯 base_hash 回 409，對的成功並保留其他則
    let current_hash = p1["entries"][0]["hash"].as_str().unwrap().to_owned();
    web.patch(
        "/api/v1/journal/2026-12-16/10:00:06",
        json!({"content": "改", "base_hash": "wrong-hash"}),
    )
    .expect(409);

    let patched = web
        .patch(
            "/api/v1/journal/2026-12-16/10:00:06",
            json!({"content": "第三則已更新", "base_hash": current_hash}),
        )
        .expect(200);
    let after_patch_hash = patched["entry"]["hash"].as_str().unwrap().to_owned();
    assert_eq!(patched["entry"]["content"], "第三則已更新");

    // DELETE 缺 base_hash 回 400、舊 hash 回 409、正確 hash 成功；刪光時保留檔案
    web.delete("/api/v1/journal/2026-12-16/10:00:06")
        .expect(400);
    web.delete(&format!(
        "/api/v1/journal/2026-12-16/10:00:06?base_hash={current_hash}"
    ))
    .expect(409);

    let d1 = web
        .delete(&format!(
            "/api/v1/journal/2026-12-16/10:00:06?base_hash={after_patch_hash}"
        ))
        .expect(200);
    let h2 = d1["hash"].as_str().unwrap().to_owned();
    let d2 = web
        .delete(&format!(
            "/api/v1/journal/2026-12-16/10:00:05?base_hash={h2}"
        ))
        .expect(200);
    let h3 = d2["hash"].as_str().unwrap().to_owned();
    web.delete(&format!("/api/v1/journal/2026-12-16/10:00?base_hash={h3}"))
        .expect(200);

    let daily_path = server.vault().join("journal/2026/2026-12-16.md");
    assert!(daily_path.exists());
    let remaining = std::fs::read_to_string(&daily_path).unwrap();
    assert!(remaining.contains("type: daily"));
    assert!(!remaining.contains("## "));
}

#[test]
fn f34_idempotency_replay_mismatch_concurrency_and_crash_recovery() {
    let (_dir, server) = start("");
    let writer = server.writer();
    let commits_before = server.commits();

    // 1. 同鍵同內容重送回原結果、不重寫也不增加 commit
    let body = json!({"date": "2026-12-16", "time": "11:00", "content": "冪等測試"});
    let first = post_memo(&writer, "same-key", body.clone()).expect(201);
    assert_eq!(server.commits(), commits_before + 1);
    let second = post_memo(&writer, "same-key", body.clone()).expect(201);
    assert_eq!(first["entry"], second["entry"]);
    assert_eq!(server.commits(), commits_before + 1);

    // 2. 同鍵不同內容回 422
    post_memo(
        &writer,
        "same-key",
        json!({"date": "2026-12-16", "time": "11:00", "content": "篡改內容"}),
    )
    .expect(422);
    assert_eq!(server.commits(), commits_before + 1);

    // 3. 並行同鍵只寫一次
    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::new();
    for _ in 0..6 {
        let client = writer.clone();
        let b = barrier.clone();
        handles.push(std::thread::spawn(move || {
            b.wait();
            post_memo(
                &client,
                "concurrent-key",
                json!({"date": "2026-12-16", "time": "12:00", "content": "並行只寫一次"}),
            )
            .expect(201)
        }));
    }
    let results: Vec<Value> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    for r in &results {
        assert_eq!(r["entry"], results[0]["entry"]);
    }
    assert_eq!(server.commits(), commits_before + 2);

    // 4. 模擬「檔案已寫入但結果尚未記錄就當機」後重送：不可寫出第二則
    let crash_body = json!({"date": "2026-12-16", "time": "13:00", "content": "當機復原測試"});
    let target_path = mokura_core::memo::daily_path("2026-12-16").unwrap();
    let req_hash = content_hash(
        format!(
            "POST /api/v1/journal\0{}\0{}\0{}",
            "2026-12-16", "13:00", "當機復原測試"
        )
        .as_bytes(),
    );
    server
        .app
        .store
        .append_memo(
            &target_path,
            mokura_core::memo::MemoTime::parse("13:00").unwrap(),
            "當機復原測試",
            &mokura_server::writer::Source::Web,
            true,
            |assigned| {
                lock(&server.app.state).record_pending_idempotency(
                    "crash-key",
                    &req_hash,
                    target_path.as_str(),
                    &assigned.to_string(),
                )
            },
        )
        .unwrap();
    let commits_after_crash_write = server.commits();

    let recovered = post_memo(&writer, "crash-key", crash_body).expect(201);
    assert_eq!(recovered["entry"]["time"], "13:00");
    assert_eq!(recovered["entry"]["content"], "當機復原測試");
    assert_eq!(server.commits(), commits_after_crash_write);

    let file_text =
        std::fs::read_to_string(server.vault().join("journal/2026/2026-12-16.md")).unwrap();
    assert_eq!(file_text.matches("當機復原測試").count(), 1);
}

#[test]
fn f34_idempotency_db_and_backup_never_store_memo_content() {
    let (dir, server) = start("");
    let writer = server.writer();
    let secret_marker = "SECRET-MEMO-MARKER-DO-NOT-PERSIST-9f8e7d";
    let body = json!({
        "date": "2026-12-16",
        "time": "15:00",
        "content": format!("**{secret_marker}**"),
    });

    let first = post_memo(&writer, "no-content-key", body.clone()).expect(201);
    assert_eq!(first["entry"]["content"], format!("**{secret_marker}**"));
    assert!(
        first["entry"]["html"]
            .as_str()
            .unwrap()
            .contains(&format!("<strong>{secret_marker}</strong>"))
    );

    // 同鍵重送須由請求重建 content 與渲染 html，結果一致
    let replay = post_memo(&writer, "no-content-key", body).expect(201);
    assert_eq!(replay, first);

    // 狀態資料庫與產生的備份檔均不得包含任何短記錄內容字串或 HTML
    let backup_dir = dir.0.join("backups");
    let backup_file = lock(&server.app.state).backup(&backup_dir).unwrap();
    let backup_text = std::fs::read_to_string(&backup_file).unwrap();
    assert!(!backup_text.contains(secret_marker));
    assert!(!backup_text.contains("<strong>"));
    assert!(backup_text.contains("no-content-key"));
    assert!(backup_text.contains("journal/2026/2026-12-16.md"));

    // SQLite 狀態資料庫實體檔亦不得含該內容字串
    let state_db = server
        .app
        .config
        .data_dir
        .join(mokura_server::state::SQLITE_FILE);
    if state_db.exists() {
        let raw_db = std::fs::read(&state_db).unwrap();
        let needle = secret_marker.as_bytes();
        assert!(
            !raw_db.windows(needle.len()).any(|w| w == needle),
            "app_state.db 不可儲存筆記內容"
        );
    }
}
