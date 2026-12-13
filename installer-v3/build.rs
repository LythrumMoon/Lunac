//! Stage the WebView2Loader.dll that main.rs embeds with include_bytes!.
//!
//! The installer has no PE import for WebView2Loader.dll: the DLL bytes are
//! baked into lunac-installer.exe, extracted to %TEMP% at runtime and loaded
//! with LoadLibraryW + GetProcAddress. This script only copies the matching
//! architecture DLL into OUT_DIR/WebView2Loader.dll.
//!
//! Sources, in order: the webview2-com-sys crate sources in the cargo
//! registry, webview2-com-sys build output under target/, then release
//! artifacts already present in the repository. Non-Windows targets skip the
//! copy entirely so `cargo test` for the platform-independent library stays
//! clean everywhere.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        other => panic!("installer-v3: unsupported WebView2 target arch {other:?}"),
    };
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let destination = out_dir.join("WebView2Loader.dll");
    match find_loader(arch) {
        Some(source) => {
            fs::copy(&source, &destination).unwrap_or_else(|error| {
                panic!(
                    "installer-v3: copy {} -> {} failed: {error}",
                    source.display(),
                    destination.display()
                )
            });
        }
        None if destination.is_file() => {}
        None => panic!(
            "installer-v3: WebView2Loader.dll ({arch}) not found in the cargo registry, \
             target build output or app-electron/release; build webview2-com-sys first"
        ),
    }

    embed_pe_resources();
}

const FILE_DESCRIPTION: &str = "Lunac Installer";
const PRODUCT_NAME: &str = "Lunac";
const INTERNAL_NAME: &str = "lunac-installer";
const ORIGINAL_FILENAME: &str = "lunac-installer.exe";

/// Embed build/icon.ico + VERSIONINFO with GNU windres when available. Missing
/// windres is not fatal: tests and platform-independent builds stay clean.
fn embed_pe_resources() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = manifest_dir.join("../app-electron/build/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    if !icon.is_file() {
        println!(
            "cargo:warning=installer-v3: {} not found, skipping PE resources",
            icon.display()
        );
        return;
    }

    let Some(windres) = find_windres(&manifest_dir) else {
        println!("cargo:warning=installer-v3: windres not found, skipping PE resources");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let rc_path = out_dir.join("lunac-installer-resource.rc");
    let res_path = out_dir.join("lunac-installer-resource.o");

    if let Err(error) = fs::write(&rc_path, resource_script(&icon, &version)) {
        println!("cargo:warning=installer-v3: cannot write resource script: {error}");
        return;
    }

    let status = Command::new(&windres)
        .arg("--input")
        .arg(&rc_path)
        .arg("--output")
        .arg(&res_path)
        .arg("--output-format=coff")
        .status();
    match status {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        Ok(status) => {
            println!(
                "cargo:warning=installer-v3: windres exited with {status}, skipping PE resources"
            );
        }
        Err(error) => {
            println!("cargo:warning=installer-v3: windres failed to start: {error}");
        }
    }
}

fn find_windres(manifest_dir: &Path) -> Option<PathBuf> {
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
        "../toolchains/mingw64/bin/windres.exe",
        "../toolchains/mingw64/bin/x86_64-w64-mingw32-windres.exe",
        "mingw64/bin/windres.exe",
        "mingw64/bin/x86_64-w64-mingw32-windres.exe",
    ] {
        let candidate = manifest_dir.join("..").join(relative);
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

fn find_loader(arch: &str) -> Option<PathBuf> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let mut candidates: Vec<PathBuf> = Vec::new();

    // 1. webview2-com-sys crate sources in the cargo registry.
    let cargo_home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(".cargo")))
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".cargo")));
    if let Some(cargo_home) = cargo_home {
        let mut crates = Vec::new();
        if let Ok(registries) = fs::read_dir(cargo_home.join("registry").join("src")) {
            for registry in registries.flatten() {
                if let Ok(entries) = fs::read_dir(registry.path()) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if name.starts_with("webview2-com-sys-") {
                            crates.push(entry.path());
                        }
                    }
                }
            }
        }
        // Prefer the newest webview2-com-sys version.
        crates.sort();
        crates.reverse();
        for krate in crates {
            candidates.push(krate.join(arch).join("WebView2Loader.dll"));
        }
    }

    // 2. webview2-com-sys build output next to this crate's OUT_DIR.
    if let Some(build_dir) = out_dir.parent().and_then(Path::parent) {
        if let Ok(entries) = fs::read_dir(build_dir) {
            let mut outputs = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("webview2-com-sys-") {
                    outputs.push(
                        entry
                            .path()
                            .join("out")
                            .join(arch)
                            .join("WebView2Loader.dll"),
                    );
                }
            }
            outputs.sort();
            outputs.reverse();
            candidates.extend(outputs);
        }
    }

    // 3. Release artifacts already present in the repository.
    for relative in [
        "app-electron/release/WebView2Loader.dll",
        "lunac-daemon/target/release/WebView2Loader.dll",
        "lunac-daemon/target/debug/WebView2Loader.dll",
        "target/release/WebView2Loader.dll",
        "target/debug/WebView2Loader.dll",
    ] {
        candidates.push(manifest_dir.join(relative));
    }

    candidates.into_iter().find(|candidate| candidate.is_file())
}
