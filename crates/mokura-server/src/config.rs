//! TOML 設定（SRV-01、SRV-02、N9）。寫錯就拒絕啟動，並指出是哪一行。

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::db::{Secret, Settings, TlsMode};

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
    /// PostgreSQL 相容資料庫（DL-053、DL-054）
    pub database: Option<DatabaseConfig>,
    #[serde(default)]
    pub git: GitConfig,
    #[serde(default)]
    pub limits: LimitConfig,
}

/// `[database]`（DBM-04）。密碼不寫在設定檔裡。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    pub host: String,
    #[serde(default = "default_database_port")]
    pub port: u16,
    pub database: String,
    pub user: String,
    /// 從這個環境變數讀密碼
    #[serde(default = "default_password_env")]
    pub password_env: String,
    /// 或從這個檔案讀（設定後優先於環境變數）
    pub password_file: Option<PathBuf>,
    #[serde(default)]
    pub tls: TlsMode,
    /// 伺服器憑證的 CA（PEM）；系統已信任時不需要
    pub ca_file: Option<PathBuf>,
    /// 加在 `app_state`、`search` 前面；同一個資料庫放多個服務時才需要
    #[serde(default)]
    pub schema_prefix: String,
    /// 出現就拒絕啟動
    password: Option<serde::de::IgnoredAny>,
    /// 程式直接帶入的密碼（測試用），不從設定檔讀
    #[serde(skip)]
    secret: Option<Secret>,
}

impl From<Settings> for DatabaseConfig {
    fn from(settings: Settings) -> Self {
        Self {
            host: settings.host,
            port: settings.port,
            database: settings.database,
            user: settings.user,
            password_env: default_password_env(),
            password_file: None,
            tls: settings.tls,
            ca_file: settings.ca_file,
            schema_prefix: settings.schema_prefix,
            password: None,
            secret: Some(settings.password),
        }
    }
}

impl DatabaseConfig {
    /// 讀出密碼，組成連線設定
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
            agent_writes_per_hour: 60,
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
        let config: Self = toml::from_str(text).map_err(|error| error.to_string())?;
        config.validate()?;
        Ok(config)
    }

    /// 相對路徑以設定檔所在資料夾為準
    pub fn load(file: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(file)
            .map_err(|error| format!("讀不到設定檔 {}：{error}", file.display()))?;
        let mut config =
            Self::parse(&text).map_err(|error| format!("{}：{error}", file.display()))?;
        let base = file.parent().unwrap_or(Path::new("."));
        let absolute = |path: &mut PathBuf| *path = base.join(path.as_path());
        absolute(&mut config.data_dir);
        config.vault_dir.iter_mut().for_each(absolute);
        config.log_dir.iter_mut().for_each(absolute);
        config.release_dir.iter_mut().for_each(absolute);
        if let Some(database) = &mut config.database {
            database.password_file.iter_mut().for_each(absolute);
            database.ca_file.iter_mut().for_each(absolute);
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
            if database.password.is_some() {
                return Err(
                    "[database] 不接受 password；請用 password_env 或 password_file".into(),
                );
            }
            if database.host.is_empty() || database.database.is_empty() || database.user.is_empty()
            {
                return Err("[database] 的 host、database、user 不可空白".into());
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

    /// 資料庫連線設定；沒有 `[database]` 就不能啟動
    pub fn database_settings(&self) -> Result<Settings, String> {
        self.database
            .as_ref()
            .ok_or("設定檔缺少 [database] 段落")?
            .settings()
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
}
