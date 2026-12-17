//! S0：寫入器、服務端 Git、復原、推送（WRT-*、F16、F21、N1）。

mod common;

use common::{Server, TempDir, config, git};
use serde_json::json;

fn start() -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    (dir, server)
}

/// WRT-05、F21、DL-030：一次寫入一個 commit，trailer 標示來源；SHA-256；筆記庫內沒有 .git。
#[test]
fn wrt05_one_commit_per_write_with_source() {
    let (_dir, server) = start();
    let client = server.writer();
    assert_eq!(server.commits(), 0);
    let hash = client.create("工作/週報.md", "第一版\n");
    assert_eq!(server.commits(), 1);
    client
        .put(
            "/api/v1/notes/工作/週報.md",
            json!({"base_hash": hash, "content": "第二版\n"}),
        )
        .expect(200);
    assert_eq!(server.commits(), 2);
    let log = server.git(&[
        "log",
        "--format=%(trailers:key=Mokura-Source,valueonly)|%an|%ai",
    ]);
    for line in log.lines().filter(|line| !line.is_empty()) {
        assert!(
            line.starts_with("api:script") || line.starts_with('|'),
            "{line}"
        );
    }
    assert!(log.contains("api:script"));
    assert!(log.contains("+0000"), "commit 時間用 UTC：{log}");
    assert_eq!(
        server.git(&["rev-parse", "--show-object-format"]).trim(),
        "sha256"
    );
    assert!(!server.vault().join(".git").exists());
}

/// WRT-03、API-04：舊 hash 被拒並回傳目前版本；dry_run 不產生 commit。
#[test]
fn wrt03_stale_hash_is_rejected_and_dry_run_writes_nothing() {
    let (_dir, server) = start();
    let client = server.writer();
    let first = client.create("a.md", "一\n");
    client
        .put(
            "/api/v1/notes/a.md",
            json!({"base_hash": first, "content": "二\n"}),
        )
        .expect(200);
    let error = client
        .put(
            "/api/v1/notes/a.md",
            json!({"base_hash": first, "content": "三\n"}),
        )
        .expect(409);
    assert_eq!(error["error"]["code"], "conflict");
    assert_eq!(error["error"]["current_content"], "二\n");
    assert!(!error["error"]["hint"].as_str().unwrap().is_empty());

    let before = server.commits();
    let current = error["error"]["current_hash"].as_str().unwrap().to_owned();
    let dry = client
        .put(
            "/api/v1/notes/a.md",
            json!({"base_hash": current, "content": "三\n", "dry_run": true}),
        )
        .expect(200);
    assert_eq!(dry["dry_run"], true);
    client
        .post(
            "/api/v1/notes",
            json!({"path": "b.md", "content": "x", "dry_run": true}),
        )
        .expect(200);
    client.delete("/api/v1/notes/a.md?dry_run=true").expect(200);
    assert_eq!(server.commits(), before);
    assert_eq!(
        std::fs::read_to_string(server.vault().join("a.md")).unwrap(),
        "二\n"
    );
    assert!(!server.vault().join("b.md").exists());

    // 不帶 base_hash 的更新不接受
    client
        .put("/api/v1/notes/a.md", json!({"content": "x"}))
        .expect(400);
}

/// N1：外部改過、還沒進歷程的內容，被覆蓋前一定先 commit。
#[test]
fn n1_external_edit_is_recorded_before_overwrite() {
    let (_dir, server) = start();
    let client = server.writer();
    client.create("a.md", "原始\n");
    std::fs::write(server.vault().join("a.md"), "外部改的\n").unwrap();
    let hash = client.get("/api/v1/notes/a.md").expect(200)["hash"]
        .as_str()
        .unwrap()
        .to_owned();
    client
        .put(
            "/api/v1/notes/a.md",
            json!({"base_hash": hash, "content": "覆蓋\n"}),
        )
        .expect(200);
    let history = server.git(&[
        "log",
        "-p",
        "--format=%s|%(trailers:key=Mokura-Source,valueonly)",
    ]);
    assert!(history.contains("+外部改的"), "{history}");
    assert!(history.contains("external"));
}

/// WRT-09、WRT-14、WRT-15、WRT-08：改名後歷程跟得到；刪除可還原且位元組相同。
#[test]
fn wrt08_wrt09_rename_history_delete_restore() {
    let (_dir, server) = start();
    let client = server.client(&server.token(
        "desktop",
        mokura_server::state::Kind::Device,
        mokura_server::state::Scope::Write,
    ));
    let original = "\u{feff}# 標題\r\n內容很長，改名偵測需要一些文字。\r\n第二段。\r\n";
    let first = client.create("舊名.md", original);
    let first_commit = server.git(&["rev-parse", "HEAD"]).trim().to_owned();
    client
        .post(
            "/api/v1/move",
            json!({"from": "舊名.md", "to": "資料夾/新名.md"}),
        )
        .expect(200);
    assert!(!server.vault().join("舊名.md").exists());
    let follow = server.git(&["log", "--follow", "--format=%H", "--", "資料夾/新名.md"]);
    assert_eq!(follow.lines().count(), 2, "{follow}");

    let history = client.get("/api/v1/history/資料夾/新名.md").expect(200);
    let versions = history["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[1]["path"], "舊名.md");
    let old = client
        .get(&format!(
            "/api/v1/versions/資料夾/新名.md?rev={first_commit}"
        ))
        .expect(200);
    assert_eq!(old["content"], original);

    // 改內容再看差異與還原
    client
        .put(
            "/api/v1/notes/資料夾/新名.md",
            json!({"base_hash": first, "content": "全部換掉\r\n"}),
        )
        .expect(200);
    let head = server.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let diff = client
        .get(&format!(
            "/api/v1/diff/資料夾/新名.md?from={first_commit}&to={head}"
        ))
        .expect(200);
    assert!(diff["diff"].as_str().unwrap().contains("+全部換掉"));
    let commits = server.commits();
    client
        .post(
            "/api/v1/restore",
            json!({"path": "資料夾/新名.md", "rev": first_commit}),
        )
        .expect(200);
    assert_eq!(server.commits(), commits + 1, "還原是新的 commit");
    let restored = std::fs::read(server.vault().join("資料夾/新名.md")).unwrap();
    assert_eq!(restored, original.as_bytes());

    client.delete("/api/v1/notes/資料夾/新名.md").expect(200);
    client.get("/api/v1/notes/資料夾/新名.md").expect(404);
    let deleted = client.get("/api/v1/deleted").expect(200);
    let entry = &deleted["deleted"][0];
    assert_eq!(entry["path"], "資料夾/新名.md");
    client
        .post(
            "/api/v1/restore",
            json!({"path": "資料夾/新名.md", "rev": entry["commit"]}),
        )
        .expect(200);
    assert_eq!(
        std::fs::read(server.vault().join("資料夾/新名.md")).unwrap(),
        original.as_bytes()
    );
}

/// WRT-09：改資料夾名稱與只改大小寫。
#[test]
fn wrt09_folder_rename_and_case_only_rename() {
    let (_dir, server) = start();
    let client = server.writer();
    client.create("甲/a.md", "內容 a\n");
    client.create("甲/b.md", "內容 b\n");
    client
        .post("/api/v1/move", json!({"from": "甲", "to": "乙"}))
        .expect(200);
    client.get("/api/v1/notes/乙/b.md").expect(200);
    let tree = server.git(&["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree.lines().collect::<Vec<_>>(), ["乙/a.md", "乙/b.md"]);
    let found = client.get("/api/v1/search?q=內容").expect(200);
    assert!(
        found["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|hit| { hit["path"].as_str().unwrap().starts_with("乙/") })
    );

    client
        .post("/api/v1/move", json!({"from": "乙/a.md", "to": "乙/A.md"}))
        .expect(200);
    let tree = server.git(&["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree.lines().collect::<Vec<_>>(), ["乙/A.md", "乙/b.md"]);
    // 撞名（不分大小寫）被拒
    client
        .post("/api/v1/move", json!({"from": "乙/b.md", "to": "乙/a.md"}))
        .expect(409);
    client
        .post("/api/v1/notes", json!({"path": "乙/a.MD", "content": ""}))
        .expect(409);
}

/// WRT-06、W4：兩端同時儲存，兩份都在。
#[test]
fn wrt06_conflict_copy_keeps_both() {
    let (_dir, server) = start();
    let client = server.writer();
    let base = client.create("會議.md", "起點\n");
    client
        .put(
            "/api/v1/notes/會議.md",
            json!({"base_hash": base, "content": "甲的版本\n"}),
        )
        .expect(200);
    let error = client
        .put(
            "/api/v1/notes/會議.md",
            json!({"base_hash": base, "content": "乙的版本\n", "on_conflict": "copy"}),
        )
        .expect(409);
    assert!(error["error"]["message"].as_str().unwrap().contains("衝突"));
    let names: Vec<String> = std::fs::read_dir(server.vault())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let copy = names.iter().find(|name| name.contains("衝突")).unwrap();
    assert!(
        copy.starts_with("會議 (衝突 ") && copy.ends_with("api-script).md"),
        "{copy}"
    );
    let content = std::fs::read_to_string(server.vault().join(copy)).unwrap();
    assert_eq!(content, "---\nconflict_of: \"會議.md\"\n---\n乙的版本\n");
    let hits = client.get("/api/v1/search?q=版本").expect(200);
    assert!(
        hits["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hit| hit["conflict_of"] == "會議.md")
    );
}

/// API-11、WRT-02：很多來源同時追加同一篇，每一筆都在，且每筆一個 commit。
#[test]
fn api11_concurrent_appends_lose_nothing() {
    let (_dir, server) = start();
    let client = server.writer();
    client.create("日報.md", "# 今天\n");
    let workers: Vec<_> = (0..6)
        .map(|worker| {
            let client = client.clone();
            std::thread::spawn(move || {
                for n in 0..5 {
                    client
                        .post(
                            "/api/v1/append",
                            json!({"path": "日報.md", "text": format!("- {worker}-{n}")}),
                        )
                        .expect(200);
                }
            })
        })
        .collect();
    for worker in workers {
        worker.join().unwrap();
    }
    let content = std::fs::read_to_string(server.vault().join("日報.md")).unwrap();
    for worker in 0..6 {
        for n in 0..5 {
            assert!(content.contains(&format!("- {worker}-{n}\n")), "{content}");
        }
    }
    assert_eq!(server.commits(), 31);
}

/// N1、WRT-02：多人同時以 base_hash 更新同一篇，成功的每一版都在歷程中，失敗的明確被拒。
#[test]
fn n1_concurrent_updates_never_silently_lose() {
    let (_dir, server) = start();
    let client = server.writer();
    client.create("a.md", "0\n");
    let workers: Vec<_> = (0..4)
        .map(|worker| {
            let client = client.clone();
            std::thread::spawn(move || {
                let mut accepted = Vec::new();
                for n in 0..6 {
                    let hash = client.get("/api/v1/notes/a.md").expect(200)["hash"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    let content = format!("w{worker}-{n}\n");
                    let reply = client.put(
                        "/api/v1/notes/a.md",
                        json!({"base_hash": hash, "content": content}),
                    );
                    match reply.status {
                        200 => accepted.push(content),
                        409 => {}
                        other => panic!("{other}"),
                    }
                }
                accepted
            })
        })
        .collect();
    let accepted: Vec<String> = workers
        .into_iter()
        .flat_map(|worker| worker.join().unwrap())
        .collect();
    let history = server.git(&["log", "-p", "--format=%H"]);
    for content in &accepted {
        assert!(history.contains(&format!("+{content}")), "遺失 {content}");
    }
    assert_eq!(server.commits(), accepted.len() + 1);
}

/// WRT-10、DL-014：寫了檔還沒 commit 就當掉，重啟後以 recovery 補記；暫存檔與鎖清掉。
#[test]
fn wrt10_recovery_after_crash() {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    server.writer().create("a.md", "一\n");
    let vault = server.vault();
    let git_dir = server.app.config.git_dir();
    server.stop();
    std::fs::write(vault.join("a.md"), "寫完沒 commit\n").unwrap();
    std::fs::write(vault.join("新.md"), "也沒有\n").unwrap();
    std::fs::write(vault.join(".a.md.1.mokura-tmp"), "半寫").unwrap();
    std::fs::write(git_dir.join("index.lock"), "").unwrap();

    let server = Server::start(config(&dir.0, ""));
    assert_eq!(server.commits(), 2);
    let log = server.git(&[
        "log",
        "-1",
        "--format=%(trailers:key=Mokura-Source,valueonly)",
    ]);
    assert_eq!(log.trim(), "recovery");
    assert_eq!(server.git(&["show", "HEAD:a.md"]), "寫完沒 commit\n");
    assert!(!vault.join(".a.md.1.mokura-tmp").exists());
    let hits = server
        .writer_with("again")
        .get("/api/v1/search?q=沒有")
        .expect(200);
    assert_eq!(hits["results"][0]["path"], "新.md");
}

trait WriterWith {
    fn writer_with(&self, label: &str) -> common::Client;
}

impl WriterWith for Server {
    fn writer_with(&self, label: &str) -> common::Client {
        self.client(&self.token(
            label,
            mokura_server::state::Kind::User,
            mokura_server::state::Scope::Write,
        ))
    }
}

/// WRT-11、F19、IDX-02：直接改檔後自動 commit（external）並可搜尋；.gitignore 擋不掉歷程。
#[test]
fn wrt11_external_changes_are_picked_up() {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, "[git]\nwatch_seconds = 1\n"));
    std::fs::write(server.vault().join(".gitignore"), "*.md\n").unwrap();
    std::fs::create_dir(server.vault().join("空資料夾")).unwrap();
    std::fs::write(server.vault().join(".gitattributes"), "* text eol=lf\n").unwrap();
    std::fs::write(server.vault().join("外部.md"), "同步工具放進來的\r\n").unwrap();
    let client = server.writer();
    wait_for(|| server.commits() == 1);
    assert_eq!(
        server.git(&["cat-file", "blob", "HEAD:外部.md"]),
        "同步工具放進來的\r\n"
    );
    let hits = client.get("/api/v1/search?q=同步").expect(200);
    assert_eq!(hits["results"][0]["path"], "外部.md");
    std::fs::remove_file(server.vault().join("外部.md")).unwrap();
    wait_for(|| server.commits() == 2);
    let hits = client.get("/api/v1/search?q=同步").expect(200);
    assert!(hits["results"].as_array().unwrap().is_empty());
}

fn wait_for(condition: impl Fn() -> bool) {
    for _ in 0..200 {
        if condition() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("等不到");
}

/// WRT-07、T8、INF-05：推送到 SHA-256 裸儲存庫；遠端被改寫時只回報、不強推；status 正確。
#[test]
fn wrt07_push_and_never_force() {
    let dir = TempDir::new();
    let remote = dir.0.join("remote.git");
    let status = std::process::Command::new("git")
        .args([
            "init",
            "--quiet",
            "--bare",
            "--object-format=sha256",
            "--initial-branch=main",
        ])
        .arg(&remote)
        .status()
        .unwrap();
    assert!(status.success());
    let url = remote.to_string_lossy().replace('\\', "/");
    let extra = format!("[git]\nremote = \"{url}\"\n");

    // 遠端先停用：儲存不受影響
    let hidden = dir.0.join("away.git");
    std::fs::rename(&remote, &hidden).unwrap();
    let server = Server::start(config(&dir.0, &extra));
    let client = server.client(&server.token(
        "desktop",
        mokura_server::state::Kind::Device,
        mokura_server::state::Scope::Write,
    ));
    client.create("a.md", "一\n");
    wait_for(|| client.get("/api/v1/status").json()["push"]["last_error"].is_string());
    assert_eq!(
        client.get("/api/v1/status").expect(200)["unpushed_commits"],
        1
    );

    // 恢復後自動補推
    std::fs::rename(&hidden, &remote).unwrap();
    wait_for(|| client.get("/api/v1/status").json()["unpushed_commits"] == 0);
    assert_eq!(git(&remote, &["rev-list", "--count", "main"]).trim(), "1");

    // 遠端分支分岔：推送被拒，遠端內容不變
    git(&remote, &["config", "receive.denyNonFastForwards", "true"]);
    let tree = git(&remote, &["rev-parse", "main^{tree}"]);
    let other = git(
        &remote,
        &[
            "-c",
            "user.name=o",
            "-c",
            "user.email=o@o",
            "commit-tree",
            "-m",
            "別處",
            tree.trim(),
        ],
    );
    git(&remote, &["update-ref", "refs/heads/main", other.trim()]);
    client.create("b.md", "二\n");
    wait_for(|| client.get("/api/v1/status").json()["push"]["last_error"].is_string());
    assert_eq!(git(&remote, &["rev-parse", "main"]), other);
}

/// F7：程式裡沒有強制推送或改寫歷史的指令。
#[test]
fn f7_no_force_push_anywhere() {
    for source in [
        include_str!("../src/git.rs"),
        include_str!("../src/writer.rs"),
        include_str!("../src/app.rs"),
    ] {
        for forbidden in [
            "--force",
            "\"+refs/heads/main",
            "rebase",
            "--amend",
            "filter-branch",
        ] {
            assert!(!source.contains(forbidden), "{forbidden}");
        }
    }
}

/// SRV-10：停止後所有已回應成功的寫入都在歷程中；同一資料目錄不能開第二個服務。
#[test]
fn srv10_stop_keeps_everything_and_single_instance() {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    assert!(mokura_server::app::App::open(config(&dir.0, "")).is_err());
    let client = server.writer();
    for n in 0..5 {
        client.create(&format!("{n}.md"), "x\n");
    }
    let git_dir = server.app.config.git_dir();
    server.stop();
    assert_eq!(git(&git_dir, &["rev-list", "--count", "HEAD"]).trim(), "5");
}

/// WRT-14：內容相同的筆記（例如空白或範本）不會串到彼此的歷程。
#[test]
fn wrt14_history_does_not_follow_copies() {
    let (_dir, server) = start();
    let client = server.writer();
    let template = "# 範本\n固定的內容很多行\n第二行\n第三行\n";
    client.create("別人的.md", template);
    client.create("空一.md", "");
    client.create("新的.md", template);
    client.create("空二.md", "");
    for path in ["新的.md", "空二.md"] {
        let history = client.get(&format!("/api/v1/history/{path}")).expect(200);
        let versions = history["versions"].as_array().unwrap();
        assert_eq!(versions.len(), 1, "{path}: {history}");
        assert_eq!(versions[0]["path"], path);
        assert_eq!(versions[0]["change"], "A");
    }
}

/// QA-12 找到的案例：超大的 limit 不可造成 500。
#[test]
fn qa12_huge_history_limit() {
    let (_dir, server) = start();
    let client = server.writer();
    client.create("a.md", "x\n");
    client.delete("/api/v1/notes/a.md").expect(200);
    for path in ["a.md", "沒有.md"] {
        let reply = client.get(&format!("/api/v1/history/{path}?limit=113665138225"));
        assert!(
            [200, 404].contains(&reply.status),
            "{path} {}",
            reply.status
        );
    }
}

/// T29、BKP-02、BKP-04：只用遠端儲存庫與狀態檔備份，在空的資料目錄重建服務。
#[test]
fn t29_rebuild_from_remote_and_state_backup() {
    let dir = TempDir::new();
    let remote = dir.0.join("remote.git");
    assert!(
        std::process::Command::new("git")
            .args([
                "init",
                "--quiet",
                "--bare",
                "--object-format=sha256",
                "--initial-branch=main"
            ])
            .arg(&remote)
            .status()
            .unwrap()
            .success()
    );
    git(&remote, &["config", "receive.denyNonFastForwards", "true"]);
    let url = remote.to_string_lossy().replace('\\', "/");
    let extra = format!("[git]\nremote = \"{url}\"\n");

    let old = Server::start(config(&dir.0.join("old"), &extra));
    let token = old.token(
        "desktop",
        mokura_server::state::Kind::Device,
        mokura_server::state::Scope::Write,
    );
    let client = old.client(&token);
    let original = "\u{feff}第一版\r\n";
    let hash = client.create("甲/筆記.md", original);
    client
        .put(
            "/api/v1/notes/甲/筆記.md",
            json!({"base_hash": hash, "content": "第二版\r\n"}),
        )
        .expect(200);
    wait_for(|| client.get("/api/v1/status").json()["unpushed_commits"] == 0);
    let backup = mokura_server::app::lock(&old.app.state)
        .backup(&dir.0.join("backups"))
        .unwrap();
    let history = old.git(&["log", "--format=%H %s"]);
    old.stop();

    // 新機器
    let fresh = config(&dir.0.join("fresh"), &extra);
    std::fs::create_dir_all(&fresh.data_dir).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["clone", "--quiet", "--bare", &url])
            .arg(fresh.git_dir())
            .status()
            .unwrap()
            .success()
    );
    // 資料庫也沒了：新的空資料庫灌回備份
    mokura_server::state::State::open(&fresh.database().unwrap(), &fresh.data_dir.join("backups"))
        .unwrap()
        .restore(&backup)
        .unwrap();

    // 忘了先寫回筆記就啟動：拒絕，而不是記成全部刪除
    let refused = mokura_server::app::App::open(fresh.clone());
    assert!(refused.err().unwrap().message.contains("restore-vault"));
    mokura_server::restore_vault(&fresh).unwrap();
    assert!(
        mokura_server::restore_vault(&fresh).is_err(),
        "不覆蓋既有檔案"
    );

    let new = Server::start(fresh);
    let client = new.client(&token);
    let note = client.get("/api/v1/notes/甲/筆記.md").expect(200);
    assert_eq!(note["content"], "第二版\r\n");
    assert_eq!(new.git(&["log", "--format=%H %s"]), history);
    let versions = client.get("/api/v1/history/甲/筆記.md").expect(200);
    let first = versions["versions"][1]["commit"].as_str().unwrap();
    let old_version = client
        .get(&format!("/api/v1/versions/甲/筆記.md?rev={first}"))
        .expect(200);
    assert_eq!(old_version["content"], original);
}

/// 掛載點不見之類的情況：筆記庫整個空掉不可記成刪除。
#[test]
fn n1_empty_vault_is_not_recorded_as_deletion() {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, "[git]\nwatch_seconds = 1\n"));
    server.writer().create("a.md", "x\n");
    std::fs::remove_file(server.vault().join("a.md")).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(server.commits(), 1);
    assert!(
        server
            .app
            .store
            .reconcile(&mokura_server::writer::Source::External)
            .is_err()
    );
}

/// MIG-03、T5：筆記數、內容、圖片數與來源一致；改名保留對照；不覆蓋；一個 import commit。
#[test]
fn t5_import_folder() {
    let dir = TempDir::new();
    let source = dir.0.join("export");
    std::fs::create_dir_all(source.join("資料/img")).unwrap();
    let png = [0x89u8, 1, 2];
    std::fs::write(source.join("資料/img/圖 1.png"), png).unwrap();
    let original = "\u{feff}---\r\ntags: a, b\r\n---\r\n# 標題\r\n![](img/%E5%9C%96%201.png)\r\n![遠](https://hackmd.io/_uploads/x.png)\r\n![缺](img/no.png)\r\n[鄰](%E5%95%8F%E9%A1%8C.md)\r\n";
    std::fs::write(source.join("資料/會議.md"), original).unwrap();
    std::fs::write(source.join("資料/問題.md"), "原樣\n").unwrap();
    // 名稱結尾有點在 Windows 建不出來，用保留名稱測轉換
    std::fs::write(source.join("COM1 備忘.md"), "x").unwrap();
    std::fs::write(source.join("壞.md"), [0xff, 0xfe]).unwrap();

    // 實際匯入時服務是停止的；這裡讓監看不要搶先記錄
    let server = Server::start(config(&dir.0, "[git]\nwatch_seconds = 3600\n"));
    let client = server.writer();
    client.create("資料/問題.md", "既有的\n");
    let report = mokura_server::import::import(&source, &server.vault()).unwrap();
    server
        .app
        .store
        .reconcile(&mokura_server::writer::Source::Import)
        .unwrap();
    assert_eq!((report.notes, report.images), (3, 1));
    assert_eq!(report.skipped.len(), 1);
    assert_eq!(report.skipped[0].path, "壞.md");
    assert_eq!(report.skipped[0].bytes, 2);
    assert!(report.skipped[0].is_non_empty());
    assert_eq!(report.remote_images.len(), 1);
    assert_eq!(report.missing_images.len(), 1);
    assert!(
        report
            .renamed
            .contains(&("資料/問題.md".to_owned(), "資料/問題 2.md".to_owned()))
    );
    let read = |path: &str| std::fs::read_to_string(server.vault().join(path)).unwrap();
    assert_eq!(read("資料/問題.md"), "既有的\n");
    assert_eq!(read("資料/問題 2.md"), "原樣\n");
    let note = read("資料/會議.md");
    let expected = original
        .replace("img/%E5%9C%96%201.png", "../attachments/圖%201.png")
        .replace("%E5%95%8F%E9%A1%8C.md", "問題%202.md");
    assert_eq!(note, expected);
    assert_eq!(
        std::fs::read(server.vault().join("attachments/圖 1.png")).unwrap(),
        png
    );
    let log = server.git(&[
        "log",
        "-1",
        "--format=%(trailers:key=Mokura-Source,valueonly)",
    ]);
    assert_eq!(log.trim(), "import");
}

/// H3：匯入不可複製符號連結或非允許類型的附件，且須遵守大小上限。
#[test]
fn h3_import_rejects_symlinks_disallowed_types_and_oversized_files() {
    let dir = TempDir::new();
    let source = dir.0.join("export");
    let outside = dir.0.join("outside");
    let vault = dir.0.join("vault");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&vault).unwrap();
    std::fs::write(outside.join("secret.png"), b"SECRET").unwrap();
    std::fs::write(source.join("payload.exe"), b"MZ").unwrap();
    std::fs::write(source.join("big.png"), vec![0x89u8; 50]).unwrap();
    std::fs::write(source.join("big.md"), "a".repeat(200)).unwrap();

    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(outside.join("secret.png"), source.join("leak.png"));
    #[cfg(windows)]
    let linked =
        std::os::windows::fs::symlink_file(outside.join("secret.png"), source.join("leak.png"));
    let mut body = String::from("[壞](payload.exe)\n![](big.png)\n");
    if linked.is_ok() {
        body.push_str("![](leak.png)\n");
    }
    std::fs::write(source.join("note.md"), body).unwrap();

    let report = mokura_server::import::import_with_limits(
        &source,
        &vault,
        mokura_server::writer::Limits {
            note_bytes: 100,
            attachment_bytes: 20,
        },
    )
    .unwrap();
    assert_eq!(report.notes, 1);
    assert_eq!(report.images, 0);
    assert!(!vault.join("attachments").exists());
    assert!(!vault.join("big.md").exists());
    let find = |path: &str| report.skipped.iter().find(|item| item.path == path);
    let payload = find("payload.exe").unwrap();
    assert_eq!(payload.bytes, 2);
    assert!(payload.is_non_empty());
    let big_png = find("big.png").unwrap();
    assert_eq!(big_png.bytes, 50);
    assert!(big_png.is_non_empty());
    let big_md = find("big.md").unwrap();
    assert_eq!(big_md.bytes, 200);
    assert!(big_md.is_non_empty());
    if linked.is_ok() {
        assert!(find("leak.png").is_some());
    }
}

fn count_source_entries(dir: &std::path::Path) -> usize {
    let mut total = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_symlink() {
            total += 1;
        } else if kind.is_dir() {
            total += count_source_entries(&entry.path());
        } else {
            total += 1;
        }
    }
    total
}

/// N1、MIG-03（issue #84）：所有沒被匯入的檔案都在報告列出相對路徑、大小與原因，非空檔明顯標示；
/// 隱藏資料夾彙總為一行並附檔數；略過清單與實際匯入數對得上。
#[test]
fn n1_import_reports_all_skipped_files_and_reconciles_counts() {
    let dir = TempDir::new();
    let source = dir.0.join("export");
    let outside = dir.0.join("outside");
    let vault = dir.0.join("vault");
    std::fs::create_dir_all(source.join("img")).unwrap();
    std::fs::create_dir_all(source.join("nested/deep")).unwrap();
    std::fs::create_dir_all(source.join("nested/.cache")).unwrap();
    std::fs::create_dir_all(source.join(".obsidian/plugins")).unwrap();
    std::fs::create_dir_all(source.join(".empty_hidden")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&vault).unwrap();

    // 會匯入的筆記與引用圖片
    std::fs::write(source.join("img/圖.png"), [0x89u8, 1, 2]).unwrap();
    std::fs::write(source.join("nested/附件.png"), [0x89u8, 3, 4, 5]).unwrap();
    std::fs::write(
        source.join("首頁.md"),
        "# 首頁\n![](img/%E5%9C%96.png)\n[鄰](nested/%E9%99%84%E4%BB%B6.png)\n[無副檔](linked_no_ext)\n",
    )
    .unwrap();
    std::fs::write(
        source.join("nested/子筆記.markdown"),
        "# 子\n[設定](script.json)\n",
    )
    .unwrap();

    // 無副檔名：空檔與非空檔（根目錄與巢狀資料夾、以及被筆記連結的無副檔名檔）
    std::fs::write(source.join("空無副檔名"), b"").unwrap();
    std::fs::write(source.join("README"), b"important docs").unwrap();
    std::fs::write(source.join("linked_no_ext"), b"linked content").unwrap();
    std::fs::write(source.join("nested/deep/另一空檔"), b"").unwrap();
    std::fs::write(source.join("nested/deep/無副檔名有內容"), b"hello world").unwrap();

    // 其他副檔名：空檔、非空檔、未被筆記引用的附件類型、被筆記引用的不支援附件
    std::fs::write(source.join("資料.txt"), b"plain text").unwrap();
    std::fs::write(source.join("nested/空白.log"), b"").unwrap();
    std::fs::write(source.join("unused.png"), b"PNGDATA").unwrap();
    std::fs::write(source.join("nested/script.json"), b"{}").unwrap();

    // 點開頭檔案（含 .md 與無副檔名）與隱藏資料夾（非空與全空）
    std::fs::write(source.join(".env"), b"SECRET=1").unwrap();
    std::fs::write(source.join("nested/.hidden.md"), b"# hidden").unwrap();
    std::fs::write(source.join(".obsidian/app.json"), b"{\"a\":1}").unwrap();
    std::fs::write(source.join(".obsidian/plugins/p.js"), b"code").unwrap();
    std::fs::write(source.join(".obsidian/empty"), b"").unwrap();
    std::fs::write(source.join("nested/.cache/idx.bin"), b"").unwrap();

    // 符號連結（檔案與資料夾；若平台權限允許）
    std::fs::write(outside.join("ext.md"), b"# outside").unwrap();
    std::fs::write(outside.join("inside_dir.txt"), b"secret").unwrap();
    #[cfg(unix)]
    let link_file =
        std::os::unix::fs::symlink(outside.join("ext.md"), source.join("nested/sym.md"));
    #[cfg(windows)]
    let link_file =
        std::os::windows::fs::symlink_file(outside.join("ext.md"), source.join("nested/sym.md"));
    #[cfg(unix)]
    let link_dir = std::os::unix::fs::symlink(&outside, source.join("sym_dir"));
    #[cfg(windows)]
    let link_dir = std::os::windows::fs::symlink_dir(&outside, source.join("sym_dir"));

    let total_entries = count_source_entries(&source);
    let report = mokura_server::import::import(&source, &vault).unwrap();

    // 不改變原本匯入範圍：只匯入兩篇筆記與兩張被引用的圖片
    assert_eq!(report.notes, 2);
    assert_eq!(report.images, 2);
    assert!(!vault.join("nested/.hidden.md").exists());
    assert!(!vault.join(".obsidian").exists());
    assert!(!vault.join("README").exists());
    assert!(!vault.join("nested/sym.md").exists());

    // 略過清單涵蓋檔數 + 實際匯入筆記與圖片數 = 來源總檔案數
    assert_eq!(
        report.notes + report.images + report.skipped_files(),
        total_entries
    );

    let find = |path: &str| {
        report
            .skipped
            .iter()
            .find(|item| item.path == path)
            .unwrap_or_else(|| panic!("缺少略過項目 {path}：{:?}", report.skipped))
    };

    let empty_root = find("空無副檔名");
    assert_eq!((empty_root.bytes, empty_root.files), (0, None));
    assert!(!empty_root.is_non_empty());
    assert!(empty_root.reason.contains("無副檔名"));

    let readme = find("README");
    assert_eq!((readme.bytes, readme.files), (14, None));
    assert!(readme.is_non_empty());
    assert!(readme.reason.contains("無副檔名"));

    let linked_no_ext = find("linked_no_ext");
    assert_eq!(linked_no_ext.bytes, 14);
    assert!(linked_no_ext.is_non_empty());
    assert_eq!(
        report
            .skipped
            .iter()
            .filter(|item| item.path == "linked_no_ext")
            .count(),
        1
    );

    let nested_empty = find("nested/deep/另一空檔");
    assert_eq!(nested_empty.bytes, 0);
    assert!(!nested_empty.is_non_empty());

    let nested_non_empty = find("nested/deep/無副檔名有內容");
    assert_eq!(nested_non_empty.bytes, 11);
    assert!(nested_non_empty.is_non_empty());

    let txt = find("資料.txt");
    assert_eq!(txt.bytes, 10);
    assert!(txt.is_non_empty());
    assert!(txt.reason.contains(".txt"));

    let log = find("nested/空白.log");
    assert_eq!(log.bytes, 0);
    assert!(!log.is_non_empty());
    assert!(log.reason.contains(".log"));

    let unused_png = find("unused.png");
    assert_eq!(unused_png.bytes, 7);
    assert!(unused_png.is_non_empty());
    assert!(unused_png.reason.contains("未被已匯入筆記引用"));

    let json = find("nested/script.json");
    assert_eq!(json.bytes, 2);
    assert!(json.is_non_empty());

    let env_file = find(".env");
    assert_eq!(env_file.bytes, 8);
    assert!(env_file.is_non_empty());
    assert!(env_file.reason.contains("點開頭"));

    let hidden_md = find("nested/.hidden.md");
    assert_eq!(hidden_md.bytes, 8);
    assert!(hidden_md.is_non_empty());
    assert!(hidden_md.reason.contains("點開頭"));

    let obsidian = find(".obsidian/");
    assert_eq!((obsidian.bytes, obsidian.files), (11, Some(3)));
    assert!(obsidian.is_non_empty());
    assert!(obsidian.reason.contains("點開頭資料夾"));

    let cache = find("nested/.cache/");
    assert_eq!((cache.bytes, cache.files), (0, Some(1)));
    assert!(!cache.is_non_empty());
    assert!(cache.reason.contains("點開頭資料夾"));

    assert!(
        !report
            .skipped
            .iter()
            .any(|item| item.path == ".empty_hidden/")
    );
    assert!(!report.skipped.iter().any(|item| item.path == "img/圖.png"));
    assert!(
        !report
            .skipped
            .iter()
            .any(|item| item.path == "nested/附件.png")
    );

    if link_file.is_ok() {
        assert!(find("nested/sym.md").reason.contains("符號連結"));
    }
    if link_dir.is_ok() {
        assert!(find("sym_dir").reason.contains("符號連結"));
    }

    // 文字報告格式：非空檔有明顯標示、空檔不誤標、隱藏資料夾顯示檔數
    let text = report.to_string();
    assert!(text.contains("[非空] README\t14 位元組"), "{text}");
    assert!(text.contains("  空無副檔名\t0 位元組"), "{text}");
    assert!(!text.contains("[非空] 空無副檔名"), "{text}");
    assert!(
        text.contains("[非空] .obsidian/\t11 位元組（含 3 個檔案）"),
        "{text}"
    );
    assert!(
        text.contains("  nested/.cache/\t0 位元組（含 1 個檔案）"),
        "{text}"
    );
}
