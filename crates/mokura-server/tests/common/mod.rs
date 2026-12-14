//! 整合測試用的服務：真的 HTTP、真的 Git、臨時資料夾。

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mokura_server::app::{App, lock};
use mokura_server::config::Config;
use mokura_server::db::testing;
use mokura_server::state::{Kind, NewToken, Scope};
use serde_json::{Value, json};

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mokura-it-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = remove(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

/// Git 的物件檔是唯讀的，Windows 上要先解除才能刪
fn remove(path: &Path) -> std::io::Result<()> {
    if path.is_dir() && !path.is_symlink() {
        for entry in std::fs::read_dir(path)? {
            remove(&entry?.path())?;
        }
        std::fs::remove_dir(path)
    } else {
        #[allow(clippy::permissions_set_readonly_false)]
        if let Ok(meta) = std::fs::metadata(path) {
            let mut permissions = meta.permissions();
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(path, permissions);
        }
        std::fs::remove_file(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        testing::release_under(&self.0);
        let _ = remove(&self.0);
    }
}

pub fn config(dir: &Path, extra: &str) -> Config {
    let data = dir.join("data").to_string_lossy().replace('\\', "/");
    let mut config = Config::parse(&format!("data_dir = \"{data}\"\n{extra}")).unwrap();
    config.database = Some(testing::for_directory(dir).into());
    config
}

pub struct Server {
    pub app: Arc<App>,
    pub url: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub fn start(config: Config) -> Self {
        let app = App::open(config).unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let serving = app.clone();
        let thread = std::thread::spawn(move || {
            runtime
                .block_on(mokura_server::serve(serving, listener, async {
                    let _ = stopped.await;
                }))
                .unwrap();
        });
        Self {
            app,
            url,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    pub fn token(&self, label: &str, kind: Kind, scope: Scope) -> String {
        self.token_for(label, kind, scope, &[])
    }

    pub fn token_for(&self, label: &str, kind: Kind, scope: Scope, collections: &[&str]) -> String {
        lock(&self.app.state)
            .issue(&NewToken {
                label: label.into(),
                kind,
                scope,
                days: None,
                collections: collections.iter().map(|c| (*c).to_owned()).collect(),
            })
            .unwrap()
            .0
    }

    /// 另一組寫入用 token（同時有多個寫入者時）
    pub fn writer_named(&self, label: &str) -> Client {
        self.client(&self.token(label, Kind::User, Scope::Write))
    }

    pub fn writer(&self) -> Client {
        self.client(&self.token("script", Kind::User, Scope::Write))
    }

    pub fn client(&self, token: &str) -> Client {
        Client {
            url: self.url.clone(),
            token: token.to_owned(),
        }
    }

    pub fn vault(&self) -> PathBuf {
        self.app.store.vault().to_path_buf()
    }

    /// 在服務端 Git 目錄上執行唯讀指令
    pub fn git(&self, args: &[&str]) -> String {
        git(&self.app.config.git_dir(), args)
    }

    pub fn commits(&self) -> usize {
        if self.app.store.git().head().is_none() {
            return 0;
        }
        self.git(&["rev-list", "--count", "HEAD"])
            .trim()
            .parse()
            .unwrap()
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn git(git_dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[derive(Clone)]
pub struct Client {
    pub url: String,
    pub token: String,
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("不是 JSON：{}", String::from_utf8_lossy(&self.body)))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    #[track_caller]
    pub fn expect(self, status: u16) -> Value {
        assert_eq!(
            self.status,
            status,
            "{}",
            String::from_utf8_lossy(&self.body)
        );
        if self.body.is_empty() {
            Value::Null
        } else {
            self.json()
        }
    }
}

impl Client {
    pub fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Vec<u8>) -> Reply {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .build()
            .into();
        let mut request = ureq::http::Request::builder().method(method).uri(format!(
            "{}{}",
            self.url,
            encode(path)
        ));
        if !self.token.is_empty() {
            request = request.header("authorization", format!("Bearer {}", self.token));
        }
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let mut response = agent.run(request.body(body).unwrap()).unwrap();
        Reply {
            status: response.status().as_u16(),
            headers: response
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_owned()))
                .collect(),
            body: response.body_mut().read_to_vec().unwrap(),
        }
    }

    pub fn get(&self, path: &str) -> Reply {
        self.send("GET", path, &[], Vec::new())
    }

    pub fn delete(&self, path: &str) -> Reply {
        self.send("DELETE", path, &[], Vec::new())
    }

    pub fn call(&self, method: &str, path: &str, body: Value) -> Reply {
        self.send(
            method,
            path,
            &[("content-type", "application/json")],
            serde_json::to_vec(&body).unwrap(),
        )
    }

    pub fn post(&self, path: &str, body: Value) -> Reply {
        self.call("POST", path, body)
    }

    pub fn put(&self, path: &str, body: Value) -> Reply {
        self.call("PUT", path, body)
    }

    #[track_caller]
    pub fn create(&self, path: &str, content: &str) -> String {
        self.post("/api/v1/notes", json!({"path": path, "content": content}))
            .expect(201)["hash"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// 2026-07-28 版 MCP 請求
    pub fn mcp(&self, method: &str, mut params: Value) -> Reply {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let name = params["name"].as_str().map(str::to_owned);
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut headers = vec![
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
            ("mcp-protocol-version", "2026-07-28"),
            ("mcp-method", method),
        ];
        if let Some(name) = &name {
            headers.push(("mcp-name", name));
        }
        self.send("POST", "/mcp", &headers, serde_json::to_vec(&body).unwrap())
    }

    /// 呼叫工具，回傳（是否錯誤、各段文字）
    #[track_caller]
    pub fn tool(&self, name: &str, arguments: Value) -> (bool, Vec<String>) {
        let reply = self
            .mcp("tools/call", json!({"name": name, "arguments": arguments}))
            .expect(200);
        let result = &reply["result"];
        let texts = result["content"]
            .as_array()
            .unwrap_or_else(|| panic!("{reply}"))
            .iter()
            .map(|block| block["text"].as_str().unwrap().to_owned())
            .collect();
        (result["isError"].as_bool().unwrap(), texts)
    }
}

/// 只編碼路徑部分中不能直接放進網址的位元組
fn encode(path: &str) -> String {
    path.bytes()
        .map(|byte| match byte {
            b'a'..=b'z'
            | b'A'..=b'Z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'/'
            | b'?'
            | b'='
            | b'&'
            | b'%' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
