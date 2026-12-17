//! 全文索引（IDX-01、IDX-04..08）。SQLite FTS5，永遠可由筆記重建，不另存筆記內容
//! （contentless 索引；摘要由呼叫端讀檔產生）。

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension as _, params};

use crate::inventory::{self, Kind, Record, Stamp};
use crate::markdown::NoteLink;
use crate::query::{Document, linking_to, split_tags};
pub use crate::query::{Filter, Row, modified};
use crate::{NotePath, tokenize};

/// 結構或切詞方式改變時加一，舊索引直接重建（之後由啟動比對補回）。
/// 3：新增 `files` 檔案表（DL-111）。
pub const VERSION: i64 = 3;

pub use rusqlite::Error;
pub type Result<T> = rusqlite::Result<T>;

pub struct Index {
    db: Connection,
}

impl Index {
    pub fn open(file: &Path) -> Result<Self> {
        let db = Connection::open(file)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::from_connection(db)
    }

    pub fn in_memory() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::from_connection(db)
    }

    /// 以已設定好選項的連線初始化索引結構（供服務端共用標準化開啟流程）
    pub fn from_connection(db: Connection) -> Result<Self> {
        db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version != VERSION {
            db.execute_batch(&format!(
                "BEGIN;
                 DROP TABLE IF EXISTS notes; DROP TABLE IF EXISTS links; DROP TABLE IF EXISTS fts;
                 DROP TABLE IF EXISTS files;
                 CREATE TABLE notes(
                     id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
                     hash TEXT NOT NULL, modified INTEGER NOT NULL, tags TEXT NOT NULL,
                     kb TEXT NOT NULL, hidden INTEGER NOT NULL, conflict_of TEXT, source TEXT);
                 CREATE TABLE links(note INTEGER NOT NULL, wiki INTEGER NOT NULL, target TEXT NOT NULL);
                 CREATE INDEX links_note ON links(note);
                 CREATE VIRTUAL TABLE fts USING fts5(
                     title, tags, body, uni, content='', contentless_delete=1,
                     tokenize='unicode61 remove_diacritics 0');
                 CREATE TABLE files(
                     path TEXT PRIMARY KEY, sha256 TEXT NOT NULL, size INTEGER NOT NULL,
                     modified INTEGER NOT NULL, kind TEXT NOT NULL);
                 PRAGMA user_version = {VERSION};
                 COMMIT;"
            ))?;
        }
        Ok(Self { db })
    }

    /// 多筆更新包在同一個交易裡（全量重建用）
    pub fn batch<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.db.execute_batch("BEGIN")?;
        match work(self) {
            Ok(value) => {
                self.db.execute_batch("COMMIT")?;
                Ok(value)
            }
            Err(error) => {
                self.db.execute_batch("ROLLBACK")?;
                Err(error)
            }
        }
    }

    pub fn upsert(
        &mut self,
        path: &NotePath,
        content: &str,
        hash: &str,
        modified: i64,
    ) -> Result<()> {
        let document = Document::parse(path, content);
        let save = self.db.savepoint()?;
        delete(&save, path.as_str())?;
        save.execute(
            "INSERT INTO notes(path, title, hash, modified, tags, kb, hidden, conflict_of, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                path.as_str(),
                document.title,
                hash,
                modified,
                document.tags.join("\n"),
                document.kb.join("\n"),
                document.hidden,
                document.conflict_of,
                document.source,
            ],
        )?;
        let id = save.last_insert_rowid();
        let (title_text, title_uni) = tokenize::index_text(&document.names);
        let (tag_text, tag_uni) = tokenize::index_text(&document.tags.join("\n"));
        let (body_text, body_uni) = tokenize::index_text(document.body);
        save.execute(
            "INSERT INTO fts(rowid, title, tags, body, uni) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                id,
                title_text,
                tag_text,
                body_text,
                format!("{title_uni} {tag_uni} {body_uni}")
            ],
        )?;
        {
            let mut insert =
                save.prepare("INSERT INTO links(note, wiki, target) VALUES (?1, ?2, ?3)")?;
            for link in document.links {
                let (wiki, target) = match link {
                    NoteLink::Wiki(target) => (true, target),
                    NoteLink::Relative(target) => (false, target),
                };
                insert.execute(params![id, wiki, target])?;
            }
        }
        save.commit()
    }

    pub fn remove(&mut self, path: &str) -> Result<()> {
        let save = self.db.savepoint()?;
        delete(&save, path)?;
        save.commit()
    }

    pub fn clear(&mut self) -> Result<()> {
        self.db.execute_batch(
            "SAVEPOINT clear; DELETE FROM notes; DELETE FROM links; DELETE FROM files;
             INSERT INTO fts(fts) VALUES('delete-all'); RELEASE clear;",
        )
    }

    /// 寫入或更新一筆檔案紀錄（DL-111）
    pub fn put_file(&mut self, record: &Record) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO files(path, sha256, size, modified, kind)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                record.path,
                record.sha256,
                record.size,
                record.modified,
                record.kind.as_str()
            ],
        )?;
        Ok(())
    }

    pub fn remove_file(&mut self, path: &str) -> Result<()> {
        self.db
            .execute("DELETE FROM files WHERE path = ?1", params![path])?;
        Ok(())
    }

    /// 路徑 → 大小與修改時間，啟動比對用（DL-111）
    pub fn file_stamps(&self) -> Result<HashMap<String, Stamp>> {
        let mut statement = self.db.prepare("SELECT path, size, modified FROM files")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get(0)?,
                Stamp {
                    size: row.get(1)?,
                    modified: row.get(2)?,
                },
            ))
        })?;
        rows.collect()
    }

    /// 路徑 → （hash、修改時間），啟動時比對用
    pub fn stamps(&self) -> Result<HashMap<String, (String, i64)>> {
        let mut statement = self.db.prepare("SELECT path, hash, modified FROM notes")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?))))?;
        rows.collect()
    }

    /// 讀出整個檔案表（DL-111）；唯讀連線也可用，供 `verify` 使用
    pub fn read_files(connection: &Connection) -> Result<Vec<Record>> {
        let mut statement = connection
            .prepare("SELECT path, sha256, size, modified, kind FROM files ORDER BY path")?;
        let rows = statement.query_map([], |row| {
            let kind: String = row.get(4)?;
            Ok(Record {
                path: row.get(0)?,
                sha256: row.get(1)?,
                size: row.get(2)?,
                modified: row.get(3)?,
                kind: Kind::parse(&kind).unwrap_or(Kind::Other),
            })
        })?;
        rows.collect()
    }

    /// 底層連線，供服務端做統一健康檢查
    pub fn connection(&self) -> &Connection {
        &self.db
    }

    /// 資料庫檔是否還能讀（實際讀取資料表首頁，不做全庫掃描）
    pub fn ping(&self) -> Result<()> {
        self.db
            .query_row("SELECT * FROM notes LIMIT 1", [], |_| Ok(()))
            .optional()?;
        Ok(())
    }

    pub fn count(&self) -> Result<usize> {
        let count: i64 = self
            .db
            .query_row("SELECT count(*) FROM notes", [], |row| row.get(0))?;
        Ok(count as usize)
    }

    /// 以修改時間與 hash 比對資料夾與索引，補上差異（IDX-02）。回傳內容有變的篇數。
    /// 檔案表（DL-111）在同一個交易裡比對：大小與修改時間相同就不重算雜湊。
    pub fn sync(&mut self, root: &Path) -> std::io::Result<usize> {
        let vault = crate::vault::Vault::open(root)?;
        let notes = vault.notes()?;
        let mut stamps = self.stamps().map_err(std::io::Error::other)?;
        // 雜湊在交易開始前算完，免得大檔案拖住寫入
        let known = self.file_stamps().map_err(std::io::Error::other)?;
        let (records, gone_files) = inventory::pending_changes(vault.root(), known)?;
        self.batch(|index| {
            let mut changed = 0;
            for file in &notes {
                let relative = file
                    .strip_prefix(vault.root())
                    .unwrap_or(file)
                    .to_string_lossy()
                    .replace('\\', "/");
                let Ok(path) = NotePath::parse(&relative) else {
                    continue;
                };
                let modified = modified(file);
                let old = stamps.remove(path.as_str());
                if old.as_ref().is_some_and(|(_, stamp)| *stamp == modified) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(file) else {
                    continue;
                };
                let hash = crate::hash::content_hash(&bytes);
                let Ok(content) = String::from_utf8(bytes) else {
                    continue;
                };
                index.upsert(&path, &content, &hash, modified)?;
                if old.is_none_or(|(previous, _)| previous != hash) {
                    changed += 1;
                }
            }
            for gone in stamps.keys() {
                index.remove(gone)?;
                changed += 1;
            }
            for record in &records {
                index.put_file(record)?;
            }
            for gone in &gone_files {
                index.remove_file(gone)?;
            }
            Ok(changed)
        })
        .map_err(std::io::Error::other)
    }

    /// 標題與標籤的權重高於內文。`tag:名稱` 只留有該標籤的筆記（E17）。
    pub fn search(&self, query: &str, filter: &Filter<'_>, limit: usize) -> Result<Vec<Row>> {
        let (tags, words) = split_tags(query);
        let tagged = |row: &Row| {
            tags.iter().all(|tag| {
                row.tags
                    .iter()
                    .any(|have| tokenize::normalize(have) == *tag)
            })
        };
        let Some(expression) = tokenize::fts_query(&words) else {
            if tags.is_empty() {
                return Ok(Vec::new());
            }
            let mut rows = self.list(filter)?;
            rows.retain(tagged);
            rows.truncate(limit);
            return Ok(rows);
        };
        let mut statement = self.db.prepare(
            "SELECT n.path, n.title, n.hash, n.modified, n.tags, n.kb, n.hidden, n.conflict_of,
                    n.source, -bm25(fts, 10.0, 5.0, 1.0, 0.2)
             FROM fts JOIN notes n ON n.id = fts.rowid
             WHERE fts MATCH ?1 ORDER BY bm25(fts, 10.0, 5.0, 1.0, 0.2), n.modified DESC",
        )?;
        let rows = statement.query_map([expression], read_row)?;
        rows.filter(|row| {
            row.as_ref()
                .map_or(true, |row| filter.accepts(row) && tagged(row))
        })
        .take(limit)
        .collect()
    }

    /// 依路徑排序
    pub fn list(&self, filter: &Filter<'_>) -> Result<Vec<Row>> {
        let mut statement = self.db.prepare(
            "SELECT path, title, hash, modified, tags, kb, hidden, conflict_of, source, 0.0
             FROM notes ORDER BY path",
        )?;
        let rows = statement.query_map([], read_row)?;
        rows.filter(|row| row.as_ref().map_or(true, |row| filter.accepts(row)))
            .collect()
    }

    /// 連到 `target` 的筆記（F8）
    pub fn backlinks(&self, target: &NotePath, filter: &Filter<'_>) -> Result<Vec<Row>> {
        let all = self.list(&Filter {
            include_hidden: true,
            ..Filter::default()
        })?;
        let mut statement = self.db.prepare(
            "SELECT n.path, l.wiki, l.target FROM links l JOIN notes n ON n.id = l.note",
        )?;
        let links = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
            .collect::<Result<Vec<(String, bool, String)>>>()?;
        let paths: Vec<&str> = all.iter().map(|row| row.path.as_str()).collect();
        let sources = linking_to(target, &paths, links);
        Ok(all
            .into_iter()
            .filter(|row| sources.contains(&row.path) && filter.accepts(row))
            .collect())
    }
}

fn delete(db: &Connection, path: &str) -> Result<()> {
    db.execute(
        "DELETE FROM fts WHERE rowid IN (SELECT id FROM notes WHERE path = ?1)",
        [path],
    )?;
    db.execute(
        "DELETE FROM links WHERE note IN (SELECT id FROM notes WHERE path = ?1)",
        [path],
    )?;
    db.execute("DELETE FROM notes WHERE path = ?1", [path])?;
    Ok(())
}

fn read_row(row: &rusqlite::Row<'_>) -> Result<Row> {
    let lines = |text: String| text.lines().map(str::to_owned).collect();
    Ok(Row {
        path: row.get(0)?,
        title: row.get(1)?,
        hash: row.get(2)?,
        modified: row.get(3)?,
        tags: lines(row.get(4)?),
        kb: lines(row.get(5)?),
        hidden: row.get(6)?,
        conflict_of: row.get(7)?,
        source: row.get(8)?,
        score: row.get(9)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Index {
        let mut index = Index::in_memory().unwrap();
        let notes = [
            ("工作/週報.md", "# 週報\n本週完成資料庫遷移，見 [[架構]]\n"),
            (
                "架構.md",
                "---\ntags: [設計]\nkb: team\n---\nGPUI 與 Rust。数据同步\n",
            ),
            ("日記/秘密.md", "資料外洩 [[架構]]\n"),
            (
                "私.md",
                "---\nprivate: true\n---\n資料 [週](工作/週報.md)\n",
            ),
            ("雜記.md", "會議紀錄提到週報\n"),
        ];
        for (path, body) in notes {
            index
                .upsert(&NotePath::parse(path).unwrap(), body, "h", 100)
                .unwrap();
        }
        index
    }

    fn paths(rows: Vec<Row>) -> Vec<String> {
        rows.into_iter().map(|row| row.path).collect()
    }

    /// F2、IDX-04：兩字詞與單字命中；標題權重高於內文。
    #[test]
    fn idx04_two_character_words_and_ranking() {
        let index = sample();
        let all = Filter {
            include_hidden: true,
            ..Filter::default()
        };
        let hits = paths(index.search("週報", &all, 10).unwrap());
        assert_eq!(hits[0], "工作/週報.md");
        assert!(hits.contains(&"雜記.md".to_owned()));
        assert_eq!(paths(index.search("紀", &all, 10).unwrap()), ["雜記.md"]);
        assert_eq!(
            paths(index.search("gpu 設計", &all, 10).unwrap()),
            ["架構.md"]
        );
        // 不是子字串就不命中
        assert!(index.search("紀會", &all, 10).unwrap().is_empty());
        assert!(index.search("  ", &all, 10).unwrap().is_empty());
        assert_eq!(index.search("週報", &all, 1).unwrap().len(), 1);
    }

    /// F23：繁簡與兩岸用詞互通。
    #[test]
    fn idx04_traditional_and_simplified() {
        let index = sample();
        let all = Filter::default();
        for query in ["資料", "数据", "數據"] {
            let hits = paths(index.search(query, &all, 10).unwrap());
            assert!(hits.contains(&"架構.md".to_owned()), "{query}: {hits:?}");
        }
    }

    /// F22、IDX-07：agent 範圍拿不到私密筆記。
    #[test]
    fn idx07_hidden_notes_excluded() {
        let index = sample();
        let excluded = vec!["日記".to_owned()];
        let agent = Filter {
            excluded: &excluded,
            ..Filter::default()
        };
        let hits = paths(index.search("資料", &agent, 20).unwrap());
        assert!(!hits.iter().any(|p| p == "私.md" || p.starts_with("日記/")));
        assert_eq!(index.list(&agent).unwrap().len(), 3);
        let target = NotePath::parse("架構.md").unwrap();
        assert_eq!(
            paths(index.backlinks(&target, &agent).unwrap()),
            ["工作/週報.md"]
        );
    }

    /// IDX-05、IDX-06：知識庫篩選與反向連結。
    #[test]
    fn idx05_idx06_collections_and_backlinks() {
        let index = sample();
        let folders = vec!["工作".to_owned()];
        let team = Filter {
            collection: Some(("team", &folders)),
            ..Filter::default()
        };
        assert_eq!(
            paths(index.list(&team).unwrap()),
            ["工作/週報.md", "架構.md"]
        );
        let all = Filter {
            include_hidden: true,
            ..Filter::default()
        };
        let target = NotePath::parse("工作/週報.md").unwrap();
        assert_eq!(paths(index.backlinks(&target, &all).unwrap()), ["私.md"]);
    }

    /// E17、T21：`tag:` 篩選與別名。
    #[test]
    fn e17_tag_filter_and_aliases() {
        let mut index = sample();
        let path = NotePath::parse("別名.md").unwrap();
        index
            .upsert(
                &path,
                "---\ntags: [設計, Rust]\naliases: [代號甲]\n---\n內文\n",
                "h",
                1,
            )
            .unwrap();
        let all = Filter::default();
        assert_eq!(
            paths(index.search("代號甲", &all, 10).unwrap()),
            ["別名.md"]
        );
        assert_eq!(
            paths(index.search("tag:设计 tag:rust", &all, 10).unwrap()),
            ["別名.md"]
        );
        assert_eq!(
            paths(index.search("tag:設計 gpui", &all, 10).unwrap()),
            ["架構.md"]
        );
        assert!(index.search("tag:沒有", &all, 10).unwrap().is_empty());
        assert!(index.search("tag:", &all, 10).unwrap().is_empty());
    }

    #[test]
    fn idx01_upsert_replaces_and_remove_forgets() {
        let mut index = sample();
        let path = NotePath::parse("雜記.md").unwrap();
        index.upsert(&path, "全新內容", "h2", 200).unwrap();
        let all = Filter::default();
        assert!(index.search("紀錄", &all, 10).unwrap().is_empty());
        assert_eq!(index.stamps().unwrap()["雜記.md"], ("h2".to_owned(), 200));
        index.remove("雜記.md").unwrap();
        assert!(index.search("全新", &all, 10).unwrap().is_empty());
        index.clear().unwrap();
        assert_eq!(index.count().unwrap(), 0);
        assert!(index.search("資料", &all, 10).unwrap().is_empty());
    }
}
