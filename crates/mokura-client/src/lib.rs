//! 桌面版與 CLI 共用的伺服器客戶端（DSK-22、CLI-01）。以 OpenAPI 合約為準。

pub mod note;
pub mod update;

use std::time::Duration;

use serde_json::{Value, json};
use ureq::tls::{RootCerts, TlsConfig};

const SERVICE: &str = "mokura";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// 連不上伺服器（內容留在本機草稿）
    Offline(String),
    /// 伺服器回的錯誤（SRV-04 的格式）
    Server {
        status: u16,
        code: String,
        message: String,
        hint: String,
        current_content: Option<String>,
        current_hash: Option<String>,
    },
    /// 本機問題：設定、認證管理員、回應格式
    Local(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Offline(detail) => write!(f, "連不到伺服器：{detail}"),
            Self::Server { message, hint, .. } if hint.is_empty() => f.write_str(message),
            Self::Server { message, hint, .. } => write!(f, "{message}（{hint}）"),
            Self::Local(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    pub fn code(&self) -> &str {
        match self {
            Self::Offline(_) => "offline",
            Self::Server { code, .. } => code,
            Self::Local(_) => "local",
        }
    }

    fn server(status: u16, body: &Value) -> Self {
        let error = &body["error"];
        let text = |key: &str| error[key].as_str().map(str::to_owned);
        Self::Server {
            status,
            code: text("code").unwrap_or_else(|| "internal".into()),
            message: text("message").unwrap_or_else(|| format!("伺服器回應 {status}")),
            hint: text("hint").unwrap_or_default(),
            current_content: text("current_content"),
            current_hash: text("current_hash"),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone)]
pub struct Client {
    base: String,
    token: String,
    agent: ureq::Agent,
    /// `名稱/版本`，讓伺服器擋掉太舊的客戶端（F24）
    name: &'static str,
}

fn agent(timeout: Duration) -> ureq::Agent {
    // 用作業系統的憑證存放區：homelab 常用自建 CA（DL-017、DL-052），內建的公開根憑證認不得
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(timeout))
        // token 不跟著轉址送到別處
        .max_redirects(0)
        .build()
        .into()
}

impl Client {
    pub fn new(url: &str, token: &str, name: &'static str) -> Self {
        Self {
            base: url.trim().trim_end_matches('/').to_owned(),
            token: token.to_owned(),
            agent: agent(Duration::from_secs(30)),
            name,
        }
    }

    pub fn url(&self) -> &str {
        &self.base
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        content_type: Option<&str>,
        body: Vec<u8>,
    ) -> Result<(u16, Vec<u8>)> {
        let mut request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("mokura-client", self.name);
        if !self.token.is_empty() {
            request = request.header("authorization", format!("Bearer {}", self.token));
        }
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        let request = request
            .body(body)
            .map_err(|error| Error::Local(error.to_string()))?;
        let mut response = self
            .agent
            .run(request)
            .map_err(|error| Error::Offline(error.to_string()))?;
        let status = response.status().as_u16();
        let bytes = response
            .body_mut()
            .with_config()
            .limit(128 * 1024 * 1024)
            .read_to_vec()
            .map_err(|error| Error::Offline(error.to_string()))?;
        Ok((status, bytes))
    }

    fn json(status: u16, bytes: &[u8]) -> Result<Value> {
        let value: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
        if (200..300).contains(&status) {
            Ok(value)
        } else {
            Err(Error::server(status, &value))
        }
    }

    /// `path` 是 `/api/v1` 之後的部分
    pub fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value> {
        let payload = body.map(|v| v.to_string().into_bytes()).unwrap_or_default();
        let content_type = body.map(|_| "application/json");
        let (status, bytes) =
            self.request(method, &format!("/api/v1{path}"), content_type, payload)?;
        Self::json(status, &bytes)
    }

    pub fn get(&self, path: &str) -> Result<Value> {
        self.send("GET", path, None)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.send("POST", path, Some(body))
    }

    pub fn put(&self, path: &str, body: &Value) -> Result<Value> {
        self.send("PUT", path, Some(body))
    }

    pub fn delete(&self, path: &str) -> Result<Value> {
        self.send("DELETE", path, None)
    }

    pub fn bytes(&self, path: &str) -> Result<Vec<u8>> {
        let (status, bytes) = self.request("GET", &format!("/api/v1{path}"), None, Vec::new())?;
        if (200..300).contains(&status) {
            Ok(bytes)
        } else {
            Self::json(status, &bytes).map(|_| bytes)
        }
    }

    /// 上傳附件，回傳存放的相對路徑
    pub fn attach(&self, extension: &str, content: Vec<u8>) -> Result<String> {
        let path = format!(
            "/api/v1/attachments{}",
            query(&[("extension", Some(extension))])
        );
        let (status, bytes) =
            self.request("POST", &path, Some("application/octet-stream"), content)?;
        let value = Self::json(status, &bytes)?;
        field(&value, "path")
    }

    /// 全部筆記路徑
    pub fn list(&self) -> Result<Vec<String>> {
        let value = self.get("/notes")?;
        Ok(value["notes"]
            .as_array()
            .map(|notes| {
                notes
                    .iter()
                    .filter_map(|note| note["path"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default())
    }

    /// 回傳（內容, hash）
    pub fn read(&self, path: &str) -> Result<(String, String)> {
        let value = self.get(&format!("/notes/{}", encode(path)))?;
        Ok((field(&value, "content")?, field(&value, "hash")?))
    }

    /// 用密碼換一組裝置 token（DSK-21）。只有這個請求會送出密碼。
    pub fn device_login(url: &str, password: &str, label: &str) -> Result<String> {
        let client = Self::new(url, "", "desktop/0.1.0");
        let body = json!({"password": password, "label": label});
        let (status, bytes) = client.request(
            "POST",
            "/web/device-token",
            Some("application/json"),
            body.to_string().into_bytes(),
        )?;
        field(&Self::json(status, &bytes)?, "token")
    }
}

fn field(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Local(format!("回應缺少 {key}")))
}

/// 路徑逐位元組編碼，保留 `/`
pub fn encode(path: &str) -> String {
    path.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

pub fn query(pairs: &[(&str, Option<&str>)]) -> String {
    let parts: Vec<String> = pairs
        .iter()
        .filter_map(|(key, value)| {
            value.map(|value| format!("{key}={}", encode(value).replace('/', "%2F")))
        })
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("?{}", parts.join("&"))
    }
}

/// 存在作業系統認證管理員的 token，每個伺服器網址一組
pub mod credential {
    use super::{Error, Result, SERVICE};

    fn entry(url: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, url.trim().trim_end_matches('/'))
            .map_err(|error| Error::Local(format!("無法使用認證管理員：{error}")))
    }

    pub fn load(url: &str) -> Result<Option<String>> {
        match entry(url)?.get_password() {
            Ok(token) => Ok(Some(token)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(Error::Local(error.to_string())),
        }
    }

    pub fn save(url: &str, token: &str) -> Result<()> {
        // 沒有啟用後端的平台上，keyring 會「成功」寫進只活在記憶體的假儲存
        if !cfg!(windows) {
            return Err(Error::Local(
                "這個平台沒有認證管理員支援；請改用環境變數 MOKURA_TOKEN".into(),
            ));
        }
        entry(url)?
            .set_password(token)
            .map_err(|error| Error::Local(format!("token 存不進認證管理員：{error}")))
    }

    pub fn remove(url: &str) -> Result<()> {
        match entry(url)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(Error::Local(error.to_string())),
        }
    }

    #[cfg(test)]
    mod tests {
        #[cfg(not(windows))]
        #[test]
        fn login_is_refused_where_tokens_cannot_be_kept() {
            assert!(super::save("http://x", "t").is_err());
        }

        /// SPK-09：實際存入、讀出、刪除。會動到本機認證管理員，需手動執行：
        /// `cargo test -p mokura-client -- --ignored spk09`
        #[test]
        #[ignore]
        #[cfg(windows)]
        fn spk09_credential_manager_round_trip() {
            let url = "http://mokura-test.invalid/";
            super::save(url, "mok_test_value").unwrap();
            assert_eq!(super::load(url).unwrap().as_deref(), Some("mok_test_value"));
            super::remove(url).unwrap();
            assert_eq!(super::load(url).unwrap(), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_paths_and_queries() {
        assert_eq!(encode("工 作/a#?.md"), "%E5%B7%A5%20%E4%BD%9C/a%23%3F.md");
        assert_eq!(
            query(&[("q", Some("a b&c/")), ("x", None)]),
            "?q=a%20b%26c%2F"
        );
    }

    #[test]
    fn unreachable_server_is_offline() {
        let client = Client::new("http://127.0.0.1:9", "t", "test/0.1.0");
        assert!(matches!(client.list(), Err(Error::Offline(_))));
    }
}
