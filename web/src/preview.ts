// 預覽（WEB-08、W5）：服務端過濾過的 HTML 放進不允許腳本的沙箱 iframe。

import ALERT_STYLE from "./callout.css?inline";
import { getResolvedTheme, type ResolvedTheme } from "./theme";

const STYLE = `
:root {
  color-scheme: light;
  --pv-bg: #ffffff;
  --pv-text: #1c2026;
  --pv-muted: #5a6370;
  --pv-border: #dce1e8;
  --pv-code-bg: #f3f5f8;
  --pv-quote-bg: #f8fafc;
  --pv-link: #1d5bd6;
  --pv-table-head: #f5f7fa;
}
:root[data-theme="dark"] {
  color-scheme: dark;
  --pv-bg: #181b21;
  --pv-text: #eceff4;
  --pv-muted: #9aa4b2;
  --pv-border: #2c313c;
  --pv-code-bg: #20242c;
  --pv-quote-bg: #1c2027;
  --pv-link: #73b0ff;
  --pv-table-head: #1f232b;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    color-scheme: dark;
    --pv-bg: #181b21;
    --pv-text: #eceff4;
    --pv-muted: #9aa4b2;
    --pv-border: #2c313c;
    --pv-code-bg: #20242c;
    --pv-quote-bg: #1c2027;
    --pv-link: #73b0ff;
    --pv-table-head: #1f232b;
  }
}
* { box-sizing: border-box; }
html, body {
  background: var(--pv-bg);
  color: var(--pv-text);
  margin: 0;
  padding: 0;
}
body {
  font: 15.5px/1.8 "PingFang TC", "Microsoft JhengHei UI", "Noto Sans CJK TC", system-ui, -apple-system, "Segoe UI", sans-serif;
  max-width: 72ch;
  margin-inline: auto;
  padding: 1.5rem clamp(1rem, 3vw, 2rem) 3rem;
  word-wrap: break-word;
  overflow-wrap: anywhere;
}
h1, h2, h3, h4, h5, h6 {
  margin-top: 1.6em;
  margin-bottom: 0.6em;
  line-height: 1.35;
  font-weight: 700;
}
h1:first-child, h2:first-child { margin-top: 0; }
h1 { font-size: 1.75em; padding-bottom: 0.3em; border-bottom: 1px solid var(--pv-border); }
h2 { font-size: 1.4em; padding-bottom: 0.2em; border-bottom: 1px solid var(--pv-border); }
h3 { font-size: 1.18em; }
p { margin: 0.75em 0; }
a { color: var(--pv-link); text-underline-offset: 2px; }
a:focus-visible { outline: 2px solid var(--pv-link); outline-offset: 2px; border-radius: 2px; }
img { max-width: 100%; height: auto; border-radius: 6px; }
pre {
  overflow-x: auto;
  padding: 0.9rem 1rem;
  background: var(--pv-code-bg);
  border: 1px solid var(--pv-border);
  border-radius: 8px;
  font-size: 0.9em;
  line-height: 1.55;
}
code {
  font-family: "Cascadia Code", "Consolas", ui-monospace, monospace;
  font-size: 0.9em;
}
:not(pre) > code {
  background: var(--pv-code-bg);
  padding: 0.15em 0.4em;
  border-radius: 4px;
}
table {
  border-collapse: collapse;
  width: 100%;
  margin: 1rem 0;
  display: block;
  overflow-x: auto;
}
th, td {
  border: 1px solid var(--pv-border);
  padding: 0.45rem 0.75rem;
  text-align: left;
}
th {
  background: var(--pv-table-head);
  font-weight: 600;
}
blockquote {
  margin: 1rem 0;
  padding: 0.5rem 1rem;
  background: var(--pv-quote-bg);
  border-inline-start: 4px solid var(--pv-link);
  border-radius: 0 6px 6px 0;
  color: var(--pv-muted);
}
blockquote > :first-child { margin-top: 0; }
blockquote > :last-child { margin-bottom: 0; }
ul, ol { padding-inline-start: 1.5rem; }
li { margin: 0.25em 0; }
hr { border: 0; border-top: 1px solid var(--pv-border); margin: 1.5rem 0; }
.blocked { text-decoration: line-through; opacity: 0.65; color: var(--pv-muted); }
`;

const NOTE_PREFIX = "#note=";

export class Preview {
  readonly frame: HTMLIFrameElement;
  private ready: Promise<void>;
  private ratio = 0;
  private theme: ResolvedTheme = getResolvedTheme();

  constructor(private readonly openNote: (path: string) => void) {
    this.frame = document.createElement("iframe");
    // 沒有 allow-scripts：內容中的任何腳本都不會執行
    this.frame.setAttribute("sandbox", "allow-same-origin allow-popups allow-popups-to-escape-sandbox");
    this.frame.title = "預覽";
    this.frame.dataset["testid"] = "preview";
    this.ready = new Promise((resolve) => {
      this.frame.addEventListener("load", () => {
        const click = (event: Event) => this.click(event);
        this.frame.contentDocument?.addEventListener("click", click);
        this.frame.contentDocument?.addEventListener("auxclick", click);
        this.applyTheme();
        resolve();
      });
    });
    this.frame.srcdoc = `<!doctype html><html lang="zh-Hant" data-theme="${this.theme}"><head><meta charset="utf-8"><style>${STYLE}${ALERT_STYLE}</style></head><body></body></html>`;
  }

  private applyTheme() {
    const root = this.frame.contentDocument?.documentElement;
    if (root) root.dataset["theme"] = this.theme;
  }

  setTheme(resolved: ResolvedTheme) {
    this.theme = resolved;
    this.applyTheme();
  }

  /** 任何連結都不讓 iframe 自己導覽：站內的由外層處理，其餘開新視窗 */
  private click(event: Event) {
    const anchor = (event.target as Element | null)?.closest("a, area");
    const href = anchor?.getAttribute("href");
    if (!href) return;
    event.preventDefault();
    if (href.startsWith(NOTE_PREFIX)) {
      this.openNote(decodeURIComponent(href.slice(NOTE_PREFIX.length)));
    } else if (href.startsWith("#")) {
      const id = decodeURIComponent(href.slice(1));
      this.frame.contentDocument?.getElementById(id)?.scrollIntoView();
    } else if (/^(https?:|mailto:|\/api\/v1\/files\/)/i.test(href)) {
      // 服務端已過濾協定，這裡再確認一次
      window.open(href, "_blank", "noopener,noreferrer");
    }
  }

  async show(html: string) {
    await this.ready;
    const body = this.frame.contentDocument?.body;
    if (!body) return;
    body.innerHTML = html;
    this.scrollTo(this.ratio);
  }

  /** 依比例同步捲動 */
  scrollTo(ratio: number) {
    this.ratio = ratio;
    const root = this.frame.contentDocument?.documentElement;
    if (root) root.scrollTop = ratio * (root.scrollHeight - root.clientHeight);
  }
}
