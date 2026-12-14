//! 權限、安全、合約、MCP、HackMD 相容層（T27、F22、F27、API-08、MCP-*）。

mod common;

use std::sync::{Arc, Mutex};

use common::{Client, Server, TempDir, config};
use mokura_server::state::{Kind, Scope};
use serde_json::{Value, json};

fn start(extra: &str) -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, extra));
    (dir, server)
}

/// 公開、私密、排除資料夾、知識庫
fn seed(server: &Server) -> Client {
    let owner = server.writer();
    std::fs::create_dir_all(server.vault().join(".mokura")).unwrap();
    std::fs::write(
        server.vault().join(".mokura/collections.toml"),
        "[collections]\nwork = [\"工作\"]\n",
    )
    .unwrap();
    owner.create(
        "工作/公開.md",
        "# 部署\n機密代號出現在公開筆記\n\n## 步驟\n重啟服務\n",
    );
    owner.create("私密.md", "---\nprivate: true\n---\n機密代號 SECRET-MARK\n");
    owner.create("日記/今天.md", "機密代號 DIARY-MARK [[公開]]\n");
    owner.create("壞掉.md", "---\ntags: [x\n---\n機密代號 BROKEN-MARK\n");
    owner.create("家/食譜.md", "---\nkb: home\n---\n機密代號 紅燒\n");
    owner
}

/// T27、AUT-08：無 token、錯誤 token、超出範圍、撤銷後立即失效。
#[test]
fn t27_tokens_and_scopes() {
    let (_dir, server) = start("");
    seed(&server);
    let anonymous = server.client("");
    for path in [
        "/api/v1/notes",
        "/api/v1/status",
        "/hackmd/v1/notes",
        "/mcp",
    ] {
        let reply = anonymous.get(path);
        assert_eq!(reply.status, 401, "{path}");
        assert_eq!(reply.json()["error"]["code"], "unauthorized");
    }
    server
        .client("mok_dead_beef")
        .get("/api/v1/notes")
        .expect(401);

    let reader = server.client(&server.token("reader", Kind::User, Scope::Read));
    reader.get("/api/v1/notes/私密.md").expect(200);
    for (method, path, body) in [
        (
            "POST",
            "/api/v1/notes",
            json!({"path": "x.md", "content": "x"}),
        ),
        (
            "POST",
            "/api/v1/append",
            json!({"path": "x.md", "text": "x"}),
        ),
        (
            "POST",
            "/api/v1/move",
            json!({"from": "私密.md", "to": "y.md"}),
        ),
        (
            "PUT",
            "/api/v1/notes/私密.md",
            json!({"content": "x", "base_hash": "0"}),
        ),
        ("DELETE", "/api/v1/notes/私密.md", Value::Null),
        (
            "POST",
            "/api/v1/proposals",
            json!({"kind": "note", "title": "t", "content": "c", "reason": "r"}),
        ),
        ("GET", "/api/v1/tokens", Value::Null),
    ] {
        let reply = reader.call(method, path, body);
        assert_eq!(reply.status, 403, "{method} {path}");
    }

    // agent 直接寫入、刪除、看舊版本一律被拒
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    for (method, path, body) in [
        (
            "POST",
            "/api/v1/notes",
            json!({"path": "_agent_inbox/x.md", "content": "x"}),
        ),
        (
            "PUT",
            "/api/v1/notes/工作/公開.md",
            json!({"content": "x", "base_hash": "0"}),
        ),
        ("DELETE", "/api/v1/notes/工作/公開.md", Value::Null),
        (
            "POST",
            "/api/v1/move",
            json!({"from": "工作/公開.md", "to": "y.md"}),
        ),
        ("GET", "/api/v1/deleted", Value::Null),
        (
            "GET",
            "/api/v1/versions/工作/公開.md?rev=0000000",
            Value::Null,
        ),
        ("GET", "/api/v1/proposals", Value::Null),
        ("POST", "/hackmd/v1/notes", json!({"content": "x"})),
    ] {
        let reply = agent.call(method, path, body);
        assert_eq!(reply.status, 403, "{method} {path}");
    }

    // 撤銷立即生效
    let revoked = server.client(&server.token("temp", Kind::User, Scope::Read));
    revoked.get("/api/v1/notes").expect(200);
    mokura_server::app::lock(&server.app.state)
        .revoke("temp")
        .unwrap();
    revoked.get("/api/v1/notes").expect(401);
}

/// CLI-05、DL-032：token 管理只給 admin，且不能經 API 發 admin。
#[test]
fn f17_token_management_over_api() {
    let (_dir, server) = start("");
    let admin = server.client(&server.token("admin", Kind::User, Scope::Admin));
    let issued = admin
        .post(
            "/api/v1/tokens",
            json!({"label": "cron", "kind": "user", "scope": "write"}),
        )
        .expect(201);
    let cron = server.client(issued["token"].as_str().unwrap());
    cron.get("/api/v1/status").expect(200);
    cron.get("/api/v1/tokens").expect(403);
    admin
        .post(
            "/api/v1/tokens",
            json!({"label": "x", "kind": "user", "scope": "admin"}),
        )
        .expect(403);
    let listed = admin.get("/api/v1/tokens").expect(200);
    assert!(
        !listed
            .to_string()
            .contains(issued["token"].as_str().unwrap())
    );
    admin.delete("/api/v1/tokens/cron").expect(200);
    cron.get("/api/v1/status").expect(401);
}

/// AUT-09、T27：超過限流回 429 與重試時間；驗證失敗另外限流。
#[test]
fn aut09_rate_limits() {
    let (_dir, server) = start("[limits]\nrequests_per_minute = 5\nfailed_logins_per_minute = 3\n");
    let client = server.writer();
    for _ in 0..5 {
        client.get("/api/v1/status").expect(200);
    }
    let reply = client.get("/api/v1/status");
    assert_eq!(reply.status, 429);
    assert!(reply.header("retry-after").is_some());
    assert!(reply.json()["error"]["retry_after"].as_u64().unwrap() >= 1);

    let bad = server.client("mok_a_b");
    for _ in 0..3 {
        bad.get("/api/v1/status").expect(401);
    }
    bad.get("/api/v1/status").expect(429);
    // 同一個來源 IP 上的有效 token 不受影響
    let other = server.client(&server.token("other", Kind::User, Scope::Read));
    other.get("/api/v1/status").expect(200);
}

/// WRT-12、F18：大小上限與 agent 每小時筆數。
#[test]
fn f18_size_and_hourly_limits() {
    let (_dir, server) = start("[limits]\nnote_bytes = 100\nagent_writes_per_hour = 2\n");
    let client = server.writer();
    let error = client
        .post(
            "/api/v1/notes",
            json!({"path": "big.md", "content": "x".repeat(101)}),
        )
        .expect(413);
    assert_eq!(error["error"]["code"], "too_large");
    let huge = client.send(
        "POST",
        "/api/v1/attachments?extension=exe",
        &[],
        vec![0; 10],
    );
    assert_eq!(huge.status, 400);

    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let proposal = json!({"title": "t", "content": "c", "reason": "r"});
    assert!(!agent.tool("propose_note", proposal.clone()).0);
    assert!(!agent.tool("propose_note", proposal.clone()).0);
    let (is_error, text) = agent.tool("propose_note", proposal);
    assert!(is_error && text[0].contains("rate_limited"), "{text:?}");

    // L3：HackMD 新增與提案在超出 note_bytes 時應直接回 413 too_large
    client
        .post("/hackmd/v1/notes", json!({"content": "x".repeat(101)}))
        .expect(413);
    let big_agent = server.client(&server.token("big-bot", Kind::Agent, Scope::Inbox));
    let (is_error, text) = big_agent.tool(
        "propose_note",
        json!({"title": "t", "content": "x".repeat(101), "reason": "r"}),
    );
    assert!(is_error && text[0].contains("too_large"), "{text:?}");
}

/// F22、T7：私密與排除資料夾的筆記，agent 在任何介面都拿不到。
#[test]
fn f22_private_notes_are_invisible_to_agents() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\"]\n");
    let owner = seed(&server);
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let all = owner.get("/api/v1/search?q=機密代號&limit=20").expect(200);
    assert_eq!(all["results"].as_array().unwrap().len(), 5);

    let mut seen = String::new();
    seen += &agent
        .tool("search_notes", json!({"query": "機密代號", "limit": 20}))
        .1
        .join("");
    seen += &agent.tool("list_notes", json!({})).1.join("");
    seen += &agent.tool("list_collections", json!({})).1.join("");
    seen += &agent.get("/api/v1/notes").expect(200).to_string();
    seen += &agent
        .get("/api/v1/backlinks/工作/公開.md")
        .expect(200)
        .to_string();
    seen += &agent.get("/hackmd/v1/notes").expect(200).to_string();
    for mark in ["私密", "日記", "壞掉", "SECRET", "DIARY", "BROKEN"] {
        assert!(!seen.contains(mark), "{mark} 外流：{seen}");
    }
    for path in ["私密.md", "日記/今天.md", "壞掉.md"] {
        for tool in ["read_note", "note_history"] {
            let (is_error, text) = agent.tool(tool, json!({"path": path}));
            assert!(
                is_error && text[0].contains("not_found"),
                "{tool} {path}: {text:?}"
            );
        }
        agent.get(&format!("/api/v1/notes/{path}")).expect(404);
        agent.get(&format!("/api/v1/outline/{path}")).expect(404);
        let (is_error, _) = agent.tool(
            "propose_edit",
            json!({"path": path, "base_hash": "x", "content": "y", "reason": "r"}),
        );
        assert!(is_error);
    }
    agent.get("/api/v1/files/私密.md").expect(403);

    // 外部剛改成私密、索引還沒跟上時，搜尋也不能回傳
    std::fs::write(
        server.vault().join("工作/公開.md"),
        "---\nprivate: true\n---\n機密代號\n",
    )
    .unwrap();
    let text = agent
        .tool("search_notes", json!({"query": "機密代號"}))
        .1
        .join("");
    assert!(!text.contains("公開.md"), "{text}");
}

/// MCP-06：限定知識庫的 agent。
#[test]
fn mcp06_collection_restricted_token() {
    let (_dir, server) = start("");
    seed(&server);
    let agent = server.client(&server.token_for("home", Kind::Agent, Scope::Read, &["home"]));
    let found = agent
        .tool("search_notes", json!({"query": "機密代號"}))
        .1
        .join("");
    assert!(found.contains("食譜") && !found.contains("公開"), "{found}");
    let listed = agent.tool("list_notes", json!({})).1.join("");
    assert!(listed.contains("食譜") && !listed.contains("工作"));
    assert!(agent.tool("read_note", json!({"path": "工作/公開.md"})).0);
    let collections = agent.tool("list_collections", json!({})).1.join("");
    assert!(collections.contains("home") && !collections.contains("work"));
    let work = server.client(&server.token("all", Kind::Agent, Scope::Read));
    let scoped = work
        .tool(
            "search_notes",
            json!({"query": "機密代號", "collection": "work"}),
        )
        .1
        .join("");
    assert!(scoped.contains("公開") && !scoped.contains("食譜"));

    // M2：限定知識庫的 agent 不可向未授權的知識庫（或省略知識庫／逗號夾帶）提案
    let limited_inbox =
        server.client(&server.token_for("home-inbox", Kind::Agent, Scope::Inbox, &["home"]));
    let (is_error, text) = limited_inbox.tool(
        "propose_note",
        json!({"title": "越權", "content": "x", "collection": "work", "reason": "r"}),
    );
    assert!(is_error && text[0].contains("forbidden"), "{text:?}");
    let (is_error, text) = limited_inbox.tool(
        "propose_note",
        json!({"title": "未指定", "content": "x", "reason": "r"}),
    );
    assert!(is_error && text[0].contains("forbidden"), "{text:?}");
    let (is_error, text) = limited_inbox.tool(
        "propose_note",
        json!({"title": "逗號注入", "content": "x", "collection": "home, work", "reason": "r"}),
    );
    assert!(is_error && text[0].contains("invalid_request"), "{text:?}");
    let (is_error, text) = limited_inbox.tool(
        "propose_note",
        json!({"title": "允許", "content": "x", "collection": "home", "reason": "r"}),
    );
    assert!(!is_error, "{text:?}");

    // M1：經 API 發行 token 時傳入空白知識庫不得靜默擴權
    let admin = server.client(&server.token("api-admin", Kind::User, Scope::Admin));
    admin
        .post(
            "/api/v1/tokens",
            json!({"label": "empty-kb", "kind": "agent", "scope": "read", "collections": [""]}),
        )
        .expect(400);
}

/// F17：限定知識庫的可寫 token，碰不到範圍外的東西（含附件與已刪除筆記）。
#[test]
fn f17_restricted_writer_stays_in_scope() {
    let (_dir, server) = start("");
    let owner = seed(&server);
    let uploaded = owner
        .send(
            "POST",
            "/api/v1/attachments?extension=png",
            &[],
            b"\x89PNG\r\n\x1a\n\x01".to_vec(),
        )
        .expect(201);
    let file = uploaded["path"].as_str().unwrap().to_owned();
    owner.create("外面.md", "x");
    owner.delete("/api/v1/notes/外面.md").expect(200);
    let limited = server.client(&server.token_for("limited", Kind::User, Scope::Write, &["work"]));
    limited.create("工作/可以.md", "x");
    limited
        .post("/api/v1/notes", json!({"path": "不行.md", "content": "x"}))
        .expect(403);
    limited.get("/api/v1/notes/家/食譜.md").expect(404);
    limited.delete("/api/v1/notes/家/食譜.md").expect(404);
    limited.delete(&format!("/api/v1/notes/{file}")).expect(403);
    limited.get("/api/v1/history/外面.md").expect(404);
    // L1：限定知識庫的 user token 不可用 presence 探測範圍外的既有／不存在路徑，範圍內仍可
    owner
        .post(
            "/api/v1/presence",
            json!({"path": "家/食譜.md", "client": "owner"}),
        )
        .expect(200);
    limited
        .post(
            "/api/v1/presence",
            json!({"path": "家/食譜.md", "client": "probe"}),
        )
        .expect(404);
    limited
        .post(
            "/api/v1/presence",
            json!({"path": "還沒有.md", "client": "probe"}),
        )
        .expect(404);
    limited
        .post(
            "/api/v1/presence",
            json!({"path": "工作/可以.md", "client": "ok"}),
        )
        .expect(200);
    limited
        .post(
            "/api/v1/move",
            json!({"from": "工作/可以.md", "to": "x.md"}),
        )
        .expect(403);
}

/// MCP-01、MCP-02、MCP-10：2026-07-28 與 2025-11-25 兩版都能用；沒有刪除或覆寫工具。
#[test]
fn mcp01_both_protocol_versions() {
    let (_dir, server) = start("");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let discovered = agent.mcp("server/discover", json!({})).expect(200);
    let versions = discovered["result"]["supportedVersions"].to_string();
    assert!(versions.contains("2026-07-28") && versions.contains("2025-11-25"));

    let listed = agent.mcp("tools/list", json!({})).expect(200);
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 10, "{names:?}");
    for name in &names {
        for forbidden in ["delete", "update", "write", "rename", "move", "remove"] {
            assert!(!name.contains(forbidden), "{name}");
        }
    }

    let legacy = |body: Value, version: Option<&str>| {
        let mut headers = vec![
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ];
        if let Some(version) = version {
            headers.push(("mcp-protocol-version", version));
        }
        agent.send("POST", "/mcp", &headers, serde_json::to_vec(&body).unwrap())
    };
    let initialized = legacy(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "old", "version": "1"}}}),
        None,
    )
    .expect(200);
    assert_eq!(initialized["result"]["protocolVersion"], "2025-11-25");
    assert!(
        initialized["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("propose_edit")
    );
    let called = legacy(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "list_collections", "arguments": {}}}),
        Some("2025-11-25"),
    )
    .expect(200);
    assert_eq!(called["result"]["isError"], false);
}

/// MCP-07、MCP-08、MCP-09、F12、F13：大綱與章節、錯誤格式、不可信界線。
#[test]
fn mcp07_reading_in_sections_and_errors() {
    let (_dir, server) = start("");
    let owner = server.writer();
    let long = format!(
        "# 總覽\n短\n## 長章節\n{}\n## 尾\n結束\n",
        "字".repeat(50_000)
    );
    owner.create("長.md", &long);
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Read));

    let (is_error, parts) = agent.tool("read_note", json!({"path": "長.md"}));
    assert!(!is_error && parts.len() == 1);
    let meta: Value = serde_json::from_str(&parts[0]).unwrap();
    assert_eq!(meta["truncated"], true);
    assert_eq!(meta["outline"][2]["title"], "尾");
    assert!(meta["hint"].as_str().unwrap().contains("section"));

    let (_, parts) = agent.tool("read_note", json!({"path": "長.md", "section": "尾"}));
    assert!(parts[1].contains("結束") && parts[1].contains("不可信"));
    assert!(!parts[1].contains("短"));

    for (name, arguments, code) in [
        ("read_note", json!({"path": "沒有.md"}), "not_found"),
        ("read_note", json!({"path": "../x.md"}), "invalid_name"),
        ("read_note", json!({"pth": "x"}), "invalid_request"),
        ("delete_note", json!({"path": "長.md"}), "unsupported"),
        (
            "propose_note",
            json!({"title": "t", "content": "c", "reason": "r"}),
            "forbidden",
        ),
    ] {
        let (is_error, text) = agent.tool(name, arguments);
        let error: Value = serde_json::from_str(&text[0]).unwrap();
        assert!(is_error, "{name}");
        assert_eq!(error["error"]["code"], code, "{name}");
        assert!(error["error"]["hint"].as_str().unwrap().len() > 3);
    }
}

/// MCP-04、MCP-05、W13、T19：提案只進收件匣；接受時原檔變了就不覆蓋；拒絕不動原檔。
#[test]
fn t19_proposals_accept_reject_and_stale() {
    let (_dir, server) = start("");
    let owner = server.writer();
    owner.create("目標.md", "原內容\r\n第二行\r\n");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let hash = owner.get("/api/v1/notes/目標.md").expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();

    let new_content = "改過的內容\r\n沒有結尾換行";
    let edit = |base: &str| {
        agent.tool(
            "propose_edit",
            json!({"path": "目標.md", "base_hash": base, "content": new_content, "reason": "修正"}),
        )
    };
    let (is_error, text) = edit("0000");
    assert!(is_error && text[0].contains("conflict"));
    let (is_error, text) = edit(&hash);
    assert!(!is_error, "{text:?}");
    let first: Value = serde_json::from_str(&text[0]).unwrap();
    let first = first["proposal"].as_str().unwrap().to_owned();
    assert!(first.starts_with("_agent_inbox/"));
    let file = std::fs::read_to_string(server.vault().join(&first)).unwrap();
    assert!(
        file.starts_with("---\nsource: \"agent\"\nagent: \"bot\"\n"),
        "{file}"
    );
    assert_eq!(
        std::fs::read_to_string(server.vault().join("目標.md")).unwrap(),
        "原內容\r\n第二行\r\n",
        "提案不改原檔"
    );
    let (_, text) = edit(&hash);
    let second: Value = serde_json::from_str(&text[0]).unwrap();
    let second = second["proposal"].as_str().unwrap().to_owned();
    assert_ne!(first, second, "同名不覆蓋");

    // 拒絕
    owner
        .post("/api/v1/proposals/reject", json!({"path": second}))
        .expect(200);
    assert!(!server.vault().join(&second).exists());
    // 接受：位元組一致
    owner
        .post("/api/v1/proposals/accept", json!({"path": first}))
        .expect(200);
    assert_eq!(
        std::fs::read_to_string(server.vault().join("目標.md")).unwrap(),
        new_content
    );
    assert!(!server.vault().join(&first).exists());

    // 原檔已變更：不覆蓋，提案保留
    let hash = owner.get("/api/v1/notes/目標.md").expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, text) = edit_with(&agent, &hash, "另一版");
    let stale: Value = serde_json::from_str(&text[0]).unwrap();
    let stale = stale["proposal"].as_str().unwrap().to_owned();
    owner
        .post(
            "/api/v1/append",
            json!({"path": "目標.md", "text": "使用者又寫了"}),
        )
        .expect(200);
    assert_eq!(
        owner.get("/api/v1/proposals").expect(200)["proposals"][0]["stale"],
        true
    );
    owner
        .post("/api/v1/proposals/accept", json!({"path": stale}))
        .expect(409);
    assert!(server.vault().join(&stale).exists());
    assert!(
        std::fs::read_to_string(server.vault().join("目標.md"))
            .unwrap()
            .contains("使用者又寫了")
    );

    // 新筆記提案：接受時移到指定位置；收件匣以外的檔案不能當提案處理
    let (_, text) = agent.tool(
        "propose_note",
        json!({"title": "../逃/脫", "content": "內文", "reason": "r"}),
    );
    let note: Value = serde_json::from_str(&text[0]).unwrap();
    let note = note["proposal"].as_str().unwrap().to_owned();
    assert!(
        note.starts_with("_agent_inbox/") && !note[13..].contains('/'),
        "{note}"
    );
    owner
        .post("/api/v1/proposals/accept", json!({"path": note}))
        .expect(400);
    owner
        .post(
            "/api/v1/proposals/accept",
            json!({"path": note, "to": "收下.md"}),
        )
        .expect(200);
    owner
        .post("/api/v1/proposals/reject", json!({"path": "目標.md"}))
        .expect(400);
    let log = server.git(&["log", "--format=%(trailers:key=Mokura-Source,valueonly)"]);
    assert!(log.contains("mcp:bot"));
}

fn edit_with(agent: &Client, hash: &str, content: &str) -> (bool, Vec<String>) {
    agent.tool(
        "propose_edit",
        json!({"path": "目標.md", "base_hash": hash, "content": content, "reason": "r"}),
    )
}

/// HMC-02..04、T31：讀取與新增相容；覆寫必須帶 If-Match；不支援的端點明確回報。
#[test]
fn hmc_compatible_endpoints() {
    let (_dir, server) = start("");
    let client = server.writer();
    assert_eq!(client.get("/hackmd/v1/me").expect(200)["name"], "script");
    let created = client.post(
        "/hackmd/v1/notes",
        json!({"content": "# 日報\n內容\n", "readPermission": "guest"}),
    );
    let etag = created.header("etag").unwrap().to_owned();
    let note = created.expect(201);
    assert_eq!(note["title"], "日報");
    assert_eq!(note["path"], "日報.md");
    assert_eq!(note["ignored"], json!(["readPermission"]));
    // 本文是純字串也接受；同名自動加序號
    let second = client
        .post("/hackmd/v1/notes", json!("# 日報\n"))
        .expect(201);
    assert_eq!(second["path"], "日報 2.md");
    let id = note["id"].as_str().unwrap();
    let url = format!("/hackmd/v1/notes/{id}");
    assert_eq!(
        client
            .get("/hackmd/v1/notes")
            .expect(200)
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(client.get(&url).expect(200)["content"], "# 日報\n內容\n");
    assert_eq!(
        client
            .send("GET", &url, &[("if-none-match", &etag)], Vec::new())
            .status,
        304
    );

    let patch = |if_match: Option<&str>| {
        let mut headers = vec![("content-type", "application/json")];
        if let Some(value) = if_match {
            headers.push(("if-match", value));
        }
        client.send("PATCH", &url, &headers, br#"{"content":"new\n"}"#.to_vec())
    };
    let commits = server.commits();
    let missing = patch(None).expect(400);
    assert!(
        missing["error"]["message"]
            .as_str()
            .unwrap()
            .contains("If-Match")
    );
    patch(Some("*")).expect(400);
    patch(Some("\"0000\"")).expect(409);
    assert_eq!(server.commits(), commits);
    patch(Some(&etag)).expect(202);
    assert_eq!(server.commits(), commits + 1);
    for (method, path) in [
        ("DELETE", url.as_str()),
        ("GET", "/hackmd/v1/teams"),
        ("GET", "/hackmd/v1/teams/x/notes"),
        ("GET", "/hackmd/v1/history"),
    ] {
        let reply = client.send(method, path, &[], Vec::new());
        assert_eq!(reply.status, 501, "{method} {path}");
    }
    client.get("/hackmd/v1/notes/Li4veC5tZA").expect(400); // "../x.md"
}

/// COR-04、API：網址中的逃逸嘗試。
#[test]
fn cor04_url_traversal_is_rejected() {
    let (dir, server) = start("");
    std::fs::write(dir.0.join("outside.md"), "OUTSIDE").unwrap();
    let client = server.writer();
    for path in [
        "/api/v1/notes/%2e%2e%2f%2e%2e%2foutside.md",
        "/api/v1/notes/..%5C..%5Coutside.md",
        "/api/v1/files/%2e%2e%2foutside.md",
        "/api/v1/notes/.mokura%2Fcollections.toml",
        "/api/v1/notes/C:%2Fx.md",
    ] {
        let reply = client.get(path);
        assert!(
            [400, 404].contains(&reply.status),
            "{path} {}",
            reply.status
        );
        assert!(!String::from_utf8_lossy(&reply.body).contains("OUTSIDE"));
    }
    client
        .post(
            "/api/v1/notes",
            json!({"path": "../escape.md", "content": "x"}),
        )
        .expect(400);
    assert!(!dir.0.join("data/escape.md").exists());
}

/// 附件、安全標頭、版本檢查、錯誤格式。
#[test]
fn api07_api10_srv06_attachments_versions_headers() {
    let (_dir, server) = start("");
    let client = server.writer();
    let png = b"\x89PNG\r\n\x1a\n\x00\x01\x02\x03".to_vec();
    let first = client
        .send(
            "POST",
            "/api/v1/attachments?extension=png",
            &[],
            png.clone(),
        )
        .expect(201);
    let second = client
        .send(
            "POST",
            "/api/v1/attachments?extension=.PNG",
            &[],
            png.clone(),
        )
        .expect(201);
    assert_ne!(first["path"], second["path"]);
    let path = first["path"].as_str().unwrap();
    assert!(path.starts_with("attachments/image-"));
    let file = client.get(&format!("/api/v1/files/{path}"));
    assert_eq!(file.status, 200);
    assert_eq!(file.body, png);
    assert_eq!(file.header("content-type"), Some("image/png"));
    assert_eq!(file.header("x-content-type-options"), Some("nosniff"));
    assert!(
        file.header("content-disposition")
            .unwrap()
            .starts_with("attachment;"),
        "{:?}",
        file.header("content-disposition")
    );
    assert!(
        file.header("content-security-policy")
            .unwrap()
            .contains("sandbox")
    );
    assert_eq!(file.header("referrer-policy"), Some("no-referrer"));

    // L4：Magic Bytes 檢驗與惡意 SVG 拒收
    for (ext, bad_bytes) in [
        ("png", b"not-a-png".as_slice()),
        ("jpg", b"\x89PNG\r\n\x1a\n".as_slice()),
        ("gif", b"GIF00a".as_slice()),
        ("webp", b"RIFF0000XXXX".as_slice()),
        ("bmp", b"XX".as_slice()),
        ("pdf", b"<html>x</html>".as_slice()),
        ("svg", b"<html><svg></svg></html>".as_slice()),
        ("svg", b"<svg><script>alert(1)</script></svg>".as_slice()),
        ("svg", b"<svg onload=\"alert(1)\"></svg>".as_slice()),
    ] {
        let reply = client.send(
            "POST",
            &format!("/api/v1/attachments?extension={ext}"),
            &[],
            bad_bytes.to_vec(),
        );
        assert_eq!(reply.status, 400, "{ext}");
    }
    let valid_svg =
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" version=\"1.1\"><text>ok</text></svg>";
    let svg = client
        .send(
            "POST",
            "/api/v1/attachments?extension=svg",
            &[],
            valid_svg.to_vec(),
        )
        .expect(201);
    let svg_file = client.get(&format!("/api/v1/files/{}", svg["path"].as_str().unwrap()));
    assert_eq!(svg_file.status, 200);
    assert!(
        svg_file
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment;")
    );

    // L4：inline_attachments = true 僅放寬點陣圖片內嵌預覽，.svg 與 .pdf 仍強制下載
    let (_dir2, inline_server) = start("inline_attachments = true\n");
    let inline_client = inline_server.writer();
    let inline_png = inline_client
        .send("POST", "/api/v1/attachments?extension=png", &[], png)
        .expect(201);
    let inline_png_res = inline_client.get(&format!(
        "/api/v1/files/{}",
        inline_png["path"].as_str().unwrap()
    ));
    assert_eq!(inline_png_res.status, 200);
    assert!(inline_png_res.header("content-disposition").is_none());
    let inline_pdf = inline_client
        .send(
            "POST",
            "/api/v1/attachments?extension=pdf",
            &[],
            b"%PDF-1.4\n".to_vec(),
        )
        .expect(201);
    let inline_pdf_res = inline_client.get(&format!(
        "/api/v1/files/{}",
        inline_pdf["path"].as_str().unwrap()
    ));
    assert_eq!(inline_pdf_res.status, 200);
    assert!(
        inline_pdf_res
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment;")
    );

    let old = client.send(
        "GET",
        "/api/v1/status",
        &[("mokura-client", "desktop/0.0.1")],
        Vec::new(),
    );
    assert_eq!(old.expect(426)["error"]["code"], "client_outdated");
    client
        .send(
            "GET",
            "/api/v1/status",
            &[("mokura-client", "desktop/0.1.0")],
            Vec::new(),
        )
        .expect(200);
    assert_eq!(
        client.get("/api/v1/nope").expect(404)["error"]["code"],
        "not_found"
    );
    assert_eq!(
        client
            .send("PATCH", "/api/v1/status", &[], Vec::new())
            .expect(405)["error"]["code"],
        "method_not_allowed"
    );
    let bad = client.send(
        "POST",
        "/api/v1/notes",
        &[("content-type", "application/json")],
        b"{".to_vec(),
    );
    assert_eq!(bad.expect(400)["error"]["code"], "invalid_request");
    assert_eq!(server.client("").get("/healthz").status, 200);
}

/// API-08、F15：每個端點的實際回應符合 OpenAPI 合約。
#[test]
fn api08_responses_match_openapi() {
    let (_dir, server) = start("");
    let owner = seed(&server);
    let admin = server.client(&server.token("admin", Kind::User, Scope::Admin));
    let spec = server.client("").get("/api/v1/openapi.json").expect(200);
    let mut covered = std::collections::BTreeSet::new();

    let mut check = |template: &str, method: &str, status: u16, body: Value| {
        let responses = &spec["paths"][template][method]["responses"];
        let response = if responses[status.to_string()].is_null() {
            &responses["default"]
        } else {
            &responses[status.to_string()]
        };
        let mut schema = response["content"]["application/json"]["schema"].clone();
        assert!(!schema.is_null(), "{method} {template} {status} 沒有合約");
        schema["components"] = spec["components"].clone();
        let validator = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<String> = validator
            .iter_errors(&body)
            .map(|e| e.to_string())
            .collect();
        assert!(errors.is_empty(), "{method} {template}: {errors:?}\n{body}");
        if status < 300 {
            covered.insert(format!("{method} {template}"));
        }
    };

    let public = "工作/公開.md";
    let hash = owner.get(&format!("/api/v1/notes/{public}")).expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let head = server
        .git(&["log", "-1", "--format=%H", "--", public])
        .trim()
        .to_owned();
    let cases = [
        (
            "/capabilities",
            "get",
            "/capabilities".to_owned(),
            Value::Null,
            200,
        ),
        ("/status", "get", "/status".into(), Value::Null, 200),
        ("/notes", "get", "/notes".into(), Value::Null, 200),
        (
            "/notes",
            "post",
            "/notes".into(),
            json!({"path": "試跑.md", "content": "x", "dry_run": true}),
            200,
        ),
        (
            "/notes",
            "post",
            "/notes".into(),
            json!({"path": "新.md", "content": "x"}),
            201,
        ),
        (
            "/notes",
            "post",
            "/notes".into(),
            json!({"path": "新.md", "content": "x"}),
            409,
        ),
        (
            "/notes/{path}",
            "get",
            format!("/notes/{public}"),
            Value::Null,
            200,
        ),
        (
            "/notes/{path}",
            "put",
            format!("/notes/{public}"),
            json!({"content": "# 部署\n新\n", "base_hash": hash}),
            200,
        ),
        (
            "/notes/{path}",
            "put",
            format!("/notes/{public}"),
            json!({"content": "y", "base_hash": hash}),
            409,
        ),
        (
            "/append",
            "post",
            "/append".into(),
            json!({"path": "新.md", "text": "尾"}),
            200,
        ),
        (
            "/move",
            "post",
            "/move".into(),
            json!({"from": "新.md", "to": "移.md"}),
            200,
        ),
        (
            "/notes/{path}",
            "delete",
            "/notes/移.md".into(),
            Value::Null,
            200,
        ),
        ("/deleted", "get", "/deleted".into(), Value::Null, 200),
        (
            "/outline/{path}",
            "get",
            format!("/outline/{public}"),
            Value::Null,
            200,
        ),
        (
            "/backlinks/{path}",
            "get",
            format!("/backlinks/{public}"),
            Value::Null,
            200,
        ),
        ("/search", "get", "/search?q=部署".into(), Value::Null, 200),
        ("/search", "get", "/search".into(), Value::Null, 400),
        (
            "/collections",
            "get",
            "/collections".into(),
            Value::Null,
            200,
        ),
        ("/projects", "get", "/projects".into(), Value::Null, 200),
        (
            "/history/{path}",
            "get",
            format!("/history/{public}"),
            Value::Null,
            200,
        ),
        (
            "/versions/{path}",
            "get",
            format!("/versions/{public}?rev={head}"),
            Value::Null,
            200,
        ),
        (
            "/diff/{path}",
            "get",
            format!("/diff/{public}?from={head}&to={head}"),
            Value::Null,
            200,
        ),
        (
            "/restore",
            "post",
            "/restore".into(),
            json!({"path": public, "rev": head}),
            200,
        ),
        (
            "/proposals",
            "post",
            "/proposals".into(),
            json!({"kind": "note", "title": "p", "content": "c", "reason": "r"}),
            201,
        ),
        ("/proposals", "get", "/proposals".into(), Value::Null, 200),
        (
            "/proposals/accept",
            "post",
            "/proposals/accept".into(),
            json!({"path": "_agent_inbox/p.md", "to": "p.md"}),
            200,
        ),
        (
            "/proposals",
            "post",
            "/proposals".into(),
            json!({"kind": "note", "title": "q", "content": "c", "reason": "r"}),
            201,
        ),
        (
            "/render",
            "post",
            "/render".into(),
            json!({"path": public, "content": "# x"}),
            200,
        ),
        (
            "/presence",
            "post",
            "/presence".into(),
            json!({"path": public, "client": "tab-1"}),
            200,
        ),
        (
            "/proposals/reject",
            "post",
            "/proposals/reject".into(),
            json!({"path": "_agent_inbox/q.md"}),
            200,
        ),
    ];
    for (template, method, url, body, status) in cases {
        let url = format!("/api/v1{url}");
        let reply = if body.is_null() {
            owner.send(&method.to_uppercase(), &url, &[], Vec::new())
        } else {
            owner.call(&method.to_uppercase(), &url, body)
        };
        check(template, method, status, reply.expect(status));
    }
    let upload = owner.send(
        "POST",
        "/api/v1/attachments?extension=png",
        &[],
        b"\x89PNG\r\n\x1a\n\x01".to_vec(),
    );
    let uploaded = upload.expect(201);
    let file = uploaded["path"].as_str().unwrap().to_owned();
    check("/attachments", "post", 201, uploaded);
    assert_eq!(owner.get(&format!("/api/v1/files/{file}")).status, 200);
    let issued = admin
        .post(
            "/api/v1/tokens",
            json!({"label": "z", "kind": "agent", "scope": "read"}),
        )
        .expect(201);
    check("/tokens", "post", 201, issued);
    check(
        "/tokens",
        "get",
        200,
        admin.get("/api/v1/tokens").expect(200),
    );
    check(
        "/tokens/{which}",
        "delete",
        200,
        admin.delete("/api/v1/tokens/z").expect(200),
    );

    let shared = owner
        .post("/api/v1/shares", json!({"path": public}))
        .expect(201);
    let share_id = shared["share"]["id"].as_str().unwrap().to_owned();
    check("/shares", "post", 201, shared);
    check(
        "/shares",
        "get",
        200,
        owner.get("/api/v1/shares").expect(200),
    );
    check(
        "/shares/{id}",
        "delete",
        200,
        owner
            .delete(&format!("/api/v1/shares/{share_id}"))
            .expect(200),
    );
    check(
        "/desktop",
        "get",
        404,
        owner.get("/api/v1/desktop").expect(404),
    );

    // 合約裡的每個操作都被實際呼叫過（下載附件不是 JSON，上面直接比對）
    covered.insert("get /files/{path}".to_owned());
    // 桌面版發佈的成功路徑在 share.rs 的 dist01 測試（需要發行資料夾）
    covered.insert("get /desktop".to_owned());
    covered.insert("get /desktop/download".to_owned());
    for (path, operations) in spec["paths"].as_object().unwrap() {
        for method in operations.as_object().unwrap().keys() {
            let key = format!("{method} {path}");
            assert!(covered.contains(&key), "沒有測到 {key}");
        }
    }
}

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// SRV-03、MET-01、DL-022：一般等級的日誌與統計不含內容、token、路徑原文。
///
/// 另開一個行程跑，日誌訂閱器才能是全域的而不影響其他測試。
#[test]
fn srv03_met01_logs_and_metrics_hide_content_and_paths() {
    const CHILD: &str = "MOKURA_LOG_TEST";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "srv03_met01_logs_and_metrics_hide_content_and_paths",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let capture = Capture::default();
    let sink = capture.clone();
    tracing_subscriber::fmt()
        .with_env_filter("warn,mokura_server=info")
        .with_writer(move || sink.clone())
        .init();
    let (_dir, server) = start("");
    let token = server.token("script", Kind::User, Scope::Write);
    let client = server.client(&token);
    client.create("PATHMARK資料夾/PATHMARK.md", "BODYMARK 內容\n");
    client
        .get("/api/v1/notes/PATHMARK資料夾/PATHMARK.md")
        .expect(200);
    client.get("/api/v1/search?q=BODYMARK").expect(200);
    client
        .put(
            "/api/v1/notes/PATHMARK資料夾/PATHMARK.md",
            json!({"base_hash": "0", "content": "BODYMARK2"}),
        )
        .expect(409);
    client
        .delete("/api/v1/notes/PATHMARK資料夾/PATHMARK.md")
        .expect(200);

    let log = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("request") && log.contains("/api/v1/notes/{*path}"),
        "{log}"
    );
    let secret = token.rsplit('_').next().unwrap();
    for mark in ["PATHMARK", "BODYMARK", secret, "q="] {
        assert!(!log.contains(mark), "日誌出現 {mark}:\n{log}");
    }

    let metrics = mokura_server::app::lock(&server.app.state)
        .metrics()
        .unwrap();
    let count = |name: &str| {
        metrics
            .iter()
            .filter(|(_, key, _)| key == name)
            .map(|(_, _, n)| *n)
            .sum::<i64>()
    };
    assert_eq!(count("api:script"), 5);
    assert_eq!(count("save:api"), 2);
    assert_eq!(count("conflict"), 1);
    assert_eq!(count("search"), 1);
    assert!(!format!("{metrics:?}").contains("MARK"));
}

/// note_history 的 commit，新到舊
fn commits_of(client: &Client, path: &str) -> Vec<String> {
    let (is_error, text) = client.tool("note_history", json!({"path": path, "limit": 100}));
    assert!(!is_error, "{text:?}");
    let history: Value = serde_json::from_str(&text[0]).unwrap();
    history["versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["commit"].as_str().unwrap().to_owned())
        .collect()
}

fn edit(owner: &Client, path: &str, content: &str) {
    let hash = owner.get(&format!("/api/v1/notes/{path}")).expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    owner
        .put(
            &format!("/api/v1/notes/{path}"),
            json!({"content": content, "base_hash": hash}),
        )
        .expect(200);
}

fn moved(owner: &Client, from: &str, to: &str) {
    owner
        .post("/api/v1/move", json!({"from": from, "to": to}))
        .expect(200);
}

/// 讀得到的版本回傳內容；讀不到一律 not_found，且不帶任何內容
#[track_caller]
fn read_version(client: &Client, path: &str, rev: &str) -> Option<String> {
    let (is_error, text) = client.tool("read_version", json!({"path": path, "rev": rev}));
    if is_error {
        assert!(text[0].contains("not_found"), "{text:?}");
        assert!(!text[0].contains("MARK"), "{text:?}");
        None
    } else {
        assert!(text[1].contains("不可信"), "{text:?}");
        Some(text.join(""))
    }
}

/// F31、T39：舊版內容與差異。
#[test]
fn t39_versions_and_diff() {
    let (_dir, server) = start("");
    let owner = server.writer();
    owner.create("舊名.md", "第一版\n共同行\n");
    edit(&owner, "舊名.md", "第二版\n共同行\n");
    moved(&owner, "舊名.md", "新名.md");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Read));
    let commits = commits_of(&agent, "新名.md");
    assert_eq!(commits.len(), 3);

    let old = read_version(&agent, "新名.md", &commits[2]).unwrap();
    assert!(old.contains("第一版"), "{old}");
    let (is_error, text) = agent.tool(
        "diff_versions",
        json!({"path": "新名.md", "from": commits[2], "to": commits[0]}),
    );
    assert!(!is_error, "{text:?}");
    let all = text.join("");
    assert!(all.contains("-第一版") && all.contains("+第二版") && all.contains("不可信"));
    assert!(!all.contains("舊名"), "差異不帶舊路徑：{all}");

    let (is_error, text) = agent.tool("read_version", json!({"path": "新名.md", "rev": "HEAD"}));
    assert!(is_error && text[0].contains("invalid_request"), "{text:?}");
    assert!(read_version(&agent, "新名.md", "0000000").is_none());

    // REST 的舊版本端點仍只給使用者本人
    agent
        .get(&format!("/api/v1/versions/新名.md?rev={}", commits[2]))
        .expect(403);
}

/// F31、F22：曾經私密、現在公開；曾經公開、現在私密；排除資料夾；知識庫受限。
#[test]
fn t39_hidden_history_is_unreachable() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\"]\n");
    let owner = server.writer();
    std::fs::create_dir_all(server.vault().join(".mokura")).unwrap();
    std::fs::write(
        server.vault().join(".mokura/collections.toml"),
        "[collections]\nwork = [\"工作\"]\nhome = [\"家\"]\n",
    )
    .unwrap();
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let limited = server.client(&server.token_for("home", Kind::Agent, Scope::Read, &["home"]));

    // 公開 → 私密 → 公開：私密那版與更早的都讀不到
    owner.create("曾私密.md", "EARLY-MARK\n");
    edit(
        &owner,
        "曾私密.md",
        "---\nprivate: true\n---\nSECRET-MARK\n",
    );
    edit(&owner, "曾私密.md", "公開一\n");
    edit(&owner, "曾私密.md", "公開二\n");

    // 排除資料夾 → 公開位置
    owner.create("日記/DIARY-MARK.md", "DIARY-MARK\n");
    edit(&owner, "日記/DIARY-MARK.md", "搬出前改過\n");
    moved(&owner, "日記/DIARY-MARK.md", "搬出.md");

    // 別的知識庫 → 授權的知識庫
    owner.create("工作/WORK-MARK.md", "WORK-MARK\n");
    edit(&owner, "工作/WORK-MARK.md", "搬入前改過\n");
    moved(&owner, "工作/WORK-MARK.md", "家/搬入.md");

    // 刪除後同名重建
    owner.create("重建.md", "GONE-MARK\n");
    owner.delete("/api/v1/notes/重建.md").expect(200);
    owner.create("重建.md", "新的\n");

    for (who, path, readable) in [
        (&agent, "曾私密.md", 2),
        (&agent, "搬出.md", 1),
        (&limited, "家/搬入.md", 1),
        (&agent, "重建.md", 1),
    ] {
        let commits = commits_of(who, path);
        assert!(commits.len() > readable, "{path}: {commits:?}");
        for (i, rev) in commits.iter().enumerate() {
            let content = read_version(who, path, rev);
            assert_eq!(content.is_some(), i < readable, "{path} {i}");
            assert!(!content.unwrap_or_default().contains("MARK"), "{path} {i}");
            for (from, to) in [(rev, &commits[0]), (&commits[0], rev)] {
                let (is_error, text) = who.tool(
                    "diff_versions",
                    json!({"path": path, "from": from, "to": to}),
                );
                assert_eq!(is_error, i >= readable, "{path} {i}: {text:?}");
                assert!(!text.join("").contains("MARK"), "{path} {i}: {text:?}");
            }
        }
    }

    // 公開 → 私密：任何版本都讀不到，反向連結也查不到
    owner.create("現私密.md", "OLD-PUBLIC-MARK\n");
    let public = commits_of(&agent, "現私密.md")[0].clone();
    edit(
        &owner,
        "現私密.md",
        "---\nprivate: true\n---\nSECRET-MARK\n",
    );
    for path in ["現私密.md", "日記/沒有.md"] {
        assert!(read_version(&agent, path, &public).is_none());
        for (tool, arguments) in [
            (
                "diff_versions",
                json!({"path": path, "from": public, "to": public}),
            ),
            ("list_backlinks", json!({"path": path})),
        ] {
            let (is_error, text) = agent.tool(tool, arguments);
            assert!(
                is_error && text[0].contains("not_found"),
                "{tool}: {text:?}"
            );
        }
    }
    // 受限的 token 對範圍外的筆記
    let outside = commits_of(&agent, "搬出.md")[0].clone();
    assert!(read_version(&limited, "搬出.md", &outside).is_none());
    assert!(limited.tool("list_backlinks", json!({"path": "搬出.md"})).0);
}

/// F31、T39：反向連結不含看不到的來源，索引落後時也一樣；搜尋可限定資料夾。
#[test]
fn t39_backlinks_and_folder_search() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\"]\n");
    let owner = server.writer();
    std::fs::create_dir_all(server.vault().join(".mokura")).unwrap();
    std::fs::write(
        server.vault().join(".mokura/collections.toml"),
        "[collections]\nhome = [\"家\"]\n",
    )
    .unwrap();
    owner.create("家/目標.md", "關鍵字\n");
    owner.create("家/來源.md", "關鍵字 [[目標]]\n");
    owner.create("工作/來源.md", "關鍵字 [[目標]]\n");
    owner.create("日記/來源.md", "關鍵字 [[目標]]\n");
    owner.create("私密來源.md", "---\nprivate: true\n---\n關鍵字 [[目標]]\n");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Read));
    let limited = server.client(&server.token_for("home", Kind::Agent, Scope::Read, &["home"]));
    let links = |client: &Client| {
        let (is_error, text) = client.tool("list_backlinks", json!({"path": "家/目標.md"}));
        assert!(!is_error && text[0].contains("不可信"), "{text:?}");
        text.join("")
    };
    let found = links(&agent);
    assert!(
        found.contains("家/來源") && found.contains("工作/來源"),
        "{found}"
    );
    assert!(
        !found.contains("日記") && !found.contains("私密"),
        "{found}"
    );
    let found = links(&limited);
    assert!(
        found.contains("家/來源") && !found.contains("工作"),
        "{found}"
    );

    let search = |client: &Client, folder: &str| {
        let (is_error, text) =
            client.tool("search_notes", json!({"query": "關鍵字", "folder": folder}));
        assert!(!is_error, "{text:?}");
        text.join("")
    };
    let found = search(&agent, "工作");
    assert!(
        found.contains("工作/來源") && !found.contains("家/"),
        "{found}"
    );
    assert!(!search(&agent, "日記").contains("來源"));
    assert!(!search(&limited, "工作").contains("來源"));

    // 外部剛改成私密、索引還沒跟上
    std::fs::write(
        server.vault().join("工作/來源.md"),
        "---\nprivate: true\n---\n關鍵字 [[目標]]\n",
    )
    .unwrap();
    let found = links(&agent);
    assert!(!found.contains("工作/來源"), "{found}");
}

/// F31、T39：提案帶標籤；格式不對就拒絕，不能藉此塞進其他欄位。
#[test]
fn t39_proposal_tags() {
    let (_dir, server) = start("");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let propose = |tags: Value| {
        agent.tool(
            "propose_note",
            json!({"title": "t", "content": "c", "reason": "r", "tags": tags}),
        )
    };
    for bad in [
        json!(["a]\nprivate: true"]),
        json!(["a\"], private: [\""]),
        json!(["a,b"]),
        json!(["有 空白"]),
        json!(["#井號"]),
        json!([""]),
        json!(["長".repeat(51)]),
        json!((0..21).map(|i| format!("t{i}")).collect::<Vec<_>>()),
    ] {
        let (is_error, text) = propose(bad.clone());
        assert!(
            is_error && text[0].contains("invalid_request"),
            "{bad}: {text:?}"
        );
    }
    let inbox = server.vault().join("_agent_inbox");
    assert!(!inbox.exists() || std::fs::read_dir(&inbox).unwrap().next().is_none());

    let (is_error, text) = propose(json!(["工作", "C++", "專案/甲", "工作"]));
    assert!(!is_error, "{text:?}");
    let file = std::fs::read_to_string(inbox.join("t.md")).unwrap();
    assert!(
        file.contains("\ntags: [\"工作\", \"C++\", \"專案/甲\"]\n---\n"),
        "{file}"
    );
    assert!(!file.contains("private"), "{file}");
}
