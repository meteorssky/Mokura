//! `mokura-server verify`：唯讀校驗（DL-111）。重算筆記庫內每個檔案的 SHA-256，與檔案表比對。
//!
//! - 只讀取：不遷移、不比對、不寫索引，也不取得服務的資料目錄鎖，服務運行中也能執行。
//! - 差異分三種：**缺少**（資料庫有、磁碟沒有）、**多出**（磁碟有、資料庫沒有）、**不符**（兩邊都有、雜湊不同）。
//! - 雜湊一律重算，不看修改時間：修改內容但保留修改時間也抓得到。
//! - 報告只含路徑與差異種類，不含檔案內容。

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use mokura_core::hash::file_hash;
use mokura_core::index::{Index, VERSION as SQLITE_VERSION};
use mokura_core::inventory;
use rusqlite::OpenFlags;

use crate::config::Config;
use crate::db::{Database, Db, Settings, schema_version};
use crate::error::{Error, Result};
use crate::search::{SCHEMA, SQLITE_FILE};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// 資料庫檔案表的筆數
    pub recorded: usize,
    /// 磁碟上應收錄的檔案數
    pub on_disk: usize,
    /// 資料庫有、磁碟沒有（路徑，已排序）
    pub missing: Vec<String>,
    /// 磁碟有、資料庫沒有
    pub extra: Vec<String>,
    /// 兩邊都有、雜湊不同
    pub mismatched: Vec<String>,
}

impl Report {
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.extra.is_empty() && self.mismatched.is_empty()
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "資料庫 {} 筆，磁碟 {} 個檔案",
            self.recorded, self.on_disk
        )?;
        for (label, paths) in [
            ("缺少", &self.missing),
            ("多出", &self.extra),
            ("不符", &self.mismatched),
        ] {
            for path in paths {
                writeln!(f, "{label}\t{path}")?;
            }
        }
        if self.is_clean() {
            writeln!(f, "無差異")?;
        }
        Ok(())
    }
}

/// 依設定比對檔案表與筆記庫。索引不存在或結構版本不符時回傳錯誤，不自行升級。
pub fn run(config: &Config) -> Result<Report> {
    let vault = std::path::absolute(config.vault_dir())?;
    if !vault.is_dir() {
        return Err(Error::invalid("找不到筆記庫資料夾"));
    }
    let recorded = match config.database().map_err(Error::invalid)? {
        Database::Sqlite(dir) => read_sqlite(&dir.join(SQLITE_FILE))?,
        Database::Postgres(settings) => read_postgres(&settings)?,
    };
    compare(recorded, &vault)
}

/// 路徑鍵 → SHA-256（SQLite：唯讀開啟，不做標準化開啟流程）
fn read_sqlite(file: &Path) -> Result<BTreeMap<String, String>> {
    let connection = rusqlite::Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| Error::invalid(format!("無法唯讀開啟索引：{error}")))?;
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != SQLITE_VERSION {
        return Err(Error::invalid(format!(
            "索引結構版本是 {version}，需要 {SQLITE_VERSION}；請先啟動服務完成升級"
        )));
    }
    Ok(Index::read_files(&connection)?
        .into_iter()
        .map(|record| (record.path, record.sha256))
        .collect())
}

/// 路徑鍵 → SHA-256（PostgreSQL：唯讀交易，不跑遷移）
fn read_postgres(settings: &Settings) -> Result<BTreeMap<String, String>> {
    let mut db = Db::open(settings, "search")?;
    let version = schema_version(&mut db)?;
    if version != SCHEMA.len() {
        return Err(Error::invalid(format!(
            "搜尋索引結構版本是 {version}，需要 {}；請先啟動服務完成升級",
            SCHEMA.len()
        )));
    }
    let client = db.client()?;
    let mut transaction = client.transaction()?;
    transaction.batch_execute("SET TRANSACTION READ ONLY")?;
    let rows = transaction.query("SELECT path, sha256 FROM files", &[])?;
    Ok(rows
        .iter()
        .map(|row| (row.get::<_, String>(0), row.get::<_, String>(1)))
        .collect())
}

/// 重算磁碟上每個收錄檔案的雜湊，與檔案表比對
fn compare(mut recorded: BTreeMap<String, String>, vault: &Path) -> Result<Report> {
    let files = inventory::walk(vault)?;
    let mut report = Report {
        recorded: recorded.len(),
        on_disk: files.len(),
        ..Report::default()
    };
    for (key, file) in files {
        match recorded.remove(&key) {
            None => report.extra.push(key),
            Some(expected) => match file_hash(&file) {
                Ok(actual) if actual == expected => {}
                Ok(_) => report.mismatched.push(key),
                // 比對途中被刪除：算缺少
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    report.missing.push(key);
                }
                Err(error) => return Err(error.into()),
            },
        }
    }
    report.missing.extend(recorded.into_keys());
    report.missing.sort();
    report.extra.sort();
    report.mismatched.sort();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// DL-111：缺少、多出、不符各自分類；雜湊由檔案內容重算
    #[test]
    fn dl111_compare_classifies_differences() {
        let dir = std::env::temp_dir().join(format!("mokura-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("attachments")).unwrap();
        std::fs::write(dir.join("same.md"), "same").unwrap();
        std::fs::write(dir.join("changed.md"), "new").unwrap();
        std::fs::write(dir.join("attachments/extra.png"), "x").unwrap();
        let same = mokura_core::hash::content_hash(b"same");
        let mut recorded = BTreeMap::new();
        recorded.insert("same.md".to_owned(), same);
        recorded.insert(
            "changed.md".to_owned(),
            mokura_core::hash::content_hash(b"old"),
        );
        recorded.insert(
            "gone.md".to_owned(),
            mokura_core::hash::content_hash(b"gone"),
        );

        let report = compare(recorded, &dir).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(report.recorded, 3);
        assert_eq!(report.on_disk, 3);
        assert_eq!(report.missing, ["gone.md"]);
        assert_eq!(report.extra, ["attachments/extra.png"]);
        assert_eq!(report.mismatched, ["changed.md"]);
        assert!(!report.is_clean());
        let text = report.to_string();
        assert!(text.contains("不符\tchanged.md"));
        assert!(!text.contains("new"));
    }
}
