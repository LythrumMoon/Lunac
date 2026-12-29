//! C ABI 导出（07_remove_run）。

use super::*;

/// 删除一条自定义启动项。返回 0 = 已删除，1 = path 为空，2 = 删除失败。
#[no_mangle]
pub extern "C" fn lunac_remove_custom_app(path: *const c_char) -> i32 {
    ffi_i32_guard("lunac_remove_custom_app", || {
        ensure_data_root();
        let path = read_arg(path);
        if path.trim().is_empty() {
            return 1;
        }
        match lunac_indexer::app_indexer::remove_custom_app(path.trim()) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-quicklaunch] 删除失败: {reason}");
                2
            }
        }
    })
}

/// 读全局长期记忆全文（`/memory` 命令；没有记忆 = 空串）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_memory_read() -> *mut c_char {
    ffi_str_guard("lunac_memory_read", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(String::new());
        };
        match memory::read_text(&root) {
            Ok(text) => to_c_string(text),
            Err(reason) => {
                eprintln!("[lunac-memory] 读取失败: {reason}");
                to_c_string(String::new())
            }
        }
    })
}

/// 清空全局长期记忆（破坏性，调用方负责二次确认）。
///
/// 返回 0 = 已清空，2 = 写失败。
#[no_mangle]
pub extern "C" fn lunac_memory_clear() -> i32 {
    ffi_i32_guard("lunac_memory_clear", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return 2;
        };
        match memory::clear(&root) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("[lunac-memory] 清空失败: {reason}");
                2
            }
        }
    })
}

/// 技能级记忆列表（`ModuleData/memory/skills/<key>/MEMORY.md`）。
/// 返回 `{ok, items:[{key,chars,updatedAt,path}], error}`。
#[no_mangle]
pub extern "C" fn lunac_skill_memory_list() -> *mut c_char {
    ffi_str_guard("lunac_skill_memory_list", || {
        ensure_data_root();
        let Some(root) = exe_dir() else {
            return to_c_string(
                json!({ "ok": false, "items": [], "error": "找不到数据根目录" }).to_string(),
            );
        };
        to_c_string(
            json!({
                "ok": true,
                "items": memory::list_skill_memories(&root),
                "error": "",
            })
            .to_string(),
        )
    })
}

/// 读某个技能的记忆正文。返回 `{ok,text,error}`。
#[no_mangle]
pub extern "C" fn lunac_skill_memory_read(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skill_memory_read", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match memory::read_skill_memory(&root, &read_arg(key)) {
            Ok(text) => to_c_string(json!({ "ok": true, "text": text, "error": "" }).to_string()),
            Err(reason) => {
                to_c_string(json!({ "ok": false, "text": "", "error": reason }).to_string())
            }
        }
    })
}

/// 清空某个技能的记忆（破坏性，调用方负责二次确认）。返回 `{ok,error}`。
#[no_mangle]
pub extern "C" fn lunac_skill_memory_clear(key: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_skill_memory_clear", || {
        ensure_data_root();
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        match memory::clear_skill_memory(&root, &read_arg(key)) {
            Ok(()) => to_c_string(json!({ "ok": true, "error": "" }).to_string()),
            Err(reason) => to_c_string(json!({ "ok": false, "error": reason }).to_string()),
        }
    })
}

/// 桌宠人格（`config/pet-persona.md`）：`{ok,path,text,maxChars,error}`。
///
/// 文件不存在时返回并落盘 v1 的默认人格（与 v1 `ensure_pet_persona_default` 同口径）。
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_persona() -> *mut c_char {
    ffi_str_guard("lunac_pet_persona", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::pet_persona_json(&root))
    })
}

/// 保存桌宠人格（先校验后写：≤ 8000 字符、不含 NUL）。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_set_persona(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_set_persona", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::set_pet_persona_json(&root, &read_arg(text)))
    })
}

/// 桌宠三份列表之一（kind = `memory` / `growth` / `suggestions`）：
/// `{ok,entries[],maxEntryChars,maxTotalChars,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_memory(kind: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_memory", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::pet_list_json(&root, &read_arg(kind)))
    })
}

/// 删掉桌宠列表里的一条（按内容归一比对）。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_memory_delete(kind: *const c_char, text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_memory_delete", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::delete_pet_entry_json(&root, &read_arg(kind), &read_arg(text)))
    })
}

/// 清空桌宠列表（破坏性，调用方负责二次确认）。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_memory_clear(kind: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_memory_clear", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::clear_pet_list_json(&root, &read_arg(kind)))
    })
}

/// 「接受」一条人格修订建议：并进人格后从建议区摘掉。返回 `{ok,error}`。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_pet_merge_suggestion(text: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_pet_merge_suggestion", || {
        let root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
        to_c_string(memory::merge_persona_suggestion_json(&root, &read_arg(text)))
    })
}

/// 按「最近在 Lunac 里打开的时间」降序；时间相同保持插入顺序（v1 recency 排序同口径）。
pub fn sort_by_recency(items: &mut [(u64, usize, serde_json::Value)]) {
    items.sort_by_key(|(stamp, order, _)| (std::cmp::Reverse(*stamp), *order));
}

/// 应用结果按最近打开时间稳定降序，再截到 [limit]（CMD-056）。
///
/// 单独抽出来是为了能直测排序口径：`lunac_search` 的候选来自真实应用索引
/// （`lunac-indexer` 的进程级根目录），单测没法替换那一份数据。
///
/// [score] 就是 [`recency::score`]；参数化只是为了测试不碰全局状态。
/// `sort_by_key` 稳定 ⇒ 没打开过的条目保持传入的相关性顺序。
pub fn rank_apps_by_recency<F>(mut apps: Vec<lunac_indexer::app_indexer::AppEntry>, limit: usize, score: F) -> Vec<lunac_indexer::app_indexer::AppEntry>
where
    F: Fn(&str) -> u64,
{
    apps.sort_by_key(|app| std::cmp::Reverse(score(&format!("app:{}", app.path))));
    apps.truncate(limit);
    apps
}

/// 已安装插件的启动器命中：`(id, title, subtitle)`。
///
/// 只列**启用**且 `kind` 可开窗的插件；查询词同时匹配名字 / 描述 / 关键词 / id，
/// 英文模糊（子序列）与内置条目同一口径。插件列表按目录扫一遍即止（不递归、不联网）。
pub fn installed_plugin_hits(needle: &str) -> Vec<(String, String, String)> {
    let Some(root) = exe_dir() else {
        return Vec::new();
    };
    let plugins_root = plugin_market::plugins_dir(&root);
    let needle = needle.trim().to_lowercase();
    let mut hits: Vec<(String, String, String)> = Vec::new();
    for item in plugin_market::launchable_installed(&plugins_root) {
        if !needle.is_empty() {
            let haystacks = [
                item.name.to_lowercase(),
                item.description.to_lowercase(),
                item.keywords.join(" ").to_lowercase(),
                item.id.to_lowercase(),
            ];
            let direct = haystacks.iter().any(|text| text.contains(&needle));
            let fuzzy = is_fuzzy_query(&needle)
                && haystacks.iter().any(|text| subsequence_match(text, &needle));
            if !direct && !fuzzy {
                continue;
            }
        }
        let name = if item.name.trim().is_empty() {
            item.id.clone()
        } else {
            item.name.clone()
        };
        let subtitle = if item.description.trim().is_empty() {
            format!("插件 · {}", item.kind)
        } else {
            item.description.clone()
        };
        hits.push((item.id, name, subtitle));
        if hits.len() >= MAX_PLUGIN_HITS {
            break;
        }
    }
    hits
}

/// 简要搜索（搜索栏下方的小结果区）：应用 + 内置插件，**不返回文件**。
///
/// 排序对齐 v1 `renderMixedResults`：应用、插件按「最近在 Lunac 里打开的时间」降序；
/// 没打开过的保持原始顺序（应用按名称、插件按目录顺序）。文件只出现在详细搜索
/// （双击搜索栏）里，简要搜索不再混入文件结果。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_search(query: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_search", || {
        let query = read_arg(query);
        let trimmed = query.trim();
        ensure_indexer();

        let plugins = search_entries(&query);
        let mut head: Vec<(u64, usize, serde_json::Value)> = Vec::new();
        let mut push_head = |stamp: u64, value: serde_json::Value| {
            let order = head.len();
            head.push((stamp, order, value));
        };

        // 应用：空查询 = 最近打开的 5 个；有查询词 = 相关性前 6 个，再按打开时间稳定重排。
        //
        // CMD-056：先取 **24** 条候选再按 recency 重排，最后截到 6 —— 以前直接先截 6
        // 再排序，最近打开的应用在相关性排到第 7 位以后就被丢掉了，置顶根本不起作用。
        let app_limit = if trimmed.is_empty() { 5 } else { MAX_APP_HITS };
        // `rank_apps_by_recency` 用的是稳定排序：recency 相同（都没打开过）时保持相关性顺序。
        let apps = rank_apps_by_recency(
            if trimmed.is_empty() {
                // 空查询本来就是「全量列表 + 按打开时间排」，不用额外取候选。
                lunac_indexer::app_indexer::apps()
            } else {
                lunac_indexer::app_indexer::search_apps(trimmed, APP_RECENCY_CANDIDATES)
            },
            app_limit,
            recency::score,
        );
        for app in apps {
            let key = format!("app:{}", app.path);
            push_head(
                recency::score(&key),
                json!({
                    "id": key,
                    "title": app.name,
                    "subtitle": "应用程序",
                    "kind": "app",
                }),
            );
        }

        // 已安装插件（启用 + kind 可开窗）：点开就调 `lunac_plugin_host_open`。
        // 只取内存里扫一次目录的结果，不碰网络；空查询时按最近打开时间排。
        for item in installed_plugin_hits(trimmed) {
            push_head(
                recency::score(&format!("plugin:{}", item.0)),
                json!({
                    "id": format!("plugin:{}", item.0),
                    "title": item.1,
                    "subtitle": item.2,
                    "kind": "plugin",
                }),
            );
        }

        // 插件 / 内置动作（空查询 = 全部；有查询词 = 标题 / 副标题 / 关键词 / 拼音命中）。
        for entry in &plugins {
            push_head(
                recency::score(entry.id),
                json!({
                    "id": entry.id,
                    "title": entry.title,
                    "subtitle": entry.subtitle,
                    "kind": entry.kind,
                }),
            );
        }

        // 兜底行单独一档：预留条数，保证永远可达（否则会被高 recency 的应用 / 插件挤掉）。
        let mut tail: Vec<(u64, usize, serde_json::Value)> = Vec::new();
        if !trimmed.is_empty() {
            // 备忘录「标识」直达：精确 / 前缀命中，排最前直接进入编辑（v1 同语义）。
            let memo_root = exe_dir().unwrap_or_else(|| PathBuf::from("."));
            for (id, tag) in memo::search_tags(&memo_root, trimmed) {
                push_head(
                    u64::MAX,
                    json!({
                        "id": format!("memo:{id}"),
                        "title": format!("编辑备忘录 · {tag}"),
                        "subtitle": "备忘录",
                        "kind": "command",
                    }),
                );
            }

            // 插件行已命中（输入 web / ai）时不再重复放兜底行（v1 `renderedPluginIds` 同款）。
            if !plugins.iter().any(|entry| entry.id == "web-home") {
                tail.push((
                    recency::score("web-home"),
                    0,
                    json!({
                        "id": format!("web:{trimmed}"),
                        "title": format!("用 {} 搜索 “{trimmed}”", settings::current_display()),
                        "subtitle": format!("{}: {trimmed}", settings::current_display()),
                        "kind": "web",
                    }),
                ));
            }
            if !plugins.iter().any(|entry| entry.id == "ai") {
                tail.push((
                    recency::score("ai"),
                    1,
                    json!({
                        "id": format!("ai:{trimmed}"),
                        "title": format!("用 AI 提问：{trimmed}"),
                        "subtitle": "AI 助手问答",
                        "kind": "command",
                    }),
                ));
            }
        }

        // 应用 + 插件按打开时间降序（时间相同保持插入顺序）；空查询不截断（目录要完整）。
        sort_by_recency(&mut head);
        if !trimmed.is_empty() {
            head.truncate(MAX_RESULTS.saturating_sub(tail.len()));
        }
        sort_by_recency(&mut tail);
        head.extend(tail);

        let items: Vec<serde_json::Value> = head.into_iter().map(|(_, _, value)| value).collect();
        let text = serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string());
        to_c_string(text)
    })
}

/// 详细搜索：应用查询（条数由调用方给，详细搜索一屏能放更多行）。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_search_apps(query: *const c_char, limit: u32) -> *mut c_char {
    ffi_str_guard("lunac_search_apps", || {
        let query = read_arg(query);
        ensure_indexer();

        let limit = limit.clamp(1, 200) as usize;
        // CMD-056：详细搜索也按「最近打开」稳定置顶 —— 与简要搜索同一口径，
        // 否则同一台机器上两个列表的顺序会互相打脸。
        let apps = rank_apps_by_recency(
            lunac_indexer::app_indexer::search_apps(query.trim(), limit),
            limit,
            recency::score,
        );
        let items: Vec<serde_json::Value> = apps
            .into_iter()
            .map(|app| {
                json!({
                    "id": format!("app:{}", app.path),
                    "title": app.name,
                    "subtitle": "应用程序",
                    "kind": "app",
                })
            })
            .collect();
        to_c_string(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        )
    })
}

/// 详细搜索：按类型过滤的文件查询（`kind` 传空串 = 全部类型）。
///
/// 与 `lunac_search` 的区别：这里只查文件、条数上限由调用方给、并回传文件类型
/// （`fileKind`：folder / document / image / video / audio / archive / program / other），
/// 详细搜索大界面的类型胶囊就用它。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_search_files(
    query: *const c_char,
    kind: *const c_char,
    limit: u32,
) -> *mut c_char {
    ffi_str_guard("lunac_search_files", || {
        let query = read_arg(query);
        let kind = read_arg(kind);
        ensure_indexer();

        let limit = limit.clamp(1, 200) as usize;
        let kind_filter = if kind.trim().is_empty() {
            None
        } else {
            Some(kind.trim())
        };
        let items: Vec<serde_json::Value> =
            lunac_indexer::file_indexer::search(query.trim(), kind_filter, limit)
                .into_iter()
                .map(|hit| {
                    json!({
                        "id": format!("file:{}", hit.path),
                        "title": hit.name,
                        "subtitle": hit.path,
                        "kind": "file",
                        "fileKind": hit.kind,
                    })
                })
                .collect();
        to_c_string(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        )
    })
}

/// 数据根目录（= 宿主可执行文件所在目录；设置面板「关于」用它）。
///
/// 返回字符串由 Rust 分配，**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_data_dir() -> *mut c_char {
    ffi_str_guard("lunac_data_dir", || {
        to_c_string(
            exe_dir()
                .map(|dir| dir.display().to_string())
                .unwrap_or_default(),
        )
    })
}

/// 文件索引状态：条数 / 是否在扫盘 / 落盘时间 / 是否被上限截断 / 扫描的根目录。
///
/// 详细搜索的底栏与「重建索引」按钮用它（v1 `file_index_status` 同口径）。
/// 返回 JSON 对象字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_index_status() -> *mut c_char {
    ffi_str_guard("lunac_index_status", || {
        ensure_indexer();
        let status = lunac_indexer::file_indexer::status();
        to_c_string(serde_json::to_string(&status).unwrap_or_else(|_| "{}".to_string()))
    })
}

/// 强制重建文件索引（后台线程扫盘，立即返回）。
#[no_mangle]
pub extern "C" fn lunac_index_refresh() {
    ffi_void_guard("lunac_index_refresh", || {
        ensure_indexer();
        lunac_indexer::file_indexer::refresh_in_background();
    })
}

/// 详细搜索的「设置 / 系统动作」目录（按查询词过滤；空查询 = 全部）。
///
/// 数据是静态表（41 个 `ms-settings:` 页 + 26 个白名单动作），过滤在 Rust 侧做，
/// 因为关键词（中英 + 拼音首字母）只在这里维护。
///
/// 返回 JSON 数组字符串；**调用方负责** `lunac_free_string`。
#[no_mangle]
pub extern "C" fn lunac_system_catalog(query: *const c_char) -> *mut c_char {
    ffi_str_guard("lunac_system_catalog", || {
        let query = read_arg(query);
        let items: Vec<serde_json::Value> = system_catalog::search(&query)
            .into_iter()
            .map(|item| {
                json!({
                    "id": item.id,
                    "kind": item.kind,
                    "icon": item.icon,
                    "title": item.title_zh,
                    "titleEn": item.title_en,
                    "target": item.target,
                    "danger": item.danger,
                    "elevatable": item.elevatable,
                })
            })
            .collect();
        to_c_string(
            serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string()),
        )
    })
}

/// 执行一条动作。返回码见文件头。
#[no_mangle]
pub extern "C" fn lunac_run_action(id: *const c_char) -> i32 {
    ffi_i32_guard("lunac_run_action", || run_action_impl(id))
}

/// `lunac_run_action` 的本体（不在 `extern "C"` 里，所以可以正常 panic / 测试）。
pub fn run_action_impl(id: *const c_char) -> i32 {
    run_action_with(id, |path| {
        // `cargo test` 里 `current_exe()` 是**测试二进制自己**：真提权会把整套测试
        // 以管理员身份重启一遍，后者再提权 —— 桌面上无限弹窗（2026-12-06 事故）。
        // 单测一律不走这里（它们注入自己的闭包），这一句是给漏网路径兜底。
        if cfg!(test)
            || crate::native_proxy::tun_win::is_cargo_test_binary()
            || std::env::var("LUNAC_NO_ELEVATION").as_deref() == Ok("1")
        {
            return;
        }
        let _ = lunac_indexer::app_indexer::launch_elevated(path, None);
    })
}

/// `lunac_run_action` 的本体，提权启动换成注入的闭包。
///
/// **为什么要这一层**（2026-12-06 实测事故）：原实现直接在 `run_action_impl` 里调
/// `launch_elevated`，而单测 `elevated_launch_records_the_inner_key_without_admin_prefix`
/// 传进来的路径是 `current_exe()` —— 也就是**测试二进制自己**。于是一条
/// `admin:app:<test-exe>` 会真的走 UAC 把测试进程以管理员身份重启一遍，后者再跑同一批
/// 测试、再提权一次：桌面上因此出现一串无限弹窗，机器被拖死。
///
/// 判据分两层：**记录逻辑**（recency 键）必须可在测试里验证，**副作用**（UAC 提权 /
/// 起进程）绝不能在测试里发生。所以这里把副作用做成参数，测试注入一个只记账的闭包。
pub fn run_action_with<F>(id: *const c_char, elevate: F) -> i32
where
    F: Fn(&str) + Send + 'static,
{
    // CMD-023（P1-23）：这里是动作执行的入口，`recency` / `settings` 都得先初始化
    // 根目录 —— 否则首批动作的频次记录会落在 `.` 下面。
    ensure_data_root();
    let action = read_arg(id);

    // recency 的键：`web:<查询词>` / `ai:<查询词>` 归到固定插件键，避免时间被拆散到
    // 每个查询词上。**只在真的认得这条动作的分支里记一次** —— 未知 id 不能被记
    // （否则 `recency::score` 会把它当成「打开过」）。CMD-023（P2）原本这些分支
    // 各自 `recency::record`，加上函数开头那一处，同一条动作被记了两遍。
    let recent_key = if action.starts_with("ai:") {
        "ai"
    } else if action.starts_with("web:") {
        "web-home"
    } else if action.starts_with("memo:") {
        "memo"
    } else {
        action.as_str()
    };

    // 「用 AI 提问」兜底行（`ai:<查询词>`）：由 Dart 打开对话面板并预填查询词。
    if action.starts_with("ai:") {
        recency::record(recent_key);
        return 2;
    }

    // 详细搜索的目录条目：设置页 / 系统动作 / 提权动作。
    if let Some(target) = action.strip_prefix("setting:") {
        recency::record(recent_key);
        return match system_catalog::open_setting(target) {
            Ok(()) => 0,
            Err(_) => 3,
        };
    }
    if let Some(action_id) = action.strip_prefix("action:") {
        recency::record(recent_key);
        return match system_catalog::run_action(action_id) {
            Ok(()) => 0,
            Err(_) => 3,
        };
    }
    // 提权形态（详细搜索 Shift+Enter / 右键「以管理员身份运行」）：
    //   `admin:action:<id>` → 白名单动作提权；`admin:app:<path>` / `admin:file:<path>`
    //   → 以管理员身份启动应用 / 打开文件（v1 `launch_app_elevated` 同口径）。
    if let Some(inner) = action.strip_prefix("admin:") {
        // CMD-056：提权动作的 recency 键要**剥掉** `admin:` 前缀 —— `lunac_search`
        // 给的 id 是 `app:<path>`，两边键不一致就等于「从来没打开过」。
        record_launch(inner);
        if let Some(action_id) = inner.strip_prefix("action:") {
            return match system_catalog::run_action_elevated(action_id) {
                Ok(()) => 0,
                Err(_) => 3,
            };
        }
        if let Some(path) = action_path(inner) {
            // 与下面 app: / file: 同口径：不存在立刻报错，存在就丢到后台线程去提权，
            // 不让 ShellExecute(UAC) 卡住 UI 线程。
            if !std::path::Path::new(path).exists() {
                return 3;
            }
            let owned = path.to_string();
            std::thread::spawn(move || elevate(&owned));
            return 0;
        }
        // 兼容旧形态 `admin:<动作 id>`（详细搜索右键菜单在 M1w 时这么拼）。
        return match system_catalog::run_action_elevated(inner) {
            Ok(()) => 0,
            Err(_) => 3,
        };
    }

    // 应用 / 文件结果：id 里带着绝对路径（`app:` / `file:` 前缀）。
    //
    // 非阻塞（CMD-022）：`launch_app` 是 ShellExecuteW，冷启动 / UAC / 网络路径上
    // 能卡几百毫秒到几秒，直接在 UI 线程的 FFI 调用里等就是「按下去没反应」。
    // 这里只做一次 `exists()`（微秒级），启动丢后台线程，立刻回 0。
    if let Some(path) = action_path(&action) {
        if !std::path::Path::new(path).exists() {
            return 3;
        }
        recency::record(recent_key);
        let owned = path.to_string();
        std::thread::spawn(move || {
            let _ = lunac_indexer::app_indexer::launch_app(&owned);
        });
        return 0;
    }

    // Web 搜索兜底行：`web:<查询词>`（用当前引擎）。同样丢后台线程，不等进程起来。
    if let Some(query) = action.strip_prefix("web:") {
        recency::record(recent_key);
        let url = settings::search_url(query);
        std::thread::spawn(move || {
            let _ = open_url(&url);
        });
        return 0;
    }

    // 备忘录：`memo` 打开编辑器，`memo:<id>` 直达某一条（都由 Dart 面板处理）。
    if action == "memo" || action.starts_with("memo:") {
        recency::record(recent_key);
        return 2;
    }

    // 翻译：面板与联网都在 Dart / C ABI 里（`lunac_translate_lookup`），这里只交还 UI。
    if action == "translate" {
        record_launch(recent_key);
        return 2;
    }

    // 文件转换：面板在 Dart，转换在 C ABI（`lunac_convert_plan` / `lunac_convert_run`）。
    if action == "convert" {
        record_launch(recent_key);
        return 2;
    }

    // OCR：面板在 Dart（`lib/search/ocr_panel.dart`），识别走 `lunac_ocr_image`。
    if action == "ocr" {
        record_launch(recent_key);
        return 2;
    }

    // 音乐：面板在 Dart（`lib/search/music_panel.dart`），本地曲库 / 歌词走
    // `lunac_music_library` / `lunac_music_lyrics`，出声由 Flutter 的 just_audio 负责。
    if action == "music" {
        record_launch(recent_key);
        return 2;
    }

    // 代理：面板在 Dart（`lib/search/proxy_panel.dart`），系统代理读写走
    // `lunac_proxy_status` / `lunac_proxy_system_set`。
    if action == "proxy" {
        record_launch(recent_key);
        return 2;
    }

    // 工具编辑器：面板与 `<exe 根>/tools/*.json` 的读写都在 Dart / C ABI
    // （`lunac_mcp_config` / `lunac_mcp_config_save`），这里只交还 UI。
    if action == "tool-editor" {
        record_launch(recent_key);
        return 2;
    }

    // 桌宠：控制台面板在 Dart，桌宠窗在 C ABI（`lunac_pet_*`）。
    if action == "pet" {
        record_launch(recent_key);
        return 2;
    }

    // 已装第三方插件（`plugin:<id>`）：窗口由 Rust `plugin_host` 管，Dart 侧点开后
    // 调 `lunac_plugin_host_open`，这里只交还 UI —— 但必须记一次最近打开，
    // 否则插件行永远排在后面（CMD-056 回归：以前直接落到 `_ => 1`）。
    if action.starts_with("plugin:") && action.len() > "plugin:".len() {
        record_launch(recent_key);
        return 2;
    }

    match action.as_str() {
        // 空查询时的「Web 搜索」行：打开当前引擎首页。
        // CMD-023（P1-15）：起浏览器不能卡在 FFI 里（冷启动 + 默认浏览器首启向导可达数秒），
        // 只做参数校验，发起丢后台线程。
        "web-home" => {
            recency::record("web-home");
            let url = settings::home_url();
            std::thread::spawn(move || {
                let _ = open_url(url);
            });
            0
        }
        // 打开目录同样是 `ShellExecuteW`：同样丢后台线程（CMD-023 P1-15）。
        "open-exe-dir" => match exe_dir() {
            Some(dir) => {
                recency::record("open-exe-dir");
                std::thread::spawn(move || {
                    let _ = open_path(&dir);
                });
                0
            }
            None => 3,
        },
        "open-downloads" => match downloads_dir() {
            Some(dir) => {
                recency::record("open-downloads");
                std::thread::spawn(move || {
                    let _ = open_path(&dir);
                });
                0
            }
            None => 3,
        },
        // AI 对话 / 设置 / 剪贴板历史 / 快捷启动 / 退出：由 Dart 侧处理窗口与占位提示。
        // CMD-056：除了 `quit`，其余都要记一次最近打开（否则它们排不回前面）。
        "ai" | "settings" | "clipboard-history" | "quick-launch" => {
            record_launch(recent_key);
            2
        }
        "quit" => 2,
        _ => 1,
    }
}
