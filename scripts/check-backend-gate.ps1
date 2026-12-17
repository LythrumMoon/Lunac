# scripts/check-backend-gate.ps1
# 后端快速回归门禁（Plan A · P1-A）
#
# 一次跑完「改完 Rust 代码最该跑的那几步」：类型检查 + 三个 crate 的核心快速单测子集，
# 全绿打印 BACKEND_GATE_OK 并退出 0；任何一步失败立刻退出 1（失败后不再往下烧时间）。
#
# 用法:  powershell -ExecutionPolicy Bypass -File scripts\check-backend-gate.ps1
#        （或仓库根执行  npm run gate:backend）
#
# 注意:
#   - 纯 PowerShell 5.1 语法：不用 `&&` / `||`（5.1 不认），一律 if / $LASTEXITCODE。
#   - Cargo 一律 `-j 1`：Windows 上并行 rustc 容易被杀软/文件锁打断，串行更稳。
#   - 不联网：全部是 `cargo check` / `cargo test`，不拉新依赖（Cargo.lock 已锁定）。

$ErrorActionPreference = "Continue"

$root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrEmpty($root)) { $root = (Get-Location).Path }

# MinGW 工具链前置（Windows 上 reqwest/openssl 之类的构建脚本会找它）
$mingw = "D:\cc\toolchains\mingw64\bin"
if (Test-Path $mingw) {
  $env:PATH = "$mingw;$env:PATH"
}

$script:failed = 0
$script:warningCount = 0

function Write-Ok($m)   { Write-Host "  [ OK ] $m" -ForegroundColor Green }
function Write-Bad($m)  { Write-Host "  [FAIL] $m" -ForegroundColor Red }
function Write-Warn($m) { Write-Host "  [WARN] $m" -ForegroundColor Yellow }
function Write-Note($m) { Write-Host "         $m" -ForegroundColor DarkGray }

# 跑一步：`cargo @args` in `$dir`。返回 $true / $false。
function Invoke-CargoStep {
  param(
    [string]$Label,
    [string]$Dir,
    [string[]]$CargoArgs
  )
  Write-Host "[GATE] $Label"
  Write-Host "         cargo $($CargoArgs -join ' ')" -ForegroundColor DarkGray
  if (-not (Test-Path $Dir)) {
    Write-Bad "目录不存在: $Dir"
    return $false
  }
  Push-Location $Dir
  $lines = & cargo @CargoArgs 2>&1 | ForEach-Object { "$_" }
  $code = $LASTEXITCODE
  Pop-Location

  # 编译器警告也要报出来（门禁的验收标准是 0 警告）。
  $warns = @($lines | Where-Object { $_ -match '^\s*warning(\[|:)' })
  $errs  = @($lines | Where-Object { $_ -match '^\s*error(\[|:)' })
  if ($warns.Count -gt 0) {
    $script:warningCount += $warns.Count
    Write-Warn "$Label 有 $($warns.Count) 条编译器警告"
    $warns | Select-Object -First 6 | ForEach-Object { Write-Note $_ }
  }
  if ($code -ne 0) {
    Write-Bad "$Label 失败（退出码 $code）"
    $errs  | Select-Object -First 10 | ForEach-Object { Write-Note $_ }
    $lines | Select-Object -Last 25 | ForEach-Object { Write-Note $_ }
    return $false
  }
  Write-Ok "$Label"
  return $true
}

# 一步：`cargo test` 的某个测试名子集（filter 是测试全路径的子串）。
function Invoke-TestSubset {
  param(
    [string]$Label,
    [string]$Dir,
    [string]$Filter
  )
  $ok = Invoke-CargoStep -Label "$Label · $Filter" -Dir $Dir -CargoArgs @("test", "--lib", "-j", "1", $Filter)
  if (-not $ok) { $script:failed = 1 }
  return $ok
}

Write-Host ""
Write-Host "Lunac 后端快速回归门禁（BACKEND GATE）" -ForegroundColor Cyan
Write-Host "仓库根: $root"
Write-Host ""

$coreAgent  = Join-Path $root "core-agent"
$lunacCore  = Join-Path $root "crates\lunac-core"
$daemon     = Join-Path $root "lunac-daemon"

# ── 1. 类型检查（含测试代码）──────────────────────────────────────
if (-not (Invoke-CargoStep -Label "lunac-daemon: cargo check --tests" -Dir $daemon -CargoArgs @("check", "--tests", "-j", "1"))) {
  $script:failed = 1
  Write-Host ""
  Write-Bad "后端门禁未通过（类型检查失败）"
  exit 1
}

# ── 2. core-agent 快速单测子集 ────────────────────────────────────
foreach ($f in @("protocol", "quality_gates", "approval", "memory_candidates")) {
  if (-not (Invoke-TestSubset -Label "core-agent" -Dir $coreAgent -Filter $f)) {
    Write-Host ""
    Write-Bad "后端门禁未通过（core-agent · $f）"
    exit 1
  }
}

# ── 3. crates/lunac-core 快速单测子集 ─────────────────────────────
foreach ($f in @("computer_use", "model_pet")) {
  if (-not (Invoke-TestSubset -Label "lunac-core" -Dir $lunacCore -Filter $f)) {
    Write-Host ""
    Write-Bad "后端门禁未通过（lunac-core · $f）"
    exit 1
  }
}

# ── 4. lunac-daemon 快速单测子集 ──────────────────────────────────
foreach ($f in @("routes::pet", "format_explorer_select_arg")) {
  if (-not (Invoke-CargoStep -Label "lunac-daemon · $f" -Dir $daemon -CargoArgs @("test", "--bin", "lunac-daemon", "-j", "1", $f))) {
    $script:failed = 1
    Write-Host ""
    Write-Bad "后端门禁未通过（lunac-daemon · $f）"
    exit 1
  }
}

Write-Host ""
if ($script:warningCount -gt 0) {
  Write-Warn "全部门禁通过，但累计 $($script:warningCount) 条编译警告（标准是 0 警告）"
}
Write-Host "BACKEND_GATE_OK" -ForegroundColor Green
exit 0
