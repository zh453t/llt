# AGENTS.md — 项目手册（给编码 Agent）

使用者向的说明在 [`README.md`](README.md)，界面细节与约束在 [`gui/AGENTS.md`](gui/AGENTS.md)，
提交规范在 [`CONTRIBUTING.md`](CONTRIBUTING.md)。动手前至少读前两份。

## 1 结构与依赖

| 路径 | 包 | 作用 |
|---|---|---|
| `crates/lltdata` | `lltdata` | 数据管线：下载 / 解包 / 解码 / 写库 / 版本比对 |
| `crates/llt-i18n` | `llt-i18n` | 三语界面文案（`data/i18n/ui.tsv` 生成 `Key`）、运行期内容译表与系统语言解析；只依赖 std |
| `crates/lltdb` | `lltdb` | 只读查询层（站站 / 车次 / 车站 / 停站 / 经由 / 交路 / 餐车 / 票价），只依赖 `rusqlite` 与 `jiff` |
| `crates/lltnet` | `lltnet` | 在线实时票价 / 余票 / 列车状态、车次搜索 / 在线时刻表、站名电报码；只有网络与 DTO，不碰 GUI、不写库 |
| `cli` | `llt` | 命令行：`build` / `check` / `query` |
| `gui` | `llt-gui`（lib `llt_gui`） | egui 界面，桌面可执行 + 给 Android 复用的库 |
| `android` | `llt-gui-android` | NativeActivity 壳、JNI、Gradle；**独立 Cargo 包，不在 workspace** |
| `docs` | — | 逆向报告、Android、配置方案、GUI 细节 / 架构 / agent 工作流 |
| `fixtures` | — | 提交的迷你时刻表库（`lltdb` / CLI 测试默认夹具，由 `scripts/data/make_fixture.py` 生成） |
| `scripts` | — | PowerShell / Python 脚本：`check.ps1`（提交前检查）、`installer`（安装包）、`debug`（GUI 调试 / 场景）、`data`（数据统计 / 夹具生成） |

依赖方向：`llt` / `llt-gui` → `llt-i18n`、`lltdb`、`lltdata`、`lltnet`；`lltdata → lltdb`。
`lltdb` 只读离线、不碰 GUI / 网络，`lltnet` 只管网络，`lltdata` 不碰 GUI；`gui` 的平台分叉走
`Platform`（字体例外，见 §5）。

- `out/`：运行时数据与产物（`out/timetable/llt-timetable.sqlite`、`out/data/an`、
  `out/installer/*.exe`、调试截图），被忽略；`out/timetable/README.md` 是本机数据说明，不在版本库。
- `tools/`：Python 版解码脚本，本机保留、不在版本库。不要把新增文件放 `out/` / `tools/`，
  也别在提交的文档里指向版本库里没有的文件。
- `scripts/`：与架构相关、值得进版本库的脚本，改动跟着提交。

## 2 常用命令（原生 Windows + pwsh）

```powershell
# 桌面（在仓库根跑；找不到库时界面落在「数据」页）
cargo run -p llt-gui                    # 或 cargo build -p llt-gui，release 加 --release
cargo fmt --all
cargo check -p llt-gui
cargo test -p llt-gui --lib             # 纯逻辑测试，不需要数据库

# 全量
cargo build --workspace --release       # -> target\release\llt.exe、llt-gui.exe
cargo test --workspace                  # 默认用提交的 fixtures 迷你库；LLT_TEST_DB=… 可切本机完整库
cargo clippy --workspace --all-targets -- -D warnings   # 目前干净，提交前跑一遍
cargo doc -p lltdb -p lltdata -p lltnet --no-deps   # 这三个开了 #![warn(missing_docs)]，应零警告
pwsh -File scripts\check.ps1            # 源码约定 + 上面四项一条命令跑完

# 确定性界面场景：自动挑空闲 inspection 端口、固定日期/钟点、全新配置并截图
pwsh -File scripts\debug\scenario.ps1 -Scenario smoke -Theme light -Width 1280 -Height 800

# 调试通道：egui-mcp 读界面树 / 注入输入 / 截图 / 按逻辑点改窗口（缺省关，发布包不含）
$env:EGUI_INSPECTION = '1'
cargo run -p llt-gui --features inspection

# CLI
cargo run -p llt -- check
cargo run -p llt -- build
cargo run -p llt -- query train G1

# Android（SDK / NDK / JDK / Gradle 的查找顺序见 docs/android.md，通常不用设变量）
pwsh -File android/build.ps1 -Release     # -SkipRust 只重打包 Java
adb install -r android\app\build\outputs\apk\release\app-release.apk
adb shell am force-stop org.llt.timetable
adb shell am start -n org.llt.timetable/.MainActivity
adb logcat -s RustStdoutStderr            # Rust 侧 println! / eprintln!
adb exec-out screencap -p > out\s.png

# 模拟器（约 45 s 起来；AVD 名 llt）
emulator -avd llt -no-window -gpu swiftshader_indirect -no-audio -no-snapshot
```

- 桌面配置在 exe 旁（debug 是 `target\debug\llt-gui.json`）；`--db` / `--config` /
  `LLT_DB` / `LLT_CONFIG` 都可覆盖。
- 模拟器可 `adb root`，能直接读配置：
  `adb shell cat /data/data/org.llt.timetable/files/llt-gui.json`（真机不行）。
- WSL 里跑 Windows 命令要在前面加 `pwsh -Command '...'`。

## 3 验证流程

1. 改代码后跑 `cargo fmt --all` 与 `cargo clippy --workspace --all-targets -- -D warnings`，
   再跑相关包的 `cargo test`；涉及 `lltdb` / `lltdata` / `lltnet` 时跑 workspace。
2. 界面改动**必须跑起来看**，不能只靠 `check`：
   - 桌面：三种查询 + 车次详情，浅色 / 深色各看一眼；用 §4 的 egui-mcp 通道驱动，
     不需要置前窗口，也能按逻辑点改尺寸。
   - Android：`build.ps1 -Release` + `adb install`，用 `adb shell input tap / swipe`
     注入手势（触摸屏的「按住」用 `swipe` 配 duration ≥ 800 ms），`screencap` 截图核对。
3. 布局类改动至少覆盖：竖屏 / 横屏、宽窗 / 窄窗（< 820 点切底部面板、< 580 点改上下排列）、
   浅色 / 深色。
4. 汇报里写清「看了什么、怎么看的、结论是什么」；没验证到的部分直接说明。

### 写测试

测试默认写在源码内 `#[cfg(test)] mod tests`：能碰私有项、能复用同模块辅助、跟着 `--lib` 跑。
`tests/` 目录只在两种情况下用：验证 `lltdb` 的公开 API 契约，或起真进程测 `cli`
（`env!("CARGO_BIN_EXE_llt")`）的输出 / 退出码；同一行为不要两处都测。函数名英文 snake_case，
`assert` 消息写中文。动手前先看同模块已有的测试，说清这组补的是哪块未覆盖的行为、哪种回归风险。

- **测行为，不测数量**：优先业务逻辑、状态迁移、错误分支与边界（开行判定、跨天、同城组、
  日期解析、配置序列化、在线票价解析）。不为每个新函数机械补测试，也不靠测试条数 / 覆盖率
  交差（仓库没有覆盖率统计）。
- **同一路径只留一个**：已覆盖的语义就改那条测试、补断言；输入与断言确实不同的并列结构
  可以重复，不要为了「不重复」抽公共抽象。
- **断言落在可观察结果上**：查询返回的行、渲染出的 `Rect`、序列化后的 JSON，而不是内部
  字段或私有中间量。
- **修 bug 带回归测试**：写能复现修复前失败的用例，测的是坏掉的那个行为。
- **确定性**：不联网、不读当前时钟（日期走注入）、不写仓库里的文件；临时文件用
  `std::env::temp_dir()` + `std::process::id()` 命名并在结尾删掉，测试之间与执行顺序无关。
- **数据库**：`lltdb` / CLI / `lltdata::local` 的测试默认读仓库提交的迷你夹具
  `fixtures/llt-timetable.sqlite`（由 `scripts/data/make_fixture.py` 生成，见 `fixtures/README.md`）；
  要验证本机完整库就设 `LLT_TEST_DB=out/timetable/llt-timetable.sqlite`。纯逻辑（日期、路径、同城）
  不要开库，要造表就照 `data_version_falls_back_to_pragma` 在临时目录建。
  `gui` 的 `--lib` 测试不许依赖数据库与网络；联网客户端的完整请求/解析用回环 mock 测。

## 4 环境与设备的坑（都踩过）

- **不要改真机的显示设置**：`wm size` / `wm density` / `settings put user_rotation` 会让用户
  看到「显示被缩小 / 方向被锁」，改完必须 reset 并告知。要大屏 / 横屏优先用模拟器。
- **真机 `adb install` 可能被拒**（`INSTALL_FAILED_ABORTED`）：设备需解锁并点安装；用
  `adb shell dumpsys package org.llt.timetable | grep lastUpdateTime` 确认装的是新包。
- **截屏全黑**：屏幕休眠 / 锁屏时 `screencap` 返回全黑，先 `input keyevent KEYCODE_WAKEUP`
  或 `wm dismiss-keyguard`；锁屏时 `input swipe` 会拉到通知栏。
- **合成点击不可靠**：远程会话里 `mouse_event` 常不生效，`SetWindowPos` 改尺寸后画面也未必
  重绘。界面验证优先走协议调试：`$env:EGUI_INSPECTION='1'` + `--features inspection`，
  用 `egui-mcp` 读界面树、按 id / 逻辑点操作并截图（见 `scripts/debug/README.md`）。
  点表格**行**要落在单元格空白处（文字标签会吃掉点击），这是工具限制，不是应用 bug。
  兜底是临时钩子，如 `LLT_DEMO_TRAIN=<车次号>` 直接打开详情。
  常用界面验证直接跑 `scripts\debug\scenario.ps1`：确定性启动（`LLT_TODAY` / `LLT_NOW` /
  `LLT_OFFLINE=1`）并用 `inspect_client` 驱动、断言界面树、截图到 `out\agent\`；场景说明
  和单独用 `inspect_client` 的命令见 `scripts\debug\README.md`。
- 桌面 / 模拟器 / 真机的 `pixels_per_point` 不同，截图像素不是逻辑点；要精确值就临时
  `eprintln!` 打 `Rect`，验完删掉。桌面窗口比屏幕宽时用 `shot.ps1 -Window` 抓整窗。

## 5 代码约定（界面细节见 `gui/AGENTS.md`）

- **界面不分平台**：平台差异只走 `Platform`（`insets` / `ime` / `pointer` / `bars` / `dirs` /
  `files` / `control` / `system_locale` / `font_dirs` / `gpu`），新增能力往这个结构体加字段。
  唯一例外是字体族：`gui/src/fonts.rs` 用 `cfg(target_os)` 挑候选字体。
- **多语言**：界面文案从 `llt-i18n` 取（源 `data/i18n/ui.tsv`，三语缺一编译失败）；库层不产出
  面向用户的整句，状态 / 配置 / 历史继续存 canonical 中文；数据内容译表与完整规则见 `docs/i18n.md`。
- **尺寸与阈值**：控件 / 行高、可点热区、滚动条宽度都从 `theme` 取；宽度阈值集中在
  `WIDE_MIN_WIDTH` / `STACKED_DETAIL_MAX_WIDTH` 等常量，不要写字面量。
- **缩进用 `MarginF32`**：`egui::Margin` 字段是 `i8`，软键盘 357 点会被截断到 127。
- **查询语义在 `lltdb`**：开行判定（区间 + 周期掩码）、跨天、同城组这些口径不要为了界面效果改；
  「第几天」不存字段，一律由累计分钟现算（`date::day_index` / `date::day_start`、
  `OdResult::depart_day()`），要换算到某一页的查询日就用 `minutes_on_*_date()`。
  查询日期进 API：`od_search*_on` / `station_board*_on` 把日期当参数，按页面语义
  （离站日 / 到站日）算好 `state` 写进每行；规则表缓存在 `Db` 里（`Db::rules` / `train_rule` /
  `run_state`），界面与 CLI 不再自己读 `train_rules` 或叠 `origin_ymd`。
- **状态只存一份**：会话状态进 `ctx.data`（temp），要跨启动的进配置；列宽是「界面状态里的
  工作副本 + 落盘快照」，换序按列名重排，不要整份丢弃。
- **提交**：Conventional Commits，中文，subject ≤ 30 字，一个提交只做一件事；纯格式化与
  逻辑修改分开；type / scope 见 `CONTRIBUTING.md`。

## 6 文档索引

- `gui/AGENTS.md`：界面必须遵守的稳定约束、禁区与验证流程（改动 GUI 前先读）。
- `docs/gui-architecture.md`：GUI 模块地图、状态归属、「任务 → 改哪里」索引。
- `docs/gui-notes.md`：从 `gui/AGENTS.md` 抽出的详细规则与历次踩坑原因（改具体功能区时查）。
- `docs/agent-workflow.md`：单 / 多 agent 工作流、worktree + 独立 target、Android 验证节奏。
- `docs/llt-format-reverse-engineering.md`：`an.db` 二进制格式与各项判定口径（开行、跨天、同城）。
- `docs/i18n.md`：三语界面文案与数据译表结构、canonical 边界、覆盖率检查。
- `docs/android.md`：APK 构建、系统栏 / 输入法 / 文件选择器的接入方式，验证记录与已知限制。
- `docs/gui-config.md`：`llt-gui.json` 的方案、字段、写入时机与取舍。
- `docs/fare-sources.md`：票价来源调研与 12306 公布票价同步（`public_fares`）。
- `fixtures/README.md`：测试默认迷你库的来历、生成方式与 `LLT_TEST_DB` 覆盖。
- `gui/README.md`：界面行为与使用说明。
- `cli/README.md`：CLI 用法与参数。
- `scripts/installer/README.md` / `scripts/debug/README.md` / `scripts/release/README.md` /
  `scripts/data/README.md`：安装包、调试脚本、发版流程与本地数据 / 夹具脚本的清单、参数。
- `out/timetable/README.md`：本机数据说明（表结构、数据版本；不在版本库）。

## 7 脚本（`scripts/`，进版本库）

- `scripts/debug/`：`focus_click.ps1`（置前 + 点击 / 拖拽，远程会话最稳）、`move.ps1`
  （改窗口尺寸验宽窄布局）、`shot.ps1 -Window`（PrintWindow 抓整窗，窗口比屏幕宽时必用）、
  `slowdrag.ps1`（长按拖拽）；协议调试见 §4。公共逻辑在 `_common.ps1`，坐标是物理像素，
  除 `shot.ps1` 全屏模式外都要求 `llt-gui` 正在运行。
- `scripts/installer/`：`pwsh -File scripts/installer/build.ps1 [-Build] [-BundleDb] [-Version x.y.z] [-Compression lzma2|zstd] [-NoCompression]`，
  版本默认读 `Cargo.toml` 的 `[workspace.package] version`，产物写 `out/installer/`。
  `.iss` 里的源目录 / 输出目录 / 数据库路径相对脚本位置解析，改动脚本层级时三个 `#define` 要同步。
- `scripts/release/`：`release.ps1`（统一版本号 → 构建两个包 → `gh` 发 Release），流程见 §8。
- `scripts/data/`：`update_readme_stats.py` 从 `meta.json` / SQLite 刷新
  `out/timetable/README.md` 顶部统计块；`--check` 只检查不写，数据更新后跑一次。
- 产物（安装包、截图）写被忽略的 `out/`；完整清单与参数见各自目录的 `README.md`。

## 8 发布新版本

一次发版 = 统一版本号 → 构建安装包与 APK → 提交推送 → `gh` 建 release 上传 Assets。
`scripts/release/release.ps1` 串起这几步（参数与细节见 `scripts/release/README.md`）：

```powershell
# 1. 统一版本号 + 构建 + 收集产物，并生成发版说明模板
pwsh -File scripts/release/release.ps1 -Version 0.3.0 -Bump

# 2. 改 out\release\release-notes-0.3.0.md（简短介绍 + 本版变化），然后提交推送
git commit -am "chore: 发布 0.3.0"   # 含 Cargo.lock / android/Cargo.lock
git push

# 3. 建 tag v0.3.0 + release，把两个产物作为 Assets 上传（先预览用 -Draft）
pwsh -File scripts/release/release.ps1 -Version 0.3.0 -Publish
```

版本号只在这些地方，`-Bump` 一起改，不要手改单处：

| 文件 | 字段 | 说明 |
|---|---|---|
| `Cargo.toml` | `[workspace.package] version` | 桌面 exe / CLI；安装包也从这里读 |
| `android/Cargo.toml` | `[package] version` | Android cdylib（独立包，不跟工作区） |
| `android/app/build.gradle.kts` | `versionName` / `versionCode` | 后者按 `yyyyMMdd01` 递推，只增不减，否则覆盖安装会失败 |
| `scripts/installer/llt-gui.iss` | `MyAppVersion` 缺省值 | 直接用 ISCC 编译时的兜底 |

- 产物写 `out/release/`：`llt-gui-setup-x.y.z.exe`（Inno Setup，按用户安装到
  `%LOCALAPPDATA%\Programs\llt`）、`llt-gui-vx.y.z.apk`（`arm64-v8a` + `x86_64`，已签名）。
  两个包都不带数据库。tag 用 `vx.y.z`，release 标题同 tag，Assets 就是这两个文件。
- 发版说明（release body）写短：开头一句话说这版做了什么，`## 本版变化` 下几条要点；
  下载表、数据包说明、`Full Changelog` 由模板生成，不用手写。
- `-Publish` 要求工作区干净、HEAD 已推送、tag 不存在（`-Force` 跳过检查）；
  Android 构建的环境要求同 §2，只发桌面包时加 `-SkipAndroid`。
