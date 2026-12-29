//! `plugin_market` 模块单测（前半）。

use super::*;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use zip::write::SimpleFileOptions;

    pub(super) fn tmp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "lunac-v2-market-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn redirects_to_loopback_are_not_followed() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let address = listener.local_addr().expect("local address");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept request");
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://{address}/private\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .expect("write redirect");
        });

        // The initial URL is loopback only because this is a deterministic local
        // test; the redirect policy itself must refuse that target.
        let response = reqwest::blocking::Client::builder()
            .redirect(public_https_redirect_policy())
            .timeout(Duration::from_secs(2))
            .build()
            .expect("build client")
            .get(format!("http://{address}/start"))
            .send()
            .expect("receive redirect response");
        server.join().expect("server thread");
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    }

    pub(super) fn zip_bytes(files: &[(&str, &str)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// 目录条目用 `add_directory` 写，条目的 `name()` 才会像真实压缩包那样以 `/` 结尾。
    pub(super) fn zip_bytes_with_dirs(dirs: &[&str], files: &[(&str, &str)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for name in dirs {
            w.add_directory(*name, opts).unwrap();
        }
        for (name, body) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(body.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    /// CMD-132 的端到端回归：ganD 的 ffmpeg 包首条就是 `ffmpeg-9.1-essentials_build/`，
    /// 旧实现把它判成越界路径，整包回滚，界面上只显示「失败 第 1 条依赖」。
    #[test]
    fn extract_zip_accepts_archive_with_directory_entries() {
        let root = tmp_root("zip-dirs");
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        let zip = zip_bytes_with_dirs(
            &["ffmpeg-9.1-essentials_build/", "ffmpeg-9.1-essentials_build/bin/"],
            &[("ffmpeg-9.1-essentials_build/bin/ffmpeg.exe", "stub")],
        );
        extract_zip(std::io::Cursor::new(zip), &out, 8 * 1024 * 1024, 1024)
            .expect("带目录条目的压缩包必须能解开");
        assert!(out
            .join("ffmpeg-9.1-essentials_build")
            .join("bin")
            .join("ffmpeg.exe")
            .is_file());
        // 越界条目仍然要拒，且这次是**文件**条目，不能被尾斜杠宽容放过去。
        let evil = zip_bytes_with_dirs(&["demo/"], &[("demo/../../evil.txt", "x")]);
        assert!(
            extract_zip(std::io::Cursor::new(evil), &out, 8 * 1024 * 1024, 1024).is_err(),
            "越界条目必须照旧被拒"
        );
        let _ = fs::remove_dir_all(&root);
    }

    pub(super) fn good_manifest(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","name":"Demo","description":"d","keywords":["demo"],"icon":"x","version":"1.0.0","entry":"index.js"}}"#
        )
    }

    #[test]
    fn index_skips_bad_entries_and_keeps_the_first_duplicate() {
        let text = r#"[
            {"id":"ok","name":"A","url":"https://example.com/a.zip"},
            {"id":"bad id","name":"B","url":"https://example.com/b.zip"},
            {"id":"plain","name":"C","url":"http://example.com/c.zip"},
            {"id":"noname","name":"  ","url":"https://example.com/d.zip"},
            {"id":"ok","name":"A2","url":"https://example.com/a2.zip"},
            {"id":"hashbad","name":"E","url":"https://example.com/e.zip","sha256":"abc"}
        ]"#;
        let list = parse_index(text).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "A");
        assert!(parse_index("{not json").is_err());
    }

    #[test]
    fn download_url_validation_rejects_percent_encoded_ip_literals() {
        assert!(
            validate_public_https_url("https://%31%32%37.0.0.1/package.zip").is_err(),
            "URL parsers normalize percent-encoded IP octets to loopback"
        );
        assert!(
            validate_public_https_url("https://localhost./package.zip").is_err(),
            "a trailing DNS root dot must not bypass the localhost check"
        );
        assert!(
            validate_public_https_url("https://mirror.example.local./package.zip").is_err(),
            "a trailing DNS root dot must not bypass private-suffix checks"
        );
    }

    #[test]
    fn manifest_rejects_unsafe_ids_and_entries() {
        assert!(parse_manifest(&good_manifest("demo")).is_ok());
        for bad in ["../evil", ".hidden", "UP", "a b"] {
            assert!(
                parse_manifest(&good_manifest(bad)).is_err(),
                "id 应被拒：{bad}"
            );
        }
        let bad_entry = good_manifest("demo").replace("index.js", "../evil.js");
        assert!(parse_manifest(&bad_entry).is_err());
        let not_js = good_manifest("demo").replace("index.js", "index.html");
        assert!(parse_manifest(&not_js).is_err());
    }

    #[test]
    fn dev_toolchain_dest_must_be_below_toolchain_root() {
        let profile = |dest: &str| {
            format!(
                r#"{{"id":"demo","entry":"index.js","dev":{{"toolchains":[{{
                    "id":"node","url":"https://example.com/node.zip",
                    "sha256":"{}","kind":"archive","dest":"{dest}",
                    "binDir":".toolchain/node/bin"
                }}]}}}}"#,
                "a".repeat(64)
            )
        };
        assert!(parse_manifest(&profile(".toolchain/node")).is_ok());
        let error = parse_manifest(&profile(".toolchain")).expect_err(
            "dest 等于工具链根目录时会与 staging / 下载文件冲突",
        );
        assert!(error.contains("必须在 .toolchain"), "{error}");
    }

    #[test]
    fn sidecar_requires_process_spawn_and_stays_inside_the_plugin() {
        // 与 v1 同口径：sidecar 必须与 process.spawn 同时出现。
        let without_perm = r#"{"id":"demo","entry":"index.js",
            "sidecar":{"command":"bin/demo.exe"}}"#;
        let err = parse_manifest(without_perm).expect_err("缺 process.spawn 应拒");
        assert!(err.contains("process.spawn"), "{err}");

        let ok = r#"{"id":"demo","entry":"index.js","permissions":["process.spawn"],
            "sidecar":{"command":"bin/demo.exe","args":["--x"],"transport":"stdio",
                       "restart":"on-failure","readyTimeoutSec":15,
                       "memoryLimitMiB":512,"processLimit":4,
                       "allowLocalPorts":[11434]}}"#;
        let m = parse_manifest(ok).expect("合法 sidecar");
        let spec = m.sidecar.expect("sidecar");
        assert_eq!(spec.ready_timeout_sec, 15);
        assert_eq!(spec.memory_limit_mib, 512);
        assert_eq!(spec.allow_local_ports, vec![11434]);

        // 越界 / 坏枚举 / 坏端口，一律拒绝整包。
        for bad in [
            r#""sidecar":{"command":"../demo.exe"}"#,
            r#""sidecar":{"command":"bin/demo.exe","transport":"udp"}"#,
            r#""sidecar":{"command":"bin/demo.exe","restart":"always"}"#,
            r#""sidecar":{"command":"bin/demo.exe","readyTimeoutSec":0}"#,
            r#""sidecar":{"command":"bin/demo.exe","memoryLimitMiB":8}"#,
            r#""sidecar":{"command":"bin/demo.exe","allowLocalPorts":[0]}"#,
            r#""sidecar":{"command":"bin/demo.exe","sha256":"abc"}"#,
            r#""sidecar":{"command":"bin/demo.exe","cwd":"../x"}"#,
        ] {
            let text = format!(
                r#"{{"id":"demo","entry":"index.js","permissions":["process.spawn"],{bad}}}"#
            );
            assert!(parse_manifest(&text).is_err(), "应被拒：{bad}");
        }
    }

    #[test]
    fn local_model_manifest_from_the_market_still_parses() {
        // 真清单形状（`app/plugin-dist/local-model/lunac-plugin.json` 的 sidecar 段）。
        let text = r#"{"id":"local-model","entry":"index.js","permissions":["process.spawn"],
            "sidecar":{"processLimit":8,"memoryLimitMiB":8192,"autostart":false,
                       "command":"bin/llama-server.exe","transport":"http","port":8090,
                       "readyTimeoutSec":180,
                       "args":["-m","models/x.gguf","--port","8090"]}}"#;
        let m = parse_manifest(text).expect("市场清单应可解析");
        let spec = m.sidecar.expect("sidecar");
        assert_eq!(spec.command, "bin/llama-server.exe");
        assert_eq!(spec.port, 8090);
        assert_eq!(spec.ready_timeout_sec, 180);
        assert_eq!(spec.process_limit, 8);
    }

    #[test]
    fn resolve_plugin_dir_prefers_exact_dir_then_scans_ids() {
        let root = tmp_root("resolve");
        // 目录名 == id。
        fs::create_dir_all(root.join("alpha")).unwrap();
        fs::write(root.join("alpha").join(MANIFEST_FILE), good_manifest("alpha")).unwrap();
        // 目录名 ≠ id（手工拷贝 / 旧版本）。
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("folder").join(MANIFEST_FILE), good_manifest("beta")).unwrap();
        assert_eq!(
            resolve_plugin_dir(&root, "alpha").map(|p| p.file_name().unwrap().to_string_lossy().to_string()),
            Some("alpha".to_string())
        );
        assert_eq!(
            resolve_plugin_dir(&root, "beta").map(|p| p.file_name().unwrap().to_string_lossy().to_string()),
            Some("folder".to_string())
        );
        assert!(resolve_plugin_dir(&root, "missing").is_none());
        // 非法 id 不扫盘。
        assert!(resolve_plugin_dir(&root, "../alpha").is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dependencies_only_accept_file_urls_and_stay_inside_the_plugin() {
        let with_dep = |dep: &str| {
            format!(r#"{{"id":"demo","entry":"index.js","dependencies":[{dep}]}}"#)
        };
        assert!(parse_manifest(&with_dep(
            r#"{"url":"https://example.com/x.exe","dest":"bin/x.exe"}"#
        ))
        .is_ok());
        for bad in [
            r#"{"url":"http://example.com/x.exe","dest":"bin/x.exe"}"#,
            r#"{"url":"https://example.com/x.exe","dest":"../x.exe"}"#,
            r#"{"url":"https://example.com/x.exe","sha256":"abc"}"#,
            r#"{"type":"weird","url":"https://example.com/x"}"#,
        ] {
            assert!(
                parse_manifest(&with_dep(bad)).is_err(),
                "依赖应被拒：{bad}"
            );
        }
    }

    #[test]
    fn safe_join_rejects_traversal() {
        let root = Path::new("C:/plugins/demo");
        assert!(safe_join(root, "index.js").is_some());
        assert!(safe_join(root, "bin/x.exe").is_some());
        for bad in ["../x", "a/../../b", "/abs", "C:/x", "a//b", "a/ "] {
            assert!(safe_join(root, bad).is_none(), "应被拒：{bad}");
        }
    }

    /// zip 的目录条目以 `/` 结尾（`ffmpeg-9.1-essentials_build/`）。
    /// 旧实现把它当空段判越界，导致整个 ffmpeg 压缩包回滚 —— CMD-132 回归。
    #[test]
    fn safe_join_accepts_directory_entries_with_one_trailing_slash() {
        let root = Path::new("C:/plugins/demo");
        assert_eq!(
            safe_join(root, "ffmpeg-9.1-essentials_build/"),
            Some(root.join("ffmpeg-9.1-essentials_build"))
        );
        assert_eq!(
            safe_join(root, "ffmpeg-9.1-essentials_build/bin/"),
            Some(root.join("ffmpeg-9.1-essentials_build").join("bin"))
        );
        // 反斜杠形式的目录条目同样认。
        assert_eq!(
            safe_join(root, "a\\b\\"),
            Some(root.join("a").join("b"))
        );
        // 剥掉一个结尾斜杠后仍是空 / 仍带空段 / 仍是 `..` 的，一律照旧拒绝。
        for bad in ["/", "", "//", "a//", "../", "a/../", "C:/x/"] {
            assert!(safe_join(root, bad).is_none(), "应被拒：{bad}");
        }
    }

    #[test]
    fn install_extracts_to_modules_and_upgrade_keeps_only_the_new_one() {
        let root = tmp_root("install");
        let zip = zip_bytes(&[
            ("demo/lunac-plugin.json", &good_manifest("demo")),
            ("demo/index.js", "export default {}"),
        ]);
        let id = install_from_bytes(&zip, &root).unwrap();
        assert_eq!(id, "demo");
        assert!(root.join("demo").join("index.js").is_file());
        // 升级：同名 id 覆盖，旧内容不保留
        let zip2 = zip_bytes(&[
            ("demo/lunac-plugin.json", &good_manifest("demo")),
            ("demo/index.js", "export default {v:2}"),
            ("demo/new.txt", "n"),
        ]);
        assert_eq!(install_from_bytes(&zip2, &root).unwrap(), "demo");
        let body = fs::read_to_string(root.join("demo").join("index.js")).unwrap();
        assert!(body.contains("v:2"));
        // 坏包：缺入口 / 越界路径都拒装，且不留 staging
        let bad = zip_bytes(&[("demo/lunac-plugin.json", &good_manifest("demo"))]);
        assert!(install_from_bytes(&bad, &root).is_err());
        let evil = zip_bytes(&[
            ("demo/lunac-plugin.json", &good_manifest("demo")),
            ("demo/index.js", "x"),
            ("../evil.txt", "x"),
        ]);
        assert!(install_from_bytes(&evil, &root).is_err());
        let leftovers: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "不应留下 staging：{leftovers:?}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn list_and_uninstall_report_broken_packages_honestly() {
        let root = tmp_root("list");
        let ok = zip_bytes(&[
            ("good/lunac-plugin.json", &good_manifest("good")),
            ("good/index.js", "x"),
        ]);
        install_from_bytes(&ok, &root).unwrap();
        fs::create_dir_all(root.join("broken")).unwrap();
        fs::write(root.join("broken").join(MANIFEST_FILE), "{oops").unwrap();

        let list = list_installed(&root);
        assert_eq!(list.len(), 2);
        let good = list.iter().find(|p| p.id == "good").unwrap();
        assert!(good.valid && good.error.is_empty());
        let broken = list.iter().find(|p| p.id == "broken").unwrap();
        assert!(!broken.valid && !broken.error.is_empty());

        assert!(uninstall("good", &root).is_ok());
        assert!(!root.join("good").exists());
        assert!(uninstall("good", &root).is_err());
        assert!(uninstall("../evil", &root).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn sha256_check_rejects_mismatch_and_bad_format() {
        let data = b"hello";
        assert!(matches!(verify_package_sha256(data, ""), Ok(false)));
        let good = hex_sha256(data);
        assert!(matches!(verify_package_sha256(data, &good), Ok(true)));
        assert!(verify_package_sha256(data, &"0".repeat(64)).is_err());
        assert!(verify_package_sha256(data, "abc").is_err());
    }

    // ── 安装管线（续传 / 暂停 / 单飞闸 / 依赖形态）──────────────────────

    #[test]
    fn part_path_is_stable_per_url_and_manifest_hash() {
        let dir = Path::new("C:/x/cache/downloads");
        let a = part_path_for(dir, "https://e.com/p.zip", "AA".repeat(32).as_str());
        let b = part_path_for(dir, "https://e.com/p.zip", "aa".repeat(32).as_str());
        // sha256 大小写不敏感：同一份清单不该产生两个断点。
        assert_eq!(a, b);
        // 换 url 或换哈希（作者发新版本）⇒ 断点必须换名，旧断点不能续到新文件上。
        assert_ne!(a, part_path_for(dir, "https://e.com/q.zip", ""));
        assert_ne!(a, part_path_for(dir, "https://e.com/p.zip", ""));
        assert!(a.to_string_lossy().ends_with(".part"));
        // 名字只有 16 位十六进制 + `.part`（目录里还要放 `.part.json`）。
        let name = a.file_name().unwrap().to_string_lossy().to_string();
        assert_eq!(name.len(), 16 + ".part".len());
    }

    #[test]
    fn part_meta_roundtrip_tolerates_older_files() {
        let root = tmp_root("partmeta");
        let part = root.join("x.part");
        let meta = PartMeta {
            url: "https://e.com/p.zip".into(),
            id: "demo".into(),
            etag: "\"abc\"".into(),
            total: 100,
            offset: 40,
            sha256: "f".repeat(64),
        };
        write_part_meta(&part_meta_path(&part), &meta);
        let back = read_part_meta(&part_meta_path(&part)).expect("应能读回");
        assert_eq!(back.url, meta.url);
        assert_eq!(back.offset, 40);
        assert_eq!(back.total, 100);
        // 老文件（缺字段）也要能读 —— 否则升级后旧断点会让整个下载直接报错。
        fs::write(part_meta_path(&part), r#"{"url":"https://e.com/old"}"#).unwrap();
        let old = read_part_meta(&part_meta_path(&part)).expect("缺字段应可读");
        assert_eq!(old.offset, 0);
        assert_eq!(old.total, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resumed_part_checkpoints_keep_the_etag_from_the_response() {
        let root = tmp_root("part-etag");
        let part = root.join("x.part");
        let mut meta = PartMeta {
            url: "https://e.com/p.zip".into(),
            id: "demo".into(),
            etag: "\"version-2\"".into(),
            total: 100,
            offset: 0,
            sha256: String::new(),
        };

        // This is the same checkpoint path used after pausing and after a short
        // read. Updating the byte offset must not replace a newly received ETag
        // with the stale/empty ETag from the previous metadata record.
        checkpoint_part(&part, &mut meta, 40);
        let saved = read_part_meta(&part_meta_path(&part)).expect("checkpoint written");
        assert_eq!(saved.offset, 40);
        assert_eq!(saved.etag, "\"version-2\"");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn download_cache_lives_under_extensions_not_cache() {
        let root = Path::new("C:/Lunac");
        let plugins = root.join("extensions").join("market");
        assert_eq!(exe_root_of(&plugins), root);
        assert_eq!(
            downloads_dir(&plugins),
            root.join("extensions").join("downloads")
        );
        // v1 旧布局也反推到同一个安装根。
        assert_eq!(exe_root_of(&root.join("Modules")), root);
        let downloads = downloads_dir(&plugins);
        assert!(cached_path_for(&downloads, "https://e.com/p.zip", "")
            .to_string_lossy()
            .ends_with(".download"));
    }

    #[test]
    fn completed_downloads_are_cached_and_reused_without_network() {
        let root = tmp_root("cache-download");
        let downloads = downloads_dir(&root);
        fs::create_dir_all(&downloads).unwrap();
        let url = "https://example.com/demo.bin";
        let payload = b"cached payload".to_vec();
        let want = hex_sha256(&payload);
        let cached = cached_path_for(&downloads, url, &want);
        fs::write(&cached, &payload).unwrap();
        write_cache_meta(&cached);

        assert!(cache_valid(&cached, &want));
        // A hit must return immediately; example.com is never contacted here.
        let path = download_to_cache(&downloads, url, MAX_DEP_BYTES, &want).expect("cache hit");
        assert_eq!(path, cached);

        // Wrong content (hash mismatch) invalidates the cache.
        fs::write(&cached, b"tampered").unwrap();
        assert!(!cache_valid(&cached, &want));

        // Size recorded at download time guards dependencies without a sha256.
        fs::write(&cached, &payload).unwrap();
        fs::write(cache_meta_path(&cached), r#"{"total":9999}"#).unwrap();
        assert!(!cache_valid(&cached, &want));

        // Without a sha256, the recorded size is the only guard.
        fs::write(&cached, &payload).unwrap();
        write_cache_meta(&cached);
        assert!(cache_valid(&cached, ""));
        fs::write(&cached, b"").unwrap();
        assert!(!cache_valid(&cached, ""));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pending_downloads_reports_the_actual_part_length() {
        let root = tmp_root("pending");
        let downloads = downloads_dir(&root);
        fs::create_dir_all(&downloads).unwrap();
        let part = downloads.join("deadbeefdeadbeef.part");
        fs::write(&part, b"0123456789").unwrap();
        // json 里的 offset 是旧值（20），界面必须按 `.part` 的实际长度显示（10）。
        fs::write(
            part_meta_path(&part),
            r#"{"url":"https://e.com/p.zip","id":"demo","total":100,"offset":20}"#,
        )
        .unwrap();
        let list = pending_downloads(&root);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].downloaded, 10);
        assert_eq!(list[0].total, 100);
        assert_eq!(list[0].id, "demo");
        // 只有 json 没有 `.part`（已经被搬走）⇒ 不算断点。
        fs::remove_file(&part).unwrap();
        assert!(pending_downloads(&root).is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn install_gate_is_exclusive_and_released_on_drop() {
        let guard = try_begin_install("测试").expect("第一次应成功");
        assert!(install_busy());
        let err = try_begin_install("测试").expect_err("第二次应被拒");
        assert!(err.contains("已有一次安装在进行"), "{err}");
        drop(guard);
        assert!(!install_busy());
        // 释放后能再占（否则一次失败会永久锁死市场）。
        assert!(try_begin_install("测试").is_ok());
    }

    #[test]
    fn install_state_tracks_pause_and_finish() {
        begin_install_state("deps", "demo", "https://e.com/x.bin", 2, 3);
        let st = install_state();
        assert!(st.active);
        assert_eq!(st.kind, "deps");
        assert_eq!(st.id, "demo");
        assert_eq!(st.index, 2);
        assert_eq!(st.count, 3);
        set_install_paused(true);
        assert!(install_state().paused);
        finish_install_state();
        let done = install_state();
        assert!(!done.active && !done.paused && !done.resumable);
        // 收尾后暂停标志也要清掉，否则下一次安装一开始就停住。
        assert!(!INSTALL_PAUSED.load(Ordering::Relaxed));
    }

    #[test]
    fn archive_dependencies_detect_format_by_magic_and_reject_others() {
        let zip = zip_bytes(&[("a.txt", "x")]);
        assert_eq!(detect_archive_format(&zip), Ok(ArchiveFormat::Zip));
        let sevenz_magic = [0x37u8, 0x7a, 0xbc, 0xaf, 0x27, 0x1c, 0, 0];
        assert_eq!(
            detect_archive_format(&sevenz_magic),
            Ok(ArchiveFormat::SevenZ)
        );
        // 扩展名是 `.zip` 但内容不是 ⇒ 按内容判，拒。
        assert!(detect_archive_format(b"not an archive").is_err());
    }

    #[test]
    fn archive_extraction_flattens_a_single_top_level_folder() {
        let root = tmp_root("archive");
        let bytes = zip_bytes(&[("pkg-v1/bin/engine.exe", "MZ"), ("pkg-v1/models/a.bin", "x")]);
        let archive = root.join("pkg.zip");
        fs::write(&archive, &bytes).unwrap();
        let staging = root.join("staging");
        // Bug 9：解压入口现在吃**磁盘路径**（流式），不再把整包读进内存。
        extract_archive(&archive, ArchiveFormat::Zip, &staging).unwrap();
        let flat = flatten_single_top_dir(&staging);
        assert_eq!(flat, staging.join("pkg-v1"));
        assert!(flat.join("bin").join("engine.exe").is_file());
        // 有多个子目录（或带散文件）时不摊平 —— 摊平会丢东西。
        fs::write(staging.join("readme.txt"), "x").unwrap();
        assert_eq!(flatten_single_top_dir(&staging), staging);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_dependency_kinds_are_rejected_before_any_io() {
        let root = tmp_root("depkind");
        let deps = vec![PluginDependency {
            kind: "tar".into(),
            url: "https://e.com/x.tar".into(),
            ..Default::default()
        }];
        let err = install_dependencies(&root, "demo", &deps, &downloads_dir(&root))
            .expect_err("未知类型应拒");
        assert!(err.contains("不认识的依赖类型"), "{err}");
        // 依赖为空 ⇒ 直接成功（不发起任何下载，也不改全局安装状态）。
        assert!(install_dependencies(&root, "demo", &[], &downloads_dir(&root)).is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    /// CMD-023（P0-3）：npm 包名 / 版本是 `npm install` 的位置参数，先按 npm 规则卡住。
    #[test]
    fn npm_package_and_version_are_validated_before_running_npm() {
        for ok in ["left-pad", "lodash.get", "@scope/pkg", "a_b", "x1"] {
            assert!(is_safe_npm_package(ok), "应当放行：{ok}");
        }
        for bad in [
            "--registry=http://evil", // 选项注入
            "-g",                     // 短选项
            "OnlyUpper",              // npm 只接受小写
            "a b",                    // 空格
            "a/b",                    // 没 scope 的斜杠
            "@scope",                 // 有 scope 没名字
            "@scope/",                // 名字为空
            ".hidden",                // 不能以 . 开头
            "_private",               // 不能以 _ 开头
            "pkg\u{0}x",              // NUL
            "路径",                    // 非 ASCII
            "",                       // 空
        ] {
            assert!(!is_safe_npm_package(bad), "应当拒绝：{bad:?}");
        }
        // 长度上限 214（npm 官方规则）。
        assert!(is_safe_npm_package(&"a".repeat(214)));
        assert!(!is_safe_npm_package(&"a".repeat(215)));

        // 版本 / dist-tag：只留 `[A-Za-z0-9._+-]`（空格与 `:` 是位置参数的另一条裂缝）。
        for ok in ["1.2.3", "2.0.0-beta.1", "latest", "next", "1.0.0+build.7"] {
            assert!(is_safe_npm_version(ok), "应当放行：{ok}");
        }
        for bad in [
            "",
            "--force",
            "--eval",
            "git+ssh://e/x",
            "file:../x",
            "foo & calc",
            "1.0.0; rm -rf /",
            "1 2",
            "a\nb",
            "^1.0.0",
            ">=1 <2",
        ] {
            assert!(!is_safe_npm_version(bad), "应当拒绝：{bad:?}");
        }

        // 依赖条目走同一条校验：注入式包名在任何 IO 之前就被拒。
        let root = tmp_root("npm-spec");
        let evil = vec![PluginDependency {
            kind: "npm".into(),
            package: "--registry=http://evil.example".into(),
            ..Default::default()
        }];
        let err = install_dependencies(&root, "demo", &evil, &downloads_dir(&root))
            .expect_err("注入式包名必须被拒");
        assert!(err.contains("npm 包名不合法"), "{err}");
        // 版本里塞 shell / 协议字符同样被拒。
        let evil_version = vec![PluginDependency {
            kind: "npm".into(),
            package: "left-pad".into(),
            version: "git+ssh://e/x".into(),
            ..Default::default()
        }];
        let err = install_dependencies(&root, "demo", &evil_version, &downloads_dir(&root))
            .expect_err("非法版本号必须被拒");
        assert!(err.contains("npm 版本号不合法"), "{err}");
        let _ = fs::remove_dir_all(&root);
    }

    /// 安装 npm 依赖的命令行必须带 `--ignore-scripts` 与 `--`（位置参数分界）。
    #[test]
    fn npm_install_command_disables_lifecycle_scripts() {
        let source = include_str!("install.rs");
        let body = source
            .split("fn install_npm_dependency")
            .nth(1)
            .expect("函数体存在")
            .split("fn uninstall")
            .next()
            .unwrap();
        for needle in ["--ignore-scripts", "\"--\"", "--prefix"] {
            assert!(body.contains(needle), "npm 命令缺了 {needle}");
        }
    }

