//! CMD-129C 大文件结构索引卡：顶层锚点抽取、确定性卡片生成与落库。

use rusqlite::{params, Connection, OptionalExtension};

use super::*;

// ── CMD-129C：大文件结构索引卡 ─────────────────────────────────────────
//
// 病根：模型拿到一个 2000 行文件时，只能靠反复 `Read(offset, limit)` 摸结构，
// 于是出现「第 15-25 步还在读文件」的步数膨胀。卡片把「文件里有哪几个顶层锚点、
// 各在第几行」压成一张 ≤25 行 / ≤1200 字符的地图，检索命中它就能直接跳到精确
// `Read` 区间。零 LLM 调用、零随机 —— 同一份内容永远同一张卡。

/// 卡片硬上限：行数与字符数（指令书口径）。
pub const FILE_CARD_MAX_LINES: usize = 25;
pub const FILE_CARD_MAX_CHARS: usize = 1_200;

/// 慢循环索引门槛：文件行数达到它就值得建卡（小文件永远不污染认知库）。
pub const FILE_CARD_MIN_LINES: usize = 1_500;

/// 慢循环索引门槛：同一文件在一次会话里被读这么多次也值得建卡。
pub const FILE_CARD_REPEAT_READS: usize = 6;

/// 一个顶层锚点：行号 + 名字（+ 可选注释里的中文摘要）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileAnchor {
    pub line: usize,
    pub kind: &'static str,
    pub name: String,
}

/// 该路径要不要按语言解析（只认 `.rs` / `.dart`，其余返回 `None`）。
pub(super) fn card_language(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".rs") {
        Some("rs")
    } else if lower.ends_with(".dart") {
        Some("dart")
    } else {
        None
    }
}

/// 抽 `.rs` / `.dart` 的**顶层**锚点（纯函数，确定性）。
///
/// 顶点口径刻意简单且保守：只看行首缩进 —— 缩进为 0 的 `fn` / `struct` / `impl` /
/// `mod` / `trait` / `enum`（Rust）与 `class` / `Widget` / `Future` / `void` 等
/// 顶层声明（Dart）才算。缩进的行一律不算，保证嵌套实现体不会把地图灌满。
pub fn extract_file_anchors(path: &str, content: &str) -> Vec<FileAnchor> {
    let Some(lang) = card_language(path) else {
        return Vec::new();
    };
    let mut anchors = Vec::new();
    for (idx, raw) in content.lines().enumerate() {
        let line = raw.trim_end();
        if line.is_empty() || line.starts_with("//") || line.starts_with("/*") {
            continue;
        }
        // 只认行首无缩进的声明（顶层）。
        if line.len() != line.trim_start().len() {
            continue;
        }
        let text = line.trim_start();
        match lang {
            "rs" => {
                for (prefix, kind) in [
                    ("pub(crate) fn ", "fn"),
                    ("pub fn ", "fn"),
                    ("fn ", "fn"),
                    ("pub(crate) struct ", "struct"),
                    ("pub struct ", "struct"),
                    ("struct ", "struct"),
                    ("pub enum ", "enum"),
                    ("enum ", "enum"),
                    ("pub trait ", "trait"),
                    ("trait ", "trait"),
                    ("impl ", "impl"),
                    ("pub mod ", "mod"),
                    ("mod ", "mod"),
                ] {
                    if let Some(rest) = text.strip_prefix(prefix) {
                        if let Some(name) = rust_item_name(rest) {
                            anchors.push(FileAnchor {
                                line: idx + 1,
                                kind,
                                name,
                            });
                        }
                        break;
                    }
                }
            }
            _ => {
                // Dart：类 / mixin / enum 用关键字，顶层函数用返回类型开头。
                for (prefix, kind) in [
                    ("class ", "class"),
                    ("mixin ", "mixin"),
                    ("enum ", "enum"),
                    ("abstract class ", "class"),
                ] {
                    if let Some(rest) = text.strip_prefix(prefix) {
                        if let Some(name) = dart_decl_name(rest) {
                            anchors.push(FileAnchor {
                                line: idx + 1,
                                kind,
                                name,
                            });
                        }
                        break;
                    }
                }
            }
        }
    }
    anchors
}

/// `fn foo<T>(` / `struct Foo {` / `mod bar;` ⇒ 名字部分。
pub(super) fn rust_item_name(rest: &str) -> Option<String> {
    let stop = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(rest.len());
    let name = rest[..stop].trim().trim_end_matches(':');
    (!name.is_empty()).then(|| name.to_string())
}

pub(super) fn dart_decl_name(rest: &str) -> Option<String> {
    let stop = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let name = rest[..stop].trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// 生成结构索引卡：确定性、零 LLM、`<= 25` 行 / `<= 1200` 字符。
///
/// 卡片形如：
/// ```text
/// [结构] pet.rs（2 041 行，37 个顶层锚点）
///   12 impl PetHost
///  340 fn spawn
/// ```
/// 行数从 1 起（与 `Read` 的 offset 同口径），模型可直接照它挑区间。
pub fn build_file_structure_card(path: &str, content: &str) -> String {
    let anchors = extract_file_anchors(path, content);
    let total_lines = content.lines().count();
    // 首行写**完整相对路径**（不是只有文件名）：检索「提到某目录/模块」时，
    // 目录名必须真的在正文里，才能被 FTS 与向量两侧同时命中。
    let rel = clip_chars(path.trim(), 120);
    let mut out = format!(
        "[结构] {rel}（{total_lines} 行，{} 个顶层锚点）",
        anchors.len()
    );
    // 首行标题占 1 行；再为「…另有 N 个锚点未列出」预留 1 行 ⇒ 锚点最多 23 行。
    let budget = FILE_CARD_MAX_LINES.saturating_sub(2);
    let mut shown = 0usize;
    for anchor in &anchors {
        if shown >= budget {
            break;
        }
        let line = format!("\n  {} {} {}", anchor.line, anchor.kind, anchor.name);
        if out.chars().count() + line.chars().count() > FILE_CARD_MAX_CHARS {
            break;
        }
        out.push_str(&line);
        shown += 1;
    }
    if shown < anchors.len() {
        let note = format!("\n  …另有 {} 个锚点未列出", anchors.len() - shown);
        if out.chars().count() + note.chars().count() <= FILE_CARD_MAX_CHARS {
            out.push_str(&note);
        }
    }
    clip_chars(&out, FILE_CARD_MAX_CHARS)
}

/// 该文件是否值得进慢循环索引（大文件 / 被反复读）。
pub fn should_index_file_card(line_count: usize, session_reads: usize) -> bool {
    line_count >= FILE_CARD_MIN_LINES || session_reads >= FILE_CARD_REPEAT_READS
}

/// 卡片节点 id：`fmap:<project_hash>:<path_hash>`。
pub fn file_card_id(project_scope: &str, rel_path: &str) -> String {
    format!(
        "fmap:{}:{}",
        short_hash(project_scope.trim()),
        short_hash(rel_path.trim())
    )
}

/// 卡片节点的检索标题：带上文件名与路径，让「提到文件名」的查询能自然命中。
pub(super) fn file_card_title(rel_path: &str) -> String {
    let name = rel_path.rsplit(['/', '\\']).next().unwrap_or(rel_path);
    clip_chars(&format!("结构卡 {name}（{rel_path}）"), 160)
}

/// 写入 / 刷新一张大文件结构索引卡（CMD-129C）。
///
/// 三种结局：
///   · 卡片节点还不存在 ⇒ 新建；
///   · `mtime_ms` 未变 ⇒ **零写入**（返回 `false`），慢循环白跑也不落盘；
///   · `mtime_ms` 变了 ⇒ 原地覆盖节点正文与指纹（返回 `true`）。
///
/// 四条边界不变量一条都不放松：节点固定 `kind = semantic` / `effect_class =
/// read_only`，作用域由调用方给（`project:<hash>` 或 `ai`），因此天然受 Scope
/// Firewall 与 LTC 衰减约束；本函数**不建任何边**，也就谈不上绕开边白名单或提权。
pub fn upsert_file_structure_card(
    conn: &Connection,
    project_scope: &str,
    rel_path: &str,
    mtime_ms: i64,
    card: &str,
) -> Result<bool, String> {
    validate_scope(project_scope)?;
    let rel_path = rel_path.trim();
    if rel_path.is_empty() {
        return Err("结构卡的相对路径不能为空".to_string());
    }
    if card.trim().is_empty() {
        return Err("结构卡正文不能为空".to_string());
    }
    let node_id = file_card_id(project_scope, rel_path);
    let now = now_ms();
    // 指纹未变 ⇒ 直接返回，避免每次慢循环都重写节点 + 向量。
    let existing: Option<i64> = conn
        .query_row(
            "SELECT mtime_ms FROM mind_file_cards WHERE node_id = ?1",
            params![&node_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| format!("读取结构卡指纹失败: {e}"))?;
    if existing == Some(mtime_ms) {
        return Ok(false);
    }
    let node = NodeInput {
        id: node_id.clone(),
        kind: "semantic".to_string(),
        scope: project_scope.trim().to_string(),
        title: file_card_title(rel_path),
        body: clip_chars(card.trim(), FILE_CARD_MAX_CHARS),
        effect_class: "read_only".to_string(),
        tau_hours: DEFAULT_TAU_HOURS,
        surprise: 0.0,
        confidence: 0.7,
        promoted: false,
    };
    upsert_node_in(conn, &node, now)?;
    conn.execute(
        "INSERT INTO mind_file_cards (node_id, path, mtime_ms, updated_ms)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(node_id) DO UPDATE SET
            path = excluded.path,
            mtime_ms = excluded.mtime_ms,
            updated_ms = excluded.updated_ms",
        params![&node_id, rel_path, mtime_ms, now],
    )
    .map_err(|e| format!("写入结构卡指纹失败: {e}"))?;
    Ok(true)
}
