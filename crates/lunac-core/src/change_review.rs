//! 会话内「AI 改过的文件」快照 / 审阅 / 撤销（2026-11-14，用户要求）。
//!
//! 数据目录：`<exe 根>/temp/change-review/`
//!   · `<key>.orig` —— 改动**前**的完整字节（原本不存在 = 空文件）
//!   · `<key>.meta` —— `{"path":"C:\\…","existed":true|false,"turn":N}`
//!
//! `key` = `turn` 前缀 + FNV-1a 64(小写绝对路径)。用小写是因为 Windows 路径
//! 大小写不敏感 —— 同一文件的不同写法必须落到同一份快照。
//!
//! **按回合快照（与 v1 `sessionFileSnapshots` 同口径）**：`turn` = 采集时已完成的助手
//! 消息条数。同一回合里同一文件只采一次；不同回合各留一份「改前内容」——
//! 这样「回退到第 K 回合」才能把该回合之后的改动逐层还原到回退点（见 [`revert_since`]）。
//!
//! 口径：
//!   · `snapshot` 按 `(turn, path)` 去重，不覆盖已有；
//!   · `diff` 用**最早**那份原件（会话开头 → 现在）；
//!   · `revert`：原本存在 ⇒ 写回最早原件；原本不存在（AI 新建）⇒ 删除当前文件；
//!     撤完把该文件所有回合的快照一起丢掉（回到本次会话开头）；
//!   · `revert_since(kept)`：只还原 `turn >= kept` 的快照，按回合**倒序**逐条写回
//!     —— 同一文件被改过多次时，最后落在回退点那一刻的内容（v1 `revertFileSnapshots`）；
//!   · `accept`：删掉快照（用户确认保留改动），文件本身不动。
//!
//! **不碰网络、不碰注册表**；只读写 `<exe 根>/temp/change-review/` 与用户明确
//! 批准过的那几个文件。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::UNIX_EPOCH;

use serde_json::json;
use serde_json::Value;

/// 编辑距离上限：`D` 超过它才退化为整块增删（Myers 是 O(N·D)，
/// 4000 行以内的真实改动都能给出最小 diff）。
const DIFF_MAX_EDIT_DISTANCE: usize = 4000;
/// 返回给前端的最大行数（超出截断并置 `truncated`）。
const DIFF_MAX_OUTPUT: usize = 4000;

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn hash_key(path: &str) -> String {
    format!("{:016x}", fnv1a64(canonical_path(path).as_bytes()))
}

/// 快照查找用的规范路径键：统一分隔符 + 小写。
///
/// **为什么必须统一**（CMD-130A 实测）：同一个文件会在不同调用方手里出现三种写法
/// —— `harness.rs`（工具回执行）、`core-agent/src/harness.rs`（工作区相对）、
/// `D:\cc\...\harness.rs`（绝对）。旧的 `eq_ignore_ascii_case` 只抹平大小写，
/// 反斜杠 / 正斜杠的差异仍然存在，于是「AI 明明改过这个文件」也查不到快照，
/// Preview 只能弹「没有改动快照」。
///
/// 这里只做**键**的规范化，不碰磁盘上的真实路径 —— 读写文件仍走调用方给的原文。
fn canonical_path(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// 快照文件名前缀：`turn` 为 0（旧版本 / 未给回合）时沿用纯哈希名，便于迁移旧快照。
fn key_for(path: &str, turn: u32) -> String {
    if turn == 0 {
        hash_key(path)
    } else {
        format!("{turn:04}-{}", hash_key(path))
    }
}

fn store_dir() -> PathBuf {
    let root = ROOT
        .get()
        .cloned()
        .or_else(crate::exe_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    crate::paths::change_review_dir(&root)
}

/// EM-03: the daemon supplies its data root explicitly instead of inheriting
/// the host executable directory. The Flutter FFI path keeps the old fallback.
static ROOT: OnceLock<PathBuf> = OnceLock::new();

pub fn init(root: PathBuf) {
    let _ = ROOT.set(root);
}

fn meta_path(store: &Path, key: &str) -> PathBuf {
    store.join(format!("{key}.meta"))
}

fn orig_path(store: &Path, key: &str) -> PathBuf {
    store.join(format!("{key}.orig"))
}

/// 一条快照：回合号 / 文件名 key / 元数据。
struct Snap {
    turn: u32,
    key: String,
    meta: Value,
}

impl Snap {
    fn path(&self) -> &str {
        self.meta.get("path").and_then(Value::as_str).unwrap_or("")
    }

    fn existed(&self) -> bool {
        self.meta
            .get("existed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }
}

/// 扫出全部快照（按回合升序）。坏文件逐条跳过 —— 一个坏 meta 不该让整个列表失效。
fn all_snaps(store: &Path) -> Vec<Snap> {
    let mut snaps = Vec::new();
    let Ok(entries) = fs::read_dir(store) else {
        return snaps;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(key) = name.strip_suffix(".meta") else {
            continue;
        };
        let Ok(text) = fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(meta) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let turn = meta.get("turn").and_then(Value::as_u64).unwrap_or(0) as u32;
        if meta.get("path").and_then(Value::as_str).is_none() {
            continue;
        }
        snaps.push(Snap {
            turn,
            key: key.to_string(),
            meta,
        });
    }
    snaps.sort_by(|a, b| a.turn.cmp(&b.turn).then_with(|| a.key.cmp(&b.key)));
    snaps
}

/// 某个文件的所有快照（按回合升序）。
fn snaps_for(store: &Path, path: &str) -> Vec<Snap> {
    let wanted = canonical_path(path);
    if wanted.is_empty() {
        return Vec::new();
    }
    let padded_wanted = format!("\\{wanted}");
    all_snaps(store)
        .into_iter()
        .filter(|snap| {
            let candidate = canonical_path(snap.path());
            if candidate.is_empty() {
                return false;
            }
            if candidate == wanted {
                return true;
            }
            // 绝对路径与相对路径指向同一文件（`D:\cc\x\harness.rs` vs
            // `core-agent/src/harness.rs`）：允许一方是另一方的**路径尾**匹配，
            // 但必须落在分隔符边界上，避免 `bar_harness.rs` 命中 `harness.rs`。
            //
            // 尾部匹配只在**较短的一侧带目录**时生效。裸文件名（`harness.rs`）
            // 可能同时是 `a/harness.rs` 与 `b/harness.rs` 的尾巴 —— 一旦猜错，
            // `revert` 会把改动写到另一个文件上。这种情况下宁可回
            // `no_snapshot`（Preview 仍会正常显示文件）。
            let padded_candidate = format!("\\{candidate}");
            let candidate_suffix = candidate.contains('\\')
                && padded_candidate.ends_with(&padded_wanted);
            let wanted_suffix =
                wanted.contains('\\') && padded_wanted.ends_with(&padded_candidate);
            candidate_suffix || wanted_suffix
        })
        .collect()
}

/// 最早那份快照（`diff` / 单文件 `revert` / `pending` 都用它）。
fn earliest(store: &Path, path: &str) -> Option<Snap> {
    snaps_for(store, path).into_iter().next()
}

/// 采一份「改动前」快照（同一回合同一文件只采一次，不覆盖已有）。
fn snapshot_in(store: &Path, path: &str, turn: u32) -> Result<(), String> {
    let key = key_for(path, turn);
    if meta_path(store, &key).is_file() {
        return Ok(());
    }
    fs::create_dir_all(store).map_err(|e| format!("建快照目录失败：{e}"))?;
    let existed = Path::new(path).is_file();
    let bytes = if existed {
        fs::read(path).map_err(|e| format!("读原文件失败：{e}"))?
    } else {
        Vec::new()
    };
    fs::write(orig_path(store, &key), bytes).map_err(|e| format!("写快照失败：{e}"))?;
    let meta = json!({ "path": path, "existed": existed, "turn": turn });
    fs::write(meta_path(store, &key), meta.to_string())
        .map_err(|e| format!("写快照标记失败：{e}"))?;
    Ok(())
}

/// 一行差异：符号（` ` / `-` / `+`）、文本、旧 / 新侧行号（1-based，缺侧为 `None`）。
///
/// F3：`workspace_diff` 复用同一份 Myers 逐行差异，所以字段对本 crate 可见。
#[derive(Debug, Clone)]
pub(crate) struct DiffLine {
    pub(crate) sign: char,
    pub(crate) text: String,
    pub(crate) old_line: Option<u32>,
    pub(crate) new_line: Option<u32>,
}

impl DiffLine {
    fn same(text: &str, old_line: usize, new_line: usize) -> Self {
        Self {
            sign: ' ',
            text: text.to_string(),
            old_line: Some(old_line as u32),
            new_line: Some(new_line as u32),
        }
    }

    fn del(text: &str, old_line: usize) -> Self {
        Self {
            sign: '-',
            text: text.to_string(),
            old_line: Some(old_line as u32),
            new_line: None,
        }
    }

    fn add(text: &str, new_line: usize) -> Self {
        Self {
            sign: '+',
            text: text.to_string(),
            old_line: None,
            new_line: Some(new_line as u32),
        }
    }
}

/// Myers 的「中间蛇」分治：只保留每条对角线的当前位置（O(N+M) 空间），
/// 时间是 O((N+M)·D)。返回相遇点 `(x, y)`；`max_d` 内找不到就返回 `None`。
///
/// 旧实现是 O(n·m) 的 LCS DP —— 3,000 行的文件光表就是 9,000,000 格，
/// 而单个字符改动会让整张表重算；Myers 只沿 `D` 条对角线走，同样的改动 `D=2`。
fn diff_bisect(a: &[&str], b: &[&str], max_d: usize) -> Option<(usize, usize)> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let delta = n - m;
    let front = delta % 2 != 0;
    let size = 2 * max_d + 3;
    let offset = (max_d + 1) as isize;
    let at = |k: isize| (offset + k) as usize;
    let mut forward = vec![-1isize; size];
    let mut reverse = vec![-1isize; size];
    forward[at(1)] = 0;
    reverse[at(1)] = 0;

    for d in 0..=max_d as isize {
        let mut k = -d;
        while k <= d {
            let index = at(k);
            let mut x = if k == -d || (k != d && forward[index - 1] < forward[index + 1]) {
                forward[index + 1]
            } else {
                forward[index - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            forward[index] = x;
            // 正走与反走交错时（`delta` 为奇数），检查是否已越过会合点。
            if front && x >= 0 && x <= n && y >= 0 && y <= m {
                let mirrored = delta - k;
                if mirrored >= -d && mirrored <= d {
                    let other = reverse[at(mirrored)];
                    if other >= 0 && other <= n && x >= n - other {
                        return Some((x as usize, y as usize));
                    }
                }
            }
            k += 2;
        }

        let mut k = -d;
        while k <= d {
            let index = at(k);
            let mut x = if k == -d || (k != d && reverse[index - 1] < reverse[index + 1]) {
                reverse[index + 1]
            } else {
                reverse[index - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[(n - 1 - x) as usize] == b[(m - 1 - y) as usize] {
                x += 1;
                y += 1;
            }
            reverse[index] = x;
            if !front && x >= 0 && x <= n && y >= 0 && y <= m {
                let mirrored = delta - k;
                if mirrored >= -d && mirrored <= d {
                    let other = forward[at(mirrored)];
                    if other >= 0 && other <= n {
                        let other_y = other - mirrored;
                        if other >= n - x && other_y >= 0 && other_y <= m {
                            return Some((other as usize, other_y as usize));
                        }
                    }
                }
            }
            k += 2;
        }
    }
    None
}

/// 在 `a` / `b` 的一个区间上递归求最小 diff，结果追加进 `out`。
///
/// 返回 `false` = 编辑距离超出 [`DIFF_MAX_EDIT_DISTANCE`]（调用方退化为整块增删）。
fn diff_range(
    a: &[&str],
    b: &[&str],
    a_off: usize,
    b_off: usize,
    depth: usize,
    out: &mut Vec<DiffLine>,
    edits: &mut usize,
) -> bool {
    // 分治深度上限（正常中间蛇是对半分的；这条只防病态输入把调用栈压穿）。
    if depth > 256 {
        return false;
    }
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    for (index, line) in a[..prefix].iter().enumerate() {
        out.push(DiffLine::same(line, a_off + index + 1, b_off + index + 1));
    }
    let a = &a[prefix..];
    let b = &b[prefix..];
    let a_off = a_off + prefix;
    let b_off = b_off + prefix;

    let mut suffix = 0usize;
    while suffix < a.len()
        && suffix < b.len()
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let a_mid = &a[..a.len() - suffix];
    let b_mid = &b[..b.len() - suffix];

    if a_mid.is_empty() || b_mid.is_empty() {
        for (index, line) in a_mid.iter().enumerate() {
            *edits += 1;
            if *edits > DIFF_MAX_EDIT_DISTANCE {
                return false;
            }
            out.push(DiffLine::del(line, a_off + index + 1));
        }
        for (index, line) in b_mid.iter().enumerate() {
            *edits += 1;
            if *edits > DIFF_MAX_EDIT_DISTANCE {
                return false;
            }
            out.push(DiffLine::add(line, b_off + index + 1));
        }
    } else {
        let remaining = DIFF_MAX_EDIT_DISTANCE.saturating_sub(*edits);
        let half = (remaining + 1) / 2;
        let max_d = half.min((a_mid.len() + b_mid.len() + 2) / 2);
        let Some((x, y)) = diff_bisect(a_mid, b_mid, max_d) else {
            return false;
        };
        if x > a_mid.len() || y > b_mid.len() {
            return false;
        }
        // 退化成「原地不动」会让递归永远不收敛，直接交给整块兜底。
        if (x == 0 && y == 0) || (x == a_mid.len() && y == b_mid.len()) {
            return false;
        }
        if !diff_range(&a_mid[..x], &b_mid[..y], a_off, b_off, depth + 1, out, edits) {
            return false;
        }
        if !diff_range(
            &a_mid[x..],
            &b_mid[y..],
            a_off + x,
            b_off + y,
            depth + 1,
            out,
            edits,
        ) {
            return false;
        }
    }

    for index in 0..suffix {
        let i = a.len() - suffix + index;
        let j = b.len() - suffix + index;
        out.push(DiffLine::same(a[i], a_off + i + 1, b_off + j + 1));
    }
    true
}

/// 逐行差异：符号 / 文本 / 旧侧行号 / 新侧行号。
///
/// F3：`workspace_diff` 复用这份 Myers 实现算真实文件差异（`additions` /
/// `deletions` 精确到行，绝不整份文件全绿）。
pub(crate) fn diff_text(old: &str, new: &str) -> (Vec<DiffLine>, usize, usize, bool) {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();

    // 首尾公共行先剪掉：真实改动通常只占文件的一小段，Myers 只跑那一段。
    let mut prefix = 0usize;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_a = &a[prefix..a.len() - suffix];
    let mid_b = &b[prefix..b.len() - suffix];

    let mut lines: Vec<DiffLine> = Vec::with_capacity(a.len().max(b.len()) + 8);
    for (index, line) in a[..prefix].iter().enumerate() {
        lines.push(DiffLine::same(line, index + 1, index + 1));
    }
    let kept = lines.len();
    let mut edits = 0usize;
    if !diff_range(mid_a, mid_b, prefix, prefix, 0, &mut lines, &mut edits) {
        // `D` 太大：整段标成删除 + 新增（与旧实现同一兜底语义）。
        lines.truncate(kept);
        for (index, line) in mid_a.iter().enumerate() {
            lines.push(DiffLine::del(line, prefix + index + 1));
        }
        for (index, line) in mid_b.iter().enumerate() {
            lines.push(DiffLine::add(line, prefix + index + 1));
        }
    }
    for index in 0..suffix {
        let i = a.len() - suffix + index;
        let j = b.len() - suffix + index;
        lines.push(DiffLine::same(a[i], i + 1, j + 1));
    }

    let added = lines.iter().filter(|line| line.sign == '+').count();
    let removed = lines.iter().filter(|line| line.sign == '-').count();
    let truncated = lines.len() > DIFF_MAX_OUTPUT;
    if truncated {
        lines.truncate(DIFF_MAX_OUTPUT);
    }
    (lines, added, removed, truncated)
}

/// 文件的当前 mtime（epoch 毫秒；读不到为 0）。
fn mtime_ms(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 改动文件的「最近修改时间」：当前文件优先，读不到就回落到快照 mtime。
fn changed_ms(store: &Path, path: &str) -> u64 {
    let live = mtime_ms(Path::new(path));
    if live > 0 {
        return live;
    }
    earliest(store, path)
        .map(|snap| mtime_ms(&meta_path(store, &snap.key)))
        .unwrap_or(0)
}

fn kind_of(sign: char) -> &'static str {
    match sign {
        '+' => "add",
        '-' => "del",
        _ => "same",
    }
}

fn diff_in(store: &Path, path: &str) -> String {
    let Some(snap) = earliest(store, path) else {
        return json!({
            "ok": false,
            "code": "no_snapshot",
            "error": "暂无本次会话改动快照",
        })
        .to_string();
    };
    let meta = &snap.meta;
    let old_bytes = fs::read(orig_path(store, &snap.key)).unwrap_or_default();
    // 当前内容一律按**快照里记录的真实路径**读：调用方给的可能是工作区相对写法
    // （`core-agent/src/harness.rs`），在当前工作目录下解析不到 —— 直接按它读会把
    // 整份文件当成「全删」。
    let live_path = snap.path().to_string();
    let new_bytes = fs::read(&live_path).unwrap_or_default();
    if String::from_utf8(old_bytes.clone()).is_err() || String::from_utf8(new_bytes.clone()).is_err()
    {
        return json!({
            "ok": true,
            "existed": meta["existed"].as_bool().unwrap_or(false),
            "added": 0,
            "removed": 0,
            "truncated": false,
            "binary": true,
            "lines": [],
        })
        .to_string();
    }
    let old = String::from_utf8_lossy(&old_bytes);
    let new = String::from_utf8_lossy(&new_bytes);
    let (lines, added, removed, truncated) = diff_text(&old, &new);
    let rows: Vec<Value> = lines
        .into_iter()
        .map(|line| {
            json!({
                "kind": kind_of(line.sign),
                "text": line.text,
                "old_line": line.old_line,
                "new_line": line.new_line,
            })
        })
        .collect();
    json!({
        "ok": true,
        "existed": meta["existed"].as_bool().unwrap_or(false),
        "added": added,
        "removed": removed,
        "truncated": truncated,
        "binary": false,
        "modified_ms": changed_ms(store, &live_path),
        "lines": rows,
    })
    .to_string()
}

fn drop_snapshot(store: &Path, key: &str) -> usize {
    let mut removed = 0;
    for file in [meta_path(store, key), orig_path(store, key)] {
        if fs::remove_file(file).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 丢掉某个文件的**全部**回合快照（单文件撤销 / 接受之后）。
fn drop_all_for_path(store: &Path, path: &str) -> usize {
    let mut removed = 0;
    for snap in snaps_for(store, path) {
        removed += drop_snapshot(store, &snap.key);
    }
    removed
}

fn accept_in(store: &Path, path: &str) -> String {
    if path.is_empty() {
        let mut removed = 0;
        if let Ok(entries) = fs::read_dir(store) {
            for entry in entries.flatten() {
                if fs::remove_file(entry.path()).is_ok() {
                    removed += 1;
                }
            }
        }
        return json!({ "ok": true, "removed": removed }).to_string();
    }
    json!({ "ok": true, "removed": drop_all_for_path(store, path) }).to_string()
}

fn revert_in(store: &Path, path: &str) -> String {
    if path.is_empty() {
        let mut restored = 0;
        let mut deleted = 0;
        let mut failed = 0;
        let mut seen: Vec<String> = Vec::new();
        // 同一文件有多回合快照时只按**最早**那份还原一次（= 回到会话开头）。
        for snap in all_snaps(store) {
            let p = snap.path().to_string();
            if p.is_empty() || seen.iter().any(|s| s.eq_ignore_ascii_case(&p)) {
                continue;
            }
            seen.push(p.clone());
            let (r, d, fail) = revert_one(store, &p);
            restored += r;
            deleted += d;
            if fail {
                failed += 1;
            }
        }
        return json!({
            "ok": failed == 0,
            "restored": restored,
            "deleted": deleted,
            "failed": failed,
            "error": if failed == 0 { String::new() } else { format!("{failed} 个文件还原失败") },
        })
        .to_string();
    }
    let (restored, deleted, failed) = revert_one(store, path);
    json!({
        "ok": !failed,
        "restored": restored,
        "deleted": deleted,
        "failed": if failed { 1 } else { 0 },
        "error": if failed { "还原失败（见日志）".to_string() } else { String::new() },
    })
    .to_string()
}

/// 返回 (restored, deleted, failed)。用**最早**那份原件，并把该文件所有快照一起丢掉。
fn revert_one(store: &Path, path: &str) -> (usize, usize, bool) {
    let Some(snap) = earliest(store, path) else {
        return (0, 0, true);
    };
    match restore_snap(store, &snap) {
        Ok((restored, deleted)) => {
            let _ = drop_all_for_path(store, path);
            (restored, deleted, false)
        }
        Err(()) => (0, 0, true),
    }
}

/// 把一条快照写回磁盘：原本存在 ⇒ 写回原字节；原本不存在 ⇒ 删掉当前文件。
fn restore_snap(store: &Path, snap: &Snap) -> Result<(usize, usize), ()> {
    let path = snap.path();
    if path.is_empty() {
        return Err(());
    }
    if snap.existed() {
        let Ok(bytes) = fs::read(orig_path(store, &snap.key)) else {
            return Err(());
        };
        if fs::write(path, bytes).is_err() {
            return Err(());
        }
        Ok((1, 0))
    } else {
        if Path::new(path).is_file() && fs::remove_file(path).is_err() {
            return Err(());
        }
        Ok((0, 1))
    }
}

/// 2026-12-06（实测 `[75]` 重试回退 4 个 commit 事故修复）：
/// 检查目标文件是否位于 Git 仓库中且相对 `HEAD` **干净（已提交、无未提交改动）**。
/// 只要文件当前磁盘内容已经进过 `git commit`，重试触发的 `revert_since` 绝不能用陈旧的
/// 提交前 `.orig` 快照把已提交代码覆盖回退。非 Git 目录或未跟踪/有未提交改动的文件返回 `false`。
fn is_committed_clean_in_git(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let mut cur = Some(parent);
    let mut repo_root: Option<&Path> = None;
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            repo_root = Some(dir);
            break;
        }
        cur = dir.parent();
    }
    let Some(root) = repo_root else {
        return false;
    };
    let tracked = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(path)
        .output();
    let Ok(out) = tracked else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["status", "--porcelain", "--"])
        .arg(path)
        .output();
    let Ok(st) = status else {
        return false;
    };
    st.status.success() && st.stdout.is_empty()
}

/// 只还原 `turn >= kept` 的快照（v1 `revertFileSnapshots`）。
///
/// 按回合**倒序**逐条写回：同一文件被多轮改过时，最后落在**回退点那一刻**的内容；
/// 被还原过的那几条快照随即删除，但更早回合的快照保留（那部分改动没被回退）。
/// 若目标文件已在 Git `HEAD` 中提交且工作区干净，则跳过覆盖并清理过期快照，防误回退已提交成果。
fn revert_since_in(store: &Path, kept: u32) -> String {
    let mut doomed: Vec<Snap> = all_snaps(store)
        .into_iter()
        .filter(|snap| snap.turn >= kept)
        .collect();
    doomed.sort_by(|a, b| b.turn.cmp(&a.turn).then_with(|| a.key.cmp(&b.key)));
    let (mut restored, mut deleted, mut failed, mut skipped_committed) = (0usize, 0usize, 0usize, 0usize);
    let mut paths: Vec<String> = Vec::new();
    for snap in doomed {
        let target_path = Path::new(snap.path());
        if target_path.is_file() && is_committed_clean_in_git(target_path) {
            skipped_committed += 1;
            let _ = drop_snapshot(store, &snap.key);
            continue;
        }
        match restore_snap(store, &snap) {
            Ok((r, d)) => {
                restored += r;
                deleted += d;
                let _ = drop_snapshot(store, &snap.key);
                let p = snap.path().to_string();
                if !paths.iter().any(|s| s.eq_ignore_ascii_case(&p)) {
                    paths.push(p);
                }
            }
            Err(()) => failed += 1,
        }
    }
    json!({
        "ok": failed == 0,
        "restored": restored,
        "deleted": deleted,
        "failed": failed,
        "skippedCommitted": skipped_committed,
        "paths": paths,
        "error": if failed == 0 { String::new() } else { format!("{failed} 条快照还原失败") },
    })
    .to_string()
}

// ── 会话隔离（v1 `snapshots.rs` 的 per-session frames）────────────
//
// v1 把快照按会话落成 `ModuleData/history/frames/<session>.json`：切回历史会话时
// 只载入那一份 ⇒ **回退 A 会话不会误改 B 会话动过的文件**。v2 之前全用根目录，
// 两个会话的快照混在一起（同一个 `turn` 号会互相覆盖 / 误还原）。这里按会话分目录，
// 与 v1 的隔离语义对齐；文件格式仍是 v2 自己的 `.meta` + `.orig`（不迁移旧文件）。

/// 会话 id 校验：只允许 `[A-Za-z0-9_-]`、长度 1..=64（会拼进路径，必须挡住 `..`）。
fn safe_session(session: &str) -> Result<&str, String> {
    if session.is_empty() || session.len() > 64 {
        return Err(format!("非法会话 id（长度 {}）", session.len()));
    }
    if !session
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("非法会话 id（只允许字母 / 数字 / _ / -）".into());
    }
    Ok(session)
}

/// 一个会话的快照仓：`<root>/<session>/`；未给会话 ⇒ 老布局（root 本身）。
fn store_for_in(root: &Path, session: &str) -> Result<PathBuf, String> {
    let session = session.trim();
    if session.is_empty() {
        return Ok(root.to_path_buf());
    }
    Ok(root.join(safe_session(session)?))
}

/// 这次要扫的全部仓：给了会话 ⇒ 只有那一个；没给 ⇒ root + 每个会话子目录
/// （沙箱预览窗的「全部应用 / 撤销全部」用这条，与 v1 的全局动作同语义）。
fn stores_for_in(root: &Path, session: &str) -> Result<Vec<PathBuf>, String> {
    let session = session.trim();
    if !session.is_empty() {
        return Ok(vec![store_for_in(root, session)?]);
    }
    let mut stores = vec![root.to_path_buf()];
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stores.push(entry.path());
            }
        }
    }
    Ok(stores)
}

fn store_for(session: &str) -> Result<PathBuf, String> {
    store_for_in(&store_dir(), session)
}

fn stores_for(session: &str) -> Result<Vec<PathBuf>, String> {
    stores_for_in(&store_dir(), session)
}

/// 跨仓挑「最早的那份快照」所在的仓（`diff` / `pending` 未给会话时用）。
fn earliest_store(stores: &[PathBuf], path: &str) -> Option<PathBuf> {
    let mut best: Option<(u32, PathBuf)> = None;
    for store in stores {
        let Some(snap) = earliest(store, path) else {
            continue;
        };
        if best.as_ref().map(|(turn, _)| snap.turn < *turn).unwrap_or(true) {
            best = Some((snap.turn, store.clone()));
        }
    }
    best.map(|(_, store)| store)
}

/// 把多个仓的 `revert` 结果合起来（字段同形相加，`ok` 取与）。
fn merge_reverts(results: &[Value]) -> String {
    let mut restored = 0u64;
    let mut deleted = 0u64;
    let mut failed = 0u64;
    let mut ok = true;
    let mut paths: Vec<Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for value in results {
        restored += value["restored"].as_u64().unwrap_or(0);
        deleted += value["deleted"].as_u64().unwrap_or(0);
        failed += value["failed"].as_u64().unwrap_or(0);
        ok &= value["ok"].as_bool().unwrap_or(false);
        if let Some(list) = value["paths"].as_array() {
            paths.extend(list.iter().cloned());
        }
        let error = value["error"].as_str().unwrap_or("");
        if !error.is_empty() {
            errors.push(error.to_string());
        }
    }
    json!({
        "ok": ok,
        "restored": restored,
        "deleted": deleted,
        "failed": failed,
        "paths": paths,
        "error": errors.join("；"),
    })
    .to_string()
}

/// 把多个仓的 `accept` 结果合起来（`removed` 相加）。
fn merge_accepts(results: &[Value]) -> String {
    let mut removed = 0u64;
    let mut ok = true;
    for value in results {
        removed += value["removed"].as_u64().unwrap_or(0);
        ok &= value["ok"].as_bool().unwrap_or(false);
    }
    json!({ "ok": ok, "removed": removed }).to_string()
}

// ── FFI 入口（lib.rs 包装）──────────────────────────────────────

pub fn snapshot(session: &str, path: &str, turn: u32) -> String {
    let path = path.trim();
    if path.is_empty() {
        return json!({ "ok": false, "error": "路径为空" }).to_string();
    }
    let store = match store_for(session) {
        Ok(store) => store,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    match snapshot_in(&store, path, turn) {
        Ok(()) => json!({ "ok": true }).to_string(),
        Err(e) => json!({ "ok": false, "error": e }).to_string(),
    }
}

pub fn diff(session: &str, path: &str) -> String {
    let path = path.trim();
    let stores = match stores_for(session) {
        Ok(stores) => stores,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    match earliest_store(&stores, path) {
        Some(store) => diff_in(&store, path),
        None => diff_in(&store_dir(), path),
    }
}

/// F3：该文件在**这次会话里最早**那份「改动前原文」（检查点基线）。
///
/// `GET /api/workspace/diff` 在 git HEAD 拿不到基线时用它当第二基线；两边都没有
/// 才判定为新增文件。快照缺失 / 二进制 / 读取失败都返回 `None`。
pub fn earliest_original(session: &str, path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() {
        return None;
    }
    let stores = stores_for(session).ok()?;
    let store = earliest_store(&stores, path)?;
    let snap = earliest(&store, path)?;
    let bytes = fs::read(orig_path(&store, &snap.key)).ok()?;
    String::from_utf8(bytes).ok()
}

pub fn accept(session: &str, path: &str) -> String {
    let path = path.trim();
    let stores = match stores_for(session) {
        Ok(stores) => stores,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    if stores.len() == 1 {
        return accept_in(&stores[0], path);
    }
    let results: Vec<Value> = stores
        .iter()
        .map(|store| {
            serde_json::from_str(&accept_in(store, path)).unwrap_or(Value::Null)
        })
        .collect();
    merge_accepts(&results)
}

pub fn revert(session: &str, path: &str) -> String {
    let path = path.trim();
    let stores = match stores_for(session) {
        Ok(stores) => stores,
        Err(e) => return json!({ "ok": false, "error": e }).to_string(),
    };
    if stores.len() == 1 {
        return revert_in(&stores[0], path);
    }
    let results: Vec<Value> = stores
        .iter()
        .map(|store| {
            serde_json::from_str(&revert_in(store, path)).unwrap_or(Value::Null)
        })
        .collect();
    merge_reverts(&results)
}

/// 回退到第 `kept` 回合：只还原 `turn >= kept` 的快照（v1 回退按钮的文件还原）。
///
/// 给了会话 ⇒ 只看那个会话的快照（**不会误还原别的会话改过的文件**）；
/// 没给 ⇒ 扫全部仓（沙箱预览窗的「撤销全部」）。
pub fn revert_since(session: &str, kept: u32) -> String {
    let stores = match stores_for(session) {
        Ok(stores) => stores,
        Err(e) => return json!({ "ok": false, "error": e, "restored": 0, "deleted": 0,
                                "failed": 0, "paths": [] })
        .to_string(),
    };
    if stores.len() == 1 {
        return revert_since_in(&stores[0], kept);
    }
    let results: Vec<Value> = stores
        .iter()
        .map(|store| {
            serde_json::from_str(&revert_since_in(store, kept)).unwrap_or(Value::Null)
        })
        .collect();
    merge_reverts(&results)
}

pub fn pending(session: &str, path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return json!({ "pending": false, "modified_ms": 0 }).to_string();
    }
    let stores = match stores_for(session) {
        Ok(stores) => stores,
        Err(e) => {
            return json!({ "pending": false, "modified_ms": 0, "error": e }).to_string()
        }
    };
    match earliest_store(&stores, path) {
        Some(store) => json!({
            "pending": true,
            "modified_ms": changed_ms(&store, path),
        })
        .to_string(),
        None => json!({ "pending": false, "modified_ms": 0 }).to_string(),
    }
}

/// 清掉已不存在会话的快照目录（v1 `prune_frames(keep)`）。
///
/// 删会话是用户动作，不该把用户文件副本留在盘上；`keep` = 当前仍有会话的 id 列表。
pub fn prune(keep: &[String]) -> String {
    prune_in(&store_dir(), keep)
}

fn prune_in(root: &Path, keep: &[String]) -> String {
    let mut removed = 0usize;
    let Ok(entries) = fs::read_dir(root) else {
        return json!({ "ok": true, "removed": 0 }).to_string();
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if keep.iter().any(|id| id == &name) {
            continue;
        }
        if fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    json!({ "ok": true, "removed": removed }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_store() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("lunac-change-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn snapshot_diff_and_revert_roundtrip() {
        let store = temp_store();
        let file = store.join("a.txt");
        fs::write(&file, "one\ntwo\nthree\n").unwrap();
        let path = file.to_string_lossy().to_string();

        snapshot_in(&store, &path, 1).unwrap();
        // 同一回合再采一次不新增；下一回合会另存一份（改前内容）。
        fs::write(&file, "one\nTWO\nthree\nfour\n").unwrap();
        snapshot_in(&store, &path, 1).unwrap();
        snapshot_in(&store, &path, 2).unwrap();
        assert_eq!(snaps_for(&store, &path).len(), 2);

        let diff: Value = serde_json::from_str(&diff_in(&store, &path)).unwrap();
        assert_eq!(diff["ok"], true);
        assert_eq!(diff["added"], 2, "TWO + four");
        assert_eq!(diff["removed"], 1, "two");
        assert!(
            diff["modified_ms"].as_u64().unwrap() > 0,
            "改动文件必须带 mtime（按最近修改排序用）"
        );
        let rows = diff["lines"].as_array().unwrap();
        assert!(rows.iter().any(|r| r["kind"] == "del" && r["text"] == "two"));
        assert!(rows.iter().any(|r| r["kind"] == "add" && r["text"] == "four"));
        assert!(
            rows.iter().any(|r| r["kind"] == "del"
                && r["text"] == "two"
                && r["old_line"] == 2
                && r["new_line"].is_null()),
            "删除行必须带旧侧行号、新侧为 null"
        );
        assert!(
            rows.iter().any(|r| r["kind"] == "add"
                && r["text"] == "four"
                && r["new_line"] == 4
                && r["old_line"].is_null()),
            "新增行必须带新侧行号、旧侧为 null"
        );

        let reverted: Value = serde_json::from_str(&revert_in(&store, &path)).unwrap();
        assert_eq!(reverted["ok"], true);
        assert_eq!(reverted["restored"], 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\ntwo\nthree\n");
        assert!(snaps_for(&store, &path).is_empty());

        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn revert_since_restores_only_the_discarded_turns() {
        let store = temp_store();
        let file = store.join("layer.txt");
        let path = file.to_string_lossy().to_string();
        // 逐回合改同一个文件：每回合采一份「改前内容」。
        for (turn, text) in [(1, "v1\n"), (2, "v2\n"), (3, "v3\n")] {
            fs::write(&file, text).unwrap();
            snapshot_in(&store, &path, turn).unwrap();
        }
        fs::write(&file, "v4\n").unwrap();

        // 回退到第 2 回合之前 ⇒ 依次还原 turn3 / turn2 的原件，落在 v2。
        let result: Value = serde_json::from_str(&revert_since_in(&store, 2)).unwrap();
        assert_eq!(result["ok"], true);
        assert!(result["paths"].as_array().unwrap().len() == 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "v2\n");
        // 被还原的那两回合快照已丢弃，更早的 turn1 仍在（那部分改动没被回退）。
        let left = snaps_for(&store, &path);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].turn, 1);

        // 再整文件撤销 ⇒ 回到会话开头 v1。
        let reverted: Value = serde_json::from_str(&revert_in(&store, &path)).unwrap();
        assert_eq!(reverted["restored"], 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "v1\n");
        assert!(snaps_for(&store, &path).is_empty());

        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn created_file_is_deleted_on_revert() {
        let store = temp_store();
        let file = store.join("new.txt");
        let path = file.to_string_lossy().to_string();
        snapshot_in(&store, &path, 1).unwrap();
        fs::write(&file, "hello\n").unwrap();

        let diff: Value = serde_json::from_str(&diff_in(&store, &path)).unwrap();
        assert_eq!(diff["existed"], false);
        assert_eq!(diff["added"], 1);

        let reverted: Value = serde_json::from_str(&revert_in(&store, &path)).unwrap();
        assert_eq!(reverted["deleted"], 1);
        assert!(!file.exists());

        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn accept_drops_snapshot_without_touching_the_file() {
        let store = temp_store();
        let file = store.join("b.txt");
        fs::write(&file, "old\n").unwrap();
        let path = file.to_string_lossy().to_string();
        snapshot_in(&store, &path, 1).unwrap();
        fs::write(&file, "mid\n").unwrap();
        snapshot_in(&store, &path, 2).unwrap();
        fs::write(&file, "new\n").unwrap();

        let accepted: Value = serde_json::from_str(&accept_in(&store, &path)).unwrap();
        assert_eq!(accepted["removed"], 4, "两份快照各 2 个文件");
        assert!(snaps_for(&store, &path).is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");

        let _ = fs::remove_dir_all(&store);
    }

    /// Myers 的随机回归：小文件上 diff 必须能重建两侧，编辑数必须等于 LCS 最小距离，
    /// 且每个 diff 行的行号必须严格自增、指向正确的文本。
    #[test]
    fn myers_matches_lcs_on_random_small_inputs() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = |upper: usize| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((seed >> 33) as usize) % upper.max(1)
        };
        for _ in 0..120 {
            let n = next(12);
            let m = next(12);
            let a: Vec<String> = (0..n).map(|_| format!("l{}", next(5))).collect();
            let b: Vec<String> = (0..m).map(|_| format!("l{}", next(5))).collect();
            let old = a.join("\n");
            let new = b.join("\n");
            let (lines, added, removed, truncated) = diff_text(&old, &new);
            assert!(!truncated, "小文件不该截断");

            // 最小编辑距离 = n + m - 2·LCS。
            let mut lcs = vec![0usize; (n + 1) * (m + 1)];
            for i in (0..n).rev() {
                for j in (0..m).rev() {
                    lcs[i * (m + 1) + j] = if a[i] == b[j] {
                        lcs[(i + 1) * (m + 1) + j + 1] + 1
                    } else {
                        lcs[(i + 1) * (m + 1) + j].max(lcs[i * (m + 1) + j + 1])
                    };
                }
            }
            let minimal = n + m - 2 * lcs[0];
            assert_eq!(added + removed, minimal, "diff 必须最小：a={a:?} b={b:?}");

            // 逐行重建两侧，并核对行号 / 文本。
            let (mut old_side, mut new_side) = (Vec::new(), Vec::new());
            let (mut old_no, mut new_no) = (0usize, 0usize);
            for line in &lines {
                match line.sign {
                    ' ' => {
                        assert_eq!(line.old_line, Some(old_no as u32 + 1));
                        assert_eq!(line.new_line, Some(new_no as u32 + 1));
                        assert_eq!(a[old_no], line.text);
                        assert_eq!(b[new_no], line.text);
                        old_side.push(line.text.clone());
                        new_side.push(line.text.clone());
                        old_no += 1;
                        new_no += 1;
                    }
                    '-' => {
                        assert_eq!(line.old_line, Some(old_no as u32 + 1));
                        assert_eq!(line.new_line, None);
                        assert_eq!(a[old_no], line.text);
                        old_side.push(line.text.clone());
                        old_no += 1;
                    }
                    '+' => {
                        assert_eq!(line.old_line, None);
                        assert_eq!(line.new_line, Some(new_no as u32 + 1));
                        assert_eq!(b[new_no], line.text);
                        new_side.push(line.text.clone());
                        new_no += 1;
                    }
                    other => panic!("未知 diff 符号 {other:?}"),
                }
            }
            assert_eq!(old_side, a, "旧侧必须能完整重建");
            assert_eq!(new_side, b, "新侧必须能完整重建");
            assert_eq!(old_no, n);
            assert_eq!(new_no, m);
        }
    }

    #[test]
    fn unknown_file_has_no_snapshot() {
        let store = temp_store();
        let diff: Value = serde_json::from_str(&diff_in(&store, "C:\\nope\\x.txt")).unwrap();
        assert_eq!(diff["ok"], false);
        let _ = fs::remove_dir_all(&store);
    }

    #[test]
    fn line_diff_handles_prefix_and_suffix() {
        let (lines, added, removed, truncated) = diff_text("a\nb\nc\n", "a\nB\nc\n");
        assert_eq!((added, removed, truncated), (1, 1, false));
        let text: Vec<String> = lines.iter().map(|line| line.text.clone()).collect();
        assert_eq!(text, vec!["a", "b", "B", "c"]);
        let numbers: Vec<(Option<u32>, Option<u32>)> =
            lines.iter().map(|line| (line.old_line, line.new_line)).collect();
        assert_eq!(
            numbers,
            vec![
                (Some(1), Some(1)),
                (Some(2), None),
                (None, Some(2)),
                (Some(3), Some(3)),
            ]
        );
    }

    /// CMD-072：3,000 行文件里两处单行改动，Myers 必须报最小 diff（4 行，不是 2,400 行）。
    #[test]
    fn myers_reports_minimal_diff_for_a_large_file() {
        let mut old = String::new();
        for index in 1..=3000 {
            old.push_str(&format!("line {index}\n"));
        }
        let new = old
            .replace("line 100\n", "line 100 edited\n")
            .replace("line 2500\n", "line 2500 edited\n");

        let (lines, added, removed, truncated) = diff_text(&old, &new);
        assert_eq!((added, removed, truncated), (2, 2, false));
        assert_eq!(lines.len(), 3002, "3,000 行 + 2 删 + 2 增");

        let hunks: Vec<&DiffLine> = lines
            .iter()
            .filter(|line| line.sign != ' ')
            .collect();
        assert_eq!(hunks.len(), 4);
        let deletes: Vec<&&DiffLine> = hunks.iter().filter(|line| line.sign == '-').collect();
        let adds: Vec<&&DiffLine> = hunks.iter().filter(|line| line.sign == '+').collect();
        assert_eq!(deletes.len(), 2);
        assert_eq!(adds.len(), 2);
        assert_eq!(
            deletes.iter().map(|line| line.old_line).collect::<Vec<_>>(),
            vec![Some(100), Some(2500)],
            "删除行必须精确对齐旧侧行号"
        );
        assert!(deletes.iter().all(|line| line.new_line.is_none()));
        assert_eq!(
            adds.iter().map(|line| line.new_line).collect::<Vec<_>>(),
            vec![Some(100), Some(2500)],
            "新增行必须精确对齐新侧行号"
        );
        assert!(adds.iter().all(|line| line.old_line.is_none()));

        // 未改动的行两侧行号一致（没有整体错位）。
        let first_after = lines
            .iter()
            .find(|line| line.sign == ' ' && line.old_line == Some(101))
            .expect("第 101 行必须作为未改动行出现");
        assert_eq!(first_after.new_line, Some(101));
        let last = lines.last().expect("至少有 3,000 行");
        assert_eq!((last.old_line, last.new_line), (Some(3000), Some(3000)));
        assert_eq!(last.text, "line 3000");
    }

    /// v1 `snapshots.rs` 的 per-session 隔离：每个会话一个仓，互相看不到。
    #[test]
    fn session_stores_are_separate_and_validated() {
        let root = temp_store();
        let a = store_for_in(&root, "sess-1").unwrap();
        let b = store_for_in(&root, "sess-2").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(&root) && b.starts_with(&root));
        // 未给会话 ⇒ 老布局（root 本身）。
        assert_eq!(store_for_in(&root, "  ").unwrap(), root);
        // 会拼进路径的 id 必须挡住 `..` / 分隔符。
        assert!(store_for_in(&root, "../evil").is_err());
        assert!(store_for_in(&root, "a\\b").is_err());
        assert!(store_for_in(&root, &"x".repeat(65)).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// 回退只看**本会话**的快照：另一个会话改过的同号回合文件不受影响。
    #[test]
    fn revert_since_only_touches_the_given_session() {
        let root = temp_store();
        let store_a = store_for_in(&root, "sess-a").unwrap();
        let store_b = store_for_in(&root, "sess-b").unwrap();
        let file_a = root.join("a.txt");
        let file_b = root.join("b.txt");
        fs::write(&file_a, "a-original\n").unwrap();
        fs::write(&file_b, "b-original\n").unwrap();
        let path_a = file_a.to_string_lossy().to_string();
        let path_b = file_b.to_string_lossy().to_string();
        snapshot_in(&store_a, &path_a, 2).unwrap();
        snapshot_in(&store_b, &path_b, 2).unwrap();
        fs::write(&file_a, "a-changed\n").unwrap();
        fs::write(&file_b, "b-changed\n").unwrap();

        // 在 A 会话回退到第 2 回合：只还原 a.txt。
        let result: Value = serde_json::from_str(&revert_since_in(&store_a, 2)).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(fs::read_to_string(&file_a).unwrap(), "a-original\n");
        assert_eq!(
            fs::read_to_string(&file_b).unwrap(),
            "b-changed\n",
            "B 会话的改动不该被 A 的回退还原"
        );
        // B 的快照仍在（下次切回 B 还能回退）。
        assert_eq!(snaps_for(&store_b, &path_b).len(), 1);
        let _ = fs::remove_dir_all(&root);
    }

    /// 删会话时把它的快照目录一起清掉（v1 `prune_frames`）。
    #[test]
    fn prune_drops_frames_of_deleted_sessions_only() {
        let root = temp_store();
        let keep = store_for_in(&root, "sess-keep").unwrap();
        let gone = store_for_in(&root, "sess-gone").unwrap();
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&gone).unwrap();
        fs::write(gone.join("x.meta"), "{}").unwrap();

        let result: Value = serde_json::from_str(&prune_in(
            &root,
            &["sess-keep".to_string()],
        ))
        .unwrap();
        assert_eq!(result["removed"], 1);
        assert!(keep.exists(), "还在的会话不能被删");
        assert!(!gone.exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// 同一个文件用三种写法（工作区相对 / Windows 反斜杠 / 绝对路径）访问，必须命中同一份快照。
    ///
    /// CMD-130A 的实测症状：AI 明明改过 `harness.rs`，Preview 却报「没有改动快照」——
    /// 因为快照是按绝对路径采的，而 Preview 查的是工作区相对路径。
    #[test]
    fn snapshot_lookup_matches_alternate_path_spellings() {
        let store = temp_store();
        let dir = store.join("core-agent").join("src");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("harness.rs");
        fs::write(&file, "fn a() {}\n").unwrap();

        let absolute = file.to_string_lossy().to_string();
        snapshot_in(&store, &absolute, 1).unwrap();
        fs::write(&file, "fn a() {}\nfn b() {}\n").unwrap();

        for spelling in [
            "core-agent/src/harness.rs",
            "core-agent\\src\\harness.rs",
            "CORE-AGENT/SRC/harness.rs",
        ] {
            let diff: Value = serde_json::from_str(&diff_in(&store, spelling)).unwrap();
            assert_eq!(
                diff["ok"], true,
                "{spelling} 必须命中同一份快照，实际：{diff}"
            );
            assert_eq!(diff["added"], 1, "{spelling}");
        }

        // 后缀相同但不是同一个文件：不能误命中（必须落在分隔符边界上）。
        let diff: Value = serde_json::from_str(&diff_in(&store, "other/harness.rs")).unwrap();
        assert_eq!(diff["ok"], false);
        assert_eq!(diff["code"], "no_snapshot");
        assert_eq!(diff["error"], "暂无本次会话改动快照");

        let _ = fs::remove_dir_all(&store);
    }

    /// 2026-12-05 一手实测回归（`[75]` 点击重试回退 4 个 git commit 事故）：
    /// 文件在快照之后已经被 `git commit` 且工作区相对 HEAD 干净时，
    /// `revert_since_in` 绝不能用陈旧的 `.orig` 快照把已提交内容覆盖回退；
    /// 同时未提交的脏文件必须照常正常还原。
    #[test]
    fn revert_since_skips_committed_clean_git_files_preventing_commit_wipe() {
        let root = temp_store();
        let repo = root.join("repo");
        let store = root.join("snaps");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&store).unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .expect("git must be available");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        git(&["init"]);
        git(&["config", "user.email", "test@lunac.local"]);
        git(&["config", "user.name", "Lunac Test"]);

        let file_committed = repo.join("committed.txt");
        let file_dirty = repo.join("dirty.txt");
        fs::write(&file_committed, "v1\n").unwrap();
        fs::write(&file_dirty, "orig-dirty\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-m", "initial"]);

        // 回合 2 采快照（记录提交前的内容）
        snapshot_in(&store, &file_committed.to_string_lossy(), 2).unwrap();
        snapshot_in(&store, &file_dirty.to_string_lossy(), 2).unwrap();

        // 模拟 agent 改完两个文件，且把 committed.txt 正式 commit 了；dirty.txt 仍是未提交改动
        fs::write(&file_committed, "v2-committed\n").unwrap();
        git(&["add", "committed.txt"]);
        git(&["commit", "-m", "feat: commit work"]);
        fs::write(&file_dirty, "uncommitted-edit\n").unwrap();

        // 模拟用户点重试触发 revert_since(kept = 2)
        let res: Value = serde_json::from_str(&revert_since_in(&store, 2)).unwrap();
        assert_eq!(res["ok"], true, "res={res}");
        assert_eq!(res["skippedCommitted"], 1, "已提交文件必须被跳过保护：{res}");
        assert_eq!(res["restored"], 1, "未提交脏文件必须照常回滚：{res}");

        assert_eq!(
            fs::read_to_string(&file_committed).unwrap(),
            "v2-committed\n",
            "已提交到 Git HEAD 的成果绝不能被重试快照覆盖！"
        );
        assert_eq!(
            fs::read_to_string(&file_dirty).unwrap(),
            "orig-dirty\n",
            "未提交的脏改动仍应被安全回滚"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
