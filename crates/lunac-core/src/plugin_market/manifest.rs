//! 清单 / 索引解析与细项校验（ui / dev / sidecar / 依赖），以及 zip 解压。

use super::*;

use std::fs;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

/// 解析并逐条校验市场索引。坏条目只丢自己（一条写错的 URL 不该让整个市场变空）。
pub fn parse_index(text: &str) -> Result<Vec<PluginIndexEntry>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let raw: Vec<PluginIndexEntry> =
        serde_json::from_str(text).map_err(|e| format!("插件索引不是合法 JSON：{e}"))?;
    let mut out: Vec<PluginIndexEntry> = Vec::new();
    for e in raw {
        if !is_safe_id(&e.id) {
            eprintln!("[lunac-market] 索引里有一条 id 非法，已跳过：{}", e.id);
            continue;
        }
        // Bug 17：索引地址与镜像都过 `validate_public_https_url`（不是只判前缀 ——
        // `https://127.0.0.1/…` / `https://localhost./…` 都能骗过 `starts_with`）。
        if let Err(reason) = validate_public_https_url(&e.url) {
            eprintln!("[lunac-market] 索引里的 {} 地址不合法，已跳过：{reason}", e.id);
            continue;
        }
        let mut bad_mirror = false;
        for mirror in &e.mirrors {
            if validate_public_https_url(mirror).is_err() {
                eprintln!("[lunac-market] 索引里的 {} 有非法镜像地址，已跳过", e.id);
                bad_mirror = true;
                break;
            }
        }
        if bad_mirror {
            continue;
        }
        if e.name.trim().is_empty() {
            eprintln!("[lunac-market] 索引里的 {} 没有名字，已跳过", e.id);
            continue;
        }
        if !e.sha256.trim().is_empty() && !is_sha256_hex(&e.sha256) {
            eprintln!(
                "[lunac-market] 索引里的 {} 的 sha256 不是 64 位十六进制，已跳过",
                e.id
            );
            continue;
        }
        if out.iter().any(|o| o.id == e.id) {
            eprintln!("[lunac-market] 索引里的 {} 重复，保留先出现的那条", e.id);
            continue;
        }
        out.push(e);
        if out.len() >= MAX_INDEX_ENTRIES {
            eprintln!("[lunac-market] 索引超过 {MAX_INDEX_ENTRIES} 条，其余已忽略");
            break;
        }
    }
    Ok(out)
}

/// 解析并校验清单：不通过就一个字段都不落盘（调用方据此拒绝整包）。
pub fn parse_manifest(text: &str) -> Result<PluginManifest, String> {
    let text = text.trim_start_matches('\u{feff}');
    let m: PluginManifest =
        serde_json::from_str(text).map_err(|e| format!("插件清单不是合法 JSON：{e}"))?;
    if !is_safe_id(&m.id) {
        return Err(format!(
            "插件 id 非法（只允许小写字母/数字/-/_/.，且不能以 . 开头）：{}",
            m.id
        ));
    }
    validate_entry(&m.entry, manifest_abi(&m))?;
    if m.dependencies.len() > MAX_DEP_ENTRIES {
        return Err(format!(
            "依赖条目过多（{} 条，上限 {MAX_DEP_ENTRIES}）",
            m.dependencies.len()
        ));
    }
    for d in &m.dependencies {
        validate_dependency(d)?;
    }
    validate_v2(&m)?;
    if m.permissions.len() > MAX_PERMISSIONS {
        return Err(format!(
            "声明的能力过多（{} 条，上限 {MAX_PERMISSIONS}）",
            m.permissions.len()
        ));
    }
    if let Some(spec) = &m.sidecar {
        validate_sidecar(spec, &m.permissions)?;
    }
    if let Some(dev) = &m.dev {
        validate_dev(dev)?;
    }
    Ok(m)
}

/// 校验 `dev` 段（轨道 H）：**能静态判定的一律拒绝整包**（与 sidecar 同口径）。
///
/// 判据逐条对应 `agent-templates/modules/README.md` §开发工具链的表格：
/// 条数 / id / https / sha256 必填 / kind 枚举 / `dest`·`binDir` 必须在 `.toolchain\` 下 /
/// `build.command` 是包内路径或白名单裸命令 / args 有上限 / cwd 不得越界。
pub(super) fn validate_dev(dev: &DevSpec) -> Result<(), String> {
    if dev.toolchains.len() > MAX_DEV_PROFILES {
        return Err(format!(
            "dev.toolchains 过多（{} 条，上限 {MAX_DEV_PROFILES}）",
            dev.toolchains.len()
        ));
    }
    let mut seen: Vec<String> = Vec::new();
    for profile in &dev.toolchains {
        let id = profile.id.trim();
        if !is_safe_id(id) {
            return Err(format!(
                "dev.toolchains[].id 非法（合法字符同插件 id）：{id}"
            ));
        }
        if seen.iter().any(|item| item == id) {
            return Err(format!("dev.toolchains 里有重复的 id：{id}"));
        }
        seen.push(id.to_string());
        validate_public_https_url(&profile.url)?;
        if !is_sha256_hex(&profile.sha256) {
            return Err(format!(
                "工具链 {id} 缺少合法的 sha256（64 位十六进制；可执行代码没有哈希就不发）"
            ));
        }
        let kind = profile.kind.trim();
        if !matches!(kind, "" | "file" | "archive") {
            return Err(format!("工具链 {id} 的 kind 只支持 file / archive，收到：{kind}"));
        }
        check_under_toolchain(&profile.dest, &format!("工具链 {id} 的 dest"))?;
        let bin = profile.bin_dir.trim();
        if !bin.is_empty() {
            check_under_toolchain(bin, &format!("工具链 {id} 的 binDir"))?;
        }
    }
    if let Some(build) = &dev.build {
        let command = build.command.trim();
        if command.is_empty() {
            return Err("dev.build.command 不能为空".to_string());
        }
        let relative = command.contains('/') || command.contains('\\') || command.starts_with('.');
        if relative {
            if dev_relative(command).is_none() {
                return Err(format!("dev.build.command 必须是包内相对路径：{command}"));
            }
        } else if !DEV_BARE_COMMANDS.contains(&command) {
            return Err(format!(
                "dev.build.command 只允许包内相对路径或这些裸命令：{}（收到 {command}）",
                DEV_BARE_COMMANDS.join(" / ")
            ));
        }
        if build.args.len() > MAX_DEV_BUILD_ARGS {
            return Err(format!(
                "dev.build.args 过多（{} 条，上限 {MAX_DEV_BUILD_ARGS}）",
                build.args.len()
            ));
        }
        for arg in &build.args {
            if arg.chars().count() > MAX_DEV_ARG_CHARS {
                return Err(format!(
                    "dev.build.args 的某个参数过长（上限 {MAX_DEV_ARG_CHARS} 字符）"
                ));
            }
            if arg.contains('\0') {
                return Err("dev.build.args 含 NUL".to_string());
            }
        }
        // 包内相对路径（README 的示例写 `"cwd": "."` ⇒ 插件目录本身）。
        let cwd = build.cwd.trim();
        if !cwd.is_empty() && dev_relative(cwd).is_none() {
            return Err(format!("dev.build.cwd 必须在插件目录内（不得越界）：{cwd}"));
        }
    }
    Ok(())
}

/// `dest` / `binDir` 必须在 `.toolchain\` 下（README 的硬约束）。
///
/// 先过 `safe_join`（挡绝对路径 / `..` / 盘符），再要求路径是 `.toolchain` 的子路径；
/// 不能把 `.toolchain` 本身当成落点，因为安装过程会在该目录内建立 staging 和下载文件。
pub(super) fn check_under_toolchain(path: &str, what: &str) -> Result<(), String> {
    let text = path.trim();
    if text.is_empty() {
        return Err(format!("{what} 不能为空"));
    }
    if dev_relative(text).is_none() {
        return Err(format!("{what} 必须是插件目录内的相对路径：{text}"));
    }
    let normalized = text.replace('\\', "/");
    let normalized = normalized.trim_start_matches("./");
    let mut segments = normalized.split('/');
    let first = segments.next().unwrap_or("");
    if first != ".toolchain" || segments.next().is_none() {
        return Err(format!("{what} 必须在 .toolchain\\ 下：{text}"));
    }
    Ok(())
}

/// 校验 `sidecar` 段。**能静态判定的一律拒绝整包**（同清单其它字段的口径）。
///
/// 「禁止越界」复用 `safe_join`（与 `dependencies.dest`、`entry` 同判据）——
/// `command` / `cwd` 都只允许插件目录内的相对路径。
pub(super) fn validate_sidecar(spec: &SidecarSpec, permissions: &[String]) -> Result<(), String> {
    // 1) 必须与 process.spawn 同时出现（fail-closed：不声明能力的 sidecar 一律拒）
    if !permissions.iter().any(|p| p.trim() == "process.spawn") {
        return Err("声明了 sidecar 却缺少能力 process.spawn（两者必须同时出现）".into());
    }
    // 2) command：非空 + 插件目录内的相对路径
    let cmd = spec.command.trim();
    if cmd.is_empty() {
        return Err("sidecar 缺少 command（可执行文件路径）".into());
    }
    if safe_join(Path::new("."), cmd).is_none() {
        return Err(format!("sidecar.command 必须是插件目录内的相对路径：{cmd}"));
    }
    // 3) transport / protocol / restart 枚举
    let t = spec.transport.trim();
    if !matches!(t, "" | "stdio" | "http" | "both") {
        return Err(format!(
            "sidecar.transport 只支持 stdio / http / both，收到：{t}"
        ));
    }
    let p = spec.protocol.trim();
    if !matches!(p, "" | "ndjson") {
        return Err(format!("sidecar.protocol 只支持 ndjson，收到：{p}"));
    }
    let r = spec.restart.trim();
    if !matches!(r, "" | "never" | "on-failure") {
        return Err(format!(
            "sidecar.restart 只支持 never / on-failure，收到：{r}"
        ));
    }
    // 3.1) 就绪超时：只接受 1..=3600
    if spec.ready_timeout_sec == 0 || spec.ready_timeout_sec > MAX_SIDECAR_READY_TIMEOUT_SEC {
        return Err(format!(
            "sidecar.readyTimeoutSec 需在 1..={MAX_SIDECAR_READY_TIMEOUT_SEC} 秒之间，收到：{}",
            spec.ready_timeout_sec
        ));
    }
    // 3.2) 资源闸：0 = 不限制；非 0 必须在合理区间内
    if spec.memory_limit_mib != 0
        && !(MIN_SIDECAR_MEMORY_MIB..=MAX_SIDECAR_MEMORY_MIB).contains(&spec.memory_limit_mib)
    {
        return Err(format!(
            "sidecar.memoryLimitMiB 需为 0 或 {MIN_SIDECAR_MEMORY_MIB}..={MAX_SIDECAR_MEMORY_MIB}，收到：{}",
            spec.memory_limit_mib
        ));
    }
    if spec.process_limit > MAX_SIDECAR_PROCESS_LIMIT {
        return Err(format!(
            "sidecar.processLimit 需为 0..={MAX_SIDECAR_PROCESS_LIMIT}，收到：{}",
            spec.process_limit
        ));
    }
    // 4) cwd：不写 = 插件目录；写了就必须在插件目录内
    let cwd = spec.cwd.trim();
    if !cwd.is_empty() && safe_join(Path::new("."), cwd).is_none() {
        return Err(format!("sidecar.cwd 必须在插件目录内（不得越界）：{cwd}"));
    }
    // 5) env：只增不删，键值不许带 NUL
    if spec.env.len() > MAX_SIDECAR_ENV {
        return Err(format!(
            "sidecar.env 过多（{} 条，上限 {MAX_SIDECAR_ENV}）",
            spec.env.len()
        ));
    }
    for (k, v) in &spec.env {
        if k.trim().is_empty() || k.contains('\0') || v.contains('\0') {
            return Err(format!("sidecar.env 含非法键值：{k}"));
        }
    }
    // 6) sha256：写了就必须是 64 位十六进制
    let s = spec.sha256.trim();
    if !s.is_empty() && !is_sha256_hex(s) {
        return Err(format!("sidecar.sha256 必须是 64 位十六进制：{s}"));
    }
    // 7) 授权端口白名单
    if spec.allow_local_ports.len() > MAX_SIDECAR_ALLOW_PORTS {
        return Err(format!(
            "sidecar.allowLocalPorts 过多（{} 条，上限 {MAX_SIDECAR_ALLOW_PORTS}）",
            spec.allow_local_ports.len()
        ));
    }
    if spec.allow_local_ports.contains(&0) {
        return Err("sidecar.allowLocalPorts 不得含 0".into());
    }
    Ok(())
}

/// 按 id / 目录名定位已装插件目录（v1 `resolve_plugin_dir` 的同口径）。
///
/// 先看「目录名 == id」，再扫清单里的 `id` —— 目录名与清单 id 不一致时（手工拷贝 /
/// 旧版本）仍能定位，**但永远只在插件根目录内找**。
pub fn resolve_plugin_dir(root: &Path, key: &str) -> Option<PathBuf> {
    let key = key.trim();
    if !is_safe_id(key) {
        return None;
    }
    let exact = root.join(key);
    if exact.join(MANIFEST_FILE).is_file() {
        return Some(exact);
    }
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Ok(text) = fs::read_to_string(dir.join(MANIFEST_FILE)) else {
            continue;
        };
        if let Ok(m) = parse_manifest(&text) {
            if m.id.trim() == key {
                return Some(dir);
            }
        }
    }
    None
}

pub(super) fn validate_dependency(d: &PluginDependency) -> Result<(), String> {
    let kind = d.kind_or_file();
    if !matches!(kind, "file" | "archive" | "npm") {
        return Err(format!("不认识的依赖类型：{kind}"));
    }
    if kind != "npm" {
        if d.url.trim().is_empty() {
            return Err("依赖缺少 url".into());
        }
        validate_public_https_url(&d.url)?;
    } else {
        // P0-3：包名 / 版本会被当位置参数交给 npm，先按 npm 自己的命名规则卡住。
        let package = d.package.trim();
        if package.is_empty() && d.url.trim().is_empty() {
            return Err("npm 依赖缺少包名".into());
        }
        if !package.is_empty() && !is_safe_npm_package(package) {
            return Err(format!(
                "npm 包名不合法（只允许小写字母 / 数字 / - _ . ~，可带 @scope/）：{package}"
            ));
        }
        // Bug 17 后半：`package` 为空时 `url` 就是 npm 包名，必须过 `is_safe_npm_package`
        // （包名会被当位置参数交给 npm，`evil --registry=http://…` 这种值等于反指挥 npm）。
        if d.kind_or_file() == "npm" && d.package.trim().is_empty()
            && !is_safe_npm_package(d.url.trim()) {
                return Err(format!("npm 包名不合法，已拒绝安装：{}", d.url.trim()));
            }
        if !d.version.trim().is_empty() && !is_safe_npm_version(&d.version) {
            return Err(format!("npm 版本号不合法：{}", d.version));
        }
    }
    if !d.sha256.trim().is_empty() && !is_sha256_hex(&d.sha256) {
        return Err("依赖的 sha256 必须是 64 位十六进制".into());
    }
    if !d.dest.trim().is_empty() && safe_join(Path::new("."), &d.dest).is_none() {
        return Err(format!("依赖落点越界：{}", d.dest));
    }
    Ok(())
}

// ── zip 解压 ─────────────────────────────────────────────────────

/// 解压 zip 到 `dest`（`dest` 不存在会创建）。
pub fn extract_zip<R: Read + Seek>(
    reader: R,
    dest: &Path,
    max_total: u64,
    max_entries: usize,
) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(reader).map_err(|e| format!("不是合法的 zip：{e}"))?;
    if archive.len() > max_entries {
        return Err(format!(
            "包内条目过多（{} 个，上限 {max_entries}）",
            archive.len()
        ));
    }
    fs::create_dir_all(dest).map_err(|e| format!("建目录失败：{e}"))?;
    let mut written: u64 = 0;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| format!("读第 {i} 个条目失败：{e}"))?;
        if !file.is_file() && !file.is_dir() {
            continue;
        }
        let raw_name = file.name().to_string();
        let Some(path) = safe_join(dest, &raw_name) else {
            return Err(format!("包里含越界路径，已拒绝安装：{raw_name}"));
        };
        if file.is_dir() {
            fs::create_dir_all(&path).map_err(|e| format!("建目录失败：{e}"))?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("建目录失败：{e}"))?;
        }
        let mut out = fs::File::create(&path).map_err(|e| format!("写文件失败：{e}"))?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).map_err(|e| format!("解压失败：{e}"))?;
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > max_total {
                return Err(format!(
                    "解压后体积超过上限（{} MB），已拒绝安装",
                    max_total / 1024 / 1024
                ));
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("写文件失败：{e}"))?;
        }
    }
    Ok(())
}

