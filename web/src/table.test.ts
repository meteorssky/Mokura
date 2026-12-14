// 表格輔助純函式測試（E28、T35）。
// 選取範圍用 ⟨⟩ 標示，游標用 |，案例設計與格式可由桌面版對照使用。

import { describe, expect, test } from "vitest";
import type { Edit } from "./format";
import {
  displayWidth,
  findTableAt,
  splitRow,
  tableAlign,
  tableDeleteCol,
  tableDeleteRow,
  tableInsertColLeft,
  tableInsertColRight,
  tableInsertRowAbove,
  tableInsertRowBelow,
  tableNextCell,
  tablePrevCell,
  unescapedPipes,
} from "./table";

function parseMarked(marked: string): { text: string; pos: number } {
  const cursor = marked.indexOf("|");
  // 注意：測試標記改用 ⌖ 當游標、⟨⟩ 當選取，避免與 Markdown 表格的 `|` 衝突
  throw new Error(`請使用 runOp 並以 ⌖ 標示游標：${cursor}`);
}

void parseMarked;

/** 以 ⌖ 標示游標（或以 ⟨⟩ 標示選取範圍），執行表格運算並回傳結果標記字串 */
function runOp(op: (text: string, pos: number) => Edit | null, marked: string): string | null {
  let pos = marked.indexOf("⌖");
  let text = marked.replace("⌖", "");
  if (pos < 0) {
    const start = marked.indexOf("⟨");
    const end = marked.indexOf("⟩");
    if (start < 0 || end < 0) throw new Error(`缺少游標標記：${marked}`);
    pos = end - 1;
    text = marked.replace("⟨", "").replace("⟩", "");
  }
  const edit = op(text, pos);
  if (!edit) return null;
  const out = text.slice(0, edit.from) + edit.insert + text.slice(edit.to);
  return edit.anchor === edit.head
    ? `${out.slice(0, edit.anchor)}⌖${out.slice(edit.anchor)}`
    : `${out.slice(0, edit.anchor)}⟨${out.slice(edit.anchor, edit.head)}⟩${out.slice(edit.head)}`;
}

describe("顯示寬度與儲存格拆解（E28）", () => {
  test("中日韓與全形字元算 2，ASCII 算 1，組合記號算 0", () => {
    expect(displayWidth("abc")).toBe(3);
    expect(displayWidth("中文測試")).toBe(8);
    expect(displayWidth("「甲」a1")).toBe(8);
    expect(displayWidth("あいう")).toBe(6);
    expect(displayWidth("한글")).toBe(4);
    expect(displayWidth("e\u0301")).toBe(1);
  });

  test("跳脫管線 \\| 不當分隔，偶數反斜線 \\\\| 仍算分隔", () => {
    expect(unescapedPipes("| a \\| b | c |")).toEqual([0, 9, 13]);
    expect(splitRow("| a \\| b | c |")).toEqual(["a \\| b", "c"]);
    expect(splitRow("| a \\\\| b |")).toEqual(["a \\\\", "b"]);
    expect(splitRow("甲 \\| 乙 | 丙")).toEqual(["甲 \\| 乙", "丙"]);
  });
});

describe("表格跳格與自動加列（E28、T35）", () => {
  test("Tab 在標題與資料列間跳格（略過分隔列），並依中文寬度對齊", () => {
    const t1 = "| 名稱 | 數量⌖ |\n| --- | --- |\n| 蘋果 | 10 |";
    const t2 = runOp(tableNextCell, t1);
    expect(t2).toBe("| 名稱 | 數量 |\n| ---- | ---- |\n| ⟨蘋果⟩ | 10   |");

    const t3 = runOp(tableNextCell, t2!);
    expect(t3).toBe("| 名稱 | 數量 |\n| ---- | ---- |\n| 蘋果 | ⟨10⟩   |");
  });

  test("最後一格按 Tab 自動新增一列並將游標放在新列第一格", () => {
    const before = "| 名稱 | 數量 |\n| ---- | ---- |\n| 蘋果 | 10⌖  |";
    const after = runOp(tableNextCell, before);
    expect(after).toBe("| 名稱 | 數量 |\n| ---- | ---- |\n| 蘋果 | 10   |\n| ⌖     |      |");
  });

  test("只有標題與分隔列時按 Tab 自動補上第一筆資料列", () => {
    const before = "| 甲 | 乙⌖ |\n| --- | --- |";
    const after = runOp(tableNextCell, before);
    expect(after).toBe("| 甲  | 乙  |\n| --- | --- |\n| ⌖    |     |");
  });

  test("Shift+Tab 往回跳格（略過分隔列），第一格時維持在第一格", () => {
    const before = "| 名稱 | 數量 |\n| ---- | ---- |\n| ⌖蘋果 | 10 |";
    const atHeaderEnd = runOp(tablePrevCell, before);
    expect(atHeaderEnd).toBe("| 名稱 | ⟨數量⟩ |\n| ---- | ---- |\n| 蘋果 | 10   |");

    const atFirst = runOp(tablePrevCell, "| ⌖名稱 | 數量 |\n| --- | --- |\n| 蘋果 | 10 |");
    expect(atFirst).toBe("| ⟨名稱⟩ | 數量 |\n| ---- | ---- |\n| 蘋果 | 10   |");
  });

  test("保留欄位對齊冒號（靠左、靠右、置中）與對應填充空白", () => {
    const before = "| 項⌖目 | 數量 | 備註 |\n| :--- | ---: | :---: |\n| 筆 | 5 | ok |";
    const after = runOp(tableNextCell, before);
    expect(after).toBe("| 項目 | ⟨數量⟩ | 備註  |\n| :--- | ---: | :---: |\n| 筆   |    5 |  ok   |");
  });

  test("保留 CRLF 換行格式，且只重排游標所在的表格（E5）", () => {
    const otherTable = "| 他表A | 他表B |\r\n| --- | --- |\r\n| 1 | 2 |";
    const current = "| 本表⌖ | 欄 |\r\n| --- | --- |\r\n| 中文 | 3 |";
    const doc = `${otherTable}\r\n\r\n${current}\r\n`;
    const after = runOp(tableNextCell, doc);
    expect(after).toBe(
      `${otherTable}\r\n\r\n| 本表 | ⟨欄⟩  |\r\n| ---- | --- |\r\n| 中文 | 3   |\r\n`,
    );
  });

  test("儲存格內的跳脫管線 \\| 不會造成錯欄或誤拆", () => {
    const before = "| 表達式 | 說明 |\n| --- | --- |\n| a \\|⌖ b | 邏輯或 |";
    const after = runOp(tableNextCell, before);
    expect(after).toBe("| 表達式 | 說明   |\n| ------ | ------ |\n| a \\| b | ⟨邏輯或⟩ |");
  });

  test("表格外、front matter 與程式碼區塊內不觸發表格操作", () => {
    expect(runOp(tableNextCell, "一般文字⌖\n")).toBeNull();
    expect(runOp(tableNextCell, "---\ntitle: x\n| a |⌖ b |\n| --- | --- |\n---\n")).toBeNull();
    expect(runOp(tableNextCell, "```\n| a |⌖ b |\n| --- | --- |\n```\n")).toBeNull();
    expect(findTableAt("| a |\n| --- |\n\n游標在外", 18)).toBeNull();
  });
});

describe("表格增刪列與欄（E28）", () => {
  test("在下方與上方插入列", () => {
    const base = "| 甲 | 乙 |\n| --- | --- |\n| 1⌖ | 2 |";
    expect(runOp(tableInsertRowBelow, base)).toBe(
      "| 甲  | 乙  |\n| --- | --- |\n| 1   | 2   |\n| ⌖    |     |",
    );
    expect(runOp(tableInsertRowAbove, base)).toBe(
      "| 甲  | 乙  |\n| --- | --- |\n| ⌖    |     |\n| 1   | 2   |",
    );
  });

  test("刪除目前資料列；標題與分隔列不可刪除", () => {
    const body = "| 甲 | 乙 |\n| --- | --- |\n| 1 | 2⌖ |\n| 3 | 4 |";
    expect(runOp(tableDeleteRow, body)).toBe("| 甲  | 乙  |\n| --- | --- |\n| 3   | ⟨4⟩   |");
    expect(runOp(tableDeleteRow, "| 甲⌖ | 乙 |\n| --- | --- |\n| 1 | 2 |")).toBeNull();
    expect(runOp(tableDeleteRow, "| 甲 | 乙 |\n| --⌖- | --- |\n| 1 | 2 |")).toBeNull();
  });

  test("在右側與左側插入欄，並保留既有欄的對齊冒號", () => {
    const base = "| 名稱 | 數量⌖ |\n| :--- | ---: |\n| 筆 | 12 |";
    expect(runOp(tableInsertColRight, base)).toBe(
      "| 名稱 | 數量 | ⌖    |\n| :--- | ---: | --- |\n| 筆   |   12 |     |",
    );
    expect(runOp(tableInsertColLeft, base)).toBe(
      "| 名稱 | ⌖    | 數量 |\n| :--- | --- | ---: |\n| 筆   |     |   12 |",
    );
  });

  test("刪除目前欄；只剩一欄時不可再刪", () => {
    const twoCols = "| 名稱 | 數量⌖ |\n| :--- | ---: |\n| 筆 | 12 |";
    expect(runOp(tableDeleteCol, twoCols)).toBe("| ⟨名稱⟩ |\n| :--- |\n| 筆   |");
    expect(runOp(tableDeleteCol, "| 唯一⌖ |\n| --- |\n| 1 |")).toBeNull();
  });

  test("單純對齊欄寬保留位置與內容", () => {
    const messy = "|中文|a|\n|:---|---:|\n|測試⌖|1234|";
    expect(runOp(tableAlign, messy)).toBe("| 中文 |    a |\n| :--- | ---: |\n| ⟨測試⟩ | 1234 |");
  });
});
