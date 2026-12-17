//! 服務端 Git（F21、SPK-06）：呼叫 `git` 指令，Git 目錄在資料目錄，筆記庫內沒有 `.git`。
//!
//! 刻意與主機的 Git 設定隔離，並關閉換行轉換、hook 與簽章：歷程必須是檔案的原始位元組。
//! 這個模組沒有任何改寫歷史或強制推送的操作。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{Error, Result};

pub const BRANCH: &str = "main";

#[derive(Debug, Clone)]
pub struct Git {
    git_dir: PathBuf,
    work_tree: PathBuf,
}

/// 一次 commit 的某篇筆記
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Revision {
    pub commit: String,
    /// RFC 3339
    pub time: String,
    pub source: String,
    /// 這個版本當時的路徑
    pub path: String,
    /// `A` 新增、`M` 修改、`D` 刪除、`R` 改名
    pub change: char,
}

impl Git {
    pub fn open(git_dir: PathBuf, work_tree: PathBuf) -> Result<Self> {
        let git = Self { git_dir, work_tree };
        if !git.git_dir.join("HEAD").is_file() {
            std::fs::create_dir_all(&git.git_dir)?;
            git.run(&[
                "init",
                "--quiet",
                "--object-format=sha256",
                &format!("--initial-branch={BRANCH}"),
            ])?;
        }
        let hooks = git.git_dir.join("mokura-no-hooks");
        std::fs::create_dir_all(&hooks)?;
        let hooks = hooks.to_string_lossy().into_owned();
        for (key, value) in [
            // 從遠端 `clone --bare` 回來的目錄也要能直接使用
            ("core.bare", "false"),
            ("core.autocrlf", "false"),
            ("core.safecrlf", "false"),
            ("core.quotepath", "false"),
            ("core.longpaths", "true"),
            ("core.hookspath", hooks.as_str()),
            ("commit.gpgsign", "false"),
        ] {
            git.run(&["config", key, value])?;
        }
        // 優先權高於筆記庫裡的 .gitattributes，避免換行或濾器改寫內容
        let info = git.git_dir.join("info");
        std::fs::create_dir_all(&info)?;
        std::fs::write(
            info.join("attributes"),
            "* -text -filter -ident -eol !diff\n",
        )?;
        // 上次異常結束留下的鎖；同一資料目錄只會有一個服務（啟動時另有檔案鎖）
        let _ = std::fs::remove_file(git.git_dir.join("index.lock"));
        Ok(git)
    }

    fn command(&self) -> Command {
        let mut command = Command::new("git");
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") && key != "GIT_SSH_COMMAND" {
                command.env_remove(key);
            }
        }
        command
            .arg("--git-dir")
            .arg(&self.git_dir)
            .arg("--work-tree")
            .arg(&self.work_tree)
            .current_dir(&self.work_tree)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                self.git_dir.join("mokura-global-config"),
            )
            .env("GIT_LITERAL_PATHSPECS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("TZ", "UTC");
        command
    }

    fn output(&self, mut command: Command) -> Result<Vec<u8>> {
        let output = command
            .output()
            .map_err(|error| Error::internal(format!("無法執行 git：{error}")))?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::internal(redact(&String::from_utf8_lossy(
                &output.stderr,
            ))))
        }
    }

    /// 把呼叫端手上的位元組直接放進索引，不回頭讀磁碟：寫檔與 commit 之間
    /// 外部程式改了檔案，剛寫的內容仍要進歷程（N1）。
    fn stage_content(&self, files: &[(&str, &[u8])]) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let mut entries = Vec::new();
        for (path, content) in files {
            let mut command = self.command();
            command.args(["hash-object", "-w", "--stdin", "--no-filters"]);
            let id = self.feed(command, content)?;
            entries.extend_from_slice(b"100644 ");
            entries.extend_from_slice(id.trim_ascii());
            entries.push(b'\t');
            entries.extend_from_slice(path.as_bytes());
            entries.push(0);
        }
        let mut command = self.command();
        command.args(["update-index", "-z", "--index-info"]);
        self.feed(command, &entries)?;
        Ok(())
    }

    /// 執行指令並由標準輸入餵資料
    fn feed(&self, mut command: Command, input: &[u8]) -> Result<Vec<u8>> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Error::internal(format!("無法執行 git：{error}")))?;
        let mut stdin = child.stdin.take();
        // 輸出很短（物件 id 或空白），先寫完再讀不會卡住
        let written = stdin
            .as_mut()
            .map_or(Ok(()), |stdin| stdin.write_all(input));
        drop(stdin);
        let output = child.wait_with_output()?;
        written?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(Error::internal(redact(&String::from_utf8_lossy(
                &output.stderr,
            ))))
        }
    }

    /// 路徑經標準輸入一次交給 git：分批呼叫會讓索引被重寫很多次
    fn with_paths<'a>(&self, args: &[&str], paths: impl Iterator<Item = &'a String>) -> Result<()> {
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }
        if input.is_empty() {
            return Ok(());
        }
        let mut child = self
            .command()
            .args(args)
            .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Error::internal(format!("無法執行 git：{error}")))?;
        let written = child
            .stdin
            .take()
            .map_or(Ok(()), |mut stdin| stdin.write_all(&input));
        let output = child.wait_with_output()?;
        written?;
        if output.status.success() {
            Ok(())
        } else {
            Err(Error::internal(redact(&String::from_utf8_lossy(
                &output.stderr,
            ))))
        }
    }

    fn run(&self, args: &[&str]) -> Result<Vec<u8>> {
        let mut command = self.command();
        command.args(args);
        self.output(command)
    }

    fn lines(&self, args: &[&str]) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.run(args)?).into_owned())
    }

    /// 非零結束是預期情況的查詢（不存在的版本等）：不記成錯誤
    fn probe(&self, args: &[&str]) -> Option<Vec<u8>> {
        let output = self.command().args(args).output().ok()?;
        output.status.success().then_some(output.stdout)
    }

    pub fn head(&self) -> Option<String> {
        self.probe(&["rev-parse", "--verify", "--quiet", "HEAD"])
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    }

    /// 工作目錄中與歷程不同的路徑（新增、修改、刪除），不理會任何 .gitignore。
    /// `only` 限定在某個檔案或資料夾。
    pub fn pending(&self, only: Option<&str>) -> Result<Vec<String>> {
        let mut command = self.command();
        command.args([
            "ls-files",
            "-z",
            "--others",
            "--modified",
            "--deleted",
            "--",
        ]);
        command.args(only);
        let out = self.output(command)?;
        let mut paths: Vec<String> = out
            .split(|&byte| byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8_lossy(path).into_owned())
            .filter(|path| tracked_by_mokura(path))
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// 把索引回到最後一次 commit（上次 commit 失敗時用），不動工作目錄
    pub fn reset_index(&self) -> Result<()> {
        if self.head().is_some() {
            self.run(&["read-tree", "HEAD"])?;
        } else {
            self.run(&["read-tree", "--empty"])?;
        }
        Ok(())
    }

    /// 最後一個版本裡有沒有任何檔案
    pub fn has_files(&self) -> bool {
        self.probe(&["ls-tree", "--name-only", "HEAD"])
            .is_some_and(|out| !out.is_empty())
    }

    /// 把最後一個版本寫進工作目錄；不覆蓋既有檔案
    pub fn checkout_all(&self) -> Result<()> {
        self.reset_index()?;
        self.run(&["checkout-index", "--all"])?;
        Ok(())
    }

    /// 暫存 `removed`（自索引移除）與 `changed`（含刪除），然後 commit。沒有差異時回傳 `None`。
    pub fn commit(
        &self,
        removed: &[String],
        changed: &[String],
        written: &[(&str, &[u8])],
        message: &str,
        author: &str,
    ) -> Result<Option<String>> {
        // 已刪除且從未追蹤的路徑會讓 add 失敗，先分開
        let (present, missing): (Vec<&String>, Vec<&String>) = changed
            .iter()
            .partition(|path| self.work_tree.join(path).symlink_metadata().is_ok());
        let remove = ["rm", "-r", "-f", "--cached", "--quiet", "--ignore-unmatch"];
        self.with_paths(&remove, removed.iter().chain(missing))?;
        self.with_paths(&["add", "-f", "-A"], present.into_iter())?;
        self.stage_content(written)?;
        let mut diff = self.command();
        diff.args(["diff", "--cached", "--quiet"]);
        if diff.status().map_err(Error::internal)?.success() {
            return Ok(None);
        }
        let mut command = self.command();
        let email = "mokura@localhost";
        command
            .args([
                "commit",
                "--quiet",
                "--no-verify",
                "--cleanup=verbatim",
                "-m",
                message,
            ])
            .env("GIT_AUTHOR_NAME", author)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_COMMITTER_NAME", "Mokura")
            .env("GIT_COMMITTER_EMAIL", email);
        self.output(command)?;
        Ok(self.head())
    }

    /// 單篇歷程，新到舊；會跟著改名往回追
    pub fn history(&self, path: &str, limit: usize) -> Result<Vec<Revision>> {
        if self.head().is_none() {
            return Ok(Vec::new());
        }
        // 呼叫端的數字可能來自網址參數，超出 git 能接受的範圍會失敗
        let count = format!("--max-count={}", limit.clamp(1, 10_000));
        let out = self.lines(&[
            "log",
            "--follow",
            "--find-renames",
            "--name-status",
            FORMAT,
            &count,
            "--",
            path,
        ])?;
        let mut revisions = parse_log(&out);
        // --follow 找不到改名來源時會改找「內容相同的別篇」當複製來源（例如空白筆記），
        // 那是另一篇的歷程，到建立為止就停
        if let Some(index) = revisions.iter().position(|r| r.change == 'C') {
            revisions.truncate(index + 1);
            revisions[index].change = 'A';
        }
        Ok(revisions)
    }

    /// 被刪除的筆記（不含改名），新到舊
    pub fn deletions(&self, limit: usize) -> Result<Vec<Revision>> {
        if self.head().is_none() {
            return Ok(Vec::new());
        }
        let count = format!("--max-count={limit}");
        let out = self.lines(&[
            "log",
            "--diff-filter=D",
            "--find-renames",
            "--name-status",
            FORMAT,
            &count,
        ])?;
        Ok(parse_log(&out))
    }

    pub fn blob(&self, rev: &str, path: &str) -> Result<Vec<u8>> {
        check_rev(rev)?;
        self.probe(&["cat-file", "blob", &format!("{rev}:{path}")])
            .ok_or_else(Error::not_found)
    }

    pub fn diff(&self, from: (&str, &str), to: (&str, &str)) -> Result<String> {
        check_rev(from.0)?;
        check_rev(to.0)?;
        self.probe(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            &format!("{}:{}", from.0, from.1),
            &format!("{}:{}", to.0, to.1),
        ])
        .map(|out| String::from_utf8_lossy(&out).into_owned())
        .ok_or_else(Error::not_found)
    }

    pub fn set_remote(&self, url: &str) -> Result<()> {
        // 網址可能含憑證：直接寫設定，不經過會記錄參數的路徑
        self.run(&["config", "remote.origin.url", url])?;
        self.run(&[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ])?;
        Ok(())
    }

    /// 只做快轉推送；遠端拒絕時回傳錯誤（訊息已移除網址中的憑證）
    pub fn push(&self) -> std::result::Result<(), String> {
        let mut command = self.command();
        command.args([
            "push",
            "--quiet",
            "--porcelain",
            "origin",
            &format!("{BRANCH}:{BRANCH}"),
        ]);
        let output = command.output().map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            let text = format!(
                "{} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            Err(redact(text.trim()).chars().take(400).collect())
        }
    }

    /// 尚未推送的 commit 數
    pub fn unpushed(&self) -> Result<usize> {
        if self.head().is_none() {
            return Ok(0);
        }
        let remote = format!("refs/remotes/origin/{BRANCH}");
        let range = if self
            .probe(&["rev-parse", "--verify", "--quiet", &remote])
            .is_some()
        {
            format!("{remote}..HEAD")
        } else {
            "HEAD".to_owned()
        };
        Ok(self
            .lines(&["rev-list", "--count", &range])?
            .trim()
            .parse()
            .unwrap_or(0))
    }
}

const FORMAT: &str =
    "--format=%x01%H%x02%aI%x02%(trailers:key=Mokura-Source,valueonly,separator=%x2C)";

fn parse_log(out: &str) -> Vec<Revision> {
    let mut revisions = Vec::new();
    for block in out.split('\u{1}').skip(1) {
        let mut lines = block.lines();
        let Some(header) = lines.next() else { continue };
        let mut fields = header.split('\u{2}');
        let (Some(commit), Some(time)) = (fields.next(), fields.next()) else {
            continue;
        };
        let source = fields.next().unwrap_or_default().trim();
        for line in lines.filter(|line| !line.is_empty()) {
            let mut parts = line.split('\t');
            let Some(change) = parts.next().and_then(|status| status.chars().next()) else {
                continue;
            };
            let Some(path) = parts.next_back() else {
                continue;
            };
            revisions.push(Revision {
                commit: commit.to_owned(),
                time: time.to_owned(),
                source: source.to_owned(),
                path: path.to_owned(),
                change,
            });
        }
    }
    revisions
}

/// 版本編號只接受十六進位，避免被當成指令選項或其他語法
pub fn check_rev(rev: &str) -> Result<()> {
    if (7..=64).contains(&rev.len()) && rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(Error::invalid("版本編號格式不對"))
    }
}

/// 點開頭的是系統資料（`.mokura` 與資料夾內 `.gitkeep` 例外，要進歷程）；暫存檔與作業系統雜檔不收
fn tracked_by_mokura(path: &str) -> bool {
    // 結尾斜線是筆記庫裡的另一個 Git 儲存庫
    if path.ends_with('/') {
        return false;
    }
    let mut parts = path.split('/').enumerate().peekable();
    while let Some((index, part)) = parts.next() {
        let last = parts.peek().is_none();
        let allowed_dot =
            (index == 0 && part == ".mokura" && !last) || (index > 0 && last && part == ".gitkeep");
        if part.starts_with('.') && !allowed_dot {
            return false;
        }
        if last && (part.ends_with(".mokura-tmp") || part == "Thumbs.db" || part == "desktop.ini") {
            return false;
        }
    }
    true
}

/// 移除網址中的 `使用者:密碼@`
fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let (head, tail) = rest.split_at(start + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c.is_whitespace() || c == '\'')
            .unwrap_or(tail.len());
        match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("***@");
                rest = &tail[at + 1..];
            }
            None => rest = tail,
        }
    }
    out.push_str(rest);
    out
}

pub fn exists(path: &Path) -> bool {
    path.join("HEAD").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srv03_remote_credentials_are_redacted() {
        assert_eq!(
            redact("fatal: https://me:s3cret@git.lan/x.git: 403 'http://a@b/'"),
            "fatal: https://***@git.lan/x.git: 403 'http://***@b/'"
        );
        assert_eq!(redact("ssh://host/path a://"), "ssh://host/path a://");
    }

    #[test]
    fn wrt10_system_files_are_not_recorded() {
        assert!(tracked_by_mokura("a/b.md"));
        assert!(tracked_by_mokura(".mokura/collections.toml"));
        assert!(tracked_by_mokura("folder/.gitkeep"));
        assert!(tracked_by_mokura("a/b/.gitkeep"));
        for path in [
            ".git/x",
            ".gitkeep",
            ".hidden/.gitkeep",
            "a/.hidden/.gitkeep",
            "a/.x.md.1.mokura-tmp",
            ".mokura",
            "a/.mokura/x",
            "sub/",
            "Thumbs.db",
        ] {
            assert!(!tracked_by_mokura(path), "{path}");
        }
    }

    #[test]
    fn rev_must_be_hex() {
        assert!(check_rev("abcdef0").is_ok());
        for bad in ["HEAD", "-x", "abc", "abcdef0:..", "abcdef0^"] {
            assert!(check_rev(bad).is_err(), "{bad}");
        }
    }
}
