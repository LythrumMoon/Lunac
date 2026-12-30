# scripts/fetch-bge-small-zh.ps1 -- fetch + verify BAAI/bge-small-zh-v1.5.
#
# Downloads the ONNX embedding weights (model.onnx or the INT8 quantized
# variant) and tokenizer.json into the local embedding model directory, then
# writes a canonical manifest.json (id / dim 512 / maxTokens 512 / MIT /
# sha256). The weights are NEVER meant to live in the Git source tree: the
# default target is the installed Lunac root.
#
# Sources (in order for -Source auto):
#   huggingface  https://huggingface.co/BAAI/bge-small-zh-v1.5/resolve/main/...
#   hf-mirror    https://hf-mirror.com/BAAI/bge-small-zh-v1.5/resolve/main/...
#   github       GitHub Releases fallback (override with -GitHubBaseUrl)
#
# Idempotent: files whose SHA-256 already matches manifest.json (or
# -ExpectedWeightsSha256) are skipped without downloading. JSON is always
# written as UTF-8 without BOM.
#
# ASCII only: PowerShell 5.1 decodes BOM-less UTF-8 as GBK.

param(
    [string]$TargetDir = "D:\Lunac\extensions\market\ai\models\embedding\bge-small-zh-v1.5",
    [ValidateSet("auto", "huggingface", "hf-mirror", "github")]
    [string]$Source = "auto",
    # "model.onnx" (default, full precision) or "model_quantized.onnx" (INT8).
    [ValidateSet("model.onnx", "model_quantized.onnx")]
    [string]$Variant = "model.onnx",
    # GitHub Releases base URL used by the "github" fallback source.
    [string]$GitHubBaseUrl = "https://github.com/lunac-ai/lunac-models/releases/download/bge-small-zh-v1.5",
    # Optional expected weight SHA-256 (64 hex chars); empty = trust manifest.
    [string]$ExpectedWeightsSha256 = "",
    [switch]$Force
)

$ErrorActionPreference = "Stop"

$ModelId = "bge-small-zh-v1.5"
$Dim = 512
$MaxTokens = 512
$License = "MIT"

function Get-Sha256Hex([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $sha = [System.Security.Cryptography.SHA256]::Create()
        try {
            $bytes = $sha.ComputeHash($stream)
        } finally {
            $sha.Dispose()
        }
    } finally {
        $stream.Dispose()
    }
    return ([BitConverter]::ToString($bytes) -replace "-", "").ToLowerInvariant()
}

function Write-JsonUtf8NoBom([string]$Path, $Object) {
    $json = $Object | ConvertTo-Json -Depth 6
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    $tmp = "$Path.tmp"
    [System.IO.File]::WriteAllText($tmp, $json + "`n", $utf8NoBom)
    Move-Item -LiteralPath $tmp -Destination $Path -Force
}

function Get-SourceBases([string]$Name) {
    $xenovaHf = "https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main"
    $xenovaMirror = "https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main"
    $hf = "https://huggingface.co/BAAI/bge-small-zh-v1.5/resolve/main"
    $mirror = "https://hf-mirror.com/BAAI/bge-small-zh-v1.5/resolve/main"
    switch ($Name) {
        "huggingface" { return @($xenovaHf, $hf) }
        "hf-mirror"   { return @($xenovaMirror, $mirror, $xenovaHf, $hf) }
        "github"      { return @($GitHubBaseUrl.TrimEnd("/")) }
        default       { return @($xenovaHf, $xenovaMirror, $hf, $mirror, $GitHubBaseUrl.TrimEnd("/")) }
    }
}

function Get-RemoteCandidates([string]$File, [string]$Name) {
    $out = @()
    foreach ($base in (Get-SourceBases $Name)) {
        if ($Name -eq "auto" -or $Name -eq "github") {
            if ($base -like "https://github.com/*") {
                $out += "$base/$File"
                continue
            }
        }
        # HuggingFace repos keep the ONNX graph under onnx/.
        if ($File -like "*.onnx") {
            $out += "$base/onnx/$File"
        }
        $out += "$base/$File"
    }
    return $out
}

function Invoke-DownloadFile([string]$File, [string]$Destination, [string]$SourceName) {
    $candidates = Get-RemoteCandidates $File $SourceName
    $curlExe = (Get-Command "curl.exe" -ErrorAction SilentlyContinue).Source
    foreach ($url in $candidates) {
        $partial = "$Destination.part"
        try {
            Write-Host "[fetch-bge] GET $url"
            if ($curlExe) {
                & $curlExe -fSL --connect-timeout 20 --max-time 600 -o $partial $url
                if ($LASTEXITCODE -ne 0) {
                    throw "curl exited with code $LASTEXITCODE"
                }
            } else {
                $progress = $ProgressPreference
                $ProgressPreference = "SilentlyContinue"
                try {
                    Invoke-WebRequest -Uri $url -OutFile $partial -UseBasicParsing -TimeoutSec 600
                } finally {
                    $ProgressPreference = $progress
                }
            }
            if (-not (Test-Path -LiteralPath $partial) -or (Get-Item -LiteralPath $partial).Length -le 0) {
                throw "empty download"
            }
            Move-Item -LiteralPath $partial -Destination $Destination -Force
            return $true
        } catch {
            Write-Host "[fetch-bge]   failed: $($_.Exception.Message)" -ForegroundColor Yellow
            if (Test-Path -LiteralPath $partial) {
                Remove-Item -LiteralPath $partial -Force -ErrorAction SilentlyContinue
            }
        }
    }
    return $false
}

function Test-NeedDownload([string]$Path, [string]$ExpectedSha) {
    if ($Force) { return $true }
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) { return $true }
    if ((Get-Item -LiteralPath $Path).Length -le 0) { return $true }
    if ([string]::IsNullOrWhiteSpace($ExpectedSha)) { return $false }
    $actual = Get-Sha256Hex $Path
    if ($actual -eq $ExpectedSha.ToLowerInvariant()) {
        Write-Host "[fetch-bge] skip (sha256 ok): $Path" -ForegroundColor DarkGray
        return $false
    }
    Write-Host "[fetch-bge] sha256 mismatch, re-downloading: $Path" -ForegroundColor Yellow
    return $true
}

New-Item -ItemType Directory -Path $TargetDir -Force | Out-Null
$manifestPath = Join-Path $TargetDir "manifest.json"
$existing = $null
if (Test-Path -LiteralPath $manifestPath -PathType Leaf) {
    try {
        $existing = Get-Content -LiteralPath $manifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
    } catch {
        $existing = $null
    }
}

$expectedWeights = $ExpectedWeightsSha256.Trim().ToLowerInvariant()
if ([string]::IsNullOrWhiteSpace($expectedWeights) -and $existing -and $existing.sha256) {
    $expectedWeights = ([string]$existing.sha256).Trim().ToLowerInvariant()
}

# 1) Weights: model.onnx (or the INT8 quantized variant).
$weightsPath = Join-Path $TargetDir $Variant
if (Test-NeedDownload $weightsPath $expectedWeights) {
    if (-not (Invoke-DownloadFile $Variant $weightsPath $Source)) {
        Write-Host "[fetch-bge] failed to download $Variant from any source" -ForegroundColor Red
        exit 1
    }
}
$weightsSha = Get-Sha256Hex $weightsPath
if (-not [string]::IsNullOrWhiteSpace($expectedWeights) -and $weightsSha -ne $expectedWeights) {
    Write-Host "[fetch-bge] sha256 mismatch after download: expected $expectedWeights, got $weightsSha" -ForegroundColor Red
    exit 1
}

# 2) Tokenizer: tokenizer.json (never changes upstream, still verified by re-download if missing).
$tokenizerPath = Join-Path $TargetDir "tokenizer.json"
if (Test-NeedDownload $tokenizerPath "") {
    if (-not (Invoke-DownloadFile "tokenizer.json" $tokenizerPath $Source)) {
        Write-Host "[fetch-bge] failed to download tokenizer.json from any source" -ForegroundColor Red
        exit 1
    }
}
$tokenizerSha = Get-Sha256Hex $tokenizerPath

# 3) Canonical manifest.json (UTF-8, no BOM).
$manifest = [ordered]@{
    id         = $ModelId
    model_id   = $ModelId
    backend    = "onnx"
    file       = $Variant
    weights    = $Variant
    tokenizer  = "tokenizer.json"
    dim        = $Dim
    maxTokens  = $MaxTokens
    license    = $License
    sha256     = $weightsSha
    tokenizerSha256 = $tokenizerSha
    source     = $Source
    files      = @($Variant, "tokenizer.json")
    updatedAt  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
}
Write-JsonUtf8NoBom $manifestPath $manifest

$sizeMb = [math]::Round((Get-Item -LiteralPath $weightsPath).Length / 1MB, 2)
Write-Host "[fetch-bge] ready: $TargetDir"
Write-Host "[fetch-bge] weights=$Variant ($sizeMb MB, sha256=$($weightsSha.Substring(0, 12))) tokenizer=tokenizer.json"
Write-Host "[fetch-bge] manifest -> $manifestPath (UTF-8 no BOM)"
exit 0
