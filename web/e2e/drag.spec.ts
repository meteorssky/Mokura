// W2、DL-110（issue #181）：左側清單拖拉搬移筆記。放下後先確認（名稱、來源、目的地、會更新的連結），
// 確認才搬移；取消、同名拒絕、拖到原資料夾都不動檔案；未儲存的草稿跟著筆記走；短記錄每日檔不可拖；
// 停留在收合的資料夾上自動展開。
import { expect, type Page, test } from "@playwright/test";
import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { expandFolder } from "./tree";

const e2eRoot = dirname(fileURLToPath(import.meta.url));
const shotDir = join(e2eRoot, "..", "..", "output", "ui", "drag");

const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");
const FIXTURE_DIRS = ["拖曳來源", "拖曳目的地", "拖曳延遲"];

async function login(page: Page) {
  await page.goto("/");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

const note = (page: Page, path: string) => page.locator(`button.note[title="${path}"]`);
const summaryOf = (page: Page, folder: string) =>
  page.locator(`summary.tree-folder[data-folder="${folder}"]`);
const folderOpen = (page: Page, folder: string) =>
  summaryOf(page, folder).evaluate((s) => (s.parentElement as HTMLDetailsElement).open);
const file = (rel: string) => readFileSync(join(vault, rel), "utf8");

function writeFixture(rel: string, body: string) {
  const full = join(vault, rel);
  mkdirSync(dirname(full), { recursive: true });
  writeFileSync(full, body);
}

/** 把清單中的筆記拖到資料夾（folder 為空字串時拖到根目錄） */
async function dragNoteTo(page: Page, from: string, folder: string) {
  const target = folder ? summaryOf(page, folder) : page.getByTestId("files");
  await note(page, from).dragTo(target);
}

/** 準備三個資料夾的筆記與目的地，回傳頁面（已登入、清單已展開來源資料夾） */
async function setupTree(page: Page) {
  writeFixture("拖曳來源/要搬的.md", "# 要搬的\n內容\n");
  writeFixture("拖曳來源/連結者.md", "見 [[拖曳來源/要搬的]]\n");
  writeFixture("拖曳目的地/其他.md", "# 其他\n");
  await login(page);
  await expect(async () => {
    await page.reload();
    await expect(note(page, "拖曳來源/要搬的.md")).toHaveCount(1, { timeout: 1000 });
    await expect(note(page, "拖曳目的地/其他.md")).toHaveCount(1, { timeout: 1000 });
  }).toPass({ timeout: 20_000 });
  await expandFolder(page, "拖曳來源");
  await expandFolder(page, "拖曳目的地");
}

test.beforeEach(() => {
  for (const dir of FIXTURE_DIRS) rmSync(join(vault, dir), { recursive: true, force: true });
});

test.afterEach(() => {
  for (const dir of FIXTURE_DIRS) rmSync(join(vault, dir), { recursive: true, force: true });
});

test("W2、DL-110：拖到資料夾後先確認，確認搬移並更新連結", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);

  await dragNoteTo(page, "拖曳來源/要搬的.md", "拖曳目的地");
  const dialog = page.getByTestId("dialog");
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId("move-summary")).toContainText("拖曳來源/要搬的.md");
  await expect(page.getByTestId("move-summary")).toContainText("拖曳目的地/要搬的.md");
  await expect(page.getByTestId("affected")).toContainText("連結者.md");
  // 確認前不搬移
  expect(file("拖曳來源/要搬的.md")).toBe("# 要搬的\n內容\n");

  await page.getByTestId("choice-update").click();
  await expect(note(page, "拖曳目的地/要搬的.md")).toHaveCount(1);
  await expect(note(page, "拖曳來源/要搬的.md")).toHaveCount(0);
  expect(file("拖曳目的地/要搬的.md")).toBe("# 要搬的\n內容\n");
  expect(file("拖曳來源/連結者.md")).toContain("拖曳目的地/要搬的");
  await expect(page.getByTestId("message")).toContainText("已搬移到 拖曳目的地/要搬的.md");
});

test("W2、DL-110：確認視窗取消後檔案完全不動", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);

  await dragNoteTo(page, "拖曳來源/要搬的.md", "拖曳目的地");
  await expect(page.getByTestId("dialog")).toBeVisible();
  await page.getByTestId("choice-cancel").click();
  await expect(page.getByTestId("dialog")).toHaveCount(0);
  await expect(note(page, "拖曳來源/要搬的.md")).toHaveCount(1);
  await expect(note(page, "拖曳目的地/要搬的.md")).toHaveCount(0);
  expect(file("拖曳來源/要搬的.md")).toBe("# 要搬的\n內容\n");
  expect(file("拖曳來源/連結者.md")).toBe("見 [[拖曳來源/要搬的]]\n");
});

test("W2、DL-110：目的地已有同名筆記時拒絕，兩份都不變", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);
  writeFixture("拖曳目的地/要搬的.md", "# 目的地的版本\n");
  await expect(async () => {
    await page.reload();
    await expect(note(page, "拖曳目的地/要搬的.md")).toHaveCount(1, { timeout: 1000 });
  }).toPass({ timeout: 20_000 });
  await expandFolder(page, "拖曳來源");
  await expandFolder(page, "拖曳目的地");

  await dragNoteTo(page, "拖曳來源/要搬的.md", "拖曳目的地");
  await expect(page.getByTestId("message")).toContainText("目的地已有同名筆記");
  await expect(page.getByTestId("dialog")).toHaveCount(0);
  expect(file("拖曳來源/要搬的.md")).toBe("# 要搬的\n內容\n");
  expect(file("拖曳目的地/要搬的.md")).toBe("# 目的地的版本\n");
});

test("W2、DL-110：拖到原資料夾或原位置不動作", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);

  await dragNoteTo(page, "拖曳來源/要搬的.md", "拖曳來源");
  await expect(page.getByTestId("dialog")).toHaveCount(0);
  await expect(note(page, "拖曳來源/要搬的.md")).toHaveCount(1);
  expect(file("拖曳來源/要搬的.md")).toBe("# 要搬的\n內容\n");
});

test("W2、DL-110：拖曳的是目前開著的筆記時，未儲存的內容跟著搬到新位置", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);

  await note(page, "拖曳來源/要搬的.md").click();
  await expect(page.getByTestId("where")).toHaveText("拖曳來源/要搬的.md");
  const editor = page.getByRole("textbox", { name: "筆記內容" });
  await editor.click();
  await page.keyboard.press("End");
  await page.keyboard.insertText("還沒存的草稿");

  await dragNoteTo(page, "拖曳來源/要搬的.md", "拖曳目的地");
  await expect(page.getByTestId("dialog")).toBeVisible();
  // 有連結指向它，選「只搬移」：連結不改寫，草稿照樣跟著走
  await expect(page.getByTestId("affected")).toContainText("連結者.md");
  await page.getByTestId("choice-keep").click();
  await expect(page.getByTestId("where")).toHaveText("拖曳目的地/要搬的.md");
  await expect(editor).toContainText("還沒存的草稿");
  expect(file("拖曳目的地/要搬的.md")).toBe("# 要搬的\n內容\n");
  expect(file("拖曳來源/連結者.md")).toBe("見 [[拖曳來源/要搬的]]\n");
});

test("W2、DL-110：短記錄每日檔不可拖，只拖一般筆記", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);
  writeFixture("journal/2026/2026-03-20.md", "# 短記錄\n");
  await expect(async () => {
    await page.reload();
    await expect(note(page, "journal/2026/2026-03-20.md")).toHaveCount(1, { timeout: 1000 });
  }).toPass({ timeout: 20_000 });
  await expandFolder(page, "journal/2026");

  expect(await note(page, "journal/2026/2026-03-20.md").evaluate((el) => (el as HTMLButtonElement).draggable)).toBe(false);
  // 資料夾不可拖（只拖筆記）
  expect(await summaryOf(page, "拖曳來源").evaluate((el) => (el as HTMLElement).draggable)).toBe(false);
  expect(await note(page, "拖曳來源/要搬的.md").evaluate((el) => (el as HTMLButtonElement).draggable)).toBe(true);
  await dragNoteTo(page, "journal/2026/2026-03-20.md", "拖曳目的地");
  await expect(page.getByTestId("dialog")).toHaveCount(0);
  expect(file("journal/2026/2026-03-20.md")).toBe("# 短記錄\n");
  rmSync(join(vault, "journal", "2026", "2026-03-20.md"), { force: true });
});

test("W2、DL-110：拖到收合的資料夾上停留會自動展開，並標示目的地", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);
  writeFixture("拖曳延遲/深處.md", "# 深處\n");
  await expect(async () => {
    await page.reload();
    await expect(note(page, "拖曳延遲/深處.md")).toHaveCount(1, { timeout: 1000 });
  }).toPass({ timeout: 20_000 });
  await expandFolder(page, "拖曳來源");
  await expect.poll(() => folderOpen(page, "拖曳延遲")).toBe(false);

  const source = note(page, "拖曳來源/要搬的.md");
  const delay = summaryOf(page, "拖曳延遲");
  const from = await source.boundingBox();
  const to = await delay.boundingBox();
  expect(from && to).toBeTruthy();
  await page.mouse.move(from!.x + 20, from!.y + from!.height / 2);
  await page.mouse.down();
  await page.mouse.move(from!.x + 30, from!.y + from!.height / 2 + 6, { steps: 4 });
  await page.mouse.move(to!.x + 30, to!.y + to!.height / 2, { steps: 12 });
  await expect(delay).toHaveClass(/is-drop-target/);
  await expect.poll(() => folderOpen(page, "拖曳延遲"), { timeout: 3_000 }).toBe(true);
  mkdirSync(shotDir, { recursive: true });
  await page.screenshot({ path: join(shotDir, "drag-hover-1280x800.png") });
  await page.mouse.up();
  await expect(page.getByTestId("dialog")).toBeVisible();
  await page.getByTestId("choice-cancel").click();
  expect(file("拖曳來源/要搬的.md")).toBe("# 要搬的\n內容\n");
});

test("W2、DL-110：拖到清單的空白處即搬到根目錄，確認後搬移", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);
  const files = page.getByTestId("files");
  const box = await files.boundingBox();
  expect(box).not.toBeNull();

  // 拖到清單最底部的空白處（根目錄）
  await note(page, "拖曳來源/要搬的.md").dragTo(files, {
    targetPosition: { x: Math.floor(box!.width / 2), y: Math.floor(box!.height - 6) },
  });
  await expect(page.getByTestId("dialog")).toBeVisible();
  await expect(page.getByTestId("move-summary")).toContainText("要搬的.md");
  await page.getByTestId("choice-keep").click();
  await expect(note(page, "要搬的.md")).toHaveCount(1);
  await expect(note(page, "拖曳來源/要搬的.md")).toHaveCount(0);
  expect(file("要搬的.md")).toBe("# 要搬的\n內容\n");
  rmSync(join(vault, "要搬的.md"), { force: true });
});

test("W2、DL-110：沒有連結指向的筆記，確認視窗只有搬移與取消", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await setupTree(page);
  writeFixture("拖曳來源/沒人連的.md", "# 沒人連的\n");
  await expect(async () => {
    await page.reload();
    await expect(note(page, "拖曳來源/沒人連的.md")).toHaveCount(1, { timeout: 1000 });
  }).toPass({ timeout: 20_000 });
  await expandFolder(page, "拖曳來源");

  await dragNoteTo(page, "拖曳來源/沒人連的.md", "拖曳目的地");
  await expect(page.getByTestId("dialog")).toBeVisible();
  await expect(page.getByTestId("affected")).toHaveCount(0);
  await expect(page.getByTestId("choice-keep")).toHaveCount(0);
  await page.getByTestId("choice-ok").click();
  await expect(note(page, "拖曳目的地/沒人連的.md")).toHaveCount(1);
  expect(file("拖曳目的地/沒人連的.md")).toBe("# 沒人連的\n");
});
