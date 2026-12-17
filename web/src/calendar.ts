// 側欄月曆（W20、DL-100、DL-108）：顯示當月、切換月份、標示有筆記的日期，點選後在主畫面呈現當天內容。

import type { Summary } from "./api";
import { icon } from "./icons";
import { h } from "./ui";

export interface CalendarMonth {
  year: number;
  month: number; // 1..12
}

export interface CalendarCell {
  dateKey: string;
  year: number;
  month: number; // 1..12
  day: number;
  inMonth: boolean;
  isToday: boolean;
  noteCount: number;
}

const WEEKDAYS: readonly [string, string][] = [
  ["日", "星期日"],
  ["一", "星期一"],
  ["二", "星期二"],
  ["三", "星期三"],
  ["四", "星期四"],
  ["五", "星期五"],
  ["六", "星期六"],
];

const MEMO_PATH_RE = /^journal\/(\d{4})\/(\d{4}-\d{2}-\d{2})\.md$/;
const DATE_KEY_RE = /^(\d{4})-(\d{2})-(\d{2})$/;

export function formatDateKey(year: number, month: number, day: number): string {
  return `${String(year).padStart(4, "0")}-${String(month).padStart(2, "0")}-${String(day).padStart(2, "0")}`;
}

export function parseDateKey(dateKey: string): { year: number; month: number; day: number } | null {
  const match = DATE_KEY_RE.exec(dateKey);
  if (!match) return null;
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  if (month < 1 || month > 12 || day < 1 || day > 31) return null;
  const probe = new Date(Date.UTC(year, month - 1, day));
  if (
    probe.getUTCFullYear() !== year ||
    probe.getUTCMonth() !== month - 1 ||
    probe.getUTCDate() !== day
  ) {
    return null;
  }
  return { year, month, day };
}

/** 將 Unix 秒數轉為瀏覽器本地時區（或指定 UTC 偏移分鐘）的 YYYY-MM-DD */
export function toLocalDateKey(timestampSeconds: number, offsetMinutes?: number): string | null {
  if (!Number.isFinite(timestampSeconds) || timestampSeconds <= 0) return null;
  if (offsetMinutes !== undefined) {
    const shifted = new Date(timestampSeconds * 1000 + offsetMinutes * 60_000);
    return formatDateKey(
      shifted.getUTCFullYear(),
      shifted.getUTCMonth() + 1,
      shifted.getUTCDate(),
    );
  }
  const date = new Date(timestampSeconds * 1000);
  return formatDateKey(date.getFullYear(), date.getMonth() + 1, date.getDate());
}

/** 若路徑符合 journal/YYYY/YYYY-MM-DD.md 且日期合法，回傳該檔名日期 */
export function memoFileDateKey(path: string): string | null {
  const match = MEMO_PATH_RE.exec(path);
  if (!match) return null;
  const folderYear = match[1];
  const dateKey = match[2];
  if (!folderYear || !dateKey || !dateKey.startsWith(`${folderYear}-`)) return null;
  return parseDateKey(dateKey) ? dateKey : null;
}

/** 計算筆記在側欄月曆的歸屬日期：每日短記錄檔取檔名日期，其餘取 modified 本地日期 */
export function noteDateKey(
  note: Pick<Summary, "path" | "modified">,
  offsetMinutes?: number,
): string | null {
  return memoFileDateKey(note.path) ?? toLocalDateKey(note.modified, offsetMinutes);
}

export function countNotesByDate(
  notes: readonly Pick<Summary, "path" | "modified">[],
  offsetMinutes?: number,
): Map<string, number> {
  const counts = new Map<string, number>();
  for (const note of notes) {
    const key = noteDateKey(note, offsetMinutes);
    if (!key) continue;
    counts.set(key, (counts.get(key) ?? 0) + 1);
  }
  return counts;
}

export function filterNotesByDate<T extends Pick<Summary, "path" | "modified">>(
  notes: readonly T[],
  dateKey: string,
  offsetMinutes?: number,
): T[] {
  return notes.filter((note) => noteDateKey(note, offsetMinutes) === dateKey);
}

/** 篩選指定本地日期修改的筆記，排除短記錄每日檔（journal/YYYY/YYYY-MM-DD.md），依修改時間倒序 */
export function filterModifiedNotesByDate<T extends Pick<Summary, "path" | "modified">>(
  notes: readonly T[],
  dateKey: string,
  offsetMinutes?: number,
): T[] {
  return notes
    .filter(
      (note) =>
        memoFileDateKey(note.path) === null && toLocalDateKey(note.modified, offsetMinutes) === dateKey,
    )
    .sort((a, b) => b.modified - a.modified);
}

/** 格式化日期與星期（例如 2026-12-15（二）） */
export function formatDateWithWeekday(dateKey: string): string {
  const parsed = parseDateKey(dateKey);
  if (!parsed) return dateKey;
  const weekday = new Date(Date.UTC(parsed.year, parsed.month - 1, parsed.day)).getUTCDay();
  const short = WEEKDAYS[weekday]?.[0];
  return short ? `${dateKey}（${short}）` : dateKey;
}

export function shiftMonth(current: CalendarMonth, delta: number): CalendarMonth {
  const d = new Date(Date.UTC(current.year, current.month - 1 + delta, 1));
  return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1 };
}

export function shiftDateKey(dateKey: string, deltaDays: number): string | null {
  const parsed = parseDateKey(dateKey);
  if (!parsed) return null;
  const d = new Date(Date.UTC(parsed.year, parsed.month - 1, parsed.day + deltaDays));
  return formatDateKey(d.getUTCFullYear(), d.getUTCMonth() + 1, d.getUTCDate());
}

function shiftDateByMonths(dateKey: string, deltaMonths: number): string | null {
  const parsed = parseDateKey(dateKey);
  if (!parsed) return null;
  const target = shiftMonth({ year: parsed.year, month: parsed.month }, deltaMonths);
  const lastDay = new Date(Date.UTC(target.year, target.month, 0)).getUTCDate();
  return formatDateKey(target.year, target.month, Math.min(parsed.day, lastDay));
}

/** 計算月曆鍵盤導覽的下一個日期；非導覽鍵回傳 null */
export function moveCalendarFocus(dateKey: string, key: string): string | null {
  const parsed = parseDateKey(dateKey);
  if (!parsed) return null;
  const weekday = new Date(Date.UTC(parsed.year, parsed.month - 1, parsed.day)).getUTCDay();
  switch (key) {
    case "ArrowLeft":
      return shiftDateKey(dateKey, -1);
    case "ArrowRight":
      return shiftDateKey(dateKey, 1);
    case "ArrowUp":
      return shiftDateKey(dateKey, -7);
    case "ArrowDown":
      return shiftDateKey(dateKey, 7);
    case "Home":
      return shiftDateKey(dateKey, -weekday);
    case "End":
      return shiftDateKey(dateKey, 6 - weekday);
    case "PageUp":
      return shiftDateByMonths(dateKey, -1);
    case "PageDown":
      return shiftDateByMonths(dateKey, 1);
    default:
      return null;
  }
}

/** 建立週日開頭的月曆格子（每列 7 天，只包含涵蓋當月日期的週數） */
export function buildMonthGrid(
  year: number,
  month: number,
  todayKey: string,
  counts: ReadonlyMap<string, number> = new Map(),
): CalendarCell[][] {
  const firstWeekday = new Date(Date.UTC(year, month - 1, 1)).getUTCDay();
  const daysInMonth = new Date(Date.UTC(year, month, 0)).getUTCDate();
  const lastWeekday = new Date(Date.UTC(year, month - 1, daysInMonth)).getUTCDay();
  const startOffset = -firstWeekday;
  const endOffset = daysInMonth + (6 - lastWeekday) - 1;

  const weeks: CalendarCell[][] = [];
  let row: CalendarCell[] = [];
  for (let offset = startOffset; offset <= endOffset; offset++) {
    const d = new Date(Date.UTC(year, month - 1, 1 + offset));
    const cellYear = d.getUTCFullYear();
    const cellMonth = d.getUTCMonth() + 1;
    const cellDay = d.getUTCDate();
    const dateKey = formatDateKey(cellYear, cellMonth, cellDay);
    row.push({
      dateKey,
      year: cellYear,
      month: cellMonth,
      day: cellDay,
      inMonth: cellYear === year && cellMonth === month,
      isToday: dateKey === todayKey,
      noteCount: counts.get(dateKey) ?? 0,
    });
    if (row.length === 7) {
      weeks.push(row);
      row = [];
    }
  }
  return weeks;
}

export function formatDayAriaLabel(cell: CalendarCell): string {
  const todayPart = cell.isToday ? "（今天）" : "";
  return `${cell.year}年${cell.month}月${cell.day}日${todayPart}，${cell.noteCount} 則筆記`;
}

export class SidebarCalendar {
  readonly element: HTMLElement;
  private readonly titleEl: HTMLElement;
  private readonly gridEl: HTMLElement;

  private viewMonth: CalendarMonth;
  private selectedDate: string | null = null;
  private focusedDate: string | null = null;
  private counts = new Map<string, number>();

  constructor(
    private readonly onChange: () => void,
    private readonly now: () => Date = () => new Date(),
  ) {
    const initial = this.now();
    this.viewMonth = { year: initial.getFullYear(), month: initial.getMonth() + 1 };

    this.titleEl = h("span", {
      className: "cal-title",
      testid: "cal-title",
      attrs: { "aria-live": "polite" },
    });

    const prevBtn = h(
      "button",
      {
        type: "button",
        className: "cal-nav-btn",
        testid: "cal-prev",
        title: "上一個月",
        onclick: () => this.shiftViewMonth(-1),
        attrs: { "aria-label": "上一個月" },
      },
      icon("chevron", "cal-nav-icon cal-nav-prev"),
    );

    const todayBtn = h("button", {
      type: "button",
      className: "cal-today-btn",
      testid: "cal-today",
      textContent: "今天",
      title: "回到今天",
      onclick: () => this.goToday(),
      attrs: { "aria-label": "回到今天" },
    });

    const nextBtn = h(
      "button",
      {
        type: "button",
        className: "cal-nav-btn",
        testid: "cal-next",
        title: "下一個月",
        onclick: () => this.shiftViewMonth(1),
        attrs: { "aria-label": "下一個月" },
      },
      icon("chevron", "cal-nav-icon"),
    );

    const header = h(
      "div",
      { className: "cal-header" },
      this.titleEl,
      h("div", { className: "cal-nav" }, prevBtn, todayBtn, nextBtn),
    );

    this.gridEl = h("div", {
      className: "cal-grid",
      testid: "cal-grid",
      attrs: { role: "grid" },
      onkeydown: (event) => this.handleGridKeydown(event),
    });

    this.element = h(
      "section",
      {
        className: "cal",
        testid: "calendar",
        attrs: { "aria-label": "筆記月曆" },
      },
      header,
      this.gridEl,
    );

    this.render();
  }

  get selected(): string | null {
    return this.selectedDate;
  }

  update(notes: readonly Pick<Summary, "path" | "modified">[]): void {
    this.counts = countNotesByDate(notes);
    this.render();
  }

  clear(moveFocusToGrid = false, notify = true): void {
    if (!this.selectedDate) return;
    const prev = this.selectedDate;
    this.selectedDate = null;
    this.focusedDate = prev;
    this.render(moveFocusToGrid);
    if (notify) this.onChange();
  }

  private todayKey(): string {
    const d = this.now();
    return formatDateKey(d.getFullYear(), d.getMonth() + 1, d.getDate());
  }

  private shiftViewMonth(delta: number): void {
    this.viewMonth = shiftMonth(this.viewMonth, delta);
    this.focusedDate = null;
    this.render();
  }

  private goToday(): void {
    const d = this.now();
    const today = formatDateKey(d.getFullYear(), d.getMonth() + 1, d.getDate());
    this.viewMonth = { year: d.getFullYear(), month: d.getMonth() + 1 };
    this.focusedDate = today;
    this.render();
  }

  private toggleDate(cell: CalendarCell): void {
    if (cell.noteCount === 0 && this.selectedDate !== cell.dateKey) return;
    this.focusedDate = cell.dateKey;
    if (this.selectedDate === cell.dateKey) {
      this.selectedDate = null;
    } else {
      this.selectedDate = cell.dateKey;
      if (!cell.inMonth) {
        this.viewMonth = { year: cell.year, month: cell.month };
      }
    }
    this.render();
    this.onChange();
  }

  private handleGridKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape" && this.selectedDate !== null) {
      event.preventDefault();
      this.clear(true);
      return;
    }
    const target = event.target instanceof HTMLElement ? event.target.closest<HTMLElement>("[data-date]") : null;
    const current = target?.dataset["date"];
    if (!current) return;

    const next = moveCalendarFocus(current, event.key);
    if (!next) return;

    event.preventDefault();
    const parsed = parseDateKey(next);
    if (parsed && (parsed.year !== this.viewMonth.year || parsed.month !== this.viewMonth.month)) {
      this.viewMonth = { year: parsed.year, month: parsed.month };
    }
    this.focusedDate = next;
    this.render(true);
  }

  private render(focusGrid = false): void {
    const gridHadFocus = focusGrid || this.gridEl.contains(document.activeElement);
    const todayKey = this.todayKey();
    const monthLabel = `${this.viewMonth.year}年${this.viewMonth.month}月`;
    this.titleEl.textContent = monthLabel;
    this.gridEl.setAttribute("aria-label", monthLabel);

    const weeks = buildMonthGrid(this.viewMonth.year, this.viewMonth.month, todayKey, this.counts);
    const allCells = weeks.flat();
    const firstInMonth = formatDateKey(this.viewMonth.year, this.viewMonth.month, 1);
    const hasKey = (key: string | null): key is string =>
      key !== null && allCells.some((cell) => cell.dateKey === key);

    const activeDate = hasKey(this.focusedDate)
      ? this.focusedDate
      : hasKey(this.selectedDate)
        ? this.selectedDate
        : hasKey(todayKey)
          ? todayKey
          : firstInMonth;

    const weekdayRow = h(
      "div",
      { className: "cal-row cal-weekdays", attrs: { role: "row" } },
      ...WEEKDAYS.map(([short, full]) =>
        h("div", {
          className: "cal-weekday",
          textContent: short,
          attrs: { role: "columnheader", "aria-label": full },
        }),
      ),
    );

    const weekRows = weeks.map((week) =>
      h(
        "div",
        { className: "cal-row", attrs: { role: "row" } },
        ...week.map((cell) => {
          const isSelected = this.selectedDate === cell.dateKey;
          const isSelectable = cell.noteCount > 0 || isSelected;
          const classes = ["cal-day"];
          if (!cell.inMonth) classes.push("is-outside");
          if (cell.isToday) classes.push("is-today");
          if (cell.noteCount > 0) classes.push("has-notes");
          if (isSelected) classes.push("is-selected");

          const label = formatDayAriaLabel(cell);
          const btn = h(
            "button",
            {
              type: "button",
              className: classes.join(" "),
              tabIndex: cell.dateKey === activeDate ? 0 : -1,
              title: label,
              testid: `cal-day-${cell.dateKey}`,
              onclick: () => this.toggleDate(cell),
              attrs: {
                "data-date": cell.dateKey,
                "data-count": String(cell.noteCount),
                "aria-label": label,
                ...(cell.isToday ? { "aria-current": "date" } : {}),
                ...(isSelectable ? { "aria-pressed": String(isSelected) } : { "aria-disabled": "true" }),
              },
            },
            h("span", { className: "cal-day-num", textContent: String(cell.day) }),
            cell.noteCount > 0 ? h("span", { className: "cal-dot", attrs: { "aria-hidden": "true" } }) : null,
          );

          return h("div", { className: "cal-cell", attrs: { role: "gridcell" } }, btn);
        }),
      ),
    );

    this.gridEl.replaceChildren(weekdayRow, ...weekRows);

    if (gridHadFocus) {
      this.gridEl.querySelector<HTMLButtonElement>(`button[data-date="${activeDate}"]`)?.focus();
    }
  }
}
