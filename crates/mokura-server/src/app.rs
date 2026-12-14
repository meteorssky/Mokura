//! 服務的組成與背景工作：索引增量更新（IDX-02）、外部修改監看（WRT-11）、推送 Gitea（WRT-07）。

use std::collections::HashMap;
use std::fs::{self, File};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use mokura_core::NotePath;
use serde::Serialize;

use crate::config::Config;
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
        let database = config.database_settings().map_err(Error::invalid)?;
        if let Some(warning) = crate::db::tls_warning(&database) {
            tracing::warn!(tls = ?database.tls, "{warning}");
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
        let database = config.database_settings().map_err(Error::invalid)?;
        let state = State::open(&database, &config.data_dir.join("backups"))?;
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
            _lock: guard,
        });
        let changed = app.sync_index()?;
        if changed > 0 {
            tracing::info!(files = changed, "索引已補齊");
        }
        Ok(app)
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
