# Agent 工作流（单 / 多 agent）

本仓库给编码 agent 的默认闭环是：**先查地图 → 小步改 → 一条 `check.ps1` → 界面改动再跑确定性场景**。
具体命令与约定见根 [`../AGENTS.md`](../AGENTS.md)、[`../gui/AGENTS.md`](../gui/AGENTS.md)。

## 日常循环

1. 读根 `AGENTS.md` + 对应包的 `AGENTS.md`；GUI 任务再看 [`gui-architecture.md`](gui-architecture.md)
   的「任务 → 改哪里」，细节查 [`gui-notes.md`](gui-notes.md)。
2. 改代码；测试用 `gui/src/test_ui.rs` 的 egui_kittest（无窗口 / 无数据库 / 无网络、时钟注入）；
   需要数据时默认用提交的 `fixtures/llt-timetable.sqlite`，要验证本机完整库就
   `$env:LLT_TEST_DB = "out\timetable\llt-timetable.sqlite"`。
3. 提交前 `pwsh -File scripts\check.ps1`（源码约定 + fmt + clippy + workspace 测试 + doc；
   `-SkipDoc` 可只跳文档）。
4. 界面改动必须跑 `pwsh -File scripts\debug\scenario.ps1 ...` 看真实渲染与界面树断言；
   宽窄 / 浅深至少各跑一组，截图在 `out\agent\...`（被忽略，可给用户看路径）。
5. 提交按 [`../CONTRIBUTING.md`](../CONTRIBUTING.md)：Conventional Commits、中文、subject ≤ 30 字、
   一个提交只做一件事；纯格式化与逻辑分开。

## 多 agent 并行

多个 agent 不要共用同一个工作树 / `target`：

```powershell
# 每个 agent 一个独立 worktree 和分支（路径放仓库外或任意不被跟踪的位置）
git worktree add ..\llt-agent-a -b agent/a
git worktree add ..\llt-agent-b -b agent/b

# 每个 worktree 独立 target，避免 cargo 互相等锁 / 抢同名 exe；
# 磁盘紧时可以共享 target（Cargo 会锁，只是并发构建会排队）。
$env:CARGO_TARGET_DIR = "C:\cache\llt-target-a"

# 场景脚本自动挑空闲 inspection 端口；同一组参数并行时给各自 -OutDir
pwsh -File scripts\debug\scenario.ps1 -Theme dark -Width 420 -Height 800 `
  -OutDir out\agent\agent-a
```

- 不同 worktree 的 `fixtures/` / `gui/` 改动各自独立；合并前在主 worktree 再跑一次 `check.ps1`。
- 多个 agent 同时跑场景脚本不需要手动改 5719：脚本用 `EGUI_INSPECTION=127.0.0.1:<随机空闲端口>`
  并打印地址；`-KeepOpen` 留下的进程也只在各自端口上。
- 改依赖（`Cargo.toml` / `Cargo.lock`）的 worktree 冲突概率高，尽量由一个 agent 独占依赖升级，
  其余基于它的分支 rebase 后再改。

## Android 验证的节奏

- 日常界面 / 逻辑改动先用桌面无头测试 + `scenario.ps1` 覆盖，不每次进模拟器 / 真机：
  模拟器启动约 45 s，加上 Gradle / `adb install` 的循环成本远高于桌面场景。
- 涉及以下内容时才在最后做 Android 验证：`Platform` / JNI / `android/` 改动、触摸尺寸与长按、
  软键盘 / IME、系统栏 / 安全区 / 跟随系统深浅色、文件选择器、APK 打包 / 签名。
- Android 流程仍按根 `AGENTS.md` §2 / §4：`pwsh -File android/build.ps1 -Release` →
  `adb install -r` → `adb shell am force-stop/start` → `adb shell input tap/swipe`（长按 duration ≥ 800 ms）
  → `adb exec-out screencap -p > out\s.png`；不要改真机显示设置，改了必须 reset 并告知。
- 真机安装被拒（`INSTALL_FAILED_ABORTED`）先看是否锁屏/未点安装；
  `adb shell dumpsys package org.llt.timetable | grep lastUpdateTime` 确认版本。
