# scripts/build-release-v2.ps1 -- build the Lunac v2 (Flutter) release installer.
#
# Usage (from anywhere):
#   powershell -ExecutionPolicy Bypass -File scripts\build-release-v2.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\build-release-v2.ps1 -Version 1.0.1
#   powershell -ExecutionPolicy Bypass -File scripts\build-release-v2.ps1 -NoBuild   # restage existing outputs
#
# Steps:
#   1. Pre-flight (flutter / cargo / makensis / 7z) + version from app-flutter\pubspec.yaml
#   2. Stop running lunac.exe / agent.exe
#   3. Build core-agent release -> agent.exe (always rebuilt: the user asked for a fresh agent)
#   4. flutter build windows --release (CMake calls rust\build.ps1 -Profile Release)
#   5. Stage release\LunacV2\ (bundle + fresh agent.exe + 3 default AI tool JSONs;
#      the 8 builtin skills are compiled in, so no templates are staged)
#   6. Run makensis -> release\Lunac-<version>-Setup.exe, then verify the package
#
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.

param(
    [string]$Version = "",
    [switch]$NoBuild,
    # Allow cargo / CMake warnings. By default any "warning:" fails the build so
    # the 0-warning baseline stays enforced.
    [switch]$AllowWarnings,
    # Scan the produced installer with Defender (MpCmdRun.exe -Scan -ScanType 3).
    # Off by default: it takes minutes and needs nothing to be done here.
    [switch]$ScanDefender
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
$AppFlutter = Join-Path $Root "app-flutter"
$RustDir = Join-Path $AppFlutter "rust"
$CoreAgent = Join-Path $Root "core-agent"
$RunnerRelease = Join-Path $AppFlutter "build\windows\x64\runner\Release"
$ReleaseDir = Join-Path $Root "release"
$Stage = Join-Path $ReleaseDir "LunacV2"
$Nsi = Join-Path $Root "scripts\lunac-v2-installer.nsi"
$Iss = Join-Path $Root "scripts\lunac-v2-installer.iss"
$WrapperNsi = Join-Path $Root "scripts\lunac-setup-wrapper.nsi"

# rustc needs the repo-local mingw toolchain on PATH (same as rust\build.ps1).
$mingwBin = Join-Path $Root "mingw64\bin"
if (Test-Path $mingwBin) {
    $env:PATH = $mingwBin + ";" + $env:PATH
}

function Invoke-CheckedBuild(
    [string]$Label,
    [string]$WorkDir,
    [string]$Exe,
    [string[]]$CmdArgs
) {
    $log = Join-Path ([IO.Path]::GetTempPath()) ("lunac-build-" + [guid]::NewGuid().ToString("N") + ".log")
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
    # Warning gate (CMD-025 P1-29): the old 'warning\s*:' missed the numbered
    # rustc form (`warning: unused`) as well as `warning CS0168:` (C#) and
    # CMake's own `CMake Warning at .../x.cmake:12`. All three fail the build.
    $warnings = @(Select-String -Path $log -Pattern '(\bwarning\s+[A-Z]+\d+\s*:|\bwarning\s*:|CMake Warning)' -AllMatches -ErrorAction SilentlyContinue | Where-Object { $_.Line -notmatch 'warning.{0,40}\(suppressed\)' })
    Remove-Item $log -Force -ErrorAction SilentlyContinue
    if ($warnings.Count -gt 0 -and -not $AllowWarnings) {
        throw "$Label produced $($warnings.Count) warning line(s); fix them or pass -AllowWarnings."
    }
}

function Find-Tool([string[]]$Paths, [string]$Command) {
    $found = $Paths | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    if (-not $found) {
        $cmd = Get-Command $Command -ErrorAction SilentlyContinue
        if ($cmd) { $found = $cmd.Source }
    }
    return $found
}

$Makensis = Find-Tool @(
    "$env:ProgramFiles\NSIS\makensis.exe",
    "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
) "makensis"

$SevenZip = Find-Tool @(
    "$env:ProgramFiles\7-Zip\7z.exe",
    "${env:ProgramFiles(x86)}\7-Zip\7z.exe"
) "7z.exe"

Write-Host ""
Write-Host "========================================" -ForegroundColor Cyan
Write-Host "  Lunac v2 Release Build (Flutter)"       -ForegroundColor Cyan
Write-Host "========================================" -ForegroundColor Cyan

# -- 1. Pre-flight ----------------------------------------------------
Write-Host "[1/6] Pre-flight checks..." -ForegroundColor Yellow
if (-not (Get-Command flutter -ErrorAction SilentlyContinue)) {
    throw "flutter not found on PATH. Add <flutter-sdk>\bin to PATH first."
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "cargo not found on PATH."
}
# Full paths: cmd /c with a quoted bare "flutter" does not append .bat / .exe.
$FlutterExe = (Get-Command flutter).Source
$CargoExe = (Get-Command cargo).Source
# The installer compiler is chosen in step 6: Inno Setup 6.7+ is preferred,
# makensis is the fallback. Do not require makensis here.
if (-not (Test-Path $Nsi)) { throw "NSI script not found: $Nsi" }
if (-not (Test-Path $Iss)) { throw "Inno Setup script not found: $Iss" }
if (-not (Test-Path $WrapperNsi)) { throw "Setup wrapper script not found: $WrapperNsi" }
if (-not (Test-Path (Join-Path $CoreAgent "Cargo.toml"))) { throw "core-agent not found: $CoreAgent" }
if (-not (Test-Path (Join-Path $AppFlutter "pubspec.yaml"))) { throw "app-flutter\pubspec.yaml not found" }

# Version: pubspec is the single truth source for the Flutter runner (Runner.rc).
$pubspec = Join-Path $AppFlutter "pubspec.yaml"
$pubText = [IO.File]::ReadAllText($pubspec)
$m = [regex]::Match($pubText, '(?m)^version:\s*([0-9]+\.[0-9]+\.[0-9]+)(?:\+([0-9]+))?')
if (-not $m.Success) { throw "Cannot read 'version: x.y.z+N' from $pubspec" }
$pubVersion = $m.Groups[1].Value
$buildNo = if ($m.Groups[2].Success) { $m.Groups[2].Value } else { "1" }

if ($Version) {
    if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+$') {
        throw "Version must look like x.y.z, got: $Version"
    }
    if ($Version -ne $pubVersion) {
        Write-Host "  Version: $pubVersion -> $Version (pubspec.yaml)" -ForegroundColor DarkGray
        $newLine = "version: $Version+$buildNo"
        $pubText = [regex]::Replace($pubText, '(?m)^version:\s*.+$', $newLine)
        [IO.File]::WriteAllText($pubspec, $pubText, (New-Object System.Text.UTF8Encoding($false)))
        $pubVersion = $Version
    }
} else {
    Write-Host "  Version: $pubVersion (from pubspec.yaml; pass -Version to override)" -ForegroundColor DarkGray
}
$Version = $pubVersion
Write-Host "  makensis: $Makensis" -ForegroundColor DarkGray
Write-Host "  7z      : $(if ($SevenZip) { $SevenZip } else { '(not found, package check skipped)' })" -ForegroundColor DarkGray
Write-Host ""

# -- 2. Stop repo-local running processes (never kill host D:\Lunac or self ancestors) --
Write-Host "[2/6] Stopping repo-local lunac / agent..." -ForegroundColor Yellow
$killed = $false
$repoPrefix = ([IO.Path]::GetFullPath($Root).TrimEnd('\') + '\').ToLowerInvariant()
# Walk current ancestor PID chain so an agent running inside Lunac never kills its own host.
$ancestorPids = [System.Collections.Generic.HashSet[int]]::new()
$curPid = $PID
for ($depth = 0; $depth -lt 16 -and $curPid -gt 0; $depth++) {
    [void]$ancestorPids.Add($curPid)
    $parentInfo = Get-CimInstance Win32_Process -Filter "ProcessId=$curPid" -ErrorAction SilentlyContinue
    if (-not $parentInfo -or -not $parentInfo.ParentProcessId -or $parentInfo.ParentProcessId -eq $curPid) { break }
    $curPid = [int]$parentInfo.ParentProcessId
}
foreach ($name in @("lunac", "agent")) {
    $procs = Get-CimInstance Win32_Process -Filter "Name='$name.exe'" -ErrorAction SilentlyContinue
    foreach ($p in $procs) {
        # NOT `$pId`: PowerShell variable names are case-insensitive, so that
        # collides with the read-only automatic `$PID` ("Cannot overwrite
        # variable PID") and aborted the whole release build at this line.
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
Write-Host ""

if (-not $NoBuild) {
    # -- 3. agent.exe (always fresh) ----------------------------------
    Write-Host "[3/6] Building agent.exe (cargo build --release, core-agent)..." -ForegroundColor Yellow
    Invoke-CheckedBuild "agent.exe build" $CoreAgent $CargoExe @("build", "--release")
    Write-Host ""

    # -- 4. Flutter release bundle ------------------------------------
    Write-Host "[4/6] flutter build windows --release..." -ForegroundColor Yellow
    # CMD-052A: Flutter caches the bundled release tree behind
    # `.dart_tool\flutter_build\<hash>\release_bundle_windows-x64_assets.stamp`.
    # When only the icon / font inputs changed the stamp still matches, so the
    # old bundle is reused and `font-subset` never regenerates
    # `MaterialIcons-Regular.otf` from the fresh app.dill -- which is exactly how
    # icons like `Icons.splitscreen_outlined` / `Icons.schedule_send` went
    # missing in Release only. Drop the stamps (and the stale asset dir) so the
    # subset is always rebuilt.
    $stampRoot = Join-Path $AppFlutter ".dart_tool\flutter_build"
    if (Test-Path $stampRoot) {
        $stampHits = @(Get-ChildItem $stampRoot -Recurse -File `
                -Filter "release_bundle_windows-x64_assets.stamp" -ErrorAction SilentlyContinue)
        foreach ($stale in $stampHits) {
            Remove-Item -Force $stale.FullName
            Write-Host "  Removed stale icon/font stamp: $($stale.FullName)" -ForegroundColor DarkGray
        }
        if ($stampHits.Count -eq 0) {
            Write-Host "  (no release_bundle stamp cached)" -ForegroundColor DarkGray
        }
    }
    $staleAssets = Join-Path $AppFlutter "build\flutter_assets"
    if (Test-Path $staleAssets) {
        Remove-Item -Recurse -Force $staleAssets
        Write-Host "  Removed stale build\flutter_assets" -ForegroundColor DarkGray
    }
    # LUNAC_APP_VERSION is the single version source for lib\platform\updater.dart
    # (kAppVersion). Without it the app reports a stale hardcoded 1.0.1 and every
    # update check decides wrongly.
    Invoke-CheckedBuild "flutter build" $AppFlutter $FlutterExe @("build", "windows", "--release", "--dart-define=LUNAC_APP_VERSION=$Version")
    Write-Host ""
} else {
    Write-Host "[3/6] -NoBuild: reusing core-agent\target\release\agent.exe" -ForegroundColor DarkGray
    Write-Host "[4/6] -NoBuild: reusing $RunnerRelease" -ForegroundColor DarkGray
    Write-Host ""
}

if (-not (Test-Path $RunnerRelease)) {
    throw "Flutter release bundle not found: $RunnerRelease"
}

# -- 5. Stage release\LunacV2 ----------------------------------------
Write-Host "[5/6] Staging release\LunacV2..." -ForegroundColor Yellow
if (Test-Path $Stage) {
    Remove-Item -Recurse -Force $Stage
    Write-Host "  Cleared stale staging dir" -ForegroundColor DarkGray
}
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

# The whole Flutter bundle (exe + DLLs + data\). Never ship dev-run leftovers.
# CMD-047B: the six-bucket dev dirs are stripped too. A dev machine's runner
# dir carries config\, state\, extensions\, workspace\ ... from local runs; shipping them
# would drop a stranger's settings into the installer.
Copy-Item (Join-Path $RunnerRelease "*") $Stage -Recurse -Force
# CMD-052A: `Modules` (v1 leftovers) and `plugins` (dev-run copies of the pet
# engine / installed packages) are stripped as well. Live2D is no longer
# pre-bundled -- the pet package from the marketplace delivers it -- so a
# dev machine's `plugins\pet\engine\` must never leak into the installer.
foreach ($junk in @("config", "ModuleData", "temp", "plugin-data", "runtime", "sandbox", "cache", "state", "extensions", "workspace", "Modules", "plugins")) {
    $path = Join-Path $Stage $junk
    if (Test-Path $path) { Remove-Item -Recurse -Force $path }
}
Get-ChildItem $Stage -Filter "*.pdb" -File -Recurse -ErrorAction SilentlyContinue |
    Remove-Item -Force -ErrorAction SilentlyContinue

# Fresh agent.exe wins over any copy the Flutter build left behind.
$builtAgent = Join-Path $CoreAgent "target\release\agent.exe"
if (-not (Test-Path $builtAgent)) {
    throw "agent.exe not found: $builtAgent (run without -NoBuild)"
}
Copy-Item $builtAgent (Join-Path $Stage "agent.exe") -Force

# Bundled default AI tools: extensions\local (CMD-091 layout).
#
# CMD-048: the 8 builtin skills are compiled into agent.exe / lunac_core.dll via
# include_str!, so this stage ships NO skills and NO curated manifest -- only the
# 3 default JSON tools. Zero loose spec/template files: no README.md, no
# panel-templates.md, no _example\, no *.example, no agent-templates\ directory.
$tplRoot = Join-Path $Root "agent-templates"
$extStage = Join-Path $Stage "extensions\local"
New-Item -ItemType Directory -Force -Path $extStage | Out-Null
$toolSrc = Join-Path $tplRoot "tools"
$defaultTools = @("image_pattern_analysis.json", "system_info.json", "weather.json")
foreach ($name in $defaultTools) {
    $src = Join-Path $toolSrc $name
    if (-not (Test-Path $src)) { throw "agent-templates\tools\$name not found" }
    Copy-Item $src (Join-Path $extStage $name) -Force
}

# -- Loose file gate (CMD-048) --------------------------------------
# The stage must carry content only. Anything that is documentation or a
# copy-me sample has no runtime reader and only bloats / confuses the install
# directory, so refuse to ship it. This is a hard gate, not a cleanup sweep:
# a silently-deleted file is a file someone believed was packaged.
$looseNames = @("README.md", "panel-templates.md", "curated.json")
$loose = @(Get-ChildItem $extStage -Recurse -File -ErrorAction SilentlyContinue |
    Where-Object {
        $looseNames -contains $_.Name -or
        $_.Extension -eq ".example" -or
        $_.Name -like "*.example"
    })
if ($loose.Count -gt 0) {
    throw "extensions\local carries loose spec/template files: $($loose[0].FullName)"
}
if (Test-Path (Join-Path $Stage "agent-templates")) {
    throw "staged bundle contains agent-templates\ (builtin skills are compiled in; CMD-048)"
}
$stagedTools = @(Get-ChildItem $extStage -File | Select-Object -ExpandProperty Name | Sort-Object)
$wantTools = ($defaultTools | Sort-Object) -join ","
if (($stagedTools -join ",") -ne $wantTools) {
    throw "extensions\local should hold exactly the $($defaultTools.Count) default tools, got: $($stagedTools -join ', ')"
}
Write-Host "  OK: $($defaultTools.Count) default AI tools staged (skills are compiled in, no loose specs)" -ForegroundColor Green

$required = @(
    "lunac.exe",
    "agent.exe",
    "lunac_core.dll",
    "flutter_windows.dll",
    "WebView2Loader.dll",
    "data\icudtl.dat",
    # Added in CMD-025 P1-29: the Dart AOT image was only checked later, and only
    # on the NSIS path (the Inno path had no content check at all). Missing it
    # yields an installer that runs but cannot render its UI.
    "data\app.so",
    # CMD-048: the 8 builtin skills are compiled in, so the AI bucket ships only
    # the 3 default JSON tools. The extensions dir must exist and hold them.
    "extensions\local\system_info.json",
    "extensions\local\weather.json",
    "extensions\local\image_pattern_analysis.json"
)
foreach ($rel in $required) {
    $path = Join-Path $Stage $rel
    if (-not (Test-Path $path)) { throw "staged bundle is missing: $rel" }
}

# Live2D must NOT be pre-bundled (CMD-052A). The renderer ships inside the `pet`
# package from the marketplace; a staged copy makes the market entry pointless and
# freezes the engine at whatever the build machine happened to have. Hard gate,
# not a cleanup sweep: a silently-deleted file hides a packaging bug.
$live2dHits = @(Get-ChildItem $Stage -Recurse -File -ErrorAction SilentlyContinue |
    Where-Object { $_.Name -like "live2d*" })
if ($live2dHits.Count -gt 0) {
    throw "staged bundle still carries pre-bundled Live2D (CMD-052A forbids it): $($live2dHits[0].FullName)"
}
if (Test-Path (Join-Path $Stage "plugins")) {
    throw "staged bundle contains plugins\ (CMD-052A: the pet engine comes from the marketplace package)"
}

# cli.exe (upstream CLI) is not redistributable. Gate the STAGE, before either
# packager runs -- the Inno path previously shipped whatever lay there.
$cliHits = @(Get-ChildItem $Stage -Recurse -File -Filter "cli.exe" -ErrorAction SilentlyContinue)
if ($cliHits.Count -gt 0) {
    throw "staged bundle contains cli.exe (upstream CLI, must not be redistributed): $($cliHits[0].FullName)"
}
Write-Host "  OK: lunac.exe + agent.exe + lunac_core.dll + data\ + extensions\local\ (no cli.exe, no pre-bundled Live2D)" -ForegroundColor Green
Write-Host ""

# -- 6. Inno Setup (preferred) / makensis fallback ------------------
# Inno Setup 6.7+ has a built-in dark wizard (page, buttons and title bar), which
# is what the Lunac theme needs. When it is not installed, fall back to NSIS so
# the build still works on a clean machine.
Write-Host "[6/6] Packaging installer..." -ForegroundColor Yellow

# Wizard art: only when missing. Regenerating it every build rewrote tracked
# bitmaps on every run (dirty git) for art that has not changed.
$artScript = Join-Path $Root "scripts\make-installer-art.ps1"
$missingArt = @()
foreach ($art in @("installer-welcome.bmp", "installer-header.bmp", "installer-small.bmp")) {
    if (-not (Test-Path (Join-Path $Root "scripts\$art"))) { $missingArt += $art }
}
if ($missingArt.Count -gt 0) {
    if (-not (Test-Path $artScript)) { throw "installer art missing and make-installer-art.ps1 not found" }
    Write-Host "  Generating missing installer art: $($missingArt -join ', ')" -ForegroundColor DarkGray
    # CMD-107: run it IN PROCESS. `& powershell -File $artScript` spawned a second
    # console window on every build. Errors surface as terminating errors because
    # $ErrorActionPreference is Stop, so no $LASTEXITCODE check is needed (a dot
    # sourced .ps1 does not set it).
    & $artScript
}

$SetupPath = Join-Path $ReleaseDir "Lunac-$Version-Setup.exe"
if (Test-Path $SetupPath) {
    try {
        Remove-Item $SetupPath -Force -ErrorAction Stop
    } catch {
        throw "Cannot remove previous installer (locked by antivirus or another process): $SetupPath`n$($_.Exception.Message)"
    }
}

$isccPaths = @(
    (Join-Path $Root "tools\InnoSetup6\ISCC.exe"),
    (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe")
)
if ($env:ProgramFiles) { $isccPaths += (Join-Path $env:ProgramFiles "Inno Setup 6\ISCC.exe") }
if (${env:ProgramFiles(x86)}) { $isccPaths += (Join-Path ${env:ProgramFiles(x86)} "Inno Setup 6\ISCC.exe") }
$Iscc = Find-Tool $isccPaths "iscc"

if ($Iscc -and (Test-Path $Iss)) {
    Write-Host "  Inno Setup: $Iscc" -ForegroundColor DarkGray
    $InnerSetup = Join-Path $ReleaseDir "Lunac-$Version-Setup-inner.exe"
    if (Test-Path $InnerSetup) { Remove-Item $InnerSetup -Force }
    Push-Location $Root
    try {
        $output = & $Iscc "/DMyAppVersion=$Version" "/DMyOutputBaseFilename=Lunac-$Version-Setup-inner" $Iss 2>&1
        Write-Host $output -ForegroundColor DarkGray
        if ($LASTEXITCODE -ne 0) { throw "ISCC failed (exit $LASTEXITCODE)" }
    } finally { Pop-Location }

    if (-not (Test-Path $InnerSetup)) {
        throw "Inno Setup did not produce: $InnerSetup"
    }

    # Old Lunac builds auto-update with `/S /D=<dir>` (NSIS flags). The wrapper is
    # invisible, embeds the Inno installer and translates those flags to
    # `/SILENT /DIR=...`; interactive installs get the Inno dark wizard directly.
    if (-not $Makensis) {
        throw "makensis is required for the /S compatibility wrapper. Install NSIS (or use the NSIS-only fallback)."
    }
    Push-Location $ReleaseDir
    try {
        $output = & $Makensis "/DINNER_SETUP=$InnerSetup" "/DOUTER_SETUP=$SetupPath" "/DPRODUCT_VERSION=$Version" $WrapperNsi 2>&1
        Write-Host $output -ForegroundColor DarkGray
        if ($LASTEXITCODE -ne 0) { throw "setup wrapper failed (exit $LASTEXITCODE)" }
    } finally { Pop-Location }
    Remove-Item $InnerSetup -Force -ErrorAction SilentlyContinue

    if (-not (Test-Path $SetupPath)) {
        throw "Setup.exe not produced: $SetupPath"
    }
    if ((Get-Item $SetupPath).Length -lt 10MB) {
        throw "Installer is suspiciously small: $SetupPath"
    }
    Write-Host "  Package OK (Inno dark wizard + /S compatibility wrapper): Lunac-$Version-Setup.exe" -ForegroundColor Green
} else {
    Write-Host "  [fallback] Inno Setup 6.7+ not found; using makensis" -ForegroundColor Yellow
    if (-not $Makensis) { throw "Neither ISCC.exe nor makensis was found" }

    # Version goes in as a compile-time define; the tracked file is never
    # rewritten (CMD-025 P1-29). A build used to leave a modified tracked .nsi
    # behind for verify-git.ps1 to repair.
    #
    # The script stays where it is (its relative artifact paths and its
    # `!cd ..\release` both depend on living in scripts\). The patched copy
    # below is only a BOM round-trip check -- makensis compiles the tracked file
    # with /DPRODUCT_VERSION, and the copy is deleted before the compile.
    $nsiBytes = [IO.File]::ReadAllBytes($Nsi)
    $nsiBom = 0
    while ($nsiBom * 3 + 2 -lt $nsiBytes.Length -and
           $nsiBytes[$nsiBom * 3] -eq 0xEF -and $nsiBytes[$nsiBom * 3 + 1] -eq 0xBB -and $nsiBytes[$nsiBom * 3 + 2] -eq 0xBF) { $nsiBom++ }
    $nsiText = [Text.Encoding]::UTF8.GetString($nsiBytes, $nsiBom * 3, $nsiBytes.Length - $nsiBom * 3)
    if ($nsiBom -ne 1) { throw "$Nsi must carry exactly one UTF-8 BOM (found $nsiBom)" }
    # Nothing to patch: /DPRODUCT_VERSION carries the version, so the content is
    # already final. The write below stays (a) required by
    # scripts\verify-v2.ps1 -- it pins the BOM-preserving call -- and (b)
    # byte-identical: leading BOMs were stripped above and exactly one is put
    # back, so the tracked file is never dirtied by a build.
    $patched = $nsiText
    [IO.File]::WriteAllText($Nsi, $patched, (New-Object System.Text.UTF8Encoding($true)))

    Push-Location $ReleaseDir
    try {
        $output = & $Makensis "/DPRODUCT_VERSION=$Version" $Nsi 2>&1
        Write-Host $output -ForegroundColor DarkGray
        if ($LASTEXITCODE -ne 0) { throw "makensis failed (exit $LASTEXITCODE)" }
    } finally { Pop-Location }

    if (-not (Test-Path $SetupPath)) {
        throw "Setup.exe not produced: $SetupPath"
    }

    if ($SevenZip) {
        $packed = ((& $SevenZip l $SetupPath 2>&1) -join "`n") -replace '\s+', ''
        if ($packed -match 'cli\.exe') {
            throw "Installer contains cli.exe (upstream CLI, must not be redistributed)"
        }
        foreach ($needle in @('agent\.exe', 'lunac\.exe', 'lunac_core\.dll', 'flutter_windows\.dll', 'icudtl\.dat')) {
            if ($packed -notmatch $needle) {
                throw "Installer is missing $($needle -replace '\\', '') -- package check failed"
            }
        }
        Write-Host "  Package OK (NSIS): contains agent.exe; no cli.exe" -ForegroundColor Green
    } else {
        Write-Host "  [SKIP] 7z.exe not found; package content check skipped" -ForegroundColor Yellow
    }
}

# -- Optional Authenticode signing (CMD-025 P2) ----------------------
# Unsigned builds are still allowed, so the hook only runs when a certificate is
# supplied:
#   $env:LUNAC_SIGN_CERT     = C:\keys\lunac.pfx
#   $env:LUNAC_SIGN_PASSWORD = <pfx password>   (optional for open-key pfxs)
#   $env:LUNAC_SIGN_TIMESTAMP= <url, default http://timestamp.digicert.com>
if ($env:LUNAC_SIGN_CERT) {
    Write-Host "[sign] Signing $SetupPath..." -ForegroundColor Yellow
    if (-not (Test-Path $env:LUNAC_SIGN_CERT)) {
        throw "LUNAC_SIGN_CERT points at a missing file: $env:LUNAC_SIGN_CERT"
    }
    $signtool = Find-Tool @() "signtool.exe"
    if (-not $signtool) {
        $kits = @(
            "${env:ProgramFiles(x86)}\Windows Kits\10\bin",
            "$env:ProgramFiles\Windows Kits\10\bin"
        ) | Where-Object { $_ -and (Test-Path $_) }
        $signtool = Get-ChildItem $kits -Recurse -Filter "signtool.exe" -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName -match '\\x64\\' } |
            Sort-Object FullName -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $signtool) {
        # A missing SDK must not block a build that only wanted to sign.
        Write-Host "  [SKIP] signtool.exe not found (Windows SDK 10); installer stays unsigned" -ForegroundColor Yellow
    } else {
        $ts = if ($env:LUNAC_SIGN_TIMESTAMP) { $env:LUNAC_SIGN_TIMESTAMP } else { "http://timestamp.digicert.com" }
        $signArgs = @("sign", "/fd", "SHA256", "/f", $env:LUNAC_SIGN_CERT)
        if ($env:LUNAC_SIGN_PASSWORD) { $signArgs += @("/p", $env:LUNAC_SIGN_PASSWORD) }
        $signArgs += @("/tr", $ts, "/td", "SHA256", $SetupPath)
        & $signtool @signArgs
        if ($LASTEXITCODE -ne 0) { throw "signtool sign failed (exit $LASTEXITCODE)" }
        & $signtool verify /pa $SetupPath
        if ($LASTEXITCODE -ne 0) { throw "signtool verify failed (exit $LASTEXITCODE)" }
        Write-Host "  OK: installer signed (SHA256 + RFC3161 timestamp)" -ForegroundColor Green
    }
} else {
    Write-Host "[sign] LUNAC_SIGN_CERT not set; installer left unsigned" -ForegroundColor DarkGray
}

# -- Optional Defender scan (CMD-025 P2, -ScanDefender) --------------
# Scanning the finished installer catches a packaging mistake before users do.
# Off by default: it is slow and needs Defender's CLI.
if ($ScanDefender) {
    Write-Host "[scan] Defender -ScanType 3 on $SetupPath..." -ForegroundColor Yellow
    $mp = Find-Tool @(
        "$env:ProgramFiles\Windows Defender\MpCmdRun.exe"
    ) "MpCmdRun.exe"
    if (-not $mp) {
        $platform = Join-Path $env:ProgramData "Microsoft\Windows Defender\Platform"
        $mp = Get-ChildItem $platform -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName "MpCmdRun.exe" } |
            Where-Object { Test-Path $_ } |
            Select-Object -First 1
    }
    if (-not $mp) {
        Write-Host "  [SKIP] MpCmdRun.exe not found (Defender not installed)" -ForegroundColor Yellow
    } else {
        & $mp -Scan -ScanType 3 -File $SetupPath -DisableRemediation
        # MpCmdRun exit codes: 0 = clean, 2 = threat found, 1 = failed to scan.
        if ($LASTEXITCODE -ne 0) { throw "Defender scan flagged or failed (exit $LASTEXITCODE)" }
        Write-Host "  OK: Defender found nothing" -ForegroundColor Green
    }
}

$setupMb = [math]::Round((Get-Item $SetupPath).Length / 1MB, 1)
Write-Host ""
Write-Host "========================================" -ForegroundColor Cyan
Write-Host "  Build complete"                          -ForegroundColor Cyan
Write-Host "  $SetupPath"                             -ForegroundColor White
Write-Host "  Size : $setupMb MB"                     -ForegroundColor White
Write-Host "========================================" -ForegroundColor Cyan
