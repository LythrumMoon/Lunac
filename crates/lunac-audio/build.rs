//! Embed the Lunac Windows icon and VERSIONINFO into lunac-audio.exe.
//!
//! Uses GNU windres when it is available (PATH, WINDRES or the repo-local
//! mingw64 toolchain) and silently skips resource embedding otherwise, so
//! `cargo test` still works on machines without a Windows resource compiler.
//!
//! 中文显示名硬要求：任务管理器「名称」列读的是 VERSIONINFO 的
//! `FileDescription`。这里 `.rc` 以 UTF-8 写盘并显式传 `-c 65001`（windres 的
//! 输入代码页），`StringFileInfo` 块名写 `040904b0`、`Translation` 写
//! `0x409, 1200`（1200 = UTF-16 存储），windres 因此把 `Lunac 音频引擎` 按
//! Unicode 存进 PE，任务管理器绝不乱码。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const FILE_DESCRIPTION: &str = "Lunac 音频引擎";
const PRODUCT_NAME: &str = "Lunac";
const INTERNAL_NAME: &str = "lunac-audio";
const ORIGINAL_FILENAME: &str = "lunac-audio.exe";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    // `crates/lunac-audio` → 仓库根 → `app-electron/build/icon.ico`。
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest_dir.clone());
    let icon = repo_root.join("app-electron/build/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if !icon.is_file() {
        println!(
            "cargo:warning=lunac-audio: {} not found, skipping PE resources",
            icon.display()
        );
        return;
    }

    let Some(windres) = find_windres(&repo_root) else {
        println!("cargo:warning=lunac-audio: windres not found, skipping PE resources");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let rc_path = out_dir.join("lunac-audio-resource.rc");
    let res_path = out_dir.join("lunac-audio-resource.o");

    if let Err(error) = fs::write(&rc_path, resource_script(&icon, &version)) {
        println!("cargo:warning=lunac-audio: cannot write resource script: {error}");
        return;
    }

    let status = Command::new(&windres)
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&res_path)
        .arg("--output-format=coff")
        // UTF-8 输入代码页：`FILE_DESCRIPTION` 里的中文必须按 UTF-8 读，
        // 否则 windres 会按系统 ANSI 代码页解码成乱码。
        .arg("-c")
        .arg("65001")
        .status();
    match status {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        Ok(status) => {
            println!(
                "cargo:warning=lunac-audio: windres exited with {status}, skipping PE resources"
            );
        }
        Err(error) => {
            println!("cargo:warning=lunac-audio: windres failed to start: {error}");
        }
    }
}

fn find_windres(repo_root: &Path) -> Option<PathBuf> {
    if let Some(explicit) = env::var_os("WINDRES") {
        let candidate = PathBuf::from(explicit);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join("windres.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for relative in [
        "toolchains/mingw64/bin/windres.exe",
        "toolchains/mingw64/bin/x86_64-w64-mingw32-windres.exe",
        "mingw64/bin/windres.exe",
        "mingw64/bin/x86_64-w64-mingw32-windres.exe",
    ] {
        let candidate = repo_root.join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn resource_script(icon: &Path, version: &str) -> String {
    let [major, minor, patch, build] = version_tuple(version);
    let icon_path = icon.to_string_lossy().replace('\\', "/");
    format!(
        "1 ICON \"{icon_path}\"\n\
         1 VERSIONINFO\n\
         FILEVERSION {major},{minor},{patch},{build}\n\
         PRODUCTVERSION {major},{minor},{patch},{build}\n\
         FILEFLAGSMASK 0x3fL\n\
         FILEFLAGS 0x0L\n\
         FILEOS 0x40004L\n\
         FILETYPE 0x1L\n\
         FILESUBTYPE 0x0L\n\
         BEGIN\n\
         BLOCK \"StringFileInfo\"\n\
         BEGIN\n\
         BLOCK \"040904b0\"\n\
         BEGIN\n\
         VALUE \"FileDescription\", \"{FILE_DESCRIPTION}\"\n\
         VALUE \"FileVersion\", \"{version}\"\n\
         VALUE \"InternalName\", \"{INTERNAL_NAME}\"\n\
         VALUE \"OriginalFilename\", \"{ORIGINAL_FILENAME}\"\n\
         VALUE \"ProductName\", \"{PRODUCT_NAME}\"\n\
         VALUE \"ProductVersion\", \"{version}\"\n\
         END\n\
         END\n\
         BLOCK \"VarFileInfo\"\n\
         BEGIN\n\
         VALUE \"Translation\", 0x409, 1200\n\
         END\n\
         END\n"
    )
}

fn version_tuple(version: &str) -> [u32; 4] {
    let mut parts = [0u32; 4];
    for (index, part) in version.split('.').take(4).enumerate() {
        parts[index] = part.parse().unwrap_or(0);
    }
    parts
}
