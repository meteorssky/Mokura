//! `app_state` 的備份與還原（DBM-18、DL-058、F20）。
//!
//! 只用 `COPY`，不需要 `pg_dump`。檔案是文字：標頭、每張表的欄位與資料長度、結尾記號。
//! 索引（`search`）可由筆記重建，不備份。

use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use postgres::{IsolationLevel, Transaction};

use crate::db::Db;
use crate::error::{Error, Result};

const MAGIC: &str = "mokura-backup 1";
const END: &str = "end\n";

/// 只有自己建的名稱才會直接寫進 SQL
fn identifier(name: &str) -> Result<&str> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    valid
        .then_some(name)
        .ok_or_else(|| Error::invalid("備份內容不正確"))
}

/// schema 內除版本表以外的資料表與欄位
fn tables(transaction: &mut Transaction<'_>, schema: &str) -> Result<Vec<(String, String)>> {
    let rows = transaction.query(
        "SELECT table_name::text, string_agg(column_name::text, ',' ORDER BY ordinal_position)
         FROM information_schema.columns
         WHERE table_schema = $1::text AND table_name <> 'schema_version'
         GROUP BY table_name ORDER BY table_name",
        &[&schema],
    )?;
    Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
}

fn version(transaction: &mut Transaction<'_>) -> Result<i32> {
    Ok(transaction
        .query_one("SELECT coalesce(max(version), 0) FROM schema_version", &[])?
        .get(0))
}

/// 寫出一個新檔；不覆蓋、不刪除舊備份。回傳檔案路徑。
pub fn backup(db: &mut Db, dir: &Path) -> Result<PathBuf> {
    let schema = db.schema().to_owned();
    // 同一個快照：各表之間不會前後不一
    let mut transaction = db
        .client()?
        .build_transaction()
        .isolation_level(IsolationLevel::RepeatableRead)
        .read_only(true)
        .start()?;
    let mut content = format!("{MAGIC} {}\n", version(&mut transaction)?).into_bytes();
    for (table, columns) in tables(&mut transaction, &schema)? {
        let mut data = Vec::new();
        transaction
            .copy_out(&format!("COPY {table}({columns}) TO STDOUT"))?
            .read_to_end(&mut data)?;
        content.extend_from_slice(format!("table {table} {columns} {}\n", data.len()).as_bytes());
        content.extend_from_slice(&data);
    }
    content.extend_from_slice(END.as_bytes());
    transaction.commit()?;

    fs::create_dir_all(dir)?;
    let stamp = jiff::Timestamp::now()
        .strftime("%Y%m%d-%H%M%S%.3f")
        .to_string();
    let file = dir.join(format!("state-{stamp}.mokura"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // 內含密碼與 token 的雜湊
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut out = options.open(&file)?;
    out.write_all(&content)?;
    out.sync_all()?;
    Ok(file)
}

struct Section<'a> {
    table: &'a str,
    columns: &'a str,
    data: &'a [u8],
}

/// 解析整個檔案；不完整（寫到一半、被截斷）就整個拒絕
fn parse(content: &[u8]) -> Result<(i32, Vec<Section<'_>>)> {
    let bad = || Error::invalid("不是完整的 Mokura 備份檔");
    let at = content.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
    let header = std::str::from_utf8(&content[..at]).map_err(|_| bad())?;
    let version = header
        .strip_prefix(MAGIC)
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(bad)?;
    let mut offset = header.len() + 1;
    let mut sections = Vec::new();
    loop {
        let rest = content.get(offset..).ok_or_else(bad)?;
        if rest == END.as_bytes() {
            return Ok((version, sections));
        }
        let at = rest.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
        let line = std::str::from_utf8(&rest[..at]).map_err(|_| bad())?;
        let mut parts = line.split(' ');
        let (Some("table"), Some(table), Some(columns), Some(length), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(bad());
        };
        let length: usize = length.parse().map_err(|_| bad())?;
        let start = offset + at + 1;
        let end = start.checked_add(length).ok_or_else(bad)?;
        let data = content.get(start..end).ok_or_else(bad)?;
        sections.push(Section {
            table,
            columns,
            data,
        });
        offset = end;
    }
}

/// 把備份灌回已建好、還是空的 `app_state`。任何一張表有資料就整個拒絕。
pub fn restore(db: &mut Db, file: &Path) -> Result<()> {
    let content = fs::read(file)
        .map_err(|error| Error::invalid(format!("讀不到備份 {}：{error}", file.display())))?;
    let (backup_version, sections) = parse(&content)?;
    let schema = db.schema().to_owned();
    let mut transaction = db.client()?.transaction()?;
    if backup_version > version(&mut transaction)? {
        return Err(Error::invalid("備份來自較新版本，請先升級服務端"));
    }
    let known = tables(&mut transaction, &schema)?;
    for (table, _) in &known {
        let count: i64 = transaction
            .query_one(&format!("SELECT count(*) FROM {table}"), &[])?
            .get(0);
        if count > 0 {
            return Err(Error::invalid(format!(
                "{schema}.{table} 已有資料，不覆蓋；請先清空再還原"
            )));
        }
    }
    for section in sections {
        let table = identifier(section.table)?;
        if !known.iter().any(|(name, _)| name == table) {
            return Err(Error::invalid(format!("備份含有不認得的資料表 {table}")));
        }
        for column in section.columns.split(',') {
            identifier(column)?;
        }
        let mut writer =
            transaction.copy_in(&format!("COPY {table}({}) FROM STDIN", section.columns))?;
        writer.write_all(section.data)?;
        writer.finish()?;
    }
    transaction.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbm18_truncated_or_foreign_files_are_refused() {
        let good = b"mokura-backup 1 1\ntable a x,y 4\n1\t2\nend\n";
        let (version, sections) = parse(good).unwrap();
        assert_eq!((version, sections.len()), (1, 1));
        assert_eq!(sections[0].data, b"1\t2\n");
        for bad in [
            &good[..good.len() - 1],
            &good[..good.len() - 6],
            b"",
            b"SQLite format 3\0",
            b"mokura-backup 1 1\ntable a x 999\n1\nend\n",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(identifier("a;drop").is_err());
    }
}
