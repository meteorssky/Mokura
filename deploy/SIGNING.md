# 桌面版簽章與發佈

建立憑證、安裝到各台電腦與保管金鑰請依序操作並核對結果。

## 兩種簽章，用途不同

| 簽章 | 保護什麼 | 誰驗證 |
| --- | --- | --- |
| Authenticode（自建 CA） | 執行檔沒被改過、Windows 認得發行者 | Windows |
| minisign（Ed25519） | 從服務端下載的更新套件，含檔名與版本 | Mokura 桌面版 |

## 一次性：建立自建簽章 CA

在**不是建置機**的電腦上建立根憑證，匯出後離線保存：

```powershell
$root = New-SelfSignedCertificate -Type Custom -KeyUsage CertSign, CRLSign -KeyExportPolicy Exportable `
  -Subject "CN=Mokura Root CA" -KeyLength 4096 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(10) `
  -CertStoreLocation Cert:\CurrentUser\My -TextExtension "2.5.29.19={critical}{text}ca=1&pathlength=0"

$leaf = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=Mokura Code Signing" -Signer $root `
  -KeyLength 3072 -HashAlgorithm SHA256 -NotAfter (Get-Date).AddMonths(14) -CertStoreLocation Cert:\CurrentUser\My

Export-Certificate -Cert $root -FilePath mokura-root.cer      # 公開部分，裝到每台電腦
Export-Certificate -Cert $leaf -FilePath mokura-signing.cer
Export-PfxCertificate -Cert $root -FilePath mokura-root.pfx -Password (Read-Host -AsSecureString "根金鑰密碼")
Export-PfxCertificate -Cert $leaf -FilePath mokura-signing.pfx -Password (Read-Host -AsSecureString "簽章金鑰密碼")
```

- `mokura-root.pfx` 移到離線媒體，並從這台電腦的憑證存放區刪除。
- `mokura-signing.pfx` 只放在建置機。兩個 `.pfx` 都**不可**進 repo。

每台要執行 Mokura 的 Windows（系統管理員）：

```powershell
Import-Certificate -FilePath mokura-root.cer -CertStoreLocation Cert:\LocalMachine\Root
Import-Certificate -FilePath mokura-signing.cer -CertStoreLocation Cert:\LocalMachine\TrustedPublisher
```

## 每次發佈

```powershell
cargo build --release -p mokura-desktop -p mokura-cli
signtool sign /fd SHA256 /sha1 <簽章憑證指紋> /tr http://timestamp.digicert.com /td SHA256 `
  target\release\mokura-desktop.exe target\release\mokura.exe
signtool verify /pa target\release\mokura-desktop.exe
```

時間戳記讓簽章在憑證過期後仍然有效；這一步會連到時間戳記伺服器。

minisign 金鑰只需產生一次（`minisign -G`），私鑰留在建置機。簽章時**可信註解必須是**
`file:<檔名> version:<版本>`，否則桌面版會拒絕：

```powershell
minisign -S -m mokura-desktop.exe -t "file:mokura-desktop.exe version:0.2.0"
```

把 `mokura-desktop.exe`、`mokura-desktop.exe.minisig` 與下面的 `release.toml`
放進服務端的 `release_dir`：

```toml
version = "0.2.0"
file = "mokura-desktop.exe"
```

## 使用者端

桌面版連線模式啟動時會向**自己的伺服器**查詢版本，有新版只顯示提示，不自動下載或安裝。
下載：帶 token 取 `GET /api/v1/desktop/download`，或用 Web 登入後開啟同一網址。

- 自建 CA 簽章的執行檔在初次執行時可能會觸發 SmartScreen 提示。
- 防毒攔截時請把檔案送防毒廠商判定或加例外，不要停用防毒。

## 到期與撤換

- 簽章憑證有效 14 個月：到期前一個月用根金鑰另發一張，重新安裝到 TrustedPublisher。
- 簽章金鑰外洩：把舊憑證匯入各台電腦的 `Cert:\LocalMachine\Disallowed`，再發新的。
- 根金鑰外洩：從各台電腦的 Root 移除舊根憑證，整組重做。
- minisign 私鑰外洩：產生新金鑰，更新各台電腦上的公鑰。
- 新增電腦：只需做上面「每台要執行 Mokura 的 Windows」兩行。
