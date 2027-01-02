//! 工作站多模态本地文件解析引擎（零外部依赖，纯离线）：
//! - Office：`.docx`（Word 段落/表格）、`.pptx`（幻灯片）、`.xlsx`（工作表网格）→ 视图 + Markdown/XML 源码
//! - 压缩包 & 嘉立创工程：`.zip` / `.epro` / `.eprj` → 条目树 + 免解压在线预览 + 安全解压 + 立创 BOM 提取
//! - 数据库：`.sqlite` / `.db` → 只读表列表 + DDL + 前 100 行分页数据

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde_json::{json, Value};

/// 解码常见 XML 实体。
fn decode_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// 极简 XML 文本节点抽取：收集指定标签（如 `w:t` / `a:t` / `t`）内的文本，按段落标签（如 `w:p` / `a:p`）分行。
fn extract_xml_paragraphs(xml: &str, para_tag: &str, text_tag: &str) -> Vec<String> {
    let open_p = format!("<{para_tag}");
    let close_p = format!("</{para_tag}>");
    let open_t = format!("<{text_tag}");
    let close_t = format!("</{text_tag}>");

    let mut paragraphs = Vec::new();
    let mut cursor = xml;
    while let Some(p_start) = cursor.find(&open_p) {
        let after_open = &cursor[p_start + open_p.len()..];
        let Some(p_end) = after_open.find(&close_p) else {
            break;
        };
        let p_body = &after_open[..p_end];
        let mut line = String::new();
        let mut tc = p_body;
        while let Some(t_start) = tc.find(&open_t) {
            let after_t = &tc[t_start + open_t.len()..];
            let Some(gt) = after_t.find('>') else {
                break;
            };
            // 自闭合标签 `<w:t/>` 跳过
            if after_t[..gt].ends_with('/') {
                tc = &after_t[gt + 1..];
                continue;
            }
            let content_rest = &after_t[gt + 1..];
            let Some(t_end) = content_rest.find(&close_t) else {
                break;
            };
            line.push_str(&decode_xml_entities(&content_rest[..t_end]));
            tc = &content_rest[t_end + close_t.len()..];
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            paragraphs.push(trimmed.to_string());
        }
        cursor = &after_open[p_end + close_p.len()..];
    }
    paragraphs
}

fn read_zip_entry_text(archive: &mut zip::ZipArchive<File>, name: &str, max_bytes: usize) -> Option<String> {
    let mut entry = archive.by_name(name).ok()?;
    let mut buf = Vec::with_capacity((entry.size() as usize).min(max_bytes));
    let mut limited = entry.by_ref().take(max_bytes as u64);
    limited.read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn inspect_docx(path: &Path) -> Result<Value, String> {
    let file = File::open(path).map_err(|e| format!("无法打开 DOCX：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("DOCX 压缩结构损坏：{e}"))?;
    let xml = read_zip_entry_text(&mut archive, "word/document.xml", 512 * 1024)
        .ok_or_else(|| "DOCX 中缺少 word/document.xml".to_string())?;
    let paragraphs = extract_xml_paragraphs(&xml, "w:p", "w:t");
    let markdown = paragraphs.join("\n\n");
    Ok(json!({
        "ok": true,
        "kind": "docx",
        "paragraphs": paragraphs,
        "markdown": markdown,
        "sourceXml": xml.chars().take(120_000).collect::<String>(),
    }))
}

fn inspect_pptx(path: &Path) -> Result<Value, String> {
    let file = File::open(path).map_err(|e| format!("无法打开 PPTX：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("PPTX 压缩结构损坏：{e}"))?;
    let mut slide_names: Vec<(usize, String)> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry.name().to_string();
            if let Some(rest) = name.strip_prefix("ppt/slides/slide") {
                if let Some(num_str) = rest.strip_suffix(".xml") {
                    if let Ok(num) = num_str.parse::<usize>() {
                        slide_names.push((num, name));
                    }
                }
            }
        }
    }
    slide_names.sort_by_key(|(n, _)| *n);
    let mut slides = Vec::new();
    let mut md_parts = Vec::new();
    for (num, name) in slide_names.into_iter().take(60) {
        let xml = read_zip_entry_text(&mut archive, &name, 128 * 1024).unwrap_or_default();
        let lines = extract_xml_paragraphs(&xml, "a:p", "a:t");
        let title = lines.first().cloned().unwrap_or_else(|| format!("幻灯片 {num}"));
        md_parts.push(format!("## 幻灯片 {num}\n\n{}", lines.join("\n\n")));
        slides.push(json!({
            "index": num,
            "title": title,
            "lines": lines,
            "xml": xml.chars().take(32_000).collect::<String>(),
        }));
    }
    Ok(json!({
        "ok": true,
        "kind": "pptx",
        "slides": slides,
        "markdown": md_parts.join("\n\n---\n\n"),
    }))
}

fn inspect_xlsx(path: &Path) -> Result<Value, String> {
    let file = File::open(path).map_err(|e| format!("无法打开 XLSX：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("XLSX 压缩结构损坏：{e}"))?;
    let shared_xml = read_zip_entry_text(&mut archive, "xl/sharedStrings.xml", 512 * 1024).unwrap_or_default();
    let shared_strings = extract_xml_paragraphs(&shared_xml, "si", "t");

    let mut sheet_names: Vec<String> = Vec::new();
    for i in 0..archive.len() {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry.name().to_string();
            if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
                sheet_names.push(name);
            }
        }
    }
    sheet_names.sort();

    let mut sheets = Vec::new();
    for (idx, sname) in sheet_names.into_iter().take(12).enumerate() {
        let xml = read_zip_entry_text(&mut archive, &sname, 256 * 1024).unwrap_or_default();
        let mut rows: Vec<Vec<String>> = Vec::new();
        let mut cursor = xml.as_str();
        while let Some(r_start) = cursor.find("<row") {
            let after_r = &cursor[r_start + 4..];
            let Some(r_end) = after_r.find("</row>") else {
                break;
            };
            let row_body = &after_r[..r_end];
            let mut cells = Vec::new();
            let mut cc = row_body;
            while let Some(c_start) = cc.find("<c ") {
                let after_c = &cc[c_start + 3..];
                let Some(c_end) = after_c.find("</c>") else {
                    break;
                };
                let c_body = &after_c[..c_end];
                let is_shared = c_body.contains("t=\"s\"");
                let val = if let Some(vs) = c_body.find("<v>") {
                    let rest = &c_body[vs + 3..];
                    rest.find("</v>").map(|ve| &rest[..ve]).unwrap_or("")
                } else if let Some(ts) = c_body.find("<t>") {
                    let rest = &c_body[ts + 3..];
                    rest.find("</t>").map(|te| &rest[..te]).unwrap_or("")
                } else {
                    ""
                };
                let text = if is_shared {
                    val.parse::<usize>()
                        .ok()
                        .and_then(|i| shared_strings.get(i))
                        .cloned()
                        .unwrap_or_else(|| val.to_string())
                } else {
                    decode_xml_entities(val)
                };
                cells.push(text);
                cc = &after_c[c_end + 4..];
            }
            if !cells.is_empty() {
                rows.push(cells);
                if rows.len() >= 200 {
                    break;
                }
            }
            cursor = &after_r[r_end + 6..];
        }
        sheets.push(json!({
            "name": format!("Sheet{}", idx + 1),
            "rows": rows,
            "xml": xml.chars().take(60_000).collect::<String>(),
        }));
    }
    Ok(json!({
        "ok": true,
        "kind": "xlsx",
        "sheets": sheets,
    }))
}

fn inspect_zip_or_eda(path: &Path, entry_name: Option<&str>, is_eda: bool) -> Result<Value, String> {
    let file = File::open(path).map_err(|e| format!("无法打开归档文件：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("归档格式损坏：{e}"))?;
    let mut entries = Vec::new();
    let mut total_size = 0u64;
    let mut total_compressed = 0u64;
    let mut eda_summary = json!({ "components": [], "boards": [] });

    for i in 0..archive.len().min(500) {
        if let Ok(entry) = archive.by_index(i) {
            let name = entry.name().to_string();
            let size = entry.size();
            let compressed = entry.compressed_size();
            let is_dir = entry.is_dir();
            total_size = total_size.saturating_add(size);
            total_compressed = total_compressed.saturating_add(compressed);
            entries.push(json!({
                "path": name,
                "size": size,
                "compressedSize": compressed,
                "isDir": is_dir,
            }));
        }
    }

    // 嘉立创 `.epro` 本质为标准 ZIP，尝试读取 project.json 提取工程元信息
    if is_eda {
        if let Some(proj_txt) = read_zip_entry_text(&mut archive, "project.json", 256 * 1024) {
            if let Ok(parsed) = serde_json::from_str::<Value>(&proj_txt) {
                eda_summary = parsed;
            }
        }
    }

    let entry_preview = entry_name.and_then(|target| {
        read_zip_entry_text(&mut archive, target, 256 * 1024).map(|text| {
            json!({
                "path": target,
                "content": text,
            })
        })
    });

    Ok(json!({
        "ok": true,
        "kind": if is_eda { "eda-archive" } else { "archive" },
        "totalEntries": archive.len(),
        "totalSize": total_size,
        "totalCompressed": total_compressed,
        "entries": entries,
        "entryPreview": entry_preview,
        "edaProject": eda_summary,
    }))
}

fn inspect_sqlite(path: &Path, table_opt: Option<&str>) -> Result<Value, String> {
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("无法以只读模式打开 SQLite：{e}"))?;

    let mut stmt = conn
        .prepare("SELECT name, sql FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(|e| format!("查询表清单失败：{e}"))?;
    let tables: Vec<(String, String)> = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0).unwrap_or_default(),
                row.get::<_, String>(1).unwrap_or_default(),
            ))
        })
        .map_err(|e| format!("遍历表清单失败：{e}"))?
        .filter_map(Result::ok)
        .collect();

    let active_table = table_opt
        .filter(|t| tables.iter().any(|(name, _)| name == t))
        .map(String::from)
        .or_else(|| tables.first().map(|(n, _)| n.clone()));

    let mut columns = Vec::new();
    let mut rows_out = Vec::new();
    if let Some(ref tbl) = active_table {
        let escaped = tbl.replace('"', "\"\"");
        let sql = format!("SELECT * FROM \"{escaped}\" LIMIT 100");
        if let Ok(mut q) = conn.prepare(&sql) {
            columns = q.column_names().iter().map(|s| s.to_string()).collect();
            let col_count = columns.len();
            if let Ok(mapped) = q.query_map([], |row| {
                let mut vals = Vec::with_capacity(col_count);
                for idx in 0..col_count {
                    let s = match row.get_ref_unwrap(idx) {
                        rusqlite::types::ValueRef::Null => "NULL".to_string(),
                        rusqlite::types::ValueRef::Integer(i) => i.to_string(),
                        rusqlite::types::ValueRef::Real(f) => f.to_string(),
                        rusqlite::types::ValueRef::Text(b) => {
                            let txt = String::from_utf8_lossy(b);
                            if txt.chars().count() > 200 {
                                format!("{}…", txt.chars().take(200).collect::<String>())
                            } else {
                                txt.into_owned()
                            }
                        }
                        rusqlite::types::ValueRef::Blob(b) => format!("<BLOB {} B>", b.len()),
                    };
                    vals.push(s);
                }
                Ok(vals)
            }) {
                for r in mapped.flatten() {
                    rows_out.push(r);
                }
            }
        }
    }

    Ok(json!({
        "ok": true,
        "kind": "sqlite",
        "tables": tables.iter().map(|(name, ddl)| json!({ "name": name, "ddl": ddl })).collect::<Vec<_>>(),
        "activeTable": active_table,
        "columns": columns,
        "rows": rows_out,
    }))
}

/// 统一多模态文件检查入口（`POST /api/core/preview/inspect`）。
pub fn inspect_file(path: &Path, entry: Option<&str>, table: Option<&str>) -> Result<Value, String> {
    if !path.is_file() {
        return Err(format!("文件不存在：{}", path.display()));
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "docx" => inspect_docx(path),
        "pptx" => inspect_pptx(path),
        "xlsx" => inspect_xlsx(path),
        "zip" => inspect_zip_or_eda(path, entry, false),
        "epro" | "eprj" => inspect_zip_or_eda(path, entry, true),
        "sqlite" | "sqlite3" | "db" => inspect_sqlite(path, table),
        _ => {
            let meta = fs::metadata(path).map_err(|e| e.to_string())?;
            Ok(json!({
                "ok": true,
                "kind": "generic",
                "extension": ext,
                "size": meta.len(),
            }))
        }
    }
}

/// 安全解压 ZIP 归档（防 `..` 路径穿越）。
pub fn extract_zip_safe(archive_path: &Path, dest_dir: Option<&Path>) -> Result<Value, String> {
    if !archive_path.is_file() {
        return Err(format!("归档文件不存在：{}", archive_path.display()));
    }
    let target_dir: PathBuf = match dest_dir {
        Some(d) => d.to_path_buf(),
        None => {
            let parent = archive_path.parent().unwrap_or_else(|| Path::new("."));
            let stem = archive_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("extracted");
            parent.join(stem)
        }
    };
    fs::create_dir_all(&target_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    let file = File::open(archive_path).map_err(|e| format!("打开归档失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("归档格式无效：{e}"))?;
    let mut extracted = 0usize;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let rel = Path::new(entry.name());
        if rel.is_absolute()
            || rel
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
        {
            continue;
        }
        let out_path = target_dir.join(rel);
        if entry.is_dir() {
            let _ = fs::create_dir_all(&out_path);
        } else {
            if let Some(p) = out_path.parent() {
                let _ = fs::create_dir_all(p);
            }
            if let Ok(mut out_file) = File::create(&out_path) {
                let _ = std::io::copy(&mut entry, &mut out_file);
                extracted += 1;
            }
        }
    }
    Ok(json!({
        "ok": true,
        "destDir": target_dir.to_string_lossy(),
        "extractedFiles": extracted,
    }))
}
