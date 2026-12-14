//! 伺服器狀態資料庫（AUT-01、AUT-05、AUT-06、MET-01）。與索引分開：這裡的資料無法由筆記重建。

use std::path::Path;

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher as _, PasswordVerifier as _, SaltString};
use mokura_core::hash::{content_hash, hex};
use serde::Serialize;
use subtle::ConstantTimeEq as _;

use crate::db::{Db, Settings, migrate};
use crate::error::{Error, Result};

/// `app_state` schema（DBM-09）。只能在尾端新增，不可修改既有項目。
/// 時間一律是 Unix 秒。
pub const SCHEMA: &[&str] = &["CREATE TABLE tokens(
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
        created bigint NOT NULL, expires bigint, revoked bigint);"];

const PREFIX: &str = "mok";
pub const MAX_DAYS: u32 = 730;
pub const DEFAULT_DAYS: u32 = 365;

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
    /// 讀取，加上在收件匣提出提案
    Inbox,
    Write,
    /// 可寫，並可管理 token；只能在服務端主機發行（DL-032）
    Admin,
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

/// 已通過驗證的呼叫者
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Principal {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub scope: Scope,
    /// 非空時只看得到這些知識庫（MCP-06）
    pub collections: Vec<String>,
    /// 來自 Web 登入會話
    #[serde(skip)]
    pub session: bool,
}

impl Principal {
    /// 直接建立、修改、改名、刪除。agent 一律不行（5.4）。
    pub fn can_write(&self) -> bool {
        self.kind != Kind::Agent && matches!(self.scope, Scope::Write | Scope::Admin)
    }

    pub fn can_propose(&self) -> bool {
        matches!(self.scope, Scope::Inbox | Scope::Write | Scope::Admin)
    }

    /// 私密筆記（F22）
    pub fn sees_hidden(&self) -> bool {
        self.kind != Kind::Agent
    }

    pub fn can_manage_tokens(&self) -> bool {
        self.kind == Kind::User && self.scope == Scope::Admin
    }

    pub fn source(&self) -> crate::writer::Source {
        use crate::writer::Source;
        if self.session {
            return Source::Web;
        }
        match self.kind {
            Kind::User => Source::Api(self.label.clone()),
            Kind::Agent => Source::Mcp(self.label.clone()),
            Kind::Device => Source::Desktop,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TokenInfo {
    pub id: String,
    pub label: String,
    pub kind: Kind,
    pub scope: Scope,
    pub collections: Vec<String>,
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
    #[serde(default)]
    pub collections: Vec<String>,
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

pub struct State {
    pg: Db,
}

impl State {
    /// 連上 `app_state` 並套用遷移。舊版資料升級前先備份到 `backups`（OPS-03、BKP-02）
    pub fn open(settings: &Settings, backups: &Path) -> Result<Self> {
        Self::open_with(settings, backups, SCHEMA)
    }

    fn open_with(settings: &Settings, backups: &Path, schema: &[&str]) -> Result<Self> {
        let mut pg = Db::open(settings, "app_state")?;
        let version = crate::db::schema_version(&mut pg)?;
        if version > 0 && version < schema.len() {
            let file = crate::backup::backup(&mut pg, backups)?;
            tracing::info!("升級資料庫前已備份");
            tracing::debug!("備份於 {}", file.display());
        }
        migrate(&mut pg, schema)?;
        Ok(Self { pg })
    }

    /// 資料庫是否可用
    pub fn ping(&mut self) -> Result<()> {
        self.pg.ping()
    }

    /// 把備份灌回空的 `app_state`
    pub fn restore(&mut self, file: &Path) -> Result<()> {
        crate::backup::restore(&mut self.pg, file)
    }

    /// 回傳完整 token（只有這一次看得到）與它的資料。只儲存雜湊。
    pub fn issue(&mut self, new: &NewToken) -> Result<(String, TokenInfo)> {
        validate_collections(&new.collections)?;
        let valid_label = !new.label.is_empty()
            && new.label.chars().count() <= 40
            && new
                .label
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !valid_label {
            return Err(Error::invalid("標籤限 1–40 個文字、數字、- _ ."));
        }
        let allowed = match new.kind {
            Kind::User => true,
            Kind::Agent => matches!(new.scope, Scope::Read | Scope::Inbox),
            Kind::Device => new.scope == Scope::Write,
        };
        if !allowed {
            return Err(Error::invalid(
                "agent 只能是 read 或 inbox；device 只能是 write",
            ));
        }
        let days = new.days.unwrap_or(DEFAULT_DAYS);
        if days == 0 || days > MAX_DAYS {
            return Err(Error::invalid(format!("有效天數限 1–{MAX_DAYS}")));
        }
        let id = random_hex(8)?;
        let secret = random_hex(32)?;
        let created = now();
        let expires = created + i64::from(days) * 86_400;
        let lock = format!("mokura:tokens:{}", self.pg.schema());
        let mut transaction = self.pg.client()?.transaction()?;
        // 同名檢查與新增之間不可有其他發行插進來（主機指令與服務是不同程序）
        transaction.execute("SELECT pg_advisory_xact_lock(hashtext($1::text))", &[&lock])?;
        let taken: bool = transaction
            .query_one(
                "SELECT EXISTS(SELECT 1 FROM tokens WHERE label = $1 AND revoked IS NULL AND expires > $2)",
                &[&new.label, &created],
            )?
            .get(0);
        if taken {
            return Err(Error::new(
                crate::error::Code::AlreadyExists,
                "已有同名且有效的 token",
            ));
        }
        transaction.execute(
            "INSERT INTO tokens(id, kind, scope, label, secret, collections, created, expires)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            &[
                &id,
                &new.kind.name(),
                &new.scope.name(),
                &new.label,
                &content_hash(secret.as_bytes()),
                &new.collections.join("\n"),
                &created,
                &expires,
            ],
        )?;
        transaction.commit()?;
        let info = TokenInfo {
            id: id.clone(),
            label: new.label.clone(),
            kind: new.kind,
            scope: new.scope,
            collections: new.collections.clone(),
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
        let client = self.pg.client()?;
        let Some(row) = client.query_opt(
            "SELECT secret, kind, scope, label, collections FROM tokens
             WHERE id = $1 AND revoked IS NULL AND expires > $2",
            &[&id, &now],
        )?
        else {
            return Ok(None);
        };
        let hash: String = row.get(0);
        if !bool::from(
            hash.as_bytes()
                .ct_eq(content_hash(secret.as_bytes()).as_bytes()),
        ) {
            return Ok(None);
        }
        client.execute(
            "UPDATE tokens SET last_used = $2 WHERE id = $1",
            &[&id, &now],
        )?;
        let (kind, scope, collections): (String, String, String) =
            (row.get(1), row.get(2), row.get(4));
        Ok(Some(Principal {
            id: id.to_owned(),
            label: row.get(3),
            kind: parse(&kind)?,
            scope: parse(&scope)?,
            collections: collections.lines().map(str::to_owned).collect(),
            session: false,
        }))
    }

    pub fn tokens(&mut self) -> Result<Vec<TokenInfo>> {
        let rows = self.pg.client()?.query(
            "SELECT id, label, kind, scope, collections, created, expires, last_used, revoked
             FROM tokens ORDER BY created, id COLLATE \"C\"",
            &[],
        )?;
        rows.iter()
            .map(|row| {
                let (kind, scope, collections): (String, String, String) =
                    (row.get(2), row.get(3), row.get(4));
                Ok(TokenInfo {
                    id: row.get(0),
                    label: row.get(1),
                    kind: parse(&kind)?,
                    scope: parse(&scope)?,
                    collections: collections.lines().map(str::to_owned).collect(),
                    created: row.get(5),
                    expires: row.get(6),
                    last_used: row.get(7),
                    revoked: row.get(8),
                })
            })
            .collect()
    }

    /// `which` 是 id 或有效 token 的標籤
    pub fn revoke(&mut self, which: &str) -> Result<()> {
        if which.contains('\0') {
            return Err(Error::not_found());
        }
        let changed = self.pg.client()?.execute(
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
        self.pg.client()?.execute(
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
        let row = self.pg.client()?.query_opt(
            "SELECT path FROM shares WHERE secret = $1 AND revoked IS NULL
             AND (expires IS NULL OR expires > $2)",
            &[&content_hash(secret.as_bytes()), &now()],
        )?;
        Ok(row.map(|row| row.get(0)))
    }

    pub fn shares(&mut self) -> Result<Vec<Share>> {
        let rows = self.pg.client()?.query(
            "SELECT id, path, created, expires, revoked FROM shares
             ORDER BY created, id COLLATE \"C\"",
            &[],
        )?;
        Ok(rows
            .iter()
            .map(|row| Share {
                id: row.get(0),
                path: row.get(1),
                created: row.get(2),
                expires: row.get(3),
                revoked: row.get(4),
            })
            .collect())
    }

    pub fn revoke_share(&mut self, id: &str) -> Result<()> {
        if id.contains('\0') {
            return Err(Error::not_found());
        }
        let changed = self.pg.client()?.execute(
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
        self.pg.client()?.execute(
            "UPDATE shares SET revoked = $3
             WHERE revoked IS NULL AND (path = $1 OR starts_with(path, $2))",
            &[&path, &format!("{path}/"), &now()],
        )?;
        Ok(())
    }

    /// 重發同一台裝置的 token：舊的同名裝置 token 一併撤銷
    pub fn issue_device(&mut self, label: &str) -> Result<(String, TokenInfo)> {
        self.pg.client()?.execute(
            "UPDATE tokens SET revoked = $2 WHERE label = $1 AND kind = 'device' AND revoked IS NULL",
            &[&label, &now()],
        )?;
        self.issue(&NewToken {
            label: label.to_owned(),
            kind: Kind::Device,
            scope: Scope::Write,
            days: None,
            collections: Vec::new(),
        })
    }

    /// 備份到 `dir`（F20、BKP-02）：每次一個新檔，不覆蓋、不刪除舊備份
    pub fn backup(&mut self, dir: &Path) -> Result<std::path::PathBuf> {
        crate::backup::backup(&mut self.pg, dir)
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
        let mut transaction = self.pg.client()?.transaction()?;
        transaction.execute(
            "INSERT INTO account(id, password) VALUES (1, $1)
             ON CONFLICT(id) DO UPDATE SET password = excluded.password",
            &[&hash],
        )?;
        transaction.execute("DELETE FROM sessions", &[])?;
        transaction.commit()?;
        Ok(())
    }

    /// 取出已儲存的 Argon2id 雜湊，讓驗證可在 `Mutex<State>` 鎖外執行。
    pub fn password_hash(&mut self) -> Result<Option<String>> {
        let row = self
            .pg
            .client()?
            .query_opt("SELECT password FROM account WHERE id = 1", &[])?;
        Ok(row.map(|row| row.get(0)))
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
        self.pg.client()?.execute(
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
        let client = self.pg.client()?;
        client.execute(
            "DELETE FROM sessions WHERE last_seen < $1 OR created < $2",
            &[&oldest_seen, &oldest_created],
        )?;
        let row = if touch {
            client.query_opt(
                "UPDATE sessions SET last_seen = $2 WHERE id = $1 RETURNING csrf",
                &[&id, &now],
            )?
        } else {
            client.query_opt("SELECT csrf FROM sessions WHERE id = $1", &[&id])?
        };
        Ok(row.map(|row| (id[..16].to_owned(), row.get(0))))
    }

    pub fn end_session(&mut self, token: &str) -> Result<()> {
        self.pg.client()?.execute(
            "DELETE FROM sessions WHERE id = $1",
            &[&content_hash(token.as_bytes())],
        )?;
        Ok(())
    }

    /// 只記次數（F26）：名稱不得含路徑或內容
    pub fn count(&mut self, name: &str) -> Result<()> {
        let day = jiff::Timestamp::now().strftime("%Y-%m-%d").to_string();
        self.pg.client()?.execute(
            "INSERT INTO metrics(day, name, count) VALUES ($1, $2, 1)
             ON CONFLICT(day, name) DO UPDATE SET count = metrics.count + 1",
            &[&day, &name],
        )?;
        Ok(())
    }

    /// （日期、名稱、次數）
    pub fn metrics(&mut self) -> Result<Vec<(String, String, i64)>> {
        let rows = self.pg.client()?.query(
            "SELECT day, name, count FROM metrics ORDER BY day, name",
            &[],
        )?;
        Ok(rows
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2)))
            .collect())
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::Schemas;

    fn new(label: &str, kind: Kind, scope: Scope) -> NewToken {
        NewToken {
            label: label.into(),
            kind,
            scope,
            days: None,
            collections: Vec::new(),
        }
    }

    /// 這組測試用的暫存資料夾
    fn scratch(schemas: &Schemas) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("mokura-{}backups", schemas.0.schema_prefix))
    }

    /// 每個測試一組 schema
    fn open() -> (Schemas, State) {
        let schemas = Schemas::new();
        let state = State::open(&schemas.0, &scratch(&schemas)).unwrap();
        (schemas, state)
    }

    fn sql_text(state: &mut State, sql: &str) -> String {
        state
            .pg
            .client()
            .unwrap()
            .query_one(sql, &[])
            .unwrap()
            .get(0)
    }

    /// AUT-05：格式、只存雜湊、撤銷立即生效、記錄最後使用時間。
    #[test]
    fn aut05_issue_authenticate_revoke() {
        let (_schemas, mut state) = open();
        let (token, info) = state
            .issue(&new("daily", Kind::User, Scope::Write))
            .unwrap();
        assert!(token.starts_with("mok_") && token.len() == 4 + 16 + 1 + 64);
        let secret = token.rsplit('_').next().unwrap();
        assert_ne!(sql_text(&mut state, "SELECT secret FROM tokens"), secret);
        assert!(info.last_used.is_none());
        let who = state.authenticate(&token).unwrap().unwrap();
        assert!(who.can_write() && who.sees_hidden() && !who.can_manage_tokens());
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

    /// AUT-08：權限矩陣；不合法的組合發不出來。
    #[test]
    fn aut08_permission_matrix() {
        let (_schemas, mut state) = open();
        use Kind::*;
        use Scope::*;
        // (種類, 範圍, 能否發行, 寫入, 提案, 看私密, 管理 token)
        let matrix = [
            (User, Read, true, false, false, true, false),
            (User, Inbox, true, false, true, true, false),
            (User, Write, true, true, true, true, false),
            (User, Admin, true, true, true, true, true),
            (Agent, Read, true, false, false, false, false),
            (Agent, Inbox, true, false, true, false, false),
            (Agent, Write, false, false, true, false, false),
            (Agent, Admin, false, false, true, false, false),
            (Device, Write, true, true, true, true, false),
            (Device, Read, false, false, false, true, false),
            (Device, Admin, false, true, true, true, false),
        ];
        for (index, (kind, scope, ok, write, propose, hidden, manage)) in
            matrix.into_iter().enumerate()
        {
            let issued = state.issue(&new(&format!("t{index}"), kind, scope));
            assert_eq!(issued.is_ok(), ok, "{kind:?} {scope:?}");
            let who = Principal {
                id: String::new(),
                label: String::new(),
                kind,
                scope,
                collections: Vec::new(),
                session: false,
            };
            assert_eq!(
                (
                    who.can_write(),
                    who.can_propose(),
                    who.sees_hidden(),
                    who.can_manage_tokens()
                ),
                (write, propose, hidden, manage),
                "{kind:?} {scope:?}"
            );
        }
    }

    #[test]
    fn aut05_limits_lifetime_label_and_duplicates() {
        let (_schemas, mut state) = open();
        for label in ["", "a b", "a:b", "a\n"] {
            assert!(
                state.issue(&new(label, Kind::User, Scope::Read)).is_err(),
                "{label:?}"
            );
        }
        let mut long = new("x", Kind::User, Scope::Read);
        long.days = Some(MAX_DAYS + 1);
        assert!(state.issue(&long).is_err());
        // M1：空字串、換行、逗號、控制字元不得通過，否則 `[""]` 會退化為全知識庫權限
        for bad_collection in ["", " ", "work\npersonal", "work,home", "a\0b"] {
            let mut invalid = new("bad-kb", Kind::Agent, Scope::Read);
            invalid.collections = vec![bad_collection.to_owned()];
            assert!(state.issue(&invalid).is_err(), "{bad_collection:?}");
        }
        let mut valid_kb = new("ok-kb", Kind::Agent, Scope::Read);
        valid_kb.collections = vec!["work".to_owned()];
        let (tok, _) = state.issue(&valid_kb).unwrap();
        assert_eq!(
            state.authenticate(&tok).unwrap().unwrap().collections,
            ["work"]
        );
        state.issue(&new("日報", Kind::User, Scope::Read)).unwrap();
        assert!(state.issue(&new("日報", Kind::User, Scope::Read)).is_err());
    }

    /// DBM-10：兩個程序同時發行同名 token，只會成功一個。
    #[test]
    fn dbm10_concurrent_issue_of_same_label() {
        let (schemas, _state) = open();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let mut state = State::open(&schemas.0, &scratch(&schemas)).unwrap();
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
        let (_schemas, mut state) = open();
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
        state
            .pg
            .client()
            .unwrap()
            .execute("UPDATE sessions SET last_seen = last_seen - 120", &[])
            .unwrap();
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
        state
            .pg
            .client()
            .unwrap()
            .execute("UPDATE sessions SET created = created - 200", &[])
            .unwrap();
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
        let (schemas, mut state) = open();
        state.set_password("correct horse").unwrap();
        let (token, _) = state.issue(&new("甲", Kind::User, Scope::Write)).unwrap();
        let (secret, _) = state.share("tab\t換行.md", None).unwrap();
        state.count("save:api").unwrap();
        let dir = scratch(&schemas);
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
        let upgraded = [SCHEMA, &["ALTER TABLE tokens ADD COLUMN note text;"]].concat();
        let before = scratch(&other).join("升級前");
        let mut newer = State::open_with(&other.0, &before, &upgraded).unwrap();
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
        drop(State::open_with(&other.0, &before, &upgraded).unwrap());
        assert_eq!(std::fs::read_dir(&before).unwrap().count(), 1);
        assert!(State::open(&other.0, &before).is_err());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(scratch(&other));
    }

    /// SHR-01、MET-01：分享的有效期與撤銷、次數累加。
    #[test]
    fn dbm11_shares_and_metrics() {
        let (_schemas, mut state) = open();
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
}
