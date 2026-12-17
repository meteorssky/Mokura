// W20、DL-109：左側清單資料夾預設收合；開啟筆記（含深連結）與新增筆記、目錄時展開到該項目；
// 展開狀態只在本次頁面內保留；「全部展開／收合」第一次按是全部展開。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");
const FIXTURE_DIRS = ["收合測試", "新增展開", "新增旁邊", "全展甲", "全展乙"];

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

const summaryOf = (page: Page, folder: string) =>
  page.locator(`summary.tree-folder[data-folder="${folder}"]`);

const folderOpen = (page: Page, folder: string) =>
  summaryOf(page, folder).evaluate((s) => (s.parentElement as HTMLDetailsElement).open);

function writeFixture(rel: string, body = "# 測試\n") {
  const full = join(vault, rel);
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, body);
}

test.beforeEach(() => {
  for (const dir of FIXTURE_DIRS) rmSync(join(vault, dir), { recursive: true, force: true });
});

test.afterEach(() => {
  for (const dir of FIXTURE_DIRS) rmSync(join(vault, dir), { recursive: true, force: true });
});

test("DL-109：資料夾預設收合；開啟深層筆記（深連結）時展開上層；重新整理後回到收合", async ({
  browser,
}) => {
  writeFixture("收合測試/同層.md");
  writeFixture("收合測試/第一層/第二層/深筆記.md");
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    // 等服務端索引完成（筆記清單出現在 DOM 中）
    await expect(async () => {
      await page.reload();
      await expect(page.locator('button.note[title="收合測試/同層.md"]')).toHaveCount(1, {
        timeout: 1000,
      });
      await expect(
        page.locator('button.note[title="收合測試/第一層/第二層/深筆記.md"]'),
      ).toHaveCount(1, { timeout: 1000 });
    }).toPass({ timeout: 20_000 });

    // 預設全部收合：看得到資料夾，裡面的筆記在收合的資料夾中不可見
    await expect(summaryOf(page, "收合測試")).toBeVisible();
    await expect.poll(() => folderOpen(page, "收合測試")).toBe(false);
    await expect(page.locator('button.note[title="收合測試/同層.md"]')).toBeHidden();

    // 深連結開啟第二層的筆記（查詢字串讓瀏覽器整頁重新載入）：上層三個資料夾都展開，目前這篇看得到
    const deep = "收合測試/第一層/第二層/深筆記.md";
    await page.goto(`/?deep=1#/${encodeURIComponent(deep)}`);
    await expect(page.getByTestId("where")).toHaveText(deep);
    await expect.poll(() => folderOpen(page, "收合測試")).toBe(true);
    await expect.poll(() => folderOpen(page, "收合測試/第一層")).toBe(true);
    await expect.poll(() => folderOpen(page, "收合測試/第一層/第二層")).toBe(true);
    await expect(page.locator(`button.note.current[title="${deep}"]`)).toBeVisible();

    // 手動收合後，展開狀態在本次頁面內保留（切換到其他筆記不被改寫）
    await summaryOf(page, "收合測試/第一層").click();
    await expect.poll(() => folderOpen(page, "收合測試/第一層")).toBe(false);
    await page.locator('button.note[title="收合測試/同層.md"]').click();
    await expect(page.getByTestId("where")).toHaveText("收合測試/同層.md");
    await expect.poll(() => folderOpen(page, "收合測試/第一層")).toBe(false);
    await expect.poll(() => folderOpen(page, "收合測試/第一層/第二層")).toBe(true);

    // 重新整理後回到預設收合（展開狀態不寫入任何儲存）
    await page.goto("/");
    await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
    await expect(summaryOf(page, "收合測試")).toBeVisible();
    await expect.poll(() => folderOpen(page, "收合測試")).toBe(false);
    await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
    await expect(page.locator('button.note[title="收合測試/同層.md"]')).toBeHidden();
  } finally {
    await context.close();
  }
});

test("DL-109：新增筆記與新增目錄後展開到該項目，其他資料夾維持收合", async ({ browser }) => {
  writeFixture("新增旁邊/旁邊筆記.md");
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await expect(async () => {
      await page.reload();
      await expect(page.locator('button.note[title="新增旁邊/旁邊筆記.md"]')).toHaveCount(1, {
        timeout: 1000,
      });
    }).toPass({ timeout: 20_000 });
    await expect.poll(() => folderOpen(page, "新增旁邊")).toBe(false);

    // 透過「新增」選單建立深層筆記：通往它的資料夾展開，並開啟該筆記
    const notePath = "新增展開/子夾/新筆記.md";
    await page.getByTestId("new").click();
    await page.getByTestId("new-menu").getByTestId("menu-new-note").click();
    await page.getByTestId("ask-input").fill(notePath);
    await page.getByTestId("choice-ok").click();
    await expect(page.getByTestId("where")).toHaveText(notePath);
    await expect.poll(() => folderOpen(page, "新增展開")).toBe(true);
    await expect.poll(() => folderOpen(page, "新增展開/子夾")).toBe(true);
    await expect(page.locator(`button.note.current[title="${notePath}"]`)).toBeVisible();
    await expect.poll(() => folderOpen(page, "新增旁邊")).toBe(false);

    // 新增目錄後展開到該目錄
    await page.getByTestId("new").click();
    await page.getByTestId("new-menu").getByTestId("menu-new-folder").click();
    await page.getByTestId("ask-input").fill("新增展開/另一夾/深");
    await page.getByTestId("choice-ok").click();
    await expect(summaryOf(page, "新增展開/另一夾/深")).toBeVisible();
    await expect.poll(() => folderOpen(page, "新增展開/另一夾")).toBe(true);
    await expect.poll(() => folderOpen(page, "新增展開/另一夾/深")).toBe(true);
    await expect.poll(() => folderOpen(page, "新增旁邊")).toBe(false);
  } finally {
    await context.close();
  }
});

test("DL-109：「全部展開／收合」第一次按是全部展開，再按全部收合", async ({ browser }) => {
  writeFixture("全展甲/a.md");
  writeFixture("全展甲/子/b.md");
  writeFixture("全展乙/c.md");
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);
    await expect(async () => {
      await page.reload();
      await expect(page.locator('button.note[title="全展甲/子/b.md"]')).toHaveCount(1, {
        timeout: 1000,
      });
      await expect(page.locator('button.note[title="全展乙/c.md"]')).toHaveCount(1, {
        timeout: 1000,
      });
    }).toPass({ timeout: 20_000 });
    const all = ["全展甲", "全展甲/子", "全展乙"];
    await expect.poll(() => folderOpen(page, "全展甲")).toBe(false);
    await expect.poll(() => folderOpen(page, "全展乙")).toBe(false);

    // 第一次：全部展開（含深一層的資料夾）
    await page.getByTestId("toggle-folders").click();
    for (const folder of all) await expect.poll(() => folderOpen(page, folder)).toBe(true);
    await expect(page.locator('button.note[title="全展甲/子/b.md"]')).toBeVisible();

    // 第二次：全部收合
    await page.getByTestId("toggle-folders").click();
    for (const folder of all) await expect.poll(() => folderOpen(page, folder)).toBe(false);

    // 只展開一個資料夾時，下一次按鈕會全部收合（沿用原本規則）
    await summaryOf(page, "全展乙").click();
    await expect.poll(() => folderOpen(page, "全展乙")).toBe(true);
    await page.getByTestId("toggle-folders").click();
    for (const folder of all) await expect.poll(() => folderOpen(page, folder)).toBe(false);
    await page.getByTestId("toggle-folders").click();
    for (const folder of all) await expect.poll(() => folderOpen(page, folder)).toBe(true);
  } finally {
    await context.close();
  }
});
