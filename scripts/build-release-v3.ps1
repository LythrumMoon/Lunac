# scripts/build-release-v3.ps1 -- build the Lunac v3 (Electron) Windows release.
#
# Usage (from anywhere):
#   powershell -ExecutionPolicy Bypass -File scripts\build-release-v3.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\build-release-v3.ps1 -Version 2.0.0
#   powershell -ExecutionPolicy Bypass -File scripts\build-release-v3.ps1 -NoBuild
#
# Steps:
#   1. Pre-flight (node / npm / cargo) + version from app-electron\package.json
#   2. Stop repo-local lunac / agent / lunac-daemon / electron processes only
#   3. cargo build --release for lunac-daemon and installer-v3. core-agent is no
#      longer a shipped executable: since R1 (2026-12-09) the agent is compiled
#      into lunac-daemon and runs as `lunac-daemon.exe --agent`
#      (`lunac_core::agent::resolve_agent_spawn` spawns `current_exe()`).
#   4. npm run build + electron-builder (NSIS installer + portable x64)
#   5. Stage installer-v3 as one self-contained Lunac-<version>-win-x64-installer.exe
#      (installer stub + appended payload.zip; WebView2Loader.dll is embedded in
#      the stub) and assert staged content (daemon + pet host + tools)
#   6. Run the packaged app in --smoke mode against a v1-shaped data dir and
#      prove config\ai.json / state\mind.db / state\chat.db are byte-identical.
#
# Safety: the process sweep walks this script's ancestor chain and only stops
# executables that live under this repository. The live host install directory
# and any ancestor process are never touched.
#
# If GitHub is unreachable, point electron-builder at a mirror before running:
#   $env:ELECTRON_BUILDER_BINARIES_MIRROR = "https://npmmirror.com/mirrors/electron-builder-binaries/"
#
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.

param(
    [string]$Version = "",
    [switch]$NoBuild,
    # Skip the packaged-app data preservation smoke run.
    [switch]$SkipSmoke
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
$AppDir = Join-Path $Root "app-electron"
$DaemonDir = Join-Path $Root "lunac-daemon"
$CoreAgent = Join-Path $Root "core-agent"
$InstallerDir = Join-Path $Root "installer-v3"
$ReleaseDir = Join-Path $AppDir "release"
$PkgPath = Join-Path $AppDir "package.json"
$LockPath = Join-Path $AppDir "package-lock.json"

# rustc needs the shared mingw toolchain on PATH (moved out of the repo in the
# 2026-12-12 cc reorganization; keep the old in-repo path as a fallback).
$mingwBin = Join-Path (Split-Path -Parent $Root) "toolchains\mingw64\bin"
if (-not (Test-Path $mingwBin)) {
    $mingwBin = Join-Path $Root "mingw64\bin"
}
if (Test-Path $mingwBin) {
    $env:PATH = $mingwBin + ";" + $env:PATH
}

function Test-UsableExe([string]$Path) {
    if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
    if (-not (Test-Path -LiteralPath $Path)) { return $false }
    $item = Get-Item -LiteralPath $Path -ErrorAction SilentlyContinue
    return ($item -and $item.Length -gt 0)
}

function Resolve-Cargo {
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

function Invoke-Checked([string]$Label, [string]$WorkDir, [string]$Exe, [string[]]$CmdArgs) {
    $log = Join-Path ([IO.Path]::GetTempPath()) ("lunac-v3-build-" + [guid]::NewGuid().ToString("N") + ".log")
    $quoted = @()
    foreach ($arg in $CmdArgs) {
        if ($arg -match '\s') { $quoted += ('"' + $arg + '"') } else { $quoted += $arg }
    }
    $cmdLine = '"{0}" {1} > "{2}" 2>&1' -f $Exe, ($quoted -join ' '), $log
    Push-Location $WorkDir
    try {
        cmd /c $cmdLine
        $code = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    if (Test-Path $log) {
        Get-Content $log -Encoding UTF8 | ForEach-Object { Write-Host $_ }
    }
    if ($code -ne 0) {
        Write-Host "  command: $cmdLine" -ForegroundColor DarkGray
        Write-Host "  log kept for diagnosis: $log" -ForegroundColor DarkGray
        throw "$Label failed (exit $code)"
    }
    Remove-Item $log -Force -ErrorAction SilentlyContinue
}

function Stop-RepoProcesses {
    $repoPrefix = ([IO.Path]::GetFullPath($Root).TrimEnd('\') + '\').ToLowerInvariant()
    $ancestorPids = [System.Collections.Generic.HashSet[int]]::new()
    $curPid = $PID
    for ($depth = 0; $depth -lt 16 -and $curPid -gt 0; $depth++) {
        [void]$ancestorPids.Add($curPid)
        $parentInfo = Get-CimInstance Win32_Process -Filter "ProcessId=$curPid" -ErrorAction SilentlyContinue
        if (-not $parentInfo -or -not $parentInfo.ParentProcessId -or $parentInfo.ParentProcessId -eq $curPid) { break }
        $curPid = [int]$parentInfo.ParentProcessId
    }
    $killed = $false
    foreach ($name in @("lunac", "Lunac", "agent", "lunac-daemon", "electron")) {
        $procs = Get-CimInstance Win32_Process -Filter "Name='$name.exe'" -ErrorAction SilentlyContinue
        foreach ($p in $procs) {
            $procId = [int]$p.ProcessId
            $exe = if ($p.ExecutablePath) { $p.ExecutablePath.ToLowerInvariant() } else { "" }
            if ($ancestorPids.Contains($procId)) {
                Write-Host "  Skipped ancestor $name.exe (pid=$procId)" -ForegroundColor DarkGray
                continue
            }
            if (-not $exe.StartsWith($repoPrefix)) {
                Write-Host "  Skipped external host $name.exe (pid=$procId, path=$($p.ExecutablePath))" -ForegroundColor DarkGray
                continue
            }
            Stop-Process -Id $procId -Force -ErrorAction SilentlyContinue
            Write-Host "  Stopped repo-local $name.exe (pid=$procId)" -ForegroundColor DarkGray
            $killed = $true
        }
    }
    if (-not $killed) { Write-Host "  (no repo-local processes to stop)" -ForegroundColor DarkGray }
}

function New-InstallerArtifacts([string]$Version) {
    $unpacked = Join-Path $ReleaseDir "win-unpacked"
    if (-not (Test-Path $unpacked)) { throw "win-unpacked not produced: $unpacked" }
    $stageBge = Join-Path $InstallerDir "stage-bge-model.ps1"
    if (Test-Path -LiteralPath $stageBge -PathType Leaf) {
        $stageArgs = @("-NoProfile", "-ExecutionPolicy", "Bypass", "-File", $stageBge, "-PayloadRoot", $unpacked)
        $localBge = Join-Path $Root "extensions\market\ai\models\embedding\bge-small-zh-v1.5"
        $installedBge = "D:\Lunac\extensions\market\ai\models\embedding\bge-small-zh-v1.5"
        if (-not (Test-Path -LiteralPath $localBge -PathType Container) -and (Test-Path -LiteralPath $installedBge -PathType Container)) {
            $stageArgs += @("-ModelSource", $installedBge)
        }
        & powershell @stageArgs
        if ($LASTEXITCODE -ne 0) { throw "stage-bge-model.ps1 failed with exit code $LASTEXITCODE" }
    }
    $built = Join-Path $InstallerDir "target\release\lunac-installer.exe"
    if (-not (Test-Path $built)) { throw "installer-v3 release binary not found: $built (run without -NoBuild)" }

    $installer = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-installer.exe" -f $Version)
    $staging = Join-Path ([IO.Path]::GetTempPath()) ("lunac-v3-sfx-" + [guid]::NewGuid().ToString("N"))
    $payload = Join-Path $staging "payload.zip"
    New-Item -ItemType Directory -Force -Path $staging | Out-Null
    try {
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::CreateFromDirectory(
            $unpacked,
            $payload,
            [IO.Compression.CompressionLevel]::Optimal,
            $false
        )

        # Single-file SFX: the installer stub followed by the payload zip. The
        # zip central directory stays at the end of the file, so the installer
        # can read its own executable as a zip archive. Stream both parts so a
        # large payload never has to fit in memory.
        $output = [IO.File]::Open($installer, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::None)
        try {
            foreach ($part in @($built, $payload)) {
                $input = [IO.File]::Open($part, [IO.FileMode]::Open, [IO.FileAccess]::Read, [IO.FileShare]::Read)
                try {
                    $input.CopyTo($output, 1048576)
                } finally {
                    $input.Dispose()
                }
            }
        } finally {
            $output.Dispose()
        }
    } finally {
        Remove-Item -Recurse -Force $staging -ErrorAction SilentlyContinue
    }

    # The release folder must hold only the standalone installer: drop
    # companion files staged by older builds.
    foreach ($stale in @("payload.zip", "WebView2Loader.dll")) {
        $path = Join-Path $ReleaseDir $stale
        if (Test-Path -LiteralPath $path) {
            Remove-Item -LiteralPath $path -Force
            Write-Host ("  Removed stale companion {0}" -f $stale) -ForegroundColor DarkGray
        }
    }
    Write-Host ("  Staged {0} (installer + appended payload.zip, no companion files)" -f (Split-Path -Leaf $installer)) -ForegroundColor DarkGray
}

function Set-LunacExecutableMetadata([string]$ExePath, [string]$Version) {
    $nodeExe = (Get-Command "node.exe" -ErrorAction SilentlyContinue).Source
    if (-not $nodeExe) { throw "node.exe not found on PATH." }
    $patcher = Join-Path $AppDir "scripts\patch-win-exe.js"
    $icon = Join-Path $AppDir "build\icon.ico"
    if (-not (Test-Path $patcher)) { throw "PE resource patcher not found: $patcher" }
    if (-not (Test-Path $icon)) { throw "app icon not found: $icon" }
    Invoke-Checked "Lunac.exe PE resources" $AppDir $nodeExe @(
        $patcher, "--exe", $ExePath, "--icon", $icon, "--version", $Version,
        "--file-description", "Lunac", "--product-name", "Lunac",
        "--original-filename", "Lunac.exe"
    )
}

function Assert-LunacExecutableMetadata([string]$ExePath) {
    $info = (Get-Item -LiteralPath $ExePath).VersionInfo
    if ($info.FileDescription -ne "Lunac") {
        throw "Lunac.exe FileDescription is '$($info.FileDescription)', expected 'Lunac'"
    }
    if ($info.ProductName -ne "Lunac") {
        throw "Lunac.exe ProductName is '$($info.ProductName)', expected 'Lunac'"
    }
    if ($info.OriginalFilename -ne "Lunac.exe") {
        throw "Lunac.exe OriginalFilename is '$($info.OriginalFilename)', expected 'Lunac.exe'"
    }
    Write-Host "  OK: Lunac.exe icon + VERSIONINFO (Task Manager shows Lunac)" -ForegroundColor Green
}

function Assert-PackagedContent([string]$Version) {
    $unpacked = Join-Path $ReleaseDir "win-unpacked"
    if (-not (Test-Path $unpacked)) { throw "win-unpacked not produced: $unpacked" }

    $required = @(
        "Lunac.exe",
        "resources\app.asar",
        "resources\lunac-daemon.exe",
        "resources\WebView2Loader.dll",
        "resources\pet\host.html",
        "extensions\local"
    )
    foreach ($rel in $required) {
        if (-not (Test-Path (Join-Path $unpacked $rel))) {
            throw "packaged app is missing: $rel"
        }
    }
    foreach ($junk in @("config", "state", "cache", "workspace", "data")) {
        if (Test-Path (Join-Path $unpacked $junk)) {
            throw "packaged app leaked a runtime directory: $junk"
        }
    }
    $marketDir = Join-Path $unpacked "extensions\market"
    if (Test-Path -LiteralPath $marketDir -PathType Container) {
        $allowedBgePrefix = (Join-Path $marketDir "ai\models\embedding\bge-small-zh-v1.5").ToLowerInvariant()
        $leakedFiles = Get-ChildItem -LiteralPath $marketDir -Recurse -File -ErrorAction SilentlyContinue | Where-Object {
            -not $_.FullName.ToLowerInvariant().StartsWith($allowedBgePrefix)
        }
        if ($leakedFiles -and $leakedFiles.Count -gt 0) {
            throw "packaged app leaked unexpected files under extensions\market: $($leakedFiles[0].FullName)"
        }
    }

    $setup = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-setup.exe" -f $Version)
    $portable = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-portable.exe" -f $Version)
    if (-not (Test-Path $setup)) { throw "NSIS installer not produced: $setup" }
    if (-not (Test-Path $portable)) { throw "portable executable not produced: $portable" }

    $installer = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-installer.exe" -f $Version)
    if (-not (Test-Path $installer)) { throw "installer-v3 executable not produced: $installer" }
    if ((Get-Item -LiteralPath $installer).Length -le 0) { throw "installer-v3 executable is empty: $installer" }
    # Standalone means no companion DLL or payload next to the executable.
    foreach ($companion in @("WebView2Loader.dll", "payload.zip")) {
        $path = Join-Path $ReleaseDir $companion
        if (Test-Path -LiteralPath $path) {
            throw "installer-v3 must be standalone but $companion sits beside it: $path"
        }
    }
    # The installer is stub + appended payload.zip. .NET Framework cannot read a
    # zip with a prepended stub, so copy the appended tail out and open that.
    $stub = Join-Path $InstallerDir "target\release\lunac-installer.exe"
    $stubLength = (Get-Item -LiteralPath $stub).Length
    $installerLength = (Get-Item -LiteralPath $installer).Length
    if ($installerLength -le $stubLength) { throw "installer-v3 has no appended payload: $installer" }
    $tempZip = Join-Path ([IO.Path]::GetTempPath()) ("lunac-v3-payload-" + [guid]::NewGuid().ToString("N") + ".zip")
    try {
        $input = [IO.File]::OpenRead($installer)
        try {
            $input.Seek($stubLength, [IO.SeekOrigin]::Begin) | Out-Null
            $output = [IO.File]::Open($tempZip, [IO.FileMode]::Create, [IO.FileAccess]::Write, [IO.FileShare]::None)
            try {
                $input.CopyTo($output)
            } finally {
                $output.Dispose()
            }
        } finally {
            $input.Dispose()
        }
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $archive = [IO.Compression.ZipFile]::OpenRead($tempZip)
        try {
            $entries = @{}
            foreach ($entry in $archive.Entries) {
                $entries[$entry.FullName.Replace('/', '\')] = $true
            }
            foreach ($rel in @("Lunac.exe", "resources\app.asar", "resources\lunac-daemon.exe", "resources\WebView2Loader.dll")) {
                if (-not $entries.ContainsKey($rel)) { throw "installer payload is missing: $rel" }
            }
        } finally {
            $archive.Dispose()
        }
    } finally {
        Remove-Item -Force $tempZip -ErrorAction SilentlyContinue
    }
    Write-Host "  OK: installer + portable + daemon/pet/default tools staged" -ForegroundColor Green
    Write-Host "  OK: installer-v3 is one standalone executable (embedded payload + WebView2Loader)" -ForegroundColor Green
}

function Invoke-PreservationCheck {
    $unpacked = Join-Path $ReleaseDir "win-unpacked"
    $exe = Join-Path $unpacked "Lunac.exe"
    $fixture = Join-Path ([IO.Path]::GetTempPath()) ("lunac-v3-upgrade-" + [guid]::NewGuid().ToString("N"))
    $log = Join-Path ([IO.Path]::GetTempPath()) ("lunac-v3-smoke-" + [guid]::NewGuid().ToString("N") + ".log")
    $err = $log + ".err"
    $utf8 = New-Object System.Text.UTF8Encoding($false)
    try {
        foreach ($dir in @("data", "config", "state", "extensions", "workspace", "cache", "logs")) {
            New-Item -ItemType Directory -Force -Path (Join-Path $fixture $dir) | Out-Null
        }
        [IO.File]::WriteAllText(
            (Join-Path $fixture "config\ai.json"),
            '{"key":"sk-preserve-upgrade","model":"keep-me"}',
            $utf8
        )
        [IO.File]::WriteAllBytes((Join-Path $fixture "state\mind.db"), [byte[]](1..64))
        [IO.File]::WriteAllBytes((Join-Path $fixture "state\chat.db"), [byte[]](65..128))
        foreach ($rel in @("data\sentinel.txt", "extensions\sentinel.txt", "workspace\sentinel.txt", "cache\sentinel.txt")) {
            [IO.File]::WriteAllText((Join-Path $fixture $rel), "v1-layout", $utf8)
        }
        $tracked = @(
            "config\ai.json",
            "state\mind.db",
            "state\chat.db",
            "data\sentinel.txt",
            "extensions\sentinel.txt",
            "workspace\sentinel.txt",
            "cache\sentinel.txt"
        )
        $before = @{}
        foreach ($rel in $tracked) {
            $before[$rel] = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $fixture $rel)).Hash
        }

        $previousData = $env:LUNAC_DATA_DIR
        $env:LUNAC_DATA_DIR = $fixture
        try {
            $proc = Start-Process -FilePath $exe -ArgumentList "--smoke" -PassThru -WindowStyle Hidden `
                -RedirectStandardOutput $log -RedirectStandardError $err
            if (-not $proc.WaitForExit(180000)) {
                Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
                throw "packaged smoke run timed out after 180s"
            }
            $proc.WaitForExit()
            $proc.Refresh()
            $output = if (Test-Path $log) { Get-Content $log -Raw -ErrorAction SilentlyContinue } else { "" }
            if ($output) { Write-Host $output.Trim() }
            $code = $proc.ExitCode
            if ($null -ne $code -and $code -ne 0) {
                if (Test-Path $err) { Get-Content $err -ErrorAction SilentlyContinue | Write-Host }
                throw "packaged smoke run failed (exit $code)"
            }
            if ($output -notmatch 'SMOKE_OK 200') {
                if (Test-Path $err) { Get-Content $err -ErrorAction SilentlyContinue | Write-Host }
                throw "packaged smoke did not report SMOKE_OK 200"
            }
        } finally {
            if ($null -eq $previousData) {
                Remove-Item Env:LUNAC_DATA_DIR -ErrorAction SilentlyContinue
            } else {
                $env:LUNAC_DATA_DIR = $previousData
            }
        }

        foreach ($rel in $tracked) {
            $after = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $fixture $rel)).Hash
            if ($before[$rel] -ne $after) {
                throw "silent-upgrade data changed: $rel"
            }
        }
        foreach ($dir in @("data", "config", "state", "extensions", "workspace", "cache", "logs")) {
            if (-not (Test-Path (Join-Path $fixture $dir))) {
                throw "R2 runtime bucket disappeared: $dir"
            }
        }
        Write-Host "  OK: config\ai.json + state\mind.db + state\chat.db unchanged across packaged run" -ForegroundColor Green
    } finally {
        Remove-Item -Recurse -Force $fixture -ErrorAction SilentlyContinue
        Remove-Item -Force $log, $err -ErrorAction SilentlyContinue
    }
}

Write-Host ""
Write-Host "========================================" -ForegroundColor Cyan
Write-Host "  Lunac v3 Release Build (Electron)"      -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

# -- 1. Pre-flight ----------------------------------------------------
Write-Host "[1/6] Pre-flight checks..." -ForegroundColor Yellow
$CargoExe = Resolve-Cargo
$RustcExe = Resolve-Rustc $CargoExe
if (-not $RustcExe) { throw "No usable rustc.exe found." }
$env:RUSTC = $RustcExe
$NpmExe = (Get-Command "npm.cmd" -ErrorAction SilentlyContinue).Source
if (-not $NpmExe) { throw "npm.cmd not found on PATH." }
$NodeExe = (Get-Command "node.exe" -ErrorAction SilentlyContinue).Source
if (-not $NodeExe) { throw "node.exe not found on PATH." }
# core-agent is still required, but only as a path dependency of lunac-daemon, so
# the daemon build needs its sources present. It produces no shipped executable.
if (-not (Test-Path (Join-Path $CoreAgent "Cargo.toml"))) { throw "core-agent not found: $CoreAgent" }
if (-not (Test-Path (Join-Path $DaemonDir "Cargo.toml"))) { throw "lunac-daemon not found: $DaemonDir" }
if (-not (Test-Path (Join-Path $InstallerDir "Cargo.toml"))) { throw "installer-v3 not found: $InstallerDir" }
if (-not (Test-Path $PkgPath)) { throw "package.json not found: $PkgPath" }

$pkgText = [IO.File]::ReadAllText($PkgPath)
$pkgVersion = ([regex]::Match($pkgText, '"version"\s*:\s*"([0-9]+\.[0-9]+\.[0-9]+)"')).Groups[1].Value
if (-not $pkgVersion) { throw "Cannot read version from $PkgPath" }
if ($Version) {
    if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') { throw "Version must look like x.y.z, got: $Version" }
    if ($Version -ne $pkgVersion) {
        Write-Host "  Version: $pkgVersion -> $Version (package.json + package-lock.json)" -ForegroundColor DarkGray
        $pkgText = $pkgText -replace '("version"\s*:\s*")[^"]+(")', ('${1}' + $Version + '${2}')
        [IO.File]::WriteAllText($PkgPath, $pkgText, (New-Object System.Text.UTF8Encoding($false)))
        if (Test-Path $LockPath) {
            $lockText = [IO.File]::ReadAllText($LockPath)
            $lockText = $lockText -replace '("version"\s*:\s*")[^"]+(")', ('${1}' + $Version + '${2}')
            [IO.File]::WriteAllText($LockPath, $lockText, (New-Object System.Text.UTF8Encoding($false)))
        }
        $pkgVersion = $Version
    }
} else {
    Write-Host "  Version: $pkgVersion (from package.json; pass -Version to override)" -ForegroundColor DarkGray
}
$Version = $pkgVersion
Write-Host "  cargo : $CargoExe" -ForegroundColor DarkGray
Write-Host "  rustc : $RustcExe" -ForegroundColor DarkGray
Write-Host "  node  : $NodeExe" -ForegroundColor DarkGray
Write-Host ""

# -- 2. Repo-scoped process stop --------------------------------------
Write-Host "[2/6] Stopping repo-local processes..." -ForegroundColor Yellow
Stop-RepoProcesses
Write-Host ""

# -- 3. Native binaries ----------------------------------------------
if (-not $NoBuild) {
    # core-agent is a library dependency of lunac-daemon now, so the daemon build
    # compiles it. Building core-agent on its own would produce an agent.exe that
    # nothing ships.
    Write-Host "[3/6] cargo build --release (lunac-daemon.exe + installer-v3)..." -ForegroundColor Yellow
    Invoke-Checked "lunac-daemon build" $DaemonDir $CargoExe @("build", "--release")
    Invoke-Checked "installer-v3 build" $InstallerDir $CargoExe @("build", "--release")

    $dll = Join-Path $Root "lunac-daemon\target\release\WebView2Loader.dll"
    if (-not (Test-Path $dll)) {
        $debugDll = Join-Path $Root "lunac-daemon\target\debug\WebView2Loader.dll"
        if (-not (Test-Path $debugDll)) { throw "WebView2Loader.dll not found (release or debug target)." }
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dll) | Out-Null
        Copy-Item $debugDll $dll -Force
        Write-Host "  Staged WebView2Loader.dll from the debug target" -ForegroundColor DarkGray
    }
} else {
    Write-Host "[3/6] -NoBuild: reusing release binaries" -ForegroundColor DarkGray
}
foreach ($rel in @(
    "lunac-daemon\target\release\lunac-daemon.exe",
    "installer-v3\target\release\lunac-installer.exe"
)) {
    if (-not (Test-Path (Join-Path $Root $rel))) { throw "missing release binary: $rel (run without -NoBuild)" }
}
Write-Host ""

# -- 4. Electron build + packaging ------------------------------------
if (-not $NoBuild) {
    Write-Host "[4/6] npm run build + electron-builder (NSIS + portable x64)..." -ForegroundColor Yellow
    if (-not (Test-Path (Join-Path $AppDir "node_modules"))) {
        Invoke-Checked "npm install" $AppDir $NpmExe @("install", "--no-audit", "--no-fund")
    }
    Invoke-Checked "npm run build" $AppDir $NpmExe @("run", "build")
    $builder = Join-Path $AppDir "node_modules\.bin\electron-builder.cmd"
    if (-not (Test-Path $builder)) { throw "electron-builder not installed: $builder" }
    Invoke-Checked "electron-builder win" $AppDir $builder @(
        "--win", "nsis", "portable", "--x64", "--publish", "never"
    )
} else {
    Write-Host "[4/6] -NoBuild: reusing app-electron\release" -ForegroundColor DarkGray
}
$packagedExe = Join-Path $ReleaseDir "win-unpacked\Lunac.exe"
if (Test-Path $packagedExe) {
    Set-LunacExecutableMetadata $packagedExe $Version
    Assert-LunacExecutableMetadata $packagedExe
}
Write-Host ""

# -- 5. Installer staging + content gate ------------------------------
Write-Host "[5/6] Staging installer-v3 + verifying packaged content..." -ForegroundColor Yellow
New-InstallerArtifacts $Version
Assert-PackagedContent $Version
Write-Host ""

# -- 6. Data preservation gate ----------------------------------------
if ($SkipSmoke) {
    Write-Host "[6/6] -SkipSmoke: data preservation check skipped" -ForegroundColor Yellow
} else {
    Write-Host "[6/6] Packaged smoke against a v1-shaped data dir..." -ForegroundColor Yellow
    Invoke-PreservationCheck
}
Write-Host ""

$setup = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-setup.exe" -f $Version)
$portable = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-portable.exe" -f $Version)
$installer = Join-Path $ReleaseDir ("Lunac-{0}-win-x64-installer.exe" -f $Version)
Write-Host "========================================" -ForegroundColor Cyan
Write-Host "  Build complete"                          -ForegroundColor Cyan
Write-Host "  $setup"                                -ForegroundColor White
Write-Host "  $portable"                             -ForegroundColor White
Write-Host "  $installer (standalone single file; no companion files)" -ForegroundColor White
Write-Host "========================================" -ForegroundColor Cyan
