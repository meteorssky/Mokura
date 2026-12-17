# 部署與維運

服務端是單一執行檔 `mokura-server`（內嵌 Web 前端）加一個 TOML 設定檔，另外需要主機上有 `git`
（需支援 SHA-256 物件格式；Debian bookworm 的 2.39 實測可用）。資料庫可在 `[database]` 選擇
**內嵌 SQLite**（`backend = "sqlite"`，不需外部資料庫）或 **PostgreSQL 相容資料庫**（`backend = "postgres"`，
省略 `backend` 時的預設值；原生 PostgreSQL 尚未驗證）。服務主機不需要安裝資料庫軟體或用戶端工具。

## 資料庫

設定優先順序為 **環境變數 > `mokura.toml` > 預設值**。`mokura.toml` 沒有 `[database]` 時，
只要環境變數足以構成合法設定即可啟動；兩邊都沒有則拒絕啟動。空字串視為未設定。

支援的環境變數覆寫：

- `MOKURA_DB_BACKEND`（`postgres` | `sqlite`）、`MOKURA_DB_HOST`、`MOKURA_DB_PORT`、`MOKURA_DB_NAME`、`MOKURA_DB_USER`、`MOKURA_DB_TLS`（`verify-full` | `require` | `disable`）、`MOKURA_DB_CA_FILE`
- 密碼維持 `[database] password_env`（預設 `MOKURA_DB_PASSWORD`）或 `password_file`。

合併後才驗證（規則不變）；用 `mokura-server -c /opt/mokura/mokura.toml config show` 可列出各欄位生效值與來源（`env`／`檔案`／`預設`），密碼只顯示有沒有設定來源。

`backend` 可選：

- `"postgres"`（省略時的預設）：連到外部 PostgreSQL 相容資料庫（AlloyDB Omni／PostgreSQL 17）。
- `"sqlite"`：狀態（`app_state.db`）與索引（`search.db`）直接放在 `data_dir`（權限 600、WAL 模式、10 秒鎖等待），只供單一服務端程序與本機管理指令使用，不需設定主機、帳號與密碼。

### 選項 A：內嵌 SQLite

設定檔只寫：

```toml
[database]
backend = "sqlite"
```

注意：使用 `sqlite` 時不可保留 `host`、`database`、`user`、`password_file`、`ca_file`、`schema_prefix`，否則服務端會拒絕啟動，以免誤以為資料仍寫在 PostgreSQL。

### 選項 B：PostgreSQL 相容資料庫（預設）

建一個給 Mokura 的資料庫與帳號（不需要 superuser；帳號要能在該資料庫建 schema）：

```sql
CREATE ROLE mokurauser LOGIN PASSWORD '...';
CREATE DATABASE mokuradb OWNER mokurauser ENCODING 'UTF8' TEMPLATE template0;
```

服務會自己建 `app_state`（帳號、token、分享、統計）與 `search`（索引，可重建）兩個 schema。
不需要任何擴充套件。建議資料庫開啟 SSL，並在 `pg_hba.conf` 用 `hostssl` 限定服務主機的來源位址。

設定檔的 `[database]` 見 `mokura.example.toml`。密碼不寫在 TOML：

```sh
sudo install -o root -g mokura -m 640 /dev/null /opt/mokura/db-password
sudoedit /opt/mokura/db-password          # 只放密碼一行
```

```toml
[database]
host = "<db-host>"
database = "<db-name>"
user = "<db-user>"
password_file = "db-password"            # 相對於設定檔所在資料夾
tls = "verify-full"
ca_file = "db-ca.crt"                    # 伺服器憑證的 CA；公開 CA 簽發的可省略
```

`tls = "require"` 只加密、不確認對方身分；沒有 CA 憑證檔時才用。

密碼也可以放環境變數：兩個 systemd 單元會讀 `/opt/mokura/.env`（`root:mokura`、權限 640），
設定改寫 `password_env = "PGPASSWORD"`。這時主機上的管理指令用 `deploy/mokura-admin`
（裝到 `/usr/local/sbin/`），它會帶入密碼並切成服務帳號：

```sh
sudo install -m 755 deploy/mokura-admin /usr/local/sbin/mokura-admin
sudo mokura-admin user set-password
```

## 安裝到 Debian／Ubuntu

從一台全新的主機到可以登入的完整步驟。前提：

- 若選用 PostgreSQL：資料庫已照上面建好，主機連得到（選用 SQLite 時可略過建立資料庫與 `/opt/mokura/.env`）。
- 儲存庫在主機上（或只複製 `deploy/`），建好的 `mokura-server`、`mokura` 在 `target/release/`（見「建置」；
  在別台建置再複製過來也可以，glibc 版本不可比目標主機新）。

以下在儲存庫根目錄、用 root 執行。

程式、設定、資料與備份都放在 `/opt/mokura/`，整個資料夾一起找、一起備份：

```text
/opt/mokura/
├── bin/            執行檔（root 所有）
├── mokura.toml     設定
├── .env            資料庫密碼（選用）
├── data/           data_dir：vault/（筆記）、git/（歷程）、logs/、狀態
└── backups/        每日狀態備份
```

預設位置可以用環境變數改，寫在 `/opt/mokura/.env`（服務、每日備份與 `mokura-admin` 都會讀）：

| 變數 | 預設 | 作用 |
| --- | --- | --- |
| `MOKURA_DATA_DIR` | 設定檔的 `data_dir`（`/opt/mokura/data`） | 資料目錄（筆記、歷程、日誌） |
| `MOKURA_BACKUP_DIR` | `/opt/mokura/backups` | 每日狀態備份 |
| `MOKURA_SERVER_CONFIG` | 單元以 `--config` 指定 `/opt/mokura/mokura.toml` | 直接執行 `mokura-server` 且不帶 `--config` 時的設定檔 |

改位置時要注意兩件事：

1. **先停服務並搬移既有資料**。指到空目錄，服務會當成全新的筆記庫啟動。
2. systemd 的寫入限制不讀環境變數。新位置不在 `/opt/mokura` 時，兩個單元都要加覆寫
   （`systemctl edit mokura`、`systemctl edit mokura-backup`），內容 `[Service]` 加
   `ReadWritePaths=新路徑`，且新位置不可在 `/home` 底下（`ProtectHome=yes`）。

用 PostgreSQL 時，資料庫本身不在這個資料夾裡，靠 `backups/` 內的狀態備份與資料庫自己的備份。

```sh
apt-get update && apt-get install -y git openssh-client ca-certificates curl
useradd --system --home-dir /opt/mokura/data --create-home --shell /usr/sbin/nologin mokura
install -d -o root -g mokura -m 750 /opt/mokura
install -d -o root -g root -m 755 /opt/mokura/bin
install -d -o mokura -g mokura -m 700 /opt/mokura/data /opt/mokura/backups
install -m 755 target/release/mokura-server target/release/mokura /opt/mokura/bin/
install -m 755 deploy/mokura-admin /usr/local/sbin/
install -m 644 deploy/mokura.service deploy/mokura-backup.service deploy/mokura-backup.timer /etc/systemd/system/
install -o root -g mokura -m 640 /dev/null /opt/mokura/.env
install -o root -g mokura -m 640 /dev/null /opt/mokura/mokura.toml
```

`/opt/mokura/.env` 放一行 `PGPASSWORD=資料庫密碼`。`/opt/mokura/mokura.toml`：

```toml
data_dir = "data"                                # 相對於設定檔所在資料夾，即 /opt/mokura/data
listen = "127.0.0.1:8787"
allowed_hosts = ["<your-domain>", "<your-server-ip>"]   # 對外的名稱與 IP
trusted_proxies = ["127.0.0.1"]                        # 同一台主機上的 nginx

[database]
host = "<db-host>"
database = "<db-name>"
user = "<db-user>"
password_env = "PGPASSWORD"
tls = "verify-full"
# ca_file = "db-ca.crt"
```

啟動、設定密碼、加上 HTTPS：

```sh
systemctl daemon-reload
systemctl enable --now mokura mokura-backup.timer
curl --retry 10 --retry-connrefused -s http://127.0.0.1:8787/healthz   # 應回 ok
mokura-admin user set-password
```

接著照下面的「HTTPS」裝 nginx，再依需要設定 fail2ban 與遠端 Git 推送。

## Docker

Compose 只啟動服務（資料庫用既有的 PostgreSQL 或內嵌 SQLite，準備步驟寫在 `compose.yaml` 開頭）：

```sh
cd deploy
export MOKURA_BIND=<區網位址>   # 之後的 docker compose 指令都需要這個變數
docker compose up -d --build
docker compose exec mokura mokura-server -c /etc/mokura/mokura.toml token create daily --kind user --scope write
```

容器內的設定要寫 `data_dir = "/data"`、`listen = "0.0.0.0:8787"`、`allow_all_interfaces = true`；只對區網開放靠 `MOKURA_BIND` 指定位址。
`compose.yaml` 已支援直接以 `MOKURA_DB_*` 環境變數傳入資料庫設定（設定檔可省略 `[database]`），或寫在 `config/mokura.toml`。
使用 PostgreSQL 時可於 `[database]` 填 `password_file = "/run/secrets/db-password"`（搭配 `deploy/db-password`）或改用 `MOKURA_DB_PASSWORD`；
改用 SQLite 時設 `backend = "sqlite"` 或 `MOKURA_DB_BACKEND=sqlite`，狀態與索引會留在 `mokura-data` 卷的 `/data`。

## 建置

```sh
cd web && npm ci && npm run build && cd ..   # 沒做這步，執行檔只有一個說明頁
cargo build --release -p mokura-server -p mokura-cli
```

## 第一次設定

**所有 `mokura-server` 管理指令都要用服務帳號執行**（`sudo -u mokura ...`）。用 root 執行會讓
Git 目錄與筆記的屬主變成 root，服務之後讀寫不了。下面為了簡短省略 `sudo -u mokura`。

資料目錄先建好：`sudo install -d -o mokura -g mokura -m 700 /opt/mokura/data`

1. 在遠端 Git 平台（例如 Gitea／GitHub）建一個**物件格式 SHA-256** 的空儲存庫，並把 `main` 設為保護分支
   （禁止 force push 與刪除分支）。
2. 複製 `mokura.example.toml` 改成 `/opt/mokura/mokura.toml`，填 `data_dir`、`listen`、`[git] remote`。
   推送建議用 SSH 部署金鑰。服務帳號的家目錄要設在 `/opt/mokura/data`
   （`useradd --system --home-dir /opt/mokura/data --create-home mokura`），金鑰放 `/opt/mokura/data/.ssh`；
   放在 `/home` 底下會被單元的 `ProtectHome=yes` 擋住。主機的 Git 全域設定不會被讀取。
3. 設定 Web 密碼：`mokura-server -c /opt/mokura/mokura.toml user set-password`
4. 發 token（secret 只顯示一次；之後要增刪 token 可透過 Web 設定頁或主機上的 `mokura-server token` 指令）：

   ```sh
   mokura-server -c ... token create daily-report --kind user  --scope write
   mokura-server -c ... token create claude-code  --kind agent --scope write
   mokura-server -c ... token create desktop-pc   --kind device --scope write
   mokura-server -c ... token create reader       --kind user  --scope read
   ```

5. 啟動：`mokura-server -c /opt/mokura/mokura.toml`

## HTTPS（必要）

Web 登入的 cookie 帶 `Secure`，瀏覽器只在 HTTPS（或 localhost）接受。Mokura 本身只提供 HTTP，
前面用 nginx 終結 HTTPS。範例是 `nginx-mokura.conf.example`。三處要對得起來：

| nginx | `mokura.toml` | 不一致時 |
| --- | --- | --- |
| `server_name` 與 `proxy_set_header Host $http_host;` | `allowed_hosts` | 全部回 403 |
| `proxy_set_header X-Real-IP $remote_addr;` | `trusted_proxies`（nginx 的位址） | 限流與日誌都記成代理位址 |
| `proxy_pass http://127.0.0.1:8787;` | `listen` | 連不上，或可繞過 nginx |

用區網自建 CA 簽憑證（名稱與位址換成自己的）。各台電腦信任這個 CA 之後，拿到 `ca.key` 的人可以簽出任何網站的憑證；簽完建議移到離線保存，重簽時再拿回來：

```sh
install -d -m 700 /etc/nginx/mokura && cd /etc/nginx/mokura
openssl req -x509 -newkey rsa:3072 -nodes -days 3650 -subj "/CN=Mokura LAN CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" \
  -keyout ca.key -out ca.crt
openssl req -newkey rsa:3072 -nodes -subj "/CN=<your-domain>" -keyout server.key -out server.csr
printf 'subjectAltName=DNS:<your-domain>,IP:<your-server-ip>\nextendedKeyUsage=serverAuth\n' > server.ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 397 \
  -extfile server.ext -out server.crt
chmod 600 ca.key server.key
```

伺服器憑證到期前要用同一個 CA 重簽（最後一個 `openssl x509`），再 `systemctl reload nginx`。

```sh
apt-get install -y nginx
install -m 644 deploy/nginx-mokura.conf.example /etc/nginx/conf.d/mokura.conf
sed -i 's/<your-domain>/<實際網域>/g; s/<your-server-ip>/<實際主機IP>/g' /etc/nginx/conf.d/mokura.conf
nginx -t && systemctl reload nginx
```

**每台要連線的電腦都要信任 `ca.crt`**，瀏覽器、桌面版與 CLI 都看作業系統的憑證存放區：

```sh
scp <user>@<host>:/etc/nginx/mokura/ca.crt mokura-root.crt
```

```powershell
# 目前使用者即可，不需系統管理員；Windows 會跳出確認視窗，請核對指紋
Import-Certificate -FilePath mokura-root.crt -CertStoreLocation Cert:\CurrentUser\Root
```

用 Docker Compose 而 nginx 在主機上時，容器看到的來源是 Docker 網路的閘道位址，
`trusted_proxies` 要填那個位址，`proxy_pass` 要改成 `MOKURA_BIND` 的位址。

## 驗證失敗日誌與 fail2ban

密碼錯誤、帶了無效或已撤銷的 token、以及因此被限流時，服務端各寫一行（沒帶憑證與會話過期不記）：

```text
WARN mokura_server::authlog: event=auth_failed kind=<password|device|token> ip=<來源位址>
```

`password` 是 Web 登入，`device` 是桌面版首次連線，`token` 是 `Authorization` 標頭。
日誌等級是 WARN；把 `RUST_LOG` 設成比 `warn` 嚴格（例如 `error`）會讓這些行消失。

```sh
apt-get install -y fail2ban python3-systemd
install -m 644 deploy/fail2ban/filter.d/mokura.conf /etc/fail2ban/filter.d/
install -m 644 deploy/fail2ban/jail.d/mokura.conf /etc/fail2ban/jail.d/
systemctl restart fail2ban
fail2ban-regex systemd-journal /etc/fail2ban/filter.d/mokura.conf   # 確認比對得到
fail2ban-client status mokura
fail2ban-client set mokura unbanip <位址>                            # 解除封鎖
```

- 拿著過期或已撤銷 token 的客戶端（例如忘了更新的腳本、桌面版）會持續失敗而被封。
- jail 只擋得到流量經過本機防火牆的情形；若服務運行於容器或代理後方，fail2ban 應放在實際接收流量的主機或閘道上。

## 接上 agent（MCP）

端點是 `/mcp`（Streamable HTTP），帶 `Authorization: Bearer <agent token>`。

```sh
claude mcp add --transport http mokura https://<your-mokura-host>/mcp --header "Authorization: Bearer <your-token>"
```

經 MCP 閘道（例如 LiteLLM）時，可為每個 agent 各發一組 token、各設一個上游項目：

```yaml
mcp_servers:
  mokura_claude:
    url: https://<your-mokura-host>/mcp
    transport: http
    auth_type: bearer_token
    auth_value: os.environ/MOKURA_TOKEN_CLAUDE
```

## 從 HackMD 腳本改接

把 API 位址換成 `https://<your-mokura-host>/hackmd/v1`，token 換成 `--kind user --scope write` 的 token。
差異：覆寫（`PATCH`）必須帶 `If-Match: <hash>`（先 `GET` 取得 `ETag`）；沒有刪除與團隊端點；
筆記 id 是路徑的編碼，改名後會變。

## 備份與還原

- 筆記與歷程：推送到 Gitea，由 Gitea 的備份涵蓋。
- 帳號、token、會話、分享、統計：`mokura-server -c ... backup /opt/mokura/backups`（每次一個新的
  `state-*.mokura`，不刪舊檔；內含密碼與 token 的雜湊）。建議排程每日一次。備份格式不分後端，
  可在 PostgreSQL 與 SQLite 之間互相還原。
- 索引：不用備份，啟動時自動補齊；要全量重建用 `reindex`（先停服務）。
- 檔案表：記錄筆記庫內所有檔案的 SHA-256，同樣不備份、可重建。要核對筆記庫與檔案表：
  `mokura-server -c ... verify`。這是唯讀指令，服務運行中也能執行：重算每個檔案的雜湊，列出「缺少」（資料庫有、磁碟沒有）、
  「多出」（磁碟有、資料庫沒有）、「不符」（雜湊不同，包括保留修改時間的改檔），有差異時結束碼非零。報告只列路徑，不含內容。
  服務運行中寫入的瞬間可能出現暫時差異，重跑即可；確認是真的差異後用 `reindex` 修復。

全量還原或切換資料庫後端（目標 1 小時內，T29）：

```sh
sudo install -d -o mokura -g mokura -m 700 /opt/mokura/data
sudo -u mokura git clone --bare ssh://git@<git-host>/<user>/<notes-repo>.git /opt/mokura/data/git
# 資料庫也沒了（或切換後端）時：先建好空的目標資料庫與 /opt/mokura/mokura.toml，再灌回備份
sudo mokura-admin restore /srv/backup/mokura/state-<最新>.mokura
sudo mokura-admin restore-vault
sudo systemctl start mokura
```

`restore` 只灌進空的資料表；資料庫裡已有資料或不完整／來源版本較新時整個拒絕。
筆記庫整個是空的而歷程裡有筆記時，服務會拒絕啟動（避免把「掛載點沒掛上」記成全部刪除）。

備份排程：把 `mokura-backup.service` 與 `mokura-backup.timer` 放到 `/etc/systemd/system`，
`systemctl enable --now mokura-backup.timer`。備份只新增不刪除，請自行安排保存期限與加密
（例如備份目錄放在加密磁碟）。服務升級時若資料庫結構改變，會先自動備份到 `data_dir/backups`；
要回滾就停服務、清空目標（PostgreSQL 清空 `app_state` schema；SQLite 移走 `app_state.db*`）、換回舊執行檔後 `restore` 那份備份。

單篇還原（T2）：Web 開啟該篇按「歷程」選版本「還原」；刪掉的筆記在「最近刪除」。
CLI：`mokura log 路徑` 查版本（`diff` 與 `restore` 僅限 `device` token，一般 API key 不提供舊版本與還原）。

## 升級

### 從舊目錄配置搬到 `/opt/mokura`

早期安裝放在 `/var/lib/mokura`、`/var/backups/mokura`、`/etc/mokura`、`/usr/local/bin`。只需做一次，
在儲存庫根目錄用 root 執行，參數是服務的健康檢查網址：

```sh
sh deploy/migrate-to-opt.sh http://127.0.0.1:8787/healthz
```

腳本會先做狀態備份並把舊配置封存到 `/root/mokura-premigrate-*.tar.gz`，搬移後比對筆記檔雜湊與歷程版本，
任一步失敗就退回舊配置。舊資料夾改名為 `*.old`，用一段時間確認無誤後再自行刪除（封存檔含資料庫密碼，一併處理）。

之後的一般升級：

```sh
sudo mokura-admin backup /opt/mokura/backups
sudo install -m 755 target/release/mokura-server target/release/mokura /opt/mokura/bin/
sudo systemctl restart mokura
```

從 DBM 改版前的早期 SQLite 舊版升級：早期資料目錄裡的 `state.db`、`index.db` 結構不同，不會自動搬移（新版的 SQLite 後端使用 `app_state.db` 與 `search.db`）；筆記與歷程不受影響。

## 監看

`GET /healthz`（不需 token）確認服務與資料庫都可用（資料庫斷線回 503）；`mokura status` 顯示待推送數與最後一次推送錯誤。
`scripts/healthcheck.py` 檢查存活、推送失敗、磁碟空間與備份新鮮度，有問題時非零結束，接到既有通知管道即可。

## 匯入既有筆記

```sh
sudo systemctl stop mokura
sudo mokura-admin import /path/to/export
sudo systemctl start mokura
```

匯出資料夾要讓 `mokura` 帳號讀得到。

HackMD 的完整匯出解壓後直接指定資料夾。檔名不合規則會改名並列出對照；本機圖片搬到
`attachments/`；**遠端圖片不下載**，只列清單；未匯入的檔案（非 Markdown 檔、無副檔名、超過上限、
非 UTF-8、符號連結、點開頭檔等）會一併在報告列出相對路徑、大小與略過原因，並明顯標示非空檔
（點開頭資料夾彙總為一行並註明檔數）。尚未用真實的 HackMD 匯出驗證過。

## 遠端 Git 唯讀備援

服務端停機時，可在遠端 Git 平台網頁讀筆記與歷史。不要直接在遠端編輯：服務端永不 force push，
遠端多出的 commit 會讓之後的推送一直被拒，需要手動處理。

## 桌面版

左上「連線到伺服器」輸入網址與 Web 密碼，取得一組裝置 token（存在 Windows 認證管理員，
`mokura-server token list` 可看最後使用時間並撤銷）。按 `Ctrl+S` 才送出；斷線時留在本機草稿。
發佈與簽章見 [SIGNING.md](SIGNING.md)。
