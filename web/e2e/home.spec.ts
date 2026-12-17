// T46（W21、DL-105）：首頁雙欄／窄欄版面、短記錄卡片展開與月曆分頁篩選、文件與目錄釘選及多視窗截圖。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expandFolder } from "./tree";

const e2eRoot = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(e2eRoot, "..", "..");
const vault = join(e2eRoot, "..", ".e2e", "data", "vault");
const shotDir = join(repoRoot, "output", "ui", "home");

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

async function createFolderApi(page: Page, path: string) {
  const status = await page.evaluate(
    async (path) => {
      const ses = await (await fetch("/web/session", { credentials: "same-origin" })).json();
      const res = await fetch("/api/v1/folders", {
        method: "POST",
        credentials: "same-origin",
        headers: { "content-type": "application/json", "x-mokura-csrf": ses.csrf },
        body: JSON.stringify({ path }),
      });
      return res.status;
    },
    path,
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

async function cleanupVaultViaApi(page: Page) {
  await page.evaluate(async () => {
    const ses = await (await fetch("/web/session", { credentials: "same-origin" })).json();
    const headers = { "x-mokura-csrf": ses.csrf };
    const pinsRes = await fetch("/api/v1/pins", { credentials: "same-origin" });
    if (pinsRes.ok) {
      const { pins } = (await pinsRes.json()) as { pins: { path: string; kind: string }[] };
      for (const pin of pins) {
        await fetch(
          `/api/v1/pins?path=${encodeURIComponent(pin.path)}&kind=${encodeURIComponent(pin.kind)}`,
          { method: "DELETE", credentials: "same-origin", headers },
        );
      }
    }
    const notesRes = await fetch("/api/v1/notes", { credentials: "same-origin" });
    if (notesRes.ok) {
      const { notes } = (await notesRes.json()) as { notes: { path: string; hash: string }[] };
      for (const note of notes) {
        if (
          note.path.startsWith("首頁展示/") ||
          note.path === "快速備忘.md" ||
          note.path.startsWith("journal/")
        ) {
          await fetch(
            `/api/v1/notes/${note.path.split("/").map(encodeURIComponent).join("/")}?base_hash=${encodeURIComponent(note.hash)}`,
            { method: "DELETE", credentials: "same-origin", headers },
          );
        }
      }
    }
  });
}

test("W21：雙欄與窄欄版面、短記錄長文收合、月曆日期全量分頁篩選、釘選與多視窗截圖", async ({
  browser,
}) => {
  test.setTimeout(60_000);
  mkdirSync(shotDir, { recursive: true });
  const context = await browser.newContext({ colorScheme: "light" });
  const page = await context.newPage();

  const createdNotes = ["首頁展示/架構筆記.md", "首頁展示/會議紀錄.md", "快速備忘.md"];
  try {
    await page.setViewportSize({ width: 1920, height: 1080 });
    await login(page);

    // 準備測試資料：資料夾、筆記與超過一頁（>20 則）的短記錄（含過去日期 2025-05-15 與長內容）
    await createFolderApi(page, "首頁展示");
    await createFolderApi(page, "首頁展示/空白子夾");
    await createNoteApi(
      page,
      "首頁展示/架構筆記.md",
      "# 架構筆記\n\nMokura 採用單一寫入器與 Git 版本歷程，首頁可釘選常用筆記與資料夾。\n",
    );
    await createNoteApi(
      page,
      "首頁展示/會議紀錄.md",
      "# 週會紀錄\n\n- 確認首頁雙欄版面\n- 驗證釘選與月曆篩選\n",
    );
    await createNoteApi(
      page,
      "快速備忘.md",
      "# 快速備忘\n\n放在根目錄的示範筆記。\n",
    );

    // 2025-05-15 的 2 則短記錄（會落在第 1 頁 20 筆之外）
    await createMemoApi(page, "home-old-1", "2025-05-15", "09:10:00", "2025-05-15 早晨記錄（第 2 頁才看得到）");
    await createMemoApi(page, "home-old-2", "2025-05-15", "20:30:00", "2025-05-15 晚間回顧（全量分頁驗證）");

    // 較新日期寫入 21 則短記錄，把 2025-05-15 擠出預設首頁前 20 筆
    for (let i = 1; i <= 21; i++) {
      const mm = String(i).padStart(2, "0");
      await createMemoApi(
        page,
        `home-new-${i}`,
        "2026-12-10",
        `10:${mm}:00`,
        `近期短記錄 #${i}`,
      );
    }

    // 最新一則長內容短記錄，測試折疊與「顯示更多」
    const longLines = Array.from({ length: 12 }, (_, idx) => `長文段落第 ${idx + 1} 行：測試 Memos 卡片高度收合與展開。`).join("\n\n");
    await createMemoApi(page, "home-long-1", "2026-12-15", "18:00:00", longLines);

    await page.reload();
    await expect(page.getByTestId("home")).toBeVisible();
    await expect(page.getByTestId("memo-card").first()).toContainText("長文段落第 1 行");

    // 1. 沒有釘選時只顯示一行提示
    await expect(page.getByTestId("pins-empty")).toBeVisible();

    // 2. 長內容短記錄預設收合，點「顯示更多」展開、再點「收合」還原
    const firstMemo = page.getByTestId("memo-card").first();
    const firstBody = firstMemo.getByTestId("memo-body");
    const expandBtn = firstMemo.getByTestId("memo-toggle-expand");
    await expect(expandBtn).toBeVisible();
    await expect(expandBtn).toHaveText("顯示更多");
    await expect(firstBody).toHaveClass(/is-collapsed/);
    const collapsedBox = await firstBody.boundingBox();
    await expandBtn.click();
    await expect(expandBtn).toHaveText("收合");
    await expect(firstBody).not.toHaveClass(/is-collapsed/);
    const expandedBox = await firstBody.boundingBox();
    expect(expandedBox!.height).toBeGreaterThan(collapsedBox!.height + 80);
    await expandBtn.click();
    await expect(expandBtn).toHaveText("顯示更多");

    // 3. 1920x1080 寬視窗雙欄版面（DL-114）：主欄輸入框在上、短記錄流在下；側欄約 360px 放釘選 -> 最近修改 -> 資料夾
    const homeEl = page.getByTestId("home");
    const overlayEl = page.locator(".empty-overlay");
    const streamBox = await page.getByTestId("memo-section").boundingBox();
    const composerBox = await page.getByTestId("memo-composer").boundingBox();
    const pinsBox = await page.getByTestId("home-pins").boundingBox();
    const recentBox = await page.getByTestId("home-recent").boundingBox();
    const homeBox = await homeEl.boundingBox();
    const overlayBox = await overlayEl.boundingBox();

    expect(streamBox).not.toBeNull();
    expect(composerBox).not.toBeNull();
    expect(pinsBox).not.toBeNull();
    expect(recentBox).not.toBeNull();
    // 主欄：輸入框在短記錄流上方
    expect(composerBox!.y + composerBox!.height).toBeLessThanOrEqual(streamBox!.y + 2);
    // 側欄在主欄右邊，且約 360px
    expect(composerBox!.x + composerBox!.width).toBeLessThanOrEqual(pinsBox!.x + 2);
    expect(pinsBox!.width).toBeGreaterThanOrEqual(340);
    expect(pinsBox!.width).toBeLessThanOrEqual(380);
    // 側欄依序上下排列：釘選 -> 最近修改
    expect(pinsBox!.y + pinsBox!.height).toBeLessThanOrEqual(recentBox!.y + 2);
    // 兩欄善用右側寬度，沒有只佔中間留白
    expect(homeBox!.x + homeBox!.width).toBeGreaterThan(overlayBox!.x + overlayBox!.width - 60);

    // 4. 釘選：從首頁卡片釘選筆記、從左側清單右鍵選單釘選資料夾，驗證排序與重整保留
    // 最近修改（側欄單行清單）的列可直接釘選
    const noteCardWrap = homeEl.locator('.home-row-wrap[data-pin-path="首頁展示/架構筆記.md"][data-pin-kind="note"]').first();
    await noteCardWrap.hover();
    await noteCardWrap.getByTestId("pin-toggle").click();
    await expect(page.getByTestId("pins-empty")).toHaveCount(0);

    const folderTreeItem = page.locator('summary.tree-folder[data-folder="首頁展示"]');
    await folderTreeItem.click({ button: "right" });
    const ctxMenu = page.getByTestId("new-menu");
    await expect(ctxMenu.getByTestId("menu-pin")).toHaveText("釘選");
    await ctxMenu.getByTestId("menu-pin").click();

    const pinsSection = page.getByTestId("home-pins");
    const pinnedPaths = async () =>
      pinsSection.locator(".home-card-wrap").evaluateAll((els) =>
        els.map((el) => `${el.getAttribute("data-pin-kind")}:${el.getAttribute("data-pin-path")}`),
      );
    await expect.poll(pinnedPaths).toEqual(["note:首頁展示/架構筆記.md", "folder:首頁展示"]);

    // 重新整理後釘選順序仍一致
    await page.reload();
    await expect(page.getByTestId("home-pins")).toBeVisible();
    await expect.poll(pinnedPaths).toEqual(["note:首頁展示/架構筆記.md", "folder:首頁展示"]);

    // 5. 截圖檢查（1920x1080 淺色與深色）
    await page.screenshot({ path: join(shotDir, "home-1920x1080-light.png") });
    await toggleDark(page);
    await page.screenshot({ path: join(shotDir, "home-1920x1080-dark.png") });
    await restoreLight(page);

    // 6. 1280x800（側欄開啟時內容區約 1016px >= 900px，仍是雙欄：主欄在左、側欄約 360px 在右）
    await page.setViewportSize({ width: 1280, height: 800 });
    const c1280 = await page.getByTestId("memo-composer").boundingBox();
    const p1280 = await page.getByTestId("home-pins").boundingBox();
    const s1280 = await page.getByTestId("memo-section").boundingBox();
    const r1280 = await page.getByTestId("home-recent").boundingBox();
    expect(c1280!.x + c1280!.width).toBeLessThanOrEqual(p1280!.x + 2);
    expect(c1280!.y + c1280!.height).toBeLessThanOrEqual(s1280!.y + 2);
    expect(p1280!.y + p1280!.height).toBeLessThanOrEqual(r1280!.y + 2);

    await page.screenshot({ path: join(shotDir, "home-1280x800-light.png") });
    await toggleDark(page);
    await page.screenshot({ path: join(shotDir, "home-1280x800-dark.png") });
    await restoreLight(page);

    // 收合側欄後主欄更寬，版面仍是雙欄
    await page.getByTestId("toggle-sidebar").click();
    const s1280Wide = await page.getByTestId("memo-section").boundingBox();
    const p1280Wide = await page.getByTestId("home-pins").boundingBox();
    expect(s1280Wide!.x + s1280Wide!.width).toBeLessThanOrEqual(p1280Wide!.x + 2);
    await page.getByTestId("toggle-sidebar").click();

    // 7. 390x844 窄視窗（單欄：輸入框 -> 短記錄流 -> 釘選 -> 最近修改 -> 資料夾，無水平溢位）
    await page.setViewportSize({ width: 390, height: 844 });
    const c390 = await page.getByTestId("memo-composer").boundingBox();
    const p390 = await page.getByTestId("home-pins").boundingBox();
    const s390 = await page.getByTestId("memo-section").boundingBox();
    const r390 = await page.getByTestId("home-recent").boundingBox();
    expect(c390!.y + c390!.height).toBeLessThanOrEqual(s390!.y + 2);
    expect(s390!.y + s390!.height).toBeLessThanOrEqual(p390!.y + 2);
    expect(p390!.y + p390!.height).toBeLessThanOrEqual(r390!.y + 2);
    const overflow390 = await page.evaluate(() => ({
      doc: document.documentElement.scrollWidth,
      win: window.innerWidth,
    }));
    expect(overflow390.doc).toBeLessThanOrEqual(overflow390.win);

    await page.screenshot({ path: join(shotDir, "home-390x844-light.png") });
    await toggleDark(page);
    await page.screenshot({ path: join(shotDir, "home-390x844-dark.png") });
    await restoreLight(page);

    // 8. 月曆點日期：2025-05-15 不在預設前 20 則內，點選後日期畫面透過分頁參數取到該日全部短記錄
    await page.setViewportSize({ width: 1440, height: 900 });
    await expect(page.getByTestId("memo-list")).not.toContainText("2025-05-15");

    const activeDay = page.locator('[data-testid="cal-grid"] button[tabindex="0"]');
    await activeDay.focus();
    while ((await page.getByTestId("cal-title").textContent()) !== "2025年5月") {
      await page.keyboard.press("PageUp");
    }
    const memoApiRequests: string[] = [];
    page.on("request", (req) => {
      if (req.url().includes("/api/v1/journal")) memoApiRequests.push(req.url());
    });

    await page.getByTestId("cal-day-2025-05-15").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2025-05-15（四）");
    await expect(page.getByTestId("dayview-memos").getByTestId("memo-card")).toHaveCount(2);
    await expect(page.getByTestId("memo-list")).toContainText("2025-05-15 早晨記錄");
    await expect(page.getByTestId("memo-list")).toContainText("2025-05-15 晚間回顧");
    expect(memoApiRequests.some((url) => url.includes("before=2025-05-16"))).toBe(true);

    // 回首頁離開日期畫面，短記錄回到預設前 20 則，月曆選取一併清除
    await page.getByTestId("dayview-home").click();
    await expect(page.getByTestId("dayview")).toHaveCount(0);
    await expect(page.getByTestId("cal-day-2025-05-15")).not.toHaveClass(/is-selected/);
    await expect(page.getByTestId("memo-card")).toHaveCount(20);
    await expect(page.getByTestId("memo-load-more")).toBeVisible();

    // 9. 改名跟隨與取消釘選（首頁卡片與左側右鍵選單）
    await expandFolder(page, "首頁展示");
    await page.locator('button.note[title="首頁展示/架構筆記.md"]').click();
    await expect(page.getByTestId("where")).toHaveText("首頁展示/架構筆記.md");
    await page.getByTestId("doc-more").click();
    await page.getByTestId("move").click();
    await page.getByTestId("ask-input").fill("首頁展示/新架構筆記.md");
    await page.getByTestId("choice-ok").click();
    await expect(page.getByTestId("where")).toHaveText("首頁展示/新架構筆記.md");
    await page.getByTestId("go-home").click();
    await expect.poll(pinnedPaths).toEqual(["note:首頁展示/新架構筆記.md", "folder:首頁展示"]);

    // 左側清單右鍵取消釘選資料夾，卡片按鈕取消釘選筆記
    await page.locator('summary.tree-folder[data-folder="首頁展示"]').click({ button: "right" });
    await expect(ctxMenu.getByTestId("menu-pin")).toHaveText("取消釘選");
    await ctxMenu.getByTestId("menu-pin").click();
    await expect.poll(pinnedPaths).toEqual(["note:首頁展示/新架構筆記.md"]);

    await pinsSection.locator('.home-card-wrap[data-pin-path="首頁展示/新架構筆記.md"]').getByTestId("pin-toggle").click();
    await expect(page.getByTestId("pins-empty")).toBeVisible();
  } finally {
    await cleanupVaultViaApi(page).catch(() => {});
    await context.close();
    rmSync(join(vault, "首頁展示"), { recursive: true, force: true });
    rmSync(join(vault, "快速備忘.md"), { force: true });
    rmSync(join(vault, "journal"), { recursive: true, force: true });
    rmSync(join(vault, ".mokura", "pins.toml"), { force: true });
    for (const p of createdNotes) {
      rmSync(join(vault, p), { force: true });
    }
    void writeFileSync;
  }
});
