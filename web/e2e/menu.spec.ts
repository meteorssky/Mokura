// W20、DL-100：新增選單（新增檔案、短記錄、目錄）、空目錄顯示、筆記庫右鍵新增。
import { expect, type Page, test } from "@playwright/test";
import { existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expandFolder } from "./tree";

const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");
const settings = join(vault, ".mokura", "collections.toml");

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

const folderSummary = (page: Page, path: string) =>
  page.locator(`summary.tree-folder[data-folder="${path}"]`);

const noteButton = (page: Page, path: string) => page.locator(`button.note[title="${path}"]`);

test("W20：工具列與側欄新增選單、鍵盤操作、Alt+N 與命令面板", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);

  // 1. 工具列「新增」開啟三項選單，可用鍵盤上下與 Esc 關閉
  await page.getByTestId("new").click();
  const menu = page.getByTestId("new-menu");
  await expect(menu).toBeVisible();
  await expect(menu.getByRole("menuitem")).toHaveCount(3);
  await expect(menu.getByTestId("menu-new-note")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByTestId("menu-new-memo")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await expect(menu.getByTestId("menu-new-folder")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);
  await expect(page.getByTestId("new")).toBeFocused();

  // 2. 側欄「+」開啟選單，點外面關閉
  await page.getByTestId("sidebar-new").click();
  await expect(menu).toBeVisible();
  await page.locator(".workspace").click({ position: { x: 600, y: 400 } });
  await expect(menu).toHaveCount(0);

  // 3. 透過選單建立空目錄，立即顯示於清單且重整後仍在（含 .gitkeep）
  await page.getByTestId("sidebar-new").click();
  await menu.getByTestId("menu-new-folder").click();
  await page.getByTestId("ask-input").fill("選單空目錄/深層");
  await page.getByTestId("choice-ok").click();
  await expect(folderSummary(page, "選單空目錄/深層")).toBeVisible();
  expect(existsSync(join(vault, "選單空目錄", "深層", ".gitkeep"))).toBe(true);
  await page.reload();
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
  await expandFolder(page, "選單空目錄");
  await expect(folderSummary(page, "選單空目錄/深層")).toBeVisible();

  // 4. 透過選單「新增檔案」建立筆記並保留未儲存修改後，從選單點「短記錄」回到首頁並聚焦輸入框
  await page.getByTestId("new").click();
  await menu.getByTestId("menu-new-note").click();
  await page.getByTestId("ask-input").fill("選單筆記.md");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("選單筆記.md");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.insertText("未儲存草稿內容");

  await page.getByTestId("new").click();
  await menu.getByTestId("menu-new-memo").click();
  await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
  await expect(page.getByTestId("memo-input")).toBeFocused();

  // 重新開啟剛才的筆記確認草稿仍被保留
  await noteButton(page, "選單筆記.md").click();
  await expect(editor).toContainText("未儲存草稿內容");

  // 5. Alt+N 仍直接跳出新增筆記對話框（不開選單）
  await page.keyboard.press("Alt+n");
  await expect(page.getByTestId("new-menu")).toHaveCount(0);
  await expect(page.getByTestId("ask-input")).toBeVisible();
  await page.keyboard.press("Escape");

  // 6. 命令面板列出三項（新增筆記、短記錄、新增目錄）並可執行新增目錄
  await page.keyboard.press("Control+k");
  const paletteList = page.getByTestId("palette-list");
  await expect(paletteList).toContainText("新增筆記");
  await expect(paletteList).toContainText("短記錄");
  await expect(paletteList).toContainText("新增目錄");
  await page.getByTestId("palette-input").fill(">新增目錄");
  await page.keyboard.press("Enter");
  await page.getByTestId("ask-input").fill("面板建立目錄");
  await page.getByTestId("choice-ok").click();
  await expect(folderSummary(page, "面板建立目錄")).toBeVisible();
});

test("W20：筆記庫右鍵新增（資料夾、筆記、空白處、鍵盤、觸控長按、原生選單隔離與視窗邊界）", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await login(page);

  // 準備頂層筆記、資料夾與巢狀筆記
  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("頂層右鍵.md");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("頂層右鍵.md");

  await page.keyboard.press("Alt+n");
  await page.getByTestId("ask-input").fill("右鍵夾/巢狀.md");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("右鍵夾/巢狀.md");

  const menu = page.getByTestId("new-menu");

  // 1. 右鍵資料夾：只含新增檔案與新增目錄（不含短記錄、刪除、改名），且預設帶該資料夾路徑
  await folderSummary(page, "右鍵夾").click({ button: "right" });
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("menu-new-note")).toBeVisible();
  await expect(menu.getByTestId("menu-new-folder")).toBeVisible();
  await expect(menu.getByTestId("menu-new-memo")).toHaveCount(0);
  await expect(menu).not.toContainText("刪除");
  await expect(menu).not.toContainText("改名");
  await menu.getByTestId("menu-new-folder").click();
  await expect(page.getByTestId("ask-input")).toHaveValue("右鍵夾/");
  await page.getByTestId("ask-input").fill("右鍵夾/子資料夾");
  await page.getByTestId("choice-ok").click();
  await expect(folderSummary(page, "右鍵夾/子資料夾")).toBeVisible();

  // 2. 右鍵巢狀筆記：預設帶所在資料夾路徑，不含短記錄
  await noteButton(page, "右鍵夾/巢狀.md").click({ button: "right" });
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("menu-new-memo")).toHaveCount(0);
  await menu.getByTestId("menu-new-note").click();
  await expect(page.getByTestId("ask-input")).toHaveValue("右鍵夾/");
  await page.keyboard.press("Escape");

  // 3. 右鍵頂層筆記：含短記錄，前綴為空
  await noteButton(page, "頂層右鍵.md").click({ button: "right" });
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("menu-new-memo")).toBeVisible();
  await menu.getByTestId("menu-new-note").click();
  await expect(page.getByTestId("ask-input")).toHaveValue("");
  await page.keyboard.press("Escape");

  // 4. 右鍵筆記庫空白處：含短記錄且不超出視窗；捲動時關閉
  const filesBox = await page.getByTestId("files").boundingBox();
  expect(filesBox).not.toBeNull();
  await page.mouse.click(filesBox!.x + 40, filesBox!.y + filesBox!.height - 12, { button: "right" });
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("menu-new-memo")).toBeVisible();
  const menuBox = await menu.boundingBox();
  expect(menuBox).not.toBeNull();
  expect(menuBox!.x).toBeGreaterThanOrEqual(0);
  expect(menuBox!.y).toBeGreaterThanOrEqual(0);
  expect(menuBox!.x + menuBox!.width).toBeLessThanOrEqual(1280);
  expect(menuBox!.y + menuBox!.height).toBeLessThanOrEqual(800);

  await page.getByTestId("files").dispatchEvent("scroll");
  await expect(menu).toHaveCount(0);

  // 5. 鍵盤 Shift+F10 在資料夾上開啟選單
  await folderSummary(page, "右鍵夾").focus();
  await page.keyboard.press("Shift+F10");
  await expect(menu).toBeVisible();
  await expect(menu.getByTestId("menu-new-memo")).toHaveCount(0);
  await page.keyboard.press("Escape");
  await expect(menu).toHaveCount(0);

  // 6. 觸控長按在筆記庫內開啟選單
  await folderSummary(page, "右鍵夾").evaluate((el) => {
    const rect = el.getBoundingClientRect();
    el.dispatchEvent(
      new PointerEvent("pointerdown", {
        pointerType: "touch",
        clientX: rect.left + 12,
        clientY: rect.top + 12,
        bubbles: true,
      }),
    );
  });
  await expect(menu).toBeVisible({ timeout: 2000 });
  await folderSummary(page, "右鍵夾").evaluate((el) => {
    el.dispatchEvent(new PointerEvent("pointerup", { pointerType: "touch", bubbles: true }));
  });
  await page.keyboard.press("Escape");

  // 7. 筆記庫清單區以外（例如編輯區）按右鍵不攔截，不開啟 new-menu
  const editorBox = await page.getByRole("textbox", { name: "筆記內容" }).boundingBox();
  expect(editorBox).not.toBeNull();
  await page.evaluate(() => {
    (window as unknown as { __nativeCtxNotPrevented?: boolean }).__nativeCtxNotPrevented = false;
    window.addEventListener(
      "contextmenu",
      (e) => {
        (window as unknown as { __nativeCtxNotPrevented?: boolean }).__nativeCtxNotPrevented =
          !e.defaultPrevented;
      },
      { once: true },
    );
  });
  await page.mouse.click(editorBox!.x + 20, editorBox!.y + 20, { button: "right" });
  await expect(menu).toHaveCount(0);
  const notPrevented = await page.evaluate(
    () => (window as unknown as { __nativeCtxNotPrevented?: boolean }).__nativeCtxNotPrevented,
  );
  expect(notPrevented).toBe(true);
});

test("W20：空目錄隨專案範圍篩選，且手機版新增選單不超出視窗", async ({ page }) => {
  mkdirSync(join(vault, ".mokura"), { recursive: true });
  writeFileSync(settings, '[collections]\nalpha = ["Alpha空夾"]\nbeta = ["Beta空夾"]\n');
  try {
    await page.setViewportSize({ width: 1280, height: 800 });
    await login(page);

    for (const dir of ["Alpha空夾", "Beta空夾"]) {
      await page.getByTestId("new").click();
      await page.getByTestId("menu-new-folder").click();
      await page.getByTestId("ask-input").fill(dir);
      await page.getByTestId("choice-ok").click();
      await expect(folderSummary(page, dir)).toBeVisible();
    }

    const select = page.getByTestId("scope-select");
    await select.selectOption("project:alpha");
    await expect(folderSummary(page, "Alpha空夾")).toBeVisible();
    await expect(folderSummary(page, "Beta空夾")).toHaveCount(0);
    await select.selectOption("all");
    await expect(folderSummary(page, "Beta空夾")).toBeVisible();

    // 手機 390px 視窗：工具列新增選單不超出視窗、無水平捲動
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByTestId("new").click();
    const menu = page.getByTestId("new-menu");
    await expect(menu).toBeVisible();
    const box = await menu.boundingBox();
    expect(box).not.toBeNull();
    expect(box!.x).toBeGreaterThanOrEqual(0);
    expect(box!.x + box!.width).toBeLessThanOrEqual(390);
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
    );
    expect(overflow).toBe(false);
  } finally {
    rmSync(settings, { force: true });
  }
});
