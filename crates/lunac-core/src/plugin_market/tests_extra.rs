//! `plugin_market` 模块单测（后半）。

use super::*;
use super::tests::{good_manifest, tmp_root, zip_bytes};

use std::fs;
use std::sync::atomic::Ordering;
use std::sync::Mutex;

    // ── CMD-049A：镜像 / 候选地址 / v2 清单 / 启用状态 / 本地安装 ──

    #[test]
    fn candidate_urls_orders_direct_then_mirrors_then_github_fallback() {
        let primary = "https://github.com/o/r/releases/download/v1/p.zip";
        let mirrors = vec!["https://mirror.example.com/p.zip".to_string()];
        let prefixes = vec!["https://gh.example.com/".to_string()];
        let urls = candidate_urls(primary, &mirrors, &prefixes);
        assert_eq!(urls[0], primary, "直连必须排第一");
        assert_eq!(urls[1], "https://mirror.example.com/p.zip");
        let user = urls
            .iter()
            .position(|u| u.starts_with("https://gh.example.com/"))
            .expect("用户前缀要出现");
        let builtin = urls
            .iter()
            .position(|u| u.starts_with("https://gh-proxy.com/"))
            .expect("内置前缀要出现");
        assert!(user < builtin, "用户前缀必须排在内置前缀之前");
        assert_eq!(
            urls.len(),
            urls.iter().collect::<std::collections::BTreeSet<_>>().len(),
            "候选地址必须去重"
        );
    }

    #[test]
    fn candidate_urls_keeps_huggingface_direct_first_and_appends_hf_mirror() {
        let primary = "https://huggingface.co/Qwen/Qwen2.5-1.5B/resolve/main/model.safetensors";
        let urls = candidate_urls(primary, &[], &[]);
        assert_eq!(urls[0], primary, "直连 huggingface.co 必须排第 1 位");
        assert_eq!(
            urls.last().map(String::as_str),
            Some("https://hf-mirror.com/Qwen/Qwen2.5-1.5B/resolve/main/model.safetensors"),
            "hf-mirror.com 只能作为末尾回退"
        );
        assert_eq!(urls.len(), 2);
        assert_eq!(
            urls.iter().collect::<std::collections::BTreeSet<_>>().len(),
            urls.len(),
            "候选地址必须去重"
        );
    }

    #[test]
    fn candidate_urls_drops_non_https_and_loopback_lookalikes() {
        let urls = candidate_urls(
            "https://ok.example.com/a.zip",
            &[
                "http://plain.example.com/a.zip".to_string(),
                "https://127.0.0.1/a.zip".to_string(),
                "https://localhost./a.zip".to_string(),
            ],
            &[],
        );
        assert_eq!(urls, vec!["https://ok.example.com/a.zip".to_string()]);
    }

    #[test]
    fn github_fallbacks_build_jsdelivr_for_raw_urls() {
        let raw = "https://raw.githubusercontent.com/LythrumMoon/lunac-plugins/main/index.json";
        let out = github_fallbacks(raw, &[]);
        assert!(out.contains(
            &"https://cdn.jsdelivr.net/gh/LythrumMoon/lunac-plugins@main/index.json".to_string()
        ));
        assert!(out.contains(
            &"https://fastly.jsdelivr.net/gh/LythrumMoon/lunac-plugins@main/index.json".to_string()
        ));
        assert!(
            github_fallbacks("https://example.com/a.zip", &[]).is_empty(),
            "不是 GitHub 地址就别凭空发明镜像"
        );
    }

    #[test]
    fn mirror_downloads_require_sha256() {
        let primary = "https://github.com/o/r/releases/download/v1/p.zip";
        assert!(require_sha_for_mirror(primary, primary, "").is_ok());
        let mirror = "https://gh-proxy.com/https://github.com/o/r/releases/download/v1/p.zip";
        assert!(
            require_sha_for_mirror(primary, mirror, "").is_err(),
            "走镜像没有 sha256 必须拒绝"
        );
        assert!(require_sha_for_mirror(primary, mirror, &"a".repeat(64)).is_ok());
    }

    #[test]
    fn registry_config_roundtrips_and_rejects_bad_input() {
        let root = tmp_root("registry");
        let cfg = get_registry_config(&root);
        assert_eq!(cfg.index_url, INDEX_URL, "缺文件必须回落内置索引");
        assert!(cfg.builtin_prefixes && cfg.jsdelivr_fallback);

        let saved = set_registry_config(
            &root,
            r#"{"indexUrl":"https://my.example.com/index.json","mirrorPrefixes":["https://m.example.com/"],"builtinPrefixes":false,"jsdelivrFallback":true}"#,
        )
        .expect("合法配置必须能落盘");
        assert_eq!(saved.index_url, "https://my.example.com/index.json");
        let reread = get_registry_config(&root);
        assert_eq!(reread.index_url, "https://my.example.com/index.json");
        assert!(!reread.builtin_prefixes);

        assert!(set_registry_config(&root, r#"{"indexUrl":"http://x.example.com/i.json"}"#).is_err());
        assert!(set_registry_config(&root, "not json").is_err());
        assert_eq!(
            get_registry_config(&root).index_url,
            "https://my.example.com/index.json",
            "坏配置不得破坏已有配置"
        );
        assert!(
            set_registry_config(
                &root,
                r#"{"indexUrl":"https://a.example.com/i.json","mirrorPrefixes":["https://m.example.com"]}"#
            )
            .is_err(),
            "前缀必须 https 且以 / 结尾"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn abi2_manifest_parses_all_kinds_and_ui_modes_without_js_entry() {
        for kind in PLUGIN_KINDS {
            for mode in UI_MODES {
                let entry = match mode {
                    "webview-local" => r#""ui":{"mode":"webview-local","entry":"ui/index.html"}"#,
                    "webview-url" => {
                        r#""ui":{"mode":"webview-url","url":"http://127.0.0.1:${PORT}/"}"#
                    }
                    "native-window" => {
                        r#""ui":{"mode":"native-window","command":"bin/app.exe"}"#
                    }
                    _ => r#""ui":{"mode":"none"}"#,
                };
                let text = format!(
                    r#"{{"id":"demo","name":"Demo","version":"2.0.0","abi":2,"kind":"{kind}","entry":"index.html",{entry}}}"#
                );
                let m = parse_manifest(&text)
                    .unwrap_or_else(|e| panic!("kind={kind} mode={mode} 应当通过：{e}"));
                assert_eq!(manifest_abi(&m), 2);
                assert_eq!(ui_mode_of(&m), mode);
                assert_eq!(m.kind.as_deref(), Some(kind));
            }
        }
    }

    #[test]
    fn abi1_still_requires_js_entry_and_rejects_unknown_values() {
        assert!(
            parse_manifest(r#"{"id":"demo","name":"Demo","entry":"index.html"}"#).is_err(),
            "abi 缺省 = 1，必须要求 .js 入口"
        );
        assert!(
            parse_manifest(r#"{"id":"demo","name":"Demo","abi":3,"entry":"index.js"}"#).is_err(),
            "abi 只允许 1 / 2"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"Demo","abi":2,"kind":"kernel-module","entry":"a.html"}"#
            )
            .is_err(),
            "未知 kind 必须拒绝"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"Demo","abi":2,"entry":"a.html","ui":{"mode":"webview-url","url":"http://example.com/${PORT}/"}}"#
            )
            .is_err(),
            "ui.url 必须指向回环"
        );
    }

    #[test]
    fn abi2_rejects_escaping_paths_in_ui_and_ai() {
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"D","abi":2,"entry":"a.html","ui":{"mode":"webview-local","entry":"../secret.html"}}"#
            )
            .is_err(),
            "ui.entry 不得越界"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"D","abi":2,"entry":"a.html","ui":{"mode":"native-window","command":"C:/Windows/system32/cmd.exe"}}"#
            )
            .is_err(),
            "ui.command 必须是包内相对路径"
        );
        assert!(
            parse_manifest(
                r#"{"id":"demo","name":"D","abi":2,"entry":"a.html","ai":{"skills":["../../evil"]}}"#
            )
            .is_err(),
            "ai.skills 不得越界"
        );
    }

    #[test]
    fn enable_state_persists_and_uninstall_clears_it() {
        let root = tmp_root("enable");
        let plugins = root.join("Modules");
        fs::create_dir_all(&plugins).unwrap();
        let dir = plugins.join("demo");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MANIFEST_FILE), good_manifest("demo")).unwrap();
        fs::write(dir.join("index.js"), "export default {}").unwrap();

        assert!(is_enabled(&plugins, "demo"), "没记录 = 启用");
        assert!(set_enabled("demo", false, &plugins).is_ok());
        assert!(!is_enabled(&plugins, "demo"), "停用必须落盘");
        assert!(
            launchable_installed(&plugins).iter().all(|p| p.id != "demo"),
            "停用的插件不该在可开窗列表里"
        );
        assert!(set_enabled("demo", true, &plugins).is_ok());
        assert!(is_enabled(&plugins, "demo"));

        assert!(set_enabled("../evil", true, &plugins).is_err());
        assert!(set_enabled("nope", true, &plugins).is_err());

        set_enabled("demo", false, &plugins).unwrap();
        uninstall("demo", &plugins).unwrap();
        assert!(!dir.exists());
        assert!(
            !read_enable_state(&plugins).contains_key("demo"),
            "卸载后不该留下启用记录"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_local_copies_tree_and_validates_manifest() {
        // 与 zip 那条测试共享全局安装闸（`INSTALL_BUSY`）：不串行化时两者并发跑，
        // 会有一个撞上「已有一次安装在进行」而随机失败。
        let _guard = serial();
        let root = tmp_root("install-local");
        let plugins = root.join("Modules");
        fs::create_dir_all(&plugins).unwrap();
        let src = root.join("source-plugin");
        fs::create_dir_all(src.join("ui")).unwrap();
        fs::write(
            src.join(MANIFEST_FILE),
            r#"{"id":"local-demo","name":"Local","abi":2,"kind":"webview","entry":"ui/index.html","ui":{"mode":"webview-local","entry":"ui/index.html"}}"#,
        )
        .unwrap();
        fs::write(src.join("ui").join("index.html"), "<html>hi</html>").unwrap();

        let id = install_local(src.to_string_lossy().as_ref(), &plugins).expect("本地安装应当成功");
        assert_eq!(id, "local-demo");
        assert!(plugins
            .join("local-demo")
            .join("ui")
            .join("index.html")
            .is_file());

        let broken = root.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(
            broken.join(MANIFEST_FILE),
            r#"{"id":"broken","name":"B","abi":2,"entry":"missing.html"}"#,
        )
        .unwrap();
        assert!(install_local(broken.to_string_lossy().as_ref(), &plugins).is_err());
        assert!(!plugins.join("broken").exists(), "失败不得留下目录");

        assert!(install_local("Z:/no/such/dir", &plugins).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_flag_is_reset_by_every_install_entry_point() {
        // Bug 1：旧实现在 `begin_install_state` 里只清暂停、不清取消 ⇒ 用户取消一次之后，
        // 后续**所有**安装都会立刻报「已取消下载」，只能重启应用。三个入口都必须复位。
        let _serial = serial();
        for (label, reset) in [
            (
                "install_from_url",
                reset_cancel_flags as fn(),
            ),
            ("begin_install_state", || {
                begin_install_state("package", "", "https://example.com/p.zip", 0, 0)
            }),
        ] {
            CANCEL_DEP_INSTALL.store(true, Ordering::Relaxed);
            INSTALL_PAUSED.store(true, Ordering::Relaxed);
            assert!(dep_install_cancelled(), "{label}: 前置条件没建立");
            reset();
            assert!(
                !dep_install_cancelled(),
                "{label}: 新安装必须清掉取消标志"
            );
            assert!(!INSTALL_PAUSED.load(Ordering::Relaxed), "{label}: 暂停标志也要清");
        }
        finish_install_state();
    }

    /// 同一进程里操作全局安装状态的测试必须串行（cargo 默认并发跑）。
    pub(super) fn serial() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn zip_entry_limit_is_a_parameter_not_a_constant() {
        let root = tmp_root("zip-limit");
        let dest = root.join("out");
        let bytes = zip_bytes(&[("a.txt", "a"), ("b.txt", "b")]);
        assert!(
            extract_zip(std::io::Cursor::new(bytes.clone()), &dest, 1024, 1).is_err(),
            "条目数超过 max_entries 必须拒绝（Bug 8：调用方传的是依赖的上限）"
        );
        assert!(extract_zip(std::io::Cursor::new(bytes), &dest, 1024, 10).is_ok());
        assert!(dest.join("a.txt").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_local_accepts_a_zip_file_but_rejects_other_files() {
        let _guard = serial();
        let root = tmp_root("local-zip");
        let plugins = root.join("plugins");
        fs::create_dir_all(&plugins).expect("plugins dir");
        let bytes = zip_bytes(&[
            (MANIFEST_FILE, &good_manifest("localzip")),
            ("index.js", "export default 1;"),
        ]);
        let zip_path = root.join("localzip.zip");
        fs::write(&zip_path, &bytes).expect("write zip");

        let id = install_local(&zip_path.to_string_lossy(), &plugins).expect("install local zip");
        assert_eq!(id, "localzip");
        assert!(
            plugins.join("localzip").join("index.js").is_file(),
            "解压后的文件必须落到 <plugins>/<id>/"
        );
        assert!(plugins.join("localzip").join(MANIFEST_FILE).is_file());

        // 非 zip 的单文件必须被拒绝（不能当成目录，也不能静默解压失败）。
        let text_path = root.join("nope.txt");
        fs::write(&text_path, "hello").expect("write txt");
        let err = install_local(&text_path.to_string_lossy(), &plugins).expect_err("reject txt");
        assert!(err.contains(".zip"), "错误信息要说清只收文件夹或 .zip：{err}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_state_exposes_resumable_and_paused_flags() {
        // Bug 10 的可见面：续传 / 暂停状态必须出现在快照里，否则界面不会显示「继续下载」。
        let snapshot = serde_json::to_value(install_state()).expect("state json");        for field in ["resumable", "paused", "downloaded", "total", "active"] {
            assert!(snapshot.get(field).is_some(), "快照缺字段 {field}");
        }
    }

    #[test]
    fn plugin_id_rule_matches_plugin_kv() {
        // 两处判据必须逐字一致（见 `is_safe_id` 的注释）：否则「市场能装、kv 写不进」
        // 或者反过来，而这套校验同时是路径穿越的第一道门。
        for id in [
            "demo",
            "a.b",
            "plugin_2-name",
            "My_Plugin-2",
            "..",
            ".",
            ".hidden",
            "a..b",
            "",
            "a/b",
            "a\\b",
            "with space",
            "插件",
        ] {
            let market = is_safe_id(id);
            let kv = crate::plugin_kv::check_id_for_test(id).is_ok();
            assert_eq!(market, kv, "id={id:?} 两处判断不一致（market={market} kv={kv}）");
        }
        assert!(
            is_safe_id("a".repeat(64).as_str()),
            "64 字符（MAX_ID_CHARS）应当放行"
        );
        assert!(!is_safe_id("a".repeat(65).as_str()));
    }
