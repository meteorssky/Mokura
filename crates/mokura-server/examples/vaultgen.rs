//! 測試用筆記庫產生器（INF-04）：中文檔名、CRLF、BOM、front matter、圖片、wikilink、
//! 程式碼區塊與私密筆記。固定種子，同樣的參數產生同樣的內容。
//!
//! `cargo run --release -p mokura-server --example vaultgen -- <資料夾> <篇數>`

use std::fs;
use std::path::PathBuf;

const WORDS: &[&str] = &[
    "部署",
    "服務",
    "資料庫",
    "索引",
    "搜尋",
    "備份",
    "還原",
    "會議",
    "紀錄",
    "週報",
    "設定",
    "網路",
    "防火牆",
    "憑證",
    "容器",
    "磁碟",
    "效能",
    "量測",
    "草稿",
    "版本",
    "衝突",
    "合併",
    "權限",
    "代理",
    "知識庫",
    "附件",
    "圖片",
    "匯出",
    "匯入",
    "排程",
    "監看",
    "警示",
    "日誌",
    "測試",
    "驗收",
    "規格",
    "決策",
    "風險",
    "進度",
    "討論",
    "数据",
    "软件",
    "内存",
    "系统",
    "Rust",
    "GPUI",
    "SQLite",
    "Gitea",
    "homelab",
    "Markdown",
    "API",
    "MCP",
    "token",
    "LXC",
];

struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % below
    }

    fn word(&mut self) -> &'static str {
        WORDS[self.next(WORDS.len())]
    }

    fn sentence(&mut self) -> String {
        let mut out: String = (0..6 + self.next(10)).map(|_| self.word()).collect();
        out.push('。');
        out
    }
}

fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(root), Some(count)) = (args.next(), args.next().and_then(|n| n.parse().ok())) else {
        eprintln!("用法：vaultgen <資料夾> <篇數>");
        std::process::exit(2);
    };
    let root = PathBuf::from(root);
    let count: usize = count;
    let mut random = Random(0x4d6f_6b75_7261);
    let (mut crlf, mut bom, mut private) = (0, 0, 0);
    fs::create_dir_all(root.join("attachments"))?;
    fs::write(root.join("attachments/sample.png"), b"\x89PNG\r\n\x1a\n")?;
    fs::create_dir_all(root.join(".mokura"))?;
    fs::write(
        root.join(".mokura/collections.toml"),
        "[collections]\nwork = [\"工作\"]\nhome = [\"生活\"]\n",
    )?;
    for n in 0..count {
        let folder = ["工作", "生活", "筆記", "工作/專案"][n % 4];
        let dir = root.join(folder);
        fs::create_dir_all(&dir)?;
        let title = format!("{}{} {n:05}", random.word(), random.word());
        let mut text = String::new();
        if n % 3 == 0 {
            let hidden = n % 30 == 0;
            private += usize::from(hidden);
            text.push_str(&format!(
                "---\ntitle: {title}\ntags: [{}, {}]\n{}---\n",
                random.word(),
                random.word(),
                if hidden { "private: true\n" } else { "" }
            ));
        }
        text.push_str(&format!("# {title}\n\n"));
        for _ in 0..2 + random.next(4) {
            text.push_str(&format!("## {}{}\n\n", random.word(), random.word()));
            for _ in 0..2 + random.next(6) {
                text.push_str(&random.sentence());
            }
            text.push_str("\n\n");
        }
        if n % 5 == 0 {
            text.push_str(&format!(
                "```\nlet x = \"[[不是連結]]\";\n```\n見 [[{title}]]\n"
            ));
        }
        if n % 11 == 0 {
            text.push_str("![圖](../attachments/sample.png)\n");
        }
        if n % 4 == 0 {
            text = text.replace('\n', "\r\n");
            crlf += 1;
        }
        if n % 9 == 0 {
            text.insert(0, '\u{feff}');
            bom += 1;
        }
        fs::write(dir.join(format!("{title}.md")), text)?;
    }
    println!("{count} 篇：CRLF {crlf}、BOM {bom}、私密 {private}");
    Ok(())
}
