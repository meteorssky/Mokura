//! 分享連結、改名改寫連結、裝置 token、桌面版發佈（SHR-01..03、WRT-16、DSK-21、DIST-01）。

mod common;

use common::{Server, TempDir, config};
use mokura_server::app::lock;
use mokura_server::state::{Kind, Scope};
use serde_json::json;

fn start(extra: &str) -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, extra));
    (dir, server)
}

/// W9、SHR-02、T28：只看得到該篇與它引用的附件；撤銷、過期、刪除後失效。
#[test]
fn t28_share_exposes_only_that_note() {
    let (_dir, server) = start("");
    let owner = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    let png = |b: u8| vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, b];
    let upload = |bytes: u8| {
        owner
            .send("POST", "/api/v1/attachments?extension=png", &[], png(bytes))
            .expect(201)["path"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let used = upload(1);
    let unused = upload(2);
    owner.create("秘密.md", "SECRET-OTHER\n");
    owner.create(
        "公開/分享.md",
        &format!("---\ntitle: <b>標題</b>\n---\n# 給別人看\n![圖](../{used})\n[[秘密]] [另一篇](../秘密.md)\n<script>x</script>\n"),
    );
    let created = owner
        .post("/api/v1/shares", json!({"path": "公開/分享.md", "days": 7}))
        .expect(201);
    let url = created["url"].as_str().unwrap().to_owned();
    let id = created["share"]["id"].as_str().unwrap().to_owned();

    let anonymous = server.client("");
    let page = anonymous.get(&url);
    assert_eq!(page.status, 200);
    let html = String::from_utf8_lossy(&page.body).into_owned();
    assert!(
        html.contains("給別人看") && html.contains("&lt;b&gt;標題"),
        "{html}"
    );
    assert!(!html.contains("<script") && !html.contains("SECRET-OTHER"));
    let policy = page.header("content-security-policy").unwrap();
    assert!(policy.contains("default-src 'none'") && !policy.contains("script"));

    let image = anonymous.get(&format!("{url}/files/{used}"));
    assert_eq!(
        (image.status, image.body.as_slice()),
        (200, png(1).as_slice())
    );
    assert!(
        image
            .header("content-disposition")
            .unwrap()
            .starts_with("attachment;"),
        "{:?}",
        image.header("content-disposition")
    );
    for path in [
        format!("{url}/files/{unused}"),
        format!("{url}/files/秘密.md"),
        format!("{url}/files/%2e%2e%2f秘密.md"),
        format!("{url}/files/公開/分享.md"),
        "/s/0000".to_owned(),
        format!("{url}x"),
    ] {
        let reply = anonymous.get(&path);
        assert!(
            [400, 404].contains(&reply.status),
            "{path} {}",
            reply.status
        );
        assert!(!String::from_utf8_lossy(&reply.body).contains("SECRET-OTHER"));
    }
    // 分享金鑰不能拿來當 token
    server
        .client(url.trim_start_matches("/s/"))
        .get("/api/v1/notes")
        .expect(401);
    // 清單不含金鑰
    let listed = owner.get("/api/v1/shares").expect(200).to_string();
    assert!(!listed.contains(url.trim_start_matches("/s/")));

    owner.delete(&format!("/api/v1/shares/{id}")).expect(200);
    assert_eq!(anonymous.get(&url).status, 404);

    // 過期
    let again = owner
        .post("/api/v1/shares", json!({"path": "公開/分享.md", "days": 1}))
        .expect(201)["url"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(anonymous.get(&again).status, 200);
    let expired = lock(&server.app.state)
        .share("公開/分享.md", Some(1))
        .unwrap()
        .0;
    assert_eq!(anonymous.get(&format!("/s/{expired}")).status, 200);
    // 刪除筆記後，同一路徑的新內容不能被舊連結看到
    owner.delete("/api/v1/notes/公開/分享.md").expect(200);
    owner.create("公開/分享.md", "新的私人內容\n");
    assert_eq!(anonymous.get(&again).status, 404);
}

/// E15、WRT-16、T20：預演列出受影響檔案；確認後完成，其他位元組不變，歷程不中斷。
#[test]
fn t20_rename_updates_links_in_one_commit() {
    let (_dir, server) = start("");
    let owner = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    owner.create("甲/舊.md", "[鄰](鄰.md)\r\n");
    owner.create(
        "甲/鄰.md",
        "\u{feff}見 [[舊]] 與 [文](舊.md)\r\n`[[舊]]`\r\n",
    );
    owner.create("無關.md", "舊\n");
    let body = json!({"from": "甲/舊.md", "to": "乙/新.md", "update_links": true, "dry_run": true});
    let dry = owner.post("/api/v1/move", body).expect(200);
    assert_eq!(dry["links"], json!(["甲/舊.md", "甲/鄰.md"]));
    let before = server.commits();
    let moved = owner
        .post(
            "/api/v1/move",
            json!({"from": "甲/舊.md", "to": "乙/新.md", "update_links": true}),
        )
        .expect(200);
    // 被移動的筆記自己也要改寫，所以多一個 commit（DL-044）
    assert_eq!(server.commits(), before + 2);
    assert_eq!(moved["links"], json!(["乙/新.md", "甲/鄰.md"]));
    let read = |path: &str| std::fs::read_to_string(server.vault().join(path)).unwrap();
    assert_eq!(
        read("甲/鄰.md"),
        "\u{feff}見 [[新]] 與 [文](../乙/新.md)\r\n`[[舊]]`\r\n"
    );
    assert_eq!(read("乙/新.md"), "[鄰](../甲/鄰.md)\r\n");
    assert_eq!(read("無關.md"), "舊\n");
    let history = owner.get("/api/v1/history/乙/新.md").expect(200);
    assert_eq!(history["versions"].as_array().unwrap().len(), 3);
    assert_eq!(history["versions"][2]["path"], "甲/舊.md");

    // 不要求時完全不動別的檔案
    owner
        .post(
            "/api/v1/move",
            json!({"from": "乙/新.md", "to": "乙/再改.md"}),
        )
        .expect(200);
    assert!(read("甲/鄰.md").contains("[[新]]"));
}

/// DSK-21、AUT-07：密碼換裝置 token；同名重發會撤銷舊的；可單獨撤銷。
#[test]
fn aut07_device_token_from_password() {
    let (_dir, server) = start("");
    lock(&server.app.state)
        .set_password("correct horse")
        .unwrap();
    let anonymous = server.client("");
    anonymous
        .post(
            "/web/device-token",
            json!({"password": "nope nope", "label": "pc"}),
        )
        .expect(401);
    let login = || {
        let token = anonymous
            .post(
                "/web/device-token",
                json!({"password": "correct horse", "label": "pc-1"}),
            )
            .expect(200)["token"]
            .as_str()
            .unwrap()
            .to_owned();
        server.client(&token)
    };
    let first = login();
    first.create("a.md", "x");
    let log = server.git(&[
        "log",
        "-1",
        "--format=%(trailers:key=Mokura-Source,valueonly)",
    ]);
    assert_eq!(log.trim(), "desktop");
    let second = login();
    first.get("/api/v1/notes").expect(401);
    second.get("/api/v1/notes").expect(200);
    second.get("/api/v1/tokens").expect(403);
    lock(&server.app.state).revoke("pc-1").unwrap();
    second.get("/api/v1/notes").expect(401);
}

/// DIST-01：發行資料夾中的版本；需要 token；檔名不可帶路徑。
#[test]
fn dist01_serves_desktop_release() {
    let dir = TempDir::new();
    let release = dir.0.join("release");
    std::fs::create_dir_all(&release).unwrap();
    let path = release.to_string_lossy().replace('\\', "/");
    let server = Server::start(config(&dir.0, &format!("release_dir = \"{path}\"\n")));
    let client = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    client.get("/api/v1/desktop").expect(404);
    std::fs::write(
        release.join("release.toml"),
        "version = \"0.2.0\"\nfile = \"m.exe\"\n",
    )
    .unwrap();
    std::fs::write(release.join("m.exe"), b"binary").unwrap();
    std::fs::write(release.join("m.exe.minisig"), "sig").unwrap();
    let info = client.get("/api/v1/desktop").expect(200);
    assert_eq!(
        info,
        json!({"version": "0.2.0", "file": "m.exe", "size": 6, "signature": "sig"})
    );
    let download = client.get("/api/v1/desktop/download");
    assert_eq!(
        (download.status, download.body.as_slice()),
        (200, &b"binary"[..])
    );
    server
        .client("")
        .get("/api/v1/desktop/download")
        .expect(401);
    std::fs::write(
        release.join("release.toml"),
        "version = \"1\"\nfile = \"../x\"\n",
    )
    .unwrap();
    client.get("/api/v1/desktop").expect(500);

    // L3：agent token 不可取得發行清單與下載桌面執行檔；下載亦受次數上限與併發保護
    std::fs::write(
        release.join("release.toml"),
        "version = \"0.2.0\"\nfile = \"m.exe\"\n",
    )
    .unwrap();
    let agent = server.client(&server.token("dl-agent", Kind::Agent, Scope::Read));
    agent.get("/api/v1/desktop").expect(403);
    agent.get("/api/v1/desktop/download").expect(403);
    let user_key = server.client(&server.token("dl-user", Kind::User, Scope::Read));
    user_key.get("/api/v1/desktop").expect(403);
    let limited_dev = server.client(&server.token("dl-limit", Kind::Device, Scope::Write));
    for _ in 0..6 {
        assert_eq!(limited_dev.get("/api/v1/desktop/download").status, 200);
    }
    assert_eq!(limited_dev.get("/api/v1/desktop/download").status, 429);
}

/// L5：分享頁面未認證端點應受 requests_per_minute 速率限制。
#[test]
fn l5_share_endpoint_is_rate_limited() {
    let (_dir, server) = start("[limits]\nrequests_per_minute = 3\n");
    let owner = server.client(&server.token("desktop", Kind::Device, Scope::Write));
    owner.create("限流.md", "hi\n");
    let url = owner
        .post("/api/v1/shares", json!({"path": "限流.md"}))
        .expect(201)["url"]
        .as_str()
        .unwrap()
        .to_owned();
    let anonymous = server.client("");
    for _ in 0..3 {
        assert_eq!(anonymous.get(&url).status, 200);
    }
    assert_eq!(anonymous.get(&url).status, 429);
}
