# scripts/verify-v2.ps1 -- one-shot verification for the v2 (Flutter) app.
#
# Usage (from anywhere):
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1 -SkipTests
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1 -Quick
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1 -Clippy
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1 -Cpp
#   powershell -ExecutionPolicy Bypass -File scripts\verify-v2.ps1 -Full
#
# Default: version sync + BOM hygiene + analyze + flutter tests + cargo check/test
# for lunac_core and cargo test for indexer / tuning-engine / core-agent.
# -Quick: analyze + cargo check only (no test suites; fast pre-commit-ish gate).
# -Clippy: additionally run `cargo clippy -- -D warnings` on every Rust crate.
# -Cpp: additionally compile the Windows runner (native shell).
# -Full: additionally run scripts\build-release-v2.ps1 (slow; builds the installer).
#
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.

param(
    [switch]$SkipTests,
    [switch]$Full,
    [switch]$Quick,
    [switch]$Clippy,
    [switch]$Cpp
)

$ErrorActionPreference = "Stop"

# CMD-107: re-entrancy guard. A verify run that (directly or indirectly) starts
# another verify run used to fan out into an endless tree of PowerShell windows.
# One env var per process tree makes that impossible: the nested run dies here.
if ($env:LUNAC_VERIFY_ACTIVE -eq "1") {
    throw "Recursive verify-v2.ps1 invocation detected; aborting to prevent popup loop."
}
$env:LUNAC_VERIFY_ACTIVE = "1"

# CMD-068: the core-agent shell/sandbox tests must not inherit the host's private AI
# config path or agent token. If this script is launched from an agent shell, those vars
# would reach `cargo test`, and any old test binary that writes config/ai.json would
# overwrite the user's live config (the "sk-new" symptom). Clear them for this process
# only - the caller's environment is untouched.
Remove-Item Env:LUNAC_AI_CONFIG -ErrorAction SilentlyContinue
Remove-Item Env:LUNAC_AGENT_TOKEN -ErrorAction SilentlyContinue
Remove-Item Env:LUNAC_SEARCH_KEY -ErrorAction SilentlyContinue

$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
$AppFlutter = Join-Path $Root "app-flutter"
$RustDir = Join-Path $AppFlutter "rust"
$IndexerDir = Join-Path $Root "indexer"
$TuningDir = Join-Path $Root "tuning-engine"
$CoreAgent = Join-Path $Root "core-agent"

$script:ChecksPassed = 0
# Set by Invoke-Step when it is called with -AllowFail (see the core-agent split below).
$script:LastStepFailed = $false

# -Quick = static gates only: skip flutter test and every cargo test suite.
if ($Quick) {
    $SkipTests = $true
}

function Require-Command([string]$Name) {
    $cmd = Get-Command $Name -ErrorAction SilentlyContinue
    if (-not $cmd) { throw "$Name not found on PATH." }
    return $cmd.Source
}

# A 0-byte cargo.exe is the rustup proxy shim (a symlink to rustup.exe) and is not
# a working compiler driver: invoking it fails with "error: could not execute
# process". Treat any 0-byte / missing file as unusable and keep looking.
function Test-CargoUsable([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    if (-not (Test-Path -LiteralPath $Path)) { return $false }
    $item = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
    if (-not $item) { return $false }
    if ($item.Length -le 0) { return $false }
    return $true
}

# Resolve a cargo that actually runs. Order: PATH -> %USERPROFILE%\.cargo\bin ->
# rustup toolchain bins (gnu first, then msvc, then whatever else is installed).
function Resolve-Cargo {
    $mingwBin = Join-Path (Split-Path -Parent $Root) "toolchains\mingw64\bin"
    if (-not (Test-Path $mingwBin)) {
        $mingwBin = Join-Path $Root "mingw64\bin"
    }
    if (Test-Path $mingwBin) {
        if ($env:PATH -notlike ($mingwBin + ";*")) {
            $env:PATH = $mingwBin + ";" + $env:PATH
        }
    }

    $candidates = New-Object System.Collections.Generic.List[string]
    $onPath = Get-Command "cargo.exe" -ErrorAction SilentlyContinue
    if ($onPath) { $candidates.Add($onPath.Source) }
    $candidates.Add((Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"))

    $toolchainRoot = Join-Path $env:USERPROFILE ".rustup\toolchains"
    foreach ($name in @(
        "stable-x86_64-pc-windows-gnu",
        "stable-x86_64-pc-windows-msvc",
        "stable-x86_64-pc-windows-gnullvm"
    )) {
        $candidates.Add((Join-Path $toolchainRoot ($name + "\bin\cargo.exe")))
    }
    if (Test-Path $toolchainRoot) {
        foreach ($dir in (Get-ChildItem -LiteralPath $toolchainRoot -Directory -ErrorAction SilentlyContinue)) {
            $candidates.Add((Join-Path $dir.FullName "bin\cargo.exe"))
        }
    }

    foreach ($candidate in $candidates) {
        if (-not (Test-CargoUsable $candidate)) { continue }
        # A real run is the only proof: a stale shim can exist yet still fail.
        try {
            $null = & $candidate --version 2>&1
            if ($LASTEXITCODE -eq 0) {
                return $candidate
            }
        } catch {
            # Try the next candidate.
        }
    }
    throw "cargo.exe is not usable (PATH shim is 0-byte and no rustup toolchain cargo was found)."
}

# cmake comes from PATH or from the Visual Studio CMake component (not always on PATH).
function Resolve-CMake {
    $onPath = Get-Command "cmake.exe" -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $roots = @(
        (Join-Path ${env:ProgramFiles} "Microsoft Visual Studio"),
        (Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio")
    )
    foreach ($root in $roots) {
        if (-not (Test-Path $root)) { continue }
        $candidate = Join-Path $root "2022\BuildTools\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe"
        if (Test-Path $candidate) { return $candidate }
        foreach ($edition in @("Community", "Professional", "Enterprise")) {
            $candidate = Join-Path $root ("2022\" + $edition + "\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe")
            if (Test-Path $candidate) { return $candidate }
        }
    }
    return $null
}

# -AllowFail: do not throw on a non-zero exit; record it in $script:LastStepFailed so a
# multi-leg step can still run every leg and report which one failed.
function Invoke-Step([string]$Name, [string]$WorkDir, [string[]]$Command, [switch]$AllowFail) {
    Write-Host ""
    Write-Host "== $Name ==" -ForegroundColor Cyan
    Push-Location $WorkDir
    try {
        $exe = $Command[0]
        $cmdArgs = @()
        if ($Command.Length -gt 1) { $cmdArgs = $Command[1..($Command.Length - 1)] }
        # Native stderr must not be fatal. Under $ErrorActionPreference = "Stop",
        # PowerShell 5.1 turns a native command's first stderr line into a terminating
        # NativeCommandError -- `flutter.bat` prints "Flutter assets will be downloaded
        # from ..." there, which aborted the whole verify run before $LASTEXITCODE was
        # ever looked at. Success is judged by $LASTEXITCODE below, as intended.
        $previousEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & $exe @cmdArgs
        } finally {
            $ErrorActionPreference = $previousEap
        }
        if ($LASTEXITCODE -ne 0) {
            if (-not $AllowFail) { throw "$Name failed (exit $LASTEXITCODE)" }
            $script:LastStepFailed = $true
            return
        }
    } finally {
        Pop-Location
    }
    $script:LastStepFailed = $false
    $script:ChecksPassed++
}

# P0-14: pubspec.yaml is the single source of truth for the version; updater.dart
# only carries the fallback used by `flutter run` / `flutter test`.
function Assert-VersionSync {
    $pubspec = Join-Path $AppFlutter "pubspec.yaml"
    $updater = Join-Path $AppFlutter "lib\platform\updater.dart"
    if (-not (Test-Path $pubspec)) { throw "pubspec.yaml not found: $pubspec" }
    if (-not (Test-Path $updater)) { throw "updater.dart not found: $updater" }

    $pubspecText = [IO.File]::ReadAllText($pubspec)
    $pubMatch = [regex]::Match($pubspecText, "(?m)^version:\s*([0-9]+\.[0-9]+\.[0-9]+)")
    if (-not $pubMatch.Success) {
        throw "pubspec.yaml has no 'version: x.y.z' line"
    }
    $pubVersion = $pubMatch.Groups[1].Value

    $updaterText = [IO.File]::ReadAllText($updater)
    $dartMatch = [regex]::Match(
        $updaterText,
        "LUNAC_APP_VERSION[\s\S]{0,200}?defaultValue:\s*'([0-9]+\.[0-9]+\.[0-9]+)'"
    )
    if (-not $dartMatch.Success) {
        throw "updater.dart has no LUNAC_APP_VERSION defaultValue: 'x.y.z'"
    }
    $dartVersion = $dartMatch.Groups[1].Value

    if ($dartVersion -ne $pubVersion) {
        throw "version drift: pubspec.yaml=$pubVersion but updater.dart defaultValue=$dartVersion"
    }
    Write-Host "  version sync OK ($pubVersion)" -ForegroundColor Green
    $script:ChecksPassed++
}

# PowerShell 5.1 silently decodes a BOM-less non-ASCII .ps1 as GBK, and makensis
# does the same with BOM-less CJK .nsi. Rules: never two BOMs, always one BOM as
# soon as the file contains a non-ASCII byte (ASCII-only files need none).
function Assert-BomHygiene {
    $files = New-Object System.Collections.Generic.List[System.IO.FileInfo]
    foreach ($file in (Get-ChildItem -Path (Join-Path $Root "scripts") -Filter "*.ps1" -File -ErrorAction SilentlyContinue)) {
        $files.Add($file)
    }
    foreach ($file in (Get-ChildItem -Path (Join-Path $Root "scripts") -Filter "*.nsi" -File -ErrorAction SilentlyContinue)) {
        $files.Add($file)
    }
    $rustBuild = Join-Path $AppFlutter "rust\build.ps1"
    if (Test-Path $rustBuild) { $files.Add((Get-Item -LiteralPath $rustBuild)) }
    if ($files.Count -eq 0) { throw "BOM hygiene: no .ps1/.nsi files found under scripts\" }

    $latin1 = [Text.Encoding]::GetEncoding(28591)  # 1:1 byte->char, so >0x7F means non-ASCII
    $problems = New-Object System.Collections.Generic.List[string]
    $nonAsciiCount = 0
    foreach ($file in $files) {
        $bytes = [IO.File]::ReadAllBytes($file.FullName)
        $hasBom = ($bytes.Length -ge 3 -and $bytes[0] -eq 0xEF -and $bytes[1] -eq 0xBB -and $bytes[2] -eq 0xBF)
        $dupBom = ($hasBom -and $bytes.Length -ge 6 -and
            $bytes[3] -eq 0xEF -and $bytes[4] -eq 0xBB -and $bytes[5] -eq 0xBF)
        $nonAscii = $false
        if ($bytes.Length -gt 0) {
            $text = $latin1.GetString($bytes)
            $nonAscii = [regex]::IsMatch($text, "[\x80-\xFF]")
        }
        if ($nonAscii) { $nonAsciiCount++ }

        if ($dupBom) {
            $problems.Add("$($file.Name): duplicate UTF-8 BOM (EF BB BF EF BB BF)")
        } elseif ($nonAscii -and -not $hasBom) {
            $problems.Add("$($file.Name): non-ASCII content without a UTF-8 BOM (PS 5.1 / makensis would decode it as GBK)")
        }
    }
    if ($problems.Count -gt 0) {
        throw ("BOM hygiene failed:`n  " + ($problems -join "`n  "))
    }
    Write-Host ("  BOM hygiene OK ({0} files, {1} non-ASCII, all single-BOM)" -f $files.Count, $nonAsciiCount) -ForegroundColor Green
    $script:ChecksPassed++
}

function Assert-InstallerLayout {
    $iss = Join-Path $Root "scripts\lunac-v2-installer.iss"
    $nsi = Join-Path $Root "scripts\lunac-v2-installer.nsi"
    if (-not (Test-Path $iss)) { throw "Inno Setup script not found: $iss" }
    if (-not (Test-Path $nsi)) { throw "NSIS fallback script not found: $nsi" }

    $issText = [IO.File]::ReadAllText($iss)
    $issChecks = @(
        @{ Pattern = 'WizardStyle=modern dark'; Why = "Inno dark wizard (themed buttons)" },
        @{ Pattern = 'AutoStartCheckBox'; Why = "auto-start checkbox on the directory page" },
        @{ Pattern = 'DesktopIconCheckBox'; Why = "desktop shortcut checkbox on the directory page" },
        @{ Pattern = 'WizardForm\.DirEdit\.Parent'; Why = "checkboxes parented to the directory page" },
        @{ Pattern = 'not WizardSilent.*AutoStartCheckBox'; Why = "silent updates do not clear the auto-start registry value" },
        @{ Pattern = 'WizardSilent[\s\S]*FileExists\(ExpandConstant\(''\{autodesktop\}'; Why = "silent updates preserve the existing desktop shortcut choice" },
        @{ Pattern = 'postinstall'; Why = "finish-page run option" },
        @{ Pattern = 'WizardImageFile=installer-welcome\.bmp'; Why = "themed welcome art" },
        @{ Pattern = 'WizardSmallImageFile=installer-small\.bmp'; Why = "themed small art" }
    )
    foreach ($check in $issChecks) {
        if ($issText -notmatch $check.Pattern) {
            throw "installer layout missing: $($check.Why)"
        }
    }

    $nsiText = [IO.File]::ReadAllText($nsi)
    if ($nsiText -notmatch 'Page custom InstallOptionsPage') {
        throw "NSIS fallback is missing the combined options page"
    }
    if ($nsiText -match 'MUI_PAGE_DIRECTORY') {
        throw "MUI_PAGE_DIRECTORY must not be used: folder and auto-start are one page"
    }
    if ($nsiText -notmatch 'MUI_FINISHPAGE_RUN') {
        throw "NSIS fallback is missing the finish-page run option"
    }

    $wrapper = Join-Path $Root "scripts\lunac-setup-wrapper.nsi"
    if (-not (Test-Path $wrapper)) { throw "setup wrapper not found: $wrapper" }
    $wrapperText = [IO.File]::ReadAllText($wrapper)
    foreach ($needle in @('INNER_SETUP', '"/S"', '/SILENT', '/DIR=', 'SetErrorLevel')) {
        if ($wrapperText -notmatch [regex]::Escape($needle)) {
            throw "setup wrapper is missing $needle (old /S auto-update compatibility)"
        }
    }

    foreach ($art in @("installer-welcome.bmp", "installer-header.bmp", "installer-small.bmp")) {
        $path = Join-Path $Root "scripts\$art"
        if (-not (Test-Path $path)) { throw "installer art missing: $path (run scripts\make-installer-art.ps1)" }
    }

    # The fallback NSIS path patches PRODUCT_VERSION in place. It must keep the
    # BOM: the .nsi contains non-ASCII, and verify-git.ps1 normalises the file
    # later (a build must not dirty a tracked file by dropping it).
    $build = Join-Path $Root "scripts\build-release-v2.ps1"
    $buildText = [IO.File]::ReadAllText($build)
    if ($buildText -notmatch 'WriteAllText\(\$Nsi, \$patched, \(New-Object System\.Text\.UTF8Encoding\(\$true\)\)\)') {
        throw "build-release-v2.ps1 must write the NSI back as UTF-8 WITH BOM"
    }
    $nsiBytes = [IO.File]::ReadAllBytes($nsi)
    if ($nsiBytes.Length -ge 3 -and
        $nsiBytes[0] -eq 0xEF -and $nsiBytes[1] -eq 0xBB -and $nsiBytes[2] -eq 0xBF) {
        # ok: the tracked NSI already carries exactly one BOM
    } else {
        throw "lunac-v2-installer.nsi must start with a UTF-8 BOM (BOM-less CJK breaks makensis)"
    }
    Write-Host "  installer layout OK (Inno dark wizard + combined options page + finish run option)" -ForegroundColor Green
    $script:ChecksPassed++
}

# -Cpp: compile the Windows runner. Uses the already-generated CMake tree when
# one exists (fast, incremental), otherwise asks flutter to generate + build.
function Invoke-CppCheck {
    $buildDir = Join-Path $AppFlutter "build\windows\x64"
    $solution = Join-Path $buildDir "runner.sln"
    $cmake = Resolve-CMake
    if ($cmake -and (Test-Path $solution)) {
        Invoke-Step "windows runner build (cmake --build Debug)" $buildDir @($cmake, "--build", ".", "--config", "Debug", "--target", "lunac")
        return
    }
    if (-not $cmake) {
        Write-Host "  cmake not found on PATH or in Visual Studio; falling back to flutter build windows" -ForegroundColor Yellow
    }
    Invoke-Step "windows runner build (flutter build windows --debug)" $AppFlutter @($flutter, "build", "windows", "--debug")
}

$flutter = Require-Command "flutter"
$cargo = Resolve-Cargo

# The whole run sits in try/finally so the re-entrancy guard is always released,
# even when a step throws (an early throw must not leave the variable set).
try {
    Write-Host ""
    Write-Host "========================================" -ForegroundColor Cyan
    Write-Host "  Lunac v2 verification" -ForegroundColor Cyan
    Write-Host "========================================" -ForegroundColor Cyan
    Write-Host "  root   : $Root"
    Write-Host "  cargo  : $cargo"
    if ($Quick) { Write-Host "  mode   : quick (static gates only)" -ForegroundColor Yellow }
    if ($Clippy) { Write-Host "  clippy : on (-D warnings)" -ForegroundColor Yellow }

    Assert-VersionSync
    Assert-BomHygiene
    Assert-InstallerLayout

    Invoke-Step "flutter analyze" $AppFlutter @($flutter, "analyze")
    if (-not $SkipTests) {
        Invoke-Step "flutter test" $AppFlutter @($flutter, "test")
    }
    Invoke-Step "lunac_core cargo check (release)" $RustDir @($cargo, "check", "--release")
    if (-not $SkipTests) {
        Invoke-Step "lunac_core cargo test (lib)" $RustDir @($cargo, "test", "--lib")
        Invoke-Step "indexer cargo test" $IndexerDir @($cargo, "test", "--offline")
        Invoke-Step "tuning-engine cargo test" $TuningDir @($cargo, "test", "--offline")
        # CMD-107: AppContainer profile creation is machine-wide state, so two sandbox
        # tests running concurrently race on it (and intermittently fail). The suite is
        # therefore split: everything else stays parallel, the sandbox slice runs on one
        # thread. Both legs always run, then a single check reports the pair.
        Invoke-Step "core-agent cargo test (parallel, sandbox skipped)" $CoreAgent `
            @($cargo, "test", "--offline", "--", "--skip", "sandbox_win::win_tests") -AllowFail
        $parallelOk = -not $script:LastStepFailed
        if (-not $parallelOk) {
            Write-Host "  parallel leg failed; still running the serial sandbox leg" -ForegroundColor Yellow
        }
        Invoke-Step "core-agent cargo test (sandbox_win, serial)" $CoreAgent `
            @($cargo, "test", "--offline", "--", "sandbox_win::win_tests", "--test-threads=1") -AllowFail
        $sandboxOk = -not $script:LastStepFailed
        if (-not $sandboxOk) {
            Write-Host "  serial sandbox leg failed" -ForegroundColor Yellow
        }
        if (-not ($parallelOk -and $sandboxOk)) {
            throw "core-agent cargo test failed (parallel=$parallelOk sandbox=$sandboxOk)"
        }
        $script:ChecksPassed++
    }

    if ($Clippy) {
        $clippyArgs = @("clippy", "--offline", "--", "-D", "warnings")
        foreach ($crate in @(
            @{ Name = "lunac_core clippy"; Dir = $RustDir },
            @{ Name = "indexer clippy"; Dir = $IndexerDir },
            @{ Name = "tuning-engine clippy"; Dir = $TuningDir },
            @{ Name = "core-agent clippy"; Dir = $CoreAgent }
        )) {
            Invoke-Step $crate.Name $crate.Dir (@($cargo) + $clippyArgs)
        }
    }

    if ($Cpp) {
        Invoke-CppCheck
    }

    if ($Full) {
        $build = Join-Path $Root "scripts\build-release-v2.ps1"
        # CMD-107: run the release build IN PROCESS. `powershell -ExecutionPolicy
        # Bypass -File $build` opened a second console window on every -Full run and
        # (through the old unguarded nesting) could fan out into a popup loop. A
        # script path invoked with `&` runs inside this process; it throws on any
        # failing step, so the exception aborts verification instead of being
        # silently swallowed.
        Write-Host ""
        Write-Host "== build-release-v2.ps1 ==" -ForegroundColor Cyan
        Push-Location $Root
        try {
            & $build
        } finally {
            Pop-Location
        }
        $script:ChecksPassed++
    }

    Write-Host ""
    Write-Host "========================================" -ForegroundColor Green
    Write-Host ("  v2 verification passed ({0}/{0} checks)" -f $script:ChecksPassed) -ForegroundColor Green
    Write-Host "========================================" -ForegroundColor Green
} finally {
    Remove-Item Env:LUNAC_VERIFY_ACTIVE -ErrorAction SilentlyContinue
}
