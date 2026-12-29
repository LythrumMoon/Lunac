//! 构建脚本（2026-11-27，CMD-057）：把 `WebView2Loader.dll` 补到产物目录旁。
//!
//! 背景：`webview2-com-sys`（`webview2-com` 的底层）在 Windows 上是**静态导入**
//! `WebView2Loader.dll` 的，但它的 build script 只把 DLL 解到自己的
//! `target/<profile>/build/webview2-com-sys-<hash>/out/<arch>/` 里，不会放到
//! `target/<profile>/`。于是：
//!   1. Dart 侧从 `<profile>` 目录加载 `lunac_core.dll` 时找不到这个依赖；
//!   2. `cargo test` 生成的 `target/<profile>/deps/lunac_core-<hash>.exe` 直接跑会以
//!      `0xC0000135`（STATUS_DLL_NOT_FOUND）退出，连 `--list` 都起不来。
//!
//! 这个脚本在**本 crate 编译之前**运行，此时依赖（含 `webview2-com-sys`）的 build
//! script 产物已经就位，所以直接把它复制到两个位置即可，不引入任何额外依赖。
//!
//! 另一件事（阶段 1 · 域 A · 切片 A2）：`src/pet/host.html` 已拆成「HTML 壳 +
//! `src/pet/parts/*` 分片」，这里在编译期按占位符 `/* @LUNAC_PART:<文件名> */`
//! 原样拼接成 `OUT_DIR/host.html`，供 `src/pet.rs` 的 `HOST_HTML` 用
//! `include_str!(concat!(env!("OUT_DIR"), "/host.html"))` 引入。拼接不做任何加工，
//! 产物与拆分前的单文件逐字节一致。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    // 标准 Cargo 协议：本文件自身变化时重跑（它不在 `src/` 下，Cargo 不会自动跟踪）。
    println!("cargo:rerun-if-changed=build.rs");

    // A2：桌宠 host 页面拼接。放在最前面，非 Windows 目标也要产出来（那里没有 DLL 要做）。
    splice_host_html();

    // 只有 Windows 目标才有这个 DLL；其余平台什么都不做。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // `webview2-com-sys` 的目录名用的是 MSVC 口径的架构名。
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => return,
    };

    let out_dir = match std::env::var("OUT_DIR") {
        Ok(v) => v,
        Err(_) => return,
    };
    // OUT_DIR = target/<profile>/build/lunac_core-<hash>/out
    // -> ancestors: [0]=out, [1]=lunac_core-<hash>, [2]=build, [3]=target/<profile>
    let profile_dir: PathBuf = match Path::new(&out_dir).ancestors().nth(3) {
        Some(p) => p.to_path_buf(),
        None => return,
    };

    let src = match find_loader(&profile_dir.join("build"), arch) {
        Some(p) => p,
        None => return,
    };

    // 两个落点：
    //   · `<profile>/WebView2Loader.dll`       —— 与 `lunac_core.dll` 同级（Dart FFI 加载路径）；
    //   · `<profile>/deps/WebView2Loader.dll`  —— 与 `lunac_core-<hash>.exe` 测试二进制同级。
    for dst in [
        profile_dir.join("WebView2Loader.dll"),
        profile_dir.join("deps").join("WebView2Loader.dll"),
    ] {
        sync_one(&src, &dst);
    }

    // 源 DLL 变了（换 webview2-com 版本 / 重装依赖）就重跑本脚本。
    println!("cargo:rerun-if-changed={}", src.display());
}

/// 在 `<profile>/build/` 里找 `webview2-com-sys-*\/out\/<arch>/WebView2Loader.dll`。
/// 多个命中时取**最近修改**的那个（旧的 build 目录不会立刻被 Cargo 清掉）。
fn find_loader(build_dir: &Path, arch: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(build_dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("webview2-com-sys-") {
            continue;
        }
        let dll = entry.path().join("out").join(arch).join("WebView2Loader.dll");
        if !dll.is_file() {
            continue;
        }
        // 用 DLL 自身的修改时间；个别文件系统读不到就退回目录的时间。
        let mtime = file_mtime(&dll)
            .or_else(|| entry.metadata().and_then(|m| m.modified()).ok())
            .unwrap_or(UNIX_EPOCH);
        if best.as_ref().is_none_or(|(best_time, _)| mtime > *best_time) {
            best = Some((mtime, dll));
        }
    }

    best.map(|(_, p)| p)
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// 复制一次；目标已存在且长度与内容都相同就跳过（避免每次构建都重写，也不碰被锁定的文件）。
fn sync_one(src: &Path, dst: &Path) {
    if is_identical(src, dst) {
        return;
    }
    if let Some(parent) = dst.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            println!(
                "cargo:warning=WebView2Loader.dll: 无法创建目录 {}: {}",
                parent.display(),
                e
            );
            return;
        }
    }
    match std::fs::copy(src, dst) {
        Ok(_) => {}
        Err(e) => {
            // 目标已存在（例如正被另一个测试进程占用）时不算致命：能跑就继续跑，
            // 但不能静默 —— 用 cargo:warning 让人看得见。
            if dst.exists() {
                println!(
                    "cargo:warning=WebView2Loader.dll 已存在于 {}，本次未能覆盖: {}",
                    dst.display(),
                    e
                );
            } else {
                println!(
                    "cargo:warning=WebView2Loader.dll 复制失败 {} -> {}: {}",
                    src.display(),
                    dst.display(),
                    e
                );
            }
        }
    }
}

/// 长度相同且逐字节相同才算一致（长度先比，避免大文件白读）。
fn is_identical(a: &Path, b: &Path) -> bool {
    let (ma, mb) = match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) => (ma, mb),
        _ => return false,
    };
    if !ma.is_file() || !mb.is_file() || ma.len() != mb.len() {
        return false;
    }
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(da), Ok(db)) => da == db,
        _ => false,
    }
}

/// A2：把 `src/pet/host.html`（HTML 壳）里的占位符 `/* @LUNAC_PART:<文件名> */`
/// 逐个替换成 `src/pet/parts/<文件名>` 的原文，写到 `OUT_DIR/host.html`。
///
/// 纯拼接：不改一个字节，占位符之外的壳文本原样保留，所以产物与拆分前逐字节一致。
/// 壳或任一分片变了都要重跑本脚本（`rerun-if-changed`），否则改分片不会触发重编。
fn splice_host_html() {
    let manifest = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR 未设置"),
    );
    let pet_dir = manifest.join("src").join("pet");
    let shell_path = pet_dir.join("host.html");
    println!("cargo:rerun-if-changed={}", shell_path.display());

    let shell = std::fs::read_to_string(&shell_path)
        .unwrap_or_else(|e| panic!("读取 {} 失败: {}", shell_path.display(), e));
    let parts_dir = pet_dir.join("parts");

    const OPEN: &str = "/* @LUNAC_PART:";
    let mut out = String::with_capacity(shell.len());
    let mut rest = shell.as_str();
    while let Some(i) = rest.find(OPEN) {
        out.push_str(&rest[..i]);
        let after = &rest[i + OPEN.len()..];
        let end = after
            .find("*/")
            .unwrap_or_else(|| panic!("{} 里的占位符没有闭合的 `*/`", shell_path.display()));
        let name = after[..end].trim();
        let part_path = parts_dir.join(name);
        println!("cargo:rerun-if-changed={}", part_path.display());
        let part = std::fs::read_to_string(&part_path)
            .unwrap_or_else(|e| panic!("读取分片 {} 失败: {}", part_path.display(), e));
        out.push_str(&part);
        rest = &after[end + 2..];
    }
    out.push_str(rest);

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR 未设置"));
    let dst = out_dir.join("host.html");
    // 内容没变就不重写：避免每次构建刷新 mtime、连带 `include_str!` 的下游重编。
    if std::fs::read_to_string(&dst).ok().as_deref() == Some(out.as_str()) {
        return;
    }
    std::fs::write(&dst, out.as_bytes())
        .unwrap_or_else(|e| panic!("写入 {} 失败: {}", dst.display(), e));
}
