# Build the Rust side as a cdylib.
# Usage: powershell -File build.ps1 [-Profile debug|release|profile]
# Default = debug (dev loop). `release` and `profile` both run `cargo build --release`
# (Flutter's --profile build links against target/release, see runner\CMakeLists.txt).
# scripts\build-release-v2.ps1 passes -Profile Release.
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.
param(
    [string]$Profile = "debug"
)

$ErrorActionPreference = "Stop"

# Repo root = crates/lunac-core/../.. (same depth as the old app-flutter/rust)
$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
# rustc needs the mingw tools on PATH on this machine; the shared toolchain
# moved to D:\cc\toolchains\mingw64 in the 2026-12-12 cc reorganization.
$mingwBin = Join-Path (Split-Path -Parent $repoRoot) "toolchains\mingw64\bin"
if (-not (Test-Path $mingwBin)) {
    $mingwBin = Join-Path $repoRoot "mingw64\bin"
}
if (Test-Path $mingwBin) {
    $env:PATH = $mingwBin + ";" + $env:PATH
}

$cargoArgs = @("build")
# `release` 与 `profile` 都出 release 产物（case-insensitive）：CMakeLists.txt:51 对
# 非 Debug 的 $<CONFIG> 一律从 target/release 取 DLL，Flutter 的 `--profile` 构建同理。
$normalizedProfile = $Profile.ToLowerInvariant()
if ($normalizedProfile -eq "release" -or $normalizedProfile -eq "profile") {
    $cargoArgs += "--release"
}

Push-Location $PSScriptRoot
try {
    & cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "cargo $($cargoArgs -join ' ') failed with exit code $LASTEXITCODE"
    }
} finally {
    Pop-Location
}
