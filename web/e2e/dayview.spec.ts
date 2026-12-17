// W20、DL-108：點月曆日期後的日期畫面（標題與星期、短記錄與當天修改的筆記、空狀態、無輸入框）、
// 開著筆記時點日期保留草稿、開啟筆記與回首頁清除月曆選取、快速連點不顯示舊日期結果、深淺色與 390px 截圖。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expandFolder } from "./tree";

const e2eRoot = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(e2eRoot, "..", "..");
const vault = join(e2eRoot, "..", ".e2e", "data", "vault");
const shotDir = join(repoRoot, "output", "ui", "dayview");

const NOTE_TODAY = "dayview/當天修改.md";
const NOTE_OTHER = "dayview/別天.md";

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

async function createMemoApi(page: Page, key: string, date: string, time: string, content: string) {
  const status = await page.evaluate(
    async ({ key, date, time, content }) => {
      const ses = await (await fetch("/web/session", { credentials: "same-origin" })).json();
      const res = await fetch("/api/v1/journal", {
        method: "POST",
        credentials: "same-origin",
        headers: {
          "content-type": "application/json",
          "x-mokura-csrf": ses.csrf,
          "Idempotency-Key": key,
        },
        body: JSON.stringify({ date, time, content }),
      });
      return res.status;
    },
    { key, date, time, content },
  );
  expect([200, 201]).toContain(status);
}

/** 寫入筆記並設定固定修改時間（中午 UTC，任何時區都落在同一天） */
function writeNoteAt(rel: string, body: string, isoDate: string) {
  const full = join(vault, rel);
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, body);
  const at = new Date(`${isoDate}T12:00:00Z`);
  utimesSync(full, at, at);
}

async function gotoMonth(page: Page, year: number, month: number) {
  const target = `${year}年${month}月`;
  const activeDay = page.locator('[data-testid="cal-grid"] button[tabindex="0"]');
  await activeDay.focus();
  for (let i = 0; i < 60; i++) {
    const title = await page.getByTestId("cal-title").textContent();
    if (title === target) return;
    const m = title?.match(/^(\d+)年(\d+)月$/);
    if (!m) break;
    const current = Number(m[1]) * 12 + Number(m[2]);
    const wanted = year * 12 + month;
    await page.keyboard.press(current > wanted ? "PageUp" : "PageDown");
  }
  await expect(page.getByTestId("cal-title")).toHaveText(target);
}

async function toggleDark(page: Page) {
  await page.getByTestId("more").click();
  await page.getByTestId("theme-toggle").click();
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "dark");
  await page.keyboard.press("Escape");
}

async function restoreLight(page: Page) {
  await page.getByTestId("more").click();
  await page.getByTestId("theme-toggle").click();
  await page.getByTestId("theme-toggle").click();
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "system");
  await page.keyboard.press("Escape");
}

async function noHorizontalScroll(page: Page) {
  const overflow = await page.evaluate(() => ({
    doc: document.documentElement.scrollWidth,
    win: window.innerWidth,
  }));
  expect(overflow.doc).toBeLessThanOrEqual(overflow.win);
}

function cleanupFixtures() {
  rmSync(join(vault, "dayview"), { recursive: true, force: true });
  rmSync(join(vault, "journal", "2026", "2026-03-02.md"), { force: true });
  rmSync(join(vault, "journal", "2026", "2026-03-09.md"), { force: true });
  rmSync(join(vault, "journal", "2026", "2026-03-12.md"), { force: true });
}

test.beforeEach(() => {
  cleanupFixtures();
});

test.afterEach(() => {
  cleanupFixtures();
});

test("DL-108：點日期開啟日期畫面（標題與星期、上半短記錄、下半當天修改的筆記、無輸入框），1280 與 390 深淺色截圖", async ({
  browser,
}) => {
  test.setTimeout(90_000);
  mkdirSync(shotDir, { recursive: true });
  writeNoteAt(NOTE_TODAY, "# 當天修改\n", "2026-03-02");
  writeNoteAt(NOTE_OTHER, "# 別天\n", "2026-03-05");
  const context = await browser.newContext({ colorScheme: "light" });
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await createMemoApi(page, "dayview-a1", "2026-03-02", "09:10:00", "2026-03-02 早晨記錄");
    await createMemoApi(page, "dayview-a2", "2026-03-02", "20:30:00", "2026-03-02 晚間回顧");
    await page.reload();
    await expandFolder(page, "dayview");
    await expect(page.locator(`button.note[title="${NOTE_TODAY}"]`)).toBeVisible();
    await gotoMonth(page, 2026, 3);

    await page.getByTestId("cal-day-2026-03-02").click();
    await expect(page.getByTestId("dayview")).toBeVisible();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-02（一）");
    await expect(page.getByTestId("cal-day-2026-03-02")).toHaveClass(/is-selected/);
    await expect(page.getByTestId("dayview-memos").getByTestId("memo-card")).toHaveCount(2);
    await expect(page.getByTestId("dayview-notes").locator(".home-note-card")).toHaveCount(1);
    await expect(page.getByTestId("dayview-notes")).toContainText("當天修改");
    await expect(page.getByTestId("dayview-notes")).not.toContainText("別天");
    // 日期畫面沒有短記錄輸入框，也不列出每日檔本身
    await expect(page.getByTestId("memo-input")).toHaveCount(0);
    await expect(page.getByTestId("memo-composer")).toHaveCount(0);
    await expect(page.getByTestId("dayview-notes")).not.toContainText("2026-03-02.md");
    await noHorizontalScroll(page);
    await page.screenshot({ path: join(shotDir, "dayview-1280x800-light.png") });
    await toggleDark(page);
    await page.screenshot({ path: join(shotDir, "dayview-1280x800-dark.png") });
    await restoreLight(page);

    await page.setViewportSize({ width: 390, height: 844 });
    await noHorizontalScroll(page);
    await page.screenshot({ path: join(shotDir, "dayview-390x844-light.png") });
    await toggleDark(page);
    await noHorizontalScroll(page);
    await page.screenshot({ path: join(shotDir, "dayview-390x844-dark.png") });
    await restoreLight(page);

    // 回首頁離開日期畫面，月曆選取清除
    await page.getByTestId("dayview-home").click();
    await expect(page.getByTestId("dayview")).toHaveCount(0);
    await expect(page.getByTestId("cal-day-2026-03-02")).not.toHaveClass(/is-selected/);
    await expect(page.getByTestId("memo-section").first()).toBeVisible();
  } finally {
    await context.close();
  }
});

test("DL-108：空狀態文字、左側清單不跟著篩選、資料夾收合狀態保留", async ({ browser }) => {
  writeNoteAt(NOTE_TODAY, "# 當天修改\n", "2026-03-02");
  writeNoteAt(NOTE_OTHER, "# 別天\n", "2026-03-05");
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await createMemoApi(page, "dayview-b1", "2026-03-09", "10:00:00", "2026-03-09 只有短記錄");
    await page.reload();
    await gotoMonth(page, 2026, 3);

    // 只有短記錄、沒有修改的筆記：下半顯示空狀態
    await page.getByTestId("cal-day-2026-03-09").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-09（一）");
    await expect(page.getByTestId("dayview-memos").getByTestId("memo-card")).toHaveCount(1);
    await expect(page.getByTestId("dayview-notes-empty")).toHaveText("這一天沒有修改的筆記。");

    // 只有修改的筆記、沒有短記錄：上半顯示空狀態
    await page.getByTestId("cal-day-2026-03-05").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-05（四）");
    await expect(page.getByTestId("dayview-memos").locator(".memo-empty")).toHaveText(
      "這一天沒有短記錄。",
    );
    await expect(page.getByTestId("dayview-notes")).toContainText("別天");

    // 資料夾預設收合：點日期不會展開它
    const summary = page.locator('summary.tree-folder[data-folder="dayview"]');
    const folderOpen = () =>
      summary.evaluate((s) => (s.parentElement as HTMLDetailsElement).open);
    await expect.poll(folderOpen).toBe(false);
    await page.getByTestId("cal-day-2026-03-02").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-02（一）");
    await expect.poll(folderOpen).toBe(false);
    await page.getByTestId("dayview-home").click();

    // 手動展開後，清單仍列出該資料夾全部筆記（不跟著日期篩選）
    await summary.click();
    await expect.poll(folderOpen).toBe(true);
    await page.getByTestId("cal-day-2026-03-02").click();
    await expect(page.locator(`button.note[title="${NOTE_TODAY}"]`)).toBeVisible();
    await expect(page.locator(`button.note[title="${NOTE_OTHER}"]`)).toBeVisible();
    await expect(page.getByText("這一天沒有筆記")).toHaveCount(0);

    // 收合後點其他日期，展開狀態不被日期改寫
    await summary.click();
    await expect.poll(folderOpen).toBe(false);
    await page.getByTestId("dayview-home").click();
    await page.getByTestId("cal-day-2026-03-05").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-05（四）");
    await expect.poll(folderOpen).toBe(false);
  } finally {
    await context.close();
  }
});

test("DL-108：開著筆記點日期保留未儲存草稿；開啟筆記與回首頁都清除月曆選取", async ({ browser }) => {
  writeNoteAt(NOTE_TODAY, "# 當天修改\n", "2026-03-02");
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await createMemoApi(page, "dayview-c1", "2026-03-02", "09:10:00", "2026-03-02 草稿測試");
    await page.reload();
    await gotoMonth(page, 2026, 3);

    await expandFolder(page, "dayview");
    await page.locator(`button.note[title="${NOTE_TODAY}"]`).click();
    await expect(page.getByTestId("where")).toHaveText(NOTE_TODAY);
    const editor = page.getByRole("textbox", { name: "筆記內容" });
    await editor.click();
    await page.keyboard.press("End");
    await page.keyboard.insertText("未儲存的草稿");

    // 點日期：切到日期畫面，筆記關閉，草稿保留在本機
    await page.getByTestId("cal-day-2026-03-02").click();
    await expect(page.getByTestId("dayview")).toBeVisible();
    await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
    await expect(page.locator("button.note.current")).toHaveCount(0);

    // 開啟同一份筆記：月曆選取清除、日期畫面離開，草稿還在
    await page.locator(`button.note[title="${NOTE_TODAY}"]`).click();
    await expect(page.getByTestId("where")).toHaveText(NOTE_TODAY);
    // 開著筆記時日期畫面隱藏（元素保留在版面外），不再顯示
    await expect(page.getByTestId("dayview")).toBeHidden();
    await expect(page.getByTestId("cal-day-2026-03-02")).not.toHaveClass(/is-selected/);
    await expect(editor).toContainText("未儲存的草稿");

    // 日期畫面再按「回首頁」：清除選取並回到首頁
    await page.getByTestId("cal-day-2026-03-02").click();
    await expect(page.getByTestId("dayview")).toBeVisible();
    await page.getByTestId("dayview-home").click();
    await expect(page.getByTestId("dayview")).toHaveCount(0);
    await expect(page.getByTestId("cal-day-2026-03-02")).not.toHaveClass(/is-selected/);
    await expect(page.getByTestId("memo-section").first()).toBeVisible();
  } finally {
    await context.close();
  }
});

test("DL-108：快速連點不同日期時，較早點選日期的慢速回應不會蓋過最後點選的日期", async ({
  browser,
}) => {
  test.setTimeout(60_000);
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await createMemoApi(page, "dayview-d1", "2026-03-02", "09:10:00", "2026-03-02 慢速回應");
    await createMemoApi(page, "dayview-d2", "2026-03-12", "10:10:00", "2026-03-12 最後點選");
    await page.reload();
    await gotoMonth(page, 2026, 3);

    // 2026-03-02 的第一個分頁請求延遲回應（before=2026-03-03）
    await page.route("**/api/v1/journal**", async (route) => {
      const url = new URL(route.request().url());
      if (url.searchParams.get("before") === "2026-03-03") {
        await new Promise((resolve) => setTimeout(resolve, 1500));
      }
      await route.continue();
    });

    await page.getByTestId("cal-day-2026-03-02").click();
    await page.getByTestId("cal-day-2026-03-12").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-12（四）");
    await expect(page.getByTestId("memo-list")).toContainText("2026-03-12 最後點選");
    // 等慢速回應抵達後，畫面仍只顯示 03-12 的內容
    await page.waitForTimeout(2_000);
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-03-12（四）");
    await expect(page.getByTestId("memo-list")).not.toContainText("慢速回應");
    await expect(page.getByTestId("dayview-memos").getByTestId("memo-card")).toHaveCount(1);
    await page.unrouteAll({ behavior: "ignoreErrors" });
  } finally {
    await context.close();
  }
});
