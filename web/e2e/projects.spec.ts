// T33（Web 部分）、W14：切換專案與群組後，檔案樹與搜尋只顯示該範圍；不影響開啟中的筆記。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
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

const note = (page: Page, path: string) => page.locator(`button.note[title="${path}"]`);

test("W14：依群組與專案瀏覽", async ({ page }) => {
  for (const folder of ["專案甲", "專案乙", "日誌"]) mkdirSync(join(vault, folder), { recursive: true });
  writeFileSync(join(vault, "專案甲", "甲筆記.md"), "# 甲\n範圍關鍵字\n");
  writeFileSync(join(vault, "專案乙", "乙筆記.md"), "# 乙\n範圍關鍵字\n");
  writeFileSync(join(vault, "日誌", "今天.md"), "# 今天\n範圍關鍵字\n");
  writeFileSync(join(vault, "散落.md"), "# 散落\n範圍關鍵字\n");
  mkdirSync(join(vault, ".mokura"), { recursive: true });
  writeFileSync(
    settings,
    '[collections]\na = ["專案甲"]\nb = ["專案乙"]\nlog = ["日誌"]\n\n[groups]\n"工作" = ["a", "b", "不存在"]\n',
  );
  try {
    await login(page);
    // 檔案是直接寫進資料夾的，服務端偵測並索引完之前清單不會有它們
    await expect(async () => {
      await page.reload();
      await expect(note(page, "散落.md")).toBeVisible({ timeout: 1000 });
    }).toPass({ timeout: 20_000 });
    const select = page.getByTestId("scope-select");
    await expect(select).toBeVisible();
    await expect(page.getByTestId("scope-warnings")).toContainText("1 個問題");
    await expect(note(page, "散落.md")).toBeVisible();

    // 開一篇，再切到別的專案：開啟中的筆記不受影響
    await expandFolder(page, "日誌");
    await note(page, "日誌/今天.md").click();
    await expect(page.getByTestId("where")).toHaveText("日誌/今天.md");

    await select.selectOption("project:a");
    await expandFolder(page, "專案甲");
    await expect(note(page, "專案甲/甲筆記.md")).toBeVisible();
    await expect(note(page, "專案乙/乙筆記.md")).toHaveCount(0);
    await expect(note(page, "散落.md")).toHaveCount(0);
    await expect(page.getByTestId("where")).toHaveText("日誌/今天.md");

    await select.selectOption("group:工作");
    await expandFolder(page, "專案乙");
    await expect(note(page, "專案乙/乙筆記.md")).toBeVisible();
    await expect(note(page, "日誌/今天.md")).toHaveCount(0);

    await select.selectOption("none");
    await expect(note(page, "散落.md")).toBeVisible();
    await expect(note(page, "專案甲/甲筆記.md")).toHaveCount(0);

    // Ctrl+K 的全文搜尋也只在範圍內
    await select.selectOption("project:b");
    await page.keyboard.press("Control+k");
    await page.keyboard.type("範圍關鍵字");
    const results = page.locator(".palette-list");
    await expect(results).toContainText("乙筆記");
    await expect(results).not.toContainText("甲筆記");
    await expect(results).not.toContainText("散落");
    await page.keyboard.press("Escape");

    // 重新整理後保留選擇；切回全部
    await page.reload();
    await expect(page.getByTestId("scope-select")).toHaveValue("project:b");
    await page.getByTestId("scope-select").selectOption("all");
    await expect(note(page, "散落.md")).toBeVisible();
  } finally {
    rmSync(settings, { force: true });
  }
});
