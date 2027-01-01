plugins {
    id("com.android.application")
}

// 纯 Java 工程，不需要 AGP 9 自动带入的 Kotlin 运行时（约 0.6 MB dex）。
configurations.configureEach {
    exclude(group = "org.jetbrains.kotlin", module = "kotlin-stdlib")
    exclude(group = "org.jetbrains", module = "annotations")
}

// 自用发布签名：`build.ps1 -Release` 首次运行时用 keytool 生成。
// 文件不存在时不配置 release 签名（这时只能打 debug 包）。
val keystore: File = rootProject.file("keystore/llt-release.jks")

android {
    namespace = "org.llt.timetable"
    compileSdk = 36
    // NDK 不在这里编：Rust 侧由 build.ps1 用 cargo ndk 编好放进 jniLibs。
    // 版本写在这里是因为 AGP 与本仓库都在用同一份 NDK，`build.ps1` 也读这一个值——
    // 以前脚本、文档各写一份 `27.3.13750724`，Studio 升级后容易对不上。
    ndkVersion = "27.3.13750724"

    defaultConfig {
        applicationId = "org.llt.timetable"
        minSdk = 26
        targetSdk = 36
        // 旧的 cargo-apk 包用的是 16777472 这类大数，这里按日期递增，
        // 保证能覆盖安装（`INSTALL_FAILED_VERSION_DOWNGRADE` 的教训）。
        versionCode = 2027010101
        versionName = "0.6.0"
    }

    // ABI 拆分：每个 APK 只带一个 ABI 的 .so，避免 x86_64 模拟器库把真机包撑大一倍。
    // 两个 ABI 都产本地包（模拟器测试用 x86_64），发布只取 arm64-v8a。
    splits {
        abi {
            isEnable = true
            reset()
            include("arm64-v8a", "x86_64")
            isUniversalApk = false
        }
    }

    signingConfigs {
        if (keystore.exists()) {
            create("release") {
                storeFile = keystore
                storePassword = "llt-release"
                keyAlias = "llt"
                keyPassword = "llt-release"
            }
        }
    }

    buildTypes {
        debug {
            applicationIdSuffix = ".debug"
            versionNameSuffix = "-debug"
        }
        release {
            isMinifyEnabled = false
            isShrinkResources = false
            if (keystore.exists()) {
                signingConfig = signingConfigs.getByName("release")
            }
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    packaging {
        // 压缩 .so：两个 ABI 的 .so 加起来 30+ MB，拆分后每个包只带一个 ABI，再 deflate 压一半。
        // 代价是安装时把它解到 /data（多占一份空间），启动不用解压。
        jniLibs.useLegacyPackaging = true
        // 工程没有 Kotlin 源码，不要带入 kotlin/*.kotlin_builtins 资源。
        resources {
            excludes += setOf("kotlin/**")
        }
    }

    lint {
        // 没有 androidx，MinSdk 检查意义不大；别的警告照常。
        disable += setOf("ExpiredTargetSdkVersion", "OldTargetApi")
        abortOnError = false
        // 本工程已去掉 Kotlin stdlib，AGP 9 的 lint 任务自身依赖 Kotlin 类加载器，
        // release 构建跳过 lintVital 即可（桌面/CI 另有 check.ps1 检查）。
        checkReleaseBuilds = false
    }
}

dependencies {
    // 纯 NativeActivity + 手写 JNI，不引入 androidx。
}
