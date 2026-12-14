// 格式工具列的文字轉換。與 mokura-core 的 format.rs 同一套規則，改一邊要改另一邊（DL-068、DL-070）。

export type FormatKind =
  | "heading"
  | "bold"
  | "italic"
  | "strike"
  | "bullet"
  | "ordered"
  | "task"
  | "quote"
  | "code"
  | "codeblock"
  | "link"
  | "table"
  | "rule";

export interface Edit {
  from: number;
  to: number;
  insert: string;
  /** 套用後的選取範圍 */
  anchor: number;
  head: number;
}

const INLINE = { bold: "**", italic: "*", strike: "~~", code: "`" } as const;
const LIST = {
  task: /^[-*+] \[[ xX]\] /,
  bullet: /^[-*+] (?!\[[ xX]\] )/,
  ordered: /^\d+[.)] /,
} as const;
const ANY_LIST = /^([-*+] \[[ xX]\] |[-*+] |\d+[.)] )/;

export function format(kind: FormatKind, text: string, from: number, to: number): Edit {
  if (kind === "bold" || kind === "italic" || kind === "strike" || kind === "code") {
    return inline(INLINE[kind], text, from, to);
  }
  if (kind === "link") {
    const label = text.slice(from, to) || "連結文字";
    const insert = `[${label}](https://)`;
    const url = from + label.length + 3;
    return from === to
      ? { from, to, insert, anchor: from + 1, head: from + 1 + label.length }
      : { from, to, insert, anchor: url, head: url + 8 };
  }
  // 以下以整行為單位
  const start = from === 0 ? 0 : text.lastIndexOf("\n", from - 1) + 1;
  const last = to > from && text[to - 1] === "\n" ? to - 1 : to;
  const newline = text.indexOf("\n", last);
  const end = newline < 0 ? text.length : newline;
  const block = text.slice(start, end);
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const cr = block.endsWith("\r") ? "\r" : "";
  const body = block.slice(0, block.length - cr.length);

  if (kind === "codeblock") {
    const lines = body.split("\n");
    if (lines.length >= 2 && lines[0]!.startsWith("```") && lines.at(-1)!.trim() === "```") {
      const inner = lines.slice(1, -1).join("\n").replace(/\r$/, "");
      return { from: start, to: end, insert: inner + cr, anchor: start, head: start + inner.length };
    }
    const insert = `\`\`\`${eol}${body}${eol}\`\`\`${cr}`;
    const inner = start + 3 + eol.length;
    return { from: start, to: end, insert, anchor: inner, head: inner + body.length };
  }

  if (kind === "table" || kind === "rule") {
    const content =
      kind === "rule" ? "---" : ["| 欄位 | 欄位 |", "| --- | --- |", "|      |      |"].join(eol);
    const at = start + body.length;
    const previous = start === 0 ? "" : text.slice(text.lastIndexOf("\n", start - 2) + 1, start - 1);
    // 緊接在文字下一行的 --- 會被當成標題底線，需要空行
    const lead = body.trim() ? eol + eol : previous.trim() ? eol : "";
    const begin = body.trim() ? at : start;
    const inside = begin + lead.length;
    return {
      from: begin,
      to: at,
      insert: lead + content,
      anchor: kind === "rule" ? inside + 3 : inside + 2,
      head: kind === "rule" ? inside + 3 : inside + 4,
    };
  }

  const lines = block.split("\n");
  const blank = (line: string) => !line.trim();
  const considered = lines.every(blank) ? () => true : (line: string) => !blank(line);
  const targets = lines.filter(considered);
  const split = (line: string) => {
    const indent = /^[ \t]*/.exec(line)![0];
    return [indent, line.slice(indent.length)] as const;
  };
  let change: (line: string, index: number) => string;
  if (kind === "heading") {
    const level = /^(#{1,6}) /.exec(targets[0]!)?.[1]?.length ?? 0;
    const next = level >= 3 ? "" : `${"#".repeat(level + 1)} `;
    change = (line) => next + line.replace(/^#{1,6} /, "");
  } else if (kind === "quote") {
    const all = targets.every((line) => line.startsWith(">"));
    change = (line) => (all ? line.replace(/^> ?/, "") : `> ${line}`);
  } else {
    const all = targets.every((line) => LIST[kind].test(split(line)[1]));
    change = (line, index) => {
      const [indent, rest] = split(line);
      const bare = rest.replace(ANY_LIST, "");
      if (all) return indent + bare;
      const marker = kind === "bullet" ? "- " : kind === "task" ? "- [ ] " : `${index + 1}. `;
      return indent + marker + bare;
    };
  }
  let count = 0;
  const changed = lines.map((line) => (considered(line) ? change(line, count++) : line));
  const insert = changed.join("\n");
  if (from === to) {
    const delta = changed[0]!.length - lines[0]!.length;
    const cursor = Math.max(start, Math.min(from + delta, start + changed[0]!.length - cr.length));
    return { from: start, to: end, insert, anchor: cursor, head: cursor };
  }
  return { from: start, to: end, insert, anchor: start, head: start + insert.length - cr.length };
}

function inline(marker: string, text: string, from: number, to: number): Edit {
  // 前後的空白不包進標記，否則不會被解析
  const picked = text.slice(from, to);
  if (picked.trim()) {
    from += picked.length - picked.trimStart().length;
    to -= picked.length - picked.trimEnd().length;
  }
  const selected = text.slice(from, to);
  const size = marker.length;
  const symbol = marker[0]!;
  const run = (source: string, index: number, step: number) => {
    let n = 0;
    while (source[index + step * n] === symbol) n++;
    return n;
  };
  // 單一 * 與 ** 要分清楚：奇數個星號才含斜體
  const marked = (n: number) => (marker === "*" ? n % 2 === 1 : n >= size);
  if (marked(run(text, from - 1, -1)) && marked(run(text, to, 1))) {
    const start = from - size;
    return { from: start, to: to + size, insert: selected, anchor: start, head: start + selected.length };
  }
  if (
    selected.length >= size * 2 &&
    marked(run(selected, 0, 1)) &&
    marked(run(selected, selected.length - 1, -1))
  ) {
    const inner = selected.slice(size, -size);
    return { from, to, insert: inner, anchor: from, head: from + inner.length };
  }
  return {
    from,
    to,
    insert: marker + selected + marker,
    anchor: from + size,
    head: from + size + selected.length,
  };
}
