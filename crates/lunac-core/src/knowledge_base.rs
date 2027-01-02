//! 本地知识空间真后端（Wave 4.3）：
//! - 持久化：`state/apps/ai/knowledge.json` + 分块文本 `state/apps/ai/kb-chunks/<id>.json`
//! - 复用 `preview_inspect::inspect_file` 原生支持 `.docx` / `.pptx` / `.xlsx` 以及纯文本/代码/目录
//! - 单文档独立状态与明确中文报错（绝不连坐其他文档），附带前 220 字纯文本初步预览 `excerpt`

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{paths, preview_inspect};

const MAX_READ_BYTES: usize = 2 * 1024 * 1024;
const CHUNK_CHARS: usize = 600;
const EXCERPT_CHARS: usize = 220;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KbDoc {
    pub id: String,
    pub path: String,
    pub name: String,
    pub ext: String,
    pub size_bytes: u64,
    pub status: String,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub excerpt: String,
    pub char_count: usize,
    pub chunk_count: usize,
    #[serde(default)]
    pub mounted_sessions: Vec<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KbCatalog {
    docs: Vec<KbDoc>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn catalog_path(root: &Path) -> PathBuf {
    paths::ai_data_dir(root).join("knowledge.json")
}

fn chunks_dir(root: &Path) -> PathBuf {
    paths::ai_data_dir(root).join("kb-chunks")
}

fn load_catalog(root: &Path) -> KbCatalog {
    let p = catalog_path(root);
    fs::read_to_string(&p)
        .ok()
        .and_then(|raw| serde_json::from_str::<KbCatalog>(&raw).ok())
        .unwrap_or_default()
}

fn save_catalog(root: &Path, catalog: &KbCatalog) -> Result<(), String> {
    let p = catalog_path(root);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建知识库目录失败：{e}"))?;
    }
    let tmp = p.with_extension("json.tmp");
    let body = serde_json::to_string_pretty(catalog).map_err(|e| e.to_string())?;
    fs::write(&tmp, body).map_err(|e| format!("写入知识库索引失败：{e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("替换知识库索引失败：{e}"))
}

fn doc_id_for_path(path: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    path.to_ascii_lowercase().hash(&mut h);
    format!("kb-{:016x}", h.finish())
}

fn split_chunks(text: &str) -> Vec<String> {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current = String::new();
    for line in cleaned.lines() {
        if current.chars().count() + line.chars().count() + 1 > CHUNK_CHARS && !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    if !current.trim().is_empty() {
        out.push(current);
    }
    out
}

fn make_excerpt(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= EXCERPT_CHARS {
        collapsed
    } else {
        format!("{}…", collapsed.chars().take(EXCERPT_CHARS).collect::<String>())
    }
}

fn extract_text_from_file(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err("文件不存在或路径不完整（请使用完整绝对路径或点击选择文件）".to_string());
    }
    if path.is_dir() {
        let mut combined = Vec::new();
        let mut count = 0usize;
        if let Ok(rd) = fs::read_dir(path) {
            for entry in rd.flatten() {
                if count >= 40 {
                    break;
                }
                let p = entry.path();
                if p.is_file() {
                    if let Ok(txt) = extract_text_from_file(&p) {
                        if !txt.trim().is_empty() {
                            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or("file");
                            combined.push(format!("# {fname}\n{txt}"));
                            count += 1;
                        }
                    }
                }
            }
        }
        if combined.is_empty() {
            return Err("目录下未找到可索引的文本或 Office 文档".to_string());
        }
        return Ok(combined.join("\n\n"));
    }

    let meta = fs::metadata(path).map_err(|e| format!("无法读取文件信息：{e}"))?;
    if meta.len() == 0 {
        return Err("空文档（0 字节），无正文内容可索引".to_string());
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    match ext.as_str() {
        "docx" | "pptx" => {
            let v = preview_inspect::inspect_file(path, None, None)?;
            let md = v
                .get("markdown")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if md.is_empty() {
                return Err(format!("空 {} 文档，未提取到正文段落", ext.to_ascii_uppercase()));
            }
            Ok(md)
        }
        "xlsx" => {
            let v = preview_inspect::inspect_file(path, None, None)?;
            let mut lines = Vec::new();
            if let Some(sheets) = v.get("sheets").and_then(Value::as_array) {
                for s in sheets {
                    let sname = s.get("name").and_then(Value::as_str).unwrap_or("Sheet");
                    lines.push(format!("## {sname}"));
                    if let Some(rows) = s.get("rows").and_then(Value::as_array) {
                        for row in rows.iter().take(150) {
                            if let Some(cells) = row.as_array() {
                                let joined = cells
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(" | ");
                                if !joined.trim().is_empty() {
                                    lines.push(joined);
                                }
                            }
                        }
                    }
                }
            }
            let out = lines.join("\n");
            if out.trim().is_empty() {
                return Err("空表格文档，未提取到单元格文本".to_string());
            }
            Ok(out)
        }
        _ => {
            let raw = fs::read(path).map_err(|e| format!("读取文件失败：{e}"))?;
            let slice = &raw[..raw.len().min(MAX_READ_BYTES)];
            // 简单检测二进制文件（前 2 KB 内出现 NUL 字节）
            if slice.iter().take(2048).any(|&b| b == 0) {
                return Err(format!(
                    "不支持直接索引此二进制格式（.{}），仅支持 Office / Markdown / 文本 / 代码文件",
                    if ext.is_empty() { "bin" } else { &ext }
                ));
            }
            let text = String::from_utf8_lossy(slice).trim().to_string();
            if text.is_empty() {
                return Err("空文本文档，无内容可索引".to_string());
            }
            Ok(text)
        }
    }
}

fn index_one(root: &Path, raw_path: &str, existing_mounts: Vec<String>) -> KbDoc {
    let trimmed = raw_path.trim();
    let p = Path::new(trimmed);
    let name = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(trimmed)
        .to_string();
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or(if p.is_dir() { "dir" } else { "file" })
        .to_ascii_uppercase();
    let size_bytes = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let id = doc_id_for_path(trimmed);

    match extract_text_from_file(p) {
        Ok(text) => {
            let chunks = split_chunks(&text);
            let chunk_count = chunks.len();
            let char_count = text.chars().count();
            let excerpt = make_excerpt(&text);
            let dir = chunks_dir(root);
            let _ = fs::create_dir_all(&dir);
            let _ = fs::write(
                dir.join(format!("{id}.json")),
                serde_json::to_string(&chunks).unwrap_or_else(|_| "[]".to_string()),
            );
            KbDoc {
                id,
                path: trimmed.to_string(),
                name,
                ext,
                size_bytes,
                status: "ready".to_string(),
                error: String::new(),
                excerpt,
                char_count,
                chunk_count,
                mounted_sessions: existing_mounts,
                updated_at: now_ms(),
            }
        }
        Err(err) => KbDoc {
            id,
            path: trimmed.to_string(),
            name,
            ext,
            size_bytes,
            status: "error".to_string(),
            error: err,
            excerpt: String::new(),
            char_count: 0,
            chunk_count: 0,
            mounted_sessions: existing_mounts,
            updated_at: now_ms(),
        },
    }
}

pub fn list_docs(root: &Path, session_id: Option<&str>) -> Value {
    let catalog = load_catalog(root);
    let sid = session_id.unwrap_or("").trim();
    let mut mounted_count = 0usize;
    let mut mounted_chars = 0usize;
    let mut mounted_chunks = 0usize;
    let items: Vec<Value> = catalog
        .docs
        .iter()
        .map(|d| {
            let mounted = !sid.is_empty() && d.mounted_sessions.iter().any(|s| s == sid);
            if mounted && d.status == "ready" {
                mounted_count += 1;
                mounted_chars += d.char_count;
                mounted_chunks += d.chunk_count;
            }
            json!({
                "id": d.id,
                "path": d.path,
                "name": d.name,
                "ext": d.ext,
                "sizeBytes": d.size_bytes,
                "status": d.status,
                "error": d.error,
                "excerpt": d.excerpt,
                "charCount": d.char_count,
                "chunkCount": d.chunk_count,
                "mounted": mounted,
                "updatedAt": d.updated_at,
            })
        })
        .collect();
    json!({
        "ok": true,
        "docs": items,
        "summary": {
            "total": catalog.docs.len(),
            "mountedCount": mounted_count,
            "mountedChars": mounted_chars,
            "mountedChunks": mounted_chunks,
        }
    })
}

pub fn add_doc(root: &Path, raw_path: &str, session_id: Option<&str>) -> Result<Value, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("路径不能为空".to_string());
    }
    let mut catalog = load_catalog(root);
    let id = doc_id_for_path(trimmed);
    let mut mounts = catalog
        .docs
        .iter()
        .find(|d| d.id == id)
        .map(|d| d.mounted_sessions.clone())
        .unwrap_or_default();
    if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
        if !mounts.iter().any(|s| s == sid) {
            mounts.push(sid.to_string());
        }
    }
    let doc = index_one(root, trimmed, mounts);
    if let Some(pos) = catalog.docs.iter().position(|d| d.id == doc.id) {
        catalog.docs[pos] = doc.clone();
    } else {
        catalog.docs.insert(0, doc.clone());
    }
    save_catalog(root, &catalog)?;
    Ok(json!({ "ok": true, "doc": doc, "catalog": list_docs(root, session_id) }))
}

pub fn set_mount(root: &Path, id: &str, session_id: &str, mounted: bool) -> Result<Value, String> {
    let mut catalog = load_catalog(root);
    let Some(doc) = catalog.docs.iter_mut().find(|d| d.id == id) else {
        return Err("未找到指定知识文档".to_string());
    };
    let sid = session_id.trim();
    if !sid.is_empty() {
        doc.mounted_sessions.retain(|s| s != sid);
        if mounted {
            doc.mounted_sessions.push(sid.to_string());
        }
    }
    save_catalog(root, &catalog)?;
    Ok(list_docs(root, Some(sid)))
}

pub fn delete_doc(root: &Path, id: &str, session_id: Option<&str>) -> Result<Value, String> {
    let mut catalog = load_catalog(root);
    catalog.docs.retain(|d| d.id != id);
    let _ = fs::remove_file(chunks_dir(root).join(format!("{id}.json")));
    save_catalog(root, &catalog)?;
    Ok(list_docs(root, session_id))
}

pub fn reindex(root: &Path, only_id: Option<&str>, session_id: Option<&str>) -> Result<Value, String> {
    let mut catalog = load_catalog(root);
    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    for doc in &mut catalog.docs {
        if let Some(target) = only_id {
            if doc.id != target {
                continue;
            }
        }
        let refreshed = index_one(root, &doc.path, doc.mounted_sessions.clone());
        if refreshed.status == "ready" {
            ok_count += 1;
        } else {
            err_count += 1;
        }
        *doc = refreshed;
    }
    save_catalog(root, &catalog)?;
    let mut res = list_docs(root, session_id);
    if let Some(obj) = res.as_object_mut() {
        obj.insert("reindexed".to_string(), json!(ok_count));
        obj.insert("failed".to_string(), json!(err_count));
    }
    Ok(res)
}
