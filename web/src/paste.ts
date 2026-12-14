// 貼上網頁或 Word 內容時轉成 Markdown。
//
// - 剪貼簿的 HTML 一律視為不可信：呼叫端以 DOMParser 解析成不連網、不執行指令碼的文件，
//   這裡只讀節點結構與文字，輸出普通 Markdown 文字。
// - 不下載任何圖片：http(s) 圖片只寫成 `![替代文字](網址)`，其他來源（data:、file:、Word 暫存檔）只留替代文字。
// - 連結只保留 http、https、mailto 與不含冒號的相對路徑，其他協定只留文字。
// - 只有含格式（標題、粗斜體、連結、清單、表格、圖片、引言、程式碼）時才轉換；
//   其餘（例如從程式編輯器複製的純色彩 HTML）照純文字貼上。

/** 以 DOM 的 Node 為準的最小介面，方便在沒有 DOM 的測試環境建構 */
export interface HtmlNode {
  nodeType: number;
  nodeName: string;
  textContent: string | null;
  childNodes: ArrayLike<HtmlNode>;
  getAttribute?: (name: string) => string | null;
}

const ELEMENT = 1;
const TEXT = 3;

const SKIP = new Set([
  "SCRIPT",
  "STYLE",
  "HEAD",
  "TITLE",
  "META",
  "LINK",
  "TEMPLATE",
  "NOSCRIPT",
  "IFRAME",
  "OBJECT",
  "EMBED",
  "SVG",
  "CANVAS",
  "BUTTON",
  "INPUT",
  "SELECT",
  "TEXTAREA",
]);

const BLOCK = new Set([
  "P",
  "DIV",
  "SECTION",
  "ARTICLE",
  "MAIN",
  "HEADER",
  "FOOTER",
  "NAV",
  "ASIDE",
  "BODY",
  "HTML",
  "H1",
  "H2",
  "H3",
  "H4",
  "H5",
  "H6",
  "UL",
  "OL",
  "LI",
  "BLOCKQUOTE",
  "PRE",
  "TABLE",
  "HR",
  "FIGURE",
  "FIGCAPTION",
  "DL",
  "DT",
  "DD",
]);

/** 表示內容有格式、值得轉成 Markdown 的元素 */
const FORMATTED = new Set([
  "H1",
  "H2",
  "H3",
  "H4",
  "H5",
  "H6",
  "STRONG",
  "B",
  "EM",
  "I",
  "S",
  "DEL",
  "STRIKE",
  "A",
  "UL",
  "OL",
  "TABLE",
  "IMG",
  "BLOCKQUOTE",
  "PRE",
  "HR",
  "CODE",
]);

const name = (node: HtmlNode) => node.nodeName.toUpperCase();
const attr = (node: HtmlNode, key: string) => node.getAttribute?.(key) ?? null;
const children = (node: HtmlNode) => Array.from(node.childNodes);

function wordListParagraph(node: HtmlNode): boolean {
  return /\bMsoListParagraph/.test(attr(node, "class") ?? "");
}

function styleHas(node: HtmlNode, pattern: RegExp): boolean {
  return pattern.test((attr(node, "style") ?? "").replace(/\s+/g, "").toLowerCase());
}

/** 剪貼簿的 HTML 是否帶有值得轉換的格式 */
export function hasFormatting(root: HtmlNode): boolean {
  const walk = (node: HtmlNode): boolean => {
    if (node.nodeType !== ELEMENT) return false;
    const tag = name(node);
    if (SKIP.has(tag)) return false;
    if (FORMATTED.has(tag) || wordListParagraph(node)) return true;
    if (tag === "SPAN" && styleHas(node, /font-weight:(bold|[6-9]00)|font-style:italic/)) return true;
    return children(node).some(walk);
  };
  return walk(root);
}

function safeHref(href: string): string | null {
  const value = href.trim();
  if (!value) return null;
  if (/^(https?:|mailto:)/i.test(value)) return value;
  if (/^[a-z][a-z0-9+.-]*:/i.test(value) || value.startsWith("//")) return null;
  return value;
}

/** 網址放進 `(…)` 時需處理的字元 */
const encodeUrl = (url: string) => url.replace(/[\s()<>]/g, (c) => encodeURIComponent(c));

function escapeText(text: string): string {
  return text.replace(/[\\`*_[\]<]/g, (c) => `\\${c}`);
}

/** 行首會被當成區塊語法的字元 */
function escapeLineStart(line: string): string {
  return line.replace(/^(\s*)(#{1,6}\s|>|[-+*]\s|\d+[.)]\s)/, (_, space: string, marker: string) => {
    const digits = /^\d+/.exec(marker);
    if (digits) return `${space}${digits[0]}\\${marker.slice(digits[0].length)}`;
    return `${space}\\${marker}`;
  });
}

function wrap(marker: string, inner: string): string {
  const trimmed = inner.trim();
  if (!trimmed) return inner;
  const lead = inner.slice(0, inner.length - inner.trimStart().length);
  const tail = inner.slice(inner.trimEnd().length);
  return `${lead}${marker}${trimmed}${marker}${tail}`;
}

function codeSpan(text: string): string {
  const longest = Math.max(0, ...(text.match(/`+/g) ?? []).map((run) => run.length));
  const ticks = "`".repeat(longest + 1);
  const pad = text.startsWith("`") || text.endsWith("`") ? " " : "";
  return `${ticks}${pad}${text}${pad}${ticks}`;
}

function inline(node: HtmlNode): string {
  if (node.nodeType === TEXT) {
    return escapeText((node.textContent ?? "").replace(/[\s ]+/g, " "));
  }
  if (node.nodeType !== ELEMENT) return "";
  const tag = name(node);
  if (SKIP.has(tag)) return "";
  const inner = () => children(node).map(inline).join("");
  switch (tag) {
    case "BR":
      return "\n";
    case "STRONG":
    case "B":
      return wrap("**", inner());
    case "EM":
    case "I":
      return wrap("*", inner());
    case "S":
    case "DEL":
    case "STRIKE":
      return wrap("~~", inner());
    case "CODE":
    case "KBD":
    case "SAMP":
    case "TT": {
      const text = (node.textContent ?? "").replace(/[\s ]+/g, " ");
      return text.trim() ? codeSpan(text) : text;
    }
    case "A": {
      const label = inner().trim();
      const href = safeHref(attr(node, "href") ?? "");
      if (!href || href.startsWith("#")) return label;
      return `[${label || escapeText(href)}](${encodeUrl(href)})`;
    }
    case "IMG": {
      const alt = escapeText((attr(node, "alt") ?? "").replace(/\s+/g, " ").trim());
      const src = (attr(node, "src") ?? "").trim();
      // 不下載：只有 http(s) 圖片保留為 Markdown 語法，其他只留替代文字
      return /^https?:\/\//i.test(src) ? `![${alt}](${encodeUrl(src)})` : alt;
    }
    case "SPAN": {
      if (styleHas(node, /mso-list:ignore/)) return "";
      let text = inner();
      if (styleHas(node, /font-weight:(bold|[6-9]00)/)) text = wrap("**", text);
      if (styleHas(node, /font-style:italic/)) text = wrap("*", text);
      return text;
    }
    default:
      return inner();
  }
}

/** 一段行內內容整理成文字：收掉多餘空白、處理行首語法字元 */
function paragraph(nodes: HtmlNode[]): string {
  return nodes
    .map(inline)
    .join("")
    .split("\n")
    .map((line) => escapeLineStart(line.replace(/ +/g, " ").trim()))
    .join("\n")
    .replace(/\n{2,}/g, "\n")
    .trim();
}

function indent(text: string, prefix: string): string {
  const pad = " ".repeat(prefix.length);
  return text
    .split("\n")
    .map((line, index) => (index === 0 ? prefix + line : line ? pad + line : line))
    .join("\n");
}

function tableCell(node: HtmlNode): string {
  return paragraph(children(node)).replace(/\n/g, " ").replace(/\|/g, "\\|");
}

function table(node: HtmlNode): string {
  const rows: HtmlNode[] = [];
  const collect = (current: HtmlNode) => {
    for (const child of children(current)) {
      if (child.nodeType !== ELEMENT) continue;
      const tag = name(child);
      if (tag === "TR") rows.push(child);
      else if (tag === "THEAD" || tag === "TBODY" || tag === "TFOOT") collect(child);
    }
  };
  collect(node);
  const cells = rows
    .map((row) =>
      children(row)
        .filter((cell) => cell.nodeType === ELEMENT && ["TD", "TH"].includes(name(cell)))
        .map(tableCell),
    )
    .filter((row) => row.length > 0);
  if (cells.length === 0) return "";
  const width = Math.max(...cells.map((row) => row.length));
  const line = (row: string[]) =>
    `| ${Array.from({ length: width }, (_, i) => row[i] ?? "").join(" | ")} |`;
  return [line(cells[0]!), line(Array(width).fill("---")), ...cells.slice(1).map(line)].join("\n");
}

function list(node: HtmlNode, ordered: boolean): string {
  const start = Number.parseInt(attr(node, "start") ?? "1", 10);
  let number = Number.isFinite(start) ? start : 1;
  const items: string[] = [];
  for (const child of children(node)) {
    if (child.nodeType !== ELEMENT || name(child) !== "LI") continue;
    const body = renderBlocks(children(child)).join("\n");
    const marker = ordered ? `${number++}. ` : "- ";
    items.push(indent(body, marker));
  }
  return items.join("\n");
}

function block(node: HtmlNode): string[] {
  const tag = name(node);
  if (/^H[1-6]$/.test(tag)) {
    const text = paragraph(children(node)).replace(/\n/g, " ");
    return text ? [`${"#".repeat(Number(tag[1]))} ${text}`] : [];
  }
  switch (tag) {
    case "UL":
    case "OL": {
      const text = list(node, tag === "OL");
      return text ? [text] : [];
    }
    case "BLOCKQUOTE": {
      const inner = renderBlocks(children(node)).join("\n\n");
      return inner ? [inner.split("\n").map((line) => (line ? `> ${line}` : ">")).join("\n")] : [];
    }
    case "PRE": {
      const code = (node.textContent ?? "").replace(/\r\n?/g, "\n").replace(/\n$/, "");
      const longest = Math.max(2, ...(code.match(/`+/g) ?? []).map((run) => run.length));
      const fence = "`".repeat(longest + 1);
      const codeChild = children(node).find((child) => name(child) === "CODE");
      const language = /language-([\w+-]+)/.exec(codeChild ? (attr(codeChild, "class") ?? "") : "")?.[1] ?? "";
      return [`${fence}${language}\n${code}\n${fence}`];
    }
    case "TABLE": {
      const text = table(node);
      return text ? [text] : [];
    }
    case "HR":
      return ["---"];
    default:
      if (wordListParagraph(node)) {
        const text = paragraph(children(node));
        return text ? [`- ${text}`] : [];
      }
      return renderBlocks(children(node));
  }
}

function renderBlocks(nodes: HtmlNode[]): string[] {
  const out: string[] = [];
  let run: HtmlNode[] = [];
  const flush = () => {
    const text = paragraph(run);
    if (text) out.push(text);
    run = [];
  };
  for (const node of nodes) {
    if (node.nodeType === ELEMENT && SKIP.has(name(node))) continue;
    if (node.nodeType === ELEMENT && BLOCK.has(name(node))) {
      flush();
      out.push(...block(node));
    } else if (node.nodeType === TEXT || node.nodeType === ELEMENT) {
      run.push(node);
    }
  }
  flush();
  return out;
}

/** Word 的連續清單段落不留空行 */
function joinBlocks(blocks: string[]): string {
  let out = "";
  blocks.forEach((text, index) => {
    if (index > 0) {
      const tight = text.startsWith("- ") && blocks[index - 1]!.startsWith("- ");
      out += tight ? "\n" : "\n\n";
    }
    out += text;
  });
  return out;
}

/** 把剪貼簿 HTML 的 body 轉成 Markdown（以 `\n` 分行） */
export function htmlToMarkdown(root: HtmlNode): string {
  return joinBlocks(renderBlocks(children(root))).trim();
}

/** 換行符號換成目前文件使用的 */
export function withLineEnding(text: string, document: string): string {
  const normalized = text.replace(/\r\n?/g, "\n");
  return document.includes("\r\n") ? normalized.replace(/\n/g, "\r\n") : normalized;
}
