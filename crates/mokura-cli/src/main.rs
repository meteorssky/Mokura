//! `mokura`：經 REST API 操作筆記庫（F28、DL-029、CLI-01..05），給腳本與 agent 使用。
//!
//! 退出碼：0 成功、1 其他錯誤、2 用法錯誤、3 版本衝突或撞名、4 找不到、5 沒有權限。

mod client;

use std::io::{IsTerminal as _, Read as _};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mokura_core::markdown::{self, NoteLink};
use mokura_core::{NotePath, links};
use serde_json::{Value, json};

use client::{Client, Failure, encode};

#[derive(Parser)]
#[command(name = "mokura", version, about = "Mokura 命令列工具")]
struct Cli {
    /// 伺服器網址；預設讀設定檔（`mokura login` 寫入）
    #[arg(long, env = "MOKURA_URL", global = true)]
    url: Option<String>,
    /// 輸出完整 JSON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 記住伺服器網址，token 存進作業系統的認證管理員
    Login { server: String },
    /// 刪掉存放的 token
    Logout,
    /// 列出筆記
    Ls {
        folder: Option<String>,
        #[arg(long)]
        collection: Option<String>,
    },
    /// 讀取筆記內容
    Get {
        path: String,
        /// 只讀某個標題的章節
        #[arg(long)]
        section: Option<String>,
    },
    /// 標題大綱
    Outline { path: String },
    /// 全文搜尋
    Search {
        query: Vec<String>,
        #[arg(long)]
        collection: Option<String>,
        #[arg(long)]
        limit: Option<usize>,
    },
    /// 版本清單
    Log { path: String },
    /// 兩個版本的差異
    Diff {
        path: String,
        from: String,
        to: String,
    },
    /// 建立筆記（內容來自檔案或標準輸入）
    New {
        path: String,
        file: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    /// 覆寫筆記。沒給 --base-hash 時先讀取目前版本
    Put {
        path: String,
        file: Option<PathBuf>,
        #[arg(long)]
        base_hash: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// 追加到檔尾或章節末尾，不會與別人衝突
    Append {
        path: String,
        /// 省略時讀標準輸入
        text: Vec<String>,
        #[arg(long)]
        heading: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// 快速記錄：丟進收件匣，或用 --to 追加到指定筆記
    Capture {
        text: Vec<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// 改名或移動
    Mv {
        from: String,
        to: String,
        /// 一併更新指向它的連結（先用 --dry-run 看會改哪些）
        #[arg(long)]
        links: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// 刪除（可用 log 與 restore 找回）
    Rm {
        path: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// 還原某個版本（用 log 查版本編號）
    Restore {
        path: String,
        rev: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// 列出找不到目標的連結
    CheckLinks,
    /// 管理 token（需要 admin token）
    #[command(subcommand)]
    Token(Token),
    /// 服務端狀態
    Status,
}

#[derive(Subcommand)]
enum Token {
    Create {
        label: String,
        /// user、agent 或 device
        #[arg(long)]
        kind: String,
        /// read、inbox 或 write
        #[arg(long)]
        scope: String,
        #[arg(long)]
        days: Option<u32>,
    },
    List,
    Revoke {
        which: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_output = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            failure.report(json_output);
            ExitCode::from(failure.exit_code())
        }
    }
}

/// 參數有給就串起來，否則讀標準輸入
fn text_input(words: Vec<String>) -> Result<String, Failure> {
    if !words.is_empty() {
        return Ok(words.join(" "));
    }
    read_input(None)
}

fn read_input(file: Option<PathBuf>) -> Result<String, Failure> {
    match file.filter(|file| file.as_os_str() != "-") {
        Some(file) => std::fs::read_to_string(&file)
            .map_err(|error| Failure::local(format!("讀不到 {}：{error}", file.display()))),
        None => {
            let mut stdin = std::io::stdin();
            if stdin.is_terminal() {
                eprintln!("從鍵盤輸入內容，結束後按 Ctrl-Z、Enter（Linux 為 Ctrl-D）");
            }
            let mut buffer = String::new();
            stdin
                .read_to_string(&mut buffer)
                .map_err(|error| Failure::local(format!("讀不到標準輸入：{error}")))?;
            Ok(buffer)
        }
    }
}

fn field<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or_default()
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn time(value: &Value) -> String {
    let seconds = value.as_i64().unwrap_or_default();
    client::utc(seconds)
}

fn run(cli: Cli) -> Result<(), Failure> {
    let json_output = cli.json;
    let out = |value: &Value, human: &dyn Fn(&Value)| {
        if json_output {
            println!("{value}");
        } else {
            human(value);
        }
    };
    let written = |value: &Value| {
        let verb = if value["dry_run"] == true {
            "（試跑，沒有寫入）"
        } else if value["changed"] == false {
            "（內容沒有變化）"
        } else {
            ""
        };
        println!("{}{verb}", field(value, "path"));
    };

    match cli.command {
        Command::Login { server } => {
            let token = if std::io::stdin().is_terminal() {
                eprintln!("貼上 token 後按 Enter：");
                let mut line = String::new();
                std::io::stdin()
                    .read_line(&mut line)
                    .map_err(|error| Failure::local(error.to_string()))?;
                line
            } else {
                read_input(None)?
            };
            // Windows PowerShell 的管線會在開頭加 BOM
            let token = token.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
            if token.is_empty() {
                return Err(Failure::local("沒有收到 token".into()));
            }
            // 先確認可以用，再存
            let client = Client::new(&server, token);
            client.get("/capabilities")?;
            client::save_login(&server, token)?;
            eprintln!("已登入 {server}");
            Ok(())
        }
        Command::Logout => client::logout(),
        command => {
            let client = Client::from_environment(cli.url)?;
            match command {
                Command::Login { .. } | Command::Logout => Ok(()),
                Command::Ls { folder, collection } => {
                    let query = client::query(&[("folder", folder), ("collection", collection)]);
                    let value = client.get(&format!("/notes{query}"))?;
                    out(&value, &|v| {
                        for note in items(v, "notes") {
                            println!("{}\t{}", time(&note["modified"]), field(note, "path"));
                        }
                    });
                    Ok(())
                }
                Command::Get { path, section } => {
                    let query = client::query(&[("section", section)]);
                    let value = client.get(&format!("/notes/{}{query}", encode(&path)))?;
                    out(&value, &|v| print!("{}", field(v, "content")));
                    Ok(())
                }
                Command::Outline { path } => {
                    let value = client.get(&format!("/outline/{}", encode(&path)))?;
                    out(&value, &|v| {
                        for heading in items(v, "headings") {
                            let level = heading["level"].as_u64().unwrap_or(1) as usize;
                            println!("{} {}", "#".repeat(level), field(heading, "title"));
                        }
                    });
                    Ok(())
                }
                Command::Search {
                    query,
                    collection,
                    limit,
                } => {
                    let query = client::query(&[
                        ("q", Some(query.join(" "))),
                        ("collection", collection),
                        ("limit", limit.map(|n| n.to_string())),
                    ]);
                    let value = client.get(&format!("/search{query}"))?;
                    out(&value, &|v| {
                        for hit in items(v, "results") {
                            println!("{}\n    {}", field(hit, "path"), field(hit, "snippet"));
                        }
                    });
                    Ok(())
                }
                Command::Log { path } => {
                    let value = client.get(&format!("/history/{}", encode(&path)))?;
                    out(&value, &|v| {
                        for version in items(v, "versions") {
                            let commit: String =
                                field(version, "commit").chars().take(12).collect();
                            println!(
                                "{commit}  {}  {}  {}",
                                field(version, "time"),
                                field(version, "source"),
                                field(version, "path")
                            );
                        }
                    });
                    Ok(())
                }
                Command::Diff { path, from, to } => {
                    let query = client::query(&[("from", Some(from)), ("to", Some(to))]);
                    let value = client.get(&format!("/diff/{}{query}", encode(&path)))?;
                    out(&value, &|v| print!("{}", field(v, "diff")));
                    Ok(())
                }
                Command::New {
                    path,
                    file,
                    dry_run,
                } => {
                    let body =
                        json!({"path": path, "content": read_input(file)?, "dry_run": dry_run});
                    out(&client.post("/notes", &body)?, &written);
                    Ok(())
                }
                Command::Put {
                    path,
                    file,
                    base_hash,
                    dry_run,
                } => {
                    let content = read_input(file)?;
                    let url = format!("/notes/{}", encode(&path));
                    let base_hash = match base_hash {
                        Some(hash) => hash,
                        None => field(&client.get(&url)?, "hash").to_owned(),
                    };
                    let body =
                        json!({"content": content, "base_hash": base_hash, "dry_run": dry_run});
                    match client.put(&url, &body) {
                        Ok(value) => {
                            out(&value, &written);
                            Ok(())
                        }
                        Err(failure) => Err(failure.with_diff(&content)),
                    }
                }
                Command::Append {
                    path,
                    text,
                    heading,
                    dry_run,
                } => {
                    let mut body =
                        json!({"path": path, "text": text_input(text)?, "dry_run": dry_run});
                    if let Some(heading) = heading {
                        body["heading"] = json!(heading);
                    }
                    out(&client.post("/append", &body)?, &written);
                    Ok(())
                }
                Command::Capture { text, to, dry_run } => {
                    let text = text_input(text)?;
                    if text.trim().is_empty() {
                        return Err(Failure::local("沒有內容".into()));
                    }
                    let value = match to {
                        Some(path) => client.post(
                            "/append",
                            &json!({"path": path, "text": text, "dry_run": dry_run}),
                        )?,
                        None => client.capture(&text, dry_run)?,
                    };
                    out(&value, &written);
                    Ok(())
                }
                Command::Mv {
                    from,
                    to,
                    links,
                    dry_run,
                } => {
                    let body =
                        json!({"from": from, "to": to, "update_links": links, "dry_run": dry_run});
                    out(&client.post("/move", &body)?, &|v| {
                        written(v);
                        for path in items(v, "links") {
                            println!("  更新連結：{}", path.as_str().unwrap_or_default());
                        }
                    });
                    Ok(())
                }
                Command::Rm { path, dry_run } => {
                    let query = client::query(&[("dry_run", Some(dry_run.to_string()))]);
                    let value = client.delete(&format!("/notes/{}{query}", encode(&path)))?;
                    out(&value, &written);
                    Ok(())
                }
                Command::Restore { path, rev, dry_run } => {
                    let body = json!({"path": path, "rev": rev, "dry_run": dry_run});
                    out(&client.post("/restore", &body)?, &written);
                    Ok(())
                }
                Command::CheckLinks => {
                    let broken = check_links(&client)?;
                    let count = broken.len();
                    out(&json!({ "broken": broken }), &|v| {
                        for link in items(v, "broken") {
                            println!("{} → {}", field(link, "path"), field(link, "target"));
                        }
                        eprintln!("找不到目標的連結：{count}");
                    });
                    Ok(())
                }
                Command::Token(Token::Create {
                    label,
                    kind,
                    scope,
                    days,
                }) => {
                    let mut body = json!({"label": label, "kind": kind, "scope": scope});
                    if let Some(days) = days {
                        body["days"] = json!(days);
                    }
                    let value = client.post("/tokens", &body)?;
                    out(&value, &|v| {
                        eprintln!("token 只顯示這一次：");
                        println!("{}", field(v, "token"));
                    });
                    Ok(())
                }
                Command::Token(Token::List) => {
                    let value = client.get("/tokens")?;
                    out(&value, &|v| {
                        for token in items(v, "tokens") {
                            let state = if token["revoked"].is_null() {
                                ""
                            } else {
                                "（已撤銷）"
                            };
                            println!(
                                "{}\t{}\t{}\t{}{state}",
                                field(token, "id"),
                                field(token, "label"),
                                field(token, "kind"),
                                field(token, "scope")
                            );
                        }
                    });
                    Ok(())
                }
                Command::Token(Token::Revoke { which }) => {
                    let value = client.delete(&format!("/tokens/{}", encode(&which)))?;
                    out(&value, &|v| println!("已撤銷 {}", field(v, "revoked")));
                    Ok(())
                }
                Command::Status => {
                    let value = client.get("/status")?;
                    out(&value, &|v| {
                        println!("版本        {}", field(v, "version"));
                        println!("索引筆數    {}", v["indexed_notes"]);
                        println!("待推送      {}", v["unpushed_commits"]);
                        println!("最後推送    {}", time(&v["push"]["last_success"]));
                        if let Some(error) = v["push"]["last_error"].as_str() {
                            println!("推送錯誤    {error}");
                        }
                    });
                    Ok(())
                }
            }
        }
    }
}

/// 逐篇讀取，列出指向不存在筆記的 wikilink 與相對 `.md` 連結（CLI-04）
fn check_links(client: &Client) -> Result<Vec<Value>, Failure> {
    let listed = client.get("/notes")?;
    let notes: Vec<PathBuf> = items(&listed, "notes")
        .iter()
        .map(|note| PathBuf::from(field(note, "path")))
        .collect();
    let root = std::path::Path::new("");
    let mut broken = Vec::new();
    for note in &notes {
        let path = note.to_string_lossy().into_owned();
        let value = client.get(&format!("/notes/{}", encode(&path)))?;
        let base = note.parent().unwrap_or(root);
        for link in markdown::note_links(field(&value, "content")) {
            let (target, ok) = match link {
                NoteLink::Wiki(target) => {
                    // `[[#章節]]` 指向自己
                    let ok = target.starts_with('#')
                        || links::resolve_wiki(&notes, root, &target).is_some();
                    (target, ok)
                }
                NoteLink::Relative(target) => {
                    // 附件等非筆記檔需要附件清單才能確認，這裡只查筆記
                    if !NotePath::parse(target.rsplit('/').next().unwrap_or_default())
                        .is_ok_and(|name| name.is_note())
                    {
                        continue;
                    }
                    let ok = links::resolve_local(base, root, &links::encode(&target))
                        .is_some_and(|resolved| notes.contains(&resolved));
                    (target, ok)
                }
            };
            if !ok {
                broken.push(json!({"path": path, "target": target}));
            }
        }
    }
    Ok(broken)
}
