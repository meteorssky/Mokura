//! 內建 API 文件頁（DL-104，`GET /api/docs`）。
//!
//! 單頁繁體中文 HTML，內容由內嵌的 `openapi.json`（[`crate::api::OPENAPI`]）與
//! [`crate::mcp::all_tools`] 的工具定義產生，不另外手抄一份。伺服器端渲染、
//! 不用腳本、不連外部資源；與 `openapi.json` 一樣不需登入（只含介面說明，
//! 不含資料與設定）。

use std::sync::OnceLock;

use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::api::OPENAPI;
use crate::mcp;

/// 限制性 CSP（DL-104）：只准內嵌樣式，腳本、外部資源與框架一律封鎖。
/// 比照 `web.rs` 的 SHARE_POLICY 做法；全域 `security_headers` 用 `or_insert`，
/// 這裡設的標頭會生效。
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; \
    base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// 內嵌樣式：支援深淺色（prefers-color-scheme），390px 寬不水平捲動整頁，
/// 寬表格在 `.table-wrap` 內自己捲。
const STYLE: &str = ":root{color-scheme:light dark;--bg:#ffffff;--fg:#1f2328;--muted:#59636e;\
--line:#d1d9e0;--card:#f6f8fa;--code:#f6f8fa;--accent:#0969da;--get:#1a7f37;--post:#0969da;\
--put:#9a6700;--patch:#8250df;--delete:#cf222e;--ro:#1a7f37;--rw:#bc4c00}\n\
@media (prefers-color-scheme:dark){:root{--bg:#0d1117;--fg:#e6edf3;--muted:#9198a1;--line:#3d444d;\
--card:#151b23;--code:#151b23;--accent:#4493f8;--get:#3fb950;--post:#4493f8;--put:#d29922;\
--patch:#ab7df8;--delete:#f85149;--ro:#3fb950;--rw:#e3852e}}\n\
*{box-sizing:border-box}\n\
body{margin:0;background:var(--bg);color:var(--fg);\
font:15px/1.7 system-ui,'Microsoft JhengHei','Noto Sans TC',sans-serif;overflow-wrap:anywhere}\n\
main{max-width:62rem;margin:0 auto;padding:.5rem 1rem 3rem}\n\
h1{font-size:1.5rem;margin:.8rem 0 .2rem}\n\
h2{font-size:1.2rem;margin:2rem 0 .6rem;padding-bottom:.3rem;border-bottom:1px solid var(--line)}\n\
h3{font-size:1.05rem;margin:1.6rem 0 .4rem;font-family:ui-monospace,Consolas,monospace}\n\
h4{font-size:1rem;margin:1.2rem 0 .4rem}\n\
p{margin:.4rem 0}\n\
a{color:var(--accent)}\n\
code{font-family:ui-monospace,Consolas,monospace;background:var(--code);\
padding:.08rem .3rem;border-radius:.25rem}\n\
.sub{color:var(--muted)}\n\
.nav{background:var(--card);border:1px solid var(--line);border-radius:.5rem;\
padding:.6rem 1rem;margin:1rem 0}\n\
.nav ul{margin:.2rem 0;padding-left:1.2rem}\n\
.nav li{margin:.1rem 0}\n\
.table-wrap{overflow-x:auto;margin:.4rem 0}\n\
table{border-collapse:collapse;width:100%}\n\
th,td{border:1px solid var(--line);padding:.28rem .55rem;text-align:left;vertical-align:top}\n\
th{background:var(--card);white-space:nowrap}\n\
td:first-child{overflow-wrap:normal}\n\
td code{white-space:normal}\n\
.method{display:inline-block;padding:0 .45rem;border:1px solid;border-radius:.35rem;\
font-weight:600;font-size:.82em;font-family:ui-monospace,Consolas,monospace;white-space:nowrap}\n\
.m-get{color:var(--get);border-color:var(--get)}\n\
.m-post{color:var(--post);border-color:var(--post)}\n\
.m-put{color:var(--put);border-color:var(--put)}\n\
.m-patch{color:var(--patch);border-color:var(--patch)}\n\
.m-delete{color:var(--delete);border-color:var(--delete)}\n\
.tag{display:inline-block;padding:0 .45rem;border:1px solid;border-radius:.6rem;\
font-size:.8em;white-space:nowrap}\n\
.tag-ro{color:var(--ro);border-color:var(--ro)}\n\
.tag-rw{color:var(--rw);border-color:var(--rw)}\n\
.op{border:1px solid var(--line);border-radius:.5rem;padding:.2rem 1rem .8rem;margin:.8rem 0}\n\
footer{margin-top:2.5rem;padding-top:.8rem;border-top:1px solid var(--line);color:var(--muted)}";

/// 路由方法固定順序（openapi.json 只出現這五種）
const METHODS: [&str; 5] = ["get", "post", "put", "patch", "delete"];

/// 文件頁只建置一次：內容來自編譯期常數，不會在執行期改變
static PAGE: OnceLock<String> = OnceLock::new();

/// `GET /api/docs`：不需登入（比照 `openapi.json`）
pub async fn docs() -> Response {
    let page: &'static str = PAGE.get_or_init(render).as_str();
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CONTENT_SECURITY_POLICY, POLICY),
        ],
        page,
    )
        .into_response()
}

/// 跳脫所有插入 HTML 的字串（本文與屬性值 alike）
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn spec() -> &'static Value {
    static SPEC: OnceLock<Value> = OnceLock::new();
    SPEC.get_or_init(|| serde_json::from_str(OPENAPI).expect("openapi.json 不是合法 JSON"))
}

/// `$ref` 的最後一段（`#/components/schemas/Note` → `Note`）
fn ref_name(reference: &str) -> &str {
    reference.rsplit('/').next().unwrap_or(reference)
}

fn lookup(reference: &str) -> Option<&'static Value> {
    let name = ref_name(reference);
    spec().pointer("/components/schemas")?.get(name)
}

/// 型別的可讀文字；`$ref` 解析成結構定義名稱
fn schema_type(schema: &Value) -> String {
    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
        return ref_name(reference).to_owned();
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        let joined: Vec<String> = values.iter().map(|v| v.to_string()).collect();
        return format!("列舉（{}）", joined.join("／"));
    }
    if let Some(value) = schema.get("const") {
        return format!("固定為 {value}");
    }
    if schema.get("oneOf").is_some() || schema.get("anyOf").is_some() {
        return "多型之一".to_owned();
    }
    match schema.get("type").and_then(Value::as_str) {
        Some("array") => format!("陣列<{}>", schema_type(&schema["items"])),
        Some("object") => "物件".to_owned(),
        Some(other) => match schema.get("format").and_then(Value::as_str) {
            Some(format) => format!("{other}（{format}）"),
            None => other.to_owned(),
        },
        None => "任意值".to_owned(),
    }
}

/// 物件結構定義的欄位摘要（`名稱: 型別`，非必填加 `?`）
fn field_summaries(schema: &Value) -> Vec<String> {
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    schema["properties"]
        .as_object()
        .map(|properties| {
            properties
                .iter()
                .map(|(name, value)| {
                    let optional = if required.contains(&name.as_str()) {
                        ""
                    } else {
                        "?"
                    };
                    format!("{name}{optional}: {}", schema_type(value))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn render_toc(out: &mut String) {
    out.push_str(
        "<nav class=\"nav\" aria-label=\"目錄\"><strong>目錄</strong><ul>\
        <li><a href=\"#auth\">認證</a></li>\
        <li><a href=\"#rest\">REST API</a><ul>",
    );
    for path in spec()["paths"].as_object().expect("paths 物件").keys() {
        out.push_str(&format!(
            "<li><a href=\"#path-{}\">{}</a></li>",
            escape(path),
            escape(path)
        ));
    }
    out.push_str("</ul></li><li><a href=\"#mcp\">MCP 工具</a><ul>");
    for tool in mcp::all_tools() {
        out.push_str(&format!(
            "<li><a href=\"#tool-{}\">{}</a></li>",
            escape(&tool.name),
            escape(&tool.name)
        ));
    }
    out.push_str("</ul></li></ul></nav>");
}

fn render_auth(out: &mut String) {
    out.push_str(
        "<h2 id=\"auth\">認證</h2>\
        <p>除了本頁、<code>/healthz</code> 與 <code>/api/v1/openapi.json</code>，所有端點\
        都要帶 <code>Authorization: Bearer &lt;token&gt;</code> 標頭。Token 分\
        <code>user</code>、<code>agent</code>、<code>device</code> 三種用途，各有\
        唯讀與可寫兩種權限；token 只在建立時顯示一次，不放進日誌、網址或 Git。</p>\
        <p>寫入類操作受每小時配額限制，超限時回 429 與 <code>Retry-After</code> 標頭，\
        細節見各端點說明。本頁與 <code>openapi.json</code> 一樣只是介面說明，\
        不含任何筆記資料與伺服器設定。</p>",
    );
}

/// 參數表（path／query）
fn render_parameters(out: &mut String, parameters: &Value) {
    let Some(parameters) = parameters.as_array() else {
        return;
    };
    out.push_str(
        "<div class=\"table-wrap\"><table><thead><tr>\
        <th>名稱</th><th>位置</th><th>必填</th><th>型別</th><th>說明</th>\
        </tr></thead><tbody>",
    );
    for parameter in parameters {
        let name = parameter["name"].as_str().unwrap_or_default();
        let location = match parameter["in"].as_str().unwrap_or_default() {
            "path" => "路徑",
            "query" => "查詢",
            other => other,
        };
        let required = if parameter["required"].as_bool().unwrap_or(false) {
            "是"
        } else {
            "否"
        };
        out.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(name),
            escape(location),
            required,
            escape(&schema_type(&parameter["schema"])),
            escape(parameter["description"].as_str().unwrap_or_default())
        ));
    }
    out.push_str("</tbody></table></div>");
}

/// request body 欄位表；`oneOf` 逐個變數列，非 JSON 內容型別只描述
fn render_request_body(out: &mut String, body: &Value) {
    let required = body["required"].as_bool().unwrap_or(false);
    let Some(content) = body["content"].as_object() else {
        return;
    };
    for (media, entry) in content {
        let schema = &entry["schema"];
        out.push_str(&format!(
            "<p class=\"sub\">內容型別 <code>{}</code>{}：</p>",
            escape(media),
            if required { "（必填）" } else { "" }
        ));
        if media != "application/json" {
            out.push_str(&format!(
                "<p>原始內文，型別為 <code>{}</code>。</p>",
                escape(&schema_type(schema))
            ));
            continue;
        }
        if let Some(variants) = schema.get("oneOf").and_then(Value::as_array) {
            for (index, variant) in variants.iter().enumerate() {
                out.push_str(&format!("<p>形式 {}：</p>", index + 1));
                render_fields(out, variant);
            }
            continue;
        }
        render_fields(out, schema);
    }
}

fn render_fields(out: &mut String, schema: &Value) {
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(properties) = schema["properties"].as_object() else {
        out.push_str(&format!("<p>{}", escape(&schema_type(schema))));
        out.push_str("</p>");
        return;
    };
    out.push_str(
        "<div class=\"table-wrap\"><table><thead><tr>\
        <th>欄位</th><th>型別</th><th>必填</th><th>說明</th>\
        </tr></thead><tbody>",
    );
    for (name, value) in properties {
        let must = if required.contains(&name.as_str()) {
            "是"
        } else {
            "否"
        };
        out.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape(name),
            escape(&schema_type(value)),
            must,
            escape(value["description"].as_str().unwrap_or_default())
        ));
    }
    out.push_str("</tbody></table></div>");
}

/// 回應狀態碼；JSON 回應附解析 `$ref` 後的結構定義摘要
fn render_responses(out: &mut String, responses: &Value) {
    let Some(responses) = responses.as_object() else {
        return;
    };
    let mut codes: Vec<&String> = responses.keys().collect();
    codes.sort_by_key(|code| match code.parse::<u16>() {
        Ok(number) => (0u8, number),
        Err(_) => (1, 0),
    });
    out.push_str(
        "<div class=\"table-wrap\"><table><thead><tr>\
        <th>狀態碼</th><th>說明</th><th>回應</th>\
        </tr></thead><tbody>",
    );
    for code in codes {
        let response = &responses[code];
        let description = response["description"].as_str().unwrap_or_default();
        let schema = &response["content"]["application/json"]["schema"];
        let summary = match schema.as_object() {
            Some(_) => {
                let (name, fields) =
                    if let Some(reference) = schema.get("$ref").and_then(Value::as_str) {
                        let name = ref_name(reference).to_owned();
                        let fields = lookup(reference).map(field_summaries).unwrap_or_default();
                        (name, fields)
                    } else {
                        (schema_type(schema), Vec::new())
                    };
                if fields.is_empty() {
                    escape(&name)
                } else {
                    format!(
                        "{}：<code>{}</code>",
                        escape(&name),
                        escape(&fields.join("、"))
                    )
                }
            }
            None => "—".to_owned(),
        };
        out.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td></tr>",
            escape(code),
            escape(description),
            summary
        ));
    }
    out.push_str("</tbody></table></div>");
}

fn render_operation(out: &mut String, path: &str, method: &str, operation: &Value) {
    let id = escape(&format!("op-{method}-{path}"));
    out.push_str(&format!(
        "<div class=\"op\"><h4 id=\"{id}\">\
            <span class=\"method m-{method}\">{}</span> <code>{}</code></h4>",
        method.to_uppercase(),
        escape(path)
    ));
    if let Some(summary) = operation["summary"].as_str() {
        out.push_str(&format!("<p><strong>{}</strong></p>", escape(summary)));
    }
    if let Some(description) = operation["description"].as_str() {
        out.push_str(&format!("<p>{}</p>", escape(description)));
    }
    if let Some(parameters) = operation.get("parameters") {
        out.push_str("<p class=\"sub\">參數：</p>");
        render_parameters(out, parameters);
    }
    if let Some(body) = operation.get("requestBody") {
        out.push_str("<p class=\"sub\">Request body：</p>");
        render_request_body(out, body);
    }
    if let Some(responses) = operation.get("responses") {
        out.push_str("<p class=\"sub\">回應：</p>");
        render_responses(out, responses);
    }
    out.push_str("</div>");
}

fn render_rest(out: &mut String) {
    out.push_str(
        "<h2 id=\"rest\">REST API</h2>\
        <p>Base path <code>/api/v1</code>。路徑參數 <code>{path}</code> 可含\
        <code>/</code>。機器可讀合約見 <code>/api/v1/openapi.json</code>。</p>",
    );
    let paths = spec()["paths"].as_object().expect("paths 物件");
    for (path, item) in paths {
        out.push_str(&format!(
            "<h3 id=\"path-{}\">{}</h3>",
            escape(path),
            escape(path)
        ));
        for method in METHODS {
            if let Some(operation) = item.get(method) {
                render_operation(out, path, method, operation);
            }
        }
    }
}

fn render_mcp(out: &mut String) {
    out.push_str(
        "<h2 id=\"mcp\">MCP 工具</h2>\
        <p>端點 <code>/mcp</code>（Streamable HTTP，2026-07-28 版無狀態），\
        同樣帶 <code>Authorization: Bearer &lt;token&gt;</code>。以下由服務端的\
        工具定義產生；唯讀工具用唯讀 key 即可呼叫，標記「需可寫 key」的工具\
        只對可寫 key 開放。沒有移動工具；刪除須帶 <code>base_hash</code>，\
        且可由使用者從「最近刪除」還原。</p>",
    );
    for tool in mcp::all_tools() {
        let annotations = tool.annotations.as_ref();
        let read_only = annotations.and_then(|a| a.read_only_hint).unwrap_or(false);
        let destructive = annotations
            .and_then(|a| a.destructive_hint)
            .unwrap_or(false);
        out.push_str(&format!(
            "<div class=\"op\"><h4 id=\"tool-{}\"><code>{}</code> {}",
            escape(&tool.name),
            escape(&tool.name),
            if read_only {
                "<span class=\"tag tag-ro\">唯讀 key 可用</span>"
            } else {
                "<span class=\"tag tag-rw\">需可寫 key</span>"
            }
        ));
        if destructive {
            out.push_str(" <span class=\"tag tag-rw\">破壞性</span>");
        }
        out.push_str("</h4>");
        if let Some(description) = tool.description.as_deref() {
            out.push_str(&format!("<p>{}</p>", escape(description)));
        }
        let schema = &tool.input_schema;
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if let Some(properties) = schema["properties"].as_object() {
            if !properties.is_empty() {
                out.push_str(
                    "<div class=\"table-wrap\"><table><thead><tr>\
                    <th>參數</th><th>型別</th><th>必填</th><th>說明</th>\
                    </tr></thead><tbody>",
                );
                for (name, value) in properties {
                    let must = if required.contains(&name.as_str()) {
                        "是"
                    } else {
                        "否"
                    };
                    out.push_str(&format!(
                        "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td></tr>",
                        escape(name),
                        escape(&schema_type(value)),
                        must,
                        escape(value["description"].as_str().unwrap_or_default())
                    ));
                }
                out.push_str("</tbody></table></div>");
            } else {
                out.push_str("<p class=\"sub\">沒有參數。</p>");
            }
        }
        out.push_str("</div>");
    }
}

fn render_footer(out: &mut String) {
    out.push_str(
        "<footer><p>機器可讀合約：<code>/api/v1/openapi.json</code>；\
        能力清單：<code>/api/v1/capabilities</code>。本頁由服務端渲染，\
        不使用腳本與外部資源。</p></footer>",
    );
}

fn render() -> String {
    let info = &spec()["info"];
    let mut out = String::with_capacity(64 * 1024);
    out.push_str(
        "<!doctype html><html lang=\"zh-Hant\"><head><meta charset=\"utf-8\">\
        <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
        <meta name=\"robots\" content=\"noindex\">\
        <title>Mokura API 文件</title><style>",
    );
    out.push_str(STYLE);
    out.push_str("</style></head><body><main>");
    out.push_str(&format!(
        "<h1>{} 文件</h1><p class=\"sub\">版本 {}。{}</p>",
        escape(info["title"].as_str().unwrap_or("Mokura API")),
        escape(info["version"].as_str().unwrap_or_default()),
        escape(info["description"].as_str().unwrap_or_default())
    ));
    render_toc(&mut out);
    render_auth(&mut out);
    render_rest(&mut out);
    render_mcp(&mut out);
    render_footer(&mut out);
    out.push_str("</main></body></html>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_covers_text_and_attributes() {
        assert_eq!(escape("a<b>&\"c'"), "a&lt;b&gt;&amp;&quot;c&#39;");
    }

    #[test]
    fn ref_names_resolve() {
        assert_eq!(ref_name("#/components/schemas/Note"), "Note");
        assert!(lookup("#/components/schemas/Note").is_some());
        assert!(lookup("#/components/schemas/NoSuch").is_none());
        assert_eq!(
            schema_type(&serde_json::json!({"$ref": "#/components/schemas/Written"})),
            "Written"
        );
    }

    #[test]
    fn page_has_no_script_or_external_resource() {
        let page = render();
        assert!(!page.to_lowercase().contains("<script"));
        assert!(!page.contains("http://") && !page.contains("https://"));
        assert!(page.contains("prefers-color-scheme"));
    }
}
