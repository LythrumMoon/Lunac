---
name: plugin-authoring
description: Lunac v2 插件、AI 技能与自定义工具的官方模板与自由构建全架构规范（创建/修改插件、技能或工具前必读）
---

# Lunac v2 插件 / 技能 / 工具构建规范

**先分清你要做的是哪一种**，三者目录不同、清单不同、生效方式也不同：

| 你要做的 | 落点 | 生效方式 |
|---|---|---|
| 界面插件（新面板 / 新工具窗） | `<LUNAC_PLUGINS_DIR>/<id>/` | 设置 → 插件 → 重新扫描 |
| AI 技能（给 agent 的指令集） | `<LUNAC_AI_EXTENSIONS_DIR>/<key>/SKILL.md` | 下一轮对话自动进清单 |
| AI 自定义工具（给 agent 调的函数） | `<LUNAC_AI_EXTENSIONS_DIR>/<name>.json` | 同上，作为 `mcp__*` 工具出现 |

## 一、安装目录（宿主注入的环境变量，别自己反推）

| 变量 | 实际路径 | 放什么 |
|---|---|---|
| `LUNAC_PLUGINS_DIR` | `<Lunac 根>\plugins` | 每个插件一个文件夹 `<id>/` |
| `LUNAC_MODULES_DIR` | 同上（兼容别名，不要另作他用） | — |
| `LUNAC_AI_EXTENSIONS_DIR` | `<Lunac 根>\plugin-data\ai\extensions` | 技能 `<key>/SKILL.md`、工具 `<name>.json`、提示词 `prompts/<name>.md` |
| `LUNAC_SANDBOX_DIR` | `<Lunac 根>\sandbox\workspace` | 生成物默认落点（见 `sandbox-workspace` 技能） |

插件**私有数据**（配置、缓存、用户文件）放 `<Lunac 根>\plugin-data\<id>\`，**不要**写进插件目录本身——插件目录会在升级时被替换。不确定时读环境变量，不要按「相对 exe 的上两级」猜。

## 二、清单：`<LUNAC_PLUGINS_DIR>/<id>/lunac-plugin.json`

最小可用形状（`abi: 2`）：

```json
{
  "abi": 2,
  "id": "my-panel",
  "name": "我的面板",
  "version": "1.0.0",
  "kind": "webview",
  "ui": { "mode": "webview-local", "entry": "index.html" }
}
```

`kind` 与 `ui.mode` 的合法组合：

| `kind` | 含义 | `ui.mode` |
|---|---|---|
| `webview` | 只有界面层 | `webview-local` 或 `webview-url` |
| `sidecar` | 只有后端进程，无自绘界面 | `none` |
| `hybrid` | 界面 + 后端进程 | 任意 `ui.mode` + `sidecar` |
| `native-gui` | 独立原生窗口程序 | `native-window` |
| `asset-pack` | 纯资源包（模型 / 字体 / 音色） | `none` |
| `extension-pack` | 只装 AI 技能 / 工具 | `none`（配合 `ai` 段） |

### 2.1 `ui.mode: "webview-local"`（零工具链首选）

```json
"ui": { "mode": "webview-local", "entry": "index.html" }
```

目录里放 `index.html` + 任意 JS/CSS，或预先构建好的 React / Vue / Svelte / Solid / WASM 产物（构建产物必须随包提交，宿主不跑构建）。渲染在 Lunac 的 WebView2 窗口里，注入 `window.lunac` 桥：

```js
await lunac.kv.get("k"); await lunac.kv.set("k", v); await lunac.kv.delete("k");
lunac.theme;                      // 当前主题变量快照
await lunac.sidecar.rpc("method", payload);
await lunac.clipboard.write(text);
await lunac.shell.openUrl("https://...");
await lunac.notify("标题", "正文");
```

### 2.2 `ui.mode: "webview-url"`（自起网页服务）

```json
"ui": { "mode": "webview-url", "url": "http://127.0.0.1:${PORT}" }
```

后端可以是任何栈（Next / Nuxt / HTMX / Gradio / Streamlit / Axum / Leptos / Go Templ）。服务必须**只听 `127.0.0.1`**，端口要写进 `sidecar.allowLocalPorts` 并在 `dev.build` 里产出；`${PORT}` 由宿主分配后注入。CSP 不放宽 `connect-src`——远端请求一律走宿主命令，插件里不要 `fetch()` 外网。

### 2.3 `ui.mode: "native-window"`（自己的窗口）

```json
"ui": { "mode": "native-window" }
```

任意框架（Flutter / Qt / Electron / Tauri / WinUI / WPF / Avalonia / egui / Iced / Slint / PyQt / ImGui）。宿主在该进程的 Job Object 下启动，并注入：

`LUNAC_HOST_RPC_URL`、`LUNAC_HOST_TOKEN`（请求头 `Authorization: Bearer <token>`）、`LUNAC_THEME_JSON`、`LUNAC_DATA_DIR`、`LUNAC_PLUGIN_ID`。

### 2.4 `ui.mode: "none"`（无界面）

headless sidecar、`asset-pack`、`extension-pack` 都用它。装完就只做后端或只提供资源，不要凭空造一个空窗口。

## 三、后端：`sidecar`（语言无关）

```json
"sidecar": {
  "transport": "stdio",
  "command": "bin/server.exe",
  "args": ["--port", "${PORT}"],
  "env": { "LUNAC_LOG": "info" },
  "sha256": "64 位十六进制，钉死可执行文件本体",
  "allowLocalPorts": [0],
  "autostart": true
}
```

- `transport`：`stdio`（按行 JSON-RPC，首选）或 `http`（必须 `127.0.0.1`）。
- `command` 用**相对插件目录**的路径；`.exe` / `.py` / `.js` / `.sh` 都行，解释器由你随包带或声明在 `dev.toolchains`。
- `sha256` 必填且必须是真值——不填宿主拒绝启动，写假值等于绕过校验。
- `autostart: false` 时由界面 `lunac.sidecar.start()` 拉起；**没有面板常驻就不许 autostart**，用户关掉面板后孤儿进程没有人能停。
- 语言随意：Rust / Go / Python / Node / Bun / .NET / C++ / Shell。

## 四、`dev`（开发工具链，永不自动跑）

```json
"dev": {
  "toolchains": [
    { "name": "node", "version": "20.11.1", "url": "https://.../node.zip",
      "mirrors": ["https://npmmirror.com/..."], "sha256": "…", "extract": "zip" }
  ],
  "build": { "command": "npm ci && npm run build", "output": "dist" }
}
```

宿主**不会**自动下载或执行：用户必须在「设置 → 插件 → 开发工具链」显式授权。`mirrors` 是国内直连回退，顺序按数组走。你也不要自己联网下载工具链。

## 五、`dependencies`（运行期输入，必钉哈希）

```json
"dependencies": [
  { "type": "file",    "name": "model.bin", "url": "https://…", "mirrors": ["…"], "sha256": "…", "dest": "models/model.bin" },
  { "type": "archive", "name": "engine",    "url": "https://…", "sha256": "…", "dest": "engine", "extract": "zip" },
  { "type": "npm",     "name": "lib",       "version": "1.2.3", "sha256": "…" }
]
```

每条**必须**有 `sha256`；`mirrors` 用于国内直连失败时回退。缺哈希的依赖一律不要写——它会让「下载污染」无法被发现。

## 六、`ai`（插件自带 AI 能力）

```json
"ai": { "skills": ["skills/my-helper"], "tools": ["tools/my-tool.json"] }
```

安装时把这些内容装进 `LUNAC_AI_EXTENSIONS_DIR`，卸载时一并撤掉。技能格式见第七节，工具格式见第八节，**不要另发明格式**。

## 七、AI 技能模板：`<LUNAC_AI_EXTENSIONS_DIR>/<key>/SKILL.md`

```markdown
---
name: my-skill
description: 一句话说清「什么时候该用它」（模型靠这句判断要不要加载，写场景不写实现）
---

# 标题

## 步骤
1. …
2. …

## 输出格式
…
```

规则：`name` 与目录名一致；`description` 控制在 250 字符内（清单有总预算）；正文用祈使句，不写「你可能想……」。只读技能加 `allowed-tools: Read, Glob, Grep`；要在**独立上下文子代理**里跑才加 `context: fork`（会要审批，`plan` 档拒绝）。正文里的 `$ARGUMENTS` 会被调用方参数替换。带宽限时把脚本放技能目录里（`scripts/run.py`），宿主会在调用时列出这些文件。

## 八、AI 自定义工具模板：`<LUNAC_AI_EXTENSIONS_DIR>/<name>.json`

```json
{
  "name": "my_tool",
  "description": "做什么、什么时候该调它",
  "inputSchema": {
    "type": "object",
    "properties": { "path": { "type": "string", "description": "要处理的文件" } },
    "required": ["path"]
  },
  "handler": { "type": "shell", "command": "python scripts/run.py --path {path}" }
}
```

- `handler.type`：`shell`（`command` 里用 `{参数名}` 占位）或 `http`（`method` + `url` + 可选 `headers`；只许 `127.0.0.1` / 内网，公网一律由宿主代请求）。
- `inputSchema` 必须是合法 JSON Schema，缺 `description` 时模型会乱填参数。
- 裸 `.json` 就是工具；**`curated.json` 是技能清单的保留名，不要占用**。

## 九、v1 遗留写法（生成即错，不要照抄旧文档）

- 不要写 `window.__TAURI_INTERNALS__`、`globalThis.__lunac_host`、`window.__TAURI__`。
- 不要用 `http://lunac-plugin.localhost` 之类假域名承载插件页面。
- 不要用 v1 的 `reuse` / 面板 DOM 骨架（旧 `agent-templates/modules/README.md` 描述的那套）——v2 每个插件自带完整界面。
- 不要引入 `entry: "index.js"` + `attach/detach` 那套 v1 入口契约；v2 的界面入口是 `ui.entry`。
- 不要把插件写进主 bundle 的 import，也不要加 `id === "xxx"` 分支——卸载后必须完全不存在。

## 十、自查清单（交付前逐条过）

1. `lunac-plugin.json` 能 `JSON.parse`，`abi` 为 `2`，`id` 与目录名一致。
2. `kind` 与 `ui.mode` 组合在上表内；`ui.entry` 指向真实存在的文件。
3. 每个 `sidecar.sha256` / `dependencies[].sha256` 都是真实值。
4. 界面里没有 `fetch()` 外网，没有硬编码颜色与文案（走 `t()` 与 CSS 变量）。
5. 只在 `127.0.0.1` 起服务，端口写进 `allowLocalPorts`。
6. 卸载后 `plugins/<id>/` 与 `plugin-data/<id>/` 都清得掉，主程序不残留引用。
7. 你要交付给用户的文件用 `SendUserFile` 或 `Preview` 给出确切路径。
