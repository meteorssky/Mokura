//! 檔案日誌（DL-060）：`<資料夾>/yyyy-MM-dd.log`，日期與時間用本地時區。
//!
//! 一般等級不記筆記內容與完整路徑（DL-022）；這些只能放在除錯等級。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use jiff::Zoned;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::format::Writer;
use tracing_subscriber::fmt::time::FormatTime;

/// 保留的日誌檔數
const KEEP: usize = 14;

struct Daily {
    dir: PathBuf,
    current: Mutex<Option<(String, File)>>,
}

impl Daily {
    fn open(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            current: Mutex::new(None),
        })
    }

    fn append(&self, date: &str, bytes: &[u8]) -> io::Result<()> {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current.as_ref().is_none_or(|(day, _)| day != date) {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join(format!("{date}.log")))?;
            *current = Some((date.to_owned(), file));
            prune(&self.dir);
        }
        match current.as_mut() {
            Some((_, file)) => file.write_all(bytes),
            None => Ok(()),
        }
    }
}

/// 只刪檔名完全是 `yyyy-MM-dd.log` 的舊檔，資料夾裡的其他檔案不動
fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_str().is_some_and(is_log_name))
        .map(|entry| entry.path())
        .collect();
    logs.sort();
    let excess = logs.len().saturating_sub(KEEP);
    for old in logs.into_iter().take(excess) {
        let _ = fs::remove_file(old);
    }
}

fn is_log_name(name: &str) -> bool {
    name.strip_suffix(".log").is_some_and(|date| {
        date.len() == 10
            && date.bytes().enumerate().all(|(i, byte)| match i {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            })
    })
}

/// 同一筆事件寫到檔案與標準錯誤（journald、容器日誌、除錯時的主控台）
struct Tee(Arc<Daily>);

impl Write for Tee {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(bytes);
        self.0
            .append(&Zoned::now().strftime("%Y-%m-%d").to_string(), bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct LocalTime;

impl FormatTime for LocalTime {
    fn format_time(&self, writer: &mut Writer<'_>) -> std::fmt::Result {
        write!(
            writer,
            "{}",
            Zoned::now().strftime("%Y-%m-%dT%H:%M:%S%.3f%:z")
        )
    }
}

/// 這台機器上有原始碼且寫得進去時用專案根目錄的 `logs/`（不分 debug、release），
/// 否則（部署出去的程式）用 `installed`。
pub fn default_dir(installed: PathBuf) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    project_logs(&root).unwrap_or(installed)
}

fn project_logs(root: &Path) -> Option<PathBuf> {
    if !root.join("Cargo.toml").is_file() {
        return None;
    }
    let dir = root.join("logs");
    let today = Zoned::now().strftime("%Y-%m-%d").to_string();
    Daily::open(&dir).ok()?.append(&today, b"").ok()?;
    Some(dir)
}

/// 整個程序呼叫一次。`RUST_LOG` 有設定時取代 `default_filter`。
///
/// 也會記錄 panic：一般等級只記位置，訊息可能含筆記文字，只在除錯等級輸出。
pub fn init(dir: &Path, default_filter: &str) -> Result<(), String> {
    let daily = Arc::new(
        Daily::open(dir)
            .map_err(|error| format!("無法建立日誌資料夾 {}：{error}", dir.display()))?,
    );
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_filter));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_timer(LocalTime)
        .with_writer(move || Tee(daily.clone()))
        .try_init()
        .map_err(|error| format!("無法啟用日誌：{error}"))?;

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info.location().map(ToString::to_string).unwrap_or_default();
        tracing::error!(%location, "程式發生 panic");
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
        tracing::debug!(message, "panic 訊息");
        previous(info);
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn project_logs_only_where_the_source_is() {
        let temp = TempDir::new("logging-root");
        assert_eq!(project_logs(&temp.0), None);
        fs::write(temp.0.join("Cargo.toml"), "").unwrap();
        assert_eq!(project_logs(&temp.0), Some(temp.0.join("logs")));
    }

    #[test]
    fn writes_one_file_per_day_and_prunes_only_old_logs() {
        let temp = TempDir::new("logging");
        fs::write(temp.0.join("notes.log"), "保留").unwrap();
        let daily = Daily::open(&temp.0).unwrap();
        for day in 1..=16 {
            daily.append(&format!("2026-12-{day:02}"), b"a\n").unwrap();
        }
        daily.append("2026-12-16", b"b\n").unwrap();

        assert_eq!(
            fs::read_to_string(temp.0.join("2026-12-16.log")).unwrap(),
            "a\nb\n"
        );
        assert!(!temp.0.join("2026-12-02.log").exists());
        assert!(temp.0.join("2026-12-03.log").exists());
        assert!(temp.0.join("notes.log").exists());
    }
}
