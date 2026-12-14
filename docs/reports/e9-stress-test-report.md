# E9 真实大仓长稳压测报告（M9 三路并发写 + M11 常驻 LSP 热池）

> **任务**：`docs/AGENT-EXCELLENCE-ROADMAP.md` Wave C.3 / E9。
> **日期**：2026-12-14（本机 Windows，`win32`）。
> **被测仓库 HEAD**：`2e23bd3`（`git log -1 --oneline`）。
> **数据来源**：全部为本机终端真实输出，未手工改写、未伪造；原始日志见文末命令与输出摘录。
> **测试文件**：`crates/lunac-core/tests/e9_worktree_lsp_stress.rs`。

---

## 1. 结论摘要

| 验收项 | 目标 | 实测 | 结论 |
|---|---|---|---|
| M9 三路真实 Worktree 并发创建/写入 | 3 路真并发 | `std::thread::scope` 3 线程；并发阶段 8,777 ms；每路 create 8,758–8,766 ms | 通过 |
| M9 三方合并干净合入 | 3/3 落盘、0 冲突 | 3 次 merge 全 `ok=true`，`applied_files` 合计 3；`git_or_lock_conflicts=0` | 通过 |
| M9 清理后孤儿残留 | 0 | `git worktree list` 条目 1（仅主工作区）；缓存目录孤儿 0；`orphan_worktree_reclaimed=0` | 通过 |
| M9 两路同行真冲突 | 准确 `ConflictReport`，不静默覆盖 | 1 条 `overlapping_edits`，冲突标记 12,214 字符；主仓保留 child-a 版本、无 child-b 内容 | 通过 |
| M11 外部 LSP 探测 | 如实记录 | 本机无可用的 `rust-analyzer` / `typescript-language-server`（详见 §4.1） | 如实记录 |
| M11 20 次增量诊断热池 | P95 < 500 ms | 真实 Node.js JSON-RPC stdio 子进程；P50 **14 ms**、P95 **15 ms** | 通过 |
| M11 超时非阻塞降级 | 100% 生效 | 100 ms 预算 + 700 ms 延迟 publish；实测 **101 ms** 返回 `timed_out=true`，降级计数 1 | 通过 |
| 临时目录清理 | 完全清理 | `%TEMP%\lunac-e9-stress*` / `lunac-e9-lsp` 均不存在 | 通过 |

---

## 2. 自测命令与门禁结果

```text
cd D:\cc\lunac-master\crates\lunac-core
cargo test -j 1 --test e9_worktree_lsp_stress
cargo test -j 1 --test e9_worktree_lsp_stress -- --ignored --nocapture --test-threads=1
```

### 2.1 默认快速门禁（常规 CI）

```text
running 3 tests
test e9_m11_real_lsp_hot_pool_stress ... ignored, real-machine E9 stress: probes real LSP servers or spawns a real JSON-RPC stdio server
test e9_m9_real_worktree_stress ... ignored, real-machine E9 stress: clones D:\cc\lunac-master and runs real worktree load
test interfaces_compile_and_defaults_are_fail_open ... ok

test result: ok. 1 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.01s
```

- 默认用例 `interfaces_compile_and_defaults_are_fail_open`：验证 `WorktreeManager` / `WorktreeMetricsSnapshot` 与 `WarmLspPool` 公共接口可编译，且无 LSP 时 `reason="no-server"`、零阻塞。
- **编译 0 warning**（`cargo test` 输出无 `warning:` 行）。

### 2.2 真实压测门禁（`--ignored`）

```text
running 2 tests
test e9_m11_real_lsp_hot_pool_stress ... ok
test e9_m9_real_worktree_stress ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 42.50s
```

---

## 3. M9：三路真实 Git Worktree 并发写 + 三方合并 + 0 孤儿

### 3.1 真实大仓克隆

```text
git clone --local --no-hardlinks D:\cc\lunac-master %TEMP%\lunac-e9-stress
```

- 源仓库：`D:\cc\lunac-master`（621 个 tracked 文件，真实多 crate / 前端 / 文档结构）。
- 克隆 HEAD：`2e23bd3d778c4efb0d4603713ec6242a59132b2d`。
- 最终采样 `clone_ms=5,361`；同一命令冷文件缓存首次跑为 `13,657 ms`（差异来自 Windows 文件缓存，属真实观测）。
- Worktree 缓存根放在独立临时目录 `%TEMP%\lunac-e9-stress-state`，不污染克隆工作树。

### 3.2 三路并发创建 / 写入 / 并发读取

| 指标 | 实测 |
|---|---|
| 并发方式 | `std::thread::scope` + 3 个线程同时 `WorktreeManager::create()` |
| 子代理 | `child-1` / `child-2` / `child-3` |
| 修改文件（互不冲突） | `README.md` / `docs/AGENT-EXCELLENCE-ROADMAP.md` / `crates/lunac-core/Cargo.toml` |
| 并发阶段墙钟 | **8,777 ms** |
| 每路 create 墙钟 | `[8766, 8758, 8758] ms` |
| `worktree_create_ms`（API 累计） | **26,282 ms**（3 路串行累计口径） |
| 并发读取/校验 | 每路写后读回自身文件 + 读取同伴未冲突文件，全部通过 |

### 3.3 三方合并（依次合回主仓）

| 子代理 | `ok` | 合入文件 | `elapsed_ms` |
|---|---|---|---|
| child-1 | true | `README.md` | 8,335 |
| child-2 | true | `docs/AGENT-EXCELLENCE-ROADMAP.md` | 1,360 |
| child-3 | true | `crates/lunac-core/Cargo.toml` | 1,253 |

- `merge_ms` 合计：**10,948 ms**。
- `applied_files` 合计：**3 / 3**，主仓三个文件均验证包含各自 child 的唯一标记。
- `git_or_lock_conflicts=0`（3 路并发 create + 3 次 merge 全链路无 Git 锁冲突 / 合并失败）。

### 3.4 清理与 0 孤儿残留

| 指标 | 实测 |
|---|---|
| `worktree_cleanup_ms`（3 路） | **1,397 ms** |
| 清理后 `git worktree list --porcelain` 条目 | **1**（仅主工作区） |
| `cache/worktrees` 残留工作目录 | **0** |
| `reclaim_orphans()` 回收数 | **0** |
| `orphan_worktree_reclaimed` | **0** |
| `merge_clean_count` | **3** |
| `merge_conflict_count` | **0** |

### 3.5 两路同文件同行真冲突

- 场景：`child-a` 与 `child-b` 同时把 `README.md` 第 1 行 `# Lunac` 改成不同内容。
- 合并结果：
  - child-a：`ok=true`，主仓落盘 `# Lunac (E9 child-a)`。
  - child-b：`ok=false`，产出 **1 条** `ConflictReport`，`path="README.md"`、`reason="overlapping_edits"`，带 `<<<<<<<` / `=======` / `>>>>>>>` 冲突标记（12,214 字符）。
  - 主仓最终仍为 child-a 版本，**不含** `# Lunac (E9 child-b)`，无静默覆盖。
- 冲突压测阶段墙钟：**8,582 ms**。
- 清理 `worktree_cleanup_ms`：**1,084 ms**；清理后 `git worktree list` 条目 **1**、缓存孤儿目录 **0**、`orphan_worktree_reclaimed=0`、`merge_conflict_count=1`。

### 3.6 M9 终端原始输出

```text
E9-M9 clone source=D:\cc\lunac-master clone_ms=5361 head=2e23bd3d778c4efb0d4603713ec6242a59132b2d
E9-M9 create concurrent_phase_ms=8777 per_child_create_ms=[8766, 8758, 8758] api_worktree_create_ms=26282
E9-M9 merge child=child-1 ok=true applied=["README.md"] elapsed_ms=8335
E9-M9 merge child=child-2 ok=true applied=["docs/AGENT-EXCELLENCE-ROADMAP.md"] elapsed_ms=1360
E9-M9 merge child=child-3 ok=true applied=["crates/lunac-core/Cargo.toml"] elapsed_ms=1253
E9-M9 merge_summary merges=3 applied_files=3 merge_ms=10948 git_or_lock_conflicts=0
E9-M9 cleanup worktree_cleanup_ms=1397 git_worktree_entries=1 cache_orphan_dirs=0 orphan_worktree_reclaimed=0 merge_clean_count=3 merge_conflict_count=0
E9-M9 conflict phase_ms=8582 conflict_reason=overlapping_edits markers_len=12214 reported_paths=1 worktree_cleanup_ms=1084 git_worktree_entries=1 cache_orphan_dirs=0 orphan_worktree_reclaimed=0 merge_conflict_count=1
E9-M9 temp_cleanup clone_removed=true state_removed=true
```

---

## 4. M11：常驻 LSP 池连续 20 次增量诊断热池

### 4.1 本机外部 LSP 探测（如实记录）

| 服务器 | 探测结果 |
|---|---|
| `rust-analyzer` | PATH 上存在 `C:\Users\15242\.cargo\bin\rust-analyzer.exe`，但为 **0 字节的 rustup 损坏 shim**；`--version` 退出码 `1`，stderr：`error: Unknown binary 'rust-analyzer.exe' in official toolchain 'stable-x86_64-pc-windows-gnu'.` ⇒ **不可用** |
| `typescript-language-server` | `not-on-path`（未安装） |

**结论：本机未安装可用的外部 `rust-analyzer` / `typescript-language-server`。** 因此按任务要求使用 `lunac_core::lsp_pool::WarmLspPool` 的真实进程池，对接一个**真实 Node.js JSON-RPC stdio 诊断子进程**完成压测，未使用内存 mock 冒充真实进程。

- Node.js：`v22.17.1`，`C:\Program Files\nodejs\node.exe`。
- 子进程实现：读取 `Content-Length` 帧、应答 `initialize`、处理 `didOpen` / `didChange`，逐行扫描 `BROKEN` 并回 `publishDiagnostics` Error；文本含 `SLOW_DIAGNOSTIC` 时延迟 700 ms 再 publish。
- 诊断内容为脚本化合成错误（用于验证增量过滤与延迟链路），但**进程启动、stdio 管道、JSON-RPC 握手与推送均为真实执行**。

### 4.2 20 次增量编辑热池数据

| 指标 | 实测 |
|---|---|
| 冷启动（spawn + initialize） | **92 ms**（多次运行观测 85–128 ms） |
| 增量编辑次数 | **20** |
| 单次延迟样本（ms） | `[2, 7, 2, 11, 15, 14, 15, 15, 1, 12, 1, 13, 14, 14, 14, 14, 14, 14, 14, 15]` |
| 计算 P50 | **14 ms** |
| 计算 P95 | **15 ms** |
| `lsp_warm_servers` | **1** |
| `lsp_diag_latency_p50_ms` | **14 ms** |
| `lsp_diag_latency_p95_ms` | **15 ms** |
| `lsp_diag_timeout_fallback_count`（20 次内） | **0** |
| `edit_immediate_error_caught_count` | **20**（每轮恰好捕获本轮新增 1 条 Error） |
| `full_build_checks_saved` | **20** |

- 每轮编辑追加一条 `BROKEN` 错误行，并插入空行 + 注释使上一轮报错行落在本轮 near 窗口（±2 行）之外；每轮均验证 `reason="ok"`、`errors≥1`、返回块含本轮新诊断。
- **P95 15 ms ≪ 500 ms 目标**。

### 4.3 超时非阻塞降级

| 指标 | 实测 |
|---|---|
| 场景 | 独立工作区，server 延迟 700 ms 才 publish；`live_diagnostics_budget(..., 100 ms)` |
| 实际返回耗时 | **101 ms** |
| `timed_out` | **true** |
| `reason` | **`timeout`** |
| `lsp_diag_timeout_fallback_count` | **1** |
| 是否阻塞编辑 | 否（调用方在预算内拿到降级结果） |

### 4.4 M11 终端原始输出

```text
E9-M11 probe rust-analyzer=Err("C:\\Users\\15242\\.cargo\\bin\\rust-analyzer.exe: --version exit=Some(1) stderr=error: Unknown binary 'rust-analyzer.exe' in official toolchain 'stable-x86_64-pc-windows-gnu'.") typescript-language-server=Err("typescript-language-server: not-on-path")
E9-M11 hot_pool mode=node-stdio-fallback:C:\Program Files\nodejs\node.exe cold_start_ms=92 samples_ms=[2, 7, 2, 11, 15, 14, 15, 15, 1, 12, 1, 13, 14, 14, 14, 14, 14, 14, 14, 15] computed_p50_ms=14 computed_p95_ms=15
E9-M11 hot_metrics warm_servers=1 p50_ms=14 p95_ms=15 timeout_fallback=0 immediate_errors=20 builds_saved=20
E9-M11 timeout elapsed_ms=101 timed_out=true reason=timeout timeout_fallback_count=1
E9-M11 temp_cleanup workspace_removed=true
```

---

## 5. 复现与环境清理

### 5.1 复现命令

```powershell
cd D:\cc\lunac-master\crates\lunac-core
cargo test -j 1 --test e9_worktree_lsp_stress
cargo test -j 1 --test e9_worktree_lsp_stress -- --ignored --nocapture --test-threads=1
```

可选：`LUNAC_E9_SOURCE` 指向其它真实 Git 仓库（默认 `D:\cc\lunac-master`）。

### 5.2 清理核验

```text
%TEMP%\lunac-e9-stress              不存在
%TEMP%\lunac-e9-stress-state        不存在
%TEMP%\lunac-e9-stress-conflict-state 不存在
%TEMP%\lunac-e9-lsp                 不存在
```

- 测试内 `TempGuard` 在正常结束与 panic 展开时都会删除临时目录；成功后还额外断言目录不存在。
- 全程未读写 `D:\Lunac\` 生产目录；仅以只读方式 `git clone` 了 `D:\cc\lunac-master`。
- 仓库 `git status --short` 仅包含本任务新增的测试与报告文件。

---

## 6. 诚实声明与局限

1. 本机 **没有可用的真实外部 LSP 二进制**：`rust-analyzer.exe` 是 0 字节 rustup 损坏 shim，`typescript-language-server` 未安装。M11 的 20 次热池数据来自真实 Node.js JSON-RPC stdio 子进程，而非 `rust-analyzer` 本体；报告未将其冒充为真实语言服务器诊断。
2. Node 子进程返回的诊断是脚本化合成的 `BROKEN` 行错误，用于验证 LSP 池的进程复用、增量 `didChange`、诊断过滤与超时降级链路；冷启动、进程通信、JSON-RPC 帧与延迟均为真实测量。
3. M9 使用真实克隆仓库与真实 `git worktree`，合并走 `lunac_core::worktree` 的两阶段三方合并实现；首次合并因全仓快照扫描耗时 8.3 s，后续合并受文件缓存影响降到 1.2–1.4 s。
4. 未执行 `git commit`；未修改 `docs/AGENT-EXCELLENCE-ROADMAP.md` 状态。
