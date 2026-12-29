//! 安装管线：落盘、重装备份、依赖（file / archive / npm）安装。

use super::*;

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;

/// 在解压出来的目录里找清单：包根或唯一的一层子目录（GitHub 的 zip 会给一个顶层目录）。
pub(super) fn find_manifest(root: &Path) -> Result<PathBuf, String> {
    let direct = root.join(MANIFEST_FILE);
    if direct.is_file() {
        return Ok(direct);
    }
    let mut found: Option<PathBuf> = None;
    let entries = fs::read_dir(root).map_err(|e| format!("读目录失败：{e}"))?;
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            continue;
        }
        let cand = p.join(MANIFEST_FILE);
        if cand.is_file() {
            if found.is_some() {
                return Err(format!("包里有不止一份 {MANIFEST_FILE}，无法判断用哪份"));
            }
            found = Some(cand);
        }
    }
    found.ok_or_else(|| format!("包里没有 {MANIFEST_FILE}"))
}

// ── 安装 / 卸载 ──────────────────────────────────────────────────

/// 安装一份 zip 字节流，返回插件 id。同 id 视为重装 / 升级（失败回滚）。
#[cfg(test)]
pub fn install_from_bytes(bytes: &[u8], plugins_root: &Path) -> Result<String, String> {
    install_from_bytes_with_progress(bytes, plugins_root)
}

/// 同 `install_from_bytes`，额外把依赖安装的进度写进 `INSTALL_STATE`（界面轮询读取）。
pub fn install_from_bytes_with_progress(
    bytes: &[u8],
    plugins_root: &Path,
) -> Result<String, String> {
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(format!(
            "压缩包超过上限（{} MB）",
            MAX_ARCHIVE_BYTES / 1024 / 1024
        ));
    }
    fs::create_dir_all(plugins_root).map_err(|e| format!("建插件目录失败：{e}"))?;
    let stamp = nonce();
    let staging = plugins_root.join(format!(".staging-{stamp}"));
    let _ = fs::remove_dir_all(&staging);

    // 第一步：解压 + 校验 + 依赖。**这一步还没碰过任何已装插件**，失败只需清 staging。
    let prepared = (|| -> Result<(PluginManifest, PathBuf), String> {
        extract_zip(
            std::io::Cursor::new(bytes),
            &staging,
            MAX_TOTAL_BYTES,
            MAX_ENTRIES,
        )?;
        let manifest_path = find_manifest(&staging)?;
        let text = fs::read_to_string(&manifest_path).map_err(|e| format!("读清单失败：{e}"))?;
        let manifest = parse_manifest(&text)?;
        let plugin_root = manifest_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| staging.clone());
        let entry_path = safe_join(&plugin_root, &manifest.entry)
            .ok_or_else(|| format!("entry 越界：{}", manifest.entry))?;
        if !entry_path.is_file() {
            return Err(format!("清单里写的入口不存在：{}", manifest.entry));
        }
        install_dependencies(
            &plugin_root,
            &manifest.id,
            &manifest.dependencies,
            &downloads_dir(plugins_root),
        )?;
        Ok((manifest, plugin_root))
    })();
    let (manifest, plugin_root) = match prepared {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };

    // 第二步：旧版本挪去备份 → 新目录改名进正式位置 → 成功才删备份。
    let target = plugins_root.join(&manifest.id);
    let backup = plugins_root.join(format!(".old-{stamp}"));
    let had_old = target.exists();
    if had_old {
        let _ = fs::remove_dir_all(&backup);
        if let Err(e) = fs::rename(&target, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("备份旧版本失败（未改动已装插件）：{e}"));
        }
    }
    let inner = plugins_root.join(format!(".staging-{stamp}-inner"));
    let placed = (|| -> Result<(), String> {
        if plugin_root == staging {
            fs::rename(&staging, &target).map_err(|e| format!("落盘失败：{e}"))?;
        } else {
            fs::rename(&plugin_root, &inner).map_err(|e| format!("落盘失败：{e}"))?;
            let _ = fs::remove_dir_all(&staging);
            fs::rename(&inner, &target).map_err(|e| format!("落盘失败：{e}"))?;
        }
        Ok(())
    })();
    if let Err(e) = placed {
        let _ = fs::remove_dir_all(&staging);
        let _ = fs::remove_dir_all(&inner);
        if had_old {
            let _ = fs::rename(&backup, &target);
        }
        return Err(e);
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(manifest.id)
}

/// 时间戳 + 进程号：同一毫秒内重复安装也不会撞名。
pub(super) fn nonce() -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{stamp}-{}", std::process::id())
}

/// 逐条装依赖（落点在插件目录内）。任一条失败 = 整次安装失败。
///
/// 顺序执行、不并发：依赖条数是个位数，并发带来的收益抵不过「并发失败时哪一半落了盘」的复杂度。
/// 进度写进 `INSTALL_STATE`（界面按 `kind = "deps"` + `index / count` 显示「第 2/3 条」）。
pub(super) fn install_dependencies(
    plugin_dir: &Path,
    plugin_id: &str,
    deps: &[PluginDependency],
    downloads: &Path,
) -> Result<(), String> {
    if deps.is_empty() {
        return Ok(());
    }
    // 每次安装开始时清掉中止标志：否则上一次的「取消」会立刻把这次也掐掉
    CANCEL_DEP_INSTALL.store(false, Ordering::Relaxed);
    if deps.len() > MAX_DEP_ENTRIES {
        return Err(format!("依赖条目过多（{} 条）", deps.len()));
    }
    for (i, d) in deps.iter().enumerate() {
        let what = if d.kind_or_file() == "npm" {
            let pkg = if d.package.trim().is_empty() {
                d.url.trim()
            } else {
                d.package.trim()
            };
            format!("npm:{pkg}")
        } else {
            d.url.clone()
        };
        // 清单在 `parse_manifest` 已校验过一次；这里再校验一次是**双保险** ——
        // 本函数也可能被「只补依赖」的入口直接调用。
        validate_dependency(d).map_err(|e| format!("第 {} 条依赖（{what}）非法：{e}", i + 1))?;
        begin_install_state("deps", plugin_id, &d.url, i + 1, deps.len());
        let r = match d.kind_or_file() {
            "npm" => install_npm_dependency(plugin_dir, d),
            "archive" => install_archive_dependency(plugin_dir, d, downloads),
            _ => install_file_dependency(plugin_dir, d, downloads),
        };
        if let Err(e) = r {
            finish_install_state();
            return Err(format!("第 {} 条依赖（{what}）安装失败：{e}", i + 1));
        }
    }
    finish_install_state();
    Ok(())
}

/// 由插件安装目录反推 Lunac 安装根（`<root>`）—— 镜像配置、插件状态与下载缓存都在根下。
///
/// 当前布局是 `<root>/extensions/market`，需要上溯两层；v1 旧布局 `<root>/Modules`
/// 与单测里的临时目录只上溯一层。
pub fn exe_root_of(plugins_root: &Path) -> PathBuf {
    let is_market = plugins_root
        .file_name()
        .map(|name| name.eq_ignore_ascii_case("market"))
        .unwrap_or(false);
    if is_market {
        if let Some(extensions) = plugins_root.parent() {
            let is_extensions = extensions
                .file_name()
                .map(|name| name.eq_ignore_ascii_case("extensions"))
                .unwrap_or(false);
            if is_extensions {
                if let Some(root) = extensions.parent() {
                    return root.to_path_buf();
                }
            }
        }
    }
    plugins_root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| plugins_root.to_path_buf())
}

/// 当前生效的 GitHub 加速前缀（内置 + 用户配置，受 `builtinPrefixes` 开关控制）。
pub(super) fn active_prefixes(plugins_root: &Path) -> Vec<String> {
    github_prefixes(&exe_root_of(plugins_root))
}

/// 由下载缓存目录（`<root>/cache/downloads`）反推安装根。
///
/// 依赖安装函数只拿得到 `downloads`，但镜像配置在 `<root>/config/plugins/` 下，
/// 不能拿 `cache/downloads` 的父目录当安装根。
pub(super) fn install_root_from_downloads(downloads: &Path) -> PathBuf {
    let is_downloads = downloads
        .file_name()
        .map(|name| name.eq_ignore_ascii_case("downloads"))
        .unwrap_or(false);
    if is_downloads {
        if let Some(cache) = downloads.parent() {
            let is_cache = cache
                .file_name()
                .map(|name| name.eq_ignore_ascii_case("cache"))
                .unwrap_or(false);
            if is_cache {
                if let Some(root) = cache.parent() {
                    return root.to_path_buf();
                }
            }
        }
    }
    exe_root_of(downloads)
}

/// 同 [`active_prefixes`]，但入参直接是 exe 根（工具链模块用）。
pub fn github_prefixes(root: &Path) -> Vec<String> {
    let cfg = get_registry_config(root);
    let mut out = cfg.mirror_prefixes.clone();
    if cfg.builtin_prefixes {
        out.extend(BUILTIN_GH_PREFIXES.iter().map(|p| p.to_string()));
    }
    out
}

/// `file` 形态：下载一个文件到插件目录内（只 https / 体积上限 / 落点必须留在目录内 / sha256）。
pub(super) fn install_file_dependency(
    plugin_dir: &Path,
    d: &PluginDependency,
    downloads: &Path,
) -> Result<(), String> {
    let dest =
        safe_join(plugin_dir, &d.dest).ok_or_else(|| format!("dest 越界，已拒绝：{}", d.dest))?;
    if d.sha256.trim().is_empty() {
        crate::log::warn(format!(
            "依赖 {} 没有 sha256，已按「只校验 https」安装 —— 作者最好补上校验和",
            d.url
        ));
    }
    // 主地址 + 作者镜像 + 自动 GitHub 回退；走镜像时 `require_sha_for_mirror` 会强制 sha256。
    let prefixes = github_prefixes(&install_root_from_downloads(downloads));
    let urls = candidate_urls(&d.url, &d.mirrors, &prefixes);
    if urls.is_empty() {
        return Err(format!("依赖没有可用的 https 地址：{}", d.url));
    }
    let mut last = String::from("下载失败");
    for url in &urls {
        require_sha_for_mirror(&d.url, url, &d.sha256)?;
        match download_file(downloads, url, &dest, &d.sha256) {
            Ok(()) => return Ok(()),
            Err(e) => last = format!("{url}：{e}"),
        }
    }
    Err(format!("依赖下载全部失败（{}）：{last}", urls.len()))
}

/// 压缩包的两种形态（按**魔数**识别，不看扩展名 —— 扩展名是作者随手写的，魔数是文件自己说的）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchiveFormat {
    Zip,
    SevenZ,
}

/// 按头部魔数判断压缩格式：`PK\x03\x04`（zip）/ `7z¼¯'`（7z）。
pub(super) fn detect_archive_format(bytes: &[u8]) -> Result<ArchiveFormat, String> {
    const ZIP_MAGIC: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
    const SEVENZ_MAGIC: [u8; 6] = [0x37, 0x7a, 0xbc, 0xaf, 0x27, 0x1c];
    if bytes.starts_with(&SEVENZ_MAGIC) {
        return Ok(ArchiveFormat::SevenZ);
    }
    if bytes.starts_with(&ZIP_MAGIC) {
        return Ok(ArchiveFormat::Zip);
    }
    Err("依赖压缩包既不是 zip 也不是 7z（按魔数判断）".into())
}

/// 同 [`detect_archive_format`]，但只读文件头 8 字节（流式安装依赖用）。
pub(super) fn detect_archive_format_file(path: &Path) -> Result<ArchiveFormat, String> {
    let mut head = [0u8; 8];
    let mut file = std::fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
    let n = file
        .read(&mut head)
        .map_err(|e| format!("读下载文件失败：{e}"))?;
    detect_archive_format(&head[..n])
}

/// `archive` 形态：下载压缩包 → 校验 sha256 → 解到插件目录内的 staging → 原子替换 `dest`。
pub(super) fn install_archive_dependency(
    plugin_dir: &Path,
    d: &PluginDependency,
    downloads: &Path,
) -> Result<(), String> {
    let dest =
        safe_join(plugin_dir, &d.dest).ok_or_else(|| format!("dest 越界，已拒绝：{}", d.dest))?;
    let want = d.sha256.trim();
    let prefixes = github_prefixes(&install_root_from_downloads(downloads));
    let urls = candidate_urls(&d.url, &d.mirrors, &prefixes);
    if urls.is_empty() {
        return Err(format!("依赖没有可用的 https 地址：{}", d.url));
    }
    // 逐个候选下载：镜像必须过 sha256（`require_sha_for_mirror`）。
    // **缓存优先**：`download_to_cache` 命中 `<cache>/downloads` 时完全不发请求。
    let mut last = String::from("下载失败");
    let mut archive: Option<PathBuf> = None;
    for url in &urls {
        require_sha_for_mirror(&d.url, url, want)?;
        match download_to_cache(downloads, url, MAX_DEP_BYTES, want) {
            Ok(path) => {
                archive = Some(path);
                break;
            }
            Err(e) => last = format!("{url}：{e}"),
        }
    }
    let Some(archive) = archive else {
        return Err(format!("依赖压缩包下载全部失败（{}）：{last}", urls.len()));
    };
    // Bug 9：直接从磁盘流式解压 —— 依赖上限 4 GiB，`fs::read` 会把它整块塞进内存。
    let format = match detect_archive_format_file(&archive) {
        Ok(f) => f,
        Err(e) => return Err(e),
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_millis())
        .unwrap_or(0);
    let staging = plugin_dir.join(format!(".dep-staging-{stamp}"));
    let _ = fs::remove_dir_all(&staging);
    mutate_state(|s| s.phase = "extract".into());

    if let Err(e) = extract_archive(&archive, format, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    // 解压成功后**不删缓存**：安装失败 / 重试 / 回滚时可直接复用，不必重下 4 GiB。

    // 上游常把整棵树包在一个顶层目录里（PaddleOCR 的 `.7z` 就是 `PaddleOCR-json_v1.4.1/`）。
    // 只有「唯一一个子目录、包里没有别的文件」时才把它摊平。
    let root = flatten_single_top_dir(&staging);

    // 原子替换 dest：旧的先改名成备份，新的搬进去，成功才删备份、失败搬回来。
    let backup = plugin_dir.join(format!(".dep-old-{stamp}"));
    let had_old = dest.exists();
    if had_old {
        let _ = fs::remove_dir_all(&backup);
        if let Err(e) = fs::rename(&dest, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!("备份旧依赖失败（未改动已装内容）：{e}"));
        }
    }
    if let Some(parent) = dest.parent() {
        if let Err(e) = fs::create_dir_all(parent) {
            let _ = fs::remove_dir_all(&staging);
            if had_old {
                let _ = fs::rename(&backup, &dest);
            }
            return Err(format!("建依赖目录失败：{e}"));
        }
    }
    if let Err(e) = fs::rename(&root, &dest) {
        let _ = fs::remove_dir_all(&staging);
        if had_old {
            let _ = fs::rename(&backup, &dest);
        }
        return Err(format!("落盘依赖失败：{e}"));
    }
    let _ = fs::remove_dir_all(&staging);
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// 把压缩包解到 `staging`（建目录 + 按格式分派）。**流式**：zip 走 `BufReader`，
/// 7z 由 sevenz-rust 自己按需读，都不把整包读进内存。
pub(super) fn extract_archive(path: &Path, format: ArchiveFormat, staging: &Path) -> Result<(), String> {
    fs::create_dir_all(staging).map_err(|e| format!("建解压目录失败：{e}"))?;
    match format {
        ArchiveFormat::Zip => {
            let file = fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
            extract_zip(
                std::io::BufReader::new(file),
                staging,
                MAX_DEP_EXTRACT_BYTES,
                MAX_DEP_EXTRACT_ENTRIES,
            )
        }
        ArchiveFormat::SevenZ => extract_sevenz_file(path, staging),
    }
}

/// 若 `root` 下**只有唯一一个子目录、且没有任何文件**，返回那个子目录；否则返回 `root`。
pub(super) fn flatten_single_top_dir(root: &Path) -> PathBuf {
    let Ok(entries) = fs::read_dir(root) else {
        return root.to_path_buf();
    };
    let mut only_dir: Option<PathBuf> = None;
    for e in entries.flatten() {
        let p = e.path();
        if !p.is_dir() {
            return root.to_path_buf();
        }
        if only_dir.is_some() {
            return root.to_path_buf();
        }
        only_dir = Some(p);
    }
    only_dir.unwrap_or_else(|| root.to_path_buf())
}

/// 解 7z 到 `staging`，**逐条校验落点 + 累计解压量 + 条目数**。
///
/// 用 `decompress_with_extract_fn` 而不是 `decompress_file`：后者把 `dest.join(entry.name())`
/// 直接交给默认 extract_fn，`..\..\evil` 会被写到 dest 外面去。这里每条都过 `safe_join`。
pub(super) fn extract_sevenz_file(path: &Path, staging: &Path) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("读下载文件失败：{e}"))?;
    let mut reader = std::io::BufReader::new(file);
    extract_sevenz(&mut reader, staging)
}

pub(super) fn extract_sevenz<R: Read + std::io::Seek>(source: R, staging: &Path) -> Result<(), String> {
    let mut written: u64 = 0;
    let mut count: usize = 0;
    let result = sevenz_rust::decompress_with_extract_fn(
        source,
        staging,
        |entry, reader, _dest| {
            count += 1;
            if count > MAX_DEP_EXTRACT_ENTRIES {
                return Err(sevenz_rust::Error::other(format!(
                    "压缩包内条目过多（超过 {MAX_DEP_EXTRACT_ENTRIES} 个）"
                )));
            }
            // **用 entry.name() 自己拼**，不用 sevenz-rust 预拼好的 _dest（那个没校验过）
            let Some(path) = safe_join(staging, entry.name()) else {
                return Err(sevenz_rust::Error::other(format!(
                    "压缩包内含越界路径，已拒绝安装：{}",
                    entry.name()
                )));
            };
            if entry.is_directory() {
                fs::create_dir_all(&path).map_err(sevenz_rust::Error::io)?;
                return Ok(true);
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(sevenz_rust::Error::io)?;
            }
            let mut out = fs::File::create(&path).map_err(sevenz_rust::Error::io)?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = reader.read(&mut buf).map_err(sevenz_rust::Error::io)?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > MAX_DEP_EXTRACT_BYTES {
                    return Err(sevenz_rust::Error::other(format!(
                        "解压后体积超过上限（{} MB），已拒绝安装",
                        MAX_DEP_EXTRACT_BYTES / 1024 / 1024
                    )));
                }
                out.write_all(&buf[..n]).map_err(sevenz_rust::Error::io)?;
            }
            Ok(true)
        },
    );
    result.map_err(|e| format!("7z 解压失败：{e}"))
}

/// `npm install --prefix <插件目录> <包名>@<版本>`（`npm` 形态）。
///
/// **依赖用户机器上有 Node.js**。找不到 npm 时**如实报错**（不静默跳过：那样插件会在运行到
/// 一半时才炸）。这是「AI 开发的插件可以用别的框架 / 语言」的一条现实路径：插件作者用
/// npm 生态的库，宿主负责把它装进插件目录。
pub(super) fn install_npm_dependency(plugin_dir: &Path, d: &PluginDependency) -> Result<(), String> {
    let pkg = if d.package.trim().is_empty() {
        d.url.trim()
    } else {
        d.package.trim()
    };
    // P0-3：再校验一次（本函数也可能被「只补依赖」的入口直接调到）。
    if !is_safe_npm_package(pkg) {
        return Err(format!("npm 包名不合法，已拒绝安装：{pkg}"));
    }
    if !d.version.trim().is_empty() && !is_safe_npm_version(&d.version) {
        return Err(format!("npm 版本号不合法，已拒绝安装：{}", d.version));
    }
    let spec = if d.version.trim().is_empty() {
        pkg.to_string()
    } else {
        format!("{pkg}@{}", d.version.trim())
    };
    // npm 在「没有 package.json 的目录」里装包会先试图往上找项目根，可能装错地方。
    // 先补一份最小 package.json，把落点钉死在这个插件目录里。
    let pkg_json = plugin_dir.join("package.json");
    if !pkg_json.is_file() {
        let name = plugin_dir
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "plugin".into());
        // 目录名可能带大写 / 空格（插件 id 之外的来源），package.json 的 name 不接受 ⇒ 归一。
        let name: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
            .collect();
        let text = format!(
            "{{\n  \"name\": \"lunac-plugin-{name}\",\n  \"private\": true,\n  \"version\": \"0.0.0\"\n}}\n"
        );
        fs::write(&pkg_json, text).map_err(|e| format!("写 package.json 失败：{e}"))?;
    }
    // Windows 下 `npm` 实际是 `npm.cmd`，而 `Command` 走 CreateProcess、**不会**按 PATHEXT 补后缀
    let npm = if cfg!(windows) { "npm.cmd" } else { "npm" };
    let mut cmd = Command::new(npm);
    cmd.arg("install")
        // P0-3：依赖的 postinstall 脚本 = 无提示的任意代码执行（包来自清单，不是用户手写）。
        .arg("--ignore-scripts")
        .arg("--no-audit")
        .arg("--no-fund")
        .arg("--prefix")
        .arg(plugin_dir)
        // `--` 之后一律当位置参数：即便前一道包名校验被绕过，`-` 开头也进不了 npm 的选项位。
        .arg("--")
        .arg(&spec)
        .current_dir(plugin_dir);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "未找到 npm —— npm 依赖需要先安装 Node.js（nodejs.org）".to_string()
        } else {
            format!("启动 npm 失败：{e}")
        }
    })?;
    if !out.status.success() {
        let tail: String = String::from_utf8_lossy(&out.stderr)
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "npm 退出码 {}：{tail}",
            out.status.code().unwrap_or(-1)
        ));
    }
    Ok(())
}

