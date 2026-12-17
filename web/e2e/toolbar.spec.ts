// 頂列「更多」選單（DL-102 第一步）與文件列分層（第二步）：
// 開啟、七個項目、Esc 關閉、鍵盤與窄視窗行為；窄視窗不再把文件功能搬進「更多」。
import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

const MORE_ITEMS = [
  "show-proposals",
  "shares",
  "deleted",
  "theme-toggle",
  "settings-btn",
  "shortcuts-btn",
  "logout",
] as const;

test("頂列「更多」選單：開啟後看得到七個項目，Esc 關閉且焦點回到「更多」", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);

  const more = page.getByTestId("more");
  await expect(more).toBeVisible();
  await expect(more).toHaveAttribute("aria-haspopup", "menu");
  await expect(more).toHaveAttribute("aria-expanded", "false");

  // 舊的手機更多按鈕不再存在，任何寬度都只有一個「更多」
  await expect(page.getByTestId("mobile-menu-toggle")).toHaveCount(0);

  await more.click();
  await expect(more).toHaveAttribute("aria-expanded", "true");
  const menu = page.getByTestId("toolbar-more-menu");
  await expect(menu).toBeVisible();
  await expect(menu).toHaveAttribute("role", "menu");

  for (const testid of MORE_ITEMS) {
    await expect(menu.getByTestId(testid)).toBeVisible();
  }
  await expect(menu.locator("button")).toHaveCount(7);
  // 三組之間有兩條可見分隔線；文件操作已不在選單裡（DL-102 第二步）
  await expect(menu.locator(".more-menu-sep:visible")).toHaveCount(2);
  await expect(menu.getByTestId("more-menu-doc")).toHaveCount(0);

  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(more).toHaveAttribute("aria-expanded", "false");
  await expect(more).toBeFocused();

  // 再點一次「更多」會重新開啟；再點「更多」本身則關閉
  await more.click();
  await expect(menu).toBeVisible();
  await more.click();
  await expect(menu).toBeHidden();
});

test("頂列「更多」選單：方向鍵移動、主題切換不關閉、點項目與點外面會關閉", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);

  const more = page.getByTestId("more");
  const menu = page.getByTestId("toolbar-more-menu");

  await more.click();
  await expect(menu).toBeVisible();
  // 開啟後焦點在第一個項目；上下方向鍵可在項目間移動
  await expect(menu.getByTestId("show-proposals")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByTestId("shares")).toBeFocused();
  await page.keyboard.press("ArrowUp");
  await expect(menu.getByTestId("show-proposals")).toBeFocused();

  // 主題切換是例外：按了不關閉選單，可以連續按
  await menu.getByTestId("theme-toggle").focus();
  const prefBefore = await menu.getByTestId("theme-toggle").getAttribute("data-pref");
  await menu.getByTestId("theme-toggle").click();
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("theme-toggle")).not.toHaveAttribute("data-pref", prefBefore!);
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();

  // 點項目後關閉選單（分享會開啟側面板）
  await more.click();
  await menu.getByTestId("shares").click();
  await expect(menu).toBeHidden();
  await expect(page.getByTestId("side-panel")).toBeVisible();
  await page.getByTestId("choice-close").click();

  // 點外面也會關閉選單
  await more.click();
  await expect(menu).toBeVisible();
  await page.getByTestId("go-home").click({ position: { x: 5, y: 5 } });
  await expect(menu).toBeHidden();
});

test("窄視窗：只有一個「更多」按鈕，選單只有七個全域項目；沒開文件時文件列不顯示", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await login(page);

  const more = page.getByTestId("more");
  await expect(more).toBeVisible();
  await expect(page.getByTestId("mobile-menu-toggle")).toHaveCount(0);
  // 頂列只剩一個「更多」圖示按鈕
  await expect(more.locator(".btn-label")).toBeHidden();

  // 沒開文件：文件列不顯示，文件功能也不搬進「更多」（DL-102 第二步）
  await expect(page.getByTestId("doc-bar")).toBeHidden();

  await more.click();
  const menu = page.getByTestId("toolbar-more-menu");
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("more-menu-doc")).toHaveCount(0);
  for (const testid of MORE_ITEMS) {
    await expect(menu.getByTestId(testid)).toBeVisible();
  }
  await expect(menu.locator("button")).toHaveCount(7);
  await expect(menu.locator(".more-menu-sep:visible")).toHaveCount(2);

  const overflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);

  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(more).toBeFocused();
});