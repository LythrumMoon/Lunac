//! `lib.rs` 的单元测试（FFI 护栏守卫 + 目录/搜索行为）。

/// 域 D7b 拆分后，C ABI 导出散落在 `core_mod/` 的各个子文件里。
/// 下面这些守卫测试要扫的是**全部**子文件拼起来的源码。
const FFI_SOURCE_FILES: &[&str] = &[
    include_str!("catalog.rs"),
    include_str!("ffi_support.rs"),
    include_str!("ffi_01_agent_chat.rs"),
    include_str!("ffi_02_chat_mcp.rs"),
    include_str!("ffi_03_mcp_music.rs"),
    include_str!("ffi_04_media_market.rs"),
    include_str!("ffi_05_market_sandbox.rs"),
    include_str!("ffi_06_chat_add.rs"),
    include_str!("ffi_07_remove_run.rs"),
    include_str!("ffi_08_record_pet.rs"),
    include_str!("ffi_09_pet_mcp.rs"),
];

/// 拼接后的 FFI 源码（顺序与 `mod.rs` 的 `mod` 声明一致）。
fn ffi_source() -> String {
    FFI_SOURCE_FILES.concat()
}

#[cfg(test)]
mod ffi_guard_tests {
    /// CMD-049A 的硬要求：`lib.rs` 里**每一个** `pub extern "C" fn` 都套在 `ffi_*_guard` 里。
    ///
    /// 用 `include_str!` 读源码（拆分后是 `core_mod/` 下全部子文件拼起来的那份），
    /// 扫「签名行之后 8 行内是否出现 `ffi_*_guard(`」。
    /// 之所以不用正则扫整个文件：避免把别的函数（或注释里）的 guard 误算进来。
    #[test]
    fn every_ffi_export_is_wrapped_in_a_guard() {
        let source = super::ffi_source();
        let lines: Vec<&str> = source.lines().collect();
        let mut total = 0usize;
        let mut missing: Vec<String> = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            if !trimmed.starts_with("pub extern \"C\" fn")
                && !trimmed.starts_with("pub unsafe extern \"C\" fn")
            {
                continue;
            }
            total += 1;
            let end = (i + 8).min(lines.len());
            let window = lines[i..end].join("\n");
            if !window.contains("_guard(") {
                missing.push(format!("第 {} 行：{}", i + 1, trimmed));
            }
        }
        assert!(total > 300, "导出数量异常（只找到 {total} 个）");
        assert!(
            missing.is_empty(),
            "有 {} 个 FFI 导出没套 ffi_*_guard：\n{}",
            missing.len(),
            missing.join("\n")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_mod::*;
    use std::ffi::{CStr, CString};

    #[test]
    fn status_is_nul_terminated_and_readable() {
        let ptr = lunac_agent_status();
        assert!(!ptr.is_null(), "status pointer must never be null");
        let s = unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .expect("status must be UTF-8");
        assert!(s.starts_with("agent:"), "unexpected status: {s}");
        assert_eq!(lunac_abi_version(), ABI_VERSION);
    }

    /// CMD-023（P0-9）：内部 NUL 不能被`CString::new` 吞成 `"[]"`。
    #[test]
    fn to_c_string_replaces_interior_nul_instead_of_dropping_content() {
        let text = to_c_string("ab\u{0}cd".to_string());
        assert!(!text.is_null());
        let back = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_string();
        lunac_free_string(text);
        // `CStr` 只看得到第一个 NUL 之前："ab"。关键是**不是** "[]"。
        assert!(back.starts_with("ab"), "内联 NUL 之前的字节要保住：{back}");
        // 纯 JSON 场景：NUL 换成可见占位符，内容不会整段消失。
        assert!(!strip_nul(r#"{"a":"x\u{0}y"}"#).contains('\u{0}'));
        assert!(strip_nul("x\u{0}y").contains('\u{FFFD}'));
        // 没有 NUL 时原样返回（不引入多余拷贝语义差异）。
        assert_eq!(strip_nul("plain"), "plain");
    }

    /// CMD-023（P0-9）：护栏必须吞掉 panic 并给出兜底值，而不是跨 ABI 展开。
    #[test]
    fn ffi_guards_catch_panics_and_return_fallbacks() {
        // str：panic ⇒ "[]"（仍是可 free 的合法 JSON）。
        let ptr = ffi_str_guard("test-str", || panic!("boom-str"));
        assert!(!ptr.is_null());
        let back = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
        lunac_free_string(ptr);
        assert_eq!(back, "[]");

        // 正常返回路径原样透传。
        let ok = ffi_str_guard("test-str-ok", || to_c_string(r#"{"ok":true}"#.to_string()));
        let ok_back = unsafe { CStr::from_ptr(ok) }.to_str().unwrap().to_string();
        lunac_free_string(ok);
        assert_eq!(ok_back, r#"{"ok":true}"#);

        // i32 / u32 / void：兜底 3 / 0 / 不展开。
        assert_eq!(ffi_i32_guard("test-i32", || panic!("boom-i32")), 3);
        assert_eq!(ffi_i32_guard("test-i32-ok", || 7), 7);
        assert_eq!(ffi_u32_guard("test-u32", || panic!("boom-u32")), 0);
        assert_eq!(ffi_u32_guard("test-u32-ok", || 9), 9);
        let reached = std::cell::Cell::new(false);
        ffi_void_guard("test-void", || panic!("boom-void"));
        ffi_void_guard("test-void-ok", || reached.set(true));
        assert!(reached.get(), "正常路径必须执行");

        // const str（`lunac_agent_status` 那一类）：panic ⇒ 空串静态指针，
        // **不得** free —— 兜底值只能是静态内存，绝不是 `to_c_string` 的堆内存。
        let ptr = ffi_const_str_guard("test-const-str", || panic!("boom-const"));
        assert!(!ptr.is_null());
        let back = unsafe { CStr::from_ptr(ptr) };
        assert_eq!(back.to_bytes(), b"", "panic 兜底必须是空串");
        // 正常路径原样透传（静态串）。
        static OK: &[u8] = b"agent: ready\0";
        let ok = ffi_const_str_guard("test-const-ok", || OK.as_ptr().cast());
        assert_eq!(unsafe { CStr::from_ptr(ok) }.to_bytes(), b"agent: ready");
    }

    /// CMD-030（P0-9 收尾）：`catch_unwind` 护栏必须覆盖**每一个** C ABI 导出。
    ///
    /// 用一个代码级断言把 296/296 钉死：数源码里 `pub extern "C" fn` 的条数，再数
    /// 紧跟其后第一次调用的护栏，两边必须相等。这样以后新增导出忘了加护栏会直接挂测试，
    /// 而不是等运行时跨 ABI 展开成 UB。
    #[test]
    fn every_ffi_export_is_wrapped_in_a_catch_unwind_guard() {
        let source = ffi_source();
        let mut exports = 0usize;
        let mut guarded = 0usize;
        let mut unguarded: Vec<&str> = Vec::new();
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            let Some(name) = line
                .strip_prefix("pub extern \"C\" fn ")
                .and_then(|rest| rest.split(|c: char| !c.is_alphanumeric() && c != '_').next())
            else {
                continue;
            };
            if name.is_empty() {
                continue;
            }
            exports += 1;
            // 签名可能跨多行（参数长龙），往下最多看 16 行找第一个护栏调用；
            // `lunac_free_string` 是唯一的显式例外（只碰空指针判断 + CString::from_raw）。
            let window = &lines[index..(index + 16).min(lines.len())];
            let wrapped = window.iter().any(|text| text.contains("_guard(\""));
            if wrapped || name == "lunac_free_string" {
                guarded += 1;
            } else {
                unguarded.push(name);
            }
        }
        assert_eq!(
            unguarded,
            Vec::<&str>::new(),
            "这些导出没有 catch_unwind 护栏，panic 会跨 ABI 展开"
        );
        assert_eq!(exports, guarded, "导出总数与已护栏数必须相等");
        assert!(
            exports >= 296,
            "P0-9 口径是 296 个导出全部有护栏，实际只数到 {exports}"
        );
    }

    /// CMD-041：三个 `lunac_cu_*` 导出必须存在，且都在 `ffi_str_guard` 里
    /// （上面那条通用测试已经逐个检查，这里再按名字钉一遍，免得将来被误删）。
    #[test]
    fn computer_use_exports_are_guarded_and_callable_with_null() {
        let source = ffi_source();
        for name in ["lunac_cu_list", "lunac_cu_frame", "lunac_cu_control"] {
            assert!(
                source.contains(&format!("pub extern \"C\" fn {name}(")),
                "{name} 必须导出"
            );
            let at = source.find(&format!("pub extern \"C\" fn {name}("));
            let tail: String = at.map(|i| source[i..].chars().take(200).collect()).unwrap_or_default();
            assert!(
                tail.contains(&format!("ffi_str_guard(\"{name}\"")),
                "{name} 必须包在 ffi_str_guard 里"
            );
        }
        // 空指针（Dart 侧漏传）不许把 panic 展开过 ABI：只回一个明确的错误 JSON。
        let list = lunac_cu_list();
        assert!(!list.is_null());
        let frame = lunac_cu_frame(std::ptr::null());
        assert!(!frame.is_null());
        let control = lunac_cu_control(std::ptr::null(), std::ptr::null());
        assert!(!control.is_null());
        for ptr in [list, frame, control] {
            if !ptr.is_null() {
                // 每个指针都由上面这几次调用分配，且各释放一次。
                lunac_free_string(ptr);
            }
        }
    }

    /// CMD-023（P1-15）：`explorer /select,` 前的引号 / 控制字符必须拒。
    #[test]
    fn reveal_path_rejects_quotes_and_control_chars() {
        assert!(reveal_path_ok(r"C:\Users\me\a.txt"));
        assert!(reveal_path_ok(r"D:\目录\文件 带空格.txt"));
        // 引号能提前闭合 `/select,"…"` 的边界 ⇒ 后面一段会变成新参数。
        assert!(!reveal_path_ok(r#"C:\a" /root,"#));
        assert!(!reveal_path_ok("C:\\a\""),);
        assert!(!reveal_path_ok(""));
        // CR / LF / NUL / 其它控制字符都会打坏命令行。
        assert!(!reveal_path_ok("C:\\a\nb"));
        assert!(!reveal_path_ok("C:\\a\rb"));
        assert!(!reveal_path_ok("C:\\a\u{0}b"));
        assert!(!reveal_path_ok("C:\\a\u{1}b"));

        // FFI 入口：非法路径立刻回 1（不发进程）。
        let bad = std::ffi::CString::new("C:\\a\"b").unwrap();
        assert_eq!(lunac_reveal_path(bad.as_ptr()), 1);
        // 空串同样回 1。
        let empty = std::ffi::CString::new("").unwrap();
        assert_eq!(lunac_reveal_path(empty.as_ptr()), 1);
        // 空指针（Dart 侧没传）也不炸。
        assert_eq!(lunac_reveal_path(std::ptr::null()), 1);
    }

    #[test]
    fn empty_query_returns_the_whole_catalog() {
        assert_eq!(search_entries("").len(), CATALOG.len());
        assert_eq!(search_entries("   ").len(), CATALOG.len());
    }

    #[test]
    fn filters_by_title_subtitle_and_keywords() {
        let by_title = search_entries("设置");
        assert_eq!(by_title.len(), 1);
        assert_eq!(by_title[0].id, "settings");

        let by_keyword = search_entries("download");
        assert_eq!(by_keyword.len(), 1);
        assert_eq!(by_keyword[0].id, "open-downloads");

        // 大小写不敏感（英文关键词）
        let by_upper = search_entries("EXIT");
        assert_eq!(by_upper.len(), 1);
        assert_eq!(by_upper[0].id, "quit");
    }

    /// 全拼命中：与 v1 `app/src/plugins/registry.ts` 的 `_pinyinTokens` 同口径
    /// （「快捷启动」→ kuaijieqidong，`qidong` 是它的后缀，v1 用 contains）。
    #[test]
    fn pinyin_full_match_hits_chinese_titles() {
        assert_eq!(search_entries("kuaijieqidong")[0].id, "quick-launch");
        assert_eq!(search_entries("qidong")[0].id, "quick-launch");
        assert_eq!(search_entries("jiantieban")[0].id, "clipboard-history");
        assert_eq!(search_entries("beiwanglu")[0].id, "memo");
        assert_eq!(search_entries("shezhi")[0].id, "settings");
    }

    /// 首字母命中：快捷启动 → kjqd、剪贴板历史 → jtbls。
    #[test]
    fn pinyin_initials_match_chinese_titles() {
        assert_eq!(search_entries("kjqd")[0].id, "quick-launch");
        assert_eq!(search_entries("jtbls")[0].id, "clipboard-history");
        assert_eq!(search_entries("bwl")[0].id, "memo");
    }

    /// 大小写不敏感（查询词统一小写后与 token 比较）。
    #[test]
    fn pinyin_matching_is_case_insensitive() {
        assert_eq!(search_entries("QiDong")[0].id, "quick-launch");
        assert_eq!(search_entries("KJQD")[0].id, "quick-launch");
    }

    /// 中英混排：英文部分走直接匹配，汉字部分走拼音（「Web 搜索」→ sousuo / ss）。
    #[test]
    fn mixed_chinese_english_entries_match_both_ways() {
        assert_eq!(search_entries("web")[0].id, "web-home");
        assert_eq!(search_entries("sousuo")[0].id, "web-home");
        assert!(search_entries("ss").iter().any(|e| e.id == "web-home"));
    }

    /// 排序：直接命中排在拼音命中之前（「ss」直接命中 AI 的 assistant，拼音命中 Web 搜索）。
    #[test]
    fn pinyin_matches_rank_after_direct_matches() {
        let hits = search_entries("ss");
        assert_eq!(
            hits[0].id, "ai",
            "直接命中（assistant）必须排在拼音命中之前"
        );
        let web = hits
            .iter()
            .position(|e| e.id == "web-home")
            .expect("Web 搜索应按首字母 ss 命中");
        assert!(web > 0);
    }

    /// 不误命中：「qd」只属于「快捷启动」的首字母（kjqd），不该带出其它条目。
    #[test]
    fn pinyin_does_not_match_entries_without_those_letters() {
        let ids: Vec<&str> = search_entries("qd").iter().map(|e| e.id).collect();
        assert_eq!(ids, vec!["quick-launch"]);
        assert!(search_entries("zzz").is_empty());
    }

    /// 模糊拼音（2026-11-13 用户要求）：允许逐音节前缀与跳音节。
    #[test]
    fn pinyin_fuzzy_hits_skipped_letters() {
        // k + j + 跳过 q + d
        assert!(search_entries("kjd").iter().any(|e| e.id == "quick-launch"));
        // 音节前缀混合：kuai + j + q + d
        assert!(
            search_entries("kuaijqd")
                .iter()
                .any(|e| e.id == "quick-launch")
        );
        // 中间的「贴板」被跳过
        assert!(
            search_entries("jls")
                .iter()
                .any(|e| e.id == "clipboard-history")
        );
        // 顺序不对仍然不命中（其它条目可能有自己的字序组合，这里只锁「快捷启动」）
        assert!(
            !search_entries("dkj")
                .iter()
                .any(|e| e.id == "quick-launch")
        );
    }

    /// 英文模糊（用户 2026-11-22）：子序列命中；太短的查询不做子序列。
    #[test]
    fn english_fuzzy_matches_subsequences_but_not_single_letters() {
        assert!(subsequence_match("settings", "stg"));
        assert!(subsequence_match("clipboard history", "cbh"));
        assert!(!subsequence_match("settings", "gt"));
        assert!(!is_fuzzy_query("s"), "单字母不能开启子序列匹配");
        assert!(is_fuzzy_query("stg"));
        // 中文标题里的英文部分也走同一口径（直接命中优先）。
        let hits: Vec<&str> = search_entries("stg").iter().map(|e| e.id).collect();
        assert!(hits.contains(&"settings"), "{hits:?}");
    }

    /// Dart 面板复用的 `lunac_text_match`：空查询全命中；英文 / 拼音都认。
    #[test]
    fn text_match_shared_with_dart_accepts_english_fuzzy_and_pinyin() {
        let call = |text: &str, query: &str| {
            let text = std::ffi::CString::new(text).unwrap();
            let query = std::ffi::CString::new(query).unwrap();
            lunac_text_match(text.as_ptr(), query.as_ptr()) == 1
        };
        assert!(call("晴天", ""));
        assert!(call("晴天", "qing"));
        assert!(call("晴天", "qt"));
        assert!(call("QQ Music", "qqm"));
        assert!(call("QQ Music", "music"));
        assert!(!call("QQ Music", "zzz"));
    }

    #[test]
    fn json_payload_has_the_contract_fields() {
        let raw = lunac_search(std::ptr::null());        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("json must be UTF-8")
            .to_string();
        lunac_free_string(raw);

        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        let arr = parsed.as_array().expect("array");
        // 空查询 = 插件目录 + 最近打开的应用（索引未扫到应用时就是完整目录）。
        assert!(arr.len() >= CATALOG.len(), "内置动作不能被应用挤掉");
        for item in arr {
            for key in ["id", "title", "subtitle", "kind"] {
                assert!(item.get(key).and_then(|v| v.as_str()).is_some(), "missing {key}");
            }
            assert_ne!(item["kind"], "file", "简要搜索不得返回文件");
        }
    }

    #[test]
    fn brief_search_never_returns_files() {
        // 文件只属于详细搜索；简要搜索列表里不应出现 kind=file（2026-11-21 用户口径）。
        for query in ["a", "cargo", "test", "设置"] {
            let input = CString::new(query).unwrap();
            let raw = lunac_search(input.as_ptr());
            assert!(!raw.is_null());
            let text = unsafe { CStr::from_ptr(raw) }
                .to_str()
                .expect("json must be UTF-8")
                .to_string();
            lunac_free_string(raw);
            let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
            let arr = parsed.as_array().expect("array");
            assert!(
                arr.iter().all(|item| item["kind"] != "file"),
                "query={query} 不得返回文件：{text}"
            );
        }
    }

    #[test]
    fn recency_order_is_time_desc_with_stable_ties() {
        let mut items = vec![
            (10, 0, serde_json::json!({"id": "old"})),
            (30, 1, serde_json::json!({"id": "new"})),
            (30, 2, serde_json::json!({"id": "new-tie"})),
            (0, 3, serde_json::json!({"id": "never"})),
        ];
        sort_by_recency(&mut items);
        let ids: Vec<&str> = items
            .iter()
            .map(|(_, _, value)| value["id"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(ids, ["new", "new-tie", "old", "never"]);
    }

    #[test]
    fn run_action_reports_unknown_and_ui_owned_ids() {
        let unknown = CString::new("nope").unwrap();
        assert_eq!(lunac_run_action(unknown.as_ptr()), 1);

        let ui = CString::new("ai").unwrap();
        assert_eq!(lunac_run_action(ui.as_ptr()), 2);

        // 「用 AI 提问」兜底行同样交给 UI（打开对话面板并预填查询词）。
        let ask = CString::new("ai:how to test").unwrap();
        assert_eq!(lunac_run_action(ask.as_ptr()), 2);

        // 翻译由 Dart 面板接管。
        let translate = CString::new("translate").unwrap();
        assert_eq!(lunac_run_action(translate.as_ptr()), 2);

        // 工具编辑器（工具定义面板）同样由 Dart 接管。
        let tools = CString::new("tool-editor").unwrap();
        assert_eq!(lunac_run_action(tools.as_ptr()), 2);

        // C ABI：空输入返回 `{"error": …}`（不 panic、不碰网络）。
        let raw = lunac_translate_lookup(
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        );
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("error json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert_eq!(
            parsed.get("error").and_then(|v| v.as_str()),
            Some("没有要翻译的内容")
        );
    }

    #[test]
    fn quick_launch_is_ui_owned_and_searchable() {
        assert!(search_entries("启动器")
            .iter()
            .any(|entry| entry.id == "quick-launch"));
        let id = CString::new("quick-launch").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 2);
    }

    /// CMD-056：所有交给 UI 的内置动作都要记一次「最近打开」，且返回 2（uiHandled）。
    ///
    /// 「记过」的判据是 `recency::score` 变成非 0 —— `record` 写的是真实毫秒时间戳。
    /// `quit` 是唯一例外（退出程序不该把它自己顶到列表最前面）。
    #[test]
    fn ui_actions_are_recorded_for_recency_and_handled() {
        let run = |action: &str| {
            let value = CString::new(action).unwrap();
            lunac_run_action(value.as_ptr())
        };
        // `plugin:demo` 是已装第三方插件的 id 形态（CMD-056 回归点：以前落到 `_ => 1`）。
        let cases = [
            "translate",
            "convert",
            "ocr",
            "music",
            "proxy",
            "tool-editor",
            "pet",
            "ai",
            "settings",
            "clipboard-history",
            "quick-launch",
            "plugin:demo",
        ];
        for action in cases {
            assert_eq!(run(action), 2, "{action} 应由 UI 处理");
            assert!(
                recency::score(action) > 0,
                "{action} 没有记进最近打开表"
            );
        }
        // 退出不记录（否则每次退出都把 quit 顶到最前）。
        assert_eq!(run("quit"), 2);
        assert_eq!(recency::score("quit"), 0, "quit 不该被记录");
    }

    /// CMD-056：`admin:app:<路径>` 的最近打开键要剥掉 `admin:` 前缀。
    ///
    /// `lunac_search` 给的 id 是 `app:<path>`；两边键不一致就等于「从来没打开过」，
    /// 提权启动的应用永远排不回前面。
    ///
    /// **绝不真的提权**：这条测试曾经传 `current_exe()`，于是 UAC 把测试进程以管理
    /// 员身份重启、递归无限弹窗（2026-12-06 实测事故）。现在副作用走注入闭包，
    /// 这条只验「键怎么记」，一个进程都不起。
    #[test]
    fn elevated_launch_records_the_inner_key_without_admin_prefix() {
        // 用一份真实存在的普通文件当「应用」：`run_action_impl` 只做 `exists()` 判据。
        let dir = std::env::temp_dir().join(format!("lunac-elev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("app.exe");
        std::fs::write(&path, b"stub").expect("write stub");
        let path = path.to_string_lossy().to_string();

        let action = format!("admin:app:{path}");
        let value = CString::new(action.as_str()).unwrap();
        let launched: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = launched.clone();
        // 文件存在 ⇒ 0（启动类）；这里只关心记录的键与「提权目标是谁」。
        assert_eq!(
            run_action_with(value.as_ptr(), move |target: &str| {
                sink.lock().unwrap().push(target.to_string());
            }),
            0
        );
        assert!(
            recency::score(&format!("app:{path}")) > 0,
            "必须记成 app:<path>"
        );
        assert_eq!(
            recency::score(&action),
            0,
            "不能把带 admin: 前缀的键记进去"
        );
        // 提权副作用只该拿到这一个目标（后台线程可能稍后才跑，给一点余量）。
        for _ in 0..50 {
            if !launched.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(launched.lock().unwrap().as_slice(), [path.clone()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// CMD-056：最近打开的应用即使相关性排在第 7 位以后，也要被置顶到前 6。
    ///
    /// 用的是 `rank_apps_by_recency` 本身（真实 `lunac_search` 的候选来自
    /// `lunac-indexer` 的进程级根目录，单测没法替换那份数据）。
    #[test]
    fn recency_pins_a_recent_app_into_the_top_six() {
        let entry = |index: usize| lunac_indexer::app_indexer::AppEntry {
            name: format!("Match{index}"),
            path: format!("C:\\Apps\\match-{index:02}.exe"),
            icon: None,
            source: "custom".to_string(),
        };
        // 8 个都命中查询，相关性顺序固定为 1..=8。
        let candidates: Vec<_> = (1..=8).map(entry).collect();
        // 只有第 8 个（相关性最后）最近打开过。
        let recent = "app:C:\\Apps\\match-08.exe";
        let score = move |key: &str| if key == recent { 1_700_000_000_000 } else { 0 };

        let ranked = rank_apps_by_recency(candidates.clone(), MAX_APP_HITS, score);
        assert_eq!(ranked.len(), MAX_APP_HITS, "结果要截到 6 条");
        assert_eq!(
            ranked[0].path, "C:\\Apps\\match-08.exe",
            "最近打开的应用必须置顶：{:?}",
            ranked.iter().map(|a| &a.name).collect::<Vec<_>>()
        );
        // 其余保持原相关性顺序（稳定排序）。
        let rest: Vec<&str> = ranked[1..].iter().map(|a| a.name.as_str()).collect();
        assert_eq!(rest, ["Match1", "Match2", "Match3", "Match4", "Match5"]);

        // 没有任何记录时顺序完全不变（不引入新的相关性顺序）。
        let none = rank_apps_by_recency(candidates, MAX_APP_HITS, |_| 0);
        let names: Vec<&str> = none.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Match1", "Match2", "Match3", "Match4", "Match5", "Match6"]);
    }

    #[test]
    fn action_path_strips_app_and_file_prefixes() {
        assert_eq!(action_path("app:C:\\Tools\\a.exe"), Some("C:\\Tools\\a.exe"));
        assert_eq!(action_path("file:D:\\Docs\\b.pdf"), Some("D:\\Docs\\b.pdf"));
        assert_eq!(action_path("open-exe-dir"), None);
    }

    /// 不存在的路径：立刻回 `3`，不能卡在 ShellExecute 上（CMD-022）。
    #[test]
    fn missing_file_action_reports_3_immediately() {
        let started = std::time::Instant::now();
        let id = CString::new("file:Z:\\definitely-missing-lunac-test.txt").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 3);
        assert!(
            started.elapsed() < std::time::Duration::from_millis(500),
            "不存在的路径必须在 exists() 就返回，实际等了 {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn url_encode_keeps_unreserved_and_escapes_the_rest() {
        assert_eq!(url_encode("hello world"), "hello%20world");
        assert_eq!(url_encode("你好"), "%E4%BD%A0%E5%A5%BD");
        assert_eq!(url_encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn ocr_action_is_ui_owned_and_status_is_json() {
        let id = CString::new("ocr").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 2);

        // 状态 JSON：本机开发目录一般没装引擎，但形状必须稳定（面板靠它降级）。
        let raw = lunac_ocr_status();
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("status json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert!(parsed["installed"].is_boolean());
        // CMD-111：OCR 已升级为 WinRT + AI Vision 双轨，默认引擎是 WinRT。
        assert_eq!(parsed["engine"].as_str(), Some("winrt"));
        let modes = parsed["modes"].as_array().expect("modes must be an array");
        assert_eq!(modes.len(), 2);
        let modes_json = serde_json::to_string(&modes).expect("modes serializable");
        assert!(modes_json.contains("\"winrt\""), "modes missing winrt: {modes_json}");
        assert!(modes_json.contains("\"vision\""), "modes missing vision: {modes_json}");

        // 空路径的识别请求：一句人话错误，不 panic、不真起子进程。
        let raw = lunac_ocr_image(std::ptr::null());
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("image json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert!(parsed["error"].as_str().is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn music_action_is_ui_owned_and_lyrics_errors_are_json() {
        // 音乐由 Dart 面板接管（本地曲库 / 歌词走独立的 C ABI）。
        let id = CString::new("music").unwrap();
        assert_eq!(lunac_run_action(id.as_ptr()), 2);

        // 空路径：一句人话错误，不 panic、不碰磁盘之外的任何东西。
        let raw = lunac_music_lyrics(std::ptr::null());
        assert!(!raw.is_null());
        let text = unsafe { CStr::from_ptr(raw) }
            .to_str()
            .expect("lyrics json must be UTF-8")
            .to_string();
        lunac_free_string(raw);
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid json");
        assert!(parsed["lines"].as_array().is_some_and(|lines| lines.is_empty()));
        assert!(parsed["error"].as_str().is_some_and(|e| !e.is_empty()));
    }
}
