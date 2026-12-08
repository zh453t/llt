<#
.SYNOPSIS
    解析 Android 构建要用的四样东西：SDK、NDK、JDK、Gradle。

.DESCRIPTION
    这个文件只负责「找到并说明是从哪儿找到的」，不 throw、不改环境变量：
    `build.ps1` 拿结果去做硬性检查，`stop-java.ps1` 在 jbr 半坏时也要能跑，所以
    「找不到怎么办」由调用方决定。

    顺序一律是 **显式配置 > 项目级机器配置 > 惯例位置**。写死的只有惯例位置那几条，
    而且都在最后；每一项都带回 `Source`，由脚本原样打印，出问题时一眼能看出命中的是
    哪一条、而不是又去猜。

      SDK    : `ANDROID_HOME` → `ANDROID_SDK_ROOT`
               → `android/local.properties` 的 `sdk.dir`（AGP 自己的约定，已 gitignore）
               → `%LOCALAPPDATA%\Android\Sdk`（Studio 的默认安装位置）
      NDK    : `ANDROID_NDK_ROOT` → `local.properties` 的 `ndk.dir`
               → `app/build.gradle.kts` 里 `ndkVersion` 指的那一版 → `$SDK\ndk` 下最新一版
      JDK    : `LLT_GRADLE_JAVA_HOME` → `JAVA_HOME`
               → `~/.gradle/gradle.properties` 的 `org.gradle.java.home`（Gradle 自己的机制）
               → PATH 上的 java（能推出 JDK 根目录才算）
               → Android Studio 自带的 jbr（注册表记的安装位置，其次 Toolbox、默认位置）
      GRADLE : `GRADLE_HOME` → PATH 上的 gradle → 仓库里的 wrapper（`gradlew.bat`）

    版本号也只留一份：`compileSdk` / `targetSdk` / `buildToolsVersion` / `ndkVersion`
    都从 `android/app/build.gradle.kts` 里读，脚本不另写。

    用法：`. (Join-Path $PSScriptRoot '_env.ps1')` 点源进来，再调 `Get-AndroidEnv`；
    点源只注册函数，没有副作用。
#>

# 读 Android / Gradle 用的 properties 文件（`key=value`、`#` 或 `!` 注释）。
# 只按需取键，不追求把 Java properties 语法实现全；转义只处理 `\:`、`\=`、`\ `、`\\`，
# 这样手写的未转义路径（`sdk.dir=C:\Android\Sdk`）也不会被吃掉反斜杠。
function Read-JavaProperties {
    param([string]$Path)

    $result = @{}
    if (-not $Path -or -not (Test-Path -LiteralPath $Path)) { return $result }
    foreach ($line in (Get-Content -LiteralPath $Path -Encoding UTF8)) {
        $trimmed = $line.Trim()
        if (-not $trimmed -or $trimmed.StartsWith('#') -or $trimmed.StartsWith('!')) { continue }
        $eq = $trimmed.IndexOf('=')
        if ($eq -lt 1) { continue }
        $key = $trimmed.Substring(0, $eq).Trim()
        $value = $trimmed.Substring($eq + 1).Trim()
        $value = $value -replace '\\([:= ])', '$1' -replace '\\\\', '\'
        $result[$key] = $value
    }
    $result
}

# 取可执行文件的绝对路径；找不到返回 $null（`Get-Command` 返回空集合时 `.Source` 会抛，用 `?.`）。
function Get-CommandPath {
    param([string]$Name)

    (Get-Command $Name -ErrorAction SilentlyContinue | Select-Object -First 1)?.Source
}

# 按顺序取第一个「存在且通过 $Valid 校验」的候选，命中不了就返回空 Path。
# 候选是 `@{ Path = …; Source = … }`，Source 会原样打印给用户看。
function Select-FirstPath {
    param(
        [AllowNull()][object[]]$Candidates,
        [scriptblock]$Valid
    )

    foreach ($candidate in $Candidates) {
        if (-not $candidate -or -not $candidate.Path) { continue }
        if (-not (Test-Path -LiteralPath $candidate.Path)) { continue }
        if ($Valid -and -not (& $Valid $candidate.Path)) { continue }
        return $candidate
    }
    @{ Path = $null; Source = $null }
}

# 从 `app/build.gradle.kts` 里读一个整数字段（`compileSdk = 36`），读不到返回 0。
function Read-GradleInt {
    param([string]$Text, [string]$Key)

    if ($Text -match "(?m)^\s*$Key\s*=\s*(\d+)") { return [int]$Matches[1] }
    0
}

# 从 `app/build.gradle.kts` 里读一个字符串字段（`ndkVersion = "27.3…"`），读不到返回 ''。
function Read-GradleString {
    param([string]$Text, [string]$Key)

    if ($Text -match "(?m)^\s*$Key\s*=\s*[`"']([^`"']+)[`"']") { return $Matches[1] }
    ''
}

<#
.SYNOPSIS
    按「显式配置 > 项目级机器配置 > 惯例位置」解析 SDK / NDK / JDK / Gradle 与版本号。
.OUTPUTS
    PSCustomObject：Sdk/SdkSource、Ndk/NdkSource、JavaHome/JavaSource、
    Gradle/GradleSource，以及从 `app/build.gradle.kts` 读到的 CompileSdk、TargetSdk、
    BuildTools、NdkVersion（读不到的为空/0）。
#>
function Get-AndroidEnv {
    $root = $PSScriptRoot
    $gradleFile = Join-Path $root 'app/build.gradle.kts'
    $gradleText = (Test-Path -LiteralPath $gradleFile) ? (Get-Content -LiteralPath $gradleFile -Raw) : ''
    $compileSdk = Read-GradleInt $gradleText 'compileSdk'
    $targetSdk = Read-GradleInt $gradleText 'targetSdk'
    $buildTools = Read-GradleString $gradleText 'buildToolsVersion'
    $ndkVersion = Read-GradleString $gradleText 'ndkVersion'

    $localProps = Read-JavaProperties (Join-Path $root 'local.properties')

    # —— SDK ——
    $sdk = Select-FirstPath @(
        @{ Path = $env:ANDROID_HOME; Source = 'ANDROID_HOME' },
        @{ Path = $env:ANDROID_SDK_ROOT; Source = 'ANDROID_SDK_ROOT' },
        @{ Path = $localProps['sdk.dir']; Source = 'android/local.properties 的 sdk.dir' },
        @{ Path = (Join-Path $env:LOCALAPPDATA 'Android/Sdk'); Source = '%LOCALAPPDATA%\Android\Sdk（Studio 默认位置）' }
    )

    # —— NDK ——
    $ndkCandidates = @(
        @{ Path = $env:ANDROID_NDK_ROOT; Source = 'ANDROID_NDK_ROOT' },
        @{ Path = $localProps['ndk.dir']; Source = 'android/local.properties 的 ndk.dir' },
        @{ Path = $localProps['ndk.path']; Source = 'android/local.properties 的 ndk.path' }
    )
    if ($ndkVersion -and $sdk.Path) {
        $ndkCandidates += @{
            Path   = Join-Path $sdk.Path "ndk/$ndkVersion"
            Source = "app/build.gradle.kts 的 ndkVersion（$ndkVersion）"
        }
    }
    if ($sdk.Path -and (Test-Path -LiteralPath (Join-Path $sdk.Path 'ndk'))) {
        $newest = Get-ChildItem -LiteralPath (Join-Path $sdk.Path 'ndk') -Directory -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending | Select-Object -First 1
        if ($newest) {
            $ndkCandidates += @{
                Path   = $newest.FullName
                Source = "$($sdk.Source) 下 ndk/ 里最新的一版"
            }
        }
    }
    $ndk = Select-FirstPath $ndkCandidates

    # —— JDK ——
    $gradleUserHome = $env:GRADLE_USER_HOME ?? (Join-Path $env:USERPROFILE '.gradle')
    $userGradleProps = Read-JavaProperties (Join-Path $gradleUserHome 'gradle.properties')

    # PATH 上的 java 常见是 `javapath` 那种转发器，只有能推出 JDK 根目录（有 lib/jvm.cfg）才算数。
    $pathJavaHome = $null
    $pathJava = Get-CommandPath 'java'
    if ($pathJava) {
        $candidate = Split-Path -Parent (Split-Path -Parent $pathJava)
        if (Test-Path -LiteralPath (Join-Path $candidate 'lib/jvm.cfg')) { $pathJavaHome = $candidate }
    }

    # Studio 的安装位置由安装器写进注册表，比猜 %ProgramFiles% 稳；再补 Toolbox 与默认位置。
    $studioJbr = @()
    foreach ($key in 'HKLM:\SOFTWARE\Android Studio', 'HKCU:\SOFTWARE\Android Studio') {
        $install = (Get-ItemProperty -Path $key -ErrorAction SilentlyContinue)?.Path
        if ($install) { $studioJbr += Join-Path $install 'jbr' }
    }
    $studioJbr += Join-Path $env:LOCALAPPDATA 'Programs/Android Studio/jbr'   # JetBrains Toolbox 装的
    $studioJbr += Join-Path $env:ProgramFiles 'Android/Android Studio/jbr'    # 安装器默认位置

    $javaCandidates = @(
        @{ Path = $env:LLT_GRADLE_JAVA_HOME; Source = 'LLT_GRADLE_JAVA_HOME' },
        @{ Path = $env:JAVA_HOME; Source = 'JAVA_HOME' },
        @{ Path = $userGradleProps['org.gradle.java.home']; Source = '~/.gradle/gradle.properties 的 org.gradle.java.home' },
        @{ Path = $pathJavaHome; Source = 'PATH 上的 java' }
    )
    $javaCandidates += $studioJbr | ForEach-Object { @{ Path = $_; Source = 'Android Studio 自带的 jbr' } }
    $java = Select-FirstPath $javaCandidates { param($p) Test-Path -LiteralPath (Join-Path $p 'bin/java.exe') }

    # —— Gradle ——
    $gradle = Select-FirstPath @(
        @{ Path = $env:GRADLE_HOME ? (Join-Path $env:GRADLE_HOME 'bin/gradle.bat') : $null; Source = 'GRADLE_HOME' },
        @{ Path = (Get-CommandPath 'gradle'); Source = 'PATH 上的 gradle' },
        @{ Path = (Join-Path $root 'gradlew.bat'); Source = '仓库里的 wrapper（android/gradlew.bat）' }
    )

    [pscustomobject]@{
        Sdk          = $sdk.Path
        SdkSource    = $sdk.Source
        Ndk          = $ndk.Path
        NdkSource    = $ndk.Source
        JavaHome     = $java.Path
        JavaSource   = $java.Source
        Gradle       = $gradle.Path
        GradleSource = $gradle.Source
        GradleUserHome = $gradleUserHome
        LocalProperties = (Join-Path $root 'local.properties')
        CompileSdk   = $compileSdk
        TargetSdk    = $targetSdk
        BuildTools   = $buildTools
        NdkVersion   = $ndkVersion
    }
}
