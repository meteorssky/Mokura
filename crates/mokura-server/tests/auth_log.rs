//! F30、T34：驗證失敗日誌、信任代理與限流用的來源位址。
//!
//! 獨立的測試程式，因為要裝全域的日誌收集器（事件寫在服務的執行緒上）。

mod common;

use std::io::Write;
use std::sync::{Mutex, MutexGuard, OnceLock};

use common::{Client, Server, TempDir, config};
use mokura_server::app::lock;
use mokura_server::state::{Kind, Scope};
use serde_json::json;

const PASSWORD: &str = "correct horse battery";
/// 測試送出的錯誤密碼與偽造內容；任何一段都不可出現在日誌
const WRONG: &str = "hunter2\nevent=auth_failed kind=token ip=203.0.113.99";

static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct Capture;

impl Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        LOG.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 收集器是整個程序共用的，所以測試要一個一個跑
fn capture() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    static INSTALL: OnceLock<()> = OnceLock::new();
    let guard = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    INSTALL.get_or_init(|| {
        tracing_subscriber::fmt()
            .with_env_filter("warn,mokura_server=debug")
            .with_ansi(false)
            .with_writer(|| Capture)
            .init();
    });
    LOG.lock().unwrap().clear();
    guard
}

fn log() -> String {
    String::from_utf8(LOG.lock().unwrap().clone()).unwrap()
}

/// 取走目前的驗證失敗事件，只留固定格式的部分
fn events() -> Vec<String> {
    let found = log()
        .lines()
        .filter(|line| line.contains("auth_failed"))
        .map(|line| {
            let (prefix, event) = line.split_once("event=").unwrap();
            // 範例 filter 靠這段前綴定位
            assert!(prefix.ends_with(" WARN mokura_server::authlog: "), "{line}");
            format!("event={event}")
        })
        .collect();
    LOG.lock().unwrap().clear();
    found
}

fn event(kind: &str, ip: &str) -> String {
    format!("event=auth_failed kind={kind} ip={ip}")
}

fn start(extra: &str) -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, extra));
    lock(&server.app.state).set_password(PASSWORD).unwrap();
    (dir, server)
}

fn login(client: &Client, path: &str, password: &str, headers: &[(&str, &str)]) -> u16 {
    let body = if path == "/web/login" {
        json!({"password": password})
    } else {
        json!({"password": password, "label": "pc"})
    };
    let mut all = vec![("content-type", "application/json")];
    all.extend_from_slice(headers);
    client
        .send("POST", path, &all, serde_json::to_vec(&body).unwrap())
        .status
}

/// 每個失敗剛好一行；沒送憑證與會話無效不記；日誌沒有密碼與 token。
#[test]
fn t34_one_line_per_failed_credential() {
    let _guard = capture();
    let (_dir, server) = start("");
    let nobody = server.client("");
    let revoked = server.token("old", Kind::User, Scope::Write);
    lock(&server.app.state).revoke("old").unwrap();
    let good = server.token("good", Kind::User, Scope::Write);
    events();

    assert_eq!(login(&nobody, "/web/login", WRONG, &[]), 401);
    assert_eq!(events(), [event("password", "127.0.0.1")]);
    assert_eq!(login(&nobody, "/web/device-token", WRONG, &[]), 401);
    assert_eq!(events(), [event("device", "127.0.0.1")]);

    let forged = "mok_fake_secret-event=auth_failed";
    for token in [forged, &revoked, ""] {
        server.client(token).get("/api/v1/notes").expect(401);
        let expected: Vec<String> = if token.is_empty() {
            Vec::new()
        } else {
            vec![event("token", "127.0.0.1")]
        };
        assert_eq!(events(), expected);
    }
    // MCP 與 HackMD 相容層走同一套驗證
    server
        .client(forged)
        .mcp("tools/list", json!({}))
        .expect(401);
    server.client(forged).get("/hackmd/v1/me").expect(401);
    assert_eq!(events(), vec![event("token", "127.0.0.1"); 2]);
    // 不是 Bearer 的 Authorization 也是送了憑證
    nobody
        .send(
            "GET",
            "/api/v1/notes",
            &[("authorization", "Basic aHVudGVyMjpodW50ZXIy")],
            Vec::new(),
        )
        .expect(401);
    assert_eq!(events(), [event("token", "127.0.0.1")]);

    // 過期或不存在的會話、完全沒帶憑證
    let cookie = [("cookie", "__Host-mokura=expired-session")];
    nobody
        .send("GET", "/api/v1/notes", &cookie, Vec::new())
        .expect(401);
    nobody
        .send("GET", "/web/session", &cookie, Vec::new())
        .expect(401);
    nobody.get("/api/v1/notes").expect(401);
    // 成功的驗證
    server.client(&good).get("/api/v1/notes").expect(200);
    assert_eq!(login(&nobody, "/web/login", PASSWORD, &[]), 200);
    let text = log();
    assert!(events().is_empty(), "{text}");

    // 整份日誌（含除錯等級）都沒有秘密
    let _ = login(&nobody, "/web/login", WRONG, &[]);
    server.client(&revoked).get("/api/v1/notes").expect(401);
    server.client(&good).get("/api/v1/notes").expect(200);
    let text = log();
    for secret in [
        PASSWORD,
        "hunter2",
        "203.0.113.99",
        "aHVudGVy",
        "mok_",
        &revoked,
        &good,
        "expired-session",
    ] {
        assert!(!text.contains(secret), "{secret}\n{text}");
    }
}

/// 限流中再試也記一行（含密碼其實正確的那次）；沒帶憑證而被限流不記。
#[test]
fn t34_rate_limited_attempts_are_logged() {
    let _guard = capture();
    let (_dir, server) = start("[limits]\nfailed_logins_per_minute = 1\n");
    let nobody = server.client("");

    assert_eq!(login(&nobody, "/web/login", "wrong", &[]), 401);
    assert_eq!(login(&nobody, "/web/login", PASSWORD, &[]), 429);
    assert_eq!(login(&nobody, "/web/device-token", PASSWORD, &[]), 429);
    assert_eq!(
        events(),
        [
            event("password", "127.0.0.1"),
            event("password", "127.0.0.1"),
            event("device", "127.0.0.1"),
        ]
    );

    server.client("bad").get("/api/v1/notes").expect(401);
    server.client("bad").get("/api/v1/notes").expect(429);
    nobody.get("/api/v1/notes").expect(429);
    assert_eq!(events(), vec![event("token", "127.0.0.1"); 2]);
}

/// 沒有設定信任代理時，偽造的 `X-Real-IP` 改不了日誌，也換不到新的限流額度。
#[test]
fn t34_forged_real_ip_is_ignored() {
    let _guard = capture();
    for extra in ["", "trusted_proxies = [\"10.255.0.1\"]\n"] {
        let (_dir, server) = start(&format!("{extra}[limits]\nfailed_logins_per_minute = 1\n"));
        let nobody = server.client("");
        events();
        let first = [("x-real-ip", "198.51.100.1")];
        let second = [("x-real-ip", "198.51.100.2")];
        assert_eq!(login(&nobody, "/web/login", "wrong", &first), 401);
        assert_eq!(login(&nobody, "/web/login", "wrong", &second), 429);
        server
            .client("bad")
            .send("GET", "/api/v1/notes", &first, Vec::new())
            .expect(401);
        server
            .client("bad")
            .send("GET", "/api/v1/notes", &second, Vec::new())
            .expect(429);
        assert_eq!(
            events(),
            [
                event("password", "127.0.0.1"),
                event("password", "127.0.0.1"),
                event("token", "127.0.0.1"),
                event("token", "127.0.0.1"),
            ]
        );
    }
}

/// 來自信任代理時，日誌與限流都用客戶端位址；標頭不合格就退回代理位址。
#[test]
fn t34_trusted_proxy_supplies_client_address() {
    let _guard = capture();
    let (_dir, server) =
        start("trusted_proxies = [\"127.0.0.1\"]\n[limits]\nfailed_logins_per_minute = 1\n");
    let nobody = server.client("");
    let first = [("x-real-ip", "198.51.100.1")];
    let second = [("x-real-ip", "2001:db8::2")];
    for headers in [&first, &second] {
        assert_eq!(login(&nobody, "/web/login", "wrong", headers), 401);
        assert_eq!(login(&nobody, "/web/device-token", "wrong", headers), 429);
        server
            .client("bad")
            .send("GET", "/api/v1/notes", headers, Vec::new())
            .expect(401);
        let ip = headers[0].1;
        assert_eq!(
            events(),
            [
                event("password", ip),
                event("device", ip),
                event("token", ip)
            ]
        );
    }
    let junk = [("x-real-ip", "1.2.3.4 event=auth_failed")];
    assert_eq!(login(&nobody, "/web/login", "wrong", &junk), 401);
    assert_eq!(events(), [event("password", "127.0.0.1")]);
}
