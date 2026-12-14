import { describe, expect, test } from "vitest";
import { format, type FormatKind } from "./format";

// 選取範圍用 ⟨⟩ 標示，游標用 |；案例與 mokura-core 的 format.rs 相同
function run(kind: FormatKind, marked: string): string {
  let from = marked.indexOf("|");
  let to = from;
  let text = marked.replace("|", "");
  if (from < 0) {
    from = marked.indexOf("⟨");
    to = marked.indexOf("⟩") - 1;
    text = marked.replace("⟨", "").replace("⟩", "");
  }
  const edit = format(kind, text, from, to);
  const out = text.slice(0, edit.from) + edit.insert + text.slice(edit.to);
  return edit.anchor === edit.head
    ? `${out.slice(0, edit.anchor)}|${out.slice(edit.anchor)}`
    : `${out.slice(0, edit.anchor)}⟨${out.slice(edit.anchor, edit.head)}⟩${out.slice(edit.head)}`;
}

const CASES: [FormatKind, string, string][] = [
  ["bold", "一⟨二⟩三", "一**⟨二⟩**三"],
  ["bold", "一**⟨二⟩**三", "一⟨二⟩三"],
  ["bold", "⟨**二**⟩", "⟨二⟩"],
  ["bold", "一|", "一**|**"],
  ["bold", "⟨字 ⟩後", "**⟨字⟩** 後"],
  ["italic", "**⟨字⟩**", "***⟨字⟩***"],
  ["italic", "***⟨字⟩***", "**⟨字⟩**"],
  ["strike", "⟨字⟩", "~~⟨字⟩~~"],
  ["code", "`⟨x⟩`", "⟨x⟩"],
  ["heading", "標|題", "# 標|題"],
  ["heading", "# 標|題", "## 標|題"],
  ["heading", "### 標|題", "標|題"],
  ["bullet", "|", "- |"],
  ["bullet", "⟨甲\n\n乙⟩", "⟨- 甲\n\n- 乙⟩"],
  ["bullet", "⟨- 甲\n- 乙⟩", "⟨甲\n乙⟩"],
  ["ordered", "⟨- 甲\n- 乙⟩", "⟨1. 甲\n2. 乙⟩"],
  ["task", "  - 甲|", "  - [ ] 甲|"],
  ["task", "- [x] 甲|", "甲|"],
  ["quote", "⟨甲\n乙⟩", "⟨> 甲\n> 乙⟩"],
  ["quote", "> 甲|", "甲|"],
  ["codeblock", "前\n甲|\n後", "前\n```\n⟨甲⟩\n```\n後"],
  ["codeblock", "⟨```\n甲\n```⟩", "⟨甲⟩"],
  ["codeblock", "甲|\r\n乙", "```\r\n⟨甲⟩\r\n```\r\n乙"],
  ["link", "|", "[⟨連結文字⟩](https://)"],
  ["link", "⟨官網⟩", "[官網](⟨https://⟩)"],
  ["rule", "字|", "字\n\n---|"],
  ["rule", "字\n|", "字\n\n---|"],
  ["table", "|", "| ⟨欄位⟩ | 欄位 |\n| --- | --- |\n|      |      |"],
];

describe("格式工具列", () => {
  test.each(CASES)("%s：%j", (kind, before, after) => {
    expect(run(kind, before)).toBe(after);
  });
});
