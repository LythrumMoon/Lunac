# Lunac v2 目录与扩展规范（唯一权威）

本文件是随包预置内容的统一说明。`agent-templates/` 是**仓库侧**的来源目录；安装后实际生效的是
Lunac 根目录下的六个桶（CMD-047A）。路径一律从宿主注入的环境变量读，不要按「相对 exe 往上两级」猜。

```text
<Lunac 根>/
  config/
  plugins/<id>/
  plugin-data/ai/extensions/
  runtime/
  sandbox/workspace/{docs,code,media,data,scratch}/
  cache/
```

## 一、六个桶

| 桶 | 安装后路径 | 放什么 | 谁写 |
|---|---|---|---|
| 配置 | `config\` | `ai.json`、插件信任、外观等用户配置 | 宿主 / 用户 |
| 插件 | `plugins\<id>\` | 每个插件一个文件夹：`lunac-plugin.json` + 入口 | 插件市场 / AI（按 `plugin-authoring` 技能） |
| 插件数据 | `plugin-data\` | 插件私有数据 `plugin-data\<id>\`；AI 数据在 `plugin-data\ai\`（`extensions\` 技能与工具、`history\`、`memory\`、`tasks\`） | 插件 / 宿主 / AI |
| 运行时 | `runtime\` | 索引、启动器注册表、临时运行时状态 | 宿主 |
| 沙箱 | `sandbox\workspace\` | 生成物（`docs` / `code` / `media` / `data` / `scratch`） | AI |
| 缓存 | `cache\` | 日志、更新包、可随时删除的缓存 | 宿主 |

`temp\` 与 `ModuleData\` 是 v1 旧布局，已由一次性迁移搬到上面六个桶；新代码不得再写入。

## 二、Lunac 插件

- 落点：`<LUNAC_PLUGINS_DIR>\<id>\`（默认 `<Lunac 根>\plugins`）。
- 清单：`lunac-plugin.json`，`abi: 2`；`kind` 取 `webview` / `sidecar` / `hybrid` / `native-gui` /
  `asset-pack` / `extension-pack`，`ui.mode` 取 `webview-local` / `webview-url` / `native-window` / `none`。
- 插件私有数据放 `plugin-data\<id>\`，**不要**写进插件目录（升级时整目录会被替换）。
- 完整清单字段、sidecar、工具链与 UI 契约以内置技能 `plugin-authoring` 为准。

## 三、AI 技能与自定义工具

两者共用 `<LUNAC_AI_EXTENSIONS_DIR>`（默认 `<Lunac 根>\plugin-data\ai\extensions`）：

| 形态 | 落点 | 生效 |
|---|---|---|
| AI 技能 | `extensions\<key>\SKILL.md` | 下一轮对话进技能清单 |
| 自定义工具 | `extensions\<name>.json` | 作为 `mcp__<name>` 工具出现 |
| 提示词模板 | `extensions\prompts\<name>.md` | 作为 MCP prompt 出现 |

命名约定：

- 技能 `key` = 目录名，小写 kebab-case（`code-review`、`sandbox-workspace`）；`SKILL.md` 的
  frontmatter 只认 `name` / `description` / `context` / `allowed-tools`，`description` 必填且要短。
- 自定义工具的文件名用小写 snake_case，`name` 与文件名一致；工具名只用字母、数字、`-`、`_`。
  （R2 起 `system_info.json` / `weather.json` / `image_pattern_analysis.json` 不再随包默认铺盘，
  这些能力由编译进 `agent.exe` 的内置实现提供。）
- **内置 MCP 读侧工具不带冗余的 `Tool` 后缀**：`ListMcpResources` / `ReadMcpResource` /
  `ListMcpPrompts` / `GetMcpPrompt`。旧的 `*Tool` 名字在分发层仍被识别，但只用于兼容，不会重新
  出现在工具表里。
- 技能 / 工具清单按名字排序后才进请求体；顺序抖动会让端点侧的前缀缓存整段失效。

## 四、沙箱：两个盒子

1. **默认沙箱盒**（用户没指定项目目录时）：`<LUNAC_SANDBOX_DIR>` = `<Lunac 根>\sandbox\workspace`。
   生成物只放四个分类目录：
   - `docs\`：报告、笔记、导出文档；
   - `code\`：脚本、原型、独立小项目（一个项目一个子目录）；
   - `media\`：图片、截图、音频、视频；
   - `data\`：CSV、JSON、SQLite、数据集。
2. **授权项目工作区**（模式 3）：用户明确要求做某个本地工程时，经 `SetWorkspace` 审批后，
   读写都落在该项目根；预览区跟随它，可编辑、可看 diff、可用终端。

两个盒子共用的临时区：**`<LUNAC_SANDBOX_DIR>\scratch\<task>\`**。实验产物、二分副本、备份、
扫描缓存一律放这里，绝不写进被操作的目录，也不写进项目工作区。详细交付规则见内置技能
`sandbox-workspace`；模组冲突处置见 `mod-conflict`；阅读插件来源规则见 `resource-hub`。

## 五、随包内容

R2 起 `extensions/local/` **不再随包**铺任何默认工具 JSON：8 个内置技能与默认工具实现都通过
`include_str!` 编译进 `agent.exe` / `lunac_core.dll`，安装目录里不铺 `skills\` 副本，也不铺
`system_info.json` / `weather.json` / `image_pattern_analysis.json`。本目录的 `*.example` 与说明
文档同样不会进安装包。新增 / 修改随包内容后，按 `scripts\build-release-v2.ps1` 的硬门槛复跑一次
发布构建。
