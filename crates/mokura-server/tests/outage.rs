//! 資料庫中斷（DBM-19、N1、SRV-05）。用本機 TCP 代理切斷服務與資料庫之間的連線。

mod common;

use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Server, TempDir, config};
use mokura_core::NotePath;
use mokura_server::app::lock;
use serde_json::json;

struct Proxy {
    port: u16,
    down: Arc<AtomicBool>,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

fn pipe(mut from: TcpStream, mut to: TcpStream) {
    std::thread::spawn(move || {
        let mut buffer = [0; 16 * 1024];
        while let Ok(read) = from.read(&mut buffer) {
            if read == 0 || to.write_all(&buffer[..read]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
        let _ = from.shutdown(Shutdown::Both);
    });
}

impl Proxy {
    fn start(target: (String, u16)) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let down = Arc::new(AtomicBool::new(false));
        let open: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let (refuse, kept) = (down.clone(), open.clone());
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                if refuse.load(Ordering::SeqCst) {
                    continue;
                }
                let Ok(server) = TcpStream::connect((target.0.as_str(), target.1)) else {
                    continue;
                };
                let mut kept = kept.lock().unwrap();
                kept.push(client.try_clone().unwrap());
                kept.push(server.try_clone().unwrap());
                pipe(client.try_clone().unwrap(), server.try_clone().unwrap());
                pipe(server, client);
            }
        });
        Self { port, down, open }
    }

    fn down(&self) {
        self.down.store(true, Ordering::SeqCst);
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    fn up(&self) {
        self.down.store(false, Ordering::SeqCst);
    }
}

fn start() -> (TempDir, Proxy, Server) {
    let dir = TempDir::new();
    let mut config = config(&dir.0, "[git]\nwatch_seconds = 1\n");
    let mokura_server::db::Database::Postgres(mut settings) = config.database().unwrap() else {
        unreachable!("只在 PostgreSQL 這一輪執行");
    };
    let proxy = Proxy::start((settings.host.clone(), settings.port));
    settings.host = "127.0.0.1".into();
    settings.port = proxy.port;
    config.database = Some(settings.into());
    let server = Server::start(config);
    (dir, proxy, server)
}

fn eventually(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "等不到預期的狀態");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn dbm19_writes_survive_an_outage_and_the_index_catches_up() {
    // 用 TCP 代理模擬資料庫斷線；SQLite 沒有網路連線可斷
    if mokura_server::db::testing::skip_unless_postgres(
        "dbm19_writes_survive_an_outage_and_the_index_catches_up",
    ) {
        return;
    }
    let (_dir, proxy, server) = start();
    let client = server.writer();
    let anonymous = server.client("");
    assert_eq!(anonymous.get("/healthz").status, 200);

    // 邊寫邊斷線、恢復；記下服務端回報成功的內容
    let stop = Arc::new(AtomicBool::new(false));
    let writer = {
        let (stop, client) = (stop.clone(), server.writer_named("loop"));
        std::thread::spawn(move || {
            let mut accepted = Vec::new();
            for n in 0.. {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let reply = client.post(
                    "/api/v1/notes",
                    json!({"path": format!("n{n}.md"), "content": format!("芒果第{n}篇\n")}),
                );
                if reply.status == 201 {
                    accepted.push(format!("n{n}.md"));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            accepted
        })
    };
    std::thread::sleep(Duration::from_millis(700));
    proxy.down();
    eventually(|| anonymous.get("/healthz").status == 503);
    assert_eq!(client.get("/api/v1/status").status, 500);
    // 中斷期間外部改檔：歷程照記，索引等恢復後補上
    std::fs::write(server.vault().join("外部.md"), "中斷時寫的芒果\n").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    proxy.up();
    eventually(|| anonymous.get("/healthz").status == 200);
    std::thread::sleep(Duration::from_millis(700));
    stop.store(true, Ordering::SeqCst);
    let mut accepted = writer.join().unwrap();
    assert!(accepted.len() > 3, "{}", accepted.len());
    accepted.push("外部.md".into());

    eventually(|| {
        let status = client.get("/api/v1/status").json();
        status["index_pending"] == false && status["indexed_notes"] == accepted.len()
    });
    let tracked = server.git(&["ls-files"]);
    for path in &accepted {
        assert!(tracked.lines().any(|line| line == path), "{path} 不在歷程");
    }
}

#[test]
fn dbm19_shares_stay_closed_until_revocation_succeeds() {
    // 用 TCP 代理模擬資料庫斷線；SQLite 沒有網路連線可斷
    if mokura_server::db::testing::skip_unless_postgres(
        "dbm19_shares_stay_closed_until_revocation_succeeds",
    ) {
        return;
    }
    let (_dir, proxy, server) = start();
    let client = server.writer();
    client.create("公開.md", "舊內容\n");
    let secret = lock(&server.app.state).share("公開.md", None).unwrap().0;
    let anonymous = server.client("");
    assert_eq!(anonymous.get(&format!("/s/{secret}")).status, 200);

    proxy.down();
    server.app.revoke_shares("公開.md");
    let path = NotePath::parse("公開.md").unwrap();
    assert!(server.app.awaiting_revocation(&path));
    proxy.up();
    eventually(|| !server.app.awaiting_revocation(&path));
    assert_eq!(anonymous.get(&format!("/s/{secret}")).status, 404);
}

/// OPS-02：健康檢查回 200 時，狀態與索引兩條連線都要能用。
#[test]
fn dbm19_healthy_means_every_connection_works() {
    // 用 TCP 代理模擬資料庫斷線；SQLite 沒有網路連線可斷
    if mokura_server::db::testing::skip_unless_postgres(
        "dbm19_healthy_means_every_connection_works",
    ) {
        return;
    }
    let (_dir, proxy, server) = start();
    let client = server.writer();
    let anonymous = server.client("");
    client.create("a.md", "一\n");
    client.get("/api/v1/status").expect(200);
    proxy.down();
    eventually(|| anonymous.get("/healthz").status == 503);
    proxy.up();
    eventually(|| anonymous.get("/healthz").status == 200);
    client.get("/api/v1/status").expect(200);
}
