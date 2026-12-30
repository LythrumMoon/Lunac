//! 纯文本人格语言数据库（`.jsonl`）读写 + Top 3–5 轻量召回。
//!
//! 存储位置：`<root>/state/pet-persona-corpus/<safe_persona_id>.jsonl`（无 BOM
//! UTF-8，每行一条 `{id, scene, trigger, utterance, tags}`）。
//!
//! 4 个路由：`GET persona-corpus` / `POST persona-corpus/import` /
//! `POST persona-corpus/delete` / `POST persona-corpus/clear`，对外统一经
//! `routes::pet::dispatch` 分发。桌宠对话轮的口吻范例注入走
//! [`recall_persona_corpus`]：纯 CPU 内存打分（中文双字 bigram + 英文词元），
//! 零额外模型负担。

use std::collections::HashSet;

use super::*;

/// 语料目录：`<root>/state/pet-persona-corpus`。
fn corpus_dir(root: &Path) -> PathBuf {
    root.join("state").join("pet-persona-corpus")
}

/// 人格 ID 收敛为安全文件名（规则同 `pet_v4::safe_id`，杜绝路径穿越）。
fn safe_corpus_persona_id(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "gentle".to_string()
    } else {
        cleaned
    }
}

/// 语料文件路径：`<root>/state/pet-persona-corpus/<safe_persona_id>.jsonl`。
fn corpus_path(root: &Path, persona_id: &str) -> PathBuf {
    corpus_dir(root).join(format!(
        "{}.jsonl",
        safe_corpus_persona_id(persona_id)
    ))
}

// ── 条目模型 ────────────────────────────────────────────────────

/// 一条人格语料。`id` 为空表示源文件没写 `id`，由调用方按场景补齐
/// （导入时用确定性哈希，读取时用确定性行号 `line-<n>`）。
#[derive(Clone, Debug, Default)]
struct CorpusEntry {
    id: String,
    scene: String,
    trigger: String,
    utterance: String,
    tags: Vec<String>,
}

impl CorpusEntry {
    fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "scene": self.scene,
            "trigger": self.trigger,
            "utterance": self.utterance,
            "tags": self.tags,
        })
    }
}

fn entries_json(entries: &[CorpusEntry]) -> Vec<Value> {
    entries.iter().map(CorpusEntry::to_value).collect()
}

/// FNV-1a 64：同一句台词在任何机器 / 任何时间都得到同一个稳定 id。
fn deterministic_entry_id(utterance: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in utterance.trim().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("c-{hash:012x}")
}

/// 导入路径：没写 `id` 的条目补确定性哈希 id。
fn fill_import_ids(entries: &mut [CorpusEntry]) {
    for entry in entries.iter_mut() {
        if entry.id.trim().is_empty() {
            entry.id = deterministic_entry_id(&entry.utterance);
        }
    }
}

// ── 落盘 / 读取 ─────────────────────────────────────────────────

fn strip_bom(text: &str) -> &str {
    text.trim_start_matches('\u{feff}')
}

/// 写回 `.jsonl`（无 BOM UTF-8，一行一条，末尾换行）。
fn save_corpus(root: &Path, persona_id: &str, entries: &[CorpusEntry]) -> Result<(), String> {
    let path = corpus_path(root, persona_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("创建目录失败：{error}"))?;
    }
    let mut text = String::new();
    for entry in entries {
        let line = serde_json::to_string(&entry.to_value())
            .map_err(|error| format!("序列化失败：{error}"))?;
        text.push_str(&line);
        text.push('\n');
    }
    std::fs::write(&path, text).map_err(|error| format!("写入失败：{error}"))
}

/// 读取语料：逐行解析 JSON 对象（手工改坏的行按纯文本兜底），缺省 `id`
/// 用确定性行号 `line-1` / `line-2` … 供列表展示与删除。
fn load_corpus(root: &Path, persona_id: &str) -> Vec<CorpusEntry> {
    let Ok(text) = std::fs::read_to_string(corpus_path(root, persona_id)) else {
        return Vec::new();
    };
    let mut entries: Vec<CorpusEntry> = Vec::new();
    for raw in strip_bom(&text).lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let parsed = match serde_json::from_str::<Value>(line) {
            Ok(value) => corpus_entry_from_json(&value, ""),
            Err(_) => corpus_entry_from_text(line, ""),
        };
        let Some(mut entry) = parsed else {
            continue;
        };
        if entry.id.trim().is_empty() {
            entry.id = format!("line-{}", entries.len() + 1);
        }
        entries.push(entry);
    }
    entries
}

// ── 导入解析（jsonl / json / md / txt）──────────────────────────

const UTTERANCE_KEYS: [&str; 6] = ["utterance", "text", "content", "reply", "line", "sentence"];
const SCENE_KEYS: [&str; 4] = ["scene", "sceneName", "situation", "context"];
const TRIGGER_KEYS: [&str; 4] = ["trigger", "triggers", "keywords", "topic"];

/// 取第一个非空文本字段（数组字段自动按空格拼接）。
fn first_text(value: &Value, keys: &[&str]) -> String {
    for key in keys {
        let Some(raw) = value.get(*key) else { continue };
        match raw {
            Value::String(text) => {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_string();
                }
            }
            Value::Array(items) => {
                let joined = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !joined.is_empty() {
                    return joined;
                }
            }
            _ => {}
        }
    }
    String::new()
}

fn tags_from_json(value: &Value) -> Vec<String> {
    let Some(raw) = value.get("tags").or_else(|| value.get("tag")) else {
        return Vec::new();
    };
    let mut tags = Vec::new();
    match raw {
        Value::Array(items) => {
            for item in items {
                if let Some(text) = item.as_str() {
                    let tag = text.trim();
                    if !tag.is_empty() {
                        tags.push(tag.to_string());
                    }
                }
            }
        }
        Value::String(text) => {
            for part in text.split(|c: char| {
                matches!(c, ',' | '，' | '、' | ';' | '；' | '|' | '/' | ' ')
            }) {
                let tag = part.trim().trim_matches('"');
                if !tag.is_empty() {
                    tags.push(tag.to_string());
                }
            }
        }
        _ => {}
    }
    tags
}

/// 单条 JSON（对象或纯字符串）→ 语料条目；认不出 `utterance` 就丢。
fn corpus_entry_from_json(value: &Value, scene_hint: &str) -> Option<CorpusEntry> {
    let object = match value {
        Value::String(text) => {
            let utterance = text.trim().to_string();
            if utterance.is_empty() {
                return None;
            }
            return Some(CorpusEntry {
                scene: scene_hint.to_string(),
                utterance,
                ..CorpusEntry::default()
            });
        }
        Value::Object(map) => map,
        _ => return None,
    };

    let mut utterance = first_text(value, &UTTERANCE_KEYS);
    // 兼容 `message: { content: "..." }` / `message: "..."` 这类嵌套形态。
    if utterance.is_empty() {
        match object.get("message").or_else(|| object.get("data")) {
            Some(Value::String(text)) => utterance = text.trim().to_string(),
            Some(inner @ Value::Object(_)) => utterance = first_text(inner, &UTTERANCE_KEYS),
            _ => {}
        }
    }
    if utterance.is_empty() {
        return None;
    }

    let mut scene = first_text(value, &SCENE_KEYS);
    if scene.is_empty() {
        scene = scene_hint.to_string();
    }

    Some(CorpusEntry {
        id: value
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .unwrap_or_default(),
        scene,
        trigger: first_text(value, &TRIGGER_KEYS),
        utterance,
        tags: tags_from_json(value),
    })
}

/// `.jsonl`：逐行解析 JSON 对象（`#` 标题行更新 scene；坏行按纯文本兜底）。
fn parse_corpus_jsonl(content: &str) -> Vec<CorpusEntry> {
    let mut entries = Vec::new();
    let mut scene = String::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let heading = trim_heading(line);
            if !heading.is_empty() {
                scene = heading;
            }
            continue;
        }
        let parsed = match serde_json::from_str::<Value>(line) {
            Ok(value) => corpus_entry_from_json(&value, &scene),
            // 手工编辑过的行（漏了 JSON 引号等）：不整份丢，按纯文本行兜底。
            Err(_) => corpus_entry_from_text(line, &scene),
        };
        if let Some(entry) = parsed {
            entries.push(entry);
        }
    }
    fill_import_ids(&mut entries);
    entries
}

/// `.json`：支持顶层数组或 `{ entries / lines / items: [...] }`（单个对象也可）。
/// `None` = 内容不是合法 JSON，调用方回退到纯文本解析。
fn parse_corpus_json_doc(content: &str, scene_hint: &str) -> Option<Vec<CorpusEntry>> {
    let value: Value = serde_json::from_str(content).ok()?;
    let items: Vec<Value> = match value {
        Value::Array(items) => items,
        Value::Object(ref map) => {
            let mut found = None;
            for key in ["entries", "lines", "items", "corpus", "data", "list"] {
                if let Some(Value::Array(items)) = map.get(key) {
                    found = Some(items.clone());
                    break;
                }
            }
            match found {
                Some(items) => items,
                None if map.contains_key("utterance") || map.contains_key("text") => {
                    vec![value.clone()]
                }
                None => return None,
            }
        }
        _ => return None,
    };
    let mut entries: Vec<CorpusEntry> = items
        .iter()
        .filter_map(|item| corpus_entry_from_json(item, scene_hint))
        .collect();
    fill_import_ids(&mut entries);
    Some(entries)
}

/// `# 标题` → 标题文本（去掉首尾 `#` 与空白）。
fn trim_heading(line: &str) -> String {
    line.trim()
        .trim_start_matches('#')
        .trim()
        .trim_end_matches('#')
        .trim()
        .to_string()
}

/// 剥离 `- ` / `* ` / `+ ` / `• ` 与 `1. ` / `1、` / `1) ` / `(1) ` 之类的列表前缀。
fn strip_list_prefix(line: &str) -> &str {
    let trimmed = line.trim();
    for prefix in ["- ", "* ", "+ ", "• ", "· ", "– ", "— "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim();
        }
    }
    let after_digits = trimmed.trim_start_matches(|c: char| c.is_ascii_digit());
    if after_digits.len() != trimmed.len() {
        for sep in [". ", "．", "、", ") ", "） ", ", "] {
            if let Some(rest) = after_digits.strip_prefix(sep) {
                return rest.trim();
            }
        }
        // 无空格形态：`1.台词` / `1、台词`
        for sep in [".", "．"] {
            if let Some(rest) = after_digits.strip_prefix(sep) {
                return rest.trim();
            }
        }
    }
    // `(1) ` / `（1）` 形态
    for open in ['(', '（'] {
        if let Some(inner) = trimmed.strip_prefix(open) {
            if let Some(close) = inner.find(|c: char| c == ')' || c == '）') {
                let (digits, rest) = inner.split_at(close);
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    return rest
                        .trim_start_matches(|c: char| c == ')' || c == '）')
                        .trim();
                }
            }
        }
    }
    trimmed
}

/// `场景: 台词` 拆成 `(scene, utterance)`；不像场景前缀时整行当台词。
fn split_scene_utterance(line: &str, scene_hint: &str) -> (String, String) {
    for sep in [':', '：'] {
        if let Some((head, tail)) = line.split_once(sep) {
            let head = head.trim();
            let tail = tail.trim();
            let head_len = head.chars().count();
            let starts_like_sentence = head
                .chars()
                .next()
                .map(|c| "你我他她它这那咱".contains(c))
                .unwrap_or(true);
            if head_len > 0
                && head_len <= 10
                && !tail.is_empty()
                && !starts_like_sentence
                && !head.contains(char::is_whitespace)
                && !head.contains(|c: char| "，。？！、；…".contains(c))
            {
                return (head.to_string(), tail.to_string());
            }
        }
    }
    (scene_hint.to_string(), line.to_string())
}

/// 纯文本行 → 语料条目（忽略空行；`#` 标题由上层处理）。
fn corpus_entry_from_text(line: &str, scene_hint: &str) -> Option<CorpusEntry> {
    let stripped = strip_list_prefix(line);
    let cleaned = stripped
        .trim()
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '“' | '”' | '「' | '」' | '『' | '』' | '`' | '《' | '》'
            )
        })
        .trim();
    if cleaned.is_empty() {
        return None;
    }
    let (scene, utterance) = split_scene_utterance(cleaned, scene_hint);
    if utterance.is_empty() {
        return None;
    }
    Some(CorpusEntry {
        scene,
        utterance,
        ..CorpusEntry::default()
    })
}

/// `.md` / `.txt`：按行 / 列表项解析，最近一个 `#` 标题作为 `scene`。
fn parse_corpus_text_lines(content: &str) -> Vec<CorpusEntry> {
    let mut entries = Vec::new();
    let mut scene = String::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
            let heading = trim_heading(line);
            if !heading.is_empty() {
                scene = heading;
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("---") || line.starts_with("<!--") {
            continue;
        }
        if let Some(entry) = corpus_entry_from_text(line, &scene) {
            entries.push(entry);
        }
    }
    fill_import_ids(&mut entries);
    entries
}

fn ext_of(path: &str) -> Option<String> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let (_, ext) = name.rsplit_once('.')?;
    let ext = ext.trim().to_ascii_lowercase();
    if ext.is_empty() {
        None
    } else {
        Some(ext)
    }
}

/// 智能解析入口：按扩展名分派；没扩展名时嗅探内容形态。
fn parse_import_entries(content: &str, ext: Option<&str>) -> Vec<CorpusEntry> {
    let content = strip_bom(content);
    match ext {
        Some("jsonl") | Some("ndjson") => parse_corpus_jsonl(content),
        Some("json") => {
            parse_corpus_json_doc(content, "").unwrap_or_else(|| parse_corpus_jsonl(content))
        }
        Some("md") | Some("markdown") | Some("txt") | Some("text") => {
            parse_corpus_text_lines(content)
        }
        _ => {
            let trimmed = content.trim_start();
            if trimmed.starts_with('[') || trimmed.starts_with('{') {
                if let Some(entries) = parse_corpus_json_doc(content, "") {
                    return entries;
                }
            }
            let json_lines = content
                .lines()
                .filter(|line| {
                    let line = line.trim();
                    line.starts_with('{') && line.ends_with('}')
                })
                .count();
            if json_lines > 0 {
                return parse_corpus_jsonl(content);
            }
            parse_corpus_text_lines(content)
        }
    }
}

// ── 路由：读取 / 导入 / 删除 / 清空 ─────────────────────────────

/// `<root>/state/pet-persona-corpus/<safe_persona_id>.jsonl` 的展示路径。
pub(super) fn persona_corpus_path(root: &Path, persona_id: &str) -> String {
    corpus_path(root, persona_id).to_string_lossy().to_string()
}

/// `GET /api/pet/persona-corpus?personaId=<id>` — 控制台预览（前 200 条）。
pub(super) fn persona_corpus_get(root: &Path, target: &str) -> Response {
    let raw = query_param(target, "personaId").unwrap_or_default();
    let persona_id = safe_corpus_persona_id(&raw);
    let entries = load_corpus(root, &persona_id);
    let preview: Vec<Value> = entries.iter().take(200).map(CorpusEntry::to_value).collect();
    Response::ok(json!({
        "ok": true,
        "personaId": persona_id,
        "path": persona_corpus_path(root, &persona_id),
        "count": entries.len(),
        "entries": preview,
    }))
}

/// `POST /api/pet/persona-corpus/import` — 从本地文件 `path` 或直接文本 `content`
/// 智能解析（`.jsonl` / `.json` / `.md` / `.txt`），按 `utterance` 去重后写回。
pub(super) fn persona_corpus_import(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let persona_id = payload
        .get("personaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if persona_id.is_empty() {
        return Response::error("400 Bad Request", "personaId is required");
    }
    let replace = payload
        .get("mode")
        .and_then(Value::as_str)
        .map(|mode| mode.trim().eq_ignore_ascii_case("replace"))
        .unwrap_or(false);

    let content_field = payload
        .get("content")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.trim().is_empty());
    let path_field = payload
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string);

    let (content, ext) = match (content_field, path_field) {
        (Some(text), path) => (text, path.as_deref().and_then(ext_of)),
        (None, Some(path)) => {
            let candidate = PathBuf::from(&path);
            let candidate = if candidate.is_absolute() {
                candidate
            } else {
                root.join(candidate)
            };
            match std::fs::read_to_string(&candidate) {
                Ok(text) => (text, ext_of(&path)),
                Err(error) => {
                    return Response::error("400 Bad Request", format!("读取文件失败：{error}"));
                }
            }
        }
        (None, None) => {
            return Response::error("400 Bad Request", "path or content is required");
        }
    };

    let parsed = parse_import_entries(&content, ext.as_deref());
    let mut entries = if replace {
        Vec::new()
    } else {
        load_corpus(root, &persona_id)
    };
    let mut seen: HashSet<String> = entries
        .iter()
        .map(|entry| entry.utterance.trim().to_string())
        .collect();
    let mut imported = 0usize;
    for entry in parsed {
        let key = entry.utterance.trim().to_string();
        if key.is_empty() || !seen.insert(key) {
            continue;
        }
        entries.push(entry);
        imported += 1;
    }
    if let Err(error) = save_corpus(root, &persona_id, &entries) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({
        "ok": true,
        "personaId": safe_corpus_persona_id(&persona_id),
        "imported": imported,
        "count": entries.len(),
        "entries": entries_json(&entries),
    }))
}

/// `POST /api/pet/persona-corpus/delete` — 按 `id` 或 `utterance` 删匹配条目。
pub(super) fn persona_corpus_delete(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let persona_id = payload
        .get("personaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if persona_id.is_empty() {
        return Response::error("400 Bad Request", "personaId is required");
    }
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let utterance = payload
        .get("utterance")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() && utterance.is_empty() {
        return Response::error("400 Bad Request", "id or utterance is required");
    }
    let mut entries = load_corpus(root, &persona_id);
    let before = entries.len();
    entries.retain(|entry| {
        let id_hit = !id.is_empty() && entry.id.trim() == id;
        let utterance_hit = !utterance.is_empty() && entry.utterance.trim() == utterance;
        !(id_hit || utterance_hit)
    });
    let removed = before - entries.len();
    if removed > 0 {
        if let Err(error) = save_corpus(root, &persona_id, &entries) {
            return Response::error("500 Internal Server Error", error);
        }
    }
    Response::ok(json!({
        "ok": true,
        "personaId": safe_corpus_persona_id(&persona_id),
        "removed": removed,
        "count": entries.len(),
        "entries": entries_json(&entries),
    }))
}

/// `POST /api/pet/persona-corpus/clear` — 清空该人格语料文件。
pub(super) fn persona_corpus_clear(root: &Path, body: &[u8]) -> Response {
    let payload = match request_object(body) {
        Ok(map) => Value::Object(map),
        Err(response) => return response,
    };
    let persona_id = payload
        .get("personaId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if persona_id.is_empty() {
        return Response::error("400 Bad Request", "personaId is required");
    }
    if let Err(error) = save_corpus(root, &persona_id, &[]) {
        return Response::error("500 Internal Server Error", error);
    }
    Response::ok(json!({
        "ok": true,
        "personaId": safe_corpus_persona_id(&persona_id),
        "count": 0,
        "entries": [],
    }))
}

// ── Top 3–5 轻量召回（纯 CPU，零额外模型负担）───────────────────

/// 召回结果每句的最大字数（4 句 × ≈42 字 + 标题 ≈ 200 字，不占大窗口）。
const RECALL_MAX_CHARS: usize = 42;

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff)
}

fn flush_cjk(run: &mut Vec<char>, out: &mut HashSet<String>) {
    if run.len() == 1 {
        out.insert(run[0].to_string());
    }
    for pair in run.windows(2) {
        let mut token = String::with_capacity(8);
        token.push(pair[0]);
        token.push(pair[1]);
        out.insert(token);
    }
    run.clear();
}

/// 语料 / 查询文本 → 词元集合：中文双字 bigram + 英文小写词元（≥2 字符）。
fn corpus_tokens(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut cjk: Vec<char> = Vec::new();
    let mut word = String::new();
    let flush_word = |word: &mut String, out: &mut HashSet<String>| {
        if word.chars().count() >= 2 {
            out.insert(std::mem::take(word));
        } else {
            word.clear();
        }
    };
    for ch in text.chars() {
        if is_cjk(ch) {
            flush_word(&mut word, &mut out);
            cjk.push(ch);
        } else if ch.is_ascii_alphanumeric() {
            if !cjk.is_empty() {
                flush_cjk(&mut cjk, &mut out);
            }
            word.push(ch.to_ascii_lowercase());
        } else {
            flush_word(&mut word, &mut out);
            if !cjk.is_empty() {
                flush_cjk(&mut cjk, &mut out);
            }
        }
    }
    flush_word(&mut word, &mut out);
    if !cjk.is_empty() {
        flush_cjk(&mut cjk, &mut out);
    }
    out
}

/// 加权重叠打分：`trigger` + `scene` + `tags` 权重 2.0，`utterance` 权重 1.0，
/// 再按查询词元数归一（0.0 = 毫不相关）。
fn corpus_entry_score(entry: &CorpusEntry, query_tokens: &HashSet<String>) -> f64 {
    if query_tokens.is_empty() {
        return 0.0;
    }
    let mut heavy: HashSet<String> = HashSet::new();
    heavy.extend(corpus_tokens(&entry.scene));
    heavy.extend(corpus_tokens(&entry.trigger));
    for tag in &entry.tags {
        heavy.extend(corpus_tokens(tag));
    }
    let light = corpus_tokens(&entry.utterance);
    let mut hit = 0.0;
    for token in query_tokens {
        if heavy.contains(token) {
            hit += 2.0;
        } else if light.contains(token) {
            hit += 1.0;
        }
    }
    hit / (query_tokens.len() as f64)
}

/// 召回用的单句：压平空白 + 截断到 [`RECALL_MAX_CHARS`] 字。
fn recall_line(utterance: &str) -> String {
    let collapsed = utterance.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.chars().count() <= RECALL_MAX_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(RECALL_MAX_CHARS - 1).collect();
    out.push('…');
    out
}

fn median_utterance_len(entries: &[CorpusEntry]) -> usize {
    let mut lens: Vec<usize> = entries
        .iter()
        .map(|entry| entry.utterance.chars().count())
        .collect();
    lens.sort_unstable();
    lens.get(lens.len() / 2).copied().unwrap_or(0)
}

/// Top 3–5 轻量召回：返回最贴合 `query` 语境的原始口吻范例（微秒级纯 CPU 打分）。
///
/// 语料库为空时返回空 `Vec`；命中低分或 `query` 极短时，平稳补足少量贴近中位
/// 长度的「高代表性兜底句」，保证结果稳定落在 3–5 条（语料不足则全给）。
pub(crate) fn recall_persona_corpus(
    root: &Path,
    persona_id: &str,
    query: &str,
    limit: usize,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let entries = load_corpus(root, persona_id);
    if entries.is_empty() {
        return Vec::new();
    }
    let want = limit.clamp(3, 5).min(entries.len());
    let query_tokens = corpus_tokens(query);

    let mut ranked: Vec<(usize, f64)> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (index, corpus_entry_score(entry, &query_tokens)))
        .collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.0.cmp(&b.0))
    });

    let mut picked: Vec<usize> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (index, score) in &ranked {
        if picked.len() >= want || *score <= 0.0 {
            break;
        }
        if seen.insert(entries[*index].utterance.trim().to_string()) {
            picked.push(*index);
        }
    }

    // 低分 / 极短 query：平稳补足少量高代表性兜底句（贴近中位长度的通用口吻）。
    if picked.len() < want {
        let median = median_utterance_len(&entries);
        let mut rest: Vec<usize> = (0..entries.len())
            .filter(|index| !picked.contains(index))
            .collect();
        rest.sort_by_key(|index| {
            let len = entries[*index].utterance.chars().count() as i64;
            ((len - median as i64).unsigned_abs(), *index)
        });
        for index in rest {
            if picked.len() >= want {
                break;
            }
            if seen.insert(entries[index].utterance.trim().to_string()) {
                picked.push(index);
            }
        }
    }

    picked
        .into_iter()
        .map(|index| recall_line(&entries[index].utterance))
        .filter(|line| !line.is_empty())
        .collect()
}

// ── 单测 ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "lunac-persona-corpus-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn run(root: &Path, method: &str, route: &str, body: &str) -> Value {
        let target = format!("/api/pet/{route}");
        let response = dispatch(root, method, route, &target, body.as_bytes());
        serde_json::from_str(&response.body)
            .unwrap_or_else(|error| panic!("bad JSON ({error}): {}", response.body))
    }

    fn import(root: &Path, body: Value) -> Value {
        run(root, "POST", "persona-corpus/import", &body.to_string())
    }

    #[test]
    fn jsonl_import_extracts_fields_dedupes_and_writes_without_bom() {
        let root = temp_root("jsonl");
        let body = json!({
            "personaId": "fox",
            "content": "{\"id\":\"c-1\",\"scene\":\"screen_code\",\"trigger\":\"写代码遇到报错\",\"utterance\":\"又红了一片？先喘口气，我陪你看。\",\"tags\":[\"看屏\",\"代码\"]}\n{\"text\":\"这段能跑就别动它。\",\"scene\":\"screen_code\"}\n{\"reply\":\"这段能跑就别动它。\"}\n",
        });
        let result = import(&root, body.clone());
        assert_eq!(result["ok"], true);
        assert_eq!(result["imported"], 2);
        assert_eq!(result["count"], 2);
        assert_eq!(result["entries"][0]["id"], "c-1");
        assert_eq!(result["entries"][0]["trigger"], "写代码遇到报错");
        assert_eq!(result["entries"][0]["tags"][0], "看屏");
        // 第二行没有 id：补确定性哈希 id。
        assert!(result["entries"][1]["id"]
            .as_str()
            .unwrap()
            .starts_with("c-"));
        assert_eq!(result["entries"][1]["utterance"], "这段能跑就别动它。");

        // 同一份再导一次：按 utterance 去重，一个字都不新增。
        let again = import(&root, body);
        assert_eq!(again["imported"], 0);
        assert_eq!(again["count"], 2);

        // 落盘必须是无 BOM UTF-8、每行一条 JSON。
        let path = corpus_path(&root, "fox");
        let raw = std::fs::read(&path).unwrap();
        assert_ne!(raw.get(0..3), Some(&[0xEF, 0xBB, 0xBF][..]), "must have no BOM");
        let text = String::from_utf8(raw).unwrap();
        assert_eq!(text.lines().count(), 2);
        for line in text.lines() {
            serde_json::from_str::<Value>(line).expect("each line is JSON");
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn import_from_local_file_path_handles_json_array_and_wrapped_object() {
        let root = temp_root("json");
        let src = root.join("corpus.json");
        std::fs::write(
            &src,
            r#"[{"utterance":"这才叫写法。","scene":"screen_code"},{"line":"别急，先看日志。"}]"#,
        )
        .unwrap();
        let result = import(
            &root,
            json!({ "personaId": "fox", "path": src.to_string_lossy() }),
        );
        assert_eq!(result["imported"], 2);
        assert_eq!(result["entries"][1]["utterance"], "别急，先看日志。");

        let wrapped = import(
            &root,
            json!({
                "personaId": "fox",
                "mode": "replace",
                "content": "{\"entries\":[{\"content\":\"换一批新词。\",\"tags\":\"口吻,短句\"}]}",
            }),
        );
        assert_eq!(wrapped["imported"], 1);
        assert_eq!(wrapped["count"], 1);
        assert_eq!(wrapped["entries"][0]["utterance"], "换一批新词。");
        assert_eq!(wrapped["entries"][0]["tags"][1], "短句");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn markdown_import_strips_list_prefix_and_uses_heading_as_scene() {
        let root = temp_root("md");
        let content = "# 写代码\n- 又报错了？先喘口气。\n* 场景: 这才叫优雅。\n1. 把日志贴我看看。\n\n# 深夜\n2、早点睡，代码明天再写。\n#### \n";
        let result = import(&root, json!({ "personaId": "fox", "content": content }));
        assert_eq!(result["imported"], 4, "{}", result);
        assert_eq!(result["entries"][0]["scene"], "写代码");
        assert_eq!(result["entries"][0]["utterance"], "又报错了？先喘口气。");
        assert_eq!(result["entries"][1]["scene"], "场景");
        assert_eq!(result["entries"][1]["utterance"], "这才叫优雅。");
        assert_eq!(result["entries"][2]["utterance"], "把日志贴我看看。");
        assert_eq!(result["entries"][3]["scene"], "深夜");
        assert_eq!(result["entries"][3]["utterance"], "早点睡，代码明天再写。");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn load_falls_back_to_line_ids_and_delete_matches_id_or_utterance() {
        let root = temp_root("delete");
        let path = corpus_path(&root, "fox");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // 手写文件：没有 id 字段 → 读取时补 line-1 / line-2。
        std::fs::write(
            &path,
            "{\"utterance\":\"第一句。\"}\n{\"utterance\":\"第二句。\",\"scene\":\"screen_code\"}\n",
        )
        .unwrap();
        // 走真实分发入口：`GET persona-corpus?personaId=fox`（query 在 target 里）。
        let response = dispatch(
            &root,
            "GET",
            "persona-corpus",
            "/api/pet/persona-corpus?personaId=fox",
            b"",
        );
        let body: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(body["ok"], true);
        assert_eq!(body["count"], 2);
        assert_eq!(body["entries"][0]["id"], "line-1");
        assert_eq!(body["entries"][1]["id"], "line-2");
        assert!(body["path"].as_str().unwrap().ends_with("fox.jsonl"));

        let deleted = run(
            &root,
            "POST",
            "persona-corpus/delete",
            &json!({ "personaId": "fox", "id": "line-1" }).to_string(),
        );
        assert_eq!(deleted["count"], 1);
        assert_eq!(deleted["entries"][0]["utterance"], "第二句。");

        let deleted = run(
            &root,
            "POST",
            "persona-corpus/delete",
            &json!({ "personaId": "fox", "utterance": "第二句。" }).to_string(),
        );
        assert_eq!(deleted["count"], 0);
        assert_eq!(deleted["entries"].as_array().unwrap().len(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_empties_the_persona_corpus_file() {
        let root = temp_root("clear");
        import(
            &root,
            json!({ "personaId": "fox", "content": "- 第一句。\n- 第二句。\n" }),
        );
        assert_eq!(load_corpus(&root, "fox").len(), 2);
        let cleared = run(
            &root,
            "POST",
            "persona-corpus/clear",
            &json!({ "personaId": "fox" }).to_string(),
        );
        assert_eq!(cleared["ok"], true);
        assert_eq!(cleared["count"], 0);
        assert_eq!(cleared["entries"].as_array().unwrap().len(), 0);
        assert!(load_corpus(&root, "fox").is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recall_scores_relevant_entries_first_and_pads_short_queries_to_top_k() {
        let root = temp_root("recall");
        assert!(
            recall_persona_corpus(&root, "ghost", "写代码报错", 4).is_empty(),
            "empty corpus must yield empty recall"
        );
        import(
            &root,
            json!({
                "personaId": "fox",
                "content": "{\"scene\":\"screen_code\",\"trigger\":\"写代码遇到报错\",\"utterance\":\"又红了？先深呼吸。\",\"tags\":[\"看屏\",\"代码\"]}\n{\"scene\":\"screen_chat\",\"trigger\":\"闲聊\",\"utterance\":\"今天天气不错呢。\",\"tags\":[\"闲聊\"]}\n{\"scene\":\"screen_code\",\"trigger\":\"代码编译通过\",\"utterance\":\"这不就过了嘛。\",\"tags\":[\"代码\"]}\n{\"scene\":\"screen_rest\",\"trigger\":\"久坐提醒\",\"utterance\":\"起来走两步吧。\",\"tags\":[\"健康\"]}\n{\"scene\":\"screen_food\",\"trigger\":\"问吃了吗\",\"utterance\":\"记得吃饭。\",\"tags\":[\"生活\"]}\n",
            }),
        );

        // 精准命中：`写代码遇到报错` 的语料排第一。
        let hit = recall_persona_corpus(&root, "fox", "我写代码又遇到报错了怎么办", 4);
        assert_eq!(hit.len(), 4, "{hit:?}");
        assert_eq!(hit[0], "又红了？先深呼吸。");

        // 低分 query：仍然补足 3–5 条高代表性兜底句。
        let fallback = recall_persona_corpus(&root, "fox", "……", 4);
        assert_eq!(fallback.len(), 4, "{fallback:?}");
        assert!(fallback.iter().all(|line| !line.is_empty()));

        // 极短 query 也不空；limit 被收敛在 3..=5。
        let short = recall_persona_corpus(&root, "fox", "嗯", 99);
        assert_eq!(short.len(), 5, "{short:?}");
        assert!(recall_persona_corpus(&root, "fox", "嗯", 0).is_empty());

        // 英文词元同样能吃上 trigger / utterance 的分。
        import(
            &root,
            json!({
                "personaId": "fox",
                "content": "{\"trigger\":\"compile error\",\"utterance\":\"build 又挂了。\"}\n",
            }),
        );
        let english = recall_persona_corpus(&root, "fox", "compile error again", 3);
        assert_eq!(english[0], "build 又挂了。");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn recall_truncates_overlong_utterances() {
        let root = temp_root("truncate");
        let long = "这是一句特别特别长的口吻范例".repeat(8);
        import(
            &root,
            json!({ "personaId": "fox", "content": format!("- {long}\n") }),
        );
        let lines = recall_persona_corpus(&root, "fox", "", 4);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].chars().count() <= RECALL_MAX_CHARS, "{}", lines[0]);
        assert!(lines[0].ends_with('…'));
        let _ = std::fs::remove_dir_all(root);
    }
}
