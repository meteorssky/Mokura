// 設定頁：主工作區的整頁檢視（外觀、連線與資料、API token、鍵盤快捷鍵、關於）。

import { type Api, ApiError, type Capabilities, Offline } from "./api";
import { icon } from "./icons";
import { SHORTCUT_ROWS } from "./palette";
import { getThemePref, setThemePref, subscribeTheme, type ThemePref } from "./theme";
import { button, copyButton, h } from "./ui";

declare const __MOKURA_VERSION__: string;
declare const __MOKURA_LICENSE__: string;

export type SettingsSection = "appearance" | "connection" | "tokens" | "shortcuts" | "about";

export interface SettingsHost {
  api: Api;
  capabilities: () => Capabilities | null;
  notify: (message: string, kind?: "info" | "success" | "warn" | "error") => void;
  close: () => void;
  logout: () => Promise<void>;
}

const THEME_OPTIONS: readonly {
  pref: ThemePref;
  label: string;
  desc: string;
  icon: "monitor" | "sun" | "moon";
}[] = [
  { pref: "system", label: "跟隨系統", desc: "依作業系統／瀏覽器深淺色自動切換", icon: "monitor" },
  { pref: "light", label: "淺色", desc: "固定使用 Mokura 淺色外觀", icon: "sun" },
  { pref: "dark", label: "深色", desc: "固定使用 Mokura 深色外觀", icon: "moon" },
];

const TOKEN_EXPLANATIONS: readonly { term: string; desc: string }[] = [
  { term: "user", desc: "自己的腳本與 CLI（可使用 read、inbox、write）" },
  { term: "agent", desc: "AI agent（Claude Code 等，經 MCP；僅限 read 或 inbox，看不到私密筆記，不能直接寫入或刪除）" },
  { term: "device", desc: "桌面版連線模式（僅限 write）" },
  { term: "read", desc: "唯讀：可讀取與搜尋看得到的筆記" },
  { term: "inbox", desc: "可讀、只能在收件匣（_agent_inbox/）提出新筆記或修改提案" },
  { term: "write", desc: "可寫：可直接建立、修改、改名、刪除與分享筆記（agent 不支援）" },
];

export function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) {
    const mib = bytes / (1024 * 1024);
    return `${Number.isInteger(mib) ? mib : mib.toFixed(1)} MB`;
  }
  if (bytes >= 1024) {
    const kib = bytes / 1024;
    return `${Number.isInteger(kib) ? kib : kib.toFixed(1)} KB`;
  }
  return `${bytes} B`;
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

function errorMessage(error: unknown): string {
  if (error instanceof Offline) return "目前連不到伺服器，無法載入資料。";
  if (error instanceof ApiError) {
    return `${error.message}${error.body.hint ? `（${error.body.hint}）` : ""}`;
  }
  return `載入失敗：${String(error)}`;
}

function badge(text: string, tone: "neutral" | "accent" | "warn" | "danger" | "ok" = "neutral"): HTMLElement {
  return h("span", { className: `badge badge-${tone}`, textContent: text });
}

function kvRow(label: string, value: HTMLElement | string, testid?: string): HTMLElement {
  return h(
    "div",
    { className: "settings-kv" },
    h("span", { className: "settings-kv-label", textContent: label }),
    typeof value === "string"
      ? h("span", { className: "settings-kv-value", textContent: value, ...(testid ? { testid } : {}) })
      : value,
  );
}

export function settingsView(
  host: SettingsHost,
  focusSection?: SettingsSection,
): { element: HTMLElement; focusTarget: () => void } {
  const cap = host.capabilities();

  // 1. 外觀
  const themeButtons = new Map<ThemePref, HTMLButtonElement>();
  const syncThemeButtons = (pref: ThemePref) => {
    for (const [key, btn] of themeButtons) {
      const selected = key === pref;
      btn.classList.toggle("is-selected", selected);
      btn.setAttribute("aria-checked", String(selected));
    }
  };
  const themeGroup = h(
    "div",
    {
      className: "settings-theme-grid",
      attrs: { role: "radiogroup", "aria-label": "外觀主題" },
    },
    ...THEME_OPTIONS.map((opt) => {
      const btn = h(
        "button",
        {
          type: "button",
          className: "settings-theme-card",
          testid: `theme-choice-${opt.pref}`,
          attrs: { role: "radio", "aria-checked": "false" },
          onclick: () => setThemePref(opt.pref),
        },
        h("span", { className: "settings-theme-head" }, icon(opt.icon), h("span", { textContent: opt.label })),
        h("span", { className: "settings-theme-desc", textContent: opt.desc }),
      );
      themeButtons.set(opt.pref, btn);
      return btn;
    }),
  );
  syncThemeButtons(getThemePref());

  // 2. 連線與資料
  const limitValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-note-limit",
    textContent: cap
      ? `筆記 ${formatBytes(cap.limits.note_bytes)}（${cap.limits.note_bytes.toLocaleString("en-US")} 位元組）・附件 ${formatBytes(cap.limits.attachment_bytes)}`
      : "載入中…",
  });
  const versionValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-version",
    textContent: cap?.version ?? __MOKURA_VERSION__,
  });

  const connectionSection = h(
    "section",
    { className: "settings-section", testid: "settings-connection" },
    h("h3", { className: "settings-section-title", textContent: "連線與資料" }),
    h(
      "div",
      { className: "settings-card" },
      kvRow("伺服器位址", location.origin, "settings-server-url"),
      kvRow("單檔大小上限", limitValue),
      h(
        "div",
        { className: "settings-card-actions" },
        button("登出", () => void host.logout(), {
          testid: "settings-logout",
          icon: "logout",
          variant: "danger",
        }),
      ),
    ),
  );

  // 3. API token（僅 Web）
  const secretText = h("p", { className: "secret-value", testid: "secret" });
  let issuedToken = "";
  const secretBox = h(
    "div",
    { className: "secret-box", hidden: true },
    secretText,
    copyButton(() => issuedToken, "複製", () => {
      selectText(secretText);
      host.notify("無法自動複製（例如明文 HTTP 環境），請選取上方文字手動複製（Ctrl+C）。", "warn");
    }),
  );
  const tokenListWrap = h("div", { className: "settings-token-list" }, h("p", { className: "loading-inline", textContent: "載入中…" }));
  const day = (seconds: number | null) =>
    seconds ? new Date(seconds * 1000).toISOString().slice(0, 10) : "-";

  const loadTokens = async () => {
    try {
      const items = await host.api.tokens();
      if (!tokenListWrap.isConnected) return;
      if (!items.length) {
        tokenListWrap.replaceChildren(
          h(
            "div",
            { className: "panel-empty" },
            h("p", { className: "panel-empty-title", textContent: "尚未發行 token" }),
            h("p", { className: "panel-empty-desc", textContent: "可依需求建立 user、agent 或 device 專用 token。" }),
          ),
        );
        return;
      }
      tokenListWrap.replaceChildren(
        h(
          "ul",
          { className: "rows panel-rows", testid: "token-list" },
          ...items.map((token) =>
            h(
              "li",
              { className: "row-card" },
              h(
                "div",
                { className: "row-main" },
                h("span", { className: "row-title", textContent: token.label || "（未命名）" }),
                h(
                  "div",
                  { className: "row-badges" },
                  badge(`${token.kind}/${token.scope}`, "accent"),
                  token.revoked ? badge("已撤銷", "danger") : badge("有效", "ok"),
                ),
                h("span", {
                  className: "row-meta",
                  textContent: `到期 ${day(token.expires)}・最後使用 ${day(token.last_used)}`,
                }),
              ),
              token.revoked === null &&
                h(
                  "div",
                  { className: "row-actions" },
                  button(
                    "撤銷",
                    async () => {
                      await host.api.revokeToken(token.id);
                      await loadTokens();
                    },
                    { variant: "danger" },
                  ),
                ),
            ),
          ),
        ),
      );
    } catch (error) {
      if (!tokenListWrap.isConnected) return;
      tokenListWrap.replaceChildren(
        h("div", { className: "panel-error", attrs: { role: "alert" }, textContent: errorMessage(error) }),
      );
    }
  };

  const labelInput = h("input", {
    placeholder: "標籤名稱（例：claude-bot）",
    className: "field-input",
    testid: "token-label",
    attrs: { "aria-label": "token 標籤" },
  });
  const kindSelect = h(
    "select",
    { className: "field-select", testid: "token-kind", attrs: { "aria-label": "token 類型" } },
    ...["user", "agent", "device"].map((value) => h("option", { value, textContent: value })),
  );
  const scopeSelect = h(
    "select",
    { className: "field-select", testid: "token-scope", attrs: { "aria-label": "token 權限範圍" } },
    ...["read", "inbox", "write"].map((value) => h("option", { value, textContent: value })),
  );
  const formError = h("p", { className: "panel-error", hidden: true, attrs: { role: "alert" } });
  const issueBtn = button(
    "發行",
    async () => {
      formError.hidden = true;
      try {
        const issued = await host.api.issueToken(
          labelInput.value.trim(),
          kindSelect.value,
          scopeSelect.value,
        );
        issuedToken = issued.token;
        secretText.textContent = `只顯示這一次：${issued.token}`;
        secretBox.hidden = false;
        labelInput.value = "";
        await loadTokens();
      } catch (error) {
        if (error instanceof ApiError) {
          formError.textContent = error.message;
          formError.hidden = false;
        } else {
          formError.textContent = errorMessage(error);
          formError.hidden = false;
        }
      }
    },
    { testid: "token-issue", variant: "primary" },
  );

  const tokensSection = h(
    "section",
    { className: "settings-section", id: "settings-tokens", testid: "settings-tokens" },
    h("h3", { className: "settings-section-title", textContent: "API token" }),
    h(
      "div",
      { className: "settings-card settings-token-guide" },
      h("p", {
        className: "panel-hint",
        textContent: "token 是讓程式代替你存取筆記的鑰匙，明文只在發行時顯示這一次，請妥善保存。可隨時撤銷個別 token。",
      }),
      h(
        "ul",
        { className: "settings-explain-list" },
        ...TOKEN_EXPLANATIONS.map((item) =>
          h(
            "li",
            {},
            h("code", { className: "settings-code", textContent: item.term }),
            h("span", { textContent: item.desc }),
          ),
        ),
      ),
    ),
    h(
      "div",
      { className: "panel-form" },
      h("label", { className: "field-label", textContent: "發行新 token" }),
      labelInput,
      h("div", { className: "form-row" }, kindSelect, scopeSelect, issueBtn),
      formError,
    ),
    secretBox,
    tokenListWrap,
  );

  // 4. 鍵盤快捷鍵
  const shortcutsSection = h(
    "section",
    { className: "settings-section", testid: "settings-shortcuts" },
    h("h3", { className: "settings-section-title", textContent: "鍵盤快捷鍵" }),
    h(
      "div",
      { className: "settings-card" },
      h(
        "ul",
        { className: "shortcut-list" },
        ...SHORTCUT_ROWS.map(([keys, desc]) =>
          h(
            "li",
            { className: "shortcut-row" },
            h("span", { textContent: desc }),
            h("kbd", { className: "kbd", textContent: keys }),
          ),
        ),
      ),
      h("p", {
        className: "settings-hint",
        textContent: "中文輸入法組字期間，或有對話框開啟時，全域快捷鍵不會觸發。",
      }),
    ),
  );

  // 5. 關於
  const aboutSection = h(
    "section",
    { className: "settings-section", testid: "settings-about" },
    h("h3", { className: "settings-section-title", textContent: "關於" }),
    h(
      "div",
      { className: "settings-card" },
      kvRow("版本", versionValue),
      kvRow("授權", __MOKURA_LICENSE__ || "MIT", "settings-license"),
    ),
  );

  const closeBtn = button("關閉", host.close, {
    testid: "settings-close",
    icon: "close",
    variant: "ghost",
    title: "關閉設定（Esc）",
    ariaLabel: "關閉設定",
  });

  const root = h(
    "div",
    { className: "settings-page", testid: "settings" },
    h(
      "header",
      { className: "settings-head" },
      h(
        "div",
        { className: "settings-head-title" },
        icon("settings", "settings-head-icon"),
        h(
          "div",
          {},
          h("h2", { textContent: "設定" }),
          h("p", { textContent: "外觀、連線與資料、API token、鍵盤快捷鍵與關於" }),
        ),
      ),
      closeBtn,
    ),
    h(
      "section",
      { className: "settings-section", testid: "settings-appearance" },
      h("h3", { className: "settings-section-title", textContent: "外觀" }),
      themeGroup,
    ),
    connectionSection,
    tokensSection,
    shortcutsSection,
    aboutSection,
  );

  let unsub = () => {};
  unsub = subscribeTheme((_, pref) => {
    if (!root.isConnected) {
      unsub();
      return;
    }
    syncThemeButtons(pref);
  });

  if (!cap) {
    void host.api
      .capabilities()
      .then((latest) => {
        if (!root.isConnected) return;
        limitValue.textContent = `筆記 ${formatBytes(latest.limits.note_bytes)}（${latest.limits.note_bytes.toLocaleString("en-US")} 位元組）・附件 ${formatBytes(latest.limits.attachment_bytes)}`;
        versionValue.textContent = latest.version;
      })
      .catch(() => {
        if (!root.isConnected) return;
        limitValue.textContent = "無法取得伺服器限制資訊";
      });
  }

  void loadTokens();

  return {
    element: root,
    focusTarget: () => {
      if (focusSection === "tokens") {
        tokensSection.scrollIntoView({ block: "start" });
        labelInput.focus();
      } else {
        closeBtn.focus();
      }
    },
  };
}
