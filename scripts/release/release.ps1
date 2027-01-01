<#
.SYNOPSIS
    一次发一个版本：统一版本号 → 构建安装包与 APK → 发布到 GitHub Release。

.DESCRIPTION
    四步，用开关选：
      1. -Bump      把版本号写进四处版本文件（Cargo.toml、android/Cargo.toml、
                    android/app/build.gradle.kts、scripts/installer/llt-gui.iss），
                    versionCode 按日期递增，保证能覆盖安装；
      2. 构建       `cargo build --workspace --release` → `scripts/installer/build.ps1`
                    → `android/build.ps1 -Release`（-SkipAndroid 可跳过）；
      3. 收集       两个产物复制到 out\release\：llt-gui-setup-x.y.z.exe、llt-gui-vx.y.z.apk
                    （APK 只取 ABI 拆分后的 arm64-v8a 包），
                    并在缺省时按模板生成 out\release\release-notes-x.y.z.md；
      4. -Publish   `gh release create vx.y.z`，把 out\release\ 里的两个产物作为 Assets，
                    说明取自 release-notes-x.y.z.md。

    两个产物都**不带数据库**（首次启动在「数据」页下载或导入）。

.PARAMETER Version
    目标版本，形如 0.3.0。省略则用 Cargo.toml 里现有的版本。

.PARAMETER Bump
    改写版本文件（不带则只校验 -Version 与 Cargo.toml 是否一致）。

.PARAMETER SkipBuild
    跳过编译与打包，直接收集 out\ 里已有的产物（-Publish 隐含跳过构建）。

.PARAMETER SkipAndroid
    不构建、不收集 APK，只发桌面安装包。

.PARAMETER SkipRust
    转发给 android/build.ps1：.so 没变时省一次交叉编译。

.PARAMETER Publish
    发布到 GitHub Release。要求工作区干净（版本号已提交）、HEAD 已推送。

.PARAMETER Draft
    以 draft 形式发布（先在 GitHub 上预览）。

.PARAMETER Force
    跳过「tag 已存在」「HEAD 未推送」这两项检查。

.PARAMETER DryRun
    只打印要改的版本号与要跑的命令，不落盘、不构建、不发布。

.EXAMPLE
    # 1. 统一版本号 + 构建 + 收集产物（会生成发版说明模板）
    pwsh -File scripts/release/release.ps1 -Version 0.3.0 -Bump

    # 2. 填好 out\release\release-notes-0.3.0.md，提交并推送
    git commit -am "chore: 发布 0.3.0"; git push

    # 3. 打 tag、建 release、上传 Assets
    pwsh -File scripts/release/release.ps1 -Version 0.3.0 -Publish
#>
[CmdletBinding()]
param(
    [string]$Version,
    [switch]$Bump,
    [switch]$SkipBuild,
    [switch]$SkipAndroid,
    [switch]$SkipRust,
    [switch]$Publish,
    [switch]$Draft,
    [switch]$Force,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# 脚本在 scripts\release\ 下，仓库根在上两级
$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent (Split-Path -Parent $scriptDir)
$outDir = Join-Path $repoRoot 'out\release'
$repoSlug = 'zh453t/llt'

function Get-WorkspaceVersion {
    $text = Get-Content -Raw (Join-Path $repoRoot 'Cargo.toml')
    if ($text -match '(?ms)^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"') {
        return $Matches[1]
    }
    throw 'Cargo.toml 里找不到 [workspace.package] version'
}

# 单点替换：$pattern 的第 1 组是前缀（原样保留），其后紧跟的旧值整体换成 $value
function Set-FileValue([string]$relativePath, [string]$pattern, [string]$value, [string]$label) {
    $full = Join-Path $repoRoot $relativePath
    $text = [IO.File]::ReadAllText($full)
    $m = [regex]::Match($text, $pattern)
    if (-not $m.Success) { throw "$relativePath 里找不到「$label」（正则：$pattern）" }
    $old = $m.Value.Substring($m.Groups[1].Value.Length)
    if ($old -eq $value) {
        Write-Host "  $relativePath：$label 已是 $value"
        return
    }
    if ($DryRun) {
        Write-Host "  [dry-run] $relativePath：$label $old → $value"
        return
    }
    $new = $text.Remove($m.Index, $m.Length).Insert($m.Index, $m.Groups[1].Value + $value)
    [IO.File]::WriteAllText($full, $new, [Text.UTF8Encoding]::new($false))
    Write-Host "  $relativePath：$label $old → $value"
}

function Assert-CanPublish {
    # 只看本地有没有凭据：gh auth token 不联网。能不能用交给 gh release create 报错——
    # gh auth status 会真的请求一次 API，代理抖动就把发版拦下来了。
    & gh auth token 1>$null 2>$null
    if ($LASTEXITCODE -ne 0) { throw 'gh 未登录：先跑 gh auth login' }

    $dirty = @(& git -C $repoRoot status --porcelain)
    if ($dirty.Count -gt 0) {
        throw ("工作区不干净，先把版本号 / 发版说明提交：`n" + ($dirty -join "`n"))
    }

    & git -C $repoRoot rev-parse --abbrev-ref --symbolic-full-name '@{u}' 1>$null 2>$null
    if ($LASTEXITCODE -eq 0) {
        $ahead = [int](& git -C $repoRoot rev-list --count '@{u}..HEAD')
        if ($ahead -gt 0 -and -not $Force) {
            throw "本地还有 $ahead 个提交没推送：git push 后重试（或加 -Force 跳过检查）"
        }
    }

    if (-not $Force) {
        & git -C $repoRoot rev-parse --quiet --verify "refs/tags/v$Version" 1>$null 2>$null
        if ($LASTEXITCODE -eq 0) { throw "tag v$Version 已存在（或加 -Force 跳过检查）" }
    }
}

# ---------------------------------------------------------------------------
# 0. 版本号
# ---------------------------------------------------------------------------
$cargoVersion = Get-WorkspaceVersion
if (-not $Version) { $Version = $cargoVersion }
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw "版本号要形如 0.3.0：$Version" }
if (-not $Bump -and $Version -ne $cargoVersion) {
    throw "参数 -Version $Version 与 Cargo.toml 里的 $cargoVersion 不一致：先跑一次 -Bump，或省略 -Version"
}
Write-Host "==> 版本 v$Version（Cargo.toml 里是 $cargoVersion）"

$setupExe = Join-Path $outDir "llt-gui-setup-$Version.exe"
$apkFile = Join-Path $outDir "llt-gui-v$Version.apk"
$notesPath = Join-Path $outDir "release-notes-$Version.md"

# ---------------------------------------------------------------------------
# 1. 统一版本号
# ---------------------------------------------------------------------------
if ($Bump) {
    Write-Host '==> 改写版本文件'
    Set-FileValue 'Cargo.toml' '(?ms)(^\[workspace\.package\][\s\S]*?^version\s*=\s*")[^"]+' $Version 'version'
    Set-FileValue 'android/Cargo.toml' '(?ms)(^\[package\][\s\S]*?^version\s*=\s*")[^"]+' $Version 'version'
    Set-FileValue 'android/app/build.gradle.kts' '(?m)(\bversionName\s*=\s*")[^"]+' $Version 'versionName'
    Set-FileValue 'scripts/installer/llt-gui.iss' '(?m)(#define MyAppVersion\s*")[^"]+' $Version 'MyAppVersion'

    # versionCode 只用来自增：按日期递推，同一版本号重跑也不会退回去
    $gradleText = [IO.File]::ReadAllText((Join-Path $repoRoot 'android/app/build.gradle.kts'))
    if ($gradleText -notmatch '(?m)\bversionCode\s*=\s*(\d+)') {
        throw 'android/app/build.gradle.kts 里找不到 versionCode'
    }
    $oldCode = [long]$Matches[1]
    $newCode = [long]('{0}01' -f (Get-Date -Format 'yyyyMMdd'))
    if ($newCode -le $oldCode) { $newCode = $oldCode + 1 }
    Set-FileValue 'android/app/build.gradle.kts' '(?m)(\bversionCode\s*=\s*)\d+' "$newCode" 'versionCode'
}

# ---------------------------------------------------------------------------
# 2. 构建（-Publish 时用现成产物，不重新编）
# ---------------------------------------------------------------------------
$doBuild = -not ($SkipBuild -or $Publish) -and -not $DryRun

if ($doBuild) {
    Write-Host '==> cargo build --workspace --release（顺带刷新 Cargo.lock 里的本包版本）'
    Push-Location $repoRoot
    try {
        & cargo build --workspace --release
        if ($LASTEXITCODE -ne 0) { throw 'cargo build 失败' }
    }
    finally { Pop-Location }

    Write-Host '==> Inno Setup 安装包'
    & pwsh -NoProfile -File (Join-Path $repoRoot 'scripts\installer\build.ps1') -Version $Version
    if ($LASTEXITCODE -ne 0) { throw '安装包构建失败' }

    if (-not $SkipAndroid) {
        Write-Host '==> Android APK'
        $androidArgs = @('-NoProfile', '-File', (Join-Path $repoRoot 'android\build.ps1'), '-Release')
        if ($SkipRust) { $androidArgs += '-SkipRust' }
        & pwsh @androidArgs
        if ($LASTEXITCODE -ne 0) { throw 'APK 构建失败' }
    }
}

# ---------------------------------------------------------------------------
# 3. 收集产物 + 发版说明
# ---------------------------------------------------------------------------
if (-not $Publish -and -not $DryRun) {
    Write-Host "==> 收集产物到 $outDir"
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null

    $builtSetup = Join-Path $repoRoot "out\installer\llt-gui-setup-$Version.exe"
    if (-not (Test-Path $builtSetup)) { throw "找不到安装包：$builtSetup（先跑一次构建）" }
    Copy-Item -Force $builtSetup $setupExe
    Write-Host ("  {0}  ({1:N1} MB)" -f (Split-Path -Leaf $setupExe), ((Get-Item $setupExe).Length / 1MB))

    if (-not $SkipAndroid) {
        # Android 按 ABI 拆分构建，但只发布 arm64-v8a 真机包；x86_64 仅留作本地模拟器测试。
        $builtApk = Join-Path $repoRoot 'android\app\build\outputs\apk\release\app-arm64-v8a-release.apk'
        if (-not (Test-Path $builtApk)) { throw "找不到 arm64 APK：$builtApk（先跑一次构建）" }
        Copy-Item -Force $builtApk $apkFile
        Write-Host ("  {0}  ({1:N1} MB，arm64-v8a)" -f (Split-Path -Leaf $apkFile), ((Get-Item $apkFile).Length / 1MB))
    }
}

if (-not (Test-Path $notesPath) -and -not $Publish) {
    $prevTag = & git -C $repoRoot tag --sort=-v:refname | Where-Object { $_ -ne "v$Version" } | Select-Object -First 1
    $compare = if ($prevTag) {
        "https://github.com/$repoSlug/compare/$prevTag...v$Version"
    }
    else {
        "https://github.com/$repoSlug/releases/tag/v$Version"
    }
    $rows = @(
        "| ``llt-gui-setup-$Version.exe`` | Windows 10/11 x64 | 安装包（English / 简体中文 / 日本語），按用户安装到 ``%LOCALAPPDATA%\Programs\llt``，不需要管理员权限 |"
    )
    if (-not $SkipAndroid) {
        $rows += "| ``llt-gui-v$Version.apk`` | Android 8.0+ arm64-v8a | 仅 ``arm64-v8a`` 真机包，已签名（CN=llt-gui） |"
    }
    $notes = @"
**一句话说明这版做了什么。**

## 下载

| 文件 | 平台 | 说明 |
|---|---|---|
$($rows -join "`n")

包里都**不带数据库**（数据包约 42 MB）：首次启动到「设置 → 数据」点「下载并重建」，或导入之前导出的 ``.sqlite`` 备份。

## 本版变化

- 

## 已知限制

- 

**Full Changelog**: $compare
"@
    if ($DryRun) {
        Write-Host "  [dry-run] 会生成 $notesPath"
    }
    else {
        [IO.File]::WriteAllText($notesPath, $notes, [Text.UTF8Encoding]::new($false))
        Write-Host "  已生成发版说明模板：$notesPath"
    }
}

# ---------------------------------------------------------------------------
# 4. 发布
# ---------------------------------------------------------------------------
if ($Publish) {
    Write-Host "==> 发布 v$Version 到 GitHub Release"
    $assets = @()
    foreach ($file in @($setupExe, $apkFile)) {
        if (Test-Path $file) {
            $assets += $file
        }
        elseif ($file -eq $apkFile -and $SkipAndroid) {
            continue
        }
        else {
            throw "缺少产物：$file（先跑一次构建，或用 -SkipAndroid 只发桌面包）"
        }
    }
    if (-not (Test-Path $notesPath)) {
        throw "缺少发版说明：$notesPath（先跑一次构建生成模板，写完再发布）"
    }

    $ghArgs = @('release', 'create', "v$Version", '--title', "v$Version", '--notes-file', $notesPath)
    if ($Draft) { $ghArgs += '--draft' }
    $ghArgs += $assets

    if ($DryRun) {
        Write-Host "  [dry-run] gh $($ghArgs -join ' ')"
    }
    else {
        Assert-CanPublish
        & gh @ghArgs
        if ($LASTEXITCODE -ne 0) { throw 'gh release create 失败' }
    }
}

Write-Host ''
if (-not $DryRun) {
    Write-Host '产物：'
    foreach ($file in @($setupExe, $apkFile)) {
        if (Test-Path $file) {
            Write-Host ("  {0}  ({1:N1} MB)" -f $file, ((Get-Item $file).Length / 1MB))
        }
    }
    Write-Host "说明：$notesPath"
}

if (-not $Publish) {
    Write-Host @"
下一步：
  1. 改 out\release\release-notes-$Version.md（简短介绍 + 本版变化）
  2. git commit -am "chore: 发布 $Version"（含 Cargo.lock / android/Cargo.lock）; git push
  3. pwsh -File scripts/release/release.ps1 -Version $Version -Publish
"@
}
