//! REST API（API-01..08、10、11）。合約在 `openapi.json`；這裡只做轉接，規則都在 [`crate::ops`]。

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::rejection::{BytesRejection, JsonRejection, PathRejection, QueryRejection};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, Extension, FromRequest, FromRequestParts, MatchedPath, Request,
    State,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::app::{App, lock};
use crate::authlog::{self, Credential};
use crate::error::{Code, Error};
use crate::ops::{
    ListQuery, MemoDeleteResult, MemoPage, MemoWriteResult, Ops, PinDeleteResult, ProposeEdit,
    ProposeNote,
};
use crate::state::{Entrypoint, NewToken, Principal};
use mokura_core::pins::PinKind;

pub const MIN_CLIENT: &str = "0.1.0";
/// 內嵌的 OpenAPI 合約；`docs.rs` 的文件頁由它產生
pub(crate) const OPENAPI: &str = include_str!("../openapi.json");

pub struct Failure(pub Error);

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self(error)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let error = self.0;
        let status =
            StatusCode::from_u16(error.code.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let retry = error.retry_after;
        let mut response = (status, Json(json!({ "error": error }))).into_response();
        if let Some(seconds) = retry {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}

fn rejected(status: StatusCode, message: String) -> Failure {
    let code = if status == StatusCode::PAYLOAD_TOO_LARGE {
        Code::TooLarge
    } else {
        Code::InvalidRequest
    };
    Failure(Error::new(code, message))
}

/// 解析失敗也回統一錯誤格式的 JSON 本文
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = Failure;

    async fn from_request(request: Request, state: &S) -> Result<Self, Failure> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(error @ JsonRejection::JsonDataError(_)) => {
                Err(rejected(StatusCode::BAD_REQUEST, error.body_text()))
            }
            Err(error) => Err(rejected(error.status(), error.body_text())),
        }
    }
}

pub struct Query<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for Query<T> {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Failure> {
        let result: Result<axum::extract::Query<T>, QueryRejection> =
            axum::extract::Query::from_request_parts(parts, state).await;
        result
            .map(|query| Self(query.0))
            .map_err(|error| rejected(StatusCode::BAD_REQUEST, error.body_text()))
    }
}

/// 路徑參數（已做百分號解碼）
pub struct Path(pub String);

impl<S: Send + Sync> FromRequestParts<S> for Path {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Failure> {
        let result: Result<axum::extract::Path<String>, PathRejection> =
            axum::extract::Path::from_request_parts(parts, state).await;
        result
            .map(|path| Self(path.0))
            .map_err(|error| rejected(StatusCode::BAD_REQUEST, error.body_text()))
    }
}

/// 在阻塞執行緒上跑操作層（檔案、Git、SQLite 都是阻塞的）
pub async fn run<T: Send + 'static>(
    app: Arc<App>,
    who: Principal,
    work: impl FnOnce(Ops<'_>) -> crate::error::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(move || {
        work(Ops {
            app: &app,
            who: &who,
        })
    })
    .await
    .map_err(|error| Failure(Error::internal(error)))?
    .map_err(Failure)
}

macro_rules! respond {
    ($app:expr, $who:expr, $work:expr) => {
        run($app, $who, $work).await.map(Json)
    };
}

type Shared = State<Arc<App>>;
type Who = Extension<Principal>;
type Reply<T> = Result<Json<T>, Failure>;

fn version_at_least(version: &str, minimum: &str) -> bool {
    let parse = |text: &str| -> Vec<u64> {
        text.split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    parse(version) >= parse(minimum)
}

/// 取出 token、限流、版本檢查，並寫一行不含路徑與內容的請求日誌
pub async fn authenticate(
    State(app): Shared,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    authenticate_as(app, address, request, next, Entrypoint::Rest).await
}

async fn authenticate_mcp(
    State(app): Shared,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    authenticate_as(app, address, request, next, Entrypoint::Mcp).await
}

async fn authenticate_as(
    app: Arc<App>,
    address: SocketAddr,
    mut request: Request,
    next: Next,
    entrypoint: Entrypoint,
) -> Response {
    let started = Instant::now();
    let method = request.method().clone();
    // 只記路由樣式，實際網址可能含筆記路徑（DL-022）
    let route = request.extensions().get::<MatchedPath>().map_or_else(
        || match entrypoint {
            Entrypoint::Mcp => "/mcp".to_owned(),
            Entrypoint::Rest => "-".to_owned(),
        },
        |path| path.as_str().to_owned(),
    );
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim().to_owned());
    let client = request
        .headers()
        .get("mokura-client")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit_once('/'))
        .map(|(_, version)| version.to_owned());

    let checked = {
        let app = app.clone();
        let method = method.clone();
        let headers = request.headers().clone();
        let ip = authlog::client_ip(&app.config.trusted_proxies, address.ip(), &headers);
        let request_info = (method, headers);
        let touch_session = route != "/api/v1/presence";
        tokio::task::spawn_blocking(move || {
            check(
                &app,
                token.as_deref(),
                &request_info,
                client,
                ip,
                touch_session,
                entrypoint,
            )
        })
        .await
        .unwrap_or_else(|error| Err(Error::internal(error)))
    };
    let (label, source, response) = match checked {
        Ok(who) => {
            let label = who.label.clone();
            let source = who.source().to_string();
            request.extensions_mut().insert(who);
            (label, source, next.run(request).await)
        }
        Err(error) => (
            "-".to_owned(),
            "-".to_owned(),
            Failure(error).into_response(),
        ),
    };
    tracing::info!(
        %method,
        %route,
        status = response.status().as_u16(),
        token = %label,
        source = %source,
        ms = started.elapsed().as_millis() as u64,
        "request"
    );
    response
}

fn check(
    app: &App,
    token: Option<&str>,
    (method, headers): &(Method, HeaderMap),
    client: Option<String>,
    ip: IpAddr,
    touch_session: bool,
    entrypoint: Entrypoint,
) -> crate::error::Result<Principal> {
    let minute = Duration::from_secs(60);
    let limits = &app.config.limits;
    // 只在驗證失敗時計次：沒設信任代理時大家的來源 IP 相同，壞請求不能擋掉有效的 token
    let failures = format!("bearer:{ip}");
    // 帶了 Authorization 就只看 token，不退回會話
    let who = match token {
        Some(token) => lock(&app.state).authenticate(token)?,
        None if !headers.contains_key(header::AUTHORIZATION) => {
            crate::web::authenticate(app, method, headers, touch_session)?
        }
        None => None,
    };
    let Some(mut who) = who else {
        // 只記「送了憑證但不對」；沒帶憑證與會話過期不記，以免封掉自己的瀏覽器（DL-064）。
        // 這次回 401 或 429 都只記一行。
        if headers.contains_key(header::AUTHORIZATION) {
            authlog::failed(Credential::Token, ip);
        }
        app.limiter
            .take(&failures, limits.failed_logins_per_minute, minute)?;
        return Err(Error::new(Code::Unauthorized, "沒有有效的 token"));
    };
    who.entrypoint = entrypoint;
    app.limiter.take(
        &format!("req:{}:{ip}", who.id),
        limits.requests_per_minute,
        minute,
    )?;
    if client.is_some_and(|version| !version_at_least(&version, MIN_CLIENT)) {
        return Err(Error::new(
            Code::ClientOutdated,
            format!("客戶端版本太舊，至少需要 {MIN_CLIENT}"),
        ));
    }
    let metric = match entrypoint {
        Entrypoint::Rest => format!("api:{}", who.label),
        Entrypoint::Mcp => format!("mcp:{}", who.label),
    };
    if lock(&app.state).count(&metric).is_err() {
        tracing::warn!("使用統計寫入失敗");
    }
    Ok(who)
}

/// 服務與資料庫都可用才回 200（OPS-02）
async fn health(State(app): Shared) -> Response {
    match tokio::task::spawn_blocking(move || app.database_healthy()).await {
        Ok(true) => "ok".into_response(),
        _ => (StatusCode::SERVICE_UNAVAILABLE, "database unavailable").into_response(),
    }
}

/// Host 白名單防護（M6）：防止直連模式下的 DNS Rebinding 攻擊。
pub async fn check_host(State(app): Shared, request: Request, next: Next) -> Response {
    let mut host_headers = request.headers().get_all(header::HOST).iter();
    let raw_host = match (host_headers.next(), host_headers.next()) {
        (Some(first), None) => first.to_str().ok(),
        (None, None) => request.uri().authority().map(|auth| auth.as_str()),
        _ => None,
    };
    if !raw_host.is_some_and(|host| app.config.host_allowed(host)) {
        return Failure(Error::forbidden()).into_response();
    }
    next.run(request).await
}

/// 所有回應共用（SRV-06）
pub async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers: &mut HeaderMap = response.headers_mut();
    for (name, value) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; frame-ancestors 'none'; sandbox",
        ),
    ] {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    }
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadQuery {
    section: Option<String>,
}

async fn read_note(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
    Query(query): Query<ReadQuery>,
) -> Reply<crate::ops::Note> {
    respond!(app, who, move |ops| match query.section {
        Some(section) => ops.section(&path, &section),
        None => ops.read(&path),
    })
}

async fn list_notes(
    State(app): Shared,
    Extension(who): Who,
    Query(query): Query<ListQuery>,
) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "notes": ops.list(&query)? })
    ))
}

async fn list_folders(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "folders": ops.list_folders()? })
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateFolder {
    path: String,
}

async fn create_folder(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<CreateFolder>,
) -> Result<Response, Failure> {
    let written = run(app, who, move |ops| ops.create_folder(&body.path)).await?;
    Ok((StatusCode::CREATED, Json(written)).into_response())
}

async fn list_pins(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(json!({ "pins": ops.list_pins()? })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreatePin {
    path: String,
    kind: PinKind,
}

async fn create_pin(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<CreatePin>,
) -> Result<Response, Failure> {
    let (status, payload) = run(app, who, move |ops| ops.add_pin(&body.path, body.kind)).await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(payload)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeletePinQuery {
    path: String,
    kind: PinKind,
}

async fn delete_pin(
    State(app): Shared,
    Extension(who): Who,
    Query(query): Query<DeletePinQuery>,
) -> Reply<PinDeleteResult> {
    respond!(app, who, move |ops| ops.remove_pin(&query.path, query.kind))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    path: String,
    content: String,
    #[serde(default)]
    dry_run: bool,
}

async fn create_note(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Create>,
) -> Result<Response, Failure> {
    let dry_run = body.dry_run;
    let written = run(app, who, move |ops| {
        ops.create(&body.path, &body.content, body.dry_run)
    })
    .await?;
    let status = if dry_run {
        StatusCode::OK
    } else {
        StatusCode::CREATED
    };
    Ok((status, Json(written)).into_response())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum OnConflict {
    #[default]
    Reject,
    /// 另存衝突副本
    Copy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    content: String,
    base_hash: String,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    on_conflict: OnConflict,
}

async fn update_note(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
    Body(body): Body<Update>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops.update(
        &path,
        &body.base_hash,
        &body.content,
        body.dry_run,
        matches!(body.on_conflict, OnConflict::Copy),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteQuery {
    base_hash: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

async fn delete_note(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
    Query(query): Query<DeleteQuery>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops.delete(
        &path,
        query.base_hash.as_deref(),
        query.dry_run
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Append {
    path: String,
    text: String,
    heading: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

async fn append(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Append>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops.append(
        &body.path,
        &body.text,
        body.heading.as_deref(),
        body.dry_run
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    from: String,
    to: String,
    base_hash: Option<String>,
    /// 一併改寫指向它的連結
    #[serde(default)]
    update_links: bool,
    #[serde(default)]
    dry_run: bool,
}

async fn move_note(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Move>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops.rename(
        &body.from,
        &body.to,
        body.base_hash.as_deref(),
        body.update_links,
        body.dry_run
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MemoListQuery {
    before: Option<String>,
    before_time: Option<String>,
    limit: Option<usize>,
}

async fn list_memos(
    State(app): Shared,
    Extension(who): Who,
    Query(query): Query<MemoListQuery>,
) -> Reply<MemoPage> {
    respond!(app, who, move |ops| ops.list_memos(
        query.before.as_deref(),
        query.before_time.as_deref(),
        query.limit,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateMemo {
    date: String,
    time: String,
    content: String,
}

async fn create_memo(
    State(app): Shared,
    Extension(who): Who,
    headers: HeaderMap,
    Body(body): Body<CreateMemo>,
) -> Result<Response, Failure> {
    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Failure(Error::invalid("缺少 Idempotency-Key 標頭")))?
        .to_owned();
    let (status, payload) = run(app, who, move |ops| {
        ops.create_memo(&idempotency_key, &body.date, &body.time, &body.content)
    })
    .await?;
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::CREATED);
    Ok((status, Json(payload)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateMemo {
    content: String,
    base_hash: String,
}

async fn update_memo(
    State(app): Shared,
    Extension(who): Who,
    path: Result<axum::extract::Path<(String, String)>, PathRejection>,
    Body(body): Body<UpdateMemo>,
) -> Reply<MemoWriteResult> {
    let axum::extract::Path((date, time)) =
        path.map_err(|error| rejected(StatusCode::BAD_REQUEST, error.body_text()))?;
    respond!(app, who, move |ops| ops.update_memo(
        &date,
        &time,
        &body.base_hash,
        &body.content
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteMemoQuery {
    base_hash: Option<String>,
}

async fn delete_memo(
    State(app): Shared,
    Extension(who): Who,
    path: Result<axum::extract::Path<(String, String)>, PathRejection>,
    Query(query): Query<DeleteMemoQuery>,
) -> Reply<MemoDeleteResult> {
    let axum::extract::Path((date, time)) =
        path.map_err(|error| rejected(StatusCode::BAD_REQUEST, error.body_text()))?;
    respond!(app, who, move |ops| ops.delete_memo(
        &date,
        &time,
        query.base_hash.as_deref()
    ))
}

async fn outline(State(app): Shared, Extension(who): Who, Path(path): Path) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "headings": ops.outline(&path)? })
    ))
}

async fn backlinks(State(app): Shared, Extension(who): Who, Path(path): Path) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "notes": ops.backlinks(&path)? })
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    q: String,
    collection: Option<String>,
    limit: Option<usize>,
}

async fn search(
    State(app): Shared,
    Extension(who): Who,
    Query(query): Query<Search>,
) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(json!({
        "results": ops.search(&query.q, query.collection.as_deref(), query.limit)?
    })))
}

async fn collections(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "collections": ops.list_collections()? })
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    limit: Option<usize>,
}

async fn history(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
    Query(query): Query<History>,
) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "versions": ops.history(&path, query.limit)? })
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Version {
    rev: String,
}

async fn version(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
    Query(query): Query<Version>,
) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "content": ops.version(&path, &query.rev)? })
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Diff {
    from: String,
    to: String,
}

async fn diff(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
    Query(query): Query<Diff>,
) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "diff": ops.diff(&path, &query.from, &query.to)? })
    ))
}

async fn deleted(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "deleted": ops.deleted()? })
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Restore {
    path: String,
    rev: String,
    #[serde(default)]
    dry_run: bool,
}

async fn restore(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Restore>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops.restore(
        &body.path,
        &body.rev,
        body.dry_run
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attach {
    extension: String,
}

async fn attach(
    State(app): Shared,
    Extension(who): Who,
    Query(query): Query<Attach>,
    body: Result<Bytes, BytesRejection>,
) -> Result<Response, Failure> {
    let bytes = body.map_err(|error| rejected(error.status(), error.body_text()))?;
    let written = run(app, who, move |ops| ops.attach(&query.extension, &bytes)).await?;
    Ok((StatusCode::CREATED, Json(written)).into_response())
}

pub fn content_type(path: &str) -> &'static str {
    match path
        .rsplit('.')
        .next()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

fn percent_encode_utf8(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn content_disposition(name: &str) -> HeaderValue {
    let base = std::path::Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("attachment");
    let mut ascii: String = base
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if ascii.is_empty() || ascii.starts_with('.') {
        ascii = format!("attachment{ascii}");
    }
    let encoded = percent_encode_utf8(base);
    HeaderValue::from_str(&format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// 檔案下載回應（L4）：預設全部加上 `Content-Disposition: attachment`；即使開啟 `inline_attachments`，
/// 可含腳本或瀏覽器內嵌檢視的 `.svg`／`.pdf` 與未知二進位類型仍強制下載。
pub fn file_response(name: &str, bytes: Vec<u8>, inline_attachments: bool) -> Response {
    let kind = content_type(name);
    let inline_raster = inline_attachments
        && matches!(
            kind,
            "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp"
        );
    if inline_raster {
        ([(header::CONTENT_TYPE, kind)], bytes).into_response()
    } else {
        (
            [
                (header::CONTENT_TYPE, HeaderValue::from_static(kind)),
                (header::CONTENT_DISPOSITION, content_disposition(name)),
            ],
            bytes,
        )
            .into_response()
    }
}

async fn file(
    State(app): Shared,
    Extension(who): Who,
    Path(path): Path,
) -> Result<Response, Failure> {
    let inline = app.config.inline_attachments;
    let name = path.clone();
    let bytes = run(app, who, move |ops| ops.file(&path)).await?;
    Ok(file_response(&name, bytes, inline))
}

async fn proposals(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(
        json!({ "proposals": ops.proposals()? })
    ))
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Proposal {
    Note(ProposeNote),
    Edit(ProposeEdit),
}

async fn propose(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Proposal>,
) -> Result<Response, Failure> {
    let written = run(app, who, move |ops| match body {
        Proposal::Note(note) => ops.propose_note(&note),
        Proposal::Edit(edit) => ops.propose_edit(&edit),
    })
    .await?;
    Ok((StatusCode::CREATED, Json(written)).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decide {
    path: String,
    to: Option<String>,
}

async fn accept(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Decide>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops
        .accept(&body.path, body.to.as_deref()))
}

async fn reject(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Decide>,
) -> Reply<crate::writer::Written> {
    respond!(app, who, move |ops| ops.reject(&body.path))
}

async fn list_tokens(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(json!({ "tokens": ops.tokens()? })))
}

async fn issue_token(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<NewToken>,
) -> Result<Response, Failure> {
    let (token, info) = run(app, who, move |ops| ops.issue_token(&body)).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "token": token, "info": info })),
    )
        .into_response())
}

async fn revoke_token(State(app): Shared, Extension(who): Who, Path(which): Path) -> Reply<Value> {
    respond!(app, who, move |ops| {
        ops.revoke_token(&which)?;
        Ok(json!({ "revoked": which }))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Render {
    path: String,
    content: String,
}

async fn render(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Render>,
) -> Reply<crate::ops::Rendered> {
    respond!(app, who, move |ops| ops.render(&body.path, &body.content))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Presence {
    path: String,
    /// 每個分頁或裝置自己產生的識別碼
    client: String,
    /// 離開這篇
    #[serde(default)]
    leaving: bool,
}

async fn presence(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<Presence>,
) -> Reply<crate::ops::Presence> {
    respond!(app, who, move |ops| ops.presence(
        &body.path,
        &body.client,
        body.leaving
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewShare {
    path: String,
    days: Option<u32>,
}

async fn create_share(
    State(app): Shared,
    Extension(who): Who,
    Body(body): Body<NewShare>,
) -> Result<Response, Failure> {
    let (url, share) = run(app, who, move |ops| ops.share(&body.path, body.days)).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "url": url, "share": share })),
    )
        .into_response())
}

async fn list_shares(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| Ok(json!({ "shares": ops.shares()? })))
}

async fn revoke_share(State(app): Shared, Extension(who): Who, Path(id): Path) -> Reply<Value> {
    respond!(app, who, move |ops| {
        ops.revoke_share(&id)?;
        Ok(json!({ "revoked": id }))
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseFile {
    version: String,
    file: String,
}

/// 發行資料夾中的桌面版：（描述, 執行檔路徑, 簽章）。沒有設定或不完整時視為沒有。
fn release(app: &App) -> crate::error::Result<(ReleaseFile, std::path::PathBuf, String)> {
    let dir = app
        .config
        .release_dir
        .as_ref()
        .ok_or_else(Error::not_found)?;
    let text = std::fs::read_to_string(dir.join("release.toml")).map_err(|_| Error::not_found())?;
    let release: ReleaseFile = toml::from_str(&text).map_err(Error::internal)?;
    if release.file.contains(['/', '\\', ':']) || release.file.starts_with('.') {
        return Err(Error::internal("release.toml 的 file 必須是單純的檔名"));
    }
    let file = dir.join(&release.file);
    let signature = std::fs::read_to_string(dir.join(format!("{}.minisig", release.file)))
        .map_err(|_| Error::not_found())?;
    Ok((release, file, signature))
}

async fn desktop_release(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    if !who.sees_hidden() {
        return Err(Failure(Error::forbidden()));
    }
    let (release, file, signature) = release(&app)?;
    let size = std::fs::metadata(file)
        .map_err(|_| Error::not_found())?
        .len();
    Ok(Json(json!({
        "version": release.version,
        "file": release.file,
        "size": size,
        "signature": signature,
    })))
}

async fn desktop_download(State(app): Shared, Extension(who): Who) -> Result<Response, Failure> {
    if !who.sees_hidden() {
        return Err(Failure(Error::forbidden()));
    }
    app.limiter.take(
        &format!("desktop_dl:{}", who.id),
        6,
        Duration::from_secs(60),
    )?;
    let _permit = app.try_acquire_download()?;
    let (release, file, _) = release(&app)?;
    let meta = tokio::fs::metadata(&file)
        .await
        .map_err(|_| Error::not_found())?;
    if meta.len() > 256 * 1024 * 1024 {
        return Err(Failure(Error::new(
            Code::TooLarge,
            "發行檔案超過 256 MiB 上限",
        )));
    }
    let bytes = tokio::fs::read(&file)
        .await
        .map_err(|_| Error::not_found())?;
    let name: String = release
        .file
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .collect();
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        bytes,
    )
        .into_response())
}

async fn status(State(app): Shared, Extension(who): Who) -> Reply<Value> {
    respond!(app, who, move |ops| ops.status())
}

/// F24：能力清單與最低客戶端版本
async fn capabilities(State(app): Shared, Extension(who): Who) -> Json<Value> {
    let limits = &app.config.limits;
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "api": "v1",
        "min_client": MIN_CLIENT,
        "features": ["search", "history", "append", "journal", "folders", "pins", "proposals", "attachments", "mcp", "hackmd"],
        "entrypoints": {
            "rest": {
                "base": "/api/v1",
                "description": "完整讀寫 API，含建立、更新、追加（append）、短記錄（journal）、目錄（folders）、釘選（pins）、移動／改名（move）、附件上傳與提案管理；刪除（DELETE /notes/{path}）可寫 key 皆可，agent 須帶 base_hash，刪除可從最近刪除還原",
                "features": ["search", "history", "append", "journal", "folders", "pins", "move", "proposals", "attachments", "shares", "tokens"]
            },
            "mcp": {
                "base": "/mcp",
                "description": "給 AI agent 使用的 MCP 工具介面（唯讀 8 個、可寫 13 個）；刻意不提供 append 與 move，修改既有筆記請用 update_note（須帶 base_hash）",
                "tools": {
                    "read": ["search_notes", "read_note", "list_notes", "list_collections", "note_history", "list_backlinks", "read_version", "diff_versions"],
                    "write": ["create_note", "update_note", "delete_note", "propose_note", "propose_edit"]
                }
            },
            "hackmd": {
                "base": "/hackmd/v1",
                "description": "HackMD 相容 API（讀取與新增相容，覆寫須帶 If-Match 內容 hash；不提供刪除與團隊端點）",
                "features": ["me", "list", "read", "create", "update"]
            }
        },
        "limits": {
            "note_bytes": limits.note_bytes,
            "attachment_bytes": limits.attachment_bytes,
            "agent_writes_per_hour": limits.agent_writes_per_hour,
        },
        "token": who,
    }))
}

async fn openapi() -> Response {
    ([(header::CONTENT_TYPE, "application/json")], OPENAPI).into_response()
}

async fn missing() -> Failure {
    Failure(Error::not_found())
}

async fn wrong_method() -> Failure {
    Failure(Error::new(Code::MethodNotAllowed, "這個路徑不支援此方法"))
}

pub fn router(app: Arc<App>) -> Router {
    let limits = &app.config.limits;
    let body_limit = limits.attachment_bytes.max(limits.note_bytes * 6) + 65_536;
    let api = Router::new()
        .route("/capabilities", get(capabilities))
        .route("/status", get(status))
        .route("/notes", get(list_notes).post(create_note))
        .route("/folders", get(list_folders).post(create_folder))
        .route("/pins", get(list_pins).post(create_pin).delete(delete_pin))
        .route(
            "/notes/{*path}",
            get(read_note).put(update_note).delete(delete_note),
        )
        .route("/append", post(append))
        .route("/journal", get(list_memos).post(create_memo))
        .route(
            "/journal/{date}/{time}",
            patch(update_memo).delete(delete_memo),
        )
        .route("/move", post(move_note))
        .route("/outline/{*path}", get(outline))
        .route("/backlinks/{*path}", get(backlinks))
        .route("/search", get(search))
        .route("/collections", get(collections))
        .route("/projects", get(crate::projects::list))
        .route("/history/{*path}", get(history))
        .route("/versions/{*path}", get(version))
        .route("/diff/{*path}", get(diff))
        .route("/deleted", get(deleted))
        .route("/restore", post(restore))
        .route("/attachments", post(attach))
        .route("/render", post(render))
        .route("/shares", get(list_shares).post(create_share))
        .route("/shares/{id}", axum::routing::delete(revoke_share))
        .route("/desktop", get(desktop_release))
        .route("/desktop/download", get(desktop_download))
        .route("/presence", post(presence))
        .route("/files/{*path}", get(file))
        .route("/proposals", get(proposals).post(propose))
        .route("/proposals/accept", post(accept))
        .route("/proposals/reject", post(reject))
        .route("/tokens", get(list_tokens).post(issue_token))
        .route("/tokens/{which}", axum::routing::delete(revoke_token))
        .method_not_allowed_fallback(wrong_method)
        .route_layer(middleware::from_fn_with_state(app.clone(), authenticate));

    let mcp = Router::new()
        .nest_service("/mcp", crate::mcp::service(app.clone()))
        .route_layer(middleware::from_fn_with_state(
            app.clone(),
            authenticate_mcp,
        ));

    let hackmd = crate::hackmd::router()
        .route_layer(middleware::from_fn_with_state(app.clone(), authenticate));

    Router::new()
        .route("/healthz", get(health))
        .route("/api/docs", get(crate::docs::docs))
        .route("/api/v1/openapi.json", get(openapi))
        .nest("/api/v1", api)
        .merge(crate::web::router())
        .nest("/hackmd/v1", hackmd)
        .merge(mcp)
        .fallback(missing)
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(middleware::from_fn_with_state(app.clone(), check_host))
        .layer(middleware::from_fn(security_headers))
        .with_state(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api10_version_comparison() {
        assert!(version_at_least("0.1.0", MIN_CLIENT));
        assert!(version_at_least("0.10.0", "0.9.9"));
        assert!(!version_at_least("0.0.9", MIN_CLIENT));
        assert!(!version_at_least("junk", MIN_CLIENT));
    }
}
