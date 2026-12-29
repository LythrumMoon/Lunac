// core-agent/src/mcp/supervisor.rs
// M11 服务器 supervisor：`ManagedServer` 懒启动 / 空闲休眠 / 指数退避重启 / 并发信号量 / 30 s 熔断，以及多台汇总的 `McpSupervisor`。
//
// 阶段 1 · D5：由单文件 `mcp.rs` 切出。`pub` / `pub(crate)` 签名与拆分前逐字一致；
// 原先的模块内部件一律写 `pub(super)`，供 `mcp` 内其它子模块与单测通过 `use super::*` 取用。

use std::collections::HashMap;
use std::sync::atomic::{Ordering};
use std::sync::{Arc};
use std::time::{Duration, Instant};

use serde_json::{Value};

use super::*;

/// 单次 MCP 调用的硬上限（roadmap：超过 30 s 必须熔断）。
pub const SUPERVISOR_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// 空闲多久后休眠（释放进程内存）；下一次调用懒重启。
pub const SUPERVISOR_IDLE_SLEEP: Duration = Duration::from_secs(300);
/// 崩溃重启的指数退避基数 / 上限。
pub(super) const SUPERVISOR_BACKOFF_BASE: Duration = Duration::from_millis(500);
pub(super) const SUPERVISOR_BACKOFF_MAX: Duration = Duration::from_secs(30);
/// 单台服务器的并发上限（信号量；超出立刻拒绝，不排队等死）。
pub(super) const SUPERVISOR_MAX_CONCURRENCY: usize = 4;

pub(super) fn is_timeout_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("timeout") || lower.contains("timed out") || message.contains("超时")
}

pub(super) fn is_crash_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("connection closed")
        || lower.contains("server-exited")
        || lower.contains("disconnected")
        || is_timeout_error(message)
        || message.contains("连接已关闭")
}

/// 可注入的 MCP 服务端后端（生产是 [`Bridge`]；单测用脚本化假服务器）。
pub trait SupervisorBackend {
    fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<String, String>;
}

pub(super) struct BridgeBackend(Bridge);

impl SupervisorBackend for BridgeBackend {
    fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<String, String> {
        self.0.call_with_timeout(tool, args, timeout)
    }
}

/// Supervisor 生命周期状态机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum SupervisorState {
    /// 未启动 / 空闲休眠（首次调用才拉起）。
    Sleeping,
    Starting,
    Ready,
    /// 崩溃后正在退避重启。
    Restarting,
    Failed,
}

impl SupervisorState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sleeping => "sleeping",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Restarting => "restarting",
            Self::Failed => "failed",
        }
    }
}

pub(super) struct Permit(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(super) type BackendFactory = Box<dyn FnMut() -> Result<Box<dyn SupervisorBackend>, String>>;

/// 一台受 supervisor 管理的服务器。
pub struct ManagedServer {
    pub name: String,
    pub(super) backend: Option<Box<dyn SupervisorBackend>>,
    pub(super) factory: BackendFactory,
    pub(super) state: SupervisorState,
    pub(super) last_used: Instant,
    pub(super) restarts: u32,
    pub(super) total_restarts: u32,
    pub(super) ever_started: bool,
    pub(super) next_retry: Option<Instant>,
    pub(super) in_flight: Arc<std::sync::atomic::AtomicUsize>,
}

impl ManagedServer {
    pub fn new<F>(name: impl Into<String>, factory: F) -> Self
    where
        F: FnMut() -> Result<Box<dyn SupervisorBackend>, String> + 'static,
    {
        Self {
            name: name.into(),
            backend: None,
            factory: Box::new(factory),
            state: SupervisorState::Sleeping,
            last_used: Instant::now(),
            restarts: 0,
            total_restarts: 0,
            ever_started: false,
            next_retry: None,
            in_flight: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }

    pub fn state(&self) -> SupervisorState {
        self.state
    }

    pub fn restarts(&self) -> u32 {
        self.total_restarts
    }

    pub(super) fn try_acquire(&self) -> Option<Permit> {
        self.in_flight
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
                if current < SUPERVISOR_MAX_CONCURRENCY {
                    Some(current + 1)
                } else {
                    None
                }
            })
            .ok()
            .map(|_| Permit(self.in_flight.clone()))
    }

    pub(super) fn backoff(&self) -> Duration {
        let doubled = SUPERVISOR_BACKOFF_BASE.saturating_mul(1u32 << self.restarts.min(6));
        doubled.min(SUPERVISOR_BACKOFF_MAX)
    }

    /// 空闲休眠（释放进程）；下一次调用懒启动。
    pub fn sleep_if_idle(&mut self, now: Instant) -> bool {
        if self.backend.is_some() && now.duration_since(self.last_used) >= SUPERVISOR_IDLE_SLEEP {
            self.backend = None;
            self.state = SupervisorState::Sleeping;
            return true;
        }
        false
    }

    /// 懒启动 + 调用 + 崩溃自愈（一次崩溃在本次调用内立即重启并重试一次）。
    pub fn call(&mut self, tool: &str, args: &Value, timeout: Duration) -> Result<String, String> {
        let _permit = match self.try_acquire() {
            Some(permit) => permit,
            None => {
                record_call_timeout();
                return Err(format!(
                    "MCP server {} is saturated ({} concurrent calls); retry after the current batch",
                    self.name, SUPERVISOR_MAX_CONCURRENCY
                ));
            }
        };
        let now = Instant::now();
        self.sleep_if_idle(now);
        if let Some(retry) = self.next_retry {
            if Instant::now() < retry {
                let wait = retry.saturating_duration_since(Instant::now());
                return Err(format!(
                    "MCP server {} crashed and is restarting (backoff {} ms)",
                    self.name,
                    wait.as_millis()
                ));
            }
        }
        let timeout = timeout.min(SUPERVISOR_CALL_TIMEOUT);
        let mut attempt = 0u32;
        loop {
            if self.backend.is_none() {
                self.state = SupervisorState::Starting;
                match (self.factory)() {
                    Ok(backend) => {
                        self.backend = Some(backend);
                        if self.ever_started {
                            self.restarts = self.restarts.saturating_add(1);
                            self.total_restarts = self.total_restarts.saturating_add(1);
                            record_restart();
                        }
                        self.ever_started = true;
                        self.next_retry = None;
                        self.state = SupervisorState::Ready;
                    }
                    Err(error) => {
                        self.state = SupervisorState::Failed;
                        self.restarts = self.restarts.saturating_add(1);
                        self.total_restarts = self.total_restarts.saturating_add(1);
                        self.next_retry = Some(Instant::now() + self.backoff());
                        return Err(format!(
                            "MCP server {} failed to start: {error}",
                            self.name
                        ));
                    }
                }
            }
            let outcome = self
                .backend
                .as_mut()
                .expect("backend was just started")
                .call(tool, args, timeout);
            match outcome {
                Ok(text) => {
                    self.state = SupervisorState::Ready;
                    self.last_used = Instant::now();
                    self.restarts = 0;
                    self.next_retry = None;
                    return Ok(text);
                }
                Err(error) if is_crash_error(&error) => {
                    if is_timeout_error(&error) {
                        record_call_timeout();
                    }
                    // 进程已不可用：丢弃连接，进入退避重启。
                    self.backend = None;
                    self.state = SupervisorState::Restarting;
                    self.restarts = self.restarts.saturating_add(1);
                    self.total_restarts = self.total_restarts.saturating_add(1);
                    record_restart();
                    self.next_retry = Some(Instant::now() + self.backoff());
                    if attempt == 0 {
                        // 100% 自愈：本次调用内立刻重建并重试一次（只重试一次，避免风暴）。
                        attempt = 1;
                        continue;
                    }
                    self.state = SupervisorState::Failed;
                    return Err(format!(
                        "MCP server {} crashed twice in a row: {error}",
                        self.name
                    ));
                }
                Err(error) => {
                    // 工具自身返回的 isError（参数错 / 业务失败）不是崩溃 —— 保留连接。
                    self.state = SupervisorState::Ready;
                    self.last_used = Instant::now();
                    return Err(error);
                }
            }
        }
    }
}

/// 多服务器 Supervisor（生产路径可逐台注册；`McpSet` 仍是已连接集合的视图）。
#[derive(Default)]
pub struct McpSupervisor {
    pub(super) servers: HashMap<String, ManagedServer>,
}

impl McpSupervisor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<F>(&mut self, name: impl Into<String>, factory: F)
    where
        F: FnMut() -> Result<Box<dyn SupervisorBackend>, String> + 'static,
    {
        let server = ManagedServer::new(name, factory);
        self.servers.insert(server.name.clone(), server);
    }

    /// 生产适配：工厂每次重建一条 [`Bridge`]（懒启动）。
    pub fn register_bridge<F>(&mut self, name: impl Into<String>, mut factory: F)
    where
        F: FnMut() -> Result<Bridge, String> + 'static,
    {
        self.register(name, move || {
            factory().map(|bridge| Box::new(BridgeBackend(bridge)) as Box<dyn SupervisorBackend>)
        });
    }

    pub fn state(&self, name: &str) -> Option<SupervisorState> {
        self.servers.get(name).map(ManagedServer::state)
    }

    pub fn restart_count(&self, name: &str) -> u32 {
        self.servers.get(name).map(ManagedServer::restarts).unwrap_or(0)
    }

    pub fn call(&mut self, name: &str, tool: &str, args: &Value) -> Result<String, String> {
        self.call_with_timeout(name, tool, args, SUPERVISOR_CALL_TIMEOUT)
    }

    pub fn call_with_timeout(
        &mut self,
        name: &str,
        tool: &str,
        args: &Value,
        timeout: Duration,
    ) -> Result<String, String> {
        let Some(server) = self.servers.get_mut(name) else {
            return Err(format!("unknown MCP server: {name}"));
        };
        let result = server.call(tool, args, timeout);
        if let Err(error) = &result {
            if is_timeout_error(error) {
                record_call_timeout();
            }
        }
        result
    }

    /// 对所有服务器做一次空闲检查（慢循环 / 定时器调用）。
    pub fn sleep_idle(&mut self, now: Instant) {
        for server in self.servers.values_mut() {
            server.sleep_if_idle(now);
        }
    }
}
