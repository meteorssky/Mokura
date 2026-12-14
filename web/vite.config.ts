import { readFileSync } from "node:fs";
import { defineConfig } from "vite";

const pkg = JSON.parse(readFileSync(new URL("./package.json", import.meta.url), "utf8")) as {
  version: string;
  license: string;
};

export default defineConfig({
  define: {
    __MOKURA_VERSION__: JSON.stringify(pkg.version),
    __MOKURA_LICENSE__: JSON.stringify(pkg.license),
  },
  // 產物全部內嵌進服務端；不使用任何 CDN 或外部字型（N11）
  build: { outDir: "dist", assetsInlineLimit: 0, modulePreload: { polyfill: false } },
  server: {
    proxy: { "/api": "http://127.0.0.1:8787", "/web": "http://127.0.0.1:8787" },
  },
  test: { include: ["src/**/*.test.ts"] },
});
