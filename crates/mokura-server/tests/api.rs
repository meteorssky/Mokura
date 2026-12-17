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

/// 公開、私密、排除資料夾、知識庫（由裝置 token 建立，可寫也可看私密）
fn seed(server: &Server) -> Client {
    let owner = server.client(&server.token("desktop-owner", Kind::Device, Scope::Write));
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

/// 以 Web 密碼登入並回傳帶 session cookie 與 CSRF 的請求輔助器
struct WebSession {
    client: Client,
    cookie: String,
    csrf: String,
}

impl WebSession {
    fn login(server: &Server, password: &str) -> Self {
        mokura_server::app::lock(&server.app.state)
            .set_password(password)
            .unwrap();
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

    fn call(&self, method: &str, path: &str, body: Value) -> common::Reply {
        let mut headers = vec![("cookie", self.cookie.as_str())];
        if method != "GET" {
            headers.push(("x-mokura-csrf", self.csrf.as_str()));
        }
        let payload = if body.is_null() {
            Vec::new()
        } else {
            headers.push(("content-type", "application/json"));
            serde_json::to_vec(&body).unwrap()
        };
        self.client.send(method, path, &headers, payload)
    }

    fn get(&self, path: &str) -> common::Reply {
        self.call("GET", path, Value::Null)
    }

    fn post(&self, path: &str, body: Value) -> common::Reply {
        self.call("POST", path, body)
    }

    fn put(&self, path: &str, body: Value) -> common::Reply {
        self.call("PUT", path, body)
    }

    fn delete(&self, path: &str) -> common::Reply {
        self.call("DELETE", path, Value::Null)
    }
}

/// T27、AUT-08、DL-093：無 token、錯誤 token、超出範圍、撤銷後立即失效。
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
    reader.get("/api/v1/notes/工作/公開.md").expect(200);
    // user read key 看不到私密筆記
    reader.get("/api/v1/notes/私密.md").expect(404);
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
            json!({"from": "工作/公開.md", "to": "y.md"}),
        ),
        (
            "PUT",
            "/api/v1/notes/工作/公開.md",
            json!({"content": "x", "base_hash": "0"}),
        ),
        ("DELETE", "/api/v1/notes/工作/公開.md", Value::Null),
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

    // agent read 不可寫、不可刪、不可提案；agent write 可寫但不可刪、不可管理 token
    let agent_read = server.client(&server.token("bot-r", Kind::Agent, Scope::Read));
    for (method, path, body) in [
        (
            "POST",
            "/api/v1/notes",
            json!({"path": "x.md", "content": "x"}),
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
        let reply = agent_read.call(method, path, body);
        assert_eq!(reply.status, 403, "{method} {path}");
    }

    let agent_write = server.client(&server.token("bot-w", Kind::Agent, Scope::Write));
    // DL-097：agent 可刪除，但必須帶 base_hash
    let del = agent_write.delete("/api/v1/notes/工作/公開.md").expect(400);
    assert!(
        del["error"]["message"]
            .as_str()
            .unwrap()
            .contains("base_hash"),
        "{del}"
    );
    agent_write.get("/api/v1/tokens").expect(403);

    // 撤銷立即生效
    let revoked = server.client(&server.token("temp", Kind::User, Scope::Read));
    revoked.get("/api/v1/notes").expect(200);
    mokura_server::app::lock(&server.app.state)
        .revoke("temp")
        .unwrap();
    revoked.get("/api/v1/notes").expect(401);
}

/// DL-093：完整權限矩陣：{Read, Write} × {User, Agent, Device, Web 會話}
/// 對 REST、MCP、HackMD 相容層與 token 管理。
#[test]
fn dl093_permission_matrix() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse matrix");
    let user_r = server.client(&server.token("u-r", Kind::User, Scope::Read));
    let user_w = server.client(&server.token("u-w", Kind::User, Scope::Write));
    let agent_r = server.client(&server.token("a-r", Kind::Agent, Scope::Read));
    let agent_w = server.client(&server.token("a-w", Kind::Agent, Scope::Write));
    let dev_r = server.client(&server.token("d-r", Kind::Device, Scope::Read));
    let dev_w = server.client(&server.token("d-w", Kind::Device, Scope::Write));

    // 建立基準筆記
    let base = user_w.create("矩陣.md", "起點\n");

    // 1. 唯讀 key（User/Agent/Device Read）不可寫、改名、刪除、發 token
    for (name, client) in [
        ("user-r", &user_r),
        ("agent-r", &agent_r),
        ("dev-r", &dev_r),
    ] {
        assert_eq!(client.get("/api/v1/notes/矩陣.md").status, 200, "{name}");
        assert_eq!(
            client
                .post("/api/v1/notes", json!({"path": "r.md", "content": "x"}))
                .status,
            403,
            "{name} create"
        );
        assert_eq!(
            client
                .put(
                    "/api/v1/notes/矩陣.md",
                    json!({"content": "改", "base_hash": base})
                )
                .status,
            403,
            "{name} update"
        );
        assert_eq!(
            client
                .post("/api/v1/move", json!({"from": "矩陣.md", "to": "r2.md"}))
                .status,
            403,
            "{name} move"
        );
        assert_eq!(
            client.delete("/api/v1/notes/矩陣.md").status,
            403,
            "{name} delete"
        );
        assert_eq!(client.get("/api/v1/tokens").status, 403, "{name} tokens");
        // MCP 工具清單只有 8 個唯讀工具
        let tools = client.mcp("tools/list", json!({})).expect(200);
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names.len(), 8, "{name}: {names:?}");
        assert!(
            client
                .tool("create_note", json!({"path": "m.md", "content": "x"}))
                .0,
            "{name} mcp create_note"
        );
        // HackMD
        assert_eq!(
            client.get("/hackmd/v1/notes").status,
            200,
            "{name} hmc list"
        );
        assert_eq!(
            client
                .post("/hackmd/v1/notes", json!({"content": "x"}))
                .status,
            403,
            "{name} hmc post"
        );
        let id = mokura_server::hackmd::id_of("矩陣.md");
        assert_eq!(
            client
                .call("PATCH", &format!("/hackmd/v1/notes/{id}"), json!({}))
                .status,
            403,
            "{name} hmc patch empty"
        );
    }

    // 2. 可寫者（User/Agent/Device Write 與 Web 會話）
    // 修改須帶 base_hash（缺 base_hash 回 400、錯 base_hash 回 409）
    for (name, client) in [
        ("user-w", &user_w),
        ("agent-w", &agent_w),
        ("dev-w", &dev_w),
    ] {
        assert_eq!(
            client
                .call("PUT", "/api/v1/notes/矩陣.md", json!({"content": "x"}))
                .status,
            400,
            "{name} missing base_hash"
        );
        assert_eq!(
            client
                .put(
                    "/api/v1/notes/矩陣.md",
                    json!({"content": "x", "base_hash": "0000"})
                )
                .status,
            409,
            "{name} wrong base_hash"
        );
    }
    assert_eq!(
        web.put("/api/v1/notes/矩陣.md", json!({"content": "x"}))
            .status,
        400
    );
    assert_eq!(
        web.put(
            "/api/v1/notes/矩陣.md",
            json!({"content": "x", "base_hash": "0000"})
        )
        .status,
        409
    );

    // 新增、修改、改名：User/Agent/Device/Web 都可；刪除：User/Device/Web 可、Agent 回 403
    let path_a = "matrix-agent.md";
    let h1 = agent_w
        .post("/api/v1/notes", json!({"path": path_a, "content": "# A\n"}))
        .expect(201)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let h2 = agent_w
        .put(
            &format!("/api/v1/notes/{path_a}"),
            json!({"content": "# A2\n", "base_hash": h1}),
        )
        .expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let _ = h2;
    agent_w
        .post(
            "/api/v1/move",
            json!({"from": path_a, "to": "matrix-agent-moved.md"}),
        )
        .expect(200);
    let del_agent = agent_w
        .delete("/api/v1/notes/matrix-agent-moved.md")
        .expect(400);
    assert!(
        del_agent["error"]["message"]
            .as_str()
            .unwrap()
            .contains("base_hash")
    );
    // User Write 可以刪除
    user_w
        .delete("/api/v1/notes/matrix-agent-moved.md")
        .expect(200);

    // Device Write 新增、修改、改名、刪除皆可，但不能管理 token
    dev_w.create("matrix-dev.md", "d\n");
    dev_w
        .post(
            "/api/v1/move",
            json!({"from": "matrix-dev.md", "to": "matrix-dev2.md"}),
        )
        .expect(200);
    dev_w.delete("/api/v1/notes/matrix-dev2.md").expect(200);
    dev_w.get("/api/v1/tokens").expect(403);

    // Web 會話新增、修改、改名、刪除與 token 管理皆可
    let web_hash = web
        .post(
            "/api/v1/notes",
            json!({"path": "matrix-web.md", "content": "w\n"}),
        )
        .expect(201)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    web.put(
        "/api/v1/notes/matrix-web.md",
        json!({"content": "w2\n", "base_hash": web_hash}),
    )
    .expect(200);
    web.post(
        "/api/v1/move",
        json!({"from": "matrix-web.md", "to": "matrix-web2.md"}),
    )
    .expect(200);
    web.delete("/api/v1/notes/matrix-web2.md").expect(200);

    // MCP Write 工具與呼叫（含 HackMD）
    let tools = agent_w.mcp("tools/list", json!({})).expect(200);
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 13);
    let (is_err, txt) = agent_w.tool(
        "create_note",
        json!({"path": "mcp-w.md", "content": "由 MCP 寫入\n"}),
    );
    assert!(!is_err, "{txt:?}");
    let created: Value = serde_json::from_str(&txt[0]).unwrap();
    let mcp_hash = created["hash"].as_str().unwrap().to_owned();
    // 路徑已存在就拒絕
    let (is_err, txt) = agent_w.tool(
        "create_note",
        json!({"path": "mcp-w.md", "content": "重複\n"}),
    );
    assert!(is_err && txt[0].contains("already_exists"), "{txt:?}");
    // base_hash 不符拒絕
    let (is_err, txt) = agent_w.tool(
        "update_note",
        json!({"path": "mcp-w.md", "base_hash": "0000", "content": "新\n"}),
    );
    assert!(is_err && txt[0].contains("conflict"), "{txt:?}");
    let (is_err, txt) = agent_w.tool(
        "update_note",
        json!({"path": "mcp-w.md", "base_hash": mcp_hash, "content": "新內容\n"}),
    );
    assert!(!is_err, "{txt:?}");
    // DL-097：delete_note 必須帶正確的 base_hash；沒有 move 工具
    let (is_err, txt) = agent_w.tool(
        "delete_note",
        json!({"path": "mcp-w.md", "base_hash": "0000"}),
    );
    assert!(is_err && txt[0].contains("conflict"), "{txt:?}");
    let (is_err, txt) = agent_w.tool("move_note", json!({"path": "mcp-w.md"}));
    assert!(is_err && txt[0].contains("unsupported"), "{txt:?}");

    // HackMD 相容層：Write 可新增與 PATCH（須帶 If-Match），DELETE 回 501
    let hmc_created = agent_w
        .post(
            "/hackmd/v1/notes",
            json!({"title": "HMC測試", "content": "# HMC測試\n"}),
        )
        .expect(201);
    let hmc_id = hmc_created["id"].as_str().unwrap().to_owned();
    let etag = hmc_created["contentHash"].as_str().unwrap().to_owned();
    agent_w
        .send(
            "PATCH",
            &format!("/hackmd/v1/notes/{hmc_id}"),
            &[
                ("content-type", "application/json"),
                ("if-match", &format!("\"{etag}\"")),
            ],
            serde_json::to_vec(&json!({"content": "# HMC測試\n更新\n"})).unwrap(),
        )
        .expect(202);
    assert_eq!(
        agent_w.delete(&format!("/hackmd/v1/notes/{hmc_id}")).status,
        501
    );
}

/// DL-093：agent 新增帶 front matter（不覆蓋既有欄位），修改不改使用者原有 front matter，
/// 且每一次寫入都是獨立服務端 Git commit 並標示來源。
#[test]
fn dl093_agent_frontmatter_and_sources() {
    let (_dir, server) = start("");
    let user_w = server.client(&server.token("cli-user", Kind::User, Scope::Write));
    let agent_w = server.client(&server.token("claude", Kind::Agent, Scope::Write));

    // 1. agent 新增純內文：補 source: agent, agent, created
    agent_w.create("agent-plain.md", "# 純內文\n你好\n");
    let plain_disk = std::fs::read_to_string(server.vault().join("agent-plain.md")).unwrap();
    let (matter, _) = mokura_core::frontmatter::parse(&plain_disk);
    assert_eq!(matter.source.as_deref(), Some("agent"));
    assert_eq!(matter.agent.as_deref(), Some("claude"));
    assert!(matter.created.is_some());

    // 2. agent 新增已有部分 front matter：不覆蓋已有欄位，只補缺的
    let (is_err, txt) = agent_w.tool(
        "create_note",
        json!({
            "path": "agent-partial.md",
            "content": "---\ntitle: \"自訂標題\"\nsource: \"manual\"\n---\n內容\n"
        }),
    );
    assert!(!is_err, "{txt:?}");
    let partial_disk = std::fs::read_to_string(server.vault().join("agent-partial.md")).unwrap();
    let (matter, _) = mokura_core::frontmatter::parse(&partial_disk);
    assert_eq!(matter.title.as_deref(), Some("自訂標題"));
    assert_eq!(matter.source.as_deref(), Some("manual"));
    assert_eq!(matter.agent.as_deref(), Some("claude"));
    assert!(matter.created.is_some());

    // 3. agent 修改使用者既有筆記：不改動使用者原有的 front matter
    let original = "---\ntitle: \"使用者的\"\ntags: [keep]\n---\n舊內容\n";
    let h = user_w.create("user-owned.md", original);
    let updated_content = "---\ntitle: \"使用者的\"\ntags: [keep]\n---\n新內容\n";
    let (is_err, txt) = agent_w.tool(
        "update_note",
        json!({"path": "user-owned.md", "base_hash": h, "content": updated_content}),
    );
    assert!(!is_err, "{txt:?}");
    let on_disk = std::fs::read_to_string(server.vault().join("user-owned.md")).unwrap();
    assert_eq!(on_disk, updated_content);

    // 4. user key 新增不自動插 source: agent
    user_w.create("user-plain.md", "# 一般筆記\n");
    assert_eq!(
        std::fs::read_to_string(server.vault().join("user-plain.md")).unwrap(),
        "# 一般筆記\n"
    );

    // 5. Git commit 來源標示正確
    let log = server.git(&["log", "--format=%(trailers:key=Mokura-Source,valueonly)"]);
    assert!(log.contains("mcp:claude"), "{log}");
    assert!(log.contains("api:cli-user"), "{log}");
}

/// DL-117：agent 整篇更新保留來源欄位；`on_conflict` 只在版本不符時生效，agent 的衝突副本帶來源欄位。
#[test]
fn dl117_agent_update_keeps_provenance_and_conflict_copy() {
    let (_dir, server) = start("");
    let agent = server.client(&server.token("claude", Kind::Agent, Scope::Write));
    let old_hash = agent.create("a.md", "# 原文\n");
    let disk = |path: &str| std::fs::read_to_string(server.vault().join(path)).unwrap();
    let created = mokura_core::frontmatter::parse(&disk("a.md")).0.created;

    // REST 與 MCP 只送內文
    let reply = agent
        .put(
            "/api/v1/notes/a.md",
            json!({"content": "# 改一\n", "base_hash": old_hash}),
        )
        .expect(200);
    let hash = reply["hash"].as_str().unwrap().to_owned();
    let (is_err, txt) = agent.tool(
        "update_note",
        json!({"path": "a.md", "base_hash": hash, "content": "# 改二\n"}),
    );
    assert!(!is_err, "{txt:?}");
    let (matter, _) = mokura_core::frontmatter::parse(&disk("a.md"));
    assert_eq!(matter.source.as_deref(), Some("agent"));
    assert_eq!(matter.agent.as_deref(), Some("claude"));
    assert_eq!(matter.created, created);
    assert!(disk("a.md").ends_with("# 改二\n"));

    // 版本不符：reject 只回 409；copy 另存副本；原檔都不動
    let before = disk("a.md");
    for mode in ["reject", "copy"] {
        let reply = agent
            .put(
                "/api/v1/notes/a.md",
                json!({"content": "# 晚到\n", "base_hash": old_hash, "on_conflict": mode}),
            )
            .expect(409);
        assert_eq!(reply["error"]["code"], "conflict");
        assert_eq!(disk("a.md"), before);
    }
    let copies: Vec<String> = std::fs::read_dir(server.vault())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("衝突"))
        .collect();
    assert_eq!(copies.len(), 1, "{copies:?}");
    let (matter, _) = mokura_core::frontmatter::parse(&disk(&copies[0]));
    assert_eq!(matter.source.as_deref(), Some("agent"));
    assert_eq!(matter.agent.as_deref(), Some("claude"));
    assert!(matter.conflict_of.is_some());
}

/// F17、DL-093：token 管理只有 Web 登入會話可以，所有 key（含 device）一律回 403；
/// 不再接受 collections 與 inbox／admin。
#[test]
fn f17_token_management_over_api() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse tokens");

    // 任何 key（含 device）都回 403
    for (kind, scope) in [
        (Kind::User, Scope::Read),
        (Kind::User, Scope::Write),
        (Kind::Agent, Scope::Read),
        (Kind::Agent, Scope::Write),
        (Kind::Device, Scope::Write),
    ] {
        let client = server.client(&server.token(&format!("{kind:?}-{scope:?}"), kind, scope));
        client.get("/api/v1/tokens").expect(403);
        client
            .post(
                "/api/v1/tokens",
                json!({"label": "nope", "kind": "user", "scope": "read"}),
            )
            .expect(403);
        client.delete("/api/v1/tokens/nope").expect(403);
    }

    // Web 會話可發行、列出、撤銷
    let issued = web
        .post(
            "/api/v1/tokens",
            json!({"label": "cron", "kind": "user", "scope": "write"}),
        )
        .expect(201);
    assert!(issued["info"].get("collections").is_none(), "{issued}");
    let cron = server.client(issued["token"].as_str().unwrap());
    cron.get("/api/v1/status").expect(200);
    cron.get("/api/v1/tokens").expect(403);

    // device 類看得到私密筆記，不能從 API 發行（DL-093）
    for scope in ["read", "write"] {
        web.post(
            "/api/v1/tokens",
            json!({"label": "sneaky", "kind": "device", "scope": scope}),
        )
        .expect(400);
    }

    // 不再接受 admin、inbox 或 collections 欄位
    web.post(
        "/api/v1/tokens",
        json!({"label": "x", "kind": "user", "scope": "admin"}),
    )
    .expect(400);
    web.post(
        "/api/v1/tokens",
        json!({"label": "x", "kind": "agent", "scope": "inbox"}),
    )
    .expect(400);
    web.post(
        "/api/v1/tokens",
        json!({"label": "x", "kind": "agent", "scope": "read", "collections": ["work"]}),
    )
    .expect(400);

    let listed = web.get("/api/v1/tokens").expect(200);
    assert!(
        !listed
            .to_string()
            .contains(issued["token"].as_str().unwrap())
    );
    web.delete("/api/v1/tokens/cron").expect(200);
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

    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Write));
    let proposal = json!({"title": "t", "content": "c", "reason": "r"});
    assert!(!agent.tool("propose_note", proposal.clone()).0);
    assert!(!agent.tool("propose_note", proposal.clone()).0);
    let (is_error, text) = agent.tool("propose_note", proposal);
    assert!(is_error && text[0].contains("rate_limited"), "{text:?}");

    // DL-093：直接寫入（create_note）同樣受 agent_writes_per_hour 限制
    let writer_agent = server.client(&server.token("bot2", Kind::Agent, Scope::Write));
    assert!(
        !writer_agent
            .tool("create_note", json!({"path": "a1.md", "content": "c"}))
            .0
    );
    assert!(
        !writer_agent
            .tool("create_note", json!({"path": "a2.md", "content": "c"}))
            .0
    );
    let (is_error, text) =
        writer_agent.tool("create_note", json!({"path": "a3.md", "content": "c"}));
    assert!(is_error && text[0].contains("rate_limited"), "{text:?}");

    // L3：HackMD 新增與提案在超出 note_bytes 時應直接回 413 too_large
    client
        .post("/hackmd/v1/notes", json!({"content": "x".repeat(101)}))
        .expect(413);
    let big_agent = server.client(&server.token("big-bot", Kind::Agent, Scope::Write));
    let (is_error, text) = big_agent.tool(
        "propose_note",
        json!({"title": "t", "content": "x".repeat(101), "reason": "r"}),
    );
    assert!(is_error && text[0].contains("too_large"), "{text:?}");
}

/// F22、T7、DL-093：私密、壞掉的 front matter 與排除資料夾的筆記，對所有 key（含 user 與 agent）
/// 在任何出口都不可見；對私密路徑的寫入回傳與不存在路徑相同的 404；只有 Web 與 device 看得到。
#[test]
fn f22_private_notes_are_invisible_to_agents() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\"]\n");
    let owner = seed(&server);
    let web = WebSession::login(&server, "correct horse f22");
    let all = owner.get("/api/v1/search?q=機密代號&limit=20").expect(200);
    assert_eq!(all["results"].as_array().unwrap().len(), 5);
    assert_eq!(
        web.get("/api/v1/search?q=機密代號&limit=20").expect(200)["results"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    web.get("/api/v1/notes/私密.md").expect(200);
    owner.get("/api/v1/notes/日記/今天.md").expect(200);

    let agent_w = server.client(&server.token("bot", Kind::Agent, Scope::Write));
    let user_w = server.client(&server.token("script-w", Kind::User, Scope::Write));
    let user_r = server.client(&server.token("script-r", Kind::User, Scope::Read));

    for (name, key) in [
        ("agent-w", &agent_w),
        ("user-w", &user_w),
        ("user-r", &user_r),
    ] {
        let mut seen = String::new();
        seen += &key
            .tool("search_notes", json!({"query": "機密代號", "limit": 20}))
            .1
            .join("");
        seen += &key.tool("list_notes", json!({})).1.join("");
        seen += &key.tool("list_collections", json!({})).1.join("");
        seen += &key.get("/api/v1/notes").expect(200).to_string();
        seen += &key
            .get("/api/v1/search?q=機密代號&limit=20")
            .expect(200)
            .to_string();
        seen += &key
            .get("/api/v1/backlinks/工作/公開.md")
            .expect(200)
            .to_string();
        seen += &key.get("/api/v1/projects").expect(200).to_string();
        seen += &key.get("/hackmd/v1/notes").expect(200).to_string();
        for mark in ["私密", "日記", "壞掉", "SECRET", "DIARY", "BROKEN"] {
            assert!(!seen.contains(mark), "{name} {mark} 外流：{seen}");
        }
        for path in ["私密.md", "日記/今天.md", "壞掉.md"] {
            for tool in ["read_note", "note_history"] {
                let (is_error, text) = key.tool(tool, json!({"path": path}));
                assert!(
                    is_error && text[0].contains("not_found"),
                    "{name} {tool} {path}: {text:?}"
                );
            }
            assert_eq!(
                key.get(&format!("/api/v1/notes/{path}")).expect(404),
                key.get("/api/v1/notes/不存在.md").expect(404),
                "{name} GET {path}"
            );
            assert_eq!(
                key.get(&format!("/api/v1/outline/{path}")).expect(404),
                key.get("/api/v1/outline/不存在.md").expect(404),
                "{name} outline {path}"
            );
            assert_eq!(
                key.get(&format!("/api/v1/history/{path}")).expect(404),
                key.get("/api/v1/history/不存在.md").expect(404),
                "{name} history {path}"
            );
            assert_eq!(
                key.post("/api/v1/presence", json!({"path": path, "client": "p"}))
                    .expect(404),
                key.post(
                    "/api/v1/presence",
                    json!({"path": "不存在.md", "client": "p"})
                )
                .expect(404),
                "{name} presence {path}"
            );
            let hmc_id = mokura_server::hackmd::id_of(path);
            let hmc_missing = mokura_server::hackmd::id_of("不存在.md");
            assert_eq!(
                key.get(&format!("/hackmd/v1/notes/{hmc_id}")).expect(404),
                key.get(&format!("/hackmd/v1/notes/{hmc_missing}"))
                    .expect(404),
                "{name} hackmd {path}"
            );
        }
        key.get("/api/v1/files/私密.md").expect(403);
        key.get("/api/v1/deleted").expect(403);
        key.get("/api/v1/versions/工作/公開.md?rev=0000000")
            .expect(403);
        key.get("/api/v1/diff/工作/公開.md?from=0000000&to=0000000")
            .expect(403);
    }

    // 對私密／排除路徑的寫入：與不存在路徑回傳完全相同的 404 錯誤
    for (name, writer) in [("agent-w", &agent_w), ("user-w", &user_w)] {
        for path in ["私密.md", "日記/今天.md", "壞掉.md"] {
            assert_eq!(
                writer
                    .put(
                        &format!("/api/v1/notes/{path}"),
                        json!({"content": "hijack", "base_hash": "0"})
                    )
                    .expect(404),
                writer
                    .put(
                        "/api/v1/notes/不存在.md",
                        json!({"content": "hijack", "base_hash": "0"})
                    )
                    .expect(404),
                "{name} PUT {path}"
            );
            assert_eq!(
                writer
                    .post("/api/v1/append", json!({"path": path, "text": "x"}))
                    .expect(404),
                writer
                    .post(
                        "/api/v1/append",
                        json!({"path": "不存在.md", "text": "x", "heading": "H"})
                    )
                    .expect(404),
                "{name} append {path}"
            );
            assert_eq!(
                writer
                    .post("/api/v1/move", json!({"from": path, "to": "逃脫.md"}))
                    .expect(404),
                writer
                    .post(
                        "/api/v1/move",
                        json!({"from": "不存在.md", "to": "逃脫.md"})
                    )
                    .expect(404),
                "{name} move from {path}"
            );
            let hmc_id = mokura_server::hackmd::id_of(path);
            let hmc_missing = mokura_server::hackmd::id_of("不存在.md");
            let patch = |id: &str| {
                writer
                    .send(
                        "PATCH",
                        &format!("/hackmd/v1/notes/{id}"),
                        &[
                            ("content-type", "application/json"),
                            ("if-match", "\"0000\""),
                        ],
                        br#"{"content":"x"}"#.to_vec(),
                    )
                    .expect(404)
            };
            assert_eq!(
                patch(&hmc_id),
                patch(&hmc_missing),
                "{name} hackmd PATCH {path}"
            );
            let (is_err, txt) = writer.tool(
                "propose_edit",
                json!({"path": path, "base_hash": "x", "content": "y", "reason": "r"}),
            );
            let (_, txt_missing) = writer.tool(
                "propose_edit",
                json!({"path": "不存在.md", "base_hash": "x", "content": "y", "reason": "r"}),
            );
            assert!(
                is_err && txt == txt_missing,
                "{name} propose_edit {path}: {txt:?}"
            );
            let (is_err, txt_upd) = writer.tool(
                "update_note",
                json!({"path": path, "base_hash": "x", "content": "y"}),
            );
            let (_, txt_upd_missing) = writer.tool(
                "update_note",
                json!({"path": "不存在.md", "base_hash": "x", "content": "y"}),
            );
            assert!(
                is_err && txt_upd == txt_upd_missing,
                "{name} update_note {path}: {txt_upd:?}"
            );
        }
        // 排除資料夾內不可建立，且與不存在檔案回傳同樣 404
        assert_eq!(
            writer
                .post(
                    "/api/v1/notes",
                    json!({"path": "日記/今天.md", "content": "x"})
                )
                .expect(404),
            writer
                .post(
                    "/api/v1/notes",
                    json!({"path": "日記/還沒寫.md", "content": "x"})
                )
                .expect(404),
            "{name} create in excluded"
        );
    }
    // user-w 刪除私密／排除路徑也回 404（與不存在路徑相同）
    for path in ["私密.md", "日記/今天.md", "壞掉.md"] {
        assert_eq!(
            user_w.delete(&format!("/api/v1/notes/{path}")).expect(404),
            user_w.delete("/api/v1/notes/不存在.md").expect(404),
            "user-w delete {path}"
        );
    }

    // 新增筆記時自己寫 private: true 可以，之後該 key 就看不到它
    user_w.create("自設私密.md", "---\nprivate: true\n---\n秘密\n");
    user_w.get("/api/v1/notes/自設私密.md").expect(404);
    agent_w.tool(
        "create_note",
        json!({"path": "agent設私密.md", "content": "---\nprivate: true\n---\n秘密\n"}),
    );
    assert!(
        agent_w
            .tool("read_note", json!({"path": "agent設私密.md"}))
            .0
    );
    owner.get("/api/v1/notes/自設私密.md").expect(200);
    owner.get("/api/v1/notes/agent設私密.md").expect(200);

    // 外部剛改成私密、索引還沒跟上時，搜尋也不能回傳
    std::fs::write(
        server.vault().join("工作/公開.md"),
        "---\nprivate: true\n---\n機密代號\n",
    )
    .unwrap();
    for key in [&agent_w, &user_w] {
        let text = key
            .tool("search_notes", json!({"query": "機密代號"}))
            .1
            .join("");
        assert!(!text.contains("公開.md"), "{text}");
    }
}

/// 知識庫仍是搜尋與列表的篩選概念，不再是 token 權限限制（DL-093）。
#[test]
fn mcp06_collection_filter_without_token_restriction() {
    let (_dir, server) = start("");
    seed(&server);
    let agent = server.client(&server.token("all", Kind::Agent, Scope::Read));
    let found = agent
        .tool("search_notes", json!({"query": "機密代號"}))
        .1
        .join("");
    assert!(found.contains("食譜") && found.contains("公開"), "{found}");
    let scoped = agent
        .tool(
            "search_notes",
            json!({"query": "機密代號", "collection": "work"}),
        )
        .1
        .join("");
    assert!(
        scoped.contains("公開") && !scoped.contains("食譜"),
        "{scoped}"
    );
    let listed = agent
        .tool("list_notes", json!({"collection": "work"}))
        .1
        .join("");
    assert!(
        listed.contains("公開") && !listed.contains("食譜"),
        "{listed}"
    );
    let collections = agent.tool("list_collections", json!({})).1.join("");
    assert!(collections.contains("work"), "{collections}");
}

/// 改名帶 update_links 時不改寫也不回傳私密筆記的路徑（F22）。
#[test]
fn f22_rename_with_update_links_skips_private_notes() {
    let (_dir, server) = start("");
    let owner = server.client(&server.token("dev", Kind::Device, Scope::Write));
    owner.create("被改名.md", "內容\n");
    owner.create("公開引用.md", "見 [[被改名]]\n");
    owner.create("私密引用.md", "---\nprivate: true\n---\n見 [[被改名]]\n");
    let user_w = server.client(&server.token("u", Kind::User, Scope::Write));
    let moved = user_w
        .post(
            "/api/v1/move",
            json!({"from": "被改名.md", "to": "新名字.md", "update_links": true}),
        )
        .expect(200);
    let links = moved["links"].to_string();
    assert!(links.contains("公開引用.md"), "{links}");
    assert!(!links.contains("私密引用.md"), "{links}");
    assert_eq!(
        std::fs::read_to_string(server.vault().join("私密引用.md")).unwrap(),
        "---\nprivate: true\n---\n見 [[被改名]]\n"
    );
}

/// MCP-01、MCP-02、MCP-10、DL-093：2026-07-28 與 2025-11-25 兩版都能用；
/// 唯讀 8 個工具、可寫 12 個工具（含 create_note、update_note）；沒有刪除或移動工具。
#[test]
fn mcp01_both_protocol_versions() {
    let (_dir, server) = start("");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Write));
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
    assert_eq!(names.len(), 13, "{names:?}");
    assert!(names.contains(&"create_note") && names.contains(&"update_note"));
    assert!(names.contains(&"delete_note"));
    for name in &names {
        for forbidden in ["rename", "move", "remove"] {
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
    let instructions = initialized["result"]["instructions"].as_str().unwrap();
    assert!(
        instructions.contains("create_note") && instructions.contains("update_note"),
        "{instructions}"
    );
    let created = legacy(
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
               "params": {"name": "create_note", "arguments": {"path": "compat.md", "content": "hi\n"}}}),
        Some("2025-11-25"),
    )
    .expect(200);
    assert_eq!(created["result"]["isError"], false);
    let meta: Value =
        serde_json::from_str(created["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let updated = legacy(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
               "params": {"name": "update_note", "arguments": {
                   "path": "compat.md", "base_hash": meta["hash"], "content": "hi2\n"}}}),
        Some("2025-11-25"),
    )
    .expect(200);
    assert_eq!(updated["result"]["isError"], false);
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
        ("move_note", json!({"path": "長.md"}), "unsupported"),
        (
            "delete_note",
            json!({"path": "長.md", "base_hash": "0000"}),
            "forbidden",
        ),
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
    let owner = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    owner.create("目標.md", "原內容\r\n第二行\r\n");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Write));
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
    let client = server.client(&server.token("desktop", Kind::Device, Scope::Write));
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
    let client = server.client(&server.token("desktop", Kind::Device, Scope::Write));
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
    let inline_client =
        inline_server.client(&inline_server.token("desktop", Kind::Device, Scope::Write));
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
    let web = WebSession::login(&server, "correct horse openapi");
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
    let issued = web
        .post(
            "/api/v1/tokens",
            json!({"label": "z", "kind": "agent", "scope": "read"}),
        )
        .expect(201);
    check("/tokens", "post", 201, issued);
    check("/tokens", "get", 200, web.get("/api/v1/tokens").expect(200));
    check(
        "/tokens/{which}",
        "delete",
        200,
        web.delete("/api/v1/tokens/z").expect(200),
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

    let memo_created = owner
        .send(
            "POST",
            "/api/v1/journal",
            &[
                ("content-type", "application/json"),
                ("idempotency-key", "openapi-memo-1"),
            ],
            serde_json::to_vec(&json!({
                "date": "2026-12-16",
                "time": "09:00",
                "content": "OpenAPI 短記錄測試",
            }))
            .unwrap(),
        )
        .expect(201);
    let memo_hash = memo_created["entry"]["hash"].as_str().unwrap().to_owned();
    check("/journal", "post", 201, memo_created);
    check(
        "/journal",
        "get",
        200,
        owner.get("/api/v1/journal?limit=10").expect(200),
    );
    let memo_patched = owner
        .call(
            "PATCH",
            "/api/v1/journal/2026-12-16/09:00",
            json!({"content": "OpenAPI 更新", "base_hash": memo_hash}),
        )
        .expect(200);
    let memo_hash2 = memo_patched["entry"]["hash"].as_str().unwrap().to_owned();
    check("/journal/{date}/{time}", "patch", 200, memo_patched);
    check(
        "/journal/{date}/{time}",
        "delete",
        200,
        owner
            .delete(&format!(
                "/api/v1/journal/2026-12-16/09:00?base_hash={memo_hash2}"
            ))
            .expect(200),
    );
    check(
        "/folders",
        "post",
        201,
        owner
            .post("/api/v1/folders", json!({"path": "空資料夾"}))
            .expect(201),
    );
    check(
        "/folders",
        "post",
        409,
        owner
            .post("/api/v1/folders", json!({"path": "空資料夾"}))
            .expect(409),
    );
    check(
        "/folders",
        "get",
        200,
        owner.get("/api/v1/folders").expect(200),
    );
    check(
        "/pins",
        "post",
        201,
        owner
            .post(
                "/api/v1/pins",
                json!({"path": "空資料夾", "kind": "folder"}),
            )
            .expect(201),
    );
    check(
        "/pins",
        "post",
        200,
        owner
            .post(
                "/api/v1/pins",
                json!({"path": "空資料夾", "kind": "folder"}),
            )
            .expect(200),
    );
    check("/pins", "get", 200, owner.get("/api/v1/pins").expect(200));
    check(
        "/pins",
        "delete",
        200,
        owner
            .delete("/api/v1/pins?path=%E7%A9%BA%E8%B3%87%E6%96%99%E5%A4%BE&kind=folder")
            .expect(200),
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
        .with_ansi(false)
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

/// F31、F22、DL-093：曾經私密、現在公開；曾經公開、現在私密；排除資料夾；
/// user 與 agent key 同樣受限。
#[test]
fn t39_hidden_history_is_unreachable() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\"]\n");
    let owner = server.client(&server.token("dev", Kind::Device, Scope::Write));
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Write));
    let user_key = server.client(&server.token("script", Kind::User, Scope::Read));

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

    // 刪除後同名重建
    owner.create("重建.md", "GONE-MARK\n");
    owner.delete("/api/v1/notes/重建.md").expect(200);
    owner.create("重建.md", "新的\n");

    for who in [&agent, &user_key] {
        for (path, readable) in [("曾私密.md", 2), ("搬出.md", 1), ("重建.md", 1)] {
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
    }

    // 公開 → 私密：任何版本都讀不到，反向連結也查不到
    owner.create("現私密.md", "OLD-PUBLIC-MARK\n");
    let public = commits_of(&agent, "現私密.md")[0].clone();
    edit(
        &owner,
        "現私密.md",
        "---\nprivate: true\n---\nSECRET-MARK\n",
    );
    for who in [&agent, &user_key] {
        for path in ["現私密.md", "日記/沒有.md"] {
            assert!(read_version(who, path, &public).is_none());
            for (tool, arguments) in [
                (
                    "diff_versions",
                    json!({"path": path, "from": public, "to": public}),
                ),
                ("list_backlinks", json!({"path": path})),
            ] {
                let (is_error, text) = who.tool(tool, arguments);
                assert!(
                    is_error && text[0].contains("not_found"),
                    "{tool}: {text:?}"
                );
            }
        }
    }
}

/// F31、T39、DL-093：反向連結不含看不到的來源，索引落後時也一樣；搜尋可限定資料夾（user 與 agent key 同等受限）。
#[test]
fn t39_backlinks_and_folder_search() {
    let (_dir, server) = start("exclude_from_agents = [\"日記\"]\n");
    let owner = server.client(&server.token("dev", Kind::Device, Scope::Write));
    owner.create("家/目標.md", "關鍵字\n");
    owner.create("家/來源.md", "關鍵字 [[目標]]\n");
    owner.create("工作/來源.md", "關鍵字 [[目標]]\n");
    owner.create("日記/來源.md", "關鍵字 [[目標]]\n");
    owner.create("私密來源.md", "---\nprivate: true\n---\n關鍵字 [[目標]]\n");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Read));
    let user_key = server.client(&server.token("script", Kind::User, Scope::Read));
    let links = |client: &Client| {
        let (is_error, text) = client.tool("list_backlinks", json!({"path": "家/目標.md"}));
        assert!(!is_error && text[0].contains("不可信"), "{text:?}");
        text.join("")
    };
    for who in [&agent, &user_key] {
        let found = links(who);
        assert!(
            found.contains("家/來源") && found.contains("工作/來源"),
            "{found}"
        );
        assert!(
            !found.contains("日記") && !found.contains("私密"),
            "{found}"
        );
    }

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
    assert!(!search(&user_key, "日記").contains("來源"));

    // 外部剛改成私密、索引還沒跟上
    std::fs::write(
        server.vault().join("工作/來源.md"),
        "---\nprivate: true\n---\n關鍵字 [[目標]]\n",
    )
    .unwrap();
    for who in [&agent, &user_key] {
        let found = links(who);
        assert!(!found.contains("工作/來源"), "{found}");
    }
}

/// F31、T39：提案帶標籤；格式不對就拒絕，不能藉此塞進其他欄位。
#[test]
fn t39_proposal_tags() {
    let (_dir, server) = start("");
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Write));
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

/// DL-080、DL-093：`/api/v1/status` 的 `database` 欄位只給已登入會話與裝置 token；
/// user 與 agent token 拿到 `null`，未登入與分享連結拿不到。
#[test]
fn dl080_status_database_visibility() {
    let (_dir, server) = start("");
    let expected = match mokura_server::db::testing::backend() {
        mokura_server::db::Backend::Postgres => "postgres",
        mokura_server::db::Backend::Sqlite => "sqlite",
    };

    // 1. 裝置 token 可取得後端種類與唯讀設定值（不含密碼）
    let device = server.client(&server.token("pc", Kind::Device, Scope::Write));
    let status = device.get("/api/v1/status").expect(200);
    assert_eq!(status["database"], expected);
    assert_eq!(status["database_config"]["backend"], expected);
    assert!(status["database_config"].get("password").is_none());
    assert!(status["database_config"]["password_source"].is_string());

    // 2. Web 登入會話可取得
    mokura_server::app::lock(&server.app.state)
        .set_password("pw-dl080")
        .unwrap();
    let login = server
        .client("")
        .post("/web/login", json!({"password": "pw-dl080"}));
    let cookie = login
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let web_status = server
        .client("")
        .send("GET", "/api/v1/status", &[("cookie", &cookie)], Vec::new())
        .expect(200);
    assert_eq!(web_status["database"], expected);
    assert_eq!(web_status["database_config"]["backend"], expected);

    // 3. user 與 agent key（read／write）拿到 null
    for (kind, scope) in [
        (Kind::User, Scope::Read),
        (Kind::User, Scope::Write),
        (Kind::Agent, Scope::Read),
        (Kind::Agent, Scope::Write),
    ] {
        let key = server.client(&server.token(&format!("k-{kind:?}-{scope:?}"), kind, scope));
        let status = key.get("/api/v1/status").expect(200);
        assert!(status["database"].is_null(), "{kind:?} {scope:?}: {status}");
        assert!(
            status["database_config"].is_null(),
            "{kind:?} {scope:?}: {status}"
        );
    }

    // 4. 未登入與分享連結拿不到
    assert_eq!(server.client("").get("/api/v1/status").status, 401);
    device.create("公開分享.md", "# 公開\n內容\n");
    let share_url = device
        .post("/api/v1/shares", json!({"path": "公開分享.md"}))
        .expect(201)["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let share_reply = server.client("").get(&share_url);
    assert_eq!(share_reply.status, 200);
    let body = String::from_utf8_lossy(&share_reply.body);
    assert!(!body.contains("/api/v1/status"), "{body}");
    assert!(
        !body.contains("postgres") && !body.contains("sqlite"),
        "{body}"
    );
    let share_cookie = share_reply
        .header("set-cookie")
        .map(|v| v.split(';').next().unwrap().to_owned());
    if let Some(share_cookie) = share_cookie {
        assert_eq!(
            server
                .client("")
                .send(
                    "GET",
                    "/api/v1/status",
                    &[("cookie", &share_cookie)],
                    Vec::new()
                )
                .status,
            401
        );
    }
}

/// DL-096：改名與 dry_run 不計入 agent_writes_per_hour；user key 與 Web 會話不受限；
/// REST 與 MCP 429 皆含 Retry-After 標頭；GET /api/v1/tokens（僅 Web 會話）回傳每把 agent key 的已用／上限。
#[test]
fn dl096_quota_rename_exempt_retry_after_and_token_list() {
    let (_dir, server) = start("[limits]\nagent_writes_per_hour = 2\n");
    let web = WebSession::login(&server, "correct horse dl096");
    let agent_tok = server.token("hermes", Kind::Agent, Scope::Write);
    let agent = server.client(&agent_tok);
    let user = server.client(&server.token("script", Kind::User, Scope::Write));

    // dry_run 與改名不扣額度
    agent
        .post(
            "/api/v1/notes",
            json!({"path": "dry.md", "content": "d", "dry_run": true}),
        )
        .expect(200);
    let h1 = agent.create("q1.md", "一\n");
    agent
        .put(
            "/api/v1/notes/q1.md",
            json!({"base_hash": h1, "content": "dry\n", "dry_run": true}),
        )
        .expect(200);
    agent
        .post(
            "/api/v1/append",
            json!({"path": "q1.md", "text": "dry", "dry_run": true}),
        )
        .expect(200);
    agent
        .post(
            "/api/v1/move",
            json!({"from": "q1.md", "to": "q1-moved.md"}),
        )
        .expect(200);

    // 目前應只用掉 1 / 2（create q1.md）
    let listed = web.get("/api/v1/tokens").expect(200);
    let tokens = listed["tokens"].as_array().unwrap();
    let hermes_entry = tokens.iter().find(|t| t["label"] == "hermes").unwrap();
    assert_eq!(hermes_entry["quota"], json!({"used": 1, "limit": 2}));
    let script_entry = tokens.iter().find(|t| t["label"] == "script").unwrap();
    assert!(script_entry.get("quota").is_none());

    // 再用 append 消耗第 2 次（達上限 2 / 2）
    agent
        .post(
            "/api/v1/append",
            json!({"path": "q1-moved.md", "text": "二"}),
        )
        .expect(200);
    let listed = web.get("/api/v1/tokens").expect(200);
    let hermes_entry = listed["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["label"] == "hermes")
        .unwrap();
    assert_eq!(hermes_entry["quota"], json!({"used": 2, "limit": 2}));

    // 配額滿了之後，改名與 dry_run 仍可成功
    agent
        .post(
            "/api/v1/move",
            json!({"from": "q1-moved.md", "to": "q1-final.md"}),
        )
        .expect(200);
    agent
        .post(
            "/api/v1/notes",
            json!({"path": "dry2.md", "content": "d", "dry_run": true}),
        )
        .expect(200);

    // 新增、更新、追加、附件、提案被 429 擋下，且帶 Retry-After 標頭與 body.error.retry_after
    let r_create = agent.post("/api/v1/notes", json!({"path": "q2.md", "content": "x"}));
    assert_eq!(r_create.status, 429);
    assert!(
        r_create
            .header("retry-after")
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|s| s >= 1),
        "{:?}",
        r_create.headers
    );
    assert!(r_create.json()["error"]["retry_after"].as_u64().unwrap() >= 1);

    let r_attach = agent.send(
        "POST",
        "/api/v1/attachments?extension=png",
        &[],
        b"\x89PNG\r\n\x1a\n\x01".to_vec(),
    );
    assert_eq!(r_attach.status, 429);
    assert!(r_attach.header("retry-after").is_some());

    let h_final = agent.get("/api/v1/notes/q1-final.md").expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    let r_update = agent.put(
        "/api/v1/notes/q1-final.md",
        json!({"base_hash": h_final, "content": "over\n"}),
    );
    assert_eq!(r_update.status, 429);
    assert!(r_update.header("retry-after").is_some());

    let r_append = agent.post(
        "/api/v1/append",
        json!({"path": "q1-final.md", "text": "over"}),
    );
    assert_eq!(r_append.status, 429);
    assert!(r_append.header("retry-after").is_some());

    let r_propose = agent.post(
        "/api/v1/proposals",
        json!({"kind": "note", "title": "over", "content": "x", "reason": "r"}),
    );
    assert_eq!(r_propose.status, 429);
    assert!(r_propose.header("retry-after").is_some());

    // MCP tool 配額超限回傳 error JSON 亦帶 retry_after
    let (is_err, text) = agent.tool("create_note", json!({"path": "q3.md", "content": "x"}));
    assert!(is_err);
    let err_json: Value = serde_json::from_str(&text[0]).unwrap();
    assert_eq!(err_json["error"]["code"], "rate_limited");
    assert!(err_json["error"]["retry_after"].as_u64().unwrap() >= 1);

    // user key 與 Web 會話不受 agent_writes_per_hour 限制
    for i in 0..4 {
        user.create(&format!("u-{i}.md"), "ok\n");
        web.post(
            "/api/v1/notes",
            json!({"path": format!("w-{i}.md"), "content": "ok\n"}),
        )
        .expect(201);
    }

    // MCP 入口的 HTTP 429（超過 requests_per_minute）同樣帶 Retry-After 標頭與 retry_after
    let (_dir2, tight) = start("[limits]\nrequests_per_minute = 2\n");
    let tight_agent = tight.client(&tight.token("mcp-rate", Kind::Agent, Scope::Write));
    assert_eq!(tight_agent.mcp("tools/list", json!({})).status, 200);
    assert_eq!(tight_agent.mcp("tools/list", json!({})).status, 200);
    let mcp_429 = tight_agent.mcp("tools/list", json!({}));
    assert_eq!(mcp_429.status, 429);
    assert!(
        mcp_429
            .header("retry-after")
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|s| s >= 1),
        "{:?}",
        mcp_429.headers
    );
    assert!(mcp_429.json()["error"]["retry_after"].as_u64().unwrap() >= 1);
}

/// DL-094：日誌（request 與「已寫入」）與 Git commit trailer 帶 key 名稱且不含 token 本文；
/// REST 標為 `api:<標籤>`、MCP 標為 `mcp:<標籤>`；兩把不同 key 能在日誌與 trailer 區分。
#[test]
fn dl094_audit_logs_and_trailers_distinguish_keys_and_entrypoints() {
    const CHILD: &str = "MOKURA_DL094_LOG_TEST";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "dl094_audit_logs_and_trailers_distinguish_keys_and_entrypoints",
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
        .with_ansi(false)
        .with_env_filter("warn,mokura_server=info")
        .with_writer(move || sink.clone())
        .init();

    let (_dir, server) = start("");
    let tok_hermes = server.token("hermes", Kind::Agent, Scope::Write);
    let tok_claude = server.token("claude", Kind::Agent, Scope::Write);
    let hermes = server.client(&tok_hermes);
    let claude = server.client(&tok_claude);

    // 1. hermes 走 REST（/api/v1/notes、/api/v1/move）→ api:hermes
    hermes.create("h-rest.md", "# REST\n");
    hermes
        .post(
            "/api/v1/move",
            json!({"from": "h-rest.md", "to": "h-rest-2.md"}),
        )
        .expect(200);

    // 2. hermes 走 MCP → mcp:hermes
    let (is_err, txt) = hermes.tool(
        "create_note",
        json!({"path": "h-mcp.md", "content": "# MCP\n"}),
    );
    assert!(!is_err, "{txt:?}");

    // 3. claude 走 MCP 與 REST → mcp:claude 與 api:claude
    let (is_err, txt) = claude.tool(
        "create_note",
        json!({"path": "c-mcp.md", "content": "# Claude MCP\n"}),
    );
    assert!(!is_err, "{txt:?}");
    claude.create("c-rest.md", "# Claude REST\n");

    let trailers = server.git(&["log", "--format=%(trailers:key=Mokura-Source,valueonly)"]);
    let lines: Vec<&str> = trailers.lines().filter(|l| !l.is_empty()).collect();
    for expected in ["api:hermes", "mcp:hermes", "mcp:claude", "api:claude"] {
        assert!(lines.contains(&expected), "缺少 {expected}：{lines:?}");
    }
    assert!(!trailers.contains("mcp:agent"), "{trailers}");

    let log = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    for expected in [
        "token=hermes",
        "token=claude",
        "source=api:hermes",
        "source=mcp:hermes",
        "source=api:claude",
        "source=mcp:claude",
        "route=/mcp",
        "已寫入",
    ] {
        assert!(log.contains(expected), "日誌缺少 {expected}：\n{log}");
    }
    // token 本文與其 mok_<id> 前綴都不可出現在日誌或 Git 訊息
    let full_git = server.git(&["log", "--format=%B"]);
    for tok in [&tok_hermes, &tok_claude] {
        let prefix = tok.rsplit_once('_').unwrap().0;
        let secret = tok.rsplit('_').next().unwrap();
        for forbidden in [tok.as_str(), prefix, secret] {
            assert!(!log.contains(forbidden), "日誌洩漏 {forbidden}:\n{log}");
            assert!(
                !full_git.contains(forbidden),
                "Git 洩漏 {forbidden}:\n{full_git}"
            );
        }
    }
}

/// DL-095：note_history 補 `change`；section 找不到時 REST 與 MCP hint 皆帶可用標題；
/// capabilities 說明各入口可用功能與配額；list_notes 參數說明清楚且不新增 MCP append。
#[test]
fn dl095_api_and_mcp_minor_fixes() {
    let (_dir, server) = start("");
    let owner = server.writer();
    let hash = owner.create("章節測試.md", "# 總覽\n甲\n## 細節\n乙\n");
    owner
        .put(
            "/api/v1/notes/章節測試.md",
            json!({"base_hash": hash, "content": "# 總覽\n甲2\n## 細節\n乙\n"}),
        )
        .expect(200);
    owner.create("無標題.md", "純文字內容\n");
    let agent = server.client(&server.token("hermes", Kind::Agent, Scope::Read));

    // 1. note_history（MCP）含 change，與 REST 一致
    let (is_err, text) = agent.tool("note_history", json!({"path": "章節測試.md"}));
    assert!(!is_err, "{text:?}");
    let mcp_hist: Value = serde_json::from_str(&text[0]).unwrap();
    let rest_hist = owner.get("/api/v1/history/章節測試.md").expect(200);
    assert_eq!(
        mcp_hist["versions"][0]["change"],
        rest_hist["versions"][0]["change"]
    );
    assert_eq!(mcp_hist["versions"][0]["change"], "M");
    assert_eq!(mcp_hist["versions"][1]["change"], "A");

    // 2. section 找不到時，REST 與 MCP 的 hint 皆含可用標題清單
    let rest_err = owner
        .get("/api/v1/notes/章節測試.md?section=不存在")
        .expect(404);
    let rest_hint = rest_err["error"]["hint"].as_str().unwrap();
    assert!(
        rest_hint.contains("總覽") && rest_hint.contains("細節"),
        "{rest_hint}"
    );

    let (is_err, text) = agent.tool(
        "read_note",
        json!({"path": "章節測試.md", "section": "不存在"}),
    );
    assert!(is_err);
    let mcp_err: Value = serde_json::from_str(&text[0]).unwrap();
    let mcp_hint = mcp_err["error"]["hint"].as_str().unwrap();
    assert!(
        mcp_hint.contains("總覽") && mcp_hint.contains("細節"),
        "{mcp_hint}"
    );

    let empty_err = owner
        .get("/api/v1/notes/無標題.md?section=某標題")
        .expect(404);
    assert!(
        empty_err["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("沒有任何標題")
    );

    // 3. capabilities 說明各入口可用功能；list_notes 參數說明清楚且無 append 工具
    let cap = agent.get("/api/v1/capabilities").expect(200);
    assert_eq!(cap["limits"]["agent_writes_per_hour"], 300);
    assert!(
        cap["entrypoints"]["rest"]["features"]
            .as_array()
            .unwrap()
            .contains(&json!("append"))
    );
    assert_eq!(
        cap["entrypoints"]["mcp"]["tools"]["read"]
            .as_array()
            .unwrap()
            .len(),
        8
    );
    assert_eq!(
        cap["entrypoints"]["mcp"]["tools"]["write"]
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert!(cap["entrypoints"]["hackmd"]["base"] == "/hackmd/v1");

    let tools_reply = agent.mcp("tools/list", json!({})).expect(200);
    let tools = tools_reply["result"]["tools"].as_array().unwrap();
    assert!(!tools.iter().any(|t| t["name"] == "append"));
    let list_notes = tools.iter().find(|t| t["name"] == "list_notes").unwrap();
    let coll_desc = list_notes["inputSchema"]["properties"]["collection"]["description"]
        .as_str()
        .unwrap();
    assert!(
        coll_desc.contains("kb") && coll_desc.contains("folder"),
        "{coll_desc}"
    );
}

/// DL-095 待重現（13）：極小筆記庫（5 篇）搜尋常見詞時，分數是否為 0（PostgreSQL 與 SQLite 皆測）。
/// 僅記錄並驗證目前實際行為，不修改搜尋實作。
#[test]
fn repro_dl095_small_vault_common_term_zero_score() {
    let (_dir, server) = start("");
    let owner = server.writer();
    for i in 1..=5 {
        owner.create(
            &format!("small-{i}.md"),
            &format!("# 筆記 {i}\n這是每篇都出現的常見詞 部署指南。\n"),
        );
    }
    let agent = server.client(&server.token("hermes", Kind::Agent, Scope::Read));
    let rest = agent.get("/api/v1/search?q=部署指南&limit=10").expect(200);
    let rest_scores: Vec<f64> = rest["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["score"].as_f64().unwrap())
        .collect();
    assert_eq!(rest_scores.len(), 5);

    let (is_err, text) = agent.tool("search_notes", json!({"query": "部署指南"}));
    assert!(!is_err, "{text:?}");
    let mcp: Value = serde_json::from_str(&text[0]).unwrap();
    let mcp_scores: Vec<f64> = mcp["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["score"].as_f64().unwrap())
        .collect();
    assert_eq!(mcp_scores.len(), 5);

    let backend = server.app.database_backend();
    eprintln!(
        "DL-095#13 backend={} rest_scores={rest_scores:?} mcp_scores={mcp_scores:?}",
        backend.as_str()
    );
    match backend {
        mokura_server::db::Backend::Postgres => {
            // PostgreSQL idf 下限 clamped 至 0.000001，MCP 四捨五入兩位小數後全部變成 0.0
            assert!(mcp_scores.iter().all(|&s| s == 0.0), "{mcp_scores:?}");
            assert!(rest_scores.iter().all(|&s| s < 0.001), "{rest_scores:?}");
        }
        mokura_server::db::Backend::Sqlite => {
            // 僅確保有結果且為有限浮點數，實際數值由 eprintln 觀察回報
            assert!(rest_scores.iter().all(|s| s.is_finite()));
            assert!(mcp_scores.iter().all(|s| s.is_finite()));
        }
    }
}

/// DL-095 待重現（14）：系統注入的 source／agent／created 欄位是否會被全文索引而讓搜尋「source」「agent」命中。
/// 僅記錄並驗證目前實際行為，不修改索引實作。
#[test]
fn repro_dl095_injected_agent_frontmatter_indexed() {
    let (_dir, server) = start("");
    let agent = server.client(&server.token("hermes", Kind::Agent, Scope::Write));
    let owner = server.writer();

    // 1. 正常由 agent 建立的筆記：檔名與內文不含 source/agent/created/hermes，由系統注入 front matter
    let (is_err, txt) = agent.tool(
        "create_note",
        json!({"path": "normal-note.md", "content": "# 今日天氣\n晴天微風。\n"}),
    );
    assert!(!is_err, "{txt:?}");

    // 2. 若筆記開頭多了一個空行（如 client 寫回多換行），front matter 沒被識別而落入本文
    owner.create(
        "leading-blank-note.md",
        "\n---\nsource: \"agent\"\nagent: \"hermes\"\ncreated: \"2026-12-15T00:00:00Z\"\n---\n# 今日天氣\n晴天。\n",
    );

    let hit_paths = |q: &str| -> Vec<String> {
        let (is_err, text) = agent.tool("search_notes", json!({"query": q}));
        assert!(!is_err, "{text:?}");
        let res: Value = serde_json::from_str(&text[0]).unwrap();
        res["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["path"].as_str().unwrap().to_owned())
            .collect()
    };

    let hits_source = hit_paths("source");
    let hits_agent = hit_paths("agent");
    let hits_hermes = hit_paths("hermes");
    let hits_created = hit_paths("created");
    eprintln!(
        "DL-095#14 backend={} hits_source={hits_source:?} hits_agent={hits_agent:?} hits_hermes={hits_hermes:?} hits_created={hits_created:?}",
        server.app.database_backend().as_str()
    );

    // 正常合法 front matter 已被 Document::parse 跳過，不會命中；
    // 開頭有空行的筆記則因 frontmatter::parse 要求首行即 `---` 而整段進全文索引命中。
    assert!(
        !hits_source.contains(&"normal-note.md".to_owned()),
        "{hits_source:?}"
    );
    assert!(
        !hits_agent.contains(&"normal-note.md".to_owned()),
        "{hits_agent:?}"
    );
    assert!(
        !hits_hermes.contains(&"normal-note.md".to_owned()),
        "{hits_hermes:?}"
    );
    assert!(
        !hits_created.contains(&"normal-note.md".to_owned()),
        "{hits_created:?}"
    );
    assert!(
        hits_source.contains(&"leading-blank-note.md".to_owned()),
        "{hits_source:?}"
    );
    assert!(
        hits_agent.contains(&"leading-blank-note.md".to_owned()),
        "{hits_agent:?}"
    );
}

/// DL-097：可寫 key（含 agent）可以刪除，但 agent 必須帶正確的 base_hash；刪除會進 Git 並可從
/// 「最近刪除」還原；私密筆記對 agent 視為不存在；唯讀 key 不可刪除；agent 不可刪附件類非筆記路徑。
#[test]
fn dl097_agent_delete_is_allowed_with_base_hash_and_recoverable() {
    let (_dir, server) = start("");
    let web = WebSession::login(&server, "correct horse dl097");
    let owner = server.client(&server.token("owner", Kind::Device, Scope::Write));
    let agent_r = server.client(&server.token("dl97-r", Kind::Agent, Scope::Read));
    let agent_w = server.client(&server.token("dl97-w", Kind::Agent, Scope::Write));
    owner.create("清理/甲.md", "# 甲\n");
    owner.create("清理/乙.md", "# 乙\n");
    owner.create("私密97.md", "---\nprivate: true\n---\n機密\n");

    let hash_of = |path: &str| {
        agent_w.get(&format!("/api/v1/notes/{path}")).expect(200)["hash"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // 唯讀 key 不可刪除
    let hash_a = hash_of("清理/甲.md");
    agent_r
        .delete(&format!("/api/v1/notes/清理/甲.md?base_hash={hash_a}"))
        .expect(403);
    // 沒帶 base_hash、帶錯 hash 都不會刪
    agent_w.delete("/api/v1/notes/清理/甲.md").expect(400);
    agent_w
        .delete("/api/v1/notes/清理/甲.md?base_hash=0000")
        .expect(409);
    agent_w.get("/api/v1/notes/清理/甲.md").expect(200);
    // dry_run 不刪
    agent_w
        .delete(&format!(
            "/api/v1/notes/清理/甲.md?base_hash={hash_a}&dry_run=true"
        ))
        .expect(200);
    agent_w.get("/api/v1/notes/清理/甲.md").expect(200);
    // 正確的 base_hash：刪除成功
    agent_w
        .delete(&format!("/api/v1/notes/清理/甲.md?base_hash={hash_a}"))
        .expect(200);
    agent_w.get("/api/v1/notes/清理/甲.md").expect(404);

    // 私密筆記對 agent 是不存在（404，不洩漏）
    agent_w
        .delete("/api/v1/notes/私密97.md?base_hash=0000")
        .expect(404);
    owner.get("/api/v1/notes/私密97.md").expect(200);

    // MCP delete_note
    let hash_b = hash_of("清理/乙.md");
    let (is_err, txt) = agent_w.tool(
        "delete_note",
        json!({"path": "清理/乙.md", "base_hash": hash_b}),
    );
    assert!(!is_err, "{txt:?}");
    agent_w.get("/api/v1/notes/清理/乙.md").expect(404);

    // 兩篇都在「最近刪除」，標示 agent 來源與 key 名稱；agent 看不到該清單
    let deleted = web.get("/api/v1/deleted").expect(200).to_string();
    assert!(
        deleted.contains("清理/甲.md") && deleted.contains("清理/乙.md"),
        "{deleted}"
    );
    assert!(
        deleted.contains("api:dl97-w") && deleted.contains("mcp:dl97-w"),
        "{deleted}"
    );
    agent_w.get("/api/v1/deleted").expect(403);
}
