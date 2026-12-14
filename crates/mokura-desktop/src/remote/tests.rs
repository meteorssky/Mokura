//! 連線模式的無頭視窗測試：真的服務、真的 HTTP（DSK-23..29、T26 的桌面部分）。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use mokura_client::Client;
use mokura_client::note::draft_key;
use mokura_core::draft::Drafts;
use mokura_server::app::{App, lock};
use mokura_server::config::Config;
use mokura_server::state::{Kind, NewToken, Scope};

use super::{AUTOSAVE_DELAY, Choice, HEARTBEAT, Naming, Panel, RemoteWorkspace};

struct Server {
    dir: PathBuf,
    app: Arc<App>,
    url: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mokura-remote-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        let data = dir.join("data").to_string_lossy().replace('\\', "/");
        let mut config = Config::parse(&format!("data_dir = \"{data}\"")).unwrap();
        config.database = Some(mokura_server::db::testing::for_directory(&dir).into());
        let app = App::open(config).unwrap();
        std::fs::write(app.store.vault().join("a.md"), "alpha\r\n").unwrap();
        std::fs::create_dir_all(app.store.vault().join("sub")).unwrap();
        std::fs::write(app.store.vault().join("sub/b.md"), "beta 見 [[a]]\n").unwrap();
        app.store
            .reconcile(&mokura_server::writer::Source::External)
            .unwrap();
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
        Self {
            dir,
            app,
            url,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    fn token(&self, label: &str, kind: Kind, scope: Scope) -> String {
        lock(&self.app.state)
            .issue(&NewToken {
                label: label.into(),
                kind,
                scope,
                days: None,
                collections: Vec::new(),
            })
            .unwrap()
            .0
    }

    fn client(&self) -> Client {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let label = format!("pc{}", NEXT.fetch_add(1, Ordering::SeqCst));
        let token = self.token(&label, Kind::Device, Scope::Write);
        Client::new(&self.url, &token, "desktop/0.1.0")
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.app.store.vault().join(path)).unwrap()
    }

    fn write(&self, path: &str, content: &str) {
        std::fs::write(self.app.store.vault().join(path), content).unwrap();
    }

    fn drafts(&self, path: &str) -> Vec<String> {
        Drafts::new(self.dir.join("drafts"))
            .find(Some(&draft_key(&self.url, path)))
            .into_iter()
            .map(|d| d.text)
            .collect()
    }

    fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
        mokura_server::db::testing::release_under(&self.dir);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open<'a>(
    server: &Server,
    cx: &'a mut TestAppContext,
) -> (Entity<RemoteWorkspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
    });
    // 網路在真的執行緒上，讓背景工作可以阻塞等待
    cx.executor().allow_parking();
    let client = server.client();
    let drafts = server.dir.join("drafts");
    let (view, cx) = cx
        .add_window_view(|window, cx| RemoteWorkspace::new(Some(client), None, drafts, window, cx));
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.open("a.md".into(), window, cx));
    cx.run_until_parked();
    (view, cx)
}

#[gpui_kit::test]
fn dsk23_dsk24_open_type_and_save(cx: &mut TestAppContext) {
    let server = Server::start();
    let (view, cx) = open(&server, cx);
    view.read_with(cx, |this, cx| {
        assert_eq!(this.paths, ["a.md", "sub/b.md"]);
        assert_eq!(this.editor.read(cx).value().as_ref(), "alpha\n");
    });
    cx.simulate_input("中文 ");
    cx.executor().advance_clock(AUTOSAVE_DELAY);
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "alpha\r\n", "自動存檔不送伺服器");
    assert_eq!(server.drafts("a.md"), ["中文 alpha\n"]);

    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "中文 alpha\r\n");
    assert!(server.drafts("a.md").is_empty());
    view.read_with(cx, |this, _| assert!(!this.dirty && this.panel.is_none()));
}

/// T26 桌面：版本衝突時三種選擇，都不靜默覆蓋。
#[gpui_kit::test]
fn t26_conflict_choices(cx: &mut TestAppContext) {
    let server = Server::start();
    let (view, cx) = open(&server, cx);
    cx.simulate_input("我的 ");
    server.write("a.md", "別人的\n");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(matches!(this.panel, Some(Panel::Conflict { .. })));
    });
    assert_eq!(server.read("a.md"), "別人的\n");

    view.update_in(cx, |this, window, cx| {
        this.resolve_conflict(Choice::Copy, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "別人的\n");
    let copy = std::fs::read_dir(server.app.store.vault())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .find(|name| name.contains("衝突"))
        .unwrap();
    assert!(server.read(&copy).contains("我的 alpha"));
    view.read_with(cx, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), "別人的\n");
        assert!(!this.dirty);
    });
    assert!(server.drafts("a.md").is_empty());

    view.update_in(cx, |this, window, cx| {
        this.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
    });
    cx.simulate_input("再改 ");
    server.write("a.md", "第三版\n");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        this.resolve_conflict(Choice::Mine, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "再改 別人的\n");
}

/// DSK-25、E24：斷線時留草稿、明確告知、不自動送出。
#[gpui_kit::test]
fn dsk25_offline(cx: &mut TestAppContext) {
    let mut server = Server::start();
    let (view, cx) = open(&server, cx);
    cx.simulate_input("斷線 ");
    server.shutdown();
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.offline && this.dirty);
        assert!(this.message.as_ref().unwrap().contains("尚未儲存到服務端"));
    });
    assert_eq!(server.drafts("a.md"), ["斷線 alpha\n"]);
    cx.executor().advance_clock(HEARTBEAT);
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "alpha\r\n");
}

/// DSK-28、改名時更新連結、切換筆記保留草稿。
#[gpui_kit::test]
fn dsk28_presence_rename_and_switch(cx: &mut TestAppContext) {
    let server = Server::start();
    let (view, cx) = open(&server, cx);
    let other = server.client();
    other
        .post(
            "/presence",
            &serde_json::json!({"path": "a.md", "client": "x"}),
        )
        .unwrap_or_default();
    cx.executor().advance_clock(HEARTBEAT);
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert_eq!(this.others, ["desktop"]));

    cx.simulate_input("草 ");
    view.update_in(cx, |this, window, cx| {
        this.follow_link("mokura-wiki:b", window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.current_path(), Some("sub/b.md"))
    });
    assert_eq!(server.drafts("a.md"), ["草 alpha\n"]);

    view.update_in(cx, |this, window, cx| this.open("a.md".into(), window, cx));
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), "草 alpha\n");
    });
    view.update_in(cx, |this, window, cx| {
        this.ask_name(Naming::Move("a.md".into()), window, cx);
        this.name_input
            .update(cx, |input, cx| input.set_value("新名", window, cx));
        this.confirm_name(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(server.read("sub/b.md"), "beta 見 [[新名]]\n");
    view.read_with(cx, |this, cx| {
        assert_eq!(this.current_path(), Some("新名.md"));
        // 草稿跟著改名
        assert_eq!(this.editor.read(cx).value().as_ref(), "草 alpha\n");
    });
}

/// DSK-29、E14、T19：接受、拒絕、原檔已改變。
#[gpui_kit::test]
fn t19_proposals(cx: &mut TestAppContext) {
    let server = Server::start();
    let (view, cx) = open(&server, cx);
    let agent = Client::new(
        &server.url,
        &server.token("bot", Kind::Agent, Scope::Inbox),
        "test/0.1.0",
    );
    let propose = |content: &str| {
        let (_, hash) = agent.read("a.md").unwrap();
        agent
            .post(
                "/proposals",
                &serde_json::json!({"kind": "edit", "path": "a.md", "base_hash": hash,
                    "content": content, "reason": "r"}),
            )
            .unwrap();
    };
    propose("提案內容\n");
    view.update_in(cx, |this, window, cx| this.show_proposals(window, cx));
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.inspect_proposal(0, window, cx));
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        let Some(Panel::Proposals { list, detail }) = &this.panel else {
            panic!("沒有提案面板");
        };
        assert_eq!(list.len(), 1);
        assert!(detail.contains("+ 提案內容"), "{detail}");
    });

    // 原檔改過：接受失敗且不覆蓋
    server.write("a.md", "使用者改了\n");
    view.update_in(cx, |this, window, cx| {
        this.decide_proposal(0, true, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "使用者改了\n");
    view.update_in(cx, |this, window, cx| {
        this.decide_proposal(0, false, window, cx);
    });
    cx.run_until_parked();

    propose("第二次提案\n");
    view.update_in(cx, |this, window, cx| this.show_proposals(window, cx));
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        this.decide_proposal(0, true, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(server.read("a.md"), "第二次提案\n");
}

#[gpui_kit::test]
fn ui_remote_theme_sidebar_views_and_palette(cx: &mut TestAppContext) {
    let server = Server::start();
    let config_path = server.dir.join("config.json");
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
        crate::theme::apply_theme(crate::config::ThemePref::System, None, cx);
    });
    cx.executor().allow_parking();
    let client = server.client();
    let drafts = server.dir.join("drafts");
    let cfg = config_path.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        RemoteWorkspace::new(Some(client), Some(cfg), drafts, window, cx)
    });
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.open("a.md".into(), window, cx));
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| {
        this.choose_theme(crate::config::ThemePref::Dark, window, cx);
    });
    cx.run_until_parked();
    cx.read(|cx| assert!(gpui_kit::component::Theme::global(cx).is_dark()));
    assert_eq!(
        crate::config::Config::load(&config_path).theme,
        crate::config::ThemePref::Dark
    );

    cx.simulate_keystrokes("alt-b");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(!this.sidebar_open));
    cx.simulate_keystrokes("alt-b");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(this.sidebar_open));

    cx.simulate_keystrokes("alt-1");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.view, crate::ui::ViewMode::Edit)
    });
    cx.simulate_keystrokes("alt-3");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.view, crate::ui::ViewMode::Preview)
    });
    cx.simulate_keystrokes("alt-2");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.view, crate::ui::ViewMode::Both)
    });

    cx.simulate_keystrokes("alt-/");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(this.show_shortcuts));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(!this.show_shortcuts));

    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(this.quick_open.is_some()));
    cx.simulate_input("sub/b");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_none());
        assert_eq!(this.current_path(), Some("sub/b.md"));
    });
}

#[gpui_kit::test]
fn ui_remote_ime_composing_enter_and_escape_do_not_trigger(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;

    let server = Server::start();
    let (view, cx) = open(&server, cx);

    view.update_in(cx, |this, window, cx| {
        this.ask_name(Naming::New, window, cx);
    });
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| {
        this.name_input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "zh", Some(2..2), window, cx);
            assert!(input.is_composing());
        });
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.naming.is_some(), "組字中的 Enter 不得送出新建");
    });
    view.update_in(cx, |this, window, cx| {
        this.name_input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "zh", Some(2..2), window, cx);
            assert!(input.is_composing());
        });
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.naming.is_some(), "組字中的 Esc 不得關閉命名輸入框");
    });

    view.update_in(cx, |this, window, cx| {
        this.name_input.update(cx, |input, cx| {
            input.unmark_text(window, cx);
        });
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.naming.is_none());
    });
}

#[gpui_kit::test]
fn ui_remote_narrow_window_keeps_primary_buttons_visible(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    let server = Server::start();
    let (view, cx) = open(&server, cx);
    let handle = cx.update(|window, _| window.window_handle());
    let narrow_width = gpui_kit::px(540.);
    cx.simulate_window_resize(handle, gpui_kit::size(narrow_width, gpui_kit::px(720.)));
    cx.run_until_parked();
    cx.update(|_, cx| cx.refresh_windows());
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.render_frame(cx);
        for id in [
            "toggle-sidebar",
            "new",
            "save",
            "view-edit",
            "view-both",
            "view-preview",
            "more-menu-toggle",
        ] {
            let snap = window.find(id);
            let bounds = snap.bounds();
            assert!(
                bounds.size.width > gpui_kit::px(0.),
                "{id} should have width"
            );
            assert!(
                bounds.right() <= narrow_width,
                "{id} clipped: right={:?} > {narrow_width:?}",
                bounds.right()
            );
        }
        window.click("more-menu-toggle", cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(this.more_menu_open));
}

#[gpui_kit::test]
fn ui_remote_settings_page_preserves_draft_and_logout(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;

    let server = Server::start();
    let config_path = server.dir.join("config.json");
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
        crate::theme::apply_theme(crate::config::ThemePref::System, None, cx);
    });
    cx.executor().allow_parking();
    let client = server.client();
    let drafts = server.dir.join("drafts");
    let cfg = config_path.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        RemoteWorkspace::new(Some(client), Some(cfg), drafts, window, cx)
    });
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| this.open("a.md".into(), window, cx));
    cx.run_until_parked();

    cx.simulate_input("連線草稿 ");
    view.read_with(cx, |this, _| assert!(this.dirty && !this.settings_open));

    // Ctrl+, 開啟設定頁，不關閉目前筆記也不丟失未儲存內容
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert!(this.settings_open);
        assert_eq!(this.current_path(), Some("a.md"));
        assert!(this.dirty);
        assert!(this.editor.read(cx).value().contains("連線草稿 "));
    });

    // 從設定頁切換外觀並持久化
    view.update_in(cx, |this, window, cx| {
        this.choose_theme(crate::config::ThemePref::Dark, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        crate::config::Config::load(&config_path).theme,
        crate::config::ThemePref::Dark
    );

    // Esc 回到筆記，編輯內容仍在
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert!(!this.settings_open);
        assert!(this.dirty);
        assert!(this.editor.read(cx).value().contains("連線草稿 "));
    });

    // 對話框或組字中，Ctrl+, 不觸發
    view.update_in(cx, |this, _, cx| {
        this.show_shortcuts = true;
        cx.notify();
    });
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(!this.settings_open));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| {
        this.editor.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.replace_and_mark_text_in_range(None, "zh", Some(2..2), window, cx);
        });
    });
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(!this.settings_open));
    view.update_in(cx, |this, window, cx| {
        this.editor
            .update(cx, |editor, cx| editor.unmark_text(window, cx));
    });

    // 登出會先保留草稿到本機，再回到登入畫面
    view.update_in(cx, |this, window, cx| this.logout(window, cx));
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.client.is_none());
        assert!(!this.settings_open);
    });
    assert!(
        server
            .drafts("a.md")
            .iter()
            .any(|text| text.contains("連線草稿 "))
    );
}

#[gpui_kit::test]
fn ui_remote_unified_ctrl_k_and_offline_fallback(cx: &mut TestAppContext) {
    let mut server = Server::start();
    let (view, cx) = open(&server, cx);

    // 1. 空查詢不做全文搜尋
    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        let panel = this.quick_open.as_ref().unwrap();
        assert!(panel.hits.is_empty());
        assert!(!panel.searching);
    });

    // 2. 內文搜尋（alpha 在 a.md 內文）
    cx.simulate_input("alpha");
    cx.executor().advance_clock(super::SEARCH_DEBOUNCE);
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        let panel = this.quick_open.as_ref().unwrap();
        assert!(panel.hits.iter().any(|h| h.path == "a.md"));
        assert!(panel.search_error.is_none());
    });

    // 3. 伺服器離線時，檔名組與指令仍可用，且顯示內文搜尋錯誤
    server.shutdown();
    view.update_in(cx, |this, window, cx| {
        this.query_input
            .update(cx, |input, cx| input.set_value("sub", window, cx));
        this.run_quick_search(cx);
    });
    cx.executor().advance_clock(super::SEARCH_DEBOUNCE);
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        let panel = this.quick_open.as_ref().unwrap();
        assert!(panel.search_error.is_some());
        let (path_notes, _, _, _, _) = this.palette_groups(cx);
        assert!(path_notes.iter().any(|h| h.path == "sub/b.md"));
    });
}

#[gpui_kit::test]
fn ui_remote_home_page_previews_and_blocks_remote_images(cx: &mut TestAppContext) {
    let server = Server::start();
    let png: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    std::fs::create_dir_all(server.app.store.vault().join("attachments")).unwrap();
    std::fs::write(server.app.store.vault().join("attachments/pic.png"), png).unwrap();
    server.write(
        "sub/b.md",
        "![遠端](https://tracker.example/evil.png)\n![本機](../attachments/pic.png)\n遠端首頁摘要\n",
    );
    assert!(
        crate::home::resolve_remote_image("sub/b.md", "https://tracker.example/evil.png").is_none()
    );
    assert!(crate::home::resolve_remote_image("sub/b.md", "../../outside.png").is_none());

    let (view, cx) = open(&server, cx);
    cx.simulate_input("未存草稿 ");
    view.update_in(cx, |this, window, cx| this.go_home(window, cx));
    cx.run_until_parked();

    view.read_with(cx, |this, _| {
        assert!(this.note.is_none());
        let preview = this
            .home_previews
            .get("sub/b.md")
            .expect("sub/b.md preview");
        assert!(preview.excerpt.contains("遠端首頁摘要"));
        assert!(preview.image.is_some());
    });
    assert!(
        server
            .drafts("a.md")
            .iter()
            .any(|text| text.contains("未存草稿 "))
    );
}

/// W14、T33 桌面連線模式：用 `GET /api/v1/projects` 切換專案與群組；檔案樹、首頁、
/// Ctrl+K 搜尋只在範圍內；開啟中的筆記不受影響。
#[gpui_kit::test]
fn w14_remote_project_scope(cx: &mut TestAppContext) {
    use crate::projects::Scope as Range;
    let server = Server::start();
    std::fs::create_dir_all(server.app.store.vault().join(".mokura")).unwrap();
    std::fs::create_dir_all(server.app.store.vault().join("甲")).unwrap();
    std::fs::create_dir_all(server.app.store.vault().join("乙")).unwrap();
    server.write(
        ".mokura/collections.toml",
        "[collections]\na = [\"甲\"]\nb = [\"乙\"]\nlog = [\"sub\"]\n\n[groups]\n\"工作\" = [\"a\", \"b\", \"不存在\"]\n",
    );
    server.write("甲/x.md", "範圍關鍵字 甲\n");
    server.write("乙/y.md", "範圍關鍵字 乙\n");
    server.write("散落.md", "範圍關鍵字 散落\n");
    server
        .app
        .store
        .reconcile(&mokura_server::writer::Source::External)
        .unwrap();
    let (view, cx) = open(&server, cx);
    view.read_with(cx, |this, _| {
        let data = this.projects.data.as_ref().expect("已取得專案");
        let names: Vec<_> = data.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "log"]);
        assert_eq!(data.groups[0].projects, ["a", "b"]);
        assert_eq!(data.warnings.len(), 1, "{:?}", data.warnings);
        assert_eq!(this.projects.scope, Range::All);
    });

    view.update_in(cx, |this, window, cx| {
        this.set_project_scope(Range::Project("a".into()), window, cx)
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.shown_paths(), ["甲/x.md"]);
        assert_eq!(this.current_path(), Some("a.md"), "開啟中的筆記不受影響");
    });

    view.update_in(cx, |this, window, cx| {
        this.set_project_scope(Range::Group("工作".into()), window, cx)
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.shown_paths(), ["乙/y.md", "甲/x.md"]);
    });

    // Ctrl+K 的全文搜尋也只在群組內
    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    cx.simulate_input("範圍關鍵字");
    cx.executor().advance_clock(super::SEARCH_DEBOUNCE);
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        let panel = this.quick_open.as_ref().unwrap();
        let mut hits: Vec<_> = panel.hits.iter().map(|h| h.path.as_str()).collect();
        hits.sort();
        assert_eq!(hits, ["乙/y.md", "甲/x.md"]);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| {
        this.set_project_scope(Range::Uncategorized, window, cx)
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.shown_paths(), ["a.md", "散落.md"]);
    });
}
