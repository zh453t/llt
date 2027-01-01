# GUI 架构与改动索引

给编码 agent 的任务地图：先看状态归属与硬边界，再按「任务 → 改哪里」定位，最后按
`gui/AGENTS.md` 的验证流程收尾。具体排版/交互口径与历史原因在
[`gui-notes.md`](gui-notes.md)，配置格式在 [`gui-config.md`](gui-config.md)。

## 分层与文件

| 路径 | 职责 | 何时改 |
|---|---|---|
| `gui/src/main.rs` | 桌面入口，壳控制台 / 调 `run_desktop` | 只改桌面启动壳时 |
| `gui/src/lib.rs` | `Platform`、`ScreenInsets`、`ImeBridge`、`AppControl`、命令行、`run_with`、GPU 后端探测 | 新增平台能力、启动参数、窗口/GPU 选项 |
| `gui/src/app/mod.rs` | `LltApp` 状态机与页面接线（~8.4k 行，含测试）：顶栏、标签页、站站/车次/车站/设置页、详情、快捷键、持久化去抖 | 页面布局、控件交互、快捷键 |
| `gui/src/app/*.rs` | 从 `app.rs` 拆出的功能域子模块：`table`（结果表骨架/键盘/滚动）、`resize`（列宽分配与拖拽）、`stops`／`via`／`detail`（停站表/经由/详情组件）、`columns_picker`（列设置）、`fare`（票价/余票）、`cells`（通用单元格与状态）、`sort`（排序筛选纯逻辑）。子模块共享父模块私有字段，跨模块调用标 `pub(super)` | 按下面「任务 → 改哪里」定位；新抽模块沿用同样写法 |
| `gui/src/route.rs` | 路线视图：`Route` / `Leg`、筛选/排序、两栏树与单列卡片、参数折叠、在线组挑选 | 路线数据模型、树/卡片绘制、中转展示、路线排序 |
| `gui/src/online.rs` | 站站在线票价/余票 worker、缓存、补录、同城别名归并、确定性失败 | 在线查询调度/缓存/接口适配 |
| `gui/src/fares.rs` | `llt-fares.json` 盘上缓存（只存票价） | 缓存结构/失效/图标标记 |
| `gui/src/train_online.rs` | 车次页在线查询 worker 与请求状态 | 车次搜索联网查询 |
| `gui/src/columns.rs` | 四张表的列定义、em 宽度、显隐/排序、自动列集合 | 新增/调整列、列宽系数 |
| `gui/src/data.rs` | 数据页：版本检查、下载重建、备份导入导出、恢复页 | 数据维护流程/恢复页 |
| `gui/src/config.rs` | `llt-gui.json` 读写、字段与回退、路径解析、配置结构 | 新增持久化设置、改配置 schema |
| `gui/src/history.rs` | 搜索历史数据模型：每页最近 10 条、MRU 去重、加载清洗 | 改历史保留规则 / 结构 / 清洗口径 |
| `gui/src/theme.rs` | 字号层级、两档尺寸、颜色、表格/间距/过渡样式、阈值常量 | 调视觉规范或响应式阈值 |
| `gui/src/fonts.rs` | 按界面语言选字体候选（zh/en 用简体、ja 用日文字族 + 简体回退）、粗体族、符号兜底（唯一允许 `cfg(target_os)`） | 字体/粗体/跨平台字形 |
| `gui/src/files.rs` | 文件选择器桥接（桌面/Android） | 导入导出选文件 |
| `gui/src/clock.rs` | 可注入的今天/钟点/时间戳/备份时间戳 | 任何需要「现在」的新代码 |
| `gui/src/test_ui.rs` | `#[cfg(test)]` 无头 kittest Harness（字体、主题、缺字策略） | 新增 kittest 测试辅助 |
| `gui/examples/inspect_client.rs` | 运行中 GUI 的 inspection 协议客户端：树/点击/滚动/输入/尺寸/截图/smoke | 场景脚本调试、扩展 `scenario.ps1` |
| `android/` | 独立 Cargo 包：NativeActivity、JNI、Kotlin、Gradle、`Platform` 的 Android 组装 | 仅 Android 平台层/打包 |
| `crates/llt-i18n` | 三语界面文案（`data/i18n/ui.tsv` → `Key` / `text`）、数据译表（`data/i18n/*.tsv`）与系统语言标签解析 | 新增界面文案、补数据译表、加语言、改系统语言回落 |
| `crates/lltdb` | 只读 SQLite 查询语义：开行、跨天、同城、经由、票价、直达/中转 | 查询口径与 SQL |
| `crates/lltnet` | 12306 网络层与 DTO 解析（不碰 GUI/DB） | 接口/解析/错误分类 |
| `crates/lltdata` | 数据下载、解包、解码、写库、版本判定、备份导出 | 数据管线与 schema |
| `cli/` | `llt build/check/query` | 命令行行为 |
| `fixtures/llt-timetable.sqlite` | 测试默认迷你库，由 `scripts/data/make_fixture.py` 生成 | 改测试样例时改生成脚本 |

依赖方向：`llt` / `llt-gui` → `llt-i18n` / `lltdb` / `lltdata` / `lltnet`；`lltdata → lltdb`；
`llt-i18n` 只依赖 std，`lltdb` 只读不碰 GUI/网络，`lltnet` 只碰网络。

## 状态在哪

- **`LltApp`（`app/mod.rs`）**：当前标签页 `tab`、`dates`、三种查询词/模糊开关、搜索历史与待记去抖、
  结果与选中、筛选、排序、光标、列工作副本、详情与附加信息、在线会话、路线会话、弹窗/折叠态、
  错误/提示、`persisted` 快照。会话态不落盘；需跨启动的字段才在 `config::Settings`。
- **`RouteState`（`route.rs`）**：路线自己的展开段与停站 / 本地票价缓存、`after` 出发窗口、`today`、`sort`、
  `online_wanted`、`max_wait_hours` / `params_dirty`、`params_open`，路线结果键盘光标 `cursor`
  （`RouteCursor`：单列卡片下标 / 是否接管键盘 / 待滚动），以及定制中转的表单 / 模式 / 触摸弹窗状态
  `custom`（`open` / `sheet_open` / `form_open`）。
- **`OnlineQueries`（`online.rs`）**：查询身份 `QueryId`、站对结果缓存、飞行中任务与 worker 通道、
  盘上旧价 `stale`、落盘 dirty/节流。
- **`TrainLookup`（`train_online.rs`）**：车次在线查询请求/结果/防抖、格式校验与作废代次。
- **`Db`（`lltdb`）**：连接 + 规则表缓存 + 中转全库图缓存；`Db::open` 后只读，重开库要清界面 fare 缓存。
- **`theme` 全局**：`POINTER`（鼠标/触摸）、`ROW_PERCENT` 进程内设置一次；`fonts::install` 在启动装字体。
- **`clock`**：`LLT_TODAY` / `LLT_NOW` 进程级覆盖；`clock::today/minute_of_day/hm/timestamp_secs/stamp_minute`
  是唯一入口。

## 任务 → 改哪里

| 任务 | 主文件 | 同时检查 / 配套 |
|---|---|---|
| 改开行/跨天/同城/经由/票价/中转查询 | `crates/lltdb/src/*` | 对应 `#[cfg(test)]`、`docs/llt-format-reverse-engineering.md`、`gui` 调用处只搬结果 |
| 加/改站站结果列、显隐与宽度 | `gui/src/columns.rs` | `app/table.rs::table_specs` + `app/mod.rs::od_results_ui` 单元格、列设置测试、`cargo test ... columns` |
| 改结果表骨架/点击/键盘/排序 | `gui/src/app/table.rs`（`result_table` / `TableCursor`）、`app/resize.rs`、`app/sort.rs`（`sort_*`） | 三张表共用，勿单独复制；`test_ui.rs` 可加 kittest |
| 改详情/停站表/经由表/经由页 | `gui/src/app/detail.rs`、`app/stops.rs`、`app/via.rs`（`detail_ui` 在 `app/mod.rs`） | `docs/gui-notes.md` 详情段；行高/换行/滚动约束 |
| 改票价/余票单元格、列设置、通用单元格 | `gui/src/app/fare.rs`、`app/columns_picker.rs`、`app/cells.rs` | 列设置 `COLUMNS_SALTS` 与 `columns::ColumnGroup` 配套 |
| 改路线视图树/卡片/筛选/参数/在线选组 | `gui/src/route.rs` | `RouteState`（`selected_primary`）、`OnlineView`、`primary_forest`、`online_keys`；`app/mod.rs::od_route_ui` 接线 |
| 改定制中转条件/结果 | `gui/src/route.rs`（`CustomState` / `controls_ui` / `custom_entry_buttons` / `custom_form_ui` / `custom_leg_filter`）、`app/mod.rs`（`refresh_custom_transfers` / `od_route_ui` / `custom_sheet_overlay`） | `lltdb::transfer::LegFilter` / `ClockWindow` / `min_wait`；解析与剪枝在查询层，不在绘制层；触摸弹窗与筛选弹层同结构，Esc / 返回先收弹窗 |
| 改站站在线查询/余票/补录/缓存 | `gui/src/online.rs`、`lltnet` | 同城 `aliases`、`fares.rs` 落盘、`online.rs` 测试、`LLT_ONLINE_BASE` |
| 改车次页在线查询/在线详情 | `gui/src/train_online.rs`、`app/mod.rs::open_online_train`、`app/detail.rs` | `detail_lookup` 独立于 `train_lookup`，核对（车次，日期） |
| 改设置/持久化/配置字段 | `gui/src/config.rs`、`app/mod.rs` | `docs/gui-config.md`、旧键 alias、`persisted` 去抖、备份兼容 |
| 改搜索历史（记录时机 / 下拉 / 清空） | `gui/src/history.rs`、`app/mod.rs::query_row_tail` + `history_button_ui` + `settle_history` | `docs/gui-config.md` §14/§15、`history_*` 单测、inspection 实跑 |
| 改主题/字号/尺寸/间距/响应式阈值 | `gui/src/theme.rs`、`app/mod.rs` 布局分支、`app/cells.rs` | `gui/AGENTS.md` 硬约束；桌面左栏表单走 `rail_query_options_ui` / `form_row`，宽窄/浅深都要看截图 |
| 改字体/粗体/中文回退 | `gui/src/fonts.rs` | 唯一 `cfg(target_os)` 例外；`fonts::tests`／`columns` 度量 |
| 改 Android 系统栏/键盘/文件选择/主题/GPU | `android/` + `gui/src/lib.rs::Platform` | `docs/android.md`；`Platform` 加能力，不散落 cfg |
| 改数据页下载/重建/导入导出/恢复 | `gui/src/data.rs`、`crates/lltdata` | 版本判定 `lltdata::decide`、后台线程/关闭库时机 |
| 新增平台能力（返回键/剪贴板等） | `gui/src/lib.rs` 的 `Platform` / trait | 桌面空实现 + Android JNI 实现，不在界面分叉 |
| 新增自动化场景或调试命令 | `gui/examples/inspect_client.rs`、`scripts/debug/scenario.ps1` | 用 `LLT_TODAY/LLT_NOW/LLT_OFFLINE`，输出落 `out/agent/` |
| 新增结构测试样例 | `scripts/data/make_fixture.py` | 重新生成 `fixtures/llt-timetable.sqlite`；`LLT_TEST_DB` 验真实库 |
| 改依赖/构建/CI/发布脚本 | `Cargo.toml`、`scripts/`、`android/` | `scripts/check.ps1`、各目录 README |

## 数据流（一次查询）

1. 界面输入/筛选改动 → `refresh_od` / `refresh_train_search` / `refresh_station`（`app/mod.rs`）解析车站与日期。
2. 通过 `lltdb` 的 `od_search*_on` / `station_board*_on` / `search_trains` / `train_detail` /
   `transfer_search` / `fare` 拿结果；开行状态与跨天口径已在行上。
3. 站站/路线需要票价时 `ensure_od_fares` 预算进 `FareTable`（逐帧绘制只读表）；路线中转按需
   `refresh_od_transfers`。
4. 在线开关打开时 `OnlineQueries::sync` 按当前可见卡/站对排队后台 worker；`poll` 收结果，
   `flush_fares` 节流写 `llt-fares.json`；补录行车次走 `od_online_rows`。
5. `persist` 去抖把跨启动状态写回 `llt-gui.json`；`theme::install` / `font::install` 只在启动/配置改时做。

## 测试与可观测性接口

- `cargo test -p llt-gui --lib`：纯逻辑 + `test_ui::ui_harness` 的 egui_kittest 测试（无窗口/无库/无网）。
- `pwsh -File scripts/debug/scenario.ps1 ...`：起 inspection 版 GUI（固定配置/时钟/离线），跑
  `inspect_client smoke` 并断言界面树 + 截图到 `out/agent/...`；`-KeepOpen` 保留进程供手工
  `inspect_client` 命令调试（见 `scripts/debug/README.md`）。
- `scripts/debug/*.ps1`：旧 Win32 置前/点击/截图路径，远程会话不可靠时优先上面的协议路径；
  Android 真机 / 模拟器的安装、截图、点击、滑动、按键用 `scripts/debug/android.ps1`（不改系统显示设置）。
- `cargo test --workspace` 默认用 `fixtures/`；`LLT_TEST_DB` 可切换真实 `out/timetable` 库验证。
