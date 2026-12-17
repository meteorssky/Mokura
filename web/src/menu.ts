// 「新增」選單與筆記庫右鍵選單（W20、DL-100）。

import "./menu.css";
import { icon, type IconName } from "./icons";
import { h } from "./ui";

export interface MenuEntry {
  id: string;
  label: string;
  icon: IconName;
  testid: string;
  run: () => void;
}

export interface PinTarget {
  path: string;
  kind: "note" | "folder";
}

export interface AddMenuActions {
  createNote: (folderPrefix?: string) => void;
  createMemo: () => void;
  createFolder: (folderPrefix?: string) => void;
  isPinned?: (path: string, kind: "note" | "folder") => boolean;
  togglePin?: (path: string, kind: "note" | "folder") => void;
}

export interface OpenMenuOptions {
  anchor?: HTMLElement | null;
  point?: { x: number; y: number };
  returnFocus?: HTMLElement | null;
  folderPrefix?: string;
  includeMemo?: boolean;
  pinTarget?: PinTarget;
  ariaLabel?: string;
}

export interface VaultTargetInfo {
  folderPrefix: string;
  includeMemo: boolean;
  pinTarget?: PinTarget;
}

/** 從筆記庫清單內的目標節點判斷預設資料夾前綴、是否顯示短記錄與釘選目標 */
export function resolveVaultTarget(target: EventTarget | null): VaultTargetInfo {
  const el = target instanceof Element ? target : null;
  const folderEl = el?.closest<HTMLElement>("summary.tree-folder[data-folder]");
  if (folderEl?.dataset["folder"]) {
    const folder = folderEl.dataset["folder"];
    return {
      folderPrefix: `${folder}/`,
      includeMemo: false,
      pinTarget: { path: folder, kind: "folder" },
    };
  }
  const noteEl = el?.closest<HTMLElement>("button.note[title]");
  if (noteEl?.title) {
    const slash = noteEl.title.lastIndexOf("/");
    const folderPrefix = slash >= 0 ? noteEl.title.slice(0, slash + 1) : "";
    return {
      folderPrefix,
      includeMemo: folderPrefix === "",
      pinTarget: { path: noteEl.title, kind: "note" },
    };
  }
  return { folderPrefix: "", includeMemo: true };
}

const VIEWPORT_MARGIN = 8;
const LONG_PRESS_MS = 500;
const MOVE_CANCEL_PX = 10;

export class AddMenuController {
  private menuEl: HTMLElement | null = null;
  private activeAnchor: HTMLElement | null = null;
  private returnFocusEl: HTMLElement | null = null;
  private cleanupListeners: (() => void) | null = null;

  constructor(private readonly actions: AddMenuActions) {}

  isOpen(): boolean {
    return this.menuEl !== null;
  }

  close(restoreFocus = false): void {
    if (!this.menuEl) return;
    const toFocus = restoreFocus ? (this.returnFocusEl ?? this.activeAnchor) : null;
    this.cleanupListeners?.();
    this.cleanupListeners = null;
    this.menuEl.remove();
    this.menuEl = null;
    if (this.activeAnchor) {
      this.activeAnchor.setAttribute("aria-expanded", "false");
      this.activeAnchor = null;
    }
    this.returnFocusEl = null;
    if (toFocus && toFocus.isConnected) {
      toFocus.focus();
    }
  }

  toggleFromButton(anchor: HTMLElement, folderPrefix?: string): void {
    if (this.menuEl && this.activeAnchor === anchor) {
      this.close(false);
      return;
    }
    this.open({
      anchor,
      returnFocus: anchor,
      includeMemo: true,
      ...(folderPrefix !== undefined ? { folderPrefix } : {}),
      ariaLabel: "新增項目選單",
    });
  }

  open(options: OpenMenuOptions): void {
    this.close(false);
    const includeMemo = options.includeMemo ?? true;
    const prefix = options.folderPrefix;

    const entries: MenuEntry[] = [
      {
        id: "new-note",
        label: "新增檔案",
        icon: "note",
        testid: "menu-new-note",
        run: () => this.actions.createNote(prefix),
      },
      ...(includeMemo
        ? [
            {
              id: "new-memo",
              label: "短記錄",
              icon: "plus" as const,
              testid: "menu-new-memo",
              run: () => this.actions.createMemo(),
            },
          ]
        : []),
      {
        id: "new-folder",
        label: "新增目錄",
        icon: "folder",
        testid: "menu-new-folder",
        run: () => this.actions.createFolder(prefix ?? ""),
      },
      ...(options.pinTarget && this.actions.togglePin
        ? [
            {
              id: "toggle-pin",
              label: this.actions.isPinned?.(options.pinTarget.path, options.pinTarget.kind)
                ? "取消釘選"
                : "釘選",
              icon: "pin" as const,
              testid: "menu-pin",
              run: () => this.actions.togglePin!(options.pinTarget!.path, options.pinTarget!.kind),
            },
          ]
        : []),
    ];

    const buttons: HTMLButtonElement[] = [];
    const menu = h("div", {
      className: "action-menu",
      testid: "new-menu",
      attrs: {
        role: "menu",
        "aria-label": options.ariaLabel ?? "新增選單",
      },
    });

    for (const entry of entries) {
      const btn = h(
        "button",
        {
          type: "button",
          className: "action-menu-item",
          testid: entry.testid,
          attrs: { role: "menuitem" },
          onclick: () => {
            this.close(false);
            entry.run();
          },
        },
        icon(entry.icon),
        h("span", { textContent: entry.label }),
      );
      buttons.push(btn);
      menu.append(btn);
    }

    menu.addEventListener("keydown", (event) => {
      if (event.isComposing || event.keyCode === 229) return;
      const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
      if (event.key === "ArrowDown") {
        event.preventDefault();
        buttons[(current + 1) % buttons.length]?.focus();
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        buttons[(current - 1 + buttons.length) % buttons.length]?.focus();
      } else if (event.key === "Home") {
        event.preventDefault();
        buttons[0]?.focus();
      } else if (event.key === "End") {
        event.preventDefault();
        buttons[buttons.length - 1]?.focus();
      } else if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        this.close(true);
      } else if (event.key === "Tab") {
        this.close(false);
      }
    });

    menu.style.visibility = "hidden";
    document.body.append(menu);
    this.menuEl = menu;
    this.activeAnchor = options.anchor ?? null;
    this.returnFocusEl = options.returnFocus ?? null;
    if (this.activeAnchor) {
      this.activeAnchor.setAttribute("aria-expanded", "true");
    }

    this.position(menu, options.anchor ?? null, options.point);
    menu.style.visibility = "visible";

    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (menu.contains(target)) return;
      if (this.activeAnchor && this.activeAnchor.contains(target)) return;
      this.close(false);
    };
    const onScroll = (event: Event) => {
      if (event.target instanceof Node && menu.contains(event.target)) return;
      this.close(false);
    };
    const onResize = () => this.close(false);
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !event.isComposing && event.keyCode !== 229) {
        event.preventDefault();
        event.stopPropagation();
        this.close(true);
      }
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    this.cleanupListeners = () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
    };

    buttons[0]?.focus();
  }

  private position(
    menu: HTMLElement,
    anchor: HTMLElement | null,
    point?: { x: number; y: number },
  ): void {
    const rect = menu.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    let left = VIEWPORT_MARGIN;
    let top = VIEWPORT_MARGIN;

    if (point) {
      left = point.x;
      top = point.y;
    } else if (anchor) {
      const a = anchor.getBoundingClientRect();
      left = a.left;
      top = a.bottom + 4;
      if (left + rect.width > vw - VIEWPORT_MARGIN) {
        left = a.right - rect.width;
      }
      if (top + rect.height > vh - VIEWPORT_MARGIN && a.top - rect.height - 4 >= VIEWPORT_MARGIN) {
        top = a.top - rect.height - 4;
      }
    }

    const maxLeft = Math.max(VIEWPORT_MARGIN, vw - rect.width - VIEWPORT_MARGIN);
    const maxTop = Math.max(VIEWPORT_MARGIN, vh - rect.height - VIEWPORT_MARGIN);
    menu.style.left = `${Math.min(Math.max(VIEWPORT_MARGIN, left), maxLeft)}px`;
    menu.style.top = `${Math.min(Math.max(VIEWPORT_MARGIN, top), maxTop)}px`;
  }

  /** 只在筆記庫清單區（files）綁定右鍵、Shift+F10／選單鍵與觸控長按 */
  attachVaultContext(filesEl: HTMLElement): void {
    let suppressContextMenuUntil = 0;
    let pressTimer = 0;
    let pressStart: { x: number; y: number; target: EventTarget | null } | null = null;

    const clearPress = () => {
      if (pressTimer) {
        window.clearTimeout(pressTimer);
        pressTimer = 0;
      }
      pressStart = null;
    };

    filesEl.addEventListener("contextmenu", (event) => {
      event.preventDefault();
      if (Date.now() < suppressContextMenuUntil) return;
      const info = resolveVaultTarget(event.target);
      const returnFocus = event.target instanceof HTMLElement ? event.target : filesEl;
      this.open({
        point: { x: event.clientX, y: event.clientY },
        returnFocus,
        folderPrefix: info.folderPrefix,
        includeMemo: info.includeMemo,
        ...(info.pinTarget ? { pinTarget: info.pinTarget } : {}),
        ariaLabel: "筆記庫右鍵新增選單",
      });
    });

    filesEl.addEventListener("keydown", (event) => {
      if (event.isComposing || event.keyCode === 229) return;
      const isContextKey =
        event.key === "ContextMenu" ||
        (event.shiftKey && event.key === "F10" && !event.ctrlKey && !event.altKey && !event.metaKey);
      if (!isContextKey) return;
      event.preventDefault();
      const targetEl = event.target instanceof HTMLElement ? event.target : filesEl;
      const info = resolveVaultTarget(targetEl);
      const rect = targetEl.getBoundingClientRect();
      this.open({
        point: {
          x: rect.left + Math.min(24, Math.max(8, rect.width / 2)),
          y: Math.min(rect.bottom + 2, rect.top + 28),
        },
        returnFocus: targetEl,
        folderPrefix: info.folderPrefix,
        includeMemo: info.includeMemo,
        ...(info.pinTarget ? { pinTarget: info.pinTarget } : {}),
        ariaLabel: "筆記庫新增選單",
      });
    });

    filesEl.addEventListener("pointerdown", (event) => {
      if (event.pointerType !== "touch") return;
      clearPress();
      const target = event.target;
      const x = event.clientX;
      const y = event.clientY;
      pressStart = { x, y, target };
      pressTimer = window.setTimeout(() => {
        pressTimer = 0;
        const current = pressStart;
        pressStart = null;
        if (!current) return;
        suppressContextMenuUntil = Date.now() + 800;
        const info = resolveVaultTarget(current.target);
        const returnFocus = current.target instanceof HTMLElement ? current.target : filesEl;
        this.open({
          point: { x: current.x, y: current.y },
          returnFocus,
          folderPrefix: info.folderPrefix,
          includeMemo: info.includeMemo,
          ...(info.pinTarget ? { pinTarget: info.pinTarget } : {}),
          ariaLabel: "筆記庫長按新增選單",
        });
      }, LONG_PRESS_MS);
    });

    filesEl.addEventListener("pointermove", (event) => {
      if (!pressStart || event.pointerType !== "touch") return;
      const dx = event.clientX - pressStart.x;
      const dy = event.clientY - pressStart.y;
      if (Math.hypot(dx, dy) > MOVE_CANCEL_PX) {
        clearPress();
      }
    });
    filesEl.addEventListener("pointerup", clearPress);
    filesEl.addEventListener("pointercancel", clearPress);
  }
}
