//! QA-02、T26：Web 兩個分頁、桌面裝置、API 腳本、MCP 提案同時改同一批筆記，穿插改名與刪除。
//! 檢查：沒有靜默遺失；舊 hash 不覆蓋；每次寫入都有帶來源的 commit。

mod common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use common::{Client, Server, TempDir, config};
use mokura_server::app::lock;
use mokura_server::state::{Kind, Scope};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

const NOTES: [&str; 3] = ["甲.md", "乙.md", "丙.md"];

fn blob_id(content: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("blob {}\0", content.len()));
    hasher.update(content);
    mokura_core::hash::hex(&hasher.finalize())
}

/// 瀏覽器會話
struct Web {
    client: Client,
    cookie: String,
    csrf: String,
}

impl Web {
    fn login(server: &Server) -> Self {
        let client = server.client("");
        let reply = client.post("/web/login", json!({"password": "correct horse"}));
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
        let body = if body.is_null() {
            Vec::new()
        } else {
            serde_json::to_vec(&body).unwrap()
        };
        self.client.send(
            method,
            path,
            &[
                ("cookie", &self.cookie),
                ("x-mokura-csrf", &self.csrf),
                ("content-type", "application/json"),
            ],
            body,
        )
    }
}

type Saved = Arc<Mutex<HashSet<String>>>;

/// 讀取、改、帶 hash 寫回；成功的內容記下來
fn edit_loop(
    who: &str,
    rounds: usize,
    saved: &Saved,
    send: impl Fn(&str, &str, Value) -> common::Reply,
) -> (usize, usize) {
    let (mut ok, mut conflict) = (0, 0);
    for round in 0..rounds {
        let path = format!("/api/v1/notes/{}", NOTES[(round + who.len()) % NOTES.len()]);
        let read = send("GET", &path, Value::Null);
        if read.status != 200 {
            // 剛好被改名或刪除
            continue;
        }
        let hash = read.json()["hash"].as_str().unwrap().to_owned();
        let content = format!("{who} 第 {round} 次\n");
        let reply = send(
            "PUT",
            &path,
            json!({"base_hash": hash, "content": content, "on_conflict": "copy"}),
        );
        match reply.status {
            200 => {
                saved.lock().unwrap().insert(content);
                ok += 1;
            }
            // 衝突：內容另存成副本，也必須保住
            409 => {
                let message = reply.json()["error"]["message"]
                    .as_str()
                    .unwrap()
                    .to_owned();
                assert!(message.contains("衝突"), "{message}");
                saved.lock().unwrap().insert(format!("copy:{content}"));
                conflict += 1;
            }
            404 => {}
            other => panic!("{who} {other}"),
        }
    }
    (ok, conflict)
}

#[test]
fn t26_all_clients_at_once() {
    let dir = TempDir::new();
    let server = Arc::new(Server::start(config(
        &dir.0,
        "[limits]\nrequests_per_minute = 100000\nagent_writes_per_hour = 1000\n",
    )));
    lock(&server.app.state)
        .set_password("correct horse")
        .unwrap();
    let setup = server.writer();
    for note in NOTES {
        setup.create(note, "起點\n");
    }
    let saved: Saved = Arc::default();
    let rounds = 15;

    let mut workers = Vec::new();
    for tab in ["web-1", "web-22"] {
        let (server, saved) = (server.clone(), saved.clone());
        workers.push(std::thread::spawn(move || {
            let web = Web::login(&server);
            edit_loop(tab, rounds, &saved, |m, p, b| web.call(m, p, b))
        }));
    }
    for (label, kind) in [("desktop", Kind::Device), ("script", Kind::User)] {
        let client = server.client(&server.token(&format!("{label}x"), kind, Scope::Write));
        let saved = saved.clone();
        workers.push(std::thread::spawn(move || {
            edit_loop(label, rounds, &saved, |m, p, b| {
                if b.is_null() {
                    client.get(p)
                } else {
                    client.call(m, p, b)
                }
            })
        }));
    }
    // agent 不斷提出修改
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Inbox));
    let proposals = {
        let saved = saved.clone();
        std::thread::spawn(move || {
            let mut made = 0;
            for round in 0..rounds {
                let note = NOTES[round % NOTES.len()];
                let read = agent.get(&format!("/api/v1/notes/{note}"));
                if read.status != 200 {
                    continue;
                }
                let hash = read.json()["hash"].as_str().unwrap().to_owned();
                let content = format!("agent 提案 {round}\n");
                let reply = agent.post(
                    "/api/v1/proposals",
                    json!({"kind": "edit", "path": note, "base_hash": hash, "content": content, "reason": "r"}),
                );
                if reply.status == 201 {
                    saved.lock().unwrap().insert(format!("proposal:{content}"));
                    made += 1;
                }
            }
            made
        })
    };
    // 同時改名、刪除、重建，以及外部改檔
    let chaos = {
        let (server, saved) = (server.clone(), saved.clone());
        std::thread::spawn(move || {
            let client = server.client(&server.token("chaos", Kind::User, Scope::Write));
            for round in 0..rounds {
                let note = NOTES[round % NOTES.len()];
                match round % 3 {
                    0 => {
                        let away = format!("搬走{round}.md");
                        if client
                            .post("/api/v1/move", json!({"from": note, "to": away}))
                            .status
                            == 200
                        {
                            client
                                .post("/api/v1/notes", json!({"path": note, "content": "重建\n"}));
                        }
                    }
                    1 => {
                        if client.delete(&format!("/api/v1/notes/{note}")).status == 200 {
                            client.post(
                                "/api/v1/notes",
                                json!({"path": note, "content": "刪後重建\n"}),
                            );
                        }
                    }
                    _ => {
                        let content = format!("外部工具 {round}\n");
                        std::fs::write(server.vault().join(note), &content).unwrap();
                        // 等服務端讀到它（透過任何一次寫入或監看）
                        let reply = client
                            .post("/api/v1/append", json!({"path": note, "text": "跟著追加"}));
                        if reply.status == 200 {
                            saved.lock().unwrap().insert(format!("appended:{round}"));
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        })
    };

    let (mut ok, mut conflict) = (0, 0);
    for worker in workers {
        let (a, b) = worker.join().unwrap();
        ok += a;
        conflict += b;
    }
    let made = proposals.join().unwrap();
    chaos.join().unwrap();
    server
        .app
        .store
        .reconcile(&mokura_server::writer::Source::External)
        .unwrap();

    // 歷程中每個版本的所有內容
    let objects = server.git(&["rev-list", "--objects", "HEAD"]);
    let mut history = HashSet::new();
    for line in objects.lines() {
        let id = line.split_whitespace().next().unwrap();
        if server.git(&["cat-file", "-t", id]).trim() == "blob" {
            history.insert(server.git(&["cat-file", "blob", id]));
        }
    }
    let ids: HashSet<&str> = objects
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    for entry in saved.lock().unwrap().iter() {
        let found = if let Some(content) = entry.strip_prefix("copy:") {
            history
                .iter()
                .any(|b| b.starts_with("---\nconflict_of:") && b.ends_with(content))
        } else if let Some(content) = entry.strip_prefix("proposal:") {
            history
                .iter()
                .any(|b| b.contains("proposal_for") && b.ends_with(content))
        } else if let Some(round) = entry.strip_prefix("appended:") {
            history.contains(&format!("外部工具 {round}\n"))
        } else {
            ids.contains(blob_id(entry.as_bytes()).as_str())
        };
        assert!(found, "遺失 {entry:?}");
    }
    let log = server.git(&["log", "--format=%(trailers:key=Mokura-Source,valueonly)"]);
    let sources: HashSet<&str> = log.lines().filter(|l| !l.is_empty()).collect();
    for expected in [
        "web",
        "desktop",
        "api:scriptx",
        "mcp:bot",
        "api:chaos",
        "external",
    ] {
        assert!(sources.contains(expected), "{expected} 不在 {sources:?}");
    }
    println!(
        "成功 {ok}、衝突 {conflict}、提案 {made}、需保住 {}",
        saved.lock().unwrap().len()
    );
}
