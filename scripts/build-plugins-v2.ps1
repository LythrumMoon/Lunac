# 打包 v2（abi: 2）插件包 + 生成市场索引（CMD-050）
#
# 本文件必须存成 **UTF-8 with BOM**：Windows PowerShell 5.1 对无 BOM 的 .ps1 按
#   ANSI（本机 GBK）解码，下面中文注释里的字节可能吃掉引号 ⇒ 解析失败。
#   scripts\verify-v2.ps1 的 BOM hygiene 检查会盯这一条。
#
# 产物（全部在 release\plugins-v2\ 下，不碰源码目录）：
#   packages\<category>\<id>-<ver>.zip   5 个插件包（zip 根 = 清单 + 资产目录）
#   index.json                           v2 市场索引（含 sha256 / mirrors / abi / kind）
#   README.md                            给发布者看的产物说明
#
# 用法：
#   powershell -ExecutionPolicy Bypass -File scripts\build-plugins-v2.ps1
#   -Only ocr,convert     只打指定的几个（逗号分隔）
#   -Verify               打完顺手校验每个 zip 的清单能被 Rust 侧口径接受（见末尾）
#
# 纪律：
#   · 零 emoji（docs\forbidden.md）；本文件只输出 ASCII + 中文说明文字。
#   · 不下载任何引擎：依赖只是**声明**，装的时候由宿主按 sha256 下载（市场安装管线）。
#   · zip 可复现：条目按相对路径排序、时间戳钉死 2020-01-01 ⇒ 同内容同 sha256。

param(
  [string[]]$Only = @(),
  [switch]$Verify,
  [switch]$Hash
)

$ErrorActionPreference = "Stop"

# ── BOM 自愈守卫（同 build-plugins.ps1）──────────────────────────────
# 开头多一份 BOM 时 PS 5.1 只剥第一份，剩下的 U+FEFF 把首行注释顶成命令
# ⇒ param() 不再是脚本首语句 ⇒ 参数静默不绑定。就地修回一份 BOM 并中止，请重跑。
$selfPath = $PSCommandPath
$selfBytes = [IO.File]::ReadAllBytes($selfPath)
$bomN = 0
while ($bomN * 3 + 2 -lt $selfBytes.Length -and
       $selfBytes[$bomN * 3] -eq 0xEF -and $selfBytes[$bomN * 3 + 1] -eq 0xBB -and $selfBytes[$bomN * 3 + 2] -eq 0xBF) { $bomN++ }
if ($bomN -gt 1) {
  $fixed = New-Object byte[] ($selfBytes.Length - $bomN * 3 + 3)
  [Array]::Copy([byte[]](0xEF, 0xBB, 0xBF), 0, $fixed, 0, 3)
  [Array]::Copy($selfBytes, $bomN * 3, $fixed, 3, $selfBytes.Length - $bomN * 3)
  [IO.File]::WriteAllBytes($selfPath, $fixed)
  throw "build-plugins-v2.ps1 开头有 $bomN 份 BOM（正确是 1 份）—— 已自动修正，请重新运行一次。"
}

$Root = Split-Path -Parent (Split-Path -Parent $PSCommandPath)
$OutRoot = Join-Path $Root "release\plugins-v2"
$WorkDir = Join-Path $OutRoot ".staging"
$RepoRaw = "https://raw.githubusercontent.com/LythrumMoon/lunac-plugins/main"
$RepoCdn = "https://cdn.jsdelivr.net/gh/LythrumMoon/lunac-plugins@main"
$Homepage = "https://github.com/LythrumMoon/Lunac"
$Version = "2.0.0"
$MinHost = "1.0.1"

# 实测校验和清单（`<url> <sha256>` 每行一条，`#` 开头是注释）。
# 由 `-Hash` 生成，`deps.sha256` 只放**测出来的**值；不存在就全部留空。
$HashFile = Join-Path $OutRoot "deps.sha256"
$HashMap = @{}
if (Test-Path $HashFile) {
  $hashText = [IO.File]::ReadAllText($HashFile, (New-Object System.Text.UTF8Encoding($false)))
  foreach ($line in ($hashText -split "`n")) {
    $trimmed = $line.Trim()
    if ($trimmed.Length -eq 0 -or $trimmed.StartsWith("#")) { continue }
    $parts = $trimmed -split "\s+", 2
    if ($parts.Count -eq 2 -and $parts[1] -match '^[0-9a-fA-F]{64}$') {
      $HashMap[$parts[0]] = $parts[1].ToLower()
    }
  }
}
$ApplyHashes = {
  foreach ($pid2 in $Plugins.Keys) {
    foreach ($dep in $Plugins[$pid2].deps) {
      $url = [string]$dep["url"]
      $dep["sha256"] = if ($HashMap.ContainsKey($url)) { $HashMap[$url] } else { "" }
    }
  }
}

# ── -Hash：把每个依赖下到 temp，实测 sha256 写进 deps.sha256（不猜、不编）──
# 体积很大（paddle 93 MB / zipvoice 156 MB / ffmpeg 119 MB / 语料 2 GB 级），
# 因此逐个下、逐个写、下完就删；中断后重跑会跳过已经测过的 URL。
if ($Hash) {
  Write-Host "-Hash：逐个下载并实测依赖 sha256（大文件，慢）..." -ForegroundColor Yellow
  $tmpDir = Join-Path ([IO.Path]::GetTempPath()) "lunac-v2-deps"
  New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
  $lines = New-Object System.Collections.Generic.List[string]
  foreach ($id in $Plugins.Keys) {
    foreach ($dep in $Plugins[$id].deps) {
      $url = [string]$dep["url"]
      if ($HashMap.ContainsKey($url)) {
        Write-Host ("  跳过（已实测）：{0}" -f $url) -ForegroundColor DarkGray
        $lines.Add(("{0} {1}" -f $HashMap[$url], $url))
        continue
      }
      $leaf = Split-Path -Leaf ([Uri]$url).AbsolutePath
      $out = Join-Path $tmpDir ("{0}-{1}" -f $id, $leaf)
      try {
        Invoke-WebRequest -Uri $url -OutFile $out -UseBasicParsing -TimeoutSec 3600 -ErrorAction Stop
        $h = (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash.ToLower()
        $mb = [math]::Round((Get-Item -LiteralPath $out).Length / 1MB, 1)
        Write-Host ("  {0}  {1} MB" -f $h, $mb) -ForegroundColor Green
        $lines.Add(("{0} {1}" -f $h, $url))
        $HashMap[$url] = $h
      } catch {
        Write-Host ("  失败：{0}（{1}）" -f $url, $_.Exception.Message) -ForegroundColor Red
      } finally {
        Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue
      }
    }
  }
  $dir = Split-Path -Parent $HashFile
  if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  Write-Utf8 $HashFile (("# 实测依赖校验和（build-plugins-v2.ps1 -Hash 生成）`n" + ($lines -join "`n") + "`n"))
  Write-Host ("已写 {0}（{1} 条）" -f $HashFile, $lines.Count) -ForegroundColor Green
}

# ── 5 个 v2 插件（清单字段 + 依赖声明 = 界面能搜到、装完就能用的一切）──
#
# 依赖的 `sha256` 一律留空：**不猜、不编**。宿主对空 sha256 的行为是
# 「只校验 https + 打一条 warn」（plugin_market.rs:1415），所以包能用；
# 但走镜像回退时宿主强制要求校验和（`require_sha_for_mirror`），所以留空的
# 依赖只能走主地址。发布前跑一次 `-Hash`（见文件末尾）把实测值写进
# `release\plugins-v2\deps.sha256`，之后重新打包就会自动带上校验和与镜像。
$Plugins = [ordered]@{
  ocr = @{
    name = "OCR 文字识别"
    description = "截图 / 图片转文字（PaddleOCR-json 引擎随包下载）"
    category = "ocr"
    kind = "asset-pack"
    keywords = @("ocr", "文字识别", "图片转文字", "截图识字", "paddleocr")
    permissions = @()
    abi = 2
    ui = @{ mode = "none" }
    entry = "lunac-plugin.json"
    deps = @(
      @{
        type = "archive"
        url = "https://github.com/hiroi-sora/PaddleOCR-json/releases/download/v1.4.1/PaddleOCR-json_v1.4.1_windows_x64.7z"
        sha256 = ""
        dest = "paddle-ocr"
      }
    )
  }
  pet = @{
    name = "桌宠引擎"
    description = "Live2D Core 5.1 渲染引擎与桌宠运行环境"
    category = "pet"
    kind = "asset-pack"
    keywords = @("pet", "桌宠", "live2d")
    permissions = @()
    abi = 2
    ui = @{ mode = "none" }
    entry = "lunac-plugin.json"
    deps = @(
      @{
        type = "file"
        url = "https://github.com/LythrumMoon/lunac-plugins/releases/download/live2dcubismcore-5.1.0/live2dcubismcore.min.js"
        sha256 = ""
        dest = "engine/live2dcubismcore.min.js"
      }
    )
  }
  convert = @{
    name = "转换引擎（FFmpeg）"
    description = "音视频 / 图片格式转换引擎（FFmpeg 9.1 essentials 随包下载）"
    category = "productivity"
    kind = "asset-pack"
    keywords = @("convert", "转换", "ffmpeg", "音频", "视频", "格式转换")
    permissions = @()
    abi = 2
    ui = @{ mode = "none" }
    entry = "lunac-plugin.json"
    deps = @(
      @{
        type = "archive"
        url = "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip"
        sha256 = ""
        dest = "ffmpeg"
      }
    )
  }
  "local-model" = @{
    name = "本地模型（llama.cpp）"
    description = "本机跑 Qwen3-4B：llama-server 随包下载，AI 对话不出本机"
    category = "ai"
    kind = "sidecar"
    keywords = @("local", "本地模型", "llama", "qwen", "离线", "ai")
    permissions = @("process.spawn")
    abi = 2
    ui = @{ mode = "none" }
    entry = "lunac-plugin.json"
    sidecar = @{
      command = "bin/llama-server.exe"
      transport = "http"
      port = 8090
      readyTimeoutSec = 180
      memoryLimitMiB = 8192
      processLimit = 8
      autostart = $false
      args = @(
        "-m", "models/Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        "-c", "8192", "-np", "2", "-ngl", "99", "--port", "8090"
      )
    }
    deps = @(
      @{
        type = "archive"
        url = "https://github.com/ggml-org/llama.cpp/releases/download/b11803/llama-b11803-bin-win-vulkan-x64.zip"
        sha256 = ""
        dest = "bin"
      },
      @{
        type = "file"
        url = "https://hf-mirror.com/unsloth/Qwen3-4B-Instruct-2507-GGUF/resolve/main/Qwen3-4B-Instruct-2507-Q4_K_M.gguf"
        sha256 = ""
        dest = "models/Qwen3-4B-Instruct-2507-Q4_K_M.gguf"
      }
    )
  }
  "resource-hub" = @{
    name = "Lunac 阅读"
    description = "漫画 / 小说 / 番剧来源管理（RSP 规则包浏览器）"
    category = "reading"
    kind = "webview"
    keywords = @("reading", "阅读", "漫画", "小说", "番剧", "来源", "规则")
    permissions = @()
    abi = 2
    ui = @{ mode = "webview-local"; entry = "index.html"; title = "Lunac 阅读"; width = 1180; height = 740 }
    entry = "index.html"
    deps = @()
  }
}

$Ids = @($Plugins.Keys)
if ($Only.Count -gt 0) {
  $Ids = @($Ids | Where-Object { $Only -contains $_ })
  if ($Ids.Count -eq 0) { throw "Only 里没有匹配的插件 id（可选：$($Plugins.Keys -join ', ')）" }
}

Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Write-Utf8([string]$path, [string]$text) {
  $dir = Split-Path -Parent $path
  if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
  # 不带 BOM：JSON / HTML 都给 WebView 与 serde_json 读，BOM 只是噪声。
  $enc = New-Object System.Text.UTF8Encoding($false)
  [IO.File]::WriteAllText($path, $text, $enc)
}

# 可复现 zip：按相对路径排序 + 时间戳钉死（同 build-plugins.ps1 的 New-PluginZip）。
function New-PluginZip([string]$sourceDir, [string]$zipPath) {
  if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
  $baseLen = $sourceDir.TrimEnd('\', '/').Length + 1
  $files = @(Get-ChildItem -LiteralPath $sourceDir -Recurse -File | Sort-Object FullName)
  $zip = [IO.Compression.ZipFile]::Open($zipPath, [IO.Compression.ZipArchiveMode]::Create)
  try {
    $stamp = [DateTimeOffset]::Parse('2020-01-01T00:00:00+00:00')
    foreach ($f in $files) {
      $rel = $f.FullName.Substring($baseLen).Replace('\', '/')
      $entry = $zip.CreateEntry($rel, [IO.Compression.CompressionLevel]::Optimal)
      $entry.LastWriteTime = $stamp
      $input = [IO.File]::OpenRead($f.FullName)
      try {
        $output = $entry.Open()
        try { $input.CopyTo($output) } finally { $output.Dispose() }
      } finally { $input.Dispose() }
    }
  } finally { $zip.Dispose() }
}

# ── 阅读插件的页面（自包含，只用 window.lunac 桥 + 一个只读 CDN 拉取）──
# 不放字体 / 图标资源：v2 插件包要小，界面语言与宿主一致（灰阶 + 细描边）。
function Get-ResourceHubHtml {
  return @'
<!DOCTYPE html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<title>Lunac 阅读</title>
<style>
  :root { color-scheme: dark; }
  body { margin: 0; background: #16181B; color: #F2F1EE;
         font: 13px/1.6 "Microsoft YaHei", "Segoe UI", sans-serif; }
  header { display: flex; gap: 10px; align-items: center;
           padding: 10px 14px; border-bottom: 1px solid rgba(255,255,255,0.12); }
  h1 { font-size: 13px; font-weight: 600; margin: 0 12px 0 0; }
  input { flex: 1; background: #1B1E22; color: #F2F1EE;
          border: 1px solid rgba(255,255,255,0.12); border-radius: 6px;
          padding: 6px 10px; font: inherit; }
  button { background: rgba(207,200,187,0.16); color: #F2F1EE; cursor: pointer;
           border: 1px solid rgba(255,255,255,0.12); border-radius: 6px;
           padding: 6px 12px; font: inherit; }
  button:hover { background: rgba(207,200,187,0.26); }
  main { padding: 12px 14px; display: grid; gap: 8px;
         grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); }
  .card { border: 1px solid rgba(255,255,255,0.12); border-radius: 8px;
          padding: 10px 12px; background: #1B1E22; }
  .card h2 { font-size: 12.5px; margin: 0 0 4px; font-weight: 600; }
  .card p { margin: 0; color: #C2C3C4; font-size: 11.5px; }
  .meta { color: #8B8E92; font-size: 11px; margin-top: 6px; }
  .row { display: flex; gap: 8px; margin-top: 8px; }
  #status { color: #8B8E92; font-size: 11.5px; }
  .err { color: #E06C6C; }
</style>
</head>
<body>
<header>
  <h1>Lunac 阅读</h1>
  <input id="q" placeholder="搜索来源 / 作品">
  <button id="reload">刷新来源</button>
  <span id="status">正在读取来源…</span>
</header>
<main id="list"></main>
<script>
(function () {
  var CDN = 'https://cdn.jsdelivr.net/gh/LythrumMoon/lunac-rules@main/index.json';
  var RAW = 'https://raw.githubusercontent.com/LythrumMoon/lunac-rules/main/index.json';
  var CACHE_KEY = 'resource-hub:index';
  var rules = [];
  var statusEl = document.getElementById('status');
  var listEl = document.getElementById('list');
  var qEl = document.getElementById('q');

  function say(text, isErr) {
    statusEl.textContent = text;
    statusEl.className = isErr ? 'err' : '';
  }

  function bridge() {
    return window.lunac && window.lunac.__v2 ? window.lunac : null;
  }

  // 先读缓存（秒开），再拉最新；两处都失败才报错。
  function loadCached() {
    var b = bridge();
    if (!b) { return Promise.resolve(null); }
    return b.kv.get(CACHE_KEY).then(function (r) {
      if (r && r.ok && typeof r.value === 'string' && r.value.length) {
        try { return JSON.parse(r.value); } catch (e) { return null; }
      }
      return null;
    }).catch(function () { return null; });
  }

  function fetchJson(url) {
    return fetch(url, { cache: 'no-cache' }).then(function (r) {
      if (!r.ok) { throw new Error('HTTP ' + r.status); }
      return r.json();
    });
  }

  function normalize(data) {
    var arr = Array.isArray(data) ? data : (data && Array.isArray(data.rules) ? data.rules : []);
    return arr.filter(function (x) { return x && (x.id || x.name); });
  }

  function render() {
    var q = (qEl.value || '').trim().toLowerCase();
    var shown = rules.filter(function (r) {
      if (!q) { return true; }
      var hay = [r.id, r.name, r.description, r.author, r.type]
        .filter(Boolean).join(' ').toLowerCase();
      return hay.indexOf(q) >= 0;
    });
    listEl.textContent = '';
    shown.forEach(function (r) {
      var card = document.createElement('div');
      card.className = 'card';
      var h = document.createElement('h2');
      h.textContent = r.name || r.id || '未命名来源';
      var p = document.createElement('p');
      p.textContent = r.description || '（没有描述）';
      var meta = document.createElement('div');
      meta.className = 'meta';
      meta.textContent = [r.type, r.version, r.author].filter(Boolean).join(' · ');
      card.appendChild(h);
      card.appendChild(p);
      card.appendChild(meta);
      if (r.homepage || r.url) {
        var row = document.createElement('div');
        row.className = 'row';
        var btn = document.createElement('button');
        btn.textContent = '打开来源主页';
        btn.onclick = function () {
          var b = bridge();
          var url = r.homepage || r.url;
          if (b && url) { b.shell.openUrl(url); }
        };
        row.appendChild(btn);
        card.appendChild(row);
      }
      listEl.appendChild(card);
    });
    say('共 ' + rules.length + ' 个来源，显示 ' + shown.length + ' 个');
  }

  function save(data) {
    var b = bridge();
    if (b) { b.kv.set(CACHE_KEY, JSON.stringify(data)).catch(function () {}); }
  }

  function refresh() {
    say('正在刷新来源…');
    return fetchJson(CDN).catch(function () {
      return fetchJson(RAW);
    }).then(function (data) {
      rules = normalize(data);
      save(rules);
      render();
    }).catch(function (e) {
      say('刷新失败（' + e.message + '），显示的是缓存', true);
      render();
    });
  }

  document.getElementById('reload').onclick = refresh;
  qEl.oninput = render;

  loadCached().then(function (data) {
    if (data && data.length) {
      rules = data;
      render();
    }
    return refresh();
  });
})();
</script>
</body>
</html>
'@
}

# ── ① 生成每个插件的清单与资产 ────────────────────────────────────────
Write-Host "[1/3] 生成插件目录与清单..." -ForegroundColor Yellow
& $ApplyHashes
if ($HashMap.Count -gt 0) {
  Write-Host ("  已套用 {0} 条实测校验和（deps.sha256）" -f $HashMap.Count) -ForegroundColor DarkGray
} else {
  Write-Host "  没有 deps.sha256：依赖留空 sha256（只走主地址；发布前请跑 -Hash）" -ForegroundColor DarkYellow
}
if (Test-Path $WorkDir) { Remove-Item $WorkDir -Recurse -Force }
New-Item -ItemType Directory -Path $WorkDir -Force | Out-Null

foreach ($id in $Ids) {
  $meta = $Plugins[$id]
  $dir = Join-Path $WorkDir $id
  New-Item -ItemType Directory -Path $dir -Force | Out-Null

  $manifest = [ordered]@{
    id = $id
    name = $meta.name
    description = $meta.description
    version = $Version
    entry = $meta.entry
    abi = $meta.abi
    kind = $meta.kind
    category = $meta.category
    platforms = @("windows")
    minHostVersion = $MinHost
    keywords = $meta.keywords
    icon = ""
    homepage = $Homepage
  }
  if ($meta.ContainsKey("ui")) { $manifest["ui"] = $meta.ui }
  if ($meta.ContainsKey("sidecar")) { $manifest["sidecar"] = $meta.sidecar }
  if ($meta.permissions.Count -gt 0) { $manifest["permissions"] = $meta.permissions }
  if ($meta.deps.Count -gt 0) { $manifest["dependencies"] = $meta.deps }

  $json = $manifest | ConvertTo-Json -Depth 8
  Write-Utf8 (Join-Path $dir "lunac-plugin.json") $json

  if ($id -eq "resource-hub") {
    Write-Utf8 (Join-Path $dir "index.html") (Get-ResourceHubHtml)
  }
  if ($id -eq "pet") {
    # CMD-052A：ZipVoice 资产下线后，pet 包只剩 Live2D。渲染器 `live2d-engine.js`
    # 只在仓库里（`app\plugin-dist\pet\engine\`），以前靠 CMake POST_BUILD 拷进
    # `<exe>\plugins\pet\engine\`；市场装完的目录也得有它，否则桌宠窗直接白屏。
    # 源文件必须在：缺了就当场炸，不能悄悄打出一个「装得上但用不了」的包。
    $engineSrc = Join-Path $Root "app\plugin-dist\pet\engine\live2d-engine.js"
    if (-not (Test-Path -LiteralPath $engineSrc)) {
      throw "缺少桌宠渲染器：$engineSrc（pet 包必须带上它，否则装完打不开桌宠）"
    }
    $engineDst = Join-Path $dir "engine\live2d-engine.js"
    New-Item -ItemType Directory -Path (Split-Path -Parent $engineDst) -Force | Out-Null
    Copy-Item -LiteralPath $engineSrc -Destination $engineDst -Force
    Write-Host ("    + engine/live2d-engine.js ({0} KB)" -f `
      [math]::Round((Get-Item -LiteralPath $engineDst).Length / 1KB, 1)) -ForegroundColor DarkGray
    # Cubism Core 的授权文件跟着包走（Live2D 再分发要求带上）。有就拷、没有不编。
    $licenseDir = Join-Path $Root "app\plugin-dist\pet\licenses\live2d-cubism-core"
    if (Test-Path -LiteralPath $licenseDir) {
      $licenseDst = Join-Path $dir "licenses\live2d-cubism-core"
      New-Item -ItemType Directory -Path $licenseDst -Force | Out-Null
      foreach ($name in @("LICENSE.md", "RedistributableFiles.txt")) {
        $src = Join-Path $licenseDir $name
        if (Test-Path -LiteralPath $src) {
          Copy-Item -LiteralPath $src -Destination (Join-Path $licenseDst $name) -Force
          Write-Host "    + licenses/live2d-cubism-core/$name" -ForegroundColor DarkGray
        }
      }
    }
  }
  Write-Host ("  {0}  v{1}  ({2} 条依赖)" -f $id, $Version, $meta.deps.Count) -ForegroundColor DarkGray
}

# ── ② 打 zip（按 category 分目录）────────────────────────────────────
Write-Host "[2/3] 打包 zip..." -ForegroundColor Yellow
$entries = New-Object System.Collections.Generic.List[object]
foreach ($id in $Ids) {
  $meta = $Plugins[$id]
  $pkgDir = Join-Path $OutRoot ("packages\" + $meta.category)
  New-Item -ItemType Directory -Path $pkgDir -Force | Out-Null
  $zip = Join-Path $pkgDir ("{0}-{1}.zip" -f $id, $Version)
  New-PluginZip (Join-Path $WorkDir $id) $zip
  # 变量名不能叫 $hash：PowerShell 不区分大小写，会和 -Hash 参数同名而炸。
  $zipSha = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLower()
  $kb = [math]::Round((Get-Item -LiteralPath $zip).Length / 1KB, 1)
  Write-Host ("  {0}  ({1} KB, sha256 {2})" -f $zip, $kb, $zipSha.Substring(0, 12)) -ForegroundColor Green

  $rel = "packages/{0}/{1}-{2}.zip" -f $meta.category, $id, $Version
  $entries.Add([ordered]@{
    id = $id
    name = $meta.name
    description = $meta.description
    version = $Version
    abi = $meta.abi
    kind = $meta.kind
    category = $meta.category
    platforms = @("windows")
    minHostVersion = $MinHost
    url = "$RepoRaw/$rel"
    mirrors = @("$RepoCdn/$rel")
    sha256 = $zipSha
    keywords = $meta.keywords
    icon = ""
    homepage = $Homepage
  })
}

# ── ③ 索引 + 说明 ────────────────────────────────────────────────────
Write-Host "[3/3] 写 index.json 与 README.md..." -ForegroundColor Yellow
$indexPath = Join-Path $OutRoot "index.json"
# PS 5.1 的 ConvertTo-Json 对 List<object> 会挑错重载（"Argument types do not match"），
# 先落成 object[] 再序列化。
$indexArray = $entries.ToArray()
$indexJson = ConvertTo-Json -InputObject $indexArray -Depth 8
Write-Utf8 $indexPath ([string]$indexJson)

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add("# v2 插件市场产物")
$lines.Add("")
$lines.Add("由 ``scripts/build-plugins-v2.ps1`` 生成，请勿手改。")
$lines.Add("")
$lines.Add("- ``index.json``：v2 市场索引（``abi: 2`` / ``kind`` / ``category`` / ``sha256`` / ``mirrors``）。")
$lines.Add("- ``packages/<category>/<id>-$Version.zip``：可直接被市场安装管线安装的插件包。")
$lines.Add("")
$lines.Add("## 包清单")
$lines.Add("")
$lines.Add("| id | 版本 | 类型 | 分类 | 依赖条数 | sha256 |")
$lines.Add("| --- | --- | --- | --- | --- | --- |")
foreach ($e in $entries) {
  $lines.Add(("| {0} | {1} | {2} | {3} | {4} | ``{5}`` |" -f $e.id, $e.version, $e.kind, $e.category, $Plugins[$e.id].deps.Count, $e.sha256))
}
$lines.Add("")
$lines.Add("## 依赖校验和")
$lines.Add("")
if ($HashMap.Count -gt 0) {
  $lines.Add("``deps.sha256`` 里有 $($HashMap.Count) 条**实测**校验和，打包时已写进清单。")
} else {
  $lines.Add("**当前没有 ``deps.sha256``**：所有依赖的 ``sha256`` 是空的，宿主只校验 https 并打一条 warn。")
  $lines.Add("这样包能装，但走不了镜像回退。发布前请先跑一次 ``-Hash``：")
  $lines.Add("")
  $lines.Add("``````")
  $lines.Add("powershell -ExecutionPolicy Bypass -File scripts\build-plugins-v2.ps1 -Hash")
  $lines.Add("``````")
  $lines.Add("")
  $lines.Add("它会把每个依赖下到 temp、实测 sha256、写进 ``release\plugins-v2\deps.sha256``；")
  $lines.Add("之后再来一次普通打包，清单里就带上校验和与 ``mirrors``。")
}
$lines.Add("")
$lines.Add("## 发布")
$lines.Add("")
$lines.Add("把 ``index.json`` 与 ``packages/`` 整体推到 ``LythrumMoon/lunac-plugins`` 的 ``main`` 分支即可；")
$lines.Add("本脚本不联网、不推送。发布后索引地址为 ``$RepoRaw/index.json``。")
$lines.Add("")
Write-Utf8 (Join-Path $OutRoot "README.md") ($lines -join "`n")

# ── 校验（-Verify 时才跑）：每个 zip 都要含清单，且清单能被 serde 口径解析 ──
if ($Verify) {
  foreach ($e in $entries) {
    $zipPath = Join-Path $OutRoot ("packages\{0}\{1}-{2}.zip" -f $e.category, $e.id, $e.version)
    $zip = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
      $hit = @($zip.Entries | Where-Object { $_.FullName -eq "lunac-plugin.json" })
      if ($hit.Count -ne 1) { throw "$($e.id): zip 根必须有且只有一份 lunac-plugin.json" }
      # 同一坑：StreamReader 默认按 UTF-8 无 BOM 也能读，但 zip 里若将来加了 BOM 也要稳，
      # 显式传 UTF-8 编码器，别用 ASCII(默认)。
      $reader = New-Object System.IO.StreamReader($hit[0].Open(), (New-Object System.Text.UTF8Encoding($false)))
      try { $text = $reader.ReadToEnd() } finally { $reader.Dispose() }
    } finally { $zip.Dispose() }
    $parsed = $text | ConvertFrom-Json
    if ($parsed.id -ne $e.id) { throw "$($e.id): 清单 id 与索引不一致" }
    if ($parsed.abi -ne 2) { throw "$($e.id): 清单 abi 必须是 2" }
    if ($parsed.version -ne $e.version) { throw "$($e.id): 清单版本与索引不一致" }
  }
  # 必须显式按 UTF-8 读：PS 5.1 的 Get-Content 对无 BOM 文件按 ANSI(GBK) 解码，
  # 中文会被读成乱码并让 ConvertFrom-Json 直接报错（本脚本刚才就踩到了）。
  $idxText = [IO.File]::ReadAllText($indexPath, (New-Object System.Text.UTF8Encoding($false)))
  $idx = $idxText | ConvertFrom-Json
  $idxCount = @($idx).Count
  if ($idxCount -ne $entries.Count) { throw "index.json 条数（$idxCount）与产物（$($entries.Count)）不一致" }
  Write-Host ("  校验通过：{0} 个包 + index.json" -f $entries.Count) -ForegroundColor Green
}

Remove-Item $WorkDir -Recurse -Force -ErrorAction SilentlyContinue
Write-Host ""
Write-Host ("完成：{0} 个 v2 插件包 -> {1}" -f $entries.Count, $OutRoot) -ForegroundColor Green
