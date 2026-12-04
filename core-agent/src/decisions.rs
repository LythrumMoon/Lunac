// core-agent/src/decisions.rs
// 本地决策账本（S1 首个切片，2026-10-15）—— 给「本地只读预筛」留痕。
//
// 为什么单独落一份、不进 `chat.db`：本地判定是**旁路**产物，不是「用户↔助手」的对话真相。
// 混进会话消息会污染回放 / 摘要 / 用量统计（docs/forbidden.md §禁用 61 明令禁止）。故本
// 模块按 `conclusions.rs` 的同一套落点推导，写到自己的一份追加式 JSONL 里：一份三用 ——
// 审计、评测集真值来源、将来的微调数据源（见 archive/agent-feature-backlog.md §4.1.7）。
//
// 落点：`<exe 根>\temp\decisions\<scope>.jsonl`（**按 scope 分家**，与 `temp\conclusions` 同源，
// 都从 `log::log_dir()` 的父目录派生 —— 不另写一套路径推导，见 docs/code-standards.md §规范 2）。
//
// 三条硬纪律：
//   · **只存哈希不存原文**：输入用 `log::hash64` 留指纹，账本里没有用户原文；
//   · **落盘前一律过 `log::mask_secrets`**：连哈希行也过一遍，绝不成为新的凭据面；
//   · **失败只 warn、绝不影响主流程**：建目录 / 打开 / 写入任一步失败都只是丢一条留痕，
//     绝不能把「记账」做成「拦路」（照 `conclusions::append` 的纪律）。

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::log;
use crate::tools::MemoryScope;

/// 一条决策留痕（JSONL 的一行）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecideRecord {
    /// epoch 秒。
    pub ts: i64,
    /// 决策类型：`prescreen-review`（每 K 轮：值不值得派后台复盘）/ `compact-prescreen`（压缩事件）。
    pub kind: String,
    /// 判定输入的 FNV-1a 64 位哈希（16 位十六进制）—— **只存哈希，不存原文**。
    pub input_hash: String,
    /// 判定结果：`run` / `skip`。
    pub verdict: String,
    /// 本次判定耗时（毫秒）。
    pub latency_ms: u64,
    /// 出判定的本地模型名（启发式桩为 `heuristic`）。
    pub model: String,
    /// 机器可读的原因码。
    pub reason: String,
    /// 是否走了 fail-open 后备路径（后端故障）。
    pub fallback: bool,
    /// 作用域（`global` / `pet`）—— 冗余一份便于人工排查（文件本身已按 scope 分家）。
    pub scope: String,
    /// 写入时的第几次用户提问（0 = 手动压缩等无提问号场景）。
    pub turn: u64,
    /// 会话标识（复用 agent 既有的 `session_id()`）。
    pub session_id: String,
    /// **记忆候选抽取**（`kind = "memory-candidates"`）的候选**条数**；其余 kind 为 `None`。
    ///
    /// `skip_serializing_if` ⇒ 其余 kind 的账本行**逐字节不变**（向后兼容）；`serde(default)`
    /// ⇒ 老行（没有本字段）仍能被 [`load`] 读出（语义不变）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_count: Option<u32>,
    /// 各候选的**可追溯引用**（**只存 hash 与长度，绝不含原文**）。见 [`CandidateRef`]。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<CandidateRef>>,
    /// **安全预筛**（`kind = "safety-prescreen"`）被评估的**工具名**；其余 kind 为 `None`。
    ///
    /// 只记工具名（如 `Cmd` / `PowerShell` / `Write`），**不记命令或文件内容** —— 原文只用于
    /// 当次判定，账本里只有输入哈希。`skip_serializing_if` ⇒ 其余 kind 的账本行**逐字节不变**。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

/// 单条记忆候选在账本里的**可追溯引用**：只有**指纹与长度**，**没有原文**。
///
/// 为什么这样存（见 `docs/forbidden.md` §禁用 61 与 `memory_candidates.rs` 的隐私边界）：
/// 候选是**对用户内容的抽取**，原文不该进账本（账本是旁路留痕，不是对话真相源）。留 hash 供
/// 去重 / 关联，留 `len` 供体量核对；事实原文仍在 `chat.db` / history 里，靠账本行的
/// `turn` / `session_id` / `input_hash` **回查**。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CandidateRef {
    /// 候选事实文本的 FNV-1a 64 位哈希（16 位十六进制）。
    pub hash: String,
    /// 候选事实的字符长度。
    pub len: u32,
}

// ── 落点与 I/O ───────────────────────────────────────────────────

/// 账本目录：`<exe 根>\temp\decisions`。
///
/// **复用 `conclusions::default_dir()` 的同一套推导**（它 = `log::log_dir()` 的父目录下
/// `conclusions`）；这里只把末段换成 `decisions`，不再自己拼一遍 `log_dir()`。
pub fn default_dir() -> PathBuf {
    crate::conclusions::default_dir()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
        .join("decisions")
}

/// 某一作用域的账本文件路径（按 scope 分家）。
pub fn path_for(dir: &Path, scope: MemoryScope) -> PathBuf {
    dir.join(format!("{}.jsonl", scope.as_str()))
}

/// 账本写入的**进程级串行闸**。
///
/// 安全预筛（`safety_prescreen`）在**后台线程**写账本，其余切片在主循环写 ⇒ 若并发，
/// 「一行内容 + 换行」这两次 `write_all` 会交错，产出坏行。锁只围着一次追加，代价可忽略；
/// 单线程调用点的行为逐字节不变。
static APPEND_LOCK: Mutex<()> = Mutex::new(());

/// 追加写入一条留痕（append-only JSONL）。失败只 warn、绝不影响主流程。
///
/// 日志只记**类型与判定**，**不记输入原文**（原文本来就没进账本，只有哈希）。
pub fn append(dir: &Path, scope: MemoryScope, rec: &DecideRecord) {
    let _serial = APPEND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let line = match serde_json::to_string(rec) {
        Ok(l) => l,
        Err(e) => {
            log::warn(format!("决策账本序列化失败（已跳过）：{e}"));
            return;
        }
    };
    // 落盘前统一脱敏：哈希行理论上不含凭据，但 `model` / `reason` 等字段来自环境或模型，
    // 一律过一遍 `mask_secrets`，让账本**永不**成为新的凭据面（docs/forbidden.md §禁用 6）。
    let masked = log::mask_secrets(&line);
    if let Err(e) = std::fs::create_dir_all(dir) {
        log::warn(format!("决策账本建目录失败（{}）：{e}", dir.display()));
        return;
    }
    let path = path_for(dir, scope);
    // 一行内容 + 换行**一次写完**（CMD-046）：多进程 / 多线程同时追加时，
    // 分两次 `write_all` 会让别人插在中间，产出「半行 + 半行」的坏行。
    let mut line_with_newline = masked;
    line_with_newline.push('\n');
    match OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => {
            if let Err(e) = f.write_all(line_with_newline.as_bytes()).and_then(|_| f.flush()) {
                log::warn(format!("决策账本写入失败（{}）：{e}", path.display()));
            }
        }
        Err(e) => log::warn(format!("决策账本打开失败（{}）：{e}", path.display())),
    }
}

/// 读取某一作用域的全部留痕（坏行跳过 —— 账本是锦上添花，读不出就当没有，绝不阻断主流程）。
///
/// 仅供**测试 / 验收**读取（生产只追加、不回读）：故 `#[cfg(test)]`（真实反映它只在测试里被
/// 用到；这不是 `allow(dead_code)` 豁免，而是「本函数不编进发布二进制」）。
#[cfg(test)]
pub fn load(dir: &Path, scope: MemoryScope) -> Vec<DecideRecord> {
    let path = path_for(dir, scope);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut out: Vec<DecideRecord> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Ok(rec) = serde_json::from_str::<DecideRecord>(line) {
            out.push(rec);
        }
    }
    out
}

/// 记录条数（供验收精确计数用；坏行不计）。同 [`load`]：仅测试 / 验收用。
#[cfg(test)]
pub fn count(dir: &Path, scope: MemoryScope) -> usize {
    load(dir, scope).len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(ts: i64, verdict: &str) -> DecideRecord {
        DecideRecord {
            ts,
            kind: "prescreen-review".into(),
            input_hash: format!("{:016x}", log::hash64("样例输入")),
            verdict: verdict.into(),
            latency_ms: 12,
            model: "local".into(),
            reason: "model-run".into(),
            fallback: false,
            scope: MemoryScope::Global.as_str().into(),
            turn: 5,
            session_id: "sess-1".into(),
            candidate_count: None,
            candidates: None,
            tool: None,
        }
    }

    /// 一条**记忆候选抽取**留痕（`kind = memory-candidates`）。
    fn cand_rec(ts: i64, facts: &[&str]) -> DecideRecord {
        let mut r = rec(ts, "ok");
        r.kind = "memory-candidates".into();
        r.reason = "ok".into();
        r.candidate_count = Some(facts.len() as u32);
        r.candidates = Some(
            facts
                .iter()
                .map(|f| CandidateRef {
                    hash: format!("{:016x}", log::hash64(f)),
                    len: f.chars().count() as u32,
                })
                .collect(),
        );
        r
    }

    /// 追加 + 读取 + 精确计数：三条写进去，`count` 必须是 3（验收靠它精确断言）。
    #[test]
    fn append_is_reloadable_and_count_is_exact() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for ts in [1, 2, 3] {
            append(&dir, MemoryScope::Global, &rec(ts, "run"));
        }
        let loaded = load(&dir, MemoryScope::Global);
        assert_eq!(loaded.len(), 3);
        assert_eq!(count(&dir, MemoryScope::Global), 3);
        assert_eq!(loaded[0], rec(1, "run"));
        // 按 scope 分家：global 那份不掺 pet。
        assert!(load(&dir, MemoryScope::Pet).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 坏行跳过：手工塞一行非法 JSON，读取不 panic、只跳过它。
    #[test]
    fn load_skips_corrupt_lines() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = path_for(&dir, MemoryScope::Global);
        let good = serde_json::to_string(&rec(7, "skip")).unwrap();
        std::fs::write(&path, format!("{good}\n{{ 这不是 JSON\n\n")).unwrap();
        let loaded = load(&dir, MemoryScope::Global);
        assert_eq!(loaded.len(), 1, "坏行必须被跳过，好行仍可读");
        assert_eq!(loaded[0].ts, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 落盘前过脱敏：喂含 `sk-...` 的输入，账本里**只有哈希**、绝无明文凭据。
    #[test]
    fn secrets_never_reach_the_ledger() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-mask-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let secret = "帮我看下 sk-live-99887766 这个 key";
        let mut r = rec(1, "run");
        r.input_hash = format!("{:016x}", log::hash64(secret));
        // 即便把原文误塞进 reason（模拟脏数据），append 也必须把它抹掉。
        r.reason = format!("raw={secret}");
        append(&dir, MemoryScope::Global, &r);
        let blob = std::fs::read_to_string(path_for(&dir, MemoryScope::Global)).unwrap();
        assert!(!blob.contains("99887766"), "凭据不得落进账本：{blob}");
        assert!(blob.contains(&format!("{:016x}", log::hash64(secret))), "哈希应在");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 写盘失败（把目录指到一个已存在的**文件**上）只 warn、不 panic、不阻断。
    #[test]
    fn write_failure_is_non_fatal() {
        let file = std::env::temp_dir().join(format!("lunac-dec-file-{}", std::process::id()));
        std::fs::write(&file, b"not a dir").unwrap();
        // 目录 = 该文件 ⇒ create_dir_all 必失败；此处只要不 panic 即可。
        append(&file, MemoryScope::Global, &rec(1, "run"));
        assert_eq!(count(&file, MemoryScope::Global), 0);
        let _ = std::fs::remove_file(&file);
    }

    /// **向后兼容 ①**：老格式行（**没有** `candidate_count` / `candidates` 两个新字段）仍能 `load`。
    #[test]
    fn legacy_lines_without_new_fields_still_load() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 手写一条「改造前」的行（字段名与顺序同旧版，无新字段）。
        let legacy = r#"{"ts":42,"kind":"prescreen-review","input_hash":"0000000000000001","verdict":"run","latency_ms":9,"model":"local","reason":"model-run","fallback":false,"scope":"global","turn":3,"session_id":"sess-old"}"#;
        std::fs::write(path_for(&dir, MemoryScope::Global), format!("{legacy}\n")).unwrap();
        let loaded = load(&dir, MemoryScope::Global);
        assert_eq!(loaded.len(), 1, "老行必须仍可读出");
        assert_eq!(loaded[0].ts, 42);
        assert_eq!(loaded[0].verdict, "run");
        assert_eq!(loaded[0].candidate_count, None, "老行新字段缺省为 None");
        assert_eq!(loaded[0].candidates, None);
        assert_eq!(loaded[0].tool, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **向后兼容 ③**：安全预筛行只带工具名，**不带命令 / 文件内容**。
    #[test]
    fn safety_line_carries_tool_name_but_no_plaintext() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-safety-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut r = rec(9, "high");
        r.kind = "safety-prescreen".into();
        r.tool = Some("PowerShell".into());
        r.reason = "model-high".into();
        append(&dir, MemoryScope::Global, &r);
        let blob = std::fs::read_to_string(path_for(&dir, MemoryScope::Global)).unwrap();
        assert!(blob.contains("\"tool\":\"PowerShell\""), "工具名应在账本里：{blob}");
        assert!(blob.contains("\"verdict\":\"high\""));
        // 非该 kind 的行不带 tool 字段（逐字节不变的保证）。
        assert!(!serde_json::to_string(&rec(1, "run")).unwrap().contains("\"tool\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **并发写入**：安全预筛在后台线程写、主循环也写 ⇒ 行不得交错（每条都能被解析）。
    #[test]
    fn concurrent_appends_produce_well_formed_lines() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-conc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut handles = Vec::new();
        for t in 0..4 {
            let d = dir.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..25 {
                    append(&d, MemoryScope::Global, &rec((t * 100 + i) as i64, "run"));
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(count(&dir, MemoryScope::Global), 100, "100 条并发写入必须全部可解析");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **向后兼容 ②**：非「记忆候选」kind 的行**逐字节不变**（新字段为 `None` 时被跳过、不落盘）。
    #[test]
    fn legacy_kind_serialization_is_byte_identical() {
        let line = serde_json::to_string(&rec(7, "skip")).unwrap();
        assert!(!line.contains("candidate_count"), "新字段不得出现在老 kind 的行里：{line}");
        assert!(!line.contains("candidates"), "新字段不得出现在老 kind 的行里：{line}");
    }

    /// 记忆候选行：条数与各候选的 hash + 长度往返一致；**原文不进账本**（只落 hash）。
    #[test]
    fn candidate_line_round_trips_without_plaintext() {
        let dir = std::env::temp_dir().join(format!("lunac-dec-cand-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let secret_ish = "用户偏好 4 空格缩进不用 Tab";
        let r = cand_rec(3, &[secret_ish]);
        append(&dir, MemoryScope::Global, &r);
        let blob = std::fs::read_to_string(path_for(&dir, MemoryScope::Global)).unwrap();
        assert!(blob.contains("candidate_count"), "候选行应含条数");
        assert!(!blob.contains("Tab"), "候选**原文绝不能**落进账本：{blob}");
        assert!(blob.contains(&format!("{:016x}", log::hash64(secret_ish))), "候选 hash 应在");
        let loaded = load(&dir, MemoryScope::Global);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].candidate_count, Some(1));
        assert_eq!(loaded[0].candidates.as_ref().unwrap()[0].len, secret_ish.chars().count() as u32);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
