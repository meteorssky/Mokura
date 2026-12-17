// 錨點彈出選單的共用行為（DL-102）：頂列「更多」與文件列「⋯」選單都用它，
// 操作方式一致：Esc 關閉且焦點回到按鈕、上下方向鍵移動、點外面關閉、Tab 關閉、組字中不處理。

export interface PopupMenuOptions {
  menu: HTMLElement;
  anchor: HTMLElement;
  /** 傳回的項目點按後不關閉選單（例如主題切換可以連續按） */
  stayOpen?: (target: Element) => boolean;
  /** 開啟前呼叫；用於關閉其他已開啟的選單 */
  onOpen?: () => void;
}

export interface PopupMenu {
  /** 開則關、關則開 */
  toggle(): void;
  /** 關閉選單；restoreFocus 把焦點還給錨點按鈕 */
  close(restoreFocus?: boolean): void;
  isOpen(): boolean;
}

const VIEWPORT_MARGIN = 8;

export function createPopupMenu(options: PopupMenuOptions): PopupMenu {
  const { menu, anchor } = options;
  let cleanup: (() => void) | null = null;

  /** 選單裡看得到的項目（display:none 的不算） */
  function visibleItems(): HTMLButtonElement[] {
    return Array.from(menu.querySelectorAll<HTMLButtonElement>("button")).filter(
      (btn) => btn.getClientRects().length > 0,
    );
  }

  /** 錨點右緣對齊、掛在下方；下面放不下就翻到上方，並留在視窗內 */
  function position() {
    const rect = menu.getBoundingClientRect();
    const a = anchor.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    let left = a.right - rect.width;
    let top = a.bottom + 4;
    if (left + rect.width > vw - VIEWPORT_MARGIN) {
      left = Math.max(VIEWPORT_MARGIN, vw - rect.width - VIEWPORT_MARGIN);
    }
    if (top + rect.height > vh - VIEWPORT_MARGIN && a.top - rect.height - 4 >= VIEWPORT_MARGIN) {
      top = a.top - rect.height - 4;
    }
    menu.style.left = `${Math.max(VIEWPORT_MARGIN, left)}px`;
    menu.style.top = `${Math.max(VIEWPORT_MARGIN, top)}px`;
  }

  function close(restoreFocus = false) {
    if (menu.hidden) return;
    cleanup?.();
    cleanup = null;
    menu.hidden = true;
    anchor.setAttribute("aria-expanded", "false");
    if (restoreFocus && anchor.isConnected) anchor.focus();
  }

  function open() {
    options.onOpen?.();
    menu.hidden = false;
    anchor.setAttribute("aria-expanded", "true");
    position();
    // 焦點放到第一個可用的項目
    const items = visibleItems();
    (items.find((btn) => !btn.disabled) ?? items[0])?.focus();

    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (menu.contains(target)) return;
      if (anchor.contains(target)) return;
      close(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.isComposing || event.keyCode === 229) return;
      event.preventDefault();
      event.stopPropagation();
      close(true);
    };
    const onResize = () => close(false);
    document.addEventListener("pointerdown", onPointerDown, true);
    document.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onResize);
    cleanup = () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      document.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onResize);
    };
  }

  // 點項目後關閉選單、焦點回到按鈕；stayOpen 的項目例外，才能連續按
  menu.addEventListener(
    "click",
    (event) => {
      const target = event.target instanceof Element ? event.target.closest("button") : null;
      if (!target) return;
      if (options.stayOpen?.(target)) return;
      close(true);
    },
    true,
  );

  menu.addEventListener("keydown", (event) => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Tab") {
      // 先把焦點還給按鈕，Tab 才會從選單錨點接著走
      close(true);
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    event.preventDefault();
    const items = visibleItems();
    if (!items.length) return;
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      event.key === "ArrowDown"
        ? (current + 1) % items.length
        : (current - 1 + items.length) % items.length;
    items[next]?.focus();
  });

  return {
    toggle() {
      if (menu.hidden) open();
      else close(false);
    },
    close,
    isOpen: () => !menu.hidden,
  };
}