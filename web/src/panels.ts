// 側面板內容：歷程、最近刪除、提案審核、分享連結（WEB-05、09、11、13、14）。

import { type Api, ApiError, Offline } from "./api";
import { diffView } from "./editor";
import { ask, button, confirmed, copyButton, h } from "./ui";

export type PanelKind = "history" | "deleted" | "proposals" | "shares";

export interface Host {
  api: Api;
  /** 目前開啟的筆記 */
  current: () => { path: string; text: string } | null;
  open: (path: string) => Promise<void>;
  refresh: () => Promise<void>;
  notify: (message: string, kind?: "info" | "success" | "warn" | "error") => void;
  openPanel: (
    kind: PanelKind,
    title: string,
    load: (body: HTMLElement, setWide: (wide: boolean) => void) => Promise<void>,
    toggle?: boolean,
  ) => Promise<void>;
  closePanel: () => void;
}

function emptyState(title: string, detail?: string): HTMLElement {
  return h(
    "div",
    { className: "panel-empty" },
    h("p", { className: "panel-empty-title", textContent: title }),
    detail ? h("p", { className: "panel-empty-desc", textContent: detail }) : null,
  );
}

function errorBox(error: unknown): HTMLElement {
  const text =
    error instanceof Offline
      ? "目前連不到伺服器，無法載入資料。"
      : error instanceof ApiError
        ? `${error.message}${error.body.hint ? `（${error.body.hint}）` : ""}`
        : `載入失敗：${String(error)}`;
  return h("div", { className: "panel-error", attrs: { role: "alert" }, textContent: text });
}

const CHANGE_LABELS: Record<string, { text: string; tone: "neutral" | "accent" | "warn" | "danger" | "ok" }> = {
  A: { text: "新增", tone: "ok" },
  M: { text: "修改", tone: "neutral" },
  R: { text: "改名", tone: "accent" },
  D: { text: "刪除", tone: "danger" },
};

function optional<T>(value: T | null): T[] {
  return value ? [value] : [];
}

export function changeBadge(change: string): HTMLElement | null {
  const known = CHANGE_LABELS[change];
  return known ? badge(known.text, known.tone) : null;
}

function badge(text: string, tone: "neutral" | "accent" | "warn" | "danger" | "ok" = "neutral"): HTMLElement {
  return h("span", { className: `badge badge-${tone}`, textContent: text });
}

function selectText(element: HTMLElement) {
  try {
    const selection = window.getSelection();
    if (!selection) return;
    const range = document.createRange();
    range.selectNodeContents(element);
    selection.removeAllRanges();
    selection.addRange(range);
  } catch {
    // 略過選取失敗
  }
}

export async function history(host: Host, toggle = false) {
  const note = host.current();
  if (!note) return host.notify("先開啟一篇筆記", "info");
  const notePath = note.path;
  await host.openPanel(
    "history",
    `歷程：${notePath}`,
    async (body, setWide) => {
      const versions = await host.api.history(notePath);
      if (!versions.length) {
        body.replaceChildren(emptyState("尚無版本紀錄", "按下儲存後會建立第一個 Git 版本。"));
        return;
      }
      const detail = h("div", { className: "detail" });
      const list = h(
        "ul",
        { className: "rows panel-rows", testid: "versions" },
        ...versions.map((version) =>
          h(
            "li",
            { className: "row-card" },
            h(
              "div",
              { className: "row-main" },
              h("span", { className: "row-title", textContent: version.time.replace("T", " ").slice(0, 19) }),
              ...optional(changeBadge(version.change)),
              badge(version.source),
            ),
            h(
              "div",
              { className: "row-actions" },
              button(
                "比較",
                async () => {
                  try {
                    detail.replaceChildren(h("p", { className: "loading-inline", textContent: "載入差異中…" }));
                    const content = await host.api.version(notePath, version.commit);
                    if (!detail.isConnected) return;
                    const live = host.current();
                    if (!live || live.path !== notePath) return;
                    setWide(true);
                    const before = content.replace(/^\uFEFF/, "").replaceAll("\r\n", "\n");
                    detail.replaceChildren(
                      h("p", { className: "diff-caption", textContent: "上／左：這個版本　下／右：目前編輯中的內容" }),
                      ...(before === live.text
                        ? [
                            h("p", {
                              className: "diff-same",
                              textContent: "這個版本與目前編輯中的內容完全相同，沒有差異（例如只是改名或搬移的版本）。",
                            }),
                          ]
                        : []),
                      diffView(before, live.text),
                    );
                  } catch (error) {
                    if (detail.isConnected) detail.replaceChildren(errorBox(error));
                  }
                },
                { variant: "ghost" },
              ),
              button("還原", async () => {
                const live = host.current();
                if (!live || live.path !== notePath) return;
                if (!(await confirmed("還原這個版本？", "會以它建立一個新版本，不改寫歷史。", "還原"))) return;
                await host.api.restore(notePath, version.commit);
                host.closePanel();
                await host.open(notePath);
                host.notify("已還原", "success");
              }),
            ),
          ),
        ),
      );
      body.replaceChildren(list, detail);
    },
    toggle,
  );
}

export async function deleted(host: Host, toggle = false) {
  await host.openPanel(
    "deleted",
    "最近刪除",
    async (body) => {
      const entries = await host.api.deleted();
      if (!entries.length) {
        body.replaceChildren(emptyState("沒有刪除的筆記", "刪除的筆記可在這裡從 Git 歷程還原。"));
        return;
      }
      const list = h(
        "ul",
        { className: "rows panel-rows" },
        ...entries.map((entry) =>
          h(
            "li",
            { className: "row-card" },
            h(
              "div",
              { className: "row-main" },
              h("span", { className: "row-title", textContent: entry.path }),
              h("span", { className: "row-meta", textContent: `刪除於 ${entry.time.slice(0, 10)}` }),
            ),
            h(
              "div",
              { className: "row-actions" },
              button(
                "還原",
                async () => {
                  await host.api.restore(entry.path, entry.commit);
                  host.closePanel();
                  await host.refresh();
                  await host.open(entry.path);
                  host.notify("已還原刪除的筆記", "success");
                },
                { variant: "primary" },
              ),
            ),
          ),
        ),
      );
      body.replaceChildren(list);
    },
    toggle,
  );
}

export async function proposals(host: Host, toggle = false) {
  await host.openPanel(
    "proposals",
    "agent 提案",
    async (body, setWide) => {
      const entries = await host.api.proposals();
      if (!entries.length) {
        body.replaceChildren(emptyState("沒有待審核的提案", "agent 送來的筆記或修改建議會出現在這裡。"));
        return;
      }
      const detail = h("div", { className: "detail" });
      const list = h(
        "ul",
        { className: "rows panel-rows", testid: "proposals" },
        ...entries.map((proposal) => {
          const target = proposal.proposal_for;
          const row = h(
            "li",
            { className: "row-card" },
            h(
              "div",
              { className: "row-main" },
              h("span", {
                className: "row-title",
                textContent: `${proposal.agent ?? "?"}：${target ? `修改 ${target}` : `新筆記 ${proposal.path}`}`,
              }),
              h(
                "div",
                { className: "row-badges" },
                proposal.reason ? h("span", { className: "row-meta", textContent: proposal.reason }) : null,
                proposal.stale ? badge("原筆記已改變", "warn") : null,
              ),
            ),
            h(
              "div",
              { className: "row-actions" },
              button(
                "查看",
                async () => {
                  try {
                    detail.replaceChildren(h("p", { className: "loading-inline", textContent: "載入差異中…" }));
                    const content = (await host.api.read(proposal.path)).content;
                    const bodyText = content.replace(/^---\n[\s\S]*?\n---\n\n?/, "").replaceAll("\r\n", "\n");
                    const original = target ? (await host.api.read(target)).content.replaceAll("\r\n", "\n") : "";
                    if (!detail.isConnected) return;
                    setWide(true);
                    detail.replaceChildren(
                      h("p", { className: "diff-caption", textContent: "上／左：原筆記　下／右：提案內容" }),
                      diffView(original, bodyText),
                    );
                  } catch (error) {
                    if (detail.isConnected) detail.replaceChildren(errorBox(error));
                  }
                },
                { variant: "ghost" },
              ),
              button(
                "接受",
                async () => {
                  const to = target ? undefined : await ask("放到哪裡？", proposal.path.split("/").pop() ?? "");
                  if (to === null) return;
                  try {
                    await host.api.accept(proposal.path, to);
                  } catch (error) {
                    if (error instanceof ApiError) return host.notify(error.message, "error");
                    throw error;
                  }
                  row.remove();
                  detail.replaceChildren();
                  setWide(false);
                  if (!list.children.length) {
                    body.replaceChildren(emptyState("沒有待審核的提案", "所有提案都已處理完畢。"));
                  }
                  await host.refresh();
                  host.notify("已接受", "success");
                },
                { variant: "primary" },
              ),
              button(
                "拒絕",
                async () => {
                  await host.api.reject(proposal.path);
                  row.remove();
                  detail.replaceChildren();
                  setWide(false);
                  if (!list.children.length) {
                    body.replaceChildren(emptyState("沒有待審核的提案", "所有提案都已處理完畢。"));
                  }
                  await host.refresh();
                  host.notify("已拒絕提案", "info");
                },
                { variant: "danger" },
              ),
            ),
          );
          return row;
        }),
      );
      body.replaceChildren(list, detail);
    },
    toggle,
  );
}

/** 唯讀分享連結（WEB-13、W9） */
export async function shares(host: Host, toggle = false) {
  const note = host.current();
  const notePath = note?.path ?? null;
  await host.openPanel(
    "shares",
    "分享連結",
    async (body) => {
      const createdUrl = h("p", { className: "secret-value", testid: "share-url" });
      let lastUrl = "";
      const createdBox = h(
        "div",
        { className: "secret-box", hidden: true },
        createdUrl,
        copyButton(() => lastUrl, "複製連結", () => {
          selectText(createdUrl);
          host.notify("無法自動複製（例如明文 HTTP 環境），請選取上方網址手動複製（Ctrl+C）。", "warn");
        }),
      );
      const list = h("ul", { className: "rows panel-rows", testid: "share-list" });
      const emptyNotice = emptyState("尚無分享連結", "建立的區網唯讀連結會列在這裡，可隨時撤銷。");
      const day = (seconds: number | null) =>
        seconds ? new Date(seconds * 1000).toISOString().slice(0, 10) : "無期限";

      const load = async () => {
        const items = await host.api.shares();
        emptyNotice.hidden = items.length > 0;
        list.hidden = items.length === 0;
        list.replaceChildren(
          ...items.map((share) =>
            h(
              "li",
              { className: "row-card" },
              h(
                "div",
                { className: "row-main" },
                h("span", { className: "row-title", textContent: share.path }),
                h(
                  "div",
                  { className: "row-badges" },
                  share.revoked ? badge("已撤銷", "danger") : badge("有效", "ok"),
                  h("span", { className: "row-meta", textContent: `到期 ${day(share.expires)}` }),
                ),
              ),
              share.revoked === null &&
                h(
                  "div",
                  { className: "row-actions" },
                  button(
                    "撤銷",
                    async () => {
                      await host.api.revokeShare(share.id);
                      await load();
                    },
                    { variant: "danger" },
                  ),
                ),
            ),
          ),
        );
      };

      const days = h("input", {
        type: "number",
        min: "1",
        max: "730",
        value: "7",
        className: "field-input field-days",
        testid: "share-days",
        attrs: { "aria-label": "有效天數" },
      });
      const create =
        notePath &&
        button(
          `分享「${notePath}」`,
          async () => {
            const live = host.current();
            const targetPath = live?.path ?? notePath;
            const { url } = await host.api.share(targetPath, Number(days.value) || undefined);
            lastUrl = new URL(url, location.origin).href;
            createdUrl.textContent = lastUrl;
            createdBox.hidden = false;
            await load();
          },
          { testid: "share-create", variant: "primary", icon: "share" },
        );

      await load();
      body.replaceChildren(
        h(
          "div",
          { className: "panel-form" },
          h("p", {
            className: "panel-hint",
            textContent: "區網內唯讀存取，不需登入。網址只顯示這一次，改名或刪除筆記時分享會自動撤銷。",
          }),
          notePath
            ? h(
                "div",
                { className: "form-row" },
                h("label", { className: "field-inline", textContent: "有效天數" }),
                days,
                create!,
              )
            : h("p", { className: "panel-empty-desc", textContent: "開啟一篇筆記才能建立新的分享連結。" }),
        ),
        createdBox,
        emptyNotice,
        list,
      );
    },
    toggle,
  );
}
