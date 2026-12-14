//! 在無頭視窗中驗證存檔、切換、外部修改與檔案操作。

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};

use mokura_core::draft::Drafts;

use super::{AUTOSAVE_DELAY, Conflict, DISK_POLL, MISSING_POLLS, Workspace};
use crate::sidebar::NameAction;

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mokura-ui-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.md"), "alpha\r\n").unwrap();
        fs::write(dir.join("sub").join("b.md"), "beta\n").unwrap();
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }

    /// 草稿資料夾放在筆記庫旁邊
    fn drafts_dir(&self) -> PathBuf {
        self.0.with_extension("drafts")
    }

    fn config_path(&self) -> PathBuf {
        self.0.with_extension("config.json")
    }

    fn drafts(&self, name: &str) -> Vec<String> {
        Drafts::new(self.drafts_dir())
            .find(Some(&self.path(name)))
            .into_iter()
            .map(|draft| draft.text)
            .collect()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
        let _ = fs::remove_dir_all(self.drafts_dir());
        let _ = fs::remove_file(self.config_path());
    }
}

fn pass(duration: Duration, cx: &mut VisualTestContext) {
    cx.executor().advance_clock(duration);
    cx.run_until_parked();
}

/// 以資料夾當筆記庫開啟，再開 `a.md`
fn open<'a>(
    fixture: &Fixture,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
    });
    let root = fixture.0.clone();
    let drafts = fixture.drafts_dir();
    let (view, cx) =
        cx.add_window_view(|window, cx| Workspace::new(Some(root), None, Some(drafts), window, cx));
    let a = fixture.path("a.md");
    view.update_in(cx, |this, window, cx| {
        this.load(&a, window, cx);
        this.focus_editor(window, cx);
    });
    cx.run_until_parked();
    (view, cx)
}

/// DSK-01、E5、T14：自動存檔只寫草稿；按儲存才寫入筆記，換行格式保留。
#[gpui_kit::test]
fn typing_writes_a_draft_and_save_writes_the_note(cx: &mut TestAppContext) {
    let fixture = Fixture::new("autosave");
    let (view, cx) = open(&fixture, cx);
    cx.simulate_input("中文");
    view.read_with(cx, |this, _| assert!(this.dirty));
    assert!(fixture.drafts("a.md").is_empty());
    pass(AUTOSAVE_DELAY, cx);
    assert_eq!(fixture.read("a.md"), "alpha\r\n", "自動存檔不得改動筆記");
    assert_eq!(fixture.drafts("a.md"), ["中文alpha\n"]);
    assert_eq!(
        fs::read_dir(&fixture.0).unwrap().count(),
        2,
        "筆記庫內不產生檔案"
    );

    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(fixture.read("a.md"), "中文alpha\r\n");
    assert!(fixture.drafts("a.md").is_empty());
    view.read_with(cx, |this, _| assert!(!this.dirty));
}

/// DSK-02、E12、T17：切換檔案或異常結束後，草稿可取回。
#[gpui_kit::test]
fn dsk02_switching_keeps_a_draft_and_restores_it(cx: &mut TestAppContext) {
    let fixture = Fixture::new("switch");
    let (view, cx) = open(&fixture, cx);
    cx.simulate_input("x");
    let a = fixture.path("a.md");
    let b = fixture.path("sub").join("b.md");
    // 從檔案樹選取另一個檔案
    view.update_in(cx, |this, _, cx| {
        this.expanded.insert(b.parent().unwrap().to_path_buf());
        this.rebuild_tree(cx);
        let id = crate::sidebar::id_of(&b);
        this.tree.update(cx, |tree, cx| {
            let index = tree.index_of(&id).expect("b.md in tree");
            tree.set_selected_index(Some(index), cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(fixture.read("a.md"), "alpha\r\n");
    assert_eq!(fixture.drafts("a.md"), ["xalpha\n"]);
    view.read_with(cx, |this, cx| {
        assert_eq!(this.document_path(), Some(b.clone()));
        assert_eq!(this.editor.read(cx).value().as_ref(), "beta\n");
        assert!(!this.dirty);
    });
    view.update_in(cx, |this, window, cx| this.load(&a, window, cx));
    view.read_with(cx, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), "xalpha\n");
        assert!(this.dirty && this.conflict.is_none());
    });
}

/// E12：草稿起點比磁碟舊時進入衝突，不能直接覆蓋。
#[gpui_kit::test]
fn dsk02_stale_draft_cannot_overwrite_newer_file(cx: &mut TestAppContext) {
    let fixture = Fixture::new("stale");
    let (view, cx) = open(&fixture, cx);
    cx.simulate_input("mine ");
    pass(AUTOSAVE_DELAY, cx);
    let a = fixture.path("a.md");
    // 模擬異常結束：關掉文件但草稿還在，期間檔案被別人改掉
    view.update_in(cx, |this, window, cx| this.close_document(window, cx));
    fs::write(&a, "newer\n").unwrap();
    view.update_in(cx, |this, window, cx| this.load(&a, window, cx));
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(fixture.read("a.md"), "newer\n");
    view.read_with(cx, |this, cx| {
        assert_eq!(this.conflict, Some(Conflict::StaleDraft));
        assert_eq!(this.editor.read(cx).value().as_ref(), "mine alpha\n");
    });
    // 再打字、再開一次，仍是衝突
    cx.simulate_input("y");
    pass(AUTOSAVE_DELAY, cx);
    view.update_in(cx, |this, window, cx| this.load(&a, window, cx));
    view.read_with(cx, |this, cx| {
        assert_eq!(this.conflict, Some(Conflict::StaleDraft));
        assert!(this.editor.read(cx).value().contains('y'));
    });
}

/// DSK-03、E10、T16：重新載入保留游標，且可復原到載入前的內容。
#[gpui_kit::test]
fn dsk03_reload_keeps_cursor_and_undo(cx: &mut TestAppContext) {
    let fixture = Fixture::new("reload");
    fs::write(fixture.path("a.md"), "one\ntwo\nthree\n").unwrap();
    let (view, cx) = open(&fixture, cx);
    cx.simulate_keystrokes("down right right");
    let before = view.read_with(cx, |this, cx| this.editor.read(cx).cursor_position());
    assert_eq!((before.line, before.character), (1, 2));
    fs::write(fixture.path("a.md"), "ONE\nTWO\nTHREE\n").unwrap();
    pass(DISK_POLL, cx);
    view.read_with(cx, |this, cx| {
        let editor = this.editor.read(cx);
        assert_eq!(editor.value().as_ref(), "ONE\nTWO\nTHREE\n");
        assert_eq!(editor.cursor_position(), before);
        assert!(!this.dirty && this.conflict.is_none());
    });
    cx.simulate_keystrokes("ctrl-z");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), "one\ntwo\nthree\n");
        assert!(this.dirty);
    });
}

/// E6、T14：有未儲存內容時外部改檔，兩邊都保留。
#[gpui_kit::test]
fn external_change_with_edits_keeps_both(cx: &mut TestAppContext) {
    let fixture = Fixture::new("conflict");
    let (view, cx) = open(&fixture, cx);
    cx.simulate_input("mine ");
    fs::write(fixture.path("a.md"), "theirs\n").unwrap();
    pass(AUTOSAVE_DELAY, cx);
    pass(DISK_POLL, cx);
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(fixture.read("a.md"), "theirs\n");
    assert_eq!(fixture.drafts("a.md"), ["mine alpha\n"]);
    view.update_in(cx, |this, window, cx| {
        assert!(this.conflict.is_some() && this.dirty);
        assert_eq!(this.editor.read(cx).value().as_ref(), "mine alpha\n");
        assert!(!this.confirm_close(window, cx));
    });
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
}

/// DSK-04、E11、T16：檔案短暫消失不判衝突；內容恢復一致時自動解除。
#[gpui_kit::test]
fn dsk04_transient_disappearance_and_recovery(cx: &mut TestAppContext) {
    let fixture = Fixture::new("transient");
    let (view, cx) = open(&fixture, cx);
    let a = fixture.path("a.md");
    fs::remove_file(&a).unwrap();
    pass(DISK_POLL, cx);
    view.read_with(cx, |this, _| assert!(this.conflict.is_none()));
    fs::write(&a, "alpha\r\n").unwrap();
    pass(DISK_POLL, cx);
    view.read_with(cx, |this, _| {
        assert!(this.conflict.is_none() && !this.dirty)
    });

    // 持續不在才算刪除；回來後解除
    fs::remove_file(&a).unwrap();
    for _ in 0..MISSING_POLLS {
        pass(DISK_POLL, cx);
    }
    view.read_with(cx, |this, _| {
        assert_eq!(this.conflict, Some(Conflict::External))
    });
    fs::write(&a, "alpha\r\n").unwrap();
    pass(DISK_POLL, cx);
    view.read_with(cx, |this, _| {
        assert!(this.conflict.is_none() && !this.dirty)
    });

    // 兩邊改成一樣也不算衝突
    cx.simulate_input("same ");
    fs::write(&a, "same alpha\r\n").unwrap();
    pass(DISK_POLL, cx);
    view.read_with(cx, |this, _| {
        assert!(this.conflict.is_none() && !this.dirty)
    });
}

/// DSK-04：存檔失敗（目標暫時寫不進去）會退避重試。
#[cfg(windows)]
#[gpui_kit::test]
fn dsk04_save_retries_when_file_is_locked(cx: &mut TestAppContext) {
    use std::os::windows::fs::OpenOptionsExt as _;
    let fixture = Fixture::new("locked");
    let (view, cx) = open(&fixture, cx);
    cx.simulate_input("x");
    // 只允許別人讀取：改名取代會失敗，像被防毒或同步程式占用
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(fixture.path("a.md"))
        .unwrap();
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(this.dirty && this.message.is_some()));
    assert_eq!(fixture.drafts("a.md"), ["xalpha\n"]);
    drop(lock);
    pass(Duration::from_secs(1), cx);
    assert_eq!(fixture.read("a.md"), "xalpha\r\n");
    view.read_with(cx, |this, _| assert!(!this.dirty));
}

/// E12：未命名文件的內容也寫成草稿，下次開啟還原。
#[gpui_kit::test]
fn dsk02_untitled_draft_is_restored(cx: &mut TestAppContext) {
    let fixture = Fixture::new("untitled");
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
    });
    let drafts = fixture.drafts_dir();
    let (view, window) = cx
        .add_window_view(|window, cx| Workspace::new(None, None, Some(drafts.clone()), window, cx));
    view.update_in(window, |this, window, cx| this.focus_editor(window, cx));
    window.simulate_input("沒有檔名");
    pass(AUTOSAVE_DELAY, window);
    let (restored, window) = cx
        .add_window_view(|window, cx| Workspace::new(None, None, Some(drafts.clone()), window, cx));
    restored.read_with(window, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), "沒有檔名");
        assert!(this.dirty);
    });
}

#[gpui_kit::test]
fn create_rename_and_move_follow_open_file(cx: &mut TestAppContext) {
    let fixture = Fixture::new("files");
    let (view, cx) = open(&fixture, cx);
    let root = fixture.0.clone();

    view.update_in(cx, |this, window, cx| {
        this.ask_name(NameAction::NewNote(root.clone()), window, cx);
    });
    cx.simulate_input("新筆記");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.document_path(), Some(root.join("新筆記.md")));
        assert!(this.naming.is_none());
    });

    cx.simulate_input("內容");
    view.update_in(cx, |this, window, cx| {
        this.ask_name(NameAction::Rename(root.join("新筆記.md")), window, cx);
        this.name_input
            .update(cx, |input, cx| input.set_value("改名後", window, cx));
        this.confirm_name(window, cx);
        this.move_to_dir(&root.join("改名後.md"), &root.join("sub"), window, cx);
        this.focus_editor(window, cx);
    });
    pass(AUTOSAVE_DELAY, cx);
    assert_eq!(fixture.drafts("sub/改名後.md"), ["內容"]);
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    assert_eq!(fixture.read("sub/改名後.md"), "內容");
    assert!(!root.join("新筆記.md").exists() && !root.join("改名後.md").exists());
}

#[gpui_kit::test]
fn duplicate_name_keeps_prompt_open(cx: &mut TestAppContext) {
    let fixture = Fixture::new("duplicate");
    let (view, cx) = open(&fixture, cx);
    let root = fixture.0.clone();
    view.update_in(cx, |this, window, cx| {
        this.ask_name(NameAction::NewNote(root.clone()), window, cx);
    });
    cx.simulate_input("A");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.naming.is_some() && this.message.is_some());
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |this, _| assert!(this.naming.is_none()));
    assert_eq!(fixture.read("a.md"), "alpha\r\n");
}

#[gpui_kit::test]
fn cancelled_delete_keeps_file(cx: &mut TestAppContext) {
    let fixture = Fixture::new("delete");
    let (view, cx) = open(&fixture, cx);
    let a = fixture.path("a.md");
    view.update_in(cx, |this, window, cx| this.delete(a.clone(), window, cx));
    cx.simulate_prompt_answer("取消");
    cx.run_until_parked();
    assert!(a.exists());
}

#[gpui_kit::test]
fn links_open_notes_but_not_local_programs(cx: &mut TestAppContext) {
    let fixture = Fixture::new("links");
    let (view, cx) = open(&fixture, cx);
    for url in [
        "file:///c:/windows/system32/calc.exe",
        "C:/windows/system32/calc.exe",
        "//server/share/x.md",
        "../outside.md",
    ] {
        view.update_in(cx, |this, window, cx| this.follow_link(url, window, cx));
        assert_eq!(cx.opened_url(), None, "{url}");
        view.read_with(cx, |this, _| {
            assert_eq!(this.document_path(), Some(fixture.path("a.md")), "{url}");
        });
    }

    cx.simulate_input("x");
    view.update_in(cx, |this, window, cx| {
        this.follow_link("mokura-wiki:b", window, cx)
    });
    view.read_with(cx, |this, _| {
        assert_eq!(this.document_path(), Some(fixture.path("sub").join("b.md")));
    });
    assert_eq!(fixture.drafts("a.md"), ["xalpha\n"]);

    view.update_in(cx, |this, window, cx| {
        this.follow_link("../a.md", window, cx)
    });
    view.read_with(cx, |this, _| {
        assert_eq!(this.document_path(), Some(fixture.path("a.md")));
    });
    view.update_in(cx, |this, window, cx| {
        this.follow_link("https://example.com/", window, cx)
    });
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/"));
}

#[gpui_kit::test]
fn quick_open_finds_by_content(cx: &mut TestAppContext) {
    let fixture = Fixture::new("quick");
    let (view, cx) = open(&fixture, cx);
    cx.simulate_input("x");
    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    cx.simulate_input("beta");
    pass(crate::quick_open::SEARCH_DEBOUNCE, cx);
    view.read_with(cx, |this, _| {
        assert_eq!(this.quick_open.as_ref().unwrap().hits.len(), 1);
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_none());
        assert_eq!(this.document_path(), Some(fixture.path("sub").join("b.md")));
    });
    assert_eq!(fixture.drafts("a.md"), ["xalpha\n"]);

    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    view.read_with(cx, |this, _| {
        assert_eq!(this.quick_open.as_ref().unwrap().selected, 1);
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |this, _| assert!(this.quick_open.is_none()));
}

#[gpui_kit::test]
fn pasting_an_image_saves_attachment(cx: &mut TestAppContext) {
    let fixture = Fixture::new("paste");
    let (view, cx) = open(&fixture, cx);
    let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, vec![1, 2, 3]);
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&image));
    cx.simulate_keystrokes("ctrl-v");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    let text = fixture.read("a.md");
    assert!(
        text.starts_with("![](attachments/image-") && text.ends_with(".png)alpha\r\n"),
        "{text:?}"
    );
    let saved = fs::read_dir(fixture.path("attachments")).unwrap().next();
    assert_eq!(fs::read(saved.unwrap().unwrap().path()).unwrap(), [1, 2, 3]);

    // 一般文字照常貼上
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("plain".into()));
    cx.simulate_keystrokes("ctrl-v");
    view.read_with(cx, |this, cx| {
        assert!(this.editor.read(cx).value().contains(".png)plainalpha"));
    });
}

/// DSK-15、E13、T18：存檔前、外部修改、放棄的修改都找得回來。
#[gpui_kit::test]
fn dsk15_local_version_history(cx: &mut TestAppContext) {
    let fixture = Fixture::new("versions");
    let (view, cx) = open(&fixture, cx);
    let a = fixture.path("a.md");
    cx.simulate_input("v2 ");
    cx.simulate_keystrokes("ctrl-s");
    cx.run_until_parked();
    fs::write(&a, "外部版本\n").unwrap();
    pass(DISK_POLL, cx);
    view.update_in(cx, |this, window, cx| this.focus_editor(window, cx));
    cx.simulate_input("要丟掉的 ");
    cx.simulate_keystrokes("ctrl-r");
    cx.run_until_parked();
    cx.simulate_prompt_answer("放棄修改並重新載入");
    cx.run_until_parked();

    let versions = view.update_in(cx, |this, _, cx| {
        this.show_history(cx);
        this.history.as_ref().unwrap().versions.clone()
    });
    let contents: Vec<String> = versions
        .iter()
        .map(|v| fs::read_to_string(&v.file).unwrap())
        .collect();
    for expected in ["alpha\r\n", "v2 alpha\n", "外部版本\n"] {
        assert!(
            contents.iter().any(|c| c == expected),
            "{expected:?} {contents:?}"
        );
    }
    assert!(
        contents.iter().any(|c| c.contains("要丟掉的")),
        "{contents:?}"
    );
    // 還原只進編輯區，按儲存才寫入
    let oldest = contents.iter().position(|c| c == "alpha\r\n").unwrap();
    view.update_in(cx, |this, window, cx| {
        this.restore_version(oldest, window, cx)
    });
    cx.run_until_parked();
    assert_eq!(fixture.read("a.md"), "外部版本\n");
    view.read_with(cx, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), "alpha\n");
        assert!(this.dirty);
    });
}

/// DSK-16、E15、T20：改名後確認才更新連結，其他位元組不變。
#[gpui_kit::test]
fn dsk16_rename_offers_link_update(cx: &mut TestAppContext) {
    let fixture = Fixture::new("relink");
    let linker = fixture.path("sub").join("b.md");
    fs::write(&linker, "\u{feff}見 [[a]] `[[a]]`\r\n").unwrap();
    let (view, cx) = open(&fixture, cx);
    let root = fixture.0.clone();
    let rename = |from: &str, to: &'static str, cx: &mut VisualTestContext| {
        let from = root.join(from);
        view.update_in(cx, |this, window, cx| {
            this.ask_name(NameAction::Rename(from.clone()), window, cx);
            this.name_input
                .update(cx, |input, cx| input.set_value(to, window, cx));
            this.confirm_name(window, cx);
        });
        cx.run_until_parked();
    };
    rename("a.md", "新名", cx);
    cx.simulate_prompt_answer("更新連結");
    cx.run_until_parked();
    assert_eq!(fixture.read("sub/b.md"), "\u{feff}見 [[新名]] `[[a]]`\r\n");
    rename("新名.md", "再改", cx);
    cx.simulate_prompt_answer("不更新");
    cx.run_until_parked();
    assert!(fixture.read("sub/b.md").contains("[[新名]]"));
}

/// DSK-17、DSK-18、DSK-13、T21：大綱跳轉、反向連結、`[[` 補全、繁簡搜尋。
#[gpui_kit::test]
fn t21_outline_backlinks_completion_and_search(cx: &mut TestAppContext) {
    let fixture = Fixture::new("navigate");
    fs::write(fixture.path("a.md"), "# 一\n內文\n## 二\n软件设计\n").unwrap();
    fs::write(fixture.path("sub").join("b.md"), "見 [[a]]\n").unwrap();
    let (view, cx) = open(&fixture, cx);
    view.update_in(cx, |this, window, cx| {
        this.toggle_info(cx);
        let headings = this.headings(cx);
        assert_eq!(headings[1], (2, "二".to_owned(), 2));
        this.go_to_line(headings[1].2, window, cx);
        assert_eq!(this.editor.read(cx).cursor_position().line, 2);
    });
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert_eq!(this.info.as_ref().unwrap().backlinks, ["sub/b.md"]);
    });

    // 繁體查詢找到簡體內文
    cx.simulate_keystrokes("ctrl-p");
    cx.run_until_parked();
    cx.simulate_input("軟體");
    pass(crate::quick_open::SEARCH_DEBOUNCE, cx);
    view.read_with(cx, |this, _| {
        let hits = &this.quick_open.as_ref().unwrap().hits;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "a.md");
    });
    cx.simulate_keystrokes("escape");

    view.update_in(cx, |this, window, cx| this.focus_editor(window, cx));
    // `[[` 改為編輯區內的自動完成（E27）
    cx.simulate_input("[[b");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| assert!(this.assist.read(cx).menu.is_some()));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        let text = this.editor.read(cx).value();
        assert!(text.contains("[[b]]"), "{text:?}");
        assert!(this.quick_open.is_none());
        assert_eq!(this.document_path(), Some(fixture.path("a.md")));
    });
}

#[gpui_kit::test]
fn ui_theme_switching_persists_to_config(cx: &mut TestAppContext) {
    let fixture = Fixture::new("theme");
    let config_path = fixture.config_path();
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
        crate::theme::apply_theme(crate::config::ThemePref::System, None, cx);
    });
    let root = fixture.0.clone();
    let drafts = fixture.drafts_dir();
    let cfg = config_path.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Some(root), Some(cfg), Some(drafts), window, cx)
    });
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| {
        this.choose_theme(crate::config::ThemePref::Dark, window, cx);
    });
    cx.run_until_parked();
    cx.read(|cx| {
        assert!(gpui_kit::component::Theme::global(cx).is_dark());
        assert_eq!(
            crate::theme::current_pref(cx),
            crate::config::ThemePref::Dark
        );
    });
    assert_eq!(
        crate::config::Config::load(&config_path).theme,
        crate::config::ThemePref::Dark
    );

    view.update_in(cx, |this, window, cx| {
        this.choose_theme(crate::config::ThemePref::Light, window, cx);
    });
    cx.run_until_parked();
    cx.read(|cx| {
        assert!(!gpui_kit::component::Theme::global(cx).is_dark());
        assert_eq!(
            crate::theme::current_pref(cx),
            crate::config::ThemePref::Light
        );
    });
    assert_eq!(
        crate::config::Config::load(&config_path).theme,
        crate::config::ThemePref::Light
    );

    view.update_in(cx, |this, window, cx| {
        this.choose_theme(crate::config::ThemePref::System, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        crate::config::Config::load(&config_path).theme,
        crate::config::ThemePref::System
    );
}

#[gpui_kit::test]
fn ui_shortcuts_toggle_sidebar_views_palette_and_help(cx: &mut TestAppContext) {
    let fixture = Fixture::new("shortcuts");
    let (view, cx) = open(&fixture, cx);

    view.read_with(cx, |this, _| {
        assert!(this.sidebar_open);
        assert_eq!(this.view, crate::ui::ViewMode::Both);
        assert!(!this.show_shortcuts);
    });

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
    cx.simulate_input(">大綱");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_none());
        assert!(this.info.is_some());
    });
}

#[gpui_kit::test]
fn ui_ime_composing_enter_and_escape_do_not_trigger_actions(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;

    let fixture = Fixture::new("ime");
    let (view, cx) = open(&fixture, cx);
    let root = fixture.0.clone();

    view.update_in(cx, |this, window, cx| {
        this.ask_name(NameAction::NewNote(root.clone()), window, cx);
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
        assert!(this.naming.is_some(), "組字中的 Enter 不得送出新增");
    });

    // 重新進入組字狀態測試 Esc（gpui 模擬 enter 會送出 \n 結束上一段 preedit）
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
            input.replace_text_in_range(None, "新筆記", window, cx);
            assert!(!input.is_composing());
        });
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.naming.is_none(), "結束組字後 Esc 才可取消");
    });

    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        this.query_input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "be", Some(2..2), window, cx);
            assert!(input.is_composing());
        });
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_some(), "組字中的 Enter 不得開啟搜尋結果");
    });
    view.update_in(cx, |this, window, cx| {
        this.query_input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "be", Some(2..2), window, cx);
            assert!(input.is_composing());
        });
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_some(), "組字中的 Esc 不得關閉快速開啟");
    });
    view.update_in(cx, |this, window, cx| {
        this.query_input.update(cx, |input, cx| {
            input.unmark_text(window, cx);
        });
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_none());
    });
}

#[gpui_kit::test]
fn ui_narrow_window_keeps_primary_buttons_visible(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    let fixture = Fixture::new("narrow");
    let (view, cx) = open(&fixture, cx);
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

/// M5：本機資料夾模式開啟連結時，指向筆記庫外符號連結的筆記必須被拒絕。
#[gpui_kit::test]
fn m5_local_links_reject_symlinks(cx: &mut TestAppContext) {
    let fixture = Fixture::new("symlink-link");
    let outside = Fixture::new("symlink-outside");
    fs::write(outside.0.join("secret.md"), "SECRET\n").unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside.0, fixture.0.join("link"));
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside.0, fixture.0.join("link"));
    if made.is_err() {
        return;
    }
    let (view, cx) = open(&fixture, cx);
    view.update_in(cx, |this, window, cx| {
        this.follow_link("link/secret.md", window, cx);
    });
    view.read_with(cx, |this, _| {
        assert_eq!(this.document_path(), Some(fixture.path("a.md")));
    });
}

#[gpui_kit::test]
fn ui_format_toolbar_and_save_button_state(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;

    let fixture = Fixture::new("format");
    let (view, cx) = open(&fixture, cx);
    let before = view.read_with(cx, |this, cx| {
        assert!(!this.dirty);
        this.editor.read(cx).value().to_string()
    });

    view.update_in(cx, |this, _, cx| {
        this.editor
            .update(cx, |editor, cx| editor.set_selected_range(0..0, cx));
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.click("format-bullet", cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert_eq!(this.editor.read(cx).value().as_ref(), format!("- {before}"));
        assert!(this.dirty);
    });

    // Ctrl+B 在編輯區有焦點時套用粗體
    cx.simulate_keystrokes("ctrl-b");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert!(this.editor.read(cx).value().contains("****"));
    });
}

#[gpui_kit::test]
fn ui_settings_page_preserves_edits_and_blocks_ime_or_modal(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;

    let fixture = Fixture::new("settings");
    let config_path = fixture.config_path();
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
        crate::theme::apply_theme(crate::config::ThemePref::System, None, cx);
    });
    let root = fixture.0.clone();
    let drafts = fixture.drafts_dir();
    let cfg = config_path.clone();
    let (view, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Some(root), Some(cfg), Some(drafts), window, cx)
    });
    let a = fixture.path("a.md");
    view.update_in(cx, |this, window, cx| {
        this.load(&a, window, cx);
        this.focus_editor(window, cx);
    });
    cx.run_until_parked();

    cx.simulate_input("未儲存編輯 ");
    view.read_with(cx, |this, _| assert!(this.dirty && !this.settings_open));

    // Ctrl+, 開啟設定頁，不關掉目前筆記也不丟失未儲存內容
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert!(this.settings_open);
        assert_eq!(this.document_path(), Some(a.clone()));
        assert!(this.dirty);
        assert!(this.editor.read(cx).value().contains("未儲存編輯 "));
    });

    // 從設定頁切換外觀主題並寫入設定檔
    view.update_in(cx, |this, window, cx| {
        this.choose_theme(crate::config::ThemePref::Dark, window, cx);
    });
    cx.run_until_parked();
    cx.read(|cx| assert!(gpui_kit::component::Theme::global(cx).is_dark()));
    assert_eq!(
        crate::config::Config::load(&config_path).theme,
        crate::config::ThemePref::Dark
    );

    // Esc 關閉設定頁，回到原本筆記與編輯內容
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert!(!this.settings_open);
        assert_eq!(this.document_path(), Some(a.clone()));
        assert!(this.dirty);
        assert!(this.editor.read(cx).value().contains("未儲存編輯 "));
    });

    // 對話框開啟時，Ctrl+, 不觸發設定頁
    view.update_in(cx, |this, _, cx| this.open_shortcuts(cx));
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.show_shortcuts);
        assert!(!this.settings_open);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // 中文輸入法組字中，Ctrl+, 不觸發設定頁
    view.update_in(cx, |this, window, cx| {
        this.editor.update(cx, |editor, cx| {
            editor.focus(window, cx);
            editor.replace_and_mark_text_in_range(None, "zh", Some(2..2), window, cx);
            assert!(editor.is_composing());
        });
    });
    cx.simulate_keystrokes("ctrl-,");
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(!this.settings_open));
}

#[gpui_kit::test]
fn ui_unified_ctrl_k_groups_dedup_and_debounce(cx: &mut TestAppContext) {
    let fixture = Fixture::new("unified-search");
    fs::write(fixture.path("目標關鍵.md"), "檔名與內文都含獨特字詞\n").unwrap();
    fs::write(
        fixture.path("sub").join("純內文.md"),
        "這裡有獨特字詞在內文\n",
    )
    .unwrap();
    let (view, cx) = open(&fixture, cx);

    // 1. 空查詢不做全文搜尋，顯示筆記與指令
    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    view.update_in(cx, |this, _, cx| {
        let panel = this.quick_open.as_ref().unwrap();
        assert!(panel.hits.is_empty());
        assert!(!panel.searching);
        let _ = this.quick_open_panel(cx);
    });

    // 2. 搜尋「獨特字詞」：目標關鍵.md 只留於檔名組，純內文.md 在內文組；過期查詢不覆蓋
    cx.simulate_input("目標");
    cx.simulate_input("無"); // 尚未過 debounce 就改輸入
    view.update_in(cx, |this, window, cx| {
        this.query_input
            .update(cx, |input, cx| input.set_value("獨特字詞", window, cx));
        this.run_search(cx);
    });
    pass(crate::quick_open::SEARCH_DEBOUNCE, cx);
    view.read_with(cx, |this, _| {
        let panel = this.quick_open.as_ref().unwrap();
        assert!(!panel.searching);
        assert!(panel.hits.iter().any(|h| h.name == "sub/純內文.md"));
        assert!(panel.hits.iter().any(|h| h.name == "目標關鍵.md"));
    });

    // 3. > 只顯示指令（執行 >設定）
    view.update_in(cx, |this, window, cx| {
        this.query_input
            .update(cx, |input, cx| input.set_value(">設定", window, cx));
        this.run_search(cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        assert!(this.quick_open.is_none());
        assert!(this.settings_open);
    });
}

#[gpui_kit::test]
fn ui_home_page_previews_preserve_drafts_and_block_remote_images(cx: &mut TestAppContext) {
    let fixture = Fixture::new("home-preview");
    fs::create_dir_all(fixture.path("attachments")).unwrap();
    let png: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
    fs::write(fixture.path("attachments").join("local.png"), png).unwrap();
    fs::write(
        fixture.path("sub").join("b.md"),
        "---\ntitle: B\n---\n# 標題\n\n![遠端](https://tracker.example/evil.png)\n![本機](../attachments/local.png)\n內文摘要",
    )
    .unwrap();

    // 安全檢查：遠端圖片與越界路徑一律回傳 None
    assert!(
        crate::home::resolve_local_image(
            &fixture.0,
            &fixture.path("sub").join("b.md"),
            "https://tracker.example/evil.png"
        )
        .is_none()
    );
    assert!(
        crate::home::resolve_local_image(
            &fixture.0,
            &fixture.path("sub").join("b.md"),
            "../../outside.png"
        )
        .is_none()
    );

    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
    });
    let root = fixture.0.clone();
    let drafts = fixture.drafts_dir();
    let (view, cx) =
        cx.add_window_view(|window, cx| Workspace::new(Some(root), None, Some(drafts), window, cx));
    cx.run_until_parked();

    // 開啟筆記庫無指定檔案時顯示首頁，並只載入本機圖片與摘要
    view.read_with(cx, |this, _| {
        assert!(this.home_open);
        let preview = this
            .home_previews
            .get("sub/b.md")
            .expect("sub/b.md preview");
        assert!(preview.excerpt.contains("內文摘要"));
        assert!(!preview.excerpt.contains("title:"));
        assert!(preview.image.is_some());
    });

    // 開啟筆記後修改但未儲存，點回首頁不可丟掉草稿
    let a = fixture.path("a.md");
    view.update_in(cx, |this, window, cx| {
        this.load(&a, window, cx);
        this.focus_editor(window, cx);
    });
    cx.simulate_input("草稿內容 ");
    view.update_in(cx, |this, window, cx| this.go_home(window, cx));
    cx.run_until_parked();
    view.read_with(cx, |this, _| assert!(this.home_open));
    assert_eq!(fixture.drafts("a.md"), ["草稿內容 alpha\n"]);
}

/// W14、T33 桌面本機模式：用 `collections.toml` 自行整理專案；檔案樹、首頁、Ctrl+K 只在範圍內，
/// 開啟中的筆記不受影響，選擇記在本機設定檔。
#[gpui_kit::test]
fn w14_local_project_scope(cx: &mut TestAppContext) {
    use crate::projects::Scope;
    let fixture = Fixture::new("projects");
    fs::create_dir_all(fixture.path(".mokura")).unwrap();
    fs::create_dir_all(fixture.path("甲")).unwrap();
    fs::write(
        fixture.path(".mokura/collections.toml"),
        "[collections]\nwork = [\"sub\"]\nx = [\"甲\"]\n\n[groups]\n\"工作\" = [\"work\"]\n",
    )
    .unwrap();
    fs::write(
        fixture.path("甲/c.md"),
        "---\nkb: work\n---\n範圍關鍵字 甲\n",
    )
    .unwrap();
    fs::write(fixture.path("sub/b.md"), "範圍關鍵字 beta\n").unwrap();
    fs::write(fixture.path("a.md"), "範圍關鍵字 alpha\r\n").unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::bind_keys(cx);
    });
    let (root, drafts, config) = (
        fixture.0.clone(),
        fixture.drafts_dir(),
        fixture.config_path(),
    );
    let (view, cx) = cx.add_window_view(|window, cx| {
        Workspace::new(Some(root), Some(config), Some(drafts), window, cx)
    });
    cx.run_until_parked();
    let a = fixture.path("a.md");
    view.update_in(cx, |this, window, cx| this.load(&a, window, cx));
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        let data = this.projects.data.as_ref().expect("已整理專案");
        assert_eq!(data.projects[0].name, "work");
        assert_eq!(data.projects[0].paths, ["sub/b.md", "甲/c.md"]);
        assert_eq!(data.projects[0].group.as_deref(), Some("工作"));
        assert_eq!(data.uncategorized, 1);
    });

    view.update_in(cx, |this, window, cx| {
        this.set_project_scope(Scope::Project("work".into()), window, cx)
    });
    cx.run_until_parked();
    let tree_has = |view: &Entity<Workspace>, cx: &mut VisualTestContext, path: PathBuf| {
        view.update(cx, |this, cx| {
            this.expanded.insert(path.parent().unwrap().to_path_buf());
            this.rebuild_tree(cx);
            let id = crate::sidebar::id_of(&path);
            this.tree.read(cx).index_of(&id).is_some()
        })
    };
    assert!(tree_has(&view, cx, fixture.path("sub").join("b.md")));
    assert!(!tree_has(&view, cx, fixture.path("a.md")));
    view.read_with(cx, |this, _| {
        assert_eq!(
            this.document_path(),
            Some(a.clone()),
            "開啟中的筆記不受影響"
        );
    });
    let saved = crate::config::Config::load(&fixture.config_path());
    assert_eq!(saved.local_scope.as_deref(), Some("project:work"));

    // Ctrl+K 的全文搜尋只在範圍內
    cx.simulate_keystrokes("ctrl-k");
    cx.run_until_parked();
    cx.simulate_input("範圍關鍵字");
    cx.executor()
        .advance_clock(crate::quick_open::SEARCH_DEBOUNCE);
    cx.run_until_parked();
    view.read_with(cx, |this, _| {
        let mut hits: Vec<_> = this
            .quick_open
            .as_ref()
            .unwrap()
            .hits
            .iter()
            .map(|h| h.name.as_str())
            .collect();
        hits.sort();
        assert_eq!(hits, ["sub/b.md", "甲/c.md"]);
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    view.update_in(cx, |this, window, cx| {
        this.set_project_scope(Scope::Uncategorized, window, cx)
    });
    cx.run_until_parked();
    assert!(tree_has(&view, cx, fixture.path("a.md")));
    assert!(!tree_has(&view, cx, fixture.path("sub").join("b.md")));
}
