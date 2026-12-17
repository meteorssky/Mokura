//! 狀態資料庫的備份與還原（DBM-18、DL-058、DL-079、F20）。
//!
//! 檔案是文字：標頭、每張表的欄位與資料長度、結尾記號。資料是 PostgreSQL `COPY` 的
//! 文字格式（tab 分欄、`\N` 是 NULL、反斜線跳脫）；SQLite 後端自己讀寫同一種格式，
//! 所以兩種後端的備份可以互相還原。PostgreSQL 只用 `COPY`，不需要 `pg_dump`。
//! 索引可由筆記重建，不備份。

use std::fs::{self, OpenOptions};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use postgres::{IsolationLevel, Transaction};
use rusqlite::TransactionBehavior;
use rusqlite::types::ValueRef;

use crate::db::Db;
use crate::error::{Error, Result};
use crate::state::Conn;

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

/// 一份備份的內容：版本與（資料表, 以逗號分隔的欄位, COPY 文字資料）
struct Dump {
    version: i64,
    tables: Vec<(String, String, Vec<u8>)>,
}

/// 寫出一個新檔；不覆蓋、不刪除舊備份。回傳檔案路徑。
pub(crate) fn backup(conn: &mut Conn, dir: &Path) -> Result<PathBuf> {
    let dump = match conn {
        Conn::Pg(db) => pg::dump(db)?,
        Conn::Lite(lite) => lite::dump(lite)?,
    };
    let mut content = format!("{MAGIC} {}\n", dump.version).into_bytes();
    for (table, columns, data) in dump.tables {
        content.extend_from_slice(format!("table {table} {columns} {}\n", data.len()).as_bytes());
        content.extend_from_slice(&data);
    }
    content.extend_from_slice(END.as_bytes());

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

/// 把備份灌回已建好、還是空的狀態資料庫。任何一張表有資料、檔案不完整、
/// 含不認得的資料表或欄位，都整個拒絕，不留下半套資料。
pub(crate) fn restore(conn: &mut Conn, file: &Path) -> Result<()> {
    let content = fs::read(file)
        .map_err(|error| Error::invalid(format!("讀不到備份 {}：{error}", file.display())))?;
    let (version, sections) = parse(&content)?;
    for section in &sections {
        identifier(section.table)?;
        for column in section.columns.split(',') {
            identifier(column)?;
        }
    }
    match conn {
        Conn::Pg(db) => pg::restore(db, version, &sections),
        Conn::Lite(lite) => lite::restore(lite, version, &sections),
    }
}

fn newer() -> Error {
    Error::invalid("備份來自較新版本，請先升級服務端")
}

fn not_empty(table: &str) -> Error {
    Error::invalid(format!("{table} 已有資料，不覆蓋；請先清空再還原"))
}

fn unknown_table(table: &str) -> Error {
    Error::invalid(format!("備份含有不認得的資料表 {table}"))
}

mod pg {
    use super::*;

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

    fn version(transaction: &mut Transaction<'_>) -> Result<i64> {
        let version: i32 = transaction
            .query_one("SELECT coalesce(max(version), 0) FROM schema_version", &[])?
            .get(0);
        Ok(i64::from(version))
    }

    pub(super) fn dump(db: &mut Db) -> Result<Dump> {
        let schema = db.schema().to_owned();
        // 同一個快照：各表之間不會前後不一
        let mut transaction = db
            .client()?
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()?;
        let version = version(&mut transaction)?;
        let mut out = Vec::new();
        for (table, columns) in tables(&mut transaction, &schema)? {
            let mut data = Vec::new();
            transaction
                .copy_out(&format!("COPY {table}({columns}) TO STDOUT"))?
                .read_to_end(&mut data)?;
            out.push((table, columns, data));
        }
        transaction.commit()?;
        Ok(Dump {
            version,
            tables: out,
        })
    }

    pub(super) fn restore(
        db: &mut Db,
        backup_version: i64,
        sections: &[Section<'_>],
    ) -> Result<()> {
        let schema = db.schema().to_owned();
        let mut transaction = db.client()?.transaction()?;
        if backup_version > version(&mut transaction)? {
            return Err(newer());
        }
        let known = tables(&mut transaction, &schema)?;
        for (table, _) in &known {
            let count: i64 = transaction
                .query_one(&format!("SELECT count(*) FROM {table}"), &[])?
                .get(0);
            if count > 0 {
                return Err(not_empty(&format!("{schema}.{table}")));
            }
        }
        for section in sections {
            if !known.iter().any(|(name, _)| name == section.table) {
                return Err(unknown_table(section.table));
            }
            let mut writer = transaction.copy_in(&format!(
                "COPY {}({}) FROM STDIN",
                section.table, section.columns
            ))?;
            writer.write_all(section.data)?;
            writer.finish()?;
        }
        transaction.commit()?;
        Ok(())
    }
}

mod lite {
    use super::*;

    fn tables(connection: &rusqlite::Connection) -> Result<Vec<(String, String)>> {
        let names: Vec<String> = connection
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table'
                 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' AND name <> 'schema_version'
                 ORDER BY name",
            )?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        names
            .into_iter()
            .map(|table| {
                let columns: Vec<String> = connection
                    .prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?
                    .query_map([&table], |row| row.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok((table, columns.join(",")))
            })
            .collect()
    }

    fn version(connection: &rusqlite::Connection) -> Result<i64> {
        Ok(connection.query_row(
            "SELECT coalesce(max(version), 0) FROM schema_version",
            [],
            |row| row.get(0),
        )?)
    }

    pub(super) fn dump(connection: &mut rusqlite::Connection) -> Result<Dump> {
        // 讀取交易：WAL 模式下是同一個快照
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let version = version(&transaction)?;
        let mut out = Vec::new();
        for (table, columns) in tables(&transaction)? {
            let count = columns.split(',').count();
            let mut data = Vec::new();
            let mut statement =
                transaction.prepare(&format!("SELECT {columns} FROM {table} ORDER BY rowid"))?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                for at in 0..count {
                    if at > 0 {
                        data.push(b'\t');
                    }
                    match row.get_ref(at)? {
                        ValueRef::Null => data.extend_from_slice(b"\\N"),
                        ValueRef::Integer(number) => {
                            data.extend_from_slice(number.to_string().as_bytes());
                        }
                        ValueRef::Real(number) => {
                            data.extend_from_slice(number.to_string().as_bytes());
                        }
                        ValueRef::Text(text) => escape(text, &mut data),
                        ValueRef::Blob(_) => {
                            return Err(Error::internal(format!("{table} 含二進位資料")));
                        }
                    }
                }
                data.push(b'\n');
            }
            drop(rows);
            drop(statement);
            out.push((table, columns, data));
        }
        transaction.commit()?;
        Ok(Dump {
            version,
            tables: out,
        })
    }

    pub(super) fn restore(
        connection: &mut rusqlite::Connection,
        backup_version: i64,
        sections: &[Section<'_>],
    ) -> Result<()> {
        // 交易一開始就拿寫入鎖；任何錯誤都整個退回
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if backup_version > version(&transaction)? {
            return Err(newer());
        }
        let known = tables(&transaction)?;
        for (table, _) in &known {
            let count: i64 =
                transaction.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })?;
            if count > 0 {
                return Err(not_empty(table));
            }
        }
        for section in sections {
            let Some((_, have)) = known.iter().find(|(name, _)| name == section.table) else {
                return Err(unknown_table(section.table));
            };
            let columns: Vec<&str> = section.columns.split(',').collect();
            if let Some(missing) = columns
                .iter()
                .find(|column| !have.split(',').any(|known| known == **column))
            {
                return Err(Error::invalid(format!(
                    "備份的 {} 有不認得的欄位 {missing}",
                    section.table
                )));
            }
            let marks = (1..=columns.len())
                .map(|n| format!("?{n}"))
                .collect::<Vec<_>>()
                .join(",");
            let mut insert = transaction.prepare(&format!(
                "INSERT INTO {}({}) VALUES ({marks})",
                section.table, section.columns
            ))?;
            for line in rows(section.data)? {
                let fields = fields(line)?;
                if fields.len() != columns.len() {
                    return Err(Error::invalid("備份內容不正確"));
                }
                // 文字交給欄位型別轉換（INTEGER 欄位收到十進位文字會存成整數）
                insert.execute(rusqlite::params_from_iter(fields.iter()))?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}

/// `COPY` 文字格式的跳脫（與 PostgreSQL 輸出相同）
fn escape(text: &[u8], out: &mut Vec<u8>) {
    for &byte in text {
        match byte {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            0x08 => out.extend_from_slice(b"\\b"),
            0x0c => out.extend_from_slice(b"\\f"),
            0x0b => out.extend_from_slice(b"\\v"),
            other => out.push(other),
        }
    }
}

/// 資料切成列；最後一列必須以換行結束
fn rows(data: &[u8]) -> Result<Vec<&[u8]>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let Some(body) = data.strip_suffix(b"\n") else {
        return Err(Error::invalid("備份內容不正確"));
    };
    Ok(body.split(|byte| *byte == b'\n').collect())
}

/// 一列切成欄位並還原跳脫；`\N` 是 NULL
fn fields(line: &[u8]) -> Result<Vec<Option<String>>> {
    let bad = || Error::invalid("備份內容不正確");
    line.split(|byte| *byte == b'\t')
        .map(|field| {
            if field == b"\\N" {
                return Ok(None);
            }
            let mut out = Vec::with_capacity(field.len());
            let mut at = 0;
            while at < field.len() {
                let byte = field[at];
                at += 1;
                if byte != b'\\' {
                    out.push(byte);
                    continue;
                }
                let next = *field.get(at).ok_or_else(bad)?;
                at += 1;
                match next {
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'v' => out.push(0x0b),
                    b'0'..=b'7' => {
                        let mut value = u32::from(next - b'0');
                        for _ in 0..2 {
                            match field.get(at) {
                                Some(digit @ b'0'..=b'7') => {
                                    value = value * 8 + u32::from(digit - b'0');
                                    at += 1;
                                }
                                _ => break,
                            }
                        }
                        out.push(u8::try_from(value & 0xff).unwrap_or(0));
                    }
                    b'x' => {
                        let mut value = 0u32;
                        let mut digits = 0;
                        while digits < 2 {
                            match field.get(at).and_then(|d| (*d as char).to_digit(16)) {
                                Some(digit) => {
                                    value = value * 16 + digit;
                                    at += 1;
                                    digits += 1;
                                }
                                None => break,
                            }
                        }
                        if digits == 0 {
                            out.push(b'x');
                        } else {
                            out.push(u8::try_from(value).unwrap_or(0));
                        }
                    }
                    other => out.push(other),
                }
            }
            String::from_utf8(out).map(Some).map_err(|_| bad())
        })
        .collect()
}

struct Section<'a> {
    table: &'a str,
    columns: &'a str,
    data: &'a [u8],
}

/// 解析整個檔案；不完整（寫到一半、被截斷）就整個拒絕
fn parse(content: &[u8]) -> Result<(i64, Vec<Section<'_>>)> {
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

    /// DL-079：SQLite 寫出的格式與 PostgreSQL `COPY` 相同，讀回來一字不差。
    #[test]
    fn dl079_copy_text_round_trip() {
        for text in [
            "",
            "一般",
            "tab\t換行\n回車\r",
            "反斜線\\N",
            "\\",
            "\u{8}\u{b}\u{c}",
        ] {
            let mut data = Vec::new();
            escape(text.as_bytes(), &mut data);
            assert!(!data.contains(&b'\t') && !data.contains(&b'\n'), "{text:?}");
            assert_eq!(
                fields(&data).unwrap(),
                vec![Some(text.to_owned())],
                "{text:?}"
            );
        }
        assert_eq!(fields(b"\\N\t1").unwrap(), vec![None, Some("1".into())]);
        // PostgreSQL 也可能寫成八進位或十六進位
        assert_eq!(fields(b"\\101\\x42").unwrap(), vec![Some("AB".into())]);
        assert!(fields(b"\\").is_err());
        assert_eq!(rows(b"a\nb\n").unwrap(), vec![&b"a"[..], &b"b"[..]]);
        assert!(rows(b"a").is_err());
    }
}
