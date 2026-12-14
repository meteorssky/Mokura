// E30 專注模式與打字機模式（T37）。

import { EditorState } from "@codemirror/state";
import { describe, expect, test } from "vitest";
import { paragraphAt, shouldCenter } from "./focus";

const slice = (text: string, pos: number) => {
  const { from, to } = paragraphAt(text, pos);
  return text.slice(from, to);
};

describe("E30：專注模式的段落", () => {
  test("游標行連同相鄰的非空白行（與 mokura-core 的 paragraph_at 相同）", () => {
    const text = "標題\n\n第一行\n第二行\n\n下一段";
    expect(slice(text, text.indexOf("第二行") + 1)).toBe("第一行\n第二行");
    expect(slice(text, 0)).toBe("標題");
    expect(slice(text, text.indexOf("下一段"))).toBe("下一段");
    // 空白行只保留那一行
    expect(paragraphAt(text, 3)).toEqual({ from: 3, to: 3 });
  });

  test("CRLF 不把 \\r 算進段落", () => {
    const text = "甲\r\n乙\r\n\r\n丙";
    expect(slice(text, 0)).toBe("甲\r\n乙");
    expect(slice(text, text.length)).toBe("丙");
  });
});

describe("E30：打字機模式的捲動時機", () => {
  const state = EditorState.create({ doc: "一\n二\n三" });

  test("移動游標與輸入時置中", () => {
    expect(shouldCenter(state.update({ selection: { anchor: 3 } }))).toBe(true);
    expect(shouldCenter(state.update({ changes: { from: 0, insert: "x" }, userEvent: "input.type" }))).toBe(true);
  });

  test("組字、滑鼠點選、選取範圍與無關交易不捲動", () => {
    expect(shouldCenter(state.update({ changes: { from: 0, insert: "ㄓ" }, userEvent: "input.type.compose" }))).toBe(false);
    expect(shouldCenter(state.update({ selection: { anchor: 3 }, userEvent: "select.pointer" }))).toBe(false);
    expect(shouldCenter(state.update({ selection: { anchor: 0, head: 3 } }))).toBe(false);
    expect(shouldCenter(state.update({}))).toBe(false);
  });
});
