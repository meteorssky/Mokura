// W20、DL-100：側欄月曆純函式單元測試（日期歸屬、跨月、跨年、時區邊界、月曆格子與鍵盤移動）。

import { describe, expect, it } from "vitest";
import {
  buildMonthGrid,
  countNotesByDate,
  filterModifiedNotesByDate,
  filterNotesByDate,
  formatDateWithWeekday,
  formatDayAriaLabel,
  memoFileDateKey,
  moveCalendarFocus,
  noteDateKey,
  parseDateKey,
  shiftMonth,
  toLocalDateKey,
} from "./calendar";

const sec = (iso: string) => Math.floor(Date.parse(iso) / 1000);

describe("日期歸屬（memoFileDateKey / toLocalDateKey / noteDateKey）", () => {
  it("journal/YYYY/YYYY-MM-DD.md 優先採用檔名日期，忽略 modified", () => {
    expect(memoFileDateKey("journal/2026/2026-12-16.md")).toBe("2026-12-16");
    expect(memoFileDateKey("journal/2024/2024-02-29.md")).toBe("2024-02-29");
    expect(
      noteDateKey(
        { path: "journal/2026/2026-12-10.md", modified: sec("2027-01-05T12:00:00Z") },
        480,
      ),
    ).toBe("2026-12-10");
  });

  it("非合法每日短記錄路徑改用 modified 日期", () => {
    const modified = sec("2026-11-05T08:30:00Z");
    expect(memoFileDateKey("journal/2025/2025-02-29.md")).toBeNull();
    expect(memoFileDateKey("journal/2025/2026-01-01.md")).toBeNull();
    expect(memoFileDateKey("journal/2026/2026-13-01.md")).toBeNull();
    expect(memoFileDateKey("journal/notes.md")).toBeNull();
    expect(memoFileDateKey("work/2026-12-16.md")).toBeNull();

    expect(noteDateKey({ path: "journal/2025/2025-02-29.md", modified }, 0)).toBe("2026-11-05");
    expect(noteDateKey({ path: "journal/2025/2026-01-01.md", modified }, 0)).toBe("2026-11-05");
    expect(noteDateKey({ path: "work/2026-12-16.md", modified }, 0)).toBe("2026-11-05");
    expect(noteDateKey({ path: "empty.md", modified: 0 }, 0)).toBeNull();
    expect(noteDateKey({ path: "nan.md", modified: Number.NaN }, 0)).toBeNull();
  });

  it("依瀏覽器本地時區與跨時區邊界正確歸屬跨日、跨月、跨年", () => {
    // 預設使用瀏覽器本地時區（不傳 offsetMinutes）
    const localEnd = Math.floor(new Date(2026, 11, 31, 23, 59, 59).getTime() / 1000);
    const localStart = Math.floor(new Date(2027, 0, 1, 0, 0, 0).getTime() / 1000);
    expect(toLocalDateKey(localEnd)).toBe("2026-12-31");
    expect(toLocalDateKey(localStart)).toBe("2027-01-01");

    // UTC+8 跨年邊界：2026-12-31T15:59:59Z 仍屬 2026-12-31，16:00:00Z 已是 2027-01-01
    expect(toLocalDateKey(sec("2026-12-31T15:59:59Z"), 480)).toBe("2026-12-31");
    expect(toLocalDateKey(sec("2026-12-31T16:00:00Z"), 480)).toBe("2027-01-01");
    expect(toLocalDateKey(sec("2026-12-31T16:00:00Z"), 0)).toBe("2026-12-31");

    // UTC-5 跨年與跨月倒退邊界
    expect(toLocalDateKey(sec("2026-01-01T04:59:59Z"), -300)).toBe("2025-12-31");
    expect(toLocalDateKey(sec("2026-01-01T05:00:00Z"), -300)).toBe("2026-01-01");
    expect(toLocalDateKey(sec("2026-03-01T02:00:00Z"), -300)).toBe("2026-02-28");

    // 閏年 2/29 跨日
    expect(toLocalDateKey(sec("2024-02-29T15:59:59Z"), 480)).toBe("2024-02-29");
    expect(toLocalDateKey(sec("2024-02-29T16:00:00Z"), 480)).toBe("2024-03-01");
  });

  it("統計與篩選同一日筆記（含短記錄與一般筆記）", () => {
    const sample = [
      { path: "journal/2026/2026-12-16.md", modified: sec("2026-12-20T01:00:00Z") },
      { path: "工作/週報.md", modified: sec("2026-12-16T15:30:00Z") }, // UTC+8 -> 2026-12-16 23:30
      { path: "工作/跨日.md", modified: sec("2026-12-16T16:30:00Z") }, // UTC+8 -> 2026-12-17 00:30
    ];
    const counts = countNotesByDate(sample, 480);
    expect(counts.get("2026-12-16")).toBe(2);
    expect(counts.get("2026-12-17")).toBe(1);
    expect(counts.get("2026-12-20")).toBeUndefined();

    expect(filterNotesByDate(sample, "2026-12-16", 480).map((n) => n.path)).toEqual([
      "journal/2026/2026-12-16.md",
      "工作/週報.md",
    ]);
    expect(filterNotesByDate(sample, "2026-12-17", 480).map((n) => n.path)).toEqual(["工作/跨日.md"]);
  });
});

describe("月曆格子與導覽（buildMonthGrid / shiftMonth / moveCalendarFocus）", () => {
  it("2026 年 12 月格子包含跨月上月底與跨年下月初，並標出今天與筆記數", () => {
    const counts = new Map([
      ["2026-11-30", 1],
      ["2026-12-16", 3],
      ["2027-01-01", 2],
    ]);
    const weeks = buildMonthGrid(2026, 12, "2026-12-16", counts);
    expect(weeks).toHaveLength(5);
    const flat = weeks.flat();
    expect(flat).toHaveLength(35);

    expect(flat[0]).toMatchObject({ dateKey: "2026-11-29", inMonth: false, noteCount: 0 });
    expect(flat[1]).toMatchObject({ dateKey: "2026-11-30", inMonth: false, noteCount: 1 });
    expect(flat[2]).toMatchObject({ dateKey: "2026-12-01", inMonth: true, noteCount: 0 });
    expect(flat[flat.length - 1]).toMatchObject({ dateKey: "2027-01-02", inMonth: false, noteCount: 0 });

    const today = flat.find((c) => c.dateKey === "2026-12-16")!;
    expect(today).toMatchObject({ inMonth: true, isToday: true, noteCount: 3 });
    expect(formatDayAriaLabel(today)).toBe("2026年12月16日（今天），3 則筆記");

    const jan1 = flat.find((c) => c.dateKey === "2027-01-01")!;
    expect(jan1).toMatchObject({ inMonth: false, isToday: false, noteCount: 2 });
    expect(formatDayAriaLabel(jan1)).toBe("2027年1月1日，2 則筆記");
  });

  it("跨年一月、精準四週二月、閏年二月與六週八月皆正確產生", () => {
    const jan2026 = buildMonthGrid(2026, 1, "2026-01-01").flat();
    expect(jan2026[0]?.dateKey).toBe("2025-12-28");
    expect(jan2026[0]?.inMonth).toBe(false);
    expect(jan2026[jan2026.length - 1]?.dateKey).toBe("2026-01-31");

    const feb2026 = buildMonthGrid(2026, 2, "2026-02-01");
    expect(feb2026).toHaveLength(4);
    expect(feb2026[0]?.[0]?.dateKey).toBe("2026-02-01");
    expect(feb2026[3]?.[6]?.dateKey).toBe("2026-02-28");

    const feb2024 = buildMonthGrid(2024, 2, "2024-02-29").flat();
    expect(feb2024.some((c) => c.dateKey === "2024-02-29" && c.inMonth && c.isToday)).toBe(true);

    const aug2026 = buildMonthGrid(2026, 8, "2026-08-01");
    expect(aug2026).toHaveLength(6);
  });

  it("月份切換支援跨年上下月", () => {
    expect(shiftMonth({ year: 2026, month: 1 }, -1)).toEqual({ year: 2025, month: 12 });
    expect(shiftMonth({ year: 2026, month: 12 }, 1)).toEqual({ year: 2027, month: 1 });
    expect(shiftMonth({ year: 2026, month: 6 }, -6)).toEqual({ year: 2025, month: 12 });
  });

  it("鍵盤導覽支援跨月、跨年、Home/End 與 PageUp/PageDown 月底夾緊", () => {
    expect(moveCalendarFocus("2026-01-01", "ArrowLeft")).toBe("2025-12-31");
    expect(moveCalendarFocus("2026-12-31", "ArrowRight")).toBe("2027-01-01");
    expect(moveCalendarFocus("2026-03-02", "ArrowUp")).toBe("2026-02-23");
    expect(moveCalendarFocus("2024-02-25", "ArrowDown")).toBe("2024-03-03");
    expect(moveCalendarFocus("2026-01-01", "Home")).toBe("2025-12-28");
    expect(moveCalendarFocus("2026-12-30", "End")).toBe("2027-01-02");
    expect(moveCalendarFocus("2024-01-31", "PageDown")).toBe("2024-02-29");
    expect(moveCalendarFocus("2025-01-31", "PageDown")).toBe("2025-02-28");
    expect(moveCalendarFocus("2026-01-15", "PageUp")).toBe("2025-12-15");
    expect(moveCalendarFocus("2026-12-16", "Enter")).toBeNull();
  });

  it("parseDateKey 拒絕不存在的日期", () => {
    expect(parseDateKey("2024-02-29")).toEqual({ year: 2024, month: 2, day: 29 });
    expect(parseDateKey("2025-02-29")).toBeNull();
    expect(parseDateKey("2026-04-31")).toBeNull();
    expect(parseDateKey("not-a-date")).toBeNull();
  });
});

describe("日期畫面（formatDateWithWeekday / filterModifiedNotesByDate，DL-108）", () => {
  it("標題格式為日期加星期，例如 2026-12-15（二）", () => {
    expect(formatDateWithWeekday("2026-12-15")).toBe("2026-12-15（二）");
    expect(formatDateWithWeekday("2025-05-15")).toBe("2025-05-15（四）");
    expect(formatDateWithWeekday("不是日期")).toBe("不是日期");
  });

  it("只列出當天修改的筆記，排除短記錄每日檔，並依修改時間倒序", () => {
    const at = (iso: string) => Math.floor(new Date(iso).getTime() / 1000);
    // offsetMinutes 0 固定以 UTC 判斷日期，避免測試依賴執行機器的時區
    const notes = [
      { path: "a.md", modified: at("2026-12-15T12:00:00Z") },
      { path: "b.md", modified: at("2026-12-15T08:00:00Z") },
      { path: "c.md", modified: at("2026-12-14T23:00:00Z") },
      { path: "journal/2026/2026-12-15.md", modified: at("2026-12-15T10:00:00Z") },
    ];
    expect(filterModifiedNotesByDate(notes, "2026-12-15", 0).map((n) => n.path)).toEqual([
      "a.md",
      "b.md",
    ]);
  });
});
