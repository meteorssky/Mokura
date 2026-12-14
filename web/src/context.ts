// Markdown 語法脈絡判斷（E26、E27、E28）：front matter、程式碼區塊、行內程式碼、網址與連結。
// 純文字函式與 CodeMirror 語法樹並用，便於單元測試與編輯器共用。

import { syntaxTree } from "@codemirror/language";
import type { EditorState } from "@codemirror/state";

const EXCLUDED_NODES = new Set([
  "FencedCode",
  "CodeBlock",
  "InlineCode",
  "CodeText",
  "CodeMark",
  "URL",
  "Autolink",
]);

/**
 * 計算 front matter 結束位置（與 mokura-core::frontmatter::parse 一致）。
 * 沒有 front matter 時回傳略過 UTF-8 BOM 後的位移。
 */
export function frontMatterEnd(text: string): number {
  const start = text.startsWith("\uFEFF") ? 1 : 0;
  const firstNl = text.indexOf("\n", start);
  const firstEnd = firstNl < 0 ? text.length : firstNl + 1;
  const firstBody = text.slice(start, firstNl < 0 ? text.length : firstNl).replace(/\r$/, "");
  if (firstBody.trimEnd() !== "---") return start;

  let offset = firstEnd;
  while (offset < text.length) {
    const nl = text.indexOf("\n", offset);
    const end = nl < 0 ? text.length : nl + 1;
    const body = text.slice(offset, nl < 0 ? text.length : nl).replace(/\r$/, "").trimEnd();
    if (body === "---" || body === "...") return end;
    offset = end;
  }

  // 沒有結尾時，若第一行是 `鍵:` 則視為未寫完的 front matter（含檔案尾端游標）
  const nextNl = text.indexOf("\n", firstEnd);
  const secondLine = text.slice(firstEnd, nextNl < 0 ? text.length : nextNl).replace(/\r$/, "");
  const colon = secondLine.indexOf(":");
  if (colon > 0 && /^[A-Za-z0-9_-]+$/.test(secondLine.slice(0, colon))) {
    return text.length + 1;
  }
  return start;
}

export interface FenceState {
  char: "`" | "~";
  len: number;
}

/** 檢查單行是否開啟或關閉 fenced code block，回傳更新後的狀態與本行是否屬於 fence */
export function stepFence(
  lineBody: string,
  fence: FenceState | null,
): { next: FenceState | null; inside: boolean } {
  if (fence) {
    const closeMatch = new RegExp(`^ {0,3}${fence.char}{${fence.len},}\\s*$`).test(lineBody);
    return { next: closeMatch ? null : fence, inside: true };
  }
  const openMatch = /^ {0,3}(`{3,}|~{3,})(.*)$/.exec(lineBody);
  if (openMatch) {
    const marker = openMatch[1]!;
    const char = marker[0] as "`" | "~";
    const info = openMatch[2] ?? "";
    if (char === "~" || !info.includes("`")) {
      return { next: { char, len: marker.length }, inside: true };
    }
  }
  return { next: null, inside: false };
}

/** 游標是否位於 fenced code block（含開啟或關閉標記行）內 */
export function inFencedCode(text: string, pos: number, bodyStart = frontMatterEnd(text)): boolean {
  let offset = bodyStart;
  let fence: FenceState | null = null;
  while (offset <= text.length) {
    const nl = text.indexOf("\n", offset);
    const lineBodyEnd = nl < 0 ? text.length : nl;
    const lineBody = text.slice(offset, lineBodyEnd).replace(/\r$/, "");
    const { next, inside } = stepFence(lineBody, fence);
    if (pos <= lineBodyEnd) return inside;
    fence = next;
    if (nl < 0) break;
    offset = nl + 1;
  }
  return fence !== null;
}

/** 游標是否位於同一行的行內程式碼反引號區段內 */
export function inInlineCode(text: string, pos: number): boolean {
  const lineStart = pos === 0 ? 0 : text.lastIndexOf("\n", pos - 1) + 1;
  const before = text.slice(lineStart, pos);
  let openRun = 0;
  let i = 0;
  while (i < before.length) {
    const ch = before[i]!;
    if (openRun === 0 && ch === "\\" && i + 1 < before.length) {
      i += 2;
      continue;
    }
    if (ch === "`") {
      let run = 1;
      while (i + run < before.length && before[i + run] === "`") run++;
      if (openRun === 0) openRun = run;
      else if (run === openRun) openRun = 0;
      i += run;
      continue;
    }
    i++;
  }
  return openRun > 0;
}

/** 純文字排除判斷：front matter、fenced code、行內程式碼 */
export function inExcludedContext(text: string, pos: number): boolean {
  const fmEnd = frontMatterEnd(text);
  if (pos < fmEnd) return true;
  if (inFencedCode(text, pos, fmEnd)) return true;
  return inInlineCode(text, pos);
}

/** 是否在 `[[...]]`、Markdown 連結目標 `[...](...)` 或網址片段內 */
export function inLinkOrUrlContext(lineBefore: string): boolean {
  // 在未關閉的 [[... 內
  if (/\[\[[^[\]\r\n]*$/.test(lineBefore)) return true;
  // 在未關閉的 [text](dest 內
  const linkStart = lineBefore.lastIndexOf("](");
  if (linkStart >= 0 && !lineBefore.slice(linkStart + 2).includes(")")) return true;
  // 在 <http://... 或 http(s)://... 未中斷網址內
  if (/<(?:https?:\/\/|mailto:)[^>\s]*$/i.test(lineBefore)) return true;
  if (/(?:https?:\/\/|mailto:)\S*$/i.test(lineBefore)) return true;
  return false;
}

/** 結合純文字判斷與 Lezer 語法樹（含縮排程式碼區塊與自動連結） */
export function isSyntaxExcluded(state: EditorState, pos: number): boolean {
  if (inExcludedContext(state.sliceDoc(), pos)) return true;
  for (let node: ReturnType<ReturnType<typeof syntaxTree>["resolveInner"]> | null =
    syntaxTree(state).resolveInner(pos, -1); node; node = node.parent) {
    if (EXCLUDED_NODES.has(node.name)) return true;
    if (node.type.isTop) break;
  }
  return false;
}
