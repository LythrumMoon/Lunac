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
