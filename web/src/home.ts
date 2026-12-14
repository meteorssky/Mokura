// 首頁：資料夾與紙張預覽卡片（DL-068、DL-071）。只使用現有讀取 API，預覽不連網。

import { encodePath, type Summary } from "./api";
import { decode, type Folder, tree } from "./codec";
import { icon, type IconName } from "./icons";
import { button, h } from "./ui";

const RECENT = 8;
const PREVIEW_TAGS = 3;
const FOLDER_SHEETS = 3;
const MAX_CONCURRENT = 4;
/** 一次首頁最多讀幾篇做預覽，避免大資料夾用掉服務端的每分鐘請求額度 */
const MAX_PREVIEWS = 48;
const IMAGE_EXT = /\.(png|jpe?g|gif|webp|svg|bmp|avif)$/i;

export interface NotePreview {
  excerpt: string;
  imageUrl: string | null;
}

export interface HomeCacheEntry {
  key: string;
  preview: NotePreview;
}

export interface HomeActions {
  open: (path: string) => void;
  folder: (path: string) => void;
  create: () => void;
  search: () => void;
  read: (path: string) => Promise<string>;
  cache: Map<string, HomeCacheEntry>;
}

/** 把相對圖片路徑解析成筆記庫內安全的 /api/v1/files/... 網址；遠端或越界一律回傳 null */
export function resolveLocalImage(notePath: string, rawUrl: string): string | null {
  let cleaned = rawUrl.trim();
  if (cleaned.startsWith("<") && cleaned.endsWith(">")) {
    cleaned = cleaned.slice(1, -1).trim();
  } else {
    // 去掉可選的圖片標題 `url "title"` 或 `url 'title'`
    const quoted = cleaned.match(/^(\S+)\s+["'][\s\S]*["']$/);
    if (quoted?.[1]) cleaned = quoted[1];
  }
  const withoutFrag = cleaned.split(/[?#]/)[0] ?? "";
  let decoded: string;
  try {
    decoded = decodeURIComponent(withoutFrag);
  } catch {
    return null;
  }
  if (!decoded || decoded.includes(":") || decoded.startsWith("/") || decoded.startsWith("\\")) {
    return null;
  }
  const baseParts = notePath.split("/").slice(0, -1).filter(Boolean);
  for (const part of decoded.split(/[/\\]/)) {
    if (!part || part === ".") continue;
    if (part === "..") {
      if (baseParts.length === 0) return null;
      baseParts.pop();
    } else {
      baseParts.push(part);
    }
  }
  if (baseParts.length === 0) return null;
  const resolved = baseParts.join("/");
  if (!IMAGE_EXT.test(resolved)) return null;
  return `/api/v1/files/${encodePath(resolved)}`;
}

/** 去掉 front matter 與 Markdown 標記，取出純文字摘要與第一張本機圖片（不可使用 innerHTML） */
export function extractPreview(notePath: string, rawContent: string): NotePreview {
  const normalized = decode(rawContent).text;
  const body = normalized.replace(/^---\n[\s\S]*?\n---(?:\n|$)/, "");

  let imageUrl: string | null = null;
  let inFence = false;
  const lines: string[] = [];

  for (const rawLine of body.split("\n")) {
    const trimmed = rawLine.trim();
    if (/^(?:```|~~~)/.test(trimmed)) {
      inFence = !inFence;
      continue;
    }
    if (!inFence && imageUrl === null) {
      for (const match of rawLine.matchAll(/!\[[^\]]*\]\(([^)\n]+)\)/g)) {
        const candidate = resolveLocalImage(notePath, match[1] ?? "");
        if (candidate) {
          imageUrl = candidate;
          break;
        }
      }
      if (imageUrl === null) {
        for (const match of rawLine.matchAll(/!\[\[([^\]|\n]+)(?:\|[^\]]*)?\]\]/g)) {
          const candidate = resolveLocalImage(notePath, match[1] ?? "");
          if (candidate) {
            imageUrl = candidate;
            break;
          }
        }
      }
    }

    if (!trimmed) continue;
    if (!inFence && /^(?:-{3,}|\*{3,}|_{3,})$/.test(trimmed)) continue;

    let text = rawLine;
    if (!inFence) {
      text = text
        .replace(/!\[([^\]]*)\]\([^)]*\)/g, "$1")
        .replace(/!\[\[([^\]|]+)(?:\|([^\]]*))?\]\]/g, (_, target: string, alias?: string) => alias || target)
        .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
        .replace(/\[\[([^\]|]+)(?:\|([^\]]*))?\]\]/g, (_, target: string, alias?: string) => alias || target)
        .replace(/^\s{0,3}#{1,6}\s+/, "")
        .replace(/^\s*>\s?/, "")
        .replace(/^\s*(?:[-*+]|\d+\.)\s+(?:\[[ xX]\]\s+)?/, "")
        .replace(/[`*_~]/g, "");
    }
    const collapsed = text.replace(/\s+/g, " ").trim();
    if (collapsed) {
      lines.push(collapsed);
      if (lines.length >= 6) break;
    }
  }

  const excerpt = lines.join("\n").slice(0, 240);
  return { excerpt, imageUrl };
}

function cacheKey(note: Summary): string {
  return `${note.hash}:${note.modified}`;
}

/** 資料夾路徑以 / 結尾；首頁本身是空字串 */
export function homeView(notes: Summary[], folder: string, actions: HomeActions): HTMLElement {
  const byPath = new Map(notes.map((note) => [note.path, note]));
  const inside = notes.filter((note) => note.path.startsWith(folder));
  let node: Folder = tree(notes.map((note) => note.path));
  const parts = folder.split("/").filter(Boolean);
  for (const part of parts) node = node.folders.get(part) ?? { folders: new Map(), notes: [] };

  const newest = (list: Summary[]) => [...list].sort((a, b) => b.modified - a.modified);

  // 記錄目前畫面上需要延後補齊預覽的筆記元件
  const pendingTargets = new Map<string, { note: Summary; apply: (preview: NotePreview) => void }[]>();
  const registerTarget = (note: Summary, apply: (preview: NotePreview) => void) => {
    const cached = actions.cache.get(note.path);
    if (cached && cached.key === cacheKey(note)) {
      apply(cached.preview);
      return;
    }
    const list = pendingTargets.get(note.path) ?? [];
    list.push({ note, apply });
    pendingTargets.set(note.path, list);
  };

  const card = (note: Summary) => {
    const where = note.path.slice(folder.length).replace(/[^/]*$/, "").replace(/\/$/, "");
    const title = titleOf(note);
    const bodyEl = h("div", { className: "home-note-body" });
    const excerptEl = h("p", { className: "home-note-excerpt" });
    const imageWrap = h("div", { className: "home-note-thumb", hidden: true });
    bodyEl.append(excerptEl, imageWrap);

    registerTarget(note, (preview) => {
      excerptEl.textContent = preview.excerpt;
      if (preview.imageUrl) {
        const img = h("img", {
          alt: "",
          loading: "lazy",
          decoding: "async",
        });
        img.onerror = () => {
          imageWrap.hidden = true;
          imageWrap.replaceChildren();
        };
        img.src = preview.imageUrl;
        imageWrap.replaceChildren(img);
        imageWrap.hidden = false;
      } else {
        imageWrap.hidden = true;
        imageWrap.replaceChildren();
      }
    });

    return h(
      "button",
      {
        type: "button",
        className: "home-card home-note-card",
        title: note.path,
        attrs: { "aria-label": `${title}（${note.path}）` },
        onclick: () => actions.open(note.path),
      },
      h(
        "div",
        { className: "home-note-paper" },
        where ? h("span", { className: "home-card-where", textContent: where.replaceAll("/", " › ") }) : null,
        h("span", { className: "home-note-title", textContent: title }),
        bodyEl,
        h("span", { className: "home-note-fade", attrs: { "aria-hidden": "true" } }),
      ),
      h(
        "span",
        { className: "home-card-meta" },
        h("span", { textContent: ago(note.modified) }),
        ...(note.tags ?? [])
          .slice(0, PREVIEW_TAGS)
          .map((tag) => h("span", { className: "home-tag", textContent: tag })),
      ),
    );
  };

  const folderCard = (name: string) => {
    const path = `${folder}${name}/`;
    const within = newest(notes.filter((note) => note.path.startsWith(path)));
    const sheetCount = Math.min(FOLDER_SHEETS, Math.max(1, within.length));
    const topNote = within[0];

    const topTitleEl = h("span", {
      className: "home-sheet-title",
      textContent: topNote ? titleOf(topNote) : "空資料夾",
    });
    const topExcerptEl = h("span", { className: "home-sheet-excerpt" });
    const topThumbEl = h("div", { className: "home-sheet-thumb", hidden: true });

    if (topNote) {
      registerTarget(topNote, (preview) => {
        topExcerptEl.textContent = preview.excerpt;
        if (preview.imageUrl) {
          const img = h("img", {
            alt: "",
            loading: "lazy",
            decoding: "async",
          });
          img.onerror = () => {
            topThumbEl.hidden = true;
            topThumbEl.replaceChildren();
          };
          img.src = preview.imageUrl;
          topThumbEl.replaceChildren(img);
          topThumbEl.hidden = false;
        }
      });
    }

    const sheets: HTMLElement[] = [];
    for (let i = sheetCount - 1; i >= 0; i--) {
      if (i === 0) {
        sheets.push(
          h(
            "div",
            { className: "home-folder-sheet is-top" },
            topTitleEl,
            topExcerptEl,
            topThumbEl,
          ),
        );
      } else {
        sheets.push(
          h("div", {
            className: `home-folder-sheet is-back-${i}`,
            attrs: { "aria-hidden": "true" },
          }),
        );
      }
    }

    return h(
      "button",
      {
        type: "button",
        className: "home-card home-folder-card",
        title: path,
        attrs: { "aria-label": `${name} 資料夾，共 ${within.length} 篇筆記` },
        onclick: () => actions.folder(path),
      },
      h("span", { className: "home-folder-tab", attrs: { "aria-hidden": "true" } }),
      h(
        "div",
        { className: "home-folder-back" },
        h("div", { className: "home-folder-sheets" }, ...sheets),
        h(
          "div",
          { className: "home-folder-flap" },
          h(
            "span",
            { className: "home-folder-name" },
            icon("folder", "home-folder-icon"),
            h("span", { textContent: name }),
          ),
          h("span", { className: "home-folder-count", textContent: `${within.length} 篇筆記` }),
        ),
      ),
    );
  };

  const section = (title: string, iconName: IconName, cards: HTMLElement[]) =>
    cards.length
      ? h(
          "section",
          { className: "home-section" },
          h("h3", {}, icon(iconName), h("span", { textContent: title })),
          h("div", { className: "home-grid" }, ...cards),
        )
      : null;

  const crumbs = h("nav", { className: "home-crumbs", attrs: { "aria-label": "位置" } });
  const crumb = (label: string, path: string) =>
    path === folder
      ? h("span", { textContent: label, attrs: { "aria-current": "page" } })
      : h("button", { type: "button", textContent: label, onclick: () => actions.folder(path) });
  crumbs.append(crumb("首頁", ""));
  parts.forEach((part, index) => {
    crumbs.append(
      h("span", { className: "home-crumb-sep", textContent: "›" }),
      crumb(part, `${parts.slice(0, index + 1).join("/")}/`),
    );
  });

  const folders = [...node.folders.keys()].sort((a, b) => a.localeCompare(b, "zh-Hant"));
  const here = newest(node.notes.flatMap((path) => byPath.get(path) ?? []));
  const rootEl = h(
    "div",
    { className: "home", testid: "home" },
    crumbs,
    h(
      "header",
      { className: "home-head" },
      h(
        "div",
        {},
        h("h2", { textContent: parts.at(-1) ?? "Mokura" }),
        h("p", {
          textContent: notes.length
            ? `${inside.length} 篇筆記・${folders.length} 個資料夾`
            : "還沒有筆記。按「新增筆記」開始。",
        }),
      ),
      h(
        "div",
        { className: "home-actions" },
        button("快速開啟（Ctrl+K）", actions.search, { icon: "search", variant: "ghost" }),
        button("新增筆記", actions.create, { icon: "plus", variant: "primary", testid: "home-new" }),
      ),
    ),
    folder ? null : section("最近修改", "history", newest(notes).slice(0, RECENT).map(card)),
    section("資料夾", "folder", folders.map(folderCard)),
    section("筆記", "note", here.map(card)),
    h("p", { className: "home-hint", textContent: "輸入內容會自動存為本機草稿，按下儲存才會寫入正本並建立版本。" }),
  );

  if (pendingTargets.size > 0) {
    // 加入順序是最近修改、資料夾、本層筆記；超過上限的卡片只顯示標題
    const queue = [...pendingTargets.entries()].slice(0, MAX_PREVIEWS);
    window.setTimeout(() => {
      if (!rootEl.isConnected) return;
      let cursor = 0;
      const worker = async () => {
        while (cursor < queue.length && rootEl.isConnected) {
          const item = queue[cursor++];
          if (!item) break;
          const [path, listeners] = item;
          const note = listeners[0]!.note;
          try {
            const content = await actions.read(path);
            if (!rootEl.isConnected) return;
            const preview = extractPreview(path, content);
            actions.cache.set(path, { key: cacheKey(note), preview });
            for (const target of listeners) target.apply(preview);
          } catch {
            // 讀取失敗時維持純標題卡片，不影響瀏覽
          }
        }
      };
      const workers = Math.min(MAX_CONCURRENT, queue.length);
      for (let i = 0; i < workers; i++) void worker();
    }, 0);
  }

  return rootEl;
}

function titleOf(note: Summary): string {
  return note.title || note.path.split("/").pop()!.replace(/\.(md|markdown)$/i, "");
}

function ago(seconds: number): string {
  const elapsed = Date.now() / 1000 - seconds;
  if (elapsed < 60) return "剛剛";
  if (elapsed < 3600) return `${Math.floor(elapsed / 60)} 分鐘前`;
  if (elapsed < 86400) return `${Math.floor(elapsed / 3600)} 小時前`;
  if (elapsed < 86400 * 7) return `${Math.floor(elapsed / 86400)} 天前`;
  return new Date(seconds * 1000).toLocaleDateString("zh-Hant");
}
