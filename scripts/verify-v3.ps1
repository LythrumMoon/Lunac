# scripts/verify-v3.ps1 -- one-shot verification for the v3 (Electron) app.
#
# Usage (from anywhere):
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v3.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v3.ps1 -Quick
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v3.ps1 -SkipTests
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v3.ps1 -Full
#
# Default: package/build-script static gates + typecheck + Vitest + daemon tests.
# -Quick: static gates only.
# -Full : additionally run scripts\build-release-v3.ps1 (native release build +
#         NSIS/portable packaging + packaged-app data preservation smoke).
#
# Safety: this script never writes D:\Lunac. The -Full build only stops processes
# whose executable lives under this repository and are not ancestors of the run.
#
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.

param(
    [switch]$SkipTests,
    [switch]$Full,
    [switch]$Quick
)

$ErrorActionPreference = "Stop"

if ($env:LUNAC_VERIFY_V3_ACTIVE -eq "1") {
    throw "Recursive verify-v3.ps1 invocation detected; aborting."
}
$env:LUNAC_VERIFY_V3_ACTIVE = "1"

# Never let a verify run inherit live AI credentials / private config paths.
Remove-Item Env:LUNAC_AI_CONFIG -ErrorAction SilentlyContinue
Remove-Item Env:LUNAC_AGENT_TOKEN -ErrorAction SilentlyContinue
Remove-Item Env:LUNAC_SEARCH_KEY -ErrorAction SilentlyContinue

$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
$AppDir = Join-Path $Root "app-electron"
$DaemonDir = Join-Path $Root "lunac-daemon"
$CoreAgent = Join-Path $Root "core-agent"
$ReleaseDir = Join-Path $AppDir "release"

if ($Quick) { $SkipTests = $true }

$script:ChecksPassed = 0

function Test-UsableExe([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    if (-not (Test-Path -LiteralPath $Path)) { return $false }
    $item = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
    return ($item -and $item.Length -gt 0)
}

function Resolve-Cargo {
    $mingwBin = Join-Path (Split-Path -Parent $Root) "toolchains\mingw64\bin"
    if (-not (Test-Path $mingwBin)) {
        $mingwBin = Join-Path $Root "mingw64\bin"
    }
    if ((Test-Path $mingwBin) -and ($env:PATH -notlike ($mingwBin + ";*"))) {
        $env:PATH = $mingwBin + ";" + $env:PATH
    }
    $candidates = New-Object System.Collections.Generic.List[string]
    $onPath = Get-Command "cargo.exe" -ErrorAction SilentlyContinue
    if ($onPath) { $candidates.Add($onPath.Source) }
    $candidates.Add((Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"))
    $toolchainRoot = Join-Path $env:USERPROFILE ".rustup\toolchains"
    if (Test-Path $toolchainRoot) {
        foreach ($dir in (Get-ChildItem -LiteralPath $toolchainRoot -Directory -ErrorAction SilentlyContinue)) {
            $candidates.Add((Join-Path $dir.FullName "bin\cargo.exe"))
        }
    }
    foreach ($candidate in $candidates) {
        if (-not (Test-UsableExe $candidate)) { continue }
        try {
            $null = & $candidate --version 2>&1
            if ($LASTEXITCODE -eq 0) { return $candidate }
        } catch {
            # Try the next candidate.
        }
    }
    throw "cargo.exe is not usable (PATH shim is 0-byte and no rustup toolchain cargo was found)."
}

function Resolve-Rustc([string]$CargoExe) {
    $toolchainRoot = Join-Path $env:USERPROFILE ".rustup\toolchains"
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($env:RUSTC) { $candidates.Add($env:RUSTC) }
    $candidates.Add((Join-Path (Split-Path -Parent $CargoExe) "rustc.exe"))
    if (Test-Path $toolchainRoot) {
        foreach ($name in @("stable-x86_64-pc-windows-gnu", "stable-x86_64-pc-windows-msvc")) {
            $candidates.Add((Join-Path $toolchainRoot ($name + "\bin\rustc.exe")))
        }
    }
    foreach ($candidate in $candidates) {
        if (-not (Test-UsableExe $candidate)) { continue }
        try {
            $null = & $candidate --version 2>&1
            if ($LASTEXITCODE -eq 0) { return $candidate }
        } catch {
            # Try the next candidate.
        }
    }
    return $null
}

function Invoke-Step([string]$Name, [string]$WorkDir, [string]$Exe, [string[]]$CmdArgs) {
    Write-Host ""
    Write-Host "== $Name ==" -ForegroundColor Cyan
    Push-Location $WorkDir
    try {
        $previousEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $Exe @CmdArgs
        } finally {
            $ErrorActionPreference = $previousEap
        }
        if ($LASTEXITCODE -ne 0) { throw "$Name failed (exit $LASTEXITCODE)" }
    } finally {
        Pop-Location
    }
    $script:ChecksPassed++
}

function Assert-TextContains([string]$Path, [string[]]$Patterns, [string]$Label) {
    if (-not (Test-Path $Path)) { throw "$Label not found: $Path" }
    $text = [IO.File]::ReadAllText($Path)
    foreach ($pattern in $Patterns) {
        if ($text -notmatch $pattern) {
            throw "$Label is missing required pattern: $pattern"
        }
    }
    $script:ChecksPassed++
}

function Assert-TextDoesNotMatch([string]$Path, [string[]]$Patterns, [string]$Label) {
    if (-not (Test-Path $Path)) { throw "$Label not found: $Path" }
    $text = [IO.File]::ReadAllText($Path)
    foreach ($pattern in $Patterns) {
        if ($text -match $pattern) {
            throw "$Label contains forbidden pattern: $pattern"
        }
    }
    $script:ChecksPassed++
}

# Same gate as Assert-TextDoesNotMatch, but blind to YAML comments: a line whose
# first non-space character is '#' explains why something is NOT packaged and
# must not trip the pattern. Non-comment lines are still checked verbatim, so a
# real `- from: .../agent.exe` entry is still rejected.
function Assert-YamlActiveLinesDoNotMatch([string]$Path, [string[]]$Patterns, [string]$Label) {
    if (-not (Test-Path $Path)) { throw "$Label not found: $Path" }
    $lines = [IO.File]::ReadAllLines($Path)
    foreach ($line in $lines) {
        if ($line -match '^\s*#') { continue }
        foreach ($pattern in $Patterns) {
            if ($line -match $pattern) {
                throw "$Label contains forbidden pattern: $pattern (line: $($line.Trim()))"
            }
        }
    }
    $script:ChecksPassed++
}

function Assert-Ascii([string]$Path, [string]$Label) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    foreach ($byte in $bytes) {
        if ($byte -gt 0x7F) { throw "$Label must stay ASCII-only: $Path" }
    }
    $script:ChecksPassed++
}

function Assert-PackageVersion {
    $pkgPath = Join-Path $AppDir "package.json"
    $pkg = [IO.File]::ReadAllText($pkgPath)
    $match = [regex]::Match($pkg, '"version"\s*:\s*"([0-9]+\.[0-9]+\.[0-9]+)"')
    if (-not $match.Success) { throw "package.json has no x.y.z version" }
    if ($match.Groups[1].Value -ne "2.0.0") {
        throw "package.json version must be 2.0.0 for the v1.x -> v2.0.0 cutover, got $($match.Groups[1].Value)"
    }
    $lockPath = Join-Path $AppDir "package-lock.json"
    if (Test-Path $lockPath) {
        $lock = [IO.File]::ReadAllText($lockPath)
        $lockMatch = [regex]::Match($lock, '"version"\s*:\s*"([0-9]+\.[0-9]+\.[0-9]+)"')
        if (-not $lockMatch.Success -or $lockMatch.Groups[1].Value -ne "2.0.0") {
            throw "package-lock.json version must match package.json (2.0.0)"
        }
    }
    Write-Host "  version sync OK (2.0.0)" -ForegroundColor Green
    $script:ChecksPassed++
}

function Assert-BuilderConfig {
    $cfg = Join-Path $AppDir "electron-builder.yml"
    Assert-TextContains $cfg @(
        'appId:\s*ai\.lunac\.desktop',
        'productName:\s*Lunac',
        'output:\s*release',
        'target:\s*\r?\n\s*-\s*nsis',
        '-\s*portable',
        'extraFiles:',
        'target/release/lunac-daemon\.exe',
        'target/release/lunac-daemon',
        'WebView2Loader\.dll',
        'pet/host\.html',
        'extensions/local',
        '\*\.json',
        'AppImage',
        'deb',
        '-setup\.\$\{ext\}',
        '-portable\.\$\{ext\}'
    ) "electron-builder.yml"
    # `agent.exe` must NOT be staged any more: `resolve_agent_spawn` prefers
    # `current_exe() --agent`, so a stale copy next to the daemon would win the
    # fallback lookup and silently run old agent code.
    Assert-YamlActiveLinesDoNotMatch $cfg @('cli\.exe', 'D:\\Lunac', 'agent\.exe', 'target/release/agent') "electron-builder.yml"
    Write-Host "  builder config OK (daemon + pet + tools, win/linux targets)" -ForegroundColor Green
}

function Assert-BuildScriptSafety {
    $ps1 = Join-Path $Root "scripts\build-release-v3.ps1"
    Assert-TextContains $ps1 @(
        'ancestorPids',
        'repoPrefix',
        'Skipped external host',
        'Stop-Process',
        'lunac-daemon',
        'electron-builder',
        'config\\ai\.json',
        'state\\mind\.db',
        'state\\chat\.db'
    ) "build-release-v3.ps1"
    Assert-TextDoesNotMatch $ps1 @(
        'taskkill',
        'Get-Process\s+-Name\s+lunac',
        'D:\\Lunac',
        'Stop-Process\s+-Name'
    ) "build-release-v3.ps1"

    $sh = Join-Path $Root "scripts\build-release-v3.sh"
    Assert-TextContains $sh @(
        'set -euo pipefail',
        'electron-builder',
        'AppImage',
        'deb',
        'arm64',
        'lunac-daemon',
        'extensions/local'
    ) "build-release-v3.sh"
    Assert-TextDoesNotMatch $sh @(
        'taskkill',
        'pkill',
        'killall',
        'D:/Lunac',
        'D:\\Lunac'
    ) "build-release-v3.sh"
    Write-Host "  build scripts OK (repo-scoped stop, no host kill, linux targets)" -ForegroundColor Green
}

function Assert-LinuxShellSyntax {
    $sh = Join-Path $Root "scripts\build-release-v3.sh"
    $wsl = Get-Command "wsl.exe" -ErrorAction SilentlyContinue
    if (-not $wsl) {
        Write-Host "  [SKIP] wsl.exe not found; bash syntax check skipped" -ForegroundColor Yellow
        return
    }
    $distros = @(& wsl.exe -l -q 2>$null | Where-Object { $_.Trim().Length -gt 0 })
    if ($LASTEXITCODE -ne 0 -or $distros.Count -eq 0) {
        Write-Host "  [SKIP] no WSL distribution installed; bash syntax check skipped" -ForegroundColor Yellow
        return
    }
    $unix = (& wsl.exe wslpath -a $sh 2>$null).Trim()
    if (-not $unix) {
        Write-Host "  [SKIP] wslpath failed; bash syntax check skipped" -ForegroundColor Yellow
        return
    }
    & wsl.exe bash -n $unix
    if ($LASTEXITCODE -ne 0) { throw "bash -n failed for build-release-v3.sh" }
    Write-Host "  linux script syntax OK (bash -n via WSL)" -ForegroundColor Green
    $script:ChecksPassed++
}

function Assert-ReleaseArtifacts {
    $setup = Join-Path $ReleaseDir "Lunac-2.0.0-win-x64-setup.exe"
    $portable = Join-Path $ReleaseDir "Lunac-2.0.0-win-x64-portable.exe"
    foreach ($path in @($setup, $portable)) {
        if (-not (Test-Path $path)) { throw "release artifact missing: $path" }
        if ((Get-Item $path).Length -le 0) { throw "release artifact is empty: $path" }
    }
    $unpacked = Join-Path $ReleaseDir "win-unpacked"
    foreach ($rel in @(
        "Lunac.exe",
        "resources\lunac-daemon.exe",
        "resources\pet\host.html",
        "extensions\local"
    )) {
        if (-not (Test-Path (Join-Path $unpacked $rel))) {
            throw "win-unpacked is missing: $rel"
        }
    }
    foreach ($junk in @("config", "state", "cache", "workspace", "data")) {
        if (Test-Path (Join-Path $unpacked $junk)) {
            throw "win-unpacked leaked runtime directory: $junk"
        }
    }
    if (Test-Path (Join-Path $unpacked "agent.exe")) {
        throw "win-unpacked still stages agent.exe; it was merged into lunac-daemon"
    }
    Write-Host "  release artifacts OK (installer + portable + staged daemon)" -ForegroundColor Green
    $script:ChecksPassed++
}

Write-Host ""
Write-Host "========================================" -ForegroundColor Cyan
Write-Host "  Lunac v3 Verification (Electron)"       -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

Write-Host ""
Write-Host "== static packaging gates ==" -ForegroundColor Cyan
Assert-PackageVersion
Assert-BuilderConfig
Assert-BuildScriptSafety
Assert-Ascii (Join-Path $Root "scripts\build-release-v3.ps1") "build-release-v3.ps1"
Assert-Ascii (Join-Path $Root "scripts\build-release-v3.sh") "build-release-v3.sh"
Assert-Ascii (Join-Path $Root "scripts\verify-v3.ps1") "verify-v3.ps1"
Assert-LinuxShellSyntax

if (-not $SkipTests) {
    $NpmExe = (Get-Command "npm.cmd" -ErrorAction SilentlyContinue).Source
    if (-not $NpmExe) { throw "npm.cmd not found on PATH." }
    Invoke-Step "npm run typecheck" $AppDir $NpmExe @("run", "typecheck")
    Invoke-Step "npx vitest run" $AppDir "npx.cmd" @("vitest", "run")

    $CargoExe = Resolve-Cargo
    $RustcExe = Resolve-Rustc $CargoExe
    if (-not $RustcExe) { throw "No usable rustc.exe found." }
    $env:RUSTC = $RustcExe
    Invoke-Step "cargo test (lunac-daemon)" $DaemonDir $CargoExe @("test")
} else {
    Write-Host ""
    Write-Host "== tests skipped (-Quick / -SkipTests) ==" -ForegroundColor Yellow
}

if ($Full) {
    Write-Host ""
    Write-Host "== full release build ==" -ForegroundColor Cyan
    $build = Join-Path $Root "scripts\build-release-v3.ps1"
    & $build
    if (-not $?) { throw "build-release-v3.ps1 failed" }
    Assert-ReleaseArtifacts
} elseif (Test-Path $ReleaseDir) {
    Write-Host ""
    Write-Host "== existing release dir (pass -Full to rebuild) ==" -ForegroundColor DarkGray
    if (Test-Path (Join-Path $ReleaseDir "win-unpacked")) { Assert-ReleaseArtifacts }
}

Write-Host ""
Write-Host "========================================" -ForegroundColor Green
Write-Host ("  verify-v3: {0} checks passed" -f $script:ChecksPassed) -ForegroundColor Green
Write-Host "========================================" -ForegroundColor Green
