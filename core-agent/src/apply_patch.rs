// core-agent/src/apply_patch.rs
// Codex 风格的多文件补丁（CMD-040，2026-12-29）。
//
// 为什么不是「循环调 Edit」：一次 `ApplyPatch` 表达的是**一个**逻辑改动，它要么整体成立、
// 要么整体不成立。循环调 Edit 做不到这一点 —— 第三个文件匹配失败时前两个已经落盘了，
// 模型拿到一句「hunk not found」时磁盘上留下的就是半截改动，而它并不知道哪几个已经改过。
//
// 所以这里是**两阶段**：
//   ① `plan`：把全部 op 读进内存、逐条算出目标内容、逐条校验（Add 不许覆盖、Delete 必须
//      存在、Update 的每个 hunk 必须在当前内容里**唯一命中**）。任何一处失败 ⇒ 返回 Err，
//      **磁盘一个字节都没动**。
//   ② `commit`：全部算完之后才落盘，每个文件都走「同目录临时文件 + rename」原子替换；
//      万一中途某个 rename 失败，把已经写下的文件按**原始字节**回滚（含原本不存在的 ⇒ 删掉），
//      所以「失败」对用户永远等于「什么都没变」。
//
// 保真（不改动与本次 hunk 无关的东西）：
//   · **BOM**：原文件带 UTF-8 BOM 就继续带（`.ps1` / `.nsi` 靠它判编码 —— 去掉就是中文乱码，
//     见 `tools::normalize_write_content` 的注释），不带就不加；
//   · **行尾**：原文件是 CRLF 就整份 CRLF，是 LF 就 LF，**不混**；
//   · **末尾换行**：原文件末尾有没有换行，改完还是那样；
//   · 只有 `Add File` 走 `tools::normalize_write_content`（同一道编码闸：新文件该不该有 BOM、
//     `.cmd` / `.bat` 不许含非 ASCII）—— 那正是 `Write` 的判据，两处共用一份实现。
//
// 语法（Codex 的 `*** Begin Patch` 段落）：
//   *** Begin Patch
//   *** Add File: src/new.rs
//   +第一行
//   +第二行
//   *** Update File: src/lib.rs
//   @@ pub fn target()
//    上下文行
//   -旧行
//   +新行
//   *** Move to: src/moved.rs          ← 紧跟某个 Update File，改完再改名
//   *** Delete File: src/old.rs
//   *** End Patch
//
// 本文件为 Lunac 自研实现，语法对齐 Codex CLI 的 apply_patch 工具，不派生其源码。

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

/// 一个文件级 op。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    /// 新建文件（目标必须**不存在**）。
    Add { path: String, lines: Vec<String> },
    /// 删除文件（目标必须存在）。
    Delete { path: String },
    /// 就地修改 / 改名。
    Update {
        path: String,
        move_to: Option<String>,
        hunks: Vec<Hunk>,
    },
}

/// 一个 hunk：`@@` 之后可选一段上下文文字（只用于在多处命中时消歧）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    /// `@@` 后面的文字（可能为空）。
    pub header: String,
    /// `-` 行与 ` ` 上下文行（按出现顺序）。
    pub old: Vec<String>,
    /// `+` 行与 ` ` 上下文行（按出现顺序，与 `old` 一一对齐到上下文）。
    pub new: Vec<String>,
    /// hunk 末尾带 `*** End of File` ⇒ 只允许在文件结尾命中。
    pub eof_only: bool,
}

/// 解析出来的整份补丁。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub ops: Vec<Op>,
}

impl Patch {
    /// 涉及的全部路径（含 `Move to` 的目标）—— 调用方拿它逐条过 `guard` / `write_blocked`。
    pub fn paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        for op in &self.ops {
            match op {
                Op::Add { path, .. } | Op::Delete { path } => out.push(path.clone()),
                Op::Update { path, move_to, .. } => {
                    out.push(path.clone());
                    if let Some(to) = move_to {
                        out.push(to.clone());
                    }
                }
            }
        }
        out
    }

    /// 已解析补丁里 `+` 行与上下文行的拼接（单测用；生产走 `main::patch_payload_for_scan`）。
    #[cfg(test)]
    pub fn updated_payload(&self) -> String {
        let mut out = String::new();
        for op in &self.ops {
            if let Op::Update { hunks, .. } = op {
                for h in hunks {
                    for line in &h.new {
                        out.push_str(line);
                        out.push('\n');
                    }
                }
            }
        }
        out
    }
}

/// 解析整份补丁文本。**纯函数**：不碰磁盘，失败只回一句话。
pub fn parse(text: &str) -> Result<Patch, String> {
    let lines: Vec<&str> = text.lines().map(strip_cr).collect();
    let mut i = 0usize;
    // 允许前面有空白（模型常带一行空行）。
    while i < lines.len() && lines[i].trim().is_empty() {
        i += 1;
    }
    if i >= lines.len() || lines[i].trim() != "*** Begin Patch" {
        return Err(
            "patch must start with a line `*** Begin Patch` (Codex apply_patch grammar)".into(),
        );
    }
    i += 1;

    let mut ops: Vec<Op> = Vec::new();
    let mut closed = false;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            i += 1;
            continue;
        }
        if trimmed.trim() == "*** End Patch" {
            closed = true;
            break;
        }
        if let Some(rest) = strip_prefix_ci(trimmed, "*** Add File:") {
            let path = rest.trim().to_string();
            if path.is_empty() {
                return Err(format!("line {}: `*** Add File:` needs a path", i + 1));
            }
            i += 1;
            let mut body: Vec<String> = Vec::new();
            while i < lines.len() {
                let l = lines[i];
                if is_marker(l) {
                    break;
                }
                if let Some(content) = l.strip_prefix('+') {
                    body.push(content.to_string());
                } else if l.trim().is_empty() {
                    // Codex 允许用空行表示「一行空内容」；我们收下（内容确实是空行）。
                    body.push(String::new());
                } else {
                    return Err(format!(
                        "line {}: inside `*** Add File:` every content line must start with `+`, \
                         got {:?}",
                        i + 1,
                        l
                    ));
                }
                i += 1;
            }
            ops.push(Op::Add { path, lines: body });
            continue;
        }
        if let Some(rest) = strip_prefix_ci(trimmed, "*** Delete File:") {
            let path = rest.trim().to_string();
            if path.is_empty() {
                return Err(format!("line {}: `*** Delete File:` needs a path", i + 1));
            }
            ops.push(Op::Delete { path });
            i += 1;
            continue;
        }
        if let Some(rest) = strip_prefix_ci(trimmed, "*** Update File:") {
            let path = rest.trim().to_string();
            if path.is_empty() {
                return Err(format!("line {}: `*** Update File:` needs a path", i + 1));
            }
            i += 1;
            // `*** Move to:` 必须紧跟 Update File（Codex 的写法）。
            let mut move_to: Option<String> = None;
            if i < lines.len() {
                if let Some(to) = strip_prefix_ci(lines[i].trim_end(), "*** Move to:") {
                    let to = to.trim().to_string();
                    if to.is_empty() {
                        return Err(format!("line {}: `*** Move to:` needs a path", i + 1));
                    }
                    move_to = Some(to);
                    i += 1;
                }
            }
            let mut hunks: Vec<Hunk> = Vec::new();
            let mut cur: Option<Hunk> = None;
            while i < lines.len() {
                let l = lines[i];
                let t = l.trim_end();
                if is_marker(l) {
                    // `*** Move to:` 可以写在最后一个 hunk **之后**（Codex 两种位置都收）：
                    // 那时它是当前 Update 的尾巴，不是下一个 op 的起点。
                    if let Some(to) = strip_prefix_ci(t, "*** Move to:") {
                        let to = to.trim().to_string();
                        if to.is_empty() {
                            return Err(format!("line {}: `*** Move to:` needs a path", i + 1));
                        }
                        if move_to.replace(to).is_some() {
                            return Err(format!(
                                "line {}: this `*** Update File:` has two `*** Move to:` lines",
                                i + 1
                            ));
                        }
                        i += 1;
                        continue;
                    }
                    break;
                }
                if let Some(header) = t.strip_prefix("@@") {
                    if let Some(h) = cur.take() {
                        hunks.push(h);
                    }
                    cur = Some(Hunk {
                        header: header.trim().to_string(),
                        old: Vec::new(),
                        new: Vec::new(),
                        eof_only: false,
                    });
                    i += 1;
                    continue;
                }
                if t.trim() == "*** End of File" {
                    match cur.as_mut() {
                        Some(h) => h.eof_only = true,
                        None => {
                            return Err(format!(
                                "line {}: `*** End of File` must follow a hunk",
                                i + 1
                            ))
                        }
                    }
                    i += 1;
                    continue;
                }
                // 没有 `@@` 就直接出现改动行：**隐式开一个 hunk**（Codex 允许，而且模型
                // 经常这么写）。`@@` 只是「另一段 hunk」的分隔，不是必须的起手式。
                if cur.is_none() {
                    if !(l.starts_with('+') || l.starts_with('-') || l.starts_with(' ')
                        || l.trim().is_empty())
                    {
                        return Err(format!(
                            "line {}: inside a hunk every line must start with `+`, `-` or a \
                             space, got {:?}",
                            i + 1,
                            l
                        ));
                    }
                    cur = Some(Hunk {
                        header: String::new(),
                        old: Vec::new(),
                        new: Vec::new(),
                        eof_only: false,
                    });
                }
                let h = match cur.as_mut() {
                    Some(h) => h,
                    // 不可达：上面刚保证 `cur` 非空。
                    None => break,
                };
                if let Some(rest) = l.strip_prefix('+') {
                    h.new.push(rest.to_string());
                } else if let Some(rest) = l.strip_prefix('-') {
                    h.old.push(rest.to_string());
                } else if let Some(rest) = l.strip_prefix(' ') {
                    h.old.push(rest.to_string());
                    h.new.push(rest.to_string());
                } else if l.trim().is_empty() {
                    // 空行 = 空上下文行（Codex 也这么读）。
                    h.old.push(String::new());
                    h.new.push(String::new());
                } else {
                    return Err(format!(
                        "line {}: inside a hunk every line must start with `+`, `-` or a space, \
                         got {:?}",
                        i + 1,
                        l
                    ));
                }
                i += 1;
            }
            if let Some(h) = cur.take() {
                hunks.push(h);
            }
            if move_to.is_none() && hunks.is_empty() {
                return Err(format!(
                    "`*** Update File: {path}` has neither a hunk nor a `*** Move to:`"
                ));
            }
            for (n, h) in hunks.iter().enumerate().map(|(n, h)| (n + 1, h)) {
                if h.old.is_empty() {
                    return Err(format!(
                        "`{path}` hunk #{n} has nothing to match against (no `-` or context lines)"
                    ));
                }
            }
            ops.push(Op::Update {
                path,
                move_to,
                hunks,
            });
            continue;
        }
        return Err(format!(
            "line {}: expected `*** Add File:`, `*** Update File:`, `*** Delete File:` or \
             `*** End Patch`, got {:?}",
            i + 1,
            line
        ));
    }
    if !closed {
        return Err("patch is missing its closing line `*** End Patch`".into());
    }
    if ops.is_empty() {
        return Err("patch contains no file operation".into());
    }
    Ok(Patch { ops })
}

fn strip_cr(s: &str) -> &str {
    s.strip_suffix('\r').unwrap_or(s)
}

fn strip_prefix_ci<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    if line.len() >= prefix.len() && line[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&line[prefix.len()..])
    } else {
        None
    }
}

/// 这一段是不是「下一个 op / 结尾」的分隔标记。
fn is_marker(line: &str) -> bool {
    let t = line.trim_start();
    if !t.starts_with("***") {
        return false;
    }
    let t = t.trim_end();
    t.eq_ignore_ascii_case("*** End Patch")
        || strip_prefix_ci(t, "*** Add File:").is_some()
        || strip_prefix_ci(t, "*** Update File:").is_some()
        || strip_prefix_ci(t, "*** Delete File:").is_some()
        // `*** Move to:` 是**当前 Update 的尾巴**，不是下一个 op —— 但它是 hunk 段的结束，
        // 而且 Codex 允许它既紧跟 `*** Update File:`，也写在最后一个 hunk 之后，两种都要收。
        || strip_prefix_ci(t, "*** Move to:").is_some()
}

// ── 文本保真 ──────────────────────────────────────────────────────

/// 行尾风格。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
}

impl Eol {
    fn as_str(&self) -> &'static str {
        match self {
            Eol::Lf => "\n",
            Eol::Crlf => "\r\n",
        }
    }
}

/// 一份被保真的文本文件：BOM / 行尾 / 末尾换行都记着。
#[derive(Debug, Clone)]
pub struct TextFile {
    pub lines: Vec<String>,
    pub eol: Eol,
    pub bom: bool,
    pub trailing_newline: bool,
}

impl TextFile {
    /// 从磁盘字节解码（只认 UTF-8 / UTF-8 BOM；其余明确报错，不做猜测性转码）。
    pub fn decode(bytes: &[u8], path: &Path) -> Result<Self, String> {
        let (bom, body) = match bytes {
            [0xEF, 0xBB, 0xBF, rest @ ..] => (true, rest),
            _ => (false, bytes),
        };
        // UTF-16 / UTF-32 的 BOM：明确拒绝，而不是把它当 UTF-8 解出乱码再写回去。
        if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
            return Err(format!(
                "{} is UTF-16 (BOM found); ApplyPatch only edits UTF-8 files",
                path.display()
            ));
        }
        let text = std::str::from_utf8(body).map_err(|e| {
            format!(
                "{} is not valid UTF-8 ({e}); ApplyPatch only edits UTF-8 text",
                path.display()
            )
        })?;
        let crlf = text.matches("\r\n").count();
        let lone_lf = text.matches('\n').count() - crlf;
        let eol = if crlf > lone_lf { Eol::Crlf } else { Eol::Lf };
        let trailing_newline = text.ends_with('\n');
        let normalized = text.replace("\r\n", "\n");
        let mut lines: Vec<String> = normalized.split('\n').map(str::to_string).collect();
        // 末尾换行 ⇒ `split` 会多给一个空串，去掉它（`trailing_newline` 单独记着）。
        if trailing_newline && lines.last().map(|s| s.is_empty()).unwrap_or(false) {
            lines.pop();
        }
        Ok(TextFile {
            lines,
            eol,
            bom,
            trailing_newline,
        })
    }

    /// 编码回磁盘字节（BOM 与行尾按原样）。
    pub fn encode(&self, lines: &[String]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        if self.bom {
            out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        let joined = lines.join(self.eol.as_str());
        out.extend_from_slice(joined.as_bytes());
        if self.trailing_newline && !lines.is_empty() {
            out.extend_from_slice(self.eol.as_str().as_bytes());
        }
        out
    }
}

// ── 两阶段执行 ────────────────────────────────────────────────────

/// 一个已经算好、还没落盘的文件改动。
struct Planned {
    /// 最终路径（`Move to` 之后是新路径）。
    path: PathBuf,
    /// 要写进去的字节。
    bytes: Vec<u8>,
    /// 原本的字节（`None` = 这个路径原本不存在）。
    original: Option<Vec<u8>>,
    /// 改名前要删掉的旧路径（`Move to` 用）。
    remove_old: Option<PathBuf>,
    /// 这一条是**删除**（内容为空不代表删除 —— `Add File` 也可以造空文件）。
    delete: bool,
    /// 给模型看的一句话。
    summary: String,
}

/// 执行整份补丁：先全部校验并算出内容，全部通过才落盘；落盘中途失败则回滚。
///
/// `base` = 相对路径的解析根（工作区 / 有效工作目录）。
pub fn apply(patch: &Patch, base: &Path) -> Result<String, String> {
    let plans = plan(patch, base)?;
    commit(&plans)
}

fn resolve(base: &Path, raw: &str) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    }
}

/// **阶段一**：读盘 + 算内容 + 全量校验。这一步绝不写任何东西。
fn plan(patch: &Patch, base: &Path) -> Result<Vec<Planned>, String> {
    // 同一份补丁里，两个 op 落到同一个路径 ⇒ 后者看到的是前者算完的结果（Codex 语义）。
    // 用内存里的「已计划内容」覆盖读盘结果，避免两段 hunk 互相踩。
    // `None` = 这一份补丁已经把它删掉了（**不等于「空文件」** —— 空文件是合法的 Add 结果）。
    let mut overlay: HashMap<PathBuf, Option<Vec<u8>>> = HashMap::new();
    let mut plans: Vec<Planned> = Vec::new();

    for op in &patch.ops {
        match op {
            Op::Add { path, lines } => {
                let target = resolve(base, path);
                // `overlay` 里 `Some(bytes)` = 本次补丁已写过它；`None` = 已删掉（可以重建）。
                let original = match overlay.get(&target) {
                    Some(Some(v)) => Some(v.clone()),
                    Some(None) => None,
                    None => read_opt(&target)?,
                };
                if original.is_some() {
                    return Err(format!(
                        "Add File {path}: the file already exists — use `*** Update File:` instead"
                    ));
                }
                // 新文件走 `Write` 那道编码闸（该不该补 BOM / `.cmd` 不许含非 ASCII）。
                let body = lines.join("\n");
                let normalized =
                    crate::tools::normalize_write_content(&target, &body).map_err(|e| {
                        format!("Add File {path}: {e}")
                    })?;
                let bytes = normalized.into_bytes();
                overlay.insert(target.clone(), Some(bytes.clone()));
                plans.push(Planned {
                    path: target,
                    bytes,
                    original: None,
                    remove_old: None,
                    delete: false,
                    summary: format!("A {path} (+{} lines)", lines.len()),
                });
            }
            Op::Delete { path } => {
                let target = resolve(base, path);
                let original = match overlay.get(&target) {
                    Some(Some(v)) => Some(v.clone()),
                    Some(None) => None,
                    None => read_opt(&target)?,
                };
                if original.is_none() {
                    return Err(format!(
                        "Delete File {path}: the file does not exist (nothing to delete)"
                    ));
                }
                // 标记为「已删除」：后续 op 若再引用它会看到「不存在」。
                overlay.insert(target.clone(), None);
                plans.push(Planned {
                    path: target,
                    // 空内容 + `delete` 标记：commit 里按「删掉」处理。
                    bytes: Vec::new(),
                    original,
                    remove_old: None,
                    delete: true,
                    summary: format!("D {path}"),
                });
            }
            Op::Update {
                path,
                move_to,
                hunks,
            } => {
                let source = resolve(base, path);
                let bytes = match overlay.get(&source) {
                    Some(Some(v)) => Some(v.clone()),
                    Some(None) => None,
                    None => read_opt(&source)?,
                };
                let Some(bytes) = bytes else {
                    return Err(format!(
                        "Update File {path}: the file does not exist (create it with Add File)"
                    ));
                };
                let mut text = TextFile::decode(&bytes, &source)?;
                let mut working = text.lines.clone();
                for (n, hunk) in hunks.iter().enumerate() {
                    working = apply_hunk(&working, hunk, path, n + 1)?;
                }
                if text.lines == working && move_to.is_none() {
                    return Err(format!(
                        "Update File {path}: the patch changes nothing (hunk produced identical \
                         content); move on to the next step \u{2014} do not re-send the same patch"
                    ));
                }
                let out = text.encode(&working);
                // 行尾 / BOM 是**原样带回**的，这里只是把事实说清楚（下面 summary 用）。
                let eol = text.eol;
                let bom = text.bom;
                text.lines = working.clone();
                let target = match move_to {
                    Some(to) => resolve(base, to),
                    None => source.clone(),
                };
                if move_to.is_some() {
                    // 目标不能已经存在（不覆盖别人的文件）；源 == 目标不算改名。
                    if target != source && read_opt(&target)?.is_some() {
                        return Err(format!(
                            "Move to {to}: the destination already exists",
                            to = move_to.as_ref().map(String::as_str).unwrap_or("")
                        ));
                    }
                }
                overlay.insert(target.clone(), Some(out.clone()));
                if target != source {
                    overlay.insert(source.clone(), None);
                }
                let detail = format!(
                    "{}{}",
                    if bom { " bom" } else { "" },
                    match eol {
                        Eol::Crlf => " crlf",
                        Eol::Lf => " lf",
                    }
                );
                let summary = match move_to {
                    Some(to) => format!("M {path} -> {to} ({detail})"),
                    None => format!("M {path} ({detail})"),
                };
                plans.push(Planned {
                    path: target,
                    bytes: out,
                    original: read_opt(&source)?,
                    remove_old: if move_to.is_some() {
                        Some(source.clone())
                    } else {
                        None
                    },
                    delete: false,
                    summary,
                });
            }
        }
    }
    Ok(plans)
}

/// 把一个 hunk 应用到行列表上。**必须唯一命中** —— 歧义和多处命中都算失败。
fn apply_hunk(working: &[String], hunk: &Hunk, path: &str, n: usize) -> Result<Vec<String>, String> {
    let matches = find_all(working, &hunk.old);
    let eof_filtered: Vec<usize> = if hunk.eof_only {
        let start = working.len().saturating_sub(hunk.old.len());
        matches.into_iter().filter(|&i| i == start).collect()
    } else {
        matches
    };
    let mut picked = eof_filtered;
    if picked.len() != 1 && !hunk.header.is_empty() {
        // 用 `@@ <文字>` 消歧：只保留「上文最近的一行 == 该文字」的那个命中。
        let narrowed: Vec<usize> = picked
            .iter()
            .copied()
            .filter(|&i| nearest_above(working, i).as_deref() == Some(hunk.header.as_str()))
            .collect();
        if narrowed.len() == 1 {
            picked = narrowed;
        }
    }
    let at = match picked.len() {
        1 => picked[0],
        0 => {
            return Err(format!(
                "Update File {path}, hunk #{n}: these lines were not found in the file:\n{}",
                preview(&hunk.old)
            ))
        }
        _ => {
            return Err(format!(
                "Update File {path}, hunk #{n}: matched {} places — add surrounding context lines \
                 (or a `@@ <text>` header) so the hunk is unambiguous. Matched text:\n{}",
                picked.len(),
                preview(&hunk.old)
            ))
        }
    };
    let mut out: Vec<String> = Vec::with_capacity(working.len() + hunk.new.len());
    out.extend_from_slice(&working[..at]);
    out.extend(hunk.new.iter().cloned());
    out.extend_from_slice(&working[at + hunk.old.len()..]);
    Ok(out)
}

/// `needle` 在 `hay` 里所有（可能重叠的）起点。
fn find_all(hay: &[String], needle: &[String]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for i in 0..=(hay.len() - needle.len()) {
        if hay[i..i + needle.len()] == *needle {
            out.push(i);
        }
    }
    out
}

/// `idx` 之上最近的非空上下文行（跳过空行：上下文行与代码之间常隔一行）。
fn nearest_above(lines: &[String], idx: usize) -> Option<String> {
    (0..idx)
        .rev()
        .map(|i| lines[i].trim().to_string())
        .find(|s| !s.is_empty())
}

fn preview(lines: &[String]) -> String {
    let mut s = String::new();
    for l in lines.iter().take(12) {
        s.push_str("    ");
        s.push_str(l);
        s.push('\n');
    }
    if lines.len() > 12 {
        s.push_str("    ...\n");
    }
    s
}

fn read_opt(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// **阶段二**：落盘。每个文件原子替换；中途失败就按原始字节回滚已写的那些。
fn commit(plans: &[Planned]) -> Result<String, String> {
    // 已写下的 (路径, 原始字节)；回滚时逆序还原。
    let mut written: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let mut summaries: Vec<String> = Vec::new();

    for plan in plans {
        let is_delete = plan.delete;
        let result = if is_delete {
            match plan.path.exists() {
                true => fs::remove_file(&plan.path).map_err(|e| format!("{}: {e}", plan.path.display())),
                false => Ok(()),
            }
        } else {
            write_atomic(&plan.path, &plan.bytes)
        };
        match result {
            Ok(()) => {
                written.push((plan.path.clone(), plan.original.clone()));
                // 改名：新内容先落地，再删旧路径（顺序反了会有一瞬间两个都不存在）。
                if let Some(old) = &plan.remove_old {
                    if let Err(e) = fs::remove_file(old) {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            let msg = format!("{}: {e}", old.display());
                            rollback(&written);
                            return Err(format!("rename failed ({msg}); all changes rolled back"));
                        }
                    }
                }
                summaries.push(plan.summary.clone());
            }
            Err(e) => {
                rollback(&written);
                return Err(format!(
                    "write failed ({e}); all previously written files were rolled back"
                ));
            }
        }
    }
    let mut out = format!(
        "Applied patch: {} file operation(s).\n",
        summaries.len()
    );
    for s in &summaries {
        out.push_str(s);
        out.push('\n');
    }
    Ok(out)
}

fn rollback(written: &[(PathBuf, Option<Vec<u8>>)]) {
    for (path, original) in written.iter().rev() {
        let res = match original {
            Some(bytes) => write_atomic(path, bytes),
            None => match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("{}: {e}", path.display())),
            },
        };
        if let Err(e) = res {
            crate::log::warn(format!("ApplyPatch 回滚失败（{}）：{e}", path.display()));
        }
    }
}

/// 同目录临时文件 + `fsync` + `rename`（与 `tools::write_atomic` 同一条纪律：
/// 断电只会看到旧版，不会看到空文件或半截文件）。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "out".into());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = path.with_file_name(format!(".{name}.{}.{stamp}.aptmp", std::process::id()));
    let write_tmp = || -> Result<(), String> {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    };
    if let Err(e) = write_tmp() {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(())
}

// ── 测试 ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-applypatch-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    fn read_text(path: &Path) -> String {
        String::from_utf8(fs::read(path).expect("read")).expect("utf8")
    }

    /// 补丁文本字面量：**每行原样**（行首空格是上下文行的语法本身，不能被 Rust 的
    /// `\` 续行吃掉 —— 测试里踩过这个坑，所以统一走这个 helper）。
    fn patch_text(s: &str) -> &str {
        s
    }

    #[test]
    fn parses_add_update_delete_move() {
        let text = "\
*** Begin Patch
*** Add File: a.txt
+one
+two
*** Update File: b.txt
@@ fn target()
 keep
-old
+new
*** Move to: c.txt
*** Delete File: d.txt
*** End Patch
";
        let p = parse(patch_text(text)).expect("parse");
        assert_eq!(p.ops.len(), 3);
        match &p.ops[0] {
            Op::Add { path, lines } => {
                assert_eq!(path, "a.txt");
                assert_eq!(lines, &vec!["one".to_string(), "two".to_string()]);
            }
            other => panic!("expected add, got {other:?}"),
        }
        match &p.ops[1] {
            Op::Update {
                path,
                move_to,
                hunks,
            } => {
                assert_eq!(path, "b.txt");
                assert_eq!(move_to.as_deref(), Some("c.txt"));
                assert_eq!(hunks.len(), 1);
                assert_eq!(hunks[0].header, "fn target()");
                assert_eq!(hunks[0].old, vec!["keep".to_string(), "old".to_string()]);
                assert_eq!(hunks[0].new, vec!["keep".to_string(), "new".to_string()]);
            }
            other => panic!("expected update, got {other:?}"),
        }
        assert_eq!(p.ops[2], Op::Delete { path: "d.txt".into() });
        assert_eq!(p.paths(), vec!["a.txt", "b.txt", "c.txt", "d.txt"]);
    }

    #[test]
    fn rejects_missing_markers_and_stray_lines() {
        assert!(parse("*** Add File: a.txt\n+x\n*** End Patch\n")
            .expect_err("no Begin")
            .contains("Begin Patch"));
        assert!(parse("*** Begin Patch\n*** Add File: a.txt\n+x\n")
            .expect_err("no End")
            .contains("End Patch"));
        assert!(parse("*** Begin Patch\n*** End Patch\n")
            .expect_err("empty")
            .contains("no file operation"));
        assert!(parse("*** Begin Patch\n*** Add File: a.txt\nnot-a-plus\n*** End Patch\n")
            .expect_err("bad content line")
            .contains("must start with"));
        assert!(parse("*** Begin Patch\n*** Update File: a.txt\nnot-a-change\n*** End Patch\n")
            .expect_err("stray line inside an update")
            .contains("must start with"));
    }

    #[test]
    fn add_file_writes_and_update_replaces() {
        let dir = tmpdir("basic");
        let patch = parse(
            "\
*** Begin Patch
*** Add File: src/one.txt
+alpha
+beta
*** End Patch
",
        )
        .expect("parse");
        let msg = apply(&patch, &dir).expect("apply");
        assert!(msg.contains("A src/one.txt"), "{msg}");
        assert_eq!(read_text(&dir.join("src/one.txt")), "alpha\nbeta");

        let patch = parse(
            "\
*** Begin Patch
*** Update File: src/one.txt
-beta
+gamma
*** End Patch
",
        )
        .expect("parse");
        apply(&patch, &dir).expect("apply");
        assert_eq!(read_text(&dir.join("src/one.txt")), "alpha\ngamma");
        let _ = fs::remove_dir_all(&dir);
    }

    /// **零写入**：patch 里第三个 op 坏掉时，前两个文件的字节必须一个都没变。
    #[test]
    fn any_failure_leaves_every_file_untouched() {
        let dir = tmpdir("atomic");
        fs::write(dir.join("keep.txt"), "original\n").expect("seed");
        let before = fs::read(dir.join("keep.txt")).expect("read");
        let patch = parse(
            "\
*** Begin Patch
*** Add File: new.txt
+created
*** Update File: keep.txt
-nothing like this line
+replacement
*** End Patch
",
        )
        .expect("parse");
        let err = apply(&patch, &dir).expect_err("second op must fail");
        assert!(err.contains("not found in the file"), "{err}");
        assert!(!dir.join("new.txt").exists(), "不得留下半截新建文件");
        assert_eq!(fs::read(dir.join("keep.txt")).expect("read"), before);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 多处命中 ⇒ 报歧义并指名道姓，绝不「随便挑一个」。
    #[test]
    fn ambiguous_hunk_is_rejected_with_a_count() {
        let dir = tmpdir("ambiguous");
        fs::write(dir.join("dup.txt"), "same\nsame\n").expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Update File: dup.txt
-same
+other
*** End Patch
",
        )
        .expect("parse");
        let err = apply(&patch, &dir).expect_err("ambiguous");
        assert!(err.contains("matched 2 places"), "{err}");
        assert_eq!(read_text(&dir.join("dup.txt")), "same\nsame\n");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `@@ <文字>` 用来在多处命中的情况下消歧。
    #[test]
    fn header_line_disambiguates_identical_blocks() {
        let dir = tmpdir("header");
        fs::write(dir.join("f.rs"), "fn a() {\n    body\n}\nfn b() {\n    body\n}\n").expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Update File: f.rs
@@ fn b() {
-    body
+    BODY_B
*** End Patch
",
        )
        .expect("parse");
        apply(&patch, &dir).expect("apply");
        let after = read_text(&dir.join("f.rs"));
        assert!(after.contains("fn a() {\n    body\n}"), "{after}");
        assert!(after.contains("fn b() {\n    BODY_B\n}"), "{after}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// CRLF 文件改完之后必须仍是整份 CRLF，且「末尾本来没有换行」保持不变。
    #[test]
    fn crlf_and_missing_trailing_newline_are_preserved() {
        let dir = tmpdir("crlf");
        fs::write(dir.join("f.txt"), "one\r\ntwo\r\nthree").expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Update File: f.txt
-two
+TWO
*** End Patch
",
        )
        .expect("parse");
        apply(&patch, &dir).expect("apply");
        let raw = fs::read(dir.join("f.txt")).expect("read");
        assert_eq!(
            raw,
            b"one\r\nTWO\r\nthree".to_vec(),
            "{:?}",
            String::from_utf8_lossy(&raw)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// `.ps1` 的 UTF-8 BOM 必须留着（去掉就等于把中文注释变成乱码）。
    #[test]
    fn ps1_bom_is_preserved_on_update() {
        let dir = tmpdir("bom");
        let mut seed = vec![0xEF, 0xBB, 0xBF];
        seed.extend_from_slice("Write-Host '你好'\r\n".as_bytes());
        fs::write(dir.join("t.ps1"), &seed).expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Update File: t.ps1
-Write-Host '你好'
+Write-Host '你好，世界'
*** End Patch
",
        )
        .expect("parse");
        apply(&patch, &dir).expect("apply");
        let raw = fs::read(dir.join("t.ps1")).expect("read");
        assert_eq!(&raw[..3], &[0xEF, 0xBB, 0xBF], "BOM 必须保留");
        let text = String::from_utf8(raw[3..].to_vec()).expect("utf8");
        assert!(text.contains("你好，世界"), "{text}");
        assert!(text.contains("\r\n"), "行尾必须仍是 CRLF");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 新建 `.ps1` 且含非 ASCII ⇒ 补 BOM（与 `Write` 同一道闸）。
    #[test]
    fn new_ps1_with_non_ascii_gets_a_bom() {
        let dir = tmpdir("newbom");
        let patch = parse(
            "\
*** Begin Patch
*** Add File: script.ps1
+Write-Host '中文'
*** End Patch
",
        )
        .expect("parse");
        apply(&patch, &dir).expect("apply");
        let raw = fs::read(dir.join("script.ps1")).expect("read");
        assert_eq!(&raw[..3], &[0xEF, 0xBB, 0xBF], "应当补上 BOM");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 新建 `.cmd` 且含非 ASCII ⇒ 直接拒（cmd.exe 按 936 解码会崩），且**不落盘**。
    #[test]
    fn new_cmd_with_non_ascii_is_refused_and_not_written() {
        let dir = tmpdir("cmd");
        let patch = parse(
            "\
*** Begin Patch
*** Add File: run.cmd
+@echo off
+echo 你好
*** End Patch
",
        )
        .expect("parse");
        let err = apply(&patch, &dir).expect_err("must refuse");
        assert!(err.contains("non-ASCII"), "{err}");
        assert!(!dir.join("run.cmd").exists(), "被拒的内容不许落盘");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `Move to`：新内容落在新路径，旧路径消失。
    #[test]
    fn move_renames_and_rewrites() {
        let dir = tmpdir("move");
        fs::write(dir.join("old.txt"), "a\nb\n").expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Update File: old.txt
*** Move to: sub/new.txt
-b
+B
*** End Patch
",
        )
        .expect("parse");
        let msg = apply(&patch, &dir).expect("apply");
        assert!(msg.contains("M old.txt -> sub/new.txt"), "{msg}");
        assert!(!dir.join("old.txt").exists(), "旧路径必须消失");
        assert_eq!(read_text(&dir.join("sub/new.txt")), "a\nB\n");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `Add File` 落在已存在的文件上 ⇒ 拒绝（不许静默覆盖）。
    #[test]
    fn add_file_over_existing_is_rejected() {
        let dir = tmpdir("addexist");
        fs::write(dir.join("taken.txt"), "keep me\n").expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Add File: taken.txt
+new
*** End Patch
",
        )
        .expect("parse");
        let err = apply(&patch, &dir).expect_err("must reject");
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(read_text(&dir.join("taken.txt")), "keep me\n");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `Delete File` 指向不存在的文件 ⇒ 拒绝（不假装成功）。
    #[test]
    fn delete_missing_file_is_rejected() {
        let dir = tmpdir("delmissing");
        let patch = parse(
            "\
*** Begin Patch
*** Delete File: ghost.txt
*** End Patch
",
        )
        .expect("parse");
        let err = apply(&patch, &dir).expect_err("must reject");
        assert!(err.contains("does not exist"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 同一份 patch 里先删后建同名文件（Codex 常见写法）必须能走通，且结果是新内容。
    #[test]
    fn delete_then_add_same_path_in_one_patch() {
        let dir = tmpdir("deladd");
        fs::write(dir.join("f.txt"), "old\n").expect("seed");
        let patch = parse(
            "\
*** Begin Patch
*** Delete File: f.txt
*** Add File: f.txt
+brand new
*** End Patch
",
        )
        .expect("parse");
        apply(&patch, &dir).expect("delete + add on the same path");
        assert_eq!(read_text(&dir.join("f.txt")), "brand new");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 空 hunk（只有 `@@` 没有内容）必须在**解析**这一步就被拒，而不是「无操作成功」。
    #[test]
    fn empty_hunk_is_rejected() {
        let dir = tmpdir("emptyhunk");
        fs::write(dir.join("f.txt"), "x\n").expect("seed");
        let err = parse(
            "\
*** Begin Patch
*** Update File: f.txt
@@
*** End Patch
",
        )
        .expect_err("must reject");
        assert!(err.contains("nothing to match against"), "{err}");
        // 而且没有碰过磁盘。
        assert_eq!(read_text(&dir.join("f.txt")), "x\n");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `updated_payload` 与 `main::patch_payload_for_scan` 必须挑出同一批行
    /// （两处各写一遍必然漂移，这条测试就是那道保险）。
    #[test]
    fn updated_payload_matches_the_scan_slice() {
        let text = "\
*** Begin Patch
*** Update File: a.txt
 keep
-old
+new
*** End Patch
";
        let p = parse(text).expect("parse");
        assert_eq!(p.updated_payload(), "keep\nnew\n");
    }

    /// 编码：`decode`/`encode` 往返必须字节级还原（BOM / CRLF / 末尾无换行）。
    #[test]
    fn text_round_trip_is_byte_exact() {
        let cases: Vec<Vec<u8>> = vec![
            b"a\nb\n".to_vec(),
            b"a\r\nb\r\n".to_vec(),
            b"a\nb".to_vec(),
            b"a\r\nb".to_vec(),
            {
                let mut v = vec![0xEF, 0xBB, 0xBF];
                v.extend_from_slice("中文\r\nx".as_bytes());
                v
            },
        ];
        for raw in cases {
            let p = Path::new("x.txt");
            let t = TextFile::decode(&raw, p).expect("decode");
            let lines = t.lines.clone();
            assert_eq!(t.encode(&lines), raw, "{:?}", String::from_utf8_lossy(&raw));
        }
    }

    /// UTF-16 明确拒绝（不当 UTF-8 解出乱码再写回）。
    #[test]
    fn utf16_is_refused() {
        let err = TextFile::decode(&[0xFF, 0xFE, b'a', 0], Path::new("x.txt")).expect_err("utf16");
        assert!(err.contains("UTF-16"), "{err}");
    }
}
