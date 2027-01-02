#Requires -Version 5.1
<#
.SYNOPSIS
  安装 / 卸载 / 检查 Lunac 原生 Windows System Effects APO（lunac-apo.dll）。
  安装前自动导出目标端点 FxProperties 备份，支持一键无损还原。
#>
param(
    [ValidateSet('Status', 'Install', 'Uninstall')]
    [string]$Action = 'Status',
    [string]$EndpointId = '{70cc9235-ac55-412c-a818-c58777f4083b}',
    [string]$DllPath = 'D:\Lunac\resources\lunac-apo.dll'
)

$ErrorActionPreference = 'Stop'
$clsid = '{7A9E4B2C-6D1F-4E8A-9C3B-1F5E8A2D4C90}'
$clsidReg = "HKLM\SOFTWARE\Classes\CLSID\$clsid"
$fxReg = "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$EndpointId\FxProperties"

if ($Action -eq 'Status') {
    $dllExists = Test-Path $DllPath
    $dspExists = Test-Path (Join-Path (Split-Path -Parent $DllPath) 'lunac_apo_dsp.dll')
    $registered = Test-Path "Registry::$clsidReg"
    Write-Host "lunac-apo.dll:     $dllExists ($DllPath)"
    Write-Host "lunac_apo_dsp.dll: $dspExists"
    Write-Host "COM CLSID 注册:     $registered ($clsid)"
    exit 0
}

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host '[Lunac APO] 需要管理员权限，正在请求 UAC 提权...'
    $argsList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"", '-Action', $Action, '-EndpointId', $EndpointId, '-DllPath', "`"$DllPath`"")
    Start-Process powershell.exe -Verb RunAs -ArgumentList $argsList -Wait
    exit 0
}

$backupDir = 'D:\Lunac\cache\audio-backups'
New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'

if ($Action -eq 'Install') {
    if (-not (Test-Path $DllPath)) { throw "未找到 $DllPath，请先运行 crates\lunac-apo\native\build-apo.ps1" }
    $dspPath = Join-Path (Split-Path -Parent $DllPath) 'lunac_apo_dsp.dll'
    if (-not (Test-Path $dspPath)) { throw "未找到同目录 Rust DSP 核心 $dspPath" }

    $backupFile = Join-Path $backupDir "apo-install-backup-$stamp.reg"
    & reg.exe export $fxReg $backupFile /y | Out-Null
    Write-Host "[Lunac APO] 已备份目标端点 FxProperties 到 $backupFile"

    # 注册 COM CLSID InprocServer32 (Both)
    & reg.exe add $clsidReg /ve /t REG_SZ /d 'Lunac Tuning Engine APO' /f | Out-Null
    & reg.exe add "$clsidReg\InprocServer32" /ve /t REG_SZ /d $DllPath /f | Out-Null
    & reg.exe add "$clsidReg\InprocServer32" /v 'ThreadingModel' /t REG_SZ /d 'Both' /f | Out-Null

    # 绑定到目标输出端点的 LFX/SFX (PKEY_FX_StreamEffectClsid = {d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5)
    & reg.exe add $fxReg /v '{d04e05a6-594b-4fb6-a80d-01af5eed7d1d},5' /t REG_SZ /d $clsid /f
    Write-Host '[Lunac APO] 重启 Windows Audio 服务使 sAPO 生效...'
    Restart-Service -Name Audiosrv -Force -ErrorAction SilentlyContinue
    Write-Host '[Lunac APO] 安装完成！'
} elseif ($Action -eq 'Uninstall') {
    & reg.exe delete $clsidReg /f 2>$null
    $latestBackup = Get-ChildItem $backupDir -Filter 'apo-install-backup-*.reg' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($latestBackup) {
        Write-Host "[Lunac APO] 从备份还原 FxProperties：$($latestBackup.FullName)"
        & reg.exe import $latestBackup.FullName | Out-Null
    }
    Restart-Service -Name Audiosrv -Force -ErrorAction SilentlyContinue
    Write-Host '[Lunac APO] 已卸载并还原！'
}
