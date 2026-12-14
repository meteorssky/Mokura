//! 專案分區與群組（T33、F29、W14）。

mod common;

use common::{Client, Server, TempDir, config};
use mokura_server::state::{Kind, Scope};
use serde_json::{Value, json};

const WITH_GROUPS: &str = "[collections]\n\
    mokura = [\"Mokura\"]\n\
    homelab = [\"Lab\", \"Net\"]\n\
    \"日記\" = [\"日記\"]\n\n\
    [groups]\n\
    \"工作\" = [\"mokura\", \"homelab\"]\n";

fn write_config(server: &Server, text: &str) {
    std::fs::create_dir_all(server.vault().join(".mokura")).unwrap();
    std::fs::write(server.vault().join(".mokura/collections.toml"), text).unwrap();
}

fn names(list: &Value, key: &str) -> Vec<String> {
    list.as_array()
        .unwrap()
        .iter()
        .map(|item| item[key].as_str().unwrap().to_owned())
        .collect()
}

fn project<'a>(body: &'a Value, name: &str) -> &'a Value {
    body["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == name)
        .unwrap_or_else(|| panic!("沒有專案 {name}：{body}"))
}

/// 筆記路徑與內容 hash
fn paths(owner: &Client) -> Vec<String> {
    let mut list: Vec<String> = owner.get("/api/v1/notes").expect(200)["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            format!(
                "{} {}",
                n["path"].as_str().unwrap(),
                n["hash"].as_str().unwrap()
            )
        })
        .collect();
    list.sort();
    list
}

/// T33：群組、多資料夾專案、同一篇屬兩個專案、未分類；群組不改變可見範圍，也不改動筆記
#[test]
fn t33_projects_and_groups() {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    write_config(&server, WITH_GROUPS);
    let owner = server.writer();
    owner.create("Mokura/規格.md", "# 規格\n");
    owner.create("Lab/網路.md", "# 網路\n");
    owner.create("Net/路由.md", "---\nkb: mokura\n---\n# 路由\n");
    owner.create("日記/今天.md", "# 今天\n");
    owner.create("雜記.md", "# 雜記\n");
    let before = paths(&owner);

    let body = owner.get("/api/v1/projects").expect(200);
    assert_eq!(
        names(&body["projects"], "name"),
        ["homelab", "mokura", "日記"]
    );
    let homelab = project(&body, "homelab");
    assert_eq!(homelab["group"], "工作");
    assert_eq!(homelab["folders"], json!(["Lab", "Net"]));
    assert_eq!(homelab["notes"], 2);
    // 同一篇屬於兩個專案（資料夾與 kb）
    assert_eq!(
        project(&body, "mokura")["paths"],
        json!(["Mokura/規格.md", "Net/路由.md"])
    );
    assert_eq!(project(&body, "日記")["group"], Value::Null);
    assert_eq!(
        body["groups"],
        json!([{ "name": "工作", "projects": ["mokura", "homelab"] }])
    );
    assert_eq!(body["uncategorized"], 1);
    assert_eq!(body["warnings"], json!([]));

    // 受限的 token：只看到自己的專案；同群組的其他專案不因群組而可見
    let scoped = server.client(&server.token_for("lab", Kind::Agent, Scope::Read, &["homelab"]));
    let limited = scoped.get("/api/v1/projects").expect(200);
    assert_eq!(names(&limited["projects"], "name"), ["homelab"]);
    assert_eq!(
        limited["groups"],
        json!([{ "name": "工作", "projects": ["homelab"] }])
    );
    assert_eq!(limited["uncategorized"], 0);
    let visible: Vec<String> = names(&scoped.get("/api/v1/notes").expect(200)["notes"], "path");
    assert_eq!(visible.len(), 2, "{visible:?}");
    assert!(
        visible
            .iter()
            .all(|p| p.starts_with("Lab/") || p.starts_with("Net/"))
    );
    scoped.get("/api/v1/notes/Mokura/規格.md").expect(404);

    // 刪掉 [groups]：專案與歸屬不變，只是沒有群組
    write_config(&server, WITH_GROUPS.split("[groups]").next().unwrap());
    let plain = owner.get("/api/v1/projects").expect(200);
    assert_eq!(
        names(&plain["projects"], "name"),
        ["homelab", "mokura", "日記"]
    );
    assert_eq!(plain["groups"], json!([]));
    assert_eq!(project(&plain, "homelab")["group"], Value::Null);
    assert_eq!(
        project(&plain, "mokura")["paths"],
        body["projects"][1]["paths"]
    );

    // 群組指到不存在的專案、值寫錯：提示，知識庫照常
    write_config(
        &server,
        &format!(
            "{}\"工作\" = [\"mokura\", \"不存在\"]\n\"生活\" = \"日記\"\n",
            WITH_GROUPS.split("\"工作\"").next().unwrap()
        ),
    );
    let warned = owner.get("/api/v1/projects").expect(200);
    let warnings = warned["warnings"].to_string();
    assert!(warnings.contains("不存在"), "{warnings}");
    assert!(warnings.contains("生活"), "{warnings}");
    assert_eq!(project(&warned, "mokura")["group"], "工作");
    assert_eq!(project(&warned, "homelab")["notes"], 2);
    // 提示只給使用者本人
    assert_eq!(
        scoped.get("/api/v1/projects").expect(200)["warnings"],
        json!([])
    );
    let agent = server.client(&server.token("bot", Kind::Agent, Scope::Read));
    assert_eq!(
        agent.get("/api/v1/projects").expect(200)["warnings"],
        json!([])
    );

    // 整份格式錯誤：明確提示，筆記仍可瀏覽
    write_config(&server, "[collections]\nmokura = [\"Mokura\"\n");
    let broken = owner.get("/api/v1/projects").expect(200);
    // 只剩 front matter `kb` 定義的專案
    assert_eq!(names(&broken["projects"], "name"), ["mokura"]);
    assert_eq!(project(&broken, "mokura")["paths"], json!(["Net/路由.md"]));
    assert_eq!(broken["uncategorized"], 4);
    assert!(broken["warnings"][0].as_str().unwrap().contains("格式錯誤"));
    // 任何情況都不搬移或改寫筆記
    assert_eq!(paths(&owner), before);
    server.stop();
}

/// 沒有設定檔：沒有專案，全部是未分類
#[test]
fn t33_without_config() {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    let owner = server.writer();
    owner.create("a.md", "a\n");
    let body = owner.get("/api/v1/projects").expect(200);
    assert_eq!(
        body,
        json!({ "projects": [], "groups": [], "uncategorized": 1, "warnings": [] })
    );
    server.stop();
}
