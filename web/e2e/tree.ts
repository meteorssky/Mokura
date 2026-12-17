// 左側檔案樹的資料夾預設收合（DL-109）：測試要點到資料夾裡的項目前，先依序展開通往它的每一層資料夾。
import { expect, type Page } from "@playwright/test";

/** 展開 folder 本身與它的上層資料夾（已展開的不動） */
export async function expandFolder(page: Page, folder: string, timeout = 5_000): Promise<void> {
  let prefix = "";
  for (const seg of folder.split("/").filter(Boolean)) {
    prefix = prefix ? `${prefix}/${seg}` : seg;
    const summary = page.locator(`summary.tree-folder[data-folder="${prefix}"]`);
    await expect(summary).toBeVisible({ timeout });
    const isOpen = () => summary.evaluate((s) => (s.parentElement as HTMLDetailsElement).open);
    if (!(await isOpen())) {
      await summary.click();
      await expect.poll(isOpen, { timeout }).toBe(true);
    }
  }
}
