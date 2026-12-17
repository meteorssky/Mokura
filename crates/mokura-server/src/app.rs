//! 服務的組成與背景工作：索引增量更新（IDX-02）、外部修改監看（WRT-11）、推送 Gitea（WRT-07）。

use std::collections::HashMap;
use std::fs::{self, File};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::{Duration, Instant};

use mokura_core::NotePath;
use serde::Serialize;

use crate::config::Config;
use crate::db::Backend;
use crate::error::{Code, Error, Result};
use crate::search::SearchIndex;
use crate::state::{State, now};
use crate::writer::{Limits, Source, Store};

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PushStatus {
    /// Unix 秒
    pub last_success: Option<i64>,
    pub last_attempt: Option<i64>,
    pub last_error: Option<String>,
    pub failures: u32,
}

/// 固定時間窗的次數限制（AUT-09、WRT-12）
#[derive(Default)]
pub struct Limiter {
    windows: Mutex<HashMap<String, (Instant, u32)>>,
}

impl Limiter {
    pub fn take(&self, key: &str, max: u32, window: Duration) -> Result<()> {
        self.reserve(key, max, window).map(|_| ())
    }

    /// 原子預扣時間窗內的額度；驗證成功時可依回傳的起點呼叫 [`Self::refund`] 退回。
    pub fn reserve(&self, key: &str, max: u32, window: Duration) -> Result<Instant> {
        let mut windows = lock(&self.windows);
        let now = Instant::now();
        if windows.len() > 10_000 {
            windows.retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(3600));
        }
        let entry = windows.entry(key.to_owned()).or_insert((now, 0));
        if now.duration_since(entry.0) >= window {
            *entry = (now, 0);
        }
        if entry.1 >= max {
            let mut error = Error::new(Code::RateLimited, "超過次數上限");
            error.retry_after = Some((window - now.duration_since(entry.0)).as_secs().max(1));
            return Err(error);
        }
        entry.1 += 1;
        Ok(entry.0)
    }

    pub fn refund(&self, key: &str, window_start: Instant) {
        let mut windows = lock(&self.windows);
        if let Some(entry) = windows.get_mut(key)
            && entry.0 == window_start
        {
            entry.1 = entry.1.saturating_sub(1);
        }
    }

    /// 查詢目前時間窗內已使用的次數；未計次或時間窗已過時回傳 0。
    pub fn used(&self, key: &str, window: Duration) -> u32 {
        let windows = lock(&self.windows);
        let now = Instant::now();
        windows
            .get(key)
            .filter(|(start, _)| now.duration_since(*start) < window)
            .map_or(0, |(_, count)| *count)
    }
}

/// 客戶端識別碼 → （來源名稱, 最後回報時間）
type Clients = HashMap<String, (String, Instant)>;

/// 同時進行中的桌面版二進位下載上限，避免多個併發請求累積大量記憶體。
const MAX_CONCURRENT_DOWNLOADS: usize = 2;

pub struct DownloadPermit<'a>(&'a AtomicUsize);

impl Drop for DownloadPermit<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct App {
    pub config: Config,
    pub store: Store,
    pub index: Arc<Mutex<SearchIndex>>,
    pub state: Mutex<State>,
    pub limiter: Limiter,
    /// 路徑 → 開啟中的客戶端（來源名稱, 最後回報時間）
    open_notes: Mutex<HashMap<String, Clients>>,
    pub push: Mutex<PushStatus>,
    /// 有新的 commit 等著推送
    unpushed: Arc<AtomicBool>,
    /// 有寫入沒能進索引，背景工作會重新比對
    index_stale: Arc<AtomicBool>,
    /// 筆記已刪除或改名、分享卻還沒撤銷成功的路徑
    unrevoked: Mutex<Vec<String>>,
    /// 進行中的桌面版下載計數
    active_downloads: AtomicUsize,
    /// 使用中的資料庫後端種類（唯讀顯示用，不需重讀設定或密碼）
    database_backend: Backend,
    /// 同一冪等鍵在行程內的鎖，避免並行重覆寫入
    memo_inflight: Mutex<HashMap<String, Weak<Mutex<()>>>>,
    /// 同一個資料目錄只允許一個服務
    _lock: File,
}

impl App {
    pub fn try_acquire_download(&self) -> Result<DownloadPermit<'_>> {
        let mut current = self.active_downloads.load(Ordering::SeqCst);
        loop {
            if current >= MAX_CONCURRENT_DOWNLOADS {
                let mut error = Error::new(Code::RateLimited, "同時下載人數過多，請稍後再試");
                error.retry_after = Some(5);
                return Err(error);
            }
            match self.active_downloads.compare_exchange_weak(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Ok(DownloadPermit(&self.active_downloads)),
                Err(actual) => current = actual,
            }
        }
    }

    pub fn open(config: Config) -> Result<Arc<Self>> {
        fs::create_dir_all(&config.data_dir)?;
        let guard = File::create(config.data_dir.join("lock"))?;
        // 重啟時前一個行程可能還在收尾，鎖也可能短暫被剛 fork 的子行程帶著
        let deadline = Instant::now() + Duration::from_secs(3);
        while guard.try_lock().is_err() {
            if Instant::now() >= deadline {
                return Err(Error::invalid(
                    "這個資料目錄已有另一個 mokura-server 在使用",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let vault = config.vault_dir();
        fs::create_dir_all(&vault)?;
        let data = std::path::absolute(&config.data_dir)?;
        if std::path::absolute(&vault)? == data || data.starts_with(std::path::absolute(&vault)?) {
            return Err(Error::invalid("data_dir 不可放在筆記庫內"));
        }
        let database = config.database().map_err(Error::invalid)?;
        if let crate::db::Database::Postgres(settings) = &database
            && let Some(warning) = crate::db::tls_warning(settings)
        {
            tracing::warn!(tls = ?settings.tls, "{warning}");
        }
        let index = Arc::new(Mutex::new(SearchIndex::open(&database)?));
        let unpushed = Arc::new(AtomicBool::new(true));
        let index_stale = Arc::new(AtomicBool::new(false));
        let observer = {
            let index = index.clone();
            let stale = index_stale.clone();
            let vault = std::path::absolute(&vault)?;
            let unpushed = unpushed.clone();
            move |paths: &[String]| {
                unpushed.store(true, Ordering::SeqCst);
                // 索引失敗不能讓寫入失敗；背景工作會補齊
                if let Err(error) = lock(&index).apply(&vault, paths) {
                    stale.store(true, Ordering::SeqCst);
                    tracing::error!("索引更新失敗");
                    tracing::debug!("索引更新失敗：{error}");
                }
            }
        };
        let store = Store::open(
            &vault,
            &config.git_dir(),
            Limits {
                note_bytes: config.limits.note_bytes,
                attachment_bytes: config.limits.attachment_bytes,
            },
            observer,
        )?;
        if let Some(remote) = &config.git.remote {
            store.git().set_remote(remote)?;
        }
        let state = State::open(&database, &config.data_dir.join("backups"))?;
        let database_backend = database.backend();
        let app = Arc::new(Self {
            config,
            store,
            index,
            state: Mutex::new(state),
            limiter: Limiter::default(),
            open_notes: Mutex::default(),
            push: Mutex::default(),
            unpushed,
            index_stale,
            unrevoked: Mutex::default(),
            active_downloads: AtomicUsize::new(0),
            database_backend,
            memo_inflight: Mutex::default(),
            _lock: guard,
        });
        let changed = app.sync_index()?;
        if changed > 0 {
            tracing::info!(files = changed, "索引已補齊");
        }
        Ok(app)
    }

    /// 使用中的資料庫後端種類
    pub fn database_backend(&self) -> Backend {
        self.database_backend
    }

    /// 取得同一冪等鍵在行程內的互斥鎖，確保並行同鍵只寫一次
    pub fn memo_key_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut inflight = lock(&self.memo_inflight);
        if let Some(existing) = inflight.get(key).and_then(Weak::upgrade) {
            return existing;
        }
        if inflight.len() > 1024 {
            inflight.retain(|_, weak| weak.strong_count() > 0);
        }
        let mutex = Arc::new(Mutex::new(()));
        inflight.insert(key.to_owned(), Arc::downgrade(&mutex));
        mutex
    }

    /// 記錄誰開著這篇，回傳其他人。超過一分鐘沒回報就當作離開。
    pub fn presence(&self, path: &str, client: &str, source: &str, leaving: bool) -> Vec<String> {
        let mut open = lock(&self.open_notes);
        let now = Instant::now();
        open.retain(|_, clients| {
            clients.retain(|_, (_, seen)| now.duration_since(*seen) < Duration::from_secs(60));
            !clients.is_empty()
        });
        let clients = open.entry(path.to_owned()).or_default();
        if leaving {
            clients.remove(client);
        } else if clients.len() < 100 || clients.contains_key(client) {
            clients.insert(client.to_owned(), (source.to_owned(), now));
        }
        let mut others: Vec<String> = clients
            .iter()
            .filter(|(id, _)| id.as_str() != client)
            .map(|(_, (source, _))| source.clone())
            .collect();
        others.sort();
        others
    }

    /// 以修改時間與 hash 比對筆記庫與索引，補上差異。回傳更新筆數。
    pub fn sync_index(&self) -> Result<usize> {
        lock(&self.index).sync(self.store.vault())
    }

    /// 狀態與索引兩條資料庫連線是否都可用（OPS-02）
    pub fn database_healthy(&self) -> bool {
        // 兩條都要探：壞掉的那條在這裡丟掉，之後的請求才不會撞上
        let state = lock(&self.state).ping().is_ok();
        let index = match self.index.try_lock() {
            Ok(mut index) => index.ping().is_ok(),
            // 正在建立或查詢索引：不讓健康檢查跟著卡住
            Err(TryLockError::WouldBlock) => true,
            Err(TryLockError::Poisoned(index)) => index.into_inner().ping().is_ok(),
        };
        state && index
    }

    /// 索引是否還有沒補上的寫入
    pub fn index_pending(&self) -> bool {
        self.index_stale.load(Ordering::SeqCst)
    }

    /// 撤銷路徑底下的分享。資料庫暫時不可用時先記著：期間分享頁拒絕這些路徑，
    /// 背景工作持續重試，免得同一路徑的新內容被舊連結看到。
    pub fn revoke_shares(&self, path: &str) {
        if lock(&self.state).revoke_shares_under(path).is_err() {
            tracing::warn!("分享撤銷失敗，稍後重試");
            lock(&self.unrevoked).push(path.to_owned());
        }
    }

    /// 這個路徑的分享是否正等著撤銷
    pub fn awaiting_revocation(&self, path: &NotePath) -> bool {
        lock(&self.unrevoked)
            .iter()
            .any(|gone| gone == path.as_str() || path.is_under(gone))
    }

    /// 補做資料庫中斷時沒做完的事
    fn catch_up(&self) {
        let pending: Vec<String> = lock(&self.unrevoked).clone();
        for path in pending {
            if lock(&self.state).revoke_shares_under(&path).is_ok() {
                lock(&self.unrevoked).retain(|other| *other != path);
            }
        }
        if self.index_stale.swap(false, Ordering::SeqCst) {
            match self.sync_index() {
                Ok(changed) => tracing::info!(files = changed, "索引已補齊"),
                Err(_) => self.index_stale.store(true, Ordering::SeqCst),
            }
        }
    }

    /// 清掉索引後重建（IDX-03）
    pub fn rebuild_index(&self) -> Result<usize> {
        lock(&self.index).clear()?;
        self.sync_index()?;
        lock(&self.index).count()
    }

    /// 推送一次；沒有東西要推時不動作
    pub fn push_once(&self) -> Result<()> {
        if self.config.git.remote.is_none() || self.store.git().unpushed()? == 0 {
            return Ok(());
        }
        let result = self.store.git().push();
        let mut status = lock(&self.push);
        status.last_attempt = Some(now());
        match result {
            Ok(()) => {
                status.last_success = status.last_attempt;
                status.last_error = None;
                status.failures = 0;
                Ok(())
            }
            Err(message) => {
                status.failures += 1;
                status.last_error = Some(message.clone());
                tracing::warn!(failures = status.failures, "推送到遠端失敗");
                tracing::debug!("推送失敗：{message}");
                Err(Error::new(Code::Internal, "推送失敗"))
            }
        }
    }

    /// 啟動監看與推送執行緒；`stop` 設為 true 並喚醒後結束
    pub fn background(self: &Arc<Self>, stop: Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<()>> {
        let watcher = {
            let (app, stop) = (self.clone(), stop.clone());
            // 檔案系統事件只是提示，正確性靠實際比對，所以直接定期比對（DL-033）
            let period = Duration::from_secs(app.config.git.watch_seconds.max(1));
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    // park 可能提早返回，要確實等滿一個週期
                    let next = Instant::now() + period;
                    while Instant::now() < next && !stop.load(Ordering::SeqCst) {
                        std::thread::park_timeout(next.saturating_duration_since(Instant::now()));
                    }
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if app.store.reconcile(&Source::External).is_err() {
                        tracing::warn!("外部修改比對失敗，下次再試");
                    }
                    app.catch_up();
                }
            })
        };
        let pusher = {
            let app = self.clone();
            std::thread::spawn(move || {
                let mut wait_until = Instant::now();
                while !stop.load(Ordering::SeqCst) {
                    std::thread::park_timeout(Duration::from_secs(1));
                    if Instant::now() < wait_until || !app.unpushed.swap(false, Ordering::SeqCst) {
                        continue;
                    }
                    if app.push_once().is_err() {
                        app.unpushed.store(true, Ordering::SeqCst);
                        // 指數退避，最長 5 分鐘
                        let failures = lock(&app.push).failures.min(8);
                        wait_until =
                            Instant::now() + Duration::from_secs((1_u64 << failures).min(300));
                    }
                }
            })
        };
        vec![watcher, pusher]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Backend, Database, testing};
    use crate::state::{Kind, NewToken, Scope};

    fn sqlite_app(dir: &std::path::Path) -> Arc<App> {
        let mut config =
            Config::parse("data_dir = \"data\"\n[database]\nbackend = \"sqlite\"\n").unwrap();
        config.data_dir = dir.join("data");
        config.vault_dir = Some(dir.join("vault"));
        App::open(config).unwrap()
    }

    fn populate(app: &App) {
        lock(&app.state).set_password("correct horse").unwrap();
        lock(&app.state)
            .issue(&NewToken {
                label: "probe".into(),
                kind: Kind::User,
                scope: Scope::Read,
                days: None,
            })
            .unwrap();
        app.store
            .create(
                &NotePath::parse("筆記.md").unwrap(),
                "# 標題\n內容\n".as_bytes(),
                &Source::Web,
                false,
            )
            .unwrap();
    }

    fn checkpoint(file: &std::path::Path) {
        let conn = rusqlite::Connection::open(file).unwrap();
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();
    }

    /// 保留檔案開頭的 SQLite header，只把指定資料表的 rootpage 覆寫成壞頁，
    /// 驗證健康檢查真的讀磁碟上的資料表，而非只跑 `SELECT 1` 或讀記憶體快取。
    fn corrupt_table_page(file: &std::path::Path, table: &str) {
        use std::io::{Seek as _, SeekFrom, Write as _};
        checkpoint(file);
        let (page_size, rootpage): (u64, u64) = {
            let conn = rusqlite::Connection::open(file).unwrap();
            let page_size: i64 = conn
                .query_row("PRAGMA page_size", [], |row| row.get(0))
                .unwrap();
            let rootpage: i64 = conn
                .query_row(
                    "SELECT rootpage FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            (
                u64::try_from(page_size).unwrap(),
                u64::try_from(rootpage).unwrap(),
            )
        };
        assert!(rootpage >= 2, "{table} rootpage={rootpage}");
        let mut handle = fs::OpenOptions::new().write(true).open(file).unwrap();
        handle
            .seek(SeekFrom::Start((rootpage - 1) * page_size))
            .unwrap();
        handle
            .write_all(&vec![0xff; usize::try_from(page_size).unwrap()])
            .unwrap();
        handle.sync_all().unwrap();
    }

    /// DL-079：Unix 上 `app_state.db`、`search.db` 與各自 `-wal`、`-shm` 一律為 0600，
    /// 既有檔案權限過寬時開啟也會收緊。
    #[cfg(unix)]
    #[test]
    fn dl079_sqlite_permissions_are_0600_including_wal_shm_and_existing() {
        use std::os::unix::fs::PermissionsExt as _;

        let fixture = testing::Fixture::with(Backend::Sqlite);
        let data = fixture.dir().join("data");
        let state_db = data.join(crate::state::SQLITE_FILE);
        let search_db = data.join(crate::search::SQLITE_FILE);
        let mode_of =
            |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let sidecars = |base: &std::path::Path| {
            [
                base.to_path_buf(),
                std::path::PathBuf::from(format!("{}-wal", base.display())),
                std::path::PathBuf::from(format!("{}-shm", base.display())),
            ]
        };

        {
            let app = sqlite_app(fixture.dir());
            populate(&app);
            for path in sidecars(&state_db).into_iter().chain(sidecars(&search_db)) {
                assert!(path.is_file(), "缺少 {}", path.display());
                assert_eq!(mode_of(&path), 0o600, "{}", path.display());
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
                assert_eq!(mode_of(&path), 0o644, "{}", path.display());
            }
            // 在 WAL／SHM 仍在磁碟時重新開啟，應把既有主檔與 sidecar 全收緊回 0600
            let _reopened_state =
                State::open(&Database::Sqlite(data.clone()), &data.join("backups")).unwrap();
            let _reopened_index = SearchIndex::open(&Database::Sqlite(data.clone())).unwrap();
            for path in sidecars(&state_db).into_iter().chain(sidecars(&search_db)) {
                assert_eq!(mode_of(&path), 0o600, "重開後未收緊 {}", path.display());
            }
        }

        // 關閉後重新用 App::open 開啟既有過寬權限的檔案，同樣收緊為 0600
        for path in [&state_db, &search_db] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
        }
        let app = sqlite_app(fixture.dir());
        assert!(app.database_healthy());
        for path in [&state_db, &search_db] {
            assert_eq!(mode_of(path), 0o600, "App 重開未收緊 {}", path.display());
        }
    }

    /// DL-079：健康檢查實際讀取 `app_state.db` 與 `search.db`；遺失、換檔、表頭或資料表損壞都要回報不健康。
    #[test]
    fn dl079_sqlite_health_detects_missing_and_corrupt_files() {
        // 1. 遺失 search.db
        {
            let fixture = testing::Fixture::with(Backend::Sqlite);
            let app = sqlite_app(fixture.dir());
            populate(&app);
            assert!(app.database_healthy());
            fs::remove_file(fixture.dir().join("data").join(crate::search::SQLITE_FILE)).unwrap();
            assert!(!app.database_healthy());
        }
        // 2. 遺失 app_state.db
        {
            let fixture = testing::Fixture::with(Backend::Sqlite);
            let app = sqlite_app(fixture.dir());
            populate(&app);
            assert!(app.database_healthy());
            fs::remove_file(fixture.dir().join("data").join(crate::state::SQLITE_FILE)).unwrap();
            assert!(!app.database_healthy());
        }
        // 3. search.db 表頭損壞
        {
            let fixture = testing::Fixture::with(Backend::Sqlite);
            let app = sqlite_app(fixture.dir());
            populate(&app);
            let file = fixture.dir().join("data").join(crate::search::SQLITE_FILE);
            checkpoint(&file);
            fs::write(&file, b"not a sqlite file").unwrap();
            assert!(!app.database_healthy());
        }
        // 4. search.db 資料表頁損壞（保留表頭，只壞 notes 的 rootpage）
        {
            let fixture = testing::Fixture::with(Backend::Sqlite);
            let app = sqlite_app(fixture.dir());
            populate(&app);
            assert!(app.database_healthy());
            let file = fixture.dir().join("data").join(crate::search::SQLITE_FILE);
            corrupt_table_page(&file, "notes");
            assert!(!app.database_healthy());
        }
        // 5. app_state.db 資料表頁損壞（保留表頭，只壞 account 的 rootpage）
        {
            let fixture = testing::Fixture::with(Backend::Sqlite);
            let app = sqlite_app(fixture.dir());
            populate(&app);
            assert!(app.database_healthy());
            let file = fixture.dir().join("data").join(crate::state::SQLITE_FILE);
            corrupt_table_page(&file, "account");
            assert!(!app.database_healthy());
        }
        // 6. 被換成沒有 notes 表的其他 SQLite 檔
        {
            let fixture = testing::Fixture::with(Backend::Sqlite);
            let app = sqlite_app(fixture.dir());
            populate(&app);
            let file = fixture.dir().join("data").join(crate::search::SQLITE_FILE);
            checkpoint(&file);
            let foreign = fixture.dir().join("foreign.db");
            {
                let conn = rusqlite::Connection::open(&foreign).unwrap();
                conn.execute_batch("CREATE TABLE other(x INTEGER);")
                    .unwrap();
            }
            fs::copy(&foreign, &file).unwrap();
            assert!(!app.database_healthy());
        }
    }
}
