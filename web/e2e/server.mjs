// 端到端測試用的服務：臨時資料夾、固定密碼、真的 mokura-server。
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const work = join(here, "..", ".e2e");
const exe = process.platform === "win32" ? "mokura-server.exe" : "mokura-server";
const server = join(here, "..", "..", "target", "release", exe);
const config = join(work, "mokura.toml");

// 預設用 PostgreSQL 測試庫，每次一組新的 schema，名稱格式讓之後的 Rust 測試能當殘留清掉。
// MOKURA_TEST_BACKEND=sqlite 時改用內嵌資料庫，不需要任何連線設定
let env = { ...process.env };
let database = '[database]\nbackend = "sqlite"';
if (process.env.MOKURA_TEST_BACKEND !== "sqlite") {
  const url = new URL(process.env.TEST_DATABASE_URL ?? "postgresql://unset/unset");
  if (!url.pathname.endsWith("_test")) {
    console.error("請設定 TEST_DATABASE_URL（資料庫名稱以 _test 結尾），或用 MOKURA_TEST_BACKEND=sqlite");
    process.exit(1);
  }
  env.MOKURA_DB_PASSWORD = decodeURIComponent(url.password);
  database = [
    "[database]",
    `host = "${url.hostname}"`,
    `port = ${url.port || 5432}`,
    `database = "${url.pathname.slice(1)}"`,
    `user = "${decodeURIComponent(url.username)}"`,
    `tls = "${process.env.TEST_DATABASE_TLS ?? "require"}"`,
    `schema_prefix = "t${Math.floor(Date.now() / 1000)}_e2e_"`,
  ].join("\n");
}

rmSync(work, { recursive: true, force: true });
mkdirSync(work, { recursive: true });
writeFileSync(
  config,
  `data_dir = "data"\nlisten = "127.0.0.1:${process.env["E2E_PORT"] ?? "18799"}"\n[limits]\nrequests_per_minute = 100000\n[git]\nwatch_seconds = 1\n${database}\n`,
);
const password = spawnSync(server, ["-c", config, "user", "set-password"], {
  input: "e2e-password\n",
  env,
});
if (password.status !== 0) {
  console.error(String(password.stderr));
  process.exit(1);
}
const child = spawn(server, ["-c", config], { stdio: "inherit", env });
child.on("exit", (code) => process.exit(code ?? 1));
for (const signal of ["SIGINT", "SIGTERM"]) process.on(signal, () => child.kill());
