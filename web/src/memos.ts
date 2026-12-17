// 首頁短記錄（W19、F34、F36）：本機 IndexedDB 佇列、冪等送出、服務端預覽渲染、單則編輯與刪除。

import { ApiError, type MemoDeleteResult, type MemoItem, type MemoPage, type MemoWriteResult, Offline } from "./api";
import { shiftDateKey } from "./calendar";
import { icon } from "./icons";
import { button, h } from "./ui";

export interface PendingMemo {
  key: string;
  date: string;
  time: string;
  content: string;
  createdAt: number;
  status: "sending" | "failed";
  error?: string;
}

export interface MemoApi {
  memos: (before?: string, beforeTime?: string, limit?: number) => Promise<MemoPage>;
  createMemo: (idempotencyKey: string, date: string, time: string, content: string) => Promise<MemoWriteResult>;
  updateMemo: (date: string, time: string, content: string, baseHash: string) => Promise<MemoWriteResult>;
  deleteMemo: (date: string, time: string, baseHash: string) => Promise<MemoDeleteResult>;
}

export interface MemoControllerDeps {
  api: MemoApi;
  store: PendingMemoStore;
  openNote: (path: string) => void;
  notify: (message: string, kind?: "info" | "success" | "warn" | "error") => void;
  vaultChanged: () => void;
  confirmDelete: (memo: MemoItem) => Promise<boolean>;
  /** 短記錄是否跨過「繼續寫」門檻（或首次載入完成）時呼叫，讓首頁重新排版 */
  onStreamStateChange?: () => void;
}

const DATABASE = "mokura-memos";
const STORE = "pending";
const PAGE_SIZE = 20;
const COLLAPSE_MAX_HEIGHT = 188;
/** 短記錄少於這則數時，首頁主欄接「繼續寫」並隱藏側欄的「最近修改」（DL-116） */
export const CONTINUE_BELOW = 5;

export function isLongMemoContent(content: string): boolean {
  return content.length > 280 || content.split("\n").length > 8;
}

/** 透過現有分頁參數（before / before_time / limit）抓齊指定日期的全部短記錄 */
export async function fetchMemosForDate(
  api: Pick<MemoApi, "memos">,
  date: string,
  shouldStop: () => boolean = () => false,
): Promise<MemoItem[]> {
  const nextDay = shiftDateKey(date, 1);
  if (!nextDay) return [];
  const collected: MemoItem[] = [];
  const seen = new Set<string>();
  let before: string | undefined = nextDay;
  let beforeTime: string | undefined;

  for (let i = 0; i < 200; i++) {
    if (shouldStop()) return [];
    const page = await api.memos(before, beforeTime, 100);
    if (shouldStop()) return [];
    for (const memo of page.entries) {
      if (memo.date === date) {
        const id = `${memo.date}/${memo.time}`;
        if (!seen.has(id)) {
          seen.add(id);
          collected.push(memo);
        }
      }
    }
    const last = page.entries[page.entries.length - 1];
    if (!page.has_more || !last || last.date < date || !page.next_before) {
      break;
    }
    before = page.next_before;
    beforeTime = page.next_before_time ?? undefined;
  }
  collected.sort(compareMemosDesc);
  return collected;
}

function done<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/** 瀏覽器本機待送出短記錄儲存（IndexedDB，寫入後才呼叫網路） */
export class PendingMemoStore {
  private db: Promise<IDBDatabase>;

  constructor(factory: IDBFactory = indexedDB) {
    const request = factory.open(DATABASE, 1);
    request.onupgradeneeded = () => {
      if (!request.result.objectStoreNames.contains(STORE)) {
        request.result.createObjectStore(STORE, { keyPath: "key" });
      }
    };
    this.db = done(request);
  }

  private async run<T>(mode: IDBTransactionMode, work: (store: IDBObjectStore) => IDBRequest<T>): Promise<T> {
    const db = await this.db;
    const transaction = db.transaction(STORE, mode);
    const request = work(transaction.objectStore(STORE));
    return new Promise((resolve, reject) => {
      transaction.oncomplete = () => resolve(request.result);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
    });
  }

  async put(item: PendingMemo): Promise<void> {
    await this.run("readwrite", (store) => store.put(item));
  }

  async remove(key: string): Promise<void> {
    await this.run("readwrite", (store) => store.delete(key));
  }

  async all(): Promise<PendingMemo[]> {
    const rows = (await this.run("readonly", (store) => store.getAll())) as PendingMemo[];
    return rows.sort((a, b) => b.createdAt - a.createdAt);
  }

  async clear(): Promise<void> {
    await this.run("readwrite", (store) => store.clear());
  }
}

/** 以瀏覽器目前本地時區產生 YYYY-MM-DD 與 HH:mm:ss */
export function localDateAndTime(now: Date = new Date()): { date: string; time: string } {
  const pad = (n: number) => String(n).padStart(2, "0");
  const date = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
  const time = `${pad(now.getHours())}:${pad(now.getMinutes())}:${pad(now.getSeconds())}`;
  return { date, time };
}

/** 產生冪等鍵（不使用受限於安全內容的 randomUUID，明文 HTTP 也可用） */
export function newIdempotencyKey(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** Enter 送出；Shift+Enter 換行；中文輸入法組字中不可送出 */
export function shouldSubmitOnKeydown(
  event: {
    key: string;
    shiftKey: boolean;
    ctrlKey: boolean;
    altKey: boolean;
    metaKey: boolean;
    isComposing?: boolean;
    keyCode?: number;
  },
  composing: boolean,
): boolean {
  if (event.key !== "Enter") return false;
  if (event.shiftKey || event.ctrlKey || event.altKey || event.metaKey) return false;
  if (composing || event.isComposing || event.keyCode === 229) return false;
  return true;
}

export function formatMemoError(error: unknown): string {
  if (error instanceof Offline) return "目前連不到伺服器，內容已留在本機，可稍後重送。";
  if (error instanceof ApiError) {
    return error.body.hint ? `${error.message}（${error.body.hint}）` : error.message;
  }
  return `送出失敗：${String(error)}`;
}

function parseTimeTuple(time: string): [number, number, number] {
  const [h = "0", m = "0", s] = time.split(":");
  return [Number(h), Number(m), s === undefined ? -1 : Number(s)];
}

export function compareMemosDesc(
  a: Pick<MemoItem, "date" | "time">,
  b: Pick<MemoItem, "date" | "time">,
): number {
  if (a.date !== b.date) return a.date < b.date ? 1 : -1;
  const ta = parseTimeTuple(a.time);
  const tb = parseTimeTuple(b.time);
  for (let i = 0; i < 3; i++) {
    if (ta[i]! !== tb[i]!) return tb[i]! - ta[i]!;
  }
  return 0;
}

export class MemoController {
  private readonly composerSectionEl: HTMLElement;
  private readonly streamSectionEl: HTMLElement;
  private readonly streamHeadingEl: HTMLElement;
  private readonly textareaEl: HTMLTextAreaElement;
  private readonly blankHintEl: HTMLElement;
  private readonly submitBtn: HTMLButtonElement;
  private readonly pendingEl: HTMLElement;
  private readonly listEl: HTMLElement;
  private readonly moreWrapEl: HTMLElement;
  private readonly moreBtn: HTMLButtonElement;

  private composing = false;
  private items: MemoItem[] = [];
  private filteredItems: MemoItem[] = [];
  private dateFilter: string | null = null;
  private filterSeq = 0;
  private expandedIds = new Set<string>();
  private pending: PendingMemo[] = [];
  private hasMore = false;
  private nextBefore: string | null = null;
  private nextBeforeTime: string | null = null;
  private loading = false;
  private loadingMore = false;
  private loadError: string | null = null;
  private loaded = false;
  private loadPromise: Promise<void> | null = null;
  private editingId: string | null = null;
  private editDraft = "";
  private savingEdit = false;
  /** 上次通知過的門檻狀態：null 尚未載入，true 少於門檻，false 已達門檻 */
  private lastStreamBelow: boolean | null = null;
  /** 首頁（非日期）的第一頁是否已載入，供 streamCount 使用 */
  private homeLoaded = false;

  constructor(private readonly deps: MemoControllerDeps) {
    this.textareaEl = h("textarea", {
      className: "memo-input",
      testid: "memo-input",
      placeholder: "記下想法…（Enter 送出，Shift+Enter 換行）",
      rows: 3,
      attrs: { "aria-label": "短記錄輸入框" },
    });
    this.textareaEl.addEventListener("compositionstart", () => {
      this.composing = true;
    });
    this.textareaEl.addEventListener("compositionend", () => {
      this.composing = false;
    });
    this.textareaEl.addEventListener("keydown", (event) => {
      if (shouldSubmitOnKeydown(event, this.composing)) {
        event.preventDefault();
        void this.submitFromInput();
      }
    });
    this.textareaEl.addEventListener("input", () => {
      if (this.textareaEl.value.trim()) this.setBlankHint(false);
    });

    this.blankHintEl = h("p", {
      className: "memo-blank-hint",
      testid: "memo-blank-hint",
      hidden: true,
      textContent: "短記錄內容不可為空白，請先輸入文字再送出。",
      attrs: { role: "alert" },
    });

    this.submitBtn = button("送出", () => void this.submitFromInput(), {
      variant: "primary",
      testid: "memo-submit",
    });

    const composer = h(
      "div",
      { className: "memo-composer" },
      this.textareaEl,
      this.blankHintEl,
      h(
        "div",
        { className: "memo-composer-foot" },
        h("span", { className: "memo-composer-hint", textContent: "Enter 送出・Shift+Enter 換行" }),
        this.submitBtn,
      ),
    );

    this.composerSectionEl = h(
      "section",
      { className: "home-section memo-section memo-composer-section", testid: "memo-composer" },
      h("h3", {}, icon("plus"), h("span", { textContent: "快速記錄" })),
      composer,
    );

    this.streamHeadingEl = h("span", { textContent: "短記錄" });
    this.pendingEl = h("div", { className: "memo-pending-list", testid: "memo-pending-list", hidden: true });
    this.listEl = h("div", { className: "memo-list", testid: "memo-list" });
    this.moreBtn = button("載入更多", () => void this.loadMore(), {
      variant: "ghost",
      testid: "memo-load-more",
    });
    this.moreWrapEl = h("div", { className: "memo-more", hidden: true }, this.moreBtn);

    this.streamSectionEl = h(
      "section",
      { className: "home-section memo-section memo-stream-section", testid: "memo-section" },
      h("div", { className: "memo-stream-head" }, h("h3", {}, this.streamHeadingEl)),
      this.pendingEl,
      this.listEl,
      this.moreWrapEl,
    );
  }

  mountComposer(): HTMLElement {
    return this.composerSectionEl;
  }

  mountStream(): HTMLElement {
    if (!this.loaded && !this.loadPromise) {
      void this.ensureLoaded();
    }
    return this.streamSectionEl;
  }

  focusInput(): void {
    this.textareaEl.focus();
    this.textareaEl.scrollIntoView({ block: "nearest" });
  }

  /** 首頁短記錄則數（已儲存與待送出）；尚未載入完成時為 null */
  streamCount(): number | null {
    if (!this.homeLoaded) return null;
    return this.items.length + this.pending.length;
  }

  private setBlankHint(show: boolean): void {
    this.blankHintEl.hidden = !show;
    this.textareaEl.setAttribute("aria-invalid", String(show));
  }

  /** 門檻狀態改變時通知一次（日期畫面也會記住狀態，回首頁時才不會漏看變化） */
  private syncStreamState(): void {
    const count = this.streamCount();
    const below = count === null ? null : count < CONTINUE_BELOW;
    if (below === this.lastStreamBelow) return;
    this.lastStreamBelow = below;
    this.deps.onStreamStateChange?.();
  }

  setDateFilter(date: string | null): void {
    if (this.dateFilter === date && (date !== null || this.loaded)) {
      return;
    }
    this.dateFilter = date;
    this.filterSeq += 1;
    this.editingId = null;
    this.editDraft = "";
    this.streamHeadingEl.textContent = date !== null ? "當天短記錄" : "短記錄";
    this.renderPending();
    if (date === null) {
      if (this.loaded || this.loadPromise) {
        void this.reload();
      } else {
        this.loading = false;
        this.renderList();
      }
      return;
    }
    this.filteredItems = [];
    this.loading = true;
    this.loadError = null;
    this.renderList();
    void this.loadForDate(date, this.filterSeq);
  }

  /** 清除日期篩選狀態並取消進行中的日期載入，不觸發重新載入（供切換筆記或回首頁前呼叫） */
  clearDateFilter(): void {
    this.dateFilter = null;
    this.filterSeq += 1;
    this.filteredItems = [];
    this.loading = false;
    this.loadError = null;
    this.editingId = null;
    this.editDraft = "";
    this.streamHeadingEl.textContent = "短記錄";
    this.renderPending();
  }

  private async loadForDate(date: string, seq: number): Promise<void> {
    try {
      const memos = await fetchMemosForDate(
        this.deps.api,
        date,
        () => seq !== this.filterSeq || this.dateFilter !== date,
      );
      if (seq !== this.filterSeq || this.dateFilter !== date) return;
      this.filteredItems = memos;
      this.loadError = null;
      this.loaded = true;
    } catch (error) {
      if (seq !== this.filterSeq || this.dateFilter !== date) return;
      this.loadError = formatMemoError(error);
    } finally {
      if (seq === this.filterSeq && this.dateFilter === date) {
        this.loading = false;
        this.renderList();
      }
    }
  }

  reset(): void {
    this.items = [];
    this.filteredItems = [];
    this.dateFilter = null;
    this.filterSeq += 1;
    this.expandedIds.clear();
    this.pending = [];
    this.hasMore = false;
    this.nextBefore = null;
    this.nextBeforeTime = null;
    this.loading = false;
    this.loadingMore = false;
    this.loadError = null;
    this.loaded = false;
    this.homeLoaded = false;
    this.loadPromise = null;
    this.editingId = null;
    this.editDraft = "";
    this.textareaEl.value = "";
    this.setBlankHint(false);
    this.streamHeadingEl.textContent = "短記錄";
    this.renderPending();
    this.renderList();
  }

  async ensureLoaded(): Promise<void> {
    if (this.loaded) return;
    if (this.loadPromise) return this.loadPromise;
    this.loadPromise = (async () => {
      await this.reload();
      this.loaded = true;
    })().finally(() => {
      this.loadPromise = null;
    });
    return this.loadPromise;
  }

  async reload(): Promise<void> {
    const seq = ++this.filterSeq;
    const activeDate = this.dateFilter;
    this.loading = true;
    this.loadError = null;
    try {
      this.pending = await this.deps.store.all();
    } catch {
      this.pending = [];
    }
    if (seq !== this.filterSeq || this.dateFilter !== activeDate) return;
    this.renderPending();
    this.renderList();

    // 若重整中斷了先前的送出，以原冪等鍵重試一次
    const interrupted = this.pending.filter((item) => item.status === "sending");
    if (activeDate !== null) {
      await this.loadForDate(activeDate, seq);
    } else {
      try {
        const page = await this.deps.api.memos(undefined, undefined, PAGE_SIZE);
        if (seq !== this.filterSeq || this.dateFilter !== null) return;
        this.items = page.entries;
        this.hasMore = page.has_more;
        this.nextBefore = page.next_before;
        this.nextBeforeTime = page.next_before_time;
        this.homeLoaded = true;
      } catch (error) {
        if (seq !== this.filterSeq || this.dateFilter !== null) return;
        this.loadError = formatMemoError(error);
      } finally {
        if (seq === this.filterSeq && this.dateFilter === null) {
          this.loading = false;
          this.renderList();
        }
      }
    }

    for (const item of interrupted) {
      void this.sendPending(item);
    }
  }

  async pendingCount(): Promise<number> {
    try {
      return (await this.deps.store.all()).length;
    } catch {
      return this.pending.length;
    }
  }

  async clearPending(): Promise<void> {
    this.pending = [];
    try {
      await this.deps.store.clear();
    } catch {
      // 忽略清理失敗
    }
    this.renderPending();
  }

  captureFocus(): (() => void) | null {
    const active = document.activeElement;
    if (
      !(active instanceof HTMLTextAreaElement) ||
      (!this.composerSectionEl.contains(active) && !this.streamSectionEl.contains(active))
    ) {
      return null;
    }
    const isMainInput = active === this.textareaEl;
    const start = active.selectionStart;
    const end = active.selectionEnd;
    return () => {
      const target = isMainInput
        ? this.textareaEl
        : this.streamSectionEl.querySelector<HTMLTextAreaElement>(".memo-edit-input");
      if (!target) return;
      target.focus({ preventScroll: true });
      try {
        target.setSelectionRange(start, end);
      } catch {
        // 忽略選取範圍還原失敗
      }
    };
  }

  private async submitFromInput(): Promise<void> {
    const content = this.textareaEl.value;
    if (!content.trim()) {
      // 空白送出不寫入任何東西，但要說明原因，不能讓按鍵看起來沒反應
      this.setBlankHint(true);
      this.textareaEl.focus();
      return;
    }
    this.setBlankHint(false);
    const { date, time } = localDateAndTime();
    const item: PendingMemo = {
      key: newIdempotencyKey(),
      date,
      time,
      content,
      createdAt: Date.now(),
      status: "sending",
    };

    try {
      await this.deps.store.put(item);
    } catch (error) {
      this.deps.notify(`無法寫入本機暫存：${String(error)}`, "error");
      return;
    }

    this.textareaEl.value = "";
    this.pending = [item, ...this.pending];
    this.renderPending();
    await this.sendPending(item);
  }

  private async sendPending(item: PendingMemo): Promise<void> {
    try {
      const result = await this.deps.api.createMemo(item.key, item.date, item.time, item.content);
      await this.deps.store.remove(item.key);
      this.pending = this.pending.filter((entry) => entry.key !== item.key);
      this.applyMemoUpsert(result.entry);
      this.renderPending();
      this.renderList();
      this.deps.vaultChanged();
    } catch (error) {
      const updated: PendingMemo = {
        ...item,
        status: "failed",
        error: formatMemoError(error),
      };
      this.pending = this.pending.map((entry) => (entry.key === item.key ? updated : entry));
      try {
        await this.deps.store.put(updated);
      } catch {
        // 保持記憶體內的失敗狀態供重試或捨棄
      }
      this.renderPending();
    }
  }

  private async retryPending(key: string): Promise<void> {
    const target = this.pending.find((entry) => entry.key === key);
    if (!target || target.status === "sending") return;
    const updated: PendingMemo = { ...target, status: "sending" };
    delete updated.error;
    this.pending = this.pending.map((entry) => (entry.key === key ? updated : entry));
    try {
      await this.deps.store.put(updated);
    } catch {
      // 繼續嘗試重送
    }
    this.renderPending();
    await this.sendPending(updated);
  }

  private async discardPending(key: string): Promise<void> {
    this.pending = this.pending.filter((entry) => entry.key !== key);
    try {
      await this.deps.store.remove(key);
    } catch {
      // 忽略本機刪除失敗
    }
    this.renderPending();
  }

  private applyMemoUpsert(saved: MemoItem): void {
    const id = `${saved.date}/${saved.time}`;
    const mergeInto = (list: MemoItem[], insertIfMissing: boolean): MemoItem[] => {
      let replaced = false;
      const updated = list.map((entry) => {
        const samePath = entry.path === saved.path ? { ...entry, hash: saved.hash } : entry;
        if (`${entry.date}/${entry.time}` === id) {
          replaced = true;
          return saved;
        }
        return samePath;
      });
      if (!replaced && insertIfMissing) {
        updated.push(saved);
        updated.sort(compareMemosDesc);
      }
      return updated;
    };
    this.items = mergeInto(this.items, true);
    if (this.dateFilter !== null) {
      this.filteredItems = mergeInto(this.filteredItems, saved.date === this.dateFilter);
    }
  }

  private async loadMore(): Promise<void> {
    if (this.loadingMore || !this.hasMore || !this.nextBefore) return;
    this.loadingMore = true;
    this.moreBtn.disabled = true;
    try {
      const page = await this.deps.api.memos(
        this.nextBefore,
        this.nextBeforeTime ?? undefined,
        PAGE_SIZE,
      );
      const seen = new Set(this.items.map((m) => `${m.date}/${m.time}`));
      for (const memo of page.entries) {
        if (!seen.has(`${memo.date}/${memo.time}`)) {
          this.items.push(memo);
        }
      }
      this.hasMore = page.has_more;
      this.nextBefore = page.next_before;
      this.nextBeforeTime = page.next_before_time;
      if (this.dateFilter === null) {
        this.renderList();
      }
    } catch (error) {
      this.deps.notify(formatMemoError(error), "error");
    } finally {
      this.loadingMore = false;
      this.moreBtn.disabled = false;
    }
  }

  private async saveEdit(memo: MemoItem): Promise<void> {
    if (this.savingEdit) return;
    const nextContent = this.editDraft;
    if (!nextContent.trim()) {
      this.deps.notify("短記錄內容不可為空白", "warn");
      return;
    }
    this.savingEdit = true;
    try {
      const result = await this.deps.api.updateMemo(memo.date, memo.time, nextContent, memo.hash);
      this.editingId = null;
      this.editDraft = "";
      this.applyMemoUpsert(result.entry);
      this.renderList();
      this.deps.vaultChanged();
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) {
        this.deps.notify("每日檔已被其他來源更新，已重新載入最新內容。", "warn");
        this.editingId = null;
        await this.reload();
      } else {
        this.deps.notify(formatMemoError(error), "error");
      }
    } finally {
      this.savingEdit = false;
    }
  }

  private async removeMemo(memo: MemoItem): Promise<void> {
    if (!(await this.deps.confirmDelete(memo))) return;
    try {
      const result = await this.deps.api.deleteMemo(memo.date, memo.time, memo.hash);
      const targetId = `${memo.date}/${memo.time}`;
      const strip = (list: MemoItem[]) =>
        list
          .filter((entry) => `${entry.date}/${entry.time}` !== targetId)
          .map((entry) => (entry.path === result.path ? { ...entry, hash: result.hash } : entry));
      this.items = strip(this.items);
      if (this.dateFilter !== null) {
        this.filteredItems = strip(this.filteredItems);
      }
      this.expandedIds.delete(targetId);
      if (this.editingId === targetId) {
        this.editingId = null;
        this.editDraft = "";
      }
      this.renderList();
      this.deps.vaultChanged();
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) {
        this.deps.notify("每日檔已被其他來源更新，已重新載入最新內容。", "warn");
        await this.reload();
      } else {
        this.deps.notify(formatMemoError(error), "error");
      }
    }
  }

  private renderPending(): void {
    this.syncStreamState();
    const visiblePending =
      this.dateFilter !== null
        ? this.pending.filter((item) => item.date === this.dateFilter)
        : this.pending;
    if (!visiblePending.length) {
      this.pendingEl.hidden = true;
      this.pendingEl.replaceChildren();
      return;
    }
    this.pendingEl.hidden = false;
    this.pendingEl.replaceChildren(
      ...visiblePending.map((item) =>
        h(
          "article",
          {
            className: `memo-card memo-pending ${item.status === "failed" ? "is-failed" : "is-sending"}`,
            testid: "memo-pending-item",
          },
          h(
            "header",
            { className: "memo-card-head" },
            h("span", { className: "memo-stamp", textContent: `${item.date} ${item.time}` }),
            h("span", {
              className: `memo-status ${item.status === "failed" ? "is-failed" : "is-sending"}`,
              textContent: item.status === "failed" ? "無法同步" : "已存在本機・傳送中…",
            }),
            item.status === "failed"
              ? h(
                  "div",
                  { className: "memo-card-actions" },
                  button("重送", () => void this.retryPending(item.key), {
                    variant: "ghost",
                    testid: "memo-retry",
                  }),
                  button("捨棄", () => void this.discardPending(item.key), {
                    variant: "danger",
                    testid: "memo-discard",
                  }),
                )
              : null,
          ),
          h("div", { className: "memo-pending-text", textContent: item.content }),
          item.error
            ? h("p", {
                className: "memo-error",
                testid: "memo-pending-error",
                textContent: item.error,
              })
            : null,
        ),
      ),
    );
  }

  private renderList(): void {
    this.syncStreamState();
    const activeItems = this.dateFilter !== null ? this.filteredItems : this.items;
    this.moreWrapEl.hidden = this.dateFilter !== null || !this.hasMore;
    if (this.loading && !activeItems.length) {
      this.listEl.replaceChildren(h("p", { className: "memo-empty", textContent: "載入短記錄中…" }));
      return;
    }
    if (this.loadError && !activeItems.length) {
      this.listEl.replaceChildren(
        h(
          "div",
          { className: "memo-load-error" },
          h("p", { className: "memo-error", textContent: this.loadError }),
          button("重試", () => void this.reload(), { variant: "ghost" }),
        ),
      );
      return;
    }
    if (!activeItems.length) {
      this.listEl.replaceChildren(
        h("p", {
          className: "memo-empty",
          textContent:
            this.dateFilter !== null
              ? "這一天沒有短記錄。"
              : "還沒有短記錄，在上方輸入第一則吧。",
        }),
      );
      return;
    }

    const overflowChecks: {
      body: HTMLElement;
      toggleBtn: HTMLButtonElement;
      longHint: boolean;
      expanded: boolean;
    }[] = [];

    this.listEl.replaceChildren(
      ...activeItems.map((memo) => {
        const id = `${memo.date}/${memo.time}`;
        const editing = this.editingId === id;

        if (editing) {
          let editComposing = false;
          const editBox = h("textarea", {
            className: "memo-edit-input",
            testid: "memo-edit-input",
            rows: 3,
            value: this.editDraft,
            attrs: { "aria-label": "編輯短記錄內容" },
          });
          editBox.addEventListener("input", () => {
            this.editDraft = editBox.value;
          });
          editBox.addEventListener("compositionstart", () => {
            editComposing = true;
          });
          editBox.addEventListener("compositionend", () => {
            editComposing = false;
          });
          editBox.addEventListener("keydown", (event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              this.editingId = null;
              this.editDraft = "";
              this.renderList();
            } else if (
              event.key === "Enter" &&
              (event.ctrlKey || event.metaKey) &&
              !editComposing &&
              !event.isComposing &&
              event.keyCode !== 229
            ) {
              event.preventDefault();
              void this.saveEdit(memo);
            }
          });
          window.setTimeout(() => editBox.focus(), 0);

          return h(
            "article",
            { className: "memo-card is-editing", testid: "memo-card" },
            h(
              "header",
              { className: "memo-card-head" },
              h("span", { className: "memo-stamp", textContent: `${memo.date} ${memo.time}` }),
              h(
                "div",
                { className: "memo-card-actions" },
                button("取消", () => {
                  this.editingId = null;
                  this.editDraft = "";
                  this.renderList();
                }, { variant: "ghost", testid: "memo-edit-cancel" }),
                button("儲存", () => void this.saveEdit(memo), {
                  variant: "primary",
                  testid: "memo-edit-save",
                }),
              ),
            ),
            editBox,
          );
        }

        const longHint = isLongMemoContent(memo.content);
        const expanded = this.expandedIds.has(id);
        const body = h("div", {
          className: `memo-body${longHint && !expanded ? " is-collapsed" : ""}`,
          testid: "memo-body",
        });
        // 由服務端以既有的 pulldown-cmark + ammonia 過濾後產生的安全 HTML
        body.innerHTML = memo.html;
        body.addEventListener("click", (event) => {
          const anchor = (event.target as Element | null)?.closest("a, area");
          const href = anchor?.getAttribute("href");
          if (!href) return;
          event.preventDefault();
          if (href.startsWith("#note=")) {
            this.deps.openNote(decodeURIComponent(href.slice(6)));
          } else if (/^(https?:|mailto:|\/api\/v1\/files\/)/i.test(href)) {
            window.open(href, "_blank", "noopener,noreferrer");
          }
        });

        const toggleBtn = h("button", {
          type: "button",
          className: "memo-expand-btn",
          testid: "memo-toggle-expand",
          hidden: !longHint && !expanded,
          textContent: expanded ? "收合" : "顯示更多",
          attrs: { "aria-expanded": String(expanded) },
          onclick: () => {
            if (this.expandedIds.has(id)) this.expandedIds.delete(id);
            else this.expandedIds.add(id);
            this.renderList();
          },
        });
        overflowChecks.push({ body, toggleBtn, longHint, expanded });

        return h(
          "article",
          {
            className: "memo-card",
            testid: "memo-card",
            attrs: { "data-memo-id": id },
          },
          h(
            "header",
            { className: "memo-card-head" },
            h(
              "button",
              {
                type: "button",
                className: "memo-stamp memo-stamp-link",
                title: memo.path,
                textContent: `${memo.date} ${memo.time}`,
                onclick: () => this.deps.openNote(memo.path),
              },
            ),
            h(
              "div",
              { className: "memo-card-actions" },
              button("編輯", () => {
                this.editingId = id;
                this.editDraft = memo.content;
                this.renderList();
              }, { variant: "ghost", testid: "memo-edit" }),
              button("刪除", () => void this.removeMemo(memo), {
                variant: "ghost",
                testid: "memo-delete",
              }),
            ),
          ),
          body,
          toggleBtn,
        );
      }),
    );

    if (overflowChecks.length > 0 && typeof window.requestAnimationFrame === "function") {
      window.requestAnimationFrame(() => {
        for (const item of overflowChecks) {
          if (!item.body.isConnected || item.body.scrollHeight === 0) continue;
          const overflows = item.body.scrollHeight > COLLAPSE_MAX_HEIGHT;
          if (item.expanded) {
            item.body.classList.remove("is-collapsed");
            item.toggleBtn.hidden = !overflows && !item.longHint;
          } else if (overflows) {
            item.body.classList.add("is-collapsed");
            item.toggleBtn.hidden = false;
          } else {
            item.body.classList.remove("is-collapsed");
            item.toggleBtn.hidden = true;
          }
        }
      });
    }
  }
}
