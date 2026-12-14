// `[[` wikilink 自動完成（E27、T35）：依檔名與標題列出筆記，同名時帶路徑以免指錯。
// 目標格式與 mokura-core::links::resolve_wiki 一致（不帶副檔名；同名時用完整相對路徑）。

import { pickedCompletion, type Completion, type CompletionContext, type CompletionResult } from "@codemirror/autocomplete";
import { EditorSelection } from "@codemirror/state";
import { inExcludedContext, isSyntaxExcluded } from "./context";
import type { Edit } from "./format";
import type { IconName } from "./icons";

export interface WikiNote {
  path: string;
  title?: string;
}

export interface WikiMatch {
  from: number;
  to: number;
  query: string;
}

export interface WikiCandidate {
  note: WikiNote;
  /** 補全進 `[[...]]` 內的目標字串 */
  target: string;
  /** 選單主標籤 */
  label: string;
  /** 選單副資訊（完整路徑） */
  detail: string;
  /** 同名筆記時為 true */
  duplicate: boolean;
}

export interface WikiCompletion extends Completion {
  iconName: IconName;
}

export function stripNoteExt(path: string): string {
  return path.replace(/\.(md|markdown)$/i, "");
}

export function noteStem(path: string): string {
  const name = path.split("/").pop() ?? path;
  return stripNoteExt(name);
}

/** 建立筆記列表的 wikilink 目標（同名時帶路徑，與 `resolve_wiki` 規則一致） */
export function buildWikiCandidates(notes: readonly WikiNote[]): WikiCandidate[] {
  const counts = new Map<string, number>();
  for (const note of notes) {
    const key = noteStem(note.path).toLowerCase();
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }

  return notes.map((note) => {
    const stem = noteStem(note.path);
    const full = stripNoteExt(note.path);
    const duplicate = (counts.get(stem.toLowerCase()) ?? 0) > 1;
    const target = duplicate ? full : stem;
    const title = note.title?.trim();
    const label = title && title !== stem ? title : stem;
    return {
      note,
      target,
      label,
      detail: note.path,
      duplicate,
    };
  });
}

/** 依檔名、路徑與標題過濾並排序候選筆記 */
export function filterWikiCandidates(notes: readonly WikiNote[], query: string): WikiCandidate[] {
  const candidates = buildWikiCandidates(notes);
  const q = query.trim().toLowerCase();
  if (!q) {
    return [...candidates].sort((a, b) => a.note.path.localeCompare(b.note.path, "zh-Hant")).slice(0, 50);
  }

  const scored: { candidate: WikiCandidate; rank: number }[] = [];
  for (const candidate of candidates) {
    const stem = noteStem(candidate.note.path).toLowerCase();
    const full = stripNoteExt(candidate.note.path).toLowerCase();
    const title = (candidate.note.title ?? "").trim().toLowerCase();

    let rank = 0;
    if (stem === q || title === q) rank = 4;
    else if (stem.startsWith(q) || title.startsWith(q)) rank = 3;
    else if (stem.includes(q) || title.includes(q)) rank = 2;
    else if (full.includes(q)) rank = 1;

    if (rank > 0) scored.push({ candidate, rank });
  }

  scored.sort(
    (a, b) => b.rank - a.rank || a.candidate.note.path.localeCompare(b.candidate.note.path, "zh-Hant"),
  );
  return scored.slice(0, 50).map((item) => item.candidate);
}

/** 檢查游標前是否處於未閉合的 `[[...` 中，且不在程式碼或 front matter 內 */
export function matchWikilink(text: string, pos: number): WikiMatch | null {
  if (inExcludedContext(text, pos)) return null;
  const lineStart = pos === 0 ? 0 : text.lastIndexOf("\n", pos - 1) + 1;
  const lineBefore = text.slice(lineStart, pos);
  const match = /\[\[([^[\]\r\n]*)$/.exec(lineBefore);
  if (!match) return null;
  const from = pos - match[0].length;
  // 若 `[[` 本身落在行內程式碼內，不能跨出反引號成為 wikilink
  if (inExcludedContext(text, from)) return null;
  return {
    from,
    to: pos,
    query: match[1]!,
  };
}

/** 計算套用 `[[target]]` 的編輯（若游標後已有 closeBrackets 補出的 `]]` 或 `]` 一併取代） */
export function applyWikilink(text: string, from: number, to: number, target: string): Edit {
  const after = text.slice(to, to + 2);
  const consume = after === "]]" ? 2 : after.startsWith("]") ? 1 : 0;
  const insert = `[[${target}]]`;
  const cursor = from + insert.length;
  return {
    from,
    to: to + consume,
    insert,
    anchor: cursor,
    head: cursor,
  };
}

/** CodeMirror `[[` wikilink 自動完成來源 */
export function wikiCompletionSource(
  getNotes: () => readonly WikiNote[],
  isComposing: (view?: CompletionContext["view"]) => boolean,
): (context: CompletionContext) => CompletionResult | null {
  return (context: CompletionContext): CompletionResult | null => {
    if (isComposing(context.view)) return null;
    if (!context.state.selection.main.empty) return null;
    if (isSyntaxExcluded(context.state, context.pos)) return null;

    const matched = matchWikilink(context.state.sliceDoc(), context.pos);
    if (!matched) return null;

    const candidates = filterWikiCandidates(getNotes(), matched.query);
    if (candidates.length === 0) return null;

    const options: WikiCompletion[] = candidates.map((candidate) => ({
      label: candidate.label,
      detail: candidate.detail,
      iconName: "note",
      apply: (view, completion, from, to) => {
        const edit = applyWikilink(view.state.sliceDoc(), from, to, candidate.target);
        view.dispatch({
          changes: { from: edit.from, to: edit.to, insert: edit.insert },
          selection: EditorSelection.cursor(edit.anchor),
          scrollIntoView: true,
          userEvent: "input.complete",
          annotations: pickedCompletion.of(completion),
        });
      },
    }));

    return {
      from: matched.from,
      to: matched.to,
      options,
      filter: false,
    };
  };
}
