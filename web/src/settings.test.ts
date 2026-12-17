// DL-080：設定頁面顯示伺服器資料庫後端種類。

import { describe, expect, it } from "vitest";
import {
  TOKEN_EXPLANATIONS,
  TOKEN_SCOPE_OPTIONS,
  formatBytes,
  formatDatabaseConfigRows,
  formatDatabaseKind,
  formatTokenMeta,
  mcpClientConfig,
  settingsHash,
  settingsHistoryDepth,
  settingsHistoryState,
  settingsSectionFromHash,
} from "./settings";

describe("formatDatabaseKind", () => {
  it("將 API 後端識別字轉成顯示名稱", () => {
    expect(formatDatabaseKind("sqlite")).toBe("SQLite");
    expect(formatDatabaseKind("postgres")).toBe("PostgreSQL");
  });

  it("未取得或 agent 拿到 null 時不洩漏並顯示未知", () => {
    expect(formatDatabaseKind(null)).toBe("未知");
    expect(formatDatabaseKind(undefined)).toBe("未知");
  });
});

describe("formatBytes", () => {
  it("格式化位元組大小上限", () => {
    expect(formatBytes(1024 * 1024)).toBe("1 MB");
    expect(formatBytes(512)).toBe("512 B");
  });
});

describe("DL-093 token 設定介面", () => {
  it("範圍選項只剩唯讀與可寫，說明不含 inbox、admin 與知識庫限制", () => {
    expect(TOKEN_SCOPE_OPTIONS).toEqual([
      { value: "read", label: "唯讀" },
      { value: "write", label: "可寫" },
    ]);
    const text = TOKEN_EXPLANATIONS.map((x) => `${x.term}:${x.desc}`).join("\n");
    expect(text).not.toContain("inbox");
    expect(text).not.toContain("admin");
    expect(text).not.toContain("知識庫");
    expect(text).toContain("api:<標籤>");
    expect(text).toContain("mcp:<標籤>");
  });
});

describe("DL-096 agent token 配額顯示", () => {
  const day = (seconds: number | null) =>
    seconds ? new Date(seconds * 1000).toISOString().slice(0, 10) : "-";

  it("agent token 顯示本小時已用與上限，user token 不顯示", () => {
    const agentMeta = formatTokenMeta(
      {
        id: "a1",
        label: "hermes",
        kind: "agent",
        scope: "write",
        created: 1700000000,
        expires: 1731536000,
        last_used: null,
        revoked: null,
        quota: { used: 12, limit: 300 },
      },
      day,
    );
    expect(agentMeta).toContain("本小時已用 12 / 300");

    const userMeta = formatTokenMeta(
      {
        id: "u1",
        label: "script",
        kind: "user",
        scope: "write",
        created: 1700000000,
        expires: 1731536000,
        last_used: null,
        revoked: null,
      },
      day,
    );
    expect(userMeta).not.toContain("本小時已用");
  });
});

describe("formatDatabaseConfigRows", () => {
  it("PostgreSQL 顯示連線設定與密碼來源，不含密碼本身", () => {
    const rows = formatDatabaseConfigRows({
      backend: "postgres",
      host: "198.51.100.9",
      port: 5432,
      database: "mokura",
      user: "mokura_user",
      tls: "verify-full",
      ca_file: "/etc/mokura/ca.pem",
      schema_prefix: "prod_",
      data_dir: null,
      password_source: "已設定來源（password_file）",
    });
    expect(rows).toEqual([
      { label: "資料庫主機", value: "198.51.100.9:5432", testid: "settings-db-host" },
      { label: "資料庫名稱", value: "mokura", testid: "settings-db-name" },
      { label: "資料庫帳號", value: "mokura_user", testid: "settings-db-user" },
      { label: "TLS 模式", value: "verify-full", testid: "settings-db-tls" },
      { label: "CA 憑證", value: "/etc/mokura/ca.pem", testid: "settings-db-ca-file" },
      { label: "Schema 前綴", value: "prod_", testid: "settings-db-schema-prefix" },
      { label: "密碼來源", value: "已設定來源（password_file）", testid: "settings-db-password-source" },
    ]);
  });

  it("SQLite 顯示資料目錄與不使用密碼", () => {
    const rows = formatDatabaseConfigRows({
      backend: "sqlite",
      host: null,
      port: null,
      database: null,
      user: null,
      tls: null,
      ca_file: null,
      schema_prefix: null,
      data_dir: "/data",
      password_source: "不使用",
    });
    expect(rows).toEqual([
      { label: "資料目錄", value: "/data", testid: "settings-db-data-dir" },
      { label: "密碼", value: "不使用", testid: "settings-db-password-source" },
    ]);
  });
});

describe("DL-115 設定頁網址與歷程", () => {
  it("每個分類有自己的網址，#/settings 視為 API 分類", () => {
    expect(settingsHash("api")).toBe("#/settings/api");
    expect(settingsHash("server")).toBe("#/settings/server");
    expect(settingsSectionFromHash("#/settings/server")).toBe("server");
    expect(settingsSectionFromHash("#/settings/about")).toBe("about");
    expect(settingsSectionFromHash("#/settings")).toBe("api");
  });

  it("不是設定頁的網址（含筆記路徑）回傳 null", () => {
    expect(settingsSectionFromHash("")).toBeNull();
    expect(settingsSectionFromHash("#/settings/tokens")).toBeNull();
    expect(settingsSectionFromHash("#/settings.md")).toBeNull();
    expect(settingsSectionFromHash("#/%E5%B0%88%E6%A1%88%2Fsettings.md")).toBeNull();
    expect(settingsSectionFromHash("#/settings/")).toBeNull();
  });

  it("歷程步數只接受正整數", () => {
    expect(settingsHistoryDepth(settingsHistoryState(2))).toBe(2);
    expect(settingsHistoryDepth(null)).toBe(0);
    expect(settingsHistoryDepth({ other: 1 })).toBe(0);
    expect(settingsHistoryDepth({ mokuraSettingsDepth: 0 })).toBe(0);
    expect(settingsHistoryDepth({ mokuraSettingsDepth: 1.5 })).toBe(0);
  });
});

describe("DL-115 MCP 用戶端設定", () => {
  it("token 只放在 Authorization 標頭，端點是 Streamable HTTP", () => {
    const config = JSON.parse(mcpClientConfig("http://127.0.0.1:18931/mcp", "mok_test_secret"));
    expect(config).toEqual({
      mcpServers: {
        mokura: {
          type: "http",
          url: "http://127.0.0.1:18931/mcp",
          headers: { Authorization: "Bearer mok_test_secret" },
        },
      },
    });
  });
});
