<#
.SYNOPSIS
    在确定性环境里启动 llt-gui，并用 inspection 协议跑一遍界面场景。

.DESCRIPTION
    每次运行都用全新的临时配置（out\agent\ 下）、固定的「今天 / 钟点」（LLT_TODAY /
    LLT_NOW）、关闭启动时联网检查（LLT_OFFLINE=1），并挑一个空闲端口给
    EGUI_INSPECTION，避免和本机已开的窗口或并行 agent 抢端口。

    需要本地有时刻表数据库：默认优先读 out\timetable\llt-timetable.sqlite，
    结构版本与当前工具不一致时退回提交的 fixtures\llt-timetable.sqlite，也可用 -Database 或
    LLT_DB 指定（显式指定但结构版本不匹配会直接报错）。产物（截图、配置）都落在 out\agent\ 下（被忽略）。

.PARAMETER Scenario
    场景名，目前有 smoke：站站查询 → 表格 / 路线切换 → 打开车次详情，并逐步断言。
    可扩展：客户端里加同名分支即可。

.PARAMETER Theme
    浅色 / 深色（写进临时配置的 ui.theme）。

.PARAMETER Width
    -Height 逻辑点尺寸；启动后通过 inspection 协议 Resize，不依赖 Win32 窗口缩放。

.PARAMETER Locale
    界面语言（system / zh-cn / en / ja）；不填沿用默认跟随系统。

.PARAMETER DataLocale
    数据语言（follow_ui / zh-cn / en / ja）；不填沿用默认跟随界面。

.PARAMETER Today
    固定「今天」（YYYY-MM-DD），默认 2026-12-29。
    该日期同时落在 fixture（2026-01-01..2026-12-31）与完整库（车次 date_from
    自 2026-12-28 起）的有效范围内，避免完整库上查到「全车不开行」导致路线视图为空。

.PARAMETER Now
    固定当前钟点（HH:MM），默认 12:00。

.PARAMETER Touch
    按触摸屏（LLT_TOUCH=1）启动，复现手机布局（底栏标签页、整页详情、触摸参数区）；
    不填时沿用外部 LLT_TOUCH（未设即桌面鼠标布局）。

.PARAMETER Database
    时刻表数据库路径；缺省用 out\timetable\llt-timetable.sqlite。

.PARAMETER SkipBuild
    跳过 cargo build（客户端与 GUI 已是最新时用）。

.PARAMETER OutDir
    产物目录；缺省 `out\agent\<场景>-<主题>-<宽>x<高>`。并行 agent 同时跑同一组参数时各给一个。

.PARAMETER KeepOpen
    场景跑完后不关 GUI，方便接着手动 / 用 inspect_client 调试；失败时仍会关闭。

.EXAMPLE
    pwsh -File scripts\debug\scenario.ps1 -Scenario smoke -Theme light -Width 1280 -Height 800

.EXAMPLE
    # 深色窄屏（手机宽度）
    pwsh -File scripts\debug\scenario.ps1 -Theme dark -Width 420 -Height 800
#>
[CmdletBinding()]
param(
    [ValidateSet('smoke')]
    [string]$Scenario = 'smoke',
    [ValidateSet('light', 'dark')]
    [string]$Theme = 'light',
    [ValidateSet('system', 'zh-cn', 'en', 'ja')]
    [string]$Locale,
    [ValidateSet('follow_ui', 'zh-cn', 'en', 'ja')]
    [string]$DataLocale,
    [int]$Width = 1280,
    [int]$Height = 800,
    [string]$OutDir,
    [string]$Database,
    [string]$Today = '2026-12-29',
    [string]$Now = '12:00',
    [switch]$Touch,
    [switch]$SkipBuild,
    [switch]$KeepOpen
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent (Split-Path -Parent $scriptDir)

function Resolve-RepoPath([string]$Path) {
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    return [IO.Path]::GetFullPath((Join-Path $repoRoot $Path))
}

# 从 crates/lltdata 读当前工具要求的结构版本；读不到返回 $null（不因环境差异阻断场景）。
function Get-ExpectedSchemaVersion {
    $exportRs = Join-Path $repoRoot 'crates\lltdata\src\export.rs'
    if (-not (Test-Path -LiteralPath $exportRs -PathType Leaf)) { return $null }
    $match = Select-String -LiteralPath $exportRs -Pattern 'pub const SCHEMA_VERSION: i64 = (\d+);' |
        Select-Object -First 1
    if ($match) { return $match.Matches[0].Groups[1].Value }
    return $null
}

# 读库里的 meta.schema_version。没有 Python / 打不开 / 没 meta 表时返回 $null，
# 由调用方按「不兼容」处理。
function Get-DbSchemaVersion([string]$Path) {
    $code = @'
import sqlite3, sys
from pathlib import Path
try:
    uri = Path(sys.argv[1]).resolve().as_uri() + '?mode=ro'
    with sqlite3.connect(uri, uri=True) as conn:
        row = conn.execute("SELECT value FROM meta WHERE key = 'schema_version'").fetchone()
    if row and row[0]:
        print(row[0])
except Exception:
    sys.exit(1)
'@
    try {
        $output = & python -c $code $Path 2>$null
        if ($LASTEXITCODE -ne 0) { return $null }
        $text = ($output | Select-Object -First 1)
        if ($text) { return "$text".Trim() }
    } catch { }
    return $null
}

$expectedSchema = Get-ExpectedSchemaVersion
$explicitDb = if ($Database) { $Database } elseif ($env:LLT_DB) { $env:LLT_DB } else { $null }
if ($explicitDb) {
    $dbPath = Resolve-RepoPath $explicitDb
    if (-not (Test-Path -LiteralPath $dbPath -PathType Leaf)) {
        throw "找不到指定的时刻表数据库：$dbPath（-Database / LLT_DB）"
    }
    $actualSchema = Get-DbSchemaVersion $dbPath
    if ($expectedSchema -and $actualSchema -ne $expectedSchema) {
        $found = if ($actualSchema) { "v$actualSchema" } else { '未知（打不开或无 meta 表）' }
        throw "指定的时刻表数据库结构版本为 $found，当前工具需要 v$expectedSchema；请用 llt build 重建或换一份库：$dbPath"
    }
} else {
    # 本机完整库更全，但结构过旧时会直接落到「数据需要重建」页：先比结构版本，
    # 不一致就退回提交的迷你 fixture（干净检出 / CI 本来就走 fixture）。
    $localDb = Join-Path $repoRoot 'out\timetable\llt-timetable.sqlite'
    $fixtureDb = Join-Path $repoRoot 'fixtures\llt-timetable.sqlite'
    $fixtureExists = Test-Path -LiteralPath $fixtureDb -PathType Leaf
    $localExists = Test-Path -LiteralPath $localDb -PathType Leaf
    $dbPath = $null
    if ($localExists) {
        $localSchema = Get-DbSchemaVersion $localDb
        if (-not $expectedSchema -or $localSchema -eq $expectedSchema) {
            $dbPath = $localDb
        } elseif ($fixtureExists) {
            $found = if ($localSchema) { "v$localSchema" } else { '未知' }
            Write-Host "==> 跳过本机库 out\timetable\llt-timetable.sqlite（结构版本 $found，当前需要 v$expectedSchema），改用 fixtures\llt-timetable.sqlite"
            $dbPath = $fixtureDb
        } else {
            $found = if ($localSchema) { "v$localSchema" } else { '未知' }
            throw "本机时刻表数据库结构版本为 $found，当前工具需要 v$expectedSchema，且没有可退回的 $fixtureDb；请重建本机库"
        }
    } elseif ($fixtureExists) {
        $dbPath = $fixtureDb
    } else {
        throw "找不到时刻表数据库：$localDb 与 $fixtureDb 都不存在（先准备数据，或用 -Database 指定）"
    }
}

$outDir = if ($OutDir) {
    Resolve-RepoPath $OutDir
} else {
    Join-Path $repoRoot "out\agent\$Scenario-$Theme-${Width}x${Height}"
}
New-Item -ItemType Directory -Path $outDir -Force | Out-Null
$configPath = Join-Path $outDir 'llt-gui.json'
$faresPath = Join-Path $outDir 'llt-fares.json'
Remove-Item -LiteralPath $faresPath -ErrorAction SilentlyContinue
# 每次全新配置：固定主题与起始页，别继承上一次运行留下的查询词 / 列宽 / 日期。
$uiConfig = @{ tab = 'od'; theme = $Theme }
if ($Locale) { $uiConfig.locale = $Locale }
$config = @{ ui = $uiConfig }
if ($DataLocale) { $config.data = @{ locale = $DataLocale } }
$configJson = $config | ConvertTo-Json -Compress -Depth 4
[IO.File]::WriteAllText($configPath, $configJson, [Text.UTF8Encoding]::new($false))

$cargoTarget = if ($env:CARGO_TARGET_DIR) {
    Resolve-RepoPath $env:CARGO_TARGET_DIR
} else {
    Join-Path $repoRoot 'target'
}
$debugDir = Join-Path $cargoTarget 'debug'
$guiExe = Join-Path $debugDir 'llt-gui.exe'
$clientExe = Join-Path $debugDir 'examples\inspect_client.exe'

if (-not $SkipBuild) {
    Write-Host '==> 构建 inspection 版 llt-gui 与 inspect_client'
    Push-Location $repoRoot
    try {
        & cargo build -p llt-gui --features inspection --bin llt-gui --example inspect_client
        if ($LASTEXITCODE -ne 0) { throw 'cargo build 失败（见上面的编译错误）' }
    } finally {
        Pop-Location
    }
}
foreach ($exe in @($guiExe, $clientExe)) {
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw "找不到 $exe；先去掉 -SkipBuild 构建一次"
    }
}

# 挑一个空闲回环端口：不和默认 5719 上可能存在的窗口 / 并行场景冲突。
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
$listener.Start()
$port = $listener.LocalEndpoint.Port
$listener.Stop()
$addr = "127.0.0.1:$port"

$envOverrides = @{
    EGUI_INSPECTION = $addr
    LLT_TODAY       = $Today
    LLT_NOW         = $Now
    LLT_OFFLINE     = '1'
}
if ($Touch) { $envOverrides['LLT_TOUCH'] = '1' }
$savedEnv = @{}
$proc = $null
$ok = $false
try {
    foreach ($name in $envOverrides.Keys) {
        $savedEnv[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
        [Environment]::SetEnvironmentVariable($name, $envOverrides[$name], 'Process')
    }
    try {
        $proc = Start-Process -FilePath $guiExe `
            -ArgumentList @('--db', $dbPath, '--config', $configPath) `
            -WorkingDirectory $repoRoot -PassThru
    } finally {
        foreach ($name in $savedEnv.Keys) {
            [Environment]::SetEnvironmentVariable($name, $savedEnv[$name], 'Process')
        }
    }
    $pointerLabel = if ($Touch) { '触摸' } elseif ($env:LLT_TOUCH) { '触摸（继承 LLT_TOUCH）' } else { '鼠标' }
    Write-Host "==> 已启动 llt-gui（pid $($proc.Id)，inspection $addr，今天 $Today $Now，主题 $Theme，${Width}×${Height}，$pointerLabel）"

    function Invoke-Client([string[]]$ClientArgs) {
        & $clientExe @ClientArgs
        if ($LASTEXITCODE -ne 0) {
            throw "inspect_client 失败（退出码 $LASTEXITCODE）：$($ClientArgs -join ' ')"
        }
    }

    Invoke-Client @('--addr', $addr, '--wait', '20000', 'wait')
    Invoke-Client @('--addr', $addr, 'resize', "$Width", "$Height")
    $smokeArgs = @('--addr', $addr, '--wait', '5000', $Scenario, '--out', $outDir)
    if ($Locale -and $Locale -ne 'system') { $smokeArgs += @('--locale', $Locale) }
    Invoke-Client $smokeArgs

    $ok = $true
    Write-Host "==> 场景 $Scenario 通过"
    Get-ChildItem -LiteralPath $outDir -Filter '*.png' | Sort-Object Name | ForEach-Object {
        Write-Host "    截图 $($_.FullName)"
    }
    Write-Host "    配置 $configPath"
    if ($KeepOpen) {
        Write-Host "    GUI 保持运行：pid $($proc.Id)，inspection $addr"
        Write-Host "    继续调试：$clientExe --addr $addr tree"
    }
} finally {
    if ($proc -and -not $proc.HasExited -and (-not $KeepOpen -or -not $ok)) {
        Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
        try { [void]$proc.WaitForExit(3000) } catch { }
    }
}
