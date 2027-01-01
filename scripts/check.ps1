<#
.SYNOPSIS
    一条命令跑完提交前检查：fmt → clippy → test → doc。

.DESCRIPTION
    与 AGENTS.md 的手工检查口径一致，失败即停并返回非零退出码：
      1. 源码约定检查（GUI 平台分叉 / 时钟入口 / 表格骨架的硬规则）
      2. cargo fmt --all -- --check
      3. cargo clippy --workspace --all-targets -- -D warnings
      4. cargo test --workspace
      5. cargo doc -p llt-i18n -p lltdb -p lltdata -p lltnet --no-deps（RUSTDOCFLAGS=-D warnings）
     6. 用户文档三语一致性：py scripts/data/i18n_docs_check.py --strict

    测试默认读仓库提交的 fixtures\llt-timetable.sqlite，不依赖本机 out/ 数据；
    想拿完整本机库验证时设 LLT_TEST_DB=<库路径>。

.PARAMETER SkipDoc
    跳过 rustdoc 检查。

.EXAMPLE
    pwsh -File scripts\check.ps1

.EXAMPLE
    pwsh -File scripts\check.ps1 -SkipDoc
#>
[CmdletBinding()]
param(
    [switch]$SkipDoc
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$repoRoot = Split-Path -Parent $PSScriptRoot

function Invoke-Cargo([string]$Label, [string[]]$CargoArgs) {
    Write-Host "==> $Label"
    $started = Get-Date
    & cargo @CargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "$Label 失败（退出码 $LASTEXITCODE）"
    }
    $elapsed = ((Get-Date) - $started).TotalSeconds
    Write-Host ("    完成（{0:n1}s）" -f $elapsed)
}

# GUI 源码里最容易随提交腐烂的几条硬约定：文档里写过的“不要”，这里做成可执行检查。
# 规则只扫 gui/src 的 .rs；Allow 里的文件是文档明确写出的唯一例外。
function Assert-SourceRule {
    param(
        [string]$Label,
        [string]$Pattern,
        [string[]]$Allow
    )
    $root = Join-Path $repoRoot 'gui\src'
    $hits = [System.Collections.Generic.List[string]]::new()
    Get-ChildItem -LiteralPath $root -Filter '*.rs' -Recurse | ForEach-Object {
        $relative = [IO.Path]::GetRelativePath($repoRoot, $_.FullName).Replace('\', '/')
        if ($Allow -contains $relative) { return }
        $lineNumber = 0
        foreach ($line in [IO.File]::ReadAllLines($_.FullName)) {
            $lineNumber++
            if ($line -match $Pattern) {
                $hits.Add("${relative}:${lineNumber}: $($line.Trim())")
            }
        }
    }
    if ($hits.Count -gt 0) {
        throw "源码约定检查失败「$Label」（模式：$Pattern）：`n" + ($hits -join "`n")
    }
    Write-Host "    ok: $Label"
}

Push-Location $repoRoot
try {
    Write-Host '==> 源码约定检查'
    Assert-SourceRule 'GUI 里 Android 平台分叉只允许 fonts.rs' 'target_os\s*=\s*"android"' @('gui/src/fonts.rs')
    Assert-SourceRule '当前时间只允许从 clock.rs 读取' '(ZonedDateTime|Timestamp)::now\(|lltdb::date::today' @('gui/src/clock.rs')
    Assert-SourceRule '表格统一走 app 的 result_table / stops / via 骨架' 'TableBuilder::new' @('gui/src/app/table.rs', 'gui/src/app/stops.rs', 'gui/src/app/via.rs')

    Invoke-Cargo 'cargo fmt --all -- --check' @('fmt', '--all', '--', '--check')
    Invoke-Cargo 'cargo clippy --workspace --all-targets -- -D warnings' @(
        'clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'
    )
    Invoke-Cargo 'cargo test --workspace' @('test', '--workspace')

    if (-not $SkipDoc) {
        $previous = [Environment]::GetEnvironmentVariable('RUSTDOCFLAGS', 'Process')
        try {
            $rustdocFlags = if ($previous) { "$previous -D warnings" } else { '-D warnings' }
            [Environment]::SetEnvironmentVariable('RUSTDOCFLAGS', $rustdocFlags, 'Process')
            Invoke-Cargo 'cargo doc -p llt-i18n -p lltdb -p lltdata -p lltnet --no-deps' @(
                'doc', '-p', 'llt-i18n', '-p', 'lltdb', '-p', 'lltdata', '-p', 'lltnet', '--no-deps'
            )
            Write-Host '==> 用户文档三语一致性'
            & py (Join-Path $repoRoot 'scripts\data\i18n_docs_check.py') --strict
            if ($LASTEXITCODE -ne 0) {
                throw "用户文档三语一致性失败（退出码 $LASTEXITCODE）"
            }
        } finally {
            [Environment]::SetEnvironmentVariable('RUSTDOCFLAGS', $previous, 'Process')
        }
    }

    Write-Host '==> 全部检查通过'
} finally {
    Pop-Location
}
