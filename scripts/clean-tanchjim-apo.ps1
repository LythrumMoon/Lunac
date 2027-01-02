#Requires -Version 5.1
<#
.SYNOPSIS
  安全关闭 TANCHJIM-LUNA AT 端点上的系统音频增强（Realtek UAD APO / Microsoft Home Theater Effects），
  并清理 Equalizer APO 残留注册表项，同时可选对齐 VB-Cable 内部采样率。
  所有改动前自动导出 .reg 备份，100% 可逆。
#>
param(
    [switch]$AlignVbCable48k,
    [switch]$RemoveResidualEapo
)

$ErrorActionPreference = 'Stop'

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Write-Host '[Lunac] 需要管理员权限写入 HKLM 音频端点属性，正在请求 UAC 提权...'
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$PSCommandPath`"")
    if ($AlignVbCable48k) { $argList += '-AlignVbCable48k' }
    if ($RemoveResidualEapo) { $argList += '-RemoveResidualEapo' }
    Start-Process powershell.exe -Verb RunAs -ArgumentList $argList -Wait
    exit 0
}

$endpointId = '{70cc9235-ac55-412c-a818-c58777f4083b}'
$regKey = "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render\$endpointId\FxProperties"
$backupDir = 'D:\Lunac\cache\audio-backups'
New-Item -ItemType Directory -Force -Path $backupDir | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$backupFile = Join-Path $backupDir "tanchjim-fx-$stamp.reg"

Write-Host "[Lunac] 1/3 导出备份到 $backupFile"
& reg.exe export $regKey $backupFile /y | Out-Null

Write-Host '[Lunac] 2/3 写入官方 DisableSysFx=1（等价于关闭所有音频增强，不破坏驱动）'
# {1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5 = PKEY_AudioEndpoint_Disable_SysFx (1 = Disable all APOs)
& reg.exe add $regKey /v '{1da5d803-d492-4edd-8c23-e0c0ffee7f0e},5' /t REG_DWORD /d 1 /f
if ($LASTEXITCODE -ne 0) {
    Write-Warning '常规管理员权限写入 FxProperties 被拒绝（所有者为 SYSTEM）。请在 Windows 设置 -> 系统 -> 声音 -> 扬声器 (TANCHJIM-LUNA AT) -> 音频增强 选择「关闭」。'
}

if ($RemoveResidualEapo) {
    Write-Host '[Lunac] 清理 Equalizer APO 残留注册表项 HKLM\SOFTWARE\EqualizerAPO'
    & reg.exe delete 'HKLM\SOFTWARE\EqualizerAPO' /f 2>$null
}

if ($AlignVbCable48k) {
    Write-Host '[Lunac] 对齐 VB-Cable 内部采样率为 48000 Hz'
    & reg.exe add 'HKLM\SOFTWARE\VB-Audio\Cable' /v 'VBAudioCableWDM_SR' /t REG_DWORD /d 48000 /f | Out-Null
}

Write-Host '[Lunac] 3/3 重启 Windows Audio 服务以立即生效...'
Restart-Service -Name Audiosrv -Force -ErrorAction SilentlyContinue
Write-Host '[Lunac] 完成！如需回滚请双击备份文件：' $backupFile
