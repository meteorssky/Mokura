//! TOML 設定（SRV-01、SRV-02、N9）。寫錯就拒絕啟動，並指出是哪一行。

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::db::{Backend, Database, Secret, Settings, TlsMode};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// 預設只聽本機；要給區網用請填該網路介面的位址（N12）
    #[serde(default = "default_listen")]
    pub listen: SocketAddr,
    /// 監聽 0.0.0.0 或 :: 必須明確開啟（例如在容器內）
    #[serde(default)]
    pub allow_all_interfaces: bool,
    /// 服務資料目錄：Git 目錄、索引、狀態檔
    pub data_dir: PathBuf,
    /// 筆記庫；預設為 `data_dir/vault`
    pub vault_dir: Option<PathBuf>,
    /// 服務端（Web／API／MCP）接受的 Host 標頭（本機位址一律接受）
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    /// 反向代理的位址；只有來自這些位址的連線才採信 `X-Real-IP`（DL-065）
    #[serde(default)]
    pub trusted_proxies: Vec<IpAddr>,
    /// agent 看不到的資料夾（F22）
    #[serde(default)]
    pub exclude_from_agents: Vec<String>,
    /// 日誌資料夾；未設定時是 `data_dir/logs`（DL-060）
    pub log_dir: Option<PathBuf>,
    /// 桌面版發行檔所在資料夾（F25）：`release.toml`、執行檔與它的 `.minisig`
    pub release_dir: Option<PathBuf>,
    /// Web 登入閒置多久後失效
    #[serde(default = "default_idle_hours")]
    pub session_idle_hours: u64,
    /// Web 登入最長有效天數（絕對效期），超過必須重新登入
    #[serde(default = "default_session_max_days")]
    pub session_max_days: u64,
    /// 允許用明文 HTTP 從別台電腦登入 Web（DL-061）：cookie 不帶 `Secure`。
    /// 密碼與會話會以明文經過網路，只給受信任內網的測試實例。
    #[serde(default)]
    pub allow_insecure_http: bool,
    /// 允許點陣圖附件（png/jpg/gif/webp/bmp）直接於分頁預覽，而非強制下載。
    /// 預設 `false`（全部附件送出 `Content-Disposition: attachment`）；`.svg`/`.pdf` 一律強制下載。
    #[serde(default)]
    pub inline_attachments: bool,
    /// 資料庫：PostgreSQL 相容資料庫（DL-053、DL-054）或 SQLite（DL-079）。缺少就拒絕啟動
    pub database: Option<DatabaseConfig>,
    #[serde(default)]
    pub git: GitConfig,
    #[serde(default)]
    pub limits: LimitConfig,
}

/// 設定欄位的生效來源（DL-080）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ValueSource {
    Env,
    Toml,
    #[default]
    Default,
}

impl ValueSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Toml => "檔案",
            Self::Default => "預設",
        }
    }
}

/// `[database]` 每個欄位的生效來源
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DatabaseSources {
    pub backend: ValueSource,
    pub host: ValueSource,
    pub port: ValueSource,
    pub database: ValueSource,
    pub user: ValueSource,
    pub password_env: ValueSource,
    pub password_file: ValueSource,
    pub tls: ValueSource,
    pub ca_file: ValueSource,
    pub schema_prefix: ValueSource,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDatabaseConfig {
    backend: Option<Backend>,
    host: Option<String>,
    port: Option<u16>,
    database: Option<String>,
    user: Option<String>,
    password_env: Option<String>,
    password_file: Option<PathBuf>,
    tls: Option<TlsMode>,
    ca_file: Option<PathBuf>,
    schema_prefix: Option<String>,
    password: Option<serde::de::IgnoredAny>,
}

/// `[database]`（DBM-04、DL-079、DL-080）。密碼不寫在設定檔裡。
///
/// `backend = "sqlite"` 時狀態與索引放在 `data_dir`，其餘欄位都不用填。
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "RawDatabaseConfig")]
pub struct DatabaseConfig {
    /// 省略時是 `postgres`
    pub backend: Backend,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    /// 從這個環境變數讀密碼
    pub password_env: String,
    /// 或從這個檔案讀（設定後優先於環境變數）
    pub password_file: Option<PathBuf>,
    pub tls: TlsMode,
    /// 伺服器憑證的 CA（PEM）；系統已信任時不需要
    pub ca_file: Option<PathBuf>,
    /// 加在 `app_state`、`search` 前面；同一個資料庫放多個服務時才需要
    pub schema_prefix: String,
    /// 出現就拒絕啟動
    has_password_key: bool,
    /// 程式直接帶入的密碼（測試用），不從設定檔讀
    secret: Option<Secret>,
    /// 各欄位的來源（`env`／`檔案`／`預設`）
    pub sources: DatabaseSources,
    /// 被環境變數覆寫的設定檔欄位名稱（僅記欄位名，不記值）
    overridden: Vec<&'static str>,
}

impl From<RawDatabaseConfig> for DatabaseConfig {
    fn from(raw: RawDatabaseConfig) -> Self {
        let source = |present: bool| {
            if present {
                ValueSource::Toml
            } else {
                ValueSource::Default
            }
        };
        Self {
            backend: raw.backend.unwrap_or_default(),
            host: raw.host.clone().unwrap_or_default(),
            port: raw.port.unwrap_or_else(default_database_port),
            database: raw.database.clone().unwrap_or_default(),
            user: raw.user.clone().unwrap_or_default(),
            password_env: raw
                .password_env
                .clone()
                .unwrap_or_else(default_password_env),
            password_file: raw.password_file.clone(),
            tls: raw.tls.unwrap_or_default(),
            ca_file: raw.ca_file.clone(),
            schema_prefix: raw.schema_prefix.clone().unwrap_or_default(),
            has_password_key: raw.password.is_some(),
            secret: None,
            sources: DatabaseSources {
                backend: source(raw.backend.is_some()),
                host: source(raw.host.is_some()),
                port: source(raw.port.is_some()),
                database: source(raw.database.is_some()),
                user: source(raw.user.is_some()),
                password_env: source(raw.password_env.is_some()),
                password_file: source(raw.password_file.is_some()),
                tls: source(raw.tls.is_some()),
                ca_file: source(raw.ca_file.is_some()),
                schema_prefix: source(raw.schema_prefix.is_some()),
            },
            overridden: Vec::new(),
        }
    }
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self::from(RawDatabaseConfig::default())
    }
}

impl From<Settings> for DatabaseConfig {
    fn from(settings: Settings) -> Self {
        Self {
            backend: Backend::Postgres,
            host: settings.host,
            port: settings.port,
            database: settings.database,
            user: settings.user,
            password_env: default_password_env(),
            password_file: None,
            tls: settings.tls,
            ca_file: settings.ca_file,
            schema_prefix: settings.schema_prefix,
            has_password_key: false,
            secret: Some(settings.password),
            sources: DatabaseSources::default(),
            overridden: Vec::new(),
        }
    }
}

const DB_ENV_VARS: [&str; 7] = [
    "MOKURA_DB_BACKEND",
    "MOKURA_DB_HOST",
    "MOKURA_DB_PORT",
    "MOKURA_DB_NAME",
    "MOKURA_DB_USER",
    "MOKURA_DB_TLS",
    "MOKURA_DB_CA_FILE",
];

fn read_env(env: &mut impl FnMut(&str) -> Option<String>, name: &str) -> Option<String> {
    env(name).filter(|value| !value.is_empty())
}

impl DatabaseConfig {
    /// `backend = "sqlite"`，其餘欄位留預設
    pub fn sqlite() -> Self {
        Self {
            backend: Backend::Sqlite,
            ..Self::default()
        }
    }

    /// 套用 `MOKURA_DB_*` 環境變數覆寫（空字串視為未設定；不合法的值指出變數名、不回顯內容）。
    pub fn apply_env(
        &mut self,
        env: &mut impl FnMut(&str) -> Option<String>,
    ) -> Result<(), String> {
        let mut mark_override = |field: &'static str, source: &mut ValueSource| {
            if *source == ValueSource::Toml {
                self.overridden.push(field);
            }
            *source = ValueSource::Env;
        };

        if let Some(value) = read_env(env, "MOKURA_DB_BACKEND") {
            self.backend = match value.as_str() {
                "postgres" => Backend::Postgres,
                "sqlite" => Backend::Sqlite,
                _ => {
                    return Err(
                        "環境變數 MOKURA_DB_BACKEND 的值不合法（可選：postgres、sqlite）".into(),
                    );
                }
            };
            mark_override("backend", &mut self.sources.backend);
        }
        if let Some(value) = read_env(env, "MOKURA_DB_HOST") {
            self.host = value;
            mark_override("host", &mut self.sources.host);
        }
        if let Some(value) = read_env(env, "MOKURA_DB_PORT") {
            self.port = value.parse::<u16>().map_err(|_| {
                "環境變數 MOKURA_DB_PORT 不是合法的埠號（需為 0–65535 的整數）".to_owned()
            })?;
            mark_override("port", &mut self.sources.port);
        }
        if let Some(value) = read_env(env, "MOKURA_DB_NAME") {
            self.database = value;
            mark_override("database", &mut self.sources.database);
        }
        if let Some(value) = read_env(env, "MOKURA_DB_USER") {
            self.user = value;
            mark_override("user", &mut self.sources.user);
        }
        if let Some(value) = read_env(env, "MOKURA_DB_TLS") {
            self.tls = match value.as_str() {
                "verify-full" => TlsMode::VerifyFull,
                "require" => TlsMode::Require,
                "disable" => TlsMode::Disable,
                _ => {
                    return Err(
                        "環境變數 MOKURA_DB_TLS 的值不合法（可選：verify-full、require、disable）"
                            .into(),
                    );
                }
            };
            mark_override("tls", &mut self.sources.tls);
        }
        if let Some(value) = read_env(env, "MOKURA_DB_CA_FILE") {
            self.ca_file = Some(PathBuf::from(value));
            mark_override("ca_file", &mut self.sources.ca_file);
        }
        Ok(())
    }

    /// 被環境變數覆寫的設定檔欄位名稱
    pub fn overridden_fields(&self) -> &[&'static str] {
        &self.overridden
    }

    fn password_status(&self) -> (String, &'static str) {
        match self.backend {
            Backend::Sqlite => ("不使用".to_owned(), ValueSource::Default.label()),
            Backend::Postgres => {
                if self.password_file.is_some() {
                    (
                        "已設定來源（password_file）".to_owned(),
                        self.sources.password_file.label(),
                    )
                } else if !self.password_env.is_empty() {
                    (
                        format!("已設定來源（password_env = {}）", self.password_env),
                        self.sources.password_env.label(),
                    )
                } else {
                    ("未設定".to_owned(), ValueSource::Default.label())
                }
            }
        }
    }

    /// 供設定畫面顯示的唯讀資料庫設定（不含密碼內容）
    pub fn public_view(&self, data_dir: &Path) -> serde_json::Value {
        let (password_source, _) = self.password_status();
        let non_empty = |value: &str| (!value.is_empty()).then(|| value.to_owned());
        match self.backend {
            Backend::Sqlite => serde_json::json!({
                "backend": self.backend.as_str(),
                "host": serde_json::Value::Null,
                "port": serde_json::Value::Null,
                "database": serde_json::Value::Null,
                "user": serde_json::Value::Null,
                "tls": serde_json::Value::Null,
                "ca_file": serde_json::Value::Null,
                "schema_prefix": serde_json::Value::Null,
                "data_dir": data_dir.display().to_string(),
                "password_source": password_source,
            }),
            Backend::Postgres => serde_json::json!({
                "backend": self.backend.as_str(),
                "host": non_empty(&self.host),
                "port": self.port,
                "database": non_empty(&self.database),
                "user": non_empty(&self.user),
                "tls": self.tls.as_str(),
                "ca_file": self.ca_file.as_ref().map(|p| p.display().to_string()),
                "schema_prefix": non_empty(&self.schema_prefix),
                "data_dir": serde_json::Value::Null,
                "password_source": password_source,
            }),
        }
    }

    /// `mokura-server config show` 的呈現文字（不讀出、不印出密碼）
    pub fn format_show(&self) -> String {
        let text_or_unset = |value: &str| {
            if value.is_empty() {
                "(未設定)".to_owned()
            } else {
                value.to_owned()
            }
        };
        let path_or_unset = |path: &Option<PathBuf>| {
            path.as_ref()
                .map_or_else(|| "(未設定)".to_owned(), |p| p.display().to_string())
        };
        let (password_status, password_source) = self.password_status();

        let rows: [(&str, String, &str); 11] = [
            (
                "backend",
                self.backend.as_str().to_owned(),
                self.sources.backend.label(),
            ),
            ("host", text_or_unset(&self.host), self.sources.host.label()),
            ("port", self.port.to_string(), self.sources.port.label()),
            (
                "database",
                text_or_unset(&self.database),
                self.sources.database.label(),
            ),
            ("user", text_or_unset(&self.user), self.sources.user.label()),
            (
                "tls",
                self.tls.as_str().to_owned(),
                self.sources.tls.label(),
            ),
            (
                "ca_file",
                path_or_unset(&self.ca_file),
                self.sources.ca_file.label(),
            ),
            (
                "schema_prefix",
                text_or_unset(&self.schema_prefix),
                self.sources.schema_prefix.label(),
            ),
            (
                "password_env",
                text_or_unset(&self.password_env),
                self.sources.password_env.label(),
            ),
            (
                "password_file",
                path_or_unset(&self.password_file),
                self.sources.password_file.label(),
            ),
            ("password", password_status, password_source),
        ];

        let mut out = String::from("欄位\t有效值\t來源\n");
        for (name, value, source) in rows {
            out.push_str(&format!("{name}\t{value}\t{source}\n"));
        }
        out
    }

    /// PostgreSQL：讀出密碼，組成連線設定
    pub fn settings(&self) -> Result<Settings, String> {
        let password = match (&self.secret, &self.password_file) {
            (Some(secret), _) => secret.clone(),
            (None, Some(file)) => {
                let text = std::fs::read_to_string(file)
                    .map_err(|error| format!("讀不到密碼檔 {}：{error}", file.display()))?;
                Secret(text.trim_end_matches(['\r', '\n']).to_owned())
            }
            (None, None) => Secret(std::env::var(&self.password_env).map_err(|_| {
                format!(
                    "沒有資料庫密碼：請設定環境變數 {} 或 [database] password_file",
                    self.password_env
                )
            })?),
        };
        Ok(Settings {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            database: self.database.clone(),
            password,
            tls: self.tls,
            ca_file: self.ca_file.clone(),
            schema_prefix: self.schema_prefix.clone(),
        })
    }
}

fn default_database_port() -> u16 {
    5432
}

fn default_password_env() -> String {
    "MOKURA_DB_PASSWORD".into()
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GitConfig {
    /// 推送目標（Gitea）；不設就只保留本機歷程
    pub remote: Option<String>,
    /// 檢查筆記庫外部修改的間隔
    pub watch_seconds: u64,
}

impl Default for GitConfig {
    fn default() -> Self {
        Self {
            remote: None,
            watch_seconds: 5,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LimitConfig {
    pub note_bytes: usize,
    pub attachment_bytes: usize,
    pub requests_per_minute: u32,
    pub failed_logins_per_minute: u32,
    pub agent_writes_per_hour: u32,
}

impl Default for LimitConfig {
    fn default() -> Self {
        Self {
            note_bytes: 1024 * 1024,
            attachment_bytes: 10 * 1024 * 1024,
            requests_per_minute: 600,
            failed_logins_per_minute: 30,
            agent_writes_per_hour: 300,
        }
    }
}

fn default_idle_hours() -> u64 {
    72
}

fn default_session_max_days() -> u64 {
    30
}

fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8787))
}

fn parse_authority(raw: &str) -> Option<(String, Option<u16>)> {
    if raw.is_empty()
        || raw.chars().any(char::is_whitespace)
        || raw.contains(['@', '/', '\\', '?', '#'])
    {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        if host.is_empty() {
            return None;
        }
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else {
            let port_str = after.strip_prefix(':')?;
            Some(port_str.parse::<u16>().ok()?)
        };
        return Some((host.to_ascii_lowercase(), port));
    }
    let colons = raw.bytes().filter(|&b| b == b':').count();
    if colons == 1 {
        let (host, port_str) = raw.split_once(':')?;
        if host.is_empty() {
            return None;
        }
        return Some((
            host.to_ascii_lowercase(),
            Some(port_str.parse::<u16>().ok()?),
        ));
    }
    if colons > 1 {
        return raw
            .parse::<std::net::Ipv6Addr>()
            .ok()
            .map(|_| (raw.to_ascii_lowercase(), None));
    }
    Some((raw.to_ascii_lowercase(), None))
}

fn authority_matches(target: &(String, Option<u16>), allowed: &str) -> bool {
    let Some(allowed) = parse_authority(allowed) else {
        return false;
    };
    target.0 == allowed.0
        && match allowed.1 {
            Some(port) => target.1 == Some(port),
            None => true,
        }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        Self::parse_with_env(text, |_| None)
    }

    /// 解析 TOML 並以傳入的環境變數查詢函式覆寫 `[database]`，合併後才驗證（DL-080）。
    pub fn parse_with_env(
        text: &str,
        mut env: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let mut config: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        let has_db_env = DB_ENV_VARS
            .iter()
            .any(|name| read_env(&mut env, name).is_some());
        if config.database.is_none() && has_db_env {
            config.database = Some(DatabaseConfig::default());
        }
        if let Some(database) = &mut config.database {
            database.apply_env(&mut env)?;
        }
        // 部署時可不改設定檔就換資料目錄（DL-103）；相對路徑同樣以設定檔所在資料夾為準
        if let Some(value) = read_env(&mut env, "MOKURA_DATA_DIR") {
            config.data_dir = value.into();
        }
        config.validate()?;
        Ok(config)
    }

    /// 相對路徑以設定檔所在資料夾為準（來自環境變數的 `ca_file` 保持原樣）
    pub fn load(file: &Path) -> Result<Self, String> {
        Self::load_with_env(file, |name| std::env::var(name).ok())
    }

    pub fn load_with_env(
        file: &Path,
        env: impl FnMut(&str) -> Option<String>,
    ) -> Result<Self, String> {
        let text = std::fs::read_to_string(file)
            .map_err(|error| format!("讀不到設定檔 {}：{error}", file.display()))?;
        let mut config = Self::parse_with_env(&text, env)
            .map_err(|error| format!("{}：{error}", file.display()))?;
        let base = file.parent().unwrap_or(Path::new("."));
        let absolute = |path: &mut PathBuf| *path = base.join(path.as_path());
        absolute(&mut config.data_dir);
        config.vault_dir.iter_mut().for_each(absolute);
        config.log_dir.iter_mut().for_each(absolute);
        config.release_dir.iter_mut().for_each(absolute);
        if let Some(database) = &mut config.database {
            database.password_file.iter_mut().for_each(absolute);
            if database.sources.ca_file == ValueSource::Toml {
                database.ca_file.iter_mut().for_each(absolute);
            }
        }
        Ok(config)
    }

    fn validate(&self) -> Result<(), String> {
        if self.listen.ip().is_unspecified() && !self.allow_all_interfaces {
            return Err(
                "listen 是全部介面；請改填區網位址，或明確設定 allow_all_interfaces = true".into(),
            );
        }
        if self.data_dir.as_os_str().is_empty() {
            return Err("data_dir 不可空白".into());
        }
        if let Some(database) = &self.database {
            if database.has_password_key {
                return Err(
                    "[database] 不接受 password；請用 password_env 或 password_file".into(),
                );
            }
            match database.backend {
                Backend::Postgres => {
                    if database.host.is_empty()
                        || database.database.is_empty()
                        || database.user.is_empty()
                    {
                        return Err("[database] 的 host、database、user 不可空白".into());
                    }
                }
                Backend::Sqlite => {
                    // 寫了也不會用到，多半是改後端時漏刪；留著會讓人以為資料在 PostgreSQL
                    if !database.host.is_empty()
                        || !database.database.is_empty()
                        || !database.user.is_empty()
                        || database.password_file.is_some()
                        || database.ca_file.is_some()
                        || !database.schema_prefix.is_empty()
                    {
                        return Err("[database] backend = \"sqlite\" 不使用 host、database、user、password_file、ca_file、schema_prefix；請刪掉這些設定".into());
                    }
                }
            }
        }
        let limits = &self.limits;
        if limits.note_bytes == 0 || limits.requests_per_minute == 0 {
            return Err("limits 的值必須大於 0".into());
        }
        if self.session_idle_hours == 0 || self.session_max_days == 0 {
            return Err("session_idle_hours 與 session_max_days 必須大於 0".into());
        }
        for folder in &self.exclude_from_agents {
            if folder.contains('\\') {
                return Err(format!(
                    "exclude_from_agents 不可包含反斜線 `\\`，請改用 `/`: {folder:?}"
                ));
            }
            let trimmed = folder.trim_matches('/');
            if trimmed.is_empty() || trimmed != trimmed.trim() {
                return Err(format!(
                    "exclude_from_agents 項目不可空白或含頭尾空格：{folder:?}"
                ));
            }
            if mokura_core::vault::is_note(Path::new(trimmed)) {
                return Err(format!(
                    "exclude_from_agents 只支援資料夾名稱（單篇筆記請改在 front matter 設定 private: true）：{folder:?}"
                ));
            }
            if mokura_core::NotePath::parse(trimmed).is_err() {
                return Err(format!(
                    "exclude_from_agents 含不合法路徑成分（如 `..` 或 `.` 開頭）：{folder:?}"
                ));
            }
        }
        Ok(())
    }

    pub fn host_allowed(&self, raw_host: &str) -> bool {
        let Some(target) = parse_authority(raw_host) else {
            return false;
        };
        if ["localhost", "127.0.0.1", "::1"].contains(&target.0.as_str()) {
            return true;
        }
        let listen_addr = self.listen.to_string();
        if authority_matches(&target, &listen_addr) {
            return true;
        }
        if !self.listen.ip().is_unspecified()
            && authority_matches(&target, &self.listen.ip().to_string())
        {
            return true;
        }
        self.allowed_hosts
            .iter()
            .any(|allowed| authority_matches(&target, allowed))
    }

    /// 資料庫設定；TOML 與 `MOKURA_DB_*` 都沒有時不能啟動（省略 backend 不會默默改用 SQLite）
    pub fn database(&self) -> Result<Database, String> {
        let database = self
            .database
            .as_ref()
            .ok_or("設定檔缺少 [database] 段落（亦未設定 MOKURA_DB_* 環境變數）")?;
        Ok(match database.backend {
            Backend::Postgres => Database::Postgres(database.settings()?),
            Backend::Sqlite => Database::Sqlite(self.data_dir.clone()),
        })
    }

    /// `mokura-server config show` 的資料庫設定輸出（不讀出密碼）
    pub fn format_database_show(&self) -> Result<String, String> {
        let database = self
            .database
            .as_ref()
            .ok_or("設定檔缺少 [database] 段落（亦未設定 MOKURA_DB_* 環境變數）")?;
        Ok(database.format_show())
    }

    pub fn vault_dir(&self) -> PathBuf {
        self.vault_dir
            .clone()
            .unwrap_or_else(|| self.data_dir.join("vault"))
    }

    pub fn git_dir(&self) -> PathBuf {
        self.data_dir.join("git")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srv01_errors_name_the_line() {
        let error = Config::parse("data_dir = \"d\"\nlisten = \"x\"\n").unwrap_err();
        assert!(error.contains("line 2"), "{error}");
        let error = Config::parse("data_dir = \"d\"\n[git]\nremot = \"x\"\n").unwrap_err();
        assert!(error.contains("line 3"), "{error}");
        assert!(Config::parse("").is_err());
    }

    #[test]
    fn srv02_does_not_listen_everywhere_by_default() {
        let config = Config::parse("data_dir = \"d\"").unwrap();
        assert!(config.listen.ip().is_loopback());
        assert!(Config::parse("data_dir = \"d\"\nlisten = \"0.0.0.0:80\"").is_err());
        assert!(
            Config::parse("data_dir = \"d\"\nlisten = \"0.0.0.0:80\"\nallow_all_interfaces = true")
                .is_ok()
        );
    }

    /// DBM-04：密碼不可寫在設定檔；預設驗證憑證；錯誤指出哪一行。
    #[test]
    fn dbm04_database_section() {
        let base = "data_dir = \"d\"\n[database]\nhost = \"h\"\ndatabase = \"m\"\nuser = \"u\"\n";
        let database = Config::parse(base).unwrap().database.unwrap();
        assert_eq!((database.port, database.tls), (5432, TlsMode::VerifyFull));
        assert_eq!(database.password_env, "MOKURA_DB_PASSWORD");

        let refused = Config::parse(&format!("{base}password = \"hunter2\"\n")).unwrap_err();
        assert!(refused.contains("password_env") && !refused.contains("hunter2"));
        let error = Config::parse(&format!("{base}tls = \"off\"\n")).unwrap_err();
        assert!(error.contains("line 6"), "{error}");
        assert!(Config::parse(&base.replace("\"h\"", "\"\"")).is_err());
        assert_eq!(
            Config::parse(&format!("{base}tls = \"disable\"\n"))
                .unwrap()
                .database
                .unwrap()
                .tls,
            TlsMode::Disable
        );
    }

    /// DL-079：backend 省略為 postgres；sqlite 不需要連線欄位、寫了反而拒絕；缺 [database] 拒絕。
    #[test]
    fn dl103_data_dir_env_override() {
        let toml = "data_dir = \"data\"\n[database]\nbackend = \"sqlite\"\n";
        let with = |value: &'static str| {
            Config::parse_with_env(toml, move |name| {
                (name == "MOKURA_DATA_DIR").then(|| value.to_owned())
            })
            .unwrap()
        };
        assert_eq!(with("elsewhere").data_dir, PathBuf::from("elsewhere"));
        // 空字串視為未設定
        assert_eq!(with("").data_dir, PathBuf::from("data"));
    }

    #[test]
    fn dl079_backend_selection() {
        let base = "data_dir = \"d\"\n[database]\nhost = \"h\"\ndatabase = \"m\"\nuser = \"u\"\n";
        let config = Config::parse(base).unwrap();
        assert_eq!(config.database.as_ref().unwrap().backend, Backend::Postgres);
        let explicit = Config::parse(&format!("{base}backend = \"postgres\"\n")).unwrap();
        assert_eq!(explicit.database.unwrap().backend, Backend::Postgres);

        let sqlite = Config::parse("data_dir = \"d\"\n[database]\nbackend = \"sqlite\"\n").unwrap();
        match sqlite.database().unwrap() {
            Database::Sqlite(dir) => assert_eq!(dir, PathBuf::from("d")),
            Database::Postgres(_) => panic!("應為 SQLite"),
        }
        // 密碼環境變數沒設也能用
        assert!(sqlite.database.unwrap().password_file.is_none());

        let mixed = Config::parse(&format!("{base}backend = \"sqlite\"\n")).unwrap_err();
        assert!(mixed.contains("sqlite"), "{mixed}");
        let error =
            Config::parse("data_dir = \"d\"\n[database]\nbackend = \"mysql\"\n").unwrap_err();
        assert!(error.contains("line 3"), "{error}");
        assert!(
            Config::parse("data_dir = \"d\"\n[database]\n")
                .unwrap_err()
                .contains("host")
        );
        let missing = Config::parse("data_dir = \"d\"\n")
            .unwrap()
            .database()
            .unwrap_err();
        assert!(missing.contains("[database]"), "{missing}");
    }

    /// DBM-04：密碼來自檔案或環境變數。
    #[test]
    fn dbm04_password_sources() {
        let dir = std::env::temp_dir().join(format!("mokura-secret-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pw"), "from-file\n").unwrap();
        let file = dir.join("mokura.toml");
        let base = "data_dir = \"d\"\n[database]\nhost = \"h\"\ndatabase = \"m\"\nuser = \"u\"\n";
        std::fs::write(&file, format!("{base}password_file = \"pw\"\n")).unwrap();
        let config = Config::load(&file).unwrap();
        assert_eq!(
            config.database.unwrap().settings().unwrap().password.0,
            "from-file"
        );

        let missing = format!("{base}password_env = \"MOKURA_TEST_UNSET_VARIABLE\"\n");
        let error = Config::parse(&missing)
            .unwrap()
            .database
            .unwrap()
            .settings()
            .unwrap_err();
        assert!(error.contains("MOKURA_TEST_UNSET_VARIABLE"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 範例設定檔必須能載入
    #[test]
    fn srv08_example_config_parses() {
        Config::parse(include_str!("../../../deploy/mokura.example.toml")).unwrap();
    }

    /// DL-065：範例 nginx 保留 Host、覆寫 X-Real-IP，照它開頭寫的設定可以通過白名單
    #[test]
    fn t34_nginx_example_matches_config() {
        let nginx = include_str!("../../../deploy/nginx-mokura.conf.example");
        let directive = |name: &str| {
            nginx
                .lines()
                .map(str::trim)
                .find_map(|line| line.strip_prefix(name)?.strip_suffix(';'))
                .unwrap_or_else(|| panic!("缺少 {name}"))
                .trim()
        };
        assert_eq!(directive("proxy_set_header Host "), "$http_host");
        assert_eq!(directive("proxy_set_header X-Real-IP "), "$remote_addr");

        let settings: String = ["listen", "allowed_hosts", "trusted_proxies"]
            .iter()
            .map(|key| {
                let line = nginx
                    .lines()
                    .find_map(|line| line.strip_prefix("#   ")?.strip_prefix(key))
                    .unwrap_or_else(|| panic!("範例開頭缺少 {key}"));
                // 說明文字接在值後面，用兩個空格分開
                let (value, _) = line.split_once("  ").unwrap_or((line, ""));
                format!("{key}{value}\n")
            })
            .collect();
        let config = Config::parse(&format!("data_dir = \"d\"\n{settings}")).unwrap();
        for name in directive("server_name ").split_whitespace() {
            assert!(
                config.allowed_hosts.iter().any(|host| host == name),
                "{name}"
            );
        }
        assert_eq!(
            directive("proxy_pass "),
            format!("http://{}", config.listen)
        );
        assert_eq!(config.trusted_proxies, [config.listen.ip()]);
    }

    /// L2：exclude_from_agents 含有反斜線、單檔路徑、空白或穿越必須在啟動時拒絕。
    #[test]
    fn l2_rejects_invalid_exclude_from_agents() {
        for bad in [
            "[\"\"]",
            "[\"   \"]",
            "[\"日記\\\\私密\"]",
            "[\"秘密.md\"]",
            "[\"../秘密\"]",
            "[\".hidden\"]",
        ] {
            let text = format!("data_dir = \"d\"\nexclude_from_agents = {bad}\n");
            assert!(Config::parse(&text).is_err(), "{bad}");
        }
        assert!(
            Config::parse("data_dir = \"d\"\nexclude_from_agents = [\"日記\", \"工作/私人/\"]\n")
                .is_ok()
        );
    }

    /// M6：Host 白名單應允許本機位址、監聽介面與明確設定之域名，並拒絕未知網域。
    #[test]
    fn m6_host_whitelist_blocks_rebinding() {
        let config = Config::parse(
            "data_dir = \"d\"\nallowed_hosts = [\"mokura.lan\", \"custom.lan:8443\"]\n",
        )
        .unwrap();
        for ok in [
            "localhost",
            "localhost:8787",
            "127.0.0.1:12345",
            "[::1]:8787",
            "mokura.lan",
            "MOKURA.LAN:443",
            "custom.lan:8443",
        ] {
            assert!(config.host_allowed(ok), "{ok}");
        }
        for bad in [
            "",
            "evil.example",
            "evil.example:8787",
            "custom.lan:80",
            "user@mokura.lan",
            "mokura.lan/path",
        ] {
            assert!(!config.host_allowed(bad), "{bad}");
        }
    }

    /// DL-080：環境變數覆寫優先順序、合併後驗證、空字串視為未設定、不回顯不合法值、`config show` 不讀密碼。
    #[test]
    fn dl080_env_overrides_and_config_show() {
        use std::collections::HashMap;
        fn map_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        }

        // 1. 優先順序：env > TOML > 預設；僅記錄被覆寫的 TOML 欄位名稱
        let toml = "data_dir = \"d\"\n[database]\nhost = \"toml.lan\"\nport = 5432\n\
                    database = \"toml_db\"\nuser = \"toml_user\"\ntls = \"require\"\n";
        let env = map_of(&[
            ("MOKURA_DB_HOST", "env.lan"),
            ("MOKURA_DB_PORT", "6543"),
            ("MOKURA_DB_TLS", "verify-full"),
            ("MOKURA_DB_CA_FILE", "/etc/ssl/db.crt"),
            // 空字串視為未設定，不蓋掉 TOML
            ("MOKURA_DB_NAME", ""),
            ("MOKURA_DB_BACKEND", ""),
        ]);
        let config = Config::parse_with_env(toml, |k| env.get(k).cloned()).unwrap();
        let db = config.database.as_ref().unwrap();
        assert_eq!(db.backend, Backend::Postgres);
        assert_eq!(db.host, "env.lan");
        assert_eq!(db.port, 6543);
        assert_eq!(db.database, "toml_db");
        assert_eq!(db.user, "toml_user");
        assert_eq!(db.tls, TlsMode::VerifyFull);
        assert_eq!(db.ca_file.as_deref(), Some(Path::new("/etc/ssl/db.crt")));
        assert_eq!(db.sources.backend, ValueSource::Default);
        assert_eq!(db.sources.host, ValueSource::Env);
        assert_eq!(db.sources.port, ValueSource::Env);
        assert_eq!(db.sources.database, ValueSource::Toml);
        assert_eq!(db.sources.user, ValueSource::Toml);
        assert_eq!(db.sources.tls, ValueSource::Env);
        assert_eq!(db.sources.ca_file, ValueSource::Env);
        assert_eq!(db.overridden_fields(), &["host", "port", "tls"]);

        // 2. TOML 沒有 [database]：環境變數足夠時可啟動，兩邊都沒有或不足則拒絕
        let only_sqlite = map_of(&[("MOKURA_DB_BACKEND", "sqlite")]);
        let cfg =
            Config::parse_with_env("data_dir = \"d\"\n", |k| only_sqlite.get(k).cloned()).unwrap();
        assert!(matches!(cfg.database().unwrap(), Database::Sqlite(_)));

        let only_pg = map_of(&[
            ("MOKURA_DB_HOST", "pg.lan"),
            ("MOKURA_DB_NAME", "mokuradb"),
            ("MOKURA_DB_USER", "mokurauser"),
        ]);
        let cfg =
            Config::parse_with_env("data_dir = \"d\"\n", |k| only_pg.get(k).cloned()).unwrap();
        let db = cfg.database.as_ref().unwrap();
        assert_eq!(db.backend, Backend::Postgres);
        assert_eq!(db.sources.backend, ValueSource::Default);
        assert!(db.overridden_fields().is_empty());

        let incomplete = map_of(&[("MOKURA_DB_HOST", "pg.lan")]);
        assert!(
            Config::parse_with_env("data_dir = \"d\"\n", |k| incomplete.get(k).cloned())
                .unwrap_err()
                .contains("host")
        );

        let empty_only = map_of(&[("MOKURA_DB_BACKEND", ""), ("MOKURA_DB_HOST", "")]);
        let missing = Config::parse_with_env("data_dir = \"d\"\n", |k| empty_only.get(k).cloned())
            .unwrap()
            .database()
            .unwrap_err();
        assert!(missing.contains("[database]"), "{missing}");

        // 3. 合併後才驗證（DL-079 規則不變）
        let mixed = map_of(&[("MOKURA_DB_HOST", "db.lan")]);
        assert!(
            Config::parse_with_env(
                "data_dir = \"d\"\n[database]\nbackend = \"sqlite\"\n",
                |k| { mixed.get(k).cloned() }
            )
            .unwrap_err()
            .contains("sqlite")
        );
        let switch_to_sqlite = map_of(&[("MOKURA_DB_BACKEND", "sqlite")]);
        assert!(
            Config::parse_with_env(toml, |k| switch_to_sqlite.get(k).cloned())
                .unwrap_err()
                .contains("sqlite")
        );
        let switch_to_pg = map_of(&[
            ("MOKURA_DB_BACKEND", "postgres"),
            ("MOKURA_DB_HOST", "pg.lan"),
            ("MOKURA_DB_NAME", "mokuradb"),
            ("MOKURA_DB_USER", "mokurauser"),
        ]);
        let switched = Config::parse_with_env(
            "data_dir = \"d\"\n[database]\nbackend = \"sqlite\"\n",
            |k| switch_to_pg.get(k).cloned(),
        )
        .unwrap();
        assert_eq!(
            switched.database.as_ref().unwrap().backend,
            Backend::Postgres
        );
        assert_eq!(
            switched.database.as_ref().unwrap().overridden_fields(),
            &["backend"]
        );

        // 4. 不合法值指出變數名且不回顯內容
        for (var, bad_val) in [
            ("MOKURA_DB_BACKEND", "secret-bad-backend-xyz"),
            ("MOKURA_DB_PORT", "secret-bad-port-xyz"),
            ("MOKURA_DB_TLS", "secret-bad-tls-xyz"),
        ] {
            let bad = map_of(&[(var, bad_val)]);
            let err =
                Config::parse_with_env("data_dir = \"d\"\n", |k| bad.get(k).cloned()).unwrap_err();
            assert!(err.contains(var), "{err}");
            assert!(!err.contains(bad_val), "{err}");
        }

        // 5. ca_file 相對路徑：TOML 依設定檔資料夾，環境變數保持原樣；config show 不讀出密碼
        let dir = std::env::temp_dir().join(format!("mokura-dl080-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("pw"), "super-secret-pw-123\n").unwrap();
        let file = dir.join("mokura.toml");
        std::fs::write(
            &file,
            "data_dir = \"d\"\n[database]\nhost = \"h\"\ndatabase = \"m\"\nuser = \"u\"\n\
             password_file = \"pw\"\nca_file = \"toml-ca.crt\"\n",
        )
        .unwrap();
        let loaded_toml_ca = Config::load_with_env(&file, |_| None).unwrap();
        assert_eq!(
            loaded_toml_ca.database.as_ref().unwrap().ca_file.as_deref(),
            Some(dir.join("toml-ca.crt").as_path())
        );
        let env_ca = map_of(&[
            ("MOKURA_DB_HOST", "env.lan"),
            ("MOKURA_DB_CA_FILE", "env-ca.crt"),
        ]);
        let loaded_env_ca = Config::load_with_env(&file, |k| env_ca.get(k).cloned()).unwrap();
        assert_eq!(
            loaded_env_ca.database.as_ref().unwrap().ca_file.as_deref(),
            Some(Path::new("env-ca.crt"))
        );
        let shown = loaded_env_ca.format_database_show().unwrap();
        assert!(shown.contains("host\tenv.lan\tenv"), "{shown}");
        assert!(shown.contains("database\tm\t檔案"), "{shown}");
        assert!(shown.contains("port\t5432\t預設"), "{shown}");
        assert!(
            shown.contains("password\t已設定來源（password_file）\t檔案"),
            "{shown}"
        );
        assert!(!shown.contains("super-secret-pw-123"), "{shown}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dl096_default_agent_writes_per_hour_is_300() {
        let config = Config::parse("data_dir = \"d\"\n[database]\nbackend = \"sqlite\"\n").unwrap();
        assert_eq!(config.limits.agent_writes_per_hour, 300);
    }
}
