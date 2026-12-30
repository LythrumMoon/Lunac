// core-agent/src/tools_schema_ext.rs
// 内置工具 schema 后半段（SendUserFile .. TerminalStop）+ 代码符号 / 终端条件追加 + disallowed 过滤。
// 纯机械拆分自 tools.rs —— 文本、字段、顺序逐字节保持原样（Prompt Cache 冻结前缀），禁止改动。

use serde_json::{json, Value};

/// 内置工具的 schema 表；`disallowed`（来自 `--disallowedTools`）里的
/// 名字不进入请求体 —— 数组更短，也少一轮缓存失效。
pub fn defs(disallowed: &[String]) -> Vec<Value> {
    let mut all = crate::tools_schema_core::core_builtin_defs();
    all.extend(vec![
        json!({
            "name": "SendUserFile",
            "description": "Present a local file to the user as a card in the conversation: its \
                name, path, size and type, with buttons to open it or reveal it in the file \
                manager. Use it when the user asks for a file (a report, an export, a generated \
                artifact) and you want to hand it over explicitly instead of merely mentioning \
                the path in your reply. The path is resolved and checked exactly like Read (the \
                workspace boundary applies), and a missing file is reported as a readable error — \
                nothing is presented until the file exists. Only metadata is delivered; with \
                preview=true a short text excerpt is attached for text files (large files and \
                binaries are never sent in full).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to the file to hand over" },
                    "preview": { "type": "boolean", "description": "Attach a short text excerpt for text files (default false)" }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "PushNotification",
            "description": "Send a desktop notification to the user (a title and a body) — a short \
                heads-up about something that happened while they were not looking at the app (a \
                long task finished, an error needs attention). Use it sparingly: it interrupts. \
                Do not use it to reply, to ask a question, or for anything that belongs in the \
                conversation. It is rate-limited — a second call within a few seconds is refused.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short notification title (one line)" },
                    "body": { "type": "string", "description": "Notification body text" },
                    "severity": {
                        "type": "string",
                        "enum": ["info", "warning", "critical"],
                        "description": "How urgent this notification is: \"info\" (default, a plain heads-up), \"warning\" (something needs attention soon) or \"critical\" (a failure or a blocking problem). Unknown values fall back to \"info\"."
                    }
                },
                "required": ["title", "body"]
            }
        }),
        json!({
            "name": "RepoMap",
            "description": "Build a compact structural map of the workspace: every source file \
                with its top-level symbols (functions, classes, structs, traits, interfaces, ...), \
                ranked so the most-referenced files and symbols come first and trimmed to a token \
                budget. Use it before reading files one by one, to see what exists and which files \
                are central to the code. Symbol extraction is a regex approximation — it may miss \
                or over-report a few names, so treat the map as a guide, not a contract. Read-only \
                and local: it never runs code, writes anything, or touches the network.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Base directory to map (defaults to the working directory)" }
                },
                "required": []
            }
        }),
        json!({
            "name": "LSP",
            "description": "Get compiler / language-server diagnostics for ONE source file, the \
                way an editor would: it starts the local language server for that file type \
                (rust-analyzer, typescript-language-server, pyright-langserver / pylsp, gopls, \
                clangd, lua-language-server — whichever is on PATH), opens the file, and returns \
                the diagnostics it publishes. Use it after Write/Edit to check that the change \
                actually compiles instead of guessing. Read-only and local: it never writes your \
                files, never touches the network, and needs no approval. ALWAYS returns JSON text \
                with a reason: unsupported-extension (unknown file type), no-server (none of the \
                candidate servers is installed — `servers` lists what it looked for), \
                spawn-failed, initialize-failed, timeout (server did not publish diagnostics \
                before the deadline), read-failed. A file with no problems returns reason=ok and \
                an empty list. Note: it starts a fresh server per call and may wait for the \
                project to finish indexing — raise `timeout` for big rust-analyzer projects, and \
                prefer asking once after a batch of edits over asking after every single edit.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to the source file" },
                    "timeout": { "type": "integer", "description": "Total budget in milliseconds (default 20000, 1000..60000) — includes server start + analysis" },
                    "limit": { "type": "integer", "description": "Max diagnostics to return (default 50, 1..200)" }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "CronCreate",
            "description": "Create a scheduled task (cron job) that runs this agent in read-only \
                mode at a fixed interval or at a local wall-clock time. The job is stored on disk \
                and executed by the host application while it is running. Every run is a fresh \
                single-shot session with no conversation context, and tools that need approval \
                (writes, shells, web access, subagents) are denied — only read-only tools are \
                available. Requires an interactive approval card and a configured workspace. \
                Minimum interval is 15 minutes; maxRunsPerDay defaults to 12 (hard cap 48); \
                at most 20 jobs; the prompt must be 1..8000 characters and contain no credentials.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "schedule": {
                        "type": "object",
                        "description": "Either {kind:\"every\", everyMinutes:N} (N = 15..1440) or {kind:\"daily\", at:\"HH:MM\"} in local time",
                        "properties": {
                            "kind": { "type": "string", "enum": ["every", "daily"] },
                            "everyMinutes": { "type": "integer", "minimum": 15, "maximum": 1440 },
                            "at": { "type": "string", "description": "Local wall-clock time, exactly HH:MM (24-hour)" }
                        },
                        "required": ["kind"]
                    },
                    "prompt": {
                        "type": "string",
                        "description": "The query sent to a fresh read-only agent on every run (1..8000 chars). It must be self-contained — no conversation context is carried over."
                    },
                    "enabled": { "type": "boolean", "description": "Whether the job is enabled at creation (default true)" },
                    "scope": {
                        "type": "string",
                        "enum": ["global", "pet"],
                        "description": "Memory scope. Phase 1 only supports \"global\"; \"pet\" is rejected with an explanation."
                    },
                    "workspace": {
                        "type": "string",
                        "description": "Phase 1 only accepts an empty value or the current workspace path. A workspace must already be configured."
                    },
                    "notify": {
                        "type": "string",
                        "enum": ["none", "toast", "sound", "toast_sound"],
                        "description": "How the host announces a finished run (default \"toast\", an in-app overlay event)"
                    },
                    "maxRunsPerDay": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 48,
                        "description": "Per-job daily run cap (default 12, hard cap 48)"
                    }
                },
                "required": ["schedule", "prompt"]
            }
        }),
        json!({
            "name": "CronDelete",
            "description": "Delete a scheduled task by id. Idempotent: deleting an id that does \
                not exist still succeeds (alreadyGone=true), so retries are safe. No approval is \
                needed, but it is a write and is rejected in read-only (plan) mode.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Job id, as returned by CronCreate or CronList" }
                },
                "required": ["id"]
            }
        }),
        json!({
            "name": "CronList",
            "description": "List the scheduled tasks (cron jobs) stored in the local cron store, \
                merging each job definition with its last-run state (lastRunAt / nextRunAt / \
                lastStatus / lastSummary / lastError / runCount / failureCount / \
                consecutiveFailures / autoDisabled). Read-only and local. Prompts are truncated \
                to their first 200 characters; promptChars carries the original length. Jobs run \
                only while the host application is running, each run is a fresh read-only \
                session, and host-side daily caps may skip runs. Always returns JSON text; a \
                missing or corrupt store is reported with an explicit reason instead of throwing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "includeDisabled": { "type": "boolean", "description": "Include disabled jobs (default false)" },
                    "enabled": { "type": "boolean", "description": "When set, return only jobs whose enabled flag matches (overrides includeDisabled)" }
                },
                "required": []
            }
        }),
        json!({
            "name": "TaskEnqueue",
            "description": "Queue a one-shot long-running task for the host application to run in \
                the background. The task runs read-only (plan mode): writes, shells, web access, \
                subagents, cron tools and task tools are denied; only local read-only tools are \
                available. Tasks run one at a time in FIFO order. Each task gets up to maxRounds \
                rounds: the first round sends the prompt, later rounds continue the same session \
                (--continue --resume) while the model reports unfinished todos. The host must be \
                running. Requires an interactive approval card and a configured workspace. \
                Returns the new task id; use TaskList / TaskCancel to inspect or cancel it.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Self-contained task instruction (1..8000 chars)" },
                    "maxRounds": { "type": "integer", "description": "Continuation rounds, 1..20 (default 5)" }
                },
                "required": ["prompt"]
            }
        }),
        json!({
            "name": "TaskList",
            "description": "List queued background tasks from the local task queue, including \
                status (pending / running / done / failed / cancelled), round, sessionId, summary \
                and error. Read-only and local; prompts are truncated to their first 200 \
                characters. Always returns JSON text; a missing or corrupt store is reported \
                with an explicit reason instead of throwing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "includeFinished": { "type": "boolean", "description": "Include done / failed / cancelled tasks (default true)" }
                },
                "required": []
            }
        }),
        json!({
            "name": "TaskCancel",
            "description": "Cancel a queued background task by id. Only pending tasks can be \
                cancelled; a running task is rejected (let it finish or wait for the host to \
                stop). Idempotent: cancelling an already-cancelled id succeeds. No approval is \
                needed, but it is a write and is rejected in read-only (plan) mode.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Task id, as returned by TaskEnqueue or TaskList" }
                },
                "required": ["id"]
            }
        }),
        // `ImageMeasure`（§待办 3-19 第一步，2026-10-30）：**别猜像素坐标**。
        // 2026-10-27/29 的「四杯照片标尺寸」会话里，模型 12 轮都在写 PowerShell 采样脚本猜坐标；
        // 这一件把「量」变成一次确定性调用，描述里刻意写死「先量再画」的用法。
        json!({
            "name": "ImageMeasure",
            "description": "Measure a local image deterministically instead of estimating pixel \
                coordinates. Returns the image size, the foreground bounding box (pixels whose \
                luma is below `threshold`, optionally limited to `region`), the first/last \
                foreground pixel on requested rows / columns, and optionally an ASCII thumbnail. \
                Use it BEFORE drawing or reporting any coordinates: measure the edges here, then \
                pass exact numbers on. Numbers are absolute pixels of the decoded image; rows are \
                y, columns are x, and bbox.right / bbox.bottom are inclusive. Read-only and local.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to a png / jpeg / gif / bmp / webp file" },
                    "threshold": { "type": "integer", "description": "0-255. Pixels darker than this count as foreground (default 128)" },
                    "region": {
                        "type": "object",
                        "description": "Optional sub-rectangle to measure; clipped to the image",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        }
                    },
                    "scan_rows": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Row (y) indexes to report first/last foreground x on (max 32)"
                    },
                    "scan_cols": {
                        "type": "array",
                        "items": { "type": "integer" },
                        "description": "Column (x) indexes to report first/last foreground y on (max 32)"
                    },
                    "ascii_columns": { "type": "integer", "description": "Include an ASCII thumbnail this many characters wide (8-200)" }
                },
                "required": ["file_path"]
            }
        }),
        // `ImageAnnotate`（§待办 3-19 第二步，2026-10-30）：**别手写绘图脚本**。
        // 描述里刻意把「先 ImageMeasure 再画」「坐标越界会被拒」「画完 Read 回来看」写成用法，
        // 因为 2026-10-27/29 那次会话的病根就是模型拿不到确定的像素、只能反复猜。
        json!({
            "name": "ImageAnnotate",
            "description": "Draw dimension lines, extension lines, arrows and text (including \
                Chinese) onto a local image from a declarative spec, and save the result as PNG. \
                The tool does the drawing; you only supply coordinates in image pixels. \
                Workflow: (1) call ImageMeasure first to get exact edges, (2) send a spec here, \
                (3) Read the returned output file to look at it, (4) only tweak numbers that are \
                visibly wrong. Items are drawn in array order (later items paint on top). \
                Coordinates outside the image are rejected with the real image size, so no silent \
                clipping. Writes a new PNG (source is never overwritten) and reports every resolved \
                coordinate, so results can be re-checked with ImageMeasure.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Source image (png / jpeg / gif / bmp / webp), absolute or workspace-relative" },
                    "output_path": { "type": "string", "description": "PNG to write. Defaults to <source stem>.annotated.png beside the source" },
                    "font_family": { "type": "string", "description": "System font name for text; defaults to Microsoft YaHei, then SimHei / SimSun / Arial" },
                    "items": {
                        "type": "array",
                        "description": "Drawing items, painted in this order (max 200)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "type": { "type": "string", "enum": ["line", "dimension", "arrow", "text"], "description": "line = plain line (use for extension lines); dimension = dimension line with arrows and an optional label; arrow = single-headed leader; text = free text" },
                                "from": { "type": "object", "description": "Start point in image pixels (line / dimension / arrow)", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] },
                                "to": { "type": "object", "description": "End point in image pixels (line / dimension / arrow)", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] },
                                "at": { "type": "object", "description": "Anchor point: required for text; optional for a dimension label (default = midpoint, offset along the normal)", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] },
                                "text": { "type": "string", "description": "Text body (text) or label (dimension)" },
                                "color": { "type": "string", "description": "#RGB / #RRGGBB / #RRGGBBAA (alpha last, CSS order). Default #FF3B30" },
                                "width": { "type": "number", "description": "Stroke width in px, 0.5-64 (default 2)" },
                                "arrow": { "type": "string", "enum": ["none", "start", "end", "both"], "description": "Which ends get arrow heads; default both for dimension, end for arrow, none for line" },
                                "arrow_dir": { "type": "string", "enum": ["out", "in"], "description": "out = tip at the endpoint, triangle body inside the line (drafting standard); in = triangle drawn outside the endpoint" },
                                "arrow_size": { "type": "number", "description": "Arrow head length in px, 4-200 (default 14)" },
                                "size": { "type": "number", "description": "Font size in px for text / labels, 6-400 (default 20)" },
                                "align": { "type": "string", "enum": ["left", "center", "right"], "description": "Horizontal alignment against the anchor; vertical is always centered (default center for labels, left for text)" },
                                "label_offset": { "type": "number", "description": "Dimension label offset along the line normal (-dy, dx); negative puts it above a left-to-right horizontal line (default -14)" },
                                "bg": { "type": "string", "description": "Optional background box behind the text, same color syntax (use #00000080 for a translucent dark plate)" },
                                "pad": { "type": "number", "description": "Background box padding in px (default 4)" }
                            },
                            "required": ["type"]
                        }
                    }
                },
                "required": ["file_path", "items"]
            }
        }),
        // `OcrImage`（CMD-113）：系统自带的 WinRT OCR —— 读字，并给出每行的像素包围盒。
        // 与 `ImageMeasure` 成对：那件量「像素在哪」，这件读「像素写着什么」，
        // 于是「先读字拿坐标、再按坐标标注」整条链都不用模型猜。
        json!({
            "name": "OcrImage",
            "description": "Extract text from a local image with the Windows built-in \
                offline OCR engine (WinRT Windows.Media.Ocr) — no external binary, no network. \
                Returns the full recognized text plus one entry per text line with its pixel \
                bounding box (x, y, w, h = left, top, width, height), computed as the union of \
                that line's word boxes. Coordinates are absolute pixels of the image, the same \
                frame as ImageMeasure / ImageAnnotate, so they can be passed straight on. \
                ALWAYS call OcrImage -- never Read -- for an image file (.png / .jpg / .bmp / \
                .webp) when native vision is unavailable or an image attachment was skipped: \
                Read cannot decode pixels and only hands back mangled text. \
                Use it instead of guessing what a screenshot says; pair it with ImageMeasure \
                when you also need non-text geometry. Read-only and local.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path to a local png / jpeg / bmp / tiff image" },
                    "language": { "type": "string", "description": "Optional BCP-47 OCR language, e.g. zh-Hans-CN or en-US. Falls back to the user's installed OCR languages when omitted or not installed" }
                },
                "required": ["file_path"]
            }
        }),
        // `Screenshot`（§待办 3-28.5 第一步，2026-11-16）：**别再拼截图脚本**。
        // 2026-11-01 的手柄图会话里，模型只能现写 headless 浏览器 / PowerShell 截图，
        // 同一张图出了十几版；这一件把「抓一帧」变成一次确定性调用。
        json!({
            "name": "Screenshot",
            "description": "Capture the screen to a PNG file and return its path + pixel size. Use it \
                instead of writing headless-browser or PowerShell screenshot scripts. \
                mode=screen (default) captures the whole virtual desktop (all monitors merged); \
                mode=rect captures rect {x,y,width,height} in PHYSICAL screen pixels (negative \
                origins are allowed and clipped to the screen). The PNG goes to \
                <system temp>/lunac/shots/ and never into the workspace. Requires approval \
                because it reads the user's screen. DRM-protected windows come out black; \
                per-window capture is not implemented.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "mode": { "type": "string", "enum": ["screen", "rect"], "description": "screen = whole virtual desktop (default); rect = the rectangle below" },
                    "rect": {
                        "type": "object",
                        "description": "Required for mode=rect; physical screen pixels",
                        "properties": {
                            "x": { "type": "integer" },
                            "y": { "type": "integer" },
                            "width": { "type": "integer" },
                            "height": { "type": "integer" }
                        },
                        "required": ["x", "y", "width", "height"]
                    }
                }
            }
        }),
        // `ImageDiff`（§待办 3-28.5 第二步，2026-11-16）：视觉回归 = 固定镜头 + golden + diff。
        // 只读两张本地图片，给可复算的数字；**尺寸不同直接报错**（绝不缩放对齐）。
        json!({
            "name": "ImageDiff",
            "description": "Compare two local images pixel by pixel for visual regression (golden vs \
                actual). Returns width/height, differentPixels, percent, meanAbsDiff (0-255), the \
                bounding box of the differing pixels, and up to 32 sample points. Both images must \
                have the same size: the tool never scales, because scaling can hide an overall \
                offset. Render goldens with a fixed viewport and device scale factor. \
                Read-only and local.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "golden": { "type": "string", "description": "Path to the reference image (png / jpeg / gif / bmp / webp)" },
                    "actual": { "type": "string", "description": "Path to the image under test" },
                    "threshold": { "type": "integer", "description": "0-255. Per-channel difference above this counts as different (default 0)" }
                },
                "required": ["golden", "actual"]
            }
        }),
        // `ApplyPatch`（CMD-040，2026-12-29）：多文件、一次事务的补丁。
        // 与「循环调 Edit」的区别是**原子性**：全量校验通过才落盘，任何一处不匹配就零写入。
        json!({
            "name": "ApplyPatch",
            "description": "Apply one multi-file patch atomically, in the Codex apply_patch \
                grammar. Use it instead of a chain of Edit calls when one logical change spans \
                several files or several hunks. When making 2+ edits to the SAME file, prefer \
                one ApplyPatch call over repeated Edit calls — it validates every hunk before \
                writing. ALL-OR-NOTHING: the whole patch is validated \
                against the current files first; if any hunk does not match (or matches more \
                than once) NOTHING is written and you get the offending lines back. Text \
                fidelity: each file keeps its own UTF-8 BOM (needed by .ps1 / .nsi), its own \
                line endings (CRLF stays CRLF), and whether it ended with a newline. Grammar:\n\
                *** Begin Patch\n\
                *** Add File: path        (each content line prefixed with `+`; the file must \
                not exist)\n\
                *** Update File: path\n\
                @@ optional context text   (disambiguates when the same lines occur twice)\n\
                 unchanged context line (leading space)\n\
                -line to remove\n\
                +line to add\n\
                *** Move to: new/path     (optional, right after Update File:)\n\
                *** Delete File: path\n\
                *** End Patch\n\
                Paths are relative to the working directory. Hunk lines must match exactly \
                (including indentation).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "patch": { "type": "string", "description": "The complete patch text, starting with `*** Begin Patch` and ending with `*** End Patch`" }
                },
                "required": ["patch"]
            }
        }),
        // `SandboxExec`（CMD-040，2026-12-29）：**内核判定**的命令执行。
        // 与 `Cmd` 的差别不是参数，是判据来源：进程本身没有权限碰工作区之外的东西。
        // 输出第一行的 `[sandbox: <level> | ...]` 是**实际生效**的级别（降级就写降级后的名字）。
        json!({
            "name": "SandboxExec",
            "description": "Run a shell command inside a Windows kernel sandbox: an AppContainer \
                (kernel-denied outside the granted roots; outbound network blocked by the kernel \
                when network=false), falling back to a restricted token, and finally to a plain \
                process tree. The first output line is \
                `[sandbox: appcontainer|restricted_token|job_only | mode=... | net=... | exit=...]` \
                and reports the level that ACTUALLY took effect - when it says job_only there is \
                no filesystem or network isolation, so do not describe that run as sandboxed. \
                Output is capped per stream; the process tree is killed on timeout or stop. \
                Use `Cmd` when you need an unsandboxed shell with full user privileges.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command, run as `cmd.exe /C <command>`" },
                    "mode": { "type": "string", "enum": ["read-only", "workspace-write", "full-access"], "description": "Filesystem profile: read-only (writes denied), workspace-write (default: workspace + sandbox temp writable), full-access (no filesystem restriction)" },
                    "network": { "type": "boolean", "description": "Allow outbound network. Enforced by the kernel only under appcontainer (default false)" },
                    "cwd": { "type": "string", "description": "Working directory (defaults to the workspace root)" },
                    "timeout_ms": { "type": "integer", "description": "Timeout in milliseconds (default 120000, max 600000)" },
                    "bypass_sandbox": { "type": "boolean", "description": "Required for full-access / out-of-workspace execution; always forces an explicit approval card" }
                },
                "required": ["command"]
            }
        }),
        // `ComputerUse`（CMD-041，2026-12-30）：**后台**操作网页。
        // 与 `WebBrowser` 的区别是「常驻 + 可操作」：一次 start 之后会话还在，
        // click / type / scroll 都作用在同一个页面上，且全程 `--headless=new`，不碰前台。
        json!({
            "name": "ComputerUse",
            "description": "Drive a real browser in the BACKGROUND: `start` launches an \
                offscreen headless Edge/Chrome with its own throwaway profile, and the session \
                stays alive so `click` / `type` / `key` / `scroll` act on the same page across \
                calls. Nothing touches the user's screen, cursor, keyboard, clipboard or their \
                normal browser profile, and the user can watch (or take over) in the Preview \
                window. Use `snapshot` to get numbered interactive elements `[e1] button \
                \"Submit\" (x,y)` then pass `ref` (stale after the page changes - re-snapshot) \
                or explicit `x`/`y`. `screenshot` returns the frame as an image. Up to 4 \
                parallel sessions, each keyed by `session_id`. Always `close` when done.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": [
                            "start", "navigate", "snapshot", "screenshot", "click", "type",
                            "key", "scroll", "wait", "pause", "resume", "close"
                        ],
                        "description": "start = launch (or confirm) the session; navigate = go to \
                            `url`; snapshot = title/url/text + numbered elements; screenshot = \
                            capture the frame; click/type/key/scroll = interact; wait = sleep \
                            100-5000 ms; pause/resume = flip the agent's own pause flag; close = \
                            end the session and clean up"
                    },
                    "session_id": { "type": "string", "description": "Session key, [a-zA-Z0-9_-]{1,32} (default: \"default\")" },
                    "url": { "type": "string", "description": "Target URL for navigate (http/https)" },
                    "ref": { "type": "string", "description": "Element ref from the last snapshot, e.g. \"e3\" or \"[e3]\"" },
                    "x": { "type": "number", "description": "Viewport X in CSS pixels (clamped to the viewport)" },
                    "y": { "type": "number", "description": "Viewport Y in CSS pixels (clamped to the viewport)" },
                    "button": { "type": "string", "enum": ["left", "right", "double"], "description": "Mouse button for click (default left)" },
                    "text": { "type": "string", "description": "Text to insert for type" },
                    "submit": { "type": "boolean", "description": "Press Enter after typing (default false)" },
                    "key": { "type": "string", "enum": ["Enter", "Tab", "Escape", "Backspace", "ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight", "Space"], "description": "Key to press for key" },
                    "delta_x": { "type": "number", "description": "Horizontal scroll delta" },
                    "delta_y": { "type": "number", "description": "Vertical scroll delta (positive scrolls down)" },
                    "ms": { "type": "integer", "description": "Milliseconds for wait (clamped 100..5000)" }
                },
                "required": ["action"]
            }
        }),
        // `DesktopUi`（CMD-093，Stage 4B）：UIA 语义手 —— 枚举顶层窗口 / 子控件 / 桌面快照，
        // 以及唯一一个**可逆写**动作「切前台」。三件读动作与 `Read` 同级、自动放行；
        // `focus_window` 会抢焦点、走审批卡，并且返回动作前后的 `PostStateDelta`。
        // 只读档 / 计划相位下 `focus_window` 由 `write_blocked` 直接拒，读动作仍放行。
        // 窗口句柄来自 `list_windows` / `inspect_controls` 结果里的 `hwnd`。
        json!({
            "name": "DesktopUi",
            "description": "Inspect and focus native Windows desktop windows through the Win32/UIA \
                window tree (no screenshots, no blind clicking). Actions: `list_windows` returns \
                top-level windows (hwnd, title, class_name, pid, visible, bounds; optional \
                case-insensitive `filter` on title/class; default limit 100). `inspect_controls` \
                enumerates the child controls of one `hwnd` (class_name, text, bounds, enabled, \
                visible; default limit 200). `snapshot` returns the foreground hwnd/title, the \
                visible window count and a timestamp. `focus_window` brings one `hwnd` to the \
                foreground (REVERSIBLE write, requires approval) and returns the before/after \
                state delta; two consecutive zero-delta focus attempts return a short-circuit \
                hint instead of letting you retry blindly. The three read actions are read-only \
                and auto-allowed. Windows only.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list_windows", "inspect_controls", "snapshot", "focus_window"],
                        "description": "list_windows = top-level window list; inspect_controls = \
                            child controls of `hwnd`; snapshot = foreground + window count; \
                            focus_window = bring `hwnd` to the foreground (reversible write)"
                    },
                    "filter": { "type": "string", "description": "Optional case-insensitive substring matched against title and class name (list_windows only)" },
                    "hwnd": { "type": "integer", "description": "Window handle from a previous list_windows / inspect_controls result (required for inspect_controls and focus_window)" },
                    "limit": { "type": "integer", "description": "Max items to return, 1-500 (default 100 for list_windows, 200 for inspect_controls)" }
                },
                "required": ["action"]
            }
        }),
    ]);

    // M2（2026-12-08）：代码符号三件套。默认注册；`LUNAC_CODE_SYMBOLS=off` 时整组
    // 不进入 schema ⇒ 模型看不到、也不会调用，A/B 对照是真正的「关掉」。
    // 三件都是**只读本地文件**（与 `Read` 同级），不走 MCP 桥、不弹审批卡。
    if crate::tools::code_symbols_on() {
        all.push(json!({
            "name": "CodeOutline",
            "description": "List a source file's structure: functions, methods, structs, classes, \
                traits, interfaces, impls, enums, consts and type aliases, each with a 1-based \
                line range and a one-line signature. Use this instead of reading a large file \
                end-to-end. Supports Rust, TypeScript/TSX, JavaScript, Python, Go, and C/C headers.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source file path (absolute or workspace-relative)" }
                },
                "required": ["path"]
            }
        }));
        all.push(json!({
            "name": "FindSymbol",
            "description": "Find where a symbol is defined across the workspace (or a given scope). \
                Results are ranked: exact name match, then prefix, then substring (case-insensitive). \
                Use it to locate a function/struct/class/interface before reading or editing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Symbol name (or Parent::name)" },
                    "scope": { "type": "string", "description": "Optional directory or file to search in (default: the workspace root)" },
                    "limit": { "type": "integer", "description": "Max results, 1-500 (default 25)" }
                },
                "required": ["query"]
            }
        }));
        all.push(json!({
            "name": "ReadSymbol",
            "description": "Return the exact AST-bounded source of one symbol (function, method, \
                struct, class, trait, interface, impl, enum, const or type) with 1-based line \
                numbers. This reads only that declaration instead of the whole large file. Use \
                CodeOutline first when you do not know the exact symbol name.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Source file path (absolute or workspace-relative)" },
                    "symbol": { "type": "string", "description": "Symbol name (exact, case-insensitive, or Parent::name)" }
                },
                "required": ["path", "symbol"]
            }
        }));
    }

    // Wave 3 P-TERM-1：模型侧持久交互会话（双通道）。
    //
    // **刻意不进 `CleanCore` 顶层数组**（`harness::CLEAN_CORE_TOOL_NAMES` 仍然只有
    // 7 颗原语 + `ToolGateway`）：模型必须经 `ToolGateway(op="help"|"call")` 按需
    // 调用，静态前缀逐字节不变，Prompt Cache 不受影响。无状态原子命令仍走
    // `Cmd` / `PowerShell`（OS 沙箱）；这组只负责「保持一个活会话」。
    all.push(json!({
        "name": "TerminalStart",
        "description": "Start (or replace) a persistent interactive terminal session. Unlike \
            Cmd/PowerShell (one-shot, sandboxed), the session keeps its cwd, variables and \
            scrollback between calls. Use TerminalWrite to type, TerminalRead for a clean \
            ANSI-stripped snapshot, TerminalResize to report size, TerminalStop to close. \
            The preview pane can take over the same session id at any time.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" },
                "shell": { "type": "string", "description": "cmd / powershell / bash / zsh / sh / pwsh (host default when omitted)" },
                "cwd": { "type": "string", "description": "Absolute or workspace-relative working directory" },
                "cols": { "type": "integer", "description": "Initial columns (20-400, default 120)" },
                "rows": { "type": "integer", "description": "Initial rows (5-200, default 30)" }
            }
        }
    }));
    all.push(json!({
        "name": "TerminalWrite",
        "description": "Type into a persistent terminal session. Send text and a trailing newline \
            (\\n is normalized to \\r\\n) to run a command. Backspace \\x7f is handled by the local \
            line editor; Ctrl+C (\\x03) interrupts the current line.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" },
                "data": { "type": "string", "description": "Text to write (include a newline to execute)" }
            },
            "required": ["data"]
        }
    }));
    all.push(json!({
        "name": "TerminalRead",
        "description": "Drain and return the new output of a persistent terminal session with ANSI \
            escape sequences stripped, so it is safe to reason about. Returns a clean snapshot, not \
            the raw VT stream the preview pane receives.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" }
            }
        }
    }));
    all.push(json!({
        "name": "TerminalResize",
        "description": "Report the current terminal size to a persistent session after a panel \
            resize. Shells without a real console accept it as a no-op.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" },
                "cols": { "type": "integer", "description": "Columns (20-400)" },
                "rows": { "type": "integer", "description": "Rows (5-200)" }
            },
            "required": ["cols", "rows"]
        }
    }));
    all.push(json!({
        "name": "TerminalStop",
        "description": "Close a persistent terminal session and kill its shell process.",
        "input_schema": {
            "type": "object",
            "properties": {
                "id": { "type": "string", "description": "Session id (default \"default\")" }
            }
        }
    }));

    all.into_iter()
        .filter(|d| {
            let name = d.get("name").and_then(Value::as_str).unwrap_or("");
            !disallowed.iter().any(|x| x == name)
        })
        .collect()
}

/// 工具名列表（system/init 上报给前端）
pub fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .filter_map(|t| t.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}
