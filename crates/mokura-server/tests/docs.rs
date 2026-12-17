//! 內建 API 文件頁（DL-104，GET /api/docs）：內容由 openapi.json 與 MCP 工具定義產生。

mod common;

use common::{Server, TempDir, config};

fn start() -> (TempDir, Server) {
    let dir = TempDir::new();
    let server = Server::start(config(&dir.0, ""));
    (dir, server)
}

/// 文件頁的 h4 區塊：從 `<h4` 切開，每塊是一個工具或端點的標題起直到下一個標題
fn headings(html: &str) -> Vec<&str> {
    html.split("<h4").skip(1).collect()
}

#[test]
fn docs_page_is_public_html_without_scripts_or_external_resources() {
    let (_dir, server) = start();
    let client = server.client("");

    // 不需登入（比照 openapi.json）
    let reply = client.get("/api/docs");
    assert_eq!(reply.status, 200);
    assert_eq!(
        reply.header("content-type"),
        Some("text/html; charset=utf-8")
    );

    // 限制性 CSP：只准內嵌樣式，沒有 script-src（default-src 'none' 已封鎖腳本）
    let policy = reply
        .header("content-security-policy")
        .expect("缺少 Content-Security-Policy 標頭");
    assert!(policy.contains("default-src 'none'"), "{policy}");
    assert!(!policy.contains("script-src"), "{policy}");
    assert!(policy.contains("frame-ancestors 'none'"), "{policy}");

    let html = String::from_utf8_lossy(&reply.body).into_owned();
    // 沒有腳本、沒有外部資源引用（http:// 或 https:// 開頭的任何資源）
    assert!(
        !html.to_lowercase().contains("<script"),
        "文件頁出現 <script"
    );
    assert!(!html.contains("http://"), "文件頁出現 http:// 外部資源");
    assert!(!html.contains("https://"), "文件頁出現 https:// 外部資源");
    // 樣式內嵌且支援深淺色
    assert!(html.contains("<style>"), "樣式沒有內嵌");
    assert!(html.contains("prefers-color-scheme"), "缺少深淺色支援");
}

#[test]
fn docs_page_lists_every_openapi_operation() {
    let (_dir, server) = start();
    let client = server.client("");
    let html = String::from_utf8_lossy(&client.get("/api/docs").body).into_owned();
    let spec = client.get("/api/v1/openapi.json").expect(200);

    let paths = spec["paths"].as_object().expect("openapi paths");
    assert!(!paths.is_empty());
    let blocks = headings(&html);
    for (path, item) in paths {
        assert!(html.contains(path), "文件頁缺少路徑 {path}");
        for (method, _operation) in item.as_object().expect("操作") {
            let wanted = format!(">{}<", method.to_uppercase());
            let found = blocks.iter().any(|block| {
                block.contains(&wanted) && block.contains(&format!("<code>{path}</code>"))
            });
            assert!(found, "文件頁缺少 {method} {path}");
        }
    }
}

#[test]
fn docs_page_lists_every_mcp_tool_with_key_requirement() {
    let (_dir, server) = start();
    let client = server.client("");
    let html = String::from_utf8_lossy(&client.get("/api/docs").body).into_owned();

    let tools = mokura_server::mcp::all_tools();
    assert!(!tools.is_empty());
    let blocks = headings(&html);
    for tool in &tools {
        let block = blocks
            .iter()
            .find(|block| block.contains(&format!("id=\"tool-{}\"", tool.name)))
            .unwrap_or_else(|| panic!("文件頁缺少 MCP 工具 {}", tool.name));
        let read_only = tool
            .annotations
            .as_ref()
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false);
        if read_only {
            assert!(
                block.contains("唯讀 key 可用"),
                "{} 應標示唯讀 key 可用",
                tool.name
            );
        } else {
            assert!(
                block.contains("需可寫 key"),
                "{} 應標示需要可寫 key",
                tool.name
            );
        }
    }
}
