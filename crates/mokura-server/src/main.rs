//! `mokura-server`：啟動服務，以及必須在主機上執行的管理指令（DL-029）。

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mokura_server::app::{App, lock};
use mokura_server::config::Config;
use mokura_server::state::{Kind, NewToken, Scope, State};

#[derive(Parser)]
#[command(version, about = "Mokura 服務端")]
struct Cli {
    /// TOML 設定檔
    #[arg(
        long,
        short,
        env = "MOKURA_SERVER_CONFIG",
        default_value = "mokura.toml"
    )]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 啟動服務（預設）
    Serve,
    /// 發行、列出、撤銷 token
    #[command(subcommand)]
    Token(TokenCommand),
    /// Web 登入帳號（只能在主機上執行）
    #[command(subcommand)]
    User(UserCommand),
    /// 清掉索引後重建（服務要先停止）
    Reindex,
    /// 匯出使用次數統計（CSV）
    Metrics,
    /// 檢視生效中的設定（不含密碼）
    #[command(subcommand)]
    Config(ConfigCommand),
    /// 備份伺服器狀態（帳號、token、分享、統計）到指定資料夾；筆記與歷程由 Git 遠端備份
    Backup { dir: PathBuf },
    /// 把備份灌回空的資料庫（服務要先停止）
    Restore { file: PathBuf },
    /// 一次性匯入一個資料夾的 Markdown 筆記（服務要先停止）
    Import { source: PathBuf },
    /// 筆記庫是空的時候，從 Git 目錄的最後版本寫回筆記（災難還原）
    RestoreVault,
    /// 唯讀校驗：重算每個檔案的 SHA-256，列出缺少、多出、不符；有差異時結束碼非零（DL-111）
    Verify,
}

#[derive(Subcommand)]
enum UserCommand {
    /// 設定或重設密碼；所有登入中的瀏覽器會被登出
    SetPassword,
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// 列出資料庫各欄位生效值與來源（不讀出、不印出密碼）
    Show,
}

#[derive(Subcommand)]
enum TokenCommand {
    Create {
        /// 例如腳本或 agent 的名稱
        label: String,
        #[arg(long, value_enum)]
        kind: Kind,
        #[arg(long, value_enum)]
        scope: Scope,
        /// 有效天數（最多 730）
        #[arg(long)]
        days: Option<u32>,
    },
    List,
    /// 用 id 或標籤撤銷
    Revoke {
        which: String,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn state(config: &Config) -> Result<State, String> {
    State::open(&config.database()?, &config.data_dir.join("backups"))
        .map_err(|error| error.to_string())
}

fn run(cli: Cli) -> Result<(), String> {
    let config = Config::load(&cli.config)?;
    let fail = |error: mokura_server::error::Error| error.to_string();
    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(config),
        Command::Token(TokenCommand::Create {
            label,
            kind,
            scope,
            days,
        }) => {
            let (token, info) = state(&config)?
                .issue(&NewToken {
                    label,
                    kind,
                    scope,
                    days,
                })
                .map_err(fail)?;
            eprintln!(
                "已發行 {}（{}），到期 {}。token 只顯示這一次：",
                info.label,
                info.id,
                date(info.expires)
            );
            println!("{token}");
            Ok(())
        }
        Command::Token(TokenCommand::List) => {
            println!("id\t標籤\t種類\t範圍\t到期\t最後使用\t狀態");
            for token in state(&config)?.tokens().map_err(fail)? {
                let status = if token.revoked.is_some() {
                    "已撤銷"
                } else if token.expires <= mokura_server::state::now() {
                    "已過期"
                } else {
                    "有效"
                };
                println!(
                    "{}\t{}\t{:?}\t{:?}\t{}\t{}\t{status}",
                    token.id,
                    token.label,
                    token.kind,
                    token.scope,
                    date(token.expires),
                    token.last_used.map_or_else(|| "-".to_owned(), date),
                );
            }
            Ok(())
        }
        Command::Token(TokenCommand::Revoke { which }) => {
            state(&config)?.revoke(&which).map_err(fail)?;
            eprintln!("已撤銷 {which}");
            Ok(())
        }
        Command::User(UserCommand::SetPassword) => {
            let password = read_password()?;
            state(&config)?.set_password(&password).map_err(fail)?;
            eprintln!("已設定密碼");
            Ok(())
        }
        Command::Reindex => {
            let app = App::open(config).map_err(fail)?;
            let started = std::time::Instant::now();
            let count = app.rebuild_index().map_err(fail)?;
            println!(
                "重建 {count} 篇，耗時 {:.1} 秒",
                started.elapsed().as_secs_f64()
            );
            drop(lock(&app.index));
            Ok(())
        }
        Command::Backup { dir } => {
            let file = state(&config)?.backup(&dir).map_err(fail)?;
            println!("{}", file.display());
            Ok(())
        }
        Command::Restore { file } => {
            state(&config)?.restore(&file).map_err(fail)?;
            println!("已還原 {}", file.display());
            Ok(())
        }
        Command::Import { source } => {
            let limits = mokura_server::writer::Limits {
                note_bytes: config.limits.note_bytes,
                attachment_bytes: config.limits.attachment_bytes,
            };
            let app = App::open(config).map_err(fail)?;
            let report =
                mokura_server::import::import_with_limits(&source, app.store.vault(), limits)
                    .map_err(fail)?;
            app.store
                .reconcile(&mokura_server::writer::Source::Import)
                .map_err(fail)?;
            print!("{report}");
            Ok(())
        }
        Command::RestoreVault => {
            mokura_server::restore_vault(&config).map_err(fail)?;
            println!("筆記已寫回 {}", config.vault_dir().display());
            Ok(())
        }
        Command::Metrics => {
            println!("day,name,count");
            for (day, name, count) in state(&config)?.metrics().map_err(fail)? {
                println!("{day},{name},{count}");
            }
            Ok(())
        }
        Command::Config(ConfigCommand::Show) => {
            print!("{}", config.format_database_show()?);
            Ok(())
        }
        Command::Verify => {
            let report = mokura_server::verify::run(&config).map_err(fail)?;
            print!("{report}");
            if report.is_clean() {
                Ok(())
            } else {
                Err(format!(
                    "校驗有差異：缺少 {}、多出 {}、不符 {}",
                    report.missing.len(),
                    report.extra.len(),
                    report.mismatched.len()
                ))
            }
        }
    }
}

/// 終端機上輸入兩次（不顯示）；否則從標準輸入讀一行
fn read_password() -> Result<String, String> {
    use std::io::{BufRead as _, IsTerminal as _};
    let error = |e: std::io::Error| format!("讀不到密碼：{e}");
    if std::io::stdin().is_terminal() {
        let first = rpassword::prompt_password("新密碼：").map_err(error)?;
        let second = rpassword::prompt_password("再輸入一次：").map_err(error)?;
        if first != second {
            return Err("兩次輸入不同".into());
        }
        return Ok(first);
    }
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(error)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

fn date(seconds: i64) -> String {
    jiff::Timestamp::from_second(seconds)
        .map(|time| time.strftime("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

fn serve(config: Config) -> Result<(), String> {
    // 一般日誌不含路徑與內容；除錯等級（`RUST_LOG=mokura_server=debug`）才含路徑
    let log_dir = config
        .log_dir
        .clone()
        .unwrap_or_else(|| mokura_core::logging::default_dir(config.data_dir.join("logs")));
    mokura_core::logging::init(&log_dir, "warn,mokura_server=info")?;
    if let Some(database) = &config.database {
        let overridden = database.overridden_fields();
        if !overridden.is_empty() {
            tracing::info!(fields = ?overridden, "環境變數已覆寫設定檔的資料庫欄位");
        }
    }
    run_server(config).inspect_err(|message| tracing::error!("{message}"))
}

fn run_server(config: Config) -> Result<(), String> {
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let address = config.listen;
    let app = App::open(config).map_err(|error| error.to_string())?;
    runtime
        .block_on(async move {
            let listener = tokio::net::TcpListener::bind(address).await?;
            tracing::info!(%address, "服務啟動");
            mokura_server::serve(app, listener, shutdown_signal()).await
        })
        .map_err(|error| format!("服務中止：{error}"))
}

async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
    tracing::info!("收到停止訊號，等待寫入完成");
}
