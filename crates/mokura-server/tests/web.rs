//! Web 登入、CSRF、渲染與開啟中提示（W1、W5、W10、T27 的 Web 部分）。

mod common;

use common::{Client, Reply, Server, TempDir, config};
use mokura_server::app::lock;
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse battery";

fn start(extra: &str) -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, extra));
    lock(&server.app.state).set_password(PASSWORD).unwrap();
    (dir, server)
}

struct Browser {
    client: Client,
    cookie: String,
    csrf: String,
}

impl Browser {
    fn login(server: &Server) -> Self {
        let client = server.client("");
        let reply = client.post("/web/login", json!({"password": PASSWORD}));
        let set = reply.header("set-cookie").unwrap().to_owned();
        for attribute in [
            "__Host-mokura=",
            "HttpOnly",
            "Secure",
            "SameSite=Strict",
            "Path=/",
        ] {
            assert!(set.contains(attribute), "{set}");
        }
        let csrf = reply.expect(200)["csrf"].as_str().unwrap().to_owned();
        Self {
            client,
            cookie: set.split(';').next().unwrap().to_owned(),
            csrf,
        }
    }

    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Value) -> Reply {
        let mut all = vec![
            ("cookie", self.cookie.as_str()),
            ("content-type", "application/json"),
        ];
        all.extend_from_slice(headers);
        let body = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(&body).unwrap()
        };
        self.client.send(method, path, &all, body)
    }

    fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        self.send(method, path, &[("x-mokura-csrf", &self.csrf)], body)
    }

    fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], Value::Null)
    }
}

/// W1、AUT-03、AUT-04、T27：無會話、缺 CSRF、跨來源一律拒絕；登出清除。
#[test]
fn t27_sessions_and_csrf() {
    let (_dir, server) = start("");
    server
        .client("")
        .post("/web/login", json!({"password": "wrong password"}))
        .expect(401);
    server.client("").get("/api/v1/notes").expect(401);
    server.client("").get("/web/session").expect(401);

    let browser = Browser::login(&server);
    browser.get("/api/v1/notes").expect(200);
    assert_eq!(
        browser.get("/web/session").expect(200)["csrf"],
        browser.csrf.as_str()
    );

    let note = json!({"path": "a.md", "content": "x"});
    let missing = browser.send("POST", "/api/v1/notes", &[], note.clone());
    assert_eq!(missing.expect(403)["error"]["code"], "forbidden");
    browser
        .send(
            "POST",
            "/api/v1/notes",
            &[("x-mokura-csrf", "0000")],
            note.clone(),
        )
        .expect(403);
    for header in [
        ("origin", "https://evil.example"),
        ("sec-fetch-site", "cross-site"),
    ] {
        browser
            .send(
                "POST",
                "/api/v1/notes",
                &[("x-mokura-csrf", &browser.csrf), header],
                note.clone(),
            )
            .expect(403);
        browser
            .send(
                "POST",
                "/web/login",
                &[header],
                json!({"password": PASSWORD}),
            )
            .expect(403);
    }
    assert_eq!(server.commits(), 0);

    browser.call("POST", "/api/v1/notes", note).expect(201);
    let log = server.git(&["log", "--format=%(trailers:key=Mokura-Source,valueonly)"]);
    assert_eq!(log.trim(), "web");
    // 會話可以管理 token（DL-013）
    browser
        .call(
            "POST",
            "/api/v1/tokens",
            json!({"label": "n", "kind": "user", "scope": "read"}),
        )
        .expect(201);

    browser
        .send("POST", "/web/logout", &[], Value::Null)
        .expect(403);
    let out = browser.call("POST", "/web/logout", Value::Null);
    assert_eq!(out.status, 204);
    assert!(out.header("clear-site-data").unwrap().contains("storage"));
    assert!(out.header("set-cookie").unwrap().contains("Max-Age=0"));
    browser.get("/api/v1/notes").expect(401);
}

/// AUT-03：登入失敗依 IP 限流；成功不耗用額度；併發猜測不得繞過上限（TOCTOU）。
#[test]
fn aut03_login_is_rate_limited() {
    let (_dir, server) = start("[limits]\nfailed_logins_per_minute = 3\n");
    let client = server.client("");
    client
        .post("/web/login", json!({"password": "nope nope"}))
        .expect(401);
    // 成功登入應退回預扣額度，之後仍可失敗滿 3 次
    client
        .post("/web/login", json!({"password": PASSWORD}))
        .expect(200);
    for _ in 0..2 {
        client
            .post("/web/login", json!({"password": "nope nope"}))
            .expect(401);
    }
    client
        .post("/web/login", json!({"password": PASSWORD}))
        .expect(429);

    // 併發登入 TOCTOU：即使多執行緒同時送出錯誤密碼，進入失敗次數不得超過上限
    let (_dir2, concurrent) = start("[limits]\nfailed_logins_per_minute = 2\n");
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let statuses: Vec<u16> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let client = concurrent.client("");
                let barrier = barrier.clone();
                scope.spawn(move || {
                    barrier.wait();
                    client
                        .post("/web/login", json!({"password": "wrong password"}))
                        .status
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert_eq!(
        statuses.iter().filter(|&&s| s == 401).count(),
        2,
        "{statuses:?}"
    );
    assert_eq!(
        statuses.iter().filter(|&&s| s == 429).count(),
        6,
        "{statuses:?}"
    );
}

/// H2：/api/v1/render 遇到 YAML alias 炸彈與深層巢狀時安全截斷並回報 warning。
#[test]
fn h2_render_rejects_yaml_alias_bomb() {
    let (_dir, server) = start("");
    let browser = Browser::login(&server);
    let bomb = "---\n\
        a: &a [x, x, x, x, x, x, x, x, x, x]\n\
        b: &b [*a, *a, *a, *a, *a, *a, *a, *a]\n\
        c: &c [*b, *b, *b, *b, *b, *b, *b, *b]\n\
        d: [*c, *c, *c, *c, *c, *c, *c, *c]\n\
        ---\n# 正文\n";
    let reply = browser
        .call(
            "POST",
            "/api/v1/render",
            json!({"path": "a.md", "content": bomb}),
        )
        .expect(200);
    assert!(reply["warning"].as_str().is_some());
    assert!(reply["html"].as_str().unwrap().contains("正文"));
}

/// W5、W10、SRV-06、N11：渲染過濾、開啟中提示、頁面安全標頭。
#[test]
fn w5_w10_render_presence_and_headers() {
    let (_dir, server) = start("");
    let browser = Browser::login(&server);
    browser
        .call(
            "POST",
            "/api/v1/notes",
            json!({"path": "目標.md", "content": "x"}),
        )
        .expect(201);
    let html = browser
        .call(
            "POST",
            "/api/v1/render",
            json!({"path": "a.md", "content": "[[目標]]<script>alert(1)</script>![](https://x.y/p.png)"}),
        )
        .expect(200);
    let html = html["html"].as_str().unwrap();
    assert!(html.contains("#note=%E7%9B%AE%E6%A8%99.md"), "{html}");
    assert!(!html.contains("<script") && !html.contains("src=\"http"));

    let presence = |client: &Client, who: &str| {
        client
            .post(
                "/api/v1/presence",
                json!({"path": "目標.md", "client": who}),
            )
            .expect(200)
    };
    let script = server.writer();
    let web = |who: &str| {
        browser
            .call(
                "POST",
                "/api/v1/presence",
                json!({"path": "目標.md", "client": who}),
            )
            .expect(200)
    };
    assert_eq!(web("tab-1")["others"], json!([]));
    assert_eq!(web("tab-2")["others"], json!(["web"]));
    assert_eq!(presence(&script, "x")["others"], json!(["web", "web"]));
    assert!(web("tab-1")["hash"].is_string());
    browser
        .call(
            "POST",
            "/api/v1/presence",
            json!({"path": "目標.md", "client": "tab-2", "leaving": true}),
        )
        .expect(200);
    assert_eq!(web("tab-1")["others"], json!(["api:script"]));

    let page = server.client("").get("/");
    assert_eq!(page.status, 200);
    let policy = page.header("content-security-policy").unwrap();
    assert!(policy.contains("default-src 'self'") && policy.contains("frame-ancestors 'none'"));
    assert!(!policy.contains("script-src 'self' 'unsafe"));
    server.client("").get("/assets/../Cargo.toml").expect(404);

    // M6：不允許的 Host 標頭（DNS Rebinding）在各端點一律拒絕
    assert_eq!(
        server
            .client("")
            .send(
                "POST",
                "/web/login",
                &[
                    ("host", "evil.attacker"),
                    ("content-type", "application/json")
                ],
                br#"{"password":"x"}"#.to_vec(),
            )
            .status,
        403
    );
    assert_eq!(
        script
            .send(
                "GET",
                "/api/v1/notes",
                &[("host", "evil.attacker")],
                Vec::new()
            )
            .status,
        403
    );
}
