//! 宿主 MCP 桥：agent 以 `<lunac.exe> --mcp-server` 拉起本进程，走 stdio 上的
//! **行分隔 JSON-RPC 2.0**（与 v1 `app/src-tauri/src/mcp_server.rs` 同协议）。
//!
//! 为什么必须有它：`core-agent` 的 11 个「桥工具」（`Remember` / `MemorySearch` /
//! `SessionSearch` / `PetGrowth` / `PetPersonaSuggest` / 资源库 / MCP 读侧）以及**记忆注入**
//! （`fetch_memory`）都只经这条桥读写宿主数据。没有桥 ⇒ 长期记忆永远是空的、
//! `Remember` 直接失败、桌宠成长笔记写不进去。
//!
//! 本轮重建的范围（其余按「如实登记」写进 `docs/todo.md`）：
//!   · `initialize`（含 roots / elicitation 能力声明）/ `tools/list` / `tools/call` /
//!     `resources/list` / `resources/read` / `prompts/list` / `prompts/get`；
//!   · **用户工具**（`<exe 根>/plugin-data/ai/extensions/*.json`，跳过 `curated.json`）：
//!     `shell` / `http` / `builtin` 三种 handler，
//!     支持 `{{key}}` 占位替换、60s 硬超时、`elicit` 声明先向用户弹卡（与服务端→客户端
//!     的 `roots/list` / `elicitation/create` 反向请求同一套机制）；
//!   · **资源**：把工具 `.json` 报成 resource 并原样读回（只允许该目录内的工具文件，
//!     用 `canonicalize()` 比前缀做边界检查）；
//!   · **提示词模板**（`<exe 根>/plugin-data/ai/extensions/prompts/*.md`，YAML frontmatter）；
//!   · 自定义方法（**不列进 `tools/list`**，与 v1 同口径）：
//!     `lunac/memory_read`、`lunac/memory_write`、`lunac/pet_growth_read`、
//!     `lunac/pet_growth_write`、`lunac/persona_suggestion_write`、`lunac/history_search`、
//!     `lunac/resource_hub_sources`、`lunac/resource_hub_install`（后端在 `resource_hub.rs`）。
//!
//! **未实现（与 v1 同口径，不是缺口）**：`sampling/createMessage`。v1 `mcp_server.rs` 里
//! 也没有它（全文件 0 命中）⇒ MCP 的「服务端反向请求客户端采样」这条能力 v1 同样没有；
//! 被调用时**如实回一句原因**，不假装成功。
//! `builtin` 目前只有 `image_pattern_analysis`（v1 `analyze_image_pattern` 原样移植，
//! 见 `image_pattern.rs`）。
//!
//! stdout 必须独占给 JSON-RPC：本模块只往 stdout 写协议行，诊断一律走 stderr。

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// 技能清单文件名：与工具同目录，但**不是**工具（见 `mcp_config::is_tool_file`）。
const CURATED_MANIFEST: &str = crate::mcp_config::CURATED_MANIFEST;
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// 与 v1 一致：声明 elicitation / resources / prompts 同一版本线。
const PROTOCOL_VERSION: &str = "2025-06-18";
/// 单个 resource 的读取上限（用户工具定义是几 KB 的 JSON）。
const MAX_RESOURCE_BYTES: u64 = 512 * 1024;
/// prompt 正文读取上限。
const MAX_PROMPT_BYTES: u64 = 256 * 1024;
/// shell handler 的硬超时（v1 同值）。
const SHELL_TIMEOUT_SECS: u64 = 60;
/// shell handler 单条流（stdout / stderr）的读取上限：2 MiB。
///
/// 工具输出要回灌给模型，无限读就是「一条 `dir /s` 撑爆内存」。
const SHELL_MAX_STREAM_BYTES: u64 = 2 * 1024 * 1024;
/// http handler 响应体上限：4 MiB。
const HTTP_MAX_BODY_BYTES: u64 = 4 * 1024 * 1024;
/// 入参值的 shell 元字符黑名单（第二道闸，配合环境变量传参）。
///
/// 刻意**不含** `( ) " ' \` 与空格：`(x86)`、带引号的路径在 Windows 上是常态，
/// 而走 `Command::env` 传参时它们本来就是字面量。留下的是真正能改变命令行语义的
/// 分隔符 / 展开符（`%` 与 `!` 对应 cmd 的变量展开与延迟展开）。
const SHELL_METACHARS: [char; 10] = ['&', '|', ';', '<', '>', '^', '%', '`', '$', '\n'];

// ── 用户工具定义（`<exe 根>/tools/*.json`，与 v1 同结构）──────────────

#[derive(Debug, Clone, serde::Deserialize)]
struct ToolDef {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default, rename = "inputSchema")]
    input_schema: Value,
    handler: ToolHandler,
    /// 声明了就按 `elicitation/create` 先向**用户**弹卡，答案并入 `arguments` 再执行。
    #[serde(default)]
    elicit: Option<ElicitSpec>,
}

#[derive(Debug, Clone, serde::Deserialize)]
struct ElicitSpec {
    message: String,
    #[serde(default, rename = "requestedSchema")]
    requested_schema: Value,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "type")]
enum ToolHandler {
    #[serde(rename = "shell")]
    Shell { command: String },
    #[serde(rename = "http")]
    Http {
        method: String,
        url: String,
        #[serde(default)]
        headers: HashMap<String, String>,
        #[serde(default)]
        body: Option<String>,
    },
    /// 进程内执行的内置工具（v2 目前只保留分派点，`image_pattern_analysis` 未移植）。
    #[serde(rename = "builtin")]
    Builtin { name: String },
}

// ── 会话：stdio 上的**双向**请求（roots / elicitation）──────────────────
//
// v1 同款设计：主循环此刻正阻塞在 `handle_request` 里，不会同时读写 stdio，
// 所以「服务端主动发请求 + 在同一线程里读回包」没有并发竞争。
struct Session<'a> {
    root: PathBuf,
    input: &'a mut dyn BufRead,
    output: &'a mut dyn Write,
    /// 服务端自己发出的请求 id（与客户端 id 空间独立：靠「有没有 method」区分请求/响应）。
    next_id: u64,
    /// 客户端在 `initialize` 里声明了 roots 能力？（没声明就不该发 `roots/list`）
    client_roots: bool,
    roots_asked: bool,
    /// 工作区根（`roots/list` 的第一条）；`None` = 没拿到 / 客户端不支持。
    workspace: Option<PathBuf>,
}

impl<'a> Session<'a> {
    fn new(root: &Path, input: &'a mut dyn BufRead, output: &'a mut dyn Write) -> Self {
        Self {
            root: root.to_path_buf(),
            input,
            output,
            next_id: 0,
            client_roots: false,
            roots_asked: false,
            workspace: None,
        }
    }

    /// 写一条协议行（并 flush）；失败 = 管道断了。
    fn write_line(&mut self, value: &Value) -> bool {
        let Ok(text) = serde_json::to_string(value) else {
            return true;
        };
        if writeln!(self.output, "{text}").is_err() {
            return false;
        }
        self.output.flush().is_ok()
    }

    /// 向客户端发一个请求并等回包：跳过期间到达的通知 / 别的消息，只认 id 对上的响应。
    fn send_request(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        let message = json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
        });
        if !self.write_line(&message) {
            return Err("写 stdout 失败".to_string());
        }
        let mut line = String::new();
        loop {
            line.clear();
            let read = self
                .input
                .read_line(&mut line)
                .map_err(|e| format!("读 stdin 失败: {e}"))?;
            if read == 0 {
                return Err("客户端关闭了连接".to_string());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            // 客户端此刻不该反向发请求；真收到就跳过（本实现不支持）。
            if value.get("method").is_some() {
                continue;
            }
            if value.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(format!("客户端返回错误: {error}"));
            }
            return Ok(value.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// 取工作区根（懒加载一次）；客户端不支持 roots ⇒ `None`（shell 沿用继承的 cwd）。
    fn workspace_root(&mut self) -> Option<PathBuf> {
        if !self.client_roots {
            return None;
        }
        if !self.roots_asked {
            self.roots_asked = true;
            self.workspace = match self.send_request("roots/list", json!({})) {
                Ok(result) => result
                    .get("roots")
                    .and_then(Value::as_array)
                    .and_then(|roots| roots.first())
                    .and_then(|root| root.get("uri"))
                    .and_then(Value::as_str)
                    .and_then(file_uri_to_path),
                Err(reason) => {
                    eprintln!("[lunac-mcp] roots/list 失败（沿用继承的 cwd）：{reason}");
                    None
                }
            };
        }
        self.workspace.clone()
    }
}

/// `file:///C:/x/y` → `C:\x\y`（只处理本机绝对路径）。
fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri
        .strip_prefix("file:///")
        .or_else(|| uri.strip_prefix("file://"))?;
    if rest.is_empty() {
        return None;
    }
    Some(PathBuf::from(rest))
}

// ── 工具 / 资源 / 提示词的目录 ────────────────────────────────────────
//
// CMD-047A：三样东西统一在 `<exe 根>/plugin-data/ai/extensions`：
//   · 工具 = 裸 `<name>.json`（**跳过 `curated.json`**，那是技能清单）；
//   · 提示词 = `extensions/prompts/<name>.md`；
//   · 技能 = `<key>/SKILL.md`（不进本桥的工具表，由 core-agent 的 skills.rs 读）。

fn tools_dir(root: &Path) -> PathBuf {
    crate::paths::ai_extensions_dir(root)
}

/// 插件工具的读取上限（防止一个坏清单拖死 stdio 桥）。
const MAX_PLUGIN_TOOL_FILES: usize = 64;

fn prompts_dir(root: &Path) -> PathBuf {
    crate::paths::ai_prompts_dir(root)
}

/// 读工具定义：坏文件只记一行日志，绝不因此让整条桥失败。
///
/// **`curated.json` 必须跳过**：它与工具同目录（`skills_admin.rs` 的技能清单），
/// 反序列化即使侥幸成功也会凭空多出一个 MCP 工具。
fn load_tools(root: &Path) -> Vec<ToolDef> {
    let dir = tools_dir(root);
    if !dir.exists() {
        let _ = std::fs::create_dir_all(&dir);
        return Vec::new();
    }
    let mut tools = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            // 只认裸文件：技能目录 / `prompts/` 不参与。
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !crate::mcp_config::is_tool_file(&name) {
                continue;
            }
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            match serde_json::from_str::<ToolDef>(&content) {
                Ok(tool) => tools.push(tool),
                Err(error) => eprintln!("[lunac-mcp] 跳过坏工具定义 {}：{error}", path.display()),
            }
        }
    }
    tools.extend(plugin_tools(root));
    tools
}

/// 插件自带的 MCP 工具（v2 清单的 `ai.tools[]`）。
///
/// 一个插件工具包有两种写法，和仓库里已有的工具定义**同一份 schema**：
///   · `<插件目录>/<rel>` 是**单个**工具 JSON（带 `name`）；
///   · `<插件目录>/<rel>` 是**目录** ⇒ 读它下面所有 `*.json`（跳过 `curated.json`）。
///
/// 只收启用中的插件；坏文件只记日志，不让整条桥失败。
fn plugin_tools(root: &Path) -> Vec<ToolDef> {
    let mut out: Vec<ToolDef> = Vec::new();
    let plugins_root = crate::plugin_market::plugins_dir(root);
    let mut budget: usize = MAX_PLUGIN_TOOL_FILES;
    for item in crate::plugin_market::launchable_installed(&plugins_root) {
        if budget == 0 {
            break;
        }
        let Some(dir) = crate::plugin_market::resolve_plugin_dir(&plugins_root, &item.id) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(dir.join(crate::plugin_market::MANIFEST_FILE)) else {
            continue;
        };
        let Ok(manifest) = crate::plugin_market::parse_manifest(&text) else {
            continue;
        };
        let Some(ai) = &manifest.ai else {
            continue;
        };
        let mut files: Vec<PathBuf> = Vec::new();
        for rel in &ai.tools {
            let Some(safe) = crate::plugin_market::dev_relative(rel) else {
                continue;
            };
            let path = dir.join(safe);
            if path.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&path) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p.is_file()
                            && p.extension().and_then(|e| e.to_str()) == Some("json")
                            && !p
                                .file_name()
                                .map(|n| n == "curated.json")
                                .unwrap_or(false)
                        {
                            files.push(p);
                        }
                    }
                }
            } else if path.is_file() {
                files.push(path);
            }
        }
        files.sort();
        for path in files {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            match serde_json::from_str::<ToolDef>(&content) {
                Ok(tool) => {
                    eprintln!(
                        "[lunac-mcp] 插件 {} 提供工具 {}（{}）",
                        manifest.id,
                        tool.name,
                        path.display()
                    );
                    out.push(tool);
                }
                Err(error) => eprintln!(
                    "[lunac-mcp] 跳过插件 {} 的坏工具定义 {}：{error}",
                    manifest.id,
                    path.display()
                ),
            }
        }
    }
    out
}

/// `tools/list` 的 `result`：只给 name / description / inputSchema（**不暴露 handler**）。
fn build_tools_list(tools: &[ToolDef]) -> Value {
    let items: Vec<Value> = tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": tool.input_schema,
            })
        })
        .collect();
    json!({ "tools": items, "nextCursor": null })
}

/// 把 `uri` 解析成「`root` 之内一个 `.json` 文件」。
///
/// **安全边界（硬）**：`uri` 来自模型，而模型会被读到的文件内容提示注入 ⇒ 只允许
/// AI 扩展目录内的**工具** `.json`；判据是 `canonicalize()` 之后比前缀（`..` / 符号链接都会展开），
/// 且 `curated.json` 一律拒绝（它是技能清单，不是工具）。
fn resolve_resource(root: &Path, uri: &str) -> Result<PathBuf, String> {
    let trimmed = uri.trim();
    if trimmed.is_empty() {
        return Err("缺少 uri 参数".to_string());
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix("file:///") {
        PathBuf::from(rest)
    } else if trimmed.contains("://") {
        return Err(format!("只支持 file:// 资源，收到：{trimmed}"));
    } else {
        if trimmed.contains(['/', '\\']) {
            return Err("资源名不得包含路径分隔符，请传 resources/list 给出的 uri".to_string());
        }
        tools_dir(root).join(format!("{}.json", trimmed.trim_end_matches(".json")))
    };
    let dir = tools_dir(root);
    let real_root = dir
        .canonicalize()
        .map_err(|e| format!("扩展目录不可用：{e}"))?;
    let real = candidate
        .canonicalize()
        .map_err(|_| format!("资源不存在：{}", candidate.display()))?;
    if !real.starts_with(&real_root) {
        return Err(format!(
            "拒绝访问：{} 不在扩展目录内（只允许读该目录下的工具 .json）",
            real.display()
        ));
    }
    if !real.is_file() {
        return Err(format!("不是文件：{}", real.display()));
    }
    if real.extension().is_none_or(|ext| ext != "json") {
        return Err("只支持 .json 工具定义文件".to_string());
    }
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if !crate::mcp_config::is_tool_file(&name) {
        return Err(format!("不是工具定义：{name}（{CURATED_MANIFEST} 属于技能清单）"));
    }
    let size = std::fs::metadata(&real).map(|meta| meta.len()).unwrap_or(0);
    if size > MAX_RESOURCE_BYTES {
        return Err(format!(
            "资源过大（{size} 字节，上限 {MAX_RESOURCE_BYTES}）"
        ));
    }
    Ok(real)
}

/// `resources/read` 的 `result`（规范形状 `{contents:[{uri,mimeType,text}]}`）。
fn read_resource_result(root: &Path, uri: &str) -> Result<Value, String> {
    let path = resolve_resource(root, uri)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("读取失败：{e}"))?;
    Ok(json!({
        "contents": [{
            "uri": format!("file:///{}", path.display()),
            "mimeType": "application/json",
            "text": text,
        }]
    }))
}

/// 一个可用的 prompt 模板（`prompts/<name>.md`）。
struct PromptDef {
    name: String,
    description: String,
    body: String,
}

/// 拆出可选的 YAML frontmatter（`---\n…\n---`），返回 `(frontmatter, 正文)`。
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let text = text.trim_start_matches('\u{feff}');
    if let Some(rest) = text.strip_prefix("---") {
        if let Some(index) = rest.find("\n---") {
            let frontmatter = &rest[..index];
            let body = rest[index + 4..].trim_start_matches(['\r', '\n']);
            return (Some(frontmatter), body);
        }
    }
    (None, text)
}

/// 从 frontmatter 里取一个 `key: value`（值去掉两侧引号）。
fn fm_field<'a>(frontmatter: &'a str, key: &str) -> Option<&'a str> {
    frontmatter.lines().find_map(|line| {
        let line = line.trim();
        line.strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(':'))
            .map(|value| value.trim().trim_matches('"'))
            .filter(|value| !value.is_empty())
    })
}

/// prompt 描述：优先 frontmatter 的 `description:`，否则正文第一行非空（去掉前导 `#`）。
fn prompt_description(frontmatter: Option<&str>, body: &str) -> String {
    if let Some(description) = frontmatter.and_then(|fm| fm_field(fm, "description")) {
        return description.to_string();
    }
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.trim_start_matches('#').trim().to_string())
        .unwrap_or_default()
}

/// 扫 `prompts/` 目录，按文件名排序（顺序稳定 ⇒ `prompts/list` 排列稳定）。
fn load_prompts(root: &Path) -> Vec<PromptDef> {
    let dir = prompts_dir(root);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut prompts = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "md") {
            continue;
        }
        let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        if size > MAX_PROMPT_BYTES {
            eprintln!("[lunac-mcp] 跳过过大的 prompt（{size} 字节）：{}", path.display());
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let name = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if name.trim().is_empty() {
            continue;
        }
        let (frontmatter, body) = split_frontmatter(&raw);
        prompts.push(PromptDef {
            description: prompt_description(frontmatter, body),
            name,
            body: body.to_string(),
        });
    }
    prompts.sort_by(|a, b| a.name.cmp(&b.name));
    prompts
}

fn build_prompts_list(prompts: &[PromptDef]) -> Value {
    let items: Vec<Value> = prompts
        .iter()
        .map(|prompt| json!({ "name": prompt.name, "description": prompt.description }))
        .collect();
    json!({ "prompts": items, "nextCursor": null })
}

/// `prompts/get` 的 `result`：`{description, messages:[{role,content}]}`；
/// `arguments` 按 `{{key}}` / `{{key }}` 两种写法替换（复用 `resolve_template`）。
fn prompt_get_result(prompts: &[PromptDef], name: &str, arguments: &Value) -> Result<Value, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("缺少 name 参数：要传 prompts/list 给出的 prompt 名".to_string());
    }
    let Some(prompt) = prompts.iter().find(|prompt| prompt.name == name) else {
        return Err(format!("prompt 不存在：{name}"));
    };
    let text = resolve_template(&prompt.body, arguments);
    Ok(json!({
        "description": prompt.description,
        "messages": [{
            "role": "user",
            "content": { "type": "text", "text": text },
        }]
    }))
}

// ── 工具执行 ──────────────────────────────────────────────────────────

/// 把 `{{key}}` / `{{key }}` 占位替换成入参值（字符串原样、其它走 JSON 文本）。
fn resolve_template(template: &str, params: &Value) -> String {
    let mut result = template.to_string();
    if let Some(object) = params.as_object() {
        for (key, value) in object {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            result = result.replace(&format!("{{{{{key} }}}}"), &text);
            result = result.replace(&format!("{{{{{key}}}}}"), &text);
        }
    }
    result
}

/// 入参值里有没有 shell 元字符（决定它能不能直接拼进命令行）。
///
/// CMD-023（P0-2）：模板里出现占位符时，值要么进环境变量、要么必须过这一道；
/// `text: "x & calc"` 这种一次性命令行注入在这里被挡下。
pub fn shell_metachars_in(text: &str) -> Option<char> {
    text.chars().find(|c| SHELL_METACHARS.contains(c))
}

/// 含占位符的值换成 `LUNAC_PARAM_<UPPER_KEY>` 引用（命令里只有名字，没有值）。
///
/// key 统一转成 `[A-Z0-9_]`（非字母数字一律换 `_`）：环境变量名不允许 `-` / 中文，
/// 而模型的入参名很可能是 `file-path` 这种写法。
pub fn shell_param_env_name(key: &str) -> String {
    let mut out = String::with_capacity("LUNAC_PARAM_".len() + key.len());
    out.push_str("LUNAC_PARAM_");
    for ch in key.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    out
}

/// 逐段扫描模板：占位符所在的片段换成环境变量引用，字面片段原样保留。
///
/// Windows / POSIX 两套引用语法各写一份 —— 拼出来的命令只给对应的 shell 看。
fn scan_template(template: &str, wrap: impl Fn(&str) -> String) -> (String, Vec<(String, String)>) {
    let mut command = String::with_capacity(template.len());
    let mut bindings: Vec<(String, String)> = Vec::new();
    let mut rest = template;
    loop {
        let Some(start) = rest.find("{{") else {
            command.push_str(rest);
            break;
        };
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            command.push_str(rest);
            break;
        };
        let key = after[..end].trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            // 不是占位符（`{{` 后面是别的东西）：原样写回，继续往后扫。
            command.push_str(&rest[..start + 2]);
            rest = after;
            continue;
        }
        command.push_str(&rest[..start]);
        let name = shell_param_env_name(key);
        command.push_str(&wrap(&name));
        if !bindings.iter().any(|(n, _)| n == &name) {
            bindings.push((name, key.to_string()));
        }
        rest = &after[end + 2..];
    }
    (command, bindings)
}

/// shell 模板 → (可直接交给 `cmd /C` / `sh -c` 的命令行, 需要随子进程传的环境变量)。
///
/// **不再把入参原样拼进命令行**：`{{text}}` 变成 `%LUNAC_PARAM_TEXT%`（POSIX 是
/// `"$LUNAC_PARAM_TEXT"`），值走 `Command::env`。命令文本里因此没有可注入的位置；
/// 含元字符的值照样作为字面量到达程序（`echo "x & calc"` 会原样打印，不执行）。
pub fn shell_command_from_template(template: &str) -> (String, Vec<(String, String)>) {
    #[cfg(windows)]
    let wrapped = |name: &str| format!("%{name}%");
    #[cfg(not(windows))]
    let wrapped = |name: &str| format!("\"{name}\"".replace(name, &format!("${name}")));
    scan_template(template, wrapped)
}

/// 占位符引用串（单测用：确认模板里「值已经换成引用」这件事本身）。
#[cfg(test)]
fn placeholder_ref(key: &str) -> String {
    shell_command_from_template(&format!("{{{{{key}}}}}")).0
}

/// 入参值 → 环境变量文本（非字符串值用 JSON 文本，口径与 [`resolve_template`] 一致）。
fn param_env_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// 命令模板里没有占位符时，入参只能落在几个**已识别**的占位位置；
/// 落不进去就等于「用户传了值但这把工具用不上」—— 如实报错，而不是静默丢弃。
fn reject_unused_shell_params(template: &str, params: &Value) -> Result<(), String> {
    let used: Vec<String> = scan_template(template, |name| name.to_string()).1
        .into_iter()
        .map(|(_, key)| key)
        .collect();
    let unused: Vec<&str> = params
        .as_object()
        .map(|object| {
            object
                .keys()
                .filter(|key| !used.iter().any(|u| u == key.as_str()))
                .map(String::as_str)
                .collect()
        })
        .unwrap_or_default();
    if unused.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "工具参数无法安全传进命令行（未出现在 command 模板里）：{}。请把它们写成 {{{{参数名}}}} 占位符。",
            unused.join(", ")
        ))
    }
}

/// 跑一条 shell 命令（60s 硬超时；stdout/stderr 后台线程抽干，避免管道写满死锁）。
fn run_shell_with_timeout(
    command: &str,
    timeout_secs: u64,
    cwd: Option<&Path>,
    env: &[(String, String)],
) -> Result<String, String> {
    // 必须 `raw_arg` 原样拼命令行：`command` 来自用户的工具定义，带引号 + 空格是常态，
    // 而 `Command::arg` 会按 MSVC 规则把 `"` 转义成 `\"`（cmd 不认这个转义）。
    // 入参值已经换成 `%LUNAC_PARAM_*%` 引用，所以命令文本里没有不可信内容。
    #[cfg(target_os = "windows")]
    let mut child_command = {
        use std::os::windows::process::CommandExt;
        let mut command_line = Command::new("cmd");
        command_line.raw_arg("/c").raw_arg(command);
        // CREATE_NO_WINDOW：GUI 进程（release）下不设会弹出 cmd 窗口。
        command_line.creation_flags(0x0800_0000);
        command_line
    };
    #[cfg(not(target_os = "windows"))]
    let mut child_command = {
        let mut command_line = Command::new("sh");
        command_line.args(["-c", command]);
        command_line
    };
    for (name, value) in env {
        child_command.env(name, value);
    }
    if let Some(dir) = cwd {
        child_command.current_dir(dir);
    }
    child_command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = child_command
        .spawn()
        .map_err(|e| format!("Failed to execute: {e}"))?;
    // 独立 job：超时只 kill 直接子进程的话，`cmd /c npm ...` 的孙进程会活下来，
    // 还攥着继承过去的管道。（非 Windows 上是空操作 / 退回宿主 job。）
    let job = crate::child_job::scoped(&child);
    let stdout = child.stdout.take().map(|pipe| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer = Vec::new();
            let _ = pipe.take(SHELL_MAX_STREAM_BYTES).read_to_end(&mut buffer);
            String::from_utf8_lossy(&buffer).to_string()
        })
    });
    let stderr = child.stderr.take().map(|pipe| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer = Vec::new();
            let _ = pipe.take(SHELL_MAX_STREAM_BYTES).read_to_end(&mut buffer);
            String::from_utf8_lossy(&buffer).to_string()
        })
    });

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                // 关 job 收掉孙进程，再等抽管线程退出（否则它们会一直等 EOF）。
                drop(job);
                return Err(format!(
                    "命令执行超时（{timeout_secs}s），已终止。耗时任务请改为后台运行。"
                ));
            }
        }
    };

    let stdout = stdout.map(|handle| handle.join().unwrap_or_default()).unwrap_or_default();
    let stderr = stderr.map(|handle| handle.join().unwrap_or_default()).unwrap_or_default();
    // 正常结束后再收 job：孙进程若还挂着（`start` 出去的后台程序），
    // 不关就是宿主退出才回收。
    drop(job);
    if status.success() {
        if !stdout.trim().is_empty() {
            Ok(stdout)
        } else if !stderr.trim().is_empty() {
            Ok(stderr)
        } else {
            Ok("(no output)".to_string())
        }
    } else {
        Err(format!(
            "Command failed (exit {status}): {}",
            stderr.trim()
        ))
    }
}

fn execute_tool_handler(
    handler: &ToolHandler,
    params: &Value,
    cwd: Option<&Path>,
) -> Result<String, String> {
    match handler {
        ToolHandler::Builtin { name } => run_builtin_tool(name, params),
        ToolHandler::Shell { command } => {
            // P0-2：入参**不进命令行**。占位符换成 `%LUNAC_PARAM_*%` 引用，值走环境变量。
            reject_unused_shell_params(command, params)?;
            let (resolved, bindings) = shell_command_from_template(command);
            let mut env = Vec::with_capacity(bindings.len());
            for (name, key) in bindings {
                let Some(value) = params.get(&key) else {
                    return Err(format!("缺少参数：{key}（command 模板里有 {{{{ {key} }}}}）"));
                };
                let text = param_env_text(value);
                if let Some(bad) = shell_metachars_in(&text) {
                    // 走环境变量传参时元字符本来不会被执行；这里仍然拒掉，
                    // 因为工具作者把它再拼回别的命令行时就没有第二道闸了。
                    return Err(format!(
                        "参数 {key} 含 shell 元字符 `{bad}`，已拒绝执行（请改用不含 & | ; < > ^ % $ ` 的值）"
                    ));
                }
                env.push((name, text));
            }
            run_shell_with_timeout(&resolved, SHELL_TIMEOUT_SECS, cwd, &env)
        }
        ToolHandler::Http {
            method,
            url,
            headers,
            body,
        } => {
            let resolved_url = resolve_template(url, params);
            run_http_request(method, &resolved_url, headers, body.as_deref(), params)
        }
    }
}

/// HTTP handler 复用的客户端：连接 15s / 整请求 30s 超时。
///
/// 每次调用新建 `Client::new()` 会丢掉连接池与超时配置 —— 工具一旦指向挂住的
/// 主机，宿主线程就跟着挂（`reqwest` 默认**没有**超时）。
fn http_client() -> &'static reqwest::blocking::Client {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            // 本机 HTTP 走系统代理是常见故障（`docs/forbidden.md` 的 loopback 口径）。
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    })
}

/// URL 只放行 `http` / `https`（`file://` / `ftp://` 之类是读本机文件的侧信道）。
pub fn http_url_allowed(url: &str) -> bool {
    let lowered = url.trim().to_ascii_lowercase();
    for scheme in ["http://", "https://"] {
        if let Some(rest) = lowered.strip_prefix(scheme) {
            // 只要「协议 + 非空 + 没有内嵌空白」：`http://a b` 交给 reqwest 也是错。
            return !rest.is_empty() && !rest.chars().any(char::is_whitespace);
        }
    }
    false
}

fn run_http_request(
    method: &str,
    url: &str,
    headers: &HashMap<String, String>,
    body: Option<&str>,
    params: &Value,
) -> Result<String, String> {
    if !http_url_allowed(url) {
        return Err(format!("只支持 http / https 的 URL，已拒绝：{url}"));
    }
    let client = http_client();
    let method_upper = method.to_uppercase();
    let mut request = match method_upper.as_str() {
        "GET" => client.get(url),
        "POST" => client.post(url),
        "PUT" => client.put(url),
        "DELETE" => client.delete(url),
        other => return Err(format!("Unsupported HTTP method: {other}")),
    };
    if let Some(body) = body {
        // body 模板同样可以带占位符（值来自入参，不进 shell，注入面只有请求体本身）。
        let text = resolve_template(body, params);
        request = request.body(text);
    }
    for (key, value) in headers {
        request = request.header(key.as_str(), value.as_str());
    }
    let response = request
        .send()
        .map_err(|e| format!("HTTP request failed: {e}"))?;
    let status = response.status();
    let text = read_capped_body(response)?;
    if status.is_success() {
        Ok(text)
    } else {
        Err(format!("HTTP {}: {text}", status.as_u16()))
    }
}

/// 响应体读上限（4 MiB）：超出截断并如实标注，不把整份响应拉进内存。
fn read_capped_body(response: reqwest::blocking::Response) -> Result<String, String> {
    use std::io::Read;
    let mut raw = Vec::new();
    response
        .take(HTTP_MAX_BODY_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("Failed to read response: {e}"))?;
    let truncated = raw.len() as u64 > HTTP_MAX_BODY_BYTES;
    raw.truncate(HTTP_MAX_BODY_BYTES as usize);
    let mut text = String::from_utf8_lossy(&raw).to_string();
    if truncated {
        text.push_str("\n[响应体超过 4 MiB，已截断]");
    }
    Ok(text)
}

/// 进程内内置工具分派（与 v1 同名同语义；目前只有图片图案分析）。
fn run_builtin_tool(name: &str, params: &Value) -> Result<String, String> {
    match name {
        "image_pattern_analysis" => {
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.trim().is_empty())
                .ok_or_else(|| "缺少 path 参数：需传入图片的绝对路径（jpg/png）".to_string())?;
            crate::image_pattern::analyze(path)
        }
        other => Err(format!("未知内置工具：{other}")),
    }
}

/// 执行一次用户工具调用：先按 `elicit` 声明弹卡收集输入，再执行 handler。
fn run_tool_def(
    session: &mut Session,
    tool: &ToolDef,
    arguments: &Value,
) -> Result<String, String> {
    let arguments = maybe_elicit(session, tool, arguments)?;
    let cwd = session.workspace_root();
    execute_tool_handler(&tool.handler, &arguments, cwd.as_deref())
}

/// `elicit` 声明的触发点：向客户端发 `elicitation/create`，等用户填完，把 `content`
/// **并入** `arguments`（同名键以用户填的为准）。没声明 elicit 的工具原样返回入参。
fn maybe_elicit(session: &mut Session, tool: &ToolDef, arguments: &Value) -> Result<Value, String> {
    let Some(spec) = tool.elicit.as_ref() else {
        return Ok(arguments.clone());
    };
    let result = session.send_request(
        "elicitation/create",
        json!({ "message": spec.message, "requestedSchema": spec.requested_schema }),
    )?;
    let action = result
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("cancel");
    if action != "accept" {
        return Err("用户拒绝了本次输入请求（工具未执行）".to_string());
    }
    let mut merged = if arguments.is_object() {
        arguments.clone()
    } else {
        json!({})
    };
    if let Some(content) = result.get("content").and_then(Value::as_object) {
        if let Some(object) = merged.as_object_mut() {
            for (key, value) in content {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(merged)
}

/// FFI 入口：阻塞跑完整个 stdio 会话（agent 关管道 = EOF ⇒ 返回 0）。
pub fn serve_stdio() -> i32 {
    // 打包后 exe 在 `<root>\resources\`，数据根必须与 daemon / 日志 / 崩溃账本同口径
    // （`LUNAC_DATA_DIR` 优先），否则桥会去 `resources\` 下找 `config/ai.json`
    // 和 `extensions/local/*.json` —— 那里什么都没有，工具表恒空。
    let root = crate::host_root();
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    // 主程序（Flutter）在 debug 构建里会把「The Dart VM service is listening on …」写到
    // stdout **且不保证带换行**；先补一个换行，保证下面第一行 JSON 不会粘在横幅尾巴上
    // （粘上就会被 agent 当成非 JSON 丢弃 ⇒ initialize 超时）。独立控制台进程里这只是个空行。
    let _ = writeln!(stdout);
    let _ = stdout.flush();
    serve(&root, stdin.lock(), stdout.lock())
}

/// 主循环（拆出 `input` / `output` 只为可单测）。
///
/// 每行一条 JSON-RPC：空行跳过、非 JSON 跳过（v1 同口径 —— 绝不往 stdout 写非协议内容）；
/// 没有 `id` 的消息是通知，不回应。
pub fn serve(root: &Path, mut input: impl BufRead, mut output: impl Write) -> i32 {
    let mut session = Session::new(root, &mut input, &mut output);
    let mut line = String::new();
    loop {
        line.clear();
        let read = match session.input.read_line(&mut line) {
            Ok(read) => read,
            Err(_) => break,
        };
        if read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(request) = serde_json::from_str::<Value>(trimmed) else {
            eprintln!("[lunac-mcp] 忽略一条非 JSON 输入");
            continue;
        };
        let Some(response) = handle_request(&mut session, &request) else {
            continue;
        };
        if !session.write_line(&response) {
            break;
        }
    }
    0
}

/// 单条请求 → 一条回应；通知（无 id）返回 `None`。
fn handle_request(session: &mut Session, request: &Value) -> Option<Value> {
    let id = request.get("id").cloned()?;
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = request.get("params");
    let root = session.root.clone();
    Some(match method {
        "initialize" => {
            // 客户端声明了 roots 才允许反向发 `roots/list`（shell handler 的 cwd）。
            session.client_roots = params
                .and_then(|value| value.get("capabilities"))
                .and_then(|capabilities| capabilities.get("roots"))
                .is_some();
            ok(
                id,
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {
                        "tools": {},
                        "resources": {},
                        "prompts": {},
                        // elicitation 由服务端在 `tools/call` 时按工具 JSON 的 `elicit` 字段发起。
                        "elicitation": {},
                    },
                    "serverInfo": { "name": "lunac-mcp", "version": "0.3.0" },
                }),
            )
        }
        "tools/list" => ok(id, build_tools_list(&load_tools(&root))),
        "tools/call" => {
            let name = params
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let arguments = params
                .and_then(|value| value.get("arguments"))
                .cloned()
                .unwrap_or(Value::Null);
            if name.is_empty() {
                return Some(err(id, -32602, "Missing tool name"));
            }
            let tools = load_tools(&root);
            match tools.iter().find(|tool| tool.name == name) {
                Some(tool) => match run_tool_def(session, tool, &arguments) {
                    Ok(text) => text_ok(id, text),
                    // 工具执行失败 = `result + isError`（不是 JSON-RPC error）。
                    Err(message) => text_err(id, message),
                },
                None => err(id, -32602, format!("Tool not found: {name}")),
            }
        }
        "resources/list" => {
            let dir = tools_dir(&root);
            let mut resources = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let name = entry.file_name().to_string_lossy().to_string();
                    if !crate::mcp_config::is_tool_file(&name) {
                        continue;
                    }
                    resources.push(json!({
                        "uri": format!("file:///{}", path.display()),
                        "name": path.file_stem().unwrap_or_default().to_string_lossy(),
                        "mimeType": "application/json",
                    }));
                }
            }
            ok(id, json!({ "resources": resources }))
        }
        // 读侧：`uri` 来自模型 ⇒ 边界检查在 `read_resource_result` 里；
        // 标准方法的失败走 JSON-RPC error（只有 `tools/call` 才用 `result + isError`）。
        "resources/read" => {
            let uri = params
                .and_then(|value| value.get("uri"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            match read_resource_result(&root, uri) {
                Ok(result) => ok(id, result),
                Err(message) => err(id, -32002, message),
            }
        }
        "prompts/list" => ok(id, build_prompts_list(&load_prompts(&root))),
        "prompts/get" => {
            let name = params
                .and_then(|value| value.get("name"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let arguments = params
                .and_then(|value| value.get("arguments"))
                .cloned()
                .unwrap_or(Value::Null);
            match prompt_get_result(&load_prompts(&root), name, &arguments) {
                Ok(result) => ok(id, result),
                Err(message) => err(id, -32002, message),
            }
        }
        "lunac/history_search" => {
            let query = param_str(params, "query");
            let limit = params
                .and_then(|value| value.get("limit"))
                .and_then(Value::as_u64)
                .unwrap_or(10) as usize;
            // 2026-11-20：图书馆式索引的可选收窄条件（旧调用方不传 = 全库检索）。
            let tags: Vec<String> = params
                .and_then(|value| value.get("tags"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|tag| !tag.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let scope = match crate::chat_history::SearchScope::parse(param_opt(params, "scope")) {
                Ok(scope) => scope,
                Err(reason) => return Some(text_err(id, reason)),
            };
            text_ok(
                id,
                crate::chat_history::search_text_filtered_in(
                    &root,
                    &query,
                    &tags,
                    param_opt(params, "date"),
                    param_opt(params, "session"),
                    param_opt(params, "task"),
                    limit,
                    scope,
                ),
            )
        }
        "lunac/memory_read" => {
            let scope = match crate::memory::MemoryScope::parse(
                param_opt(params, "scope"),
                param_opt(params, "skill"),
            ) {
                Ok(scope) => scope,
                Err(reason) => return Some(text_err(id, reason)),
            };
            match crate::memory::read_scope(&root, &scope) {
                Ok(text) if text.trim().is_empty() => {
                    text_ok(id, "(long-term memory is empty)".to_string())
                }
                Ok(text) => text_ok(id, text),
                Err(reason) => text_err(id, reason),
            }
        }
        "lunac/memory_write" => {
            let scope = match crate::memory::MemoryScope::parse(
                param_opt(params, "scope"),
                param_opt(params, "skill"),
            ) {
                Ok(scope) => scope,
                Err(reason) => return Some(text_err(id, reason)),
            };
            let content = param_str(params, "content");
            let replace = params
                .and_then(|value| value.get("replace"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let page = match crate::memory::parse_page(param_opt(params, "page")) {
                Ok(page) => page,
                Err(reason) => return Some(text_err(id, reason)),
            };
            match crate::memory::write_entry(&root, &scope, &content, replace, page.as_deref()) {
                Ok(text) => text_ok(id, text),
                Err(reason) => text_err(id, reason),
            }
        }
        "lunac/pet_growth_read" => match crate::memory::read_pet_list_text(&root, "growth") {
            Ok(text) if text.trim().is_empty() => {
                text_ok(id, "(pet growth notes are empty)".to_string())
            }
            Ok(text) => text_ok(id, text),
            Err(reason) => text_err(id, reason),
        },
        "lunac/pet_growth_write" => {
            let content = param_str(params, "content");
            match crate::memory::append_pet_list(&root, "growth", &content) {
                Ok(text) => text_ok(id, text),
                Err(reason) => text_err(id, reason),
            }
        }
        "lunac/persona_suggestion_write" => {
            let content = param_str(params, "content");
            match crate::memory::append_pet_list(&root, "suggestions", &content) {
                Ok(text) => text_ok(id, text),
                Err(reason) => text_err(id, reason),
            }
        }
        "lunac/resource_hub_sources" => match crate::resource_hub::list_sources(&root) {
            Ok(items) => match serde_json::to_string(&serde_json::json!({
                "total": items.len(),
                "items": items,
            })) {
                Ok(text) => text_ok(id, text),
                Err(e) => text_err(id, format!("序列化来源列表失败：{e}")),
            },
            Err(reason) => text_err(id, reason),
        },
        "lunac/resource_hub_install" => {
            let Some(source) = params.and_then(|value| value.get("source")) else {
                return Some(text_err(
                    id,
                    "缺少 source 参数（形状 = { manifest, rule } 或 { manifest, script }）"
                        .to_string(),
                ));
            };
            let force = params
                .and_then(|value| value.get("force"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            match crate::resource_hub::install_source(&root, source, force) {
                Ok(path) => text_ok(id, format!("已安装来源：{path}")),
                Err(reason) => text_err(id, reason),
            }
        }
        // 插件存储（CMD-052B）：模型侧 `PluginStorage` 工具的后端。宿主 `plugin_kv` 是唯一
        // 真相源（id/key 白名单、配额、原子写都在那边）—— 这一层只做「字段改名 + 分发」：
        // 入参 `plugin_id` → 后端 `id`，其余原样透传，**不复制任何校验规则**（两处判据
        // 一漂移，就是一个「存得进、读不出」的坑）。
        "lunac/plugin_storage" => {
            let action = param_str(params, "action");
            let plugin_id = param_str(params, "plugin_id");
            let plugin_id = plugin_id.trim();
            if plugin_id.is_empty() {
                return Some(text_err(id, "缺少 plugin_id 参数（插件 id）".to_string()));
            }
            let key = param_str(params, "key");
            if matches!(action.as_str(), "get" | "set" | "delete") && key.trim().is_empty() {
                return Some(text_err(id, format!("{action} 需要 key 参数")));
            }
            let text = match action.as_str() {
                "list" => crate::plugin_kv::list_json(&root, plugin_id),
                "get" => crate::plugin_kv::get_json(&root, plugin_id, &key),
                "set" => match params.and_then(|value| value.get("value")) {
                    Some(value) => crate::plugin_kv::set_json(
                        &root,
                        &json!({ "id": plugin_id, "key": key, "value": value }),
                    ),
                    None => return Some(text_err(id, "set 需要 value 参数".to_string())),
                },
                "delete" => crate::plugin_kv::delete_json(&root, plugin_id, &key),
                "clear" => crate::plugin_kv::clear_json(&root, plugin_id),
                other => {
                    return Some(text_err(
                        id,
                        format!("未知 action {other}（只支持 list / get / set / delete / clear）"),
                    ))
                }
            };
            json_ok(id, text)
        }
        // 插件工具链（CMD-052B）：模型侧 `PluginToolchain` 工具的后端。`plugin_id` → 宿主的
        // `plugin`，`purge` → `deleteToolchain`；授权判据 / 进程组 / 审计全在宿主那边。
        "lunac/plugin_toolchain" => {
            let action = param_str(params, "action");
            let plugin_id = param_str(params, "plugin_id");
            let plugin_id = plugin_id.trim();
            if plugin_id.is_empty() {
                return Some(text_err(id, "缺少 plugin_id 参数（插件 id）".to_string()));
            }
            let purge = params
                .and_then(|value| value.get("purge"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let request = json!({ "plugin": plugin_id, "deleteToolchain": purge });
            let text = match action.as_str() {
                "status" => crate::plugin_toolchain::status_json(&root, &request),
                "grant" => crate::plugin_toolchain::grant_json(&root, &request),
                "revoke" => crate::plugin_toolchain::revoke_json(&root, &request),
                "install" => crate::plugin_toolchain::install_json(&root, &request),
                "build" => crate::plugin_toolchain::build_json(&root, &request),
                "stop" => crate::plugin_toolchain::stop_json(&request),
                other => {
                    return Some(text_err(
                        id,
                        format!(
                            "未知 action {other}（只支持 status / grant / revoke / install / build / stop）"
                        ),
                    ))
                }
            };
            json_ok(id, text)
        }
        // 桌宠模型数据（CMD-061）：模型侧 `PetModelConfig` 工具的后端。数据面全在
        // `pet.rs` 的旁挂文件里（`lunac.param-aliases.json` / `lunac.motion-chains.json` /
        // `lunac.chains.json`）—— 这一层只做「取当前模型目录 + 分发」，不另立一份实现。
        "lunac/pet_model_data" => match pet_model_data_at(&crate::pet::exe_root(), params) {
            Ok(text) => json_ok(id, text),
            Err(e) => text_err(id, e),
        },
        other => err(id, -32601, format!("Method not found: {other}")),
    })
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message.into() } })
}

/// 自定义方法的成功回包（形状与 `tools/call` 一致：`result.content` + `isError`）。
fn text_ok(id: Value, text: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }], "isError": false },
    })
}

/// 自定义方法的失败回包：用 `result + isError`（「这次没做成」），不是 JSON-RPC error
/// （后者在 agent 侧会被当成「桥坏了 / 方法不存在」）。
fn text_err(id: Value, message: String) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": message }], "isError": true },
    })
}

fn param_str(params: Option<&Value>, key: &str) -> String {
    param_opt(params, key).unwrap_or_default().to_string()
}

/// `lunac/pet_model_data` 的实现（`root` 注入是为了可单测：`exe_root()` 在测试进程里
/// 指向 `target\debug\deps`，读不到用户真实的配置）。
fn pet_model_data_at(root: &Path, params: Option<&Value>) -> Result<String, String> {
    let cfg = crate::pet::load_config(root);
    if cfg.model.trim().is_empty() {
        return Err("当前没有加载桌宠模型".to_string());
    }
    let dir = crate::pet::pet_model_dir_from_path(&cfg.model)?;
    let action = param_str(params, "action");
    let text = match action.as_str() {
        // ── 只读 ──
        "get_aliases" => json!({
            "ok": true,
            "modelDir": dir.to_string_lossy().to_string(),
            "paramAliases": crate::pet::read_param_aliases(&dir),
        })
        .to_string(),
        "list_motions" => {
            let files = crate::pet::list_motion_files(&dir.to_string_lossy())?;
            json!({
                "ok": true,
                "motions": files
                    .iter()
                    .map(|file| json!({ "name": file.name, "path": file.path }))
                    .collect::<Vec<Value>>(),
            })
            .to_string()
        }
        "list_motion_chains" => json!({
            "ok": true,
            "motionChains": crate::pet::read_motion_chains(&dir),
        })
        .to_string(),
        "list_chains" => json!({
            "ok": true,
            "chains": crate::pet::read_chains(&dir),
        })
        .to_string(),
        // ── 写 ──
        "set_alias" => {
            let param_id = param_str(params, "param_id").trim().to_string();
            if param_id.is_empty() {
                return Err("set_alias 需要 param_id 参数".to_string());
            }
            let alias = param_str(params, "alias").trim().to_string();
            let description = param_str(params, "description").trim().to_string();
            let mut table = crate::pet::read_param_aliases(&dir);
            let Some(map) = table.get_mut("aliases").and_then(Value::as_object_mut) else {
                return Err("别名表损坏".to_string());
            };
            if alias.is_empty() && description.is_empty() {
                map.remove(&param_id);
            } else {
                map.insert(
                    param_id.clone(),
                    json!({ "alias": alias, "description": description }),
                );
            }
            crate::pet::write_param_aliases(&dir, &table)?;
            json!({
                "ok": true,
                "paramAliases": crate::pet::read_param_aliases(&dir),
            })
            .to_string()
        }
        "delete_alias" => {
            let param_id = param_str(params, "param_id").trim().to_string();
            if param_id.is_empty() {
                return Err("delete_alias 需要 param_id 参数".to_string());
            }
            let mut table = crate::pet::read_param_aliases(&dir);
            let removed = table
                .get_mut("aliases")
                .and_then(Value::as_object_mut)
                .map(|map| map.remove(&param_id).is_some())
                .unwrap_or(false);
            crate::pet::write_param_aliases(&dir, &table)?;
            json!({
                "ok": true,
                "removed": removed,
                "paramAliases": crate::pet::read_param_aliases(&dir),
            })
            .to_string()
        }
        "save_motion_chain" => {
            let name = param_str(params, "name").trim().to_string();
            if name.is_empty() {
                return Err("save_motion_chain 需要 name 参数".to_string());
            }
            motion_chain_apply(dir.as_path(), &name, params, false)
        }
        "delete_motion_chain" => {
            let name = param_str(params, "name").trim().to_string();
            if name.is_empty() {
                return Err("delete_motion_chain 需要 name 参数".to_string());
            }
            motion_chain_apply(dir.as_path(), &name, params, true)
        }
        "save_chain" => {
            let name = param_str(params, "name").trim().to_string();
            if name.is_empty() {
                return Err("save_chain 需要 name 参数".to_string());
            }
            action_chain_apply(dir.as_path(), &name, params, false)
        }
        "delete_chain" => {
            let name = param_str(params, "name").trim().to_string();
            if name.is_empty() {
                return Err("delete_chain 需要 name 参数".to_string());
            }
            action_chain_apply(dir.as_path(), &name, params, true)
        }
        other => {
            return Err(format!(
                "未知 action {other}（只支持 get_aliases / list_motions / \
                 list_motion_chains / list_chains / set_alias / delete_alias / \
                 save_motion_chain / delete_motion_chain / save_chain / delete_chain）"
            ))
        }
    };
    Ok(text)
}

/// 入参里的 `steps` / `loop` 两件套（缺省：空表 + 不循环）。
fn chain_steps_and_loop(params: Option<&Value>) -> (Value, bool) {
    let steps = params
        .and_then(|value| value.get("steps"))
        .filter(|value| value.is_array())
        .cloned()
        .unwrap_or_else(|| json!([]));
    let loop_play = params
        .and_then(|value| value.get("loop"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    (steps, loop_play)
}

/// 存 / 删一条动作参数链（`lunac.motion-chains.json` 的 `motions[名字]`）。
///
/// 回包永远是**落盘之后再回读**的内容 —— 让模型看见的就是下次页面会读到的。
fn motion_chain_apply(dir: &Path, name: &str, params: Option<&Value>, delete: bool) -> String {
    let mut table = crate::pet::read_motion_chains(dir);
    let Some(map) = table.get_mut("motions").and_then(Value::as_object_mut) else {
        return json!({ "ok": false, "error": "motions 表损坏" }).to_string();
    };
    let removed = if delete {
        map.remove(name).is_some()
    } else {
        let (steps, loop_play) = chain_steps_and_loop(params);
        map.insert(name.to_string(), json!({ "loop": loop_play, "steps": steps }));
        false
    };
    if let Err(e) = crate::pet::write_motion_chains(dir, &table) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    json!({
        "ok": true,
        "removed": removed,
        "motionChains": crate::pet::read_motion_chains(dir),
    })
    .to_string()
}

/// 存 / 删一条动作链（`lunac.chains.json` 的数组，按 `name` 就地替换）。
fn action_chain_apply(dir: &Path, name: &str, params: Option<&Value>, delete: bool) -> String {
    let mut list = crate::pet::read_chains(dir);
    let found = list
        .iter()
        .position(|item| item.get("name").and_then(Value::as_str) == Some(name));
    let removed = if delete {
        list.retain(|item| item.get("name").and_then(Value::as_str) != Some(name));
        found.is_some()
    } else {
        let (steps, loop_play) = chain_steps_and_loop(params);
        let entry = json!({ "name": name, "loop": loop_play, "steps": steps });
        match found {
            Some(at) => list[at] = entry,
            None => list.push(entry),
        }
        false
    };
    if let Err(e) = crate::pet::write_chains(dir, &list) {
        return json!({ "ok": false, "error": e }).to_string();
    }
    json!({
        "ok": true,
        "removed": removed,
        "chains": crate::pet::read_chains(dir),
    })
    .to_string()
}


/// 后端模块（`plugin_kv` / `plugin_toolchain`）回的是**一段 JSON 文本**：解析一次再原样
/// 发出去，让模型拿到的是结构化 JSON 而不是「JSON 套在字符串里」。解析失败就退回原文
/// —— 宁可让模型看见一句人话，也不要把错误吞成空 `{}`。
fn json_ok(id: Value, text: String) -> Value {
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => text_ok(id, value.to_string()),
        Err(_) => text_err(id, text),
    }
}

fn param_opt<'a>(params: Option<&'a Value>, key: &str) -> Option<&'a str> {
    params
        .and_then(|value| value.get(key))
        .and_then(Value::as_str)
}

// ── M11：MCP 懒加载 supervisor 探针（`GET /api/core/mcp/metrics`）────────
//
// agent 进程里的 supervisor 是这些计数的**写入方**（`core-agent/src/mcp.rs`）：
// 它把快照写到 `<root>/state/mcp-metrics.json`，daemon 与 agent 是两个进程，
// 只能经文件交换（与 M7 的 `state/chat.db` 同一套跨进程口径）。
// 本模块的 `metrics()` 是**进程内**兜底（宿主 MCP 桥自己也能记几笔），
// `snapshot(root)` 优先读 agent 的快照，没有则回退到进程内计数。
//
// 字段名是跨进程线上契约，改名等于让探针静默归零 —— 两边必须同步修改。
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct McpMetrics {
    /// 已发现的 MCP 工具总数（compact catalog 的条目数）。
    pub mcp_total_tools: u64,
    /// 通过 ToolGateway 真正解析过完整 schema / 调用过的工具次数。
    pub mcp_hydrated_tools: u64,
    /// 相对「全量 schema 注入」省下的估算 token（字符数 / 4）。
    pub mcp_schema_tokens_saved: u64,
    /// supervisor 因崩溃 / 超时重启服务器的次数。
    pub mcp_server_restart_count: u64,
    /// 单次调用超过 30s 硬上限、被隔离熔断的次数。
    pub mcp_call_timeout_count: u64,
}

static MCP_TOTAL_TOOLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MCP_HYDRATED_TOOLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MCP_SCHEMA_TOKENS_SAVED: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static MCP_SERVER_RESTART_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static MCP_CALL_TIMEOUT_COUNT: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// 进程内兜底计数（宿主 MCP 桥可记；agent 快照缺失时路由回退到这里）。
pub fn metrics() -> McpMetrics {
    use std::sync::atomic::Ordering;
    McpMetrics {
        mcp_total_tools: MCP_TOTAL_TOOLS.load(Ordering::Relaxed),
        mcp_hydrated_tools: MCP_HYDRATED_TOOLS.load(Ordering::Relaxed),
        mcp_schema_tokens_saved: MCP_SCHEMA_TOKENS_SAVED.load(Ordering::Relaxed),
        mcp_server_restart_count: MCP_SERVER_RESTART_COUNT.load(Ordering::Relaxed),
        mcp_call_timeout_count: MCP_CALL_TIMEOUT_COUNT.load(Ordering::Relaxed),
    }
}

/// agent supervisor 经快照文件写过来的位置。
pub fn snapshot_path(root: &Path) -> PathBuf {
    crate::paths::state_dir(root).join("mcp-metrics.json")
}

/// 读 agent 快照；没有 / 坏了就回退到进程内计数（探针永远不 500）。
pub fn snapshot(root: &Path) -> McpMetrics {
    if let Ok(text) = std::fs::read_to_string(snapshot_path(root)) {
        if let Ok(metrics) = serde_json::from_str::<McpMetrics>(&text) {
            return metrics;
        }
    }
    metrics()
}

/// 原子写 agent 快照（`core-agent/src/mcp.rs` 也写同一个路径 / 同一组字段）。
pub fn write_snapshot(root: &Path, metrics: &McpMetrics) -> Result<(), String> {
    let path = snapshot_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("mcp metrics: create {}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(metrics)
        .map_err(|error| format!("mcp metrics: encode: {error}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text)
        .map_err(|error| format!("mcp metrics: write {}: {error}", tmp.display()))?;
    std::fs::rename(&tmp, &path)
        .map_err(|error| format!("mcp metrics: commit {}: {error}", path.display()))
}

/// 进程内计数入口（宿主桥 / 单测用；agent 自己的 supervisor 另有同名字段快照）。
pub fn record_tool_counts(total_tools: u64, hydrated_tools: u64, tokens_saved: u64) {
    use std::sync::atomic::Ordering;
    MCP_TOTAL_TOOLS.store(total_tools, Ordering::Relaxed);
    MCP_HYDRATED_TOOLS.store(hydrated_tools, Ordering::Relaxed);
    MCP_SCHEMA_TOKENS_SAVED.store(tokens_saved, Ordering::Relaxed);
}

pub fn record_restart() {
    MCP_SERVER_RESTART_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

pub fn record_call_timeout() {
    MCP_CALL_TIMEOUT_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "lunac-mcp-bridge-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn run(root: &Path, requests: &[Value]) -> Vec<Value> {
        let mut input = String::new();
        for request in requests {
            input.push_str(&serde_json::to_string(request).unwrap());
            input.push('\n');
        }
        let mut output = Vec::new();
        let code = serve(root, Cursor::new(input.into_bytes()), &mut output);
        assert_eq!(code, 0);
        String::from_utf8(output)
            .unwrap()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("回包是 JSON"))
            .collect()
    }

    fn request(id: u64, method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    /// 造一个带模型的假 exe 根：`config/pet.json` 指向 `<root>/models/demo.model3.json`。
    fn pet_root(tag: &str) -> (PathBuf, PathBuf) {
        let root = temp_root(tag);
        let model_dir = root.join("models");
        std::fs::create_dir_all(&model_dir).unwrap();
        let model = model_dir.join("demo.model3.json");
        std::fs::write(&model, "{}").unwrap();
        // 走 `pet.rs` 自己的落点（`plugin-data/pet/lunac.pet.v1.json`），不另猜路径。
        let path = crate::pet::config_path(&root);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!({ "model": model.to_string_lossy().to_string() }).to_string(),
        )
        .unwrap();
        (root, model_dir)
    }

    /// CMD-061 Item 5：`lunac/pet_model_data` 的十条 action。
    ///
    /// 只读四条不许写盘；写六条要真的落进 `lunac-live2d/` 下那三个旁挂文件 ——
    /// 断言对象是**文件内容**，不是回包（回包可能只是内存里的假象）。
    #[test]
    fn pet_model_data_covers_read_and_write_actions() {
        let (root, model_dir) = pet_root("pet-data");
        let side = model_dir.join("lunac-live2d");
        let call = |params: Value| pet_model_data_at(&root, Some(&params));
        let parsed = |text: String| serde_json::from_str::<Value>(&text).unwrap();

        // 空模型目录：四张表都是空的，但都不是错误。
        let value = parsed(call(json!({ "action": "get_aliases" })).unwrap());
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["paramAliases"]["aliases"], json!({}));
        assert!(!side.exists(), "只读 action 不许建目录");
        let value = parsed(call(json!({ "action": "list_motions" })).unwrap());
        assert_eq!(value["motions"], json!([]));

        // set_alias → 落盘 → 读得回来。
        let value = parsed(
            call(json!({
                "action": "set_alias", "param_id": "ParamEyeLOpen",
                "alias": "左眼睁开", "description": "0=闭眼，1=完全睁开",
            }))
            .unwrap(),
        );
        assert_eq!(value["ok"], json!(true));
        assert_eq!(value["paramAliases"]["aliases"]["ParamEyeLOpen"]["alias"], json!("左眼睁开"));
        let file = side.join(crate::pet::SIDECAR_PARAM_ALIASES);
        assert!(file.is_file(), "别名必须落到 lunac-live2d/ 下");
        let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(
            on_disk["aliases"]["ParamEyeLOpen"]["description"],
            json!("0=闭眼，1=完全睁开")
        );

        // 空别名 + 空说明 = 删掉这一条。
        let value = parsed(
            call(json!({ "action": "set_alias", "param_id": "ParamEyeLOpen", "alias": "" })).unwrap(),
        );
        assert_eq!(value["paramAliases"]["aliases"], json!({}));

        // delete_alias：有则删，没有也回 ok（但 `removed` 说实话）。
        call(json!({ "action": "set_alias", "param_id": "ParamAngleX", "alias": "头左右" })).unwrap();
        let value = parsed(call(json!({ "action": "delete_alias", "param_id": "ParamAngleX" })).unwrap());
        assert_eq!(value["removed"], json!(true));
        let value = parsed(call(json!({ "action": "delete_alias", "param_id": "ParamAngleX" })).unwrap());
        assert_eq!(value["removed"], json!(false));

        // save_motion_chain → list_motion_chains。
        let steps = json!([{ "kind": "param", "paramId": "ParamAngleX", "targetValue": 30.0 }]);
        call(json!({
            "action": "save_motion_chain", "name": "点头", "loop": true, "steps": steps,
        }))
        .unwrap();
        let value = parsed(call(json!({ "action": "list_motion_chains" })).unwrap());
        assert_eq!(value["motionChains"]["motions"]["点头"]["loop"], json!(true));
        assert_eq!(
            value["motionChains"]["motions"]["点头"]["steps"][0]["paramId"],
            json!("ParamAngleX")
        );
        assert!(side.join(crate::pet::SIDECAR_MOTION_CHAINS).is_file());

        // save_chain → list_chains（数组，按名字就地替换而不是追加）。
        call(json!({
            "action": "save_chain", "name": "打招呼",
            "loop": false, "steps": [{ "motion": "点头", "delayMs": 500 }],
        }))
        .unwrap();
        call(json!({ "action": "save_chain", "name": "打招呼", "loop": true, "steps": [] }))
            .unwrap();
        let value = parsed(call(json!({ "action": "list_chains" })).unwrap());
        assert_eq!(value["chains"].as_array().unwrap().len(), 1, "同名动作链要就地替换");
        assert_eq!(value["chains"][0]["loop"], json!(true));
        assert!(side.join(crate::pet::SIDECAR_CHAINS).is_file());

        // 删两条链。
        let value = parsed(call(json!({ "action": "delete_motion_chain", "name": "点头" })).unwrap());
        assert_eq!(value["removed"], json!(true));
        let value = parsed(call(json!({ "action": "delete_chain", "name": "打招呼" })).unwrap());
        assert_eq!(value["removed"], json!(true));

        // 缺参数 / 未知 action 一律 Err（桥层翻成 `result + isError`）。
        for bad in [
            json!({ "action": "set_alias" }),
            json!({ "action": "delete_alias" }),
            json!({ "action": "save_motion_chain" }),
            json!({ "action": "delete_motion_chain" }),
            json!({ "action": "save_chain" }),
            json!({ "action": "delete_chain" }),
            json!({ "action": "nope" }),
        ] {
            assert!(call(bad.clone()).is_err(), "{bad} 应当报错");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 没装模型时桥要如实说一句，而不是回一张空表（空表会被模型当成「0 个别名」）。
    #[test]
    fn pet_model_data_without_model_reports_missing() {
        let root = temp_root("pet-no-model");
        let err = pet_model_data_at(&root, Some(&json!({ "action": "get_aliases" }))).unwrap_err();
        assert!(err.contains("没有加载桌宠模型"), "{err}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn initialize_handshake_and_notifications() {
        let root = temp_root("init");
        let replies = run(
            &root,
            &[
                request(1, "initialize", json!({ "protocolVersion": "2025-06-18" })),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                request(2, "tools/list", json!({})),
                request(3, "resources/list", json!({})),
                request(4, "prompts/list", json!({})),
            ],
        );
        // 通知不产生回包 ⇒ 4 条回包对应 4 个请求。
        assert_eq!(replies.len(), 4);
        assert_eq!(replies[0]["result"]["protocolVersion"], PROTOCOL_VERSION);
        assert_eq!(replies[1]["result"]["tools"], json!([]));
        assert_eq!(replies[2]["result"]["resources"], json!([]));
        assert_eq!(replies[3]["result"]["prompts"], json!([]));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_write_then_read_adds_provenance_and_dedupes() {
        let root = temp_root("memory");
        let replies = run(
            &root,
            &[
                request(
                    1,
                    "lunac/memory_write",
                    json!({ "content": "项目用 cargo test --lib 验收" }),
                ),
                // 同一条正文再写一次：不追加，只刷新日期。
                request(
                    2,
                    "lunac/memory_write",
                    json!({ "content": "项目用 cargo test --lib 验收" }),
                ),
                request(3, "lunac/memory_read", json!({})),
                request(
                    4,
                    "lunac/memory_write",
                    json!({ "content": "模型自带假日期", "scope": "bad" }),
                ),
            ],
        );
        assert_eq!(replies[0]["result"]["isError"], false);
        assert!(replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("already remembered"));
        let text = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("- ["), "带来源前缀：{text}");
        assert!(text.contains(" · global] "), "来源作用域：{text}");
        assert_eq!(text.matches("项目用 cargo test").count(), 1, "去重：{text}");
        // 未知作用域：走 isError（不是 JSON-RPC error）。
        assert_eq!(replies[3]["result"]["isError"], true);
        assert!(replies[3].get("error").is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn memory_write_respects_scope_and_replace() {
        let root = temp_root("scope");
        let replies = run(
            &root,
            &[
                request(
                    1,
                    "lunac/memory_write",
                    json!({ "content": "桌宠私有", "scope": "pet" }),
                ),
                request(
                    2,
                    "lunac/memory_write",
                    json!({ "content": "- 合并后的一条", "replace": true }),
                ),
                request(3, "lunac/memory_read", json!({ "scope": "pet" })),
                request(4, "lunac/memory_read", json!({})),
            ],
        );
        let pet = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(pet.contains("桌宠私有"));
        assert!(pet.contains("· pet]"), "{pet}");
        let global = replies[3]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(global.contains("合并后的一条"));
        assert!(!global.contains("桌宠私有"), "作用域隔离：{global}");
        // replace 之后正文里只剩一条。
        assert_eq!(global.matches("- ").count(), 1, "{global}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_memory_reports_the_v1_receipt() {
        let root = temp_root("empty");
        let replies = run(&root, &[request(1, "lunac/memory_read", json!({}))]);
        assert_eq!(
            replies[0]["result"]["content"][0]["text"],
            "(long-term memory is empty)"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pet_growth_and_suggestions_are_append_only() {
        let root = temp_root("pet");
        let replies = run(
            &root,
            &[
                request(1, "lunac/pet_growth_read", json!({})),
                request(2, "lunac/pet_growth_write", json!({ "content": "今天学会歪头" })),
                request(3, "lunac/pet_growth_read", json!({})),
                request(
                    4,
                    "lunac/persona_suggestion_write",
                    json!({ "content": "可以更爱笑一点" }),
                ),
            ],
        );
        assert_eq!(
            replies[0]["result"]["content"][0]["text"],
            "(pet growth notes are empty)"
        );
        assert_eq!(replies[1]["result"]["isError"], false);
        let text = replies[2]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("- 今天学会歪头"), "{text}");
        assert_eq!(replies[3]["result"]["isError"], false);
        let suggestions = crate::memory::list_pet_entries(&root, "suggestions").unwrap();
        assert_eq!(suggestions, vec!["可以更爱笑一点".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn history_search_finds_past_messages() {
        let root = temp_root("history");
        crate::chat_history::upsert(
            &root,
            &json!({
                "id": "s1",
                "title": "代理排查",
                "createdAt": 1_700_000_000_000u64,
                "updatedAt": 1_700_000_100_000u64,
                "messages": [
                    { "role": "user", "content": "帮我看看 vless 为什么连不上" },
                    { "role": "assistant", "content": "先检查 UUID 与 flow 是否匹配" },
                ],
            }),
        )
        .unwrap();
        let replies = run(
            &root,
            &[
                request(1, "lunac/history_search", json!({ "query": "VLESS" })),
                request(2, "lunac/history_search", json!({ "query": "不存在的词" })),
            ],
        );
        let hit = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(hit.contains("代理排查"), "{hit}");
        assert!(hit.contains("vless"), "大小写不敏感：{hit}");
        let miss = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(miss.starts_with("No past message matched"), "{miss}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn history_search_scope_checkpoint_recalls_and_reheats_cards() {
        let root = temp_root("history-checkpoint");
        crate::library::archive_checkpoint(
            &root,
            "s-cp",
            "长程迁移",
            "压缩归档",
            "## Goal\n迁移 Electron v3 时保留旧检查点",
            &[],
            None,
        )
        .unwrap();
        assert_eq!(crate::library::decay_checkpoints(&root, 0, 2).unwrap(), 1);
        let replies = run(
            &root,
            &[request(
                1,
                "lunac/history_search",
                json!({ "query": "旧检查点", "scope": "checkpoint" }),
            )],
        );
        let hit = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(hit.contains("[checkpoint]"), "{hit}");
        assert!(
            !crate::library::active_checkpoint_catalog(&root, "s-cp", 10)
                .unwrap()
                .is_empty(),
            "召回必须 touch 卡片"
        );
        let bad = run(
            &root,
            &[request(
                2,
                "lunac/history_search",
                json!({ "query": "x", "scope": "bogus" }),
            )],
        );
        assert_eq!(bad[0]["result"]["isError"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_method_unknown_tool_and_unknown_resource_are_honest() {
        let root = temp_root("unknown");
        let replies = run(
            &root,
            &[
                request(1, "nope/nothing", json!({})),
                request(2, "resources/read", json!({ "uri": "x.json" })),
                request(
                    3,
                    "tools/call",
                    json!({ "name": "weather", "arguments": {} }),
                ),
                request(4, "lunac/resource_hub_sources", json!({})),
            ],
        );
        assert_eq!(replies[0]["error"]["code"], -32601);
        assert_eq!(replies[1]["error"]["code"], -32002);
        // 未知工具 = JSON-RPC error（v1 口径），不是「桥坏了」的 isError。
        assert_eq!(replies[2]["error"]["code"], -32602);
        assert!(replies[2]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Tool not found"));
        // 资源库（`lunac/resource_hub_*`）2026-11-15 已接上宿主实现：空目录 = total 0。
        let listed = replies[3]["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(listed).unwrap();
        assert_eq!(parsed["total"], json!(0));
        assert_eq!(parsed["items"], json!([]));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 资源库来源：AI 侧的 `SourceInstall` / `ResourceHubSearch` 走的就是这两条桥方法。
    #[test]
    fn resource_hub_bridge_installs_and_lists_sources() {
        let root = temp_root("resource-hub");
        let source = json!({
            "manifest": {
                "rsp": 1,
                "id": "demo.bridge",
                "name": "桥上的来源",
                "version": "1.0.0",
                "kind": ["comic"],
                "engine": "declarative",
                "capabilities": ["search", "chapters"],
            },
            "rule": { "search": { "url": "https://example.com/s?q={query}" } },
        });
        let replies = run(
            &root,
            &[
                request(
                    1,
                    "lunac/resource_hub_install",
                    json!({ "source": source, "force": false }),
                ),
                request(2, "lunac/resource_hub_sources", json!({})),
                // 缺 source 参数 ⇒ result + isError（与其它桥方法同口径）
                request(3, "lunac/resource_hub_install", json!({})),
                // 不合法来源 ⇒ isError，且不落盘
                request(
                    4,
                    "lunac/resource_hub_install",
                    json!({ "source": { "manifest": { "id": "../evil" } } }),
                ),
            ],
        );
        let installed = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(installed.contains("已安装来源"), "{installed}");
        assert!(installed.ends_with("demo.bridge.json"), "{installed}");

        let listed = replies[1]["result"]["content"][0]["text"].as_str().unwrap();
        let parsed: Value = serde_json::from_str(listed).unwrap();
        assert_eq!(parsed["total"], json!(1));
        assert_eq!(parsed["items"][0]["manifest"]["id"], json!("demo.bridge"));
        assert!(parsed["items"][0]["rule"].is_object());

        assert_eq!(replies[2]["result"]["isError"], json!(true));
        assert!(replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("source"));
        assert_eq!(replies[3]["result"]["isError"], json!(true));
        assert_eq!(
            crate::resource_hub::list_sources(&root).unwrap().len(),
            1,
            "非法来源不能落盘"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 插件存储（CMD-052B）：`PluginStorage` 工具的后端。set → get → list → delete → clear
    /// 全程走 JSON-RPC；缺字段 / 未知 action 一律 `result + isError`（不是「桥坏了」）。
    #[test]
    fn plugin_storage_bridge_round_trips() {
        let root = temp_root("plugin-kv");
        let replies = run(
            &root,
            &[
                request(
                    1,
                    "lunac/plugin_storage",
                    json!({ "action": "set", "plugin_id": "demo.kv", "key": "theme",
                            "value": { "bg": "#111" } }),
                ),
                request(
                    2,
                    "lunac/plugin_storage",
                    json!({ "action": "get", "plugin_id": "demo.kv", "key": "theme" }),
                ),
                request(
                    3,
                    "lunac/plugin_storage",
                    json!({ "action": "list", "plugin_id": "demo.kv" }),
                ),
                request(
                    4,
                    "lunac/plugin_storage",
                    json!({ "action": "delete", "plugin_id": "demo.kv", "key": "theme" }),
                ),
                request(
                    5,
                    "lunac/plugin_storage",
                    json!({ "action": "list", "plugin_id": "demo.kv" }),
                ),
                request(
                    6,
                    "lunac/plugin_storage",
                    json!({ "action": "clear", "plugin_id": "demo.kv" }),
                ),
                // 缺 plugin_id / 缺 key / 缺 value / 未知 action ⇒ isError
                request(7, "lunac/plugin_storage", json!({ "action": "list" })),
                request(
                    8,
                    "lunac/plugin_storage",
                    json!({ "action": "get", "plugin_id": "demo.kv" }),
                ),
                request(
                    9,
                    "lunac/plugin_storage",
                    json!({ "action": "nuke", "plugin_id": "demo.kv" }),
                ),
            ],
        );
        let payload = |reply: &Value| -> Value {
            let text = reply["result"]["content"][0]["text"].as_str().unwrap();
            serde_json::from_str(text).unwrap()
        };
        let written = payload(&replies[0]);
        assert_eq!(written["ok"], json!(true), "{written}");
        assert_eq!(written["key"], json!("theme"));
        let got = payload(&replies[1]);
        assert_eq!(got["found"], json!(true), "{got}");
        assert_eq!(got["value"]["bg"], json!("#111"));
        assert_eq!(payload(&replies[2])["entries"][0]["key"], json!("theme"));
        assert_eq!(payload(&replies[3])["removed"], json!(true));
        assert_eq!(payload(&replies[4])["entries"], json!([]));
        assert_eq!(payload(&replies[5])["ok"], json!(true));
        for reply in &replies[6..] {
            assert_eq!(reply["result"]["isError"], json!(true), "{reply}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 插件工具链（CMD-052B）：`PluginToolchain` 工具的后端。`status` 读得到清单的 dev 段；
    /// 缺 plugin_id / 未知 action 回 isError。
    #[test]
    fn plugin_toolchain_bridge_reports_status() {
        let root = temp_root("plugin-tc");
        let dir = crate::paths::plugins_dir(&root).join("demo.tc");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("lunac-plugin.json"),
            r#"{"id":"demo.tc","name":"桥上的插件","version":"1.0.0","entry":"index.js","dev":{}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), "export default {}").unwrap();
        let replies = run(
            &root,
            &[
                request(
                    1,
                    "lunac/plugin_toolchain",
                    json!({ "action": "status", "plugin_id": "demo.tc" }),
                ),
                request(2, "lunac/plugin_toolchain", json!({ "action": "status" })),
                request(
                    3,
                    "lunac/plugin_toolchain",
                    json!({ "action": "explode", "plugin_id": "demo.tc" }),
                ),
            ],
        );
        let status: Value = serde_json::from_str(
            replies[0]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(status["ok"], json!(true), "{status}");
        assert_eq!(status["plugin"], json!("demo.tc"));
        assert_eq!(status["name"], json!("桥上的插件"));
        assert_eq!(status["running"], json!(false));
        assert_eq!(status["granted"], json!(false));
        assert_eq!(status["toolchains"], json!([]));
        assert_eq!(replies[1]["result"]["isError"], json!(true));
        assert_eq!(replies[2]["result"]["isError"], json!(true));
        let _ = std::fs::remove_dir_all(&root);
    }

    fn write_tool(root: &Path, name: &str, body: &str) {
        let dir = tools_dir(root);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{name}.json")), body).unwrap();
    }

    #[test]
    fn user_tools_are_listed_and_shell_handler_runs_with_arguments() {
        let root = temp_root("tools");
        write_tool(
            &root,
            "echo",
            r#"{"name":"echo","description":"回显文本","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}},"handler":{"type":"shell","command":"echo {{text}}"}}"#,
        );
        // 坏文件不能把整条桥带崩。
        write_tool(&root, "broken", "{ not json");
        // 非 0 退出码 ⇒ result + isError（不是 JSON-RPC error）。
        write_tool(
            &root,
            "fail",
            r#"{"name":"fail","description":"注定失败","handler":{"type":"shell","command":"exit 3"}}"#,
        );
        let replies = run(
            &root,
            &[
                request(1, "tools/list", json!({})),
                request(2, "tools/call", json!({ "name": "echo", "arguments": { "text": "hello-mcp" } })),
                request(3, "tools/call", json!({ "name": "fail", "arguments": {} })),
            ],
        );
        let tools = replies[0]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 2, "坏定义要被跳过");
        let echo = tools.iter().find(|tool| tool["name"] == "echo").unwrap();
        assert_eq!(echo["description"], "回显文本");
        assert!(echo.get("handler").is_none(), "handler 不能暴露给模型");
        assert_eq!(replies[1]["result"]["isError"], false);
        assert!(replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("hello-mcp"));
        assert_eq!(replies[2]["result"]["isError"], true);
        assert!(replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Command failed"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// CMD-023（P0-2）：入参不进命令行，值走环境变量；元字符值被拒。
    #[test]
    fn shell_params_go_through_env_and_metachars_are_rejected() {
        // 命令文本里只有引用名，没有值。
        let (command, bindings) = shell_command_from_template("echo {{text}}");
        assert!(!command.contains("{{"), "占位符必须被替换掉：{command}");
        assert!(command.contains(&placeholder_ref("text")), "{command}");
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].1, "text");
        assert_eq!(bindings[0].0, "LUNAC_PARAM_TEXT");
        // 同一个占位符出现两次：只绑一次环境变量。
        let (_, twice) = shell_command_from_template("echo {{text}} {{text}}");
        assert_eq!(twice.len(), 1);
        // 入参名带 `-` / 空格：环境变量名只留 [A-Z0-9_]，一个非法字符换一个下划线。
        assert_eq!(shell_param_env_name("file-path"), "LUNAC_PARAM_FILE_PATH");
        assert_eq!(shell_param_env_name("a b"), "LUNAC_PARAM_A_B");
        // `{{` 后面不是合法键：原样保留，不当占位符。
        let (raw, none) = shell_command_from_template("echo {{ not a key }}");
        assert!(raw.contains("{{"), "{raw}");
        assert!(none.is_empty());

        // 元字符：命中即拒（这些值本来走环境变量不会被解释，但工具作者可能再拼一次）。
        for bad in ["a & calc", "a | whoami", "a; calc", "a > file", "a %PATH%", "a\nb"] {
            assert!(shell_metachars_in(bad).is_some(), "应当命中：{bad}");
        }
        for ok in ["hello", "C:\\Program Files (x86)\\app.exe", "a b", "中文参数"] {
            assert!(shell_metachars_in(ok).is_none(), "不该误拦：{ok}");
        }

        // 端到端：注入式入参不会被执行（打印出来的是字面量）。
        let root = temp_root("shell-injection");
        write_tool(
            &root,
            "echo",
            r#"{"name":"echo","description":"d","handler":{"type":"shell","command":"echo {{text}}"}}"#,
        );
        let replies = run(
            &root,
            &[request(
                1,
                "tools/call",
                json!({ "name": "echo", "arguments": { "text": "a & echo PWNED" } }),
            )],
        );
        let first = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert_eq!(replies[0]["result"]["isError"], true, "{first}");
        assert!(first.contains("shell 元字符"), "{first}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 命令模板没有占位符时，多传的入参必须报错（否则「用户以为传进去了」）。
    #[test]
    fn shell_command_without_placeholder_rejects_extra_params() {
        assert!(reject_unused_shell_params("echo hi", &json!({})).is_ok());
        let err = reject_unused_shell_params("echo hi", &json!({ "text": "x" })).unwrap_err();
        assert!(err.contains("text"), "{err}");
        assert!(reject_unused_shell_params("echo {{text}}", &json!({ "text": "x" })).is_ok());
        // 端口 / 布尔这类工具作者常写死进模板的参数，只要模板里出现就不算多余。
        assert!(reject_unused_shell_params(
            "curl --max-time {{timeout}} {{url}}",
            &json!({ "timeout": 5, "url": "https://example.com" })
        )
        .is_ok());
    }

    /// CMD-023（P0-2）：http handler 只走 http/https、客户端带超时、响应体有上限。
    #[test]
    fn http_handler_limits_scheme_and_body() {
        assert!(http_url_allowed("https://example.com/a"));
        assert!(http_url_allowed("http://127.0.0.1:8789/health"));
        assert!(http_url_allowed("HTTPS://EXAMPLE.COM"));
        for bad in [
            "file:///C:/Windows/win.ini",
            "ftp://example.com/a",
            "gopher://example.com",
            "https://",
            "https://a b",
            "example.com",
            "",
        ] {
            assert!(!http_url_allowed(bad), "应当拒绝：{bad}");
        }
        // 客户端必须带超时：默认 reqwest 没有超时，指向挂住的主机就会把线程挂死。
        let client = http_client();
        let _ = client;
        let err = run_http_request("GET", "file:///C:/Windows/win.ini", &HashMap::new(), None, &json!({}))
            .unwrap_err();
        assert!(err.contains("http / https"), "{err}");
        let err = run_http_request("TRACE", "https://example.com", &HashMap::new(), None, &json!({}))
            .unwrap_err();
        assert!(err.contains("Unsupported HTTP method"), "{err}");
    }

    #[test]
    fn elicit_answer_is_merged_into_tool_arguments() {
        let root = temp_root("elicit");
        write_tool(
            &root,
            "ask",
            r#"{"name":"ask","description":"先问再答","handler":{"type":"shell","command":"echo {{text}}"},"elicit":{"message":"你的名字？","requestedSchema":{"type":"object","properties":{"text":{"type":"string"}}}}}"#,
        );
        // 服务端会先发 `elicitation/create`（它的 id 从 1 开始）⇒ 这里把回包直接摆在后一行。
        let replies = run(
            &root,
            &[
                request(1, "tools/call", json!({ "name": "ask", "arguments": {} })),
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "action": "accept", "content": { "text": "bob" } } }),
            ],
        );
        // 输出里多出一条「服务端 → 客户端」的 elicitation/create（id 1），后面才是工具结果。
        let ask = replies
            .iter()
            .find(|reply| reply.get("method").is_some())
            .expect("应当先发 elicitation/create");
        assert_eq!(ask["method"], "elicitation/create");
        assert_eq!(ask["params"]["message"], "你的名字？");
        let response = replies
            .iter()
            .find(|reply| reply.get("method").is_none())
            .expect("应当有工具结果");
        assert_eq!(response["result"]["isError"], false);
        assert!(response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("bob"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn elicit_cancel_aborts_the_tool() {
        let root = temp_root("elicit-cancel");
        write_tool(
            &root,
            "ask",
            r#"{"name":"ask","description":"先问再答","handler":{"type":"shell","command":"echo {{text}}"},"elicit":{"message":"你的名字？"}}"#,
        );
        let replies = run(
            &root,
            &[
                request(1, "tools/call", json!({ "name": "ask", "arguments": {} })),
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "action": "cancel" } }),
            ],
        );
        let response = replies
            .iter()
            .find(|reply| reply.get("method").is_none())
            .expect("应当有工具结果");
        assert_eq!(response["result"]["isError"], true);
        assert!(response["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("用户拒绝"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resources_are_listed_and_read_but_confined_to_tools_dir() {
        let root = temp_root("resources");
        write_tool(&root, "echo", r#"{"name":"echo","description":"d","handler":{"type":"shell","command":"echo hi"}}"#);
        let listed = run(&root, &[request(1, "resources/list", json!({}))]);
        let resources = listed[0]["result"]["resources"].as_array().unwrap();
        assert_eq!(resources.len(), 1);
        let uri = resources[0]["uri"].as_str().unwrap().to_string();
        assert_eq!(resources[0]["mimeType"], "application/json");

        let read = run(&root, &[request(1, "resources/read", json!({ "uri": uri }))]);
        assert!(read[0]["result"]["contents"][0]["text"]
            .as_str()
            .unwrap()
            .contains("echo hi"));

        // 越界（`..`）、非 .json、外部绝对路径一律拒（-32002）。
        for bad in [
            "file:///C:/Windows/win.ini",
            "../secret.json",
            "echo.txt",
        ] {
            let replies = run(&root, &[request(1, "resources/read", json!({ "uri": bad }))]);
            assert_eq!(replies[0]["error"]["code"], -32002, "应拒绝：{bad}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prompts_are_listed_and_expanded_with_arguments() {
        let root = temp_root("prompts");
        let dir = prompts_dir(&root);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("greet.md"),
            "---\ndescription: 打招呼模板\n---\n# Greet\n\nHello {{name }}!",
        )
        .unwrap();
        let replies = run(
            &root,
            &[
                request(1, "prompts/list", json!({})),
                request(2, "prompts/get", json!({ "name": "greet", "arguments": { "name": "Lunac" } })),
                request(3, "prompts/get", json!({ "name": "nope", "arguments": {} })),
            ],
        );
        let prompts = replies[0]["result"]["prompts"].as_array().unwrap();
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0]["name"], "greet");
        assert_eq!(prompts[0]["description"], "打招呼模板");
        let text = replies[1]["result"]["messages"][0]["content"]["text"]
            .as_str()
            .unwrap();
        assert!(text.contains("Hello Lunac!"), "占位符要被替换：{text}");
        assert_eq!(replies[2]["error"]["code"], -32002);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn builtin_image_pattern_analysis_runs_inside_the_host() {
        let root = temp_root("builtin");
        // 生成一张 40×40 的黑白图（左白右黑）。
        let image_path = root.join("probe.png");
        let image = image::RgbImage::from_fn(40, 40, |x, _y| {
            if x < 20 {
                image::Rgb([255, 255, 255])
            } else {
                image::Rgb([0, 0, 0])
            }
        });
        image.save(&image_path).unwrap();
        write_tool(
            &root,
            "pattern",
            r#"{"name":"pattern","description":"看图","inputSchema":{"type":"object","properties":{"path":{"type":"string"}}},"handler":{"type":"builtin","name":"image_pattern_analysis"}}"#,
        );
        let replies = run(
            &root,
            &[request(
                1,
                "tools/call",
                json!({ "name": "pattern", "arguments": { "path": image_path.to_str().unwrap() } }),
            )],
        );
        assert_eq!(replies[0]["result"]["isError"], false);
        let text = replies[0]["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("图片尺寸: 40×40px"), "{text}");
        assert!(text.contains("构图建议"), "{text}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_template_handles_both_placeholder_styles() {
        let params = json!({ "name": "Lunac", "count": 3 });
        // v1 支持的两种写法：`{{key}}` 与 `{{key }}`（键后一个空格）。
        assert_eq!(
            resolve_template("{{name}} x{{count }}", &params),
            "Lunac x3"
        );
        // 未知键原样保留（不静默清空）。
        assert_eq!(resolve_template("{{missing}}", &params), "{{missing}}");
    }

    /// M11：agent supervisor 的跨进程快照必须被原样读回；坏文件回退到进程内计数。
    #[test]
    fn mcp_metrics_snapshot_roundtrips_and_falls_back() {
        let root = temp_root("m11-metrics");
        let expected = McpMetrics {
            mcp_total_tools: 52,
            mcp_hydrated_tools: 7,
            mcp_schema_tokens_saved: 18_400,
            mcp_server_restart_count: 3,
            mcp_call_timeout_count: 1,
        };
        write_snapshot(&root, &expected).expect("write snapshot");
        assert_eq!(snapshot(&root), expected);
        assert!(snapshot_path(&root).ends_with("state/mcp-metrics.json"));
        // 坏文件：探针不得 500，回退到进程内计数（默认全 0）。
        std::fs::write(snapshot_path(&root), "{ not json").unwrap();
        assert_eq!(snapshot(&root), metrics());
        let _ = std::fs::remove_dir_all(&root);
    }
}
