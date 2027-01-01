<#
.SYNOPSIS
    Android 真机 / 模拟器调试辅助：安装、启动、截图、点击、滑动、按键与唤醒。

.DESCRIPTION
    只封装常规 adb 操作（install / am / input / screencap / wm dismiss-keyguard），
    不会修改系统显示设置（wm size / wm density / user_rotation）或系统语言。
    坐标是设备物理像素（与 `screencap` 原图一致）：逻辑点 = 像素 / (density / 160)。
    真机 1216×2640 / density 560 时为 347×754 逻辑点。

    截图默认写到 out\agent\android-<时间戳>.png（被 .gitignore 忽略），相对路径按仓库根解析。
    `tap` / `swipe` 的真机长按用 `-DurationMs 800` 以上；屏幕休眠先 `wake`。

.PARAMETER Action
    install       安装 APK（默认 arm64-v8a release 包；真机 INSTALL_FAILED_ABORTED 时需解锁并确认）
    launch        启动 org.llt.timetable/.MainActivity
    force-stop    强制停止应用
    shot          截图：shot [输出路径]
    tap           点击：tap <x> <y>
    swipe         滑动：swipe <x1> <y1> <x2> <y2> [-DurationMs 300]
    key           按键：key <KEYCODE_*> / enter / back / home
    text          输入 ASCII 文本：text <文本>（空格自动转 %s；中文请用应用内输入法）
    wake          唤醒屏幕并收起锁屏（KEYCODE_WAKEUP + wm dismiss-keyguard）
    devices       列出 adb 设备
    info          打印设备型号、Android 版本、分辨率、密度、应用版本与当前焦点

.PARAMETER Device
    adb 序列号（多设备时必填）；缺省用 adb 默认设备。

.PARAMETER Package
    应用包名，默认 org.llt.timetable。

.PARAMETER Apk
    install 的 APK 路径；缺省用 android\app\build\outputs\apk\release\app-arm64-v8a-release.apk。

.PARAMETER DurationMs
    swipe 的手势时长（毫秒），默认 300；长按用 ≥ 800。

.EXAMPLE
    pwsh -File scripts\debug\android.ps1 wake
    pwsh -File scripts\debug\android.ps1 launch
    pwsh -File scripts\debug\android.ps1 shot out\agent\android-audit\od.png
    pwsh -File scripts\debug\android.ps1 tap 600 1300
    pwsh -File scripts\debug\android.ps1 swipe 600 2100 600 600 -DurationMs 400
    pwsh -File scripts\debug\android.ps1 key KEYCODE_BACK
    pwsh -File scripts\debug\android.ps1 force-stop
    pwsh -File scripts\debug\android.ps1 install
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidateSet('install', 'launch', 'force-stop', 'shot', 'tap', 'swipe', 'key', 'text', 'wake', 'devices', 'info')]
    [string]$Action,
    [Parameter(Position = 1)]
    [string]$Arg1,
    [Parameter(Position = 2)]
    [string]$Arg2,
    [Parameter(Position = 3)]
    [string]$Arg3,
    [Parameter(Position = 4)]
    [string]$Arg4,
    [string]$Device,
    [string]$Package = 'org.llt.timetable',
    [string]$Apk,
    [int]$DurationMs = 300
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent (Split-Path -Parent $scriptDir)
$script:adbArgs = @()
if ($Device) { $script:adbArgs = @('-s', $Device) }

function Invoke-Adb {
    param([string[]]$AdbArgs)
    $output = & adb @script:adbArgs @AdbArgs
    if ($LASTEXITCODE -ne 0) {
        throw "adb 失败（退出码 $LASTEXITCODE）：adb $($script:adbArgs -join ' ') $($AdbArgs -join ' ')"
    }
    return $output
}

function Invoke-AdbQuiet {
    param([string[]]$AdbArgs)
    & adb @script:adbArgs @AdbArgs | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "adb 失败（退出码 $LASTEXITCODE）：adb $($script:adbArgs -join ' ') $($AdbArgs -join ' ')"
    }
}

function Resolve-RepoPath([string]$Path) {
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    return [IO.Path]::GetFullPath((Join-Path $repoRoot $Path))
}

function ConvertTo-IntArg([string]$Value, [string]$Name) {
    $parsed = 0
    if (-not [int]::TryParse($Value, [ref]$parsed)) {
        throw "$Name 要整数，收到「$Value」"
    }
    return $parsed
}

switch ($Action) {
    'devices' {
        & adb @script:adbArgs devices -l
        if ($LASTEXITCODE -ne 0) { throw 'adb devices 失败' }
    }
    'info' {
        $model = (Invoke-Adb @('shell', 'getprop', 'ro.product.model')) -join ' '
        $release = (Invoke-Adb @('shell', 'getprop', 'ro.build.version.release')) -join ' '
        $size = (Invoke-Adb @('shell', 'wm', 'size')) -join ' '
        $density = (Invoke-Adb @('shell', 'wm', 'density')) -join ' '
        Write-Host "model: $model"
        Write-Host "android: $release"
        Write-Host "size: $size"
        Write-Host "density: $density"
        $version = (Invoke-Adb @('shell', 'dumpsys', 'package', $Package)) |
            Select-String -Pattern 'versionName=' | Select-Object -First 1
        if ($version) {
            $line = "$version".Trim()
            Write-Host "package: $Package $line"
        } else {
            Write-Host "package: $Package（未安装？）"
        }
        $focus = (Invoke-Adb @('shell', 'dumpsys', 'window')) |
            Select-String -Pattern 'mCurrentFocus' | Select-Object -First 1
        if ($focus) { Write-Host ("focus: " + "$focus".Trim()) }
    }
    'install' {
        $apkPath = if ($Apk) {
            Resolve-RepoPath $Apk
        } else {
            Join-Path $repoRoot 'android\app\build\outputs\apk\release\app-arm64-v8a-release.apk'
        }
        if (-not (Test-Path -LiteralPath $apkPath -PathType Leaf)) {
            throw "找不到 APK：$apkPath（先跑 pwsh -File android\build.ps1 -Release，或用 -Apk 指定）"
        }
        Write-Host "==> 安装 $apkPath"
        & adb @script:adbArgs install -r $apkPath
        if ($LASTEXITCODE -ne 0) {
            throw '安装失败（真机 INSTALL_FAILED_ABORTED 需解锁并在设备上确认安装）'
        }
    }
    'launch' {
        $component = "$Package/.MainActivity"
        $output = Invoke-Adb @('shell', 'am', 'start', '-n', $component)
        Write-Host ($output -join "`n")
    }
    'force-stop' {
        Invoke-AdbQuiet @('shell', 'am', 'force-stop', $Package)
        Write-Host "已强制停止 $Package"
    }
    'wake' {
        Invoke-AdbQuiet @('shell', 'input', 'keyevent', 'KEYCODE_WAKEUP')
        # 没有锁屏 / 不需要权限时可能返回非零，不让它中断。
        & adb @script:adbArgs shell wm dismiss-keyguard 2>$null | Out-Null
        Write-Host '已发送唤醒并尝试收起锁屏'
    }
    'shot' {
        $path = if ($Arg1) {
            Resolve-RepoPath $Arg1
        } else {
            Join-Path $repoRoot ("out\agent\android-{0:yyyyMMdd-HHmmss}.png" -f (Get-Date))
        }
        $parent = Split-Path -Parent $path
        if ($parent) { New-Item -ItemType Directory -Path $parent -Force | Out-Null }
        # PowerShell 7 对原生命令重定向保留原始字节，PNG 可直接用 > 落盘。
        & adb @script:adbArgs exec-out screencap -p > $path
        if ($LASTEXITCODE -ne 0) { throw 'screencap 失败（屏幕休眠时先 wake）' }
        $size = (Get-Item -LiteralPath $path).Length
        if ($size -eq 0) { throw 'screencap 输出为空（屏幕休眠 / 锁屏时先 wake）' }
        Write-Host "截图 $path（$size 字节）"
    }
    'tap' {
        $x = ConvertTo-IntArg $Arg1 'tap 的 x'
        $y = ConvertTo-IntArg $Arg2 'tap 的 y'
        Invoke-AdbQuiet @('shell', 'input', 'tap', "$x", "$y")
        Write-Host "已点击 ($x, $y)"
    }
    'swipe' {
        $x1 = ConvertTo-IntArg $Arg1 'swipe 的 x1'
        $y1 = ConvertTo-IntArg $Arg2 'swipe 的 y1'
        $x2 = ConvertTo-IntArg $Arg3 'swipe 的 x2'
        $y2 = ConvertTo-IntArg $Arg4 'swipe 的 y2'
        if ($DurationMs -lt 1) { throw '-DurationMs 要正整数' }
        Invoke-AdbQuiet @('shell', 'input', 'swipe', "$x1", "$y1", "$x2", "$y2", "$DurationMs")
        Write-Host "已滑动 ($x1, $y1) → ($x2, $y2)，${DurationMs}ms"
    }
    'key' {
        if (-not $Arg1) { throw 'key 需要键名：key <KEYCODE_*> / enter / back / home' }
        $key = switch ($Arg1.ToLowerInvariant()) {
            'enter' { 'KEYCODE_ENTER' }
            'back' { 'KEYCODE_BACK' }
            'home' { 'KEYCODE_HOME' }
            'wakeup' { 'KEYCODE_WAKEUP' }
            default { $Arg1 }
        }
        Invoke-AdbQuiet @('shell', 'input', 'keyevent', $key)
        Write-Host "已按键 $key"
    }
    'text' {
        if (-not $Arg1) { throw 'text 需要文本：text <ASCII 文本>' }
        if ($Arg1 -match '[^\x20-\x7E]') {
            throw 'adb input text 只支持 ASCII；中文请输入框内用应用输入法或剪贴板'
        }
        $encoded = $Arg1 -replace ' ', '%s'
        Invoke-AdbQuiet @('shell', 'input', 'text', $encoded)
        Write-Host "已输入 $Arg1"
    }
}
