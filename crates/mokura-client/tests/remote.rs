//! 連線模式的儲存與離線草稿（DSK-22、DSK-24、DSK-25、E23、E24），對真的服務。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use mokura_client::note::{RemoteNote, Restored, SaveOutcome};
use mokura_client::{Client, Error, update};
use mokura_core::draft::Drafts;
use mokura_server::app::{App, lock};
use mokura_server::config::Config;

struct Env {
    dir: PathBuf,
    app: Option<Arc<App>>,
    vault: PathBuf,
    client: Client,
    drafts: Drafts,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

fn setup() -> Env {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "mokura-client-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(dir.join("release")).unwrap();
    let path = dir.to_string_lossy().replace('\\', "/");
    let config = Config::parse(&format!(
        "data_dir = \"{path}/data\"\nrelease_dir = \"{path}/release\"\n"
    ))
    .unwrap();
    let mut config = config;
    config.database = Some(mokura_server::db::testing::for_directory(&dir).into());
    let app = App::open(config).unwrap();
    lock(&app.state).set_password("correct horse").unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let serving = app.clone();
    let thread = std::thread::spawn(move || {
        runtime
            .block_on(mokura_server::serve(serving, listener, async {
                let _ = stopped.await;
            }))
            .unwrap();
    });
    let token = Client::device_login(&url, "correct horse", "test-pc").unwrap();
    Env {
        drafts: Drafts::new(dir.join("drafts")),
        client: Client::new(&url, &token, "desktop/0.1.0"),
        vault: app.store.vault().to_path_buf(),
        dir,
        app: Some(app),
        stop: Some(stop),
        thread: Some(thread),
    }
}

impl Env {
    fn write(&self, path: &str, content: &str) {
        std::fs::write(self.vault.join(path), content).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.vault.join(path)).unwrap()
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        self.app = None;
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.shutdown();
        mokura_server::db::testing::release_under(&self.dir);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn dsk24_save_conflict_and_choices() {
    let env = setup();
    env.write("a.md", "\u{feff}一\r\n二\r\n");
    let (mut note, text, restored) = RemoteNote::open(&env.client, &env.drafts, "a.md").unwrap();
    assert_eq!((text.as_str(), restored), ("一\n二\n", Restored::None));
    assert_eq!(
        note.save(&env.client, &env.drafts, &text).unwrap(),
        SaveOutcome::Unchanged
    );
    assert_eq!(
        note.save(&env.client, &env.drafts, "一\n改\n").unwrap(),
        SaveOutcome::Saved
    );
    assert_eq!(env.read("a.md"), "\u{feff}一\r\n改\r\n");

    env.write("a.md", "別人的\n");
    let outcome = note.save(&env.client, &env.drafts, "我的\n").unwrap();
    let SaveOutcome::Conflict { content, hash } = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(content, "別人的\n");
    assert_eq!(env.read("a.md"), "別人的\n");
    assert_eq!(
        note.overwrite(&env.client, &env.drafts, "我的\n", &hash)
            .unwrap(),
        SaveOutcome::Saved
    );
    assert_eq!(env.read("a.md"), "\u{feff}我的\r\n");

    env.write("a.md", "又被改\n");
    let message = note
        .save_copy(&env.client, &env.drafts, "另一版\n")
        .unwrap();
    assert!(message.contains("衝突"), "{message}");
    assert_eq!(env.read("a.md"), "又被改\n");

    env.write("留.md", "x");
    std::fs::remove_file(env.vault.join("a.md")).unwrap();
    assert_eq!(
        note.save(&env.client, &env.drafts, "還想留\n").unwrap(),
        SaveOutcome::Gone
    );
    note.recreate(&env.client, &env.drafts, "還想留\n").unwrap();
    assert_eq!(env.read("a.md"), "\u{feff}還想留\r\n");
}

/// E24：連不上時留在草稿、明確回報；不在背景送出。
#[test]
fn dsk25_offline_keeps_draft_and_never_sends_by_itself() {
    let mut env = setup();
    env.write("a.md", "原本\n");
    let (mut note, _, _) = RemoteNote::open(&env.client, &env.drafts, "a.md").unwrap();
    env.shutdown();
    let error = note
        .save(&env.client, &env.drafts, "離線寫的\n")
        .unwrap_err();
    assert!(matches!(error, Error::Offline(_)), "{error}");
    let key = mokura_client::note::draft_key(env.client.url(), "a.md");
    assert_eq!(env.drafts.find(Some(&key))[0].text, "離線寫的\n");
    assert_eq!(env.read("a.md"), "原本\n");
}

/// 過時草稿重開後不能直接蓋掉新版本。
#[test]
fn dsk25_stale_draft_conflicts() {
    let env = setup();
    env.write("a.md", "v1\n");
    let (note, _, _) = RemoteNote::open(&env.client, &env.drafts, "a.md").unwrap();
    note.persist(&env.drafts, "舊起點的草稿\n").unwrap();
    env.write("a.md", "v2\n");
    let (mut note, text, restored) = RemoteNote::open(&env.client, &env.drafts, "a.md").unwrap();
    assert_eq!(
        (text.as_str(), restored),
        ("舊起點的草稿\n", Restored::Stale)
    );
    assert!(matches!(
        note.save(&env.client, &env.drafts, &text).unwrap(),
        SaveOutcome::Conflict { .. }
    ));
    assert_eq!(env.read("a.md"), "v2\n");
}

/// DIST-02、SIG-05：只向自己的伺服器查詢；驗證通過才寫出檔案。
#[test]
fn dist02_download_verifies_signature() {
    let env = setup();
    assert_eq!(update::check(&env.client, "0.1.0").unwrap(), None);
    let bytes = b"desktop 0.2.0";
    let keys =
        minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let signature = minisign::sign(
        Some(&keys.pk),
        &keys.sk,
        std::io::Cursor::new(&bytes[..]),
        Some(&update::comment("mokura.exe", "0.2.0")),
        None,
    )
    .unwrap()
    .into_string();
    let release = env.dir.join("release");
    std::fs::write(
        release.join("release.toml"),
        "version = \"0.2.0\"\nfile = \"mokura.exe\"\n",
    )
    .unwrap();
    std::fs::write(release.join("mokura.exe"), bytes).unwrap();
    std::fs::write(release.join("mokura.exe.minisig"), signature).unwrap();

    let found = update::check(&env.client, "0.1.0").unwrap().unwrap();
    assert_eq!(update::check(&env.client, "0.2.0").unwrap(), None);
    let target = env.dir.join("downloads");
    let key = keys.pk.to_base64();
    let file = update::download(&env.client, &key, &found, "0.1.0", &target).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), bytes);

    std::fs::remove_file(&file).unwrap();
    std::fs::write(release.join("mokura.exe"), b"desktop 0.2.X").unwrap();
    assert!(update::download(&env.client, &key, &found, "0.1.0", &target).is_err());
    assert!(!file.exists(), "驗證失敗不留檔案");
}
