// 快速開啟、全文搜尋與指令面板（Ctrl/Cmd+K）及快捷鍵說明（Alt+/）。只使用現有 API 與前端資料。

import { Offline, type Hit } from "./api";
import { icon, type IconName } from "./icons";
import { button, dialog, h } from "./ui";

export const SEARCH_DEBOUNCE_MS = 200;

export const SHORTCUT_ROWS: readonly [string, string][] = [
  ["Ctrl/Cmd + K", "快速開啟筆記、全文搜尋或執行指令"],
  ["Ctrl/Cmd + S", "儲存目前筆記到伺服器"],
  ["Ctrl/Cmd + ,", "開啟或關閉設定"],
  ["Alt + N", "新增筆記"],
  ["Alt + B", "收合／展開筆記庫側邊欄"],
  ["Alt + 1 / 2 / 3", "切換「僅編輯」「並排」「僅預覽」"],
  ["Alt + /", "開啟鍵盤快捷鍵說明"],
  ["Ctrl/Cmd + B / I", "粗體／斜體（編輯區內）"],
  ["Ctrl/Cmd + F", "在編輯器內尋找與取代（CodeMirror）"],
  ["Esc", "關閉對話框、指令面板、側面板、設定頁或抽屜"],
];

export interface CommandItem {
  id: string;
  label: string;
  detail?: string;
  shortcut?: string;
  icon: IconName;
  disabled?: boolean;
  run: () => void;
}

export interface PaletteOptions {
  notes: string[];
  currentPath: string | null;
  commands: CommandItem[];
  openNote: (path: string) => void;
  searchContent: (query: string) => Promise<Hit[]>;
}

export interface PaletteEntry {
  key: string;
  kind: "note" | "content" | "command";
  title: string;
  meta: string;
  snippet?: string;
  shortcut?: string;
  icon: IconName;
  disabled?: boolean;
  run: () => void;
}

export interface PaletteGroups {
  commandOnly: boolean;
  query: string;
  pathNotes: PaletteEntry[];
  contentHits: PaletteEntry[];
  commands: PaletteEntry[];
}

const isComposing = (event: KeyboardEvent) => event.isComposing || event.keyCode === 229;

function noteTitle(path: string): string {
  return path.split("/").pop()?.replace(/\.(md|markdown)$/i, "") ?? path;
}

function snippetOf(hit: Pick<Hit, "conflict_of" | "snippet">): string {
  return (hit.conflict_of ? "［衝突副本］" : "") + hit.snippet;
}

/** 組合分組結果並去重：同一篇若已在檔名／路徑組，就不在內文組重複，改把片段顯示在該列 */
export function buildPaletteGroups(
  rawInput: string,
  options: PaletteOptions,
  hits: Hit[],
): PaletteGroups {
  const raw = rawInput.trim();
  const commandOnly = raw.startsWith(">");
  const q = (commandOnly ? raw.slice(1) : raw).trim().toLowerCase();

  const matchedPaths = commandOnly
    ? []
    : options.notes
        .filter((path) => !q || path.toLowerCase().includes(q))
        .slice(0, q ? 12 : 6);

  const displayedPaths = new Set(matchedPaths);
  const hitByPath = new Map(hits.map((hit) => [hit.path, hit]));

  const pathNotes: PaletteEntry[] = matchedPaths.map((path) => {
    const hit = q ? hitByPath.get(path) : undefined;
    const snippet = hit ? snippetOf(hit) : "";
    return {
      key: `note:${path}`,
      kind: "note",
      title: noteTitle(path),
      meta: path + (path === options.currentPath ? "（目前開啟）" : ""),
      ...(snippet ? { snippet } : {}),
      icon: "note",
      run: () => options.openNote(path),
    };
  });

  const contentHits: PaletteEntry[] =
    commandOnly || !q
      ? []
      : hits
          .filter((hit) => !displayedPaths.has(hit.path))
          .map((hit) => ({
            key: `content:${hit.path}`,
            kind: "content",
            title: hit.title || noteTitle(hit.path),
            meta: hit.path + (hit.path === options.currentPath ? "（目前開啟）" : ""),
            snippet: snippetOf(hit),
            icon: "search",
            run: () => options.openNote(hit.path),
          }));

  const commandRank = (cmd: CommandItem): number => {
    if (!q) return 0;
    const label = cmd.label.toLowerCase();
    if (label === q) return 0;
    if (label.includes(q)) return 1;
    if (cmd.detail?.toLowerCase().includes(q)) return 2;
    return -1;
  };
  const commands: PaletteEntry[] = options.commands
    .map((cmd) => ({ cmd, rank: commandRank(cmd) }))
    .filter((item) => item.rank >= 0)
    .sort((a, b) => a.rank - b.rank)
    .map(({ cmd }) => ({
      key: `cmd:${cmd.id}`,
      kind: "command",
      title: cmd.label,
      meta: cmd.detail ?? "指令",
      ...(cmd.shortcut ? { shortcut: cmd.shortcut } : {}),
      ...(cmd.disabled ? { disabled: true } : {}),
      icon: cmd.icon,
      run: cmd.run,
    }));

  return { commandOnly, query: q, pathNotes, contentHits, commands };
}

type SearchState =
  | { status: "idle"; hits: [] }
  | { status: "loading"; hits: Hit[] }
  | { status: "done"; hits: Hit[] }
  | { status: "error"; hits: []; message: string };

export function openPalette(options: PaletteOptions) {
  if (document.querySelector("dialog[open]")) return;

  const modal = h("dialog", {
    className: "palette-dialog",
    testid: "palette",
    attrs: { "aria-label": "快速開啟筆記、搜尋內文或執行指令" },
  });
  const input = h("input", {
    type: "search",
    className: "palette-input",
    placeholder: "搜尋檔名、筆記內文，或輸入 > 執行指令…",
    testid: "palette-input",
    attrs: { "aria-label": "搜尋筆記或指令" },
  });
  const list = h("div", {
    className: "palette-list",
    testid: "palette-list",
    attrs: { role: "listbox" },
  });

  let entries: PaletteEntry[] = [];
  let selected = 0;
  let searchSeq = 0;
  let debounceTimer = 0;
  let searchState: SearchState = { status: "idle", hits: [] };

  const close = () => {
    searchSeq += 1;
    window.clearTimeout(debounceTimer);
    modal.close();
  };

  const renderRow = (entry: PaletteEntry, index: number) =>
    h(
      "button",
      {
        type: "button",
        disabled: Boolean(entry.disabled),
        className: [
          "palette-item",
          index === selected ? "is-selected" : "",
          entry.disabled ? "is-disabled" : "",
        ]
          .filter(Boolean)
          .join(" "),
        attrs: {
          role: "option",
          "aria-selected": String(index === selected),
          ...(entry.disabled ? { "aria-disabled": "true" } : {}),
        },
        onclick: () => {
          if (entry.disabled) return;
          close();
          entry.run();
        },
      },
      icon(entry.icon, "palette-item-icon"),
      h(
        "span",
        { className: "palette-item-text" },
        h("span", { className: "palette-item-title", textContent: entry.title }),
        h("span", { className: "palette-item-meta", textContent: entry.meta }),
        entry.snippet
          ? h("span", { className: "palette-item-snippet", textContent: entry.snippet })
          : null,
      ),
      entry.shortcut ? h("kbd", { className: "kbd", textContent: entry.shortcut }) : null,
    );

  const renderList = () => {
    const groups = buildPaletteGroups(input.value, options, searchState.hits);
    entries = [...groups.pathNotes, ...groups.contentHits, ...groups.commands];
    if (selected >= entries.length) selected = Math.max(0, entries.length - 1);
    if (entries[selected]?.disabled) {
      const firstEnabled = entries.findIndex((entry) => !entry.disabled);
      if (firstEnabled >= 0) selected = firstEnabled;
    }

    const nodes: HTMLElement[] = [];
    let cursor = 0;
    const appendGroup = (label: string, testid: string, items: PaletteEntry[], note?: HTMLElement) => {
      if (!items.length && !note) return;
      nodes.push(h("div", { className: "palette-group-title", testid, textContent: label }));
      for (const item of items) {
        nodes.push(renderRow(item, cursor++));
      }
      if (note) nodes.push(note);
    };

    appendGroup(
      groups.query ? "檔名／路徑符合" : "筆記",
      "palette-group-path",
      groups.pathNotes,
    );

    if (!groups.commandOnly && groups.query) {
      const statusNode =
        searchState.status === "loading" && !groups.contentHits.length
          ? h("p", { className: "palette-status", textContent: "搜尋內文中…" })
          : searchState.status === "error"
            ? h("p", {
                className: "palette-status is-error",
                attrs: { role: "status" },
                textContent: searchState.message,
              })
            : undefined;
      appendGroup("內文命中", "palette-group-content", groups.contentHits, statusNode);
    }

    appendGroup("指令", "palette-group-commands", groups.commands);

    if (!nodes.length) {
      list.replaceChildren(
        h("p", { className: "palette-empty", textContent: "沒有符合的筆記或指令" }),
      );
      return;
    }

    list.replaceChildren(...nodes);
    list.querySelector(".palette-item.is-selected")?.scrollIntoView({ block: "nearest" });
  };

  const scheduleSearch = () => {
    window.clearTimeout(debounceTimer);
    searchSeq += 1;
    const seq = searchSeq;
    const raw = input.value.trim();
    const commandOnly = raw.startsWith(">");
    if (!raw || commandOnly) {
      searchState = { status: "idle", hits: [] };
      renderList();
      return;
    }
    searchState = { status: "loading", hits: [] };
    renderList();
    debounceTimer = window.setTimeout(async () => {
      try {
        const hits = await options.searchContent(raw);
        if (seq !== searchSeq || !modal.isConnected) return;
        searchState = { status: "done", hits };
      } catch (error) {
        if (seq !== searchSeq || !modal.isConnected) return;
        searchState = {
          status: "error",
          hits: [],
          message:
            error instanceof Offline ? "離線中，內文搜尋暫不可用" : "內文搜尋失敗",
        };
      }
      renderList();
    }, SEARCH_DEBOUNCE_MS);
  };

  input.oninput = () => {
    selected = 0;
    scheduleSearch();
  };

  input.onkeydown = (event) => {
    if (isComposing(event)) return;
    const stepSelection = (delta: 1 | -1) => {
      if (!entries.length) return;
      for (let i = 1; i <= entries.length; i++) {
        const candidate = (selected + delta * i + entries.length) % entries.length;
        if (!entries[candidate]?.disabled) {
          selected = candidate;
          renderList();
          return;
        }
      }
      selected = (selected + delta + entries.length) % entries.length;
      renderList();
    };
    if (event.key === "ArrowDown") {
      event.preventDefault();
      stepSelection(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      stepSelection(-1);
    } else if (event.key === "Enter") {
      event.preventDefault();
      const target = entries[selected];
      if (target && !target.disabled) {
        close();
        target.run();
      }
    } else if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
    }
  };

  modal.onclick = (event) => {
    if (event.target === modal) close();
  };
  modal.onclose = () => {
    searchSeq += 1;
    window.clearTimeout(debounceTimer);
    modal.remove();
  };

  modal.append(
    h(
      "div",
      { className: "palette-head" },
      icon("search", "palette-search-icon"),
      input,
      button("", close, {
        icon: "close",
        variant: "ghost",
        ariaLabel: "關閉快速開啟",
        className: "icon-only",
      }),
    ),
    list,
    h(
      "div",
      { className: "palette-foot" },
      h("span", { textContent: "↑↓ 選擇" }),
      h("span", { textContent: "Enter 開啟" }),
      h("span", { textContent: "輸入 > 只顯示指令" }),
      h("span", { textContent: "Esc 關閉" }),
    ),
  );

  document.body.append(modal);
  renderList();
  modal.showModal();
  input.focus();
}

export async function showShortcuts() {
  if (document.querySelector("dialog[open]")) return;
  await dialog(
    "鍵盤快捷鍵",
    [
      h(
        "ul",
        { className: "shortcut-list", testid: "shortcut-list" },
        ...SHORTCUT_ROWS.map(([keys, desc]) =>
          h(
            "li",
            { className: "shortcut-row" },
            h("span", { textContent: desc }),
            h("kbd", { className: "kbd", textContent: keys }),
          ),
        ),
      ),
      h("p", {
        className: "dialog-desc",
        textContent: "提示：在雙欄分隔線按左右方向鍵可調整編輯／預覽比例；中文輸入法組字期間不會觸發快捷鍵。",
      }),
    ],
    [["close", "關閉"]],
    { className: "dialog-compact", primary: "close" },
  );
}
