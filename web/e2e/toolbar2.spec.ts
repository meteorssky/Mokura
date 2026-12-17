// 文件列（DL-102 第二步）：沒開文件時文件功能不顯示；開文件後「⋯」選單三項可用、
// 鍵盤操作，以及 1280x800／390x844 深淺色截圖（output/ui/toolbar2/）。
import { expect, test, type Page } from "@playwright/test";
import { mkdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const shotDir = join(repoRoot, "output", "ui", "toolbar2");

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

/** 開啟文件列「⋯」選單 */
async function openDocMenu(page: Page) {
  await page.getByTestId("doc-more").click();
  await expect(page.getByTestId("toolbar-doc-menu")).toBeVisible();
}

/** 建立並開啟一篇筆記 */
async function createAndOpen(page: Page, path: string) {
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill(path);
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText(path);
}

const DOC_FEATURES = ["save", "history", "view-edit", "view-split", "view-preview", "doc-more"] as const;

test("沒開文件時看不到文件功能；開文件後文件列出現且順序正確", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);

  // 頂列只有全域功能：側欄切換、品牌、快速開啟、新增、更多
  const toolbar = page.locator(".toolbar");
  for (const testid of ["toggle-sidebar", "go-home", "quick-open", "new", "more"]) {
    await expect(toolbar.getByTestId(testid)).toBeVisible();
  }
  for (const testid of ["save", "history", "view-edit", "view-split", "view-preview", "doc-more", "move", "delete"]) {
    await expect(toolbar.getByTestId(testid)).toHaveCount(0);
  }

  // 沒開文件：文件列與文件功能都不顯示
  await expect(page.getByTestId("doc-bar")).toBeHidden();
  for (const testid of DOC_FEATURES) {
    await expect(page.getByTestId(testid)).toBeHidden();
  }

  // 開文件後文件列出現，內容依序：路徑與狀態、檢視模式、儲存、歷程、「⋯」
  await createAndOpen(page, "文件列測試.md");
  await expect(page.getByTestId("doc-bar")).toBeVisible();
  for (const testid of DOC_FEATURES) {
    await expect(page.getByTestId(testid)).toBeVisible();
  }
  const order = await page
    .getByTestId("doc-bar")
    .evaluate((bar) => Array.from(bar.querySelectorAll("[data-testid]"), (el) => el.getAttribute("data-testid")));
  expect(order).toEqual(["where", "state", "view-edit", "view-split", "view-preview", "save", "history", "doc-more"]);

  // 回首頁關掉文件後，文件功能一樣不顯示
  await page.getByTestId("go-home").click();
  await expect(page.getByTestId("doc-bar")).toBeHidden();
  for (const testid of DOC_FEATURES) {
    await expect(page.getByTestId(testid)).toBeHidden();
  }
});

test("開文件後「⋯」選單三項可用：改名／移動、分享此文件、刪除", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);
  await createAndOpen(page, "文件選單測試.md");

  await openDocMenu(page);
  const menu = page.getByTestId("toolbar-doc-menu");
  await expect(menu).toHaveAttribute("role", "menu");
  await expect(menu.locator("button")).toHaveCount(3);
  await expect(menu.getByTestId("move")).toBeVisible();
  await expect(menu.getByTestId("share-note")).toBeVisible();
  await expect(menu.getByTestId("delete")).toBeVisible();

  // 改名／移動：開啟現有的改名對話框，取消後筆記不變
  await menu.getByTestId("move").click();
  await expect(menu).toBeHidden();
  await expect(page.getByTestId("ask-input")).toHaveValue("文件選單測試.md");
  await page.getByTestId("choice-cancel").click();
  await expect(page.getByTestId("where")).toHaveText("文件選單測試.md");

  // 分享此文件：開啟現有的分享面板，可以直接分享這一篇
  await openDocMenu(page);
  await menu.getByTestId("share-note").click();
  await expect(menu).toBeHidden();
  const panel = page.getByTestId("side-panel");
  await expect(panel).toBeVisible();
  await expect(panel).toContainText("分享連結");
  await expect(page.getByTestId("share-create")).toContainText("分享「文件選單測試.md」");
  await page.getByTestId("choice-close").click();

  // 刪除：取消後筆記還在；確認後刪除並回首頁
  await openDocMenu(page);
  await menu.getByTestId("delete").click();
  await expect(menu).toBeHidden();
  const dialog = page.getByTestId("dialog");
  await expect(dialog).toContainText("刪除 文件選單測試.md？");
  await dialog.getByTestId("choice-cancel").click();
  await expect(dialog).toHaveCount(0);
  await expect(page.getByTestId("where")).toHaveText("文件選單測試.md");

  await openDocMenu(page);
  await menu.getByTestId("delete").click();
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
  await expect(page.getByTestId("doc-bar")).toBeHidden();
});

test("文件「⋯」選單鍵盤操作：方向鍵、Esc 關閉且焦點回到按鈕、Tab 與點外面關閉", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);
  await createAndOpen(page, "鍵盤測試.md");

  const docMore = page.getByTestId("doc-more");
  const menu = page.getByTestId("toolbar-doc-menu");

  await docMore.click();
  await expect(docMore).toHaveAttribute("aria-expanded", "true");
  // 開啟後焦點在第一個項目；上下方向鍵可在項目間移動
  await expect(menu.getByTestId("move")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByTestId("share-note")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByTestId("delete")).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(menu.getByTestId("share-note")).toBeFocused();

  // Esc 關閉且焦點回到按鈕
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(docMore).toHaveAttribute("aria-expanded", "false");
  await expect(docMore).toBeFocused();

  // Tab 關閉
  await docMore.click();
  await expect(menu).toBeVisible();
  await page.keyboard.press("Tab");
  await expect(menu).toBeHidden();

  // 點外面關閉，筆記仍開啟
  await docMore.click();
  await expect(menu).toBeVisible();
  await page.locator(".panes").click({ position: { x: 400, y: 300 } });
  await expect(menu).toBeHidden();
  await expect(page.getByTestId("where")).toHaveText("鍵盤測試.md");

  // 兩個選單互斥：文件選單開時點「更多」，文件選單關閉、「更多」選單開啟
  await docMore.click();
  await expect(menu).toBeVisible();
  await page.getByTestId("more").click();
  await expect(menu).toBeHidden();
  await expect(page.getByTestId("toolbar-more-menu")).toBeVisible();
  await page.keyboard.press("Escape");
});

test("截圖：1280x800 與 390x844、深淺色、沒開文件與開文件", async ({ browser }) => {
  mkdirSync(shotDir, { recursive: true });

  const shoot = async (
    scheme: "light" | "dark",
    width: number,
    height: number,
    withNote: boolean,
    name: string,
  ) => {
    const context = await browser.newContext({ colorScheme: scheme });
    const page = await context.newPage();
    try {
      await page.setViewportSize({ width, height });
      await login(page);
      if (withNote) {
        await createAndOpen(page, "文件列截圖.md");
        const editor = page.getByRole("textbox", { name: "筆記內容" });
        await editor.click();
        await page.keyboard.insertText(
          "# 文件列截圖\n\n這是一段測試內容，用於檢查文件列在各種寬度與深淺色下的版面。\n\n- 左邊是路徑與狀態\n- 右邊是檢視模式、儲存、歷程與「⋯」選單\n",
        );
        await page.keyboard.press("Control+s");
        await expect(page.getByTestId("state")).toContainText("已儲存");
        // 等預覽渲染與版面穩定
        await expect(page.frameLocator("[data-testid=preview]").locator("h1")).toHaveText("文件列截圖");
        await page.waitForTimeout(300);
      }
      await page.screenshot({ path: join(shotDir, name) });
      if (withNote) {
        // 清掉測試筆記，不影響其他測試
        await openDocMenu(page);
        await page.getByTestId("toolbar-doc-menu").getByTestId("delete").click();
        await page.getByTestId("choice-ok").click();
        await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
      }
    } finally {
      await context.close();
    }
  };

  await shoot("light", 1280, 800, false, "wide-light-no-note.png");
  await shoot("light", 1280, 800, true, "wide-light-note.png");
  await shoot("dark", 1280, 800, false, "wide-dark-no-note.png");
  await shoot("dark", 1280, 800, true, "wide-dark-note.png");
  await shoot("light", 390, 844, false, "narrow-light-no-note.png");
  await shoot("light", 390, 844, true, "narrow-light-note.png");
  await shoot("dark", 390, 844, false, "narrow-dark-no-note.png");
  await shoot("dark", 390, 844, true, "narrow-dark-note.png");
});