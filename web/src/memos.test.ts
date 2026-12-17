// W19、F34：短記錄本機 IndexedDB 佇列、輸入法與按鍵判斷、排序與錯誤格式化。

import "fake-indexeddb/auto";
import { IDBFactory } from "fake-indexeddb";
import { describe, expect, it } from "vitest";
import { ApiError, Offline } from "./api";
import {
  compareMemosDesc,
  fetchMemosForDate,
  formatMemoError,
  isLongMemoContent,
  localDateAndTime,
  newIdempotencyKey,
  PendingMemoStore,
  shouldSubmitOnKeydown,
} from "./memos";

describe("PendingMemoStore", () => {
  it("送出前先寫入本機 IndexedDB，重開後仍在且依時間倒序", async () => {
    const factory = new IDBFactory();
    const store = new PendingMemoStore(factory);
    await store.put({
      key: "k1",
      date: "2026-12-16",
      time: "09:00:00",
      content: "第一則",
      createdAt: 1000,
      status: "sending",
    });
    await store.put({
      key: "k2",
      date: "2026-12-16",
      time: "09:01:00",
      content: "第二則",
      createdAt: 2000,
      status: "failed",
      error: "目前連不到伺服器",
    });

    // 模擬重新整理後用同一個 IndexedDB 實例重新讀取
    const reopened = new PendingMemoStore(factory);
    const items = await reopened.all();
    expect(items.map((x) => x.key)).toEqual(["k2", "k1"]);
    expect(items[0]?.error).toBe("目前連不到伺服器");

    await reopened.remove("k2");
    expect((await reopened.all()).map((x) => x.key)).toEqual(["k1"]);
    await reopened.clear();
    expect(await reopened.all()).toEqual([]);
  });
});

describe("shouldSubmitOnKeydown", () => {
  const base = {
    key: "Enter",
    shiftKey: false,
    ctrlKey: false,
    altKey: false,
    metaKey: false,
    isComposing: false,
    keyCode: 13,
  };

  it("Enter 送出、Shift+Enter 換行，中文輸入法組字中不可送出", () => {
    expect(shouldSubmitOnKeydown(base, false)).toBe(true);
    expect(shouldSubmitOnKeydown({ ...base, shiftKey: true }, false)).toBe(false);
    expect(shouldSubmitOnKeydown({ ...base, ctrlKey: true }, false)).toBe(false);
    expect(shouldSubmitOnKeydown(base, true)).toBe(false);
    expect(shouldSubmitOnKeydown({ ...base, isComposing: true }, false)).toBe(false);
    expect(shouldSubmitOnKeydown({ ...base, keyCode: 229 }, false)).toBe(false);
    expect(shouldSubmitOnKeydown({ ...base, key: "a" }, false)).toBe(false);
  });
});

describe("日期時間、排序與冪等鍵", () => {
  it("localDateAndTime 依本地時間補零輸出", () => {
    const sample = new Date(2026, 0, 5, 8, 4, 9);
    expect(localDateAndTime(sample)).toEqual({ date: "2026-01-05", time: "08:04:09" });
  });

  it("compareMemosDesc 依日期與時間倒序（含無秒與有秒）", () => {
    const list = [
      { date: "2026-12-15", time: "23:59" },
      { date: "2026-12-16", time: "09:15" },
      { date: "2026-12-16", time: "09:15:01" },
      { date: "2026-12-16", time: "09:15:00" },
    ];
    list.sort(compareMemosDesc);
    expect(list).toEqual([
      { date: "2026-12-16", time: "09:15:01" },
      { date: "2026-12-16", time: "09:15:00" },
      { date: "2026-12-16", time: "09:15" },
      { date: "2026-12-15", time: "23:59" },
    ]);
  });

  it("newIdempotencyKey 與 formatMemoError", () => {
    const a = newIdempotencyKey();
    const b = newIdempotencyKey();
    expect(a).toMatch(/^[0-9a-f]{32}$/);
    expect(a).not.toBe(b);
    expect(formatMemoError(new Offline())).toContain("本機");
    expect(
      formatMemoError(new ApiError(422, { code: "unprocessable", message: "格式不對", hint: "補齊圍欄" })),
    ).toBe("格式不對（補齊圍欄）");
  });

  it("fetchMemosForDate 在已過期（shouldStop）時停止分頁並回傳空結果（快速切換日期不顯示舊結果）", async () => {
    let calls = 0;
    const fakeApi = {
      memos: async () => {
        calls += 1;
        return {
          entries: [],
          has_more: true,
          next_before: "2026-05-01",
          next_before_time: null,
        };
      },
    };
    const items = await fetchMemosForDate(fakeApi, "2026-05-15", () => true);
    expect(items).toEqual([]);
    expect(calls).toBe(0);

    // 第一頁抓完後才過期：不再抓下一頁，也不回傳任何結果
    let stale = false;
    calls = 0;
    const pagedApi = {
      memos: async () => {
        calls += 1;
        stale = true;
        return {
          entries: [
            {
              date: "2026-05-15",
              time: "09:00",
              path: "journal/2026/2026-05-15.md",
              content: "x",
              html: "<p>x</p>",
              hash: "h",
            },
          ],
          has_more: true,
          next_before: "2026-05-14",
          next_before_time: "20:00",
        };
      },
    };
    expect(await fetchMemosForDate(pagedApi, "2026-05-15", () => stale)).toEqual([]);
    expect(calls).toBe(1);
  });

  it("fetchMemosForDate 透過分頁參數取回該日全部短記錄（含 23:59:59 與跨頁）", async () => {
    const calls: { before: string | undefined; beforeTime: string | undefined; limit: number | undefined }[] = [];
    const makeMemo = (date: string, time: string) => ({
      date,
      time,
      path: `memos/${date.slice(0, 4)}/${date}.md`,
      content: `${date} ${time}`,
      html: `<p>${date} ${time}</p>`,
      hash: "h",
    });
    const fakeApi = {
      memos: async (before?: string, beforeTime?: string, limit?: number) => {
        calls.push({ before, beforeTime, limit });
        if (before === "2026-05-16" && beforeTime === undefined) {
          return {
            entries: [makeMemo("2026-05-15", "23:59:59"), makeMemo("2026-05-15", "18:00")],
            has_more: true,
            next_before: "2026-05-15",
            next_before_time: "18:00",
          };
        }
        return {
          entries: [makeMemo("2026-05-15", "09:00"), makeMemo("2026-05-14", "20:00")],
          has_more: true,
          next_before: "2026-05-14",
          next_before_time: "20:00",
        };
      },
    };
    const items = await fetchMemosForDate(fakeApi, "2026-05-15");
    expect(calls).toEqual([
      { before: "2026-05-16", beforeTime: undefined, limit: 100 },
      { before: "2026-05-15", beforeTime: "18:00", limit: 100 },
    ]);
    expect(items.map((m) => `${m.date} ${m.time}`)).toEqual([
      "2026-05-15 23:59:59",
      "2026-05-15 18:00",
      "2026-05-15 09:00",
    ]);
  });

  it("isLongMemoContent 判斷長字數與多行內容", () => {
    expect(isLongMemoContent("短內容")).toBe(false);
    expect(isLongMemoContent("長".repeat(281))).toBe(true);
    expect(isLongMemoContent(Array.from({ length: 9 }, (_, i) => `第${i}行`).join("\n"))).toBe(true);
  });
});
