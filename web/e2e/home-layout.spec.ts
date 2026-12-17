// 首頁主欄寫讀與側欄找（DL-114、DL-116）：0 則、少量（2 則）、5 則以上三種短記錄狀態、達門檻即時切換、
// 窄視窗單欄順序、空白送出提示，以及資料夾內頁不變。每個測試都自行建立並清除資料。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, rmSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const e2eRoot = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(e2eRoot, "..", "..");
const vault = join(e2eRoot, "..", ".e2e", "data", "vault");
const shotDir = join(repoRoot, "output", "ui", "home-layout");
const FOLDER = "版面展示";
const NOTES = [`${FOLDER}/版面甲.md`, `${FOLDER}/版面乙.md`, `${FOLDER}/版面丙.md`];

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

async function createNoteApi(page: Page, path: string, content: string) {
  const status = await page.evaluate(
    async ({ path, content }) => {
      const ses = await (await fetch("/web/session", { credentials: "same-origin" })).json();
      const res = await fetch("/api/v1/notes", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json", "x-mokura-csrf": ses.csrf },
        body: JSON.stringify({ path, content }),
      });
      return res.status;
    },
    { path, content },
  );
  expect([200, 201]).toContain(status);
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

/** 刪光全部短記錄（每次取一頁刪到沒有為止），讓測試的則數固定 */
async function clearMemosApi(page: Page) {
  await page.evaluate(async () => {
    const ses = await (await fetch("/web/session", { credentials: "same-origin" })).json();
    for (let round = 0; round < 50; round++) {
      const res = await fetch("/api/v1/journal?limit=100", { credentials: "same-origin" });
      const { entries } = (await res.json()) as {
        entries: { date: string; time: string; hash: string }[];
      };
      if (entries.length === 0) break;
      for (const memo of entries) {
        await fetch(
          `/api/v1/journal/${encodeURIComponent(memo.date)}/${encodeURIComponent(memo.time)}?base_hash=${encodeURIComponent(memo.hash)}`,
          { method: "DELETE", credentials: "same-origin", headers: { "x-mokura-csrf": ses.csrf } },
        );
      }
    }
  });
}

async function cleanupNotesApi(page: Page) {
  await page.evaluate(async (folder) => {
    const ses = await (await fetch("/web/session", { credentials: "same-origin" })).json();
    const res = await fetch("/api/v1/notes", { credentials: "same-origin" });
    if (!res.ok) return;
    const { notes } = (await res.json()) as { notes: { path: string; hash: string }[] };
    for (const note of notes.filter((n) => n.path.startsWith(`${folder}/`))) {
      await fetch(
        `/api/v1/notes/${note.path.split("/").map(encodeURIComponent).join("/")}?base_hash=${encodeURIComponent(note.hash)}`,
        { method: "DELETE", credentials: "same-origin", headers: { "x-mokura-csrf": ses.csrf } },
      );
    }
  }, FOLDER);
}

/** 建立測試資料：三篇筆記（甲有多段文字供兩行摘要）與指定則數的短記錄 */
async function arrange(page: Page, memoCount: number) {
  await clearMemosApi(page);
  // 資料夾由建立筆記時一併產生
  // 修改時間以秒計，間隔一秒讓三篇的先後順序確定，最近修改的前幾篇一定包含它們
  await createNoteApi(page, NOTES[0]!, "# 版面甲\n\n第一段摘要文字，會顯示在繼續寫的兩行摘要裡。\n\n第二段內容。\n\n第三段內容。\n");
  await page.waitForTimeout(1100);
  await createNoteApi(page, NOTES[1]!, "# 版面乙\n\n乙的內容。\n");
  await page.waitForTimeout(1100);
  await createNoteApi(page, NOTES[2]!, "# 版面丙\n\n丙的內容。\n");
  await page.waitForTimeout(1100);
  for (let i = 1; i <= memoCount; i++) {
    const mm = String(i).padStart(2, "0");
    // 冪等鍵每次不同，避免和前一個測試的鍵衝突
    await createMemoApi(page, `layout-${Date.now()}-${memoCount}-${i}`, "2026-12-16", `11:${mm}:00`, `版面測試短記錄 #${i}`);
  }
}

async function cleanup(page: Page) {
  await clearMemosApi(page).catch(() => {});
  await cleanupNotesApi(page).catch(() => {});
  rmSync(join(vault, FOLDER), { recursive: true, force: true });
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

/** 繼續寫列出最近修改的筆記（最多 6 篇）；測試用的三篇一定是最新的，所以一定在內 */
async function expectContinueListed(page: Page) {
  const items = page.getByTestId("home-continue").locator(".home-continue-item");
  const n = await items.count();
  expect(n).toBeGreaterThanOrEqual(3);
  expect(n).toBeLessThanOrEqual(6);
  for (const title of ["版面甲", "版面乙", "版面丙"]) {
    await expect(page.getByTestId("home-continue").locator(".home-continue-item", { hasText: title })).toHaveCount(1);
  }
}

async function box(page: Page, testid: string) {
  const b = await page.getByTestId(testid).boundingBox();
  expect(b, testid).not.toBeNull();
  return b!;
}

test.describe("DL-114、DL-116 首頁主欄寫讀與側欄找", () => {
  test.setTimeout(90_000);

  test("0 則：主欄接繼續寫、側欄不顯示最近修改，空白送出有提示", async ({ page }) => {
    mkdirSync(shotDir, { recursive: true });
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await login(page);
      await arrange(page, 0);
      await page.reload();
      await expect(page.getByTestId("home")).toBeVisible();

      // 0 則：空白提示文字保留，繼續寫列出三篇（最多 6 篇），最近修改不在側欄也不在主欄
      await expect(page.getByTestId("memo-list")).toContainText("還沒有短記錄");
      await expect(page.getByTestId("home-continue")).toBeVisible();
      await expectContinueListed(page);
      await expect(page.getByTestId("home-recent")).toHaveCount(0);

      // 繼續寫的每一篇都有兩行摘要（取得內文後才出現）
      const firstItem = page.getByTestId("home-continue").locator(".home-continue-item", { hasText: "版面甲" });
      await expect(firstItem.locator(".home-continue-excerpt")).toContainText("第一段摘要文字");
      const lineClamp = await firstItem
        .locator(".home-continue-excerpt")
        .evaluate((el) => getComputedStyle(el).getPropertyValue("-webkit-line-clamp"));
      expect(lineClamp.trim()).toBe("2");

      // 寬視窗：主欄在左（輸入、短記錄、繼續寫由上而下），側欄在右（釘選、資料夾）
      const composer = await box(page, "memo-composer");
      const stream = await box(page, "memo-section");
      const continueBox = await box(page, "home-continue");
      const side = await box(page, "home-side");
      const main = await box(page, "home-main");
      const headBox = await page.locator(".home-head").boundingBox();
      const head = { width: headBox?.width ?? 0 };
      const home = await box(page, "home");
      expect(composer.y + composer.height).toBeLessThanOrEqual(stream.y + 2);
      expect(stream.y + stream.height).toBeLessThanOrEqual(continueBox.y + 2);
      expect(main.x + main.width).toBeLessThanOrEqual(side.x + 2);
      expect(side.width).toBeGreaterThanOrEqual(340);
      expect(side.width).toBeLessThanOrEqual(380);
      // 標題橫跨兩欄
      expect(head.width).toBeGreaterThanOrEqual(home.width - 2);
      // 首頁不再重複放「快速開啟」「新增筆記」按鈕（頂列已有）
      await expect(page.getByTestId("home").locator(".home-actions")).toHaveCount(0);
      await expect(page.getByTestId("home-new")).toHaveCount(0);

      await page.screenshot({ path: join(shotDir, "wide-0-light.png") });
      await toggleDark(page);
      await page.screenshot({ path: join(shotDir, "wide-0-dark.png") });
      await restoreLight(page);

      // 空白送出：不寫入任何東西，但要說明原因
      await page.getByTestId("memo-submit").click();
      await expect(page.getByTestId("memo-blank-hint")).toBeVisible();
      await expect(page.getByTestId("memo-pending-item")).toHaveCount(0);
      await expect(page.getByTestId("memo-card")).toHaveCount(0);
      await page.getByTestId("memo-input").fill("   ");
      await expect(page.getByTestId("memo-blank-hint")).toBeVisible();
      await page.getByTestId("memo-input").fill("");
      await page.getByTestId("memo-input").fill("空白提示之後的第一則");
      await expect(page.getByTestId("memo-blank-hint")).toBeHidden();
      await page.getByTestId("memo-submit").click();
      await expect(page.getByTestId("memo-card")).toHaveCount(1);
      await expect(page.getByTestId("memo-card").first()).toContainText("空白提示之後的第一則");
      // 1 則仍少於 5 則，繼續寫還在
      await expect(page.getByTestId("home-continue")).toBeVisible();
    } finally {
      await cleanup(page);
    }
  });

  test("少量（2 則）：主欄仍接繼續寫，側欄不重複最近修改", async ({ page }) => {
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await login(page);
      await arrange(page, 2);
      await page.reload();
      await expect(page.getByTestId("memo-card")).toHaveCount(2);
      await expect(page.getByTestId("home-continue")).toBeVisible();
      await expectContinueListed(page);
      await expect(page.getByTestId("home-recent")).toHaveCount(0);
      await expect(page.getByTestId("home-side").getByTestId("home-pins")).toBeVisible();
      await expect(page.getByTestId("home-side").getByTestId("home-folders")).toBeVisible();

      await page.screenshot({ path: join(shotDir, "wide-2-light.png") });
      await page.setViewportSize({ width: 390, height: 844 });
      await page.screenshot({ path: join(shotDir, "narrow-2-light.png") });
      await toggleDark(page);
      await page.screenshot({ path: join(shotDir, "narrow-2-dark.png") });
      await restoreLight(page);
    } finally {
      await cleanup(page);
    }
  });

  test("5 則以上：主欄只放短記錄，最近修改回到側欄", async ({ page }) => {
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await login(page);
      await arrange(page, 5);
      await page.reload();
      await expect(page.getByTestId("memo-card")).toHaveCount(5);
      await expect(page.getByTestId("home-continue")).toHaveCount(0);
      await expect(page.getByTestId("home-main").locator(".home-continue-item")).toHaveCount(0);

      // 最近修改在側欄，單行清單：標題、資料夾、時間（測試用的三篇一定是最新的）
      const recent = page.getByTestId("home-side").getByTestId("home-recent");
      await expect(recent).toBeVisible();
      for (const title of ["版面甲", "版面乙", "版面丙"]) {
        await expect(recent.locator(".home-row", { hasText: title })).toHaveCount(1);
      }
      const firstRow = recent.locator(".home-row", { hasText: "版面甲" });
      await expect(firstRow.locator(".home-row-where")).toHaveText(FOLDER);
      await expect(firstRow.locator(".home-row-time")).not.toHaveText("");

      // 單行清單不放兩行摘要
      await expect(recent.locator(".home-continue-excerpt")).toHaveCount(0);

      const side = await box(page, "home-side");
      const main = await box(page, "home-main");
      expect(main.x + main.width).toBeLessThanOrEqual(side.x + 2);

      await page.screenshot({ path: join(shotDir, "wide-5-light.png") });
      await toggleDark(page);
      await page.screenshot({ path: join(shotDir, "wide-5-dark.png") });
      await restoreLight(page);
    } finally {
      await cleanup(page);
    }
  });

  test("達門檻即時切換：第 5 則送出後繼續寫收起、最近修改回到側欄", async ({ page }) => {
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await login(page);
      await arrange(page, 4);
      await page.reload();
      await expect(page.getByTestId("memo-card")).toHaveCount(4);
      await expect(page.getByTestId("home-continue")).toBeVisible();
      await expect(page.getByTestId("home-recent")).toHaveCount(0);

      await page.getByTestId("memo-input").fill("第五則短記錄");
      await page.getByTestId("memo-submit").click();
      await expect(page.getByTestId("memo-card")).toHaveCount(5);
      await expect(page.getByTestId("home-continue")).toHaveCount(0);
      await expect(page.getByTestId("home-side").getByTestId("home-recent")).toBeVisible();
    } finally {
      await cleanup(page);
    }
  });

  test("窄視窗單欄順序：輸入、短記錄、繼續寫、釘選、最近修改、資料夾", async ({ page }) => {
    try {
      await page.setViewportSize({ width: 390, height: 844 });
      await login(page);
      await arrange(page, 2);
      await page.reload();
      await expect(page.getByTestId("home-continue")).toBeVisible();

      const composer = await box(page, "memo-composer");
      const stream = await box(page, "memo-section");
      const cont = await box(page, "home-continue");
      const pins = await box(page, "home-pins");
      const folders = await box(page, "home-folders");
      expect(composer.y + composer.height).toBeLessThanOrEqual(stream.y + 2);
      expect(stream.y + stream.height).toBeLessThanOrEqual(cont.y + 2);
      expect(cont.y + cont.height).toBeLessThanOrEqual(pins.y + 2);
      expect(pins.y + pins.height).toBeLessThanOrEqual(folders.y + 2);

      const overflow = await page.evaluate(() => ({
        doc: document.documentElement.scrollWidth,
        win: window.innerWidth,
      }));
      expect(overflow.doc).toBeLessThanOrEqual(overflow.win);
    } finally {
      await cleanup(page);
    }
  });

  test("資料夾內頁不變：仍有資料夾與筆記卡片、新增與快速開啟按鈕，回首頁後繼續寫回來", async ({ page }) => {
    try {
      await page.setViewportSize({ width: 1440, height: 900 });
      await login(page);
      await arrange(page, 0);
      await page.reload();
      await expect(page.getByTestId("home-continue")).toBeVisible();

      // 首頁側欄的資料夾精簡清單點進資料夾內頁
      await page.getByTestId("home-folders").locator(`.home-folder-row[title="${FOLDER}/"]`).click();
      await expect(page.getByTestId("home-new")).toBeVisible();
      await expect(page.getByTestId("home").locator(".home-actions")).toBeVisible();
      await expect(page.getByTestId("memo-composer")).toHaveCount(0);
      await expect(page.getByTestId("home-continue")).toHaveCount(0);
      await expect(page.getByTestId("home").locator(".home-note-card")).toHaveCount(3);

      await page.getByTestId("home").locator(".home-crumbs").getByRole("button", { name: "首頁" }).click();
      await expect(page.getByTestId("home-continue")).toBeVisible();
      await expect(page.getByTestId("home-new")).toHaveCount(0);
    } finally {
      await cleanup(page);
    }
  });
});
