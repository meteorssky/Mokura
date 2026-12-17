// 歷程模態對話框、移除側欄搜尋框（手機快速開啟）、工具列／手機選單／命令面板按鈕狀態。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");
const shotDir = join(repoRoot, "output", "ui", "history");

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

async function assertNoHorizontalOverflow(page: Page) {
  const overflow = await page.evaluate(() => ({
    scrollWidth: document.documentElement.scrollWidth,
    innerWidth: window.innerWidth,
  }));
  expect(overflow.scrollWidth).toBeLessThanOrEqual(overflow.innerWidth);
}

/** 開啟頂列「更多」選單（DL-102 第一步） */
async function openMoreMenu(page: Page) {
  await page.getByTestId("more").click();
  await expect(page.getByTestId("toolbar-more-menu")).toBeVisible();
}

/** 開啟文件列「⋯」選單（DL-102 第二步） */
async function openDocMenu(page: Page) {
  await page.getByTestId("doc-more").click();
  await expect(page.getByTestId("toolbar-doc-menu")).toBeVisible();
}

test("歷程對話框：尺寸並排與捲動、版本檢視與差異、疊層還原、草稿保護、焦點鎖定與還原、窄視窗、深淺色與截圖", async ({
  page,
}) => {
  mkdirSync(shotDir, { recursive: true });
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("歷程測試.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("歷程測試.md");

  const editor = page.getByRole("textbox", { name: "筆記內容" });
  const longBody = Array.from({ length: 45 }, (_, i) => `第 ${i + 1} 行：歷程檢視捲動測試內容`).join("\n");

  // 建立多筆版本讓清單與內容區皆可各自捲動
  for (let i = 1; i <= 8; i++) {
    await editor.click();
    await page.keyboard.press("Control+a");
    await page.keyboard.insertText(`# 版本 ${i}\n\n${longBody}\n\n版本結尾 ${i}`);
    await page.keyboard.press("Control+s");
    await expect(page.getByTestId("state")).toContainText("已儲存");
  }

  // 透過鍵盤觸發「歷程」按鈕以驗證關閉後焦點還原
  const historyBtn = page.getByTestId("history");
  await historyBtn.focus();
  await page.keyboard.press("Enter");

  const dialog = page.getByTestId("history-dialog");
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId("history-title")).toHaveText("歷程：歷程測試.md");
  await expect(page.getByTestId("versions").locator("li")).toHaveCount(9);

  // 大尺寸約 min(1100px, 95vw) × 85vh，且清單與詳細區左右並排
  const dialogBox = await dialog.boundingBox();
  expect(dialogBox).not.toBeNull();
  expect(dialogBox!.width).toBeGreaterThanOrEqual(1050);
  expect(dialogBox!.width).toBeLessThanOrEqual(1120);
  expect(dialogBox!.height).toBeGreaterThanOrEqual(730);
  expect(dialogBox!.height).toBeLessThanOrEqual(800);

  const listPane = page.getByTestId("history-list-pane");
  const detailPane = page.getByTestId("history-detail");
  const listBox = await listPane.boundingBox();
  const detailBox = await detailPane.boundingBox();
  expect(listBox).not.toBeNull();
  expect(detailBox).not.toBeNull();
  expect(listBox!.x + listBox!.width).toBeLessThanOrEqual(detailBox!.x + 2);
  expect(Math.abs(listBox!.y - detailBox!.y)).toBeLessThan(10);

  // 各自獨立捲動：版本清單捲動不影響詳細區
  const listScrollable = await listPane.evaluate((el) => el.scrollHeight > el.clientHeight);
  expect(listScrollable).toBe(true);
  await listPane.evaluate((el) => {
    el.scrollTop = 120;
  });
  expect(await detailPane.evaluate((el) => el.scrollTop)).toBe(0);

  // 切換到較舊版本，驗證「差異比較」與「版本內容」兩種檢視模式
  await page.getByTestId("versions").locator("li").nth(3).getByRole("button", { name: "比較" }).click();
  await expect(dialog.locator(".diff .cm-editor").first()).toBeVisible();
  await expect(dialog).toContainText("版本 5");

  // 寬視窗截圖
  await page.screenshot({ path: join(shotDir, "history-wide.png") });

  await page.getByTestId("history-mode-content").click();
  await expect(dialog.locator(".history-version-view .cm-editor")).toBeVisible();
  await expect(dialog).toContainText("版本 5");
  await page.getByTestId("history-mode-diff").click();
  await expect(dialog.locator(".diff .cm-editor").first()).toBeVisible();

  // 深色模式可讀性（即時切換媒體偏好）
  await page.emulateMedia({ colorScheme: "dark" });
  const darkDiffBg = await dialog
    .locator(".diff .cm-editor")
    .first()
    .evaluate((el) => getComputedStyle(el).backgroundColor);
  const darkRgb = darkDiffBg.match(/\d+/g)?.map(Number) ?? [255, 255, 255];
  expect((darkRgb[0]! + darkRgb[1]! + darkRgb[2]!) / 3).toBeLessThan(80);
  await page.emulateMedia({ colorScheme: "light" });

  // 焦點鎖定於對話框內（Tab / Shift+Tab 不跑出框外）
  for (let i = 0; i < 6; i++) {
    await page.keyboard.press("Tab");
    const inside = await dialog.evaluate((el) => el.contains(document.activeElement));
    expect(inside).toBe(true);
  }
  await page.keyboard.press("Shift+Tab");
  expect(await dialog.evaluate((el) => el.contains(document.activeElement))).toBe(true);

  // 還原確認框疊在上層且可用；取消後維持在歷程對話框
  await page.getByTestId("versions").locator("li").nth(3).getByRole("button", { name: "還原" }).click();
  const confirmDialog = page.getByTestId("dialog");
  await expect(confirmDialog).toBeVisible();
  await expect(confirmDialog).toContainText("還原這個版本？");
  await confirmDialog.getByTestId("choice-cancel").click();
  await expect(confirmDialog).toHaveCount(0);
  await expect(dialog).toBeVisible();

  // Esc 關閉對話框並將焦點還原到歷程按鈕
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(historyBtn).toBeFocused();

  // 關閉鈕也能關閉並還原焦點
  await page.keyboard.press("Enter");
  await expect(dialog).toBeVisible();
  await page.getByTestId("history-close").click();
  await expect(dialog).toHaveCount(0);
  await expect(historyBtn).toBeFocused();

  // 窄視窗（390x844）：改為上下排列／整頁，無水平溢出，並截圖
  await page.setViewportSize({ width: 390, height: 844 });
  await historyBtn.click();
  await expect(dialog).toBeVisible();
  await assertNoHorizontalOverflow(page);

  const narrowListBox = await listPane.boundingBox();
  const narrowDetailBox = await detailPane.boundingBox();
  expect(narrowListBox).not.toBeNull();
  expect(narrowDetailBox).not.toBeNull();
  expect(narrowListBox!.y + narrowListBox!.height).toBeLessThanOrEqual(narrowDetailBox!.y + 2);
  await page.getByTestId("versions").locator("li").nth(3).getByRole("button", { name: "比較" }).click();
  await expect(dialog.locator(".diff .cm-editor").first()).toBeVisible();
  await expect(dialog.locator(".diff .cm-line").first()).toBeVisible();
  const narrowDiffBox = await dialog.locator(".diff .cm-editor").first().boundingBox();
  expect(narrowDiffBox).not.toBeNull();
  expect(narrowDiffBox!.height).toBeGreaterThan(50);
  await expect(dialog).toContainText("版本 5");
  const narrowDiffWrapBox = await dialog.locator(".diff").boundingBox();
  const narrowFirstLineBox = await dialog.locator(".diff .cm-line").first().boundingBox();
  expect(narrowDiffWrapBox).not.toBeNull();
  expect(narrowFirstLineBox).not.toBeNull();
  expect(narrowFirstLineBox!.y - narrowDiffWrapBox!.y).toBeLessThan(100);
  await page.screenshot({ path: join(shotDir, "history-narrow.png") });

  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);

  // 回到寬視窗驗證「未儲存草稿保護」：編輯後不儲存，開歷程可見草稿提示與即時比對，還原不覆蓋草稿
  await page.setViewportSize({ width: 1440, height: 900 });
  await editor.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.insertText("\n尚未儲存的草稿段落");
  await expect(page.getByTestId("state")).toContainText("未儲存");

  await historyBtn.click();
  await expect(page.getByTestId("history-draft-banner")).toBeVisible();
  await expect(dialog).toContainText("尚未儲存的草稿段落");

  await page.getByTestId("versions").locator("li").nth(5).getByRole("button", { name: "還原" }).click();
  await expect(page.getByTestId("dialog")).toContainText("保留在本機草稿中");
  await page.getByTestId("dialog").getByTestId("choice-ok").click();
  await expect(dialog).toHaveCount(0);

  // 伺服器已還原到版本 3，同時編輯器與草稿完整保留未儲存的修改
  await expect(page.getByTestId("message")).toContainText("已還原");
  expect(readFileSync(join(vault, "歷程測試.md"), "utf8")).toContain("版本 3");
  await expect(editor).toContainText("尚未儲存的草稿段落");
  await expect(page.getByTestId("state")).toContainText("版本衝突");
});

test("移除左側搜尋框，窄視窗與手機仍可叫出快速開啟並全文搜尋", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  // 左側欄搜尋框與舊樣式已移除
  await expect(page.locator(".search-box")).toHaveCount(0);
  await expect(page.locator(".search-trigger")).toHaveCount(0);
  await expect(page.getByTestId("search")).toHaveCount(0);

  // 建立可供全文搜尋的筆記
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("手機搜尋標的.md");
  await page.keyboard.press("Enter");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("行動端全文搜尋獨有詞彙九九");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  // 回到首頁並切換到 390px 手機版
  await page.getByTestId("go-home").click();
  await page.setViewportSize({ width: 390, height: 844 });
  await assertNoHorizontalOverflow(page);

  const quickOpen = page.getByTestId("quick-open");
  await expect(quickOpen).toBeVisible();
  await quickOpen.click();

  const palette = page.getByTestId("palette");
  await expect(palette).toBeVisible();
  await page.getByTestId("palette-input").fill("行動端全文搜尋獨有詞彙九九");
  await expect(page.getByTestId("palette-group-content")).toBeVisible();
  await page.getByTestId("palette-list").getByRole("option", { name: /手機搜尋標的/ }).click();
  await expect(palette).toHaveCount(0);
  await expect(page.getByTestId("where")).toHaveText("手機搜尋標的.md");
});

test("工具列、手機選單與命令面板按鈕狀態（未開啟文件 vs 開啟文件）", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  // --- 狀態一：沒有開啟文件 ---
  await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
  const save = page.getByTestId("save");
  const move = page.getByTestId("move");
  const del = page.getByTestId("delete");
  const historyBtn = page.getByTestId("history");
  const shares = page.getByTestId("shares");
  const proposals = page.getByTestId("show-proposals");
  const deleted = page.getByTestId("deleted");

  // 沒開文件時文件功能不顯示（DL-102 第二步，取代舊的停用狀態）
  await expect(page.getByTestId("doc-bar")).toBeHidden();
  for (const btn of [save, move, del, historyBtn]) {
    await expect(btn).toBeHidden();
  }
  for (const btn of [shares, proposals, deleted]) {
    await expect(btn).toBeEnabled();
  }

  // 命令面板同規則
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill(">");
  const paletteList = page.getByTestId("palette-list");
  for (const label of ["儲存目前筆記", "改名／移動筆記", "刪除筆記", "查看筆記歷程"]) {
    await expect(paletteList.getByRole("option", { name: new RegExp(label) })).toBeDisabled();
  }
  for (const label of ["管理分享連結", "檢視 agent 提案", "最近刪除的筆記"]) {
    await expect(paletteList.getByRole("option", { name: new RegExp(label) })).toBeEnabled();
  }
  await page.keyboard.press("Escape");

  // 手機也一樣：文件功能不顯示，也不在「更多」選單裡
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByTestId("doc-bar")).toBeHidden();
  await openMoreMenu(page);
  const moreMenu = page.getByTestId("toolbar-more-menu");
  await expect(moreMenu.getByTestId("more-menu-doc")).toHaveCount(0);
  for (const testid of ["save", "move", "delete", "history"]) {
    await expect(moreMenu.getByTestId(testid)).toHaveCount(0);
  }
  for (const btn of [shares, proposals, deleted]) {
    await expect(btn).toBeEnabled();
  }
  await expect(moreMenu.locator("button")).toHaveCount(7);
  await page.keyboard.press("Escape");

  // --- 狀態二：開啟文件後 ---
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("按鈕狀態測試.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("按鈕狀態測試.md");

  // 開啟後文件列出現；改名與刪除在「⋯」選單裡可用，歷程是文件列按鈕
  await expect(page.getByTestId("doc-bar")).toBeVisible();
  for (const btn of [historyBtn, shares, proposals, deleted]) {
    await expect(btn).toBeEnabled();
  }
  await openDocMenu(page);
  for (const btn of [move, del]) {
    await expect(btn).toBeEnabled();
  }
  await page.keyboard.press("Escape");
  // 儲存有未儲存修改後啟用
  await expect(save).toBeDisabled();

  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("新內容");
  await expect(save).toBeEnabled();

  // 命令面板同規則
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill(">");
  for (const label of [
    "儲存目前筆記",
    "改名／移動筆記",
    "刪除筆記",
    "查看筆記歷程",
    "管理分享連結",
    "檢視 agent 提案",
    "最近刪除的筆記",
  ]) {
    await expect(paletteList.getByRole("option", { name: new RegExp(label) })).toBeEnabled();
  }
  await page.keyboard.press("Escape");

  // 手機：文件列仍在且可用；「更多」選單一樣沒有文件項目
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.getByTestId("doc-bar")).toBeVisible();
  await expect(save).toBeEnabled();
  await expect(historyBtn).toBeEnabled();
  await openMoreMenu(page);
  await expect(moreMenu.getByTestId("more-menu-doc")).toHaveCount(0);
  for (const testid of ["save", "move", "delete", "history"]) {
    await expect(moreMenu.getByTestId(testid)).toHaveCount(0);
  }
  for (const btn of [shares, proposals, deleted]) {
    await expect(btn).toBeEnabled();
  }
  await expect(moreMenu.locator("button")).toHaveCount(7);
});
