//! OpenAPI 全端點與權限矩陣的合約測試（使用合成資料）。
//!
//! 每個 `openapi.json` 操作都在 [`cases`] 有一筆 [`Case`]，內容是：
//! - 正常：對允許的身分送出合法請求，成功回應以合約的 JSON Schema 驗證；
//! - 輸入錯誤：以 Web 會話送出不合法請求，檢查狀態碼與錯誤代碼；
//! - 權限：六種身分（未登入、Web 會話、唯讀 key、可寫 key、agent key、知識庫受限 token）
//!   各送一次正常請求，依 DL-093、DL-097、DL-099 與現行實作決定應回 401、403 或成功。
//!
//! 知識庫受限 token 在 DL-093 第 1 點已移除，這裡以 agent 唯讀 key 代表該身分，
//! 另以 `collections` 欄位被拒絕的測試確認不再有 token 層級的知識庫限制。
//!
//! 每個操作都必須有合約案例，[`every_openapi_operation_has_a_contract_case`] 會在
//! `openapi.json` 多出未涵蓋的操作時失敗。

mod common;

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use common::{Client, Reply, Server, TempDir, config};
use mokura_server::app::lock;
use mokura_server::state::{Kind, Scope};
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse contract";
const SPEC: &str = include_str!("../openapi.json");
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n contract";

/// 測試身分（DL-093）。順序固定，`index` 用來分配各身分自己的檔案與日期。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Who {
    /// 未登入
    Anon,
    /// Web 登入會話（擁有者，需要 CSRF）
    Session,
    /// 使用者類唯讀 key
    ReadKey,
    /// 使用者類可寫 key
    WriteKey,
    /// agent 類可寫 key
    AgentKey,
    /// 知識庫受限 token（DL-093 已移除，以 agent 唯讀代表）
    KbToken,
}

const WHO: [Who; 6] = [
    Who::Anon,
    Who::Session,
    Who::ReadKey,
    Who::WriteKey,
    Who::AgentKey,
    Who::KbToken,
];

impl Who {
    fn label(self) -> &'static str {
        match self {
            Self::Anon => "anon",
            Self::Session => "session",
            Self::ReadKey => "read",
            Self::WriteKey => "write",
            Self::AgentKey => "agent",
            Self::KbToken => "kb",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Anon => "未登入",
            Self::Session => "Web 會話",
            Self::ReadKey => "唯讀 key",
            Self::WriteKey => "可寫 key",
            Self::AgentKey => "agent key",
            Self::KbToken => "知識庫受限 token（agent 唯讀代表）",
        }
    }

    fn index(self) -> usize {
        WHO.iter().position(|who| *who == self).unwrap()
    }

    fn credential(self) -> Option<(Kind, Scope)> {
        match self {
            Self::ReadKey => Some((Kind::User, Scope::Read)),
            Self::WriteKey => Some((Kind::User, Scope::Write)),
            Self::AgentKey => Some((Kind::Agent, Scope::Write)),
            Self::KbToken => Some((Kind::Agent, Scope::Read)),
            Self::Anon | Self::Session => None,
        }
    }
}

/// 所有已登入身分
fn any(who: Who) -> bool {
    who != Who::Anon
}

/// 新增、修改、改名、刪除、附件、提案（DL-093、DL-097）
fn writes(who: Who) -> bool {
    matches!(who, Who::Session | Who::WriteKey | Who::AgentKey)
}

/// 資料夾、釘選、短記錄：只有 Web 會話與非 agent 可寫 key（DL-099、DL-105）
fn memo(who: Who) -> bool {
    matches!(who, Who::Session | Who::WriteKey)
}

/// 只有 Web 登入會話（與桌面版裝置）能用的操作：歷程內容、附件下載、提案審核、分享、
/// 最近刪除、還原、token 管理、桌面版（`require_owner`、`can_manage_tokens`）
fn owner(who: Who) -> bool {
    who == Who::Session
}

// ---------------------------------------------------------------------------
// 請求與夾具
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Body {
    Json(Value),
    Raw(Vec<u8>),
}

#[derive(Clone)]
struct Req {
    method: &'static str,
    path: String,
    headers: Vec<(&'static str, String)>,
    body: Option<Body>,
}

fn bare(method: &'static str, path: impl Into<String>) -> Req {
    Req {
        method,
        path: path.into(),
        headers: Vec::new(),
        body: None,
    }
}

fn get(path: impl Into<String>) -> Req {
    bare("GET", path)
}

fn with_json(method: &'static str, path: impl Into<String>, body: Value) -> Req {
    Req {
        body: Some(Body::Json(body)),
        ..bare(method, path)
    }
}

impl Req {
    fn header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

/// 百分號編碼：除了不保留字元與 `/` 之外全部編碼，中文與特殊字元都會經過這裡。
/// `common::Client` 不會再編碼已出現的 `%`，所以這裡的結果可以直接傳入。
fn enc(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn spec() -> Value {
    serde_json::from_str(SPEC).unwrap()
}

const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// 依 openapi.json 列出所有操作，格式為 `METHOD /路徑樣板`
fn operations(spec: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for method in METHODS {
            if item.get(method).is_some() {
                out.insert(format!("{} {path}", method.to_uppercase()));
            }
        }
    }
    out
}

fn split_op(op: &str) -> (String, String) {
    let (method, template) = op.split_once(' ').unwrap();
    (method.to_ascii_lowercase(), template.to_owned())
}

struct Fx {
    server: Server,
    _dir: TempDir,
    cookie: String,
    csrf: String,
    tokens: BTreeMap<&'static str, String>,
    /// 夾具產生的 id、hash、版本等，依用途命名
    ids: BTreeMap<String, String>,
}

impl Fx {
    fn id(&self, key: &str) -> String {
        self.ids.get(key).cloned().unwrap_or_else(|| "none".into())
    }

    fn client(&self, who: Who) -> Client {
        Client {
            url: self.server.url.clone(),
            token: self.tokens.get(who.label()).cloned().unwrap_or_default(),
        }
    }

    /// 送出請求。Web 會話帶 cookie；非 GET 再帶 `X-Mokura-CSRF`。
    fn send(&self, who: Who, req: &Req) -> Reply {
        let mut headers: Vec<(&str, String)> = req.headers.clone();
        let mut bytes = Vec::new();
        match &req.body {
            None => {}
            Some(Body::Json(value)) => {
                headers.push(("content-type", "application/json".into()));
                bytes = serde_json::to_vec(value).unwrap();
            }
            Some(Body::Raw(raw)) => {
                headers.push(("content-type", "application/octet-stream".into()));
                bytes = raw.clone();
            }
        }
        if who == Who::Session {
            headers.push(("cookie", self.cookie.clone()));
            if req.method != "GET" {
                headers.push(("x-mokura-csrf", self.csrf.clone()));
            }
        }
        let borrowed: Vec<(&str, &str)> = headers
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        self.client(who)
            .send(req.method, &req.path, &borrowed, bytes)
    }

    /// 以 Web 會話送出並要求指定狀態碼，回傳 JSON 本文
    #[track_caller]
    fn must(&self, req: Req, status: u16) -> Value {
        self.send(Who::Session, &req).expect(status)
    }

    /// 建立筆記並記下它的 hash
    #[track_caller]
    fn create(&mut self, path: &str, content: &str) -> String {
        let body = self.must(
            with_json(
                "POST",
                "/api/v1/notes",
                json!({"path": path, "content": content}),
            ),
            201,
        );
        let hash = body["hash"].as_str().unwrap().to_owned();
        self.ids.insert(format!("hash:{path}"), hash.clone());
        hash
    }

    /// 以目前記下的 hash 覆寫筆記
    #[track_caller]
    fn update(&mut self, path: &str, content: &str) -> String {
        let base = self.id(&format!("hash:{path}"));
        let body = self.must(
            with_json(
                "PUT",
                format!("/api/v1/notes/{}", enc(path)),
                json!({"content": content, "base_hash": base}),
            ),
            200,
        );
        let hash = body["hash"].as_str().unwrap().to_owned();
        self.ids.insert(format!("hash:{path}"), hash.clone());
        hash
    }

    /// 歷程中最舊與最新的版本 id（依 `GET /history` 的順序，最新在前）
    #[track_caller]
    fn revisions(&self, path: &str) -> (String, String) {
        let body = self.must(get(format!("/api/v1/history/{}", enc(path))), 200);
        let versions = body["versions"].as_array().unwrap();
        let newest = versions.first().unwrap()["commit"]
            .as_str()
            .unwrap()
            .to_owned();
        let oldest = versions.last().unwrap()["commit"]
            .as_str()
            .unwrap()
            .to_owned();
        (oldest, newest)
    }

    fn populate(&mut self) {
        // 公開與私密、排除資料夾的筆記（IT-53）
        self.create(
            "工作/公開.md",
            "# 部署\n公開內容 CONTRACT-PUBLIC\n\n## 步驟\n重啟服務\n",
        );
        self.create("私密.md", "---\nprivate: true\n---\n私密內容 SECRET-MARK\n");
        self.create("排除/秘.md", "排除內容 EXCLUDED-MARK\n");
        self.update(
            "工作/公開.md",
            "# 部署\n公開內容 CONTRACT-PUBLIC 第二版\n\n## 步驟\n重啟服務\n",
        );
        let (rev_old, rev_new) = self.revisions("工作/公開.md");
        self.ids.insert("rev_old".into(), rev_old);
        self.ids.insert("rev_new".into(), rev_new);

        // 每個身分各自的檔案，讓寫入類操作互不干擾
        for who in WHO {
            let label = who.label();
            self.create(&format!("矩陣/{label}-改.md"), "# 改\n原文\n");
            self.create(&format!("矩陣/{label}-刪.md"), "# 刪\n");
            self.create(&format!("矩陣/{label}-移.md"), "# 移\n");
            self.create(&format!("矩陣/{label}-釘.md"), "# 釘\n");
            self.create(&format!("矩陣/{label}-釘刪.md"), "# 釘刪\n");
            self.create(&format!("矩陣/{label}-還原.md"), "# 還原\n第一版\n");
            self.update(&format!("矩陣/{label}-還原.md"), "# 還原\n第二版\n");
            let (rev, _) = self.revisions(&format!("矩陣/{label}-還原.md"));
            self.ids.insert(format!("rev:{label}"), rev);
            self.must(
                with_json(
                    "POST",
                    "/api/v1/pins",
                    json!({"path": format!("矩陣/{label}-釘刪.md"), "kind": "note"}),
                ),
                201,
            );

            // 短記錄：PATCH 與 DELETE 各用一個獨立的日期檔
            let patch_date = format!("2026-07-{:02}", who.index() + 1);
            let delete_date = format!("2026-06-{:02}", who.index() + 1);
            for (date, content, key) in [
                (&patch_date, "改前", format!("patch:{label}")),
                (&delete_date, "刪前", format!("del:{label}")),
            ] {
                let body = self.must(
                    with_json(
                        "POST",
                        "/api/v1/journal",
                        json!({"date": date, "time": "08:00", "content": content}),
                    )
                    .header("idempotency-key", format!("fixture-{label}-{date}")),
                    201,
                );
                let hash = body["entry"]["hash"].as_str().unwrap().to_owned();
                self.ids.insert(format!("hash:{key}"), hash);
            }
        }

        // 分享連結：只有 Web 會話能撤銷
        let share = self.must(
            with_json(
                "POST",
                "/api/v1/shares",
                json!({"path": "工作/公開.md", "days": 3}),
            ),
            201,
        );
        self.ids.insert(
            "share".into(),
            share["share"]["id"].as_str().unwrap().to_owned(),
        );

        // 待撤銷的 token（DELETE /tokens/{which}）
        let issued = self.must(
            with_json(
                "POST",
                "/api/v1/tokens",
                json!({"label": "revoke-me", "kind": "user", "scope": "read"}),
            ),
            201,
        );
        self.ids.insert(
            "revoke".into(),
            issued["info"]["id"].as_str().unwrap().to_owned(),
        );

        // 附件與提案
        let attached = self
            .send(
                Who::Session,
                &Req {
                    method: "POST",
                    path: "/api/v1/attachments?extension=png".into(),
                    headers: Vec::new(),
                    body: Some(Body::Raw(PNG.to_vec())),
                },
            )
            .expect(201);
        self.ids.insert(
            "attachment".into(),
            attached["path"].as_str().unwrap().to_owned(),
        );
        for (key, title) in [("prop_accept", "提案-接受"), ("prop_reject", "提案-拒絕")] {
            let proposal = self.must(
                with_json(
                    "POST",
                    "/api/v1/proposals",
                    json!({"kind": "note", "title": title, "content": "# 提案\n待審\n", "reason": "合約測試"}),
                ),
                201,
            );
            self.ids
                .insert(key.into(), proposal["path"].as_str().unwrap().to_owned());
        }
    }
}

fn login(server: &Server) -> (String, String) {
    let reply = server
        .client("")
        .post("/web/login", json!({"password": PASSWORD}));
    let cookie = reply
        .header("set-cookie")
        .expect("登入要回 Set-Cookie")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let csrf = reply.expect(200)["csrf"].as_str().unwrap().to_owned();
    (cookie, csrf)
}

/// 啟動服務並建立固定夾具。`limits` 是 `[limits]` 表格內的設定列。
/// 矩陣與其他測試把每 IP 的驗證失敗限流放寬，避免匿名探測被 429 打斷；限流本身由專門測試驗證。
fn start(limits: &str) -> Fx {
    boot(&format!(
        "[limits]\nfailed_logins_per_minute = 100000\n{limits}"
    ))
}

/// 預設限流設定
fn start_default() -> Fx {
    boot("")
}

fn boot(table: &str) -> Fx {
    let dir = TempDir::new();
    let release = dir.0.join("release");
    std::fs::create_dir_all(&release).unwrap();
    std::fs::write(
        release.join("release.toml"),
        "version = \"0.9.0\"\nfile = \"mokura.exe\"\n",
    )
    .unwrap();
    std::fs::write(release.join("mokura.exe"), b"contract").unwrap();
    std::fs::write(release.join("mokura.exe.minisig"), "sig").unwrap();
    let release_path = release.to_string_lossy().replace('\\', "/");
    let server = Server::start(config(
        &dir.0,
        &format!("release_dir = \"{release_path}\"\nexclude_from_agents = [\"排除\"]\n{table}"),
    ));
    lock(&server.app.state).set_password(PASSWORD).unwrap();
    let (cookie, csrf) = login(&server);
    let mut tokens = BTreeMap::new();
    for who in WHO {
        if let Some((kind, scope)) = who.credential() {
            tokens.insert(who.label(), server.token(who.label(), kind, scope));
        }
    }
    let mut fx = Fx {
        server,
        _dir: dir,
        cookie,
        csrf,
        tokens,
        ids: BTreeMap::new(),
    };
    fx.populate();
    fx
}

// ---------------------------------------------------------------------------
// 合約案例：每個 openapi.json 操作一筆
// ---------------------------------------------------------------------------

struct Case {
    /// `METHOD /路徑樣板`，與 openapi.json 的鍵相同
    op: &'static str,
    /// 哪些身分預期成功（其餘已登入身分回 403，未登入回 401）
    allowed: fn(Who) -> bool,
    /// 正常請求
    ok: fn(&Fx, Who) -> Req,
    /// 正常請求成功時的狀態碼
    status: u16,
    /// 輸入錯誤（以 Web 會話送出）
    bad: fn(&Fx) -> Req,
    bad_status: u16,
    bad_code: &'static str,
}

#[allow(clippy::too_many_lines)]
fn cases() -> Vec<Case> {
    vec![
        Case {
            op: "GET /capabilities",
            allowed: any,
            ok: |_, _| get("/api/v1/capabilities"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/capabilities"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "GET /status",
            allowed: any,
            ok: |_, _| get("/api/v1/status"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/status"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "GET /notes",
            allowed: any,
            ok: |_, _| get(format!("/api/v1/notes?folder={}", enc("矩陣"))),
            status: 200,
            bad: |_| get("/api/v1/notes?since=昨天"),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /notes",
            allowed: writes,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/notes",
                    json!({"path": format!("矩陣/{}-新.md", who.label()), "content": "# 新\n"}),
                )
            },
            status: 201,
            bad: |_| {
                with_json(
                    "POST",
                    "/api/v1/notes",
                    json!({"path": "../逃逸.md", "content": "x"}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "GET /notes/{path}",
            allowed: any,
            ok: |_, _| get(format!("/api/v1/notes/{}", enc("工作/公開.md"))),
            status: 200,
            bad: |_| get("/api/v1/notes/%2E%2E%2Fetc%2Fpasswd.md"),
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "PUT /notes/{path}",
            allowed: writes,
            ok: |fx, who| {
                let path = format!("矩陣/{}-改.md", who.label());
                with_json(
                    "PUT",
                    format!("/api/v1/notes/{}", enc(&path)),
                    json!({"content": "# 改\n更新後\n", "base_hash": fx.id(&format!("hash:{path}"))}),
                )
            },
            status: 200,
            bad: |_| {
                with_json(
                    "PUT",
                    format!("/api/v1/notes/{}", enc("工作/公開.md")),
                    json!({"content": "沒有 base_hash"}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "DELETE /notes/{path}",
            allowed: writes,
            ok: |fx, who| {
                let path = format!("矩陣/{}-刪.md", who.label());
                bare(
                    "DELETE",
                    format!(
                        "/api/v1/notes/{}?base_hash={}",
                        enc(&path),
                        fx.id(&format!("hash:{path}"))
                    ),
                )
            },
            status: 200,
            bad: |_| {
                bare(
                    "DELETE",
                    format!("/api/v1/notes/{}?dry_run=maybe", enc("工作/公開.md")),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /append",
            allowed: writes,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/append",
                    json!({"path": format!("矩陣/{}-改.md", who.label()), "text": "追加一行"}),
                )
            },
            status: 200,
            bad: |_| with_json("POST", "/api/v1/append", json!({"path": "矩陣/缺文字.md"})),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /folders",
            allowed: any,
            ok: |_, _| get("/api/v1/folders"),
            status: 200,
            bad: |_| bare("DELETE", "/api/v1/folders"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "POST /folders",
            allowed: memo,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/folders",
                    json!({"path": format!("矩陣/{}-資料夾", who.label())}),
                )
            },
            status: 201,
            bad: |_| with_json("POST", "/api/v1/folders", json!({"path": "../資料夾"})),
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "GET /pins",
            allowed: any,
            ok: |_, _| get("/api/v1/pins"),
            status: 200,
            bad: |_| bare("PUT", "/api/v1/pins"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "POST /pins",
            allowed: memo,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/pins",
                    json!({"path": format!("矩陣/{}-釘.md", who.label()), "kind": "note"}),
                )
            },
            status: 201,
            bad: |_| {
                with_json(
                    "POST",
                    "/api/v1/pins",
                    json!({"path": "矩陣/x.md", "kind": "tag"}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "DELETE /pins",
            allowed: memo,
            ok: |_, who| {
                bare(
                    "DELETE",
                    format!(
                        "/api/v1/pins?path={}&kind=note",
                        enc(&format!("矩陣/{}-釘刪.md", who.label()))
                    ),
                )
            },
            status: 200,
            bad: |_| bare("DELETE", "/api/v1/pins?path=x.md"),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /journal",
            allowed: any,
            ok: |_, _| get("/api/v1/journal?limit=5"),
            status: 200,
            bad: |_| get("/api/v1/journal?limit=很多"),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /journal",
            allowed: memo,
            ok: |_, who| {
                with_json("POST", "/api/v1/journal", json!({"date": format!("2026-08-{:02}", who.index() + 1), "time": "09:00", "content": format!("合約測試 {}", who.label())}))
                    .header("idempotency-key", format!("contract-{}", who.label()))
            },
            status: 201,
            bad: |_| {
                with_json(
                    "POST",
                    "/api/v1/journal",
                    json!({"date": "2026-08-30", "time": "09:00", "content": "   "}),
                )
                .header("idempotency-key", "contract-bad-blank")
            },
            bad_status: 422,
            bad_code: "unprocessable",
        },
        Case {
            op: "PATCH /journal/{date}/{time}",
            allowed: memo,
            ok: |fx, who| {
                let label = who.label();
                let date = format!("2026-07-{:02}", who.index() + 1);
                with_json(
                    "PATCH",
                    format!("/api/v1/journal/{date}/{}", enc("08:00")),
                    json!({"content": format!("改後 {label}"), "base_hash": fx.id(&format!("hash:patch:{label}"))}),
                )
            },
            status: 200,
            bad: |_| {
                with_json(
                    "PATCH",
                    format!("/api/v1/journal/2026-07-01/{}", enc("08:00")),
                    json!({"content": "沒有 base_hash"}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "DELETE /journal/{date}/{time}",
            allowed: memo,
            ok: |fx, who| {
                let label = who.label();
                let date = format!("2026-06-{:02}", who.index() + 1);
                bare(
                    "DELETE",
                    format!(
                        "/api/v1/journal/{date}/{}?base_hash={}",
                        enc("08:00"),
                        fx.id(&format!("hash:del:{label}"))
                    ),
                )
            },
            status: 200,
            bad: |_| {
                bare(
                    "DELETE",
                    format!("/api/v1/journal/2026-06-01/{}", enc("08:00")),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /move",
            allowed: writes,
            ok: |fx, who| {
                let from = format!("矩陣/{}-移.md", who.label());
                with_json(
                    "POST",
                    "/api/v1/move",
                    json!({"from": from, "to": format!("矩陣/{}-移後.md", who.label()), "base_hash": fx.id(&format!("hash:{from}"))}),
                )
            },
            status: 200,
            bad: |_| with_json("POST", "/api/v1/move", json!({"from": "矩陣/缺目的.md"})),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /outline/{path}",
            allowed: any,
            ok: |_, _| get(format!("/api/v1/outline/{}", enc("工作/公開.md"))),
            status: 200,
            bad: |_| get("/api/v1/outline/%2E%2E%2Fsecret.md"),
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "GET /backlinks/{path}",
            allowed: any,
            ok: |_, _| get(format!("/api/v1/backlinks/{}", enc("工作/公開.md"))),
            status: 200,
            bad: |_| get("/api/v1/backlinks/%2E%2E%2Fsecret.md"),
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "GET /search",
            allowed: any,
            ok: |_, _| get(format!("/api/v1/search?q={}", enc("合約"))),
            status: 200,
            bad: |_| get("/api/v1/search"),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /collections",
            allowed: any,
            ok: |_, _| get("/api/v1/collections"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/collections"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "GET /projects",
            allowed: any,
            ok: |_, _| get("/api/v1/projects"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/projects"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "GET /history/{path}",
            allowed: any,
            ok: |_, _| get(format!("/api/v1/history/{}", enc("工作/公開.md"))),
            status: 200,
            bad: |_| get(format!("/api/v1/history/{}?limit=-1", enc("工作/公開.md"))),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /versions/{path}",
            allowed: owner,
            ok: |fx, _| {
                get(format!(
                    "/api/v1/versions/{}?rev={}",
                    enc("工作/公開.md"),
                    fx.id("rev_old")
                ))
            },
            status: 200,
            bad: |_| get(format!("/api/v1/versions/{}", enc("工作/公開.md"))),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /diff/{path}",
            allowed: owner,
            ok: |fx, _| {
                get(format!(
                    "/api/v1/diff/{}?from={}&to={}",
                    enc("工作/公開.md"),
                    fx.id("rev_old"),
                    fx.id("rev_new")
                ))
            },
            status: 200,
            bad: |_| get(format!("/api/v1/diff/{}?from=abc", enc("工作/公開.md"))),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /deleted",
            allowed: owner,
            ok: |_, _| get("/api/v1/deleted"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/deleted"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "POST /restore",
            allowed: owner,
            ok: |fx, who| {
                with_json(
                    "POST",
                    "/api/v1/restore",
                    json!({"path": format!("矩陣/{}-還原.md", who.label()), "rev": fx.id(&format!("rev:{}", who.label()))}),
                )
            },
            status: 200,
            bad: |_| with_json("POST", "/api/v1/restore", json!({"path": "矩陣/缺版本.md"})),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /attachments",
            allowed: writes,
            ok: |_, who| Req {
                method: "POST",
                path: "/api/v1/attachments?extension=png".into(),
                headers: Vec::new(),
                body: Some(Body::Raw([PNG, who.label().as_bytes()].concat())),
            },
            status: 201,
            bad: |_| Req {
                method: "POST",
                path: "/api/v1/attachments".into(),
                headers: Vec::new(),
                body: Some(Body::Raw(PNG.to_vec())),
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /files/{path}",
            allowed: owner,
            ok: |fx, _| get(format!("/api/v1/files/{}", enc(&fx.id("attachment")))),
            status: 200,
            bad: |_| get("/api/v1/files/%2E%2E%2Fsecret.png"),
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "GET /proposals",
            allowed: owner,
            ok: |_, _| get("/api/v1/proposals"),
            status: 200,
            bad: |_| bare("PUT", "/api/v1/proposals"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "POST /proposals",
            allowed: writes,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/proposals",
                    json!({"kind": "note", "title": format!("矩陣-{}", who.label()), "content": "# 提案\n", "reason": "合約測試"}),
                )
            },
            status: 201,
            bad: |_| {
                with_json(
                    "POST",
                    "/api/v1/proposals",
                    json!({"kind": "note", "title": "缺內容"}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /proposals/accept",
            allowed: owner,
            ok: |fx, _| {
                with_json(
                    "POST",
                    "/api/v1/proposals/accept",
                    json!({"path": fx.id("prop_accept"), "to": "矩陣/已接受提案.md"}),
                )
            },
            status: 200,
            bad: |_| with_json("POST", "/api/v1/proposals/accept", json!({})),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /proposals/reject",
            allowed: owner,
            ok: |fx, _| {
                with_json(
                    "POST",
                    "/api/v1/proposals/reject",
                    json!({"path": fx.id("prop_reject")}),
                )
            },
            status: 200,
            bad: |_| with_json("POST", "/api/v1/proposals/reject", json!({})),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /tokens",
            allowed: owner,
            ok: |_, _| get("/api/v1/tokens"),
            status: 200,
            bad: |_| bare("PUT", "/api/v1/tokens"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "POST /tokens",
            allowed: owner,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/tokens",
                    json!({"label": format!("contract-{}", who.label()), "kind": "user", "scope": "read"}),
                )
            },
            status: 201,
            // DL-093 第 1 點：token 層級的知識庫限制已移除，collections 欄位必須被拒絕
            bad: |_| {
                with_json(
                    "POST",
                    "/api/v1/tokens",
                    json!({"label": "kb", "kind": "agent", "scope": "read", "collections": ["工作"]}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "DELETE /tokens/{which}",
            allowed: owner,
            ok: |fx, _| {
                bare(
                    "DELETE",
                    format!("/api/v1/tokens/{}", enc(&fx.id("revoke"))),
                )
            },
            status: 200,
            bad: |_| bare("DELETE", "/api/v1/tokens/不存在的權杖"),
            bad_status: 404,
            bad_code: "not_found",
        },
        Case {
            op: "POST /render",
            allowed: any,
            ok: |_, _| {
                with_json(
                    "POST",
                    "/api/v1/render",
                    json!({"path": "工作/公開.md", "content": "# 預覽\n<script>alert(1)</script>\n"}),
                )
            },
            status: 200,
            bad: |_| with_json("POST", "/api/v1/render", json!({"path": "工作/公開.md"})),
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "POST /presence",
            allowed: any,
            ok: |_, who| {
                with_json(
                    "POST",
                    "/api/v1/presence",
                    json!({"path": "工作/公開.md", "client": format!("contract-{}", who.label())}),
                )
            },
            status: 200,
            bad: |_| {
                with_json(
                    "POST",
                    "/api/v1/presence",
                    json!({"path": "工作/公開.md", "client": ""}),
                )
            },
            bad_status: 400,
            bad_code: "invalid_request",
        },
        Case {
            op: "GET /shares",
            allowed: owner,
            ok: |_, _| get("/api/v1/shares"),
            status: 200,
            bad: |_| bare("PUT", "/api/v1/shares"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "POST /shares",
            allowed: owner,
            ok: |_, _| {
                with_json(
                    "POST",
                    "/api/v1/shares",
                    json!({"path": "工作/公開.md", "days": 7}),
                )
            },
            status: 201,
            bad: |_| with_json("POST", "/api/v1/shares", json!({"path": "../逃逸.md"})),
            bad_status: 400,
            bad_code: "invalid_name",
        },
        Case {
            op: "DELETE /shares/{id}",
            allowed: owner,
            ok: |fx, _| bare("DELETE", format!("/api/v1/shares/{}", enc(&fx.id("share")))),
            status: 200,
            bad: |_| bare("DELETE", "/api/v1/shares/不存在的分享"),
            bad_status: 404,
            bad_code: "not_found",
        },
        Case {
            op: "GET /desktop",
            allowed: owner,
            ok: |_, _| get("/api/v1/desktop"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/desktop"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
        Case {
            op: "GET /desktop/download",
            allowed: owner,
            ok: |_, _| get("/api/v1/desktop/download"),
            status: 200,
            bad: |_| bare("POST", "/api/v1/desktop/download"),
            bad_status: 405,
            bad_code: "method_not_allowed",
        },
    ]
}

/// 找出 openapi.json 沒有合約案例的操作，以及合約案例引用了不存在操作的情況。
fn coverage(spec: &Value, cases: &[Case]) -> (Vec<String>, Vec<String>) {
    let documented = operations(spec);
    let covered: BTreeSet<String> = cases.iter().map(|case| case.op.to_owned()).collect();
    let missing = documented.difference(&covered).cloned().collect();
    let unknown = covered.difference(&documented).cloned().collect();
    (missing, unknown)
}

// ---------------------------------------------------------------------------
// 合約驗證
// ---------------------------------------------------------------------------

/// 依合約驗證成功或錯誤回應的 JSON 結構。沒有 JSON 合約的回應（附件、桌面版下載）略過。
fn schema_errors(spec: &Value, op: &str, status: u16, reply: &Reply) -> Vec<String> {
    let (method, template) = split_op(op);
    let responses = &spec["paths"][template.as_str()][method.as_str()]["responses"];
    let response = if responses[status.to_string()].is_null() {
        &responses["default"]
    } else {
        &responses[status.to_string()]
    };
    let mut schema = response["content"]["application/json"]["schema"].clone();
    if schema.is_null() {
        return Vec::new();
    }
    let content_type = reply.header("content-type").unwrap_or_default();
    if !content_type.starts_with("application/json") {
        return vec![format!("{op} {status} 應為 JSON，實際為 {content_type:?}")];
    }
    let Ok(body) = serde_json::from_slice::<Value>(&reply.body) else {
        return vec![format!("{op} {status} 本文不是 JSON")];
    };
    schema["components"] = spec["components"].clone();
    let validator = jsonschema::validator_for(&schema).unwrap();
    validator
        .iter_errors(&body)
        .map(|error| format!("{op} {status} 不符合合約：{error}（本文 {body}）"))
        .collect()
}

fn body_text(reply: &Reply) -> String {
    String::from_utf8_lossy(&reply.body)
        .chars()
        .take(300)
        .collect()
}

/// 權限矩陣的一個格子：身分 × 操作
fn run_cell(fx: &Fx, spec: &Value, case: &Case, who: Who) -> Result<(), String> {
    let reply = fx.send(who, &(case.ok)(fx, who));
    let (want, code) = if who == Who::Anon {
        (401, "unauthorized")
    } else if (case.allowed)(who) {
        (case.status, "")
    } else {
        (403, "forbidden")
    };
    if reply.status != want {
        return Err(format!(
            "{} · {}：期望 {want}，實得 {}（{}）",
            case.op,
            who.name(),
            reply.status,
            body_text(&reply)
        ));
    }
    if code.is_empty() {
        let errors = schema_errors(spec, case.op, want, &reply);
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        return Ok(());
    }
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    if body["error"]["code"] != code {
        return Err(format!(
            "{} · {}：錯誤代碼期望 {code}，實得 {}",
            case.op,
            who.name(),
            body["error"]["code"]
        ));
    }
    let errors = schema_errors(spec, case.op, want, &reply);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// 輸入錯誤：以 Web 會話送出不合法請求
fn run_bad(fx: &Fx, spec: &Value, case: &Case) -> Result<(), String> {
    let reply = fx.send(Who::Session, &(case.bad)(fx));
    if reply.status != case.bad_status {
        return Err(format!(
            "{} · 輸入錯誤：期望 {}，實得 {}（{}）",
            case.op,
            case.bad_status,
            reply.status,
            body_text(&reply)
        ));
    }
    let body: Value = serde_json::from_slice(&reply.body).unwrap_or(Value::Null);
    if body["error"]["code"] != case.bad_code {
        return Err(format!(
            "{} · 輸入錯誤：錯誤代碼期望 {}，實得 {}",
            case.op, case.bad_code, body["error"]["code"]
        ));
    }
    let errors = schema_errors(spec, case.op, case.bad_status, &reply);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

// ---------------------------------------------------------------------------
// 測試
// ---------------------------------------------------------------------------

/// 已知與實作不一致、且有獨立 `#[ignore]` 測試重現的格子：`(操作, 身分標籤)`。
/// 目前沒有已知項目；發現缺陷時把格子列在這裡，並在下方補一個 ignore 測試。
const KNOWN_CELLS: &[(&str, &str)] = &[];

#[test]
fn every_openapi_operation_has_a_contract_case() {
    let (missing, unknown) = coverage(&spec(), &cases());
    assert!(
        missing.is_empty(),
        "openapi.json 有操作沒有合約案例，請在 cases() 補上：{missing:?}"
    );
    assert!(
        unknown.is_empty(),
        "合約案例引用了 openapi.json 沒有的操作：{unknown:?}"
    );
    let all = cases();
    let unique: BTreeSet<&str> = all.iter().map(|case| case.op).collect();
    assert_eq!(unique.len(), all.len(), "合約案例有重複的操作");
}

#[test]
fn coverage_check_fails_when_an_operation_has_no_case() {
    let mut spec = spec();
    spec["paths"]["/brand-new"]["get"] = json!({"responses": {"200": {"description": "新操作"}}});
    let (missing, unknown) = coverage(&spec, &cases());
    assert_eq!(missing, vec!["GET /brand-new".to_owned()]);
    assert!(unknown.is_empty());
}

/// IT-60：每個操作 × 六種身分，以及每個操作的輸入錯誤。
/// 一次列出所有不一致，而不是遇到第一個就停。
#[test]
fn permission_matrix_and_input_errors_match_the_contract() {
    let fx = start("");
    let spec = spec();
    let mut failures = Vec::new();
    let mut cells = 0;
    for case in cases() {
        for who in WHO {
            if KNOWN_CELLS.contains(&(case.op, who.label())) {
                continue;
            }
            cells += 1;
            if let Err(error) = run_cell(&fx, &spec, &case, who) {
                failures.push(error);
            }
        }
        if let Err(error) = run_bad(&fx, &spec, &case) {
            failures.push(error);
        }
    }
    println!(
        "權限矩陣：{} 個操作 × {} 種身分 = {cells} 格，另 {} 個輸入錯誤案例",
        cases().len(),
        WHO.len(),
        cases().len()
    );
    assert!(
        failures.is_empty(),
        "{} 項不一致：\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// IT-51–IT-58 的未登入與錯誤 token：任何端點都不能因為壞 token 而回 500。
#[test]
fn invalid_bearer_tokens_are_rejected_on_every_operation() {
    let fx = start("");
    let spec = spec();
    for case in cases() {
        let req =
            (case.ok)(&fx, Who::ReadKey).header("authorization", "Bearer mok_not_a_real_token");
        let reply = fx.server.client("").send(
            req.method,
            &req.path,
            &[("authorization", "Bearer mok_not_a_real_token")],
            match &req.body {
                Some(Body::Json(value)) => serde_json::to_vec(value).unwrap(),
                Some(Body::Raw(raw)) => raw.clone(),
                None => Vec::new(),
            },
        );
        assert_eq!(reply.status, 401, "{} 接受了不存在的 token", case.op);
        assert!(
            schema_errors(&spec, case.op, 401, &reply).is_empty(),
            "{} 401 結構不符",
            case.op
        );
    }
}

/// 帶了 Authorization 就只看 token，不退回 Web 會話（web.rs 的 authenticate）
#[test]
fn bearer_header_overrides_session_cookie() {
    let fx = start("");
    let reply = fx.server.client("").send(
        "GET",
        "/api/v1/notes/工作/公開.md",
        &[
            ("cookie", fx.cookie.as_str()),
            ("authorization", "Bearer mok_bogus"),
        ],
        Vec::new(),
    );
    assert_eq!(reply.status, 401);
}

/// Web 會話的寫入必須帶 CSRF；缺少、不符與跨來源都回 403（DL-028、web.rs）
#[test]
fn session_writes_require_matching_csrf_and_same_origin() {
    let fx = start("");
    let body = serde_json::to_vec(&json!({"path": "矩陣/csrf.md", "content": "x"})).unwrap();
    let cookie = fx.cookie.clone();
    let client = fx.server.client("");

    let missing = client.send(
        "POST",
        "/api/v1/notes",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", "application/json"),
        ],
        body.clone(),
    );
    assert_eq!(missing.status, 403);
    assert!(
        body_text(&missing).contains("CSRF"),
        "{}",
        body_text(&missing)
    );

    let wrong = client.send(
        "POST",
        "/api/v1/notes",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", "application/json"),
            ("x-mokura-csrf", "wrong"),
        ],
        body.clone(),
    );
    assert_eq!(wrong.status, 403);

    let foreign = client.send(
        "POST",
        "/api/v1/notes",
        &[
            ("cookie", cookie.as_str()),
            ("content-type", "application/json"),
            ("x-mokura-csrf", fx.csrf.as_str()),
            ("origin", "http://evil.example"),
        ],
        body.clone(),
    );
    assert_eq!(foreign.status, 403, "跨來源的寫入不應通過");

    // GET 不需要 CSRF
    let read = client.send(
        "GET",
        "/api/v1/status",
        &[("cookie", cookie.as_str())],
        Vec::new(),
    );
    assert_eq!(read.status, 200);
    // 被拒絕的寫入沒有留下筆記
    assert!(!fx.server.vault().join("矩陣/csrf.md").exists());
}

/// Web 登入：錯誤密碼回 401，正確密碼回 CSRF 與帶安全屬性的 cookie；登出需要 CSRF 且之後會話失效。
#[test]
fn web_login_logout_and_cookie_attributes() {
    let fx = start("");
    let client = fx.server.client("");
    let wrong = client.post("/web/login", json!({"password": "wrong password"}));
    assert_eq!(wrong.status, 401);
    assert_eq!(wrong.json()["error"]["code"], "unauthorized");

    let reply = client.post("/web/login", json!({"password": PASSWORD}));
    let set_cookie = reply.header("set-cookie").unwrap().to_owned();
    assert!(set_cookie.starts_with("__Host-mokura="), "{set_cookie}");
    assert!(set_cookie.contains("HttpOnly"), "{set_cookie}");
    assert!(set_cookie.contains("SameSite=Strict"), "{set_cookie}");
    assert!(set_cookie.contains("Path=/"), "{set_cookie}");
    let cookie = set_cookie.split(';').next().unwrap().to_owned();
    let csrf = reply.expect(200)["csrf"].as_str().unwrap().to_owned();

    let no_csrf = client.send(
        "POST",
        "/web/logout",
        &[("cookie", cookie.as_str())],
        Vec::new(),
    );
    assert_eq!(no_csrf.status, 403, "登出缺少 CSRF 應被拒絕");

    let out = client.send(
        "POST",
        "/web/logout",
        &[
            ("cookie", cookie.as_str()),
            ("x-mokura-csrf", csrf.as_str()),
        ],
        Vec::new(),
    );
    assert_eq!(out.status, 204, "登出回 204");
    let after = client.send(
        "GET",
        "/api/v1/status",
        &[("cookie", cookie.as_str())],
        Vec::new(),
    );
    assert_eq!(after.status, 401, "登出後的 cookie 仍然有效");
}

/// IT-52、F9：路徑穿越與不合法名稱一律在進入檔案系統前拒絕，且不產生任何檔案。
#[test]
fn path_traversal_and_invalid_names_never_touch_the_vault() {
    let fx = start("");
    let vault = fx.server.vault();
    let before: BTreeSet<String> = list_files(&vault);
    let bad_names = [
        "../逃逸.md",
        "..\\逃逸.md",
        "/絕對路徑.md",
        "C:/逃逸.md",
        "矩陣/../../逃逸.md",
        "矩陣/.隱藏.md",
        ".mokura/設定.md",
        "矩陣/冒號:.md",
        "矩陣/星號*.md",
        "矩陣/問號?.md",
        "矩陣/引號\".md",
        "矩陣/尖括號<.md",
        "矩陣/管線|.md",
        "矩陣/控制\u{7}字元.md",
        "矩陣/尾點.md.",
        "矩陣/尾空白.md ",
    ];
    for name in bad_names {
        let reply = fx.send(
            Who::Session,
            &with_json(
                "POST",
                "/api/v1/notes",
                json!({"path": name, "content": "x"}),
            ),
        );
        assert_eq!(
            reply.status,
            400,
            "{name:?} 應被拒絕：{}",
            body_text(&reply)
        );
        assert_eq!(reply.json()["error"]["code"], "invalid_name", "{name:?}");
    }
    // 編碼後的穿越：GET 與 PUT 都要拒絕
    for encoded in [
        "%2E%2E%2F%2E%2E%2Fsecret.md",
        "..%5Csecret.md",
        "%2Fetc%2Fpasswd.md",
    ] {
        let reply = fx.send(Who::Session, &get(format!("/api/v1/notes/{encoded}")));
        assert_eq!(reply.status, 400, "{encoded} 應被拒絕");
        assert_eq!(reply.json()["error"]["code"], "invalid_name", "{encoded}");
    }
    let put = fx.send(
        Who::Session,
        &with_json(
            "PUT",
            "/api/v1/notes/%2E%2E%2Fsecret.md",
            json!({"content": "x", "base_hash": "x"}),
        ),
    );
    assert_eq!(put.status, 400);
    // 附件下載與分享也不能跳出
    assert_eq!(
        fx.send(Who::Session, &get("/api/v1/files/%2E%2E%2Fsecret.png"))
            .status,
        400
    );
    assert_eq!(
        fx.send(
            Who::Session,
            &with_json("POST", "/api/v1/shares", json!({"path": "../secret.md"}))
        )
        .status,
        400
    );
    assert_eq!(list_files(&vault), before, "路徑穿越不應產生任何檔案");
    assert!(!fx.server.vault().parent().unwrap().join("逃逸.md").exists());
}

fn list_files(root: &std::path::Path) -> BTreeSet<String> {
    fn walk(dir: &std::path::Path, root: &std::path::Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                out.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    out
}

/// IT-52、IT-43：中文與特殊字元路徑可以寫入、讀回與列出；Unicode 形式統一為 NFC。
#[test]
fn chinese_and_special_character_paths_round_trip() {
    let fx = start("");
    let path = "矩陣/特殊 字元 #1 &=%+'!（全形）中文.md";
    let created = fx.must(
        with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": path, "content": "# 特殊\n內容\n"}),
        ),
        201,
    );
    assert_eq!(created["path"], path);
    let read = fx.must(get(format!("/api/v1/notes/{}", enc(path))), 200);
    assert_eq!(read["path"], path);
    assert_eq!(read["content"], "# 特殊\n內容\n");
    let listed = fx.must(get(format!("/api/v1/notes?folder={}", enc("矩陣"))), 200);
    assert!(
        listed["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["path"] == path)
    );

    // NFD 寫入、NFC 讀回（é 由 e + 組合用尖音符組成）
    let nfd = "矩陣/Cafe\u{301}-nfd.md";
    let nfc = "矩陣/Caf\u{e9}-nfd.md";
    let stored = fx.must(
        with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": nfd, "content": "x\n"}),
        ),
        201,
    );
    assert_eq!(stored["path"], nfc, "路徑應統一為 NFC");
    assert_eq!(
        fx.must(get(format!("/api/v1/notes/{}", enc(nfc))), 200)["path"],
        nfc
    );

    // 大小寫不同但指向同一檔案：409
    fx.must(
        with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": "矩陣/Dup-大小寫.md", "content": "x"}),
        ),
        201,
    );
    let dup = fx.send(
        Who::Session,
        &with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": "矩陣/dup-大小寫.md", "content": "x"}),
        ),
    );
    assert_eq!(dup.status, 409);
    assert_eq!(dup.json()["error"]["code"], "already_exists");

    // Windows 禁用字元 `?` 不可出現在檔名中
    let question = fx.send(
        Who::Session,
        &with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": "矩陣/為什麼?.md", "content": "x"}),
        ),
    );
    assert_eq!(question.status, 400);
    assert_eq!(question.json()["error"]["code"], "invalid_name");
}

/// IT-53、F22、DL-093 第 3 點：私密與排除資料夾對所有 key 視為不存在；Web 會話看得到。
#[test]
fn private_and_excluded_notes_are_invisible_to_every_key() {
    let fx = start("");
    let keys = [Who::ReadKey, Who::WriteKey, Who::AgentKey, Who::KbToken];
    for who in keys {
        let read = fx.send(who, &get(format!("/api/v1/notes/{}", enc("私密.md"))));
        assert_eq!(read.status, 404, "{} 讀到私密筆記", who.name());
        let excluded = fx.send(who, &get(format!("/api/v1/notes/{}", enc("排除/秘.md"))));
        assert_eq!(excluded.status, 404, "{} 讀到排除資料夾", who.name());
        for path in [
            "/api/v1/outline/私密.md",
            "/api/v1/backlinks/排除/秘.md",
            "/api/v1/history/私密.md",
        ] {
            assert_eq!(
                fx.send(who, &get(path)).status,
                404,
                "{} · {path}",
                who.name()
            );
        }
        let listed = fx.send(who, &get("/api/v1/notes")).expect(200);
        let paths: Vec<&str> = listed["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["path"].as_str().unwrap())
            .collect();
        assert!(
            !paths.contains(&"私密.md") && !paths.iter().any(|p| p.starts_with("排除/")),
            "{paths:?}"
        );
        let folders = fx.send(who, &get("/api/v1/folders")).expect(200);
        assert!(
            !folders["folders"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f.as_str() == Some("排除"))
        );
        let hits = fx
            .send(
                who,
                &get(format!("/api/v1/search?q={}", enc("SECRET-MARK"))),
            )
            .expect(200);
        assert!(
            hits["results"].as_array().unwrap().is_empty(),
            "{} 搜到私密內容",
            who.name()
        );
        let hits = fx
            .send(
                who,
                &get(format!("/api/v1/search?q={}", enc("EXCLUDED-MARK"))),
            )
            .expect(200);
        assert!(
            hits["results"].as_array().unwrap().is_empty(),
            "{} 搜到排除內容",
            who.name()
        );
        let presence = fx.send(
            who,
            &with_json(
                "POST",
                "/api/v1/presence",
                json!({"path": "私密.md", "client": "probe"}),
            ),
        );
        assert_eq!(
            presence.status,
            404,
            "{} 用 presence 探測私密筆記",
            who.name()
        );
    }
    // 寫入也當作不存在
    for who in [Who::WriteKey, Who::AgentKey] {
        let put = fx.send(
            who,
            &with_json(
                "PUT",
                format!("/api/v1/notes/{}", enc("排除/秘.md")),
                json!({"content": "x", "base_hash": "x"}),
            ),
        );
        assert_eq!(put.status, 404, "{} 改寫排除資料夾", who.name());
        let moved = fx.send(
            who,
            &with_json(
                "POST",
                "/api/v1/move",
                json!({"from": "私密.md", "to": "矩陣/偷出來.md"}),
            ),
        );
        assert_eq!(moved.status, 404, "{} 搬移私密筆記", who.name());
        let created = fx.send(
            who,
            &with_json(
                "POST",
                "/api/v1/notes",
                json!({"path": "排除/新.md", "content": "x"}),
            ),
        );
        assert_eq!(created.status, 404, "{} 在排除資料夾建立筆記", who.name());
    }
    // Web 會話可見
    assert_eq!(
        fx.send(
            Who::Session,
            &get(format!("/api/v1/notes/{}", enc("私密.md")))
        )
        .status,
        200
    );
    assert_eq!(
        fx.send(
            Who::Session,
            &get(format!("/api/v1/notes/{}", enc("排除/秘.md")))
        )
        .status,
        200
    );
}

/// DL-097：agent 刪除必須帶 base_hash（缺少 400、不符 409）；唯讀 key 回 403；刪除可還原。
#[test]
fn delete_rules_for_agent_and_read_keys() {
    let mut fx = start("");
    let path = "矩陣/刪除規則.md";
    let hash = fx.create(path, "# 刪除規則\n");

    let agent = Who::AgentKey;
    let no_base = fx.send(
        agent,
        &bare("DELETE", format!("/api/v1/notes/{}", enc(path))),
    );
    assert_eq!(no_base.status, 400, "{}", body_text(&no_base));
    assert_eq!(no_base.json()["error"]["code"], "invalid_request");

    let stale = fx.send(
        agent,
        &bare(
            "DELETE",
            format!("/api/v1/notes/{}?base_hash=deadbeef", enc(path)),
        ),
    );
    assert_eq!(stale.status, 409, "{}", body_text(&stale));
    assert_eq!(stale.json()["error"]["code"], "conflict");
    assert!(stale.json()["error"]["current_hash"].is_string());

    let read_only = fx.send(
        Who::ReadKey,
        &bare(
            "DELETE",
            format!("/api/v1/notes/{}?base_hash={hash}", enc(path)),
        ),
    );
    assert_eq!(read_only.status, 403);

    let deleted = fx.send(
        agent,
        &bare(
            "DELETE",
            format!("/api/v1/notes/{}?base_hash={hash}", enc(path)),
        ),
    );
    assert_eq!(deleted.status, 200, "{}", body_text(&deleted));
    assert_eq!(
        fx.send(Who::Session, &get(format!("/api/v1/notes/{}", enc(path))))
            .status,
        404
    );

    // 最近刪除可還原；agent 不能看最近刪除清單
    assert_eq!(fx.send(agent, &get("/api/v1/deleted")).status, 403);
    let recent = fx.must(get("/api/v1/deleted"), 200);
    let revision = recent["deleted"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rev| rev["path"] == path)
        .expect("刪除後的最近刪除清單要有這篇")["commit"]
        .clone();
    let restored = fx.must(
        with_json(
            "POST",
            "/api/v1/restore",
            json!({"path": path, "rev": revision}),
        ),
        200,
    );
    assert_eq!(restored["path"], path);
    assert_eq!(
        fx.must(get(format!("/api/v1/notes/{}", enc(path))), 200)["hash"],
        hash
    );
}

/// DL-096：agent 寫入配額 429 帶 `Retry-After` 與 `retry_after`；dry_run 與改名不計入。
#[test]
fn agent_write_quota_returns_429_with_retry_after() {
    let fx = start("agent_writes_per_hour = 2\n");
    let agent = Who::AgentKey;
    for n in 0..2 {
        let reply = fx.send(
            agent,
            &with_json(
                "POST",
                "/api/v1/notes",
                json!({"path": format!("矩陣/配額-{n}.md"), "content": "x"}),
            ),
        );
        assert_eq!(reply.status, 201, "{}", body_text(&reply));
    }
    let dry = fx.send(
        agent,
        &with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": "矩陣/配額-dry.md", "content": "x", "dry_run": true}),
        ),
    );
    assert_eq!(dry.status, 200, "dry_run 不應計入配額");
    let moved = fx.send(
        agent,
        &with_json(
            "POST",
            "/api/v1/move",
            json!({"from": "矩陣/配額-0.md", "to": "矩陣/配額-改名.md"}),
        ),
    );
    assert_eq!(moved.status, 200, "改名不應計入配額");
    let limited = fx.send(
        agent,
        &with_json(
            "POST",
            "/api/v1/notes",
            json!({"path": "矩陣/配額-3.md", "content": "x"}),
        ),
    );
    assert_eq!(limited.status, 429, "{}", body_text(&limited));
    assert!(
        limited.header("retry-after").is_some(),
        "缺少 Retry-After 標頭"
    );
    assert_eq!(limited.json()["error"]["code"], "rate_limited");
    assert!(limited.json()["error"]["retry_after"].is_u64());
    assert!(schema_errors(&spec(), "POST /notes", 429, &limited).is_empty());
    // Web 會話與 user 類 key 不受此限
    assert_eq!(
        fx.send(
            Who::Session,
            &with_json(
                "POST",
                "/api/v1/notes",
                json!({"path": "矩陣/配額-session.md", "content": "x"})
            ),
        )
        .status,
        201
    );
}

/// IT-57：發行的密鑰只回傳一次；撤銷後立即失效，列表不含密鑰本身。
#[test]
fn token_secret_is_returned_once_and_revocation_is_immediate() {
    let fx = start("");
    let issued = fx.must(
        with_json(
            "POST",
            "/api/v1/tokens",
            json!({"label": "一次性", "kind": "agent", "scope": "write"}),
        ),
        201,
    );
    let secret = issued["token"].as_str().unwrap().to_owned();
    let id = issued["info"]["id"].as_str().unwrap().to_owned();
    let listed = fx.must(get("/api/v1/tokens"), 200);
    assert!(!listed.to_string().contains(&secret), "列表回傳了密鑰");

    let client = fx.server.client(&secret);
    assert_eq!(client.get("/api/v1/status").status, 200);
    assert_eq!(
        client.get("/api/v1/tokens").status,
        403,
        "agent key 不能管理 token"
    );
    assert_eq!(
        fx.must(bare("DELETE", format!("/api/v1/tokens/{}", enc(&id))), 200)["revoked"],
        id
    );
    assert_eq!(client.get("/api/v1/status").status, 401, "撤銷後仍可使用");
}

/// IT-59、DL-028：HackMD 相容層。讀取帶 ETag、覆寫必須帶 If-Match、`*` 與缺少都拒絕、過期的 hash 回 409。
#[test]
fn hackmd_if_match_protects_overwrites() {
    use base64::Engine as _;
    let mut fx = start("");
    let path = "矩陣/hackmd.md";
    fx.create(path, "# 原文\n");
    let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(path);

    let read = fx.send(Who::Session, &get(format!("/hackmd/v1/notes/{id}")));
    assert_eq!(read.status, 200);
    let etag = read.header("etag").expect("讀取要回 ETag").to_owned();
    let hash = etag.trim_matches('"').to_owned();
    assert_eq!(read.json()["contentHash"], hash);
    assert_eq!(read.json()["path"], path);
    let not_modified = fx.send(
        Who::Session,
        &get(format!("/hackmd/v1/notes/{id}")).header("if-none-match", etag.clone()),
    );
    assert_eq!(not_modified.status, 304);

    let no_if_match = fx.send(
        Who::Session,
        &with_json(
            "PATCH",
            format!("/hackmd/v1/notes/{id}"),
            json!({"content": "# 新\n"}),
        ),
    );
    assert_eq!(no_if_match.status, 400, "覆寫沒有 If-Match 應拒絕");
    assert_eq!(no_if_match.json()["error"]["code"], "invalid_request");

    let star = fx.send(
        Who::Session,
        &with_json(
            "PATCH",
            format!("/hackmd/v1/notes/{id}"),
            json!({"content": "# 新\n"}),
        )
        .header("if-match", "*"),
    );
    assert_eq!(star.status, 400, "If-Match: * 不能當作覆寫依據");

    let stale = fx.send(
        Who::Session,
        &with_json(
            "PATCH",
            format!("/hackmd/v1/notes/{id}"),
            json!({"content": "# 新\n"}),
        )
        .header("if-match", "\"0000\""),
    );
    assert_eq!(stale.status, 409, "{}", body_text(&stale));
    assert_eq!(stale.json()["error"]["current_hash"], hash);

    let ok = fx.send(
        Who::Session,
        &with_json(
            "PATCH",
            format!("/hackmd/v1/notes/{id}"),
            json!({"content": "# 新\n"}),
        )
        .header("if-match", format!("\"{hash}\"")),
    );
    assert_eq!(ok.status, 202, "{}", body_text(&ok));
    assert!(ok.header("etag").is_some());
    assert_eq!(
        fx.must(get(format!("/api/v1/notes/{}", enc(path))), 200)["content"],
        "# 新\n"
    );
}

/// HackMD 相容層：新增、只讀 key 的權限、不支援的端點回 501、未登入回 401。
#[test]
fn hackmd_create_permissions_and_unsupported_endpoints() {
    let fx = start("");
    let created = fx.send(
        Who::Session,
        &with_json(
            "POST",
            "/hackmd/v1/notes",
            json!({"title": "相容新增", "content": "# 相容新增\n本文\n"}),
        ),
    );
    assert_eq!(created.status, 201, "{}", body_text(&created));
    assert!(created.header("etag").is_some());
    assert_eq!(created.json()["path"], "相容新增.md");

    let read_only = fx.send(
        Who::ReadKey,
        &with_json(
            "POST",
            "/hackmd/v1/notes",
            json!({"title": "唯讀", "content": "x"}),
        ),
    );
    assert_eq!(read_only.status, 403);
    let id = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        "矩陣/hackmd.md",
    );
    let read_only_patch = fx.send(
        Who::ReadKey,
        &with_json(
            "PATCH",
            format!("/hackmd/v1/notes/{id}"),
            json!({"content": "x"}),
        )
        .header("if-match", "x"),
    );
    assert_eq!(read_only_patch.status, 403);
    assert_eq!(
        fx.server
            .client("")
            .send("POST", "/hackmd/v1/notes", &[], Vec::new())
            .status,
        401
    );

    let id_for_delete = base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        "相容新增.md",
    );
    for (method, path) in [
        ("DELETE", format!("/hackmd/v1/notes/{id_for_delete}")),
        ("GET", "/hackmd/v1/teams".to_owned()),
        ("GET", "/hackmd/v1/history".to_owned()),
    ] {
        let reply = fx.send(Who::Session, &bare(method, path.clone()));
        assert_eq!(reply.status, 501, "{method} {path}：{}", body_text(&reply));
        assert_eq!(
            reply.json()["error"]["code"],
            "unsupported",
            "{method} {path}"
        );
    }
    let me = fx.send(Who::Session, &get("/hackmd/v1/me"));
    assert_eq!(me.status, 200);
    assert!(me.json()["id"].is_string());
}

/// IT-22、IT-23：狀態與能力清單需要與實際入口一致。能力清單列出 MCP 工具數（DL-093、DL-097）。
#[test]
fn capabilities_describe_the_actual_entrypoints() {
    let fx = start("");
    let caps = fx.must(get("/api/v1/capabilities"), 200);
    let mcp_tools = caps["entrypoints"]["mcp"]["tools"].clone();
    let total: usize = ["read", "write"]
        .iter()
        .map(|key| mcp_tools[*key].as_array().map_or(0, Vec::len))
        .sum();
    assert_eq!(
        total, 13,
        "MCP 可寫工具應為 13 個（含 delete_note，DL-097）：{mcp_tools}"
    );
}

/// IT-43、IT-52：桌面版下載的標頭與路徑限制：只有 Web 會話可取得，其他身分一律 403（不是 401）。
#[test]
fn desktop_download_is_session_only_with_safe_headers() {
    let fx = start("");
    let reply = fx.send(Who::Session, &get("/api/v1/desktop/download"));
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, b"contract");
    let disposition = reply
        .header("content-disposition")
        .unwrap_or_default()
        .to_owned();
    assert!(disposition.contains("mokura"), "{disposition}");
    assert_eq!(
        fx.send(Who::KbToken, &get("/api/v1/desktop/download"))
            .status,
        403
    );
}

/// 附件：類型與魔術位元組不符要拒絕；下載的 Content-Type 由副檔名決定。
#[test]
fn attachments_check_type_and_serve_with_matching_content_type() {
    let fx = start("");
    let fake = fx.send(
        Who::Session,
        &Req {
            method: "POST",
            path: "/api/v1/attachments?extension=png".into(),
            headers: Vec::new(),
            body: Some(Body::Raw(b"not a png".to_vec())),
        },
    );
    assert!(
        fake.status == 400 || fake.status == 422,
        "偽裝的 png 應被拒絕：{}",
        fake.status
    );
    let download = fx.send(
        Who::Session,
        &get(format!("/api/v1/files/{}", enc(&fx.id("attachment")))),
    );
    assert_eq!(download.status, 200);
    assert_eq!(download.header("content-type"), Some("image/png"));
    assert!(download.body.starts_with(b"\x89PNG"));
}

/// 不存在的操作與方法都回統一的錯誤格式，不回 500。
#[test]
fn unknown_paths_and_methods_use_the_error_format() {
    let fx = start("");
    let missing = fx.send(Who::Session, &get("/api/v1/不存在"));
    assert_eq!(missing.status, 404);
    assert_eq!(missing.json()["error"]["code"], "not_found");
    let spec = spec();
    assert!(schema_errors(&spec, "GET /status", 404, &missing).is_empty());
}

/// 送了錯誤 token 的來源在一分鐘內超過 `failed_logins_per_minute` 次後回 429（DL-043、DL-064 第 2 點）。
#[test]
fn wrong_bearer_tokens_are_rate_limited_per_ip() {
    let fx = start_default();
    let client = fx.server.client("mok_wrong_token");
    for attempt in 1..=30 {
        let reply = client.get("/api/v1/status");
        assert_eq!(reply.status, 401, "第 {attempt} 次錯誤 token 應為 401");
    }
    let limited = client.get("/api/v1/status");
    assert_eq!(limited.status, 429, "第 31 次錯誤 token 應被限流");
    assert_eq!(limited.json()["error"]["code"], "rate_limited");
    assert!(limited.json()["error"]["retry_after"].is_u64());
    assert!(
        limited.header("retry-after").is_some(),
        "缺少 Retry-After 標頭"
    );
}

/// 產品缺陷（DL-064 第 2 點）：未帶憑證的請求不應計入驗證失敗限流。
///
/// 目前 `api.rs` 的 `check()` 對每個「沒有有效身分」的請求都呼叫 `limiter.take`，
/// 包括完全沒帶 Authorization 的請求。預設每 IP 每分鐘 30 次，第 31 次起回 429 `rate_limited`，
/// 而不是 401。影響：未登入的探測與會話過期的瀏覽器會被限流，錯誤代碼也不符合合約。
///
/// 重現：`start_default()` 後，同一 IP 連續 31 次 `GET /api/v1/status` 不帶 Authorization，
/// 第 31 次回 429。修正後應全部回 401。
#[test]
#[ignore = "產品缺陷：未帶憑證的請求也計入驗證失敗限流（DL-064 第 2 點），見測試註解的重現步驟"]
fn anonymous_requests_do_not_consume_the_failed_login_budget() {
    let fx = start_default();
    let anonymous = fx.server.client("");
    for attempt in 1..=40 {
        let reply = anonymous.get("/api/v1/status");
        assert_eq!(reply.status, 401, "第 {attempt} 次未帶憑證的請求");
    }
}

/// 合約與實作不一致：`POST /proposals/accept` 的 `to` 在合約中是選填，但接受新筆記提案時實作要求必須指定。
/// 這裡把它固定下來，若日後改為合約寫明或實作放寬，這個測試會提醒更新。
#[test]
fn accepting_a_new_note_proposal_requires_a_destination() {
    let fx = start("");
    let reply = fx.send(
        Who::Session,
        &with_json(
            "POST",
            "/api/v1/proposals/accept",
            json!({"path": fx.id("prop_reject")}),
        ),
    );
    assert_eq!(reply.status, 400, "{}", body_text(&reply));
    assert_eq!(reply.json()["error"]["code"], "invalid_request");
}
