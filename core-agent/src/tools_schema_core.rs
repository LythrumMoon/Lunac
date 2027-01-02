// core-agent/src/tools_schema_core.rs
// 内置工具 schema 前半段（Read .. SetWorkspace）。
// 纯机械拆分自 tools.rs —— 文本、字段、顺序逐字节保持原样（Prompt Cache 冻结前缀），禁止改动。

use serde_json::{json, Value};

use crate::tools_web::{SEARCH_DEFAULT_COUNT, SEARCH_MAX_COUNT};

pub(crate) fn core_builtin_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "Read",
            "description": "Read a UTF-8 text file from the local filesystem. Returns the \
                content with 1-based line numbers. Reads up to 800 lines by default; use \
                offset/limit for larger files. Optional `symbol` jumps to a top-level \
                function/struct/class/interface/impl/const by exact name (with surrounding \
                context). Optional `targets` reads up to 6 files/slices concurrently in one \
                call. Large code files (> 500 lines) read without offset/limit/symbol return a \
                compact top-level skeleton first. Prefer one 400-800 line read per target file \
                over repeated 50-100 line micro-window stepping; up to 6 read-only tools can run \
                in parallel in one round.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string", "description": "Absolute or workspace-relative path" },
                    "offset": { "type": "integer", "description": "First line to return (1-based)" },
                    "limit": { "type": "integer", "description": "Maximum number of lines" },
                    "symbol": { "type": "string", "description": "Top-level symbol name to jump to (returns its exact line range with surrounding context)" },
                    "targets": {
                        "type": "array",
                        "maxItems": 6,
                        "description": "Read up to 6 targets concurrently in one round; each entry has file_path plus optional offset/limit/symbol",
                        "items": {
                            "type": "object",
                            "properties": {
                                "file_path": { "type": "string" },
                                "offset": { "type": "integer" },
                                "limit": { "type": "integer" },
                                "symbol": { "type": "string" }
                            },
                            "required": ["file_path"]
                        }
                    }
                },
                "required": []
            }
        }),
        json!({
            "name": "Write",
            "description": "Write a file (creates parent directories). Overwrites existing content.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["file_path", "content"]
            }
        }),
        json!({
            "name": "Edit",
            "description": "Replace an exact string in a file. Fails when old_string is missing \
                or appears more than once (set replace_all to replace every occurrence). Pass \
                `edits` (array of { old_string, new_string, replace_all? }) to apply several \
                localized changes to the SAME file in ONE call: every entry is validated in \
                memory first, and if any one misses or is ambiguous the whole batch fails with \
                ZERO writes to disk. Prefer this over shelling out to a PowerShell/Python script \
                — script writes are invisible to the edit ledger and break per-turn rollback. \
                For 2+ edits use one Edit(edits[]) or one ApplyPatch call instead of repeated \
                single-point Edit calls.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "file_path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" },
                    "replace_all": { "type": "boolean", "description": "Replace every occurrence" },
                    "symbol": { "type": "string", "description": "可选：限定只在指定符号名（函数/类/方法）行号区间内匹配替换，用于大文件多处重复文本消歧" },
                    "edits": {
                        "type": "array",
                        "description": "Batch form: several exact-string replacements applied in order in one atomic write. Cannot be combined with old_string/new_string.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "old_string": { "type": "string" },
                                "new_string": { "type": "string" },
                                "replace_all": { "type": "boolean" }
                            },
                            "required": ["old_string", "new_string"]
                        }
                    }
                },
                "required": ["file_path"]
            }
        }),
        json!({
            "name": "NotebookEdit",
            "description": "Edit one cell of a Jupyter notebook (.ipynb) in place. Target a \
                cell by cell_id (preferred) or by its 0-based cell_number, then pick edit_mode: \
                replace (default) rewrites that cell's source, insert adds a new cell at that \
                position (cell_type is required; with cell_id the new cell goes right after \
                it), delete removes the cell. Use this instead of Write/Edit for .ipynb — it \
                understands the notebook JSON structure, so the other cells, metadata and \
                nbformat are left untouched. new_source is the COMPLETE new body of the cell \
                (the whole code or markdown), not a fragment.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "notebook_path": { "type": "string", "description": "Absolute or workspace-relative path to the .ipynb file" },
                    "cell_id": { "type": "string", "description": "The target cell's id (preferred). For insert, the new cell is placed right after this cell." },
                    "cell_number": { "type": "integer", "description": "0-based index of the target cell. For insert, the new cell is inserted at this index (a value equal to the cell count appends)." },
                    "new_source": { "type": "string", "description": "The cell's complete new source. Required for replace and insert; ignored for delete." },
                    "cell_type": { "type": "string", "enum": ["code", "markdown"], "description": "Cell type. Required for insert; for replace it switches the cell's type when given." },
                    "edit_mode": { "type": "string", "enum": ["replace", "insert", "delete"], "description": "What to do with the cell (default replace)" }
                },
                "required": ["notebook_path", "new_source"]
            }
        }),
        json!({
            "name": "Cmd",
            "description": "Run a Windows cmd.exe command (cmd /C) in the working directory \
                and return its combined output. Commands run inside the OS sandbox by default \
                (workspace-write, no network); the tool result says which isolation level \
                actually took effect. Long-running commands are killed on timeout. \
                Do NOT pipe into interactive pagers (`| more`, `less`) — output is already \
                captured non-interactively, and a pager will hang until the timeout. \
                On Windows, prefer `npx vitest run --pool=threads` when running vitest tests.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": { "type": "integer", "description": "Timeout in milliseconds (default 120000, max 600000)" },
                    "bypass_sandbox": { "type": "boolean", "description": "Run directly as the user (no OS sandbox). Only for outbound network or out-of-workspace work; ALWAYS requires an explicit approval card." }
                },
                "required": ["command"]
            }
        }),
        json!({
            "name": "PowerShell",
            "description": "Run a PowerShell command (powershell -NoProfile -Command) in the working \
                directory and return its combined output. Commands run inside the OS sandbox by \
                default (workspace-write, no network); the tool result says which isolation level \
                actually took effect. Use this instead of Cmd on Windows when you need cmdlets or \
                .ps1 syntax. Long-running commands are killed on timeout. Do NOT pipe into \
                interactive pagers (`| more`, `less`) — output is already captured \
                non-interactively, and a pager will hang until the timeout. \
                On Windows, prefer `npx vitest run --pool=threads` when running vitest tests.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string" },
                    "timeout": { "type": "integer", "description": "Timeout in milliseconds (default 120000, max 600000)" },
                    "bypass_sandbox": { "type": "boolean", "description": "Run directly as the user (no OS sandbox). Only for outbound network or out-of-workspace work; ALWAYS requires an explicit approval card." }
                },
                "required": ["command"]
            }
        }),
        json!({
            "name": "Glob",
            "description": "Find files by glob pattern (** recurses, * does not cross directories). \
                Returns matching file paths.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "e.g. \"**/*.rs\" or \"src/*.ts\"" },
                    "path": { "type": "string", "description": "Base directory (defaults to the working directory)" }
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "Grep",
            "description": "Search file contents with a Rust regular expression. Returns \
                path:line:content for every match. Use compact=true (or max_per_file) to \
                cap per-file hits and group them by file without spilling 30KB logs; use \
                files_only=true to list only matching file paths. When you need the surrounding \
                lines of a hit, read that narrow line range directly instead of re-reading the \
                whole file; issue independent searches in parallel in the same round.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "Regular expression" },
                    "path": { "type": "string", "description": "File or directory (defaults to the working directory)" },
                    "glob": { "type": "string", "description": "Only search files matching this pattern, e.g. \"*.ts\"" },
                    "ignore_case": { "type": "boolean" },
                    "compact": { "type": "boolean", "description": "Group hits per file and cap at max_per_file (default 5)" },
                    "max_per_file": { "type": "integer", "description": "Maximum matches returned per file (compact default 5)" },
                    "files_only": { "type": "boolean", "description": "Return only paths of files with at least one match" }
                },
                "required": ["pattern"]
            }
        }),
        json!({
            "name": "WebSearch",
            "description": "Search the web and get ranked results (title, URL, snippet). Use \
                this to find pages when you do not know the URL, then WebFetch the promising \
                ones for the full text. Returns a small JSON-free text list; results may be \
                stale or wrong, so cite the URLs you actually used.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Search query" },
                    "count": { "type": "integer", "description": format!("Number of results, 1-{SEARCH_MAX_COUNT} (default {SEARCH_DEFAULT_COUNT})") }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "WebFetch",
            "description": "Fetch a URL and return its readable text (HTML is converted to \
                plain text, script/style/comments removed). Use this to read documentation or \
                a web page. Only single documents can be fetched — the page is returned in \
                full, so you can answer any question about it yourself.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Absolute http(s) URL to fetch" },
                    "prompt": { "type": "string", "description": "What you want to learn from the page (advisory only — the full text is returned regardless)" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "WebBrowser",
            "description": "Render a URL in a real headless browser (the locally installed \
                Microsoft Edge or Google Chrome) and return the page AFTER its JavaScript has \
                run. Use this instead of WebFetch when a page only shows its content once \
                scripts execute (SPA / infinite scroll shells / JS-gated content), or when \
                WebFetch returns an empty or near-empty body. Read-only with respect to your \
                files (it writes nothing but a throwaway temporary browser profile that is \
                deleted afterwards), but it IS an external network outlet and needs approval. \
                It only opens, waits and dumps the DOM — it cannot click, type or screenshot. \
                It starts a fresh browser per call, so prefer WebFetch for plain documents and \
                raise wait_ms only when the page needs more time. Returns the page title plus \
                readable text (format=\"text\", default) or the raw rendered DOM \
                (format=\"html\"), truncated.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Absolute http(s) URL to render" },
                    "wait_ms": { "type": "integer", "description": "Virtual time budget for scripts/network in milliseconds (default 5000, max 20000)" },
                    "format": { "type": "string", "enum": ["text", "html"], "description": "text = readable text (default), html = raw rendered DOM" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "AskUserQuestion",
            "description": "Ask the user 1-4 multiple-choice questions and wait for the answer. \
                Use it when you are genuinely blocked on a decision only the user can make \
                (ambiguous requirement, a choice between approaches). Do not use it to ask for \
                permission or to confirm an action — just say it in plain text. \
                Before calling it, write one short paragraph in the visible reply covering what \
                you were doing, where you are now, and what needs deciding; the question card \
                alone gives the user no context.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "properties": {
                                "question": { "type": "string", "description": "The complete question to ask" },
                                "header": { "type": "string", "description": "Very short label, at most 12 characters" },
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 4,
                                    "items": {
                                        "type": "object",
                                        "properties": {
                                            "label": { "type": "string", "description": "Concise choice text, 1-5 words" },
                                            "description": { "type": "string", "description": "What this choice means" }
                                        },
                                        "required": ["label"]
                                    }
                                },
                                "multiSelect": { "type": "boolean", "description": "Allow picking more than one option (default false)" }
                            },
                            "required": ["question", "header", "options"]
                        }
                    },
                    "answers": {
                        "type": "object",
                        "description": "Filled in by Lunac when the user answers — never set this yourself"
                    }
                },
                "required": ["questions"]
            }
        }),
        json!({
            "name": "TodoWrite",
            "description": "Create or update the task list shown to the user. Send the COMPLETE \
                list every time — it replaces the previous one. Keep at most one entry \
                in_progress, and flip an entry to completed the moment it is done. Actively \
                reorder entries, update `priority` (high/normal/low), and refresh top-level \
                `summary` whenever user requirements shift or a blocker appears. For ordered \
                work, give entries an `id` and prerequisites in `blocked_by`: the result reports \
                Ready vs Blocked entries sorted by priority.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "summary": {
                        "type": "string",
                        "description": "Optional one-sentence natural-language summary of current progress or why the plan order/priority changed"
                    },
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": { "type": "string", "description": "Imperative form, e.g. \"Run the tests\"" },
                                "status": { "type": "string", "enum": ["pending", "in_progress", "completed"] },
                                "activeForm": { "type": "string", "description": "Present continuous form, e.g. \"Running the tests\"" },
                                "id": { "type": "string", "description": "Stable short id, unique within this list (e.g. \"build\", \"test\"). Required if another entry references it." },
                                "priority": { "type": "string", "enum": ["high", "normal", "low"], "description": "Execution priority; ready high-priority items are recommended first" },
                                "blocked_by": { "type": "array", "items": { "type": "string" }, "description": "Ids of entries that must be completed before this one can start" },
                                "note": { "type": "string", "description": "Optional short note on progress, outcome, or blocker" }
                            },
                            "required": ["content", "status", "activeForm"]
                        }
                    }
                },
                "required": ["todos"]
            }
        }),
        json!({
            "name": "TaskPhase",
            "description": "Record the user-visible phase of a multi-step task so the desktop UI \
                can render the agreed layout: [small task bar] -> [commands] -> [small summary]. \
                Call state=\"start\" with the exact todo title BEFORE the step's first command, \
                and call state=\"done\" with a 1-2 sentence outcome AFTER the step's commands \
                finish. Never rename a previous phase; never use it for the final answer (the \
                final assistant message is the big summary); skip it for a trivial one-step reply.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "state": { "type": "string", "enum": ["start", "done"] },
                    "title": { "type": "string", "description": "Small task title shown on the bar (required for start)" },
                    "summary": { "type": "string", "description": "1-2 sentence result of this step (required for done)" }
                },
                "required": ["state"]
            }
        }),
        json!({
            "name": "PetControl",
            "description": "Control the on-screen desktop pet avatar (its Live2D model) so it \
                reacts physically while you talk. Use it to trigger one of the user's \
                configured pet hotkeys, play a saved preset motion, or directly set a model \
                parameter / expression. The available names (hotkey key strings, preset names, \
                parameter ids, expression names) are listed in your context when the user is \
                talking to the pet — only use names from that list. The pet's reaction is \
                purely visual: after calling, do NOT mention the tool name, the parameter \
                names or values, or any technical detail in your reply — just keep talking \
                naturally, as if the pet simply moved on its own.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["hotkey", "motion", "param", "expression", "artmeshColor", "chain"],
                        "description": "hotkey = run a configured hotkey by its key string; \
                            motion = play a saved preset motion by name; param = set a model \
                            parameter; expression = switch an expression on or off; \
                            artmeshColor = tint one ArtMesh (a part of the artwork) with a color; \
                            chain = play a saved action chain by name."
                    },
                    "name": {
                        "type": "string",
                        "description": "hotkey: the key string (e.g. \"Ctrl+Numpad1\"). motion: \
                            the preset name. param: the parameter id. expression: the \
                            expression name. artmeshColor: the ArtMesh (drawable) id. chain: \
                            the saved action chain name."
                    },
                    "value": {
                        "type": "number",
                        "description": "param: the value to set. expression: 1 to switch on, \
                            0 to switch off (default 1). artmeshColor: the RGB color packed as \
                            0xRRGGBB (0xFFFFFF = original, no tint). Ignored for hotkey / motion."
                    }
                },
                "required": ["action", "name"]
            }
        }),
        json!({
            "name": "Preview",
            "description": "Show something in the AI preview window (the workspace panel attached \
                to the chat). Call this automatically right after you launch a local desktop GUI \
                application (so the user gets a \"预览: <app>\" tab). Use it to put a file or a URL \
                in front of the user instead of dumping its contents into the reply. The preview \
                pane is an editable workspace with a diff view and an embedded terminal: files \
                opened here can be edited and saved in place, and a workspace tab follows the \
                selected project. Do not pop it open for casual chat; for kind \"file\", call it \
                only when an actual file was produced or the user asked to see one. The preview \
                cannot embed native windows: app tabs are bookmarks to the external window, while \
                file / url tabs render inside the panel.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Tab title. For an app use \"预览: <应用名>\"." },
                    "kind": { "type": "string", "enum": ["app", "file", "url", "workspace"], "description": "app = a launched application (external window); file = a workspace file to render; url = a web page; workspace = focus the workspace tab." },
                    "target": { "type": "string", "description": "For kind \"app\": the executable path (e.g. C:\\Program Files\\App\\app.exe), the process name (e.g. notepad.exe), or a substring of the window title -- it is matched against running windows, so any one of the three forms works. For kind \"file\": a workspace-relative path. For kind \"url\": an absolute http(s) URL. Leave empty for workspace." }
                },
                "required": ["title", "kind"]
            }
        }),
        json!({
            "name": "SessionSearch",
            "description": "Search the user's OWN past chat sessions in this app (a local \
                full-text index over earlier conversations) and return matching messages \
                grouped by session. Use it whenever the user refers to an earlier \
                conversation — \"last time\", \"we discussed that before\", \"上次\", \
                \"之前聊过的\" — because you cannot recall past sessions from memory. \
                Nothing about earlier sessions is shown to you automatically, so this tool \
                is the only way to read what was actually said. The local index is organized \
                as date → conversation → task → operation, so you can narrow by tags / date / \
                session / task and receive only the matched operations. Compaction summaries \
                carry `[T<start>-T<end>]` trace headings; pass `turn_range` to jump back to \
                exactly that slice instead of re-reading everything. Read-only and local: \
                it never touches the network.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keyword or phrase to look for. Chinese substrings work; keep it short and specific."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum matching messages to return (default 10, max 30)"
                    },
                    "tags": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional tag filter from the local library index (date → conversation → task → operation). Use tags you saw earlier or words from the current task; entries are matched by tag before full text."
                    },
                    "tag": {
                        "type": "string",
                        "description": "Optional single tag filter (shorthand for a one-item `tags`). Use it when you know exactly which label the earlier work carried."
                    },
                    "turn_range": {
                        "type": "string",
                        "description": "Optional assistant-turn range inside the matched session(s), e.g. \"12-18\" (inclusive) or \"12\" for one turn. Use the [T<start>-T<end>] headings from a compaction trace index to jump straight back to that slice."
                    },
                    "date": {
                        "type": "string",
                        "description": "Optional local date filter, YYYY-MM-DD. Use it when the user remembers when something happened."
                    },
                    "session": {
                        "type": "string",
                        "description": "Optional conversation id or title substring. Use it to stay inside one past conversation."
                    },
                    "task": {
                        "type": "string",
                        "description": "Optional task title / id substring inside that conversation. Each task is one user question."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["chat", "checkpoint", "all"],
                        "description": "Optional search scope: chat = raw conversation operations; checkpoint = episodic compaction checkpoints (long-running plans, instructions and failures archived across compactions); all (default) = both. Recalled checkpoints are refreshed so they stay active instead of decaying to cold."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "MemorySearch",
            "description": "Search the user's OWN long-term memory (a small local file of durable \
                facts: stated preferences, project conventions, environment setup, decisions) and \
                return matching entries with their scope and match score. Use it when the user \
                refers to something you should already know, or when the long-term memory shown \
                in your context may be incomplete (it is only a capped snapshot). Only the \
                entries you search for are returned — nothing is added to your context \
                automatically. Read-only and local: it never writes memory and never touches \
                the network.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keyword or phrase to look for. Chinese substrings work; English is case-insensitive. Multiple space-separated words match ANY of them and rank by how many matched."
                    },
                    "scope": {
                        "type": "string",
                        "enum": ["global", "pet", "all"],
                        "description": "Which memory to search: global = the user's long-term memory; pet = the desktop pet's private notes; all (default) = both."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum matching entries to return (default 10, max 30)"
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "SemanticSearch",
            "description": "Search the local semantic index (code chunks + long-term memory) with \
                the desktop daemon's hybrid retrieval: in-RAM int8 vector cosine + Okapi BM25 + \
                RRF, plus typed spreading activation across same-file / calls / defines / imports \
                / memory links. Use it when the user asks a conceptual or Chinese natural-language \
                question whose exact words may not appear in the source (\"where is the audio \
                anti-clipping smoothing done?\" / \"上次怎么修的权限报错\"). Unlike SessionSearch \
                (past conversations) this searches the CURRENT workspace source and `mind.db` \
                memories. Read-only: it only calls the local daemon on 127.0.0.1. If the daemon \
                env vars are missing the tool returns a structured hint instead of guessing.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Natural-language or keyword query. Chinese works; synonyms are expanded locally."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum hits to return (default 10, max 50)"
                    },
                    "source": {
                        "type": "string",
                        "enum": ["code", "memory", "image"],
                        "description": "Optional source filter: code = workspace source chunks; memory = mind.db long-term memories; image = workspace image metadata chunks (file name, format, dimensions, sidecar OCR text). Omit to search all."
                    }
                },
                "required": ["query"]
            }
        }),
        json!({
            "name": "Agent",
            "description": "Launch a subagent: an isolated assistant instance with its OWN \
                context window that works on ONE self-contained task using the same tools, \
                then reports back. Use it when a task needs many exploratory tool calls \
                (searching, reading lots of files, comparing options) whose raw output you \
                do NOT want to keep in this conversation — the subagent's intermediate tool \
                output never enters your context, only its final report does. Also useful to \
                investigate something without derailing your current line of work. \
                The subagent cannot see this conversation and cannot ask the user questions, \
                so `prompt` must be completely self-contained. It can read and modify files, \
                so make the task description precise. It cannot launch further subagents. \
                SCALE IT: ONE subagent is the default; a job that needs one search, one file \
                or one answer is cheaper done by yourself, so do not delegate it. When 2 or \
                more INDEPENDENT subtasks exist, emit ALL of their Agent tool calls in the SAME \
                assistant turn (parallel), never serially one-by-one across turns. Dispatch \
                2-3 in the SAME message only when the tasks are truly independent AND each \
                needs many tool calls (never more than 3 in one turn). Keep every wrap-up \
                step — README, manifest / changelog, final summary, self-check conclusion — \
                in YOUR OWN context: a subagent cannot see its siblings' reports, so \
                synthesis delegated to one of them comes back incomplete. \
                Several Agent calls issued in the SAME message run CONCURRENTLY (up to 3 at \
                a time), and reports come back in the order you issued the calls. \
                Set `background: true` only when the task must outlive this turn (a long \
                build / audit) — you then get an acknowledgement immediately and its report \
                is appended to a later turn automatically. Background subagents are visible in \
                the activity panel, can be stopped by the user, and still obey the same round \
                and token budgets.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "description": {
                        "type": "string",
                        "description": "Short (3-5 words) label for the task, shown to the user"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "The complete task for the subagent: what to do, which paths or commands to use, and what its report must contain. It sees nothing but this string."
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Run this subagent in the BACKGROUND so it keeps working after this turn ends. You get an acknowledgement now and its report is merged into a later turn; the user sees it in the activity panel and can stop it. Default false (report comes back in this turn)."
                    },
                    "skills": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional skill keys (folder names under the skills directory) whose bodies are preloaded into THIS subagent's system prompt, so it starts already knowing the procedure. Costs context in the subagent only — your own prompt is unchanged. Unknown keys fail the call with the list of available keys."
                    },
                    "role": {
                        "type": "string",
                        "enum": crate::subagent_role::ROLE_VALUES,
                        "description": "Optional role that fixes the subagent's tool set and report contract. explore = read-only search (Read/Glob/Grep); coding = implementation (Read/Write/Edit/Cmd/PowerShell); review = review only (read + test commands, no edits); research = external facts (WebSearch/WebFetch/WebBrowser + read); general/omitted = current unrestricted behaviour."
                    },
                    "name": {
                        "type": "string",
                        "description": "Optional short specialist name (2-24 chars), e.g. \"SQL 迁移审计\" / \"前端性能诊断\". A named specialist is remembered for THIS session: call it again with the same name and omit system_prompt / role / allowed_tools to reuse its saved profile automatically (the task card then shows a reuse tag)."
                    },
                    "system_prompt": {
                        "type": "string",
                        "description": "Optional working instructions authored for this specialist (domain focus, checklist, report constraints; max 4000 chars). Appended AFTER the base safety rules and the role contract, so it can never override workspace locks, permissions, or base safety rules."
                    },
                    "allowed_tools": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional narrower tool whitelist for this specialist. Strictly intersected with the resolved role's tool set: it can only remove tools, never add one, and cannot re-enable Agent / bridge / write tools inside a read-only role."
                    }
                },
                "required": ["description", "prompt"]
            }
        }),
        json!({
            "name": "EnterPlanMode",
            "description": "Switch to PLAN MODE for the rest of this task: from now on every \
                write-class tool (Write / Edit / Cmd / PowerShell / Agent / MCP tools) is \
                REFUSED, so you can only read and reason. Use it when the user asks for a \
                plan first (\"先给我计划\", \"don't change anything yet\", \"plan this out\"), \
                or when the task is large enough that agreeing on an approach up front is \
                worth it. While in plan mode: read the code, then present the finished plan \
                with ExitPlanMode — do NOT try to write anything, it will fail.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "description": "One short sentence for the user: why planning first (shown in the UI)"
                    }
                },
                "required": []
            }
        }),
        json!({
            "name": "ExitPlanMode",
            "description": "Present your plan and ask the user to approve it. This is the ONLY \
                way out of plan mode: the user sees the plan in an approval card and either \
                approves it (writes are re-enabled and you execute it task by task) or rejects \
                it (you stay in plan mode — revise the plan and call this again). Pass the \
                COMPLETE plan as `plan`, in markdown, following the plan format: goal / \
                architecture, then bite-sized tasks, each with exact file paths and the exact \
                commands to run.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "The full plan in markdown. Exact file paths and exact commands — no vague wording."
                    }
                },
                "required": ["plan"]
            }
        }),
        json!({
            "name": "ListPeers",
            "description": "List the sibling subagents currently running alongside you in the same \
                parallel batch, as their task id + description. Your own entry is marked `(you)`. \
                Use it to see who else is working, and to get the exact id that SendMessage needs. \
                Only agents launched together in one message are visible; an agent that has already \
                finished is gone from the list. When you are the main agent (not a subagent) this is \
                normally empty.",
            "input_schema": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "SendMessage",
            "description": "Send a short text note to a sibling subagent, addressed by the task id \
                from ListPeers. It is delivered to that agent at the start of its next round and read \
                as a user message. Use it to hand off a finding so a sibling does not redo the same \
                work, or to ask it to narrow its scope. The note must be self-contained — the sibling \
                cannot see your conversation. It fails if the target has already finished (there is \
                no mailbox for a dead agent).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "to": { "type": "string", "description": "Target task id, exactly as ListPeers shows it (e.g. task-2)" },
                    "content": { "type": "string", "description": "The note to deliver. Keep it short and self-contained." }
                },
                "required": ["to", "content"]
            }
        }),
        json!({
            "name": "EnterWorktree",
            "description": "Create a git worktree for the current repository and switch your \
                effective working directory into it, so you can work on an isolated branch \
                without touching the main checkout. The worktree is created under the app's own \
                data root (\"<exe root>\\temp\\worktrees\\<repo>-<name>\", outside your workspace, \
                so it never shows up as an untracked dir in the repo) and gets a NEW branch named \
                <name>. After this call, relative paths and shell commands resolve inside the \
                worktree (absolute paths are unchanged, and the original workspace stays \
                readable). Fails clearly if the workspace is not a git repository, or if you are \
                already inside a worktree (call ExitWorktree first). This tool never forces or \
                deletes anything.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Worktree and branch name (ASCII letters, digits, '-', '_', '/' or '.'; must not contain '..'). The worktree dir becomes \"<exe root>\\temp\\worktrees\\<repo>-<name>\" (repo = the main checkout's directory name)." }
                },
                "required": ["name"]
            }
        }),
        json!({
            "name": "ExitWorktree",
            "description": "Leave the git worktree you entered with EnterWorktree and switch your \
                effective working directory back to the original workspace root. This is \
                conservative: it does NOT delete the worktree or its branch — they are left on \
                disk for you (or the user) to remove later with \"git worktree remove <path>\". \
                Fails if you are not currently inside a worktree.",
            "input_schema": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "SetWorkspace",
            "description": "Ask the user to switch your effective working directory to another \
                existing folder (its project root). This always requires an approval card. After \
                approval, relative paths, shell commands, Glob/Grep default roots, and the Lunac \
                preview workspace all point at the new folder (the preview pane follows it and is \
                editable, with diff and terminal). Use it only for local project / engineering \
                work, when the current workspace is the wrong one; never for casual chat, \
                creative writing, long-form output or abstract questions. It does not move, copy \
                or delete files. If you are inside a git worktree, call ExitWorktree first.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Absolute path (or a path relative to the current workspace) of an existing directory" },
                    "reason": { "type": "string", "description": "One short sentence for the approval card: why this workspace is needed" }
                },
                "required": ["path"]
            }
        }),
    ]
}
