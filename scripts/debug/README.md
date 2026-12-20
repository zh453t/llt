# 本机 GUI 调试脚本

界面验证用的 PowerShell 脚本（`scripts/debug/`），与安装包脚本一起放在 `scripts/` 下。
目标进程默认是 `llt-gui`（`shot.ps1` 全屏模式除外），都可用 `-ProcessName` 覆盖。

从仓库根运行：`pwsh -File scripts\debug\<脚本名>.ps1 <参数>`。
截图等产物默认写仓库根的 `out\`（被 `.gitignore` 忽略），不污染版本库。

| 脚本 | 用途 | 常用参数 |
|---|---|---|
| `_common.ps1` | 公共 Win32 封装 / 工具函数，由其它脚本 dot-source，**不要直接运行** | — |
| `focus_click.ps1` | 置前 + 点击 / 双击 / 拖拽（远程会话最稳） | `-X -Y [-X2 -Y2] [-Action click\|dblclick\|drag]` |
| `mouse.ps1` | 通用输入：click / dblclick / drag / type（中文）/ key（按键） | `-Action ... -X -Y [-X2 -Y2] [-Text]` `[-NoFocus]` |
| `win.ps1` | 打印可见矩形；默认只打印，可置前 + 点击 / 双击 / 拖拽 | `[-Action info\|click\|dblclick\|drag] [-TopMost] -X -Y` |
| `slowdrag.ps1` | 按住 600ms 再分 150 步拖动，模拟触摸屏长按换序 / 拖列宽 | `-X -Y -X2 -Y2` |
| `hover.ps1` | 移动鼠标并停留，触发 hover 提示 | `-X -Y [-DurationMs 700]` `[-NoFocus]` |
| `move.ps1` | 移动 / 缩放窗口，输出缩放后的可见矩形 | `-Width -Height [-Left -Top]` |
| `paste.ps1` | 写剪贴板 + Ctrl+V 粘贴；`-Text` 必填，结束尽量恢复原剪贴板文本 | `-Text "北京"` `[-NoFocus]` |
| `shot.ps1` | 截图。默认全虚拟屏；`-Window` 用 PrintWindow + DWM 可见框抓整窗（比屏幕宽也抓得全、无黑边） | `[-Window] [-Path] [-ProcessName]` |
| `scenario.ps1` | 确定性启动 inspection 版 GUI 并跑场景（首屏 → 查询 → 路线 → 详情，断言 + 截图） | `-Scenario smoke -Theme light -Width 1280 -Height 800 [-Database <库>] [-SkipBuild] [-KeepOpen]` |

## egui-mcp（协议驱动，不走鼠标）

除了上面这些 Win32 脚本，`llt-gui` 还可以开一条**进程内检查通道**，让 `egui-mcp` 直接读
界面树、注入点击 / 输入、截图、改窗口尺寸（不依赖窗口置前，远程会话也能用）：

```powershell
# 只有带 inspection feature 的构建才有这条通道（缺省关，发布包没有它）
$env:EGUI_INSPECTION = '1'
cargo run -p llt-gui --features inspection
```

跑起来后向 `127.0.0.1:5719` 连上即可（`egui-mcp` 需自行安装并注册为 MCP 服务器）。注意两点：
- 点表格**行**要落在单元格的空白处（文字标签会把点击吃掉），这是测试工具的限制，不是应用 bug。
- 看列宽 / 布局别靠截图像素推算：需要精确值临时加 `eprintln!`，验完删掉（见 AGENTS.md §4）。

## 场景脚本（推荐 agent 用）

`scenario.ps1` 把「启动 GUI + 走几步界面 + 断言 + 截图」收成一条命令，产物写到
`out\agent\<场景>-<主题>-<宽>x<高>\`（截图 `01-…png`…，配置 `llt-gui.json`），
不改仓库文件、不依赖 `egui-mcp` 是否安装：

```powershell
pwsh -File scripts\debug\scenario.ps1 -Scenario smoke -Theme light -Width 1280 -Height 800
pwsh -File scripts\debug\scenario.ps1 -Theme dark -Width 420 -Height 800  # 窄屏深色
```

- 每次用全新临时配置；固定 `LLT_TODAY=2026-11-08`、`LLT_NOW=12:00`（可用参数 `-Today` /
  `-Now` 覆盖），并设 `LLT_OFFLINE=1` 跳过启动时在线版本检查——同一场景在不同日期 /
  网络下画面一致。
- 自动挑空闲回环端口给 `EGUI_INSPECTION`，不跟本机已开的 5719 窗口或并行场景抢端口。
- 数据库：`-Database` / `LLT_DB` 指定；否则优先用本机
  `out\timetable\llt-timetable.sqlite`，没有或结构版本与当前工具不一致（会打印跳过原因）
  则退回提交的 `fixtures\llt-timetable.sqlite`；显式指定但结构版本不匹配会直接报错。
- `-SkipBuild` 跳过 cargo build；`-KeepOpen` 跑完保留 GUI 并打印 pid / inspection 地址，
  可接着用 `target\debug\examples\inspect_client.exe --addr <地址> ...` 调试；并行 agent 同时跑
  同一组参数时用 `-OutDir out\agent\<名字>` 各写各的截图/配置（端口本来就会自动避开）。
- 场景定义在 `gui/examples/inspect_client.rs` 的 `smoke`：首屏、查北京南→上海虹桥、
  路线视图、点车次链接进详情，断言只看界面树文字 + 截图落盘。加场景时在客户端里加同名分支。

`inspect_client.exe` 也可单独用（地址见脚本输出）：

```powershell
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 info
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 tree --grep 出发站
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 resize 420 800
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 click 路线
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 type 北京南
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 key enter
target\debug\examples\inspect_client.exe --addr 127.0.0.1:5719 shot out\shot.png
```

注意 `GetScreenshot` 需要窗口实际渲染（最小化 / 完全遮挡时可能超时）；`tree` 和注入
输入不要求置前。

## 行为约定与注意事项

- **统一公共逻辑**（`_common.ps1`）：DPI 感知、找带窗口的进程（多实例不再选错）、置前
  （`AttachThreadInput` + ALT 脉冲，失败自动重试 3 次）、点击 / 拖拽（按下前自动纠正光标、
  拖拽含 ≥400ms 长按门槛，途中被碰动只告警）、中文走剪贴板粘贴。
- `win.ps1` 无参时**只打印矩形不点击**（以前默认点 0,0 会点到任务栏）；`-TopMost` 置顶只在
  本次动作期间生效，结束（含异常）后必定还原为 `HWND_NOTOPMOST`。
- `mouse.ps1` 的 `type` 用剪贴板粘贴，中文可靠且不用转义；`key` 才是原始 `SendKeys`，
  特殊字符 `+ ^ % ~ ( ) { } [ ]` 需转义，不要用它输中文。
- 遇到「置前失败 / 光标被移动」告警，按 AGENTS.md 的说法重试即可；脚本已自动重试并在
  拖拽途中给出告警，需要时重新执行一次。
- 坐标是**物理像素**（统一 `SetProcessDPIAware`），不是 egui 逻辑点；不同机器缩放不同，
  不要照抄数字。需要精确 Rect 用 `win.ps1` 或在代码里临时 `eprintln!`。
- `shot.ps1` 默认 `CopyFromScreen` 只截可见区域；布局验证一律用 `-Window`（已验证 wgpu
  窗口可抓到完整中文内容，非黑图，尺寸与 DWM 可见框一致）。
- `paste.ps1` 会临时覆盖剪贴板并在结束时尽量还原**文本**；剪贴板里若是图片等非文本内容，
  则无法完整还原。默认会先置前，避免粘错窗口。
- 除 `shot.ps1` 全屏模式外都要求 `llt-gui` 正在运行；找不到带窗口的进程会给出明确报错。
- 用 `pwsh -File` 起独立进程；公共封装已做类型存在性判断，同一会话内重复 dot-source 也不会
  冲突。

## 可用性测试记录（2026-11-24，修复后）

- 9 个 `.ps1` 全部通过 PowerShell 语法解析（0 错误）；启动 release GUI 后逐个冒烟，
  除受用户操作干扰的个例（按告警重试即可）外均退出码 0、无异常。
- `win.ps1` 无参只打印矩形；`-TopMost` 执行后实测 `WS_EX_TOPMOST = False`（已还原）。
- `move.ps1` 输出的可见矩形与实测一致；`focus_click.ps1` 报 `foreground is app: True`。
- `shot.ps1 -Window` 输出 1174×787 PNG，与 `win.ps1` 打印的 DWM 可见框完全一致（无黑边）。
- `paste.ps1` 执行后剪贴板内容恢复为执行前文本；`mouse.ps1` 的 click/type/key 均可用。
- 修复过程中发现并消除了两个移植错误（`MoveWindow` 参数重名、`GetCurrentThreadId` 所在的
  DLL 写错），均已修正并复测通过。
