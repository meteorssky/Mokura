//! 索引量測（DBM-17、T11）。預設略過；要跑：
//! `sh scripts/with-test-db.sh cargo test --release -p mokura-server --test search_bench -- --ignored --nocapture`

mod common;

use std::time::Instant;

use common::TempDir;
use mokura_core::NotePath;
use mokura_core::index::Index;
use mokura_server::db::testing;
use mokura_server::search::{Filter, SearchIndex};

struct Rng(u64);

impl Rng {
    fn next(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

const WORDS: &str = "資料 系統 會議 紀錄 週報 設計 架構 遷移 備份 伺服器 編輯器 搜尋 索引 中文 分詞 測試 部署 安全 權限 草稿 版本 衝突 同步 網路 軟體 硬體 記憶體 磁碟 容器 服務 使用者 密碼 憑證 加密 日誌 監控 排程 效能 延遲 流量 專案 需求 驗收 風險 決策 目標 進度 預算 合約 客戶 產品 功能 介面 元件 模組 函式 變數 型別 錯誤 例外 佇列 快取 交易 鎖定 並行 執行緒 程序 核心 驅動 韌體 電源 風扇 溫度 天氣 料理 旅行 閱讀 運動 音樂 電影 花園 貓咪 咖啡 的 是 在 了 和 有 我們 可以 需要 已經 目前 之後 因為 所以 但是 如果";

/// 固定種子的合成筆記；詞頻刻意不均勻
fn corpus(count: usize) -> Vec<(String, String)> {
    let words: Vec<&str> = WORDS.split(' ').collect();
    let english = [
        "Rust", "GPUI", "Docker", "Gitea", "MCP", "API", "token", "server", "index", "query",
    ];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    (0..count)
        .map(|i| {
            let pick = |rng: &mut Rng| {
                let r = rng.next(words.len());
                words[(r * rng.next(words.len()) / words.len()).min(words.len() - 1)]
            };
            let title = format!("{}{}{i}", pick(&mut rng), pick(&mut rng));
            let mut body = format!("# {title}\n");
            for _ in 0..(5 + rng.next(30)) {
                for _ in 0..(3 + rng.next(12)) {
                    body.push_str(pick(&mut rng));
                    if rng.next(15) == 0 {
                        body.push_str(english[rng.next(english.len())]);
                        body.push(' ');
                    }
                }
                body.push_str("。\n");
            }
            (format!("夾{}/{title}.md", i % 20), body)
        })
        .collect()
}

const QUERIES: &[&str] = &[
    "資料",
    "資料備份",
    "資料系統",
    "我們的",
    "伺服器 部署",
    "咖啡",
    "貓咪 花園",
    "的",
    "貓",
    "rust",
    "Docker 容器",
    "版本衝突",
    "中文分詞",
    "會議紀錄",
    "韌體",
    "合約 客戶",
    "天氣料理",
    "数据",
    "軟件",
    "我們可以",
    "電源風扇",
    "index",
];

#[test]
#[ignore = "量測：約需 5 分鐘並寫入數百萬列"]
fn dbm17_ten_thousand_notes() {
    if testing::skip_unless_postgres("dbm17_ten_thousand_notes") {
        return;
    }
    let dir = TempDir::new();
    let vault = dir.0.join("vault");
    let notes = corpus(10_000);
    for (path, content) in &notes {
        let file = vault.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let bytes: usize = notes.iter().map(|(_, content)| content.len()).sum();

    let settings = testing::for_directory(&dir.0);
    let mut pg =
        SearchIndex::open(&mokura_server::db::Database::Postgres(settings.clone())).unwrap();
    let started = Instant::now();
    assert_eq!(pg.sync(&vault).unwrap(), notes.len());
    let rebuild = started.elapsed();
    println!("筆記 {} 篇、{} MB", notes.len(), bytes / 1_000_000);
    println!("全量建立索引 {:.1} 秒", rebuild.as_secs_f64());

    let mut lite = Index::in_memory().unwrap();
    lite.batch(|lite| {
        for (path, content) in &notes {
            lite.upsert(&NotePath::parse(path).unwrap(), content, "h", 1)?;
        }
        Ok(())
    })
    .unwrap();

    let all = Filter {
        include_hidden: true,
        ..Filter::default()
    };
    let (mut times, mut same, mut shown) = (Vec::new(), 0, 0);
    for round in 0..5 {
        for query in QUERIES {
            let started = Instant::now();
            let got = pg.search(query, &Filter::default(), 10).unwrap();
            let took = started.elapsed().as_secs_f64() * 1000.0;
            times.push(took);
            if round == 1 {
                let expected = lite.search(query, &all, 100_000).unwrap();
                let complete = pg.search(query, &all, 100_000).unwrap();
                let set = |rows: &[mokura_server::search::Row]| {
                    rows.iter()
                        .map(|row| row.path.clone())
                        .collect::<std::collections::BTreeSet<_>>()
                };
                assert_eq!(set(&complete), set(&expected), "{query}");
                let top: Vec<&str> = expected.iter().take(10).map(|r| r.path.as_str()).collect();
                let overlap = got
                    .iter()
                    .filter(|r| top.contains(&r.path.as_str()))
                    .count();
                same += overlap;
                shown += got.len();
                println!(
                    "  {query}: 命中 {}，前 10 筆與 SQLite 相同 {overlap}/{}，{took:.0} 毫秒",
                    expected.len(),
                    got.len()
                );
            }
        }
    }
    times.sort_by(f64::total_cmp);
    let p95 = times[times.len() * 95 / 100];
    println!(
        "搜尋 p50 {:.0} 毫秒、p95 {p95:.0} 毫秒、最大 {:.0} 毫秒；前 10 筆相同 {same}/{shown}",
        times[times.len() / 2],
        times[times.len() - 1]
    );
    let mut client = settings
        .connect(&settings.schema("search").unwrap())
        .unwrap();
    let size: String = client
        .query_one(
            "SELECT pg_size_pretty(sum(pg_total_relation_size(c.oid))) FROM pg_class c
             WHERE c.relnamespace = current_schema()::regnamespace AND c.relkind = 'r'",
            &[],
        )
        .unwrap()
        .get(0);
    println!("資料表與索引大小 {size}");
    assert!(rebuild.as_secs() < 300, "N8：重建要低於 5 分鐘");
    assert!(p95 < 300.0, "N8：搜尋 p95 要低於 300 毫秒");
}
