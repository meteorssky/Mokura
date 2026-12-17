// Mokura Web 編輯器。業務規則（檔名、連結安全、渲染、權限）都在服務端，這裡只做介面。

import { getThemePref, initTheme, setThemePref, subscribeTheme, type ThemePref } from "./theme";
import "./style.css";
import "./calendar.css";
import "./toolbar.css";
import { Api, ApiError, type Capabilities, Offline, type PinItem, type PinKind, type Summary } from "./api";
import { memoFileDateKey, SidebarCalendar } from "./calendar";
import { type Folder, relativeLink, tree } from "./codec";
import { Drafts } from "./drafts";
import { diffView, Editor } from "./editor";
import { loadWritingModes, saveWritingModes, type WritingModes } from "./focus";
import { dayView } from "./dayview";
import { homeView, type HomeCacheEntry } from "./home";
import { openHistoryModal } from "./history";
import type { FormatKind } from "./format";
import { MemoController, PendingMemoStore } from "./memos";
import { AddMenuController } from "./menu";
import { icon, type IconName } from "./icons";
import { type CommandItem, openPalette, showShortcuts } from "./palette";
import { type PopupMenu, createPopupMenu } from "./popup-menu";
import * as panels from "./panels";
import { Preview } from "./preview";
import { ProjectScope } from "./projects";
import { type SaveResult, NoteSession } from "./session";
import {
  type SettingsSection,
  settingsHash,
  settingsHistoryDepth,
  settingsHistoryState,
  settingsSectionFromHash,
  settingsView,
} from "./settings";
import { ask, button, confirmed, dialog, download, h } from "./ui";

// 第一次繪製前先套用主題，避免切換或重新整理閃爍
initTheme();

const DRAFT_DELAY = 500;
const PREVIEW_DELAY = 300;
const PRESENCE_PERIOD = 10_000;

type ViewMode = "edit" | "split" | "preview";
type MessageKind = "info" | "success" | "warn" | "error";

const api = new Api();
// 不用 crypto.randomUUID：它只在 HTTPS 或 localhost 存在，明文 HTTP（DL-061）會整頁空白。
const client = Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) =>
  b.toString(16).padStart(2, "0"),
).join("");
const root = document.getElementById("app")!;
const narrowQuery = window.matchMedia("(max-width: 900px)");

let drafts: Drafts;
let session: NoteSession | null = null;
let notes: Summary[] = [];
let folders: string[] = [];
let pins: PinItem[] = [];
let pinsError: string | null = null;
let notesLoaded = false;
const isPinnedItem = (path: string, kind: PinKind) =>
  pins.some((item) => item.kind === kind && item.path.toLowerCase() === path.toLowerCase());
// 目前的專案或群組（W14）；只影響檔案樹、首頁與搜尋
const projectScope = new ProjectScope({
  load: () => api.projects(),
  search: (query, collection) => api.search(query, collection),
  changed: () => renderTree(),
});
const shownNotes = () => projectScope.filter(notes);
const shownFolders = () => projectScope.filterFolders(folders, shownNotes());
const addMenu = new AddMenuController({
  createNote: (folderPrefix) => void guard(createNote(folderPrefix)),
  createMemo: () => void guard(createMemoFromMenu()),
  createFolder: (folderPrefix) => void guard(createFolder(folderPrefix)),
  isPinned: isPinnedItem,
  togglePin: (path, kind) => void guard(togglePin(path, kind)),
});
const calendar = new SidebarCalendar(() => {
  void guard(handleCalendarChange());
});
let noteLimit = 1024 * 1024;
let capabilitiesInfo: Capabilities | null = null;
let draftTimer = 0;
let previewTimer = 0;
let online = true;
let draftError = false;
let conflictPending = false;
let remoteWarning = false;
let activePanel: panels.PanelKind | null = null;
let panelSeq = 0;
let settingsOpen = false;
let settingsHandle: ReturnType<typeof settingsView> | null = null;
let viewMode: ViewMode = narrowQuery.matches ? "edit" : "split";
let sidebarOpen = !narrowQuery.matches;
let splitRatio = 50;
// 展開中的資料夾路徑（DL-109）：預設收合；只存在本次頁面記憶體，重新整理後回到收合
const expanded = new Set<string>();

/** 展開通往 path 的上層資料夾（path 為資料夾時連同它本身展開），讓該項目看得到 */
function revealInTree(path: string, isFolder = false) {
  const segments = path.split("/").filter(Boolean);
  const count = isFolder ? segments.length : segments.length - 1;
  let prefix = "";
  for (let i = 0; i < count; i++) {
    prefix = prefix ? `${prefix}/${segments[i]}` : segments[i]!;
    expanded.add(prefix);
  }
}

const files = h("nav", {
  className: "files",
  testid: "files",
  attrs: { "aria-label": "筆記檔案樹" },
});
const messageText = h("span", { className: "message-text" });
const messageIcon = h("span", { className: "message-icon" });
const messageClose = button("", () => notify(""), {
  icon: "close",
  variant: "ghost",
  ariaLabel: "關閉提示訊息",
  className: "icon-only message-close",
});
const message = h(
  "div",
  {
    className: "message",
    testid: "message",
    hidden: true,
    attrs: { role: "status", "aria-live": "polite" },
  },
  messageIcon,
  messageText,
  messageClose,
);

const state = h("span", { className: "status-text", testid: "state" });
const stateIcon = h("span", { className: "status-icon" });
const statePill = h(
  "span",
  { className: "status-pill", attrs: { role: "status", "aria-live": "polite" } },
  stateIcon,
  state,
);
const where = h("span", { className: "where", testid: "where" });
const hint = h("span", { className: "hint", testid: "hint" });
const others = h("span", { className: "others", testid: "others" });
const previewLoading = h("span", {
  className: "preview-loading",
  hidden: true,
  textContent: "更新預覽中…",
});

const editorHost = h("div", { className: "editor" });
const preview = new Preview((path) => void guard(open(path)));
const editor = new Editor(editorHost, {
  change: (text) => {
    if (!session) return;
    session.edit(text);
    window.clearTimeout(draftTimer);
    draftTimer = window.setTimeout(() => void keepDraft(), DRAFT_DELAY);
    schedulePreview();
    showState();
  },
  save: () => {
    if (document.querySelector("dialog[open]")) return;
    void guard(save());
  },
  files: (list) => void guard(upload(list)),
  scroll: (ratio) => preview.scrollTo(ratio),
  notes: () => notes,
});

// 專注模式與打字機模式（E30）：記在這個瀏覽器，開啟專注時收起側欄、關閉時還原
let writing = loadWritingModes();
let sidebarBeforeFocus: boolean | null = null;
editor.setWritingModes(writing);
if (writing.focus) {
  sidebarBeforeFocus = sidebarOpen;
  sidebarOpen = false;
}

function setWriting(next: WritingModes) {
  if (next.focus !== writing.focus) {
    if (next.focus) {
      sidebarBeforeFocus = sidebarOpen;
      sidebarOpen = false;
    } else {
      sidebarOpen = sidebarBeforeFocus ?? sidebarOpen;
      if (narrowQuery.matches) sidebarOpen = false;
      sidebarBeforeFocus = null;
    }
  }
  writing = next;
  saveWritingModes(writing);
  editor.setWritingModes(writing);
  syncChrome();
  editor.focus();
}

let sidebarEl: HTMLElement;
let sidebarBackdropEl: HTMLElement;
let workspaceEl: HTMLElement;
let panesEl: HTMLElement;
let splitterEl: HTMLElement;
let emptyStateEl: HTMLElement;
let settingsOverlayEl: HTMLElement;
let contextBarEl: HTMLElement;
/** 首頁目前瀏覽的資料夾（以 / 結尾，空字串是首頁） */
let homeFolder = "";
const homeCache = new Map<string, HomeCacheEntry>();
const pendingMemoStore = new PendingMemoStore();
const memoController = new MemoController({
  api,
  store: pendingMemoStore,
  openNote: (path) => void guard(open(path)),
  notify,
  vaultChanged: () => void refresh(),
  confirmDelete: (memo) =>
    confirmed("刪除短記錄？", `確定要刪除 ${memo.date} ${memo.time} 這則短記錄嗎？`, "刪除"),
  // 短記錄跨過「繼續寫」門檻時重新排版首頁（DL-116）
  onStreamStateChange: () => renderHome(),
});
let previewEmptyEl: HTMLElement;
let sidePanelEl: HTMLElement;
let sidePanelTitleEl: HTMLElement;
let sidePanelBodyEl: HTMLElement;
let sidePanelBackdropEl: HTMLElement;
let sidebarToggleBtn: HTMLButtonElement;
let moreMenuBtn: HTMLButtonElement;
let moreBadgeEl: HTMLElement;
let moreMenu: PopupMenu | null = null;
let docMenu: PopupMenu | null = null;
let saveBtn: HTMLButtonElement;
let historyBtn: HTMLButtonElement;

const viewButtons = new Map<ViewMode, HTMLButtonElement>();
const panelButtons = new Map<panels.PanelKind, HTMLButtonElement>();
let themeToggleBtn: HTMLButtonElement;
let settingsBtn: HTMLButtonElement;
const THEME_LABELS: Record<ThemePref, string> = { system: "跟隨系統", light: "淺色", dark: "深色" };
const THEME_ICONS = { system: "monitor", light: "sun", dark: "moon" } as const;

/** 跟隨系統 → 與系統相反 → 與系統相同 → 跟隨系統；第一下一定看得出變化 */
function nextThemePref(): ThemePref {
  const systemDark = window.matchMedia("(prefers-color-scheme: dark)").matches;
  const [first, second]: ThemePref[] = systemDark ? ["light", "dark"] : ["dark", "light"];
  const current = getThemePref();
  return current === "system" ? first! : current === first ? second! : "system";
}

function setPanelWide(wide: boolean) {
  sidePanelEl.classList.toggle("wide", wide);
}

function closePanel() {
  panelSeq += 1;
  activePanel = null;
  sidePanelEl.hidden = true;
  sidePanelBackdropEl.hidden = true;
  setPanelWide(false);
  sidePanelBodyEl.replaceChildren();
  syncChrome();
}

/** 關閉「更多」與文件「⋯」選單（DL-102） */
function closeMenus() {
  moreMenu?.close();
  docMenu?.close();
}

const host: panels.Host = {
  api,
  current: () => (session ? { path: session.path, text: session.text } : null),
  open: (path) => open(path, true),
  refresh,
  notify,
  openPanel: async (kind, title, load, toggle = false) => {
    closeMenus();
    if (toggle && activePanel === kind && !sidePanelEl.hidden) {
      closePanel();
      return;
    }
    const seq = ++panelSeq;
    activePanel = kind;
    setPanelWide(false);
    sidePanelTitleEl.textContent = title;
    sidePanelEl.hidden = false;
    sidePanelBackdropEl.hidden = !window.matchMedia("(max-width: 1200px)").matches;
    sidePanelBodyEl.replaceChildren(h("p", { className: "loading-inline", textContent: "載入中…" }));
    syncChrome();

    const container = h("div", { className: "side-panel-content" });
    try {
      await load(container, (wide) => {
        if (seq === panelSeq && !sidePanelEl.hidden) setPanelWide(wide);
      });
      if (seq !== panelSeq || sidePanelEl.hidden) return;
      sidePanelBodyEl.replaceChildren(container);
    } catch (error) {
      if (seq !== panelSeq || sidePanelEl.hidden) return;
      const msg =
        error instanceof Offline
          ? "目前連不到伺服器。"
          : error instanceof ApiError
            ? `${error.message}${error.body.hint ? `（${error.body.hint}）` : ""}`
            : `載入失敗：${String(error)}`;
      sidePanelBodyEl.replaceChildren(
        h("div", { className: "panel-error", attrs: { role: "alert" }, textContent: msg }),
      );
    }
  },
  closePanel,
};

function openHistory() {
  closeMenus();
  return openHistoryModal({
    api,
    current: () => (session ? { path: session.path, text: session.text, dirty: session.dirty } : null),
    keepDraft,
    open: (path) => open(path, true),
    notify,
    restoreFocus: () => {
      if (session && viewMode !== "preview") editor.focus();
    },
  });
}

function notify(text: string, kind: MessageKind = "info") {
  messageText.textContent = text;
  message.dataset["kind"] = kind;
  messageIcon.replaceChildren(
    icon(
      kind === "success"
        ? "check"
        : kind === "error" || kind === "warn"
          ? "warn"
          : "note",
    ),
  );
  message.hidden = !text;
}

/** 所有使用者動作的錯誤都在這裡變成訊息 */
async function guard(work: Promise<unknown>) {
  try {
    await work;
  } catch (error) {
    if (error instanceof Offline) {
      notify("連不到伺服器；內容留在本機草稿，恢復後請再按儲存。", "warn");
    } else if (error instanceof ApiError) {
      notify(`${error.message}${error.body.hint ? `（${error.body.hint}）` : ""}`, "error");
    } else {
      console.error(error);
      notify(`發生錯誤：${String(error)}`, "error");
    }
  }
}

function showState() {
  where.textContent = session?.path ?? "沒有開啟筆記";
  const parts: string[] = [];
  if (session) parts.push(session.dirty ? "未儲存（草稿）" : "已儲存");
  if (conflictPending || remoteWarning) parts.push("版本衝突／伺服器有新版");
  if (!online) parts.push("離線");
  if (draftError) parts.push("草稿寫入失敗");
  state.textContent = parts.length ? parts.join("・") : "未開啟筆記";

  const status = !online
    ? "offline"
    : conflictPending || remoteWarning
      ? "conflict"
      : !session
        ? "idle"
        : session.dirty
          ? "dirty"
          : "saved";
  statePill.dataset["status"] = status;
  stateIcon.replaceChildren(
    icon(
      status === "offline"
        ? "offline"
        : status === "conflict" || status === "dirty"
          ? "warn"
          : status === "saved"
            ? "check"
            : "note",
    ),
  );

  document.title = `${session?.dirty ? "● " : ""}${session?.path.split("/").pop() ?? "Mokura"}`;
  const size = session ? new TextEncoder().encode(session.text).length : 0;
  hint.textContent = size > noteLimit * 0.9 ? `接近大小上限（${size}/${noteLimit} 位元組）` : "";
  syncChrome();
}

function setSplitRatio(next: number) {
  splitRatio = Math.max(25, Math.min(75, Math.round(next)));
  if (panesEl) panesEl.style.setProperty("--split-left", `${splitRatio}%`);
  if (splitterEl) splitterEl.setAttribute("aria-valuenow", String(splitRatio));
}

function syncChrome() {
  const hasSession = Boolean(session);
  const dirty = Boolean(session?.dirty);
  if (saveBtn) {
    // 有未儲存的修改才亮起
    const pending = dirty || conflictPending;
    saveBtn.disabled = !hasSession || !pending;
    saveBtn.classList.toggle("is-dirty", pending);
  }

  if (emptyStateEl) emptyStateEl.hidden = hasSession;
  if (contextBarEl) contextBarEl.hidden = !hasSession;
  if (previewEmptyEl) previewEmptyEl.hidden = hasSession;

  if (workspaceEl) {
    const mode = narrowQuery.matches && viewMode === "split" ? "edit" : viewMode;
    workspaceEl.dataset["mode"] = mode;
    for (const [key, btn] of viewButtons) {
      btn.setAttribute("aria-pressed", String(key === mode));
      btn.classList.toggle("active", key === mode);
    }
  }

  for (const [kind, btn] of panelButtons) {
    const active = activePanel === kind && !sidePanelEl.hidden;
    btn.setAttribute("aria-pressed", String(active));
    btn.classList.toggle("active", active);
  }

  if (settingsBtn) {
    settingsBtn.setAttribute("aria-pressed", String(settingsOpen));
    settingsBtn.classList.toggle("active", settingsOpen);
  }

  if (themeToggleBtn && themeToggleBtn.dataset["pref"] !== getThemePref()) {
    const pref = getThemePref();
    const text = `外觀主題：${THEME_LABELS[pref]}（按一下切換）`;
    themeToggleBtn.dataset["pref"] = pref;
    themeToggleBtn.title = text;
    themeToggleBtn.setAttribute("aria-label", text);
    themeToggleBtn.replaceChildren(
      icon(THEME_ICONS[pref]),
      h("span", { className: "btn-label", textContent: `主題：${THEME_LABELS[pref]}` }),
    );
  }

  if (sidebarEl) {
    sidebarEl.classList.toggle("is-open", sidebarOpen);
    sidebarEl.classList.toggle("is-collapsed", !sidebarOpen);
  }
  if (sidebarBackdropEl) {
    sidebarBackdropEl.hidden = !(sidebarOpen && narrowQuery.matches);
  }
  if (sidebarToggleBtn) {
    sidebarToggleBtn.setAttribute("aria-expanded", String(sidebarOpen));
  }
  if (sidePanelBackdropEl) {
    sidePanelBackdropEl.hidden =
      sidePanelEl.hidden || !window.matchMedia("(max-width: 1200px)").matches;
  }
}

async function keepDraft() {
  window.clearTimeout(draftTimer);
  if (!session) return;
  try {
    await session.persist();
    draftError = false;
  } catch {
    draftError = true;
  }
  showState();
}

function schedulePreview() {
  window.clearTimeout(previewTimer);
  previewTimer = window.setTimeout(() => void guard(renderPreview()), PREVIEW_DELAY);
}

async function renderPreview() {
  const current = session;
  if (!current) {
    previewLoading.hidden = true;
    return preview.show("");
  }
  previewLoading.hidden = false;
  try {
    const { html, warning } = await api.render(current.path, current.text);
    // 等回應期間可能已換了筆記
    if (session !== current) return;
    await preview.show(html);
    notifyWarning(warning);
  } finally {
    if (session === current) previewLoading.hidden = true;
  }
}

let lastWarning: string | null = null;
function notifyWarning(warning: string | null) {
  if (warning) notify(warning, "warn");
  else if (lastWarning && messageText.textContent === lastWarning) notify("");
  lastWarning = warning;
}

function syncActiveNotePanel() {
  if (sidePanelEl.hidden) return;
  if (activePanel === "shares") {
    void panels.shares(host, false);
  }
}

async function open(path: string, force = false) {
  if (session?.path === path && !force) return;
  await keepDraft();
  const previous = session?.path;
  const next = await NoteSession.open(api, drafts, path);
  if (previous && previous !== path) void api.presence(previous, client, true).catch(() => {});
  session = next;
  // 目前這篇要看得到：展開通往它的上層資料夾（DL-109）
  revealInTree(path);
  calendar.clear(false, false);
  memoController.clearDateFilter();
  conflictPending = next.restored === "stale";
  remoteWarning = false;
  editor.load(next.text);
  others.textContent = "";
  if (next.restored === "current") {
    notify("已還原未儲存的草稿", "info");
  } else if (next.restored === "stale") {
    notify("找到舊版本上的草稿；伺服器上有較新的內容，儲存時會讓你比較。", "warn");
  } else {
    notify("");
  }
  notifyWarning(next.warning);
  history.replaceState(null, "", "#/" + encodeURIComponent(path));
  if (narrowQuery.matches) sidebarOpen = false;
  closeSettings(false);
  showState();
  renderTree();
  editor.focus();
  schedulePreview();
  void guard(heartbeat());
  syncActiveNotePanel();
}

/** 開啟設定頁或切換分類；push 時寫入歷程，讓「上一頁」能回到設定頁之前（DL-115） */
function openSettings(section: SettingsSection = "api", url: "push" | "keep" = "push") {
  closeMenus();
  const target = settingsHash(section);
  if (url === "push" && location.hash !== target) {
    if (!settingsSectionFromHash(location.hash)) {
      history.pushState(settingsHistoryState(1), "", target);
    } else {
      const depth = settingsHistoryDepth(history.state);
      if (depth > 0) history.pushState(settingsHistoryState(depth + 1), "", target);
      else history.replaceState(null, "", target);
    }
  }
  if (settingsOpen && settingsHandle) {
    settingsHandle.show(section);
    return;
  }
  settingsOpen = true;
  settingsHandle = settingsView(
    {
      api,
      capabilities: () => capabilitiesInfo,
      notify,
      close: () => closeSettings(),
      openSection: (next) => openSettings(next),
      showShortcuts: () => void showShortcuts(),
    },
    section,
  );
  settingsOverlayEl.replaceChildren(settingsHandle.element);
  settingsOverlayEl.hidden = false;
  syncChrome();
  settingsHandle.focusTarget();
}

/** 關閉設定頁。url：history 退回設定頁之前的歷程、replace 直接清掉設定網址、keep 不動網址 */
function closeSettings(restoreFocus = true, url: "history" | "replace" | "keep" = "history") {
  if (!settingsOpen) return;
  settingsOpen = false;
  settingsHandle?.dispose();
  settingsHandle = null;
  settingsOverlayEl.hidden = true;
  settingsOverlayEl.replaceChildren();
  syncChrome();
  if (url !== "keep" && settingsSectionFromHash(location.hash)) {
    const depth = settingsHistoryDepth(history.state);
    if (url === "history" && depth > 0) history.go(-depth);
    else history.replaceState(null, "", location.pathname + location.search);
  }
  if (restoreFocus && session && viewMode !== "preview") {
    editor.focus();
  }
}

function toggleSettings() {
  if (settingsOpen) closeSettings();
  else openSettings();
}

// 設定頁網址的上一頁／下一頁與重新整理（DL-115）
window.addEventListener("popstate", () => {
  if (!started) return;
  const section = settingsSectionFromHash(location.hash);
  if (section) openSettings(section, "keep");
  else closeSettings(false, "keep");
});

function renderHome() {
  if (!emptyStateEl || session) return;
  const restoreFocus = memoController.captureFocus();
  const selectedDate = calendar.selected;
  if (selectedDate) {
    emptyStateEl.replaceChildren(
      dayView(selectedDate, shownNotes(), {
        open: (path) => void guard(open(path)),
        goHome: () => void guard(goHome()),
        read: async (path) => (await api.read(path)).content,
        cache: homeCache,
        memoStream: memoController.mountStream(),
        pins,
        togglePin: (path, kind) => void guard(togglePin(path, kind)),
      }),
    );
  } else {
    emptyStateEl.replaceChildren(
      homeView(
        shownNotes(),
        homeFolder,
        {
          open: (path) => void guard(open(path)),
          folder: (path) => {
            homeFolder = path;
            renderHome();
            emptyStateEl.scrollTop = 0;
          },
          create: () => void guard(createNote()),
          search: launchPalette,
          read: async (path) => (await api.read(path)).content,
          cache: homeCache,
          memoComposer: homeFolder ? null : memoController.mountComposer(),
          memoStream: homeFolder ? null : memoController.mountStream(),
          memoCount: homeFolder ? null : memoController.streamCount(),
          pins,
          pinsError,
          togglePin: (path, kind) => void guard(togglePin(path, kind)),
        },
        shownFolders(),
      ),
    );
  }
  restoreFocus?.();
}

/** 切換月曆選取日期；開著筆記時依 goHome 流程保留未儲存草稿並切到日期畫面 */
async function handleCalendarChange() {
  const targetDate = calendar.selected;
  if (targetDate !== null) {
    closeSettings(false);
    homeFolder = "";
    if (session) {
      await keepDraft();
      window.clearTimeout(draftTimer);
      notify("");
      if (calendar.selected !== targetDate) return;
      memoController.setDateFilter(targetDate);
      closeNote();
    } else {
      memoController.setDateFilter(targetDate);
    }
    if (calendar.selected !== targetDate) return;
    if (narrowQuery.matches) sidebarOpen = false;
    if (emptyStateEl) emptyStateEl.scrollTop = 0;
  } else {
    memoController.setDateFilter(null);
  }
  renderHome();
  syncChrome();
}

/** 回首頁；未儲存的內容留在本機草稿 */
async function goHome() {
  closeSettings(false, "replace");
  homeFolder = "";
  calendar.clear(false, false);
  memoController.clearDateFilter();
  if (session) {
    await keepDraft();
    window.clearTimeout(draftTimer);
    notify("");
    closeNote();
  }
  renderHome();
  syncChrome();
  void memoController.reload();
}

function closeNote() {
  if (session) void api.presence(session.path, client, true).catch(() => {});
  session = null;
  conflictPending = false;
  remoteWarning = false;
  editor.load("");
  history.replaceState(null, "", location.pathname);
  others.textContent = "";
  showState();
  renderTree();
  void preview.show("");
  syncActiveNotePanel();
}

async function save() {
  const current = session;
  if (!current) return;
  window.clearTimeout(draftTimer);
  const result = await current.save();
  await settle(current, result);
  showState();
}

async function settle(current: NoteSession, result: SaveResult): Promise<void> {
  switch (result.kind) {
    case "saved":
      conflictPending = false;
      remoteWarning = false;
      notify("已儲存到伺服器", "success");
      await refresh();
      return;
    case "unchanged":
      conflictPending = false;
      return;
    case "gone": {
      conflictPending = true;
      const again = await confirmed(
        "這篇筆記在別處被改名或刪除",
        "要用目前的內容在原路徑重新建立嗎？內容也還在本機草稿。",
        "重新建立",
      );
      if (again) {
        await current.recreate();
        conflictPending = false;
        remoteWarning = false;
        await refresh();
      }
      return;
    }
    case "conflict": {
      conflictPending = true;
      showState();
      const choice = await dialog(
        "版本衝突：伺服器上的內容比較新",
        [
          h("p", {
            className: "dialog-desc",
            textContent: "左／上：伺服器目前版本　右／下：你的版本。沒有任何內容被覆蓋。",
          }),
          diffView(result.content.replace(/^\uFEFF/, "").replaceAll("\r\n", "\n"), current.text),
        ],
        [
          ["later", "稍後再說"],
          ["discard", "放棄我的修改"],
          ["mine", "以我的版本為準"],
          ["copy", "另存衝突副本"],
        ],
        { className: "dialog-wide", primary: "copy", danger: "discard" },
      );
      if (choice === "copy") {
        const note = await current.saveCopy();
        // 這份編輯已經另存了，重開前不可再把它寫回草稿
        session = null;
        conflictPending = false;
        await refresh();
        await open(current.path, true);
        notify(note, "success");
      } else if (choice === "discard") {
        await current.discard();
        session = null;
        conflictPending = false;
        await open(current.path, true);
      } else if (choice === "mine") {
        await settle(current, await current.overwrite(result.hash));
      } else {
        notify("尚未儲存；你的內容留在本機草稿。", "warn");
      }
    }
  }
}

async function upload(list: File[]) {
  const current = session;
  if (!current) return notify("先開啟筆記才能貼上圖片", "info");
  for (const file of list) {
    const extension = (file.type.split("/")[1] ?? "")
      .replace("jpeg", "jpg")
      .replace("svg+xml", "svg");
    const written = await api.upload(extension, file);
    if (session !== current) return;
    editor.insert(relativeLink(current.path, written.path));
  }
}

async function loadPinsSafe(): Promise<{ items: PinItem[]; error: string | null }> {
  try {
    return { items: await api.pins(), error: null };
  } catch (error) {
    if (error instanceof ApiError && error.status === 422) {
      return { items: [], error: error.message };
    }
    return { items: pins, error: pinsError };
  }
}

async function togglePin(path: string, kind: PinKind) {
  const normalized = kind === "folder" ? path.replace(/\/+$/, "") : path;
  if (isPinnedItem(normalized, kind)) {
    await api.unpin(normalized, kind);
  } else {
    await api.pin(normalized, kind);
  }
  const next = await loadPinsSafe();
  pins = next.items;
  pinsError = next.error;
  renderHome();
}

async function refresh() {
  const [nextNotes, nextFolders, nextPins] = await Promise.all([
    api.list(),
    api.folders(),
    loadPinsSafe(),
  ]);
  notes = nextNotes;
  folders = nextFolders;
  pins = nextPins.items;
  pinsError = nextPins.error;
  notesLoaded = true;
  renderTree();
  await projectScope.refresh();
}

/** 清單沒變就不重畫，避免打斷正在進行的操作 */
async function refreshIfChanged() {
  refreshProposalBadge();
  const [latest, latestFolders, latestPins] = await Promise.all([
    api.list(),
    api.folders(),
    loadPinsSafe(),
  ]);
  const paths = (list: Summary[]) =>
    list.map((note) => `${note.path}\t${note.modified}`).join("\n");
  const pinsKey = (list: PinItem[]) =>
    list.map((item) => `${item.kind}:${item.path}:${item.pinned_at}`).join("\n");
  // 設定檔不是筆記，清單不變時也每分鐘重新取得一次專案
  if (
    paths(latest) === paths(notes) &&
    latestFolders.join("\n") === folders.join("\n") &&
    pinsKey(latestPins.items) === pinsKey(pins) &&
    latestPins.error === pinsError
  ) {
    return projectScope.refresh(60_000);
  }
  notes = latest;
  folders = latestFolders;
  pins = latestPins.items;
  pinsError = latestPins.error;
  notesLoaded = true;
  renderTree();
  await projectScope.refresh();
}

/** 待審提案數量徽章（DL-102）：用既有的提案 API；取不到就不顯示，維持原本的徽章 */
function refreshProposalBadge() {
  api
    .proposals()
    .then((entries) => {
      if (!moreBadgeEl || !moreMenuBtn) return;
      const count = entries.length;
      moreBadgeEl.hidden = count === 0;
      moreBadgeEl.textContent = count > 99 ? "99+" : String(count);
      moreBadgeEl.title = count ? `${count} 件待審提案` : "";
      moreMenuBtn.setAttribute("aria-label", count ? `更多（${count} 件待審提案）` : "更多");
      moreMenuBtn.title = count ? `更多操作（${count} 件待審提案）` : "更多操作";
    })
    .catch(() => {
      // 取不到就不顯示
    });
}

function toggleAllFolders() {
  const folderPaths: string[] = [];
  const collect = (folder: Folder, prefix: string) => {
    for (const [name, child] of folder.folders) {
      const p = prefix + name;
      folderPaths.push(p);
      collect(child, p + "/");
    }
  };
  collect(tree(shownNotes().map((n) => n.path), shownFolders()), "");
  if (!folderPaths.length) return;
  // 有任何資料夾展開時全部收合；否則全部展開（第一次按是全部展開）
  const anyExpanded = folderPaths.some((p) => expanded.has(p));
  if (anyExpanded) {
    expanded.clear();
  } else {
    for (const p of folderPaths) expanded.add(p);
  }
  renderTree();
}

// 拖拉搬移筆記（DL-110）：只拖一般筆記（不含短記錄每日檔）；放下後先確認才搬移，沿用改名／移動的流程
const NOTE_DRAG_TYPE = "application/x-mokura-note";
let dropHover: { details: HTMLDetailsElement; timer: number } | null = null;

function clearDropHover() {
  if (!dropHover) return;
  window.clearTimeout(dropHover.timer);
  dropHover = null;
}

function clearDropHighlight() {
  files.classList.remove("is-drop-root");
  for (const el of files.querySelectorAll(".is-drop-target")) el.classList.remove("is-drop-target");
}

function endNoteDrag() {
  clearDropHover();
  clearDropHighlight();
  for (const el of files.querySelectorAll(".is-dragging")) el.classList.remove("is-dragging");
}

/** 拖到的位置所屬的資料夾（空字串是根目錄），並標示目的地；停留在收合的資料夾上會自動展開 */
function markDropTarget(target: EventTarget | null): string {
  const el = target instanceof Element ? target : null;
  const details = el?.closest<HTMLDetailsElement>("details") ?? null;
  clearDropHighlight();
  if (!details) {
    clearDropHover();
    files.classList.add("is-drop-root");
    return "";
  }
  const summary = details.querySelector<HTMLElement>(":scope > summary");
  summary?.classList.add("is-drop-target");
  if (details.open) {
    clearDropHover();
  } else if (dropHover?.details !== details) {
    clearDropHover();
    const timer = window.setTimeout(() => {
      dropHover = null;
      // 展開事件會更新 expanded，不重畫整棵樹（拖拉中的元素要保留）
      details.open = true;
    }, 600);
    dropHover = { details, timer };
  }
  return summary?.dataset["folder"] ?? "";
}

function setupNoteDrag() {
  files.addEventListener("dragover", (event) => {
    if (!event.dataTransfer?.types.includes(NOTE_DRAG_TYPE)) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    markDropTarget(event.target);
  });
  files.addEventListener("dragleave", (event) => {
    const next = event.relatedTarget;
    if (next instanceof Node && files.contains(next)) return;
    clearDropHover();
    clearDropHighlight();
  });
  files.addEventListener("drop", (event) => {
    const from = event.dataTransfer?.getData(NOTE_DRAG_TYPE);
    if (!from) return;
    event.preventDefault();
    const folder = markDropTarget(event.target);
    endNoteDrag();
    void guard(dropNote(from, folder));
  });
}

/** 把筆記拖到資料夾（或根目錄）：拖到原資料夾不動作；目的地已有同名筆記就拒絕，不覆蓋 */
async function dropNote(from: string, folder: string) {
  const slash = from.lastIndexOf("/");
  const name = from.slice(slash + 1);
  const fromFolder = slash >= 0 ? from.slice(0, slash) : "";
  if (fromFolder === folder) return;
  const target = folder ? `${folder}/${name}` : name;
  if (notes.some((note) => note.path.toLowerCase() === target.toLowerCase())) {
    notify(`目的地已有同名筆記：${target}，沒有搬移`, "warn");
    return;
  }
  await relocateNote(from, target, "drag");
}

function renderTree() {
  renderHome();
  const build = (folder: Folder, prefix: string): HTMLElement => {
    const list = h("ul", { className: "tree-list" });
    for (const [name, child] of [...folder.folders].sort(([a], [b]) => a.localeCompare(b, "zh-Hant"))) {
      const path = prefix + name;
      const summary = h(
        "summary",
        { className: "tree-folder", attrs: { "data-folder": path } },
        icon("chevron", "tree-chevron"),
        icon("folder", "tree-icon"),
        h("span", { className: "tree-name", textContent: name }),
      );
      const details = h(
        "details",
        { open: expanded.has(path) },
        summary,
        build(child, path + "/"),
      );
      details.ontoggle = () => {
        if (details.open) expanded.add(path);
        else expanded.delete(path);
      };
      list.append(h("li", {}, details));
    }
    for (const path of folder.notes) {
      const name = path.slice(prefix.length).replace(/\.md$/i, "");
      const item = h(
        "button",
        {
          type: "button",
          className: path === session?.path ? "note current" : "note",
          title: path,
          onclick: () => void guard(open(path)),
          ...(path === session?.path ? { attrs: { "aria-current": "page" } } : {}),
        },
        icon("note", "tree-icon"),
        h("span", { className: "tree-name", textContent: name }),
      );
      if (!memoFileDateKey(path)) {
        item.draggable = true;
        item.addEventListener("dragstart", (event) => {
          event.dataTransfer?.setData(NOTE_DRAG_TYPE, path);
          if (event.dataTransfer) event.dataTransfer.effectAllowed = "move";
          item.classList.add("is-dragging");
        });
        item.addEventListener("dragend", () => endNoteDrag());
      }
      list.append(h("li", {}, item));
    }
    return list;
  };
  const shown = shownNotes();
  calendar.update(shown);
  const shownDirs = shownFolders();
  const rootList = build(tree(shown.map((note) => note.path), shownDirs), "");
  if (!notesLoaded) {
    files.replaceChildren(
      rootList,
      h("p", { className: "sidebar-empty", textContent: "載入筆記中…" }),
    );
    return;
  }
  if (!notes.length && !folders.length) {
    files.replaceChildren(
      rootList,
      h(
        "div",
        { className: "sidebar-empty" },
        h("p", { textContent: "筆記庫目前是空的" }),
        button("建立第一篇筆記", () => guard(createNote()), { icon: "plus", variant: "primary" }),
      ),
    );
    return;
  }
  if (!shown.length && !shownDirs.length) {
    files.replaceChildren(
      rootList,
      h(
        "div",
        { className: "sidebar-empty" },
        h("p", { textContent: "這個範圍沒有筆記" }),
        button("顯示全部筆記", () => projectScope.set({ kind: "all" }), { icon: "folder" }),
      ),
    );
    return;
  }
  files.replaceChildren(rootList);
}

const withExtension = (path: string) => (/\.(md|markdown)$/i.test(path) ? path : `${path}.md`);

async function createNote(initialFolder?: string) {
  closeMenus();
  const folder =
    initialFolder ?? (session?.path.includes("/") ? session.path.replace(/[^/]*$/, "") : "");
  const input = await ask("新筆記的路徑（可含資料夾）", folder, "例如：專案/週報.md");
  if (!input) return;
  const path = withExtension(input);
  await api.create(path, "");
  await refresh();
  await open(path);
}

async function createMemoFromMenu() {
  closeMenus();
  if (narrowQuery.matches) sidebarOpen = false;
  await goHome();
  memoController.focusInput();
}

async function createFolder(initialPrefix = "") {
  closeMenus();
  const input = await ask("新目錄的路徑", initialPrefix, "例如：專案/設計");
  if (!input) return;
  const path = input.replace(/^\/+|\/+$/g, "");
  if (!path) return;
  const written = await api.createFolder(path);
  revealInTree(written.path, true);
  await refresh();
  notify(`已建立目錄 ${written.path}`, "success");
}

async function moveNote() {
  closeMenus();
  if (!session) return notify("先開啟一篇筆記", "info");
  const from = session.path;
  const input = await ask("改名或移動到", from);
  if (!input || input === from) return;
  await relocateNote(from, withExtension(input), "rename");
}

/** 搬移筆記（改名、或拖到其他資料夾 DL-110）：先預演列出會改寫的連結，確認後才搬移；未儲存的草稿跟著筆記走 */
async function relocateNote(from: string, target: string, source: "rename" | "drag") {
  await keepDraft();
  // 先預演，列出會被改寫連結的筆記讓使用者確認（E15）
  const affected = (await api.move(from, target, true, true)).links ?? [];
  let updateLinks = false;
  if (source === "drag") {
    const choice = await dialog(
      "搬移這篇筆記？",
      [
        h(
          "dl",
          { className: "move-summary", testid: "move-summary" },
          h("dt", { textContent: "筆記" }),
          h("dd", { textContent: from }),
          h("dt", { textContent: "搬到" }),
          h("dd", { textContent: target }),
        ),
        affected.length
          ? h("p", { className: "dialog-desc", textContent: "以下筆記有連結指向這篇文件，可一併更新：" })
          : null,
        affected.length
          ? h(
              "ul",
              { className: "affected-list", testid: "affected" },
              ...affected.map((path) => h("li", { textContent: path })),
            )
          : null,
      ],
      affected.length
        ? [
            ["cancel", "取消"],
            ["keep", "只搬移"],
            ["update", "搬移並更新連結"],
          ]
        : [
            ["cancel", "取消"],
            ["ok", "搬移"],
          ],
      { className: "dialog-compact", primary: affected.length ? "update" : "ok" },
    );
    if (choice === null || choice === "cancel") return;
    updateLinks = choice === "update";
  } else if (affected.length) {
    const choice = await dialog(
      "要一併更新指向它的連結嗎？",
      [
        h("p", { className: "dialog-desc", textContent: "以下筆記有連結指向這篇文件：" }),
        h(
          "ul",
          { className: "affected-list", testid: "affected" },
          ...affected.map((path) => h("li", { textContent: path })),
        ),
      ],
      [
        ["cancel", "取消改名"],
        ["keep", "只改名"],
        ["update", "改名並更新連結"],
      ],
      { className: "dialog-compact", primary: "update" },
    );
    if (choice === null || choice === "cancel") return;
    updateLinks = choice === "update";
  }
  const written = await api.move(from, target, updateLinks);
  await drafts.relocate(from, written.path);
  // 搬走的是目前開著的筆記才重新開啟；搬別篇時維持目前的畫面
  const wasOpen = session?.path === from;
  if (wasOpen) session = null;
  await refresh();
  if (wasOpen) await open(written.path);
  if (source === "drag") notify(`已搬移到 ${written.path}`, "success");
}

async function removeNote() {
  closeMenus();
  const current = session;
  if (!current) return notify("先開啟一篇筆記", "info");
  const detail = current.dirty
    ? "伺服器上刪除的是上次儲存的版本；未儲存的修改留在本機草稿；可從「最近刪除」還原。"
    : "刪除會留下一筆 Git 版本紀錄，可從「最近刪除」還原。";
  if (!(await confirmed(`刪除 ${current.path}？`, detail, "刪除", true))) return;
  await keepDraft();
  await api.remove(current.path, current.base);
  closeNote();
  await refresh();
}

function chooseTheme(pref: ThemePref) {
  setThemePref(pref);
  closeMenus();
}

function launchPalette() {
  closeMenus();
  const commands: CommandItem[] = [
    { id: "new", label: "新增筆記", detail: "建立新的 Markdown 檔案（新增檔案）", shortcut: "Alt+N", icon: "plus", run: () => void guard(createNote()) },
    { id: "new-memo", label: "短記錄", detail: "回到首頁並聚焦短記錄輸入框", icon: "note", run: () => void guard(createMemoFromMenu()) },
    { id: "new-folder", label: "新增目錄", detail: "在筆記庫建立資料夾", icon: "folder", run: () => void guard(createFolder()) },
    {
      id: "save",
      label: "儲存目前筆記",
      ...(session ? {} : { detail: "需先開啟筆記" }),
      shortcut: "Ctrl+S",
      icon: "save",
      disabled: !session || !(session.dirty || conflictPending),
      run: () => void guard(save()),
    },
    {
      id: "move",
      label: "改名／移動筆記",
      ...(session ? {} : { detail: "需先開啟筆記" }),
      icon: "rename",
      disabled: !session,
      run: () => void guard(moveNote()),
    },
    {
      id: "delete",
      label: "刪除筆記",
      ...(session ? {} : { detail: "需先開啟筆記" }),
      icon: "trash",
      disabled: !session,
      run: () => void guard(removeNote()),
    },
    {
      id: "history",
      label: "查看筆記歷程",
      ...(session ? {} : { detail: "需先開啟筆記" }),
      icon: "history",
      disabled: !session,
      run: () => void guard(openHistory()),
    },
    ...(session ? editor.tableCommands() : []),
    { id: "mode-edit", label: "切換至僅編輯模式", shortcut: "Alt+1", icon: "rename", run: () => setViewMode("edit") },
    ...(!narrowQuery.matches
      ? [{ id: "mode-split", label: "切換至並排模式", shortcut: "Alt+2", icon: "sidebar" as const, run: () => setViewMode("split") }]
      : []),
    { id: "mode-preview", label: "切換至僅預覽模式", shortcut: "Alt+3", icon: "note", run: () => setViewMode("preview") },
    { id: "theme-system", label: "外觀主題：跟隨系統", detail: "依系統淺／深色自動切換", icon: "monitor", run: () => chooseTheme("system") },
    { id: "theme-light", label: "外觀主題：淺色模式", detail: "固定使用 Mokura 淺色外觀", icon: "sun", run: () => chooseTheme("light") },
    { id: "theme-dark", label: "外觀主題：深色模式", detail: "固定使用 Mokura 深色外觀", icon: "moon", run: () => chooseTheme("dark") },
    {
      id: "sidebar",
      label: sidebarOpen ? "收合筆記庫側欄" : "展開筆記庫側欄",
      shortcut: "Alt+B",
      icon: "sidebar",
      run: () => {
        sidebarOpen = !sidebarOpen;
        syncChrome();
      },
    },
    {
      id: "focus-mode",
      label: "切換專注模式",
      detail: "淡化目前段落以外的文字並收起側欄（E30）",
      icon: "eye",
      run: () => setWriting({ ...writing, focus: !writing.focus }),
    },
    {
      id: "typewriter-mode",
      label: "切換打字機模式",
      detail: "游標所在行維持在編輯區中段（E30）",
      icon: "typewriter",
      run: () => setWriting({ ...writing, typewriter: !writing.typewriter }),
    },
    { id: "folders", label: "全部展開／收合資料夾", icon: "collapseAll", run: toggleAllFolders },
    ...projectScope.commands(),
    { id: "proposals", label: "檢視 agent 提案", icon: "proposal", run: () => void guard(panels.proposals(host, false)) },
    { id: "shares", label: "管理分享連結", icon: "share", run: () => void guard(panels.shares(host, false)) },
    { id: "deleted", label: "最近刪除的筆記", icon: "deleted", run: () => void guard(panels.deleted(host, false)) },
    { id: "tokens", label: "管理 API token", detail: "開啟設定頁的 API 與整合分類", icon: "key", run: () => openSettings("api") },
    { id: "settings", label: "設定", detail: "API 與整合、伺服器與關於", shortcut: "Ctrl+,", icon: "settings", run: () => openSettings() },
    { id: "shortcuts", label: "鍵盤快捷鍵說明", shortcut: "Alt+/", icon: "keyboard", run: () => void showShortcuts() },
  ];

  openPalette({
    notes: shownNotes().map((n) => n.path),
    currentPath: session?.path ?? null,
    commands,
    openNote: (path) => void guard(open(path)),
    searchContent: (query) => projectScope.search(query),
  });
}

/** 開啟中提示（W10），並在別處有新版本時告知（F19） */
async function heartbeat() {
  const current = session;
  if (!current) return;
  const presence = await api.presence(current.path, client);
  if (session !== current) return;
  const names = [...new Set(presence.others)].join("、");
  const hasRemoteChange = presence.hash !== current.base;
  remoteWarning = hasRemoteChange;
  others.textContent = presence.others.length ? `也在別處開啟：${names}` : "";
  if (hasRemoteChange) {
    others.textContent +=
      presence.hash === null ? "　已在別處刪除或改名" : "　已有新版本（儲存時會比較）";
  }
  others.classList.toggle("is-alert", hasRemoteChange);
  showState();
}

/** 登出前處理未儲存的草稿（WEB-02、DL-021） */
async function logout() {
  closeMenus();
  await keepDraft();
  const pending = await drafts.all();
  const pendingMemos = await memoController.pendingCount();
  if (pending.length || pendingMemos > 0) {
    const items: HTMLElement[] = pending.map((draft) => h("li", { textContent: draft.path }));
    if (pendingMemos > 0) {
      items.push(h("li", { textContent: `未送出的短記錄（${pendingMemos} 則）` }));
    }
    const choice = await dialog(
      "有尚未儲存的草稿或待送出短記錄",
      [
        h("p", { className: "dialog-desc", textContent: "登出會清除這個網站在瀏覽器中的資料。" }),
        h("ul", { className: "affected-list" }, ...items),
      ],
      [
        ["cancel", "取消，回去處理"],
        ...(pending.length ? ([["download", "下載草稿後登出"]] as [string, string][]) : []),
        ["discard", "捨棄並登出"],
      ],
      { className: "dialog-compact", primary: "cancel", danger: "discard" },
    );
    if (choice === null || choice === "cancel") return;
    if (choice === "download") {
      for (const draft of pending) download(draft.path.replaceAll("/", "_"), draft.text);
    }
  }
  window.clearTimeout(draftTimer);
  await api.logout();
  session = null;
  // 伺服器的 Clear-Site-Data 通常已清掉資料庫；沒清的話這裡再清一次
  try {
    for (const draft of await drafts.all()) await drafts.remove(draft.path, draft.base);
  } catch {
    // 資料庫已被清除
  }
  await memoController.clearPending();
  memoController.reset();
  location.reload();
}

let loginShown = false;
function showLogin() {
  if (loginShown) return;
  loginShown = true;
  closeMenus();
  root.classList.add("is-locked");
  const password = h("input", {
    type: "password",
    autocomplete: "current-password",
    placeholder: "請輸入主密碼",
    className: "field-input",
    testid: "password",
    attrs: { "aria-label": "密碼", required: "true" },
  });
  const submit = h("button", {
    type: "submit",
    className: "btn btn-primary login-submit",
    textContent: "登入",
    testid: "login",
  });
  const error = h("p", {
    className: "login-error",
    testid: "login-error",
    hidden: true,
    attrs: { role: "alert" },
  });
  const form = h(
    "form",
    { className: "login-form" },
    h(
      "div",
      { className: "login-brand" },
      icon("brand", "login-logo"),
      h("div", {}, h("h2", { textContent: "登入 Mokura" }), h("p", { textContent: "墨藏區網筆記工作台" })),
    ),
    h("label", { className: "field-label", textContent: "密碼" }, password),
    error,
    submit,
  );
  const element = h("dialog", { className: "login-dialog" }, form);
  element.oncancel = (event) => event.preventDefault();
  form.onsubmit = async (event) => {
    event.preventDefault();
    error.hidden = true;
    submit.disabled = true;
    submit.textContent = "登入中…";
    try {
      await api.login(password.value);
    } catch (failure) {
      error.textContent = failure instanceof Error ? failure.message : String(failure);
      error.hidden = false;
      submit.disabled = false;
      submit.textContent = "登入";
      password.focus();
      return;
    }
    element.close();
    element.remove();
    loginShown = false;
    root.classList.remove("is-locked");
    await guard(start());
  };
  document.body.append(element);
  element.showModal();
  password.focus();
}

let started = false;
async function start() {
  if (!started) {
    started = true;
    drafts = new Drafts();
    capabilitiesInfo = await api.capabilities();
    noteLimit = capabilitiesInfo.limits.note_bytes;
    // 開啟中提示，以及別處新增、改名、刪除的筆記
    window.setInterval(() => {
      void heartbeat().catch(() => {});
      void refreshIfChanged().catch(() => {});
    }, PRESENCE_PERIOD);
  }
  renderTree();
  await refresh();
  refreshProposalBadge();
  const settingsRoute = settingsSectionFromHash(location.hash);
  if (settingsRoute) {
    openSettings(settingsRoute, "keep");
  } else {
    const wanted = decodeURIComponent(location.hash.replace(/^#\//, ""));
    if (wanted && !session) await open(wanted);
  }
  showState();
}

function setViewMode(mode: ViewMode) {
  viewMode = mode;
  syncChrome();
}

function setupSplitter() {
  let dragging = false;
  const finish = () => {
    if (!dragging) return;
    dragging = false;
    document.body.classList.remove("is-resizing");
    splitterEl.classList.remove("is-dragging");
  };
  splitterEl.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    dragging = true;
    splitterEl.setPointerCapture(event.pointerId);
    document.body.classList.add("is-resizing");
    splitterEl.classList.add("is-dragging");
  });
  splitterEl.addEventListener("pointermove", (event) => {
    if (!dragging) return;
    const rect = panesEl.getBoundingClientRect();
    if (rect.width <= 0) return;
    setSplitRatio(((event.clientX - rect.left) / rect.width) * 100);
  });
  splitterEl.addEventListener("pointerup", finish);
  splitterEl.addEventListener("pointercancel", finish);
  splitterEl.addEventListener("dblclick", () => setSplitRatio(50));
  splitterEl.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      setSplitRatio(splitRatio - 5);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      setSplitRatio(splitRatio + 5);
    } else if (event.key === "Home") {
      event.preventDefault();
      setSplitRatio(50);
    }
  });
}

/** 編輯區上方的 Markdown 格式工具列；順序與名稱和桌面版一致（DL-070） */
function formatToolbar(): HTMLElement {
  const items: [FormatKind, IconName, string][][] = [
    [
      ["heading", "heading", "標題"],
      ["bold", "bold", "粗體（Ctrl+B）"],
      ["italic", "italic", "斜體（Ctrl+I）"],
      ["strike", "strike", "刪除線"],
    ],
    [
      ["bullet", "bullet", "項目清單"],
      ["ordered", "ordered", "編號清單"],
      ["task", "task", "待辦清單"],
      ["quote", "quote", "引言"],
    ],
    [
      ["code", "code", "行內程式碼"],
      ["codeblock", "codeblock", "程式碼區塊"],
      ["link", "link", "連結"],
      ["table", "table", "表格"],
      ["rule", "rule", "分隔線"],
    ],
  ];
  return h(
    "div",
    { className: "format-bar", testid: "format-bar", attrs: { role: "toolbar", "aria-label": "Markdown 格式" } },
    ...items.map((group) =>
      h(
        "div",
        { className: "format-group" },
        ...group.map(([kind, name, label]) => {
          const btn = button("", () => editor.format(kind), {
            testid: `format-${kind}`,
            icon: name,
            variant: "ghost",
            title: label,
            ariaLabel: label,
            className: "icon-only",
          });
          // 不搶走編輯區的焦點與選取
          btn.onmousedown = (event) => event.preventDefault();
          return btn;
        }),
      ),
    ),
  );
}

function layout() {
  sidebarToggleBtn = button(
    "",
    () => {
      sidebarOpen = !sidebarOpen;
      syncChrome();
    },
    {
      icon: "sidebar",
      variant: "ghost",
      testid: "toggle-sidebar",
      ariaLabel: "切換側邊欄",
      title: "切換筆記列表（Alt+B）",
      className: "icon-only",
    },
  );
  sidebarToggleBtn.setAttribute("aria-controls", "sidebar");

  const quickOpenBtn = button("快速開啟", launchPalette, {
    testid: "quick-open",
    icon: "command",
    variant: "ghost",
    title: "快速開啟、搜尋或執行指令（Ctrl+K）",
    ariaLabel: "快速開啟、搜尋筆記或執行指令",
    className: "quick-open-btn",
  });
  quickOpenBtn.append(h("kbd", { className: "kbd kbd-inline", textContent: "Ctrl+K" }));

  saveBtn = button("儲存", () => guard(save()), {
    testid: "save",
    icon: "save",
    variant: "primary",
    title: "儲存筆記（Ctrl+S）",
    ariaLabel: "儲存筆記（Ctrl+S）",
    className: "doc-save-btn",
  });
  historyBtn = button("歷程", () => guard(openHistory()), {
    testid: "history",
    icon: "history",
    variant: "ghost",
    title: "筆記歷程",
    ariaLabel: "歷程",
    className: "doc-history-btn",
  });

  const panelBtn = (
    kind: panels.PanelKind,
    label: string,
    testid: string,
    iconName: Parameters<typeof icon>[0],
    run: () => Promise<unknown>,
  ) => {
    const btn = button(label, () => guard(run()), { testid, icon: iconName, variant: "ghost" });
    panelButtons.set(kind, btn);
    return btn;
  };

  const viewBtn = (mode: ViewMode, label: string, shortcut: string) => {
    const btn = button(label, () => setViewMode(mode), {
      testid: `view-${mode}`,
      variant: "ghost",
      title: `${label}模式（${shortcut}）`,
      className: `seg-btn seg-${mode}`,
    });
    viewButtons.set(mode, btn);
    return btn;
  };

  // 一個按鈕輪流切換；不關閉手機的更多選單，才能接著按
  themeToggleBtn = button("主題", () => setThemePref(nextThemePref()), {
    testid: "theme-toggle",
    icon: "monitor",
    variant: "ghost",
    className: "theme-toggle",
  });

  settingsBtn = button("設定", () => toggleSettings(), {
    testid: "settings-btn",
    icon: "settings",
    variant: "ghost",
    title: "設定（Ctrl+,）",
    ariaLabel: "設定",
    className: "settings-btn",
  });

  // 「更多」選單的項目（DL-102 第一步）：保留原本的 data-testid 與點擊行為，只換容器
  const proposalsBtn = panelBtn("proposals", "提案", "show-proposals", "proposal", () => panels.proposals(host, true));
  const sharesBtn = panelBtn("shares", "分享", "shares", "share", () => panels.shares(host, true));
  const deletedBtn = panelBtn("deleted", "最近刪除", "deleted", "deleted", () => panels.deleted(host, true));
  const shortcutsBtn = button("快捷鍵", () => void showShortcuts(), {
    testid: "shortcuts-btn",
    icon: "keyboard",
    variant: "ghost",
    title: "鍵盤快捷鍵（Alt+/）",
    className: "shortcuts-btn",
  });
  const logoutBtn = button("登出", () => guard(logout()), { testid: "logout", icon: "logout", variant: "ghost" });
  for (const btn of [proposalsBtn, sharesBtn, deletedBtn, themeToggleBtn, settingsBtn, shortcutsBtn, logoutBtn]) {
    btn.setAttribute("role", "menuitem");
  }

  // 「更多」選單只放全域功能（DL-102）；文件功能在文件列的「⋯」選單
  const moreMenuEl = h(
    "div",
    {
      className: "toolbar-more-menu",
      testid: "toolbar-more-menu",
      id: "toolbar-more-menu",
      hidden: true,
      attrs: { role: "menu", "aria-label": "更多選單" },
    },
    h("div", { className: "more-menu-group" }, proposalsBtn, sharesBtn, deletedBtn),
    h("div", { className: "more-menu-sep", attrs: { role: "separator" } }),
    h("div", { className: "more-menu-group" }, themeToggleBtn, settingsBtn, shortcutsBtn),
    h("div", { className: "more-menu-sep", attrs: { role: "separator" } }),
    h("div", { className: "more-menu-group" }, logoutBtn),
  );
  document.body.append(moreMenuEl);

  moreMenuBtn = button("更多", () => moreMenu?.toggle(), {
    testid: "more",
    icon: "more",
    variant: "ghost",
    ariaLabel: "更多",
    title: "更多操作",
    className: "more-btn",
  });
  moreMenuBtn.setAttribute("aria-haspopup", "menu");
  moreMenuBtn.setAttribute("aria-expanded", "false");
  moreMenuBtn.setAttribute("aria-controls", "toolbar-more-menu");
  // 待審提案數量（DL-102）：0 件或取不到時不顯示
  moreBadgeEl = h("span", { className: "more-badge", testid: "more-badge", hidden: true });
  moreMenuBtn.append(moreBadgeEl);
  moreMenu = createPopupMenu({
    menu: moreMenuEl,
    anchor: moreMenuBtn,
    // 主題切換按了不關閉選單，才能連續按
    stayOpen: (target) => target === themeToggleBtn,
    onOpen: () => docMenu?.close(false),
  });

  // 文件「⋯」選單（DL-102 第二步）：改名／移動、分享此文件、刪除；行為沿用現有函式
  const docMoveBtn = button("改名／移動", () => guard(moveNote()), {
    testid: "move",
    icon: "rename",
    variant: "ghost",
  });
  const docShareBtn = button("分享此文件", () => guard(panels.shares(host, true)), {
    testid: "share-note",
    icon: "share",
    variant: "ghost",
  });
  const docDeleteBtn = button("刪除", () => guard(removeNote()), {
    testid: "delete",
    icon: "trash",
    variant: "danger",
  });
  for (const btn of [docMoveBtn, docShareBtn, docDeleteBtn]) {
    btn.setAttribute("role", "menuitem");
  }
  const docMenuEl = h(
    "div",
    {
      className: "toolbar-more-menu doc-more-menu",
      testid: "toolbar-doc-menu",
      id: "toolbar-doc-menu",
      hidden: true,
      attrs: { role: "menu", "aria-label": "文件選單" },
    },
    h("div", { className: "more-menu-group" }, docMoveBtn, docShareBtn, docDeleteBtn),
  );
  document.body.append(docMenuEl);

  const docMoreBtn = button("", () => docMenu?.toggle(), {
    testid: "doc-more",
    icon: "more",
    variant: "ghost",
    ariaLabel: "文件操作",
    title: "文件操作：改名／移動、分享、刪除",
    className: "icon-only doc-more-btn",
  });
  docMoreBtn.setAttribute("aria-haspopup", "menu");
  docMoreBtn.setAttribute("aria-expanded", "false");
  docMoreBtn.setAttribute("aria-controls", "toolbar-doc-menu");
  docMenu = createPopupMenu({
    menu: docMenuEl,
    anchor: docMoreBtn,
    onOpen: () => moreMenu?.close(false),
  });

  const toolbarNewBtn = button("新增", () => addMenu.toggleFromButton(toolbarNewBtn), {
    testid: "new",
    icon: "plus",
    variant: "ghost",
    title: "新增檔案、短記錄或目錄（Alt+N 直接新增檔案）",
  });
  toolbarNewBtn.setAttribute("aria-haspopup", "menu");
  toolbarNewBtn.setAttribute("aria-expanded", "false");

  // 頂列只放全域功能（DL-102）：側欄切換、品牌、快速開啟、新增、更多
  const header = h(
    "header",
    { className: "toolbar" },
    h(
      "div",
      { className: "toolbar-group toolbar-brand" },
      sidebarToggleBtn,
      h(
        "button",
        {
          type: "button",
          className: "brand",
          testid: "go-home",
          title: "回首頁",
          onclick: () => void guard(goHome()),
        },
        icon("brand", "brand-icon"),
        h("span", { className: "brand-name", textContent: "Mokura" }),
      ),
    ),
    h(
      "div",
      { className: "toolbar-group toolbar-primary-actions" },
      quickOpenBtn,
      toolbarNewBtn,
    ),
    h("span", { className: "spacer" }),
    moreMenuBtn,
  );

  sidebarBackdropEl = h("div", {
    className: "backdrop sidebar-backdrop",
    hidden: true,
    onclick: () => {
      sidebarOpen = false;
      syncChrome();
    },
  });

  const sidebarNewBtn = button("", () => addMenu.toggleFromButton(sidebarNewBtn), {
    testid: "sidebar-new",
    icon: "plus",
    variant: "ghost",
    ariaLabel: "在筆記庫新增",
    title: "新增檔案、短記錄或目錄（Alt+N 直接新增檔案）",
    className: "icon-only",
  });
  sidebarNewBtn.setAttribute("aria-haspopup", "menu");
  sidebarNewBtn.setAttribute("aria-expanded", "false");
  addMenu.attachVaultContext(files);

  sidebarEl = h(
    "aside",
    { className: "sidebar", id: "sidebar", attrs: { "aria-label": "筆記導覽" } },
    h(
      "div",
      { className: "sidebar-head" },
      h("span", { className: "sidebar-title", textContent: "筆記庫" }),
      h(
        "div",
        { className: "sidebar-head-actions" },
        button("", toggleAllFolders, {
          testid: "toggle-folders",
          icon: "collapseAll",
          variant: "ghost",
          ariaLabel: "全部展開或收合資料夾",
          title: "全部展開／收合資料夾",
          className: "icon-only",
        }),
        sidebarNewBtn,
      ),
    ),
    projectScope.element,
    calendar.element,
    files,
  );

  emptyStateEl = h("div", { className: "empty-overlay" });

  previewEmptyEl = h(
    "div",
    { className: "preview-empty" },
    h("p", { textContent: "開啟筆記後，這裡會顯示即時渲染預覽。" }),
  );

  // 文件列（DL-102 第二步）：路徑與狀態、檢視模式、儲存、歷程、文件「⋯」；
  // 沒開文件時整列隱藏（syncChrome 控制）
  const contextBar = (contextBarEl = h(
    "div",
    { className: "context-bar doc-bar", testid: "doc-bar", attrs: { "aria-label": "文件列" } },
    h("div", { className: "context-path" }, icon("note", "context-icon"), where),
    h("div", { className: "context-meta" }, previewLoading, statePill),
    h(
      "div",
      {
        className: "toolbar-group segmented doc-view-modes",
        attrs: { role: "group", "aria-label": "檢視模式" },
      },
      viewBtn("edit", "編輯", "Alt+1"),
      viewBtn("split", "並排", "Alt+2"),
      viewBtn("preview", "預覽", "Alt+3"),
    ),
    saveBtn,
    historyBtn,
    docMoreBtn,
  ));

  const editorPane = h(
    "section",
    { className: "editor-pane", attrs: { "aria-label": "Markdown 編輯區" } },
    formatToolbar(),
    editorHost,
  );
  splitterEl = h("div", {
    className: "splitter",
    testid: "splitter",
    tabIndex: 0,
    title: "拖曳調整編輯與預覽寬度（雙擊重設）",
    attrs: {
      role: "separator",
      "aria-orientation": "vertical",
      "aria-label": "調整編輯與預覽寬度比例",
      "aria-valuemin": "25",
      "aria-valuemax": "75",
      "aria-valuenow": "50",
    },
  });
  const previewPane = h(
    "section",
    { className: "preview-pane", attrs: { "aria-label": "即時預覽區" } },
    preview.frame,
    previewEmptyEl,
  );

  // 首頁蓋住整個編輯與預覽區
  panesEl = h("div", { className: "panes" }, editorPane, splitterEl, previewPane, emptyStateEl);
  setSplitRatio(50);
  setupSplitter();
  setupNoteDrag();

  settingsOverlayEl = h("div", { className: "settings-overlay", hidden: true });
  workspaceEl = h("div", { className: "workspace" }, contextBar, panesEl, settingsOverlayEl);

  sidePanelTitleEl = h("h2", { className: "side-panel-title" });
  const sidePanelClose = button("", closePanel, {
    testid: "choice-close",
    icon: "close",
    variant: "ghost",
    ariaLabel: "關閉側面板",
    className: "icon-only",
  });
  sidePanelBodyEl = h("div", { className: "side-panel-body" });
  sidePanelEl = h(
    "aside",
    {
      className: "side-panel",
      testid: "side-panel",
      hidden: true,
      attrs: { "aria-label": "工具面板" },
    },
    h("div", { className: "side-panel-head" }, sidePanelTitleEl, sidePanelClose),
    sidePanelBodyEl,
  );
  sidePanelBackdropEl = h("div", {
    className: "backdrop panel-backdrop",
    hidden: true,
    onclick: closePanel,
  });

  root.append(
    header,
    message,
    h("main", {}, sidebarBackdropEl, sidebarEl, workspaceEl, sidePanelBackdropEl, sidePanelEl),
    h(
      "footer",
      { className: "statusbar" },
      h("div", { className: "status-left" }, others, hint),
      h(
        "div",
        { className: "status-right" },
        h("span", { className: "shortcut-note", textContent: "草稿僅存本機・Ctrl+S 寫入伺服器・Ctrl+K 指令面板" }),
      ),
    ),
  );

  narrowQuery.addEventListener("change", (event) => {
    sidebarOpen = !event.matches && !writing.focus;
    closeMenus();
    syncChrome();
  });
  window.addEventListener("resize", () => syncChrome());
  subscribeTheme((resolved) => {
    preview.setTheme(resolved);
    syncChrome();
  });
  syncChrome();
}

api.onSignedOut = showLogin;
api.onConnection = (connected) => {
  online = connected;
  showState();
};
window.addEventListener("offline", () => api.onConnection(false));
window.addEventListener("online", () => api.onConnection(true));
window.addEventListener("beforeunload", (event) => {
  if (!session?.dirty) return;
  void keepDraft();
  event.preventDefault();
});
window.addEventListener("keydown", (event) => {
  // 中文輸入法組字期間不攔截任何按鍵
  if (event.isComposing || event.keyCode === 229) return;
  const exactMod = event.ctrlKey !== event.metaKey && !event.shiftKey && !event.altKey;
  const exactAlt = event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
  const key = event.key.toLowerCase();

  if (exactMod && key === "s") {
    event.preventDefault();
    // 有模態對話框開啟、編輯器已自行處理或焦點在編輯器內時，不再重複送出
    if (
      !event.defaultPrevented &&
      !document.querySelector("dialog[open]") &&
      !editorHost.contains(event.target as Node)
    ) {
      void guard(save());
    }
    return;
  }

  // 有模態對話框開啟或編輯器／元件已處理按鍵時，全域快捷鍵一律不觸發
  if (loginShown || document.querySelector("dialog[open]") || event.defaultPrevented) return;

  if (exactMod && key === "k") {
    event.preventDefault();
    launchPalette();
    return;
  }

  if (exactMod && event.key === ",") {
    event.preventDefault();
    toggleSettings();
    return;
  }

  if (exactAlt) {
    if (key === "n") {
      event.preventDefault();
      void guard(createNote());
      return;
    }
    if (key === "b") {
      event.preventDefault();
      sidebarOpen = !sidebarOpen;
      syncChrome();
      return;
    }
    if (key === "1") {
      event.preventDefault();
      setViewMode("edit");
      return;
    }
    if (key === "2" && !narrowQuery.matches) {
      event.preventDefault();
      setViewMode("split");
      return;
    }
    if (key === "3") {
      event.preventDefault();
      setViewMode("preview");
      return;
    }
    if (event.key === "/") {
      event.preventDefault();
      void showShortcuts();
      return;
    }
  }

  if (event.key === "Escape") {
    // 編輯器內有開啟尋找／自動完成面板時，交由 CodeMirror 關閉
    if (
      editorHost.contains(event.target as Node) &&
      editorHost.querySelector(".cm-panels, .cm-tooltip")
    ) {
      return;
    }
    if (moreMenu?.isOpen()) moreMenu.close();
    else if (docMenu?.isOpen()) docMenu.close();
    else if (!sidePanelEl.hidden) closePanel();
    else if (settingsOpen) closeSettings();
    else if (sidebarOpen && narrowQuery.matches) {
      sidebarOpen = false;
      syncChrome();
    }
  }
});

layout();
void guard(
  (async () => {
    if (await api.resume()) await start();
    else showLogin();
  })(),
);
