//! QA-01、T1、N1：固定種子的交錯操作模擬。多個來源建立、更新、追加、改名、刪除，
//! 穿插外部改檔與「寫完檔還沒 commit 就當掉」，最後檢查：
//!
//! 1. 每一份曾經儲存成功的內容都在歷程中（沒有靜默遺失）。
//! 2. 帶舊 `base_hash` 的寫入從不改動檔案。
//! 3. 結束時工作目錄與歷程一致。
//!
//! 預設跑少量步數；長時間執行：
//! `MOKURA_SIM_STEPS=3000 MOKURA_SIM_SEEDS=4 cargo test --release -p mokura-server --test simulation`
//! 平行跑多組時用 `MOKURA_SIM_FIRST_SEED` 分段；總步數是各行程步數乘種子數的總和。

mod common;

use std::collections::{HashMap, HashSet};

use common::{TempDir, git};
use mokura_core::NotePath;
use mokura_core::hash::content_hash;
use mokura_server::error::Code;
use mokura_server::writer::{Limits, Source, Store};
use sha2::{Digest as _, Sha256};

const PATHS: [&str; 6] = ["a.md", "b.md", "甲/c.md", "甲/d.md", "乙/e.md", "F.md"];

struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % below
    }
}

/// Git SHA-256 儲存庫中這段內容的物件 id
fn blob_id(content: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(format!("blob {}\0", content.len()));
    hasher.update(content);
    mokura_core::hash::hex(&hasher.finalize())
}

#[derive(Default)]
struct Model {
    /// 必須出現在歷程中的內容
    must_keep: HashSet<Vec<u8>>,
    /// 外部寫入、系統還沒看到的內容；被外部自己蓋掉就不算 Mokura 的責任
    external: HashMap<String, Vec<u8>>,
    counts: HashMap<&'static str, usize>,
}

impl Model {
    fn keep(&mut self, content: Vec<u8>) {
        self.must_keep.insert(content);
    }

    /// Mokura 對這個路徑做了事（或做了全面比對）：外部內容此時必須已進歷程
    fn observed(&mut self, path: &str) {
        if let Some(content) = self.external.remove(path) {
            self.keep(content);
        }
    }

    fn observed_all(&mut self) {
        for (_, content) in std::mem::take(&mut self.external) {
            self.must_keep.insert(content);
        }
    }

    fn count(&mut self, name: &'static str) {
        *self.counts.entry(name).or_default() += 1;
    }
}

fn open(dir: &TempDir) -> Store {
    Store::open(
        &dir.0.join("vault"),
        &dir.0.join("git"),
        Limits::default(),
        |_| {},
    )
    .unwrap()
}

fn run(seed: u64, steps: usize) -> HashMap<&'static str, usize> {
    let dir = TempDir::new();
    let mut store = open(&dir);
    // 一個永遠不動的檔案，避免模擬把整個筆記庫清空（那是另一種受保護的情況）
    std::fs::write(store.vault().join("錨.md"), "anchor\n").unwrap();
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut model = Model::default();
    let sources = [
        Source::Web,
        Source::Desktop,
        Source::Api("script".into()),
        Source::Mcp("bot".into()),
    ];
    // 各來源記得的 hash，可能已經過時
    let mut remembered: Vec<HashMap<&str, String>> = vec![HashMap::new(); sources.len()];

    for step in 0..steps {
        let who = random.next(sources.len());
        let source = &sources[who];
        let name = PATHS[random.next(PATHS.len())];
        let path = NotePath::parse(name).unwrap();
        let content = format!("seed {seed} step {step} 來源 {source}\n").into_bytes();
        let current = store.read(&path).unwrap();
        match random.next(12) {
            0 => {
                if let Ok(written) = store.create(&path, &content, source, false) {
                    model.observed(name);
                    model.keep(content.clone());
                    remembered[who].insert(name, written.hash);
                    model.count("create");
                }
            }
            1 => {
                if let Some(current) = &current {
                    remembered[who].insert(name, content_hash(current));
                }
            }
            2..=4 => {
                // 一半的情況先重讀（拿到新 hash），其餘用記得的舊值
                if random.next(2) == 0
                    && let Some(current) = &current
                {
                    remembered[who].insert(name, content_hash(current));
                }
                let Some(base) = remembered[who].get(name).cloned() else {
                    continue;
                };
                match store.update(&path, &base, &content, source, false) {
                    Ok(written) => {
                        model.observed(name);
                        model.keep(content.clone());
                        remembered[who].insert(name, written.hash);
                        model.count("update");
                    }
                    Err(error) if error.code == Code::Conflict => {
                        assert_eq!(store.read(&path).unwrap(), current, "衝突時不可改動檔案");
                        model.count("conflict");
                        // 一半的情況使用者選擇另存衝突副本
                        if random.next(2) == 0 {
                            let copy = store.conflict_copy(&path, &content, source).unwrap();
                            let saved = store
                                .read(&NotePath::parse(&copy.path).unwrap())
                                .unwrap()
                                .unwrap();
                            assert!(saved.ends_with(&content));
                            model.keep(saved);
                            model.count("conflict_copy");
                        }
                    }
                    Err(error) => assert_eq!(error.code, Code::NotFound, "{error}"),
                }
            }
            5 => {
                let text = format!("追加 {seed}-{step}");
                let written = store.append(&path, &text, None, source, false).unwrap();
                model.observed(name);
                let now = store.read(&path).unwrap().unwrap();
                assert_eq!(content_hash(&now), written.hash);
                if let Some(before) = &current {
                    assert!(
                        now.starts_with(before.trim_ascii_end()),
                        "追加不可改到原內容"
                    );
                }
                model.keep(now);
                model.count("append");
            }
            6 => {
                let to_name = PATHS[random.next(PATHS.len())];
                let to = NotePath::parse(to_name).unwrap();
                if store.rename(&path, &to, None, source, false).is_ok() && name != to_name {
                    model.observed(name);
                    model.count("rename");
                }
            }
            7 => {
                if store.delete(&path, None, source, false).is_ok() {
                    model.observed(name);
                    model.count("delete");
                }
            }
            8 => {
                // 外部工具改檔或刪檔
                let file = store.vault().join(name);
                if random.next(4) == 0 {
                    let _ = std::fs::remove_file(&file);
                    model.external.remove(name);
                } else {
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(&file, &content).unwrap();
                    model.external.insert(name.to_owned(), content.clone());
                }
                model.count("external");
            }
            9 => {
                store.reconcile(&Source::External).unwrap();
                model.observed_all();
                model.count("reconcile");
            }
            10 if random.next(4) == 0 => {
                // 寫完檔、commit 前當掉，重啟後要補記
                let file = store.vault().join(name);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                drop(store);
                std::fs::write(&file, &content).unwrap();
                std::fs::write(dir.0.join("git/index.lock"), "").unwrap();
                model.external.insert(name.to_owned(), content.clone());
                store = open(&dir);
                model.observed_all();
                model.count("crash");
            }
            _ => {
                if let Some(version) = store
                    .history(&path, 20)
                    .unwrap()
                    .into_iter()
                    .filter(|revision| revision.change != 'D')
                    .nth(random.next(3))
                    && store.restore(&path, &version.commit, source, false).is_ok()
                {
                    model.observed(name);
                    model.count("restore");
                }
            }
        }
    }

    store.reconcile(&Source::External).unwrap();
    model.observed_all();
    assert!(
        store.git().pending(None).unwrap().is_empty(),
        "工作目錄與歷程不一致"
    );

    let objects: HashSet<String> = git(&dir.0.join("git"), &["rev-list", "--objects", "HEAD"])
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect();
    let lost: Vec<String> = model
        .must_keep
        .iter()
        .filter(|content| !objects.contains(&blob_id(content)))
        .map(|content| String::from_utf8_lossy(content).into_owned())
        .collect();
    assert!(
        lost.is_empty(),
        "seed {seed}：遺失 {} 份\n{lost:#?}",
        lost.len()
    );
    model.counts.insert("kept", model.must_keep.len());
    model.counts
}

#[test]
fn qa01_no_saved_content_is_ever_lost() {
    let number = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let steps = number("MOKURA_SIM_STEPS", 120) as usize;
    let seeds = number("MOKURA_SIM_SEEDS", 3);
    let first = number("MOKURA_SIM_FIRST_SEED", 1);
    for seed in first..first + seeds {
        let counts = run(seed, steps);
        let mut summary: Vec<_> = counts.into_iter().collect();
        summary.sort_unstable();
        println!("seed {seed} steps {steps}: {summary:?}");
    }
}
