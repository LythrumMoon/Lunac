// core-agent/src/tools_schema_bridge.rs
// ToolGateway 的 schema / help，以及「必须走 MCP 桥」工具清单与它们的 schema。
// 纯机械拆分自 tools.rs —— 文本逐字节保持原样，禁止改动。

use serde_json::{json, Value};

// ── 冻结前缀 ToolGateway（Wave 2 P-CLEAN-1）────────────────────────
//
// 顶层 `tools` 数组在整个会话里逐字节不变（CleanCore / GuidedCore 只注册这一件
// 附加工具），所有按需工具说明与执行结果都落在对话尾部的 `tool_result` 里。
// `op="call"` 解包后直接复用 [`run`] —— Wave 1 的 R4 预检 / `permissions.json` /
// OS 沙箱因此 100% 同源，不存在第二条绕过路径。

/// `ToolGateway` 的 schema：`{ op: search | help | call, tool?: string, query?: string, args?: object }`。
pub fn tool_gateway_def() -> Value {
    json!({
        "name": "ToolGateway",
        "description": "Frozen-prefix tool gateway. The top-level tools array never changes \
            mid-session and holds the 14 core primitives; every other built-in tool and \
            every external MCP tool is reached from here. op=\"search\" + query finds deferred \
            tools by keyword (bilingual aliases included) and returns name + one-line \
            description + top-level parameters; op=\"help\" + tool reads a tool's full schema; \
            op=\"call\" + tool + args runs it through the same SecurityGuard policy and OS sandbox kernel as \
            a direct call. External MCP tools live behind the \"mcp:\" namespace: op=\"help\", \
            tool=\"mcp\" lists the compact catalog; op=\"help\", tool=\"mcp:<name>\" returns that \
            tool's full JSON schema. Never call ToolGateway recursively.",
        "input_schema": {
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["search", "help", "call"],
                    "description": "search = find a deferred tool by keyword; help = read a tool schema; call = execute a tool"
                },
                "query": {
                    "type": "string",
                    "description": "Keywords for op=search (tool name, purpose, or Chinese/English alias such as 截图 / browser / cron)"
                },
                "tool": {
                    "type": "string",
                    "description": "Registry tool name (e.g. Glob, Grep, ApplyPatch, Screenshot) — required for op=help and op=call"
                },
                "args": {
                    "type": "object",
                    "description": "Arguments object for the target tool (op=call only)"
                }
            },
            "required": ["op"]
        }
    })
}

fn gateway_schema_summary(schema: &Value) -> String {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return "(no parameters)".to_string();
    };
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts = Vec::new();
    for (name, spec) in props {
        let kind = spec
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("any");
        let flag = if required.contains(&name.as_str()) {
            "required"
        } else {
            "optional"
        };
        let desc = spec
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let desc = crate::log::truncate_chars(desc, 140).replace(['\r', '\n'], " ");
        if desc.is_empty() {
            parts.push(format!("{name}: {kind} ({flag})"));
        } else {
            parts.push(format!("{name}: {kind} ({flag}) - {desc}"));
        }
    }
    if parts.is_empty() {
        "(no parameters)".to_string()
    } else {
        parts.join("; ")
    }
}

fn gateway_help_text(def: &Value) -> String {
    let name = def.get("name").and_then(Value::as_str).unwrap_or("?");
    let desc = def
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .replace(['\r', '\n'], " ");
    let desc = crate::log::truncate_chars(&desc, 600);
    let params = def
        .get("input_schema")
        .map(gateway_schema_summary)
        .unwrap_or_else(|| "(no parameters)".to_string());
    format!("Tool: {name}\nDescription: {desc}\nParameters: {params}")
}

/// `op="help"`：在完整的内置工具注册表（[`defs`]）里查一件工具，返回简洁的
/// 描述 + 参数摘要。命中不到返回 `None`（调用方转成可纠正的 `tool_result` 错误）。
pub fn tool_gateway_help(name: &str) -> Option<String> {
    let wanted = name.trim();
    if wanted.is_empty() {
        return None;
    }
    if wanted.eq_ignore_ascii_case("ToolGateway") {
        return Some(gateway_help_text(&tool_gateway_def()));
    }
    crate::tools_schema_ext::defs(&[])
        .iter()
        .find(|def| {
            def.get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
        })
        .map(gateway_help_text)
}

/// **必须走 MCP 桥**才能跑的工具名（A3/A4，2026-09-20）。
///
/// 四件里只有 `SessionSearch` / `MemorySearch` 在 `defs()` 恒返回的那张表里（内置一等公民，
/// 桥没接通时调用会**如实报错 / 回空结果**而不是编造结果）；另外三件都由 `main.rs`
/// **条件注册** —— resources 读侧要「桥真的接上了用户工具」才追加，`Remember` 要「桥接通了」才追加。
///
/// 集中在一处是为了三件事**不会各写各的**：
///   ① `dispatch_tool` 的「无桥就早退」（给模型的错误文案要一致）；
///   ② `subagent_tool_defs()` 要把它们剔掉（子代理不接桥 ⇒ 留着就是保证失败）；
///   ③ 启动时的条件注册。
/// **新增这类工具只改这个数组**，别在三处分别硬编码字符串。
pub const BRIDGE_TOOLS: [&str; 14] = [
    "SessionSearch",
    // 长期记忆的只读检索（§待办 3-9 B 项，2026-10-17）：走 `lunac/memory_read`，只读。
    "MemorySearch",
    // 资源库来源（A5，2026-10-18）：读列表 / 安装一条都走宿主（来源目录在宿主侧）。
    "ResourceHubSearch",
    "SourceInstall",
    "ListMcpResources",
    "ReadMcpResource",
    "ListMcpPrompts",
    "GetMcpPrompt",
    "Remember",
    // 桌宠自我区（2026-10-13，人格地基）：两条都走宿主桥的 `lunac/pet_growth_write` /
    // `lunac/persona_suggestion_write`（**只追加**）。进这张表即自动：① 子代理里被剔掉
    // （见 `subagent_tool_defs`）；② 没桥时早退报同一句错（不静默失败）。
    "PetGrowth",
    "PetPersonaSuggest",
    // 插件存储 / 工具链（CMD-052B，2026-12-29）：数据与可执行文件都在宿主的插件桶里
    // （`plugin-data/<id>/kv.json`、`plugins/<id>/.toolchain`），agent 侧没有第二份实现。
    // 进这张表 = ① 没桥就早退（不静默失败）、② 子代理里被剔掉。
    // 审批**逐 action** 判（见 [`plugin_read_only_action`]），不能只看名字。
    "PluginStorage",
    "PluginToolchain",
    // 桌宠模型数据（CMD-061）：别名表 / 动作参数链 / 动作链都放在**当前模型目录**里，
    // 只有宿主知道那个目录（配置在 `<exe 根>/plugin-data/pet/`）⇒ 必须过桥。
    "PetModelConfig",
];

/// 把历史工具名归一化到当前的规范名（CMD-071）。
///
/// 四个 resources / prompts 读侧工具此前带冗余的 `Tool` 后缀；schema 与事件里已统一
/// 去掉，但老会话、老提示词和用户脚本仍可能用旧名。**归一化只发生在分发层**——
/// 规范名是唯一真相源，别名不会重新出现在工具表里。
pub fn canonical_bridge_tool(name: &str) -> &str {
    match name {
        "ListMcpResourcesTool" => "ListMcpResources",
        "ReadMcpResourceTool" => "ReadMcpResource",
        "ListMcpPromptsTool" => "ListMcpPrompts",
        "GetMcpPromptTool" => "GetMcpPrompt",
        other => other,
    }
}

/// 该工具是否必须走 MCP 桥（见 [`BRIDGE_TOOLS`]）。
pub fn needs_bridge(name: &str) -> bool {
    BRIDGE_TOOLS.contains(&canonical_bridge_tool(name))
}

/// `Remember` 的 schema（A4，长期记忆的**写入侧**）。**不进 `defs()`** —— 由 `main.rs`
/// 在桥接通时条件追加（没桥就写不进去，注册了就是一件必然失败的工具）。
///
/// 与 `TodoWrite` 的区别要说清（模型最容易混）：`TodoWrite` 只改**本回合**的待办面板，
/// 回合结束即失去意义；`Remember` 写的是**跨会话**的长期记忆，进程重启后仍会注入。
pub fn remember_tool() -> Value {
    json!({
        "name": "Remember",
        "description": "Save ONE durable fact to the user's long-term memory (a small local \
            file that is loaded into your context at the start of every future session). Use \
            it for things that stay true across conversations and that you would otherwise \
            have to be told again: the user's stated preferences, project conventions, how \
            their environment is set up, decisions reached and why. Do NOT use it for \
            one-off details, for anything already in the long-term memory you were given, or \
            for the current task's progress (use TodoWrite for that). Write one concise \
            self-contained fact per call, in the user's own language.",
        "input_schema": {
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "One self-contained fact to remember (a sentence or two)."
                },
                "replace": {
                    "type": "boolean",
                    "description": "Replace the ENTIRE memory with `content` instead of appending. Only for consolidating/rewriting when the memory is full or messy."
                },
                "page": {
                    "type": "string",
                    "description": "Optional page to file this fact under (lowercase slug: letters / digits / - / _, e.g. \"build\" or \"env\"). Pages are read back together with the main memory under a `## <page>` heading; they are a grouping device only. Omit to use the single default memory. With replace=true, only that page is replaced."
                }
            },
            "required": ["content"]
        }
    })
}

/// `RunScript` 的 schema（§待办 3-28.15 PTC / Code Mode）。**不进 `defs()`** —— 由
/// `main.rs` 在 `LUNAC_PTC=on` 时条件追加；默认关着时模型根本看不到它。
///
/// 只绑定**只读**三件（`Read` / `Glob` / `Grep`）：一次 `tool_use` 里把「读 A、读 B、
/// 读 C 再合并」压成一次模型往返。写类 / 命令类 / 网络类**刻意不绑定** —— 程序里第 N 次
/// 调用没法在当下弹审批卡（docs/ptc-research.md §3.4）。
pub fn run_script_tool() -> Value {
    json!({
        "name": "RunScript",
        "description": "Run a short JavaScript program that calls READ-ONLY tools in a loop \
            and returns only what you print. Use it when a task needs many Read / Glob / Grep \
            calls whose results you would otherwise have to copy between steps: one script \
            replaces many round-trips. Available bindings: `lunac.read(path, {offset, limit})`, \
            `lunac.glob(pattern, {path})`, `lunac.grep(pattern, {path, glob})` — each returns the \
            tool's text. Use `console.log(...)` for the result you want back; only that output \
            is returned (plus a per-call trace). No filesystem / network / require access. \
            Hard limits: 50 tool calls, 60 seconds, 256 KiB of intermediate text; exceeding any \
            of them aborts the script and reports why.",
        "input_schema": {
            "type": "object",
            "properties": {
                "code": {
                    "type": "string",
                    "description": "JavaScript source to run (max 20,000 chars). Call the `lunac` bindings and print with `console.log`."
                }
            },
            "required": ["code"]
        }
    })
}

/// `PetGrowth` 的 schema（2026-10-13，人格地基）。**不进 `defs()`** —— 由 `main.rs`
/// 在桥接通时条件追加；且**只在桌宠发起的那一轮**可调用（其余轮会被 `dispatch_tool` 拒）。
///
/// 它写的是**桌宠自己的成长笔记**（关于「自己该怎么表现」的观察 / 习惯），与 `Remember`
/// （用户的长期记忆）是两回事：成长笔记只注入桌宠轮、**只追加**、不可改删历史（改删只由用户
/// 在界面里逐条做）。
pub fn pet_growth_tool() -> Value {
    json!({
        "name": "PetGrowth",
        "description": "Append ONE short note to your own growth log as the desktop pet — a \
            durable observation or habit about how you should behave (tone, pace, what you \
            noticed works). This is your private self-notes, not the user's memory. Use it only \
            during a desktop-pet turn, for something worth carrying into future pet \
            conversations. Append-only — you cannot edit or delete past notes. Write one concise \
            self-contained line per call, in the language you speak to the user.",
        "input_schema": {
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "One self-contained observation about how to behave (a sentence)."
                }
            },
            "required": ["content"]
        }
    })
}

/// `StickerSearch` 的 schema（Batch 21）。**不进 `defs()`** —— 由 `lib.rs` 按
/// `LUNAC_PET_SLOT`（桌宠槽）条件追加，分发侧再用同一判据兜一道。
///
/// 桌宠想配一张表情时调它：只回**直链图片**（`https://` + `.png/.jpg/.jpeg/.webp/.gif`），
/// 模型拿到后在回复里写一条 `![描述](url)`，气泡就会把它渲染成图。
pub fn sticker_search_tool() -> Value {
    json!({
        "name": "StickerSearch",
        "description": "Search the web for ONE sticker / reaction image to attach to your \
            reply as the desktop pet. Read-only: it only reads the network and writes nothing. \
            Returns up to 5 candidates as JSON `{ query, stickers: [{ title, imageUrl, sourceUrl }] }` \
            where `imageUrl` is always a direct https image link you can embed. Use it when a \
            mood clearly calls for a picture; then embed AT MOST ONE of the returned \
            `imageUrl`s in your reply as markdown `![short description](url)`. If none of them \
            fit (or the list is empty), just answer in words — never invent an image URL.",
        "input_schema": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "What the sticker should show, in a few words (e.g. \"开心 猫\" / \"confused dog\")."
                },
                "limit": {
                    "type": "integer",
                    "description": "How many candidates to return (1-5, default 5)."
                }
            },
            "required": ["query"]
        }
    })
}

/// `PetPersonaSuggest` 的 schema（2026-10-13，人格地基）。**不进 `defs()`**，条件注册，
/// **只在桌宠轮可调用**。
///
/// ⚠️ 它**改不了核心人格**：只会把一条「修订建议」写进固定路径的建议区，由用户之后在界面里
/// **接受 → 合并**（事前确认，非「已阅」）。AI 侧没有任何直接写 `pet-persona.md` 的路径。
pub fn persona_suggestion_tool() -> Value {
    json!({
        "name": "PetPersonaSuggest",
        "description": "Propose ONE change to your own core persona (the desktop pet's persona). \
            You CANNOT edit the persona yourself — this only records a suggestion for the user to \
            review and merge later (they decide). Use it during a desktop-pet turn when you notice \
            the persona should say something differently. Write one concise, actionable proposal \
            per call, in the user's language.",
        "input_schema": {
            "type": "object",
            "properties": {
                "content": {
                    "type": "string",
                    "description": "One concrete proposed change to the persona (a sentence)."
                }
            },
            "required": ["content"]
        }
    })
}

/// `ListMcpResources` 的 schema（A3）。**不进 `defs()`** —— 它由 `main.rs`
/// 在「桥接上了用户工具」时才条件追加（理由见那里的注释）。
///
/// CMD-071：名字去掉冗余的 `Tool` 后缀；旧的 `ListMcpResourcesTool` 仍由
/// [`canonical_bridge_tool`] 映射到同一个规范名，老会话 / 老提示词照常可用。
pub fn list_resources_tool() -> Value {
    json!({
        "name": "ListMcpResources",
        "description": "List the MCP resources this app exposes. Right now that is the \
            user's own custom tool definition files (`tools\\*.json`) — one resource per \
            file. Use it when you need to know which user-defined tools exist, then \
            ReadMcpResource to look at one. Read-only and local: it never touches \
            the network. Returns an empty list when the user has no custom tools.",
        "input_schema": {
            "type": "object",
            "properties": {},
            "required": []
        }
    })
}

/// `ReadMcpResource` 的 schema（A3）。同上，条件注册。
pub fn read_resource_tool() -> Value {
    json!({
        "name": "ReadMcpResource",
        "description": "Read one MCP resource by `uri` (get the URI from \
            ListMcpResources). This is how you inspect a user-defined tool definition \
            when you need more than its schema — e.g. which shell command or HTTP endpoint \
            its handler actually uses. Only resources under this app's own tools directory \
            can be read; anything else is refused. Read-only and local.",
        "input_schema": {
            "type": "object",
            "properties": {
                "uri": {
                    "type": "string",
                    "description": "Resource URI, exactly as returned by ListMcpResources (e.g. file:///C:/…/tools/deploy.json). A bare file name such as `deploy` also works."
                }
            },
            "required": ["uri"]
        }
    })
}

/// `ListMcpPrompts` 的 schema（A13）。**不进 `defs()`** —— 由 `main.rs` 在
/// 「桥接上了用户工具」时条件追加（理由同 resources 读侧：没桥就必然失败）。
///
/// prompts 与 resources 的区别：**resources 是「给模型看的资料」，prompts 是
/// 「用户写好的提示词模板」**（`<exe 根>\prompts\*.md`）。后者被取用时展开成一段
/// 可直接执行的指令文本 —— 相当于用户预先备好的 slash 命令。
pub fn list_prompts_tool() -> Value {
    json!({
        "name": "ListMcpPrompts",
        "description": "List the MCP prompts (reusable prompt templates) this app exposes. \
            They come from the user's own prompt files (`prompts\\*.md`) and are ready-made \
            instructions the user prepared for tasks they repeat. Use it to discover what is \
            available, then GetMcpPrompt to render one into concrete instructions. \
            Read-only and local: it never touches the network. Returns an empty list when \
            the user has no prompt templates.",
        "input_schema": {
            "type": "object",
            "properties": {},
            "required": []
        }
    })
}

/// `GetMcpPrompt` 的 schema（A13）。同上，条件注册。
pub fn get_prompt_tool() -> Value {
    json!({
        "name": "GetMcpPrompt",
        "description": "Render one MCP prompt (get its name from ListMcpPrompts) into \
            concrete instructions, filling any `{{placeholders}}` with the `arguments` you \
            pass. Use this when the user asks for a task that matches one of the available \
            prompts — the returned text is the user's own prepared instructions. Read-only \
            and local.",
        "input_schema": {
            "type": "object",
            "properties": {
                "name": {
                    "type": "string",
                    "description": "Prompt name, exactly as returned by ListMcpPrompts."
                },
                "arguments": {
                    "type": "object",
                    "description": "Values for the prompt's `{{placeholders}}` (key → string). Omit or pass {} when the prompt has none."
                }
            },
            "required": ["name"]
        }
    })
}

/// `PluginStorage` 的 schema（CMD-052B，2026-12-29）。**不进 `defs()`** —— 由 `main.rs`
/// 在宿主桥接通时条件追加（存储文件在宿主侧，没桥就是一件必然失败的工具）。
///
/// 只讲「做什么 / 哪个参数必填」，不抄宿主那边的配额数字之外的东西：配额超了宿主会回
/// 一句带实际大小的人话，模型照抄给用户即可。
pub fn plugin_storage_tool() -> Value {
    json!({
        "name": "PluginStorage",
        "description": "Read or write the key-value store of ONE installed Lunac plugin (the \
            host keeps it in `plugin-data/<plugin_id>/kv.json`; quotas: 256 KiB per plugin, \
            64 KiB per value, 256 keys). `list` / `get` are read-only. `set` / `delete` / \
            `clear` write to disk: they need user approval and are refused in read-only / \
            plan mode. Use it when the user asks you to inspect or repair a plugin's saved \
            settings. `set` replaces the whole value stored under that key.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "get", "set", "delete", "clear"],
                    "description": "list = every key of that plugin; get = one key; set = write one key (needs value); delete = remove one key; clear = wipe the plugin's whole store."
                },
                "plugin_id": {
                    "type": "string",
                    "description": "Plugin id exactly as installed (letters / digits / . _ -, max 64 chars)."
                },
                "key": {
                    "type": "string",
                    "description": "Key name (required for get / set / delete; max 128 chars)."
                },
                "value": {
                    "description": "Any JSON value to store (required for set; max 64 KiB once serialized)."
                }
            },
            "required": ["action", "plugin_id"]
        }
    })
}

/// `PluginToolchain` 的 schema（CMD-052B）。同样**不进 `defs()`**、由 `main.rs` 条件追加。
///
/// `status` 只读；其余动作会下二进制 / 跑构建 / 停进程 —— 卡上要能看到这一层差别，
/// 所以描述里把两类动作分开写。
pub fn plugin_toolchain_tool() -> Value {
    json!({
        "name": "PluginToolchain",
        "description": "Inspect or control the dev toolchain of ONE installed Lunac plugin \
            (the `dev` section of its manifest: downloadable toolchains plus a build \
            command). `status` is read-only. `grant` / `revoke` / `install` / `build` / \
            `stop` change this machine (download executables, run the plugin's build, kill \
            it): they need user approval and are refused in read-only / plan mode. \
            `install` and `build` only work after the plugin's `dev` section is granted.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["status", "grant", "revoke", "install", "build", "stop"],
                    "description": "status = what the plugin declares plus granted / running; grant = trust its dev section; revoke = drop that trust (also stops a running build); install = download its toolchains; build = run dev.build; stop = kill a running build."
                },
                "plugin_id": {
                    "type": "string",
                    "description": "Plugin id exactly as installed."
                },
                "purge": {
                    "type": "boolean",
                    "description": "revoke only: also delete the plugin's `.toolchain` directory (the downloaded toolchains)."
                }
            },
            "required": ["action", "plugin_id"]
        }
    })
}

/// `PetModelConfig` 的 schema（CMD-061 Item 5）。同样**不进 `defs()`**、由 `main.rs` 条件追加。
///
/// 前四条只读（读模型目录下的三份旁挂 JSON）；写六条会改用户的模型文件夹，所以
/// 描述里把两类分开写 —— 审批卡上要能一眼看出这次只读还是要写。
pub fn pet_model_config_tool() -> Value {
    json!({
        "name": "PetModelConfig",
        "description": "Read or edit the desktop pet model's own config that lives inside \
            the currently loaded Live2D model folder (`<model>/lunac-live2d/`): per-parameter \
            debug aliases / descriptions, per-motion parameter chains, and multi-motion action \
            chains. `get_aliases` / `list_motions` / `list_motion_chains` / `list_chains` are \
            read-only. `set_alias` / `delete_alias` / `save_motion_chain` / \
            `delete_motion_chain` / `save_chain` / `delete_chain` write into the model folder: \
            they need user approval and are refused in read-only / plan mode. Motion chains are \
            keyed by motion name; action chains are keyed by chain name.",
        "input_schema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "get_aliases",
                        "list_motions",
                        "list_motion_chains",
                        "list_chains",
                        "set_alias",
                        "delete_alias",
                        "save_motion_chain",
                        "delete_motion_chain",
                        "save_chain",
                        "delete_chain"
                    ],
                    "description": "get_aliases = the alias table; list_motions = *.motion3.json \
                        names in the model folder; list_motion_chains / list_chains = the saved \
                        chains; set_alias = set alias and/or description for one parameter \
                        (empty both deletes it); delete_alias = drop one parameter's alias; \
                        save_motion_chain / save_chain = create or replace one chain; \
                        delete_motion_chain / delete_chain = remove one chain."
                },
                "param_id": {
                    "type": "string",
                    "description": "set_alias / delete_alias: the Cubism parameter id, e.g. \
                        \"ParamAngleX\"."
                },
                "alias": {
                    "type": "string",
                    "description": "set_alias: the short user-facing name, e.g. \"左眼睁开\"."
                },
                "description": {
                    "type": "string",
                    "description": "set_alias: what this parameter does, e.g. \
                        \"0=闭眼，1=完全睁开\"."
                },
                "name": {
                    "type": "string",
                    "description": "save_* / delete_*: the motion name (motion chains) or the \
                        chain name (action chains)."
                },
                "loop": {
                    "type": "boolean",
                    "description": "save_*: whether the chain loops (default false)."
                },
                "steps": {
                    "type": "array",
                    "description": "save_*: the step list. Motion chain steps are \
                        {kind:\"param\", paramId, targetValue, durationMs, delayMs, \
                        easing, resetAfter} or {kind:\"expression\", name, enabled, durationMs, \
                        delayMs}; action chain steps are {motion, delayMs}."
                }
            },
            "required": ["action"]
        }
    })
}
