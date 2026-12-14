// 專注模式與打字機模式（E30、T37、DL-073）。只改畫面，不改文件內容。
// 段落規則與 mokura-core 的 `assist::paragraph_at` 相同；桌面版在 `focus.rs`。

import { EditorState, RangeSetBuilder, type Extension, type Transaction } from "@codemirror/state";
import { Decoration, EditorView, ViewPlugin, type DecorationSet, type ViewUpdate } from "@codemirror/view";

const STORAGE_KEY = "mokura-writing";

export interface WritingModes {
  focus: boolean;
  typewriter: boolean;
}

export function loadWritingModes(): WritingModes {
  try {
    const saved = JSON.parse(localStorage.getItem(STORAGE_KEY) ?? "{}") as Partial<WritingModes>;
    return { focus: saved.focus === true, typewriter: saved.typewriter === true };
  } catch {
    return { focus: false, typewriter: false };
  }
}

export function saveWritingModes(modes: WritingModes): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(modes));
  } catch {
    // 瀏覽器禁用儲存時只影響這次工作階段
  }
}

/** 一行的範圍（不含換行與行尾的 \r） */
function lineBounds(text: string, pos: number): { from: number; to: number } {
  const from = pos === 0 ? 0 : text.lastIndexOf("\n", pos - 1) + 1;
  let to = text.indexOf("\n", pos);
  if (to < 0) to = text.length;
  if (to > from && text[to - 1] === "\r") to -= 1;
  return { from, to };
}

const blank = (text: string, range: { from: number; to: number }) => text.slice(range.from, range.to).trim() === "";

/** 專注模式保留不淡化的段落：游標所在行連同上下相鄰的非空白行；游標在空白行時只有那一行 */
export function paragraphAt(text: string, pos: number): { from: number; to: number } {
  const current = lineBounds(text, pos);
  if (blank(text, current)) return current;
  let from = current.from;
  while (from > 0) {
    const previous = lineBounds(text, from - 1);
    if (blank(text, previous)) break;
    from = previous.from;
  }
  let to = current.to;
  for (;;) {
    const newline = text.indexOf("\n", to);
    if (newline < 0 || newline + 1 >= text.length) break;
    const next = lineBounds(text, newline + 1);
    if (blank(text, next)) break;
    to = next.to;
  }
  return { from, to };
}

const dim = Decoration.mark({ class: "cm-mokura-dim" });

function dimmed(state: EditorState): DecorationSet {
  const text = state.sliceDoc();
  const keep = paragraphAt(text, state.selection.main.head);
  const builder = new RangeSetBuilder<Decoration>();
  if (keep.from > 0) builder.add(0, keep.from, dim);
  if (keep.to < text.length) builder.add(keep.to, text.length, dim);
  return builder.finish();
}

/** 淡化目前段落以外的文字 */
export const focusMode: Extension = [
  ViewPlugin.fromClass(
    class {
      decorations: DecorationSet;
      constructor(view: EditorView) {
        this.decorations = dimmed(view.state);
      }
      update(update: ViewUpdate) {
        if (update.docChanged || update.selectionSet) this.decorations = dimmed(update.state);
      }
    },
    { decorations: (plugin) => plugin.decorations },
  ),
  EditorView.theme({ ".cm-mokura-dim": { opacity: "0.4" } }),
];

/** 這筆交易後是否要把游標行捲到中段：組字中與滑鼠點選不捲，避免畫面跳動 */
export function shouldCenter(tr: Transaction): boolean {
  if (!tr.selection && !tr.docChanged) return false;
  if (tr.isUserEvent("input.type.compose") || tr.isUserEvent("select.pointer")) return false;
  return tr.newSelection.main.empty;
}

/** 游標行維持在畫面中段；底部留白讓最後幾行也能置中 */
export const typewriterMode: Extension = [
  EditorState.transactionExtender.of((tr) =>
    shouldCenter(tr) ? { effects: EditorView.scrollIntoView(tr.newSelection.main.head, { y: "center" }) } : null,
  ),
  EditorView.theme({ ".cm-content": { paddingBottom: "50vh" } }),
];
