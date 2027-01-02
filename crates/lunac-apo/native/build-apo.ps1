#Requires -Version 5.1
<#
.SYNOPSIS
  构建原生 Windows System Effects APO：`lunac_apo_dsp.dll`（Rust cdylib）+ `lunac-apo.dll`（MSVC COM 壳）。
#>
param(
    [string]$OutDir = "d:\cc\lunac-master\lunac-daemon\target\release"
)
$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent (Split-Path -Parent (Split-Path -Parent (Split-Path -Parent $PSCommandPath)))
$nativeDir = Split-Path -Parent $PSCommandPath

Write-Host "[lunac-apo] 1/2 编译 Rust DSP 核心 cdylib (lunac_apo_dsp.dll)..."
$env:PATH = "d:\cc\toolchains\mingw64\bin;d:\cc\lunac-master\toolchains\mingw64\bin;" + $env:PATH
$env:CARGO_TARGET_DIR = Join-Path $repoRoot "lunac-daemon\target"
$prevPref = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
& cargo build --manifest-path (Join-Path $repoRoot "Cargo.toml") -p lunac-apo --release -j 2
$cargoExit = $LASTEXITCODE
$ErrorActionPreference = $prevPref
if ($cargoExit -ne 0) { throw "cargo build -p lunac-apo failed (exit $cargoExit)" }

$vcvars = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat'
if (-not (Test-Path $vcvars)) {
    throw "未找到 Visual Studio 2022 BuildTools vcvars64.bat：$vcvars"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$outDll = Join-Path $OutDir "lunac-apo.dll"
$cpp = Join-Path $nativeDir "lunac_apo.cpp"
$def = Join-Path $nativeDir "lunac_apo.def"
$objDir = Join-Path $env:TEMP "lunac-apo-obj"
New-Item -ItemType Directory -Force -Path $objDir | Out-Null

Write-Host "[lunac-apo] 2/2 编译 C++ COM 外壳 (lunac-apo.dll)..."
$cmdLine = "call `"$vcvars`" >nul && cl /nologo /utf-8 /O2 /EHsc /LD /MT /Fo`"$objDir\\`" `"$cpp`" /link /DEF:`"$def`" /OUT:`"$outDll`" ole32.lib uuid.lib advapi32.lib"
& cmd.exe /c $cmdLine
if ($LASTEXITCODE -ne 0) { throw "MSVC cl.exe failed (exit $LASTEXITCODE)" }

Write-Host "[lunac-apo] 构建成功："
Get-Item $outDll, (Join-Path $OutDir "lunac_apo_dsp.dll") | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize
