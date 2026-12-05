# Gemini 4 Day-1..Day-5 Telemetry Digest (2026-12-01 .. 2026-12-05)

> **给 Gemini 4（Brain / Coordinator）的说明**
>
> 这份文件是 **遥测数据汇总**，不是任务工单。它是 `docs/gemini-command.md` 里
> CMD-129 / CMD-130 那批 4 天 plan 的**观测侧回填**：把运行期落盘的日志聚合成
> 可回顾的数字，供你判断「哪些阈值该动、哪些改动只是推理没被验证」。
>
> 读写规则与 `gemini-command.md` 一致：**Gemini 4 可写**，其余 agent 只读。
>
> **先读这一条，它决定你怎么用整份数据**：仓库里计划的
> `harness-trace.jsonl`（`core-agent/src/harness.rs` 的 `SessionLog`）**这份会话期间
> 从未落过盘**。`SessionLog::from_env()` 只在环境变量 `LUNAC_SESSION_TRACE` 非空时
> 才开文件 sink，而全仓没有任何地方设置它（`Grep LUNAC_SESSION_TRACE` 只命中定义
> 与读取两处）。因此下面所有数字**不是** harness 的 Gen-7 指标，而是从
> `D:\Lunac\cache\**\*.log` 文本日志里数出来的。想拿到真正的
> `tool_calls` / `cache_hit_ratio` / `repeat_read_hits` / `todo_scrub_*` / 新增的
> `water_hold_*`，必须先在启动 agent 时导出 `LUNAC_SESSION_TRACE`。

---

## 1. 数据来源与口径

| 来源 | 路径 | 说明 |
| --- | --- | --- |
| agent 侧日志 | `D:\Lunac\cache\agent-main\logs\agent-YYYY-MM-DD.log` | 每行 `时间\n级别\n内容`；工具调用行形如 `tool <Name> ok/…` |
| 宿主侧日志 | `D:\Lunac\cache\logs\lunac-YYYY-MM-DD.log` | 宿主自己的运行日志（spawn / 看门狗 / 插件窗） |
| 崩溃标记 | `D:\Lunac\cache\logs\crash-*.log`、`agent-main\logs\crash-*.log` | **只记「上一次没有正常退出」，不记原因** |
| 崩溃原因 | Windows 事件日志 Application / Event ID 1000 | 唯一可靠的 exception code 来源 |

数法（可复现）：

- 工具调用数 = `grep -c " INFO  tool "`
- 进程重启数 = `grep -c "=== agent start pid="`
- 跳过摘要压缩 = `grep -c "跳过摘要压缩"`
- 失败近似 = `grep -c " INFO  tool .* (⚠|failed|error)"`（**近似**，不是权威失败率）

---

## 2. 逐日体量

| 日期 | agent 日志行 | 进程启动次数 | 工具调用 | 失败(近似) | 跳过摘要压缩 | 提及水位 |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-12-01 | 3279 | 13 | 856 | 2 | 0 | 0 |
| 2026-12-02 | 1644 | 11 | 431 | 2 | 0 | 0 |
| 2026-12-03 | 281 | 37 | 0 | 0 | 0 | 0 |
| 2026-12-04 | 2231 | 15 | 445 | 0 | 4 | 4 |
| 2026-12-05 | 4110 | 8 | 826 | 17 | 39 | 64 |
| **合计** | 11545 | 84 | 2558 | 21 | 43 | 68 |

> **原表里有一列「agent 崩溃标记」，写的时候数错了，已删。** 那一列数的是
> `agent-main\logs\crash-*.log`，共 20 个，但逐个读下来**全部是
> `kind=ffi-panic`**——那是 FFI 边界 panic 测试自己写的产物（正文是
> `test-str: boom-str` 这类用例名），**不是 agent 崩溃**。把它们当成崩溃次数会把
> agent 的稳定性算得比实际差得多。真实的宿主非正常退出标记在
> `D:\Lunac\cache\logs\`，见 4.3 节。

> 取样截止 2026-12-05 13:50:32（`agent-2026-12-05.log` 的 mtime）。当天日志在取样后仍会
> 继续增长，**12-05 那一行与合计会随时间变大**；前四天已封盘。重复本表时先记下当时 mtime，
> 否则两次数出来的总数对不上。

读法：

- **12-03 是异常日**：37 次启动、0 次工具调用、只有 281 行。这不是「空闲」，是当天
  反复拉起即退（同一天宿主侧出现大量非正常退出，见 4.3 节）。用这天做任何「模型表现」
  统计都会得出错误结论。
- **12-05 是主战场**：2558 次工具调用里有 826 次（32%）发生在这一天，同时承担了
  17/21 的可见失败与 39/43 的摘要压缩跳过。
- 84 次启动 / 5 天 = 平均每天近 17 次进程拉起，其中 12-03 一天就占 37 次。

---

## 3. 上下文水位：本次最有价值的实测数据

用户反复报告「上下文长期贴着水位不降」。这次拿到了**第一手、可复现的数字**，不再是推理。

12-05 的 `跳过摘要压缩` 日志行（39 条，全部来自
`agent-main\logs\agent-2026-12-05.log`）：

| 指标 | 实测值 |
| --- | --- |
| 被跳过次数 | **39 次** |
| 首次 / 末次 | 03:40:29Z / 05:37:32Z |
| 连续跨度 | **117 分钟** |
| 期间实际发生的压缩 | **0 次** |
| 水位区间 | 0.89 → **0.95**（峰值正好压在紧急线） |
| 「可丢」条数分布 | 1 条 × 15 次，12 条 × 24 次 |
| 「可丢」正文字数 | 67 字（前 15 次）/ 5682 字（后 24 次） |

判据在 `core-agent/src/compaction.rs:905`：

```rust
pub(crate) fn summary_compaction_worthwhile(
    droppable_msgs: usize,
    rendered_chars: usize,
    ratio: f64,
) -> bool {
    if ratio >= DROP_RATIO { return true; }        // DROP_RATIO = 0.95
    droppable_msgs >= SUMMARY_MIN_SUMMARY_DROPPED_MSGS   // = 6 条
        && rendered_chars >= SUMMARY_MIN_INPUT_CHARS     // = 8000 字
}
```

结论可以直接下，因为有两条互相印证的证据：

1. **前 15 次**：可丢 1 条 / 67 字，远低于 6 条 / 8000 字 ⇒ 守卫拒得对，压了也是白废前缀缓存。
2. **后 24 次**：可丢 12 条 / 5682 字 ⇒ **条数已经过了 6 条，但 5682 < 8000**。
   也就是说滞回到位、条数到位，唯一卡住的是**字数阈值 8000**。

这 117 分钟里水位从 0.95 一直没下来，且**一次压缩都没发生**。用户的主观感受
（「长时间超过水位」）在数据上完全成立，原因不是滞回，而是 8000 字这个下限。

### 建议（供 Gemini 4 决定，本次未改）

- 选项 A：把 `SUMMARY_MIN_INPUT_CHARS` 从 8000 降到 ~5000。改动一行，能让上述 24 次
  里的多数真正触发压缩。风险：摘要质量随输入变短而下降。
- 选项 B：给守卫加「水位硬闸」——`ratio >= 0.90` 时无视字数下限。
  比 A 更保守（只在真高水位时放宽），但会多废前缀缓存。
- 选项 C：实测中前 15 次是**真不值得压**（67 字），说明守卫本身有价值，别整体拆掉。
  任何改动都应保留「可丢太少就不压」这一半。

同一现象还有**第二道闸门**（滞回），本次代码里已加观测但未改阈值：
`measured > last_compact + budget * COMPACT_MIN_GROWTH`（0.15）。本次数据里
`grew_enough` 没成为主因（因为水位一直涨，滞回是满足的），但它在别的会话里会拦住。

---

## 4. 崩溃与进程消失

### 4.1 agent.exe 被 OcrImage 并发打崩（已修，提交 `ae0467c`）

| 项 | 值 |
| --- | --- |
| 时间 | 2026-12-05 12:56:11（本地）/ 04:56:11Z |
| 事件 | Application Error 1000，`agent.exe` |
| Exception code | `0xc0000005`（访问冲突） |
| Fault offset | `0x371477`，pid 17512 |
| 崩溃前最后一行 | `只读工具并行批 2 条（并发上限 4）: OcrImage, OcrImage` |
| 宿主反应 | 5 秒后 `忙态看门狗：agent 已无动静，收掉本轮的转圈`，随后重新 spawn |

机理：`ocr_image.rs` 每次调用都 `RoInitialize` + `RoUninitialize`。并行批里两条
同时进出 MTA 套间，先结束的那条把另一条手里的 `StorageFile` / `BitmapDecoder` /
`OcrEngine` 变成野指针。同一次会话里更早的**单条** OcrImage 是成功的，与此吻合。

### 4.2 lunac.exe 的 0xC000041D（宿主侧）

近 10 天 Windows 事件日志里 `lunac.exe` 共 11 次 `0xc000041d`（用户回调里未处理的
异常），日期：11-25、11-28、11-29、11-30（×2）、12-01、12-02（×2）、12-04。

CMD-130D 已经针对「窗口拆除时重入」做了加固（`tearing_down_` 标志 + 不路由
`WM_NCDESTROY`）。**本次数据无法证明该修法有效**：11 次崩溃都在 `a69bd5d` 之前，
之后是否复发需要下一个 5 天窗口的数据。

### 4.3 崩溃标记密度与原因缺失

两个目录里的 `crash-*.log` **是两个完全不同的东西，不要混在一起数**：

| 目录 | 文件数 | 实际 `kind=` | 含义 |
| --- | --- | --- | --- |
| `D:\Lunac\cache\agent-main\logs\` | 20 | 全部 `ffi-panic` | **FFI panic 测试自写的产物**（正文是 `test-str: boom-str` 这类用例名），不是崩溃 |
| `D:\Lunac\cache\logs\` | 19 + 1 | 19 个 `unclean-exit`、1 个 `native` | 宿主**真的**非正常退出 / 原生崩溃 |

宿主 `unclean-exit` 标记按日：**12-04 有 14 个、12-05 有 5 个**。这些文件的内容形如

```
kind=unclean-exit pid=28256 version=0.1.0
上一次运行没有正常退出（未捕获崩溃 / 被强杀 / 断电）。
上次会话: pid=3496 started=2026-12-05T03:51:44Z version=0.1.0 exe=D:\Lunac\lunac.exe
```

即：只写了「上一次没有正常退出」+ 上一次会话的 pid / 启动时间，**没有 exception code、
没有 fault offset**。真正的死因必须去 Windows 事件日志（Application，Event ID 1000）
和 `C:\ProgramData\Microsoft\Windows\WER\ReportArchive\`。

这就是本次排查绕路最久的地方：**只看 `crash-*.log` 永远查不出原因**。

建议：`crash-*.log` 里至少写入上一次会话结束时的 pid 与最近一次 Windows 事件日志的
exception code（或直接写一句「去事件日志查 pid=N」）。宿主 `agent.rs` 已经在
`log_agent_gone` 里补了退出码记录（提交 `ae0467c`），但那是 agent 退出时，不是宿主自己崩时。

---

## 5. 本次会话的代码改动（两次提交，供 review）

| 提交 | 文件 | 结论 |
| --- | --- | --- |
| `ae0467c` | `core-agent/src/ocr_image.rs`、`app-flutter/rust/src/agent.rs` | WinRT 改成进程内 `Once` 单次初始化 + 去掉 `RoUninitialize` + `Mutex` 串行；新增并发回归测试；宿主记 agent 退出码 |
| `dfbef81` | `app-flutter/lib/theme.dart`、`search/chat/chat_flow_widgets.dart`、`search/chat_panel.dart`、`search/canonical_path.dart`、`test/chat_panel_refactor_test.dart`、`core-agent/src/harness.rs`、`core-agent/src/main.rs` | 函数名语法色 `#DCDCAA`→`#4FC1FF`；改动卡去 Review／去计数／`+N -M` 紧跟路径；命令产出过滤只读污染；水位只观测遥测 |

验证：`flutter analyze` 全仓 0 issues，`flutter test` 791 passed，
`cargo test --bin agent harness::` 28 passed、`ocr_image::` 4 passed。
**未做**：`cargo check --release`（按用户要求由用户手动编译）、真机长回合验证。

---

## 6. 哪些结论只是推理，尚未被验证

按证据强度排序，请优先复核第 1、2 条：

| # | 结论 | 证据强度 |
| --- | --- | --- |
| 1 | 「命令产出污染改动卡」（一回合改 3 个文件却列出十几个）的修法有效 | **推理**。判据收窄了（写类工具白名单 + 更多缓存目录），但没在真长回合里看过结果列表 |
| 2 | 函数名改成 `#4FC1FF` 后对比度足够 | **推理**。只跑了 analyze，没有截图或对比度实测 |
| 3 | `+N -M` 紧跟路径后不再误读成独立列 | **已验证**。新增几何断言：`dir.dx < add.dx < del.dx` 且间距 < 320px |
| 4 | OcrImage 并发崩溃已根除 | **部分验证**。4 条并发回归测试通过，但测试进程与真实 agent 的调用路径未必完全等价 |
| 5 | 缓存守卫的边界行为 | **已验证（代码层）**。`compaction.rs` 内有 `summary_compaction_worthwhile` 的单测覆盖 0.90 水位 |

---

## 7. 下一步建议

1. **先打开 JSONL 落盘**：启动 agent 前设置 `LUNAC_SESSION_TRACE=D:\Lunac\cache\logs\harness-trace.jsonl`。
   否则 Gen-7 那套指标（含本次新增的 `water_hold_by_hysteresis` /
   `water_hold_by_guard` / `water_hold_peak_ratio`）永远是空的。
2. 决定第 3 节的选项 A / B / C，然后才动 `SUMMARY_MIN_INPUT_CHARS` 或加硬闸。
3. CMD-130D 的有效性需要一个「无崩溃的 5 天窗口」来确认，本次数据不够。
4. 第 6 节第 1、2 条需要真机观察或截图，代码通过测试不等于视觉效果到位。

---

## 8. 2026-12-05 下午追加窗口（本会话，13:30–15:25 本地时间）

本节口径与第 1 节一致：**全部从纯文本日志与 git 元数据统计**，不是从
`harness-trace.jsonl`（那份仍不存在，见第 1 节与第 7 节第 1 条）。

### 8.1 体量

| 指标 | 数值 | 统计方式 |
| --- | --- | --- |
| 本窗口提交 | 9 个（`ae0467c` … `e57a686`） | `git log --since` 后计数 |
| `agent-2026-12-05.log` | 3221 行 / 1 025 585 字节，mtime 15:25:05 | `Measure-Object -Line` + `Get-ChildItem` |
| `lunac-2026-12-05.log` | 105 行 / 24 511 字节 | 同上 |
| `flutter test` | 791 → 795 → 801 → **804** passed（本窗口新增 13 条） | 每次改动后全量跑，四个点都是实测 |
| `cargo test --lib` | 955 passed / 0 failed / 7 ignored | `cargo test --lib` |
| `flutter analyze` | 每轮 0 issues | `flutter analyze` |

### 8.2 崩溃标记：`crash-*.log` 全是测试产物

本窗口新增 1 个 `crash-20261205-071839.log`。逐个查 `kind` 后确认：本轮 21 个
`agent-main\logs\crash-*.log` **全部 `kind=ffi-panic`、正文 `test-str: boom-str`**，
是 FFI panic 测试自己写的产物，不是 agent 真崩。第 4.3 节结论继续成立：拿这份目录
当崩溃率指标会一直得到假阳性。

### 8.3 本窗口最有价值发现：「重试」会回退整个工作区（已修 `e57a686`）

唯一有完整因果链的事故，两端都有证据：

| 时间 | 证据 | 内容 |
| --- | --- | --- |
| 06:46:49Z | `agent-2026-12-05.log:5055` | 我最后一次写盘的工具调用（`git commit`） |
| **06:51:17Z** | **文件系统 mtime** | 8 个源文件被同一秒改写，整体退回 `a69bd5d` |
| 06:53:35Z | `agent-2026-12-05.log:5187` | 我的下一次工具调用 —— 晚于覆写 |

两者之间**没有任何 agent 工具调用**，所以覆写不是 agent 做的。唯一能在这个空档写盘
的是用户按下的「重试」：

```
_retryFrom(entry)
  -> _model.rewindTo(entry)      // 只该动对话
  -> _revertFilesSince(kept)     // <- 实际也把文件按快照写回旧内容
     -> lunac_change_revert_since
        -> change_review::restore_snap   // fs::write(原文) 直接覆盖
```

`restore_snap` 的语义是「把这条路径写回本回合开始前的原文」，**不区分该文件是否已被
用户提交进 git**，一律覆盖。按一次重试就丢掉一个版本。

修法：`_retryFrom` 去掉 `_revertFilesSince`，只砍对话 + 作废回合渲染缓存 + 重发；
文件还原入口保留在气泡「回退到此处」与 `/undo`（那两处语义确实是连文件一起回）。
回归测试 `test/chat_retry_no_file_revert_test.dart` 用源码断言钉住。

**方法论结论**：这次一开始被误判成「git 工作区回退」，因为只看 `git status` 没对时间线。
凡遇到「文件自己变回去了」，第一步应把**文件 mtime 与 agent 最后一条写盘日志对齐**。

### 8.4 并行会话（A1 物理隔离，`6c23cb1`）

| 层 | 改动 | 验证 |
| --- | --- | --- |
| Rust 槽位 | `normalize_slot` 扩到 `chat<N>`；`apply_slot_env` 为并行槽单独分支（日志/落盘/worktree 独立）；`stop_all_slots` 改为以登记表为准，避免孤儿进程 | `cargo test --lib` 955 passed，新增 2 条断言 |
| Dart 通道 | 新增 `bindChatSlot()` + `AgentChannel`（后台缓冲上限 4000 条） | `test/agent_chat_slot_test.dart` 6 条 |
| 面板 | `_model` 从全局单例改成 `_activeModel`；忙时新建/切换不再被拒；`dispose` 落盘并行会话 | 全量 804 passed |

**未验证（重要）**：两条并行会话的真实双进程并发没在实机跑过。6 条 Dart 测试锁的是
通道契约（不串台、不丢事件），不是真实 `agent.exe` 的并发行为，属推理层。

### 8.5 本窗口仍为空的数据

- `harness-trace.jsonl` 仍不存在，本轮新增的三个 `water_hold_*` 字段**依旧没有落盘
  样本**。第 3 节那 117 分钟仍是文本日志反推，不是指标直读。
- 第 4.2 节 `0xC000041D`：本窗口无该崩溃记录，但没做过副窗口关闭的 GUI 点验，
  只能算「未复现」，不能算「已修复」。
