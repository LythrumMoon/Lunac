# installer-v3/stage-bge-model.ps1 -- bundle the locally cached BAAI/bge-small-zh-v1.5
# embedding model into the installer payload directory.
#
# Reads the packaging manifest next to this script (bge-model-payload.json) and
# copies the model files into:
#     <PayloadRoot>\extensions\market\ai\models\embedding\bge-small-zh-v1.5\
# plus the MIT license into:
#     <PayloadRoot>\licenses\bge-small-zh-v1.5\LICENSE
#
# The model is an OPTIONAL asset: when the local cache is absent or incomplete
# (no ONNX weights / no tokenizer.json) the script prints a skip notice and
# exits 0, so the release build continues with the builtin-ngram fallback.
# Weights are NEVER committed to Git (see .gitignore); fetch them first with
# scripts/fetch-bge-small-zh.ps1.
#
# Wiring note: scripts/build-release-v3.ps1 should invoke this script after
# app-electron/release/win-unpacked is produced and before payload.zip is
# zipped; its "leaked runtime directory" assertion must allow-list
# extensions\market\ai\models\embedding\bge-small-zh-v1.5.
#
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.

param(
    # Installer payload directory (win-unpacked) to stage the model into.
    [string]$PayloadRoot = "",
    # Local model directory; defaults to the repository cache location.
    [string]$ModelSource = ""
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $PSCommandPath
$RepoRoot = Split-Path -Parent $ScriptDir
$ManifestPath = Join-Path $ScriptDir "bge-model-payload.json"

if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
    Write-Host "[stage-bge] manifest missing: $ManifestPath (skipped)" -ForegroundColor DarkGray
    exit 0
}
$manifest = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json

if ([string]::IsNullOrWhiteSpace($PayloadRoot)) {
    $PayloadRoot = Join-Path $RepoRoot "app-electron\release\win-unpacked"
}
if ([string]::IsNullOrWhiteSpace($ModelSource)) {
    $ModelSource = Join-Path $RepoRoot ($manifest.modelSource -replace "/", "\")
}
if (-not (Test-Path -LiteralPath $PayloadRoot -PathType Container)) {
    Write-Host "[stage-bge] payload root not found: $PayloadRoot (skipped)" -ForegroundColor DarkGray
    exit 0
}
if (-not (Test-Path -LiteralPath $ModelSource -PathType Container)) {
    Write-Host "[stage-bge] local model cache not found: $ModelSource (skipped)" -ForegroundColor DarkGray
    exit 0
}

# Weight file: first existing candidate among model.onnx / model_quantized.onnx.
$weights = $null
foreach ($candidate in @($manifest.weightCandidates)) {
    $path = Join-Path $ModelSource $candidate
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        $weights = $path
        break
    }
}
$required = @($manifest.requiredFiles)
$missing = @()
if (-not $weights) { $missing += ($manifest.weightCandidates -join "|") }
foreach ($name in $required) {
    if (-not (Test-Path -LiteralPath (Join-Path $ModelSource $name) -PathType Leaf)) {
        $missing += $name
    }
}
if ($missing.Count -gt 0) {
    Write-Host "[stage-bge] model cache incomplete (missing: $($missing -join ', ')) -- skipped" -ForegroundColor DarkGray
    exit 0
}

$targetDir = Join-Path $PayloadRoot ($manifest.targetDir -replace "/", "\")
New-Item -ItemType Directory -Path $targetDir -Force | Out-Null

$staged = 0
$files = @($weights)
foreach ($name in $required) { $files += (Join-Path $ModelSource $name) }
foreach ($name in @($manifest.optionalFiles)) {
    $path = Join-Path $ModelSource $name
    if (Test-Path -LiteralPath $path -PathType Leaf) { $files += $path }
}
foreach ($src in $files) {
    $dst = Join-Path $targetDir (Split-Path -Leaf $src)
    Copy-Item -LiteralPath $src -Destination $dst -Force
    $staged++
}

$licenseSource = Join-Path $RepoRoot ($manifest.licenseSource -replace "/", "\")
if (Test-Path -LiteralPath $licenseSource -PathType Leaf) {
    $targetLicense = Join-Path $PayloadRoot ($manifest.targetLicense -replace "/", "\")
    New-Item -ItemType Directory -Path (Split-Path -Parent $targetLicense) -Force | Out-Null
    Copy-Item -LiteralPath $licenseSource -Destination $targetLicense -Force
    $staged++
} else {
    Write-Host "[stage-bge] license file missing: $licenseSource" -ForegroundColor Yellow
}

$sizeMb = [math]::Round((Get-Item -LiteralPath $weights).Length / 1MB, 2)
Write-Host "[stage-bge] staged $($manifest.id) ($staged files, weights $(Split-Path -Leaf $weights) $sizeMb MB) -> $targetDir" -ForegroundColor Green
exit 0
