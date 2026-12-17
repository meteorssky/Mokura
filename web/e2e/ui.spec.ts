// UI/UX 整合測試：三種寬度無水平捲動、深淺色、響應式抽屜與分隔線、鍵盤與指令面板、無對外請求。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expandFolder } from "./tree";

const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");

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

/** 開啟頂列「更多」選單（DL-102 第一步）；選單項目都收在裡面 */
async function openMoreMenu(page: Page) {
  await page.getByTestId("more").click();
  await expect(page.getByTestId("toolbar-more-menu")).toBeVisible();
}

/** 開啟文件列「⋯」選單（DL-102 第二步）；改名／移動、分享、刪除收在裡面 */
async function openDocMenu(page: Page) {
  await page.getByTestId("doc-more").click();
  await expect(page.getByTestId("toolbar-doc-menu")).toBeVisible();
}

test("UI-01：三種寬度（1440、1024、390）與深淺色無水平捲動且元件可操作", async ({ browser }) => {
  mkdirSync(join(vault, "測試夾"), { recursive: true });
  writeFileSync(
    join(vault, "測試夾", "長長長長長長長長長長的筆記標題測試檔案名稱溢位處理.md"),
    "# 測試標題\n\n這是一段測試內容，包含一段很長的無空白字元網址 https://example.invalid/very/long/path/that/should/wrap/properly\n\n| 欄一 | 欄二 | 欄三 | 欄四 |\n| --- | --- | --- | --- |\n| 內容一 | 內容二 | 內容三 | 內容四 |\n",
  );

  for (const scheme of ["light", "dark"] as const) {
    const outside: string[] = [];
    const context = await browser.newContext({ colorScheme: scheme });
    const page = await context.newPage();
    page.on("request", (request) => {
      const url = new URL(request.url());
      const injected = url.hostname.endsWith(".kaspersky-labs.com");
      if (!["localhost", "127.0.0.1"].includes(url.hostname) && url.protocol.startsWith("http") && !injected) {
        outside.push(request.url());
      }
    });

    await page.setViewportSize({ width: 1440, height: 900 });
    await login(page);
    await assertNoHorizontalOverflow(page);
    await openMoreMenu(page);
    const logout1440 = await page.getByTestId("logout").boundingBox();
    expect(logout1440).not.toBeNull();
    expect(logout1440!.x + logout1440!.width).toBeLessThanOrEqual(1440);
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("more")).toBeFocused();

    await expandFolder(page, "測試夾");
    await page
      .locator('button.note[title="測試夾/長長長長長長長長長長的筆記標題測試檔案名稱溢位處理.md"]')
      .click();
    await expect(page.getByTestId("where")).toHaveText(
      "測試夾/長長長長長長長長長長的筆記標題測試檔案名稱溢位處理.md",
    );

    // 確認深淺色下 CodeMirror 背景確實依系統切換（深色不是刺眼白底）
    const editorBg = await page
      .locator(".cm-editor")
      .evaluate((el) => getComputedStyle(el).backgroundColor);
    const rgb = editorBg.match(/\d+/g)?.map(Number) ?? [0, 0, 0];
    const luminance = (rgb[0]! + rgb[1]! + rgb[2]!) / 3;
    if (scheme === "dark") expect(luminance).toBeLessThan(80);
    else expect(luminance).toBeGreaterThan(200);

    // 1440 寬度：可調整分隔線、側面板與設定頁無水平溢出
    await expect(page.getByTestId("splitter")).toBeVisible();
    await page.getByTestId("splitter").focus();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByTestId("splitter")).toHaveAttribute("aria-valuenow", "55");
    await openMoreMenu(page);
    await page.getByTestId("shares").click();
    await expect(page.getByTestId("side-panel")).toBeVisible();
    await assertNoHorizontalOverflow(page);
    await page.getByTestId("choice-close").click();
    await openMoreMenu(page);
    await page.getByTestId("settings-btn").click();
    await expect(page.getByTestId("settings")).toBeVisible();
    await assertNoHorizontalOverflow(page);
    await page.getByTestId("settings-close").click();

    // 1024 寬度：確認無水平溢出且頂列最右側登出按鈕仍在視窗內
    await page.setViewportSize({ width: 1024, height: 768 });
    await assertNoHorizontalOverflow(page);
    await openMoreMenu(page);
    const logoutBox = await page.getByTestId("logout").boundingBox();
    expect(logoutBox).not.toBeNull();
    expect(logoutBox!.x + logoutBox!.width).toBeLessThanOrEqual(1024);
    await page.keyboard.press("Escape");

    // 390 手機寬度：抽屜收合、可切換預覽與更多選單、無水平捲動
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(page.locator("#sidebar")).not.toBeVisible();
    await assertNoHorizontalOverflow(page);

    await page.getByTestId("view-preview").click();
    await expect(page.locator(".preview-pane")).toBeVisible();
    await expect(page.frameLocator("[data-testid=preview]").locator("h1")).toHaveText("測試標題");
    await assertNoHorizontalOverflow(page);

    await page.getByTestId("view-edit").click();
    await page.getByTestId("toggle-sidebar").click();
    await expect(page.locator("#sidebar")).toBeVisible();
    await assertNoHorizontalOverflow(page);
    await page.keyboard.press("Escape");
    await expect(page.locator("#sidebar")).not.toBeVisible();

    await openMoreMenu(page);
    await expect(page.getByTestId("logout")).toBeVisible();
    await assertNoHorizontalOverflow(page);
    await page.keyboard.press("Escape");

    expect(outside).toEqual([]);
    await context.close();
  }
});

test("UI-02：鍵盤操作主要流程（新增、編輯、儲存、快速開啟、搜尋、快捷鍵說明、IME 防護）", async ({
  page,
}) => {
  const outside: string[] = [];
  page.on("request", (request) => {
    const url = new URL(request.url());
    const injected = url.hostname.endsWith(".kaspersky-labs.com");
    if (!["localhost", "127.0.0.1"].includes(url.hostname) && url.protocol.startsWith("http") && !injected) {
      outside.push(request.url());
    }
  });

  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  // 未開啟筆記時顯示空狀態；文件功能（含儲存）不顯示（DL-102 第二步）
  await expect(page.locator(".empty-overlay")).toBeVisible();
  await expect(page.getByTestId("save")).toBeHidden();

  // Alt+N 建立第一篇筆記（並確認組字中 Enter 不會誤送出 ask 對話框）
  await page.keyboard.press("Alt+n");
  const askInput = page.getByTestId("ask-input");
  await expect(askInput).toBeFocused();
  await askInput.fill("鍵盤流程/筆記一.md");
  await askInput.dispatchEvent("keydown", { key: "Enter", isComposing: true });
  await expect(page.getByTestId("dialog")).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("鍵盤流程/筆記一.md");

  // 建立第二篇筆記
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("鍵盤流程/筆記二.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("鍵盤流程/筆記二.md");

  // 編輯與儲存（狀態從 未儲存 -> 已儲存）
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("鍵盤輸入測試關鍵詞：墨藏系統");
  await expect(page.getByTestId("state")).toContainText("未儲存");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  // Ctrl+K 快速開啟切換回第一篇（並確認組字中 Enter 不會誤觸發）
  await page.keyboard.press("Control+k");
  const paletteInput = page.getByTestId("palette-input");
  await expect(paletteInput).toBeFocused();
  await paletteInput.fill("筆記一");
  await paletteInput.dispatchEvent("keydown", { key: "Enter", isComposing: true });
  await expect(page.getByTestId("palette")).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("鍵盤流程/筆記一.md");

  // Alt+/ 開啟快捷鍵說明並按 Esc 關閉
  await page.keyboard.press("Alt+/");
  await expect(page.getByTestId("shortcut-list")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("shortcut-list")).toHaveCount(0);

  // Alt+B 切換側欄，並透過快速開啟按鈕執行鍵盤搜尋
  await page.keyboard.press("Alt+b");
  await expect(page.locator("#sidebar")).not.toBeVisible();
  await page.keyboard.press("Alt+b");
  await expect(page.locator("#sidebar")).toBeVisible();

  const quickOpen = page.getByTestId("quick-open");
  await quickOpen.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("palette")).toBeVisible();
  await page.getByTestId("palette-input").fill("墨藏系統");
  await expect(page.getByTestId("palette-group-content")).toBeVisible();
  await expect(page.getByTestId("palette-list")).toContainText("鍵盤流程/筆記二.md");
  await page.getByTestId("palette-list").getByRole("option", { name: /筆記二/ }).click();
  await expect(page.getByTestId("palette")).toHaveCount(0);
  await expect(page.getByTestId("where")).toHaveText("鍵盤流程/筆記二.md");

  // Alt+1 / Alt+3 / Alt+2 切換檢視模式
  await page.keyboard.press("Alt+1");
  await expect(page.locator(".workspace")).toHaveAttribute("data-mode", "edit");
  await page.keyboard.press("Alt+3");
  await expect(page.locator(".workspace")).toHaveAttribute("data-mode", "preview");
  await page.keyboard.press("Alt+2");
  await expect(page.locator(".workspace")).toHaveAttribute("data-mode", "split");

  expect(outside).toEqual([]);
});

test("UI-03：歷程對話框顯示對應筆記、慢請求取消後不重開、比較用最新編輯內容、切刪更新分享與按鈕狀態", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  // 建立筆記 A 與筆記 B（各存一次以產生歷程）
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("review/筆記A.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("review/筆記A.md");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("A 初始內容");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("review/筆記B.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("review/筆記B.md");
  await editor.click();
  await page.keyboard.insertText("B 初始內容");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  // 1. 歷程改為模態對話框，切換筆記後開啟應顯示新筆記的歷程
  await page.getByTestId("history").click();
  await expect(page.getByTestId("history-dialog")).toContainText("歷程：review/筆記B.md");
  await page.getByTestId("history-close").click();
  await expect(page.getByTestId("history-dialog")).toHaveCount(0);

  await page.locator('button.note[title="review/筆記A.md"]').click();
  await expect(page.getByTestId("where")).toHaveText("review/筆記A.md");

  // 3a. 先輸入新內容再開啟歷程，按「比較」應顯示編輯器最新未儲存內容
  await editor.click();
  await page.keyboard.press("Control+End");
  await page.keyboard.insertText("\n打開歷程後才新增的段落");
  await page.getByTestId("history").click();
  await expect(page.getByTestId("history-dialog")).toContainText("歷程：review/筆記A.md");
  await page.getByTestId("versions").locator("li").first().getByRole("button", { name: "比較" }).click();
  await expect(page.getByTestId("history-dialog")).toContainText("打開歷程後才新增的段落");
  await page.getByTestId("history-close").click();

  // 2. 慢的歷程請求在關閉對話框並切換面板後不可覆蓋或重開
  await page.route("**/api/v1/history/**", async (route) => {
    await new Promise((r) => setTimeout(r, 600));
    await route.continue();
  });
  await page.getByTestId("history").click();
  await expect(page.getByTestId("history-dialog")).toBeVisible();
  await page.getByTestId("history-close").click();
  await openMoreMenu(page);
  await page.getByTestId("shares").click();
  await expect(page.getByTestId("share-create")).toBeVisible();
  await page.waitForTimeout(800);
  await expect(page.getByTestId("side-panel")).toContainText("分享連結");
  await expect(page.getByTestId("share-create")).toBeVisible();
  await expect(page.getByTestId("history-dialog")).toHaveCount(0);
  await page.unroute("**/api/v1/history/**");
  await page.getByTestId("choice-close").click();

  // 3b. 分享面板在切換筆記與刪除筆記後同步更新，刪除後歷程按鈕停用
  await openMoreMenu(page);
  await page.getByTestId("shares").click();
  await expect(page.getByTestId("share-create")).toContainText("分享「review/筆記A.md」");
  await page.locator('button.note[title="review/筆記B.md"]').click();
  await expect(page.getByTestId("share-create")).toContainText("分享「review/筆記B.md」");
  await openDocMenu(page);
  await page.getByTestId("delete").click();
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
  await expect(page.getByTestId("share-create")).toHaveCount(0);
  await expect(page.getByTestId("side-panel")).toContainText("開啟一篇筆記才能建立新的分享連結");
  await expect(page.getByTestId("history")).toBeHidden();
  await page.getByTestId("choice-close").click();
});

test("UI-04：對話框開啟時擋下全域快捷鍵、精確修飾鍵檢查、明文 HTTP 複製失敗提示", async ({
  browser,
}) => {
  const context = await browser.newContext();
  await context.addInitScript(() => {
    Object.defineProperty(navigator, "clipboard", { value: undefined, configurable: true });
  });
  const page = await context.newPage();
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  // 建立測試筆記
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("修飾鍵測試.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("修飾鍵測試.md");

  // 5. Ctrl+Shift+K 應由 CodeMirror 刪除該行，不可跳出指令面板；Ctrl+Shift+S 不可觸發儲存
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("要刪掉的第一行\n保留的第二行");
  await page.keyboard.press("Control+Home");
  await page.keyboard.press("Control+Shift+k");
  await expect(editor).not.toContainText("要刪掉的第一行");
  await expect(editor).toContainText("保留的第二行");
  await expect(page.getByTestId("palette")).toHaveCount(0);

  await expect(page.getByTestId("state")).toContainText("未儲存");
  // 真實鍵盤按著 Shift 時 key 是大寫；小寫是合成事件，Linux 上會落到 CodeMirror 的 Mod-s
  await page.keyboard.press("Control+Shift+S");
  await expect(page.getByTestId("state")).toContainText("未儲存");

  // 4. 有模態 dialog[open] 時全域快捷鍵不可在背後生效（也不得開第二個 dialog）
  await openDocMenu(page);
  await page.getByTestId("delete").click();
  await expect(page.locator("dialog[open]")).toHaveCount(1);
  await page.keyboard.press("Alt+1");
  await expect(page.locator(".workspace")).toHaveAttribute("data-mode", "split");
  await page.keyboard.press("Alt+b");
  await expect(page.locator("#sidebar")).toBeVisible();
  await page.keyboard.press("Alt+n");
  await expect(page.locator("dialog[open]")).toHaveCount(1);
  await page.keyboard.press("Control+k");
  await expect(page.getByTestId("palette")).toHaveCount(0);
  await page.keyboard.press("Control+,");
  await expect(page.getByTestId("settings")).toHaveCount(0);
  await page.keyboard.press("Control+s");
  await expect(page.locator("dialog[open]")).toHaveCount(1);
  await expect(page.getByTestId("state")).toContainText("未儲存");
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog[open]")).toHaveCount(0);

  // 7. navigator.clipboard 不存在時（明文 HTTP），按複製按鈕應提示手動複製（攔截分享 API 以免殘留已撤銷紀錄影響其他測試）
  await page.route("**/api/v1/shares", async (route) => {
    if (route.request().method() === "POST") {
      await route.fulfill({
        status: 201,
        contentType: "application/json",
        body: JSON.stringify({ url: "/s/mock-http-share" }),
      });
    } else {
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({ shares: [] }),
      });
    }
  });
  await openMoreMenu(page);
  await page.getByTestId("shares").click();
  await page.getByTestId("share-create").click();
  await expect(page.getByTestId("share-url")).toContainText("/s/");
  await page.getByTestId("side-panel").getByRole("button", { name: "複製連結" }).click();
  await expect(page.getByTestId("message")).toContainText("手動複製");

  await context.close();
});

test("UI-05：深色模式手動切換（系統淺色切深色、系統深色切淺色、重整保留、切回系統、同步版面／編輯器／差異檢視／預覽）", async ({
  browser,
}) => {
  const sampleMd = "# 主題測試\n\n測試文字與 `inline code`\n";
  const rgbLuminance = (color: string) => {
    const [r = 0, g = 0, b = 0] = color.match(/\d+/g)?.map(Number) ?? [];
    return (r + g + b) / 3;
  };
  const checkColors = async (page: Page, expectedDark: boolean) => {
    const appBg = await page.locator("#app").evaluate((el) => getComputedStyle(el).backgroundColor);
    const editorBg = await page.locator(".editor .cm-editor").evaluate((el) => getComputedStyle(el).backgroundColor);
    const previewBg = await page
      .frameLocator("[data-testid=preview]")
      .locator("body")
      .evaluate((el) => getComputedStyle(el).backgroundColor);
    for (const bg of [appBg, editorBg, previewBg]) {
      const lum = rgbLuminance(bg);
      if (expectedDark) expect(lum).toBeLessThan(80);
      else expect(lum).toBeGreaterThan(200);
    }
  };

  // 1. 系統淺色時手動切深色，重整保留，再切回跟隨系統
  const lightCtx = await browser.newContext({ colorScheme: "light" });
  const page = await lightCtx.newPage();
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "system");

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("theme.md");
  await page.keyboard.press("Enter");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText(sampleMd);
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");
  await expect(page.frameLocator("[data-testid=preview]").locator("h1")).toHaveText("主題測試");
  await checkColors(page, false);

  // 開啟歷程差異檢視，切換深色時差異檢視也要跟著變
  await page.getByTestId("history").click();
  await expect(page.getByTestId("history-dialog")).toBeVisible();
  await page.getByTestId("versions").locator("li").first().getByRole("button", { name: "比較" }).click();
  await expect(page.locator(".diff .cm-editor").first()).toBeVisible();
  // 剛存檔的版本與目前內容相同：要明說沒有差異，不可留空白
  await expect(page.locator(".diff-same")).toBeVisible();

  // 系統淺色切換為深色時，歷程差異檢視背景即時跟著切換
  await page.emulateMedia({ colorScheme: "dark" });
  const diffDarkBg = await page
    .locator(".diff .cm-editor")
    .first()
    .evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(rgbLuminance(diffDarkBg)).toBeLessThan(80);
  await page.emulateMedia({ colorScheme: "light" });
  await page.getByTestId("history-close").click();

  // 系統淺色時，按一下就切到深色（主題按鈕在「更多」選單內；切換不關閉選單）
  await openMoreMenu(page);
  await page.getByTestId("theme-toggle").click();
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "dark");
  await expect(page.getByTestId("toolbar-more-menu")).toBeVisible();
  await checkColors(page, true);

  // 重新整理後保留深色
  await page.reload();
  await expect(page.getByTestId("where")).toHaveText("theme.md");
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "dark");
  await checkColors(page, true);

  // 透過指令面板切回跟隨系統（回到淺色）
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill("跟隨系統");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "system");
  await checkColors(page, false);

  // 只用按鈕走完一輪：深色 → 淺色 → 跟隨系統（選單保持開啟，可以連續按）
  await openMoreMenu(page);
  await page.getByTestId("theme-toggle").click();
  await page.getByTestId("theme-toggle").click();
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "light");
  await checkColors(page, false);
  await page.getByTestId("theme-toggle").click();
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "system");
  await page.keyboard.press("Escape");
  await lightCtx.close();

  // 2. 系統深色時手動切淺色，再於 390px 手機選單驗證切換
  const darkCtx = await browser.newContext({ colorScheme: "dark" });
  const darkPage = await darkCtx.newPage();
  await darkPage.setViewportSize({ width: 1440, height: 900 });
  await login(darkPage);
  await darkPage.locator('button.note[title="theme.md"]').click();
  await expect(darkPage.frameLocator("[data-testid=preview]").locator("h1")).toHaveText("主題測試");
  await checkColors(darkPage, true);

  // 系統深色時，按一下就切到淺色
  await openMoreMenu(darkPage);
  await darkPage.getByTestId("theme-toggle").click();
  await expect(darkPage.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "light");
  await checkColors(darkPage, false);

  await darkPage.setViewportSize({ width: 390, height: 844 });
  await openMoreMenu(darkPage);
  // 手機選單內按兩下回到跟隨系統；選單保持開啟
  await darkPage.getByTestId("theme-toggle").click();
  await darkPage.getByTestId("theme-toggle").click();
  await expect(darkPage.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "system");
  await darkPage.keyboard.press("Escape");
  await darkPage.getByTestId("view-preview").click();
  const mobilePreviewBg = await darkPage
    .frameLocator("[data-testid=preview]")
    .locator("body")
    .evaluate((el) => getComputedStyle(el).backgroundColor);
  expect(rgbLuminance(mobilePreviewBg)).toBeLessThan(80);
  await darkCtx.close();
});

test("UI-06：儲存鈕只在有未儲存修改時亮起；格式工具列改字並可復原", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("format.md");
  await page.keyboard.press("Enter");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("重點");
  await page.keyboard.press("Control+s");
  const save = page.getByTestId("save");
  await expect(save).toBeDisabled();

  await page.keyboard.press("Control+a");
  await page.getByTestId("format-bold").click();
  await expect(editor).toHaveText("**重點**");
  await expect(save).toBeEnabled();
  await expect(page.frameLocator("[data-testid=preview]").locator("strong")).toHaveText("重點");
  await page.keyboard.press("Control+b");
  await expect(editor).toHaveText("重點");
  await page.getByTestId("format-bullet").click();
  await expect(editor).toHaveText("- 重點");
  if (process.env["SHOT"]) await page.screenshot({ path: `${process.env["SHOT"]}/ui06.png` });
  await page.keyboard.press("Control+z");
  await expect(editor).toHaveText("重點");

  await page.getByTestId("view-preview").click();
  await expect(page.getByTestId("format-bar")).toBeHidden();
});

test("UI-07：首頁資料夾與紙張預覽、遠端圖片不載入、逐層進入與第 31 層資料夾可用", async ({
  browser,
}) => {
  const repoRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
  const shotDir = join(repoRoot, "output", "ui", "home");
  mkdirSync(shotDir, { recursive: true });
  mkdirSync(join(vault, "attachments"), { recursive: true });
  const tinyPng = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
    "base64",
  );
  writeFileSync(join(vault, "attachments", "home-local.png"), tinyPng);
  mkdirSync(join(vault, "首頁夾", "子層"), { recursive: true });
  writeFileSync(
    join(vault, "首頁夾", "子層", "首頁筆記.md"),
    "---\ntitle: 首頁筆記\ntags: [預覽]\n---\n\n# 首頁預覽\n\n這是首頁卡片內文摘要，包含本機與遠端圖片測試。\n\n![遠端](https://tracker.example/should-not-load.png)\n![本機](../../attachments/home-local.png)\n",
  );

  const outside: string[] = [];
  const context = await browser.newContext({ colorScheme: "light" });
  const page = await context.newPage();
  page.on("request", (request) => {
    const url = new URL(request.url());
    const injected = url.hostname.endsWith(".kaspersky-labs.com");
    if (!["localhost", "127.0.0.1"].includes(url.hostname) && url.protocol.startsWith("http") && !injected) {
      outside.push(request.url());
    }
  });

  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);
  const home = page.getByTestId("home");
  await expect(home).toBeVisible();
  await expect(async () => {
    await expect(home.locator('button[title="首頁夾/"]')).toBeVisible({ timeout: 1200 });
  })
    .toPass({ timeout: 1500 })
    .catch(async () => {
      await expect(async () => {
        await page.reload();
        await expect(home.locator('button[title="首頁夾/"]')).toBeVisible({ timeout: 1200 });
      }).toPass({ timeout: 10_000 });
    });

  const create = async (path: string) => {
    await page.keyboard.press("Alt+n");
    await page.getByTestId("ask-input").fill(path);
    await page.keyboard.press("Enter");
  };
  // 短記錄不足 5 則時主欄是「繼續寫」、側欄不顯示「最近修改」；達 5 則則相反（DL-116）
  await expect(home.getByTestId("home-continue").or(home.getByTestId("home-recent"))).toBeVisible();
  await expect(home.locator(".home-folder-row").first()).toBeVisible();
  await expect(home.locator('img[src*="tracker.example"]')).toHaveCount(0);

  await page.screenshot({ path: join(shotDir, "web-home-light.png") });
  await openMoreMenu(page);
  await page.getByTestId("theme-toggle").click();
  await expect(page.getByTestId("theme-toggle")).toHaveAttribute("data-pref", "dark");
  await page.keyboard.press("Escape");
  await page.screenshot({ path: join(shotDir, "web-home-dark.png") });
  await openMoreMenu(page);
  await page.getByTestId("theme-toggle").click();
  await page.getByTestId("theme-toggle").click();
  await page.keyboard.press("Escape");

  await home.locator('button[title="首頁夾/"]').click();
  await home.locator('button[title="首頁夾/子層/"]').click();
  await expect(home.locator('[aria-current="page"]')).toHaveText("子層");
  // 資料夾內頁仍是紙張卡片，預覽與本機圖片在這裡檢查
  const previewCard = home.locator('.home-note-card[title="首頁夾/子層/首頁筆記.md"]').first();
  await expect(previewCard).toContainText("首頁筆記");
  await expect(previewCard.locator('.home-note-thumb img[src*="/api/v1/files/attachments/home-local.png"]')).toBeVisible();
  await expect(home.locator('img[src*="tracker.example"]')).toHaveCount(0);
  await home.getByRole("button", { name: "首頁", exact: true }).click();
  await home.locator('button[title="首頁夾/子層/首頁筆記.md"]').first().click();
  await expect(page.getByTestId("where")).toHaveText("首頁夾/子層/首頁筆記.md");
  await expect(home).toBeHidden();

  await page.getByTestId("go-home").click();
  await expect(home).toBeVisible();

  // 路徑上限：31 層資料夾加檔名可以建立，32 層被拒絕
  const deep = (levels: number) => `${"d/".repeat(levels)}deep.md`;
  await create(deep(31));
  await expect(page.getByTestId("where")).toHaveText(deep(31));
  await create(deep(32));
  await expect(page.locator("#app")).toContainText("資料夾層數太多");
  expect(outside).toEqual([]);
  await context.close();
});

test("UI-08：設定頁整頁檢視、外觀同步、token 管理、快捷鍵、關於與保留編輯草稿", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("設定保留測試.md");
  await page.keyboard.press("Enter");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("尚未儲存的重要草稿");
  await expect(page.getByTestId("state")).toContainText("未儲存");

  // Ctrl+, 開啟設定頁（不關掉也不遺失正在編輯的內容）
  await page.keyboard.press("Control+,");
  const settings = page.getByTestId("settings");
  await expect(settings).toBeVisible();

  // 三個分類：預設 API 與整合；外觀與登出已移到「更多」選單，快捷鍵清單改為「關於」的連結（DL-115）
  await expect(settings.getByTestId("settings-nav").locator("a")).toHaveText(["API 與整合", "伺服器", "關於"]);
  await expect(settings.getByTestId("settings-pane-api")).toBeVisible();
  await expect(settings.getByTestId("settings-pane-server")).toBeHidden();
  await expect(settings.getByTestId("settings-pane-about")).toBeHidden();
  await expect(settings.getByTestId("theme-choice-dark")).toHaveCount(0);
  await expect(settings.getByTestId("logout")).toHaveCount(0);
  await expect(settings.locator(".shortcut-list")).toHaveCount(0);

  // API 與整合：白話說明（DL-093 只分 read／write）、MCP 端點、API 文件連結
  const apiPane = settings.getByTestId("settings-pane-api");
  await expect(apiPane).toContainText("自己的腳本與 CLI");
  await expect(apiPane).not.toContainText("inbox");
  await expect(apiPane).not.toContainText("admin");
  await expect(page.getByTestId("settings-mcp-url")).toContainText("/mcp");
  await expect(page.getByTestId("settings-api-docs")).toHaveAttribute("href", "/api/docs");

  // 新增 token：對話框內顯示一次性密鑰與 MCP 設定，關閉後從 DOM 移除
  await page.getByTestId("token-new").click();
  const tokenDialog = page.getByTestId("token-dialog");
  await expect(tokenDialog).toBeVisible();
  const scopes = await page
    .getByTestId("token-scope")
    .locator("option")
    .evaluateAll((opts) => opts.map((o) => (o as HTMLOptionElement).value));
  expect(scopes).toEqual(["read", "write"]);
  await page.getByTestId("token-label").fill("ui08-token");
  await page.getByTestId("token-kind").selectOption("user");
  await page.getByTestId("token-scope").selectOption("read");
  await page.getByTestId("token-issue").click();
  await expect(page.getByTestId("secret")).toContainText("mok_");
  await expect(page.getByTestId("mcp-config")).toContainText("Bearer mok_");
  await page.getByTestId("token-done").click();
  await expect(tokenDialog).toHaveCount(0);
  await expect(page.getByTestId("secret")).toHaveCount(0);
  await expect(page.getByTestId("mcp-config")).toHaveCount(0);
  await expect(page.getByTestId("token-active")).toContainText("ui08-token");
  await expect(page.getByTestId("token-active")).toContainText("user/read");

  // 撤銷前確認（#180）：確認後移到已撤銷，收合區內可見
  await page.getByTestId("token-active").locator("tr", { hasText: "ui08-token" }).getByRole("button", { name: "撤銷" }).click();
  await expect(page.getByTestId("dialog")).toContainText("ui08-token");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("token-active").locator("tr", { hasText: "ui08-token" })).toHaveCount(0);
  await expect(page.getByTestId("token-revoked")).toBeVisible();
  await expect(page.getByTestId("token-revoked")).not.toHaveAttribute("open", "");
  await page.getByTestId("token-revoked-summary").click();
  await expect(page.getByTestId("token-revoked").locator("tr", { hasText: "ui08-token" })).toContainText("已撤銷");

  // DL-096：agent token 顯示本小時已用 / 上限
  await page.getByTestId("token-new").click();
  await page.getByTestId("token-label").fill("ui08-agent");
  await page.getByTestId("token-kind").selectOption("agent");
  await page.getByTestId("token-scope").selectOption("write");
  await page.getByTestId("token-issue").click();
  await page.getByTestId("token-done").click();
  await expect(page.getByTestId("token-active").locator("tr", { hasText: "ui08-agent" })).toContainText("本小時已用 0 / 300");
  await page.getByTestId("token-active").locator("tr", { hasText: "ui08-agent" }).getByRole("button", { name: "撤銷" }).click();
  await page.getByTestId("choice-ok").click();

  // 伺服器：位址、資料庫與限制；資料庫細節預設收合
  await page.getByTestId("settings-nav-server").click();
  await expect(settings.getByTestId("settings-pane-server")).toBeVisible();
  await expect(settings.getByTestId("settings-pane-api")).toBeHidden();
  await expect(page.getByTestId("settings-server-url")).toContainText("http");
  await expect(page.getByTestId("settings-note-limit")).toContainText("位元組");
  await expect(page.getByTestId("settings-agent-writes")).toContainText("300");
  await expect(page.getByTestId("settings-database")).toContainText(/SQLite|PostgreSQL/);

  // 關於：版本號（非空）與 MIT 授權；快捷鍵說明連結
  await page.getByTestId("settings-nav-about").click();
  await expect(page.getByTestId("settings-version")).not.toHaveText("");
  await expect(page.getByTestId("settings-license")).toHaveText("MIT");
  await page.getByTestId("settings-shortcuts-link").click();
  await expect(page.getByTestId("shortcut-list")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("shortcut-list")).toHaveCount(0);
  await expect(settings).toBeVisible();
  await page.getByTestId("settings-nav-api").click();

  // 關閉設定回到原本筆記，內容與未儲存狀態完好如初
  await page.keyboard.press("Escape");
  await expect(settings).toBeHidden();
  await expect(page.getByTestId("where")).toHaveText("設定保留測試.md");
  await expect(editor).toContainText("尚未儲存的重要草稿");
  await expect(page.getByTestId("state")).toContainText("未儲存");

  // 指令面板「管理 API token」開啟設定頁的 token 區並聚焦輸入框
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill(">管理 API token");
  await page.keyboard.press("Enter");
  await expect(settings).toBeVisible();
  await expect(page.getByTestId("token-new")).toBeFocused();
  await page.getByTestId("settings-close").click();
  await expect(settings).toBeHidden();

  // IME 組字中按 Ctrl+, 不觸發設定頁
  await page.evaluate(() => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: ",", ctrlKey: true, isComposing: true }));
  });
  await expect(settings).toBeHidden();
});

test("UI-09：Ctrl+K 統一搜尋（分組、去重、空查詢不查全文、debounce 丟棄過期回應、搜尋失敗不影響檔名與指令）", async ({
  page,
  context,
}) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("統一搜尋標的.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("統一搜尋標的.md");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("這篇檔名與內文都有統一搜尋與獨特關鍵字甲");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("純內文命中.md");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("where")).toHaveText("純內文命中.md");
  await editor.click();
  await page.keyboard.insertText("這篇只有內文包含統一搜尋與獨特關鍵字甲");
  await page.keyboard.press("Control+s");
  await expect(page.getByTestId("state")).toContainText("已儲存");

  let searchCalls = 0;
  await page.route("**/api/v1/search**", async (route) => {
    searchCalls += 1;
    const url = new URL(route.request().url());
    const q = url.searchParams.get("q") ?? "";
    if (q === "舊查詢") {
      await new Promise((r) => setTimeout(r, 400));
    }
    await route.continue();
  });

  // 1. 空查詢不做全文搜尋，顯示筆記與指令兩組
  await page.keyboard.press("Control+k");
  await expect(page.getByTestId("palette-group-path")).toBeVisible();
  await expect(page.getByTestId("palette-group-commands")).toBeVisible();
  await expect(page.getByTestId("palette-group-content")).toHaveCount(0);
  expect(searchCalls).toBe(0);

  // 2. 分組與去重：「統一搜尋標的.md」只出現在檔名組（附片段），「純內文命中.md」出現在內文組
  const input = page.getByTestId("palette-input");
  await input.fill("統一搜尋");
  await expect(page.getByTestId("palette-group-content")).toBeVisible();
  const list = page.getByTestId("palette-list");
  await expect(list).toContainText("檔名／路徑符合");
  await expect(list).toContainText("內文命中");
  await expect(list.locator(".palette-item", { hasText: "統一搜尋標的.md" })).toHaveCount(1);
  await expect(list.locator(".palette-item", { hasText: "統一搜尋標的.md" })).toContainText("獨特關鍵字甲");
  await expect(list.locator(".palette-item", { hasText: "純內文命中.md" })).toHaveCount(1);

  // 3. 過期回應不可覆蓋最新查詢結果
  await input.fill("舊查詢");
  await page.waitForTimeout(250);
  await input.fill("只有內文包含");
  await page.waitForTimeout(500);
  await expect(list).toContainText("純內文命中.md");
  await expect(list).not.toContainText("沒有符合的筆記或指令");

  // 4. 搜尋失敗／離線時，檔名與指令仍可用，且顯示內文搜尋失敗
  await page.unroute("**/api/v1/search**");
  await context.setOffline(true);
  await input.fill("統一搜尋");
  await expect(list).toContainText("統一搜尋標的.md");
  await expect(list).toContainText("內文搜尋");
  await context.setOffline(false);

  // 5. > 開頭只顯示指令
  await input.fill(">設定");
  await expect(page.getByTestId("palette-group-path")).toHaveCount(0);
  await expect(page.getByTestId("palette-group-content")).toHaveCount(0);
  await expect(page.getByTestId("palette-group-commands")).toBeVisible();
  await page.keyboard.press("Escape");
});

test("UI-08：`/` 指令選單、`[[` 自動完成、表格輔助與組字防護（E26–E28、T35）", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await login(page);

  const createNote = async (path: string) => {
    await page.keyboard.press("Alt+n");
    await page.getByTestId("ask-input").fill(path);
    await page.keyboard.press("Enter");
    await expect(page.getByTestId("where")).toHaveText(path);
  };

  await createNote("協助/目標.md");
  await createNote("協助/A/同名.md");
  await createNote("協助/B/同名.md");
  await createNote("協助/主筆記.md");

  const editor = page.getByRole("textbox", { name: "筆記內容" });
  const tooltip = page.locator(".cm-tooltip-autocomplete");
  await editor.click();

  // E26：`/` 選單觸發、過濾、IME 防護、選取與復原
  await page.keyboard.type("/");
  await expect(tooltip).toBeVisible();
  await expect(tooltip).toContainText("標題");
  await expect(tooltip).toContainText("表格");
  await page.keyboard.insertText("標");
  await expect(tooltip).toContainText("標題");
  await expect(tooltip).not.toContainText("粗體");

  // 組字中按 Enter 不可觸發選取
  await editor.dispatchEvent("keydown", { key: "Enter", isComposing: true });
  await expect(tooltip).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(editor).toContainText("# ");

  await page.keyboard.press("Control+z");
  await expect(editor).toContainText("/標");

  // Esc 取消保留原文字；不相符字元關閉選單
  await page.keyboard.press("Enter");
  await page.keyboard.type("/table");
  await expect(tooltip).toContainText("表格");
  await page.keyboard.press("Escape");
  await expect(tooltip).toBeHidden();
  await expect(editor).toContainText("/table");

  await page.keyboard.press("Enter");
  await page.keyboard.type("/");
  await expect(tooltip).toBeVisible();
  await page.keyboard.insertText("不存在");
  await expect(tooltip).toBeHidden();

  // 網址與行內程式碼中不觸發 `/`
  await page.keyboard.press("Enter");
  await page.keyboard.type("https://example.com/");
  await expect(tooltip).toBeHidden();
  await page.keyboard.press("Enter");
  await page.keyboard.type("`/code`");
  await expect(tooltip).toBeHidden();

  // E27：`[[` 自動完成、同名帶路徑、IME 防護與預覽連結
  await page.keyboard.press("Enter");
  await page.keyboard.type("[[");
  await page.keyboard.insertText("目標");
  await expect(tooltip).toBeVisible();
  await expect(tooltip).toContainText("協助/目標.md");
  await editor.dispatchEvent("keydown", { key: "Enter", isComposing: true });
  await expect(tooltip).toBeVisible();
  await page.keyboard.press("Enter");
  await expect(editor).toContainText("[[目標]]");

  await page.keyboard.insertText(" 與 ");
  await page.keyboard.type("[[");
  await page.keyboard.insertText("同名");
  await expect(tooltip).toContainText("協助/A/同名.md");
  await expect(tooltip).toContainText("協助/B/同名.md");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(editor).toContainText("[[協助/B/同名]]");

  // E28：表格插入、Tab 跳格、末格 Tab 加列、IME 防護與指令面板增刪欄
  await page.keyboard.press("Enter");
  await page.keyboard.type("/");
  await page.keyboard.insertText("表格");
  await expect(tooltip).toContainText("表格");
  await page.keyboard.press("Enter");
  await expect(editor).toContainText("| 欄位 | 欄位 |");

  await page.keyboard.insertText("項目");
  await page.keyboard.press("Tab");
  await page.keyboard.insertText("數量");
  await page.keyboard.press("Tab");
  await page.keyboard.insertText("蘋果");
  await page.keyboard.press("Tab");
  await page.keyboard.insertText("10");

  // 組字中按 Tab 不可觸發加列
  const linesBefore = await editor.locator(".cm-line").count();
  await editor.dispatchEvent("keydown", { key: "Tab", isComposing: true });
  await expect(editor.locator(".cm-line")).toHaveCount(linesBefore);
  await page.keyboard.press("Tab");
  await expect(editor.locator(".cm-line")).toHaveCount(linesBefore + 1);
  await page.keyboard.insertText("橘子");
  await page.keyboard.press("Shift+Tab");
  await page.keyboard.insertText("20");
  await expect(editor).toContainText("| 蘋果 | 20");

  // 透過指令面板在右側插入欄並可復原
  await page.keyboard.press("Control+k");
  await page.getByTestId("palette-input").fill("右側插入欄");
  await page.keyboard.press("Enter");
  await expect(editor).toContainText(/\| 項目 \| 數量 \|\s+\|/);
  await page.keyboard.press("Control+z");
  await expect(editor).not.toContainText(/\| 項目 \| 數量 \|\s+\|/);

  // 預覽應正確渲染表格與兩個 wikilink
  const preview = page.frameLocator("[data-testid=preview]");
  await expect(preview.locator("table")).toBeVisible();
  await expect(preview.locator('a[href^="#note="]')).toHaveCount(2);
});
