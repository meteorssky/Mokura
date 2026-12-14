// `/` 指令選單（E26）、`[[` 自動完成（E27）與語法脈絡排除（T35）單元測試。

import { CompletionContext } from "@codemirror/autocomplete";
import { markdown } from "@codemirror/lang-markdown";
import { EditorState } from "@codemirror/state";
import { describe, expect, test } from "vitest";
import { frontMatterEnd, inExcludedContext, inInlineCode, isSyntaxExcluded } from "./context";
import {
  ALERT_ITEMS,
  applySlashAlert,
  applySlashFormat,
  applySlashTable,
  filterSlashEntries,
  matchSlash,
  SLASH_ITEMS,
  slashCompletionSource,
} from "./slash";
import { findTableAt, TABLE_ACTIONS } from "./table";
import {
  applyWikilink,
  buildWikiCandidates,
  filterWikiCandidates,
  matchWikilink,
  wikiCompletionSource,
  type WikiNote,
} from "./wikilink";

function atCursor(marked: string): { text: string; pos: number } {
  const pos = marked.lastIndexOf("|");
  if (pos < 0) throw new Error(`缺少 | 游標：${marked}`);
  return { text: marked.slice(0, pos) + marked.slice(pos + 1), pos };
}

function applyMapped(
  text: string,
  changes: { from: number; to: number; insert: string }[],
  anchor: number,
  head: number,
): string {
  // 由後往前套用多段變更
  let out = text;
  for (const ch of [...changes].sort((a, b) => b.from - a.from)) {
    out = out.slice(0, ch.from) + ch.insert + out.slice(ch.to);
  }
  return anchor === head
    ? `${out.slice(0, anchor)}|${out.slice(anchor)}`
    : `${out.slice(0, anchor)}⟨${out.slice(anchor, head)}⟩${out.slice(head)}`;
}

describe("語法脈絡排除（front matter、程式碼區塊、行內程式碼）", () => {
  test("front matter（含 BOM 與 CRLF）內排除，結束後恢復", () => {
    const doc = "\uFEFF---\r\ntitle: /test\r\n---\r\n正文 /ok";
    expect(frontMatterEnd(doc)).toBe("\uFEFF---\r\ntitle: /test\r\n---\r\n".length);
    expect(inExcludedContext(doc, doc.indexOf("/test") + 1)).toBe(true);
    expect(inExcludedContext(doc, doc.indexOf("/ok") + 1)).toBe(false);
  });

  test("分隔線 --- 不會誤判為 front matter", () => {
    const doc = "---\n\n正文 /ok";
    expect(frontMatterEnd(doc)).toBe(0);
    expect(inExcludedContext(doc, doc.indexOf("/ok") + 1)).toBe(false);
  });

  test("fenced code（``` 與 ~~~）內排除，關閉後恢復", () => {
    const doc = "```\n/in-code\n```\n/out\n~~~~\n[[in-tilde]]\n~~~~\n[[out]]";
    expect(inExcludedContext(doc, doc.indexOf("/in-code") + 1)).toBe(true);
    expect(inExcludedContext(doc, doc.indexOf("/out") + 1)).toBe(false);
    expect(inExcludedContext(doc, doc.indexOf("[[in-tilde") + 2)).toBe(true);
    expect(inExcludedContext(doc, doc.indexOf("[[out") + 2)).toBe(false);
  });

  test("行內程式碼反引號區段內排除，結束後恢復，跳脫 \\` 不算區段", () => {
    expect(inInlineCode("`/abc`", 2)).toBe(true);
    expect(inInlineCode("`` ` / ``", 5)).toBe(true);
    expect(inInlineCode("`a` /", 5)).toBe(false);
    expect(inInlineCode("\\` /", 4)).toBe(false);
  });
});

describe("E26：`/` 指令選單", () => {
  test("項目名稱與順序與格式工具列一致", () => {
    expect(SLASH_ITEMS.map((i) => [i.kind, i.label])).toEqual([
      ["heading", "標題"],
      ["bold", "粗體"],
      ["italic", "斜體"],
      ["strike", "刪除線"],
      ["bullet", "項目清單"],
      ["ordered", "編號清單"],
      ["task", "待辦清單"],
      ["quote", "引言"],
      ["code", "行內程式碼"],
      ["codeblock", "程式碼區塊"],
      ["link", "連結"],
      ["table", "表格"],
      ["rule", "分隔線"],
    ]);
  });

  test("行首或空白後打 `/` 觸發；網址、路徑、程式碼與 front matter 內不觸發", () => {
    for (const yes of ["/|", "  /|", "前文 /|", "- /表|", "> /|", "| /|"]) {
      const { text, pos } = atCursor(yes);
      expect(matchSlash(text, pos), yes).not.toBeNull();
    }
    for (const no of [
      "https://|",
      "https://example.com/path|",
      "foo/bar|",
      "/a/b|",
      "\\/",
      "[文字](a/b)|",
      "[文字](a /b|",
      "[[筆記 /b|",
      "---\ntitle: test\n/|",
      "```\n/|",
      "`/|",
    ]) {
      const { text, pos } = atCursor(no.includes("|") ? no : `${no}|`);
      expect(matchSlash(text, pos), no).toBeNull();
    }
  });

  test("過濾與不相符字關閉", () => {
    expect(filterSlashEntries("表", null).map((e) => (e.type === "format" ? e.item.label : ""))).toEqual([
      "表格",
    ]);
    expect(filterSlashEntries("code", null).map((e) => (e.type === "format" ? e.item.kind : ""))).toEqual([
      "code",
      "codeblock",
    ]);
    expect(filterSlashEntries("完全不相符", null)).toEqual([]);
  });

  test("選取後沿用 format() 規則取代 `/` 與過濾字，保留 CRLF", () => {
    const cases: [Parameters<typeof applySlashFormat>[0], string, string][] = [
      ["heading", "/標|", "# |"],
      ["bold", "前文 /粗|", "前文 **|**"],
      ["bullet", "/|", "- |"],
      ["link", "/連|", "[⟨連結文字⟩](https://)"],
      ["table", "/表|", "| ⟨欄位⟩ | 欄位 |\n| --- | --- |\n|      |      |"],
      ["table", "前文 /表 後文", "前文  後文\n\n| ⟨欄位⟩ | 欄位 |\n| --- | --- |\n|      |      |"],
      ["rule", "前文\r\n/分|", "前文\r\n\r\n---|"],
      ["codeblock", "甲 /block|", "```\n⟨甲 ⟩\n```"],
    ];
    for (const [kind, before, expected] of cases) {
      const { text, pos } = atCursor(before.includes("|") ? before : before.replace(" 後文", "| 後文"));
      const m = matchSlash(text, pos)!;
      expect(m, before).not.toBeNull();
      const mapped = applySlashFormat(kind, text, m.from, m.to);
      expect(applyMapped(text, mapped.changes, mapped.anchor, mapped.head)).toBe(expected);
    }
  });

  test("E29：提示區塊五種類型出現在 `/` 選單", () => {
    expect(ALERT_ITEMS.map((item) => [item.name, item.label])).toEqual([
      ["NOTE", "提示區塊：註記"],
      ["TIP", "提示區塊：提示"],
      ["IMPORTANT", "提示區塊：重要"],
      ["WARNING", "提示區塊：警告"],
      ["CAUTION", "提示區塊：危險"],
    ]);
    const alerts = (query: string) =>
      filterSlashEntries(query, null).flatMap((e) => (e.type === "alert" ? [e.item.name] : []));
    expect(alerts("提示區塊")).toEqual(["NOTE", "TIP", "IMPORTANT", "WARNING", "CAUTION"]);
    expect(alerts("callout")).toHaveLength(5);
    expect(alerts("warn")).toEqual(["WARNING"]);
    // 格式項目仍排在前面
    expect(filterSlashEntries("", null)[0]?.type).toBe("format");
  });

  test("E29：套用提示區塊（與桌面版相同）", () => {
    const cases: [(typeof ALERT_ITEMS)[number]["name"], string, string][] = [
      ["NOTE", "/|", "> [!NOTE]\n> |"],
      ["WARNING", "小心 /warn|火", "> [!WARNING]\n> 小心 |火"],
      ["TIP", "上\n/提|\n下", "上\n> [!TIP]\n> |\n下"],
      ["CAUTION", "上\r\n/危|\r\n下", "上\r\n> [!CAUTION]\r\n> |\r\n下"],
    ];
    for (const [name, before, expected] of cases) {
      const { text, pos } = atCursor(before);
      const m = matchSlash(text, pos)!;
      expect(m, before).not.toBeNull();
      const mapped = applySlashAlert(name, text, m.from, m.to);
      expect(applyMapped(text, mapped.changes, mapped.anchor, mapped.head)).toBe(expected);
    }
  });

  test("表格增刪列欄項目只在表格內出現在 `/` 選單", () => {
    expect(filterSlashEntries("", null).some((e) => e.type === "table")).toBe(false);

    const tableText = "| 甲 | 乙 |\n| --- | --- |\n| /下 | 2 |";
    const pos = tableText.indexOf("/下") + 2;
    const m = matchSlash(tableText, pos)!;
    const withoutSlash = tableText.slice(0, m.from) + tableText.slice(m.to);
    const ctx = findTableAt(withoutSlash, m.from);
    expect(ctx).not.toBeNull();
    const entries = filterSlashEntries("下", ctx);
    expect(entries.some((e) => e.type === "table" && e.action.id === "row-below")).toBe(true);

    const rowBelow = TABLE_ACTIONS.find((a) => a.id === "row-below")!;
    const mapped = applySlashTable(rowBelow, tableText, m.from, m.to)!;
    expect(applyMapped(tableText, mapped.changes, mapped.anchor, mapped.head)).toBe(
      "| 甲  | 乙  |\n| --- | --- |\n|     | 2   |\n| |    |     |",
    );
  });
});

describe("E27：`[[` 自動完成", () => {
  const notes: WikiNote[] = [
    { path: "會議.md", title: "週會紀錄" },
    { path: "專案A/筆記.md", title: "筆記" },
    { path: "專案B/筆記.md", title: "專案B 筆記" },
    { path: "設計/2026-01.md", title: "架構定案" },
  ];

  test("依檔名與標題列出與過濾筆記，同名時帶路徑以免指錯", () => {
    const candidates = buildWikiCandidates(notes);
    const byPath = new Map(candidates.map((c) => [c.note.path, c]));
    expect(byPath.get("會議.md")!.target).toBe("會議");
    expect(byPath.get("專案A/筆記.md")!.target).toBe("專案A/筆記");
    expect(byPath.get("專案B/筆記.md")!.target).toBe("專案B/筆記");
    expect(byPath.get("設計/2026-01.md")!.target).toBe("2026-01");

    // 可用標題搜尋
    const byTitle = filterWikiCandidates(notes, "架構定案");
    expect(byTitle.map((c) => c.target)).toEqual(["2026-01"]);

    // 可用檔名搜尋同名筆記
    const dupes = filterWikiCandidates(notes, "筆記");
    expect(dupes.map((c) => c.target)).toEqual(["專案A/筆記", "專案B/筆記"]);

    // 不相符時為空
    expect(filterWikiCandidates(notes, "無此筆記")).toEqual([]);
  });

  test("`[[` 在正文觸發、程式碼與 front matter 內不觸發，選取後處理自動閉合的 `]]`", () => {
    const { text, pos } = atCursor("參考 [[會|]] 後文");
    const m = matchWikilink(text, pos)!;
    expect(m).toEqual({ from: 3, to: 6, query: "會" });

    const edit = applyWikilink(text, m.from, m.to, "會議");
    const out = text.slice(0, edit.from) + edit.insert + text.slice(edit.to);
    expect(out).toBe("參考 [[會議]] 後文");
    expect(edit.anchor).toBe("參考 [[會議]]".length);

    // 沒有預先閉合的 `]]` 時也能正確補全
    const plain = "參考 [[會";
    const editPlain = applyWikilink(plain, 3, 6, "會議");
    expect(plain.slice(0, editPlain.from) + editPlain.insert + plain.slice(editPlain.to)).toBe(
      "參考 [[會議]]",
    );

    // 排除位置
    expect(matchWikilink("`[[會`", 4)).toBeNull();
    expect(matchWikilink("`[[會`", 5)).toBeNull();
    expect(matchWikilink("```\n[[會", 7)).toBeNull();
    expect(matchWikilink("---\ntitle: [[會\n---\n", 13)).toBeNull();
  });

  test("CodeMirror CompletionSource 整合：縮排程式碼與一般正文區分、組字中不觸發", () => {
    const slash = slashCompletionSource(() => false);
    const wiki = wikiCompletionSource(() => notes, () => false);

    // 縮排 4 格的程式碼區塊由 Lezer 語法樹排除
    const indentedCode = EditorState.create({
      doc: "前言\n\n    /",
      extensions: [markdown()],
    });
    expect(isSyntaxExcluded(indentedCode, indentedCode.doc.length)).toBe(true);
    expect(slash(new CompletionContext(indentedCode, indentedCode.doc.length, false))).toBeNull();

    // 一般正文可觸發 `/` 與 `[[`
    const slashState = EditorState.create({ doc: "前言 /表", extensions: [markdown()] });
    const slashRes = slash(new CompletionContext(slashState, slashState.doc.length, false));
    expect(slashRes?.options.map((o) => o.label)).toEqual(["表格"]);

    const wikiState = EditorState.create({ doc: "見 [[架構", extensions: [markdown()] });
    const wikiRes = wiki(new CompletionContext(wikiState, wikiState.doc.length, false));
    expect(wikiRes?.options.map((o) => o.detail)).toEqual(["設計/2026-01.md"]);

    // 組字中一律不觸發
    const composingSlash = slashCompletionSource(() => true);
    const composingWiki = wikiCompletionSource(() => notes, () => true);
    expect(composingSlash(new CompletionContext(slashState, slashState.doc.length, false))).toBeNull();
    expect(composingWiki(new CompletionContext(wikiState, wikiState.doc.length, false))).toBeNull();
  });
});
