//! 伺服器連線、憑證存放、錯誤與退出碼。

use std::path::PathBuf;

pub use mokura_client::encode;
use mokura_client::{Error, credential};
use serde_json::{Value, json};

const AGENT: &str = concat!("cli/", env!("CARGO_PKG_VERSION"));

/// 伺服器回的錯誤，或本機錯誤
pub struct Failure {
    code: String,
    message: String,
    hint: String,
    current_content: Option<String>,
    extra: Option<String>,
}

impl Failure {
    pub fn local(message: String) -> Self {
        Self {
            code: "local".into(),
            message,
            hint: String::new(),
            current_content: None,
            extra: None,
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self.code.as_str() {
            "invalid_request" | "invalid_name" => 2,
            "conflict" | "already_exists" => 3,
            "not_found" => 4,
            "unauthorized" | "forbidden" => 5,
            _ => 1,
        }
    }

    /// 衝突時附上「伺服器目前版本」與要送出的內容的差異
    pub fn with_diff(mut self, mine: &str) -> Self {
        if let Some(theirs) = &self.current_content {
            self.extra = Some(line_diff(theirs, mine));
        }
        self
    }

    pub fn report(&self, json_output: bool) {
        if json_output {
            eprintln!(
                "{}",
                json!({"error": {
                    "code": self.code,
                    "message": self.message,
                    "hint": self.hint,
                    "current_content": self.current_content,
                }})
            );
            return;
        }
        eprintln!("錯誤 [{}] {}", self.code, self.message);
        if !self.hint.is_empty() {
            eprintln!("提示：{}", self.hint);
        }
        if let Some(extra) = &self.extra {
            eprintln!("--- 伺服器目前版本  +++ 你的版本\n{extra}");
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Server {
                code,
                message,
                hint,
                current_content,
                ..
            } => Self {
                code,
                message,
                hint,
                current_content,
                extra: None,
            },
            other => Self::local(other.to_string()),
        }
    }
}

/// 去掉相同的開頭與結尾，只列出中間不同的行
fn line_diff(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = format!("@@ 第 {} 行起 @@", head + 1);
    for line in &old[head..old.len() - tail] {
        out.push_str(&format!("\n-{line}"));
    }
    for line in &new[head..new.len() - tail] {
        out.push_str(&format!("\n+{line}"));
    }
    out
}

fn config_file() -> Option<PathBuf> {
    std::env::var_os("MOKURA_CLI_CONFIG")
        .map(PathBuf::from)
        .or_else(|| dirs::config_dir().map(|dir| dir.join("Mokura").join("cli.toml")))
}

fn saved_url() -> Option<String> {
    let text = std::fs::read_to_string(config_file()?).ok()?;
    let table: toml::Table = text.parse().ok()?;
    table.get("url")?.as_str().map(str::to_owned)
}

pub fn save_login(url: &str, token: &str) -> Result<(), Failure> {
    let url = url.trim_end_matches('/');
    credential::save(url, token)?;
    let file = config_file().ok_or_else(|| Failure::local("找不到設定資料夾".into()))?;
    let mut table = toml::Table::new();
    table.insert("url".into(), url.into());
    let write = || {
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&file, table.to_string())
    };
    write().map_err(|error| Failure::local(format!("寫不了 {}：{error}", file.display())))
}

pub fn logout() -> Result<(), Failure> {
    let Some(url) = saved_url() else {
        return Ok(());
    };
    credential::remove(&url)?;
    if let Some(file) = config_file() {
        let _ = std::fs::remove_file(file);
    }
    Ok(())
}

pub struct Client(mokura_client::Client);

impl Client {
    pub fn new(url: &str, token: &str) -> Self {
        Self(mokura_client::Client::new(url, token, AGENT))
    }

    /// `MOKURA_TOKEN` 優先（排程與 CI），否則讀認證管理員
    pub fn from_environment(url: Option<String>) -> Result<Self, Failure> {
        let url = url.or_else(saved_url).ok_or_else(|| {
            Failure::local("還沒設定伺服器：用 mokura login <網址>，或設定 MOKURA_URL".into())
        })?;
        let token = match std::env::var("MOKURA_TOKEN") {
            Ok(token) => token,
            Err(_) => credential::load(&url)?.ok_or_else(|| {
                Failure::local("沒有 token：用 mokura login，或設定 MOKURA_TOKEN".into())
            })?,
        };
        Ok(Self::new(&url, &token))
    }

    pub fn get(&self, path: &str) -> Result<Value, Failure> {
        Ok(self.0.get(path)?)
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, Failure> {
        Ok(self.0.post(path, body)?)
    }

    pub fn put(&self, path: &str, body: &Value) -> Result<Value, Failure> {
        Ok(self.0.put(path, body)?)
    }

    pub fn delete(&self, path: &str) -> Result<Value, Failure> {
        Ok(self.0.delete(path)?)
    }

    /// 收件匣裡以時間命名的新筆記；同一秒的第二筆加序號
    pub fn capture(&self, text: &str, dry_run: bool) -> Result<Value, Failure> {
        let seconds = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as i64);
        let stamp = utc(seconds).replace(':', "");
        let content = format!("{}\n", text.trim_end());
        let mut attempt = 1;
        loop {
            let suffix = if attempt == 1 {
                String::new()
            } else {
                format!(" {attempt}")
            };
            let path = format!("_agent_inbox/記錄 {stamp}{suffix}.md");
            let body = json!({"path": path, "content": content, "dry_run": dry_run});
            match self.post("/notes", &body) {
                Err(failure) if failure.code == "already_exists" && attempt < 100 => attempt += 1,
                result => return result,
            }
        }
    }
}

/// Unix 秒轉成 `YYYY-MM-DD HH:MM`（UTC）；0 顯示 `-`
pub fn utc(seconds: i64) -> String {
    if seconds <= 0 {
        return "-".into();
    }
    // 曆法換算（Howard Hinnant 的 civil_from_days）
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let rest = seconds.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

pub fn query(pairs: &[(&str, Option<String>)]) -> String {
    let pairs: Vec<(&str, Option<&str>)> = pairs
        .iter()
        .map(|(key, value)| (*key, value.as_deref()))
        .collect();
    mokura_client::query(&pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli01_exit_codes_and_helpers() {
        for (code, exit) in [
            ("invalid_name", 2),
            ("conflict", 3),
            ("already_exists", 3),
            ("not_found", 4),
            ("forbidden", 5),
            ("internal", 1),
        ] {
            let failure = Failure::from(Error::Server {
                status: 0,
                code: code.into(),
                message: String::new(),
                hint: String::new(),
                current_content: None,
                current_hash: None,
            });
            assert_eq!(failure.exit_code(), exit, "{code}");
        }
        assert_eq!(utc(0), "-");
        assert_eq!(utc(1_797_000_000), "2026-12-11 14:40");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00");
        assert_eq!(line_diff("a\nb\nc", "a\nB\nc"), "@@ 第 2 行起 @@\n-b\n+B");
    }
}
