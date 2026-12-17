//! 資料庫連線（DBM-02..04、DL-056、DL-079）。後端是 PostgreSQL 或 SQLite，由設定選擇；
//! 狀態與索引各持一條同步連線。
//!
//! 只能在阻塞執行緒使用：PostgreSQL 的同步用戶端在非同步函式裡連線或查詢會 panic；
//! SQLite 的檔案操作也會卡住非同步執行緒。

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use postgres::config::SslMode;
use postgres::{Client, Config, NoTls};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls_pki_types::pem::PemObject as _;
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::Deserialize;

use crate::error::{Error, Result};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 連線閒置超過這麼久，使用前先確認還通（資料庫重啟後第一個請求不必失敗）
const IDLE_CHECK: Duration = Duration::from_secs(5);
const PING_TIMEOUT: Duration = Duration::from_secs(5);
/// 單一敘述的上限；全量重建是分批寫入，不會超過
const STATEMENT_TIMEOUT_MS: u32 = 60_000;

/// `[database] backend`（DL-079）。省略時是 PostgreSQL，既有設定檔不必改。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Postgres,
    /// 狀態與索引放在 `data_dir` 的檔案裡；只供單一服務端程序使用
    Sqlite,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Sqlite => "sqlite",
        }
    }
}

/// 解析完成、可以連線的資料庫設定
#[derive(Debug, Clone)]
pub enum Database {
    Postgres(Settings),
    /// 放 `app_state.db` 與 `search.db` 的資料夾（`data_dir`）
    Sqlite(PathBuf),
}

impl Database {
    pub fn backend(&self) -> Backend {
        match self {
            Self::Postgres(_) => Backend::Postgres,
            Self::Sqlite(_) => Backend::Sqlite,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TlsMode {
    /// 加密並驗證憑證與主機名稱
    #[default]
    VerifyFull,
    /// 加密但不驗證憑證
    Require,
    /// 明文；只在明確指定時使用
    Disable,
}

impl TlsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::VerifyFull => "verify-full",
            Self::Require => "require",
            Self::Disable => "disable",
        }
    }
}

/// 不會出現在 `Debug` 輸出的密碼
#[derive(Clone, Default)]
pub struct Secret(pub String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

/// 僅用於判斷是否為本機迴路位址，避免對非本機明文或無憑證驗證連線漏發警告（H1）。
pub fn is_local_host(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// 若連往非本機資料庫且未啟用完整憑證驗證，回傳不含主機與帳密的警示訊息。
pub fn tls_warning(settings: &Settings) -> Option<&'static str> {
    if !is_local_host(&settings.host) && settings.tls != TlsMode::VerifyFull {
        Some(
            "連線到非本機資料庫但未驗證伺服器憑證；區網或跨主機部署建議設定 tls = \"verify-full\" 與 ca_file",
        )
    } else {
        None
    }
}

/// 連線所需的一切
#[derive(Debug, Clone)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
    pub password: Secret,
    pub tls: TlsMode,
    pub ca_file: Option<PathBuf>,
    /// 加在 schema 名稱前面；正式服務留空，測試用來互相隔離
    pub schema_prefix: String,
}

impl Settings {
    /// `schema_prefix` 加上 `name`；只允許小寫英數與底線，才能直接寫進 SQL
    pub fn schema(&self, name: &str) -> Result<String> {
        let schema = format!("{}{name}", self.schema_prefix);
        let valid = !schema.is_empty()
            && schema.len() <= 63
            && schema.starts_with(|c: char| c.is_ascii_lowercase())
            && schema
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !valid {
            return Err(Error::invalid("schema 名稱限小寫英數與底線"));
        }
        Ok(schema)
    }

    /// 連上資料庫，`search_path` 指到 `schema`。錯誤是給主機管理者看的完整原因
    /// （含主機位置），不可原樣回給 API 呼叫者。
    pub fn connect(&self, schema: &str) -> std::result::Result<Client, String> {
        let mut config = Config::new();
        config
            .host(&self.host)
            .port(self.port)
            .user(&self.user)
            .dbname(&self.database)
            .password(&self.password.0)
            .application_name("mokura-server")
            .connect_timeout(CONNECT_TIMEOUT)
            // 網路中斷時不要卡到系統預設的十幾分鐘（Linux 有效）
            .tcp_user_timeout(Duration::from_secs(30))
            .keepalives_idle(Duration::from_secs(60))
            // JIT 對這裡的短查詢只增加延遲
            .options(&format!(
                "-c search_path={schema} -c statement_timeout={STATEMENT_TIMEOUT_MS} -c jit=off"
            ));
        let connected = match self.tls {
            TlsMode::Disable => config.ssl_mode(SslMode::Disable).connect(NoTls),
            mode => config.ssl_mode(SslMode::Require).connect(
                tokio_postgres_rustls::MakeRustlsConnect::new(
                    self.tls_config(mode).map_err(|error| error.message)?,
                ),
            ),
        };
        connected.map_err(|error| {
            // 驅動的訊息不含密碼
            let cause = std::error::Error::source(&error)
                .map(|source| format!("：{source}"))
                .unwrap_or_default();
            let hint = if cause.contains("certificate") {
                "伺服器憑證驗證失敗：請在 [database] ca_file 指定簽發它的 CA 憑證"
            } else if error.code().is_some() {
                "請檢查 [database] 的 user、database 與密碼（password_file 或 password_env 指定的環境變數）"
            } else {
                "請檢查 [database] 的 host、port 與 tls，以及資料庫是否在執行"
            };
            format!(
                "連不上資料庫 {}:{}/{}（{error}{cause}）。{hint}",
                self.host, self.port, self.database
            )
        })
    }

    fn tls_config(&self, mode: TlsMode) -> Result<rustls::ClientConfig> {
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(Error::internal)?;
        if mode == TlsMode::Require {
            return Ok(builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
                .with_no_client_auth());
        }
        let mut roots = rustls::RootCertStore::empty();
        for certificate in rustls_native_certs::load_native_certs().certs {
            // 系統儲存區裡有解不開的憑證時略過
            let _ = roots.add(certificate);
        }
        if let Some(file) = &self.ca_file {
            let unreadable = || Error::invalid(format!("讀不到 CA 憑證 {}", file.display()));
            let certificates: Vec<_> = CertificateDer::pem_file_iter(file)
                .map_err(|_| unreadable())?
                .collect::<std::result::Result<_, _>>()
                .map_err(|_| unreadable())?;
            if certificates.is_empty() {
                return Err(unreadable());
            }
            for certificate in certificates {
                roots.add(certificate).map_err(|_| unreadable())?;
            }
        }
        Ok(builder.with_root_certificates(roots).with_no_client_auth())
    }
}

/// `tls = "require"`：只加密，不檢查對方是誰
#[derive(Debug)]
struct NoVerify(Arc<CryptoProvider>);

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            certificate,
            signature,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// 一條固定指向某個 schema 的連線；斷線後下次使用時重連
pub struct Db {
    settings: Settings,
    schema: String,
    client: Option<Client>,
    used: Instant,
}

impl Db {
    /// 立刻連線，設定有錯在啟動時就知道
    pub fn open(settings: &Settings, name: &str) -> Result<Self> {
        let schema = settings.schema(name)?;
        // 啟動與管理指令要看得到完整原因
        let client = settings.connect(&schema).map_err(|detail| {
            let mut error = Error::invalid(detail);
            // 不是參數寫錯，通用提示會誤導
            error.hint = "修正設定或資料庫後重新啟動".into();
            error
        })?;
        Ok(Self {
            settings: settings.clone(),
            schema,
            client: Some(client),
            used: Instant::now(),
        })
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }

    pub fn client(&mut self) -> Result<&mut Client> {
        let idle = self.used.elapsed() >= IDLE_CHECK;
        if self.client.as_mut().is_some_and(|client| {
            client.is_closed() || (idle && client.is_valid(PING_TIMEOUT).is_err())
        }) {
            close(self.client.take());
        }
        self.used = Instant::now();
        let client = match self.client.take() {
            Some(client) => client,
            None => self
                .settings
                .connect(&self.schema)
                .map_err(Error::internal)?,
        };
        Ok(self.client.insert(client))
    }

    /// 健康檢查：來回一次。失敗就丟掉這條連線，下次使用時重連。
    pub fn ping(&mut self) -> Result<()> {
        let result = self.client()?.query_one("SELECT 1", &[]).map(drop);
        if result.is_err() {
            close(self.client.take());
        }
        Ok(result?)
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        close(self.client.take());
    }
}

/// 同步用戶端在非同步環境裡丟棄會 panic，移到一般執行緒關閉
fn close(client: Option<Client>) {
    let Some(client) = client else {
        return;
    };
    if tokio::runtime::Handle::try_current().is_ok() {
        let _ = std::thread::spawn(move || drop(client)).join();
    }
}

/// 建立 schema 並依序執行尚未跑過的遷移（DBM-09）。`migrations` 只能在尾端新增。
///
/// 整個過程在一個交易裡，並用 advisory lock 排隊：兩個程序同時啟動只會遷移一次，
/// 中途失敗則全部退回。
pub fn migrate(db: &mut Db, migrations: &[&str]) -> Result<()> {
    let schema = db.schema().to_owned();
    let mut transaction = db.client()?.transaction()?;
    transaction.execute(
        "SELECT pg_advisory_xact_lock(hashtext($1::text))",
        &[&format!("mokura:migrate:{schema}")],
    )?;
    transaction.batch_execute(&format!(
        "CREATE SCHEMA IF NOT EXISTS {schema};
         CREATE TABLE IF NOT EXISTS schema_version(version int NOT NULL);"
    ))?;
    let version: i32 = transaction
        .query_one("SELECT coalesce(max(version), 0) FROM schema_version", &[])?
        .get(0);
    let version = usize::try_from(version).unwrap_or(0);
    if version > migrations.len() {
        return Err(Error::invalid(format!(
            "資料庫的 {schema} 是較新版本建立的，請升級服務端"
        )));
    }
    if version < migrations.len() {
        for sql in &migrations[version..] {
            transaction.batch_execute(sql)?;
        }
        transaction.execute("DELETE FROM schema_version", &[])?;
        let latest = i32::try_from(migrations.len()).map_err(Error::internal)?;
        transaction.execute(
            "INSERT INTO schema_version(version) VALUES ($1)",
            &[&latest],
        )?;
    }
    transaction.commit()?;
    Ok(())
}

/// 目前套用到第幾版；還沒建立過是 0
pub fn schema_version(db: &mut Db) -> Result<usize> {
    let table = format!("{}.schema_version", db.schema());
    let client = db.client()?;
    let exists: bool = client
        .query_one("SELECT to_regclass($1::text) IS NOT NULL", &[&table])?
        .get(0);
    if !exists {
        return Ok(0);
    }
    let version: i32 = client
        .query_one(
            &format!("SELECT coalesce(max(version), 0) FROM {table}"),
            &[],
        )?
        .get(0);
    Ok(usize::try_from(version).unwrap_or(0))
}

/// SQLite 的鎖等待上限：主機上的管理指令與服務同時寫入時排隊
const SQLITE_BUSY: Duration = Duration::from_secs(10);

/// 服務端兩個 SQLite 檔（`app_state.db`、`search.db`）共用的標準化開啟與檢查控制代碼（DL-079）
pub struct SqliteFile<T> {
    inner: T,
    file: PathBuf,
}

impl<T> std::ops::Deref for SqliteFile<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T> std::ops::DerefMut for SqliteFile<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl<T> SqliteFile<T> {
    /// 以標準化設定開啟 SQLite 檔並執行初始化／遷移，結束後再次收緊主檔與 `-wal`、`-shm` 權限。
    pub fn open_with(
        file: PathBuf,
        init: impl FnOnce(rusqlite::Connection) -> Result<T>,
    ) -> Result<Self> {
        let connection = open_sqlite(&file)?;
        let inner = init(connection)?;
        tighten_sqlite_permissions(&file)?;
        Ok(Self { inner, file })
    }

    /// 確保主檔與 `-wal`、`-shm` 在 Unix 上為 0600
    pub fn tighten_permissions(&self) -> Result<()> {
        tighten_sqlite_permissions(&self.file)
    }

    /// 實際讀取磁碟上的資料庫檔與指定資料表，確認檔案存在且未損壞
    pub fn ping(&self, connection: &rusqlite::Connection, table: &str) -> Result<()> {
        ping_sqlite(connection, &self.file, table)
    }

    pub fn file(&self) -> &Path {
        &self.file
    }
}

fn sqlite_sidecar_paths(file: &Path) -> [PathBuf; 3] {
    let mut wal = file.as_os_str().to_os_string();
    wal.push("-wal");
    let mut shm = file.as_os_str().to_os_string();
    shm.push("-shm");
    [file.to_path_buf(), PathBuf::from(wal), PathBuf::from(shm)]
}

/// Unix 上將 SQLite 主檔與 `-wal`、`-shm` 設為 0600（含既有檔案）。
/// 狀態庫含密碼與 token 雜湊，索引含筆記標題與搜尋詞，皆不可讓同機其他帳號讀取。
pub fn tighten_sqlite_permissions(file: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::Permissions::from_mode(0o600);
        for candidate in sqlite_sidecar_paths(file) {
            match std::fs::metadata(&candidate) {
                Ok(meta) if meta.is_file() => {
                    std::fs::set_permissions(&candidate, mode.clone())?;
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

/// 實際讀取 SQLite 資料庫檔與資料表，避免只跑 `SELECT 1` 或只看記憶體快取（DL-079）。
/// 用 `LIMIT 1` 只讀表頭與首頁，不做全庫掃描；檔案不見或損壞時回報錯誤。
pub fn ping_sqlite(connection: &rusqlite::Connection, file: &Path, table: &str) -> Result<()> {
    use rusqlite::{OpenFlags, OptionalExtension as _};
    if table.is_empty() || !table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(Error::invalid("不合法的資料表名稱"));
    }
    let sql = format!("SELECT * FROM {table} LIMIT 1");
    connection.query_row(&sql, [], |_| Ok(())).optional()?;
    let probe = rusqlite::Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    probe.busy_timeout(SQLITE_BUSY)?;
    probe.query_row(&sql, [], |_| Ok(())).optional()?;
    Ok(())
}

/// 開啟（必要時建立）SQLite 檔案：WAL、等鎖、外鍵檢查。主檔與 `-wal`、`-shm` 只有擁有者可讀寫。
pub fn open_sqlite(file: &Path) -> Result<rusqlite::Connection> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    if !file.exists() {
        use std::os::unix::fs::OpenOptionsExt as _;
        // 新建時直接以 0600 建立，避免出現較寬權限的空窗
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(file)
        {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    // 既有的主檔與 -wal／-shm 開啟時就先收緊權限
    tighten_sqlite_permissions(file)?;
    let connection = rusqlite::Connection::open(file).map_err(|error| {
        let mut error = Error::invalid(format!("開不了資料庫檔 {}：{error}", file.display()));
        error.hint = "檢查 data_dir 是否存在且可寫".into();
        error
    })?;
    connection.busy_timeout(SQLITE_BUSY)?;
    connection.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    connection.execute_batch("PRAGMA foreign_keys = ON; PRAGMA synchronous = NORMAL;")?;
    // PRAGMA 可能剛建立 -shm，再收緊一次
    tighten_sqlite_permissions(file)?;
    Ok(connection)
}

/// SQLite 版的 [`migrate`]：同樣的 `schema_version` 表與版本號，備份才能跨後端還原。
/// `BEGIN IMMEDIATE` 讓同時啟動的程序排隊，中途失敗全部退回。
pub fn migrate_sqlite(connection: &mut rusqlite::Connection, migrations: &[&str]) -> Result<()> {
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    transaction
        .execute_batch("CREATE TABLE IF NOT EXISTS schema_version(version INTEGER NOT NULL);")?;
    let version: i64 = transaction.query_row(
        "SELECT coalesce(max(version), 0) FROM schema_version",
        [],
        |row| row.get(0),
    )?;
    let version = usize::try_from(version).unwrap_or(0);
    if version > migrations.len() {
        return Err(Error::invalid("資料庫檔是較新版本建立的，請升級服務端"));
    }
    if version < migrations.len() {
        for sql in &migrations[version..] {
            transaction.execute_batch(sql)?;
        }
        transaction.execute("DELETE FROM schema_version", [])?;
        let latest = i64::try_from(migrations.len()).map_err(Error::internal)?;
        transaction.execute("INSERT INTO schema_version(version) VALUES (?1)", [latest])?;
    }
    transaction.commit()?;
    Ok(())
}

/// SQLite 版的 [`schema_version`]
pub fn sqlite_schema_version(connection: &rusqlite::Connection) -> Result<usize> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_version')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    let version: i64 = connection.query_row(
        "SELECT coalesce(max(version), 0) FROM schema_version",
        [],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(version).unwrap_or(0))
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(error.to_string())
    }
}

impl From<postgres::Error> for Error {
    fn from(error: postgres::Error) -> Self {
        // 驅動的 Display 只有「db error」，原因在 source
        let cause = std::error::Error::source(&error)
            .map(|source| format!("：{source}"))
            .unwrap_or_default();
        Self::internal(format!("{error}{cause}"))
    }
}

/// 測試用：每組測試一個 schema 前綴，結束後刪掉（DBM-03）。
/// `MOKURA_TEST_BACKEND=sqlite` 時改用 SQLite，不需要 `TEST_DATABASE_URL`（DL-079）。
pub mod testing {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{Backend, Database, Secret, Settings, TlsMode};

    pub const URL_VARIABLE: &str = "TEST_DATABASE_URL";
    pub const BACKEND_VARIABLE: &str = "MOKURA_TEST_BACKEND";

    /// 這一輪測試用哪個後端；沒設定是 PostgreSQL
    pub fn backend() -> Backend {
        match std::env::var(BACKEND_VARIABLE).as_deref() {
            Ok("sqlite") => Backend::Sqlite,
            Ok("postgres" | "") | Err(_) => Backend::Postgres,
            Ok(other) => panic!("{BACKEND_VARIABLE} 只能是 sqlite 或 postgres，不是 {other}"),
        }
    }

    /// 只對 PostgreSQL 有意義的測試（連線、schema、網路中斷）在 SQLite 那一輪略過
    pub fn skip_unless_postgres(name: &str) -> bool {
        let skip = backend() == Backend::Sqlite;
        if skip {
            eprintln!("{name}：只適用 PostgreSQL，SQLite 這一輪略過");
        }
        skip
    }

    /// 是否另有可用的 PostgreSQL 測試資料庫（跨後端測試用）
    pub fn postgres_available() -> bool {
        parse(std::env::var(URL_VARIABLE).ok()).is_ok()
    }

    /// 給測試服務的 `[database]`：依這一輪的後端。SQLite 的檔案放在服務的 `data_dir`。
    pub fn database(dir: &Path) -> crate::config::DatabaseConfig {
        match backend() {
            Backend::Sqlite => crate::config::DatabaseConfig::sqlite(),
            Backend::Postgres => for_directory(dir).into(),
        }
    }

    /// 一組隔離的資料庫：PostgreSQL 是一組 schema，SQLite 是一個暫存資料夾。丟棄時刪除。
    pub struct Fixture {
        pub database: Database,
        dir: PathBuf,
        _schemas: Option<Schemas>,
    }

    impl Fixture {
        /// 這一輪的後端
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            Self::with(backend())
        }

        pub fn with(backend: Backend) -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "mokura-db-{}-{}-{}",
                crate::state::now(),
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建立測試資料夾");
            let (database, schemas) = match backend {
                Backend::Sqlite => (Database::Sqlite(dir.join("db")), None),
                Backend::Postgres => {
                    let schemas = Schemas::new();
                    (Database::Postgres(schemas.0.clone()), Some(schemas))
                }
            };
            Self {
                database,
                dir,
                _schemas: schemas,
            }
        }

        /// 這組測試的暫存資料夾（放備份等）
        pub fn dir(&self) -> &Path {
            &self.dir
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    /// 這麼久以前留下的測試 schema 視為前次中斷的殘留
    const STALE_SECONDS: i64 = 3600;

    /// 解析 `TEST_DATABASE_URL`。沒設定、指到不是 `_test` 結尾的資料庫都回報錯誤。
    pub fn parse(url: Option<String>) -> Result<Settings, String> {
        let url = url.filter(|url| !url.is_empty()).ok_or_else(|| {
            format!("測試需要 PostgreSQL：請設定 {URL_VARIABLE}（資料庫名稱以 _test 結尾）")
        })?;
        let config: postgres::Config = url
            .parse()
            .map_err(|_| format!("{URL_VARIABLE} 格式不正確"))?;
        let host = match config.get_hosts() {
            [postgres::config::Host::Tcp(host)] => host.clone(),
            _ => return Err(format!("{URL_VARIABLE} 需要一個 TCP 主機")),
        };
        let database = config.get_dbname().unwrap_or_default().to_owned();
        if !database.ends_with("_test") {
            return Err(format!("{URL_VARIABLE} 只能指向名稱以 _test 結尾的資料庫"));
        }
        Ok(Settings {
            host,
            port: config.get_ports().first().copied().unwrap_or(5432),
            user: config.get_user().unwrap_or_default().to_owned(),
            database,
            password: Secret(
                String::from_utf8_lossy(config.get_password().unwrap_or_default()).into_owned(),
            ),
            tls: match std::env::var("TEST_DATABASE_TLS").as_deref() {
                Ok("disable") => TlsMode::Disable,
                Ok("verify-full") => TlsMode::VerifyFull,
                _ => TlsMode::Require,
            },
            ca_file: std::env::var_os("TEST_DATABASE_CA").map(Into::into),
            schema_prefix: String::new(),
        })
    }

    /// 測試期間有效的一組 schema；丟棄時刪除
    pub struct Schemas(pub Settings);

    impl Schemas {
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            static CLEANED: std::sync::Once = std::sync::Once::new();
            let mut settings =
                parse(std::env::var(URL_VARIABLE).ok()).unwrap_or_else(|error| panic!("{error}"));
            CLEANED.call_once(|| drop_stale(&settings));
            settings.schema_prefix = format!(
                "t{}_{}_{}_",
                crate::state::now(),
                std::process::id(),
                NEXT.fetch_add(1, Ordering::SeqCst)
            );
            Self(settings)
        }
    }

    impl Drop for Schemas {
        fn drop(&mut self) {
            let settings = self.0.clone();
            // 可能在非同步環境或 panic 中丟棄
            let _ = std::thread::spawn(move || {
                drop_matching(&settings, |name| name.starts_with(&settings.schema_prefix));
            })
            .join();
        }
    }

    static BY_DIRECTORY: std::sync::Mutex<Vec<(std::path::PathBuf, Schemas)>> =
        std::sync::Mutex::new(Vec::new());

    /// 同一個測試資料目錄（重啟服務、同一台機器）用同一組 schema
    pub fn for_directory(dir: &std::path::Path) -> Settings {
        let mut known = crate::app::lock(&BY_DIRECTORY);
        if let Some((_, schemas)) = known.iter().find(|(known, _)| known == dir) {
            return schemas.0.clone();
        }
        let schemas = Schemas::new();
        let settings = schemas.0.clone();
        known.push((dir.to_path_buf(), schemas));
        settings
    }

    /// 測試刪除暫存資料夾時一併刪掉它用過的 schema
    pub fn release_under(dir: &std::path::Path) {
        let released: Vec<_> = {
            let mut known = crate::app::lock(&BY_DIRECTORY);
            let (released, kept) = std::mem::take(&mut *known)
                .into_iter()
                .partition(|(known, _)| known.starts_with(dir));
            *known = kept;
            released
        };
        drop(released);
    }

    fn drop_stale(settings: &Settings) {
        let oldest = crate::state::now() - STALE_SECONDS;
        drop_matching(settings, |name| {
            name.strip_prefix('t')
                .and_then(|rest| rest.split_once('_'))
                .and_then(|(stamp, _)| stamp.parse::<i64>().ok())
                .is_some_and(|stamp| stamp < oldest)
        });
    }

    fn drop_matching(settings: &Settings, wanted: impl Fn(&str) -> bool) {
        let Ok(mut client) = settings.connect("public") else {
            return;
        };
        let Ok(rows) = client.query("SELECT nspname::text FROM pg_namespace", &[]) else {
            return;
        };
        for row in rows {
            let name: String = row.get(0);
            if wanted(&name) {
                let _ = client.batch_execute(&format!("DROP SCHEMA IF EXISTS {name} CASCADE"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{self, Schemas, parse};
    use super::*;

    /// DL-079：SQLite 的遷移可重跑、失敗全部退回、較新的版本拒絕開啟；兩個後端版本數相同。
    #[test]
    fn dl079_sqlite_migrations() {
        let fixture = testing::Fixture::with(Backend::Sqlite);
        let file = fixture.dir().join("probe.db");
        const FIRST: &str = "CREATE TABLE a(n INTEGER); INSERT INTO a VALUES (1);";
        const SECOND: &str = "INSERT INTO a VALUES (2);";
        let mut db = open_sqlite(&file).unwrap();
        assert_eq!(sqlite_schema_version(&db).unwrap(), 0);
        migrate_sqlite(&mut db, &[FIRST]).unwrap();
        migrate_sqlite(&mut db, &[FIRST]).unwrap();
        let rows = |db: &rusqlite::Connection| -> i64 {
            db.query_row("SELECT count(*) FROM a", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!(rows(&db), 1);
        assert!(migrate_sqlite(&mut db, &[FIRST, SECOND, "SELECT nope"]).is_err());
        assert_eq!(rows(&db), 1);
        assert_eq!(sqlite_schema_version(&db).unwrap(), 1);
        migrate_sqlite(&mut db, &[FIRST, SECOND]).unwrap();
        assert_eq!(rows(&db), 2);
        let error = migrate_sqlite(&mut db, &[FIRST]).unwrap_err();
        assert!(error.message.contains("較新版本"), "{}", error.message);
        // 備份的版本號兩邊要一致
        assert_eq!(
            crate::state::SCHEMA.len(),
            crate::state::SQLITE_SCHEMA.len()
        );
    }

    /// DBM-03：沒設定或指到正式資料庫時，錯誤訊息要講清楚。
    #[test]
    fn dbm03_refuses_missing_or_production_database() {
        assert!(parse(None).unwrap_err().contains("TEST_DATABASE_URL"));
        assert!(parse(Some(String::new())).is_err());
        let refused = parse(Some("postgresql://u:secret@h/mokuradb".into())).unwrap_err();
        assert!(refused.contains("_test") && !refused.contains("secret"));
        let settings = parse(Some("postgresql://u:secret@h:6000/x_test".into())).unwrap();
        assert_eq!(
            (settings.port, settings.database.as_str()),
            (6000, "x_test")
        );
        assert!(!format!("{settings:?}").contains("secret"));
    }

    #[test]
    fn dbm03_schema_names_are_safe() {
        let mut settings = parse(Some("postgresql://u@h/x_test".into())).unwrap();
        assert_eq!(settings.schema("search").unwrap(), "search");
        for bad in ["a b", "A", "1a", "a;drop", "a\"b", ""] {
            assert!(settings.schema(bad).is_err(), "{bad}");
        }
        settings.schema_prefix = "t1_".into();
        assert_eq!(settings.schema("search").unwrap(), "t1_search");
    }

    /// DBM-03：平行的測試互不干擾，結束後清乾淨。
    #[test]
    fn dbm03_schemas_are_isolated_and_removed() {
        if testing::skip_unless_postgres("dbm03_schemas_are_isolated_and_removed") {
            return;
        }
        let threads: Vec<_> = (0..4)
            .map(|n| {
                std::thread::spawn(move || {
                    let schemas = Schemas::new();
                    let mut db = Db::open(&schemas.0, "search").unwrap();
                    let name = db.schema().to_owned();
                    let client = db.client().unwrap();
                    client
                        .batch_execute(&format!(
                            "CREATE SCHEMA {name}; CREATE TABLE x(n int); INSERT INTO x VALUES ({n})"
                        ))
                        .unwrap();
                    let seen: i32 = client.query_one("SELECT n FROM x", &[]).unwrap().get(0);
                    assert_eq!(seen, n);
                    (schemas.0.clone(), name)
                })
            })
            .collect();
        for thread in threads {
            let (mut settings, name) = thread.join().unwrap();
            settings.schema_prefix = String::new();
            let mut client = settings.connect("public").unwrap();
            let left: i64 = client
                .query_one(
                    "SELECT count(*) FROM pg_namespace WHERE nspname = $1::text",
                    &[&name],
                )
                .unwrap()
                .get(0);
            assert_eq!(left, 0, "{name}");
        }
    }

    /// DBM-09：遷移可重跑、同時啟動只跑一次、失敗全部退回、較新的版本拒絕啟動。
    #[test]
    fn dbm09_migrations() {
        if testing::skip_unless_postgres("dbm09_migrations") {
            return;
        }
        let schemas = Schemas::new();
        let open = || Db::open(&schemas.0, "migrate_probe").unwrap();
        const FIRST: &str = "CREATE TABLE a(n int); INSERT INTO a VALUES (1);";
        const SECOND: &str = "INSERT INTO a VALUES (2);";
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let mut db = open();
                std::thread::spawn(move || migrate(&mut db, &[FIRST]).unwrap())
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let mut db = open();
        let rows = |db: &mut Db| -> i64 {
            db.client()
                .unwrap()
                .query_one("SELECT count(*) FROM a", &[])
                .unwrap()
                .get(0)
        };
        assert_eq!(rows(&mut db), 1);
        // 第二步失敗：第一步的新增也不留下
        assert!(migrate(&mut db, &[FIRST, SECOND, "SELECT nope"]).is_err());
        assert_eq!(rows(&mut db), 1);
        migrate(&mut db, &[FIRST, SECOND]).unwrap();
        migrate(&mut db, &[FIRST, SECOND]).unwrap();
        assert_eq!(rows(&mut db), 2);
        let error = migrate(&mut db, &[FIRST]).unwrap_err();
        assert!(error.message.contains("較新版本"), "{}", error.message);
    }

    /// DBM-09：`app_state` 的定義可以建立。
    #[test]
    fn dbm09_state_schema_applies() {
        if testing::skip_unless_postgres("dbm09_state_schema_applies") {
            return;
        }
        let schemas = Schemas::new();
        let mut db = Db::open(&schemas.0, "app_state").unwrap();
        migrate(&mut db, crate::state::SCHEMA).unwrap();
        let tables: i64 = db
            .client()
            .unwrap()
            .query_one(
                "SELECT count(*) FROM pg_tables WHERE schemaname = $1::text",
                &[&schemas.0.schema("app_state").unwrap()],
            )
            .unwrap()
            .get(0);
        assert_eq!(tables, 7);
    }

    /// DBM-02：斷線後重連；在非同步環境丟棄不會 panic。
    #[test]
    fn dbm02_reconnects_and_drops_inside_async() {
        if testing::skip_unless_postgres("dbm02_reconnects_and_drops_inside_async") {
            return;
        }
        let schemas = Schemas::new();
        let mut db = Db::open(&schemas.0, "public_probe").unwrap();
        let pid = |db: &mut Db| -> i32 {
            db.client()
                .unwrap()
                .query_one("SELECT pg_backend_pid()", &[])
                .unwrap()
                .get(0)
        };
        let first = pid(&mut db);
        let mut other = Db::open(&schemas.0, "public_probe").unwrap();
        other
            .client()
            .unwrap()
            .query_one("SELECT pg_terminate_backend($1)", &[&first])
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        // 第一次可能才發現斷線
        let _ = db.client().unwrap().query_one("SELECT 1", &[]);
        assert_ne!(pid(&mut db), first);
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async move { drop(db) });
    }

    /// 非本機資料庫且未驗證憑證時應回傳啟動警告，且不可含主機或密碼資訊。
    #[test]
    fn h1_warns_on_unverified_remote_db_without_secrets() {
        let mut settings = Settings {
            host: "198.51.100.9".into(),
            port: 5432,
            user: "mokura_secret_user".into(),
            database: "mokura_secret_db".into(),
            password: Secret("super_secret_pw".into()),
            tls: TlsMode::Require,
            ca_file: None,
            schema_prefix: String::new(),
        };
        let warning = tls_warning(&settings).unwrap();
        for leaked in [
            "198.51.100.9",
            "mokura_secret_user",
            "mokura_secret_db",
            "super_secret_pw",
        ] {
            assert!(!warning.contains(leaked), "{warning}");
        }
        settings.tls = TlsMode::Disable;
        assert!(tls_warning(&settings).is_some());
        settings.tls = TlsMode::VerifyFull;
        assert!(tls_warning(&settings).is_none());

        settings.tls = TlsMode::Require;
        for local in ["127.0.0.1", "localhost", "::1", "[::1]"] {
            settings.host = local.into();
            assert!(tls_warning(&settings).is_none(), "{local}");
        }
    }
}
