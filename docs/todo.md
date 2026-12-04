# 待办事项（2026-11-20 重整版）

> **重点待办（Priority Track，2026-12-03 提权）**：下一代 Agent 后端架构重构、Edge 边界治理、统一认知底座（`Node + Edge`）与阶段量化实机验收已提权为重点待办，详见 [`todo-next-gen.md`](./todo-next-gen.md) 与总路线蓝图 [`unified-mind-architecture.md`](./unified-mind-architecture.md)。

> **本文档是什么**：Lunac 当前**真正还要做**的事项。只保留可执行条目；旧版 793 KB 的
> 全过程记录、调研原文与已完成项已整体归档到
> [`archive/todo-2026-11-20-full.md`](./archive/todo-2026-11-20-full.md)，
> 需要取证时按旧编号（如 `§待办 3-25`）在归档文件里搜索。
>
> **重整原则**：
> 1. 已完成、已闭环、已验收的条目不再留在本文；细节在归档与 git 记录里。
> 2. 一条只写「现在要做什么 + 验收口径 + 落点」，不重复历史推理。
> 3. 优先级只按本文顺序；P0 不做完不排 P1。
> 4. 新规则仍然写入 `code-standards.md` / `forbidden.md` / `testing.md` / `logging.md` /
>    `ui-style.md`，不要写回归档。

---

## 0.1 2026-11-22 用户 14 项清单（本轮落地）

| # | 需求 | 状态 / 落点 |
| --- | --- | --- |
| 1 | AI 插件附件：拖动 / 粘贴、胶囊锁定、光标不在文件名里 | 已改：附件移出正文，输入框上方 `InputChip` 胶囊（只读 + × 移除）；粘贴走 `readClipboardPayload`（文件 + 截图）；`chat_panel.dart`，测试 `chat_attachment_test.dart` |
| 2 | 同一图片反复编码、堆 `temp`、每次唤出都新增 | 已改：内容寻址 `temp\clipboard\<指纹>.bmp`，同内容复用；旧 `clipboard-*.bmp` 顺带清理；`clipboard_payload.rs`，测试 `identical_images_reuse_one_content_addressed_file` |
| 3 | 「关闭所有附件」图标改 × | 已改：`attachment_drawer_main.dart` → `Icons.close` |
| 4 | 所有插件 / 应用支持拼音 + 英文模糊 | 已改：启动器条目加英文子序列；新增 `lunac_text_match` + Dart `textMatches`，音乐曲库筛选接入；Rust / Dart 双侧测试 |
| 5-1 | 换模型不依赖模型文件夹里生成的脚本 / 图片 | 已核：模型切换只写 `config/pet.json`；引擎来自 `<exe>\Modules\pet\engine`，不读模型目录里的脚本 |
| 5-2 | 关桌宠后 WebView2 未退出；强杀 WebView2 不自动恢复 | 已改：`WM_DESTROY` 显式 `ICoreWebView2Controller::Close`；新增 `ProcessFailed` → `WM_PET_REBUILD`（1.5s 节流）原地重建。**真机冒烟**：退出后 `msedgewebview2` 归零；强杀后重新长出 6 个进程，日志 `webview process failed; rebuilding` → `webview rebuilt`；无 `crash-*` |
| 5-3 | 换模型闪一下又丢失 | 已改：`applySeq` 令牌丢弃过期挂载；`mountLive2D` 返回后再校验一次 |
| 5-4 | 关一次桌宠后完全打不开 | 已改：`PET_GEN` 代数 + `PET_STARTING`，旧线程退出不再清掉新窗口的 HWND / OPEN |
| 5-5 | Alt+滚轮缩放 / Alt+左键调聚焦点 / 左键拖窗口 / 改模型 | 已改：JS 手势按 Alt 分流；右键菜单新增「更换模型…」（直接调系统选择框）；聚焦点落 `offset_x/offset_y` |
| 5-6 | 热键页缺开关 | 已改：`PetHotkey.enabled` + 每行 Switch，落 `lunac.hotkeys.json`；测试 `pet_hotkey_test.dart` |
| 5-7 | 桌宠控制台（Flutter）与显示窗（WebView）两套框架 | **已统一到 WebView**（用户 2026-11-22 选 2）：控制台变成桌宠 WebView 内的覆盖层（形象/热键/动作/主动/语音/人格/调试），Windows 上不再开独立 Flutter 面板；`PetPanel` 只留无原生桥回退。详见 [`pet-architecture.md`](./pet-architecture.md) |
| 6 | 闪退次数多 | 已加**闪退日志**（`docs/crash-logs.md`）：Dart 未捕获 / FlutterError / panic / 原生 minidump / 上次异常退出；并修掉日志里抓到的 `Isolate.run` 捕获 `_Timer` 崩溃（`isolate_jobs.dart` + 架构守卫测试） |
| 7 | 安装包没有版本号 | 说明：`LunacAuditInstallerProbe-Setup.exe` 是安装器回归测试的临时探针（覆盖 `OutputBaseFilename`），已删除；正式包为 `Lunac-<version>-Setup.exe`（ISS `AppVersion` + `OutputBaseFilename` 都取 `MyAppVersion`） |
| 8 | AI 预览区保留上次状态 | 已改：`preview_state.dart` 编解码 + `sandbox_panel` 落 `plugin_kv('sandbox','preview-state')`；测试 `preview_state_test.dart` |
| 9 | 调音设置关插件后回默认 | 已改：`TuningPage` 关闭前补提交未落盘的 120ms 节流草稿（`_dirty` + dispose flush）；DSP 配置本身仍落 `config/tuning.json`。**单测**：`tuning_page_test` 只触发 `onChanged`（不触发 `onChangeEnd`）后立即卸载，断言补提交的草稿 `preamp=1.5`。**真机冒烟**：设 `preamp=-3.5` → 开关音乐插件 → 读回仍为 `-3.5` |
| 10 | 切歌 / 换队列不应跳转歌单 | 已核 + 测试钉住：`music_panel_test.dart` 断言「下一首」前后 `ScrollController.pixels` 不变 |
| 11 | 右键菜单「添加到队列」+ 分隔线 | 已改：`_addToPlayQueue` + `PopupMenuDivider`；测试 `music_panel_test.dart` |
| 12 | 创建队列弹窗支持 Ctrl+A / Shift 连选 | 已改：勾选态 `_togglePickAll` / `_pickAnchor` + 范围选择；测试同上 |
| 13 | 播放中关音乐插件闪退 | 已改：`plugin_teardown.dart` 关窗前等待面板收工（音乐引擎 / 转换任务）；原生 `WM_CLOSE` 改成先请 Dart 卸载（`closeRequested`），超时才强拆；`plugin_window.cpp/.h`。**真机冒烟**：播放静音 WAV 时发 `WM_CLOSE`，日志 `closeRequested` → `teardown quiesced=true`，进程存活、无 `crash-*` |
| 14 | 播放条布局 | 已改：左 540px 组合按钮（浅色、无分界线、提示可点）；右侧六个控制键 + 队列 + 主题色进度条；停止键右侧的小窗按钮会把**窗口本身**缩成 360×148（原生 `miniOn/miniOff`），再点恢复原矩形。冒烟实测 `1280×720 → 360×148 → 1280×720` |

---

## 0. 当前基线（2026-11-20）

- **主线**：v2（`app-flutter/`，Flutter + Rust cdylib）为当前开发主线；v1（`app/`，Tauri）
  冻结保留，只修阻断性缺陷。
- **共享内核**：`core-agent/`（agent）、`indexer/`、`tuning-engine/`、`app-flutter/rust/`。
- **最近完成的检查（2026-11-21）**：
  - `flutter analyze`：0 issue；`flutter test`：**320 passed**
  - `app-flutter/rust`：`cargo check --release` **0 warning**；`cargo test --lib`
    **605 passed / 0 failed / 7 ignored**
  - `core-agent`：`cargo test --offline` **509 passed / 0 failed / 16 ignored**，0 warning
  - `scripts\build-release-v2.ps1`：**exit 0、日志 0 warning**，产出
    `release\Lunac-1.0.0-Setup.exe`（约 21.6 MB），包内含 `agent.exe`、无 `cli.exe`
- **本轮已完成（2026-11-20）**：
  - 设置界面标题栏可拖动；
  - 历史回写保留用户提问、任务抽屉改用内容概括命名；
  - 新增图书馆式检索库（日期 → 对话 → 任务 → 操作，标签 + 优先级）；
  - 长期记忆接同一套索引，额度提高到 24000 / 16000 / 4000；
  - 清理全部 Rust 构建 warning；修复 `core-agent/src/main.rs` 的 U+FFFD 乱码；
  - `app-flutter/`、`indexer/`、`core-agent` 新模块、v2 脚本与文档已提交
    （commit `ac60e32`），不再只存在于工作副本；
  - 稳定两个环境依赖测试：ruleset 回环请求改 `.no_proxy()`，ConPTY 用例转
    `#[ignore]`（真机用 `--ignored` 跑）；
  - 新增 `scripts/verify-v2.ps1` 一键验收入口，并已实跑通过。
- **2026-11-21 优化收口**（详见 §6）：
  - 构建脚本加入 **0 warning 守门**（`-AllowWarnings` 可放行），core-agent 测试告警清零；
  - `chat_history` 改 SQLite（`ModuleData/history/chat.db`），历史列表改轻量元数据 +
    点开再读完整会话；
  - `library.db` 加 FTS5 trigram、体量统计、孤儿清理与超 32 MiB 的 `VACUUM`；
  - 记忆索引改稳定 id 差量 upsert，不再整 scope 重写；
  - 记忆注入加 `LUNAC_MEMORY_MODE=full|index` A/B 开关（默认 `full`），index 模式只注入
    2000 字目录并提示模型用 `MemorySearch` 取正文。

---

## 1. P0 阻断 / 项目卫生（先做）

### P0-0 v1 冻结纪律：不再修改 Tauri v1
- **最高优先级**：停止修改 `app/`、`app/src-tauri/` 与 v1 专用构建 / 安装链路；后续审查和修复以 Flutter v2（`app-flutter/`）及明确共享组件为范围。
- **已知状态**：`app/src-tauri/src/main.rs` 声明了 17 个当前缺失的模块，旧版 Tauri 构建失败。按用户决定，不恢复、不补写、不改 v1 代码；若未来需要恢复 v1，先由用户重新明确授权。

### P0-1 安装包在干净机 / 卸载重装场景复验
- **现状**：`build-release-v2.ps1` 已能稳定产出安装包；上一轮 `M5z-补81` 的 release
  闪退只做过符号化定位，仍需真机连续开关插件窗 / 长跑复测。
- **要做**：干净 Windows 虚拟机装一次 → 启动 → 开关设置 / 聊天 / 音乐 / 桌宠插件窗 →
  卸载 → 确认 `ModuleData`、`config`、托盘、自启动项清理干净。
- **验收**：安装、运行、卸载三份记录；无残留进程、无启动项、无崩溃 dump。

### P0-2 Linux 构建与最小验收
- **现状**：v2 目标为 Windows + Linux 双端；Linux 侧只做过环境准备，未跑完整构建。
- **要做**：按 `flutter-migration.md` 的 M4/M6 在 Linux 上跑一次
  `flutter build linux` + `cargo test` + 启动搜索/聊天；记录 GTK / WebKitGTK / 托盘差异。
- **验收**：Linux 能出包并完成搜索、AI 对话、设置三项最小闭环；缺口登记回本文。

---

## 2. P1 用户已排期（按旧编号回溯）

> 详细背景在归档 `todo-2026-11-20-full.md` 的对应编号；这里只列仍要做的事。

### §1-1 Live2D 桌宠：市场安装端到端验收
- 从插件市场安装 `pet` → 导入模型 → 显示/交互 → 卸载；重打包 `lunac-installer.nsi`
  的 `SecExtPet` 段并复验。
- 旧编号：`§待办 1-1`。

### §1-2 成本归因：修复后再对一次账
- 用修复后的某天账单重新导出平台 CSV，与 `usage-*.jsonl` 对账，确认未完成回合已补齐。
- 旧编号：`§待办 1-2`。

### §1-3 应用自更新：两个版本闭环
- 先发一个 Release，再发第二个版本；验证检查 → 下载 → 校验 → 静默安装 → 自启；
  打开 `autoInstall` 时验证免打扰路径。
- 旧编号：`§待办 1-3`。

### §1-4 桌宠 × AI 剩余项
- 复核模型目录读禁、语音输入、主动反应节流在 v2 的实际接线；未接的补到 v2。
- 旧编号：`§待办 1-4`。

### §1-5 调音 / 音乐剩余
- P6「全局生效」（虚拟声卡采集 → DSP → 回真实设备 + 双模式开关）；
- S4 AI 调参（确定性拟合在前，AI 输出必须过本地关口）；
- 在线音乐与本地文件共用同一条链的剩余发布项。
- 旧编号：`§待办 1-5`。

### §1-6 长期记忆：触发门槛与自动抽取的最终复核
- 代码侧已实现会话/时间触发与空记忆冷启动修复；还需确认 v2 的写入路径真的会触发，
  并观察新 24000 额度下的注入体积与命中率。
- 旧编号：`§待办 1-6`、`§待办 3-9`。

### §1-7 至 §1-13 对话流 / 前端改进
- `1-7` 重要判断必须在可见正文给一句结论；
- `1-8` 思考过程显示本轮改了哪些文件；
- `1-9` 前端样式改动的前后对比图；
- `1-10` 弹「问用户」卡前先输出可见总结；
- `1-11` 回合信息条按工具类别统计 + 可折叠明细；
- `1-12` 历史记录里 PowerShell/Cmd 卡片展不开（根因已定位）；
- `1-13` 默认工具集合并/精简调研。
- 注意：其中一部分 v1 已实现，v2 需要逐项核对是否仍有同等能力；旧编号见归档。

### §1-14 / §1-15 Linux 迁移与迁移期纪律
- 迁移实施已在 P0-4；迁移期「暂停 GitHub 维护 + 备份 + 文档归档」继续有效。
- 恢复对外发布前先由用户确认。

### §1-16 至 §1-19 对话流架构与输出质量
- `1-16` 对话流八条纪律落成 agent 硬约束；
- `1-17` 回合控制 + 显示状态机 + 会话状态（v2 已重做一部分，仍需对照）；
- `1-18` 桌宠 TTS 商用友好候选（audio.cpp / Qwen3-TTS）可行性；
- `1-19` 正文轻量 markdown 渲染与输出可读性（v2 已有渲染器，需补差异）。
- 旧编号见归档。

---

## 3. P2 按需重估（不做只因优先级）

### Agent / 对话
- `3-1` Agent 能力缺口剩余项（多数已落地，逐项对照工具表与 MCP 读侧）。
- `3-3` 上下文感知提示词注入：工作区 / 打开插件 / 技能目录的 v2 版本。
- `3-6` 本地「只参与决策」模型：重要节点审查 / 策展（阶段 0/1）。
- `3-22` S3 多 agent 团队：常驻角色 + 任务 DAG（分片 1-3 已实现，剩余分片）。
- `3-23` S4 持续自治 + IDE 附着：无任务休眠 / 有任务唤醒。
- `3-28` Agent 对话流 / tools / skills 对标补全（P0/P1/P2 分批落地）。

### 记忆 / 检索
- `3-24` 记忆 wiki 化：多页、互链、自愈、去矛盾、定时维护。
- 验证「只注入记忆索引 + 模型按需 `MemorySearch`」能否在 24k 额度下继续降上下文：
  开关与步骤见 §6-3，等真实会话对比结果。

### 代理 / 网络
- `3-25` 自研代理引擎：按 `acceptance-map.md` 的缺口表继续补协议。
- `3-26` 内核收口：自研为默认唯一内核，mihomo 只保留只读兼容。
- `3-27` 代理插件三段式面板的剩余交互与日志目标域名。
- `3-29` 自研引擎能力缺口清单（P0 做完再动 P1）。

### 插件 / 界面
- `3-10` 插件芯片 / 单信道方案剩余施工。
- `3-11` 插件面板「图片化 / 可视化设计 → 代码」可行性（仅调研，不施工）。
- `1-5` 音乐插件与调音页的剩余发布项。

### 沙箱 / 安全
- `3-2` 真沙箱调研结论已出；若继续，按 `sandbox-research.md` 的 W0-W3 推进。
- 新增：把 `security_ledger` / 审批原因码纳入 v2 真机验收清单。

---

## 4. 已实现、只差真机验收

> 用户 2026-10-23 裁定：真机 / 浏览器实测类**暂不强制**；恢复时按本节逐条跑。

- `§待办 2` 原表全部条目（v1 侧）。
- `3-19` `ImageMeasure` / `ImageAnnotate`：用真实截图验测量与标注输出。
- `3-20` 加密图源封面：6 个来源的列表封面 / 书架封面实际加载。
- `M5z-补80` 对话流任务大抽屉 + 插件窗标题栏：连续开关插件窗、长对话滚动。
- `M5z-补81` release 闪退：连续开关插件窗 / 长跑复测；若复现，走「关窗不销毁引擎」方案。
- 本轮新增：设置标题栏拖动、历史回写、任务标题、检索库、记忆额度——在 v2 真机走一遍。

---

## 5. 长期方向（不排期；实施前先提升为 P1）

- `§待办 4` S0–S4：搜索溯源、无头 CLI、压缩语义化、本地决策、记忆层演进、
  多 agent 团队、持续自治 + IDE 附着。
- 记忆层演进：单文件 → 互链 wiki 目录，补自愈 / 去矛盾 / 定时维护。
- 评测标尺：LoCoMo / LongMemEval / BEAM（只作参照，不接云端评测台）。

---

## 6. 本轮优化（2026-11-21 已落地）

> 旧建议 1、2、4、5、6、7、8 已实现并有测试 / 构建取证；3 的开关已落地，剩余真实会话
> 对比（按下面步骤即可跑）。

1. **warning 守门已写进脚本**：`scripts/build-release-v2.ps1` 会收集 cargo / flutter
   输出，出现 `warning:` 直接失败；确需放行时传 `-AllowWarnings`。最近一次完整构建
   `exit 0`、日志 **0 warning**。
2. **检索库可观测性**：`library::stats` + FFI `lunac_library_stats`
   返回 `entries / sessions / tasks / dbBytes`；每次进程启动在日志里记一行
   `library: entries=… sessions=… tasks=… db=… bytes`。
3. **记忆注入 A/B（开关已落地，待真实会话对比）**：`LUNAC_MEMORY_MODE=full|index`
   （默认 `full`，行为与改造前逐字节一致）。
   - `full`：24k 整段注入。
   - `index`：只注入目录（页名 + 每条首行前 80 字，总长硬顶 2000 字），并提示模型
     在依赖记忆前调用 `MemorySearch` 取命中条目；老格式（没有 bullet）自动退回整段注入。
   - 宿主会把环境里的同名变量原样透传给 `agent.exe`；改完需重启应用 / agent。
   - 测试：`core-agent` 的 `memory_mode_switch_and_index_directory` 覆盖解析、目录压缩、
     预算截断、full/index 文案差异与固定前缀；`app-flutter/rust` 的
     `memory_mode_env_passthrough_skips_empty_values` 覆盖透传。
   - 真实会话的对比步骤与记录表见本节末「记忆注入 A/B」。
4. **`chat_history` 已改 SQLite**：`ModuleData/history/chat.db`，`sessions` 表按 id
   upsert，只写一条会话；旧 `chat-history.v2.json` 首次升级导入一次（有
   `legacy_imported` 标记，删掉的会话不会被导回）。
5. **检索库查询已走 FTS5**：`entries_fts` 用 `tokenize='trigram'`（CJK 可检索），
   由触发器增量维护；短查询（<3 字）继续走 `LIKE`。旧库首次打开自动 `rebuild`。
6. **记忆索引增量更新**：`replace_memory_scope` 按稳定 id（`scope:p<page>:o<op>`）
   只 upsert 当前条目、删除消失条目，单 scope 写入在一个事务里完成。
7. **`library.db` 生命周期**：`library::maintain` 清理孤儿索引 / 空会话，库超过
   32 MiB 时 `PRAGMA optimize; VACUUM;`；进程内只跑一次，失败只记日志。库文件损坏
   （不是合法 SQLite）时自动备份为 `library.db.corrupt-<时间戳>` 并重建，不让检索 /
   保存历史一直报错。
8. **Flutter 历史列表已分页/轻量化**：`lunac_chat_history_meta` 只返回
   `id / title / createdAt / updatedAt / messageCount`，点开某行才通过
   `lunac_chat_history_session` 读完整 payload；分叉只取标题也用元数据。
9. **插件发布收成一条命令并带线上校验**：`scripts\publish-plugins.ps1` 新增 `-Build`
   （构建 → 拷贝/索引 → push → `gh api` 读回比对 id/version/sha256/size），
   `build-plugins.ps1` 新增 `-Publish`；zip 改可复现打包（排序 + 固定时间戳），
   内容没变时重建不再换 sha256、也不制造空提交。2026-11-21 已把 8 个插件重新发布并校验通过。
10. **对话流任务分节固定为「小待办任务 → 命令 → 小总结 → … → 大总结 → 产出物」**：
    新增默认工具 `TaskPhase`（`start` 开条 / `done` 小总结），前端按显式锚点分节；
    旧会话回退 TodoWrite 阶段，再回退「一轮一条」。任务条标题在开节时冻结，
    TodoWrite 改名不再改上一次任务；产出物从任务条移到最终大总结之后。
11. **安装包前端**：主用 **Inno Setup 6.7+ 的暗色向导**（`WizardStyle=modern dark`，页面 /
    按钮 / 标题栏全主题化）；安装目录、开机自启、桌面快捷方式合并到**同一页**；完成页有
    「Open Lunac now」（默认勾选）。最终 exe 外套一个不可见的 NSIS `/S` 兼容层，
    旧更新器的 `/S /D=` 仍能静默升级；没装 ISCC 时自动退回 NSIS MUI 深色版。
    `scripts\make-installer-art.ps1` 生成 24-bit BMP（欢迎页 / 页眉 / 小图），
    `verify-v2.ps1` 增加了 Inno/NSIS/包装层的静态守卫。

### 记忆注入 A/B（真实会话操作步骤）

1. 先跑 `full`（默认，不设变量）N 个有代表性的会话，记录每次启动日志里的
   `长期记忆已注入（N 字）`。
2. `setx LUNAC_MEMORY_MODE index`（或从终端 `set LUNAC_MEMORY_MODE=index` 后启动
   `lunac.exe`），重启应用，再跑同类的 N 个会话。先确认工具编辑器里没有禁用
   `MemorySearch`（index 模式依赖它取正文）。
3. 对比三组数：
   - 上下文体积：日志里的注入字数（`记忆注入模式：index` 会额外打一行）；
   - 检索行为：`MemorySearch 命中 … 条` 的调用次数与 `reason=ok` 比例；
   - 答对率：同一批问题的人工判定（正确 / 漏答 / 编造）。
4. 结果写入下表；没有明显答对率下降就保留 `index`，否则回 `full`。

| 日期 | 模式 | 会话数 | 平均注入字数 | MemorySearch 调用 | 答对率 | 结论 |
|---|---|---|---|---|---|---|
| 2026-11-21 | full（合成 24k 语料） | — | 22817 | — | — | 单测基线 |
| 2026-11-21 | index（同上） | — | 2784（目录 2051） | — | — | 体积降到 12.2% |
| 待填 | full（真实会话） | | | | | |
| 待填 | index（真实会话） | | | | | |

> 合成语料那一行由 `core-agent` 单测
> `index_mode_shrinks_a_full_memory_block` 实测（`cargo test --offline … -- --nocapture`），
> 只证明上下文占用；答对率必须用真实会话按上面步骤补。

验收口径（最近实跑）：

- `powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1` → 通过
- `flutter test`：**320 passed**
- `cargo test --lib`（`app-flutter/rust`）：**605 passed / 0 failed / 7 ignored**
- `cargo test --offline`（`core-agent`）：**509 passed / 0 failed / 16 ignored**，0 warning
- `scripts\build-release-v2.ps1`：**exit 0 / 0 warning**，产出
  `release\Lunac-1.0.0-Setup.exe`

---

## 7. 旧编号怎么查

- 旧版全文：[`archive/todo-2026-11-20-full.md`](./archive/todo-2026-11-20-full.md)
- 查法：在归档文件里搜索 `§待办 1-6`、`§待办 3-25` 等编号；本文只保留行动项，
  历史取证、实测数字、已废弃方案都在归档里。

---

## 8. 2026-12-03 待办（结束态对齐 / 问答分页 / 审批卡锚位 / 对话流归位 — 已全部落地并通过 CMD-078 ~ CMD-081 & E2E-082）

- [x] **1. 修复「后端回合已结束但前端仍卡在运行态」的状态不同步** (`CMD-079`)
  - 现象（2026-12-02 实测截图）：AI 已输出最终总结，队列立即插入消息也收到后端回执「这条插入没赶上本轮（回合已结束）」，但前端任务头加载圈仍在旋转、右下角仍是停止按钮 `■`。
  - 方向：排查 `chat_model.dart` / `agent.rs` 在 `control_response`（含 `AskUserQuestion`）之后 `result` 事件的消费链路，同时在收到 `steer_dropped`（回合已结束）等明确终态信号时强制把前端 `busy` 归零并收束当前任务头。
- [x] **2. `AskUserQuestion` 交互卡与「已回答」卡片升级为单页翻页 + 去重显示** (`CMD-079`)
  - **提问态（未回答）**：对齐 v1，多题时**每次只显示 1 页（1 道题）**，底部提供「上一页 / 下一页」与页码（如 `1 / 4`），最后一页才显示「提交回答」（保留单选/多选 + 可选补充说明）。
  - **已回答态（提交后）**：做成**可展开下拉卡片**；收起时显示简洁标题（如 `已回答 4 个问题`），展开后同样采用**单页翻页（每页只显示 1 个原问题 + 对应回答）**，通过「上一页 / 下一页」切换其它题，不再把 4 个回答挤成一行且丢失原问题。
  - **去重**：对 `AskUserQuestion` 这类特殊交互工具，不再在「执行过程」工具列表里重复显示它的工具调用/回包行，统一只由对话流里的「已回答」下拉卡片承载。
- [x] **3. 审批卡与 `AskUserQuestion` 提问卡锚定位置回归 v1** (`CMD-079`)
  - 待用户确认的特殊审批卡（`AskUserQuestion`、命令审批、文件审批、更换工作区审批等）不再插在对话流滚动区里被顶走，而是回归 **v1 固定锚位：放置在底部输入框与「待办 / 改动文件 / 后台」浮窗之间的固定停靠区**，用户一眼可见、随手点完即消失。
- [x] **4. 「已回答」卡片严格归入对应轮次的对话流时间线** (`CMD-079`)
  - 提交回答后生成的「已回答」下拉卡片，按发生时间顺序排在**该轮执行过程时间线内的对应位置**，随该轮完成后一起折叠进单行「执行过程」，绝不孤立飘在总任务外面；总任务最后只干净呈现最终总输出。
- [x] **5. 文件粘贴区回归主搜索窗同一 Flutter 引擎（动态左扩缩，告别双引擎同步 Bug）** (`CMD-078`)
  - 现象：独立 `AttachmentWindow`（第二引擎 + 独立 HWND）仍偶发贴图/双热键后未弹出或不同步问题，且额外占用 ~50 MB 内存。
  - 方案：复用 `CMD-065` 已验证成功的「单窗口动态向左扩缩」机制（在 `FlutterWindow` 增加 `ExpandLeft(drawerWidth)` / `CollapseLeft()`）：
    - 无附件时主窗口保持纯搜索框宽度，Flutter 侧不挂载左侧抽屉（左边 **0 像素多余视窗**，彻底解决旧单引擎“没内容也渲染左边视窗”的问题）；
    - 检测到附件时主窗口向左精准扩出抽屉宽度（搜索框屏幕坐标纹丝不动），同引擎同帧渲染左侧附件区；
    - 清空最后一个附件或隐藏窗口时立刻左缩复原，并可逐步淘汰独立 `AttachmentWindow` 双引擎。
- [x] **6. 修复总输出 Markdown 表格宽度与外层圆角卡片不对齐** (`CMD-080`)
  - 现象：外层圆角框占满 100% 宽度，但内部 `Table` 按内容收缩导致右侧大片空洞、表头背景截断。
  - 方案：最后一列自适应 `FlexColumnWidth()` 撑满卡片右边界（超宽时保持横向滚动），使表头与分隔线严丝合缝。
- [x] **7. 对话框与对话流图片缩略图预览（仿 Antigravity 效果）** (`CMD-080`)
  - 输入框顶部：粘贴/添加图片时直接渲染圆角缩略图（带 `×` 移除，点击在预览区查看大图）。
  - 对话流用户消息气泡：发出的带图消息同步渲染圆角图片缩略图，点击在预览区打开原图。
- [x] **8. 深色输入框一体化快捷栏 + `ai.json` 多模型管理重构** (`CMD-078`, `CMD-080`)
  - **输入框内无分界线底栏**（融入深色输入框卡片内部，独立于最下方「用量与成本」条）：
    - 左侧：`+` 添加文件/图片图标 + 当前模型与思考力度选择器（悬浮/点开切换具体模型的思考力度 `关闭 / 低 / 中 / 高`）；
    - 右侧：命令审批模式选择器（Icon + 名字 + 描述下拉）+ 发送/停止按钮。
  - **多模型持久化与设置重构**：`ai.json` 支持多模型列表存储（向后兼容现有字段）；AI 设置「模型」分页左上角提供 `+ 新增模型`，列表展示已保存模型并带「编辑（弹出独立表单面板）」「删除」Icon 按钮。
- [x] **9. 清理冲突权限档与精简 AI 设置分类** (`CMD-078`, `CMD-080`)
  - 删除与双盒沙箱冲突的旧 `profile`（只读/项目/本机）权限档及相关代码、去掉冗余的全局「打开思考」开关。
  - AI 设置侧栏移除「权限」与「工作区」两个分类（工作区由左工作区掌控，命令审批已迁至输入框右下角），精简为 5 栏：`模型 / 工具 / 技能 / 人格 / 用量与成本`。
- [x] **10. 精简对话顶栏 + 重构总输出左端亮色操作与指标行** (`CMD-080`)
  - 删除对话区左上角模型名称与右上角单轮 token 计数。
  - 总输出正文下方**左端置顶**放置亮色操作与性能指标行：`[亮色复制 Icon] [亮色 Fork Icon] · <输出 tokens> · <tok/s 速度> · <耗时>`（悬停显示输入/缓存/输出完整明细）。
- [x] **11. 多预设人格编辑与切换系统（参照 Trae，明确 AI 与桌宠边界）** (`CMD-078`, `CMD-081`)
  - **边界划清**：AI 主对话人格（固定前缀注入 `main` 槽位，重专业/文风/约束）与桌宠人格（仅作用于 `pet` 槽位及主动反应，含 `PetGrowth`/`PetPersonaSuggest` 成长演化）互不污染；每条人格标记适用范围 `AI 对话` / `桌宠` / `通用`。
  - **统一存储与兼容**：`config/personas.json` 存多套人格预设（名称、适用范围、角色定位、特色提示词、8,000 字预算提示、可选绑定默认思考力度/桌宠关联），切换时自动同步回写 `config/persona.md`（AI）与 `config/pet-persona.md`（桌宠），100% 兼容现有后端。
  - **双入口交互**：
    - 对话框**左上角**放置「人格快速切换」下拉（正好承接删掉模型名后的位置，切换后平滑生效并保护缓存）；
    - AI 设置「人格」分页改为与「模型」一致的列表样式（左上 `+ 新增人格`，列表项含范围徽标、编辑独立面板、删除图标）；桌宠控制台人格页共享同一数据源中标记为 `桌宠`/`通用` 的人格。

---

## 9. 2026-12-03 新增前端与多会话工作区待办（已全部落地并通过 CMD-097 ~ CMD-098）

- [x] **1. 扩大 AI 插件默认窗口尺寸（升级默认 `1280×720` → `1440×860`）** (`CMD-097`)
  - 现状：默认 `1280×720` 在展开左侧预览工作区与新深色输入框底栏后高度与宽度偏局促。
  - 方案：已调大 `chat` / `sandbox` 默认尺寸至 `1440×860` 并在 C++ 侧自适应钳位至屏幕可见工作区 92%（小屏不裁切）。
- [x] **2. 左侧常驻多会话并行栏（仿 Antigravity）+ 应用退出后未完成任务断点续跑** (`CMD-097`, `CMD-098`)
  - **多会话并行架构**：新增 `ChatSessionSidebar` 常驻窗口最左端（宽度 224px、可折叠），支持多会话状态展示（`运行中` / `待审批` / `可断点续跑` / 已完成）与无损内存快照切换。
  - **跨重启断点续跑**：`chat.db` 持久化 `workspace` / `status` / `modifiedFiles` / `interruptedPrompt`，运行中退出自动标记 `resumable`，下次启动后一键「续跑」恢复上下文并继续执行。
- [x] **3. 预览工作区展开时自动折叠左会话栏，并在工作区内以三层树形结构呈现** (`CMD-098`)
  - 左侧预览工作区展开时自动折叠独立左会话栏（释放 0px 冗余宽度），并将多会话收纳进 `SandboxPanel` 的「会话」页签，采用三层 `-`/`+` 折叠树结构（点击文件叶节点直接打开预览代码/Diff）：
    ```text
    - [xx项目（绑定的工作区名称）]
      - [并行会话 A（可同时有多个并行会话）]
        - [该会话对应修改的文件 1]
        - [该会话对应修改的文件 2]
      - [并行会话 B]
        - [该会话对应修改的文件 3]
    ```
