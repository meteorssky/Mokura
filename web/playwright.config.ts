import { defineConfig } from "@playwright/test";

// 先建置：npm run build，再 cargo build --release -p mokura-server
// 多個 worktree 同時跑 e2e 時用 E2E_PORT 錯開
const port = process.env["E2E_PORT"] ?? "18799";

export default defineConfig({
  testDir: "e2e",
  workers: 1,
  timeout: 30_000,
  reporter: [["list"]],
  use: {
    baseURL: `http://localhost:${port}`,
    // 用系統已安裝的瀏覽器，不另外下載
    channel: process.env["E2E_BROWSER"] ?? "msedge",
    trace: "retain-on-failure",
  },
  webServer: {
    command: "node e2e/server.mjs",
    url: `http://127.0.0.1:${port}/healthz`,
    reuseExistingServer: false,
    timeout: 60_000,
  },
});
