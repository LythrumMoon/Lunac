# 工作区预览 / 额度 / SetWorkspace（2026-12-01）

## 结论

- **预览区改为“AI 产出 / 修改”活动流**：`Write` / `Edit` / `NotebookEdit` / `ApplyPatch` 改到的每个文件，
  以及 `SendUserFile` 呈递的产出物、命令类工具新写/改动的文件，都会自动进入预览窗
  （标签 + “AI 产出与修改”列表）。不要求先选项目/工作区。
- 预览只**引用原始绝对路径**：打开的是原文件本身，不移动、不复制、不重写到沙箱；
  修改文件用 change-review 的内部旧内容快照做 diff，源文件始终原地不动。
- `change` / `file` 绝对路径标签会单独持久化（`ModuleData/plugins/sandbox/kv.json` 的
  `artifact-state`），关窗/重启后“哪些文件被 AI 动过”仍在。
- 项目/工作区选择仍保留：它只决定 agent 的 cwd 与可选的目录树；预览活动流不依赖它。
- 之前的额度、项目根只读、SetWorkspace 审批、ComputerUse 规则保持不变。

## 关键代码

| 位置 | 作用 |
| --- | --- |
| `app-flutter/rust/src/sandbox.rs` | `preview_root()` / `writable_root()`；单遍列目录 + 用量；项目根只读；重目录剪枝 |
| `app-flutter/rust/src/lib.rs` | `lunac_sandbox_*` FFI；删除 `lunac_sandbox_set_quota` |
| `app-flutter/lib/platform/sandbox.dart` | 删除 quota 模型；新增 `readOnly`；结构相等，避免每 2 秒无意义重建 |
| `app-flutter/lib/search/sandbox_panel.dart` | 项目只读徽标；项目根隐藏清空 / 新建 / 改名 / 删除；AI 产出活动流；绝对路径文件直接读原文件 |
| `app-flutter/lib/search/chat_panel.dart` | `_enqueueArtifactPreview()`：Write/Edit/ApplyPatch/Cmd 产出自动进预览；历史会话回填 |
| `app-flutter/lib/search/chat_model.dart` | `SendUserFile` 产出自动入预览队列（`auto` 不抢焦点） |
| `app-flutter/lib/search/chat/chat_approval_cards.dart` | SetWorkspace 专用审批卡标题 / 路径摘要 |
| `core-agent/src/tools.rs` | `SetWorkspace` 工具、`Ctx.workspace`、`effective_cwd` / `guard` / worktree 兼容 |
| `core-agent/src/main.rs` | 审批准入、`workspace_changed` 事件、子代理剔除、系统提示词 |
| `core-agent/src/subagent_role.rs` | `research` 角色加入 `ComputerUse` |

## release 版仍在读文件、不切工作区（2026-12-01 修复）

用户报「模型一直在读文件、思考重复、不改文件，且一开始没把工作区定位到问题目录」。
根因是 release 默认 cwd 是 `<exe>/sandbox/workspace`，模型看到绝对路径就直接
`Read/Glob/Grep`，从不调用 `SetWorkspace`。修复分三层：

1. **用户消息注入**：`task_workspace_from_prompt()` 从用户这句话里找已存在的 Windows
   绝对目录（文件退到父目录；有 `.git` 用仓库根；`src/lib/app/...` 再上收一层）。若不在
   当前工作区，就在 user 消息里加一条 `[workspace] ... SetWorkspace ...`。
2. **第一轮补钉**：第一轮只有只读调用、且没有 `SetWorkspace` 时，把同一句钉进刚生成的
   `tool_result`（零缓存代价）。
3. **硬闸**：工作区未切换前，`Read` / `Glob` / `Grep` 直接被拒，返回同一句提示；模型必须先
   `SetWorkspace`（审批卡），批准后才读。系统提示新增
   `## Start of task: workspace first (hard rule)`。

实测（部署后的 `D:\Lunac\agent.exe`，用户只说“读这个文件…”）：

```text
[agent-e2e] PASS
tools  : SetWorkspace, Read, Grep, Read, Grep
events : init, workspace_changed, workspace_hint
```

即：**第一个工具调用就是 SetWorkspace，之后才读取**。

## 回归证据

```text
core-agent cargo test                 661 passed / 0 failed / 16 ignored
lunac_core cargo test --lib           877 passed / 0 failed / 7 ignored
app-flutter flutter test              626 passed / 0 failed
app-flutter flutter analyze           No issues found!
scripts/verify-v2.ps1                 v2 verification passed (10/10 checks)
```

真实 `agent.exe` 的审批链路（`scripts/agent-e2e.ps1 -AutoApprove -StdioApproval`）：

```text
[agent-e2e] PASS
final_text : WORKSPACE-OK
tools      : SetWorkspace
events     : init,workspace_changed
control_request: {"subtype":"can_use_tool","tool_name":"SetWorkspace",
                  "input":{"path":"D:\\cc\\lunac-master", ...}}
```

部署校验（2026-12-01 12:53）：

```text
D:\Lunac\agent.exe      10,356,660  (core-agent release)
D:\Lunac\lunac_core.dll 44,327,891  (flutter build windows --release)
D:\Lunac\data\app.so     9,798,536  (Dart 产物)
D:\Lunac\lunac.exe       已启动，PID 11540
```

新增/更新的关键用例：

- `sandbox::tests::preview_root_follows_project_and_is_read_only`
- `sandbox::tests::list_does_not_descend_into_heavy_dirs_but_still_counts_them`
- `tools::tests::set_workspace_switches_effective_cwd_and_guard`
- `tools::tests::set_workspace_approval_and_gating`
- `system/workspace_changed queues the approved workspace path`（Dart）
- `project workspace is read-only: no clear or new-file actions`（Flutter）
