//! T35：在無頭視窗中驗證 `/` 選單、`[[` 自動完成與表格輔助（本機模式）。
//! 文字運算的細節（CRLF、跳脫、對齊）在 `mokura_core::assist` 的測試。

use std::fs;
use std::path::PathBuf;

use gpui_kit::{Entity, EntityInputHandler as _, TestAppContext, VisualTestContext};

use super::MenuItems;
use crate::workspace::Workspace;

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mokura-assist-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("a.md"), "").unwrap();
        fs::write(dir.join("sub").join("b.md"), "---\ntitle: 乙篇\n---\n").unwrap();
        fs::write(dir.join("會議.md"), "").unwrap();
        fs::write(dir.join("sub").join("會議.md"), "").unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
        let _ = fs::remove_dir_all(self.0.with_extension("drafts"));
    }
}

fn open<'a>(
    fixture: &Fixture,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    open_with(fixture, None, cx)
}

fn open_with<'a>(
    fixture: &Fixture,
    config: Option<PathBuf>,
    cx: &'a mut TestAppContext,
) -> (Entity<Workspace>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::workspace::bind_keys(cx);
    });
    let root = fixture.0.clone();
    let drafts = fixture.0.with_extension("drafts");
    let (view, cx) = cx
        .add_window_view(|window, cx| Workspace::new(Some(root), config, Some(drafts), window, cx));
    let a = fixture.0.join("a.md");
    view.update_in(cx, |this, window, cx| {
        this.load(&a, window, cx);
        this.focus_editor(window, cx);
    });
    cx.run_until_parked();
    (view, cx)
}

/// 設定內容並把游標放在 `‸`
fn set(view: &Entity<Workspace>, marked: &str, cx: &mut VisualTestContext) {
    let at = marked.find('‸').unwrap();
    let text = marked.replacen('‸', "", 1);
    view.update_in(cx, |this, window, cx| {
        this.editor.update(cx, |editor, cx| {
            editor.set_value(text, window, cx);
            editor.set_selected_range(at..at, cx);
        });
        this.focus_editor(window, cx);
    });
    cx.run_until_parked();
}

fn text(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |this, cx| this.editor.read(cx).value().to_string())
}

fn selected(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |this, cx| {
        let editor = this.editor.read(cx);
        editor.value()[editor.selected_range()].to_owned()
    })
}

fn menu(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<MenuItems> {
    view.read_with(cx, |this, cx| {
        this.assist.read(cx).menu.as_ref().map(|m| m.items.clone())
    })
}

fn slash_labels(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<&'static str> {
    match menu(view, cx) {
        Some(MenuItems::Slash(items)) => items.iter().map(|i| i.label).collect(),
        other => panic!("{other:?}"),
    }
}

/// E26、T35：觸發、過濾、選取、取消、復原。
#[gpui_kit::test]
fn e26_slash_menu(cx: &mut TestAppContext) {
    let fixture = Fixture::new("slash");
    let (view, cx) = open(&fixture, cx);
    set(&view, "前文\n‸", cx);

    cx.simulate_input("/");
    cx.run_until_parked();
    assert_eq!(slash_labels(&view, cx).len(), 18);
    cx.simulate_input("清單");
    cx.run_until_parked();
    assert_eq!(
        slash_labels(&view, cx),
        ["項目清單", "編號清單", "待辦清單"]
    );
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "前文\n1. ");
    assert!(menu(&view, cx).is_none());

    // 復原一步回到選取前
    cx.simulate_keystrokes("ctrl-z");
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "前文\n/清單");

    // 不相符就關閉，文字保留
    set(&view, "‸", cx);
    cx.simulate_input("/zz");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_none());
    assert_eq!(text(&view, cx), "/zz");

    // Esc 關閉後同一個 / 繼續打字不再開啟
    set(&view, "‸", cx);
    cx.simulate_input("/");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_none());
    cx.simulate_input("表");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_none());
    assert_eq!(text(&view, cx), "/表");
    // 新的 / 會再開
    cx.simulate_input(" /");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_some());

    // 程式碼區塊、網址中間不觸發
    set(&view, "```\n‸\n```", cx);
    cx.simulate_input("/");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_none());
    set(&view, "https:‸", cx);
    cx.simulate_input("//");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_none());
}

/// T35：輸入法組字中按 Enter／Tab／Esc 不選取、不關閉選單。
#[gpui_kit::test]
fn e26_composition_does_not_confirm(cx: &mut TestAppContext) {
    let fixture = Fixture::new("ime");
    let (view, cx) = open(&fixture, cx);
    set(&view, "‸", cx);
    cx.simulate_input("/");
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        this.editor.update(cx, |editor, cx| {
            editor.replace_and_mark_text_in_range(None, "ㄅ", None, window, cx);
        });
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |this, cx| this.editor.read(cx).is_composing()));
    let before = menu(&view, cx);
    assert!(before.is_some(), "組字中不更新選單");
    for key in ["enter", "tab", "escape"] {
        cx.simulate_keystrokes(key);
        cx.run_until_parked();
        assert!(!text(&view, cx).contains('#'), "{key}：組字中不得套用項目");
    }
}

/// E27、T35：`[[` 依檔名與標題列出筆記，同名帶路徑。
#[gpui_kit::test]
fn e27_wiki_completion(cx: &mut TestAppContext) {
    let fixture = Fixture::new("wiki");
    let (view, cx) = open(&fixture, cx);
    set(&view, "見 ‸", cx);
    cx.simulate_input("[[乙");
    cx.run_until_parked();
    match menu(&view, cx) {
        Some(MenuItems::Wiki(items)) => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].path, "sub/b.md", "front matter 標題相符");
        }
        other => panic!("{other:?}"),
    }
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let value = text(&view, cx);
    assert!(value.starts_with("見 [[b]]"), "{value:?}");
    assert!(!value.contains("]]]"), "{value:?}");

    // 同名時帶路徑
    set(&view, "‸", cx);
    cx.simulate_input("[[會議");
    cx.run_until_parked();
    let targets = match menu(&view, cx) {
        Some(MenuItems::Wiki(items)) => items.into_iter().map(|i| i.target).collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    assert_eq!(targets, ["會議", "sub/會議"]);
    cx.simulate_keystrokes("down tab");
    cx.run_until_parked();
    assert!(text(&view, cx).starts_with("[[sub/會議]]"));

    // Esc：文字保留
    set(&view, "‸", cx);
    cx.simulate_input("[[a");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_some());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(menu(&view, cx).is_none());
    assert!(text(&view, cx).starts_with("[[a"));
}

/// E28、T35：Tab 跳格、最後一格新增一列、Shift+Tab、增刪列欄、復原；表格外 Tab 不變。
#[gpui_kit::test]
fn e28_table_tab_and_operations(cx: &mut TestAppContext) {
    let fixture = Fixture::new("table");
    let (view, cx) = open(&fixture, cx);
    let table = "| 名稱 | 值 |\n| --- | --- |\n| 甲‸ | 1 |\n\n後";
    set(&view, table, cx);
    assert!(view.read_with(cx, |this, cx| this.assist.read(cx).in_table));

    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(selected(&view, cx), "1");
    assert_eq!(text(&view, cx), table.replace('‸', ""), "只跳格不重排");

    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    assert_eq!(selected(&view, cx), "甲");

    cx.simulate_keystrokes("tab tab");
    cx.run_until_parked();
    assert_eq!(
        text(&view, cx),
        "| 名稱 | 值  |\n| ---- | --- |\n| 甲   | 1   |\n|      |     |\n\n後"
    );
    cx.simulate_input("乙");
    cx.run_until_parked();
    assert!(text(&view, cx).contains("| 乙"));

    cx.simulate_keystrokes("ctrl-z ctrl-z");
    cx.run_until_parked();
    assert_eq!(
        text(&view, cx),
        table.replace('‸', ""),
        "復原回到新增列之前"
    );

    // 工具列操作
    set(&view, table, cx);
    view.update_in(cx, |this, window, cx| {
        this.assist.update(cx, |assist, cx| {
            assert!(assist.table_op(mokura_core::assist::TableOp::DeleteColumn, window, cx));
        });
    });
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "| 值  |\n| --- |\n| 1   |\n\n後");

    // 表格外 Tab 照舊
    set(&view, "文字‸", cx);
    assert!(!view.read_with(cx, |this, cx| this.assist.read(cx).in_table));
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_ne!(text(&view, cx), "文字", "表格外的 Tab 交給編輯器");
}

/// E29、T36：`/` 選單的提示區塊
#[gpui_kit::test]
fn e29_slash_alert(cx: &mut TestAppContext) {
    let fixture = Fixture::new("alert");
    let (view, cx) = open(&fixture, cx);
    set(&view, "上\n‸", cx);
    cx.simulate_input("/提示區塊");
    cx.run_until_parked();
    assert_eq!(
        slash_labels(&view, cx),
        [
            "提示區塊：註記",
            "提示區塊：提示",
            "提示區塊：重要",
            "提示區塊：警告",
            "提示區塊：危險"
        ]
    );
    cx.simulate_keystrokes("down down down enter");
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "上\n> [!WARNING]\n> ");
    cx.simulate_input("小心");
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "上\n> [!WARNING]\n> 小心");
}

fn caret(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    view.read_with(cx, |this, cx| this.editor.read(cx).cursor())
}

/// 讀捲動位置。測試視窗只在按鍵時繪製：先畫一次讓編輯區排版到新游標，
/// 等打字機置中的計時器，再畫一次讓捲動生效。
fn scroll_y(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> f64 {
    cx.simulate_keystrokes("f13");
    cx.executor().advance_clock(crate::focus::CENTER_DELAY * 2);
    cx.run_until_parked();
    cx.simulate_keystrokes("f13");
    cx.run_until_parked();
    view.read_with(cx, |this, cx| this.editor.read(cx).scroll_y_f64())
}

/// E30、T37：專注模式收起側欄、關閉後恢復；不改內容、游標與復原；重開後保留。
#[gpui_kit::test]
fn e30_focus_mode(cx: &mut TestAppContext) {
    let fixture = Fixture::new("focus");
    let config = fixture.0.with_extension("config.json");
    let _ = fs::remove_file(&config);
    let (view, cx) = open_with(&fixture, Some(config.clone()), cx);
    set(&view, "甲\n\n乙‸\n丙\n\n丁", cx);
    cx.simulate_input("字");
    cx.run_until_parked();
    let before = text(&view, cx);
    let at = caret(&view, cx);
    assert!(view.read_with(cx, |this, _| this.sidebar_open));

    view.update_in(cx, crate::focus::toggle_focus);
    cx.run_until_parked();
    view.read_with(cx, |this, cx| {
        assert!(!this.sidebar_open, "收起側欄");
        assert!(this.assist.read(cx).writing.focus);
    });
    assert_eq!(text(&view, cx), before, "內容不變");
    assert_eq!(caret(&view, cx), at, "游標不變");
    cx.simulate_keystrokes("up down");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-z");
    cx.run_until_parked();
    assert_eq!(text(&view, cx), "甲\n\n乙\n丙\n\n丁", "復原照常");
    cx.simulate_keystrokes("ctrl-y");
    cx.run_until_parked();

    let saved = crate::config::Config::load(&config);
    assert!(saved.focus_mode && !saved.typewriter_mode);

    view.update_in(cx, crate::focus::toggle_focus);
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |this, _| this.sidebar_open),
        "關閉後恢復側欄"
    );
    assert!(!crate::config::Config::load(&config).focus_mode);
    let _ = fs::remove_file(&config);
}

/// T37：重開後保留選擇
#[gpui_kit::test]
fn e30_modes_are_remembered(cx: &mut TestAppContext) {
    let fixture = Fixture::new("remember");
    let config = fixture.0.with_extension("config.json");
    let saved = crate::config::Config {
        focus_mode: true,
        typewriter_mode: true,
        ..Default::default()
    };
    saved.save(&config).unwrap();
    let (view, cx) = open_with(&fixture, Some(config.clone()), cx);
    view.read_with(cx, |this, cx| {
        let writing = &this.assist.read(cx).writing;
        assert!(writing.focus && writing.typewriter);
        assert!(!this.sidebar_open, "專注模式啟動時收起側欄");
    });
    let _ = fs::remove_file(&config);
}

/// 游標行中心到編輯區中線的距離（以行數計）
fn off_center(view: &Entity<Workspace>, cx: &mut VisualTestContext) -> f32 {
    let _ = scroll_y(view, cx);
    view.read_with(cx, |this, cx| {
        let editor = this.editor.read(cx);
        let cursor = editor.cursor();
        let caret = editor.range_to_bounds(&(cursor..cursor)).unwrap();
        let view = editor.input_bounds();
        f32::from(caret.center().y - view.center().y).abs() / f32::from(caret.size.height)
    })
}

/// E30、T37：打字機模式把游標行捲到中段；組字中不捲動；檔案內容不變。
#[gpui_kit::test]
fn e30_typewriter_mode(cx: &mut TestAppContext) {
    let fixture = Fixture::new("typewriter");
    let (view, cx) = open(&fixture, cx);
    let long: String = (0..300).map(|i| format!("第 {i} 行\n")).collect();
    let marked = format!("{}‸{}", &long[..long.len() / 2], &long[long.len() / 2..]);
    set(&view, &marked, cx);
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let off = off_center(&view, cx);
    assert!(off > 3.0, "關閉時游標停在畫面邊緣：{off}");

    view.update_in(cx, crate::focus::toggle_typewriter);
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    let on = off_center(&view, cx);
    assert!(on < 1.0, "開啟後游標行在中段：{on}");
    assert_eq!(text(&view, cx), long, "內容不變");

    // 組字中不捲動
    let before = scroll_y(&view, cx);
    view.update_in(cx, |this, window, cx| {
        this.editor.update(cx, |editor, cx| {
            editor.replace_and_mark_text_in_range(None, "ㄅ", None, window, cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(scroll_y(&view, cx), before, "組字中畫面不跳動");
}
