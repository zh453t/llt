<#
.SYNOPSIS
  用 Inno Setup 把 target\release\llt-gui.exe 打包成安装程序。

.DESCRIPTION
  - 版本号默认取自 Cargo.toml 的 [workspace.package] version
  - 自动定位 Inno Setup 7.2+ 的 ISCC.exe（优先 64 位版，也支持 -Iscc 指定）
  - 用 ISCC --version 校验编译器版本；7.1 及以下在 250% DPI 下会截断复选框，直接拒绝
  - 产物输出到 out\installer\

.EXAMPLE
  pwsh -File scripts/installer/build.ps1
  pwsh -File scripts/installer/build.ps1 -Build          # 先 cargo build --release
  pwsh -File scripts/installer/build.ps1 -BundleDb       # 连数据库一起打包
  pwsh -File scripts/installer/build.ps1 -Version 1.2.3  # 手动指定版本
  pwsh -File scripts/installer/build.ps1 -Compression zstd  # 7.2+ 的 zstd，解压更快、体积略大
  pwsh -File scripts/installer/build.ps1 -NoCompression     # 不压缩，仅供快速调试
#>
param(
  [string]$Version,
  [string]$Iscc,
  [switch]$Build,
  [switch]$BundleDb,
  [ValidateSet('lzma2', 'zstd')]
  [string]$Compression = 'lzma2',
  [switch]$NoCompression
)

$ErrorActionPreference = 'Stop'

$installerDir = $PSScriptRoot
# 脚本在 scripts\installer\ 下，仓库根在上两级
$repoRoot = Split-Path -Parent (Split-Path -Parent $installerDir)

# 高 DPI 复选框修复从 7.2 开始（见同目录 README），低于此版本编译出的安装包不可用。
$minMajor = 7
$minMinor = 2

function Get-IsccVersion([string]$Path) {
  # --version 是 Inno Setup 7.1 新增的长选项，只打印引擎版本号（如 7.2.0-preview-1）。
  $lines = & $Path --version 2>$null
  if ($LASTEXITCODE -ne 0 -or -not $lines) { return $null }
  $text = ($lines | Select-Object -First 1).ToString().Trim()
  if ($text -notmatch '^(\d+)\.(\d+)(?:\.(\d+))?') { return $null }
  [pscustomobject]@{
    Text  = $text
    Major = [int]$Matches[1]
    Minor = [int]$Matches[2]
  }
}

function Test-SupportedVersion($Info) {
  return $Info -and (($Info.Major -gt $minMajor) -or
    ($Info.Major -eq $minMajor -and $Info.Minor -ge $minMinor))
}

# 1. 定位 ISCC.exe 并校验版本
if ($Iscc) {
  if (-not (Test-Path -LiteralPath $Iscc)) {
    throw "找不到指定的 ISCC.exe：$Iscc"
  }
  $isccPath = (Resolve-Path -LiteralPath $Iscc).Path
  $isccVersion = Get-IsccVersion $isccPath
  if (-not (Test-SupportedVersion $isccVersion)) {
    $found = if ($isccVersion) { "Inno Setup $($isccVersion.Text)" } else { '无法识别版本（需要 7.1+ 的 --version 选项）' }
    throw "$isccPath 版本过低：$found；需要 Inno Setup $minMajor.$minMinor+（7.1.1 在高 DPI 下会截断复选框）。"
  }
}
else {
  # 优先 64 位版 Inno Setup 7（编译更快），其次 32 位版，最后 PATH 里的。
  $candidates = @()
  foreach ($root in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
    if ($root) { $candidates += Join-Path $root 'Inno Setup 7\ISCC.exe' }
  }
  $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
  if ($cmd) { $candidates += $cmd.Source }
  $candidates = @($candidates | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -Unique)

  $isccPath = $null
  $isccVersion = $null
  $rejected = @()
  foreach ($candidate in $candidates) {
    $info = Get-IsccVersion $candidate
    if (Test-SupportedVersion $info) {
      $isccPath = $candidate
      $isccVersion = $info
      break
    }
    $rejected += if ($info) { "$candidate ($($info.Text))" } else { "$candidate (版本无法识别)" }
  }
  if (-not $isccPath) {
    $detail = if ($rejected.Count -gt 0) { "已找到：$($rejected -join '；')" } else { '默认安装路径与 PATH 上都没有 ISCC.exe' }
    throw "找不到 Inno Setup $minMajor.$minMinor+ 的 ISCC.exe（$detail）。请安装 Inno Setup $minMajor.$minMinor+ 或用 -Iscc 指定编译器路径。"
  }
}

# 2. 版本号：命令行优先，否则读 Cargo.toml
if (-not $Version) {
  $cargoText = Get-Content -Raw (Join-Path $repoRoot 'Cargo.toml')
  if ($cargoText -match '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
  }
  else {
    throw "无法从 Cargo.toml 读取版本号，请用 -Version 指定。"
  }
}

# 3. 可选：先构建 release
if ($Build) {
  Push-Location $repoRoot
  try {
    & cargo build -p llt-gui --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（退出码 $LASTEXITCODE）。" }
  }
  finally { Pop-Location }
}

# 4. 检查 exe
$exe = Join-Path $repoRoot 'target\release\llt-gui.exe'
if (-not (Test-Path -LiteralPath $exe)) {
  throw "找不到 $exe 。请先运行 cargo build -p llt-gui --release，或给本脚本加 -Build。"
}

# 5. 调用 ISCC（7.1+ 长选项）
$iss = Join-Path $installerDir 'llt-gui.iss'
$isccArgs = @("--define=MyAppVersion=$Version")
if ($BundleDb) { $isccArgs += '--define=BundleDb=1' }
if ($Compression -eq 'zstd') { $isccArgs += '--define=UseZstd=1' }
if ($NoCompression) { $isccArgs += '--no-compression' }
$isccArgs += $iss

$compressionLabel = if ($NoCompression) { '无（--no-compression，快速调试）' }
  elseif ($Compression -eq 'zstd') { 'zstd（解压快，体积略大）' }
  else { 'lzma2/ultra64（体积最小）' }

Write-Host "使用 ISCC: $isccPath (Inno Setup $($isccVersion.Text))"
Write-Host "版本: $Version"
Write-Host "压缩: $compressionLabel"
if ($BundleDb) { Write-Host "包含数据库: 是" }

& $isccPath @isccArgs
if ($LASTEXITCODE -ne 0) { throw "ISCC 编译失败（退出码 $LASTEXITCODE）。" }

# 6. 报告产物（按版本号定位，避免拿到旧产物）
$outputExe = Join-Path $repoRoot "out\installer\llt-gui-setup-$Version.exe"
if (-not (Test-Path -LiteralPath $outputExe)) {
  throw "ISCC 报告成功，但找不到预期产物：$outputExe"
}
$sizeMb = (Get-Item -LiteralPath $outputExe).Length / 1MB
Write-Host ("`n安装包已生成: {0} ({1:N2} MB)" -f $outputExe, $sizeMb)
