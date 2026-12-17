// T26（Web 部分）、T27、T30、W1–W10、W13。對真的服務跑。
import { expect, type Page, test } from "@playwright/test";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const vault = join(dirname(fileURLToPath(import.meta.url)), "..", ".e2e", "data", "vault");
const file = (path: string) => readFileSync(join(vault, path), "utf8");

/** 登入完成且檔案清單載入後，登入框消失 */
async function ready(page: Page) {
  await expect(page.getByTestId("password")).toHaveCount(0);
  await expect(page.getByTestId("files").locator("ul").first()).toBeAttached();
}

async function login(page: Page, hash = "") {
  await page.goto("/" + hash);
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await ready(page);
}

const editor = (page: Page) => page.getByRole("textbox", { name: "筆記內容" });
const state = (page: Page) => page.getByTestId("state");
const preview = (page: Page) => page.frameLocator("[data-testid=preview]");

async function create(page: Page, path: string) {
  await page.getByTestId("new").click();
  await page.getByTestId("menu-new-note").click();
  await page.getByTestId("ask-input").fill(path);
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText(path);
}

async function openNote(page: Page, path: string) {
  await page.locator(`button.note[title="${path}"]`).click();
  await expect(page.getByTestId("where")).toHaveText(path);
}

async function type(page: Page, text: string) {
  await editor(page).click();
  await page.keyboard.press("Control+End");
  await page.keyboard.insertText(text);
}

async function save(page: Page) {
  await editor(page).click();
  await page.keyboard.press("Control+s");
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

test("T27：錯誤密碼進不去；cookie 是 HttpOnly 的 __Host- cookie", async ({ page, context }) => {
  await page.goto("/");
  await page.getByTestId("password").fill("wrong-password");
  await page.getByTestId("login").click();
  await expect(page.getByTestId("login-error")).toContainText("密碼不對");
  await page.getByTestId("password").fill("e2e-password");
  await page.getByTestId("login").click();
  await ready(page);
  const [cookie] = await context.cookies();
  expect(cookie).toMatchObject({
    name: "__Host-mokura",
    httpOnly: true,
    secure: true,
    sameSite: "Strict",
  });
  expect(await page.evaluate(() => document.cookie)).toBe("");
});

test("W4：打字只存草稿，重新整理後還原，按儲存才寫入", async ({ page }) => {
  await login(page);
  await create(page, "工作/週報.md");
  await type(page, "中文內容，第一版");
  await expect(state(page)).toContainText("未儲存");
  await page.waitForTimeout(900);
  expect(file("工作/週報.md")).toBe("");

  page.once("dialog", (dialog) => void dialog.accept());
  await page.reload();
  await expect(editor(page)).toContainText("中文內容，第一版");
  await expect(page.getByTestId("message")).toContainText("草稿");
  await save(page);
  await expect(state(page)).toContainText("已儲存");
  expect(file("工作/週報.md")).toBe("中文內容，第一版");
});

test("E5：CRLF 與 BOM 的筆記編輯後格式不變", async ({ page }) => {
  writeFileSync(join(vault, "windows.md"), "\uFEFF第一行\r\n第二行\r\n");
  await login(page);
  await openNote(page, "windows.md");
  await type(page, "第三行\n");
  await save(page);
  await expect(state(page)).toContainText("已儲存");
  expect(file("windows.md")).toBe("\uFEFF第一行\r\n第二行\r\n第三行\r\n");
});

test("T26：兩個分頁同改一篇，衝突時兩份都留下", async ({ browser }) => {
  const context = await browser.newContext();
  const first = await context.newPage();
  await login(first);
  await create(first, "會議.md");
  await type(first, "起點");
  await save(first);
  await expect(state(first)).toContainText("已儲存");

  const second = await context.newPage();
  await second.goto("/#/" + encodeURIComponent("會議.md"));
  await expect(editor(second)).toContainText("起點");
  await expect(second.getByTestId("others")).toContainText("也在別處開啟");

  await type(first, "\n甲的修改");
  await save(first);
  await expect(state(first)).toContainText("已儲存");
  await type(second, "\n乙的修改");
  await save(second);
  await expect(second.getByTestId("dialog")).toContainText("版本衝突");
  await expect(second.getByTestId("dialog")).toContainText("甲的修改");
  await second.getByTestId("choice-copy").click();
  await expect(second.getByTestId("message")).toContainText("另存為");
  expect(file("會議.md")).toBe("起點\n甲的修改");
  const copy = readdirSync(vault).find((name) => name.startsWith("會議 (衝突 "));
  expect(copy).toBeTruthy();
  expect(file(copy!)).toContain("乙的修改");
  expect(file(copy!)).toContain('conflict_of: "會議.md"');

  // 以我的版本為準
  await type(first, "\n甲再改");
  await type(second, "\n乙再改");
  await save(second);
  await expect(state(second)).toContainText("已儲存");
  await save(first);
  await first.getByTestId("choice-mine").click();
  await expect(state(first)).toContainText("已儲存");
  expect(file("會議.md")).toContain("甲再改");
  await context.close();
});

test("T30、W5：預覽不執行腳本、不連外；wikilink 可跳轉", async ({ page }) => {
  const outside: string[] = [];
  page.on("request", (request) => {
    const url = new URL(request.url());
    // 這台開發機的防毒會把自己的腳本注入每個網頁，不是 Mokura 發出的請求
    const injected = url.hostname.endsWith(".kaspersky-labs.com");
    if (!["localhost", "127.0.0.1"].includes(url.hostname) && url.protocol.startsWith("http") && !injected) {
      outside.push(request.url());
    }
  });
  writeFileSync(join(vault, "目標.md"), "跳到了這裡\n");
  writeFileSync(
    join(vault, "惡意.md"),
    [
      "# 樣本",
      "[[目標]]",
      "![遠端](https://tracker.example/p.png)",
      '<img src="https://tracker.example/raw.png" onerror="parent.pwned=1">',
      "<script>parent.pwned=1; top.pwned=1</script>",
      "<style>@import url(https://tracker.example/x.css);</style>",
      '<iframe src="https://tracker.example/frame"></iframe>',
      "[壞](javascript:parent.pwned=1)",
      "[附件連結](attachments/doc.png)",
    ].join("\n\n"),
  );
  await login(page);
  await openNote(page, "惡意.md");
  await expect(preview(page).locator("h1")).toHaveText("樣本");
  await expect(preview(page).getByText("遠端圖片：")).toBeVisible();
  await page.waitForTimeout(500);
  expect(await page.evaluate(() => (window as unknown as { pwned?: number }).pwned)).toBeUndefined();
  expect(await preview(page).locator("body script, body iframe, body style, img[src], [onerror]").count()).toBe(0);
  expect(outside).toEqual([]);
  // 點附件開新視窗，預覽本身不可被導覽走
  const popup = page.waitForEvent("popup");
  await preview(page).getByRole("link", { name: "附件連結" }).click();
  await (await popup).close();
  await expect(preview(page).locator("h1")).toHaveText("樣本");
  await preview(page).getByRole("link", { name: "目標" }).click();
  await expect(page.getByTestId("where")).toHaveText("目標.md");
  await expect(editor(page)).toContainText("跳到了這裡");
});

test("W6：貼上圖片存成附件並插入相對連結", async ({ page }) => {
  await login(page);
  await create(page, "甲/乙/圖.md");
  await editor(page).click();
  await page.evaluate(() => {
    const png = Uint8Array.from(
      atob("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="),
      (c) => c.charCodeAt(0),
    );
    const data = new DataTransfer();
    data.items.add(new File([png], "shot.png", { type: "image/png" }));
    document
      .querySelector(".cm-content")!
      .dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true }));
  });
  await expect(editor(page)).toContainText("![](../../attachments/image-");
  // 預覽載得到本機圖片
  const image = preview(page).locator("img");
  await expect(image).toHaveCount(1);
  await expect
    .poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth))
    .toBe(1);
});

test("W2、W8、W7：改名、歷程還原、刪除與找回、搜尋", async ({ page }) => {
  await login(page);
  await create(page, "草案.md");
  await type(page, "初版的獨特字串");
  await save(page);
  await expect(state(page)).toContainText("已儲存");
  await type(page, "\n第二版");
  await save(page);
  await expect(state(page)).toContainText("已儲存");

  await openDocMenu(page);
  await page.getByTestId("move").click();
  await page.getByTestId("ask-input").fill("定稿/正式版.md");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("定稿/正式版.md");
  expect(existsSync(join(vault, "草案.md"))).toBe(false);

  await page.getByTestId("history").click();
  const versions = page.getByTestId("versions").locator("li");
  await expect(versions).toHaveCount(4);
  // 最舊的是建立（空白），倒數第二是初版
  await versions.nth(2).getByRole("button", { name: "還原" }).click();
  await page.getByTestId("dialog").last().getByTestId("choice-ok").click();
  await expect(page.getByTestId("message")).toContainText("已還原");
  expect(file("定稿/正式版.md")).toBe("初版的獨特字串");

  await page.getByTestId("quick-open").click();
  await page.getByTestId("palette-input").fill("獨特字串");
  await expect(page.getByTestId("palette-list")).toContainText("定稿/正式版.md");
  await page.keyboard.press("Escape");
  await expect(page.getByTestId("palette")).toHaveCount(0);

  await openDocMenu(page);
  await page.getByTestId("delete").click();
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("where")).toHaveText("沒有開啟筆記");
  expect(existsSync(join(vault, "定稿/正式版.md"))).toBe(false);
  await openMoreMenu(page);
  await page.getByTestId("deleted").click();
  await page
    .locator("li", { hasText: "定稿/正式版.md" })
    .getByRole("button", { name: "還原" })
    .click();
  await expect(page.getByTestId("where")).toHaveText("定稿/正式版.md");
  expect(file("定稿/正式版.md")).toBe("初版的獨特字串");
});

test("W4、WEB-16：斷線時保留草稿，恢復後按儲存才送出", async ({ page, context }) => {
  await login(page);
  await create(page, "離線.md");
  await context.setOffline(true);
  await type(page, "斷線時寫的");
  // 預覽的請求離線時也會讓提示出現，要等儲存本身失敗才能恢復連線
  const refused = page.waitForEvent("requestfailed", (request) => request.method() === "PUT");
  await save(page);
  await refused;
  await expect(page.getByTestId("message")).toContainText("連不到伺服器");
  await expect(state(page)).toContainText("離線");
  expect(file("離線.md")).toBe("");
  await context.setOffline(false);
  await page.waitForTimeout(1500);
  expect(file("離線.md")).toBe("");
  await save(page);
  await expect(state(page)).toContainText("已儲存");
  expect(file("離線.md")).toBe("斷線時寫的");
});

test("W13：agent 提案在 Web 接受", async ({ page, request }) => {
  await login(page);
  await create(page, "原文.md");
  await type(page, "原本的句子");
  await save(page);
  await expect(state(page)).toContainText("已儲存");

  await openMoreMenu(page);
  await page.getByTestId("settings-btn").click();
  await page.getByTestId("token-new").click();
  await page.getByTestId("token-label").fill("bot");
  await page.getByTestId("token-kind").selectOption("agent");
  await page.getByTestId("token-scope").selectOption("write");
  await page.getByTestId("token-issue").click();
  await expect(page.getByTestId("secret")).toContainText("mok_");
  const token = (await page.getByTestId("secret").textContent())!;
  await page.getByTestId("token-done").click();
  await page.getByTestId("settings-close").click();

  const headers = { authorization: `Bearer ${token}` };
  const note = await (await request.get("/api/v1/notes/" + encodeURIComponent("原文.md"), { headers })).json();
  const proposed = await request.post("/api/v1/proposals", {
    headers,
    data: { kind: "edit", path: "原文.md", base_hash: note.hash, content: "改過的句子", reason: "更清楚" },
  });
  expect(proposed.status()).toBe(201);

  await openMoreMenu(page);
  await page.getByTestId("show-proposals").click();
  const row = page.getByTestId("proposals").locator("li", { hasText: "修改 原文.md" });
  await row.getByRole("button", { name: "查看" }).click();
  await expect(page.getByTestId("side-panel")).toContainText("改過的句子");
  await row.getByRole("button", { name: "接受" }).click();
  await expect(page.getByTestId("message")).toContainText("已接受");
  expect(file("原文.md")).toBe("改過的句子");
});

test("WEB-02、DL-021：有草稿時登出先提示；捨棄後清除瀏覽器資料", async ({ page }) => {
  await login(page);
  await create(page, "未存.md");
  await type(page, "還沒存的東西");
  await page.waitForTimeout(800);
  await openMoreMenu(page);
  await page.getByTestId("logout").click();
  await expect(page.getByTestId("dialog")).toContainText("未存.md");
  await page.getByTestId("choice-cancel").click();
  await expect(editor(page)).toContainText("還沒存的東西");
  page.on("dialog", (dialog) => void dialog.accept());
  await openMoreMenu(page);
  await page.getByTestId("logout").click();
  await page.getByTestId("choice-discard").click();
  await expect(page.getByTestId("password")).toBeVisible();
  await login(page);
  await openNote(page, "未存.md");
  await expect(editor(page)).not.toContainText("還沒存的東西");
});

test("T20、T28：改名時列出受影響檔案；分享頁不需登入且只看得到該篇", async ({ page, browser }) => {
  writeFileSync(join(vault, "被連結.md"), "內容\n");
  writeFileSync(join(vault, "連出去.md"), "見 [[被連結]]\n");
  await login(page);
  await openNote(page, "被連結.md");
  await openDocMenu(page);
  await page.getByTestId("move").click();
  await page.getByTestId("ask-input").fill("換了名字.md");
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("affected")).toContainText("連出去.md");
  await page.getByTestId("choice-update").click();
  await expect(page.getByTestId("where")).toHaveText("換了名字.md");
  expect(file("連出去.md")).toBe("見 [[換了名字]]\n");

  await openMoreMenu(page);
  await page.getByTestId("shares").click();
  await page.getByTestId("share-create").click();
  await expect(page.getByTestId("share-url")).toContainText("/s/");
  const url = (await page.getByTestId("share-url").textContent())!;
  const guest = await (await browser.newContext()).newPage();
  await guest.goto(url);
  await expect(guest.locator("body")).toContainText("內容");
  expect(await guest.locator("script").evaluateAll((nodes) => nodes.filter((n) => !n.getAttribute("src")?.includes("kaspersky")).length)).toBe(0);
  await page.getByTestId("share-list").getByRole("button", { name: "撤銷" }).click();
  await expect(page.getByTestId("side-panel")).toContainText("已撤銷");
  expect((await guest.goto(url))!.status()).toBe(404);
});

test("W19、F36：首頁短記錄新增、重新整理後仍在、編輯與刪除", async ({ page }) => {
  await login(page);
  const input = page.getByTestId("memo-input");
  await expect(input).toBeVisible();

  // Shift+Enter 換行不送出；中文輸入法組字中按 Enter 不可送出
  await input.click();
  await input.fill("第一行");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.insertText("第二行");
  await input.evaluate((el) => {
    el.dispatchEvent(new CompositionEvent("compositionstart", { data: "中文" }));
    el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true }));
    el.dispatchEvent(new CompositionEvent("compositionend", { data: "中文" }));
  });
  await expect(page.getByTestId("memo-card")).toHaveCount(0);

  // 正常按 Enter 送出
  await page.keyboard.press("Enter");
  const card = page.getByTestId("memo-card").first();
  await expect(card).toContainText("第一行");
  await expect(card).toContainText("第二行");
  await expect(page.getByTestId("memo-pending-item")).toHaveCount(0);

  // 重新整理後仍在
  await page.reload();
  await ready(page);
  await expect(page.getByTestId("memo-card").first()).toContainText("第一行");

  // 單則編輯
  await page.getByTestId("memo-card").first().getByTestId("memo-edit").click();
  const editBox = page.getByTestId("memo-edit-input");
  await editBox.fill("已編輯短記錄");
  await page.getByTestId("memo-edit-save").click();
  await expect(page.getByTestId("memo-card").first()).toContainText("已編輯短記錄");

  // 單則刪除
  await page.getByTestId("memo-card").first().getByTestId("memo-delete").click();
  await page.getByTestId("choice-ok").click();
  await expect(page.getByTestId("memo-card")).toHaveCount(0);
});
