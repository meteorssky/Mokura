// 筆記歷程置中模態對話框：版本清單、內容與差異並排檢視、還原與未儲存草稿保護。

import "./history.css";
import { type Api, ApiError, Offline, type Revision } from "./api";
import { diffView, versionView } from "./editor";
import { icon } from "./icons";
import { changeBadge } from "./panels";
import { button, confirmed, h } from "./ui";

export interface HistoryHost {
  api: Api;
  current: () => { path: string; text: string; dirty: boolean } | null;
  keepDraft: () => Promise<void>;
  open: (path: string) => Promise<void>;
  notify: (message: string, kind?: "info" | "success" | "warn" | "error") => void;
  restoreFocus?: () => void;
}

type DetailMode = "diff" | "content";

function badge(text: string): HTMLElement {
  return h("span", { className: "badge badge-neutral", textContent: text });
}

function emptyState(title: string, detail?: string): HTMLElement {
  return h(
    "div",
    { className: "panel-empty" },
    h("p", { className: "panel-empty-title", textContent: title }),
    detail ? h("p", { className: "panel-empty-desc", textContent: detail }) : null,
  );
}

function errorMessage(error: unknown, fallbackPrefix = "載入失敗"): string {
  if (error instanceof Offline) return "目前連不到伺服器，無法載入資料。";
  if (error instanceof ApiError) {
    return `${error.message}${error.body.hint ? `（${error.body.hint}）` : ""}`;
  }
  return `${fallbackPrefix}：${String(error)}`;
}

function errorBox(error: unknown): HTMLElement {
  return h("div", {
    className: "panel-error",
    attrs: { role: "alert" },
    textContent: errorMessage(error),
  });
}

function topOpenDialog(): Element | null {
  const open = document.querySelectorAll("dialog[open]");
  return open.length ? open[open.length - 1]! : null;
}

function getFocusable(container: HTMLElement): HTMLElement[] {
  const selector = [
    "a[href]",
    "button:not([disabled])",
    "input:not([disabled])",
    "select:not([disabled])",
    "textarea:not([disabled])",
    '[tabindex]:not([tabindex="-1"])',
  ].join(",");
  return [...container.querySelectorAll<HTMLElement>(selector)].filter(
    (el) => el.getClientRects().length > 0 && !el.closest("[hidden]"),
  );
}

export async function openHistoryModal(host: HistoryHost): Promise<void> {
  if (document.querySelector("dialog[open]")) return;
  const note = host.current();
  if (!note) {
    host.notify("先開啟一篇筆記", "info");
    return;
  }
  const notePath = note.path;
  const previousFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  const titleId = `history-title-${Math.random().toString(36).slice(2, 8)}`;
  const dialog = h("dialog", {
    className: "history-dialog",
    testid: "history-dialog",
    tabIndex: -1,
    attrs: { "aria-labelledby": titleId },
  });

  let closed = false;
  let shouldRestoreFocus = true;
  let loadSeq = 0;
  let detailSeq = 0;
  let backdropDown = false;

  const close = (restoreFocus = true) => {
    if (closed) return;
    closed = true;
    shouldRestoreFocus = restoreFocus;
    loadSeq += 1;
    detailSeq += 1;
    if (dialog.open) dialog.close();
  };

  const closeBtn = button("", () => close(), {
    testid: "history-close",
    icon: "close",
    variant: "ghost",
    ariaLabel: "關閉歷程",
    title: "關閉（Esc）",
    className: "icon-only",
  });

  const head = h(
    "div",
    { className: "history-head" },
    h(
      "div",
      { className: "history-head-main" },
      icon("history", "history-head-icon"),
      h("h2", { id: titleId, className: "history-title", testid: "history-title", textContent: `歷程：${notePath}` }),
    ),
    closeBtn,
  );

  const draftBanner = note.dirty
    ? h("p", {
        className: "history-draft-banner",
        testid: "history-draft-banner",
        textContent:
          "目前編輯區有未儲存的修改；「差異比較」會對照編輯區目前內容，「還原」會建立新版本並保留你的本機草稿。",
      })
    : null;

  const body = h(
    "div",
    { className: "history-body is-single" },
    h("p", { className: "loading-inline", textContent: "載入歷程中…" }),
  );

  if (draftBanner) dialog.append(head, draftBanner, body);
  else dialog.append(head, body);

  dialog.oncancel = (event) => {
    if (topOpenDialog() !== dialog) return;
    event.preventDefault();
    close();
  };

  dialog.onpointerdown = (event) => {
    backdropDown = event.target === dialog;
  };
  dialog.onclick = (event) => {
    if (backdropDown && event.target === dialog) close();
    backdropDown = false;
  };

  dialog.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (topOpenDialog() !== dialog) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (event.key !== "Tab") return;
    const focusables = getFocusable(dialog);
    if (!focusables.length) {
      event.preventDefault();
      dialog.focus();
      return;
    }
    const first = focusables[0]!;
    const last = focusables[focusables.length - 1]!;
    const active = document.activeElement;
    if (event.shiftKey) {
      if (active === first || !dialog.contains(active)) {
        event.preventDefault();
        last.focus();
      }
    } else if (active === last || !dialog.contains(active)) {
      event.preventDefault();
      first.focus();
    }
  });

  dialog.onclose = () => {
    closed = true;
    loadSeq += 1;
    detailSeq += 1;
    dialog.remove();
    if (!shouldRestoreFocus) return;
    if (previousFocus && previousFocus.isConnected && previousFocus !== document.body) {
      previousFocus.focus();
    } else {
      host.restoreFocus?.();
    }
  };

  document.body.append(dialog);
  dialog.showModal();
  closeBtn.focus();

  const myLoadSeq = ++loadSeq;
  let versions: Revision[];
  try {
    versions = await host.api.history(notePath);
  } catch (error) {
    if (closed || myLoadSeq !== loadSeq || !dialog.isConnected) return;
    body.className = "history-body is-single";
    body.replaceChildren(errorBox(error));
    return;
  }

  if (closed || myLoadSeq !== loadSeq || !dialog.isConnected) return;
  if (!versions.length) {
    body.className = "history-body is-single";
    body.replaceChildren(emptyState("尚無版本紀錄", "按下儲存後會建立第一個 Git 版本。"));
    return;
  }

  const versionCache = new Map<string, string>();
  const rowMap = new Map<string, HTMLLIElement>();
  let selectedVersion: Revision | null = null;
  let mode: DetailMode = "diff";

  const detailInfo = h("div", { className: "history-detail-info" });
  const diffModeBtn = button("差異比較", () => void switchMode("diff"), {
    testid: "history-mode-diff",
    variant: "ghost",
    className: "seg-btn active",
  });
  const contentModeBtn = button("版本內容", () => void switchMode("content"), {
    testid: "history-mode-content",
    variant: "ghost",
    className: "seg-btn",
  });
  const modeGroup = h(
    "div",
    { className: "segmented history-mode-group", attrs: { role: "group", "aria-label": "檢視方式" } },
    diffModeBtn,
    contentModeBtn,
  );
  const detailBar = h("div", { className: "history-detail-bar" }, detailInfo, modeGroup);
  const detailContent = h("div", { className: "history-detail-content" });
  const detailPane = h(
    "section",
    { className: "history-detail-pane", testid: "history-detail", attrs: { "aria-label": "版本內容與差異" } },
    detailBar,
    detailContent,
  );

  const syncModeButtons = () => {
    diffModeBtn.classList.toggle("active", mode === "diff");
    diffModeBtn.setAttribute("aria-pressed", String(mode === "diff"));
    contentModeBtn.classList.toggle("active", mode === "content");
    contentModeBtn.setAttribute("aria-pressed", String(mode === "content"));
  };

  const renderDetail = (version: Revision, rawContent: string) => {
    const live = host.current();
    if (!live || live.path !== notePath) return;
    const before = rawContent.replace(/^\uFEFF/, "").replaceAll("\r\n", "\n");
    const change = changeBadge(version.change);
    detailInfo.replaceChildren(
      h("span", { textContent: version.time.replace("T", " ").slice(0, 19) }),
      ...(change ? [change] : []),
      badge(version.source),
    );
    syncModeButtons();

    if (mode === "content") {
      detailContent.replaceChildren(
        h("p", { className: "diff-caption", textContent: "這個版本的完整內容（唯讀）" }),
        versionView(before),
      );
      return;
    }

    detailContent.replaceChildren(
      h("p", { className: "diff-caption", textContent: "上／左：這個版本　下／右：目前編輯中的內容" }),
      ...(before === live.text
        ? [
            h("p", {
              className: "diff-same",
              textContent: "這個版本與目前編輯中的內容完全相同，沒有差異（例如只是改名或搬移的版本）。",
            }),
          ]
        : []),
      diffView(before, live.text),
    );
  };

  const loadVersion = async (version: Revision, nextMode?: DetailMode) => {
    if (nextMode) mode = nextMode;
    selectedVersion = version;
    for (const [commit, el] of rowMap) {
      el.classList.toggle("is-selected", commit === version.commit);
    }
    syncModeButtons();

    const cached = versionCache.get(version.commit);
    if (cached !== undefined) {
      renderDetail(version, cached);
      return;
    }

    const seq = ++detailSeq;
    detailContent.replaceChildren(h("p", { className: "loading-inline", textContent: "載入版本中…" }));
    try {
      const content = await host.api.version(notePath, version.commit);
      if (closed || seq !== detailSeq || !dialog.isConnected) return;
      versionCache.set(version.commit, content);
      renderDetail(version, content);
    } catch (error) {
      if (closed || seq !== detailSeq || !dialog.isConnected) return;
      detailContent.replaceChildren(errorBox(error));
    }
  };

  const switchMode = async (nextMode: DetailMode) => {
    mode = nextMode;
    syncModeButtons();
    if (selectedVersion) await loadVersion(selectedVersion, nextMode);
  };

  const restoreVersion = async (version: Revision) => {
    const live = host.current();
    if (!live || live.path !== notePath) return;
    const detail = live.dirty
      ? "會以它建立一個新版本，不改寫歷史。目前編輯區有未儲存的修改，會保留在本機草稿中，不會被直接覆蓋。"
      : "會以它建立一個新版本，不改寫歷史。";
    if (!(await confirmed("還原這個版本？", detail, "還原"))) return;
    try {
      await host.keepDraft();
      await host.api.restore(notePath, version.commit);
      close(false);
      await host.open(notePath);
      host.notify("已還原", "success");
    } catch (error) {
      host.notify(errorMessage(error, "還原失敗"), "error");
    }
  };

  const list = h(
    "ul",
    { className: "rows history-rows", testid: "versions" },
    ...versions.map((version) => {
      const change = changeBadge(version.change);
      const rowMain = h(
        "div",
        {
          className: "row-main history-row-main",
          onclick: () => void loadVersion(version),
        },
        h("span", { className: "row-title", textContent: version.time.replace("T", " ").slice(0, 19) }),
        h(
          "div",
          { className: "row-badges" },
          ...(change ? [change] : []),
          badge(version.source),
          h("span", { className: "history-commit", textContent: version.commit.slice(0, 7) }),
        ),
      );
      const row = h(
        "li",
        { className: "row-card history-row" },
        rowMain,
        h(
          "div",
          { className: "row-actions" },
          button("比較", () => void loadVersion(version, "diff"), { variant: "ghost" }),
          button("還原", () => void restoreVersion(version)),
        ),
      );
      rowMap.set(version.commit, row);
      return row;
    }),
  );

  const listPane = h(
    "section",
    { className: "history-list-pane", testid: "history-list-pane", attrs: { "aria-label": "版本清單" } },
    h("div", { className: "history-list-meta", textContent: `共 ${versions.length} 個版本` }),
    list,
  );

  body.className = "history-body";
  body.replaceChildren(listPane, detailPane);

  await loadVersion(versions[0]!, "diff");
}
