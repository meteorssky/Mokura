// 設定頁：主工作區的整頁檢視，左側分類（API 與整合、伺服器、關於）。每個分類有自己的網址（DL-115）。
// 一次性密鑰只顯示在新增 token 的對話框，關閉時從 DOM 清除；不寫入 localStorage、網址或 console。

import { type Api, ApiError, type Capabilities, Offline, type Token } from "./api";
import type { components } from "./api.gen";
import { icon } from "./icons";
import { button, confirmed, copyButton, h } from "./ui";

declare const __MOKURA_VERSION__: string;
declare const __MOKURA_LICENSE__: string;

export type SettingsSection = "api" | "server" | "about";

export const SETTINGS_SECTIONS: readonly { id: SettingsSection; label: string }[] = [
  { id: "api", label: "API 與整合" },
  { id: "server", label: "伺服器" },
  { id: "about", label: "關於" },
];

/** 歷程狀態的鍵：記錄這一串設定頁網址距離「設定頁之前的那一頁」有幾步（關閉時用 history.go） */
export const SETTINGS_HISTORY_KEY = "mokuraSettingsDepth";

export interface SettingsHost {
  api: Api;
  capabilities: () => Capabilities | null;
  notify: (message: string, kind?: "info" | "success" | "warn" | "error") => void;
  close: () => void;
  openSection: (section: SettingsSection) => void;
  showShortcuts: () => void;
}

export const TOKEN_EXPLANATIONS: readonly { term: string; desc: string }[] = [
  { term: "user", desc: "自己的腳本與 CLI（看不到私密筆記與排除資料夾；來源標示為 api:<標籤>）" },
  { term: "agent", desc: "AI agent（經 MCP 或 API；看不到私密筆記與排除資料夾，可刪除但須帶 base_hash、可從最近刪除還原；來源依入口標示為 api:<標籤> 或 mcp:<標籤>）" },
  { term: "device", desc: "桌面版連線模式（可看私密筆記與排除資料夾；由桌面版登入取得，不能在這裡發行）" },
  { term: "read", desc: "唯讀：可讀取與搜尋看得到的筆記" },
  { term: "write", desc: "可寫：可新增、修改、改名筆記與送出提案；可寫 key 皆可刪除（私密筆記對 key 一律隱藏）" },
];

export const TOKEN_SCOPE_OPTIONS: readonly { value: "read" | "write"; label: string }[] = [
  { value: "read", label: "唯讀" },
  { value: "write", label: "可寫" },
];

export function formatDatabaseKind(database: "sqlite" | "postgres" | null | undefined): string {
  if (database === "sqlite") return "SQLite";
  if (database === "postgres") return "PostgreSQL";
  return "未知";
}

export type DatabaseConfigView = NonNullable<components["schemas"]["Status"]["database_config"]>;

export interface DatabaseConfigRow {
  label: string;
  value: string;
  testid: string;
}

export function formatDatabaseConfigRows(
  config: DatabaseConfigView | null | undefined,
): DatabaseConfigRow[] {
  if (!config) return [];
  if (config.backend === "sqlite") {
    return [
      { label: "資料目錄", value: config.data_dir ?? "(未設定)", testid: "settings-db-data-dir" },
      { label: "密碼", value: config.password_source, testid: "settings-db-password-source" },
    ];
  }
  const hostValue = config.host
    ? config.port
      ? `${config.host}:${config.port}`
      : config.host
    : "(未設定)";
  const rows: DatabaseConfigRow[] = [
    { label: "資料庫主機", value: hostValue, testid: "settings-db-host" },
    { label: "資料庫名稱", value: config.database ?? "(未設定)", testid: "settings-db-name" },
    { label: "資料庫帳號", value: config.user ?? "(未設定)", testid: "settings-db-user" },
    { label: "TLS 模式", value: config.tls ?? "(未設定)", testid: "settings-db-tls" },
  ];
  if (config.ca_file) {
    rows.push({ label: "CA 憑證", value: config.ca_file, testid: "settings-db-ca-file" });
  }
  if (config.schema_prefix) {
    rows.push({ label: "Schema 前綴", value: config.schema_prefix, testid: "settings-db-schema-prefix" });
  }
  rows.push({
    label: "密碼來源",
    value: config.password_source,
    testid: "settings-db-password-source",
  });
  return rows;
}

export function formatTokenMeta(token: Token, day: (seconds: number | null) => string): string {
  const base = `到期 ${day(token.expires)}・最後使用 ${day(token.last_used)}`;
  if (token.kind === "agent" && token.quota) {
    return `${base}・本小時已用 ${token.quota.used} / ${token.quota.limit}`;
  }
  return base;
}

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

/** 設定頁網址：`#/settings/<分類>`。`#/settings` 視為 API 分類；筆記路徑一律帶 .md，不會衝突。 */
export function settingsHash(section: SettingsSection): string {
  return `#/settings/${section}`;
}

export function settingsSectionFromHash(hash: string): SettingsSection | null {
  const match = /^#\/settings(?:\/([a-z]+))?$/.exec(hash);
  if (!match) return null;
  const name = match[1] ?? "api";
  const found = SETTINGS_SECTIONS.find((section) => section.id === name);
  return found ? found.id : null;
}

/** 歷程狀態中記錄的步數；沒有記錄（例如直接輸入網址進來）時為 0 */
export function settingsHistoryState(depth: number): Record<string, number> {
  return { [SETTINGS_HISTORY_KEY]: depth };
}

export function settingsHistoryDepth(state: unknown): number {
  const depth = (state as Record<string, unknown> | null | undefined)?.[SETTINGS_HISTORY_KEY];
  return typeof depth === "number" && Number.isInteger(depth) && depth > 0 ? depth : 0;
}

/** 貼到 MCP 用戶端設定檔的內容（Streamable HTTP，token 放在 Authorization 標頭） */
export function mcpClientConfig(endpoint: string, token: string): string {
  return JSON.stringify(
    {
      mcpServers: {
        mokura: {
          type: "http",
          url: endpoint,
          headers: { Authorization: `Bearer ${token}` },
        },
      },
    },
    null,
    2,
  );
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

function formatLimits(bytes: number): string {
  return `${formatBytes(bytes)}（${bytes.toLocaleString("en-US")} 位元組）`;
}

const day = (seconds: number | null) =>
  seconds ? new Date(seconds * 1000).toISOString().slice(0, 10) : "-";

export function settingsView(
  host: SettingsHost,
  initial: SettingsSection = "api",
): {
  element: HTMLElement;
  focusTarget: () => void;
  show: (section: SettingsSection) => void;
  /** 關閉頁面時呼叫：若新增 token 的對話框還開著，先關閉並清除一次性密鑰 */
  dispose: () => void;
} {
  const cap = host.capabilities();
  const mcpEndpoint = `${location.origin}${cap?.entrypoints.mcp.base ?? "/mcp"}`;
  let current: SettingsSection = initial;
  let disposeTokenDialog: () => void = () => {};

  const closeBtn = button("關閉", host.close, {
    testid: "settings-close",
    icon: "close",
    variant: "ghost",
    title: "關閉設定（Esc）",
    ariaLabel: "關閉設定",
  });

  // ---- API 與整合：token 表格、新增對話框、MCP 端點、API 文件
  const newTokenBtn = button("新增 token", () => openTokenDialog(), {
    testid: "token-new",
    icon: "plus",
    variant: "primary",
  });
  const activeWrap = h("div", { className: "settings-table-wrap", testid: "token-active" }, h("p", { className: "loading-inline", textContent: "載入中…" }));
  const revokedSummary = h("summary", { className: "settings-revoked-summary", testid: "token-revoked-summary" });
  const revokedWrap = h("div", { className: "settings-table-wrap" });
  const revokedBox = h(
    "details",
    { className: "settings-revoked", testid: "token-revoked", hidden: true },
    revokedSummary,
    revokedWrap,
  );

  const tokenTable = (items: Token[], revokable: boolean): HTMLElement => {
    const head = h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th", { textContent: "標籤" }),
        h("th", { textContent: "類型／權限" }),
        h("th", { textContent: "期限與用量" }),
        h("th", { textContent: "操作", attrs: { "aria-label": "操作" } }),
      ),
    );
    const rows = items.map((token) =>
      h(
        "tr",
        { testid: "token-row" },
        h("td", { className: "settings-token-label", textContent: token.label || "（未命名）" }),
        h(
          "td",
          {},
          badge(`${token.kind}/${token.scope}`, "accent"),
          " ",
          token.revoked === null ? badge("有效", "ok") : badge("已撤銷", "danger"),
        ),
        h("td", { className: "settings-token-meta", textContent: formatTokenMeta(token, day) }),
        h(
          "td",
          { className: "settings-token-action" },
          revokable && token.revoked === null
            ? button(
                "撤銷",
                async () => {
                  const name = token.label || "（未命名）";
                  const ok = await confirmed(
                    "撤銷 token",
                    `確定撤銷「${name}」？使用它的程式或 agent 會立即失效，撤銷後無法復原。`,
                    "撤銷",
                    true,
                  );
                  if (!ok) return;
                  await host.api.revokeToken(token.id);
                  await loadTokens();
                },
                { variant: "danger" },
              )
            : null,
        ),
      ),
    );
    return h("table", { className: "settings-token-table" }, head, h("tbody", {}, ...rows));
  };

  const loadTokens = async () => {
    try {
      const items = await host.api.tokens();
      if (!activeWrap.isConnected) return;
      const active = items.filter((token) => token.revoked === null);
      const revoked = items.filter((token) => token.revoked !== null);
      if (!active.length) {
        activeWrap.replaceChildren(
          h(
            "div",
            { className: "panel-empty" },
            h("p", { className: "panel-empty-title", textContent: "尚未發行 token" }),
            h("p", { className: "panel-empty-desc", textContent: "按「新增 token」建立 user 或 agent 專用的 token。" }),
          ),
        );
      } else {
        activeWrap.replaceChildren(tokenTable(active, true));
      }
      revokedBox.hidden = revoked.length === 0;
      revokedSummary.textContent = `已撤銷的 token（${revoked.length}）`;
      revokedWrap.replaceChildren(...(revoked.length ? [tokenTable(revoked, false)] : []));
    } catch (error) {
      if (!activeWrap.isConnected) return;
      activeWrap.replaceChildren(
        h("div", { className: "panel-error", attrs: { role: "alert" }, textContent: errorMessage(error) }),
      );
    }
  };

  /** 新增 token 的對話框：表單 → 一次性密鑰與 MCP 設定 → 關閉時整個移除 */
  function openTokenDialog() {
    let issued = "";
    let mcpText = "";
    const secretText = h("p", { className: "secret-value", testid: "secret" });
    const mcpBlock = h("pre", { className: "settings-code-block", testid: "mcp-config" });
    const body = h("div", { className: "dialog-body" });
    const actions = h("div", { className: "actions" });
    const element = h("dialog", { testid: "token-dialog", className: "token-dialog" });
    element.append(h("div", { className: "dialog-head" }, h("h2", { textContent: "新增 token" })), body, actions);
    const clear = () => {
      issued = "";
      mcpText = "";
      secretText.textContent = "";
      mcpBlock.textContent = "";
      element.remove();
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
      ...["user", "agent"].map((value) => h("option", { value, textContent: value })),
    );
    const scopeSelect = h(
      "select",
      { className: "field-select", testid: "token-scope", attrs: { "aria-label": "token 權限範圍" } },
      ...TOKEN_SCOPE_OPTIONS.map(({ value, label }) => h("option", { value, textContent: label })),
    );
    const formError = h("p", { className: "panel-error", hidden: true, attrs: { role: "alert" } });
    const issueBtn = button(
      "發行",
      async () => {
        formError.hidden = true;
        issueBtn.disabled = true;
        try {
          const result = await host.api.issueToken(
            labelInput.value.trim(),
            kindSelect.value,
            scopeSelect.value,
          );
          issued = result.token;
          mcpText = mcpClientConfig(mcpEndpoint, issued);
          secretText.textContent = issued;
          mcpBlock.textContent = mcpText;
          showIssued();
          void loadTokens();
        } catch (error) {
          formError.textContent = errorMessage(error);
          formError.hidden = false;
          issueBtn.disabled = false;
        }
      },
      { testid: "token-issue", variant: "primary" },
    );
    const cancelBtn = button("取消", () => element.close(), { testid: "token-cancel", variant: "ghost" });

    const showForm = () => {
      body.replaceChildren(
        h("p", {
          className: "dialog-desc",
          textContent: "token 是讓程式代替你存取筆記的鑰匙。建立後明文只顯示這一次，可隨時撤銷。",
        }),
        h("label", { className: "field-label", textContent: "標籤" }),
        labelInput,
        h("div", { className: "form-row" }, kindSelect, scopeSelect),
        formError,
      );
      actions.replaceChildren(cancelBtn, issueBtn);
    };

    const showIssued = () => {
      body.replaceChildren(
        h("p", {
          className: "dialog-desc",
          textContent: "只顯示這一次。關閉此對話框後就看不到明文，請立即複製並妥善保存。",
        }),
        h(
          "div",
          { className: "secret-box" },
          secretText,
          copyButton(() => issued, "複製 token", () => {
            selectText(secretText);
            host.notify("無法自動複製（例如明文 HTTP 環境），請選取文字手動複製（Ctrl+C）。", "warn");
          }),
        ),
        h("p", { className: "dialog-desc", textContent: "MCP 設定：貼到 agent 的 MCP 設定檔（例如 .mcp.json）。" }),
        mcpBlock,
        h(
          "div",
          { className: "settings-card-actions" },
          copyButton(() => mcpText, "複製 MCP 設定", () => {
            selectText(mcpBlock);
            host.notify("無法自動複製，請選取下方 MCP 設定文字手動複製（Ctrl+C）。", "warn");
          }),
        ),
      );
      actions.replaceChildren(
        button("完成", () => element.close(), { testid: "token-done", variant: "primary" }),
      );
    };

    // 一次性密鑰只留在這個對話框：關閉即清空並從 DOM 移除
    element.addEventListener("close", () => {
      clear();
      disposeTokenDialog = () => {};
      if (newTokenBtn.isConnected) newTokenBtn.focus();
    });
    disposeTokenDialog = () => {
      if (element.open) element.close();
      clear();
      disposeTokenDialog = () => {};
    };
    showForm();
    root.append(element);
    element.showModal();
    labelInput.focus();
  }

  const endpointValue = h("span", { className: "settings-kv-value", textContent: mcpEndpoint, testid: "settings-mcp-url" });
  const apiPane = h(
    "section",
    { className: "settings-pane", testid: "settings-pane-api", attrs: { "data-section": "api" } },
    h("h3", { className: "settings-pane-title", textContent: "API 與整合" }),
    h(
      "div",
      { className: "settings-group" },
      h(
        "div",
        { className: "settings-group-head" },
        h("h4", { className: "settings-section-title", textContent: "API token" }),
        newTokenBtn,
      ),
      h(
        "details",
        { className: "settings-details" },
        h("summary", { textContent: "token 種類與權限說明" }),
        h(
          "ul",
          { className: "settings-explain-list" },
          ...TOKEN_EXPLANATIONS.map((item) =>
            h("li", {}, h("code", { className: "settings-code", textContent: item.term }), h("span", { textContent: item.desc })),
          ),
        ),
      ),
      activeWrap,
      revokedBox,
    ),
    h(
      "div",
      { className: "settings-group" },
      h("h4", { className: "settings-section-title", textContent: "MCP 端點" }),
      h(
        "div",
        { className: "settings-card" },
        h("p", {
          className: "panel-hint",
          textContent: "AI agent 以 Streamable HTTP 連線。在 Authorization 標頭帶上 agent token，不要把 token 放進網址。",
        }),
        h("div", { className: "settings-kv" }, h("span", { className: "settings-kv-label", textContent: "端點" }), endpointValue),
        h("div", { className: "settings-card-actions" }, copyButton(() => mcpEndpoint, "複製端點")),
      ),
    ),
    h(
      "div",
      { className: "settings-group" },
      h("h4", { className: "settings-section-title", textContent: "API 文件" }),
      h(
        "a",
        {
          className: "settings-doc-link",
          href: "/api/docs",
          target: "_blank",
          rel: "noopener noreferrer",
          testid: "settings-api-docs",
          textContent: "開啟 API 文件（/api/docs）",
        },
      ),
    ),
  );

  // ---- 伺服器：位址、資料庫、限制；資料庫細節收合
  const databaseValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-database",
    textContent: "載入中…",
  });
  const dbDetailsBody = h("div", { className: "settings-db-rows" });
  const dbDetails = h(
    "details",
    { className: "settings-details", testid: "settings-db-details", hidden: true },
    h("summary", { textContent: "資料庫細節" }),
    dbDetailsBody,
  );
  const noteLimitValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-note-limit",
    textContent: cap ? formatLimits(cap.limits.note_bytes) : "載入中…",
  });
  const attachmentLimitValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-attachment-limit",
    textContent: cap ? formatLimits(cap.limits.attachment_bytes) : "載入中…",
  });
  const agentWritesValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-agent-writes",
    textContent: cap ? `每把 agent token 每小時 ${cap.limits.agent_writes_per_hour.toLocaleString("en-US")} 筆` : "載入中…",
  });
  const serverPane = h(
    "section",
    { className: "settings-pane", testid: "settings-pane-server", attrs: { "data-section": "server" } },
    h("h3", { className: "settings-pane-title", textContent: "伺服器" }),
    h(
      "div",
      { className: "settings-group" },
      h("h4", { className: "settings-section-title", textContent: "位址與資料庫" }),
      h(
        "div",
        { className: "settings-card" },
        kvRow("伺服器位址", location.origin, "settings-server-url"),
        kvRow("資料庫", databaseValue),
        dbDetails,
      ),
    ),
    h(
      "div",
      { className: "settings-group" },
      h("h4", { className: "settings-section-title", textContent: "限制" }),
      h(
        "div",
        { className: "settings-card" },
        kvRow("單檔大小上限（筆記）", noteLimitValue),
        kvRow("附件大小上限", attachmentLimitValue),
        kvRow("agent 寫入上限", agentWritesValue),
      ),
    ),
  );

  // ---- 關於：版本、授權、快捷鍵說明
  const versionValue = h("span", {
    className: "settings-kv-value",
    testid: "settings-version",
    textContent: cap?.version ?? __MOKURA_VERSION__,
  });
  const aboutPane = h(
    "section",
    { className: "settings-pane", testid: "settings-pane-about", attrs: { "data-section": "about" } },
    h("h3", { className: "settings-pane-title", textContent: "關於" }),
    h(
      "div",
      { className: "settings-group" },
      h(
        "div",
        { className: "settings-card" },
        kvRow("版本", versionValue),
        kvRow("授權", __MOKURA_LICENSE__ || "MIT", "settings-license"),
        h(
          "div",
          { className: "settings-kv" },
          h("span", { className: "settings-kv-label", textContent: "鍵盤快捷鍵" }),
          button("快捷鍵說明", () => host.showShortcuts(), {
            testid: "settings-shortcuts-link",
            icon: "keyboard",
            variant: "ghost",
          }),
        ),
      ),
    ),
  );

  // ---- 左側分類導覽：真的連結（有網址），點擊走應用內切換以寫入歷程
  const navLinks = SETTINGS_SECTIONS.map(({ id, label }) =>
    h("a", {
      className: "settings-nav-link",
      href: settingsHash(id),
      textContent: label,
      testid: `settings-nav-${id}`,
      onclick: (event: MouseEvent) => {
        if (event.metaKey || event.ctrlKey || event.shiftKey || event.button !== 0) return;
        event.preventDefault();
        host.openSection(id);
      },
    }),
  );
  const panes: Record<SettingsSection, HTMLElement> = { api: apiPane, server: serverPane, about: aboutPane };

  const show = (section: SettingsSection) => {
    current = section;
    for (const id of Object.keys(panes) as SettingsSection[]) {
      panes[id].hidden = id !== section;
    }
    SETTINGS_SECTIONS.forEach(({ id }, index) => {
      const link = navLinks[index];
      if (!link) return;
      const selected = id === section;
      link.classList.toggle("is-current", selected);
      if (selected) link.setAttribute("aria-current", "page");
      else link.removeAttribute("aria-current");
    });
  };
  show(initial);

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
          h("p", { textContent: "API 與整合、伺服器與關於" }),
        ),
      ),
      closeBtn,
    ),
    h(
      "div",
      { className: "settings-body" },
      h("nav", { className: "settings-nav", attrs: { "aria-label": "設定分類" }, testid: "settings-nav" }, ...navLinks),
      h("div", { className: "settings-main" }, apiPane, serverPane, aboutPane),
    ),
  );

  void host.api
    .status()
    .then((latest) => {
      if (!root.isConnected) return;
      databaseValue.textContent = formatDatabaseKind(latest.database);
      const rows = formatDatabaseConfigRows(latest.database_config);
      dbDetailsBody.replaceChildren(...rows.map((row) => kvRow(row.label, row.value, row.testid)));
      dbDetails.hidden = rows.length === 0;
    })
    .catch(() => {
      if (!root.isConnected) return;
      databaseValue.textContent = "無法取得";
      dbDetails.hidden = true;
    });

  if (!cap) {
    void host.api
      .capabilities()
      .then((latest) => {
        if (!root.isConnected) return;
        noteLimitValue.textContent = formatLimits(latest.limits.note_bytes);
        attachmentLimitValue.textContent = formatLimits(latest.limits.attachment_bytes);
        agentWritesValue.textContent = `每把 agent token 每小時 ${latest.limits.agent_writes_per_hour.toLocaleString("en-US")} 筆`;
        versionValue.textContent = latest.version;
      })
      .catch(() => {
        if (!root.isConnected) return;
        noteLimitValue.textContent = "無法取得伺服器限制資訊";
      });
  }

  void loadTokens();

  return {
    element: root,
    show,
    focusTarget: () => {
      if (current === "api") newTokenBtn.focus();
      else closeBtn.focus();
    },
    dispose: () => disposeTokenDialog(),
  };
}
