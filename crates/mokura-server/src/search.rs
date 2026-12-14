//! 服務端索引的唯一入口：PostgreSQL 全文索引（DBM-13..16、DL-055）。
//! 永遠可由筆記重建，不存筆記本文。
//!
//! - `terms`：倒排表（詞、是否單字、筆記、加權次數），查詢與 BM25 排序靠它。
//! - `segments`：詞的位置，只用來確認三個字以上的詞組真的相連。長筆記分段，
//!   因為單一 `tsvector` 的位置值最大 16,383、同一詞最多 256 個位置。

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use mokura_core::hash::content_hash;
use mokura_core::query::{Document, fold_path, linking_to, split_tags};
pub use mokura_core::query::{Filter, Row, modified};
use mokura_core::tokenize::{self, Atom};
use mokura_core::{NotePath, markdown::NoteLink};
use postgres::Transaction;
use postgres::types::ToSql;

use crate::db::{Db, Settings, migrate};
use crate::error::Result;

/// `search` schema。切詞方式或結構改變時在尾端新增一項（刪掉舊表重建），
/// 內容由啟動時的比對補回。
pub const SCHEMA: &[&str] = &["CREATE TABLE notes(
        id bigserial PRIMARY KEY, path text COLLATE \"C\" NOT NULL UNIQUE,
        folded text COLLATE \"C\" NOT NULL, title text NOT NULL, hash text NOT NULL,
        modified bigint NOT NULL, tags text NOT NULL, tag_keys text[] NOT NULL,
        kb text[] NOT NULL, hidden boolean NOT NULL, conflict_of text, source text,
        len int NOT NULL);
     CREATE TABLE links(
        note bigint NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
        wiki boolean NOT NULL, target text NOT NULL);
     CREATE INDEX links_note ON links(note);
     CREATE TABLE terms(
        lexeme text COLLATE \"C\" NOT NULL, single boolean NOT NULL,
        note bigint NOT NULL REFERENCES notes(id) ON DELETE CASCADE, weight real NOT NULL,
        CONSTRAINT terms_pkey PRIMARY KEY(lexeme, single, note) INCLUDE (weight));
     CREATE INDEX terms_note ON terms(note);
     CREATE TABLE segments(
        note bigint NOT NULL REFERENCES notes(id) ON DELETE CASCADE, seq int NOT NULL,
        vec tsvector NOT NULL, PRIMARY KEY(note, seq));"];

/// 欄位權重（與 SQLite 版的 bm25 參數相同）
const TITLE: f32 = 10.0;
const TAGS: f32 = 5.0;
const BODY: f32 = 1.0;
const SINGLE: f32 = 0.2;

/// 一段最多幾個詞（`tsvector` 的位置值上限 16,383）
const SEGMENT_TOKENS: usize = 8000;
/// 同一詞在一段裡最多出現幾次（上限 256）
const SEGMENT_REPEAT: usize = 254;
/// 相鄰兩段重疊的詞數，讓跨段的詞組仍在某一段內完整
const OVERLAP: usize = 64;
/// 詞的長度上限（字元）；超過的部分不索引
pub(crate) const LEXEME_CHARS: usize = 100;
/// 一個詞組單位最多幾個雙字；更長的切開來各自比對
const PHRASE: usize = 48;
/// 查詢字串的長度上限（字元）
const QUERY_CHARS: usize = 500;
/// 一批寫入大約的傳輸量上限
const BATCH_BYTES: usize = 4 << 20;
/// 空索引要建超過這麼多篇時，先拿掉索引、寫完再建（實測快三分之一）
const BULK_NOTES: usize = 500;

/// 寫入索引前先算好的一篇筆記
pub struct Prepared {
    path: String,
    title: String,
    hash: String,
    modified: i64,
    tags: String,
    tag_keys: Vec<String>,
    kb: Vec<String>,
    hidden: bool,
    conflict_of: Option<String>,
    source: Option<String>,
    len: i32,
    /// （詞, 是否單字）→ 加權次數
    terms: HashMap<(String, bool), f32>,
    segments: Vec<String>,
    links: Vec<(bool, String)>,
}

/// PostgreSQL 的文字不能含 NUL
pub(crate) fn clean(text: &str) -> String {
    text.replace('\0', "")
}

pub(crate) fn clip(lexeme: &str) -> String {
    lexeme.chars().take(LEXEME_CHARS).collect()
}

/// `tsvector`／`tsquery` 文字格式中的詞
pub(crate) fn quote(lexeme: &str) -> String {
    format!("'{}'", lexeme.replace('\\', "\\\\").replace('\'', "''"))
}

struct Token {
    lexeme: String,
    /// 欄位開頭：與前一欄的最後一詞不可相連
    gap: bool,
}

impl Prepared {
    pub fn new(path: &NotePath, content: &str, hash: &str, modified: i64) -> Self {
        let document = Document::parse(path, content);
        let mut tokens = Vec::new();
        let mut terms: HashMap<(String, bool), f32> = HashMap::new();
        let mut len = 0usize;
        let tags = document.tags.join("\n");
        for (text, weight) in [
            (document.names.as_str(), TITLE),
            (tags.as_str(), TAGS),
            (document.body, BODY),
        ] {
            let (stream, singles) = tokenize::index_text(text);
            for (at, word) in stream.split(' ').filter(|w| !w.is_empty()).enumerate() {
                let lexeme = clip(word);
                *terms.entry((lexeme.clone(), false)).or_default() += weight;
                len += 1;
                tokens.push(Token {
                    lexeme,
                    gap: at == 0,
                });
            }
            for single in singles.split(' ').filter(|w| !w.is_empty()) {
                *terms.entry((single.to_owned(), true)).or_default() += SINGLE;
                len += 1;
            }
        }
        let links = document
            .links
            .into_iter()
            .map(|link| match link {
                NoteLink::Wiki(target) => (true, clean(&target)),
                NoteLink::Relative(target) => (false, clean(&target)),
            })
            .collect();
        Self {
            path: path.as_str().to_owned(),
            title: clean(&document.title),
            hash: hash.to_owned(),
            modified,
            tag_keys: document
                .tags
                .iter()
                .map(|tag| clean(&tokenize::normalize(tag)))
                .collect(),
            tags: clean(&tags),
            kb: document.kb.iter().map(|kb| clean(kb)).collect(),
            hidden: document.hidden,
            conflict_of: document.conflict_of.map(|text| clean(&text)),
            source: document.source.map(|text| clean(&text)),
            len: i32::try_from(len).unwrap_or(i32::MAX),
            terms,
            segments: segments(&tokens),
            links,
        }
    }

    /// 大約佔多少傳輸量，用來分批
    pub fn weight(&self) -> usize {
        self.terms.len() * 24 + self.segments.iter().map(String::len).sum::<usize>()
    }
}

/// 把詞流切成 `tsvector` 文字，每段都在位置上限內
fn segments(tokens: &[Token]) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < tokens.len() {
        let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
        let (mut at, mut end) = (0, start);
        while end < tokens.len() && end - start < SEGMENT_TOKENS {
            let token = &tokens[end];
            let list = positions.entry(&token.lexeme).or_default();
            if list.len() >= SEGMENT_REPEAT {
                break;
            }
            at += if token.gap { 2 } else { 1 };
            list.push(at);
            end += 1;
        }
        let mut text = String::new();
        for (lexeme, list) in positions.iter().filter(|(_, list)| !list.is_empty()) {
            text.push_str(&quote(lexeme));
            for (index, position) in list.iter().enumerate() {
                let separator = if index == 0 { ':' } else { ',' };
                let _ = write!(text, "{separator}{position}");
            }
            text.push(' ');
        }
        out.push(text);
        if end >= tokens.len() {
            break;
        }
        start = end.saturating_sub(OVERLAP).max(start + 1);
    }
    out
}

/// 累積到一定大小就寫出
#[derive(Default)]
struct Batch {
    notes: Vec<Prepared>,
    bytes: usize,
}

impl Batch {
    fn push(&mut self, transaction: &mut Transaction<'_>, note: Prepared) -> Result<()> {
        // 同一批不可有兩個相同路徑
        if self.notes.iter().any(|other| other.path == note.path) {
            self.notes.retain(|other| other.path != note.path);
        }
        self.bytes += note.weight();
        self.notes.push(note);
        if self.bytes >= BATCH_BYTES {
            self.flush(transaction)?;
        }
        Ok(())
    }

    fn flush(&mut self, transaction: &mut Transaction<'_>) -> Result<()> {
        if !self.notes.is_empty() {
            write(transaction, &self.notes)?;
        }
        self.notes.clear();
        self.bytes = 0;
        Ok(())
    }
}

fn delete(transaction: &mut Transaction<'_>, paths: &[String]) -> Result<()> {
    if !paths.is_empty() {
        transaction.execute("DELETE FROM notes WHERE path = ANY($1)", &[&paths])?;
    }
    Ok(())
}

/// 以新內容取代同路徑的筆記
fn write(transaction: &mut Transaction<'_>, notes: &[Prepared]) -> Result<()> {
    let paths: Vec<&str> = notes.iter().map(|n| n.path.as_str()).collect();
    transaction.execute("DELETE FROM notes WHERE path = ANY($1)", &[&paths])?;
    let mut ids = Vec::with_capacity(notes.len());
    let insert = transaction.prepare(
        "INSERT INTO notes(path, folded, title, hash, modified, tags, tag_keys, kb, hidden,
                           conflict_of, source, len)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING id",
    )?;
    for note in notes {
        let row = transaction.query_one(
            &insert,
            &[
                &note.path,
                &fold_path(&note.path),
                &note.title,
                &note.hash,
                &note.modified,
                &note.tags,
                &note.tag_keys,
                &note.kb,
                &note.hidden,
                &note.conflict_of,
                &note.source,
                &note.len,
            ],
        )?;
        ids.push(row.get::<_, i64>(0));
    }

    // 詞只有文字與數字，COPY 的文字格式不需要跳脫
    let mut copy = transaction.copy_in("COPY terms(lexeme, single, note, weight) FROM STDIN")?;
    let mut buffer = String::new();
    for (note, id) in notes.iter().zip(&ids) {
        for ((lexeme, single), weight) in &note.terms {
            let _ = writeln!(buffer, "{lexeme}\t{single}\t{id}\t{weight}");
        }
        if buffer.len() > 1 << 20 {
            copy.write_all(buffer.as_bytes())?;
            buffer.clear();
        }
    }
    copy.write_all(buffer.as_bytes())?;
    copy.finish()?;

    let (mut owners, mut order, mut vectors) = (Vec::new(), Vec::new(), Vec::new());
    let (mut linking, mut wiki, mut targets) = (Vec::new(), Vec::new(), Vec::new());
    for (note, id) in notes.iter().zip(&ids) {
        for (seq, vector) in (0_i32..).zip(&note.segments) {
            owners.push(*id);
            order.push(seq);
            vectors.push(vector.as_str());
        }
        for (is_wiki, target) in &note.links {
            linking.push(*id);
            wiki.push(*is_wiki);
            targets.push(target.as_str());
        }
    }
    transaction.execute(
        "INSERT INTO segments(note, seq, vec)
         SELECT n, s, v::tsvector FROM unnest($1::int8[], $2::int4[], $3::text[]) AS t(n, s, v)",
        &[&owners, &order, &vectors],
    )?;
    transaction.execute(
        "INSERT INTO links(note, wiki, target)
         SELECT * FROM unnest($1::int8[], $2::bool[], $3::text[])",
        &[&linking, &wiki, &targets],
    )?;
    Ok(())
}

/// SQL 參數清單；`add` 回傳佔位符
#[derive(Default)]
struct Params(Vec<Box<dyn ToSql + Sync>>);

impl Params {
    fn add(&mut self, value: impl ToSql + Sync + 'static) -> String {
        self.0.push(Box::new(value));
        format!("${}", self.0.len())
    }

    fn borrowed(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.0.iter().map(|value| value.as_ref() as _).collect()
    }
}

/// 查詢結果要的欄位
const COLUMNS: &str =
    "notes.path, notes.title, notes.hash, notes.modified, notes.tags, notes.kb, notes.hidden,
     notes.conflict_of, notes.source";

fn row(row: &postgres::Row, score: f64) -> Row {
    let tags: String = row.get("tags");
    Row {
        path: row.get("path"),
        title: row.get("title"),
        hash: row.get("hash"),
        modified: row.get("modified"),
        tags: tags.lines().map(str::to_owned).collect(),
        kb: row.get("kb"),
        hidden: row.get("hidden"),
        conflict_of: row.get("conflict_of"),
        source: row.get("source"),
        score,
    }
}

/// 資料夾底下的筆記以什麼開頭；整個筆記庫是空字串
fn prefix(folder: &str) -> String {
    let folder = fold_path(&clean(folder).replace('\u{1}', "").replace('\\', "/"))
        .trim_matches('/')
        .to_owned();
    if folder.is_empty() {
        folder
    } else {
        format!("{folder}/")
    }
}

/// [`Filter::accepts`] 的 SQL 版，另加 `tag:` 條件
fn conditions(filter: &Filter<'_>, tags: &[String], params: &mut Params) -> String {
    let mut all = Vec::new();
    if !filter.include_hidden {
        all.push("NOT notes.hidden".to_owned());
        let excluded: Vec<String> = filter
            .excluded
            .iter()
            .filter(|folder| !folder.is_empty())
            .map(|folder| prefix(folder))
            .collect();
        if !excluded.is_empty() {
            let excluded = params.add(excluded);
            all.push(format!(
                "NOT EXISTS (SELECT 1 FROM unnest({excluded}::text[]) AS p WHERE starts_with(notes.folded, p))"
            ));
        }
    }
    if let Some(folder) = filter.folder {
        all.push(format!(
            "starts_with(notes.folded, {})",
            params.add(prefix(folder))
        ));
    }
    if let Some(since) = filter.since {
        all.push(format!("notes.modified >= {}", params.add(since)));
    }
    let member = |(name, folders): (&str, &[String]), params: &mut Params| {
        let name = params.add(clean(name));
        let folders: Vec<String> = folders.iter().map(|folder| prefix(folder)).collect();
        let folders = params.add(folders);
        format!(
            "({name} = ANY(notes.kb) OR EXISTS (SELECT 1 FROM unnest({folders}::text[]) AS p WHERE starts_with(notes.folded, p)))"
        )
    };
    if let Some(collection) = filter.collection {
        all.push(member(collection, params));
    }
    if !filter.within.is_empty() {
        let any: Vec<String> = filter
            .within
            .iter()
            .map(|one| member(*one, params))
            .collect();
        all.push(format!("({})", any.join(" OR ")));
    }
    if !tags.is_empty() {
        let tags: Vec<String> = tags.iter().map(|tag| clean(tag)).collect();
        all.push(format!("notes.tag_keys @> {}::text[]", params.add(tags)));
    }
    if all.is_empty() {
        "TRUE".to_owned()
    } else {
        all.join(" AND ")
    }
}

/// 查詢單位：倒排表的一段 SQL，加上需要時確認詞組相連的 `tsquery`
#[derive(PartialEq)]
enum Unit {
    Gram(String),
    Single(String),
    Prefix(String),
    Phrase(Vec<String>),
}

/// 解析後的查詢：`terms` 全部要命中；每一詞的任一寫法命中即可，寫法內的單位全部要命中
struct Compiled {
    units: Vec<Unit>,
    terms: Vec<Vec<Vec<usize>>>,
}

fn compile(words: &str) -> Compiled {
    let words: String = words.chars().take(QUERY_CHARS).collect();
    let mut units: Vec<Unit> = Vec::new();
    let mut terms = Vec::new();
    for term in tokenize::parse_query(&words) {
        let alternatives = term
            .alternatives
            .into_iter()
            .map(|atoms| {
                let mut ids = Vec::new();
                for atom in atoms {
                    let split = match atom {
                        Atom::Single(c) => vec![Unit::Single(c)],
                        Atom::Prefix(word) => vec![Unit::Prefix(clip(&word))],
                        Atom::Phrase(grams) if grams.len() == 1 => {
                            vec![Unit::Gram(grams[0].clone())]
                        }
                        Atom::Phrase(grams) => grams
                            .chunks(PHRASE)
                            .map(|chunk| Unit::Phrase(chunk.to_vec()))
                            .collect(),
                    };
                    for unit in split {
                        let id = units.iter().position(|u| *u == unit).unwrap_or_else(|| {
                            units.push(unit);
                            units.len() - 1
                        });
                        ids.push(id);
                    }
                }
                ids
            })
            .collect();
        terms.push(alternatives);
    }
    Compiled { units, terms }
}

impl Compiled {
    fn condition(&self, one: impl Fn(usize) -> String) -> String {
        let terms: Vec<String> = self
            .terms
            .iter()
            .map(|alternatives| {
                let alternatives: Vec<String> = alternatives
                    .iter()
                    .map(|ids| {
                        let ids: Vec<String> = ids.iter().map(|id| one(*id)).collect();
                        format!("({})", ids.join(" AND "))
                    })
                    .collect();
                format!("({})", alternatives.join(" OR "))
            })
            .collect();
        terms.join(" AND ")
    }

    /// 排序與 FTS5 的 bm25 相同（k1 = 1.2、b = 0.75，欄位加權後的次數）。
    /// 詞組先以雙字找候選並排序，再由高分往下確認相連，湊滿筆數就停。
    /// 子查詢都標 `MATERIALIZED`：併進主查詢後會逐列重算（實測差兩百倍）。
    fn sql(&self, filter: &Filter<'_>, tags: &[String], limit: usize) -> (String, Params) {
        let mut params = Params::default();
        let mut union = Vec::new();
        let mut verify = Vec::new();
        for (i, unit) in self.units.iter().enumerate() {
            let select = format!("SELECT {i} AS unit, note, weight::float8 AS tf FROM terms");
            let mut phrase = None;
            union.push(match unit {
                Unit::Gram(gram) => format!(
                    "{select} WHERE lexeme = {} AND NOT single",
                    params.add(gram.clone())
                ),
                Unit::Single(c) => {
                    format!(
                        "{select} WHERE lexeme = {} AND single",
                        params.add(c.clone())
                    )
                }
                Unit::Prefix(word) => {
                    let from = params.add(word.clone());
                    let to = params.add(format!("{word}\u{10FFFF}"));
                    format!(
                        "SELECT {i} AS unit, note, sum(weight)::float8 AS tf FROM terms
                         WHERE lexeme >= {from} AND lexeme < {to} AND NOT single GROUP BY note"
                    )
                }
                Unit::Phrase(grams) => {
                    let mut distinct = grams.clone();
                    distinct.sort();
                    distinct.dedup();
                    let needed = distinct.len();
                    let distinct = params.add(distinct);
                    let chain: Vec<String> = grams.iter().map(|gram| quote(gram)).collect();
                    phrase = Some(chain.join(" <-> "));
                    format!(
                        "SELECT {i} AS unit, note, min(weight)::float8 AS tf FROM terms
                         WHERE lexeme = ANY({distinct}) AND NOT single
                         GROUP BY note HAVING count(*) = {needed}"
                    )
                }
            });
            verify.push(phrase);
        }
        let conditions = conditions(filter, tags, &mut params);
        let chains: Vec<Option<String>> = verify
            .into_iter()
            .map(|chain| chain.map(|chain| params.add(chain)))
            .collect();
        let limit = params.add(i64::try_from(limit).unwrap_or(i64::MAX));

        let columns: Vec<String> = (0..self.units.len())
            .map(|i| {
                format!(
                    "greatest(ln(((SELECT count(*) FROM notes) - count(*) FILTER (WHERE unit = {i}) + 0.5)
                     / (count(*) FILTER (WHERE unit = {i}) + 0.5)), 0.000001)::float8 AS idf{i}"
                )
            })
            .collect();
        let idf: Vec<String> = (0..self.units.len())
            .map(|i| format!("WHEN {i} THEN d.idf{i}"))
            .collect();
        let has: Vec<String> = (0..self.units.len())
            .map(|i| format!("bool_or(h.unit = {i}) AS has{i}"))
            .collect();
        let candidate = self.condition(|i| format!("bool_or(h.unit = {i})"));
        let exact = self.condition(|i| match &chains[i] {
            None => format!("r.has{i}"),
            Some(chain) => format!(
                "(r.has{i} AND EXISTS (SELECT 1 FROM segments s WHERE s.note = r.id AND s.vec @@ {chain}::text::tsquery))"
            ),
        });
        let sql = format!(
            "WITH h AS MATERIALIZED ({union}),
             d AS MATERIALIZED (SELECT {columns} FROM h),
             a AS MATERIALIZED (SELECT avg(len)::float8 AS avg FROM notes)
             SELECT * FROM (
               SELECT notes.id, {COLUMNS}, {has},
                 sum((CASE h.unit {idf} END) * h.tf * 2.2
                     / (h.tf + 1.2 * (0.25 + 0.75 * notes.len / a.avg))) AS score
               FROM h CROSS JOIN d CROSS JOIN a JOIN notes ON notes.id = h.note
               WHERE {conditions}
               GROUP BY notes.id
               HAVING {candidate}
               ORDER BY score DESC, notes.modified DESC, notes.path
               OFFSET 0) r
             WHERE {exact}
             LIMIT {limit}",
            union = union.join(" UNION ALL "),
            columns = columns.join(", "),
            has = has.join(", "),
            idf = idf.join(" "),
        );
        (sql, params)
    }
}

pub struct SearchIndex {
    pub(crate) db: Db,
}

impl SearchIndex {
    pub fn open(settings: &Settings) -> Result<Self> {
        let mut db = Db::open(settings, "search")?;
        migrate(&mut db, SCHEMA)?;
        Ok(Self { db })
    }

    pub fn upsert(
        &mut self,
        path: &NotePath,
        content: &str,
        hash: &str,
        modified: i64,
    ) -> Result<()> {
        let note = Prepared::new(path, content, hash, modified);
        let mut transaction = self.db.client()?.transaction()?;
        write(&mut transaction, std::slice::from_ref(&note))?;
        transaction.commit()?;
        Ok(())
    }

    /// 寫入完成事件（WRT-13）：依磁碟現況更新這些路徑；檔案不在就移出索引
    pub fn apply(&mut self, vault: &Path, paths: &[String]) -> Result<()> {
        let mut transaction = self.db.client()?.transaction()?;
        let mut batch = Batch::default();
        let mut gone = Vec::new();
        for relative in paths {
            let Ok(path) = NotePath::parse(relative) else {
                continue;
            };
            if !path.is_note() {
                continue;
            }
            let content = match path.find(vault)? {
                Some(file) if file.is_file() => {
                    let bytes = std::fs::read(&file)?;
                    let hash = content_hash(&bytes);
                    String::from_utf8(bytes)
                        .ok()
                        .map(|content| (content, hash, modified(&file)))
                }
                _ => None,
            };
            match content {
                Some((content, hash, stamp)) => batch.push(
                    &mut transaction,
                    Prepared::new(&path, &content, &hash, stamp),
                )?,
                None => gone.push(path.as_str().to_owned()),
            }
        }
        batch.flush(&mut transaction)?;
        delete(&mut transaction, &gone)?;
        transaction.commit()?;
        Ok(())
    }

    /// 以修改時間與 hash 比對筆記庫與索引，補上差異（IDX-02）。回傳內容有變的篇數。
    pub fn sync(&mut self, root: &Path) -> Result<usize> {
        let vault = mokura_core::vault::Vault::open(root)?;
        let notes = vault.notes()?;
        let mut stamps = self.stamps()?;
        let bulk = stamps.is_empty() && notes.len() > BULK_NOTES;
        let client = self.db.client()?;
        let mut transaction = client.transaction()?;
        let mut batch = Batch::default();
        let mut changed = 0;
        let mut touched = 0;
        if bulk {
            transaction.batch_execute(
                "SET LOCAL statement_timeout = 0;
                 ALTER TABLE terms DROP CONSTRAINT terms_pkey;
                 DROP INDEX terms_note;",
            )?;
        }
        for file in &notes {
            let relative = file
                .strip_prefix(vault.root())
                .unwrap_or(file)
                .to_string_lossy()
                .replace('\\', "/");
            let Ok(path) = NotePath::parse(&relative) else {
                continue;
            };
            let stamp = modified(file);
            let old = stamps.remove(path.as_str());
            if old.as_ref().is_some_and(|(_, known)| *known == stamp) {
                continue;
            }
            let Ok(bytes) = std::fs::read(file) else {
                continue;
            };
            let hash = content_hash(&bytes);
            let Ok(content) = String::from_utf8(bytes) else {
                continue;
            };
            if old.is_none_or(|(previous, _)| previous != hash) {
                changed += 1;
            }
            touched += 1;
            batch.push(
                &mut transaction,
                Prepared::new(&path, &content, &hash, stamp),
            )?;
        }
        batch.flush(&mut transaction)?;
        let gone: Vec<String> = stamps.into_keys().collect();
        changed += gone.len();
        delete(&mut transaction, &gone)?;
        if bulk {
            transaction.batch_execute(
                "ALTER TABLE terms ADD CONSTRAINT terms_pkey
                     PRIMARY KEY(lexeme, single, note) INCLUDE (weight);
                 CREATE INDEX terms_note ON terms(note);",
            )?;
        }
        transaction.commit()?;
        if touched > BULK_NOTES {
            // 大量寫入後立刻更新統計，免得查詢計畫沿用舊的估計
            client.batch_execute("SET statement_timeout = 0")?;
            for table in ["notes", "links", "terms", "segments"] {
                client.batch_execute(&format!("VACUUM ANALYZE {table}"))?;
            }
            client.batch_execute("RESET statement_timeout")?;
        }
        Ok(changed)
    }

    pub fn remove(&mut self, path: &str) -> Result<()> {
        if !path.contains('\0') {
            self.db
                .client()?
                .execute("DELETE FROM notes WHERE path = $1", &[&path])?;
        }
        Ok(())
    }

    pub fn clear(&mut self) -> Result<()> {
        self.db
            .client()?
            .batch_execute("TRUNCATE notes, links, terms, segments")?;
        Ok(())
    }

    /// 路徑 → （hash、修改時間），啟動時比對用
    pub fn stamps(&mut self) -> Result<HashMap<String, (String, i64)>> {
        let rows = self
            .db
            .client()?
            .query("SELECT path, hash, modified FROM notes", &[])?;
        Ok(rows
            .iter()
            .map(|row| (row.get(0), (row.get(1), row.get(2))))
            .collect())
    }

    /// 標題與標籤的權重高於內文。`tag:名稱` 只留有該標籤的筆記（E17）。
    pub fn search(&mut self, query: &str, filter: &Filter<'_>, limit: usize) -> Result<Vec<Row>> {
        let (tags, words) = split_tags(query);
        let compiled = compile(&words);
        if compiled.terms.is_empty() {
            if tags.is_empty() {
                return Ok(Vec::new());
            }
            let mut params = Params::default();
            let conditions = conditions(filter, &tags, &mut params);
            let limit = params.add(i64::try_from(limit).unwrap_or(i64::MAX));
            let sql = format!(
                "SELECT {COLUMNS} FROM notes WHERE {conditions} ORDER BY path LIMIT {limit}"
            );
            let rows = self.db.client()?.query(&sql, &params.borrowed())?;
            return Ok(rows.iter().map(|r| row(r, 0.0)).collect());
        }
        let (sql, params) = compiled.sql(filter, &tags, limit);
        let rows = self.db.client()?.query(&sql, &params.borrowed())?;
        Ok(rows.iter().map(|r| row(r, r.get("score"))).collect())
    }

    /// 依路徑排序
    pub fn list(&mut self, filter: &Filter<'_>) -> Result<Vec<Row>> {
        let mut params = Params::default();
        let conditions = conditions(filter, &[], &mut params);
        let sql = format!("SELECT {COLUMNS} FROM notes WHERE {conditions} ORDER BY path");
        let rows = self.db.client()?.query(&sql, &params.borrowed())?;
        Ok(rows.iter().map(|r| row(r, 0.0)).collect())
    }

    /// 連到 `target` 的筆記（F8）
    pub fn backlinks(&mut self, target: &NotePath, filter: &Filter<'_>) -> Result<Vec<Row>> {
        let client = self.db.client()?;
        let paths: Vec<String> = client
            .query("SELECT path FROM notes ORDER BY path", &[])?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let links: Vec<(String, bool, String)> = client
            .query(
                "SELECT n.path, l.wiki, l.target FROM links l JOIN notes n ON n.id = l.note",
                &[],
            )?
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect();
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let sources = linking_to(target, &paths, links);
        let mut found = self.list(filter)?;
        found.retain(|row| sources.contains(&row.path));
        Ok(found)
    }

    /// 資料庫是否可用
    pub fn ping(&mut self) -> Result<()> {
        self.db.ping()
    }

    pub fn count(&mut self) -> Result<usize> {
        let count: i64 = self
            .db
            .client()?
            .query_one("SELECT count(*) FROM notes", &[])?
            .get(0);
        Ok(usize::try_from(count).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::testing::Schemas;

    fn open() -> (Schemas, SearchIndex) {
        let schemas = Schemas::new();
        let index = SearchIndex::open(&schemas.0).unwrap();
        (schemas, index)
    }

    fn put(index: &mut SearchIndex, path: &str, content: &str, hash: &str) {
        index
            .upsert(&NotePath::parse(path).unwrap(), content, hash, 100)
            .unwrap();
    }

    fn rows(index: &mut SearchIndex, table: &str) -> i64 {
        index
            .db
            .client()
            .unwrap()
            .query_one(&format!("SELECT count(*) FROM {table}"), &[])
            .unwrap()
            .get(0)
    }

    /// 與 `mokura_core::index` 測試相同的筆記，加上大小寫與權限的情況
    const SAMPLE: &[(&str, &str)] = &[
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
        (
            "別名.md",
            "---\ntags: [設計, Rust]\naliases: [代號甲]\n---\n內文\n",
        ),
        ("Projects/X/計畫.md", "伺服器部署的計畫與資料備份\n"),
        ("工作本.md", "伺服器與部署分開寫：伺服，器\n"),
    ];

    fn both() -> (Schemas, SearchIndex, mokura_core::index::Index) {
        let (schemas, mut pg) = open();
        let mut lite = mokura_core::index::Index::in_memory().unwrap();
        for (at, (path, content)) in SAMPLE.iter().enumerate() {
            let path = NotePath::parse(path).unwrap();
            let modified = 100 + at as i64;
            pg.upsert(&path, content, "h", modified).unwrap();
            lite.upsert(&path, content, "h", modified).unwrap();
        }
        (schemas, pg, lite)
    }

    fn paths(rows: Vec<Row>) -> Vec<String> {
        rows.into_iter().map(|row| row.path).collect()
    }

    fn sorted(mut paths: Vec<String>) -> Vec<String> {
        paths.sort();
        paths
    }

    /// F2、F23、IDX-04、IDX-05、IDX-07：兩種引擎的命中集合、第一名與篩選結果一致。
    #[test]
    fn dbm14_same_results_as_sqlite() {
        let (_schemas, mut pg, lite) = both();
        let folders = vec!["projects/x".to_owned()];
        let work = vec!["工作".to_owned()];
        let excluded = vec!["日記".to_owned()];
        let within: [(&str, &[String]); 2] = [("team", &[]), ("work", &work)];
        let filters = [
            Filter {
                include_hidden: true,
                ..Filter::default()
            },
            Filter {
                excluded: &excluded,
                ..Filter::default()
            },
            Filter {
                include_hidden: true,
                folder: Some("/PROJECTS/"),
                ..Filter::default()
            },
            Filter {
                include_hidden: true,
                collection: Some(("x", &folders)),
                ..Filter::default()
            },
            Filter {
                include_hidden: true,
                within: &within,
                ..Filter::default()
            },
            Filter {
                include_hidden: true,
                since: Some(104),
                ..Filter::default()
            },
        ];
        let queries = [
            "週報",
            "紀",
            "gpu 設計",
            "紀會",
            "  ",
            "資料",
            "数据",
            "數據",
            "代號甲",
            "會議紀錄",
            "伺服器",
            "伺服器部署",
            "伺服器 部署",
            "資料庫遷移",
            "rus",
            "RUST 设计",
            "tag:設計",
            "tag:设计 tag:rust",
            "tag:設計 gpui",
            "tag:沒有",
            "tag:",
            "不存在詞",
            "'); DROP TABLE notes; --",
            "a' | b & !c <-> d:*",
        ];
        for (number, filter) in filters.iter().enumerate() {
            for query in queries {
                let expected = paths(lite.search(query, filter, 50).unwrap());
                let got = paths(pg.search(query, filter, 50).unwrap());
                let context = format!("篩選 {number} {query:?}: {expected:?} / {got:?}");
                assert_eq!(sorted(got.clone()), sorted(expected.clone()), "{context}");
                assert_eq!(got.first(), expected.first(), "{context}");
            }
        }
        let all = &filters[0];
        assert_eq!(pg.search("週報", all, 1).unwrap().len(), 1);
        let hit = &pg.search("代號甲", all, 5).unwrap()[0];
        assert_eq!(hit.tags, ["設計", "Rust"]);
        assert!(hit.score > 0.0);
        assert_eq!(pg.count().unwrap(), SAMPLE.len());
    }

    /// IDX-05、IDX-06、IDX-07：列出與反向連結和 SQLite 版一致。
    #[test]
    fn dbm15_list_and_backlinks() {
        let (_schemas, mut pg, lite) = both();
        let excluded = vec!["日記".to_owned()];
        let folders = vec!["工作".to_owned()];
        for filter in [
            Filter {
                include_hidden: true,
                ..Filter::default()
            },
            Filter {
                excluded: &excluded,
                ..Filter::default()
            },
            Filter {
                collection: Some(("team", &folders)),
                ..Filter::default()
            },
        ] {
            assert_eq!(
                paths(pg.list(&filter).unwrap()),
                paths(lite.list(&filter).unwrap())
            );
            for target in ["架構.md", "工作/週報.md", "沒有.md"] {
                let target = NotePath::parse(target).unwrap();
                assert_eq!(
                    paths(pg.backlinks(&target, &filter).unwrap()),
                    paths(lite.backlinks(&target, &filter).unwrap()),
                    "{target}"
                );
            }
        }
        // L2：含反斜線或單純 '/' 的 excluded 與 SQLite 一致；'/' 是全部隱藏（fail-closed）
        let win_excluded = vec!["日記\\".to_owned(), "/".to_owned()];
        let win_filter = Filter {
            excluded: &win_excluded,
            ..Filter::default()
        };
        assert_eq!(
            paths(pg.list(&win_filter).unwrap()),
            paths(lite.list(&win_filter).unwrap())
        );
        assert!(pg.list(&win_filter).unwrap().is_empty());
        let target = NotePath::parse("架構.md").unwrap();
        assert_eq!(pg.backlinks(&target, &Filter::default()).unwrap().len(), 2);
    }

    /// 詞組要真的相連：雙字都在但分開的不算；很長的詞組切開比對。
    #[test]
    fn dbm14_phrases_must_be_contiguous() {
        let (_schemas, mut pg) = open();
        let long: String = (0..200)
            .map(|n| char::from_u32(0x4e00 + n * 7).unwrap())
            .collect();
        put(&mut pg, "a.md", &format!("前言{long}後記"), "1");
        put(&mut pg, "b.md", "伺服、中、服器", "2");
        let all = Filter::default();
        assert!(pg.search("伺服器", &all, 10).unwrap().is_empty());
        assert_eq!(paths(pg.search(&long, &all, 10).unwrap()), ["a.md"]);
        let broken = format!("{}末", long.chars().take(120).collect::<String>());
        assert!(pg.search(&broken, &all, 10).unwrap().is_empty());
        assert!(pg.search(&"甲".repeat(5000), &all, 10).unwrap().is_empty());
    }

    /// IDX-01、IDX-02：取代與移除後不留下舊資料；NUL 不會讓寫入失敗。
    #[test]
    fn dbm13_replace_and_remove_leave_nothing_behind() {
        let (_schemas, mut index) = open();
        put(
            &mut index,
            "a.md",
            "---\ntags: [x\0]\n---\n舊內容 [[b]]\n",
            "1",
        );
        let before = rows(&mut index, "terms");
        put(&mut index, "a.md", "新\0\n", "2");
        assert_eq!(index.count().unwrap(), 1);
        assert_eq!(index.stamps().unwrap()["a.md"], ("2".to_owned(), 100));
        assert!(rows(&mut index, "terms") < before);
        assert_eq!(rows(&mut index, "links"), 0);
        index.remove("a.md").unwrap();
        for table in ["notes", "terms", "segments", "links"] {
            assert_eq!(rows(&mut index, table), 0, "{table}");
        }
        put(&mut index, "b.md", "內容\n", "3");
        index.clear().unwrap();
        assert_eq!(index.count().unwrap(), 0);
    }

    /// DL-055：超過 `tsvector` 位置上限的筆記分段寫入，重複字與超長英數字也寫得進去。
    #[test]
    fn dbm13_long_and_degenerate_notes() {
        let (_schemas, mut index) = open();
        let prose: String = (0..120_000)
            .map(|n| char::from_u32(0x4e00 + (n * 7919) % 3000).unwrap())
            .collect();
        put(&mut index, "長.md", &prose, "1");
        let long = rows(&mut index, "segments");
        assert!(long >= 15, "{long}");
        let degenerate = format!("{}\n{}", "啊".repeat(100_000), "x".repeat(50_000));
        put(&mut index, "重.md", &degenerate, "2");
        assert!(rows(&mut index, "segments") > long + 100);
    }

    #[test]
    fn dbm13_segments_overlap_and_respect_limits() {
        let note = Prepared::new(
            &NotePath::parse("a.md").unwrap(),
            &"甲乙丙".repeat(2000),
            "h",
            1,
        );
        assert!(note.segments.len() > 7);
        for segment in &note.segments {
            for entry in segment.split_whitespace() {
                assert!(entry.split(',').count() <= SEGMENT_REPEAT);
            }
        }
    }
}
