# llt-gui — 路路通时刻表查询

用 Rust + [egui](https://github.com/emilk/egui) 写的桌面 / Android 共用的时刻表查询界面，
只读读取 `llt-timetable.sqlite`（由 `cli/` 解码路路通离线数据生成），提供站站、车次、车站
三种查询。构建、配置与 Android 说明见 [`../docs/android.md`](../docs/android.md)、
[`../docs/gui-config.md`](../docs/gui-config.md)；模块地图与实现细节见
[`../docs/gui-architecture.md`](../docs/gui-architecture.md)、[`../docs/gui-notes.md`](../docs/gui-notes.md)。

## 界面与查询

三个查询页共用顶部输入行：输入框 → 日期（后跟星期）→ 模糊 → 清空 → 摘要；输入即查询，
没有单独的查询按钮。日期默认今天，切到其它日期才出现「今天」按钮。结果合并到一个虚拟化
列表：**当日开行在前、不开行在后**（不开行整行灰字），组内可按出发 / 到达 / 历时 / 里程 /
票价排序；当前选中行滚回可视区，缺价行排最后。

| 页面 | 说明 |
|---|---|
| **站站** | 出发站 → 到达站直达查询，出发框按 Enter 跳到到达框；显示票价分档（票价列带席别，离线估算标 `(估)`、盘上旧价标 `(旧)`，与余票同席别）、里程、跨天与区间。支持「表格 / 路线」切换、出发 / 到达站筛选（两侧互为约束）和结果区段列。 |
| **路线** | 站站结果的卡片视图：每段显示车次、发到时刻、灰字票价与余票，点「展开」在本段列出各席别票价/余票与经停站（12306 未返回时价格划线），含中转时夹「换乘 x 分」。参数含出发晚于（可调小时 / 分钟或点「现在」）、换乘等待上限（默认 14 小时，可调到 24）与排序；只列查询日开行、出发不早于窗口的路线，直达不删，中转按 Pareto 规则去重。 |
| **车次** | 支持车次号前缀、完整车次与只输数字（`54` → `G54` / `K54` / `Z54`），字母自动转大写；输入停顿且格式合规（0 或 1 个字母加数字）时自动防抖查 12306 在线时刻表（无开关）。 |
| **车站** | 站名 / 城市名候选；「模糊」按同城组匹配，可按站点勾选子集，按发车 / 到达 / 里程排序。 |

- **模糊**：按 `same_city_groups` / `same_city_members` 解析同城组，城市名节点与站名都能匹配，
  镜像组取并集。
- **在线查询**：站站页开关默认关闭；打开后向 12306 查实时票价与余票，同站对缓存 60 秒、
  失败自动重试（12306 明确拒绝的日期只手动重试），本地没有的车次会补录到结果里。
  路线视图默认给排序前 4 张中转卡查余票（按票价排时 8 张），点开某段「展开」可手动加入；
  票价合计优先实时价，缺段退回本地价并标 `(估)`，盘上旧价标 `(旧)`；按票价排序时
  只有查全实时价的卡进前档，含 `(估)` 的卡固定排后档、不和完整实价直接比大小。
- **详情**：结果列表点一行打开。包含用时、交路（可点击其他车次跳转、展开区间日期）、车型、担当、
  餐车、开行计划月历、**经由**（站点 / 线路 / 里程、只看车站、换线站高亮）与停站表
  （车次变化/调向标记、跨日分隔线、站名链接到车站查询）。宽屏为右侧详情栏，窄屏为底部
  面板或触摸整页；经由在宽屏分栏、窄屏入口或弹窗 / 整页中展示。
- **响应式与触摸**：宽度 ≥ 820 点用桌面左右栏；< 820 点切底部详情；再窄（约 580 点）改
  上下排列。触摸屏控件与行高更大，长按拖列宽、第一次点已有内容的输入框全选；横屏用最左
  入口窄栏 + 可折叠控件列。顶栏 / 底栏的入口随布局收敛，不重复出现。
- **列**：表格右上「列设置」可勾选、拖动排序并持久化；支持拖动列宽、拖动表头换序、
  右键表头打开设置。按可用宽度自动隐藏次要列；票价 / 余票明细按需在「列设置」里展开。
- **设置**：外观（浅色 / 深色、界面缩放 80%–160%、表格行高 90%–180%）与数据（当前库、
  更新检查、备份导入导出 / 重建）。启动时静默检查线上数据版本，有更新在内容区顶部提示。

### 键盘快捷键（桌面）

- `←` / `→` 切换标签页，`Ctrl+1`…`Ctrl+4` 直接跳转；`Ctrl+F` 或 `/` 聚焦当前页搜索框。
- 结果表 `↑` / `↓` / `Home` / `End` / `PageUp` / `PageDown` 移动并切换详情，`Enter` 打开当前行。
- 搜索框候选展开时 `↑` / `↓` 选候选、`Enter` 确认；否则 `↑` / `↓` 把键盘交给结果表。
- `Esc` 关闭列设置 / 开行计划 / 经由 / 详情等当前弹层。

## 构建与运行

```bash
cargo run -p llt-gui --release          # 或进入 gui/ 后 cargo run --release
cargo test --workspace                  # 默认用仓库提交的迷你夹具，不依赖本机 out/ 数据
pwsh -File scripts/check.ps1            # 源码约定 + fmt + clippy + 测试 + doc
pwsh -File scripts/debug/scenario.ps1 -Scenario smoke -Theme light -Width 1280 -Height 800
```

测试与验证细节见根 [`../AGENTS.md`](../AGENTS.md)、[`../docs/agent-workflow.md`](../docs/agent-workflow.md)；
`LLT_TEST_DB` 可把测试切到本机完整库，`LLT_TODAY` / `LLT_NOW` / `LLT_OFFLINE` 给场景固定日期 /
钟点并关闭启动联网检查。

### 数据库路径

依次解析：命令行 `--db <path>` / `--db=<path>` → 环境变量 `LLT_DB` → 常见相对位置
（`out/timetable/llt-timetable.sqlite`、`../out/timetable/llt-timetable.sqlite`、可执行文件旁、
`target/{debug,release}/../../../out/timetable/llt-timetable.sqlite`）。数据库只读打开。

### 配置文件

界面状态（打开的标签页、查询词、模糊开关、列顺序与列宽、主题/缩放/行高、在线选项等）写在
可执行文件旁的 `llt-gui.json`；路径依次为 `--config` → `LLT_CONFIG` → 可执行文件旁。
停止输入 0.5 秒后原子写盘，关窗时再兜底一次；缺失按默认值，损坏回退默认并把原文件改名
`.bad`。字段见 [`../docs/gui-config.md`](../docs/gui-config.md)。

### Android

```powershell
pwsh -File android/build.ps1 -Release   # 产物路径与签名说明见 docs/android.md
```

Android 复用同一个 `llt_gui` 库；数据库随 APK 下发，首次启动解到应用私有目录，配置文件也
在那里（不读 `--db` / `--config` / `LLT_DB` / `LLT_CONFIG`）。中文字体取自系统 `/system/fonts`，
APK 另带粗体子集；状态栏 / 导航栏 / 软键盘由平台让开，输入法经 `ImeBridge` 接入。
详见 [`../docs/android.md`](../docs/android.md)。

## 数据

表结构见 [`../out/timetable/README.md`](../out/timetable/README.md)，实际规模以
`out/timetable/meta.json` 与 `llt build` 输出为准。界面读 `trains`、`stops`、`stations`
三张主表；交路 / 车型 / 餐车 / 经由来自 `duties`、`duty_segments`、`duty_trains`、
`dining_cars`、`train_routes` 等附加表（表缺失时相关行自动隐藏）。标题栏「数据 YYYY-MM-DD」
来自 `meta.data_version`，缺失时退回 `PRAGMA user_version`。

## 测试

`cargo test -p lltdb` 覆盖查询层（开行区间、跨天、同城组、经由、票价、中转等）；`cargo test -p llt-gui`
覆盖界面侧日期 / 配置 / 交互逻辑与 `egui_kittest` 无头界面测试；`cargo test --workspace` 默认读
[`../fixtures/llt-timetable.sqlite`](../fixtures/README.md)（`scripts/data/make_fixture.py` 生成），
设 `LLT_TEST_DB` 可改用本机完整库。

## 已知限制

- 站站表格只列**直达**车次；路线视图另展示按规则截取的中转方案，不保证穷举最优。
- 车次页在线结果只换回查询那天的时刻表：没有里程 / 均速、交路、经由、餐车与开行计划，
  日期不在开行日时只能得到「12306 没有这趟车」。
- `trains.date_from` / `date_to` 是连续开行区间；更细的周内停运、临时调整未提供，界面无法判断。
- 同一车次号可能对应多个开行区间（如 `K54` 老区间与 `G54`），列表会全部展示。
- 日期选择弹层由 `egui_extras` 提供，月份、星期和「Cancel / Save」仍为英文。
