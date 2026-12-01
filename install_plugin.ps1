param(
    [switch]$Uninstall,
    [string]$MihomoExe = ""
)

$ErrorActionPreference = "Stop"

$PluginName = "obs_mihomo_proxy"
$PluginRoot = Join-Path $env:ProgramData "obs-studio\plugins\$PluginName"
$DataDir    = Join-Path $PluginRoot "data"
$TargetDll  = Join-Path $PluginRoot "$PluginName.dll"
$SourceDll = Join-Path $PSScriptRoot "target\release\$PluginName.dll"
if (-not (Test-Path $SourceDll)) {
    $ReleaseDll = Join-Path $PSScriptRoot "$PluginName\$PluginName.dll"
    if (Test-Path $ReleaseDll) {
        $SourceDll = $ReleaseDll
    }
}

if (Get-Process -Name "obs64" -ErrorAction SilentlyContinue) {
    Write-Warning "检测到 OBS Studio (obs64.exe) 正在运行，请先完全关闭 OBS 后再执行安装/卸载。"
    exit 1
}

if ($Uninstall) {
    if (Test-Path $PluginRoot) {
        Remove-Item -Path $PluginRoot -Recurse -Force
        Write-Host "已卸载插件目录：$PluginRoot" -ForegroundColor Green
    } else {
        Write-Host "未找到已安装的插件目录：$PluginRoot" -ForegroundColor Yellow
    }
    exit 0
}

if (-not (Test-Path $SourceDll)) {
    Write-Error "未找到编译产物：$SourceDll`n请先运行 cargo build --release 编译插件。"
    exit 1
}

New-Item -ItemType Directory -Force -Path $PluginRoot | Out-Null
New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
Copy-Item -Path $SourceDll -Destination $TargetDll -Force
Write-Host "已安装 OBS 插件：$TargetDll" -ForegroundColor Green

if (-not [string]::IsNullOrWhiteSpace($MihomoExe)) {
    if (-not (Test-Path $MihomoExe)) {
        Write-Error "指定的 mihomo.exe 不存在：$MihomoExe"
        exit 1
    }
    $TargetMihomo = Join-Path $PluginRoot "mihomo.exe"
    Copy-Item -Path $MihomoExe -Destination $TargetMihomo -Force
    Write-Host "已复制 mihomo.exe：$TargetMihomo" -ForegroundColor Green
} else {
    $AutoMihomo = Join-Path $PluginRoot "mihomo.exe"
    if (-not (Test-Path $AutoMihomo)) {
        Write-Host ""
        Write-Host "提示：请将官方原版 mihomo.exe 放到以下目录（或在 OBS 插件设置窗口手动浏览指定）：" -ForegroundColor Cyan
        Write-Host "  $AutoMihomo"
    }
}

Write-Host ""
Write-Host "安装完成！重新打开 OBS Studio，点击顶部菜单「工具 -> 代理推流设置」即可配置。" -ForegroundColor Green
