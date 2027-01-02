# AGENTS.md（GUI 实现规范）

`llt-gui` 是基于 Rust、egui 0.38 / eframe 0.38 和 SQLite 的桌面 + Android 共用的时刻表查询界面。
功能清单与交互以 `gui/README.md` 为准；模块地图、状态归属与「任务 → 改哪里」见
[`../docs/gui-architecture.md`](../docs/gui-architecture.md)；每条规则的详细原因与历次踩坑在
[`../docs/gui-notes.md`](../docs/gui-notes.md)，**改动前先读本文件，具体到某块再查备注**。

## 边界与架构

- **平台差异只走 `Platform`**（`gui/src/lib.rs`）：`insets` / `ime` / `pointer` / `bars` /
  `system_theme` / `system_locale` / `dirs` / `files` / `control` / `font_dirs` / `gpu`。新增能力往结构体加字段，
  不要往 `run_with` / `LltApp::new` 加参数；**界面代码里不许有 `cfg(target_os = "android")`**，
  唯一例外是字体候选 `gui/src/fonts.rs`。Android 外壳只负责组装 `Platform` 与 JNI。
- **查询语义在 `lltdb`**：开行判定（区间 + 周期）、跨天、同城组、经由、票价都在只读查询层。
  「第几天」不存字段，由累计分钟现算（`date::day_index` / `day_start`、`OdResult::depart_day()`）；
  换算到某页查询日用 `minutes_on_*_date()`。查询日期进 API（`od_search*_on` / `station_board*_on`），
  按页面语义（离站日 / 到站日）把 `state` 写进每行；规则表缓存在 `Db`（`train_rule` / `run_state` /
  `rules`），界面与 CLI 不自己读 `train_rules`、不叠 `origin_ymd`。
- **在线层只管网络**：`lltnet` 不碰 GUI / 数据库；`gui/src/online.rs` 的站站实时票价/余票、
  `gui/src/train_online.rs` 的车次在线查询与详情查询都在后台 worker，不在 UI 线程联网。
  只有一个在线开关 `OdSettings.online`（默认关）；在线开关不可在触摸屏重复出现（只留底栏）。
- **数据页** `gui/src/data.rs` 管检查更新、下载重建、备份导入导出与恢复页；库不可用先走
  `DataPage::local_problem` / 恢复页，不带着坏库进查询页。
- **状态只存一份**：会话状态进 `ctx.data`（temp），跨启动的进 `config.rs`（`llt-gui.json`）；
  列宽是「界面工作副本 + 落盘快照」，换序按列名重排，不整份丢弃。不要在绘制过程查库、联网或做
  重计算（票价缓存、停站缓存、交路明细都在选中/查询时准备好）。
- **时钟**：界面当前时间统一走 `gui/src/clock.rs`（`clock::today` / `minute_of_day` / `hm` 等），
  不直接读 `ZonedDateTime::now()` / `Timestamp::now()` / `lltdb::date::today()`；调试环境变量
  `LLT_TODAY` / `LLT_NOW` 用它固定今天与钟点，`LLT_OFFLINE=1` 跳过启动时联网检查。

## 视觉与排版

- 现代、简洁、专业；先保信息层级、对齐、可读性与操作效率，避免过度装饰和多余边框。
- **尺寸只从 `theme` 取**：鼠标/触摸两档（控件、列表行高、详情行高、表头、滚动条、热区），
  表格行高必须用 `list_row_height` / `detail_row_height` / `list_header_height` / `detail_header_height`
  （已乘用户 `appearance.row_percent`），不要写死数字；宽度阈值集中在 `WIDE_MIN_WIDTH` /
  `STACKED_DETAIL_MAX_WIDTH` / `INLINE_DATE_MIN_WIDTH` / `RAIL_LABEL_WIDTH` / 各表 `*_MIN_WIDTH` 等常量。
- **桌面左栏表单**：`part == Controls && rail_on`（宽 ≥ 820 且左栏展开）时输入框独占整行，选项区走
  `rail_query_options_ui`（`日期` / `匹配` 标签列 + `[历史][列设置][清空]` 三等分操作条）；
  视图切换、筛选 chips、在线查询用短标签列 `theme::RAIL_LABEL_WIDTH`（32，两个汉字），
  路线参数与排序用四字标签列 `theme::ROUTE_LABEL_WIDTH`（56），都走 `form_row` /
  `form_label_cell` 对齐，不要退回平铺换行，也不要为一个长标签把所有短标签列拉宽；
  窄窗 / 触摸屏仍走 `query_row_tail` 紧凑横排。
- **整宽按钮与筛选 chip 的居中 / 热区**：弹窗底部整宽操作按钮走 `app::action_button_ui`
  （egui 0.38 的 `Button` 由 `Atoms` 排版，`min_size` 撑开后对齐沿用父 Ui 的 `Align::Min`，
  直接写会把文字贴到左上；`add_sized` + 居中布局才能水平垂直都居中，主按钮用
  `theme::primary_fill` / `primary_text`）；可多选的筛选 / 类型 chip 走 `app::chip_button_ui`
  （两侧 `Atom::grow()` 居中 + `theme::chip_min_width()` 保证触摸热区），不要退回直接
  `Button::min_size` / `selectable_label` 写固定宽。
- **缩进用 `MarginF32`**：`egui::Margin` 是 `i8`，软键盘高度会被截断到 127。
- **表格口径**（egui 0.38 起表格不看 `item_spacing`）：行距由 `theme::apply_table_style` 写进
  `TableStyle::cell_margin`，左右列缝是 `theme::CELL_GAP_X`（当前 0，内边距由 `CELL_PAD_X`）；
  量总高、画表头分隔线、反推第一行位置必须用 `theme::{list,detail}_header_total()` 与
  `theme::table_row_gap()`；改列缝要同时改两处。
- **列宽用字号倍数（em）表达**：`columns::spec` 走 `em(size, k)`（系数依据在 `columns.rs` 模块文档），
  改字号/换字体后跑 `cargo test -p llt-gui --lib columns` 的 `widths_fit_typical_content` /
  `advance_ratios_match_docs`。拖动列宽的下限统一用 `columns::MIN_COLUMN_WIDTH`，不要在
  `Spec` 或列定义里加回逐列的最小宽度。
- **结果表骨架只有一份**：车次/车站/站站结果都走 `result_table`（`ResultRows` + `table_specs`），
  不要另抄 `scrollable_table`；表格下面还要叠控件时用 `scrollable_table_with_max_height`
  封顶滚动区高度；详情停站表走
  `stops_table_ui`，经由表走 `via_table_ui`；`TableBuilder::new` 只允许在 `gui/src/app/` 的骨架文件里
  （`table.rs` / `stops.rs` / `via.rs`）。
- **列清单只列这张表画得出的列**（`all` / `picked`），在线没有的列隐藏但写回时保留；
  列宽记忆统一走 `WidthTable`；表头拖动按列名而非下标；触摸屏先长按。列宽拖动用指针绝对位移
  （`ResizeAnchor`），并在画表前应用。
- **结果表键盘/光标统一走 `result_table` + `TableCursor`**（按行下标不按车次下标；方向键立即切详情、
  Home/End/PageUp/PageDown 滚动到可视）；单行搜索框里 ↑/↓ 在 `suggestion_keys` 里先于焦点导航处理，
  候选开着时 TextEdit `vertical_arrows = true`。排序键、缺价排最后、跨天按钟点用 `od_sort_key` /
  `sort_*`；换排序时未接管光标（默认第一行）回到新排序第一行，已接管（点行 / 方向键）则
  保留原车次并用 `TableCursor.reveal` 定位。
- 行内嵌套 `ui.horizontal` 会把子 Ui 撑到 `interact_size.y`；矮行里排一行小字要用
  `allocate_ui_with_layout` 并按 `fonts.row_height` 取高。表格行点击用 `Sense::CLICK`，别让标签抢焦点。
- 触摸屏：详情是**整页**（`detail_page_ui`），经由页同样是一整页（`via_touch_page_ui` 由 `body`
  直接替换详情，不叠 Modal）；手机详情只有一个两向 `ScrollArea`（`detail_page_scroll`），
  该滚动区 id / 表格 / 详情内滚动区要带 `detail_gen`；不要给停站表再套横向 `ScrollArea`。
  触摸第一次点输入框全选（`select_all_text`），不是清空；IME 动作键与普通回车分开（`ImeAction`）。
- 顶栏/状态文案、按钮写「点它去哪个状态」（浅色/深色、表格/路线），单位与 `fmt_duration` 等
  共用 `app/mod.rs` 的口径；车次号一律大写（`uppercase_in_place` 保持字符数不变，光标不跳）。

## 功能区域的硬约束

- **站站 / 路线**：路线视图在 `gui/src/route.rs`（`Route.legs` 不写死段数；直达 `Route::direct`，
  中转 `Route::from_plan`）。路线卡片逐帧画，票价由 `ensure_od_fares` 预算、禁止画时查库；
  跨天标记 `(+N)` 基准是本卡首段发车日（`day_offset`），表格列同理用 `time_cell`；
  排序/筛选在 `cards_ui` 现做（只列当日开行且出发不早于窗口的，直达不删，中转 `pareto_transfers`；
  换排序时未接管光标（默认第一项）回到新顺序第一项，已接管则保留原选择；
  中转查询打开同城异站换乘，不同首段各自保留）。
  路线结果的键盘操作与结果表共用 `table_keys`：桌面两栏树移动 `selected_primary`，单列卡片移动
  `RouteState.cursor.card`（桌面选中卡片画强调色描边并自动滚到可视区；触摸端只在 `RouteCursor.keyboard`
  为真、即真用方向键 / 翻页键导航时画框，默认触摸不显示），`Enter` 打开选中项首程车次详情
  （`RouteCursor.armed` 接管前不抢 `Enter`；方向键只换选中不直接开详情，避免树被详情栏挤成卡片）。
  触摸屏路线参数折叠在 `RouteState.params_open`（`summary_ui` 一行，点开 `window_ui` + `wait_ui`），
  排序 chips 桌面在卡片上方、触摸在底栏；时间用小时/分钟 `DragValue`。定制中转入口只在
  `controls_ui` 每种布局里画一次（`custom_entry_buttons`），桌面条件内嵌在结果上方
  （`custom_form_ui(..., false)`），触摸条件走 `custom_sheet_overlay` 居中弹窗、不占结果区；
  Esc / 系统返回先收弹窗，关弹窗不等于退出定制模式（条件默认时自动退出）。中转查询按需在
  `refresh_od_transfers` 查一次；在线只查「看得见的卡」（`ONLINE_CARDS`/`ONLINE_CARDS_FARE`，
  集合不随滚动变，同一 `QueryId` 内 `adopt_keys` 增量）。路线视图的「经停站展开」点开时查一次并缓存。
  桌面竖屏左栏（`rail`）与横屏入口窄栏（`landscape_rail`）的显隐/折叠状态按 [`docs/gui-notes.md`](../docs/gui-notes.md) 的约定，别把同一入口画两处；排序 chips、在线开关、视图切换各有唯一位置。
- **详情**：经由入口统一走 `entry_bar_ui`；开行计划与手机端一致，直接内嵌在杂项下方（不画入口、
  不弹窗，在线详情不画）；宽屏经由是右侧 `via_right` 分栏，
  分栏放不下时触屏转 `via_touch_page_ui` 整页、桌面转 `via_page_ui` 弹窗（允许首帧尺寸 `None`）；
  弹窗与触屏整页共用 `via_page_content_ui`，抬头只一行（图例放不下才换行），图例宽度
  `legend_width_matches_rendered_legend` 守着；跨线线路名按 `/` 拆行并由 `via_row_height` 交给
  `heterogeneous_rows`。停站表「车次变化 / 调向」用小标记，塞不进就按 `StopRowPlan` 换到站名下一行，
  行高逐行累加；不要在停站表新增列。
- **在线查询**：站站在线（`OdSettings.online` 默认关）由 `online.rs` 单/多 worker（+ `Gate` 限速）
  只调 `lltnet::Client::tickets`，缓存 60s、普通失败 30s 重试、确定性失败（`Error::deterministic()`：
  12306 不卖这天 / 配置 / 无电报码）不自动重试；按 `(from,to,date)` 去重，同城按 `aliases` 归到组内
  代表站查一次，补录行按车次/上下车站去重；车次页 `train_online.rs` 在输入停顿且格式合规
  （0 或 1 个字母加数字）后自动联网，本地有结果也会在后台查；
  在线详情唯一入口 `open_online_train(code, date)`，核对 `(车次, 日期)`，失败留在「重试」一档。
  `LLT_ONLINE_BASE` 方便本地 mock；UI 线程不直接联网。更改在线行为先看 `docs/gui-notes.md` 的
  「在线查询」「路线」两节和 `online.rs` / `route.rs` 模块文档。
- **列设置 / 持久化**：配置字段与加载回退见 `docs/gui-config.md`；坏文件改名 `.bad`、原子写盘；
  列设置清单（`column_picker`）、右键表头、触摸「列设置」入口复用同一份。
- **搜索历史**：数据模型在 `gui/src/history.rs`（每页 10 条、MRU 去重、`sanitize`），记录口径与
  下拉排版见 `docs/gui-config.md` §14：只记有效查询、停手 1.2 s 去抖 + Enter / 选候选 / 失焦 /
  切页立即记、启动恢复不记；入口只走 `query_row_tail` 的「历史」按钮 + 下拉（不铺常驻 chip 行，
  不与候选站下拉同时开）；配置格式保持 JSON（评估见 §15）。

## 修改约束

- 优先局部、渐进修改；不改查询/开行语义、SQL、数据含义；不重写正常工作的功能；不删除已有能力。
- 不引入没有明确必要性的依赖；不把本机 `out/` 数据或脚本临时文件写进版本库。
- 界面改动后必须真跑起来看，不能只 `cargo check`；改布局至少覆盖竖/横屏、宽/窄窗
  （< 820 切底部面板、< 580 改上下排列）、浅/深色（Android 触摸的细节见根 `AGENTS.md` §4）。

## 验证（按顺序）

1. `cargo fmt --all`；提交前跑 `pwsh -File scripts/check.ps1`（源码约定 + fmt + clippy + workspace 测试 + doc）。
2. 纯逻辑/交互回归优先补无头测试：`gui/src/test_ui.rs` + `egui_kittest`（`cargo test -p llt-gui --lib`），
   不依赖数据库、网络与真实时钟。
3. 界面改动跑确定性场景：`pwsh -File scripts\debug\scenario.ps1 -Scenario smoke -Theme light -Width 1280 -Height 800`
   （另跑 `-Theme dark -Width 420 -Height 800` 等宽窄矩阵），看 `out\agent\...` 截图；逐项检查
   字号、对齐、间距、溢出、焦点与真实鼠标/触摸行为。需要点按/读树时用 `inspect_client` 或
   `EGUI_INSPECTION=1` + `egui-mcp`（见 `scripts/debug/README.md`）。点表格**行**落在单元格空白处是工具限制。
4. Android 改动：`pwsh -File android/build.ps1 -Release` + `adb install -r`，`adb shell input tap/swipe`
   （长按用 ≥800 ms duration）+ `screencap`；不要改真机显示设置，改过必须 reset 并告知。
5. 汇报写清看了什么、怎么看的、结论；未验证部分直接说明。

## 完成标准

视觉风格统一、字体/字号/字重一致、排版对齐准确、查询与详情清晰可读、不同窗口尺寸下布局合理且
原有功能与交互保持正常。完整细节与历史原因查 [`docs/gui-notes.md`](../docs/gui-notes.md)。
