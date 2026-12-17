// T45（W20、DL-100、DL-108）：Web 側欄月曆位置、月份切換、日期標記、點日期開啟日期畫面與回首頁、鍵盤操作、專案範圍連動、深淺色與窄視窗。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expandFolder } from "./tree";

const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");
const collectionsPath = join(vault, ".mokura", "collections.toml");

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

async function localTodayKey(page: Page): Promise<string> {
  return page.evaluate(() => {
    const d = new Date();
    const pad = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
  });
}

function shiftMonthLabel(year: number, month: number, delta: number): string {
  const d = new Date(Date.UTC(year, month - 1 + delta, 1));
  return `${d.getUTCFullYear()}年${d.getUTCMonth() + 1}月`;
}

async function createNote(page: Page, path: string) {
  await page.getByTestId("new").click();
  await page.getByTestId("menu-new-note").click();
  await page.getByTestId("ask-input").fill(path);
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText(path);
}

/** 開啟文件列「⋯」選單（DL-102 第二步）；改名／移動、分享、刪除收在裡面 */
async function openDocMenu(page: Page) {
  await page.getByTestId("doc-more").click();
  await expect(page.getByTestId("toolbar-doc-menu")).toBeVisible();
}

async function deleteCurrentNote(page: Page) {
  await openDocMenu(page);
  await page.getByTestId("delete").click();
  await page.getByTestId("choice-ok").click();
}

test("W20：側欄月曆位置、月份導覽、標記更新（儲存／改名／刪除／短記錄）、點日期開啟日期畫面與鍵盤操作", async ({
  page,
}) => {
  await login(page);
  const todayKey = await localTodayKey(page);
  const [todayYear, todayMonth] = todayKey.split("-").map(Number) as [number, number];
  const currentTitle = `${todayYear}年${todayMonth}月`;

  // 1. 位置在「筆記庫」標題之下、檔案樹之上
  const cal = page.getByTestId("calendar");
  await expect(cal).toBeVisible();
  const headBox = await page.locator(".sidebar-head").boundingBox();
  const calBox = await cal.boundingBox();
  const filesBox = await page.getByTestId("files").boundingBox();
  expect(headBox).not.toBeNull();
  expect(calBox).not.toBeNull();
  expect(filesBox).not.toBeNull();
  expect(calBox!.y).toBeGreaterThanOrEqual(headBox!.y + headBox!.height - 1);
  expect(filesBox!.y).toBeGreaterThanOrEqual(calBox!.y + calBox!.height - 1);

  // 2. 顯示當月，可上一月、下一月、回到今天
  await expect(page.getByTestId("cal-title")).toHaveText(currentTitle);
  await page.getByTestId("cal-prev").click();
  await expect(page.getByTestId("cal-title")).toHaveText(shiftMonthLabel(todayYear, todayMonth, -1));
  await page.getByTestId("cal-next").click();
  await page.getByTestId("cal-next").click();
  await expect(page.getByTestId("cal-title")).toHaveText(shiftMonthLabel(todayYear, todayMonth, 1));
  await page.getByTestId("cal-today").click();
  await expect(page.getByTestId("cal-title")).toHaveText(currentTitle);

  // 3. 建立短記錄後，今天出現非顏色標記與無障礙標籤（含筆記數）
  const memoInput = page.getByTestId("memo-input");
  await memoInput.fill("月曆測試短記錄");
  await memoInput.press("Enter");
  await expect(page.getByTestId("memo-card").first()).toContainText("月曆測試短記錄");

  const todayMemoPath = `journal/${todayYear}/${todayKey}.md`;
  const todayCell = page.getByTestId(`cal-day-${todayKey}`);
  await expect(todayCell).toHaveClass(/has-notes/);
  await expect(todayCell.locator(".cal-dot")).toBeVisible();
  await expect(todayCell).toHaveAttribute("aria-label", /（今天），[1-9]\d* 則筆記/);

  // 4. 儲存新筆記與改名為 journal/2025/2025-05-15.md 後標記立即更新
  await createNote(page, "cal-temp.md");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("暫存筆記");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  await expect(todayCell).toHaveAttribute("aria-label", /，2 則筆記/);

  // 改名為過去日期的每日短記錄檔，檢查標記轉移到 2025-05-15
  await openDocMenu(page);
  await page.getByTestId("move").click();
  await page.getByTestId("ask-input").fill("journal/2025/2025-05-15.md");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("journal/2025/2025-05-15.md");
  await expect(todayCell).toHaveAttribute("aria-label", /，1 則筆記/);

  // 切到 2025 年 5 月檢查 2025-05-15 標記與點擊篩選
  await page.goto("/");
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
  // 用鍵盤 PageUp 回到 2025-05（比多次點選快速穩定）
  const activeDay = page.locator('[data-testid="cal-grid"] button[tabindex="0"]');
  await activeDay.focus();
  while ((await page.getByTestId("cal-title").textContent()) !== "2025年5月") {
    await page.keyboard.press("PageUp");
  }
  // 檔案樹的資料夾預設收合，展開 2025、2026 的每日檔所在資料夾
  await expandFolder(page, "journal/2025");
  await expandFolder(page, "journal/2026");
  const may15 = page.getByTestId("cal-day-2025-05-15");
  await expect(may15).toHaveClass(/has-notes/);
  await expect(may15.locator(".cal-dot")).toBeVisible();
  await expect(may15).toHaveAttribute("aria-label", "2025年5月15日，1 則筆記");

  // 點選 2025-05-15：主畫面換成日期畫面（標題含星期），左側清單不跟著篩選
  await may15.click();
  await expect(page.getByTestId("dayview")).toBeVisible();
  await expect(page.getByTestId("dayview-title")).toHaveText("2025-05-15（四）");
  await expect(page.locator(`button.note[title="journal/2025/2025-05-15.md"]`)).toBeVisible();
  await expect(page.locator(`button.note[title="${todayMemoPath}"]`)).toBeVisible();

  // 再點一次同一天離開日期畫面
  await may15.click();
  await expect(page.getByTestId("dayview")).toHaveCount(0);
  await expect(may15).not.toHaveClass(/is-selected/);

  // 鍵盤操作：方向鍵移動後按 Enter 開啟日期畫面，按 Escape 離開
  await may15.focus();
  await page.keyboard.press("ArrowRight");
  await expect(page.getByTestId("cal-day-2025-05-16")).toBeFocused();
  await page.keyboard.press("ArrowLeft");
  await expect(may15).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("dayview")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("dayview")).toHaveCount(0);

  // 按日期畫面的「回首頁」也能離開，月曆選取一併清除
  await may15.click();
  await expect(page.getByTestId("dayview")).toBeVisible();
  await page.getByTestId("dayview-home").click();
  await expect(page.getByTestId("dayview")).toHaveCount(0);
  await expect(may15).not.toHaveClass(/is-selected/);

  // 刪除筆記後該日標記消失
  await page.locator(`button.note[title="journal/2025/2025-05-15.md"]`).click();
  await expect(page.getByTestId("where")).toHaveText("journal/2025/2025-05-15.md");
  await deleteCurrentNote(page);
  await expect(may15).not.toHaveClass(/has-notes/);
  await expect(may15.locator(".cal-dot")).toHaveCount(0);
  await expect(may15).toHaveAttribute("aria-label", "2025年5月15日，0 則筆記");

  // 清理測試短記錄，避免影響後續測試
  await page.getByTestId("memo-card").first().getByTestId("memo-delete").click();
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("memo-card")).toHaveCount(0);
});

test("W20：跟著專案範圍（shownNotes）更新標記，且深色與窄視窗無水平捲動", async ({ browser }) => {
  mkdirSync(join(vault, "日曆專案"), { recursive: true });
  mkdirSync(join(vault, "其他資料夾"), { recursive: true });
  mkdirSync(join(vault, ".mokura"), { recursive: true });

  const projNote = join(vault, "日曆專案", "專案日誌.md");
  const otherNote = join(vault, "其他資料夾", "別的日誌.md");
  writeFileSync(projNote, "# 專案日誌\n");
  writeFileSync(otherNote, "# 別的日誌\n");
  // 設定各自不同的固定修改時間（2026-04-10 與 2026-04-20 中午 UTC，確保任何時區都是同一天）
  utimesSync(projNote, new Date("2026-04-10T12:00:00Z"), new Date("2026-04-10T12:00:00Z"));
  utimesSync(otherNote, new Date("2026-04-20T12:00:00Z"), new Date("2026-04-20T12:00:00Z"));
  writeFileSync(collectionsPath, '[collections]\ncalproj = ["日曆專案"]\n');

  const context = await browser.newContext({ colorScheme: "dark" });
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await expect(async () => {
      await page.reload();
      await expandFolder(page, "日曆專案", 1000);
      await expect(page.locator('button.note[title="日曆專案/專案日誌.md"]')).toBeVisible({
        timeout: 1000,
      });
    }).toPass({ timeout: 20_000 });

    // 切到 2026 年 4 月
    const activeDay = page.locator('[data-testid="cal-grid"] button[tabindex="0"]');
    await activeDay.focus();
    for (let i = 0; i < 24; i++) {
      const title = await page.getByTestId("cal-title").textContent();
      const match = title?.match(/^(\d+)年(\d+)月$/);
      if (!match) break;
      const currentYM = Number(match[1]) * 12 + Number(match[2]);
      const targetYM = 2026 * 12 + 4;
      if (currentYM === targetYM) break;
      await page.keyboard.press(currentYM > targetYM ? "PageUp" : "PageDown");
    }
    await expect(page.getByTestId("cal-title")).toHaveText("2026年4月");

    // 全部筆記範圍：4/10 與 4/20 都有標記
    await expect(page.getByTestId("cal-day-2026-04-10")).toHaveClass(/has-notes/);
    await expect(page.getByTestId("cal-day-2026-04-20")).toHaveClass(/has-notes/);

    // 切換專案範圍後，4/20 標記消失、4/10 保留
    await page.getByTestId("scope-select").selectOption("project:calproj");
    await expect(page.getByTestId("cal-day-2026-04-10")).toHaveClass(/has-notes/);
    await expect(page.getByTestId("cal-day-2026-04-20")).not.toHaveClass(/has-notes/);

    // 還原為全部
    await page.getByTestId("scope-select").selectOption("all");

    // 窄視窗（390px）深色模式下無水平捲動且可點擊月曆
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByTestId("toggle-sidebar").click();
    await expect(page.getByTestId("calendar")).toBeVisible();
    const overflow = await page.evaluate(() => ({
      docScroll: document.documentElement.scrollWidth,
      winInner: window.innerWidth,
      calScroll: document.querySelector("[data-testid=calendar]")!.scrollWidth,
      calClient: document.querySelector("[data-testid=calendar]")!.clientWidth,
    }));
    expect(overflow.docScroll).toBeLessThanOrEqual(overflow.winInner);
    expect(overflow.calScroll).toBeLessThanOrEqual(overflow.calClient);

    // 日期畫面的專案範圍：只列 4/10 修改的專案筆記，不列 4/20 的其他資料夾筆記
    await page.getByTestId("cal-day-2026-04-10").click();
    await expect(page.getByTestId("dayview-title")).toHaveText("2026-04-10（五）");
    await expect(page.getByTestId("dayview-notes")).toContainText("專案日誌");
    await expect(page.getByTestId("dayview-notes")).not.toContainText("別的日誌");
    const dayOverflow = await page.evaluate(() => ({
      doc: document.documentElement.scrollWidth,
      win: window.innerWidth,
    }));
    expect(dayOverflow.doc).toBeLessThanOrEqual(dayOverflow.win);
    await page.getByTestId("dayview-home").click();
    await expect(page.getByTestId("dayview")).toHaveCount(0);
  } finally {
    await context.close();
    rmSync(collectionsPath, { force: true });
    rmSync(join(vault, "日曆專案"), { recursive: true, force: true });
    rmSync(join(vault, "其他資料夾"), { recursive: true, force: true });
  }
});
