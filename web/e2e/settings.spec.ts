// 設定頁：分類與網址（DL-115）、新增 token 對話框與一次性密鑰、撤銷前確認（#180）、版面寬窄。
import { expect, type Page, test } from "@playwright/test";

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

async function openSettings(page: Page) {
  await page.keyboard.press("Control+,");
  await expect(page.getByTestId("settings")).toBeVisible();
}

/** 在設定頁新增一個 token，回傳明文（只在對話框中讀取一次） */
async function issueToken(page: Page, label: string, kind: "user" | "agent", scope: "read" | "write") {
  await page.getByTestId("token-new").click();
  await expect(page.getByTestId("token-dialog")).toBeVisible();
  await page.getByTestId("token-label").fill(label);
  await page.getByTestId("token-kind").selectOption(kind);
  await page.getByTestId("token-scope").selectOption(scope);
  await page.getByTestId("token-issue").click();
  await expect(page.getByTestId("secret")).toContainText("mok_");
  const token = (await page.getByTestId("secret").textContent()) ?? "";
  await page.getByTestId("token-done").click();
  await expect(page.getByTestId("token-dialog")).toHaveCount(0);
  return token;
}

test("#180 撤銷 token 前確認：取消不撤銷，確認才撤銷，對話框含 token 標籤", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);
  await openSettings(page);

  const label = "cancel-check-token";
  await issueToken(page, label, "user", "read");
  await page.getByTestId("settings-close").click();
  await expect(page.getByTestId("settings")).toBeHidden();
  await openSettings(page);

  const row = page.getByTestId("token-active").locator("tr", { hasText: label });
  await expect(row).toContainText("有效");

  // 取消：對話框列出標籤，按取消後 token 仍有效
  await row.getByRole("button", { name: "撤銷" }).click();
  const dialog = page.getByTestId("dialog");
  await expect(dialog).toBeVisible();
  await expect(dialog).toContainText(label);
  await page.getByTestId("choice-cancel").click();
  await expect(dialog).toHaveCount(0);
  await expect(row).toContainText("有效");
  await expect(row).not.toContainText("已撤銷");

  // 確認：撤銷後移到已撤銷區，且不再有撤銷按鈕
  await row.getByRole("button", { name: "撤銷" }).click();
  await expect(dialog).toContainText(label);
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("token-active").locator("tr", { hasText: label })).toHaveCount(0);
  await page.getByTestId("token-revoked-summary").click();
  const revoked = page.getByTestId("token-revoked").locator("tr", { hasText: label });
  await expect(revoked).toContainText("已撤銷");
  await expect(revoked.getByRole("button", { name: "撤銷" })).toHaveCount(0);
});

test("DL-115 三個分類各有網址：重新整理與上一頁可用，關閉後回到設定頁之前", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 860 });
  await login(page);
  await openSettings(page);
  await expect(page).toHaveURL(/#\/settings\/api$/);
  await expect(page.getByTestId("settings-pane-api")).toBeVisible();

  await page.getByTestId("settings-nav-server").click();
  await expect(page).toHaveURL(/#\/settings\/server$/);
  await expect(page.getByTestId("settings-pane-server")).toBeVisible();
  await expect(page.getByTestId("settings-pane-api")).toBeHidden();

  // 重新整理仍停在伺服器分類
  await page.reload();
  await expect(page.getByTestId("settings-pane-server")).toBeVisible();
  await expect(page).toHaveURL(/#\/settings\/server$/);

  // 上一頁回到 API 分類
  await page.goBack();
  await expect(page.getByTestId("settings-pane-api")).toBeVisible();
  await expect(page.getByTestId("settings-pane-server")).toBeHidden();

  // 關閉後網址回到設定頁之前（沒有設定網址）
  await page.getByTestId("settings-close").click();
  await expect(page.getByTestId("settings")).toBeHidden();
  await expect(page).not.toHaveURL(/#\/settings/);
});

test("DL-115 直接輸入設定網址會開啟對應分類", async ({ page }) => {
  await page.goto("/#/settings/about");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("settings")).toBeVisible();
  await expect(page.getByTestId("settings-pane-about")).toBeVisible();
  await expect(page.getByTestId("settings-license")).toHaveText("MIT");
});

test("DL-115 寬視窗為左側分類、內容寬度上限 800px；窄視窗改為上方分頁且無水平捲動", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 860 });
  await login(page);
  await openSettings(page);
  const nav = page.getByTestId("settings-nav");
  const main = page.locator(".settings-main");
  const wide = await nav.boundingBox();
  const wideMain = await main.boundingBox();
  expect(wide && wideMain).toBeTruthy();
  expect(wide!.x).toBeLessThan(wideMain!.x);
  expect(wideMain!.width).toBeLessThanOrEqual(800.5);

  await page.setViewportSize({ width: 480, height: 800 });
  const narrowNav = await nav.boundingBox();
  const narrowMain = await main.boundingBox();
  expect(narrowNav!.y).toBeLessThan(narrowMain!.y);
  const overflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);
});

test("DL-115 新增 token：取消不建立；一次性密鑰關閉後從 DOM 與網址、本機儲存中消失", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 860 });
  await login(page);
  await openSettings(page);

  // 取消：不建立 token
  await page.getByTestId("token-new").click();
  await page.getByTestId("token-label").fill("cancel-me");
  await page.getByTestId("token-cancel").click();
  await expect(page.getByTestId("token-dialog")).toHaveCount(0);
  await expect(page.getByTestId("token-active")).not.toContainText("cancel-me");

  // 發行：密鑰只在對話框；Esc 關閉後從 DOM 清除，也不進入網址與本機儲存
  await page.getByTestId("token-new").click();
  await page.getByTestId("token-label").fill("secret-check");
  await page.getByTestId("token-issue").click();
  await expect(page.getByTestId("secret")).toContainText("mok_");
  const token = (await page.getByTestId("secret").textContent()) ?? "";
  expect(token).toMatch(/^mok_/);
  await expect(page.getByTestId("mcp-config")).toContainText(token);
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("token-dialog")).toHaveCount(0);
  await expect(page.getByTestId("secret")).toHaveCount(0);
  await expect(page.getByTestId("mcp-config")).toHaveCount(0);
  await expect(page.getByTestId("token-active")).toContainText("secret-check");
  await expect(page.locator("body")).not.toContainText(token);
  const leaked = await page.evaluate((value) => {
    const stores = [JSON.stringify({ ...localStorage }), JSON.stringify({ ...sessionStorage }), location.href];
    return stores.some((text) => text.includes(value));
  }, token);
  expect(leaked).toBe(false);
});
