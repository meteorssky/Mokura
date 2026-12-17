//! Web 版的登入會話與內嵌前端（AUT-03、AUT-04、SRV-06、SRV-07、W1、N11）。
//!
//! 會話 cookie 是 `__Host-` 前綴、HttpOnly、Secure、SameSite=Strict；
//! 會改變狀態的請求另外要帶 CSRF token 且 Origin 必須相符。
//! 瀏覽器只在 HTTPS 或 localhost 接受 Secure cookie，所以區網上要經 HTTPS（DL-017）。

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mokura_core::{NotePath, frontmatter, links, markdown};
use serde::Deserialize;
use serde_json::json;
use subtle::ConstantTimeEq as _;

use crate::api::{Body, Failure};
use crate::app::{App, lock};
use crate::authlog::{self, Credential};
use crate::error::{Code, Error, Result};
use crate::state::{Kind, Principal, Scope};

const COOKIE: &str = "__Host-mokura";
/// 明文 HTTP 時用的名稱：`__Host-` 前綴只能搭配 `Secure`
const PLAIN_COOKIE: &str = "mokura";

fn cookie_name(insecure: bool) -> &'static str {
    if insecure { PLAIN_COOKIE } else { COOKIE }
}
pub const CSRF_HEADER: &str = "x-mokura-csrf";

/// 建置時由 `build.rs` 產生：（路徑, 內容型別, 位元組）
const ASSETS: &[(&str, &str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/assets.rs"));

const PAGE_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data: blob:; connect-src 'self'; font-src 'self'; frame-src 'self'; \
    object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'";

fn session_token(headers: &HeaderMap, insecure: bool) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == cookie_name(insecure))
        .map(|(_, value)| value)
}

fn is_loopback_authority(authority: &str) -> bool {
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split_once(']').map_or("", |(host, _)| host)
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

/// 帶了 Origin 就必須與 Host 相同且協定符合 `allow_insecure_http`（反向代理要保留 Host）
fn same_origin(headers: &HeaderMap, insecure: bool) -> bool {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|site| site != "same-origin" && site != "none")
    {
        return false;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    if host.is_empty() || !authority.eq_ignore_ascii_case(host) {
        return false;
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => insecure || is_loopback_authority(authority),
        _ => false,
    }
}

fn source(app: &App, address: SocketAddr, headers: &HeaderMap) -> IpAddr {
    authlog::client_ip(&app.config.trusted_proxies, address.ip(), headers)
}

fn principal(id: &str) -> Principal {
    Principal {
        id: format!("web:{id}"),
        label: "web".into(),
        kind: Kind::User,
        scope: Scope::Write,
        session: true,
        entrypoint: crate::state::Entrypoint::Rest,
    }
}

/// 沒有 Bearer token 的請求改看會話。回傳 `None` 表示沒有有效會話。
/// `touch` 為 false 時不延長閒置倒數（供背景輪詢使用）。
pub fn authenticate(
    app: &App,
    method: &Method,
    headers: &HeaderMap,
    touch: bool,
) -> Result<Option<Principal>> {
    let Some(token) = session_token(headers, app.config.allow_insecure_http) else {
        return Ok(None);
    };
    let idle = app.config.session_idle_hours.saturating_mul(3600);
    let max_age = app.config.session_max_days.saturating_mul(86_400);
    let Some((id, csrf)) = lock(&app.state).session_with_max(token, idle, max_age, touch)? else {
        return Ok(None);
    };
    if !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        let sent = headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok());
        let matches = sent.is_some_and(|sent| bool::from(sent.as_bytes().ct_eq(csrf.as_bytes())));
        if !matches || !same_origin(headers, app.config.allow_insecure_http) {
            return Err(Error::new(Code::Forbidden, "缺少或不符的 CSRF token"));
        }
    }
    Ok(Some(principal(&id)))
}

fn cookie(value: &str, max_age: u64, insecure: bool) -> HeaderValue {
    let name = cookie_name(insecure);
    let secure = if insecure { "" } else { " Secure;" };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; HttpOnly;{secure} SameSite=Strict; Max-Age={max_age}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static(""))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    password: String,
}

async fn login(
    State(app): State<Arc<App>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Body(body): Body<Login>,
) -> std::result::Result<Response, Failure> {
    if !same_origin(&headers, app.config.allow_insecure_http) {
        return Err(Failure(Error::forbidden()));
    }
    let max_age = app
        .config
        .session_idle_hours
        .saturating_mul(3600)
        .min(app.config.session_max_days.saturating_mul(86_400));
    let insecure = app.config.allow_insecure_http;
    let ip = source(&app, address, &headers);
    let (token, csrf) = tokio::task::spawn_blocking(move || {
        check_password(&app, Credential::Password, ip, &body.password)?;
        lock(&app.state).start_session()
    })
    .await
    .map_err(Error::internal)??;
    Ok((
        [(header::SET_COOKIE, cookie(&token, max_age, insecure))],
        Json(json!({ "csrf": csrf })),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceLogin {
    password: String,
    /// 這台電腦的名稱
    label: String,
}

/// 桌面版首次連線：用密碼換一組裝置 token（DSK-21、AUT-07）
async fn device_token(
    State(app): State<Arc<App>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Body(body): Body<DeviceLogin>,
) -> std::result::Result<Response, Failure> {
    if !same_origin(&headers, app.config.allow_insecure_http) {
        return Err(Failure(Error::forbidden()));
    }
    let ip = source(&app, address, &headers);
    let token = tokio::task::spawn_blocking(move || {
        check_password(&app, Credential::Device, ip, &body.password)?;
        Ok::<_, Error>(lock(&app.state).issue_device(&body.label)?.0)
    })
    .await
    .map_err(Error::internal)??;
    Ok(Json(json!({ "token": token })).into_response())
}

/// 密碼錯誤與因此被限流都記一行（F30）
fn check_password(app: &App, kind: Credential, ip: IpAddr, password: &str) -> Result<()> {
    let minute = Duration::from_secs(60);
    let key = format!("login:{ip}");
    let limit = app.config.limits.failed_logins_per_minute;
    let window = app
        .limiter
        .reserve(&key, limit, minute)
        .inspect_err(|_| authlog::failed(kind, ip))?;
    // 持鎖只取雜湊字串，耗時的 Argon2id 驗證在鎖外執行以免阻塞其他 API／MCP 請求
    let stored = lock(&app.state).password_hash()?;
    let ok = match stored {
        Some(stored) => crate::state::verify_password(&stored, password)?,
        None => false,
    };
    if !ok {
        authlog::failed(kind, ip);
        return Err(Error::new(Code::Unauthorized, "密碼不對"));
    }
    app.limiter.refund(&key, window);
    Ok(())
}

/// 分享頁的樣式；整頁沒有任何腳本
const SHARE_STYLE: &str = ":root{color-scheme:light dark}body{font:16px/1.7 system-ui,'Microsoft JhengHei',sans-serif;max-width:46rem;margin:2rem auto;padding:0 1rem}img{max-width:100%}pre{overflow:auto;padding:.75rem;background:rgb(127 127 127/.12)}table{border-collapse:collapse}th,td{border:1px solid rgb(127 127 127/.4);padding:.25rem .6rem}";

/// 提示區塊（E29）的樣式，與 Web 版預覽共用同一份
const ALERT_STYLE: &str = include_str!("../../../web/src/callout.css");

const SHARE_POLICY: &str = "default-src 'none'; img-src 'self'; style-src 'unsafe-inline'; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 資料庫與檔案操作都是阻塞的；資料庫用戶端在非同步執行緒上會 panic（DBM-07）
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> std::result::Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Failure(Error::internal(error)))?
        .map_err(Failure)
}

/// 有效分享指向的筆記內容。失效、撤銷、筆記不在都回同一種「找不到」。
fn shared_note(app: &App, secret: &str) -> Result<(NotePath, String)> {
    let path = lock(&app.state)
        .shared_path(secret)?
        .ok_or_else(Error::not_found)?;
    let path = NotePath::parse(&path)?;
    if app.awaiting_revocation(&path) {
        return Err(Error::not_found());
    }
    let bytes = app.store.read(&path)?.ok_or_else(Error::not_found)?;
    let content = String::from_utf8(bytes).map_err(|_| Error::not_found())?;
    Ok((path, content))
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 區網內不需登入的唯讀頁（W9、SHR-02、WEB-13）
async fn share_page(
    State(app): State<Arc<App>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Path(secret): Path<String>,
    headers: HeaderMap,
) -> std::result::Result<Response, Failure> {
    app.limiter.take(
        &format!("share:{}", source(&app, address, &headers)),
        app.config.limits.requests_per_minute,
        Duration::from_secs(60),
    )?;
    let (path, content) = {
        let secret = secret.clone();
        blocking(move || shared_note(&app, &secret)).await?
    };
    let title = frontmatter::parse(&content)
        .0
        .title
        .unwrap_or_else(|| path.stem().to_owned());
    let files = format!("/s/{secret}/files/");
    let body = mokura_core::render::to_html(
        &content,
        &mokura_core::render::Context {
            note: &path,
            // 分享頁不透露其他筆記，也不能點過去
            notes: &[],
            files: &files,
        },
    );
    let page = format!(
        "<!doctype html><html lang=\"zh-Hant\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\"><title>{}</title><style>{SHARE_STYLE}{ALERT_STYLE}</style></head>\
         <body>{body}</body></html>",
        escape(&title)
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, SHARE_POLICY),
        ],
        page,
    )
        .into_response())
}

/// 只給該篇引用到的附件
async fn share_file(
    State(app): State<Arc<App>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Path((secret, wanted)): Path<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Response, Failure> {
    app.limiter.take(
        &format!("share:{}", source(&app, address, &headers)),
        app.config.limits.requests_per_minute,
        Duration::from_secs(60),
    )?;
    let inline = app.config.inline_attachments;
    let (bytes, name) = blocking(move || shared_attachment(&app, &secret, &wanted)).await?;
    Ok(crate::api::file_response(&name, bytes, inline))
}

fn shared_attachment(app: &App, secret: &str, wanted: &str) -> Result<(Vec<u8>, String)> {
    let (path, content) = shared_note(app, secret)?;
    let wanted = NotePath::parse(wanted)?;
    let base = std::path::Path::new(path.folder());
    let referenced = markdown::note_links(&content).into_iter().any(|link| {
        let markdown::NoteLink::Relative(target) = link else {
            return false;
        };
        links::resolve_local(base, std::path::Path::new(""), &links::encode(&target))
            .is_some_and(|found| found.to_string_lossy().replace('\\', "/") == wanted.as_str())
    });
    if !referenced || wanted.is_note() {
        return Err(Error::not_found());
    }
    let bytes = app.store.read(&wanted)?.ok_or_else(Error::not_found)?;
    Ok((bytes, wanted.name().to_owned()))
}

/// 前端重新整理後取回 CSRF token
async fn session(
    State(app): State<Arc<App>>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> std::result::Result<Response, Failure> {
    app.limiter.take(
        &format!("session:{}", source(&app, address, &headers)),
        app.config.limits.requests_per_minute,
        Duration::from_secs(60),
    )?;
    let found = match session_token(&headers, app.config.allow_insecure_http).map(str::to_owned) {
        Some(token) => {
            let idle = app.config.session_idle_hours.saturating_mul(3600);
            let max_age = app.config.session_max_days.saturating_mul(86_400);
            blocking(move || lock(&app.state).session_with_max(&token, idle, max_age, false))
                .await?
        }
        None => None,
    };
    match found {
        Some((_, csrf)) => Ok(Json(json!({ "csrf": csrf })).into_response()),
        None => Err(Failure(Error::new(Code::Unauthorized, "尚未登入"))),
    }
}

async fn logout(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> std::result::Result<Response, Failure> {
    let insecure = app.config.allow_insecure_http;
    blocking(move || {
        // 沒有 CSRF token 的跨站請求不能把人登出
        authenticate(&app, &Method::POST, &headers, true)?;
        if let Some(token) = session_token(&headers, app.config.allow_insecure_http) {
            lock(&app.state).end_session(token)?;
        }
        Ok(())
    })
    .await?;
    Ok((
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, cookie("", 0, insecure)),
            (
                header::HeaderName::from_static("clear-site-data"),
                HeaderValue::from_static("\"cache\", \"cookies\", \"storage\""),
            ),
        ],
    )
        .into_response())
}

/// 內嵌的前端檔案
async fn asset(uri: Uri) -> std::result::Result<Response, Failure> {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let Some((_, kind, bytes)) = ASSETS.iter().find(|(name, _, _)| *name == path) else {
        return Err(Failure(Error::not_found()));
    };
    // 檔名帶內容雜湊的建置產物可以長期快取
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    Ok((
        [
            (header::CONTENT_TYPE, *kind),
            (header::CACHE_CONTROL, cache),
            (header::CONTENT_SECURITY_POLICY, PAGE_POLICY),
        ],
        *bytes,
    )
        .into_response())
}

pub fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/web/login", post(login))
        .route("/web/logout", post(logout))
        .route("/web/session", get(session))
        .route("/web/device-token", post(device_token))
        .route("/s/{secret}", get(share_page))
        .route("/s/{secret}/files/{*path}", get(share_file))
        .route("/", get(asset))
        .route("/index.html", get(asset))
        .route("/favicon.svg", get(asset))
        .route("/assets/{*path}", get(asset))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    header::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[test]
    fn aut04_origin_checks() {
        assert!(same_origin(&headers(&[("host", "m.lan")]), false));
        assert!(same_origin(
            &headers(&[("host", "m.lan:8443"), ("origin", "https://m.lan:8443")]),
            false
        ));
        assert!(!same_origin(
            &headers(&[("host", "m.lan"), ("origin", "http://m.lan")]),
            false
        ));
        assert!(same_origin(
            &headers(&[("host", "m.lan"), ("origin", "http://m.lan")]),
            true
        ));
        assert!(same_origin(
            &headers(&[
                ("host", "localhost:18799"),
                ("origin", "http://localhost:18799")
            ]),
            false
        ));
        assert!(!same_origin(
            &headers(&[("host", "m.lan"), ("origin", "https://evil.lan")]),
            false
        ));
        assert!(!same_origin(
            &headers(&[("host", "m.lan"), ("origin", "null")]),
            false
        ));
        assert!(!same_origin(
            &headers(&[("sec-fetch-site", "same-site")]),
            false
        ));
        assert_eq!(
            session_token(
                &headers(&[("cookie", "a=1; __Host-mokura=xyz; b=2")]),
                false
            ),
            Some("xyz")
        );
    }

    /// DL-061：預設帶 `Secure`；只有明確開啟時才發明文 HTTP 可用的 cookie，且兩種名稱不互通
    #[test]
    fn dl061_insecure_cookie_only_when_allowed() {
        let text = |insecure| cookie("v", 60, insecure).to_str().unwrap().to_owned();
        assert!(text(false).starts_with("__Host-mokura=v;") && text(false).contains("Secure"));
        assert!(text(true).starts_with("mokura=v;") && !text(true).contains("Secure"));
        assert!(text(true).contains("HttpOnly") && text(true).contains("SameSite=Strict"));
        let plain = headers(&[("cookie", "mokura=xyz")]);
        assert_eq!(session_token(&plain, true), Some("xyz"));
        assert_eq!(session_token(&plain, false), None);
    }

    /// N11：建置好的前端不引用任何外部資源
    #[test]
    fn n11_page_has_no_external_references() {
        assert!(ASSETS.iter().any(|(name, _, _)| *name == "index.html"));
        for (name, _, bytes) in ASSETS {
            if name.ends_with(".html") || name.ends_with(".css") {
                let text = String::from_utf8_lossy(bytes);
                for pattern in ["src=\"http", "href=\"http", "url(http", "@import"] {
                    assert!(!text.contains(pattern), "{name} 含有 {pattern}");
                }
            }
        }
    }
}
