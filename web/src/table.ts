// Markdown 表格輔助（E28、T35）：Tab／Shift+Tab 跳格、末格 Tab 加列、增刪列與欄、依顯示寬度對齊。
// 全數為純函式，只改動游標所在表格並保留換行格式與對齊冒號；表格運算可與桌面版對照。

import { frontMatterEnd, stepFence, type FenceState } from "./context";
import type { Edit } from "./format";
import type { IconName } from "./icons";

export type Align = "none" | "left" | "right" | "center";

export interface TableContext {
  /** 表格首行起點（不含前置內容） */
  from: number;
  /** 表格末行結尾（不含該行結尾的 \r 或 \n） */
  to: number;
  /** 本表格使用的換行符號 */
  eol: "\n" | "\r\n";
  aligns: Align[];
  /** 所有列（第 0 列為標題、第 1 列為分隔線、第 2 列起為資料列） */
  rows: string[][];
  /** 游標目前所在列索引（0 起算） */
  row: number;
  /** 游標目前所在欄索引（0 起算） */
  col: number;
}

export type TableActionId =
  | "row-below"
  | "row-above"
  | "row-delete"
  | "col-right"
  | "col-left"
  | "col-delete"
  | "align";

export interface TableAction {
  id: TableActionId;
  label: string;
  detail: string;
  icon: IconName;
  available: (ctx: TableContext) => boolean;
  run: (text: string, pos: number) => Edit | null;
}

function isZeroWidth(cp: number, ch: string): boolean {
  if (cp === 0x200b || cp === 0x200c || cp === 0x200d || cp === 0xfeff) return true;
  if (cp >= 0xfe00 && cp <= 0xfe0f) return true;
  if (cp >= 0xe0100 && cp <= 0xe01ef) return true;
  return /\p{Mark}/u.test(ch);
}

function isWideCodePoint(cp: number): boolean {
  return (
    (cp >= 0x1100 && cp <= 0x115f) ||
    cp === 0x2329 ||
    cp === 0x232a ||
    (cp >= 0x2e80 && cp <= 0x303e) ||
    (cp >= 0x3040 && cp <= 0x3247) ||
    (cp >= 0x3250 && cp <= 0x4dbf) ||
    (cp >= 0x4e00 && cp <= 0xa4cf) ||
    (cp >= 0xa960 && cp <= 0xa97f) ||
    (cp >= 0xac00 && cp <= 0xd7a3) ||
    (cp >= 0xf900 && cp <= 0xfaff) ||
    (cp >= 0xfe10 && cp <= 0xfe19) ||
    (cp >= 0xfe30 && cp <= 0xfe6f) ||
    (cp >= 0xff01 && cp <= 0xff60) ||
    (cp >= 0xffe0 && cp <= 0xffe6) ||
    (cp >= 0x1f300 && cp <= 0x1faff) ||
    (cp >= 0x20000 && cp <= 0x3ffff)
  );
}

/** 計算字串的等寬顯示寬度（中日韓與全形／emoji 算 2、組合記號算 0、其餘算 1） */
export function displayWidth(text: string): number {
  let width = 0;
  for (const ch of text) {
    const cp = ch.codePointAt(0)!;
    if (isZeroWidth(cp, ch)) continue;
    width += isWideCodePoint(cp) ? 2 : 1;
  }
  return width;
}

/** 找出單行中所有未被反斜線跳脫的 `|` 索引（偶數個 `\` 後的 `|` 仍算分隔） */
export function unescapedPipes(line: string): number[] {
  const indices: number[] = [];
  let backslashes = 0;
  for (let i = 0; i < line.length; i++) {
    const ch = line[i]!;
    if (ch === "\\") {
      backslashes++;
      continue;
    }
    if (ch === "|" && backslashes % 2 === 0) {
      indices.push(i);
    }
    backslashes = 0;
  }
  return indices;
}

/** 將單列表格文字拆成各欄字串（保留跳脫的 `\|`，去除每格前後空白） */
export function splitRow(line: string): string[] {
  const trimmed = line.trim();
  const pipes = unescapedPipes(trimmed);
  if (pipes.length === 0) return [trimmed];

  let start = 0;
  let end = trimmed.length;
  let firstInner = 0;
  let lastInner = pipes.length;

  if (pipes[0] === 0) {
    start = 1;
    firstInner = 1;
  }
  if (lastInner > firstInner && pipes[lastInner - 1] === trimmed.length - 1) {
    end = trimmed.length - 1;
    lastInner -= 1;
  }

  const cells: string[] = [];
  let cursor = start;
  for (let i = firstInner; i < lastInner; i++) {
    const pipePos = pipes[i]!;
    cells.push(trimmed.slice(cursor, pipePos).trim());
    cursor = pipePos + 1;
  }
  cells.push(trimmed.slice(cursor, end).trim());
  return cells;
}

/** 若該行符合 GFM 表格分隔列（如 `| :--- | ---: |`），回傳各欄對齊設定；否則回傳 null */
export function parseAlignments(line: string): Align[] | null {
  if (unescapedPipes(line).length === 0) return null;
  const cells = splitRow(line);
  if (cells.length === 0) return null;
  const aligns: Align[] = [];
  for (const cell of cells) {
    if (!/^:?-+:?$/.test(cell)) return null;
    const left = cell.startsWith(":");
    const right = cell.endsWith(":");
    aligns.push(left && right ? "center" : left ? "left" : right ? "right" : "none");
  }
  return aligns;
}

interface LineSpan {
  start: number;
  end: number;
  lineEnd: number;
  body: string;
  fenced: boolean;
}

function isPlainTableCandidate(body: string): boolean {
  if (!body.trim()) return false;
  const indent = body.length - body.trimStart().length;
  if (indent >= 4) return false;
  const trimmed = body.trimStart();
  if (trimmed.startsWith(">")) return false;
  return unescapedPipes(body).length > 0;
}

function colAtOffset(lineBody: string, relPos: number, maxCols: number): number {
  const leadSpaces = lineBody.length - lineBody.trimStart().length;
  const trimmedEnd = lineBody.trimEnd().length;
  const pipes = unescapedPipes(lineBody);
  const hasLeading = pipes.length > 0 && pipes[0] === leadSpaces;
  const hasTrailing = pipes.length > (hasLeading ? 1 : 0) && pipes[pipes.length - 1] === trimmedEnd - 1;
  const inner = pipes.slice(hasLeading ? 1 : 0, hasTrailing ? pipes.length - 1 : pipes.length);
  const col = inner.filter((p) => p < relPos).length;
  return Math.max(0, Math.min(col, maxCols - 1));
}

/** 尋找游標所在的 Markdown 表格；游標不在表格內（或位於 front matter／程式碼區塊）時回傳 null */
export function findTableAt(text: string, pos: number): TableContext | null {
  const fmEnd = frontMatterEnd(text);
  if (pos < fmEnd) return null;

  const lines: LineSpan[] = [];
  let offset = fmEnd;
  let fence: FenceState | null = null;
  let posLine = -1;

  while (offset <= text.length) {
    const nl = text.indexOf("\n", offset);
    const bodyEndWithCr = nl < 0 ? text.length : nl;
    const raw = text.slice(offset, bodyEndWithCr);
    const end = raw.endsWith("\r") ? bodyEndWithCr - 1 : bodyEndWithCr;
    const body = text.slice(offset, end);
    const { next, inside } = stepFence(body, fence);
    const lineEnd = nl < 0 ? text.length : nl;
    const idx = lines.length;
    lines.push({ start: offset, end, lineEnd, body, fenced: inside });
    if (posLine < 0 && pos >= offset && pos <= lineEnd) {
      posLine = idx;
    }
    fence = next;
    if (nl < 0) break;
    offset = nl + 1;
  }

  if (posLine < 0 || lines[posLine]!.fenced) return null;

  // 從游標所在非程式碼區段由上往下掃描表格，精確定位包含 posLine 的表格
  let regionStart = posLine;
  while (regionStart > 0 && !lines[regionStart - 1]!.fenced) regionStart--;
  let regionEnd = posLine;
  while (regionEnd + 1 < lines.length && !lines[regionEnd + 1]!.fenced) regionEnd++;

  let i = regionStart;
  while (i + 1 <= regionEnd) {
    const headerLine = lines[i]!;
    const sepLine = lines[i + 1]!;
    const aligns =
      isPlainTableCandidate(headerLine.body) && isPlainTableCandidate(sepLine.body)
        ? parseAlignments(sepLine.body)
        : null;

    if (!aligns) {
      i++;
      continue;
    }

    const headerCells = splitRow(headerLine.body);
    if (headerCells.length !== aligns.length) {
      i++;
      continue;
    }

    let last = i + 1;
    while (last + 1 <= regionEnd && isPlainTableCandidate(lines[last + 1]!.body)) {
      last++;
    }

    if (posLine >= i && posLine <= last) {
      const rows = [headerCells, splitRow(sepLine.body)];
      for (let r = i + 2; r <= last; r++) {
        rows.push(splitRow(lines[r]!.body));
      }
      const cols = Math.max(aligns.length, ...rows.map((r) => r.length));
      const fullAligns: Align[] = [...aligns];
      while (fullAligns.length < cols) fullAligns.push("none");
      const normRows = rows.map((r) => {
        const padded = [...r];
        while (padded.length < cols) padded.push("");
        return padded;
      });

      const from = lines[i]!.start;
      const to = lines[last]!.end;
      const block = text.slice(from, to);
      const eol: "\n" | "\r\n" = block.includes("\r\n") ? "\r\n" : "\n";
      const targetLine = lines[posLine]!;
      const relPos = Math.max(0, Math.min(pos - targetLine.start, targetLine.body.length));
      return {
        from,
        to,
        eol,
        aligns: fullAligns,
        rows: normRows,
        row: posLine - i,
        col: colAtOffset(targetLine.body, relPos, cols),
      };
    }

    i = last + 1;
  }

  return null;
}

function minDelimiterWidth(align: Align): number {
  if (align === "center") return 5;
  if (align === "left" || align === "right") return 4;
  return 3;
}

function formatDelimiter(align: Align, width: number): string {
  const left = align === "left" || align === "center" ? ":" : "";
  const right = align === "right" || align === "center" ? ":" : "";
  const dashes = Math.max(1, width - left.length - right.length);
  return `${left}${"-".repeat(dashes)}${right}`;
}

function padCell(cell: string, width: number, align: Align): { text: string; leftPad: number } {
  const pad = Math.max(0, width - displayWidth(cell));
  if (align === "right") return { text: " ".repeat(pad) + cell, leftPad: pad };
  if (align === "center") {
    const leftPad = Math.floor(pad / 2);
    return { text: " ".repeat(leftPad) + cell + " ".repeat(pad - leftPad), leftPad };
  }
  return { text: cell + " ".repeat(pad), leftPad: 0 };
}

/** 依顯示寬度格式化表格，並計算目標儲存格（targetRow, targetCol）的新游標／選取範圍 */
export function renderTableEdit(
  ctx: Pick<TableContext, "from" | "to" | "eol" | "aligns" | "rows">,
  targetRow: number,
  targetCol: number,
): Edit {
  const cols = ctx.aligns.length;
  const widths = ctx.aligns.map((align, c) => {
    let maxW = minDelimiterWidth(align);
    for (let r = 0; r < ctx.rows.length; r++) {
      if (r === 1) continue;
      maxW = Math.max(maxW, displayWidth(ctx.rows[r]![c] ?? ""));
    }
    return maxW;
  });

  const safeRow = Math.max(0, Math.min(targetRow, ctx.rows.length - 1));
  const safeCol = Math.max(0, Math.min(targetCol, cols - 1));

  const lines: string[] = [];
  let anchor = ctx.from;
  let head = ctx.from;
  let offset = ctx.from;

  for (let r = 0; r < ctx.rows.length; r++) {
    let line = "| ";
    for (let c = 0; c < cols; c++) {
      if (c > 0) line += " | ";
      const cellStart = offset + line.length;
      if (r === 1) {
        const delim = formatDelimiter(ctx.aligns[c]!, widths[c]!);
        line += delim;
        if (r === safeRow && c === safeCol) {
          anchor = cellStart;
          head = cellStart + delim.length;
        }
      } else {
        const raw = ctx.rows[r]![c] ?? "";
        const { text: padded, leftPad } = padCell(raw, widths[c]!, ctx.aligns[c]!);
        line += padded;
        if (r === safeRow && c === safeCol) {
          if (raw.length > 0) {
            anchor = cellStart + leftPad;
            head = anchor + raw.length;
          } else {
            anchor = cellStart;
            head = cellStart;
          }
        }
      }
    }
    line += " |";
    lines.push(line);
    offset += line.length + ctx.eol.length;
  }

  return {
    from: ctx.from,
    to: ctx.to,
    insert: lines.join(ctx.eol),
    anchor,
    head,
  };
}

function emptyRow(cols: number): string[] {
  return Array.from({ length: cols }, () => "");
}

/** Tab：跳往下一格，略過分隔線列；最後一格時新增一列 */
export function tableNextCell(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  const cols = ctx.aligns.length;
  const rows = ctx.rows.map((r) => [...r]);

  let nextRow = ctx.row;
  let nextCol = ctx.col;

  if (ctx.row === 1) {
    nextRow = 2;
    nextCol = 0;
    if (rows.length <= 2) rows.push(emptyRow(cols));
  } else if (ctx.col + 1 < cols) {
    nextCol = ctx.col + 1;
  } else if (ctx.row === 0) {
    nextRow = 2;
    nextCol = 0;
    if (rows.length <= 2) rows.push(emptyRow(cols));
  } else if (ctx.row + 1 < rows.length) {
    nextRow = ctx.row + 1;
    nextCol = 0;
  } else {
    rows.push(emptyRow(cols));
    nextRow = rows.length - 1;
    nextCol = 0;
  }

  return renderTableEdit({ ...ctx, rows }, nextRow, nextCol);
}

/** Shift+Tab：跳往上一格，略過分隔線列；第一格時留在第一格 */
export function tablePrevCell(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  const cols = ctx.aligns.length;

  let prevRow = ctx.row;
  let prevCol = ctx.col;

  if (ctx.row === 1) {
    prevRow = 0;
    prevCol = cols - 1;
  } else if (ctx.col > 0) {
    prevCol = ctx.col - 1;
  } else if (ctx.row === 0) {
    prevRow = 0;
    prevCol = 0;
  } else if (ctx.row === 2) {
    prevRow = 0;
    prevCol = cols - 1;
  } else {
    prevRow = ctx.row - 1;
    prevCol = cols - 1;
  }

  return renderTableEdit(ctx, prevRow, prevCol);
}

/** 在目前列下方插入空列（在標題或分隔線列時插為第一筆資料列） */
export function tableInsertRowBelow(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  const cols = ctx.aligns.length;
  const insertAt = ctx.row <= 1 ? 2 : ctx.row + 1;
  const rows = ctx.rows.map((r) => [...r]);
  rows.splice(insertAt, 0, emptyRow(cols));
  return renderTableEdit({ ...ctx, rows }, insertAt, ctx.col);
}

/** 在目前列上方插入空列（在標題或分隔線列時插為第一筆資料列） */
export function tableInsertRowAbove(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  const cols = ctx.aligns.length;
  const insertAt = ctx.row <= 1 ? 2 : ctx.row;
  const rows = ctx.rows.map((r) => [...r]);
  rows.splice(insertAt, 0, emptyRow(cols));
  return renderTableEdit({ ...ctx, rows }, insertAt, ctx.col);
}

/** 刪除目前資料列（標題列與分隔線列不可刪除） */
export function tableDeleteRow(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx || ctx.row < 2) return null;
  const rows = ctx.rows.map((r) => [...r]);
  rows.splice(ctx.row, 1);
  const targetRow = ctx.row < rows.length ? ctx.row : rows.length > 2 ? rows.length - 1 : 0;
  return renderTableEdit({ ...ctx, rows }, targetRow, ctx.col);
}

/** 在目前欄右側插入空欄 */
export function tableInsertColRight(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  const insertAt = ctx.col + 1;
  const aligns = [...ctx.aligns];
  aligns.splice(insertAt, 0, "none");
  const rows = ctx.rows.map((r, idx) => {
    const next = [...r];
    next.splice(insertAt, 0, idx === 1 ? "---" : "");
    return next;
  });
  const targetRow = ctx.row === 1 ? 0 : ctx.row;
  return renderTableEdit({ ...ctx, aligns, rows }, targetRow, insertAt);
}

/** 在目前欄左側插入空欄 */
export function tableInsertColLeft(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  const insertAt = ctx.col;
  const aligns = [...ctx.aligns];
  aligns.splice(insertAt, 0, "none");
  const rows = ctx.rows.map((r, idx) => {
    const next = [...r];
    next.splice(insertAt, 0, idx === 1 ? "---" : "");
    return next;
  });
  const targetRow = ctx.row === 1 ? 0 : ctx.row;
  return renderTableEdit({ ...ctx, aligns, rows }, targetRow, insertAt);
}

/** 刪除目前欄（至少保留一欄） */
export function tableDeleteCol(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx || ctx.aligns.length <= 1) return null;
  const aligns = [...ctx.aligns];
  aligns.splice(ctx.col, 1);
  const rows = ctx.rows.map((r) => {
    const next = [...r];
    next.splice(ctx.col, 1);
    return next;
  });
  const targetRow = ctx.row === 1 ? 0 : ctx.row;
  const targetCol = Math.min(ctx.col, aligns.length - 1);
  return renderTableEdit({ ...ctx, aligns, rows }, targetRow, targetCol);
}

/** 依顯示寬度重新對齊目前表格欄寬 */
export function tableAlign(text: string, pos: number): Edit | null {
  const ctx = findTableAt(text, pos);
  if (!ctx) return null;
  return renderTableEdit(ctx, ctx.row === 1 ? 0 : ctx.row, ctx.col);
}

export const TABLE_ACTIONS: readonly TableAction[] = [
  {
    id: "row-below",
    label: "表格：在下方插入列",
    detail: "新增一列並對齊欄寬",
    icon: "table",
    available: () => true,
    run: tableInsertRowBelow,
  },
  {
    id: "row-above",
    label: "表格：在上方插入列",
    detail: "在目前列上方新增一列",
    icon: "table",
    available: () => true,
    run: tableInsertRowAbove,
  },
  {
    id: "row-delete",
    label: "表格：刪除目前列",
    detail: "刪除游標所在的資料列",
    icon: "trash",
    available: (ctx) => ctx.row >= 2,
    run: tableDeleteRow,
  },
  {
    id: "col-right",
    label: "表格：在右側插入欄",
    detail: "新增一欄並對齊欄寬",
    icon: "table",
    available: () => true,
    run: tableInsertColRight,
  },
  {
    id: "col-left",
    label: "表格：在左側插入欄",
    detail: "在目前欄左側新增一欄",
    icon: "table",
    available: () => true,
    run: tableInsertColLeft,
  },
  {
    id: "col-delete",
    label: "表格：刪除目前欄",
    detail: "刪除游標所在的欄位",
    icon: "trash",
    available: (ctx) => ctx.aligns.length > 1,
    run: tableDeleteCol,
  },
  {
    id: "align",
    label: "表格：對齊欄寬",
    detail: "依中文／等寬顯示寬度重新對齊",
    icon: "table",
    available: () => true,
    run: tableAlign,
  },
];
