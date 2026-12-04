# Agent 重复回环：只读探索漂移护栏（2026-12-01）

## 结论先行

`plugin-data/ai/history/chat.db` 里的两个长会话说明，问题**不是模型在逐字复读**，而是
agent 设计缺少「只读探索」的收束闸门：

| 会话 | 工具轮次 | 写文件轮次 | 最长只读连续 | 说明 |
| --- | --- | --- | --- | --- |
| `sess-1796044563640509`（去水印热键） | 182 | 0 | 182 轮 | 每轮都在读文件 / 查证据，从不落改动 |
| `sess-1796052497523232`（桌宠热键） | 173 | 首次写在第 120 轮 | 120 轮 | 前 228 次工具调用全是只读 |

补充事实：

- 相邻 `thinking` 文本几乎没有完全重复，工具调用也只有 6 次完全重复；
- 端点要求 `thinking` **不回灌**（带 signature 的 thinking 回灌会 400），所以每轮模型
  只能看到上一轮的 `text` 小结；
- 原系统提示要求「每轮用一行阶段小结」，模型于是每轮重新推出同一个结论并再写一行；
- `is_stuck` 只认「同工具 + 同结果头部」，每轮读不同文件的探索永远不会触发；
- `DEFAULT_MAX_TOOL_ROUNDS = 0`、`DEFAULT_TURN_BUDGET_TOKENS = 0`，没有兜底。

所以：**模型没有 token 级复读；是 agent 的上下文设计 + 缺只读闸门导致语义回环。**

## 修复

### 1. 系统提示收紧（`PERSONA_AND_STYLE`）

阶段小结只在「本轮产生了**新**结论」时写；只确认已知事实时**不写任何正文**，直接调
下一个工具。禁止换句话重述同一结论；只读轮次多时要么动手改，要么直接给最终答案；
只读 / plan 模式则给计划或最终答案，不要尝试写。

### 2. 只读探索漂移护栏（`main.rs`）

- `FILE_EDIT_TOOLS = Write / Edit / NotebookEdit / ApplyPatch`；
- 每轮工具结果回灌后计数：本轮没有任何文件编辑工具 ⇒ `no_edit_streak + 1`；
  任意一个编辑工具（成功 / 失败 / 被审批拒绝）⇒ 清零；
- 连续 **6** 轮：把提示拼进**刚 push、还没发出去**的 `tool_result` 文本内部
  （零缓存代价），要求模型停止重复阅读、立即编辑或作答；
- **不再按轮数硬停**：大型项目几十轮只读是正常工作量；2026-12-01 删除了
  `NO_EDIT_STOP_ROUNDS = 16`，收口交给 token/时间预算与用户停止；
- 纯函数 `no_edit_progress()` 单测覆盖：写文件清零、第 6 轮只提示一次、100 轮也不返回 Stop。

### 3. 与既有护栏的关系

| 护栏 | 判据 | 处置 |
| --- | --- | --- |
| `is_stuck` | 连续 4 轮单工具 + 同结果头部 | 提示换方法 |
| `fail_streak` | 连续 2 / 4 轮单工具失败 | 先提示、再硬收口 |
| `no_edit_streak` | 连续 6 轮没有文件编辑 | 只提示一次，不硬停 |
| `no_progress_rounds` | 连续 3/8 轮只有重复的证据参数 | 先提示、无新证据再收口 |

只读漂移护栏补的是「每轮读不同文件、永远不重复」的形态；三者互补，不互相替代。

## 验证

```text
core-agent cargo test   666 passed / 0 failed / 16 ignored
app-flutter/rust pet::  72 passed / 0 failed
scripts/agent-context-e2e.ps1   PASS (compaction 9/9 + no_progress rounds=8, D:\Lunac\agent.exe)
verify-v2.ps1           v2 verification passed (10/10 checks)
```

`no_edit_drift_hints_once_and_never_hard_stops` 钉住阈值与「写文件即清零 / 永不按轮数停」；
`phase_summaries_are_scoped_to_multi_round_tasks` 钉住「只写新结论」与只读收束提示。
