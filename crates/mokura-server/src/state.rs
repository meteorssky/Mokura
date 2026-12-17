//! 伺服器狀態資料庫（AUT-01、AUT-05、AUT-06、MET-01）。與索引分開：這裡的資料無法由筆記重建。

use std::path::Path;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher as _, PasswordVerifier as _, SaltString};
use mokura_core::hash::{content_hash, hex};
use serde::Serialize;
use subtle::ConstantTimeEq as _;

use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};

use crate::db::{
    Database, Db, Settings, SqliteFile, migrate, migrate_sqlite, sqlite_schema_version,
};
use crate::error::{Error, Result};

/// `app_state` schema（DBM-09）。只能在尾端新增，不可修改既有項目。
/// 時間一律是 Unix 秒。改這裡也要在 [`SQLITE_SCHEMA`] 加上對應的一項，
/// 兩邊的資料表、欄位名稱與順序要一致，備份才能跨後端還原（DL-079）。
pub const SCHEMA: &[&str] = &[
    "CREATE TABLE tokens(
        id text PRIMARY KEY, kind text NOT NULL, scope text NOT NULL, label text NOT NULL,
        secret text NOT NULL, collections text NOT NULL, created bigint NOT NULL,
        expires bigint NOT NULL, last_used bigint, revoked bigint);
     CREATE TABLE metrics(
        day text COLLATE \"C\" NOT NULL, name text COLLATE \"C\" NOT NULL,
        count bigint NOT NULL, PRIMARY KEY(day, name));
     CREATE TABLE account(id int PRIMARY KEY CHECK (id = 1), password text NOT NULL);
     CREATE TABLE sessions(
        id text PRIMARY KEY, csrf text NOT NULL, created bigint NOT NULL,
        last_seen bigint NOT NULL);
     CREATE TABLE shares(
        id text PRIMARY KEY, secret text NOT NULL UNIQUE, path text NOT NULL,
        created bigint NOT NULL, expires bigint, revoked bigint);",
    "CREATE TABLE idempotency_keys(
        key text PRIMARY KEY, request_hash text NOT NULL, status text NOT NULL,
        target_path text, assigned_time text, result_hash text, result_commit text,
        response_status bigint, created bigint NOT NULL, expires bigint NOT NULL);
     CREATE INDEX idempotency_keys_expires ON idempotency_keys(expires);",
];

/// SQLite 版的 [`SCHEMA`]：項數、資料表、欄位名稱與順序都相同
pub const SQLITE_SCHEMA: &[&str] = &[
    "CREATE TABLE tokens(
        id TEXT PRIMARY KEY, kind TEXT NOT NULL, scope TEXT NOT NULL, label TEXT NOT NULL,
        secret TEXT NOT NULL, collections TEXT NOT NULL, created INTEGER NOT NULL,
        expires INTEGER NOT NULL, last_used INTEGER, revoked INTEGER);
     CREATE TABLE metrics(
        day TEXT NOT NULL, name TEXT NOT NULL, count INTEGER NOT NULL, PRIMARY KEY(day, name));
     CREATE TABLE account(id INTEGER PRIMARY KEY CHECK (id = 1), password TEXT NOT NULL);
     CREATE TABLE sessions(
        id TEXT PRIMARY KEY, csrf TEXT NOT NULL, created INTEGER NOT NULL,
        last_seen INTEGER NOT NULL);
     CREATE TABLE shares(
        id TEXT PRIMARY KEY, secret TEXT NOT NULL UNIQUE, path TEXT NOT NULL,
        created INTEGER NOT NULL, expires INTEGER, revoked INTEGER);",
    "CREATE TABLE idempotency_keys(
        key TEXT PRIMARY KEY, request_hash TEXT NOT NULL, status TEXT NOT NULL,
        target_path TEXT, assigned_time TEXT, result_hash TEXT, result_commit TEXT,
        response_status INTEGER, created INTEGER NOT NULL, expires INTEGER NOT NULL);
     CREATE INDEX idempotency_keys_expires ON idempotency_keys(expires);",
];

const _: () = assert!(SCHEMA.len() == SQLITE_SCHEMA.len());

const PREFIX: &str = "mok";
pub const MAX_DAYS: u32 = 730;
pub const DEFAULT_DAYS: u32 = 365;

/// 冪等鍵保留天數（F34、DL-087）：7 天
pub const IDEMPOTENCY_TTL_SECONDS: i64 = 7 * 86_400;

/// 冪等鍵查詢結果（F34）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyLookup {
    New,
    Pending {
        target_path: String,
        assigned_time: String,
    },
    Completed {
        status: u16,
        path: String,
        time: String,
        hash: String,
        commit: Option<String>,
    },
    Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// 自己的腳本
    User,
    /// Claude Code、Hermes 等
    Agent,
    /// 桌面版連線模式
    Device,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, clap::ValueEnum, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Write,
}

macro_rules! text_enum {
    ($type:ty) => {
        impl $type {
            fn name(self) -> String {
                clap::ValueEnum::to_possible_value(&self)
                    .map(|value| value.get_name().to_owned())
                    .unwrap_or_default()
            }
        }
    };
}
text_enum!(Kind);
text_enum!(Scope);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Entrypoint {
    #[default]
    Rest,
    Mcp,
}

/// 已通過驗證的呼叫者
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Principal {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub scope: Scope,
    /// 來自 Web 登入會話
    #[serde(skip)]
    pub session: bool,
    /// 請求入口（REST 或 MCP）
    #[serde(skip)]
    pub entrypoint: Entrypoint,
}

impl Principal {
    /// 新增、修改、改名（DL-093）。
    pub fn can_write(&self) -> bool {
        self.scope == Scope::Write
    }

    /// 刪除（DL-097）：可寫 key 皆可；刪除是 Git commit，可從「最近刪除」還原。
    pub fn can_delete(&self) -> bool {
        self.scope == Scope::Write
    }

    pub fn can_propose(&self) -> bool {
        self.scope == Scope::Write
    }

    /// 私密筆記（F22、DL-093）：只有 Web 登入會話與桌面版裝置看得到。
    pub fn sees_hidden(&self) -> bool {
        self.session || self.kind == Kind::Device
    }

    /// token 管理（DL-093）：只有 Web 登入會話（與服務端主機 CLI）。
    pub fn can_manage_tokens(&self) -> bool {
        self.session
    }

    pub fn source(&self) -> crate::writer::Source {
        use crate::writer::Source;
        if self.session {
            return Source::Web;
        }
        if self.kind == Kind::Device {
            return Source::Desktop;
        }
        match self.entrypoint {
            Entrypoint::Rest => Source::Api(self.label.clone()),
            Entrypoint::Mcp => Source::Mcp(self.label.clone()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenInfo {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub scope: Scope,
    /// Unix 秒
    pub created: i64,
    pub expires: i64,
    pub last_used: Option<i64>,
    pub revoked: Option<i64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewToken {
    pub label: String,
    pub kind: Kind,
    pub scope: Scope,
    #[serde(default)]
    pub days: Option<u32>,
}

/// 唯讀分享連結（W9）
#[derive(Debug, Clone, Serialize)]
pub struct Share {
    pub id: String,
    pub path: String,
    pub created: i64,
    pub expires: Option<i64>,
    pub revoked: Option<i64>,
}

pub fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

pub fn random_hex(bytes: usize) -> Result<String> {
    let mut buffer = vec![0; bytes];
    getrandom::fill(&mut buffer).map_err(Error::internal)?;
    Ok(hex(&buffer))
}

/// 狀態資料庫的連線：PostgreSQL 的 `app_state` schema 或 SQLite 的 `data_dir/state.db`
// 整個服務只有一個，大小無妨
#[allow(clippy::large_enum_variant)]
pub(crate) enum Conn {
    Pg(Db),
    Lite(SqliteFile<Connection>),
}

pub struct State {
    conn: Conn,
}

/// SQLite 狀態檔名（放在 `data_dir`）。與 PostgreSQL 的 schema 同名；
/// 不用舊版服務端的 `state.db`，免得開到結構不同的舊檔。
pub const SQLITE_FILE: &str = "app_state.db";

impl State {
    /// 開啟狀態資料庫並套用遷移。舊版資料升級前先備份到 `backups`（OPS-03、BKP-02）
    pub fn open(database: &Database, backups: &Path) -> Result<Self> {
        match database {
            Database::Postgres(settings) => Self::open_with(settings, backups, SCHEMA),
            Database::Sqlite(dir) => Self::open_sqlite_with(dir, backups, SQLITE_SCHEMA),
        }
    }

    fn open_with(settings: &Settings, backups: &Path, schema: &[&str]) -> Result<Self> {
        let mut pg = Db::open(settings, "app_state")?;
        let version = crate::db::schema_version(&mut pg)?;
        Self::upgrade(Conn::Pg(pg), version, backups, schema)
    }

    fn open_sqlite_with(dir: &Path, backups: &Path, schema: &[&str]) -> Result<Self> {
        let lite = SqliteFile::open_with(dir.join(SQLITE_FILE), Ok)?;
        let version = sqlite_schema_version(&lite)?;
        let state = Self::upgrade(Conn::Lite(lite), version, backups, schema)?;
        if let Conn::Lite(lite) = &state.conn {
            lite.tighten_permissions()?;
        }
        Ok(state)
    }

    /// 舊版資料先備份，再套用尚未跑過的遷移
    fn upgrade(mut conn: Conn, version: usize, backups: &Path, schema: &[&str]) -> Result<Self> {
        if version > 0 && version < schema.len() {
            let file = crate::backup::backup(&mut conn, backups)?;
            tracing::info!("升級資料庫前已備份");
            tracing::debug!("備份於 {}", file.display());
        }
        match &mut conn {
            Conn::Pg(pg) => migrate(pg, schema)?,
            Conn::Lite(lite) => migrate_sqlite(lite, schema)?,
        }
        Ok(Self { conn })
    }

    /// 資料庫是否可用
    pub fn ping(&mut self) -> Result<()> {
        match &mut self.conn {
            Conn::Pg(pg) => pg.ping(),
            Conn::Lite(lite) => lite.ping(lite, "account"),
        }
    }

    /// 把備份灌回空的狀態資料庫；備份可來自另一種後端
    pub fn restore(&mut self, file: &Path) -> Result<()> {
        crate::backup::restore(&mut self.conn, file)?;
        if let Conn::Lite(lite) = &self.conn {
            lite.tighten_permissions()?;
        }
        Ok(())
    }

    /// 回傳完整 token（只有這一次看得到）與它的資料。只儲存雜湊。
    pub fn issue(&mut self, new: &NewToken) -> Result<(String, TokenInfo)> {
        let valid_label = !new.label.is_empty()
            && new.label.chars().count() <= 40
            && new
                .label
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid_label {
            return Err(Error::invalid("標籤限 1–40 個文字、數字、- _ ."));
        }
        let days = new.days.unwrap_or(DEFAULT_DAYS);
        if days == 0 || days > MAX_DAYS {
            return Err(Error::invalid(format!("有效天數限 1–{MAX_DAYS}")));
        }
        let id = random_hex(8)?;
        let secret = random_hex(32)?;
        let created = now();
        let expires = created + i64::from(days) * 86_400;
        let hash = content_hash(secret.as_bytes());
        let collections = "";
        let (kind, scope) = (new.kind.name(), new.scope.name());
        let taken_error =
            || Error::new(crate::error::Code::AlreadyExists, "已有同名且有效的 token");
        match &mut self.conn {
            Conn::Pg(pg) => {
                let lock = format!("mokura:tokens:{}", pg.schema());
                let mut transaction = pg.client()?.transaction()?;
                // 同名檢查與新增之間不可有其他發行插進來（主機指令與服務是不同程序）
                transaction
                    .execute("SELECT pg_advisory_xact_lock(hashtext($1::text))", &[&lock])?;
                let taken: bool = transaction
                    .query_one(
                        "SELECT EXISTS(SELECT 1 FROM tokens WHERE label = $1 AND revoked IS NULL AND expires > $2)",
                        &[&new.label, &created],
                    )?
                    .get(0);
                if taken {
                    return Err(taken_error());
                }
                transaction.execute(
                    "INSERT INTO tokens(id, kind, scope, label, secret, collections, created, expires)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
                    &[
                        &id,
                        &kind,
                        &scope,
                        &new.label,
                        &hash,
                        &collections,
                        &created,
                        &expires,
                    ],
                )?;
                transaction.commit()?;
            }
            Conn::Lite(lite) => {
                // IMMEDIATE：一開始就取得寫入鎖，其他程序的發行排在後面
                let transaction = lite.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let taken: bool = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tokens WHERE label = ?1 AND revoked IS NULL AND expires > ?2)",
                    params![new.label, created],
                    |row| row.get(0),
                )?;
                if taken {
                    return Err(taken_error());
                }
                transaction.execute(
                    "INSERT INTO tokens(id, kind, scope, label, secret, collections, created, expires)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![id, kind, scope, new.label, hash, collections, created, expires],
                )?;
                transaction.commit()?;
            }
        }
        let info = TokenInfo {
            id: id.clone(),
            label: new.label.clone(),
            kind: new.kind,
            scope: new.scope,
            created,
            expires,
            last_used: None,
            revoked: None,
        };
        Ok((format!("{PREFIX}_{id}_{secret}"), info))
    }

    /// 每個請求都查資料庫，所以撤銷立即生效
    pub fn authenticate(&mut self, token: &str) -> Result<Option<Principal>> {
        let mut parts = token.split('_');
        let (Some(PREFIX), Some(id), Some(secret), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Ok(None);
        };
        // PostgreSQL 的文字不能含 NUL
        if id.contains('\0') {
            return Ok(None);
        }
        let now = now();
        const FIND: &str = "SELECT secret, kind, scope, label FROM tokens
             WHERE id = $1 AND revoked IS NULL AND expires > $2";
        const TOUCH: &str = "UPDATE tokens SET last_used = $2 WHERE id = $1";
        let found: Option<(String, String, String, String)> = match &mut self.conn {
            Conn::Pg(pg) => pg
                .client()?
                .query_opt(FIND, &[&id, &now])?
                .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3))),
            Conn::Lite(lite) => lite
                .query_row(&lite_sql(FIND), params![id, now], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .optional()?,
        };
        let Some((hash, kind, scope, label)) = found else {
            return Ok(None);
        };
        if !bool::from(
            hash.as_bytes()
                .ct_eq(content_hash(secret.as_bytes()).as_bytes()),
        ) {
            return Ok(None);
        }
        match &mut self.conn {
            Conn::Pg(pg) => {
                pg.client()?.execute(TOUCH, &[&id, &now])?;
            }
            Conn::Lite(lite) => {
                lite.execute(&lite_sql(TOUCH), params![id, now])?;
            }
        }
        Ok(Some(Principal {
            id: id.to_owned(),
            label,
            kind: parse(&kind)?,
            scope: parse_scope(&scope)?,
            session: false,
            entrypoint: Entrypoint::Rest,
        }))
    }

    pub fn tokens(&mut self) -> Result<Vec<TokenInfo>> {
        type Raw = (
            String,
            String,
            String,
            String,
            i64,
            i64,
            Option<i64>,
            Option<i64>,
        );
        const SQL: &str = "SELECT id, label, kind, scope, created, expires, last_used, revoked
             FROM tokens ORDER BY created, id COLLATE \"C\"";
        let rows: Vec<Raw> = match &mut self.conn {
            Conn::Pg(pg) => pg
                .client()?
                .query(SQL, &[])?
                .iter()
                .map(|row| {
                    (
                        row.get(0),
                        row.get(1),
                        row.get(2),
                        row.get(3),
                        row.get(4),
                        row.get(5),
                        row.get(6),
                        row.get(7),
                    )
                })
                .collect(),
            Conn::Lite(lite) => {
                let mut statement = lite.prepare(
                    "SELECT id, label, kind, scope, created, expires, last_used, revoked
                     FROM tokens ORDER BY created, id",
                )?;
                statement
                    .query_map([], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<_>>()?
            }
        };
        rows.into_iter()
            .map(
                |(id, label, kind, scope, created, expires, last_used, revoked)| {
                    Ok(TokenInfo {
                        id,
                        label,
                        kind: parse(&kind)?,
                        scope: parse_scope(&scope)?,
                        created,
                        expires,
                        last_used,
                        revoked,
                    })
                },
            )
            .collect()
    }

    /// `which` 是 id 或有效 token 的標籤
    pub fn revoke(&mut self, which: &str) -> Result<()> {
        if which.contains('\0') {
            return Err(Error::not_found());
        }
        let changed = self.execute(
            "UPDATE tokens SET revoked = $2 WHERE (id = $1 OR label = $1) AND revoked IS NULL",
            &[&which, &now()],
        )?;
        if changed == 0 {
            return Err(Error::not_found());
        }
        Ok(())
    }

    /// 回傳完整的分享金鑰（只有這一次看得到）；資料庫只存雜湊
    pub fn share(&mut self, path: &str, days: Option<u32>) -> Result<(String, Share)> {
        if days.is_some_and(|days| days == 0 || days > MAX_DAYS) {
            return Err(Error::invalid(format!("有效天數限 1–{MAX_DAYS}")));
        }
        let id = random_hex(8)?;
        let secret = random_hex(24)?;
        let created = now();
        let expires = days.map(|days| created + i64::from(days) * 86_400);
        self.execute(
            "INSERT INTO shares(id, secret, path, created, expires) VALUES ($1, $2, $3, $4, $5)",
            &[
                &id,
                &content_hash(secret.as_bytes()),
                &path,
                &created,
                &expires,
            ],
        )?;
        Ok((
            secret,
            Share {
                id,
                path: path.to_owned(),
                created,
                expires,
                revoked: None,
            },
        ))
    }

    /// 有效分享指向的筆記
    pub fn shared_path(&mut self, secret: &str) -> Result<Option<String>> {
        const SQL: &str = "SELECT path FROM shares WHERE secret = $1 AND revoked IS NULL
             AND (expires IS NULL OR expires > $2)";
        let hash = content_hash(secret.as_bytes());
        let now = now();
        Ok(match &mut self.conn {
            Conn::Pg(pg) => pg
                .client()?
                .query_opt(SQL, &[&hash, &now])?
                .map(|row| row.get(0)),
            Conn::Lite(lite) => lite
                .query_row(&lite_sql(SQL), params![hash, now], |row| row.get(0))
                .optional()?,
        })
    }

    pub fn shares(&mut self) -> Result<Vec<Share>> {
        type Raw = (String, String, i64, Option<i64>, Option<i64>);
        let rows: Vec<Raw> = match &mut self.conn {
            Conn::Pg(pg) => pg
                .client()?
                .query(
                    "SELECT id, path, created, expires, revoked FROM shares
                     ORDER BY created, id COLLATE \"C\"",
                    &[],
                )?
                .iter()
                .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
                .collect(),
            Conn::Lite(lite) => lite
                .prepare(
                    "SELECT id, path, created, expires, revoked FROM shares ORDER BY created, id",
                )?
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?,
        };
        Ok(rows
            .into_iter()
            .map(|(id, path, created, expires, revoked)| Share {
                id,
                path,
                created,
                expires,
                revoked,
            })
            .collect())
    }

    pub fn revoke_share(&mut self, id: &str) -> Result<()> {
        if id.contains('\0') {
            return Err(Error::not_found());
        }
        let changed = self.execute(
            "UPDATE shares SET revoked = $2 WHERE id = $1 AND revoked IS NULL",
            &[&id, &now()],
        )?;
        if changed == 0 {
            return Err(Error::not_found());
        }
        Ok(())
    }

    /// 筆記被刪除或改名後撤銷它的分享，免得同一路徑的新內容被舊連結看到
    pub fn revoke_shares_under(&mut self, path: &str) -> Result<()> {
        let folder = format!("{path}/");
        match &mut self.conn {
            Conn::Pg(pg) => {
                pg.client()?.execute(
                    "UPDATE shares SET revoked = $3
                     WHERE revoked IS NULL AND (path = $1 OR starts_with(path, $2))",
                    &[&path, &folder, &now()],
                )?;
            }
            Conn::Lite(lite) => {
                // 不用 LIKE：路徑裡的 % 與 _ 會被當成萬用字元
                lite.execute(
                    "UPDATE shares SET revoked = ?3
                     WHERE revoked IS NULL AND (path = ?1 OR substr(path, 1, length(?2)) = ?2)",
                    params![path, folder, now()],
                )?;
            }
        }
        Ok(())
    }

    /// 重發同一台裝置的 token：舊的同名裝置 token 一併撤銷
    pub fn issue_device(&mut self, label: &str) -> Result<(String, TokenInfo)> {
        self.execute(
            "UPDATE tokens SET revoked = $2 WHERE label = $1 AND kind = 'device' AND revoked IS NULL",
            &[&label, &now()],
        )?;
        self.issue(&NewToken {
            label: label.to_owned(),
            kind: Kind::Device,
            scope: Scope::Write,
            days: None,
        })
    }

    /// 備份到 `dir`（F20、BKP-02）：每次一個新檔，不覆蓋、不刪除舊備份
    pub fn backup(&mut self, dir: &Path) -> Result<std::path::PathBuf> {
        crate::backup::backup(&mut self.conn, dir)
    }

    /// 設定唯一使用者的密碼（AUT-02）；同時登出所有會話
    pub fn set_password(&mut self, password: &str) -> Result<()> {
        if password.chars().count() < 8 {
            return Err(Error::invalid("密碼至少 8 個字"));
        }
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(Error::internal)?;
        let salt = SaltString::encode_b64(&salt).map_err(Error::internal)?;
        let hash = Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map_err(Error::internal)?
            .to_string();
        const SET: &str = "INSERT INTO account(id, password) VALUES (1, $1)
             ON CONFLICT(id) DO UPDATE SET password = excluded.password";
        match &mut self.conn {
            Conn::Pg(pg) => {
                let mut transaction = pg.client()?.transaction()?;
                transaction.execute(SET, &[&hash])?;
                transaction.execute("DELETE FROM sessions", &[])?;
                transaction.commit()?;
            }
            Conn::Lite(lite) => {
                let transaction = lite.transaction_with_behavior(TransactionBehavior::Immediate)?;
                transaction.execute(&lite_sql(SET), [&hash])?;
                transaction.execute("DELETE FROM sessions", [])?;
                transaction.commit()?;
            }
        }
        Ok(())
    }

    /// 取出已儲存的 Argon2id 雜湊，讓驗證可在 `Mutex<State>` 鎖外執行。
    pub fn password_hash(&mut self) -> Result<Option<String>> {
        const SQL: &str = "SELECT password FROM account WHERE id = 1";
        Ok(match &mut self.conn {
            Conn::Pg(pg) => pg.client()?.query_opt(SQL, &[])?.map(|row| row.get(0)),
            Conn::Lite(lite) => lite.query_row(SQL, [], |row| row.get(0)).optional()?,
        })
    }

    pub fn check_password(&mut self, password: &str) -> Result<bool> {
        let Some(stored) = self.password_hash()? else {
            return Ok(false);
        };
        verify_password(&stored, password)
    }

    /// 回傳（cookie 值, CSRF token）。資料庫只存 cookie 值的雜湊。
    pub fn start_session(&mut self) -> Result<(String, String)> {
        let token = random_hex(32)?;
        let csrf = random_hex(24)?;
        self.execute(
            "INSERT INTO sessions(id, csrf, created, last_seen) VALUES ($1, $2, $3, $3)",
            &[&content_hash(token.as_bytes()), &csrf, &now()],
        )?;
        Ok((token, csrf))
    }

    /// 有效會話回傳（短 id, CSRF token），閒置超過 `idle_seconds` 即失效（絕對上限預設 30 天）
    pub fn session(&mut self, token: &str, idle_seconds: u64) -> Result<Option<(String, String)>> {
        self.session_with_max(token, idle_seconds, 30 * 86_400, true)
    }

    /// 有效會話回傳（短 id, CSRF token）；同時執行閒置與建立後絕對效期限制。
    /// `touch` 為 false 時僅檢查有效性而不更新 `last_seen`（供背景輪詢使用）。
    pub fn session_with_max(
        &mut self,
        token: &str,
        idle_seconds: u64,
        max_seconds: u64,
        touch: bool,
    ) -> Result<Option<(String, String)>> {
        let id = content_hash(token.as_bytes());
        let now = now();
        let oldest_seen = now.saturating_sub(idle_seconds.min(i64::MAX as u64) as i64);
        let oldest_created = now.saturating_sub(max_seconds.min(i64::MAX as u64) as i64);
        self.execute(
            "DELETE FROM sessions WHERE last_seen < $1 OR created < $2",
            &[&oldest_seen, &oldest_created],
        )?;
        const TOUCH: &str = "UPDATE sessions SET last_seen = $2 WHERE id = $1 RETURNING csrf";
        const PEEK: &str = "SELECT csrf FROM sessions WHERE id = $1";
        let csrf: Option<String> = match &mut self.conn {
            Conn::Pg(pg) => {
                let client = pg.client()?;
                if touch {
                    client.query_opt(TOUCH, &[&id, &now])?
                } else {
                    client.query_opt(PEEK, &[&id])?
                }
                .map(|row| row.get(0))
            }
            Conn::Lite(lite) => if touch {
                lite.query_row(&lite_sql(TOUCH), params![id, now], |row| row.get(0))
            } else {
                lite.query_row(&lite_sql(PEEK), params![id], |row| row.get(0))
            }
            .optional()?,
        };
        Ok(csrf.map(|csrf| (id[..16].to_owned(), csrf)))
    }

    pub fn end_session(&mut self, token: &str) -> Result<()> {
        self.execute(
            "DELETE FROM sessions WHERE id = $1",
            &[&content_hash(token.as_bytes())],
        )?;
        Ok(())
    }

    /// 只記次數（F26）：名稱不得含路徑或內容
    pub fn count(&mut self, name: &str) -> Result<()> {
        let day = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
        self.execute(
            "INSERT INTO metrics(day, name, count) VALUES ($1, $2, 1)
             ON CONFLICT(day, name) DO UPDATE SET count = metrics.count + 1",
            &[&day, &name],
        )?;
        Ok(())
    }

    /// （日期、名稱、次數）
    pub fn metrics(&mut self) -> Result<Vec<(String, String, i64)>> {
        const SQL: &str = "SELECT day, name, count FROM metrics ORDER BY day, name";
        Ok(match &mut self.conn {
            Conn::Pg(pg) => pg
                .client()?
                .query(SQL, &[])?
                .iter()
                .map(|row| (row.get(0), row.get(1), row.get(2)))
                .collect(),
            Conn::Lite(lite) => lite
                .prepare(SQL)?
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?,
        })
    }

    /// 清除過期冪等鍵並查詢現有狀態（F34）
    pub fn lookup_idempotency(
        &mut self,
        key: &str,
        request_hash: &str,
    ) -> Result<IdempotencyLookup> {
        self.lookup_idempotency_at(key, request_hash, now())
    }

    pub fn lookup_idempotency_at(
        &mut self,
        key: &str,
        request_hash: &str,
        at: i64,
    ) -> Result<IdempotencyLookup> {
        if key.contains('\0') {
            return Err(Error::invalid("Idempotency-Key 不可含控制字元"));
        }
        self.execute("DELETE FROM idempotency_keys WHERE expires <= $1", &[&at])?;
        const SQL: &str = "SELECT request_hash, status, target_path, assigned_time, result_hash, result_commit, response_status
             FROM idempotency_keys WHERE key = $1";
        type Row = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
        );
        let found: Option<Row> = match &mut self.conn {
            Conn::Pg(pg) => pg.client()?.query_opt(SQL, &[&key])?.map(|row| {
                (
                    row.get(0),
                    row.get(1),
                    row.get(2),
                    row.get(3),
                    row.get(4),
                    row.get(5),
                    row.get(6),
                )
            }),
            Conn::Lite(lite) => lite
                .query_row(&lite_sql(SQL), params![key], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                    ))
                })
                .optional()?,
        };
        let Some((
            stored_hash,
            status,
            target_path,
            assigned_time,
            result_hash,
            result_commit,
            response_status,
        )) = found
        else {
            return Ok(IdempotencyLookup::New);
        };
        if stored_hash != request_hash {
            return Ok(IdempotencyLookup::Mismatch);
        }
        if status == "completed" {
            let status_code = response_status
                .and_then(|code| u16::try_from(code).ok())
                .unwrap_or(201);
            return Ok(IdempotencyLookup::Completed {
                status: status_code,
                path: target_path.unwrap_or_default(),
                time: assigned_time.unwrap_or_default(),
                hash: result_hash.unwrap_or_default(),
                commit: result_commit,
            });
        }
        Ok(IdempotencyLookup::Pending {
            target_path: target_path.unwrap_or_default(),
            assigned_time: assigned_time.unwrap_or_default(),
        })
    }

    /// 寫入檔案前先記錄待定的冪等鍵與指定區塊時間（防當機重送寫出第二則）
    pub fn record_pending_idempotency(
        &mut self,
        key: &str,
        request_hash: &str,
        target_path: &str,
        assigned_time: &str,
    ) -> Result<()> {
        self.record_pending_idempotency_at(key, request_hash, target_path, assigned_time, now())
    }

    pub fn record_pending_idempotency_at(
        &mut self,
        key: &str,
        request_hash: &str,
        target_path: &str,
        assigned_time: &str,
        at: i64,
    ) -> Result<()> {
        if key.contains('\0') {
            return Err(Error::invalid("Idempotency-Key 不可含控制字元"));
        }
        let expires = at.saturating_add(IDEMPOTENCY_TTL_SECONDS);
        self.execute(
            "INSERT INTO idempotency_keys(
                key, request_hash, status, target_path, assigned_time, created, expires
             ) VALUES ($1, $2, 'pending', $3, $4, $5, $6)
             ON CONFLICT(key) DO UPDATE SET
                target_path = excluded.target_path,
                assigned_time = excluded.assigned_time,
                expires = excluded.expires
             WHERE idempotency_keys.request_hash = excluded.request_hash
               AND idempotency_keys.status = 'pending'",
            &[
                &key,
                &request_hash,
                &target_path,
                &assigned_time,
                &at,
                &expires,
            ],
        )?;
        Ok(())
    }

    /// 檔案寫入完成後，僅記錄非內容中繼資料（狀態碼、整檔 hash、commit），不存任何筆記內容
    pub fn complete_idempotency(
        &mut self,
        key: &str,
        request_hash: &str,
        status: u16,
        hash: &str,
        commit: Option<&str>,
    ) -> Result<()> {
        let status_code = i64::from(status);
        let commit_val = commit.map(str::to_owned);
        self.execute(
            "UPDATE idempotency_keys
             SET status = 'completed', response_status = $3, result_hash = $4, result_commit = $5
             WHERE key = $1 AND request_hash = $2",
            &[&key, &request_hash, &status_code, &hash, &commit_val],
        )?;
        Ok(())
    }

    /// 不回傳資料列的敘述；SQL 用 PostgreSQL 的 `$n` 寫法，SQLite 換成 `?n`。
    /// 參數只能是文字、整數與它們的 `Option`。
    fn execute(&mut self, sql: &str, values: &[&dyn Param]) -> Result<u64> {
        Ok(match &mut self.conn {
            Conn::Pg(pg) => {
                let values: Vec<&(dyn postgres::types::ToSql + Sync)> =
                    values.iter().map(|value| value.pg()).collect();
                pg.client()?.execute(sql, &values)?
            }
            Conn::Lite(lite) => {
                let values: Vec<&dyn rusqlite::ToSql> =
                    values.iter().map(|value| value.lite()).collect();
                lite.execute(&lite_sql(sql), values.as_slice())? as u64
            }
        })
    }
}

/// [`State::execute`] 的參數：兩種驅動都能用的型別
pub(crate) trait Param {
    fn pg(&self) -> &(dyn postgres::types::ToSql + Sync);
    fn lite(&self) -> &dyn rusqlite::ToSql;
}

macro_rules! param {
    ($($type:ty),*) => {$(
        impl Param for $type {
            fn pg(&self) -> &(dyn postgres::types::ToSql + Sync) {
                self
            }

            fn lite(&self) -> &dyn rusqlite::ToSql {
                self
            }
        }
    )*};
}
param!(&str, String, Option<String>, i64, Option<i64>);

/// `$n` 改成 SQLite 的 `?n`；`COLLATE "C"` 在 SQLite 是預設的二進位比較
fn lite_sql(sql: &str) -> String {
    sql.replace('$', "?").replace(" COLLATE \"C\"", "")
}

pub fn validate_collections(collections: &[String]) -> Result<()> {
    if collections.len() > 50 {
        return Err(Error::invalid("知識庫數量不可超過 50 個"));
    }
    for name in collections {
        if name.is_empty()
            || name != name.trim()
            || name.chars().count() > 64
            || name.chars().any(|c| c.is_control() || c == ',')
        {
            return Err(Error::invalid(
                "知識庫名稱限 1–64 字，不可空白或含逗號、控制字元",
            ));
        }
    }
    Ok(())
}

pub fn verify_password(stored: &str, password: &str) -> Result<bool> {
    let parsed = PasswordHash::new(stored).map_err(Error::internal)?;
    Ok(Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok())
}

fn parse<T: clap::ValueEnum>(text: &str) -> Result<T> {
    T::from_str(text, false).map_err(Error::internal)
}

/// 讀取資料庫或舊備份時的 scope 轉換（DL-093）：舊值 `inbox` 視為 `Read`、`admin` 視為 `Write`。
fn parse_scope(text: &str) -> Result<Scope> {
    match text {
        "read" | "inbox" => Ok(Scope::Read),
        "write" | "admin" => Ok(Scope::Write),
        other => Err(Error::internal(format!("未知的 token 範圍：{other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Backend;
    use crate::db::testing::Fixture;

    fn new(label: &str, kind: Kind, scope: Scope) -> NewToken {
        NewToken {
            label: label.into(),
            kind,
            scope,
            days: None,
        }
    }

    /// 這組測試用的暫存資料夾
    fn scratch(fixture: &Fixture) -> std::path::PathBuf {
        fixture.dir().join("backups")
    }

    /// 每個測試一組資料庫（這一輪的後端）
    fn open() -> (Fixture, State) {
        open_on(crate::db::testing::backend())
    }

    fn open_on(backend: Backend) -> (Fixture, State) {
        let fixture = Fixture::with(backend);
        let state = State::open(&fixture.database, &scratch(&fixture)).unwrap();
        (fixture, state)
    }

    /// 在既有的定義後面多加幾項遷移（模擬升級）
    fn open_upgraded(database: &Database, backups: &Path, extra: &[&str]) -> Result<State> {
        match database {
            Database::Postgres(settings) => {
                State::open_with(settings, backups, &[SCHEMA, extra].concat())
            }
            Database::Sqlite(dir) => {
                State::open_sqlite_with(dir, backups, &[SQLITE_SCHEMA, extra].concat())
            }
        }
    }

    fn sql_text(state: &mut State, sql: &str) -> String {
        match &mut state.conn {
            Conn::Pg(pg) => pg.client().unwrap().query_one(sql, &[]).unwrap().get(0),
            Conn::Lite(lite) => lite.query_row(sql, [], |row| row.get(0)).unwrap(),
        }
    }

    fn exec(state: &mut State, sql: &str) {
        state.execute(sql, &[]).unwrap();
    }

    /// AUT-05：格式、只存雜湊、撤銷立即生效、記錄最後使用時間。
    #[test]
    fn aut05_issue_authenticate_revoke() {
        let (_fixture, mut state) = open();
        let (token, info) = state
            .issue(&new("daily", Kind::User, Scope::Write))
            .unwrap();
        assert!(token.starts_with("mok_") && token.len() == 4 + 16 + 1 + 64);
        let secret = token.rsplit('_').next().unwrap();
        assert_ne!(sql_text(&mut state, "SELECT secret FROM tokens"), secret);
        assert!(info.last_used.is_none());
        let who = state.authenticate(&token).unwrap().unwrap();
        assert!(who.can_write() && !who.sees_hidden() && !who.can_manage_tokens());
        assert!(state.tokens().unwrap()[0].last_used.is_some());

        let mut wrong = token.clone();
        wrong.replace_range(
            wrong.len() - 1..,
            if token.ends_with('0') { "1" } else { "0" },
        );
        for bad in [
            wrong.as_str(),
            "",
            "mok_x",
            "mok_\0_x",
            &format!("{token}_x"),
        ] {
            assert!(state.authenticate(bad).unwrap().is_none(), "{bad}");
        }
        assert!(state.revoke("x\0").is_err());
        state.revoke("daily").unwrap();
        assert!(state.authenticate(&token).unwrap().is_none());
        assert!(state.revoke(&info.id).is_err());
    }

    /// AUT-08、DL-093：權限矩陣：{Read, Write} × {User, Agent, Device, Web 會話}。
    #[test]
    fn aut08_permission_matrix() {
        let (_fixture, mut state) = open();
        use Kind::*;
        use Scope::*;
        // (種類, 範圍, 是否會話, 寫入, 刪除, 提案, 看私密, 管理 token)
        let matrix = [
            (User, Read, false, false, false, false, false, false),
            (User, Write, false, true, true, true, false, false),
            (Agent, Read, false, false, false, false, false, false),
            (Agent, Write, false, true, true, true, false, false),
            (Device, Read, false, false, false, false, true, false),
            (Device, Write, false, true, true, true, true, false),
            (User, Write, true, true, true, true, true, true),
        ];
        for (index, (kind, scope, session, write, delete, propose, hidden, manage)) in
            matrix.into_iter().enumerate()
        {
            if !session {
                let (tok, info) = state
                    .issue(&new(&format!("t{index}"), kind, scope))
                    .unwrap_or_else(|e| panic!("{kind:?} {scope:?}: {e}"));
                assert_eq!((info.kind, info.scope), (kind, scope));
                let auth = state.authenticate(&tok).unwrap().unwrap();
                assert_eq!((auth.kind, auth.scope, auth.session), (kind, scope, false));
            }
            let who = Principal {
                id: String::new(),
                label: String::new(),
                kind,
                scope,
                session,
                entrypoint: Entrypoint::Rest,
            };
            assert_eq!(
                (
                    who.can_write(),
                    who.can_delete(),
                    who.can_propose(),
                    who.sees_hidden(),
                    who.can_manage_tokens()
                ),
                (write, delete, propose, hidden, manage),
                "{kind:?} {scope:?} session={session}"
            );
        }
    }

    #[test]
    fn aut05_limits_lifetime_label_and_duplicates() {
        let (_fixture, mut state) = open();
        for label in ["", "a b", "a:b", "a\n"] {
            assert!(
                state.issue(&new(label, Kind::User, Scope::Read)).is_err(),
                "{label:?}"
            );
        }
        let mut long = new("x", Kind::User, Scope::Read);
        long.days = Some(MAX_DAYS + 1);
        assert!(state.issue(&long).is_err());
        state.issue(&new("日報", Kind::User, Scope::Read)).unwrap();
        assert!(state.issue(&new("日報", Kind::User, Scope::Read)).is_err());
        // 發行 token 時 collections 欄位一律存空字串
        let (_, _) = state
            .issue(&new("empty-col", Kind::Agent, Scope::Write))
            .unwrap();
        assert_eq!(
            sql_text(
                &mut state,
                "SELECT collections FROM tokens WHERE label = 'empty-col'"
            ),
            ""
        );
    }

    /// DL-093：讀取資料庫與 .mokura 備份檔時，舊值 inbox → Read、admin → Write，collections 忽略；
    /// 雙後端（PostgreSQL 與 SQLite）一致。
    #[test]
    fn dl093_legacy_scopes_and_collections_in_db_and_backup() {
        let mut backends = vec![Backend::Sqlite];
        if crate::db::testing::backend() == Backend::Postgres
            || crate::db::testing::postgres_available()
        {
            backends.push(Backend::Postgres);
        }
        let now_ts = now();
        let expires = now_ts + 86_400;
        let legacy_rows = [
            (
                "0123456789abcdef",
                "agent",
                "inbox",
                "old-inbox",
                "sec-inbox",
                "work\nhome",
                Scope::Read,
            ),
            (
                "fedcba9876543210",
                "user",
                "admin",
                "old-admin",
                "sec-admin",
                "secret",
                Scope::Write,
            ),
        ];

        for &backend in &backends {
            let (fixture, mut state) = open_on(backend);
            let mut raw_tokens = Vec::new();
            for (id, kind, scope, label, secret, collections, expected_scope) in legacy_rows {
                let hash = content_hash(secret.as_bytes());
                let sql = format!(
                    "INSERT INTO tokens(id, kind, scope, label, secret, collections, created, expires)
                     VALUES ('{id}', '{kind}', '{scope}', '{label}', '{hash}', '{collections}', {now_ts}, {expires})"
                );
                exec(&mut state, &sql);
                let token = format!("{PREFIX}_{id}_{secret}");
                let who = state.authenticate(&token).unwrap().unwrap();
                assert_eq!(who.scope, expected_scope, "{backend:?} {label}");
                raw_tokens.push((token, label, expected_scope));
            }
            let listed = state.tokens().unwrap();
            assert_eq!(listed.len(), 2, "{backend:?}");
            assert_eq!(listed[0].scope, Scope::Read);
            assert_eq!(listed[1].scope, Scope::Write);

            // 備份檔內含舊值 inbox、admin、非空 collections，還原到雙後端後都能讀入並轉換
            let backup_file = state.backup(&scratch(&fixture)).unwrap();
            let raw_backup = std::fs::read_to_string(&backup_file).unwrap();
            assert!(raw_backup.contains("\tinbox\t"), "{raw_backup}");
            assert!(raw_backup.contains("\tadmin\t"), "{raw_backup}");
            assert!(raw_backup.contains("work\\nhome"), "{raw_backup}");

            for &target_backend in &backends {
                let (_tf, mut target) = open_on(target_backend);
                target.restore(&backup_file).unwrap();
                let restored_tokens = target.tokens().unwrap();
                assert_eq!(
                    restored_tokens.len(),
                    2,
                    "{backend:?} -> {target_backend:?}"
                );
                assert_eq!(restored_tokens[0].scope, Scope::Read);
                assert_eq!(restored_tokens[1].scope, Scope::Write);
                for (tok, label, expected_scope) in &raw_tokens {
                    let who = target.authenticate(tok).unwrap().unwrap();
                    assert_eq!(
                        (who.label.as_str(), who.scope),
                        (*label, *expected_scope),
                        "{backend:?} -> {target_backend:?}"
                    );
                }
            }
        }
    }

    /// DBM-10：兩個程序同時發行同名 token，只會成功一個。
    #[test]
    fn dbm10_concurrent_issue_of_same_label() {
        let (fixture, _state) = open();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let mut state = State::open(&fixture.database, &scratch(&fixture)).unwrap();
                std::thread::spawn(move || {
                    state.issue(&new("same", Kind::User, Scope::Read)).is_ok()
                })
            })
            .collect();
        let issued = threads
            .into_iter()
            .filter_map(|thread| thread.join().unwrap().then_some(()))
            .count();
        assert_eq!(issued, 1);
    }

    /// AUT-02、AUT-03：密碼雜湊、會話、閒置逾時、改密碼即登出。
    #[test]
    fn aut02_aut03_password_and_sessions() {
        let (_fixture, mut state) = open();
        assert!(!state.check_password("anything!").unwrap());
        assert!(state.set_password("short").is_err());
        state.set_password("correct horse").unwrap();
        let stored = state.password_hash().unwrap().unwrap();
        assert!(verify_password(&stored, "correct horse").unwrap());
        assert!(!verify_password(&stored, "correct horsf").unwrap());
        assert!(state.check_password("correct horse").unwrap());
        assert!(!state.check_password("correct horsf").unwrap());
        let stored = sql_text(&mut state, "SELECT password FROM account");
        assert!(stored.starts_with("$argon2id$") && !stored.contains("horse"));

        let (token, csrf) = state.start_session().unwrap();
        assert_eq!(state.session(&token, 60).unwrap().unwrap().1, csrf);
        assert!(state.session("nope", 60).unwrap().is_none());
        exec(
            &mut state,
            "UPDATE sessions SET last_seen = last_seen - 120",
        );
        assert!(state.session(&token, 60).unwrap().is_none());
        let (token, _) = state.start_session().unwrap();
        state.set_password("another password").unwrap();
        assert!(state.session(&token, 60).unwrap().is_none());
        let (token, _) = state.start_session().unwrap();
        state.end_session(&token).unwrap();
        assert!(state.session(&token, 60).unwrap().is_none());

        // M6：即使 last_seen 持續更新，超過絕對效期 created < oldest_created 仍必須失效；
        // 且 touch = false 不會延長 last_seen。
        let (token, csrf) = state.start_session().unwrap();
        assert_eq!(
            state
                .session_with_max(&token, 60, 120, false)
                .unwrap()
                .unwrap()
                .1,
            csrf
        );
        exec(&mut state, "UPDATE sessions SET created = created - 200");
        assert!(
            state
                .session_with_max(&token, 60, 120, true)
                .unwrap()
                .is_none()
        );
    }

    /// OPS-03、BKP-02：備份還原回空的資料庫；升級前自動留一份；不覆蓋現有資料。
    #[test]
    fn dbm18_backup_restore_and_upgrade() {
        let (fixture, mut state) = open();
        state.set_password("correct horse").unwrap();
        let (token, _) = state.issue(&new("甲", Kind::User, Scope::Write)).unwrap();
        let (secret, _) = state.share("tab\t換行.md", None).unwrap();
        state.count("save:api").unwrap();
        let dir = scratch(&fixture);
        let file = state.backup(&dir).unwrap();
        assert!(state.backup(&dir).unwrap() != file, "每次一個新檔");
        assert!(
            state
                .restore(&file)
                .unwrap_err()
                .message
                .contains("已有資料")
        );

        let (other, mut fresh) = open();
        fresh.restore(&file).unwrap();
        assert!(fresh.check_password("correct horse").unwrap());
        assert!(fresh.authenticate(&token).unwrap().is_some());
        assert_eq!(
            fresh.shared_path(&secret).unwrap().as_deref(),
            Some("tab\t換行.md")
        );
        assert_eq!(fresh.metrics().unwrap().len(), 1);

        // 升級：舊資料先備份；備份是舊版格式，可以灌回舊版
        let upgrade = ["ALTER TABLE tokens ADD COLUMN note text;"];
        let before = scratch(&other).join("升級前");
        let mut newer = open_upgraded(&other.database, &before, &upgrade).unwrap();
        assert!(newer.authenticate(&token).unwrap().is_some());
        let saved: Vec<_> = std::fs::read_dir(&before)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(saved.len(), 1);
        let (_third, mut old) = open();
        old.restore(&saved[0]).unwrap();
        assert!(old.authenticate(&token).unwrap().is_some());
        // 已是最新版就不再備份；舊程式不開較新的資料庫
        drop(open_upgraded(&other.database, &before, &upgrade).unwrap());
        assert_eq!(std::fs::read_dir(&before).unwrap().count(), 1);
        assert!(State::open(&other.database, &before).is_err());
    }

    /// 所有狀態都放一份，用來比對還原結果
    fn fill(state: &mut State) -> (String, String, String) {
        state.set_password("correct horse").unwrap();
        let (token, _) = state.issue(&new("甲", Kind::Agent, Scope::Write)).unwrap();
        let limited = new("乙", Kind::User, Scope::Read);
        let (_, revoked) = state.issue(&limited).unwrap();
        state.revoke(&revoked.id).unwrap();
        let (secret, _) = state.share("tab\t換行\n反斜線\\.md", Some(3)).unwrap();
        state.share("已撤銷.md", None).unwrap();
        state.revoke_shares_under("已撤銷.md").unwrap();
        state.count("save:api").unwrap();
        state.count("save:api").unwrap();
        state.count("mcp:search_notes").unwrap();
        let (session, _) = state.start_session().unwrap();
        (token, secret, session)
    }

    fn snapshot(state: &mut State) -> String {
        format!(
            "{:?}\n{:?}\n{:?}\n{:?}",
            state.tokens().unwrap(),
            state.shares().unwrap(),
            state.metrics().unwrap(),
            state.password_hash().unwrap()
        )
    }

    /// DL-079：備份格式不分後端：SQLite ⇄ PostgreSQL 雙向還原後內容相同、登入與分享照常。
    /// 沒有 `TEST_DATABASE_URL` 時只跑 SQLite ⇄ SQLite。
    #[test]
    fn dl079_backup_restores_across_backends() {
        let mut backends = vec![Backend::Sqlite];
        if crate::db::testing::backend() == Backend::Postgres
            || crate::db::testing::postgres_available()
        {
            backends.push(Backend::Postgres);
        } else {
            eprintln!("沒有 TEST_DATABASE_URL：只驗證 SQLite ⇄ SQLite");
        }
        for &from in &backends {
            for &to in &backends {
                let (source_fixture, mut source) = open_on(from);
                let (token, secret, session) = fill(&mut source);
                let expected = snapshot(&mut source);
                let file = source.backup(&scratch(&source_fixture)).unwrap();

                let (_target_fixture, mut target) = open_on(to);
                target.restore(&file).unwrap();
                assert_eq!(snapshot(&mut target), expected, "{from:?} → {to:?}");
                assert!(target.check_password("correct horse").unwrap());
                let who = target.authenticate(&token).unwrap().unwrap();
                assert_eq!((who.kind, who.scope), (Kind::Agent, Scope::Write));
                assert_eq!(
                    target.shared_path(&secret).unwrap().as_deref(),
                    Some("tab\t換行\n反斜線\\.md")
                );
                assert!(target.session(&session, 3600).unwrap().is_some());
                // 已有資料：整個拒絕
                assert!(
                    target
                        .restore(&file)
                        .unwrap_err()
                        .message
                        .contains("已有資料")
                );
            }
        }
    }

    /// DL-079：不完整或來自較新版本的備份，SQLite 也整個拒絕、不留下半套資料。
    #[test]
    fn dl079_sqlite_restore_refuses_bad_files() {
        let (fixture, mut source) = open_on(Backend::Sqlite);
        fill(&mut source);
        let file = source.backup(&scratch(&fixture)).unwrap();
        let content = std::fs::read(&file).unwrap();
        let dir = fixture.dir();
        let truncated = dir.join("截斷.mokura");
        std::fs::write(&truncated, &content[..content.len() - 10]).unwrap();
        let text = String::from_utf8(content.clone()).unwrap();
        let newer = dir.join("較新.mokura");
        std::fs::write(
            &newer,
            text.replacen(
                &format!("mokura-backup 1 {}", SCHEMA.len()),
                "mokura-backup 1 99",
                1,
            ),
        )
        .unwrap();
        let unknown = dir.join("不認得.mokura");
        std::fs::write(
            &unknown,
            format!("{}table nope a 2\nx\nend\n", &text[..text.len() - 4]),
        )
        .unwrap();
        let (_other, mut target) = open_on(Backend::Sqlite);
        for bad in [&truncated, &newer, &unknown] {
            assert!(target.restore(bad).is_err(), "{}", bad.display());
            assert!(target.tokens().unwrap().is_empty());
            assert!(target.password_hash().unwrap().is_none());
        }
        target.restore(&file).unwrap();
        assert_eq!(target.tokens().unwrap().len(), 2);
    }

    /// SHR-01、MET-01：分享的有效期與撤銷、次數累加。
    #[test]
    fn dbm11_shares_and_metrics() {
        let (_fixture, mut state) = open();
        let (secret, share) = state.share("甲/a.md", Some(1)).unwrap();
        state.share("甲乙.md", None).unwrap();
        assert_eq!(
            state.shared_path(&secret).unwrap().as_deref(),
            Some("甲/a.md")
        );
        assert_eq!(state.shares().unwrap().len(), 2);
        // 只撤銷資料夾底下的，不含名稱開頭相同的檔案
        state.revoke_shares_under("甲").unwrap();
        assert!(state.shared_path(&secret).unwrap().is_none());
        let left = state.shares().unwrap();
        assert_eq!(left.iter().filter(|s| s.revoked.is_none()).count(), 1);
        assert!(state.revoke_share(&share.id).is_err());
        assert!(state.share("a.md", Some(0)).is_err());

        state.count("save:api").unwrap();
        state.count("save:api").unwrap();
        assert_eq!(state.metrics().unwrap()[0].2, 2);
    }

    /// F34：冪等鍵待定、完成、不同內容衝突、7 天到期清除，以及備份與還原。
    #[test]
    fn f34_idempotency_keys_ttl_and_backup_restore() {
        let (fixture, mut state) = open();
        let t0 = 1_700_000_000i64;
        assert_eq!(
            state.lookup_idempotency_at("k1", "h1", t0).unwrap(),
            IdempotencyLookup::New
        );
        state
            .record_pending_idempotency_at("k1", "h1", "journal/2026/2026-12-16.md", "09:15", t0)
            .unwrap();
        assert_eq!(
            state.lookup_idempotency_at("k1", "h1", t0 + 1).unwrap(),
            IdempotencyLookup::Pending {
                target_path: "journal/2026/2026-12-16.md".into(),
                assigned_time: "09:15".into(),
            }
        );
        assert_eq!(
            state.lookup_idempotency_at("k1", "h2", t0 + 1).unwrap(),
            IdempotencyLookup::Mismatch
        );

        state
            .complete_idempotency("k1", "h1", 201, "file-hash-1", Some("commit-1"))
            .unwrap();
        assert_eq!(
            state
                .lookup_idempotency_at("k1", "h1", t0 + IDEMPOTENCY_TTL_SECONDS - 1)
                .unwrap(),
            IdempotencyLookup::Completed {
                status: 201,
                path: "journal/2026/2026-12-16.md".into(),
                time: "09:15".into(),
                hash: "file-hash-1".into(),
                commit: Some("commit-1".into()),
            }
        );

        // 備份與還原須保留 idempotency_keys
        let file = state.backup(&scratch(&fixture)).unwrap();
        let (_other, mut restored) = open();
        restored.restore(&file).unwrap();
        assert_eq!(
            restored
                .lookup_idempotency_at("k1", "h1", t0 + IDEMPOTENCY_TTL_SECONDS - 1)
                .unwrap(),
            IdempotencyLookup::Completed {
                status: 201,
                path: "journal/2026/2026-12-16.md".into(),
                time: "09:15".into(),
                hash: "file-hash-1".into(),
                commit: Some("commit-1".into()),
            }
        );

        // 滿 7 天後自動清除，同鍵可重新使用
        assert_eq!(
            restored
                .lookup_idempotency_at("k1", "h2", t0 + IDEMPOTENCY_TTL_SECONDS)
                .unwrap(),
            IdempotencyLookup::New
        );
    }
}
