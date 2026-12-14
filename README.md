<p align="center">
  <img src="assets/logo/mokura-logo-b.svg" alt="Mokura" width="80" height="80" />
</p>

<h1 align="center">Mokura（墨藏）</h1>

<p align="center">
  以純 Markdown 檔案為核心的個人筆記系統：Windows 桌面編輯器（Rust + GPUI），加上可自架的服務端（Web 編輯器、中文搜尋、REST API、MCP 與 <code>mokura</code> CLI）。
</p>

Mokura 的原則很單純：所有筆記永遠是目錄底下的普通 `.md` 檔，圖片存在 `attachments/`，不綁定專有格式或資料庫。即使哪天不用 Mokura 了，筆記庫還是能直接打開或交給任何工具接手。

## 架構概觀

```mermaid
flowchart LR
    Desktop["Windows 桌面版<br/>(mokura-desktop · GPUI)"]
    Web["Web 編輯器<br/>(內嵌於服務端)"]
    CLI["mokura CLI"]
    Agent["AI Agent<br/>(MCP)"]

    subgraph Server["mokura-server (Axum)"]
        API["REST / WS / HackMD API"]
        MCP["MCP (/mcp)"]
        Store["單一寫入器 (Store)"]
    end

    Vault["筆記目錄 (*.md)"]
    Git["本機 Git (SHA-256)"]
    Remote["遠端 Git 備份"]
    DB[("PostgreSQL<br/>狀態與搜尋索引")]

    Desktop -->|HTTPS / JSON| API
    Web -->|HTTPS / Cookie| API
    CLI -->|Bearer Token| API
    Agent -->|Agent Token| MCP

    API --> Store
    MCP --> Store
    Store -->|原子寫入| Vault
    Store -->|每次儲存 commit| Git
    Git -->|背景推送| Remote
    Store <-->|帳號 / Token / 雙字索引| DB
```

整個系統圍繞幾個實際工程考量設計：

- **寫入走單一通道**：桌面連線模式、Web、CLI、HackMD 相容 API 與外部修改偵測，全部經過服務端的 `Store` 鎖序列化。每次寫入前會先將磁碟上的外部變更自動 commit，比對 `base_hash` 後才原子覆寫，避免多端同時編輯把內容蓋掉。
- **草稿留本機，按 `Ctrl+S` 才正式寫入**：輸入中的修改每 1.5 秒存進本機草稿（桌面端存本機目錄、Web 存 IndexedDB），切換筆記或異常關閉時可還原，但不會在打字途中產生一堆雜亂的版本紀錄。
- **資料庫只放狀態與可重建的索引**：PostgreSQL 存帳號、Token 雜湊、分享連結與全文索引（採單字加 bigram 分詞、繁簡互通，不依賴外部擴充套件）。搜尋索引壞了或升級時可以隨時 `reindex` 重建，不影響筆記本體。
- **保留原始檔案樣貌**：寫回 `.md` 時會保留未改動段落的換行格式（CRLF／LF）與 BOM，預覽則透過沙箱 `iframe` 與嚴格 CSP 隔離，不主動載入遠端圖片。
- **對 AI Agent 收緊權限**：`/mcp` 端點（Streamable HTTP）只提供查詢與「寫入提案（`propose_note`、`propose_edit`）」，沒有刪除與原地覆寫工具；筆記內容回傳時會加上隨機界線標記，私密筆記預設排除。

## 專案結構

| 路徑 | 說明 |
| --- | --- |
| `crates/mokura-core` | 核心邏輯：路徑安全檢查、frontmatter、Markdown 解析、分詞搜尋、草稿、版本與反向連結（不依賴 UI 與網路） |
| `crates/mokura-client` | 桌面版與 CLI 共用的伺服器客戶端、連線模式草稿與更新驗證 |
| `crates/mokura-server` | 服務端：REST API、WebSocket/SSE、MCP、HackMD 相容層、PostgreSQL 狀態與索引、Git 同步與內嵌 Web 前端 |
| `crates/mokura-cli` | `mokura` 命令列工具，提供 `--json` 輸出與明確退出碼 |
| `crates/mokura-desktop` | Windows 桌面編輯器（GPUI），支援本機資料夾與伺服器連線雙模式 |
| `web/` | TypeScript + CodeMirror 6 前端，建置後由 `build.rs` 內嵌進 `mokura-server` |
| `deploy/` | Dockerfile、Docker Compose、systemd、nginx、fail2ban 與設定範例 |
| `scripts/` | 測試輔助腳本、健康檢查（`healthcheck.py`）與評測工具 |
| `skills/` | 提供 AI coding agent 呼叫 `mokura` CLI 的技能說明 |

---

## 快速開始

### 1. 只用 Windows 桌面版

只需開本機資料夾編輯筆記時，不需要架設服務端或資料庫。建置需要 Rust（`stable`、`rust-version = 1.92`）與 MSVC 建置工具（若需自動嵌入執行檔圖示，需安裝 Windows SDK）。

```powershell
cargo build --release -p mokura-desktop
.\target\release\mokura-desktop.exe                   # 開啟上次的資料夾與筆記
.\target\release\mokura-desktop.exe <your-notes-dir>   # 開啟指定資料夾或 .md 檔
```

> 編譯過程中若出現 `Access is denied` 且 `build_script_build.exe` 消失，通常是防毒軟體攔截了建置產物。

第一次啟動點選「開啟資料夾」即可開始使用；若之後架好了服務端，再從左上角切換「連線到伺服器」即可。設定檔預設在 `%APPDATA%\Mokura\config.json`（可用 `MOKURA_CONFIG` 環境變數改路徑），草稿在 `%LOCALAPPDATA%\Mokura\drafts`。

| 常用操作 | 方式 |
| --- | --- |
| 開啟資料夾／檔案 | `Ctrl+Shift+O`／`Ctrl+O` |
| 新增筆記 | `Ctrl+N` 或側欄「＋筆記」 |
| 改名／移動／刪除 | `F2` 或檔案樹右鍵（刪除進資源回收筒） |
| 快速開啟／搜尋 | `Ctrl+P`（支援 `tag:標籤`，繁簡互通） |
| 文件內尋找與取代 | `Ctrl+F` |
| 切換 編輯／並排／預覽 | `Ctrl+E` |
| 儲存／另存新檔 | `Ctrl+S`／`Ctrl+Shift+S` |
| 貼上圖片 | `Ctrl+V`（存入 `attachments/`） |

### 2. 用 Docker 起服務端

服務端需要一個可用的 PostgreSQL 相容資料庫（不需 superuser，帳號能於該資料庫建立 `app_state` 與 `search` schema 即可）：

```sql
CREATE ROLE <db-user> LOGIN PASSWORD '<db-password>';
CREATE DATABASE <db-name> OWNER <db-user> ENCODING 'UTF8' TEMPLATE template0;
```

準備設定檔與密碼（於專案根目錄執行）：

```sh
mkdir -p deploy/config
cp deploy/mokura.example.toml deploy/config/mokura.toml
printf '%s' '<db-password>' > deploy/db-password
sudo chown 10001 deploy/db-password && sudo chmod 400 deploy/db-password
```

編輯 `deploy/config/mokura.toml`，填入資料庫連線並將容器監聽與綁定設好：

```toml
data_dir = "/data"
listen = "0.0.0.0:8787"
allow_all_interfaces = true
allowed_hosts = ["<your-domain>", "<your-server-ip>"]

[database]
host = "<db-host>"
database = "<db-name>"
user = "<db-user>"
password_file = "/run/secrets/db-password"
tls = "verify-full"
```

啟動容器並設定 Web 登入密碼：

```sh
cd deploy
MOKURA_BIND=<your-bind-ip> docker compose up -d --build
docker compose exec mokura mokura-server -c /etc/mokura/mokura.toml user set-password
```

### 3. 從原始碼建置服務端與 CLI

需要 Rust、Node.js（建議 v24）、支援 SHA-256 物件格式的 `git`（如 Git 2.39+）與 PostgreSQL 相容資料庫：

```sh
cd web && npm ci && npm run build && cd ..
cargo build --release -p mokura-server -p mokura-cli

cp deploy/mokura.example.toml mokura.toml
# 修改 mokura.toml 中的 [database]、allowed_hosts 與選用的 [git] remote
export MOKURA_DB_PASSWORD=<your-db-password>

./target/release/mokura-server -c mokura.toml user set-password
./target/release/mokura-server -c mokura.toml   # 預設監聽 127.0.0.1:8787
```

---

## 正式環境部署

Web 登入使用帶有 `Secure` 的 `__Host-mokura` Cookie，瀏覽器只在 HTTPS（或 `localhost`）接受，因此對外提供服務時建議在前方加一層 nginx 終結 TLS。

nginx 反向代理、自建 CA 憑證簽發、systemd 權限收緊、`fail2ban` 規則、遠端 SHA-256 Git 設定、HackMD 匯入，以及每日狀態備份與還原步驟都整理在：

- **[deploy/README.md](deploy/README.md)**（部署與維運完整手冊）
- **[deploy/SIGNING.md](deploy/SIGNING.md)**（Windows 桌面版簽章與發佈）

---

## CLI 與 MCP

服務端透過 `mokura-server token create` 發行三種用途的 Token（密碼／Token 只存雜湊，建立時顯示一次）：

- `user`（`read` / `write` / `admin`）：給 `mokura` CLI、個人腳本與 HackMD 相容層（`/hackmd/v1`）使用。
- `agent`（`read` / `inbox`）：給 MCP `/mcp` 使用，不能刪除或原地覆寫筆記，也讀不到私密筆記；可再用 `--collection` 限定知識庫。
- `device`（`write`）：桌面版首次登入取得，存於 Windows 認證管理員，可從後台單獨撤銷。

### `mokura` CLI

```sh
mokura login https://<your-mokura-host>           # 或改設 MOKURA_URL、MOKURA_TOKEN
mokura search 關鍵字
mokura ls <folder> --json
mokura get <folder>/<note>.md --section <heading>
mokura append <folder>/<note>.md "新增紀錄"
mokura mv <old>.md <new>.md --links --dry-run     # 改名並檢查要更新的反向連結
```

### MCP 工具（`/mcp`）

- 查詢：`search_notes`、`read_note`、`list_notes`、`list_collections`、`note_history`、`list_backlinks`、`read_version`、`diff_versions`
- 提案：`propose_note`、`propose_edit`（寫入收件匣待人工審核）

---

## 開發與測試

服務端、CLI、用戶端與桌面連線模式的測試會連線真實的 PostgreSQL 相容資料庫；資料庫名稱必須以 `_test` 結尾，每個測試會建立獨立 schema 並在結束後清掉。

```powershell
$env:TEST_DATABASE_URL = "postgresql://<db-user>:<db-password>@<db-host>:5432/<db-name>_test"

cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
cargo test --workspace
cargo test -p mokura-core -- --ignored   # 資源回收筒測試（會在資源回收筒留一個測試檔）

python -m unittest discover -s scripts

cd web
npm ci
npm run types && git diff --exit-code src/api.gen.ts
npm run build
npm test
cd ..
cargo build --release -p mokura-server
cd web && npm run e2e
```

## 授權

[MIT](LICENSE)
