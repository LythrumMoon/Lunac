# scripts/hot-deploy.ps1 -- Release 运行态一键热推（包 2）
#
# 把编译好的前端 `app-electron/dist/renderer` 与后端 `lunac-daemon.exe` 原子写入已安装的
# Lunac 根目录：
#   * 前端 -> <TargetDir>\cache\hot-renderer\v<yyyyMMdd-HHmmss>\  + 原子写 current.json
#   * 后端 -> <TargetDir>\resources\lunac-daemon.exe.staging
#
# 绝不强杀运行中的 Lunac.exe / lunac-daemon.exe（§禁用 6.64）：Electron 主进程按
# `current.json` 轮询并只在空闲时切前端；后端 staging 由主进程在无活跃 agent 回合时
# 原子替换，失败自动回滚到 .old。

param(
  [string]$TargetDir = "D:\Lunac",
  [switch]$RendererOnly,
  [switch]$DaemonOnly,
  # 强制重打主壳暂存（resources\app.asar.staging）：即使主壳源码看起来没变。
  [switch]$IncludeAsar,
  # 本地缓存的 bge-small-zh-v1.5 模型目录（含 model.onnx/model_quantized.onnx +
  # tokenizer.json）；为空时探测仓库内 extensions\market\ai\models\embedding\。
  # 缓存目录不存在则静默跳过，绝不阻断热推。
  [string]$EmbeddingModelSource = ""
)

$ErrorActionPreference = "Stop"

if ($RendererOnly -and $DaemonOnly) {
  Write-Host "[hot-deploy] -RendererOnly 与 -DaemonOnly 不能同时使用" -ForegroundColor Red
  exit 1
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$rendererSource = Join-Path $repoRoot "app-electron\dist\renderer"
$rendererIndex = Join-Path $rendererSource "index.html"
$daemonSource = Join-Path $repoRoot "lunac-daemon\target\release\lunac-daemon.exe"
# D4: 音频引擎产物与 daemon 共用同一份 CARGO_TARGET_DIR（lunac-daemon\target）。
$audioSource = Join-Path $repoRoot "lunac-daemon\target\release\lunac-audio.exe"

$pushRenderer = -not $DaemonOnly
$pushDaemon = -not $RendererOnly

if (-not (Test-Path -LiteralPath $TargetDir -PathType Container)) {
  Write-Host "[hot-deploy] 目标目录不存在：$TargetDir" -ForegroundColor Red
  exit 1
}

if ($pushRenderer) {
  $appElectronDir = Join-Path $repoRoot "app-electron"
  $needRendererBuild = $false
  if (-not (Test-Path -LiteralPath $rendererIndex -PathType Leaf)) {
    Write-Host "[hot-deploy] 缺少前端产物：$rendererIndex，正在执行 app-electron 的 npm run build..." -ForegroundColor Yellow
    $needRendererBuild = $true
  } elseif ((Get-Item -LiteralPath $rendererIndex).Length -le 0) {
    Write-Host "[hot-deploy] 前端入口是空文件：$rendererIndex，正在执行 app-electron 的 npm run build..." -ForegroundColor Yellow
    $needRendererBuild = $true
  } else {
    # 防止把旧的 dist/renderer 当成新产物推出去：对比 app-electron 前端源码的最新修改时间
    # （排除 node_modules/、dist/、out/、release/ 构建产物目录）。
    $rendererMtime = (Get-Item -LiteralPath $rendererIndex).LastWriteTimeUtc
    $rendererSources = New-Object System.Collections.ArrayList
    $rendererSrcDir = Join-Path $appElectronDir "src"
    if (Test-Path -LiteralPath $rendererSrcDir -PathType Container) {
      $srcFiles = Get-ChildItem -Path $rendererSrcDir -Recurse -File -Include *.ts,*.tsx,*.js,*.jsx,*.css,*.html,*.json,*.png,*.webp,*.svg -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -notmatch "\\(node_modules|dist|out|release)\\" }
      foreach ($srcFile in @($srcFiles)) {
        if ($srcFile) { [void]$rendererSources.Add($srcFile) }
      }
    }
    foreach ($rendererCfgName in @("index.html", "vite.config.ts", "vite.config.mjs", "package.json", "tsconfig.main.json", "tsconfig.json")) {
      $rendererCfgPath = Join-Path $appElectronDir $rendererCfgName
      if (Test-Path -LiteralPath $rendererCfgPath -PathType Leaf) {
        [void]$rendererSources.Add((Get-Item -LiteralPath $rendererCfgPath))
      }
    }
    $newestRenderer = $rendererSources | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1
    if ($newestRenderer -and $newestRenderer.LastWriteTimeUtc -gt $rendererMtime) {
      $relSource = $newestRenderer.FullName.Substring($repoRoot.Length).TrimStart('\', '/')
      $srcStamp = $newestRenderer.LastWriteTimeUtc.ToString("yyyy-MM-dd HH:mm:ss'Z'")
      Write-Host "[hot-deploy] 警告：检测到前端源码比现存 renderer 产物更新 ($relSource @ $srcStamp)，正在重新构建..." -ForegroundColor Yellow
      $needRendererBuild = $true
    }
  }
  if ($needRendererBuild) {
    Push-Location $appElectronDir
    # npm/vite 会把 chunk 体积等警告写到 stderr；PowerShell 5.1 在 Stop 下
    # 会把原生命令的 stderr 当成终止错误，导致构建成功也提前退出。这里只在
    # 构建调用期间放宽，退出码仍以 $LASTEXITCODE 为准。
    $previousEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    npm run build
    $buildCode = $LASTEXITCODE
    $ErrorActionPreference = $previousEap
    Pop-Location
    if ($buildCode -ne 0) {
      Write-Host "[hot-deploy] 前端重新构建失败 (exit=$buildCode)，中止推送" -ForegroundColor Red
      exit $buildCode
    }
    if (-not (Test-Path -LiteralPath $rendererIndex -PathType Leaf)) {
      Write-Host "[hot-deploy] 前端构建后仍缺少产物：$rendererIndex" -ForegroundColor Red
      exit 1
    }
    if ((Get-Item -LiteralPath $rendererIndex).Length -le 0) {
      Write-Host "[hot-deploy] 前端构建后入口仍是空文件：$rendererIndex" -ForegroundColor Red
      exit 1
    }
  }
}

if ($pushDaemon) {
  if (-not (Test-Path -LiteralPath $daemonSource -PathType Leaf)) {
    Write-Host "[hot-deploy] 缺少后端产物：$daemonSource（先跑 cargo build --release）" -ForegroundColor Red
    exit 1
  }
  $daemonItem = Get-Item -LiteralPath $daemonSource
  if ($daemonItem.Length -le 1MB) {
    Write-Host "[hot-deploy] 后端产物小于 1 MB，拒绝推送：$daemonSource" -ForegroundColor Red
    exit 1
  }
  # 防止把旧的 lunac-daemon.exe 当成新产物推出去：对比三大 Rust 源码目录的最新修改时间
  # （含 include_str! / 嵌入打包的 *.html / *.js / *.css / *.json，排除 target/ 构建产物）。
  $daemonMtime = $daemonItem.LastWriteTimeUtc
  $newestRust = Get-ChildItem -Path (
    (Join-Path $repoRoot "lunac-daemon\src"),
    (Join-Path $repoRoot "crates"),
    (Join-Path $repoRoot "crates\lunac-pet\src"),
    (Join-Path $repoRoot "core-agent\src")
  ) -Recurse -File -Include *.rs,Cargo.toml,*.html,*.js,*.css,*.json -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -notmatch "\\target\\" } |
    Sort-Object LastWriteTimeUtc -Descending |
    Select-Object -First 1
  if ($newestRust -and $newestRust.LastWriteTimeUtc -gt $daemonMtime) {
    $relSource = $newestRust.FullName.Substring($repoRoot.Length).TrimStart('\', '/')
    $srcStamp = $newestRust.LastWriteTimeUtc.ToString("yyyy-MM-dd HH:mm:ss'Z'")
    Write-Host "[hot-deploy] 警告：检测到源码/嵌入资源比现存 lunac-daemon.exe 更新 ($relSource @ $srcStamp)，正在增量重编..." -ForegroundColor Yellow
    $env:PATH = "D:\cc\toolchains\mingw64\bin;$env:PATH"
    $env:CARGO_TARGET_DIR = Join-Path $repoRoot "lunac-daemon\target"
    # 阶段 0：单仓统一 Cargo Workspace 后一律用根部 manifest + `-p` 成员名构建。
    $workspaceManifest = Join-Path $repoRoot "Cargo.toml"
    Push-Location $repoRoot
    # cargo 的进度与警告走 stderr，同样不能在 Stop 下运行（见前端构建处说明）。
    $previousEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    cargo build --manifest-path $workspaceManifest -p lunac-daemon --release -j 1
    $buildCode = $LASTEXITCODE
    $ErrorActionPreference = $previousEap
    Pop-Location
    if ($buildCode -ne 0) {
      Write-Host "[hot-deploy] 后端增量重编失败 (exit=$buildCode)，中止推送" -ForegroundColor Red
      exit $buildCode
    }
  }

  # D4: 音频引擎（lunac-audio.exe）单独做新鲜度判定与增量重编。只改 lunac-daemon、
  # crates\lunac-pet 等非音频源码时绝不重编音频引擎，也就不重推（不断歌、不切声卡）。
  $audioFreshnessFiles = New-Object System.Collections.ArrayList
  foreach ($audioSrcDir in @(
      (Join-Path $repoRoot "crates\lunac-audio\src"),
      (Join-Path $repoRoot "tuning-engine\src")
    )) {
    if (-not (Test-Path -LiteralPath $audioSrcDir -PathType Container)) { continue }
    $audioSrcFiles = Get-ChildItem -Path $audioSrcDir -Recurse -File -Include *.rs,Cargo.toml,*.json -ErrorAction SilentlyContinue |
      Where-Object { $_.FullName -notmatch "\\target\\" }
    foreach ($audioSrcFile in @($audioSrcFiles)) {
      if ($audioSrcFile) { [void]$audioFreshnessFiles.Add($audioSrcFile) }
    }
  }
  $lunacCoreSrcDir = Join-Path $repoRoot "crates\lunac-core\src"
  if (Test-Path -LiteralPath $lunacCoreSrcDir -PathType Container) {
    $musicFiles = Get-ChildItem -Path $lunacCoreSrcDir -File -Filter "music*.rs" -ErrorAction SilentlyContinue
    foreach ($musicFile in @($musicFiles)) {
      if ($musicFile) { [void]$audioFreshnessFiles.Add($musicFile) }
    }
    foreach ($audioCoreName in @("tuning.rs", "global_audio.rs")) {
      $audioCorePath = Join-Path $lunacCoreSrcDir $audioCoreName
      if (Test-Path -LiteralPath $audioCorePath -PathType Leaf) {
        [void]$audioFreshnessFiles.Add((Get-Item -LiteralPath $audioCorePath))
      }
    }
    foreach ($audioCoreSubdir in @("tuning", "global_audio", "mic_pipeline")) {
      $audioSubPath = Join-Path $lunacCoreSrcDir $audioCoreSubdir
      if (Test-Path -LiteralPath $audioSubPath -PathType Container) {
        $subFiles = Get-ChildItem -Path $audioSubPath -Recurse -File -Filter "*.rs" -ErrorAction SilentlyContinue
        foreach ($sf in @($subFiles)) {
          if ($sf) { [void]$audioFreshnessFiles.Add($sf) }
        }
      }
    }
  }
  $newestAudioSource = $audioFreshnessFiles | Sort-Object LastWriteTimeUtc -Descending | Select-Object -First 1

  $needAudioBuild = $false
  if (-not (Test-Path -LiteralPath $audioSource -PathType Leaf)) {
    $needAudioBuild = $true
  } elseif ($newestAudioSource -and $newestAudioSource.LastWriteTimeUtc -gt (Get-Item -LiteralPath $audioSource).LastWriteTimeUtc) {
    $relAudioSource = $newestAudioSource.FullName.Substring($repoRoot.Length).TrimStart('\', '/')
    $audioSrcStamp = $newestAudioSource.LastWriteTimeUtc.ToString("yyyy-MM-dd HH:mm:ss'Z'")
    Write-Host "[hot-deploy] 警告：检测到音频引擎源码比现存 lunac-audio.exe 更新 ($relAudioSource @ $audioSrcStamp)，正在增量重编..." -ForegroundColor Yellow
    $needAudioBuild = $true
  }

  if ($needAudioBuild) {
    $audioManifest = Join-Path $repoRoot "Cargo.toml"
    if (-not (Test-Path -LiteralPath $audioManifest -PathType Leaf)) {
      Write-Host "[hot-deploy] 缺少音频引擎清单：$audioManifest，跳过音频引擎重编" -ForegroundColor Yellow
    } else {
      $env:PATH = "D:\cc\toolchains\mingw64\bin;$env:PATH"
      $env:CARGO_TARGET_DIR = Join-Path $repoRoot "lunac-daemon\target"
      # 阶段 0：单仓统一 Cargo Workspace 后一律用根部 manifest + `-p` 成员名构建。
      $previousEap = $ErrorActionPreference
      $ErrorActionPreference = "Continue"
      cargo build --manifest-path $audioManifest -p lunac-audio --release -j 1
      $audioBuildCode = $LASTEXITCODE
      $ErrorActionPreference = $previousEap
      if ($audioBuildCode -ne 0) {
        Write-Host "[hot-deploy] 音频引擎增量重编失败 (exit=$audioBuildCode)，本次跳过音频引擎推送（后端照常）" -ForegroundColor Yellow
      }
    }
  }
}

function Copy-FileAtomic {
  param(
    [Parameter(Mandatory = $true)][string]$From,
    [Parameter(Mandatory = $true)][string]$To
  )
  $tmp = "$To.tmp"
  Copy-Item -LiteralPath $From -Destination $tmp -Force
  Move-Item -LiteralPath $tmp -Destination $To -Force
}

# 工作树指纹：与主进程 selfSourceUpdate.computeWorktreeFingerprint 完全同口径——
# SHA-256(commit || 逐个脏文件 "\n<相对路径>|<size>:<整数 mtimeMs>") 取前 16 位 hex。
# 两边的输入、排序（序数）与字节编码（无 BOM UTF-8）必须一字不差，否则应用内
# 热推后仍会反复误报「有更新」。
# 只统计真实源码文件：与 selfSourceUpdate.filterTrackedSourceFiles 同口径过滤掉
# 构建 / 测试 / 运行态垃圾（node_modules / target / state / *.db / *.log ...）。
$script:IgnoredArtifactDirs = @(
  "node_modules", "dist", "out", "release", "build", "target", ".dart_tool",
  ".gradle", ".idea", ".vscode", "__pycache__", ".pytest_cache", ".mypy_cache",
  ".venv", "venv", "coverage", "test-results", "playwright-report", ".next",
  ".nuxt", ".turbo", ".cache", "cache", "state", "logs", "tmp", "temp",
  ".scratch", "scratch", "deriveddata", "pods"
)
$script:IgnoredArtifactSuffixes = @(
  ".db", ".db-wal", ".db-shm", ".sqlite", ".sqlite3", ".log", ".tmp", ".bak",
  ".pid", ".tsbuildinfo", ".pyc", ".pyo", ".class", ".o", ".obj", ".pdb",
  ".ilk", ".exp", ".lib", ".a", ".so", ".dll", ".exe", ".dmg", ".appimage",
  ".msi", ".nupkg", ".vsix", ".flutter-plugins", ".flutter-plugins-dependencies"
)
$script:TrackedSourcePrefixes = @(
  "app-electron/src/renderer/", "app-electron/index.html",
  "app-electron/src/main/", "app-electron/src/preload/",
  "app-electron/src/shared/", "lunac-daemon/", "crates/",
  "tuning-engine/", "core-agent/"
)

function Test-IgnoredArtifactPath {
  param([string]$RawPath)
  $candidate = $RawPath.Trim().Replace("\", "/")
  if ($candidate.StartsWith("./")) { $candidate = $candidate.Substring(2) }
  $candidate = $candidate.ToLowerInvariant()
  if (-not $candidate) { return $false }
  $segments = @($candidate.Split("/") | Where-Object { $_.Length -gt 0 })

  foreach ($segment in $segments) {
    if ($script:IgnoredArtifactDirs -contains $segment) { return $true }
  }
  $basename = $segments[$segments.Length - 1]
  foreach ($suffix in $script:IgnoredArtifactSuffixes) {
    if ($basename.EndsWith($suffix)) { return $true }
  }
  return $false
}

function Test-TrackedSourcePath {
  param([string]$RawPath)
  if (Test-IgnoredArtifactPath -RawPath $RawPath) { return $false }
  $candidate = $RawPath.Trim().Replace("\", "/")
  if ($candidate.StartsWith("./")) { $candidate = $candidate.Substring(2) }
  $candidate = $candidate.ToLowerInvariant()
  if (-not $candidate) { return $false }
  foreach ($prefix in $script:TrackedSourcePrefixes) {
    $bare = $prefix.TrimEnd("/")
    if ($candidate -eq $bare -or $candidate.StartsWith($prefix)) { return $true }
  }
  return $false
}

function Get-WorktreeFingerprint {
  param(
    [Parameter(Mandatory = $true)][string]$RepoRoot,
    [string]$Commit = ""
  )
  $builder = New-Object System.Text.StringBuilder
  [void]$builder.Append($Commit)
  $paths = New-Object System.Collections.Generic.List[string]
  try {
    $porcelain = & git -C $RepoRoot status --porcelain --untracked-files=all 2>$null
  } catch {
    $porcelain = @()
  }
  foreach ($line in @($porcelain)) {
    if ($null -eq $line) { continue }
    $raw = $line.ToString().TrimEnd("`r")
    if ($raw.Trim().Length -le 3) { continue }
    $candidate = $raw.Substring(3).Trim()
    if (-not $candidate) { continue }
    $arrow = $candidate.LastIndexOf(" -> ")
    if ($arrow -ge 0) {
      $candidate = $candidate.Substring($arrow + 4).Trim()
    }
    $candidate = $candidate.Trim('"')
    if (-not $candidate) { continue }
    if (-not (Test-TrackedSourcePath -RawPath $candidate)) { continue }
    $paths.Add($candidate)
  }
  $paths.Sort([System.StringComparer]::Ordinal)
  foreach ($relative in $paths) {
    $entry = "deleted"
    $full = Join-Path -Path $RepoRoot -ChildPath ($relative.Replace("/", "\"))
    if (Test-Path -LiteralPath $full -PathType Leaf) {
      $item = Get-Item -LiteralPath $full
      $stampMs = [DateTimeOffset]::new($item.LastWriteTimeUtc).ToUnixTimeMilliseconds()
      $entry = "$($item.Length):$stampMs"
    }
    [void]$builder.Append("`n$relative|$entry")
  }
  $utf8 = New-Object System.Text.UTF8Encoding($false)
  $bytes = $utf8.GetBytes($builder.ToString())
  $sha = [System.Security.Cryptography.SHA256]::Create()
  try {
    $digest = $sha.ComputeHash($bytes)
  } finally {
    $sha.Dispose()
  }
  $hex = ($digest | ForEach-Object { $_.ToString("x2") }) -join ""
  return $hex.Substring(0, 16)
}

$stamp = Get-Date -Format "yyyyMMdd-HHmmss"
$summary = New-Object System.Collections.Generic.List[string]

if ($pushRenderer) {
  $hotRoot = Join-Path $TargetDir "cache\hot-renderer"
  $version = "v$stamp"
  $versionDir = Join-Path $hotRoot $version
  New-Item -ItemType Directory -Path $versionDir -Force | Out-Null

  Get-ChildItem -LiteralPath $rendererSource -Recurse -File | ForEach-Object {
    $relative = $_.FullName.Substring($rendererSource.Length).TrimStart('\', '/')
    $destination = Join-Path $versionDir $relative
    $parent = Split-Path -Parent $destination
    if (-not (Test-Path -LiteralPath $parent)) {
      New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    Copy-Item -LiteralPath $_.FullName -Destination $destination -Force
  }

  # current.json 必须最后原子落地：半拷的版本目录永远不会被引用。
  $manifest = [ordered]@{
    version = $version
    entry   = "$version/index.html"
    builtAt = (Get-Date).ToString("o")
  } | ConvertTo-Json
  $manifestPath = Join-Path $hotRoot "current.json"
  $manifestTmp = "$manifestPath.tmp"
  $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($manifestTmp, $manifest + "`n", $utf8NoBom)
  Move-Item -LiteralPath $manifestTmp -Destination $manifestPath -Force

  $summary.Add("前端 -> $versionDir")
  $summary.Add("清单 -> $manifestPath (version=$version)")
}

if ($pushDaemon) {
  $daemonTargetDir = Join-Path $TargetDir "resources"
  New-Item -ItemType Directory -Path $daemonTargetDir -Force | Out-Null
  $staging = Join-Path $daemonTargetDir "lunac-daemon.exe.staging"
  Copy-FileAtomic -From $daemonSource -To $staging

  $byte = Get-Item -LiteralPath $staging
  $hash = (Get-FileHash -LiteralPath $staging -Algorithm SHA256).Hash.ToLowerInvariant()
  $info = [ordered]@{
    version = "v$stamp"
    sha256  = $hash
    builtAt = (Get-Date).ToString("o")
  } | ConvertTo-Json
  $infoPath = "$staging.json"
  $infoTmp = "$infoPath.tmp"
  $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($infoTmp, $info + "`n", $utf8NoBom)
  Move-Item -LiteralPath $infoTmp -Destination $infoPath -Force

  $summary.Add("后端 -> $staging ($([math]::Round($byte.Length / 1MB, 2)) MB, sha256=$($hash.Substring(0, 12)))")

  # D4: 音频引擎暂存。只有「安装目录里还没有 lunac-audio.exe」或「产物比已安装的新」
  # 才写出 .staging；否则完全不落盘，主进程因此永远不会替换正在用的音频引擎。
  if (-not (Test-Path -LiteralPath $audioSource -PathType Leaf)) {
    Write-Host "[hot-deploy] 未找到音频引擎产物：$audioSource，跳过音频引擎暂存" -ForegroundColor Yellow
  } else {
    $audioStaging = Join-Path $daemonTargetDir "lunac-audio.exe.staging"
    $audioInstalled = Join-Path $daemonTargetDir "lunac-audio.exe"
    $audioSourceItem = Get-Item -LiteralPath $audioSource
    $audioShouldStage = $false
    if (-not (Test-Path -LiteralPath $audioInstalled -PathType Leaf)) {
      # 首次落盘：安装目录还没有音频引擎，直接给主进程一份待替换的 .staging。
      $audioShouldStage = $true
    } elseif ($audioSourceItem.LastWriteTimeUtc -gt (Get-Item -LiteralPath $audioInstalled).LastWriteTimeUtc) {
      $audioShouldStage = $true
    }
    if ($audioShouldStage) {
      Copy-FileAtomic -From $audioSource -To $audioStaging

      $audioByte = Get-Item -LiteralPath $audioStaging
      $audioHash = (Get-FileHash -LiteralPath $audioStaging -Algorithm SHA256).Hash.ToLowerInvariant()
      $audioInfo = [ordered]@{
        version = "v$stamp"
        sha256  = $audioHash
        size    = $audioByte.Length
        builtAt = (Get-Date).ToString("o")
      } | ConvertTo-Json
      $audioInfoPath = "$audioStaging.json"
      $audioInfoTmp = "$audioInfoPath.tmp"
      $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
      [System.IO.File]::WriteAllText($audioInfoTmp, $audioInfo + "`n", $utf8NoBom)
      Move-Item -LiteralPath $audioInfoTmp -Destination $audioInfoPath -Force

      $summary.Add("音频引擎 -> $audioStaging ($([math]::Round($audioByte.Length / 1MB, 2)) MB, sha256=$($audioHash.Substring(0, 12)))")
    }
  }
}

# 主壳暂存：把 fresh 的 app-electron\dist 与已安装 app.asar 里的其余内容重打包成
# resources\app.asar.staging。主进程下次「立即重启」时由脱离父进程的换壳脚本原子替换，
# 所以这里只落 staging，绝不动正在被占用的 app.asar。
if ($pushRenderer -and -not $DaemonOnly) {
  $resourcesDir = Join-Path $TargetDir "resources"
  $asarTarget = Join-Path $resourcesDir "app.asar"
  $asarStaging = Join-Path $resourcesDir "app.asar.staging"
  $asarCmd = Join-Path $repoRoot "app-electron\node_modules\.bin\asar.cmd"

  $needAsar = [bool]$IncludeAsar
  if (-not $needAsar -and (Test-Path -LiteralPath $asarTarget -PathType Leaf)) {
    $asarTime = (Get-Item -LiteralPath $asarTarget).LastWriteTimeUtc
    $asarWatched = @(
      (Join-Path $repoRoot "app-electron\src\main"),
      (Join-Path $repoRoot "app-electron\src\preload"),
      (Join-Path $repoRoot "app-electron\package.json")
    )
    foreach ($watch in $asarWatched) {
      if (-not (Test-Path -LiteralPath $watch)) { continue }
      $watchItem = Get-Item -LiteralPath $watch
      if ($watchItem.PSIsContainer) {
        $newer = Get-ChildItem -LiteralPath $watch -Recurse -File |
          Where-Object { $_.LastWriteTimeUtc -gt $asarTime } |
          Select-Object -First 1
        if ($newer) { $needAsar = $true; break }
      } elseif ($watchItem.LastWriteTimeUtc -gt $asarTime) {
        $needAsar = $true
        break
      }
    }
  }

  if ($needAsar) {
    if (-not (Test-Path -LiteralPath $asarCmd -PathType Leaf)) {
      Write-Host "[hot-deploy] 缺少 asar CLI：$asarCmd，跳过主壳暂存" -ForegroundColor Yellow
    } elseif (-not (Test-Path -LiteralPath $asarTarget -PathType Leaf)) {
      Write-Host "[hot-deploy] 目标缺少 $asarTarget，跳过主壳暂存" -ForegroundColor Yellow
    } else {
      $asarStageDir = Join-Path $env:TEMP "lunac-asar-stage-$stamp"
      $asarDistSource = Join-Path $repoRoot "app-electron\dist"
      try {
        if (Test-Path -LiteralPath $asarStageDir) {
          Remove-Item -LiteralPath $asarStageDir -Recurse -Force
        }
        New-Item -ItemType Directory -Path $asarStageDir -Force | Out-Null
        & $asarCmd extract $asarTarget $asarStageDir | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "asar extract 失败 (exit=$LASTEXITCODE)" }

        # fresh dist 整体覆盖解包目录里的旧 dist：先删再拷，避免残留旧文件。
        $stageDist = Join-Path $asarStageDir "dist"
        if (Test-Path -LiteralPath $stageDist) {
          Remove-Item -LiteralPath $stageDist -Recurse -Force
        }
        Copy-Item -LiteralPath $asarDistSource -Destination $stageDist -Recurse -Force

        $asarTmp = "$asarStaging.tmp"
        if (Test-Path -LiteralPath $asarTmp) {
          Remove-Item -LiteralPath $asarTmp -Force
        }
        & $asarCmd pack $asarStageDir $asarTmp | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "asar pack 失败 (exit=$LASTEXITCODE)" }
        Move-Item -LiteralPath $asarTmp -Destination $asarStaging -Force

        $asarItem = Get-Item -LiteralPath $asarStaging
        $asarHash = (Get-FileHash -LiteralPath $asarStaging -Algorithm SHA256).Hash.ToLowerInvariant()
        $asarMeta = [ordered]@{
          version = "v$stamp"
          sha256  = $asarHash
          builtAt = (Get-Date).ToString("o")
        } | ConvertTo-Json
        $asarMetaPath = Join-Path $resourcesDir "app.asar.staging.json"
        $asarMetaTmp = "$asarMetaPath.tmp"
        $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($asarMetaTmp, $asarMeta + "`n", $utf8NoBom)
        Move-Item -LiteralPath $asarMetaTmp -Destination $asarMetaPath -Force

        $summary.Add("主壳暂存 -> $asarStaging ($([math]::Round($asarItem.Length / 1MB, 2)) MB, sha256=$($asarHash.Substring(0, 12)))")
      } catch {
        Write-Host "[hot-deploy] 主壳暂存失败：$($_.Exception.Message)" -ForegroundColor Yellow
      } finally {
        if (Test-Path -LiteralPath $asarStageDir) {
          Remove-Item -LiteralPath $asarStageDir -Recurse -Force -ErrorAction SilentlyContinue
        }
      }
    }
  }
}

# 外置脚本热推成功后同步「已热推」记录：源码目录带 .git 时把当前提交写进已安装
# 根目录的 config\app\self-update.json（保留已有 sourceDir），避免应用内还拿旧的
# lastDeployedCommit 反复提示「需要热更新」。工作树指纹由应用内首次自检补齐。
if (Test-Path -LiteralPath (Join-Path $repoRoot ".git")) {
  $deployedCommit = $null
  try {
    $deployedCommit = & git -C $repoRoot rev-parse --short HEAD 2>$null | Select-Object -First 1
  } catch {
    $deployedCommit = $null
  }
  if ($deployedCommit) {
    $deployedCommit = $deployedCommit.ToString().Trim()
  }
  if ($deployedCommit) {
    $configDir = Join-Path $TargetDir "config\app"
    $configPath = Join-Path $configDir "self-update.json"
    $fields = [ordered]@{}
    if (Test-Path -LiteralPath $configPath -PathType Leaf) {
      try {
        $existing = Get-Content -LiteralPath $configPath -Raw -Encoding UTF8 | ConvertFrom-Json
        foreach ($property in $existing.PSObject.Properties) {
          $fields[$property.Name] = $property.Value
        }
      } catch {
        # 畸形配置按空配置重建：与主进程 parseSelfUpdateConfig 的口径一致。
      }
    }
    $fields["lastDeployedCommit"] = $deployedCommit
    $fields["lastDeployedAt"] = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ss.fffZ")
    $fields["lastDeployedFingerprint"] = Get-WorktreeFingerprint -RepoRoot $repoRoot -Commit $deployedCommit
    $configJson = ($fields | ConvertTo-Json -Depth 4)
    New-Item -ItemType Directory -Path $configDir -Force | Out-Null
    $configTmp = "$configPath.tmp"
    $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($configTmp, $configJson + "`n", $utf8NoBom)
    Move-Item -LiteralPath $configTmp -Destination $configPath -Force
    $summary.Add("自更新记录 -> $configPath (commit=$deployedCommit)")
  }
}

# 本地内置 embedding 模型（BAAI/bge-small-zh-v1.5，MIT）：仅当本地已缓存模型
# 目录时按需同步到 <TargetDir>\extensions\market\ai\models\embedding\bge-small-zh-v1.5\。
# 缺席 / 不完整时静默跳过，不阻断热推；权重不进 Git（见 .gitignore）。
try {
  $embedModelId = "bge-small-zh-v1.5"
  $embedRel = "extensions\market\ai\models\embedding\$embedModelId"
  $embedSource = $EmbeddingModelSource
  if ([string]::IsNullOrWhiteSpace($embedSource)) {
    $embedSource = Join-Path $repoRoot $embedRel
  }
  $embedTarget = Join-Path $TargetDir $embedRel
  $sourceFull = if (Test-Path -LiteralPath $embedSource -PathType Container) {
    (Get-Item -LiteralPath $embedSource).FullName.TrimEnd('\')
  } else { "" }
  $targetFull = [IO.Path]::GetFullPath($embedTarget).TrimEnd('\')
  if ($sourceFull -and ($sourceFull.ToLowerInvariant() -ne $targetFull.ToLowerInvariant())) {
    $tokenizer = Join-Path $sourceFull "tokenizer.json"
    $weights = @("model.onnx", "model_quantized.onnx") |
      ForEach-Object { Join-Path $sourceFull $_ } |
      Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } |
      Select-Object -First 1
    if ($weights -and (Test-Path -LiteralPath $tokenizer -PathType Leaf)) {
      New-Item -ItemType Directory -Path $embedTarget -Force | Out-Null
      $copied = 0
      foreach ($src in @($weights, $tokenizer, (Join-Path $sourceFull "manifest.json"))) {
        if (-not (Test-Path -LiteralPath $src -PathType Leaf)) { continue }
        $dst = Join-Path $embedTarget (Split-Path -Leaf $src)
        $needCopy = -not (Test-Path -LiteralPath $dst -PathType Leaf)
        if (-not $needCopy) {
          $a = Get-Item -LiteralPath $src
          $b = Get-Item -LiteralPath $dst
          $needCopy = ($a.Length -ne $b.Length) -or ($a.LastWriteTimeUtc -gt $b.LastWriteTimeUtc)
        }
        if ($needCopy) {
          Copy-Item -LiteralPath $src -Destination $dst -Force
          $copied++
        }
      }
      # 许可证随模型一起落地。
      $licenseSrc = Join-Path $repoRoot "licenses\$embedModelId\LICENSE"
      if (Test-Path -LiteralPath $licenseSrc -PathType Leaf) {
        $licenseDir = Join-Path $TargetDir "licenses\$embedModelId"
        New-Item -ItemType Directory -Path $licenseDir -Force | Out-Null
        $licenseDst = Join-Path $licenseDir "LICENSE"
        if (-not (Test-Path -LiteralPath $licenseDst -PathType Leaf)) {
          Copy-Item -LiteralPath $licenseSrc -Destination $licenseDst -Force
        }
      }
      if ($copied -gt 0) {
        $summary.Add("Embedding 模型 -> $embedTarget ($copied 个文件)")
      } else {
        Write-Host "[hot-deploy] Embedding 模型已是最新：$embedTarget" -ForegroundColor DarkGray
      }
    } else {
      Write-Host "[hot-deploy] Embedding 模型缓存不完整（缺权重或 tokenizer.json），跳过同步" -ForegroundColor DarkGray
    }
  } else {
    Write-Host "[hot-deploy] 未发现本地 Embedding 模型缓存，跳过模型同步" -ForegroundColor DarkGray
  }
} catch {
  Write-Host "[hot-deploy] Embedding 模型同步失败（已忽略）：$($_.Exception.Message)" -ForegroundColor Yellow
}

Write-Host ""
Write-Host "===== Lunac 热推摘要 =====" -ForegroundColor Cyan
Write-Host "目标目录：$TargetDir"
foreach ($line in $summary) {
  Write-Host "  * $line"
}
Write-Host ""
Write-Host "未结束正在运行的 Lunac.exe / lunac-daemon.exe：前端由主进程在空闲时热切，" 
Write-Host "后端由主进程空闲原子替换（失败自动回滚 .old；当前回合仍用旧版本）。"
Write-Host "==========================" -ForegroundColor Cyan

exit 0