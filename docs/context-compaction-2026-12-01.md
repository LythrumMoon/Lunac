# 上下文压缩与只读回环（2026-12-01 实现记录）

## 1. 去掉“16 轮只读就硬停”

- 删除 `NO_EDIT_STOP_ROUNDS = 16` 与 `NoEditAction::Stop`。
- 只保留 `NO_EDIT_HINT_ROUNDS = 6` 的**一次提示**，提示里明确“只读任务继续，但每轮必须有新证据”。
- 新增**进展闸门**：`progress_round()` 只认 `Read/Glob/Grep/RepoMap/LSP/WebSearch/WebFetch` 的
  `(工具, 参数)`；同一组参数反复出现才累计 `no_progress_rounds`。3 轮提示、8 轮收口。
  读新文件/新行区间会清零，所以大型项目不会被总轮数误杀。
- 收口由 `no_progress`、连续失败熔断、token/时间预算和用户手动停止共同决定，不再有 `16` 轮总闸。

## 2. 去掉“未切工作区就硬拒 Read/Glob/Grep”

- 之前为了逼 `SetWorkspace`，在工具执行前长期拒绝读类工具；路径识别错误或审批被拒时会造成“读一次 → 拒一次 → 再读一次”的新回环。
- 现在保留：
  - 用户消息里的 `[workspace] ... SetWorkspace ...` 提示；
  - 第一轮只读工具结果里的补钉；
  - 不再硬拒。模型可以先用绝对路径读，但系统提示把 `SetWorkspace` 放在第一个动作。

## 3. 软压缩：70% 就把旧上下文总结成结构化 Brief

新增 `Compact::Summarize`：

- 触发水位 `SUMMARY_RATIO = 0.70`（不再等 0.95）；仍受“比上次压缩后至少增长 15%”的滞回约束。
- **不先 elide**：直接把较老的一段原文交给摘要模型；否则摘要只会看到 `[elided]` 占位串。
- 保留最近尾部原文；丢弃区间仍走原有的层级护栏（用户约束、失败证据、Todo 快照不丢）。
- 摘要沿用并扩展到 9 段：
  - Goal / Instructions / Discoveries / Reasoning digest
  - Attempts and failures / Accomplished / Relevant Files
  - Open questions and next step / Coverage
- `SUMMARY_MAX_INPUT_CHARS` 24k → 48k；`SUMMARY_MAX_OUTPUT_TOKENS` 1024 → 3072；`SUMMARY_MIN_INPUT_CHARS` 4k → 200（低于此值才跳过模型摘要，避免小会话永远走兜底）。
- `render_dropped_for_summary()` 已覆盖 `text / tool_use / tool_result`，包含 assistant 结论与结论索引；摘要内容现在会累计到下一份 Brief（旧摘要若被丢弃会作为普通 user 文本再次进入摘要输入）。
- 九段摘要不仅进 `summary` 文本，也进 `context_compacted.sections`：
  `goal / instructions / discoveries / reasoningDigest / attempts / accomplished / relevantFiles / nextStep / coverage`。
  前端 `CompactionRecord.sectionOrder` 与 `sectionTitles` 同步扩展到九段，卡片不会再把这四段并进「相关文件」。

## 4. thinking 的压缩版回灌

- 原始 thinking 仍不回灌（端点要求 signature，回灌会 400）。
- 新增 `thinking_digest()`：每轮把 thinking 的前 600 字作为**普通 text** 写入 `hist`（不写 `display`，用户界面仍只显示原 thinking）。
- 下一轮模型能看到 `[reasoning digest — compressed thinking ...]`，不会每轮从零重推；软压缩时它作为 text 被摘要进 `Reasoning digest / Decisions`。
- `scripts/agent-context-e2e.ps1` 用 `LUNAC_DUMP_API=1` 抓请求体，断言 `[reasoning digest` 标记确实进入了下一次请求（不同运行命中 2~12 次，脚本只要求 >0）。

## 5. 验证

```text
core-agent cargo test   666 passed / 0 failed / 16 ignored
lunac_core cargo test   877 passed / 0 failed / 7 ignored
flutter test            626 passed / 0 failed
flutter analyze         No issues found!
verify-v2.ps1           v2 verification passed (10/10 checks)
```

新增用例：

- `no_edit_drift_hints_once_and_never_hard_stops`（100 轮也不返回 Stop）
- `progress_round_counts_only_new_evidence`（同一组参数重复 = 无进展，新文件清零）
- `summarize_mode_drops_raw_context_instead_of_eliding_it`
- `compaction_summary_prompt_covers_reasoning_and_coverage`
- `parse_compaction_sections_splits_all_nine_headings`（九段各自成段）
- `thinking_digest_is_bounded_and_labelled`

真实 `agent.exe` E2E（只给“读这个文件并回答”，不要求切工作区）：

```text
tools : SetWorkspace, Grep, Grep, Read
events: init, workspace_changed, workspace_hint
```

说明工作区提示仍生效，但**没有**因为读类工具被硬拒而空转；读取发生在切换之后。

## 6. 确定性 E2E

新增 `scripts/agent-context-e2e.ps1`，一条命令跑两个场景：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\agent-context-e2e.ps1 `
  -AgentExe D:\Lunac\agent.exe
```

### 6.1 压缩场景

用 `LUNAC_MAX_CONTEXT_TOKENS=8000`、`LUNAC_SUMMARY_COMPACT=1`、`-DumpApi` 强制软压缩：

```text
events   : ... context_compacted ...
headings : 9/9（Goal … Coverage）
sections : goal, instructions, discoveries, reasoningDigest, attempts,
           accomplished, relevantFiles, nextStep, coverage
fallback : false（summary 不含 "not summarised in this fallback"）
digest   : api-dump.jsonl 命中 `[reasoning digest` 5 次（脚本要求 >0）
```

`digest` 命中是 thinking 回灌的**端到端**证据：该标记只出现在写回 history 的普通
text 块里，模型请求体能抓到它，说明下一轮确实看得到压缩版思考。

### 6.2 无进展闸门场景

一个 query 要求模型在两个文件之间交替 `Read`（A, B, A, B …），每次单独一条 assistant 消息。
交替是刻意的：`is_stuck` 要求连续 4 轮「同工具 + 同结果」，交替读两个文件不会触发 stuck
提示，于是这个场景只验证 `no_progress` 闸门本身。

```text
tools  : SetWorkspace, Read × 10（A/B 交替）
events : no_progress_drift, no_edit_drift, no_progress_hard_stop
rounds : 8
```

同时修了一个真实死角：`is_stuck` 在第 4 轮也会命中「同工具 + 同结果」，旧代码在
`no_progress_drift` 上加了 `!stuck_now`，导致**恰好是目标场景**（重复同一组读取）
永远不发 drift 事件。现在两条提示各自独立落盘；stuck 管「换方法」，no_progress 管
「连续 8 轮无新证据」的收口。

两次场景同一次运行通过（目标为部署后的 `D:\Lunac\agent.exe`）：

```text
digest hits: 5
[context-e2e] PASS (temp\agent-context-e2e\20261201-192103)
```

部署校验：

```text
D:\Lunac\agent.exe  SHA256 245A1B8F6B6724FB5FCEB6BF763EBC74D3094300BFFC060770EAD9023E4E5AA2
D:\Lunac\lunac.exe  运行中，Responding=True
verify-v2.ps1       v2 verification passed (10/10 checks)
```
