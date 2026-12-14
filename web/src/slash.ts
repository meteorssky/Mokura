// `/` 指令選單（E26、T35）：名稱與順序同格式工具列，在表格內時額外提供表格操作。
// 選取後以 format() 或 table 操作的普通 Markdown 取代 `/` 與過濾字；在排除脈絡內不觸發。

import { pickedCompletion, type Completion, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { EditorSelection } from "@codemirror/state";
import { inExcludedContext, inLinkOrUrlContext, isSyntaxExcluded } from "./context";
import { format, type Edit, type FormatKind } from "./format";
import type { IconName } from "./icons";
import { findTableAt, TABLE_ACTIONS, type TableAction, type TableContext } from "./table";

export interface SlashItem {
  kind: FormatKind;
  label: string;
  detail: string;
  icon: IconName;
  keywords: readonly string[];
}

/** 項目名稱與順序與格式工具列（main.ts `formatToolbar`）完全一致 */
export const SLASH_ITEMS: readonly SlashItem[] = [
  { kind: "heading", label: "標題", detail: "# 標題", icon: "heading", keywords: ["heading", "h1", "h2", "h3"] },
  { kind: "bold", label: "粗體", detail: "**粗體**", icon: "bold", keywords: ["bold", "strong"] },
  { kind: "italic", label: "斜體", detail: "*斜體*", icon: "italic", keywords: ["italic", "em"] },
  { kind: "strike", label: "刪除線", detail: "~~刪除線~~", icon: "strike", keywords: ["strike", "strikethrough"] },
  { kind: "bullet", label: "項目清單", detail: "- 項目", icon: "bullet", keywords: ["bullet", "ul", "list"] },
  { kind: "ordered", label: "編號清單", detail: "1. 項目", icon: "ordered", keywords: ["ordered", "ol"] },
  { kind: "task", label: "待辦清單", detail: "- [ ] 待辦", icon: "task", keywords: ["task", "todo", "checkbox"] },
  { kind: "quote", label: "引言", detail: "> 引言", icon: "quote", keywords: ["quote", "blockquote"] },
  { kind: "code", label: "行內程式碼", detail: "`程式碼`", icon: "code", keywords: ["code", "inline"] },
  { kind: "codeblock", label: "程式碼區塊", detail: "``` 區塊", icon: "codeblock", keywords: ["codeblock", "fence"] },
  { kind: "link", label: "連結", detail: "[文字](https://)", icon: "link", keywords: ["link", "url"] },
  { kind: "table", label: "表格", detail: "插入 Markdown 表格", icon: "table", keywords: ["table"] },
  { kind: "rule", label: "分隔線", detail: "---", icon: "rule", keywords: ["rule", "hr", "divider"] },
];

/** 提示區塊（E29、DL-073）：類型與中文名稱同 mokura-core 的 `render::ALERTS`，
 *  與 `assist.rs` 的 `SLASH_ITEMS` 後五項相同，排在格式項目之後 */
export interface AlertItem {
  name: "NOTE" | "TIP" | "IMPORTANT" | "WARNING" | "CAUTION";
  label: string;
  detail: string;
  icon: IconName;
  keywords: readonly string[];
}

const alert = (name: AlertItem["name"], title: string): AlertItem => ({
  name,
  label: `提示區塊：${title}`,
  detail: `> [!${name}]`,
  icon: "quote",
  keywords: [name.toLowerCase(), "callout", "alert"],
});

export const ALERT_ITEMS: readonly AlertItem[] = [
  alert("NOTE", "註記"),
  alert("TIP", "提示"),
  alert("IMPORTANT", "重要"),
  alert("WARNING", "警告"),
  alert("CAUTION", "危險"),
];

export interface SlashMatch {
  from: number;
  to: number;
  query: string;
}

export interface SlashCompletion extends Completion {
  iconName: IconName;
}

export interface MappedEdit {
  changes: { from: number; to: number; insert: string }[];
  anchor: number;
  head: number;
}

/** 檢查游標前是否可觸發 `/` 指令選單（行首或空白後，且不在程式碼、front matter、網址或連結內） */
export function matchSlash(text: string, pos: number): SlashMatch | null {
  if (inExcludedContext(text, pos)) return null;
  const lineStart = pos === 0 ? 0 : text.lastIndexOf("\n", pos - 1) + 1;
  const lineBefore = text.slice(lineStart, pos);
  const match = /(?:^|\s)(\/[^\s/]*)$/.exec(lineBefore);
  if (!match) return null;
  const token = match[1]!;
  const slashOffset = lineBefore.length - token.length;
  const beforeSlash = lineBefore.slice(0, slashOffset);
  if (inLinkOrUrlContext(beforeSlash)) return null;
  return {
    from: lineStart + slashOffset,
    to: pos,
    query: token.slice(1),
  };
}

export type SlashEntry =
  | { type: "format"; item: SlashItem }
  | { type: "alert"; item: AlertItem }
  | { type: "table"; action: TableAction };

/** 依查詢字串過濾 `/` 選單項目；僅在表格內時加入表格列／欄操作 */
export function filterSlashEntries(query: string, tableCtx: TableContext | null): SlashEntry[] {
  const q = query.toLowerCase();
  const entries: SlashEntry[] = [];

  for (const item of SLASH_ITEMS) {
    if (
      !q ||
      item.label.toLowerCase().includes(q) ||
      item.keywords.some((kw) => kw.includes(q))
    ) {
      entries.push({ type: "format", item });
    }
  }

  for (const item of ALERT_ITEMS) {
    if (!q || item.label.toLowerCase().includes(q) || item.keywords.some((kw) => kw.includes(q))) {
      entries.push({ type: "alert", item });
    }
  }

  if (tableCtx) {
    for (const action of TABLE_ACTIONS) {
      if (!action.available(tableCtx)) continue;
      if (
        !q ||
        action.label.toLowerCase().includes(q) ||
        action.id.includes(q)
      ) {
        entries.push({ type: "table", action });
      }
    }
  }

  return entries;
}

/** 將「移除 `/...` 後套用的 Edit」映射回原文件的單一交易變更 */
export function mapEditRemovingSlash(slashFrom: number, slashTo: number, edit: Edit): MappedEdit {
  const slashLen = slashTo - slashFrom;
  if (edit.from <= slashFrom && edit.to >= slashFrom) {
    return {
      changes: [{ from: edit.from, to: edit.to + slashLen, insert: edit.insert }],
      anchor: edit.anchor,
      head: edit.head,
    };
  }
  if (edit.from > slashFrom) {
    return {
      changes: [
        { from: slashFrom, to: slashTo, insert: "" },
        { from: edit.from + slashLen, to: edit.to + slashLen, insert: edit.insert },
      ],
      anchor: edit.anchor,
      head: edit.head,
    };
  }
  return {
    changes: [
      { from: edit.from, to: edit.to, insert: edit.insert },
      { from: slashFrom, to: slashTo, insert: "" },
    ],
    anchor: edit.anchor,
    head: edit.head,
  };
}

/** 套用格式項目：先移除 `/` 與過濾字，再依 format() 規則插入 Markdown */
export function applySlashFormat(
  kind: FormatKind,
  text: string,
  slashFrom: number,
  slashTo: number,
): MappedEdit {
  const withoutSlash = text.slice(0, slashFrom) + text.slice(slashTo);
  const edit = format(kind, withoutSlash, slashFrom, slashFrom);
  return mapEditRemovingSlash(slashFrom, slashTo, edit);
}

/** 把游標所在行變成提示區塊：`> [!NOTE]` 換行，原本的文字成為第一行內容（與 assist.rs 的 `alert_block` 相同） */
export function alertBlock(name: AlertItem["name"], text: string, pos: number): Edit {
  const start = pos === 0 ? 0 : text.lastIndexOf("\n", pos - 1) + 1;
  let end = text.indexOf("\n", pos);
  if (end < 0) end = text.length;
  if (end > start && text[end - 1] === "\r") end -= 1;
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const head = `> [!${name}]${eol}> `;
  const cursor = start + head.length + (pos - start);
  return { from: start, to: end, insert: head + text.slice(start, end), anchor: cursor, head: cursor };
}

/** 套用提示區塊項目：先移除 `/` 與過濾字，再把該行變成提示區塊 */
export function applySlashAlert(
  name: AlertItem["name"],
  text: string,
  slashFrom: number,
  slashTo: number,
): MappedEdit {
  const withoutSlash = text.slice(0, slashFrom) + text.slice(slashTo);
  return mapEditRemovingSlash(slashFrom, slashTo, alertBlock(name, withoutSlash, slashFrom));
}

/** 套用表格項目：先移除 `/` 與過濾字，再於該位置執行表格運算 */
export function applySlashTable(
  action: TableAction,
  text: string,
  slashFrom: number,
  slashTo: number,
): MappedEdit | null {
  const withoutSlash = text.slice(0, slashFrom) + text.slice(slashTo);
  const edit = action.run(withoutSlash, slashFrom);
  if (!edit) return null;
  return mapEditRemovingSlash(slashFrom, slashTo, edit);
}

/** CodeMirror `/` 指令選單補全來源 */
export function slashCompletionSource(
  isComposing: (view?: CompletionContext["view"]) => boolean,
): (context: CompletionContext) => CompletionResult | null {
  return (context: CompletionContext): CompletionResult | null => {
    if (isComposing(context.view)) return null;
    if (!context.state.selection.main.empty) return null;
    if (isSyntaxExcluded(context.state, context.pos)) return null;

    const text = context.state.sliceDoc();
    const matched = matchSlash(text, context.pos);
    if (!matched) return null;

    const withoutSlash = text.slice(0, matched.from) + text.slice(matched.to);
    const tableCtx = findTableAt(withoutSlash, matched.from);
    const entries = filterSlashEntries(matched.query, tableCtx);
    if (entries.length === 0) return null;

    const options: SlashCompletion[] = entries.map((entry) => {
      if (entry.type === "format") {
        const { item } = entry;
        return {
          label: item.label,
          detail: item.detail,
          iconName: item.icon,
          apply: (view, completion, from, to) => {
            const mapped = applySlashFormat(item.kind, view.state.sliceDoc(), from, to);
            view.dispatch({
              changes: mapped.changes,
              selection: EditorSelection.range(mapped.anchor, mapped.head),
              scrollIntoView: true,
              userEvent: "input.complete",
              annotations: pickedCompletion.of(completion),
            });
          },
        };
      }
      if (entry.type === "alert") {
        const { item } = entry;
        return {
          label: item.label,
          detail: item.detail,
          iconName: item.icon,
          apply: (view, completion, from, to) => {
            const mapped = applySlashAlert(item.name, view.state.sliceDoc(), from, to);
            view.dispatch({
              changes: mapped.changes,
              selection: EditorSelection.range(mapped.anchor, mapped.head),
              scrollIntoView: true,
              userEvent: "input.complete",
              annotations: pickedCompletion.of(completion),
            });
          },
        };
      }
      const { action } = entry;
      return {
        label: action.label,
        detail: action.detail,
        iconName: action.icon,
        apply: (view, completion, from, to) => {
          const mapped = applySlashTable(action, view.state.sliceDoc(), from, to);
          if (!mapped) return;
          view.dispatch({
            changes: mapped.changes,
            selection: EditorSelection.range(mapped.anchor, mapped.head),
            scrollIntoView: true,
            userEvent: "input.complete",
            annotations: pickedCompletion.of(completion),
          });
        },
      };
    });

    return {
      from: matched.from,
      to: matched.to,
      options,
      filter: false,
    };
  };
}
