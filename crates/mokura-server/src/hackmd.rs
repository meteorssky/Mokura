//! HackMD 相容 API（HMC-02..04、F27、DL-028）：讀取與新增相容；覆寫必須帶 `If-Match` 內容 hash；
//! 不提供刪除與團隊端點。
//!
//! 欄位依官方 `hackmdio/api-client` 的產生型別（官方 Swagger 在 2026-12-11 取不到）。
//! 筆記 id 是相對路徑的 URL 安全編碼，改名後會變。

use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, extract::rejection::BytesRejection};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use crate::api::{Failure, Path, run};
use crate::app::App;
use crate::error::{Code, Error, Result};
use crate::ops::{ListQuery, Note, Ops, Summary, file_stem};
use crate::state::Principal;

type Shared = State<Arc<App>>;
type Who = Extension<Principal>;

pub fn id_of(path: &str) -> String {
    URL_SAFE_NO_PAD.encode(path)
}

fn path_of(id: &str) -> Result<String> {
    URL_SAFE_NO_PAD
        .decode(id)
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(Error::not_found)
}

/// 權限、發布等 HackMD 概念在這裡固定
fn fields(path: &str, title: &str, tags: &[String], modified: i64) -> Value {
    let id = id_of(path);
    let millis = modified.saturating_mul(1000);
    json!({
        "id": id,
        "shortId": id,
        "title": title,
        "tags": tags,
        "description": "",
        "createdAt": millis,
        "lastChangedAt": millis,
        "titleUpdatedAt": null,
        "tagsUpdatedAt": null,
        "lastChangeUser": null,
        "publishType": "view",
        "publishedAt": null,
        "publishLink": "",
        "permalink": null,
        "userPath": "mokura",
        "teamPath": null,
        "readPermission": "owner",
        "writePermission": "owner",
        // Mokura 額外提供
        "path": path,
    })
}

fn summary(note: &Summary) -> Value {
    fields(&note.path, &note.title, &note.tags, note.modified)
}

fn single(note: &Note) -> Value {
    let mut value = fields(&note.path, &note.title, &note.tags, note.modified);
    value["content"] = json!(note.content);
    value["contentHash"] = json!(note.hash);
    value
}

fn with_etag(status: StatusCode, hash: &str, value: Value) -> Response {
    (status, [(header::ETAG, format!("\"{hash}\""))], Json(value)).into_response()
}

async fn me(Extension(who): Who) -> Json<Value> {
    Json(json!({
        "id": who.id,
        "name": who.label,
        "email": null,
        "userPath": "mokura",
        "photo": "",
        "teams": [],
        "upgraded": true,
    }))
}

async fn list(
    State(app): Shared,
    Extension(who): Who,
) -> std::result::Result<Json<Value>, Failure> {
    let notes = run(app, who, |ops| ops.list(&ListQuery::default())).await?;
    Ok(Json(Value::Array(notes.iter().map(summary).collect())))
}

async fn read(
    State(app): Shared,
    Extension(who): Who,
    Path(id): Path,
    headers: HeaderMap,
) -> std::result::Result<Response, Failure> {
    let note = run(app, who, move |ops| ops.read(&path_of(&id)?)).await?;
    if header_hash(&headers, header::IF_NONE_MATCH).as_deref() == Some(note.hash.as_str()) {
        return Ok(StatusCode::NOT_MODIFIED.into_response());
    }
    Ok(with_etag(StatusCode::OK, &note.hash, single(&note)))
}

fn header_hash(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .trim()
                .trim_start_matches("W/")
                .trim_matches('"')
                .to_owned()
        })
}

/// 本文可以是 JSON 物件，或直接就是筆記內容的 JSON 字串
fn body_object(
    body: std::result::Result<Bytes, BytesRejection>,
) -> Result<serde_json::Map<String, Value>> {
    let bytes = body.map_err(|error| Error::new(Code::TooLarge, error.body_text()))?;
    if bytes.is_empty() {
        return Ok(serde_json::Map::new());
    }
    match serde_json::from_slice(&bytes) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(Value::String(content)) => Ok([("content".to_owned(), Value::String(content))]
            .into_iter()
            .collect()),
        _ => Err(Error::invalid("本文必須是 JSON 物件")),
    }
}

fn text(map: &serde_json::Map<String, Value>, key: &str) -> Result<Option<String>> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(Error::invalid(format!("{key} 必須是字串"))),
    }
}

fn ignored(map: &serde_json::Map<String, Value>, used: &[&str]) -> Vec<String> {
    map.keys()
        .filter(|key| !used.contains(&key.as_str()))
        .cloned()
        .collect()
}

fn create_note(ops: &Ops<'_>, map: &serde_json::Map<String, Value>) -> Result<Value> {
    if !ops.who.can_write() {
        return Err(Error::forbidden());
    }
    let given = text(map, "title")?;
    let mut content = text(map, "content")?.unwrap_or_default();
    let limit = ops.app.config.limits.note_bytes;
    if content.len() > limit || given.as_ref().is_some_and(|t| t.len() > limit) {
        return Err(Error::new(
            Code::TooLarge,
            format!("筆記超過 {limit} 位元組"),
        ));
    }
    let title = given
        .clone()
        .or_else(|| {
            mokura_core::markdown::outline(&content)
                .into_iter()
                .find(|heading| heading.level == 1)
                .map(|heading| heading.title)
        })
        .unwrap_or_default();
    if content.is_empty() && !title.is_empty() {
        content = format!("# {title}\n");
    }
    let stem = file_stem(&title);
    for attempt in 1..200 {
        let path = if attempt == 1 {
            format!("{stem}.md")
        } else {
            format!("{stem} {attempt}.md")
        };
        match ops.create(&path, &content, false) {
            Err(error) if error.code == Code::AlreadyExists => continue,
            Err(error) => return Err(error),
            Ok(written) => {
                let mut value = match ops.read(&written.path) {
                    Ok(note) => single(&note),
                    // 新增時自己標記 private: true：建立成功但之後該 key 看不到它
                    Err(error) if error.code == Code::NotFound => {
                        let mut v = fields(&written.path, &title, &[], 0);
                        v["content"] = json!(content);
                        v["contentHash"] = json!(written.hash);
                        v
                    }
                    Err(error) => return Err(error),
                };
                value["ignored"] = json!(ignored(map, &["title", "content"]));
                return Ok(value);
            }
        }
    }
    Err(Error::new(Code::AlreadyExists, "同名筆記太多"))
}

async fn create(
    State(app): Shared,
    Extension(who): Who,
    body: std::result::Result<Bytes, BytesRejection>,
) -> std::result::Result<Response, Failure> {
    let map = body_object(body)?;
    let value = run(app, who, move |ops| create_note(&ops, &map)).await?;
    let hash = value["contentHash"].as_str().unwrap_or_default().to_owned();
    Ok(with_etag(StatusCode::CREATED, &hash, value))
}

async fn update(
    State(app): Shared,
    Extension(who): Who,
    Path(id): Path,
    headers: HeaderMap,
    body: std::result::Result<Bytes, BytesRejection>,
) -> std::result::Result<Response, Failure> {
    let map = body_object(body)?;
    let base = header_hash(&headers, header::IF_MATCH);
    let (hash, value) = run(app, who, move |ops| {
        if !ops.who.can_write() {
            return Err(Error::forbidden());
        }
        let path = path_of(&id)?;
        let ignored = ignored(&map, &["content"]);
        let hash = match text(&map, "content")? {
            None => ops.read(&path)?.hash,
            Some(content) => {
                let base = base.filter(|base| base != "*").ok_or_else(|| {
                    Error::invalid(
                        "覆寫必須帶 If-Match: <內容 hash>。先 GET 這篇筆記，用回應的 ETag 或 contentHash。",
                    )
                })?;
                ops.update(&path, &base, &content, false, false)?.hash
            }
        };
        Ok((hash.clone(), json!({ "contentHash": hash, "ignored": ignored })))
    })
    .await?;
    Ok(with_etag(StatusCode::ACCEPTED, &hash, value))
}

async fn unsupported() -> Failure {
    Failure(Error::new(
        Code::Unsupported,
        "Mokura 的 HackMD 相容層不提供這個端點（刪除、團隊、歷史紀錄）",
    ))
}

pub fn router() -> Router<Arc<App>> {
    Router::new()
        .route("/me", get(me))
        .route("/notes", get(list).post(create))
        .route("/notes/{id}", get(read).patch(update).delete(unsupported))
        .route("/teams", axum::routing::any(unsupported))
        .route("/teams/{*rest}", axum::routing::any(unsupported))
        .route("/history", axum::routing::any(unsupported))
}
