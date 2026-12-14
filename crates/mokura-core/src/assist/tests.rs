//! E26–E28、T35 的文字運算。游標用 `‸`、選取用 `⟨⟩` 標示（表格本身含 `|`）。

use std::path::{Path, PathBuf};

use super::*;
use crate::links;

fn parse(marked: &str) -> (String, Range<usize>) {
    if let Some(at) = marked.find('‸') {
        return (marked.replacen('‸', "", 1), at..at);
    }
    let from = marked.find('⟨').expect("需要 ‸ 或 ⟨⟩");
    let to = marked.find('⟩').unwrap() - '⟨'.len_utf8();
    (marked.replace(['⟨', '⟩'], ""), from..to)
}

fn show(mut text: String, edit: &Edit) -> String {
    text.replace_range(edit.range.clone(), &edit.insert);
    let selection = &edit.selection;
    if selection.is_empty() {
        text.insert(selection.start, '‸');
    } else {
        text.insert(selection.end, '⟩');
        text.insert(selection.start, '⟨');
    }
    text
}

fn table(op: TableOp, marked: &str) -> Option<String> {
    let (text, selection) = parse(marked);
    table_edit(&text, selection, op).map(|edit| show(text, &edit))
}

#[test]
fn 不觸發的範圍() {
    let text =
        "---\ntitle: a/b\n---\n文 `co/de` 尾\n```\nx /y\n```\n~~~~\n|a|\n~~~~\n後 `未收尾 /\n";
    let at = |needle: &str| text.find(needle).unwrap() + 1;
    assert!(is_protected(text, at("a/b")), "front matter");
    assert!(is_protected(text, at("o/de")), "行內程式碼");
    assert!(!is_protected(text, at(" 尾")), "行內程式碼之後");
    assert!(is_protected(text, at("/y")), "圍欄內");
    assert!(is_protected(text, text.find("```").unwrap() + 1), "圍欄行");
    assert!(is_protected(text, at("|a|")), "~~~~ 圍欄內");
    assert!(
        !is_protected(text, text.find("未收尾 /").unwrap() + "未收尾 ".len()),
        "沒有收尾的反引號"
    );
    // 沒有 front matter、有 BOM
    assert!(!is_protected("\u{feff}a /", 5));
}

#[test]
fn e26_slash_trigger() {
    let trigger = |marked: &str| {
        let (text, selection) = parse(marked);
        slash_trigger(&text, selection.start).map(|t| (t.start, t.query))
    };
    assert_eq!(trigger("/‸"), Some((0, String::new())));
    assert_eq!(trigger("甲 /表‸"), Some((4, "表".into())));
    assert_eq!(trigger("- /h‸"), Some((2, "h".into())));
    assert_eq!(trigger("前\r\n/tab‸\r\n後"), Some((5, "tab".into())));
    // 全形空白後也可以
    assert_eq!(trigger("字\u{3000}/‸"), Some((6, String::new())));
    assert_eq!(trigger("https://a/b‸"), None, "網址中間");
    assert_eq!(trigger("見 docs/a‸"), None, "路徑中間");
    assert_eq!(trigger("/a b‸"), None, "過濾字有空白");
    assert_eq!(trigger("/usr/‸"), None, "第二個 /");
    assert_eq!(trigger("`a /‸`"), None, "行內程式碼");
    assert_eq!(trigger("```\n/‸\n```"), None, "程式碼區塊");
    assert_eq!(trigger("---\nk: /‸\n---\n"), None, "front matter");
    assert_eq!(
        trigger("/一二三四五六七八九十一二三四五六七‸"),
        None,
        "太長"
    );
}

#[test]
fn e26_slash_items_follow_toolbar_order() {
    let labels: Vec<_> = slash_items("").iter().map(|i| i.label).collect();
    assert_eq!(
        labels,
        [
            "標題",
            "粗體",
            "斜體",
            "刪除線",
            "項目清單",
            "編號清單",
            "待辦清單",
            "引言",
            "行內程式碼",
            "程式碼區塊",
            "連結",
            "表格",
            "分隔線",
            "提示區塊：註記",
            "提示區塊：提示",
            "提示區塊：重要",
            "提示區塊：警告",
            "提示區塊：危險",
        ]
    );
    let kinds = |q: &str| -> Vec<FormatKind> {
        slash_items(q)
            .iter()
            .filter_map(|i| match i.action {
                SlashAction::Format(kind) => Some(kind),
                SlashAction::Alert(_) => None,
            })
            .collect()
    };
    assert_eq!(kinds("表"), [FormatKind::Table]);
    assert_eq!(
        kinds("清單"),
        [FormatKind::Bullet, FormatKind::Ordered, FormatKind::Task]
    );
    assert_eq!(kinds("TAB"), [FormatKind::Table]);
    assert_eq!(kinds("程式碼"), [FormatKind::Code, FormatKind::CodeBlock]);
    assert!(kinds("zz").is_empty(), "不相符時選單關閉");
    assert!(slash_items("zz").is_empty());
    assert_eq!(slash_items("提示區塊").len(), 5);
    assert_eq!(slash_items("callout").len(), 5);
    assert_eq!(slash_items("warn")[0].action, SlashAction::Alert("WARNING"));
}

/// E29：類型與中文名稱和預覽的 `render::ALERTS` 一致
#[test]
fn e29_alert_items_match_render() {
    let alerts: Vec<_> = SLASH_ITEMS
        .iter()
        .filter_map(|item| match item.action {
            SlashAction::Alert(name) => Some((name.to_lowercase(), item.label)),
            SlashAction::Format(_) => None,
        })
        .collect();
    assert_eq!(alerts.len(), crate::render::ALERTS.len());
    for ((name, label), (kind, title)) in alerts.iter().zip(crate::render::ALERTS) {
        assert_eq!(name, kind);
        assert_eq!(*label, format!("提示區塊：{title}"));
    }
}

#[test]
fn e29_slash_alert() {
    let run = |name: &'static str, marked: &str| {
        let (text, selection) = parse(marked);
        let trigger = slash_trigger(&text, selection.start).unwrap();
        let edit = slash_apply(
            &text,
            trigger.start..selection.start,
            SlashAction::Alert(name),
        );
        show(text, &edit)
    };
    assert_eq!(run("NOTE", "/‸"), "> [!NOTE]\n> ‸");
    assert_eq!(run("TIP", "上\n/tip‸\n下"), "上\n> [!TIP]\n> ‸\n下");
    assert_eq!(run("WARNING", "小心 /warn‸火"), "> [!WARNING]\n> 小心 ‸火");
    assert_eq!(
        run("CAUTION", "a\r\n/‸\r\nb"),
        "a\r\n> [!CAUTION]\r\n> ‸\r\nb",
        "CRLF 不變"
    );
}

/// E30：專注模式的段落
#[test]
fn e30_paragraph_at() {
    let text = "標題\n\n第一行\n第二行\n\n尾";
    let at = |needle: &str| text.find(needle).unwrap();
    assert_eq!(&text[paragraph_at(text, at("二"))], "第一行\n第二行");
    assert_eq!(&text[paragraph_at(text, at("第一"))], "第一行\n第二行");
    assert_eq!(&text[paragraph_at(text, 0)], "標題");
    assert_eq!(&text[paragraph_at(text, text.len())], "尾");
    assert_eq!(paragraph_at(text, at("\n\n第") + 1), 7..7, "空白行");
    let crlf = "a\r\nb\r\n\r\nc";
    assert_eq!(&crlf[paragraph_at(crlf, 0)], "a\r\nb");
}

#[test]
fn e26_slash_apply() {
    let run = |kind: FormatKind, marked: &str| {
        let (text, selection) = parse(marked);
        let trigger = slash_trigger(&text, selection.start).unwrap();
        let edit = slash_apply(
            &text,
            trigger.start..selection.start,
            SlashAction::Format(kind),
        );
        show(text, &edit)
    };
    use FormatKind::*;
    assert_eq!(run(Heading, "前 /標‸"), "# 前 ‸");
    assert_eq!(run(Heading, "/‸"), "# ‸");
    assert_eq!(run(Bold, "甲 /b‸乙"), "甲 **‸**乙");
    assert_eq!(run(Bullet, "上\n/‸\n下"), "上\n- ‸\n下");
    assert_eq!(run(Link, "看 /link‸"), "看 [⟨連結文字⟩](https://)");
    assert_eq!(run(CodeBlock, "/‸"), "```\n‸\n```");
    assert_eq!(
        run(Table, "字 /表格‸"),
        "字 \n\n| ⟨欄位⟩ | 欄位 |\n| --- | --- |\n|      |      |"
    );
    assert_eq!(
        run(Table, "/table‸"),
        "| ⟨欄位⟩ | 欄位 |\n| --- | --- |\n|      |      |"
    );
    // CRLF 不變
    assert_eq!(run(Rule, "a\r\n/hr‸\r\nb"), "a\r\n\r\n---‸\r\nb");
    assert_eq!(run(Quote, "a\r\n/‸\r\nb"), "a\r\n> ‸\r\nb");
}

fn note(path: &str, title: &str) -> NoteEntry {
    NoteEntry {
        path: path.into(),
        title: title.into(),
    }
}

#[test]
fn e27_wiki_trigger() {
    let trigger = |marked: &str| {
        let (text, selection) = parse(marked);
        wiki_trigger(&text, selection.start).map(|t| (t.start, t.query))
    };
    assert_eq!(trigger("見 [[會‸"), Some((4, "會".into())));
    assert_eq!(trigger("![[‸"), Some((1, String::new())));
    assert_eq!(trigger("[[a]] ‸"), None);
    assert_eq!(trigger("[[a|b‸"), None);
    assert_eq!(trigger("`[[a‸`"), None, "行內程式碼");
    assert_eq!(trigger("```\n[[‸\n```"), None, "程式碼區塊");
    assert_eq!(trigger("---\na: [[‸\n---\n"), None, "front matter");
}

#[test]
fn e27_candidates_resolve_to_the_chosen_note() {
    let notes = [
        note("a.md", "甲"),
        note("sub/a.md", "子甲"),
        note("sub/會議紀錄.md", "週會"),
        note("deep/x/A.md", "大寫"),
        note("x#y.md", "井號"),
        note("圖.png", "不是筆記"),
    ];
    let all = wiki_candidates(&notes, "", 20);
    let paths: Vec<_> = all.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(
        paths,
        ["a.md", "sub/a.md", "sub/會議紀錄.md", "deep/x/A.md"],
        "依深度與路徑排序；# 與非 .md 不列"
    );
    let targets: Vec<_> = all.iter().map(|c| c.target.as_str()).collect();
    assert_eq!(targets, ["a", "sub/a", "會議紀錄", "deep/x/A"]);

    // 插入的目標必須解析回同一篇（links::resolve_wiki）
    let root = Path::new("C:/vault");
    let files: Vec<PathBuf> = notes.iter().map(|n| root.join(&n.path)).collect();
    for candidate in &all {
        let found = links::resolve_wiki(&files, root, &candidate.target);
        assert_eq!(found, Some(&root.join(&candidate.path)), "{candidate:?}");
    }

    let first = |q: &str| {
        wiki_candidates(&notes, q, 20)
            .first()
            .map(|c| c.path.clone())
    };
    assert_eq!(first("會").as_deref(), Some("sub/會議紀錄.md"), "檔名");
    assert_eq!(first("週").as_deref(), Some("sub/會議紀錄.md"), "標題");
    assert_eq!(
        first("SUB/").as_deref(),
        Some("sub/a.md"),
        "路徑、不分大小寫"
    );
    assert!(wiki_candidates(&notes, "沒有", 20).is_empty());
    assert_eq!(wiki_candidates(&notes, "", 2).len(), 2);
}

#[test]
fn e27_wiki_apply() {
    let run = |marked: &str, target: &str| {
        let (text, selection) = parse(marked);
        let trigger = wiki_trigger(&text, selection.start).unwrap();
        show(
            text.clone(),
            &wiki_apply(&text, trigger.start, selection.start, target),
        )
    };
    assert_eq!(run("見 [[會‸ 後", "會議紀錄"), "見 [[會議紀錄]]‸ 後");
    assert_eq!(
        run("見 [[會‸]]", "會議紀錄"),
        "見 [[會議紀錄]]‸",
        "自動補上的 ]]"
    );
    assert_eq!(run("a\r\n[[s‸\r\nb", "sub/a"), "a\r\n[[sub/a]]‸\r\nb");
    assert_eq!(run("[[會‸]", "會議紀錄"), "[[會議紀錄]]‸");
    assert_eq!(run("[[會‸]]]", "會議紀錄"), "[[會議紀錄]]‸]");
}

#[test]
fn e28_display_width() {
    assert_eq!(display_width("abc"), 3);
    assert_eq!(display_width("中文"), 4);
    // 半形片假名一格、全形英數兩格
    assert_eq!(display_width("ｶ全形Ａ"), 7);
    assert_eq!(display_width("한글"), 4);
    assert_eq!(display_width("e\u{301}"), 1);
}

#[test]
fn e28_tab_moves_between_cells_without_reformatting() {
    let source = "前\n| 名稱 | 值 |\n|--|:-:|\n| 甲‸ | 1 |\n| 乙 |  |\n後";
    // 只移動游標，不改任何文字
    let (text, selection) = parse(source);
    let edit = table_edit(&text, selection, TableOp::NextCell).unwrap();
    assert!(edit.insert.is_empty() && edit.range.is_empty());
    assert_eq!(
        table(TableOp::NextCell, source).unwrap(),
        "前\n| 名稱 | 值 |\n|--|:-:|\n| 甲 | ⟨1⟩ |\n| 乙 |  |\n後"
    );
    assert_eq!(
        table(TableOp::NextCell, "| 名稱 | 值‸ |\n|--|:-:|\n| 甲 | 1 |").unwrap(),
        "| 名稱 | 值 |\n|--|:-:|\n| ⟨甲⟩ | 1 |",
        "標題列最後一格跳過分隔列"
    );
    assert_eq!(
        table(
            TableOp::NextCell,
            "| 名稱 | 值 |\n|--|:-:|\n| 甲 | 1‸ |\n| 乙 |  |"
        )
        .unwrap(),
        "| 名稱 | 值 |\n|--|:-:|\n| 甲 | 1 |\n| ⟨乙⟩ |  |"
    );
    assert_eq!(
        table(
            TableOp::PreviousCell,
            "| 名稱 | 值 |\n|--|:-:|\n| 甲‸ | 1 |"
        )
        .unwrap(),
        "| 名稱 | ⟨值⟩ |\n|--|:-:|\n| 甲 | 1 |"
    );
    assert_eq!(
        table(TableOp::PreviousCell, "| 名‸稱 | 值 |\n|--|:-:|").unwrap(),
        "| ⟨名稱⟩ | 值 |\n|--|:-:|",
        "第一格停在原處"
    );
    assert_eq!(
        table(TableOp::NextCell, "| 名稱 | 值 |\n|-‸-|:-:|\n| 甲 | 1 |").unwrap(),
        "| 名稱 | 值 |\n|--|:-:|\n| ⟨甲⟩ | 1 |",
        "分隔列上"
    );
}

#[test]
fn e28_last_cell_adds_a_row_and_aligns() {
    assert_eq!(
        table(
            TableOp::NextCell,
            "前\n| 名稱 | 值 |\n|--|:-:|\n| 甲 | 1‸ |\n後"
        )
        .unwrap(),
        "前\n| 名稱 | 值  |\n| ---- | :-: |\n| 甲   |  1  |\n| ‸     |     |\n後"
    );
}

#[test]
fn e28_crlf_escaped_pipe_and_alignment_colons() {
    let source = "前\r\n|a|b|c|\r\n|:--|--:|---|\r\n| x \\| y | 中文‸ | z |\r\n後\r\n";
    assert_eq!(
        table(TableOp::Align, source).unwrap(),
        "前\r\n| a      |    b | c   |\r\n| :----- | ---: | --- |\r\n| x \\| y | ⟨中文⟩ | z   |\r\n後\r\n"
    );
}

#[test]
fn e28_rows_and_columns() {
    let source = "| 甲 | 乙 |\n| --- | --- |\n| 1‸ | 2 |\n| 3 | 4 |";
    assert_eq!(
        table(TableOp::InsertRowBelow, source).unwrap(),
        "| 甲  | 乙  |\n| --- | --- |\n| 1   | 2   |\n| ‸    |     |\n| 3   | 4   |"
    );
    assert_eq!(
        table(TableOp::DeleteRow, source).unwrap(),
        "| 甲  | 乙  |\n| --- | --- |\n| ⟨3⟩   | 4   |"
    );
    assert_eq!(
        table(TableOp::InsertColumnRight, source).unwrap(),
        "| 甲  |     | 乙  |\n| --- | --- | --- |\n| 1   | ‸    | 2   |\n| 3   |     | 4   |"
    );
    assert_eq!(
        table(TableOp::DeleteColumn, source).unwrap(),
        "| 乙  |\n| --- |\n| ⟨2⟩   |\n| 4   |"
    );
    // 標題列與分隔列不能刪；只剩一欄不能刪欄
    assert_eq!(table(TableOp::DeleteRow, "| 甲‸ |\n| --- |\n| 1 |"), None);
    assert_eq!(
        table(TableOp::DeleteColumn, "| 甲‸ |\n| --- |\n| 1 |"),
        None
    );
    // 標題列上新增列：成為第一個內容列
    assert_eq!(
        table(TableOp::InsertRowBelow, "| 甲‸ |\n| --- |\n| 1 |").unwrap(),
        "| 甲  |\n| --- |\n| ‸    |\n| 1   |"
    );
}

#[test]
fn e28_rows_without_outer_pipes_and_short_rows() {
    assert_eq!(
        table(TableOp::Align, "a | b‸\n--|--\n1 |\n").unwrap(),
        "| a   | ⟨b⟩   |\n| --- | --- |\n| 1   |     |\n"
    );
    // 跳到格數不夠的列時補齊
    assert_eq!(
        table(TableOp::NextCell, "| a | b |\n|---|---|\n| 1‸ |").unwrap(),
        "| a   | b   |\n| --- | --- |\n| 1   | ‸    |"
    );
}

#[test]
fn e28_outside_tables_keeps_tab() {
    for source in [
        "普通文字‸",
        "a | b‸",
        "```\n| a | b |\n|---|---|\n| 1‸ | 2 |\n```",
        "---\nk: |‸\n---\n",
        "| a | b |\n|---|---|\n\n| 1‸ | 2 |",
    ] {
        for op in [TableOp::NextCell, TableOp::PreviousCell, TableOp::Align] {
            assert_eq!(table(op, source), None, "{source:?}");
        }
    }
    assert!(in_table("| a |\n|---|\n| 1 |", 2));
    assert!(!in_table("| a |\n| b |", 2));
}

#[test]
fn e28_only_the_current_table_changes() {
    let source = "| a |\n|---|\n| 1 |\n\n文字\n\n| b |\n|---|\n| 2‸ |\n";
    let (text, selection) = parse(source);
    let edit = table_edit(&text, selection, TableOp::Align).unwrap();
    assert_eq!(&text[..edit.range.start], "| a |\n|---|\n| 1 |\n\n文字\n\n");
    assert_eq!(&text[edit.range.end..], "\n");
}
