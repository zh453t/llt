<#
.SYNOPSIS
    一条命令跑完提交前检查：fmt → clippy → test → doc。

.DESCRIPTION
    与 AGENTS.md 的手工检查口径一致，失败即停并返回非零退出码：
      1. cargo fmt --all -- --check
      2. cargo clippy --workspace --all-targets -- -D warnings
      3. cargo test --workspace（或 -SkipDbTests 时排除依赖本机库的 lltdb）
      4. cargo doc -p lltdb -p lltdata -p lltnet --no-deps（RUSTDOCFLAGS=-D warnings）

    默认测试需要本机 out\timetable\llt-timetable.sqlite（lltdb 的查询测试会读它）；
    没有这份数据时加 -SkipDbTests（CI 走这条路径，其余测试会在缺夹具时自己跳过）。

.PARAMETER SkipDoc
    跳过 rustdoc 检查。

.PARAMETER SkipDbTests
    跳过依赖本机时刻表数据库的 lltdb 测试（其余包的测试照常跑）。

.EXAMPLE
    pwsh -File scripts\check.ps1

.EXAMPLE
    pwsh -File scripts\check.ps1 -SkipDbTests -SkipDoc
#>
[CmdletBinding()]
param(
    [switch]$SkipDoc,
    [switch]$SkipDbTests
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

Push-Location $repoRoot
try {
    Invoke-Cargo 'cargo fmt --all -- --check' @('fmt', '--all', '--', '--check')
    Invoke-Cargo 'cargo clippy --workspace --all-targets -- -D warnings' @(
        'clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'
    )

    if ($SkipDbTests) {
        Invoke-Cargo 'cargo test --workspace --exclude lltdb' @(
            'test', '--workspace', '--exclude', 'lltdb'
        )
    } else {
        $fixture = Join-Path $repoRoot 'out\timetable\llt-timetable.sqlite'
        if (-not (Test-Path -LiteralPath $fixture -PathType Leaf)) {
            throw "找不到 $fixture；lltdb 的查询测试需要本机时刻表库。先准备数据，或加 -SkipDbTests 跳过。"
        }
        Invoke-Cargo 'cargo test --workspace' @('test', '--workspace')
    }

    if (-not $SkipDoc) {
        $previous = [Environment]::GetEnvironmentVariable('RUSTDOCFLAGS', 'Process')
        try {
            $rustdocFlags = if ($previous) { "$previous -D warnings" } else { '-D warnings' }
            [Environment]::SetEnvironmentVariable('RUSTDOCFLAGS', $rustdocFlags, 'Process')
            Invoke-Cargo 'cargo doc -p lltdb -p lltdata -p lltnet --no-deps' @(
                'doc', '-p', 'lltdb', '-p', 'lltdata', '-p', 'lltnet', '--no-deps'
            )
        } finally {
            [Environment]::SetEnvironmentVariable('RUSTDOCFLAGS', $previous, 'Process')
        }
    }

    Write-Host '==> 全部检查通过'
} finally {
    Pop-Location
}
