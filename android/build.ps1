<#
.SYNOPSIS
    把 llt-gui 打成 Android APK（cargo ndk + Gradle）。

.DESCRIPTION
    步骤：
      1. Rust cdylib：`cargo ndk` 交叉编译 `android/` 这个包，产物直接放进
         `app/src/main/jniLibs/<abi>/`；
      2. Java + 打包：Gradle（AGP）编 `MainActivity` / `ImeBridge`、合并清单、按 ABI 拆分打 APK
         （`app-arm64-v8a-<variant>.apk` 发布用、`app-x86_64-<variant>.apk` 仅模拟器测试）；
      3. release 包需要签名：没有证书就用 keytool 生成 `keystore/llt-release.jks`。

    APK **不内置数据库**：41 MB 的数据包不随包发，第一次启动在「数据」页下载或导入。

    需要：Rust 的 aarch64-linux-android / x86_64-linux-android target、Android SDK、
    SDK 里的 NDK、JDK 17+、cargo-ndk、Gradle。

    这四样都先找「显式配置」，找不到再退到项目级机器配置与惯例位置，顺序见
    `android/_env.ps1`；开头会把生效的路径**和来源**打出来。常用的覆盖方式：
    `$env:ANDROID_HOME`、`$env:ANDROID_NDK_ROOT`、`$env:JAVA_HOME`（或
    `$env:LLT_GRADLE_JAVA_HOME`，只给 Gradle 用）、`$env:GRADLE_HOME`，以及
    `android/local.properties`（`sdk.dir` / `ndk.dir`，已 gitignore）。

.PARAMETER Release
    用 release 配置（默认 debug）。

.PARAMETER SkipRust
    跳过 `cargo ndk`（.so 没变时省一次交叉编译）。

.EXAMPLE
    pwsh -File android/build.ps1 -Release
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$SkipRust
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

. (Join-Path $PSScriptRoot '_env.ps1')

# —— 环境 ——
# 解析顺序（显式配置 > 项目级机器配置 > 惯例位置）在 `_env.ps1` 里；这里只做硬性检查，
# 并把找到的路径连来源一起打出来，免得失败时又要猜“用的是哪个 JDK”。
$resolved = Get-AndroidEnv

if (-not $resolved.Sdk) {
    throw "找不到 Android SDK：设 `$env:ANDROID_HOME，或在 android/local.properties 里写 sdk.dir"
}
$env:ANDROID_HOME = $resolved.Sdk
if (-not $resolved.Ndk) {
    throw "找不到 NDK：设 `$env:ANDROID_NDK_ROOT，或在 android/local.properties 里写 ndk.dir（$($resolved.Sdk)\ndk 下也没有）"
}
$env:ANDROID_NDK_ROOT = $resolved.Ndk
if (-not $resolved.JavaHome) {
    throw "找不到 JDK：设 `$env:JAVA_HOME（或 `$env:LLT_GRADLE_JAVA_HOME）、在 ~/.gradle/gradle.properties 里写 org.gradle.java.home，或装 Android Studio"
}
$env:JAVA_HOME = $resolved.JavaHome
$java_version = 'n/a'
$java_major = 0

# Studio 升级到一半时 jbr 只剩半套文件（java.exe 在、lib/jvm.cfg 没了），
# 直接跑会得到一句难懂的 "could not open .../lib/jvm.cfg"。
if ($env:JAVA_HOME -and
    (Test-Path (Join-Path $env:JAVA_HOME 'bin/java.exe')) -and
    -not (Test-Path (Join-Path $env:JAVA_HOME 'lib/jvm.cfg'))) {
    throw "JDK 不完整（缺 lib/jvm.cfg）：$env:JAVA_HOME — Android Studio 大概正在升级 jbr，等它装完再跑；急用可设 LLT_GRADLE_JAVA_HOME 指向一个完整的 JDK 17–23。"
}
if ($env:JAVA_HOME) {
    $env:PATH = (Join-Path $env:JAVA_HOME 'bin') + [IO.Path]::PathSeparator + $env:PATH
}
# `java -version` 打到 stderr，且首行形如 `openjdk version "21.0.5" 2024-10-15`。
$javaVersionLine = (& java -version 2>&1 | Select-Object -First 1)
if ($javaVersionLine -match '(\d+)(\.(\d+))?') {
    $java_major = [int]$Matches[1]
    $java_version = $javaVersionLine.ToString().Trim()
}
Write-Host "SDK : $env:ANDROID_HOME  （$($resolved.SdkSource)）"
Write-Host "NDK : $env:ANDROID_NDK_ROOT  （$($resolved.NdkSource)）"
Write-Host "JAVA: $env:JAVA_HOME ($java_version)  （$($resolved.JavaSource)）"

# Android Studio 更新会换掉自带的 jbr（JDK 版本）和 SDK 组件，先把前置条件摊开：
# 失败时不用再去猜是 JDK 太新、还是 platform/build-tools 被移走了。
# AGP 9 要求 JDK 17+；Gradle 9.9 能跑在 JDK 25 上。低于 17 的 JDK 一定跑不起来，先拦下。
if ($java_major -gt 0 -and $java_major -lt 17) {
    throw "JDK $java_major 太旧：AGP 9 要求 JDK 17 以上（当前 $java_version）。用 LLT_GRADLE_JAVA_HOME 指定一个较新的 JDK。"
}
# 这些版本号都读自 `app/build.gradle.kts`，脚本不另写一份。
$compileSdk = $resolved.CompileSdk
if ($compileSdk -gt 0 -and -not (Test-Path (Join-Path $env:ANDROID_HOME "platforms/android-$compileSdk"))) {
    Write-Warning "缺少 SDK platform $compileSdk（compileSdk）。用 SDK Manager 装 platforms;android-$compileSdk，或改 app/build.gradle.kts 的 compileSdk。"
}
$buildTools = Get-ChildItem (Join-Path $env:ANDROID_HOME 'build-tools') -Directory -ErrorAction SilentlyContinue
if (-not $buildTools) {
    $wanted = $resolved.BuildTools ? "build-tools;$($resolved.BuildTools)" : 'build-tools'
    Write-Warning "缺少 build-tools。用 SDK Manager 装 $wanted。"
}
elseif ($resolved.BuildTools -and -not ($buildTools | Where-Object Name -EQ $resolved.BuildTools)) {
    Write-Warning "build-tools 里没有声明的 $($resolved.BuildTools)（现有：$($buildTools.Name -join '、')）。"
}
# NDK 只按 `ndk/` 下最新一版猜时，可能与 gradle 里声明的版本不同，顺手提一句。
if ($resolved.NdkVersion -and (Split-Path -Leaf $env:ANDROID_NDK_ROOT) -ne $resolved.NdkVersion) {
    Write-Warning "用的 NDK 是 $(Split-Path -Leaf $env:ANDROID_NDK_ROOT)，app/build.gradle.kts 声明的是 $($resolved.NdkVersion)。"
}

$gradle = $resolved.Gradle
if (-not $gradle) {
    throw "找不到 Gradle：设 `$env:GRADLE_HOME、把 gradle 加进 PATH，或用仓库里的 android/gradlew.bat"
}
Write-Host "GRADLE: $gradle  （$($resolved.GradleSource)）"

Push-Location $PSScriptRoot
try {
    # —— 1) Rust .so ——
    if (-not $SkipRust) {
        $cargoArgs = @('ndk', '-t', 'arm64-v8a', '-t', 'x86_64', '-o', 'app/src/main/jniLibs', 'build')
        if ($Release) { $cargoArgs += '--release' }
        Write-Host "cargo $($cargoArgs -join ' ')"
        & cargo @cargoArgs
        if ($LASTEXITCODE -ne 0) { throw "cargo ndk 失败（exit $LASTEXITCODE）" }
    }

    # —— 2) 签名证书（只有 release 需要） ——
    $keystore = Join-Path $PSScriptRoot 'keystore/llt-release.jks'
    if ($Release -and -not (Test-Path $keystore)) {
        New-Item -ItemType Directory -Force (Split-Path -Parent $keystore) | Out-Null
        Write-Host "生成自用签名证书：$keystore"
        & keytool -genkeypair -keystore $keystore -alias llt -keyalg RSA -keysize 2048 `
            -validity 10000 -storepass llt-release -keypass llt-release -dname "CN=llt-gui" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "keytool 生成证书失败（exit $LASTEXITCODE）" }
    }

    # —— 3) Gradle 打包 ——
    $task = if ($Release) { 'assembleRelease' } else { 'assembleDebug' }
    Write-Host "gradle $task"
    & $gradle $task --console=plain
    if ($LASTEXITCODE -ne 0) { throw "gradle 失败（exit $LASTEXITCODE）" }

    $variant = if ($Release) { 'release' } else { 'debug' }
    $apkBase = Join-Path $PSScriptRoot "app/build/outputs/apk/$variant"
    $apkArm64 = Join-Path $apkBase "app-arm64-v8a-$variant.apk"
    $apkX64 = Join-Path $apkBase "app-x86_64-$variant.apk"
    if (-not (Test-Path $apkArm64)) { throw "没找到 arm64 APK：$apkArm64" }
    $sizeArm64 = [math]::Round((Get-Item $apkArm64).Length / 1MB, 1)
    Write-Host "APK (arm64-v8a 发布/真机): $apkArm64 ($sizeArm64 MB)"
    if (Test-Path $apkX64) {
        $sizeX64 = [math]::Round((Get-Item $apkX64).Length / 1MB, 1)
        Write-Host "APK (x86_64 模拟器测试，不发布): $apkX64 ($sizeX64 MB)"
    }
    Write-Host "安装（真机/模拟器按架构选包）：adb install -r `"$apkArm64`""
    if (Test-Path $apkX64) {
        Write-Host "模拟器安装：adb install -r `"$apkX64`""
    }
} finally {
    Pop-Location
    # cargo 的进度条是用 256 色灰（SGR 38;5;8）画在同一个终端上的，退出时不保证复位；
    # 不还原的话，跑完之后紧接着的提示符会一直是灰的。
    # 先复位控制台属性（关掉 VT 的老 conhost 只认这个），再推一个 SGR 复位，
    # 让 VT 终端（Windows Terminal / ConPTY）回到自己配色方案里的默认色；
    # 输出被重定向时不推，免得把转义序列写进管道 / 文件。
    try {
        [Console]::ResetColor()
        if (-not [Console]::IsOutputRedirected -and $Host.UI.SupportsVirtualTerminal) {
            [Console]::Write("`e[0m")
        }
    } catch {
        # 没有控制台时上面几句会失败，忽略
    }
}
