// 首頁：主欄寫讀（輸入框、短記錄流、繼續寫）加側欄找（釘選、最近修改、資料夾）（DL-114、DL-116）；資料夾內頁沿用卡片版面。只使用現有讀取 API，預覽不連網。

import "./home.css";
import { encodePath, type PinItem, type PinKind, type Summary } from "./api";
import { memoFileDateKey } from "./calendar";
import { decode, type Folder, tree } from "./codec";
import { CONTINUE_BELOW } from "./memos";
import { icon, type IconName } from "./icons";
import { button, h } from "./ui";

/** 側欄「最近修改」單行清單的篇數 */
const RECENT = 8;
/** 「繼續寫」列出的最近筆記篇數 */
const CONTINUE_MAX = 6;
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
  memoComposer?: HTMLElement | null;
  memoStream?: HTMLElement | null;
  /** 短記錄則數（含待送出）；尚未載入時為 null */
  memoCount?: number | null;
  pins?: PinItem[];
  pinsError?: string | null;
  togglePin?: (path: string, kind: PinKind) => void;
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

/** 筆記所在資料夾的顯示文字；根目錄回傳空字串 */
function whereOf(path: string): string {
  return path.replace(/[^/]*$/, "").replace(/\/$/, "").replaceAll("/", " › ");
}

export interface HomeCardKit {
  noteCard: (note: Summary, forceShowWhere?: boolean) => HTMLElement;
  folderCard: (folderPath: string, name: string, showParent?: boolean) => HTMLElement;
  noteRow: (note: Summary) => HTMLElement;
  folderRow: (folderPath: string, name: string) => HTMLElement;
  continueItem: (note: Summary) => HTMLElement;
  flushPreviews: (rootEl: HTMLElement) => void;
}

/** 建立首頁／日期畫面共用的筆記卡片、資料夾卡片、側欄單行清單與延後預覽載入器 */
export function createHomeCardKit(
  notes: readonly Summary[],
  folder: string,
  actions: Pick<HomeActions, "open" | "folder" | "read" | "cache" | "pins" | "togglePin">,
): HomeCardKit {
  const pinnedKeys = new Set(
    (actions.pins ?? []).map((pin) => `${pin.kind}:${pin.path.toLowerCase()}`),
  );
  const isPinned = (path: string, kind: PinKind) => pinnedKeys.has(`${kind}:${path.toLowerCase()}`);
  const newest = (list: readonly Summary[]) => [...list].sort((a, b) => b.modified - a.modified);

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

  /** 包上釘選按鈕；卡片與清單列共用，wrapClass 決定版面（卡片的按鈕浮在右上角，清單列的按鈕在列內） */
  const wrapCard = (
    cardBtn: HTMLElement,
    path: string,
    kind: PinKind,
    label: string,
    wrapClass = "home-card-wrap",
  ): HTMLElement => {
    if (!actions.togglePin) return cardBtn;
    const pinned = isPinned(path, kind);
    const pinLabel = pinned ? `取消釘選 ${label}` : `釘選 ${label}`;
    const pinBtn = h(
      "button",
      {
        type: "button",
        className: `home-pin-btn${pinned ? " is-pinned" : ""}`,
        testid: "pin-toggle",
        title: pinned ? "取消釘選" : "釘選",
        attrs: {
          "aria-label": pinLabel,
          "aria-pressed": String(pinned),
        },
        onclick: (event) => {
          event.stopPropagation();
          actions.togglePin?.(path, kind);
        },
      },
      icon("pin"),
    );
    return h(
      "div",
      {
        className: `${wrapClass}${kind === "folder" ? " is-folder" : ""}${pinned ? " is-pinned" : ""}`,
        attrs: { "data-pin-path": path, "data-pin-kind": kind },
      },
      cardBtn,
      pinBtn,
    );
  };

  const noteCard = (note: Summary, forceShowWhere = false) => {
    const where = forceShowWhere
      ? note.path.replace(/[^/]*$/, "").replace(/\/$/, "")
      : note.path.slice(folder.length).replace(/[^/]*$/, "").replace(/\/$/, "");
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

    const cardBtn = h(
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
    return wrapCard(cardBtn, note.path, "note", title);
  };

  const folderCard = (folderPath: string, name: string, showParent = false) => {
    const path = `${folderPath}/`;
    const within = newest(notes.filter((note) => note.path.startsWith(path)));
    const sheetCount = Math.min(FOLDER_SHEETS, Math.max(1, within.length));
    const topNote = within[0];
    const parentWhere =
      showParent && folderPath.includes("/")
        ? folderPath.replace(/\/[^/]*$/, "").replaceAll("/", " › ")
        : "";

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

    const folderBtn = h(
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
          parentWhere ? h("span", { className: "home-card-where", textContent: parentWhere }) : null,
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
    return wrapCard(folderBtn, folderPath, "folder", name);
  };

  /** 側欄單行清單的筆記：標題、資料夾（可省略）、時間 */
  const noteRow = (note: Summary) => {
    const title = titleOf(note);
    const where = whereOf(note.path) || "根目錄";
    const rowBtn = h(
      "button",
      {
        type: "button",
        className: "home-row",
        title: note.path,
        attrs: { "aria-label": `${title}（${note.path}）` },
        onclick: () => actions.open(note.path),
      },
      h("span", { className: "home-row-title", textContent: title }),
      h("span", { className: "home-row-where", textContent: where }),
      h("span", { className: "home-row-time", textContent: ago(note.modified) }),
    );
    return wrapCard(rowBtn, note.path, "note", title, "home-row-wrap");
  };

  /** 側欄精簡清單的資料夾：名稱與篇數 */
  const folderRow = (folderPath: string, name: string) => {
    const path = `${folderPath}/`;
    const count = notes.filter((note) => note.path.startsWith(path)).length;
    const rowBtn = h(
      "button",
      {
        type: "button",
        className: "home-row home-folder-row",
        title: path,
        attrs: { "aria-label": `${name} 資料夾，共 ${count} 篇筆記` },
        onclick: () => actions.folder(path),
      },
      icon("folder", "home-row-icon"),
      h("span", { className: "home-row-title", textContent: name }),
      h("span", { className: "home-row-where", textContent: `${count} 篇` }),
    );
    return wrapCard(rowBtn, folderPath, "folder", name, "home-row-wrap");
  };

  /** 「繼續寫」的項目：標題、資料夾與時間，以及可取得時的兩行摘要 */
  const continueItem = (note: Summary) => {
    const title = titleOf(note);
    const where = whereOf(note.path);
    const excerptEl = h("p", { className: "home-continue-excerpt" });
    registerTarget(note, (preview) => {
      excerptEl.textContent = preview.excerpt;
    });
    const itemBtn = h(
      "button",
      {
        type: "button",
        className: "home-continue-item",
        title: note.path,
        attrs: { "aria-label": `${title}（${note.path}）` },
        onclick: () => actions.open(note.path),
      },
      h("span", { className: "home-continue-title", textContent: title }),
      h(
        "span",
        { className: "home-continue-meta" },
        where ? h("span", { className: "home-card-where", textContent: where }) : null,
        h("span", { textContent: ago(note.modified) }),
      ),
      excerptEl,
    );
    return wrapCard(itemBtn, note.path, "note", title, "home-continue-wrap");
  };

  const flushPreviews = (rootEl: HTMLElement) => {
    if (pendingTargets.size === 0) return;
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
  };

  return { noteCard, folderCard, noteRow, folderRow, continueItem, flushPreviews };
}

/** 資料夾路徑以 / 結尾；首頁本身是空字串 */
export function homeView(
  notes: Summary[],
  folder: string,
  actions: HomeActions,
  allFolders: string[] = [],
): HTMLElement {
  const byPath = new Map(notes.map((note) => [note.path, note]));
  const knownFolderSet = new Set<string>(allFolders.map((f) => f.toLowerCase()));
  for (const note of notes) {
    const segs = note.path.split("/");
    let cur = "";
    for (let i = 0; i < segs.length - 1; i++) {
      cur = cur ? `${cur}/${segs[i]}` : segs[i]!;
      knownFolderSet.add(cur.toLowerCase());
    }
  }

  const inside = notes.filter((note) => note.path.startsWith(folder));
  let node: Folder = tree(notes.map((note) => note.path));
  const parts = folder.split("/").filter(Boolean);
  for (const part of parts) node = node.folders.get(part) ?? { folders: new Map(), notes: [] };

  const newest = (list: Summary[]) => [...list].sort((a, b) => b.modified - a.modified);
  const { noteCard: card, folderCard, noteRow, folderRow, continueItem, flushPreviews } = createHomeCardKit(
    notes,
    folder,
    actions,
  );

  const section = (title: string, iconName: IconName, cards: HTMLElement[], testid?: string) =>
    cards.length
      ? h(
          "section",
          { className: "home-section", ...(testid ? { testid } : {}) },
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
  const hintEl = h("p", {
    className: "home-hint",
    textContent: "輸入內容會自動存為本機草稿，按下儲存才會寫入正本並建立版本。",
  });

  // 首頁根目錄才有主欄寫讀與側欄找；資料夾內頁維持卡片版面（DL-114）
  const isRoot = folder === "";
  const memoCount = actions.memoCount ?? null;
  const continuing = isRoot && actions.memoComposer != null && memoCount !== null && memoCount < CONTINUE_BELOW;

  let bodyContent: HTMLElement[];
  if (!isRoot) {
    bodyContent = [
      section(
        "資料夾",
        "folder",
        folders.map((name) => folderCard(`${folder}${name}`, name)),
        "home-folders",
      ),
      section("筆記", "note", here.map((note) => card(note)), "home-notes"),
      hintEl,
    ].filter((el): el is HTMLElement => el !== null);
  } else {
    const pinCards: HTMLElement[] = [];
    for (const pin of actions.pins ?? []) {
      if (pin.kind === "note") {
        const note = byPath.get(pin.path);
        if (note) pinCards.push(card(note, true));
      } else if (knownFolderSet.has(pin.path.toLowerCase())) {
        const displayName = pin.path.split("/").pop() ?? pin.path;
        pinCards.push(folderCard(pin.path, displayName, true));
      }
    }

    const pinsBody = actions.pinsError
      ? h("p", { className: "home-pins-error", testid: "pins-error", textContent: actions.pinsError })
      : pinCards.length
        ? h("div", { className: "home-grid home-pins-grid" }, ...pinCards)
        : h("p", {
            className: "home-pins-empty",
            testid: "pins-empty",
            textContent: "尚無釘選項目，可從卡片或左側清單右鍵釘選筆記與資料夾。",
          });

    const pinsSection = h(
      "section",
      { className: "home-section home-slot-pins", testid: "home-pins" },
      h("h3", {}, icon("pin"), h("span", { textContent: "釘選" })),
      pinsBody,
    );

    const composerSlot = actions.memoComposer
      ? h("div", { className: "home-slot-composer" }, actions.memoComposer)
      : null;
    const streamSlot = actions.memoStream
      ? h("div", { className: "home-slot-stream" }, actions.memoStream)
      : null;

    // 每日短記錄檔（journal/年/日期.md）是短記錄的容器，不算一般筆記，不放進繼續寫與最近修改
    const writable = newest(notes.filter((note) => memoFileDateKey(note.path) === null));

    // 「繼續寫」：短記錄不足時，主欄接最近修改的筆記（DL-116）
    const continueList = continuing ? writable.slice(0, CONTINUE_MAX) : [];
    const continueSection = continueList.length
      ? h(
          "section",
          { className: "home-section home-slot-continue", testid: "home-continue" },
          h("h3", {}, icon("note"), h("span", { textContent: "繼續寫" })),
          h("div", { className: "home-continue-list" }, ...continueList.map((note) => continueItem(note))),
        )
      : null;

    // 側欄「最近修改」：繼續寫出現時不重複顯示
    const recentList = continuing ? [] : writable.slice(0, RECENT);
    const recentSection = recentList.length
      ? h(
          "section",
          { className: "home-section home-slot-recent", testid: "home-recent" },
          h("h3", {}, icon("history"), h("span", { textContent: "最近修改" })),
          h("div", { className: "home-row-list" }, ...recentList.map((note) => noteRow(note))),
        )
      : null;

    const folderSection = folders.length
      ? h(
          "section",
          { className: "home-section home-slot-folders", testid: "home-folders" },
          h("h3", {}, icon("folder"), h("span", { textContent: "資料夾" })),
          h("div", { className: "home-row-list" }, ...folders.map((name) => folderRow(name, name))),
        )
      : null;

    const mainCol = h(
      "div",
      { className: "home-main", testid: "home-main" },
      composerSlot,
      streamSlot,
      continueSection,
    );
    const sideCol = h(
      "div",
      { className: "home-side", testid: "home-side" },
      pinsSection,
      recentSection,
      folderSection,
    );

    bodyContent = [h("div", { className: "home-layout" }, mainCol, sideCol), hintEl];
  }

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
            : isRoot
              ? "還沒有筆記。從頂列的「新增」開始，或直接在上方寫短記錄。"
              : "還沒有筆記。按「新增筆記」開始。",
        }),
      ),
      // 首頁根目錄的快速開啟與新增已在頂列，不重複放置（DL-114）
      isRoot
        ? null
        : h(
            "div",
            { className: "home-actions" },
            button("快速開啟（Ctrl+K）", actions.search, { icon: "search", variant: "ghost" }),
            button("新增筆記", actions.create, { icon: "plus", variant: "primary", testid: "home-new" }),
          ),
    ),
    ...bodyContent,
  );

  flushPreviews(rootEl);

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
