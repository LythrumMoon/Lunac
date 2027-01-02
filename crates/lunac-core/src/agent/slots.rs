//! 槽位状态：`AgentState` / `AgentSlot`、槽位归一化与事件队列。

use std::collections::VecDeque;
use std::process::{Child, ChildStdin};
use std::sync::{Condvar, Mutex, OnceLock};

use super::*;

/// stdin 的独占所有权（P1-17）。
///
/// 为什么要从状态锁里拆出来：`writeln!` + `flush()` 是一次**写管道**的系统调用。
/// 管道满了（agent 正在跑一条重工具、暂时不读 stdin）时它会阻塞，而旧实现是
/// **握着整把状态锁**阻塞的 —— 那一刻 Darwin/Flutter 侧的 `lunac_agent_poll`
/// （每几十毫秒一次）全部卡在 `state().lock()` 上，界面表现为「整个应用顿住」。
///
/// 现在这条管道有自己的锁：拿它 → 取走所有权 → **立刻放锁 → 才写**。
/// 状态锁只在「换掉 stdin 所有权」的那一瞬间被持有。
pub(crate) struct AgentState {
    pub(crate) child: Option<Child>,
    pub(crate) job: Option<crate::child_job::Job>,
    pub(crate) events: VecDeque<String>,
    /// 有界单调序列号事件日志（支持 WebSocket 断连 / 窗口隐藏重连后按 `after_seq` 断点续传，
    /// 绝不因单队列破坏性 pop 丢失事件）。
    pub(crate) event_log: VecDeque<(u64, String)>,
    pub(crate) next_seq: u64,
    pub(crate) last_observed_seq: u64,
    /// 会话代次：每次 start / stop 都 +1。stdout 读线程只在代次仍匹配时入队，
    /// 于是「上一轮残留的读线程」不会把尾巴事件塞进新会话。
    pub(crate) generation: u64,
}

impl AgentState {
    pub(crate) fn new() -> AgentState {
        AgentState {
            child: None,
            job: None,
            events: VecDeque::new(),
            event_log: VecDeque::new(),
            next_seq: 1,
            last_observed_seq: 0,
            generation: 0,
        }
    }
}

// ── 多槽位（CMD-046：main / pet / side）─────────────────────────────
//
// 单进程单会话的老实现把「启动锁 / 状态 / stdin」各自做成一个全局单例，于是
// 桌宠聊天、侧对话与主对话只能抢同一条管道（事件互相偷、history 互相污染）。
// 现在按**槽位名**分成独立的 `AgentSlot`：每个槽一套锁 + 一套状态 + 一条 stdin，
// 槽之间没有任何共享状态，可以并行跑各自的 agent.exe。
//
// 兼容性：所有老入口（`start` / `stop` / `running` / `send` / `poll`）就是
// `"main"` 槽的薄封装，行为逐字节不变。

pub const SLOT_MAIN: &str = "main";
pub const SLOT_PET: &str = "pet";
pub const SLOT_SIDE: &str = "side";

/// 一个槽位的全部可变状态（锁粒度互不重叠：写管道时不握状态锁）。
pub struct AgentSlot {
    /// 槽位名（已归一化）。
    pub name: String,
    /// 启动/停止的互斥（P1-17 双启动竞态）：把「判活 + spawn + 落状态」整段串起来，
    /// 否则两个线程同时看到「没在跑」就会各 spawn 一个，留下谁都不管的野进程。
    pub(crate) start_lock: Mutex<()>,
    /// stdin 的独占所有权。
    pub(crate) input: Mutex<Option<ChildStdin>>,
    pub(crate) state: Mutex<AgentState>,
    /// 有新事件入队或槽位停止/关闭时唤醒所有 WebSocket 推流连接（消除 50ms 轮询）。
    pub(crate) event_notify: Condvar,
}

impl AgentSlot {
    pub(crate) fn new(name: &str) -> AgentSlot {
        AgentSlot {
            name: name.to_string(),
            start_lock: Mutex::new(()),
            input: Mutex::new(None),
            state: Mutex::new(AgentState::new()),
            event_notify: Condvar::new(),
        }
    }

    pub(crate) fn start_lock(&self) -> &Mutex<()> {
        &self.start_lock
    }

    pub(crate) fn state(&self) -> &Mutex<AgentState> {
        &self.state
    }

    /// 把 stdin 所有权交出去 / 关掉（`None` = 没有可写的管道）。
    pub(crate) fn set_input(&self, stdin: Option<ChildStdin>) {
        let mut guard = self.input.lock().unwrap_or_else(|e| e.into_inner());
        *guard = stdin;
    }
}

/// 槽位名归一化：`main` / `pet` / `side` 原样保留，`chat<N>` 也认，其余一律落到 `main`。
///
/// 为什么归一而不拒绝：C ABI 传进来的是 Dart 的 `Utf8`，乱码 / 空串不该变成
/// 「agent 起不来」；落回 `main` 至少维持旧行为（同一条主对话）。
///
/// `chat<N>` 是多会话并行用的槽位（2026-12-05）：前一条会话还在跑时新开一条，
/// 各自一条独立 `agent.exe`，彼此不知情、不抢 stdin、不共享产物目录 —— 物理隔离。
/// 只认「chat + 纯数字」：乱码不该凭空造出一条没人管的孤儿进程。
///
/// 返回 `String` 而不是 `&'static str`：`chat3` 这种按需创建的显示名没法预先
/// 煮进常量池；`main` / `pet` / `side` 三个固定名仍可直接和 `SLOT_*` 比。
pub fn normalize_slot(raw: &str) -> String {
    let name = raw.trim().to_ascii_lowercase();
    match name.as_str() {
        SLOT_MAIN => SLOT_MAIN.to_string(),
        SLOT_PET => SLOT_PET.to_string(),
        SLOT_SIDE => SLOT_SIDE.to_string(),
        _ => match name.strip_prefix("chat") {
            Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => name,
            _ => SLOT_MAIN.to_string(),
        },
    }
}

pub(crate) static SLOTS: OnceLock<Mutex<std::collections::HashMap<String, &'static AgentSlot>>> =
    OnceLock::new();

pub(crate) fn slots() -> &'static Mutex<std::collections::HashMap<String, &'static AgentSlot>> {
    SLOTS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// 取槽位（首次访问时创建；`AgentSlot` 一经创建就不再移动）。
pub fn slot(raw: &str) -> &'static AgentSlot {
    let name = normalize_slot(raw);
    let mut guard = slots().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(name.as_str()) {
        return found;
    }
    let created: &'static AgentSlot = Box::leak(Box::new(AgentSlot::new(name.as_str())));
    guard.insert(name, created);
    created
}

/// 入队一条事件；满了先丢**最旧的增量流事件**（`stream_event`），而不是盲丢队首。
///
/// 队首可能是 `control_request`（审批卡）/ `system/init`（会话元信息）/ `assistant`
/// （完整消息）/ `result`（本轮结束、计费）—— 丢这些会让 UI 卡在「等审批」或
/// 「等结束」的状态里；而 `stream_event` 只是逐字增量，正文另有 `assistant` 兜底。
pub(crate) fn push_event(events: &mut VecDeque<String>, line: String, cap: usize) {
    if events.len() >= cap {
        match events.iter().position(|e| e.contains("\"stream_event\"")) {
            Some(index) => {
                events.remove(index);
            }
            None => {
                events.pop_front();
            }
        }
    }
    events.push_back(line);
}

/// 代次匹配才入队（返回是否入队）。`gen` 是读线程创建时捕获的代次：
/// start / stop 都会 +1，所以上一轮的读线程在这里立刻失效。
pub(crate) fn enqueue_if_current(guard: &mut AgentState, gen: u64, line: &str) -> bool {
    if guard.generation != gen {
        return false;
    }
    let text = line.to_string();
    push_event(&mut guard.events, text.clone(), MAX_QUEUED_EVENTS);
    let seq = guard.next_seq;
    guard.next_seq = guard.next_seq.wrapping_add(1);
    if guard.event_log.len() >= MAX_QUEUED_EVENTS {
        match guard.event_log.iter().position(|(_, e)| e.contains("\"stream_event\"")) {
            Some(index) => {
                guard.event_log.remove(index);
            }
            None => {
                guard.event_log.pop_front();
            }
        }
    }
    guard.event_log.push_back((seq, text));
    true
}
