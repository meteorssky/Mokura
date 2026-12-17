//! front matter 解析（COR-02）、agent 欄位（COR-11）。只讀取，原文位元組永遠不改寫。

use std::collections::HashMap;

use yaml_rust2::parser::{Event as YamlEvent, Parser as YamlParser};
use yaml_rust2::{Yaml, YamlLoader};

const MAX_YAML_BYTES: usize = 128 * 1024;
const MAX_YAML_DEPTH: usize = 32;
const MAX_YAML_EVENTS: usize = 50_000;
const MAX_YAML_ALIASES: usize = 16;
const MAX_YAML_NODES: usize = 16_384;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrontMatter {
    pub title: Option<String>,
    pub tags: Vec<String>,
    /// 別名，搜尋時與標題同等（E17）
    pub aliases: Vec<String>,
    /// 額外加入的知識庫（DL-006）
    pub kb: Vec<String>,
    pub source: Option<String>,
    pub agent: Option<String>,
    pub created: Option<String>,
    pub reason: Option<String>,
    pub private: bool,
    pub conflict_of: Option<String>,
    /// agent 提案檔指向的原筆記與當時的 hash
    pub proposal_for: Option<String>,
    pub base_hash: Option<String>,
    /// 格式錯誤時的說明（含行號）。有錯誤的筆記對 agent 一律視為私密（F22）。
    pub error: Option<String>,
}

impl FrontMatter {
    /// agent 看不到的筆記：明確標記，或 front matter 壞掉而無法確定（寧可少給）。
    pub fn hidden_from_agents(&self) -> bool {
        self.private || self.error.is_some()
    }
}

/// 回傳解析結果與本文開始的位元組位置（沒有 front matter 時為 BOM 之後）。
pub fn parse(source: &str) -> (FrontMatter, usize) {
    let start = if source.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut matter = FrontMatter::default();
    let mut lines = source[start..].split_inclusive('\n');
    let Some(first) = lines.next().filter(|line| line.trim_end() == "---") else {
        return (matter, start);
    };
    let yaml_start = start + first.len();
    let mut offset = yaml_start;
    for line in lines {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            read(&source[yaml_start..offset], &mut matter);
            return (matter, offset + line.len());
        }
        offset += line.len();
    }
    // 沒有結尾：多半只是分隔線；像 `鍵:` 開頭才當成寫壞的 front matter
    if source[yaml_start..]
        .lines()
        .next()
        .is_some_and(|line| line.split_once(':').is_some_and(|(key, _)| is_key(key)))
    {
        matter.error = Some("front matter 缺少結尾的 ---".into());
    }
    (matter, start)
}

fn is_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn preflight(yaml: &str) -> Result<(), String> {
    if yaml.len() > MAX_YAML_BYTES {
        return Err(format!("front matter 超過 {MAX_YAML_BYTES} 位元組上限"));
    }
    struct Frame {
        aid: usize,
        weight: usize,
        max_child_height: usize,
    }
    let mut parser = YamlParser::new_from_str(yaml);
    let mut stack: Vec<Frame> = Vec::new();
    let mut anchors: HashMap<usize, (usize, usize)> = HashMap::new();
    let mut events = 0usize;
    let mut aliases = 0usize;
    let mut total_nodes = 0usize;

    loop {
        let (event, _) = match parser.next_token() {
            Ok(pair) => pair,
            // 語法錯誤交給下面的 YamlLoader 回報標準行號訊息
            Err(_) => return Ok(()),
        };
        events += 1;
        if events > MAX_YAML_EVENTS {
            return Err(format!("front matter 項目數超過 {MAX_YAML_EVENTS} 上限"));
        }
        match event {
            YamlEvent::StreamEnd => break,
            YamlEvent::StreamStart | YamlEvent::Nothing | YamlEvent::DocumentStart => {}
            YamlEvent::DocumentEnd => stack.clear(),
            YamlEvent::SequenceStart(aid, _) | YamlEvent::MappingStart(aid, _) => {
                if stack.len() >= MAX_YAML_DEPTH {
                    return Err(format!("front matter 巢狀深度超過 {MAX_YAML_DEPTH} 層"));
                }
                total_nodes = total_nodes.saturating_add(1);
                if total_nodes > MAX_YAML_NODES {
                    return Err(format!("front matter 展開節點超過 {MAX_YAML_NODES} 上限"));
                }
                stack.push(Frame {
                    aid,
                    weight: 1,
                    max_child_height: 0,
                });
            }
            YamlEvent::SequenceEnd | YamlEvent::MappingEnd => {
                if let Some(frame) = stack.pop() {
                    let height = frame.max_child_height + 1;
                    if frame.aid > 0 {
                        anchors.insert(frame.aid, (frame.weight, height));
                    }
                    if let Some(parent) = stack.last_mut() {
                        parent.weight = parent.weight.saturating_add(frame.weight);
                        parent.max_child_height = parent.max_child_height.max(height);
                    }
                }
            }
            YamlEvent::Scalar(_, _, aid, _) => {
                total_nodes = total_nodes.saturating_add(1);
                if total_nodes > MAX_YAML_NODES {
                    return Err(format!("front matter 展開節點超過 {MAX_YAML_NODES} 上限"));
                }
                if aid > 0 {
                    anchors.insert(aid, (1, 0));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.weight = parent.weight.saturating_add(1);
                }
            }
            YamlEvent::Alias(id) => {
                aliases += 1;
                if aliases > MAX_YAML_ALIASES {
                    return Err(format!("front matter alias 超過 {MAX_YAML_ALIASES} 次上限"));
                }
                let (weight, height) = anchors.get(&id).copied().unwrap_or((1, 0));
                if stack.len().saturating_add(height) > MAX_YAML_DEPTH {
                    return Err(format!("front matter 巢狀深度超過 {MAX_YAML_DEPTH} 層"));
                }
                total_nodes = total_nodes.saturating_add(weight);
                if total_nodes > MAX_YAML_NODES {
                    return Err(format!("front matter 展開節點超過 {MAX_YAML_NODES} 上限"));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.weight = parent.weight.saturating_add(weight);
                    parent.max_child_height = parent.max_child_height.max(height);
                }
            }
        }
    }
    Ok(())
}

fn read(yaml: &str, matter: &mut FrontMatter) {
    if let Err(reason) = preflight(yaml) {
        matter.error = Some(reason);
        return;
    }
    let documents = match YamlLoader::load_from_str(yaml) {
        Ok(documents) => documents,
        Err(error) => {
            // YAML 的第 1 行是檔案的第 2 行
            matter.error = Some(format!(
                "front matter 第 {} 行格式錯誤：{}",
                error.marker().line() + 1,
                error.info()
            ));
            return;
        }
    };
    let Some(Yaml::Hash(map)) = documents.first() else {
        if documents
            .first()
            .is_some_and(|d| !matches!(d, Yaml::Null | Yaml::BadValue))
        {
            matter.error = Some("front matter 必須是「鍵: 值」的清單".into());
        }
        return;
    };
    for (key, value) in map {
        let Some(key) = key.as_str() else { continue };
        match key.to_ascii_lowercase().as_str() {
            "title" => matter.title = scalar(value),
            "tags" => matter.tags = list(value),
            "aliases" | "alias" => matter.aliases = list(value),
            "kb" => matter.kb = list(value),
            "source" => matter.source = scalar(value),
            "agent" => matter.agent = scalar(value),
            "created" => matter.created = scalar(value),
            "reason" => matter.reason = scalar(value),
            "conflict_of" => matter.conflict_of = scalar(value),
            "proposal_for" => matter.proposal_for = scalar(value),
            "base_hash" => matter.base_hash = scalar(value),
            // 只有明確的否定值才算公開，其餘（含寫錯）一律當私密
            "private" => {
                matter.private = !matches!(
                    scalar(value).map(|v| v.to_ascii_lowercase()).as_deref(),
                    None | Some("false" | "no" | "off" | "0")
                ) || matches!(value, Yaml::Array(_) | Yaml::Hash(_));
            }
            _ => {}
        }
    }
}

fn scalar(value: &Yaml) -> Option<String> {
    match value {
        Yaml::String(text) | Yaml::Real(text) => Some(text.clone()),
        Yaml::Integer(number) => Some(number.to_string()),
        Yaml::Boolean(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// 清單，或 HackMD 常見的 `a, b` 字串
fn list(value: &Yaml) -> Vec<String> {
    let items: Vec<String> = match value {
        Yaml::Array(items) => items.iter().filter_map(scalar).collect(),
        other => scalar(other)
            .map(|text| text.split(',').map(str::to_owned).collect())
            .unwrap_or_default(),
    };
    items
        .into_iter()
        .map(|item| item.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect()
}

/// agent 產生的檔案一律帶的欄位（5.4 規則 2、COR-11）。
#[derive(Debug, Clone)]
pub struct AgentStamp<'a> {
    pub agent: &'a str,
    /// RFC 3339，UTC
    pub created: &'a str,
    pub reason: &'a str,
}

/// 產生 agent 檔案的完整內容。`extra` 是提案檔的附加欄位。
/// `body` 內若自帶 front matter，會留在本文中，不能蓋掉這裡的欄位。
pub fn agent_note(
    stamp: &AgentStamp<'_>,
    extra: &[(&str, &str)],
    body: &str,
) -> Result<String, &'static str> {
    agent_note_tagged(stamp, extra, &[], body)
}

/// 同 [`agent_note`]，外加 `tags` 清單；每個標籤都加引號，不能跳出清單。
pub fn agent_note_tagged(
    stamp: &AgentStamp<'_>,
    extra: &[(&str, &str)],
    tags: &[&str],
    body: &str,
) -> Result<String, &'static str> {
    if stamp.agent.trim().is_empty() {
        return Err("缺少 agent");
    }
    if stamp.created.trim().is_empty() {
        return Err("缺少 created");
    }
    if stamp.reason.trim().is_empty() {
        return Err("缺少 reason");
    }
    let mut out = String::from("---\n");
    let fields = [
        ("source", "agent"),
        ("agent", stamp.agent),
        ("created", stamp.created),
        ("reason", stamp.reason),
    ];
    for (key, value) in fields.iter().chain(extra) {
        out.push_str(&format!("{key}: {}\n", quote(value)));
    }
    if !tags.is_empty() {
        let tags: Vec<String> = tags.iter().map(|tag| quote(tag)).collect();
        out.push_str(&format!("tags: [{}]\n", tags.join(", ")));
    }
    out.push_str("---\n\n");
    // 本文原樣接上：提案內容接受時要位元組一致
    out.push_str(body);
    Ok(out)
}

/// 確保 agent 新增的筆記帶 `source: agent`、`agent`、`created`（沒有就補；已有的欄位不覆蓋）。
/// 既有的合法 front matter 原文保留，只補缺的欄位。
pub fn ensure_agent_fields(content: &str, agent: &str, created: &str) -> String {
    let start = if content.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let nl = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if let Some((yaml_start, close_offset)) = find_block(&content[start..]) {
        let yaml = &content[start + yaml_start..start + close_offset];
        if let Some((has_source, has_agent, has_created)) = inspect_agent_keys(yaml) {
            let mut insert = String::new();
            if !has_source {
                insert.push_str(&format!("source: \"agent\"{nl}"));
            }
            if !has_agent {
                insert.push_str(&format!("agent: {}{nl}", quote(agent)));
            }
            if !has_created {
                insert.push_str(&format!("created: {}{nl}", quote(created)));
            }
            if insert.is_empty() {
                return content.to_owned();
            }
            let at = start + close_offset;
            return format!("{}{}{}", &content[..at], insert, &content[at..]);
        }
    }
    let rest = &content[start..];
    let sep = if rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n") {
        ""
    } else {
        nl
    };
    format!(
        "{}---{nl}source: \"agent\"{nl}agent: {}{nl}created: {}{nl}---{nl}{sep}{rest}",
        &content[..start],
        quote(agent),
        quote(created)
    )
}

/// agent 整篇更新時沿用舊筆記的來源欄位（`source`、`agent`、`created`，DL-117）。
/// 新內容已有的欄位不動；舊筆記沒有的不添加；其他欄位以新內容為準。
pub fn keep_agent_fields(old: &str, new: &str) -> String {
    const KEYS: [&str; 3] = ["source", "agent", "created"];
    let skip = |text: &str| usize::from(text.starts_with('\u{feff}')) * '\u{feff}'.len_utf8();
    let old = &old[skip(old)..];
    let Some((from, to)) = find_block(old) else {
        return new.to_owned();
    };
    if inspect_agent_keys(&old[from..to]).is_none() {
        return new.to_owned();
    }
    let start = skip(new);
    let block = find_block(&new[start..]).and_then(|(from, to)| {
        inspect_agent_keys(&new[start + from..start + to]).map(|has| (has, start + to))
    });
    let has = block.map_or((false, false, false), |(has, _)| has);
    let nl = if new.contains("\r\n") { "\r\n" } else { "\n" };
    let mut insert = String::new();
    for (key, present) in KEYS.iter().zip([has.0, has.1, has.2]) {
        let line = old[from..to].lines().find(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.trim_end().eq_ignore_ascii_case(key) && !value.trim().is_empty()
            })
        });
        if let (false, Some(line)) = (present, line) {
            insert.push_str(line);
            insert.push_str(nl);
        }
    }
    if insert.is_empty() {
        return new.to_owned();
    }
    if let Some((_, at)) = block {
        return format!("{}{}{}", &new[..at], insert, &new[at..]);
    }
    let rest = &new[start..];
    let sep = if rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n") {
        ""
    } else {
        nl
    };
    format!("{}---{nl}{insert}---{nl}{sep}{rest}", &new[..start])
}

fn find_block(source: &str) -> Option<(usize, usize)> {
    let mut lines = source.split_inclusive('\n');
    let first = lines.next().filter(|line| line.trim_end() == "---")?;
    let yaml_start = first.len();
    let mut offset = yaml_start;
    for line in lines {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            return Some((yaml_start, offset));
        }
        offset += line.len();
    }
    None
}

fn inspect_agent_keys(yaml: &str) -> Option<(bool, bool, bool)> {
    if preflight(yaml).is_err() {
        return None;
    }
    let documents = YamlLoader::load_from_str(yaml).ok()?;
    let map = match documents.first() {
        None | Some(Yaml::Null | Yaml::BadValue) => return Some((false, false, false)),
        Some(Yaml::Hash(map)) => map,
        Some(_) => return None,
    };
    let has = |target: &str| {
        map.keys()
            .filter_map(|k| k.as_str())
            .any(|k| k.eq_ignore_ascii_case(target))
    };
    Some((has("source"), has("agent"), has("created")))
}

/// YAML 雙引號字串，避免換行或 `---` 注入其他欄位
pub fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// COR-02：各種寫法、BOM、CRLF；本文位置指向 front matter 之後。
    #[test]
    fn cor02_parses_common_styles() {
        let source = "\u{feff}---\r\ntitle: 週報\r\ntags: [a, 工作]\r\nkb: team\r\nprivate: true\r\n---\r\n# 內文\r\n";
        let (matter, body) = parse(source);
        assert_eq!(matter.title.as_deref(), Some("週報"));
        assert_eq!(matter.tags, ["a", "工作"]);
        assert_eq!(matter.kb, ["team"]);
        assert!(matter.private && matter.error.is_none());
        assert_eq!(&source[body..], "# 內文\r\n");

        let (matter, _) = parse("---\ntags: a, b\n...\n");
        assert_eq!(matter.tags, ["a", "b"]);
        let (matter, body) = parse("沒有 front matter\n---\ntitle: x\n---\n");
        assert_eq!((matter, body), (FrontMatter::default(), 0));
        let (matter, _) = parse("---\n---\n");
        assert!(matter.error.is_none());
    }

    /// COR-02：格式錯誤不中斷並回報位置；F22：此時對 agent 視為私密。
    #[test]
    fn cor02_reports_errors_and_fails_closed() {
        let (matter, _) = parse("---\ntitle: a\nbad: [1,\n---\nx\n");
        assert!(matter.error.as_deref().unwrap().contains('行'));
        assert!(matter.hidden_from_agents());
        let (matter, body) = parse("---\nprivate: true\n沒有結尾");
        assert!(matter.error.is_some());
        assert_eq!(body, 0);
        // 單純的分隔線不是錯誤
        assert!(parse("---\n\n段落").0.error.is_none());
        for public in ["private: false", "private: no", "private:"] {
            assert!(
                !parse(&format!("---\n{public}\n---\n")).0.private,
                "{public}"
            );
        }
        for private in [
            "private: yes",
            "private: ture",
            "private: [x]",
            "Private: TRUE",
        ] {
            assert!(
                parse(&format!("---\n{private}\n---\n")).0.private,
                "{private}"
            );
        }
    }

    /// COR-11：缺欄位拒絕；欄位值不能注入其他欄位。
    #[test]
    fn cor11_agent_note_requires_fields_and_escapes() {
        let stamp = AgentStamp {
            agent: "claude",
            created: "2026-12-11T00:00:00Z",
            reason: "x\"\n---\nprivate: true",
        };
        let note = agent_note(&stamp, &[], "---\nsource: me\n---\n").unwrap();
        let (matter, _) = parse(&note);
        assert_eq!(matter.source.as_deref(), Some("agent"));
        assert_eq!(matter.reason.as_deref(), Some(stamp.reason));
        assert!(!matter.private && matter.error.is_none());
        let empty = AgentStamp {
            reason: " ",
            ..stamp
        };
        assert!(agent_note(&empty, &[], "").is_err());
    }

    #[test]
    fn dl117_keep_agent_fields_on_update() {
        let old = "---\nsource: \"agent\"\nagent: \"bot\"\ncreated: \"2026-01-01T00:00:00Z\"\ntags: [a]\n---\n\n舊\n";
        // 只送內文：三個來源欄位補回，tags 依新內容（移除）
        assert_eq!(
            keep_agent_fields(old, "# 新\n"),
            "---\nsource: \"agent\"\nagent: \"bot\"\ncreated: \"2026-01-01T00:00:00Z\"\n---\n\n# 新\n"
        );
        // 原樣帶回：一個位元組都不動
        assert_eq!(keep_agent_fields(old, old), old);
        // 新內容有 front matter：只補缺的，已有的不覆蓋
        assert_eq!(
            keep_agent_fields(old, "---\r\nagent: \"x\"\r\n---\r\n新\r\n"),
            "---\r\nagent: \"x\"\r\nsource: \"agent\"\r\ncreated: \"2026-01-01T00:00:00Z\"\r\n---\r\n新\r\n"
        );
        // 使用者自己的筆記沒有這些欄位：不添加
        assert_eq!(
            keep_agent_fields("---\ntags: [a]\n---\n舊\n", "新\n"),
            "新\n"
        );
        assert_eq!(keep_agent_fields("舊\n", "新\n"), "新\n");
    }

    #[test]
    fn cor11_ensure_agent_fields_preserves_existing_and_fills_missing() {
        let created = "2026-12-15T00:00:00Z";
        // 無 front matter：補完整區塊
        let plain = ensure_agent_fields("# 標題\n內文\n", "bot", created);
        let (matter, body) = parse(&plain);
        assert_eq!(matter.source.as_deref(), Some("agent"));
        assert_eq!(matter.agent.as_deref(), Some("bot"));
        assert_eq!(matter.created.as_deref(), Some(created));
        assert_eq!(&plain[body..], "\n# 標題\n內文\n");

        // 已有部分 front matter（含 private: true 與自訂 source）：不覆蓋既有欄位，只補缺的
        let partial = "---\ntitle: \"私密\"\nsource: \"custom\"\nprivate: true\n---\n內容\n";
        let stamped = ensure_agent_fields(partial, "bot", created);
        let (matter, body) = parse(&stamped);
        assert_eq!(matter.title.as_deref(), Some("私密"));
        assert_eq!(matter.source.as_deref(), Some("custom"));
        assert_eq!(matter.agent.as_deref(), Some("bot"));
        assert_eq!(matter.created.as_deref(), Some(created));
        assert!(matter.private);
        assert_eq!(&stamped[body..], "內容\n");

        // 三個欄位都已有：原封不動
        let complete = "---\nsource: manual\nagent: alice\ncreated: 2026-01-01\n---\nHi\n";
        assert_eq!(ensure_agent_fields(complete, "bot", created), complete);

        // 壞掉的 front matter：前置新的合法 front matter，原文退回內文
        let broken = "---\ntags: [1\n---\n內文\n";
        let fixed = ensure_agent_fields(broken, "bot", created);
        let (matter, _) = parse(&fixed);
        assert!(matter.error.is_none());
        assert_eq!(matter.source.as_deref(), Some("agent"));
        assert_eq!(matter.agent.as_deref(), Some("bot"));
        assert_eq!(matter.created.as_deref(), Some(created));

        // 保留 BOM 與 CRLF
        let bom_crlf = "\u{feff}---\r\ntitle: 測\r\n---\r\n內文\r\n";
        let out = ensure_agent_fields(bom_crlf, "bot", created);
        assert!(out.starts_with("\u{feff}---\r\n"));
        assert!(out.contains("source: \"agent\"\r\n"));
    }

    proptest! {
        #[test]
        fn cor02_never_panics_and_body_is_a_boundary(source in "(---\n)?[ -~\n\r\u{4e00}-\u{4e10}]{0,200}") {
            let (_, body) = parse(&source);
            prop_assert!(source.is_char_boundary(body));
        }

        #[test]
        fn cor11_quote_round_trips(value in "\\PC{0,40}[\n\r\t\"\\\\]{0,4}") {
            let (matter, _) = parse(&format!("---\ntitle: {}\n---\n", quote(&value)));
            prop_assert_eq!(matter.title, Some(value));
        }
    }

    /// H2：YAML alias 炸彈與深層巢狀必須 fail-closed 拒絕；合法大型清單與少量 alias 仍可用。
    #[test]
    fn cor02_limits_alias_bombs_and_deep_nesting() {
        // 合法大型清單（5,000 個標籤）應正常解析
        let large_tags: String = (0..5_000)
            .map(|i| format!("t{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let large_doc = format!("---\ntitle: 大清單\ntags: [{large_tags}]\n---\n內文\n");
        let (matter, body) = parse(&large_doc);
        assert!(matter.error.is_none(), "{:?}", matter.error);
        assert!(!matter.hidden_from_agents());
        assert_eq!(matter.tags.len(), 5_000);
        assert_eq!(&large_doc[body..], "內文\n");

        // 少量合法 alias（<= 16 且節點展開有限）應正常解析
        let benign_alias = "---\na: &base 共同標籤\ntags: [*base, 其他]\n---\n內文\n";
        let (matter, _) = parse(benign_alias);
        assert!(matter.error.is_none(), "{:?}", matter.error);
        assert_eq!(matter.tags, ["共同標籤", "其他"]);

        // 少量 alias（8 個）但展開節點超過上限的 Exponential alias bomb
        let thousand = vec!["x"; 1_000].join(", ");
        let node_bomb = format!(
            "---\na: &a [{thousand}]\nb: &b [*a, *a, *a, *a]\nc: [*b, *b, *b, *b]\n---\n內文\n"
        );
        let (matter, _) = parse(&node_bomb);
        assert!(matter.error.is_some() && matter.hidden_from_agents());

        // 超過 alias 次數上限同樣拒絕
        let many_aliases = format!("---\na: &a x\ntags: [{}]\n---\n", vec!["*a"; 20].join(", "));
        let (matter, _) = parse(&many_aliases);
        assert!(matter.error.is_some() && matter.hidden_from_agents());

        // 深層巢狀不得造成堆疊溢位
        let deep = format!(
            "---\nx: {}{}\n---\n",
            "[".repeat(20_000),
            "]".repeat(20_000)
        );
        let (matter, _) = parse(&deep);
        assert!(matter.error.is_some() && matter.hidden_from_agents());

        // 經由 alias 疊加後超出深度的結構亦拒絕
        let layer12 = format!("{}x{}", "[".repeat(20), "]".repeat(20));
        let alias_deep = format!(
            "---\na: &a {layer12}\nb: &b [*a]\nc: {}{}{}\n---\n",
            "[".repeat(15),
            "*b",
            "]".repeat(15)
        );
        let (matter, _) = parse(&alias_deep);
        assert!(matter.error.is_some() && matter.hidden_from_agents());

        // 超大 front matter 位元組上限
        let huge = format!("---\ntitle: \"{}\"\n---\n", "x".repeat(MAX_YAML_BYTES + 1));
        let (matter, _) = parse(&huge);
        assert!(matter.error.is_some() && matter.hidden_from_agents());
    }
}
