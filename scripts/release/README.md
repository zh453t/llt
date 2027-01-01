# 发版（GitHub Release）

`release.ps1` 把一次发版串成四步：**统一版本号 → 构建安装包与 APK → 收集产物 → `gh` 发布**。

```powershell
# 1. 统一版本号 + 构建 + 收集（会生成发版说明模板）
pwsh -File scripts/release/release.ps1 -Version 0.3.0 -Bump

# 2. 改 out\release\release-notes-0.3.0.md，然后
git commit -am "chore: 发布 0.3.0"      # 版本文件 + Cargo.lock / android/Cargo.lock
git push

# 3. 建 tag v0.3.0 + release，上传两个 Assets（先看效果用 -Draft）
pwsh -File scripts/release/release.ps1 -Version 0.3.0 -Publish
```

## 参数

| 参数 | 作用 |
|---|---|
| `-Version x.y.z` | 目标版本；省略则用 `Cargo.toml` 里现有的版本 |
| `-Bump` | 改写下面的版本文件；不带它时只校验 `-Version` 与 `Cargo.toml` 是否一致 |
| `-SkipBuild` | 不编译不打包，只收集 `out\` 里已有的产物（`-Publish` 隐含跳过构建） |
| `-SkipAndroid` | 不构建、不收集 APK，只发桌面安装包 |
| `-SkipRust` | 转发给 `android/build.ps1`：`.so` 没变时省一次交叉编译 |
| `-Publish` | `gh release create` 并上传 Assets（要求工作区干净、HEAD 已推送） |
| `-Draft` | 以 draft 形式发布，先在 GitHub 上预览 |
| `-Force` | 跳过「tag 已存在」「HEAD 未推送」两项检查 |
| `-DryRun` | 只打印要改的版本号和要跑的命令，不落盘、不构建、不发布 |

## 版本号落点

`-Bump` 一次改完，不要手改单处（漏一处会出现安装包 / APK / 界面版本不一致）：

| 文件 | 字段 | 用途 |
|---|---|---|
| `Cargo.toml` | `[workspace.package] version` | 桌面 `llt.exe` / `llt-gui.exe`；`installer/build.ps1` 也从这里读 |
| `android/Cargo.toml` | `[package] version` | Android cdylib（独立包，不跟工作区） |
| `android/app/build.gradle.kts` | `versionName` | APK 的「关于」里显示的版本 |
| `android/app/build.gradle.kts` | `versionCode` | 按日期递推 `yyyyMMdd01`，只增不减；退回去会 `INSTALL_FAILED_VERSION_DOWNGRADE` |
| `scripts/installer/llt-gui.iss` | `MyAppVersion` 缺省值 | 直接用 ISCC 编译时的兜底（常规走 `build.ps1`） |

`Cargo.lock` 与 `android/Cargo.lock` 里的本包版本由构建阶段自动刷新，记得一起提交。

## 产物

```
out\release\llt-gui-setup-x.y.z.exe    # Inno Setup（English / 简体中文 / 日本語），按用户装到 %LOCALAPPDATA%\Programs\llt
out\release\llt-gui-vx.y.z.apk             # 仅 arm64-v8a（ABI 拆分后的真机包），已签名，不带数据库
out\release\release-notes-x.y.z.md     # release body
```

- 两个包都**不带数据库**（约 42 MB）：首次启动在「设置 → 数据」下载并重建，或导入 `.sqlite` 备份。
- `out\` 被 `.gitignore` 忽略；Assets 就是上面两个文件名，tag 用 `vx.y.z`，release 标题同 tag。
- APK 需要 `android/keystore/llt-release.jks`（首次 `android/build.ps1 -Release` 用 keytool 生成），
  换机发版前确认它还在——丢了就没法覆盖安装。

## 发版说明

模板在缺省时自动生成，含下载表、数据包说明和 `Full Changelog`（上一个 tag 到本版）。
只需改两处：开头一句话介绍这版做了什么，`## 本版变化` 下几条要点。写短一点即可。

## 前置条件

- 桌面：`cargo`、Inno Setup 7.2+（`ISCC.exe` 在默认路径或 PATH 上；7.1.1 在高 DPI 下列表复选框会截半，见 `scripts/installer/README.md`）。
- Android：`cargo ndk` + Android SDK（NDK 版本读 `android/app/build.gradle.kts` 的
  `ndkVersion`）；JDK 与 Gradle 由 `android/_env.ps1` 自己找（Gradle 走仓库 wrapper，
  版本下限 9.6.0，见 `docs/android.md` 的环境一节）。
- 发布：`gh auth status` 正常。

## 常见问题

- **`-Publish` 报「工作区不干净」**：版本文件或说明还没提交，先 `git commit` 再发。
- **找不到 JDK / Gradle**：`android/build.ps1` 已按「环境变量 > `local.properties` /
  `~/.gradle/gradle.properties` > 惯例位置 > 仓库 wrapper」自己找，并在开头打印用的是哪一条；
  真要指定就跑一次 `pwsh -File android/build.ps1 -Release` 看它选了什么，再对症设
  `JAVA_HOME` / `LLT_GRADLE_JAVA_HOME` / `GRADLE_HOME`。只发桌面包时加 `-SkipAndroid`。
- **tag 已经打过**：确认要覆盖就加 `-Force`（`gh release create` 会失败而不是覆盖，
  需要的话先 `gh release delete vx.y.z --cleanup-tag`）。
- **产物体积异常**：安装包约 7.6 MB、arm64 APK 约 8.7 MB，差很多说明带上了数据库、漏了压缩配置或误打了 x86_64/通用包。
