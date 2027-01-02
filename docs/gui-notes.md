# GUI 实现细节与历次踩坑

> 本文件是从 [`../gui/AGENTS.md`](../gui/AGENTS.md) 抽出的详细规则与来龙去脉，供改具体功能时按需查；
> 每次动手前仍先读 `gui/AGENTS.md` 的硬约束，再按 [`gui-architecture.md`](gui-architecture.md) 找代码位置。
> 内容与原先的界面细节约定等价，只把「必须遵守的结论」和「为什么这样」分开。

## 原 gui/AGENTS.md 全文

### 项目概述

`llt-gui` 是基于 Rust、egui 0.38 和 SQLite 的轻量级列车时刻表查询桌面应用。

主要功能：
- 站站（`od`），查询直达列车（默认标签页）。
- 车次（`train`），支持前缀匹配。
- 车站（`station`），支持站名候选。
- 按日期判断列车开行状态。
- 查看列车详情、交路、车型、担当、经由及停站信息。

现有功能与使用说明见 [`../gui/README.md`](../gui/README.md)；本文件保留详细实现规则与历史原因。

## UI 设计原则

- 采用现代、简洁、专业的桌面应用风格。
- 优先保证信息层级、视觉一致性和操作效率。
- 统一字体、字号、字重、行高、间距和颜色。
- 保持文本、图标、控件及表格的对齐。
- 合理利用可用空间，避免不必要的留白和拥挤。
- 避免过度装饰、过多边框及不必要的视觉元素。
- 保证中文显示正常，正确处理字体回退和粗体字族。

## 布局与交互

- 遵循 egui Immediate Mode UI 的设计方式。
- 优先使用原生 egui 控件和布局 API。
- 统一各区域的控件尺寸、间距和视觉状态。
- 保证窗口缩放时布局合理，不出现溢出或错位。
- 保留现有宽窄窗口自适应逻辑。
- 保证查询结果和详情表格的可读性。
- 合理处理 Hover、Focus、Active、Disabled 等状态。
- 不随意改变已有交互习惯和键盘操作。

## 实现规范

- 修改前先阅读相关代码，理解现有布局和状态管理。
- 检查实际使用的 egui / eframe 版本及 API。
- 优先复用现有组件，避免重复实现。
- 统一管理主题、颜色、字号和间距。
- **表格行高只能从 `theme` 取**（`list_row_height` / `detail_row_height` 及各自的表头函数）：
  它们已经乘上了用户在「外观 → 表格行高」里设的百分比，写死数字会让这一档设置
  对那张表无效。表头必须和行高用同一个百分比（`table_resize_handles` 拿
  `第一行上沿 - 表头高度` 反推分隔线基准，两者不同步就会歪）。
- **表格的行距、列缝与 egui 的口径**（egui 0.38 起表格不看 `item_spacing`）：行距由
  `theme::apply_table_style` 写进 `TableStyle::cell_margin`，数值取 `theme::table_row_gap()`，
  左右列缝是 `theme::CELL_GAP_X`（目前 0，单元格内边距另由 `CELL_PAD_X` 给）。
  因此表头/行高仍按「内容尺寸」传给 `TableBuilder::header`、`body.rows`，而**量总高、
  画表头下的分隔线、反推第一行位置时要用 `theme::{list,detail}_header_total()` 与
  `theme::table_row_gap()`**——少算这一份就会把最后一行切掉半截。
  想要非零列缝要同时改 `CELL_GAP_X` 与 `cell_margin` 的左右份，否则列宽分配、整页内容
  宽度、拖动分隔线的位置三处会各算各的。
- **结果表的多语言列宽与滚动条预留**：列表头和常见单元格在英文 / 日文下更长，
  `columns::localized_width` 按界面语言把自然宽度抬高（中文保持 `spec()` 原值不动），
  `result_table` 画表前套用 `localized_spec`；列宽记忆的 `viewport` 带语言标记，
  换语言或旧配置升级后会重排。`table_layout_width` 要先扣掉 `scroll.floating_allocated_width`，
  否则按可用宽铺满时最后一列会被浮动滚动条盖掉（英文票价 `￥123.5(est.)` 的右括号）。
- **多语言窄屏的顶栏 / 底栏 / 侧栏**：顶栏标题 + 数据版本放不下时用 `fitted_header_job`
  整段省掉版本（不把日期从中间截断，也不让文字溢到右侧按钮下面），`Sides` 的左右两侧都走
  `shrink_left().truncate()`；触摸底栏四个等分标签把 `button_padding.x` 收到 `GAP_XS`，
  英文 `Journey` / `Settings` 才不会折成两行；横屏竖排新栏英文用 96 点（`landscape_rail_width`），
  控件列最小宽度英文 / 日文抬到 360 点（中文仍 312，见 `landscape_side_min_width`），
  控件列底行的版本 / 主题 / 折叠按钮也收紧左右内边距；桌面英文 / 日文左栏最小 380 点，
  路线视图的标签列 + 排序 chips 才能保持一行。
- **设置 / 数据页的长标签**：`setting_label_width` / `setting_meta_label_width` /
  `info_label_width` 的非中文值按 en / ja 最长标签取值；`percent_setting_row`、历史记录摘要
  走 `setting_wrapped_row` 对齐折行，长说明文字走 `setting_text_row`（单 `Label::wrap()`，
  不塞进 `horizontal_wrapped`，否则折行后首行行距偏大）；窄屏「配置文件」的路径放到
  标签行下面独占一行（按钮在标签行右端），数据页 `info_row` 的标签格固定宽度、格内截断，
  值始终对齐。触摸下 `chip_padding` 的左右内边距收到 5 点，347 点窄屏上「排序 + 5 个
  chip」才能保持一行。界面语言 / 数据语言各四项走 `setting_choice_row` 下拉（平时只显示
  当前值占一行，点开后整行进菜单选），不再把四项展开成按钮占两三行。
- 避免硬编码重复的样式参数。
- 避免不必要的内存分配和数据复制。
- 不在 UI 绘制过程中执行耗时数据库操作。
- **库用不了就别进查询页**：`LltApp::open_db` 先 `data.refresh` 再问 `DataPage::local_problem`
  （`lltdata::local_problem`，与 `decide` 同一口径），有原因就不开库，`body` 直接画
  恢复页（`DataPage::recovery_ui`）。结构过旧的库 `Db::open` 也能打开，之后每条查询都报
  `no such column: …`，用户看不出该重建；新增「打不开 / 不完整」的情形也走这一页。
- 不引入没有明确必要性的依赖。
- **表行里的嵌套 `ui.horizontal` 会把子 Ui 撑到 `interact_size.y`（触摸 37 点）**，不是文字行高：在矮行（停站表 28–30 点）里用它排「一行小字」会让整个块比行高矮不了，文字被压到行的下缘。要指定高度就用 `allocate_ui_with_layout(vec2(w, h), …)`，按 `fonts.row_height(font)` 量出来的行高给。

## 平台差异（Android）

- 平台差异只有**一个入口**：`gui/src/lib.rs` 的 `Platform`（`insets` / `ime` / `pointer` /
  `bars` / `system_theme` / `dirs` / `files` / `control` / `font_dirs` / `gpu`）。桌面用
  `Platform::desktop()`，Android 在 `android/src/lib.rs` 里组装。以后再加平台能力
  （剪贴板、返回键）往这个结构体加字段，不要往 `run_with` / `LltApp::new` 加参数。
- **wgpu 后端只开一个**（`Platform::gpu = GpuPick::Probe(...)`，`render.backend` 可钉死，
  `WGPU_BACKEND` 优先）：wgpu 默认把 Vulkan / DX12 / GL 一起实例化，三个驱动的堆各占几十 MB，
  而界面只用其中一个（本机实测 365 MB → 264 MB，见 `docs/gui-config.md` §13）。
  改 `wgpu_options` / `run_with` 时别把 `backends` 放回去。
- **桌面探测顺序 DX12 在 Vulkan 前**：wgpu 30.0.2 的 Vulkan 后端建设备时会用
  `poolSizeCount == 0` 调 `vkCreateDescriptorPool`，Intel 核显旧驱动（`igvk64.dll`，UHD 630）
  直接访问违例，进程启动即退出、无窗口。DX12 优先就完全不加载 Vulkan 驱动；别把 Vulkan 改回第一位。
- 具体差异三件：**系统栏安全区**（`ScreenInsets`，根 `Ui` 已经缩进，新建模态/弹窗时要用
  `safe_screen()` 而不是 `ctx.content_rect()`）、**软键盘**（高度算进 bottom 缩进）、
  **没有鼠标悬停**（悬停才出现的信息不能是唯一入口，现有悬停提示都是补充说明）。
  另外 **系统栏图标颜色**跟着主题走（`Platform::bars`，见 `sync_system_bars`）：
  浅色主题下不改就是白图标白底，状态栏的时间/信号全看不见。
  **系统深浅色也自己读**（`Platform::system_theme`，`android/src/theme.rs`）：winit 的
  Android 后端不报系统主题，不补这一格「跟随系统」就一直停在深色。
- **不要用 `cfg(target_os = "android")` 在界面里分叉**；需要平台信息就走 `Platform`。
- **尺寸随指针类型取值**：`theme::control_height()` / `list_row_height()` /
  `detail_row_height()` / `link_hot_pad()` / `scroll_bar_width()`。鼠标控件 32 /
  列表行 30 / 详情行 28，触摸控件 37、表格行列与鼠标同档（30 / 28），正文 15 点不缩；
  新增控件高度时用这些函数，不要写死数字。
- **触摸屏的详情是整页**（`detail_page_ui` 直接复用竖排分支，不要改成 `Modal`：模态按内容
  自动长高，会和「按行取整」的停站表互相喂，长按页面会一路往上跑）。触屏的经由页也是整页
  （`via_touch_page_ui` 由 `body` 直接替换详情，不叠 `Modal`；返回键先收它再收详情）。
  触摸屏同时关掉 `interaction.selectable_labels`，否则表格里每个 Label 都带 click sense，把点行手势吃掉。
- **手机整页详情只有一个两向 `ScrollArea`**（`detail_page_scroll`）：纵向滚整页，横向滚
  停站表溢出的列。别再给表格套一层横向 `ScrollArea`——内层会把手指拖动整段吃掉，
  按在表格上页面就不动了。杂项（用时 / 交路 / 日历）画在一个摆回视口左沿的子 `Ui` 里，
  宽度固定为视口宽，所以表格右溢出既不撑宽杂项、也不会带着它们横滚。
- **详情抬头的「出发 → 到达」按 CJK 字体的行盒取行高**（`header_ui` / `route_line_height`）：
  egui 的默认行高只取字族主字体（Proportional 链首 Ubuntu-Light，15 点约 17.2 点），
  汉字回退到思源黑体 / Noto CJK（行盒约 21.7 点）且几乎占满 em 盒，窄栏折成两行时墨迹
  只剩 2 点、贴在一起；英文拉丁字形留在自己的行盒里，看不出问题。线路文本含 CJK 字符时，
  把路由 Label 的 `line_height` 显式设为实际字形字体的最大行盒（不小于默认主字体行高），
  纯拉丁（含 `→` 箭头，它也会落到 CJK 字体）保持默认；`content_h` 也要用这个行高，否则
  双行标题区仍按 17 点占位。不要再把两行间距写死成只适配某一种字体的像素值。
- **交路明细不在绘制里查库**：每段车次的「首站/末站 + 时刻」是选中车次时一次查完的
  （`duty_runs` → `TrainExtras::runs`，键是 `(交路 id, 段序号)`），展开只查表。
  查不到那趟车就不放进 map，框里那一行只写车次号。折叠状态按车次记（`duty_fold_id`）。
  框内行要自己把 `interact_size.y` 压到一行字高，否则触摸屏每一行都会被抬到 44 点。
- **详情里的滚动区 id 带 `detail_gen`**（`id_salt(("detail_page_scroll", gen))`、
  `("detail_side_scroll", gen)` 等）：`select_train` 每开一次车次就加一，新页面从页首开始，
  不继承上一趟车翻到的位置。新加详情内滚动区/表格时也要把这个世代拼进去。
- **详情的经由入口走 `entry_bar_ui`**：一条上细线 + 一行格子 + 一条下细线，格子自己只管
  标题/摘要/尾部「查看 ▸」。不要再手写行（以前三份手写：`via_header_ui` / `via_page_trigger` /
  `run_plan_entry`，行高、箭头、细线各不同，叠在一起就是双线加错位）。宽屏、窄屏和手机整页
  都是一行一个经由格。格子内部间距显式 `add_space` 给了，子 `Ui` 的 `item_spacing.x` 要置 0，
  否则会叠成两倍、挤成叠字。
- **宽屏的经由是右侧分栏不是就地展开**：点入口条上的「经由」由 `body` 从窗口右侧分出
  `via_right` 面板（先 show 的右面板占最右，详情栏左移），内容画在 `LltApp::via_side_ui`；
  窗口分不出空间时触屏转 `via_touch_page_ui` 整页、桌面转 `via_page_ui` 弹窗。
  触屏从宽屏分栏收窄成整页时也要把分栏转成整页，别留看不见的 `via_side_open`。
  不要再把它塞回详情侧栏的滚动流里。桌面转到弹窗这一跳要允许「还没画过」的那一帧
  （`via_page_size` 为 `None`），别拿 `None` 当尺寸不符把页面第一帧就关掉，否则点「经由」看起来没反应。
- **经由页抬头只有一行**：「返回 / 关闭 + 经由 + 车次 + 路由」在左，「图例 + 只看车站」在右；
  放不下（手机竖屏）时图例才另起一行，那一行按一行小字取高。触屏整页与桌面弹窗共用
  `via_page_content_ui`，只差外层容器与尺寸。左右两块的宽度分别由
  `via_head_width` / `via_legend_width` 算，改动抬头里的间距、文案或图例项时两处要同步
  （`legend_width_matches_rendered_legend` 守着图例那一份）。不要再把图例固定单占一行：
  它的行高是按控件高（`interact_size.y`）兜底的，白白吃掉表格将近一行。
- **开行计划与手机端统一**：月历直接内嵌在杂项（用时 / 交路 / 车型 / 餐车）下方，桌面不再
  画入口、不弹 Modal；月历宽度按详情栏铺满（`plan_cell_size` 不设上限），日期格高度取格宽的
  八成避免拉得过高；开行区间（`开行 … ~ …`）画在月历下方、不再放详情抬头，月历抬头里
  也不重复。在线时刻表不画月历（只有一天的时刻表，推不出「明天开不开」），只在抬头保留
  「在线时刻表 · 日期 开行（12306）」。
- **经由表里跨线站的线路名按 `/` 拆成多行**（`A/B` → 每条线一行，桌面与手机同一套）：
  行高用 `via_row_height` 按段数放大后交给 `heterogeneous_rows`（`rows` 会按固定行高
  把第二条切掉）。不要再按指针类型分叉出「桌面截断 / 手机换行」两套读法。
- **拖列宽要跟手**：位移按「按下那一刻的宽度 + 指针的绝对位移」算（`ResizeAnchor`），
  不能用每帧的 `pointer.delta()` 累加——触摸屏上按住的头 0.4 秒、以及松手那一帧的位移
  都会丢，列宽比手指走过的距离少一截。并且在**画表之前**先调 `apply_resize_drag`
  把宽度落进去，否则列宽晚一帧生效，快速滑动时分隔线会明显落后于手指。
- **最小列宽是统一一个**：拖动下限走 `columns::MIN_COLUMN_WIDTH`（56 点，约 3 个表头汉字
  或 5 字符时刻 + 内边距），`Spec` 里不再有逐列的 `min` 字段，也不要按列单独设下限；
  它只约束拖动，不影响按内容算出的自然宽度。
- **结果表骨架只有一份**：车次 / 车站 / 站站三张结果表都走 `result_table`（`ResultRows` 给出行数、
  开行分界、选中、行→车次下标，闭包只画一格），列集合用 `table_specs`。新增结果表直接调这两个，
  不要再把「`scrollable_table` + 列宽 + 表头 + 拖动」抄一遍（以前三份各抄一遍，改一处漏两处）。
  停站表在详情里，行高/表头高都不同，仍走自己的 `stops_table_ui`。
  **表格下面还要叠控件时（底部详情面板 = 停站表 + 经由入口）用
  `scrollable_table_with_max_height(..., Some(height), ...)` 给滚动区外框封顶**：
  `ScrollArea::max_height` 不封顶时 `auto_shrink([false, false])` 会把整栏吃光，
  后面的控件落到面板（以及窗口）底边外面，鼠标点不到。
- **自适应列宽按「布局宽度」算**（`table_layout_width` = 当前可用宽度 + 右侧临时面板占的宽度，
  `body` 铺完 `detail_right` / `via_right` 后记进 `ui.data`）：打开、关闭详情、拖详情分隔线
  都只让结果表多出横向滚动，列集合与列宽都不变，三张表表现一致；只有窗口尺寸真变了
  才重排（`VIEWPORT_SLACK`）。停站表在详情里，按自己的可用宽度走 `column_viewport`。
- **列宽用字号倍数（em）表达**：`columns::spec` 里不写裸数字，一律走 `em(size, k)`
  （`k × 字号 + 2 × CELL_PAD_X`），`size` 取这一格真正用的字号（`FONT_MONO` /
  `FONT_BODY` / `FONT_META`）。系数按「最长内容 + 一点余量」取，度量依据在
  `columns.rs` 模块文档的表里（汉字 1 em、`Hack` 每字 0.602 em、`Ubuntu-Light`
  数字 0.564 em）。改字号、换字体后跑 `cargo test -p llt-gui --lib columns`：
  `widths_fit_typical_content` 会用 `ctx.fonts_mut` 真实量一遍，
  `advance_ratios_match_docs` 守着那张表。
- **列清单只列这张表画得出的列**：`column_list` 的 `all` 是「能勾的列」的全集，清单、
  拖动、计数都按它算；`picked` 里不在 `all` 中的列（比如在线时刻表没有的里程 / 均速）
  **不进清单、也不能拖**，但写回 `picked` 时要原样带回去——同一份 `picked` 也服务本地
  车次，不能因为在线详情里改了一下列就把本地那两列弄丢。另外停站表的列集合走
  `stop_table_columns(online, picked)`：本地原样用 `picked`（`None` = 自动），在线先滤掉
  里程 / 累计均速 / 区间均速。两边都别把本地那份传成 `None`，否则列设置看着像失效。
  老配置只勾了 `speed` 时，载入时自动把新增的 `interval_speed` 接在它后面（`restore_stop_columns`）。
- **列宽记忆**：四张表（`od_results` / `train_results` / `station_board` / `train_stops`）的
  宽度工作副本在 egui 界面状态里（`(salt, "widths")`），`persist` 时读出来取整写进
  `columns.widths.<表>`，启动时 `seed_column_widths` 塞回去。列序变了按列名把宽度重排
  （`(salt, "widths_keys")` 记住上一帧的列序），**不要**整份丢掉——用户刚调好的宽度
  不能因为换个位置就回到默认；只有列集合真的换了、或可视宽度变化超过 `VIEWPORT_SLACK`
  才重算。新增可拖列宽的表时，往 `WidthTable` 里加一项，别另起一套。
- **表头拖动换序**：`table_header_drag` 只把新顺序写进 `(salt, "column_order")`，
  由 `LltApp::apply_column_order` 下一帧落回 `*_columns`；拖动 id 用列名而不是下标
  （换完序这列会挪到别的格子，用下标拖动会断）。触摸屏要和调宽一样先长按。
  拖动中的列靠 `table_active_column`（读 `resize_active` 与 `head_drag`）加粗变强调色，
  和调宽共用一套提示。
- **站站票价列**只在渲染到该列时算，走 `fare_cache`（`(train, 上车站, 下车站) -> Option<Fare>`）；
  打开/重开库时要清缓存。「票价」列右对齐，离线显示本地估算最低价并标 `(估)`；
  在线走 `online_offer`（有票席别里最便宜的那档，与「余票」列同席别），盘上旧价标 `(旧)`。
  硬座 / 软座 / 硬卧 / 软卧四列默认不进 `auto`，在列设置的「票价明细」折叠分组里按需勾；
  `ColumnGroup::group()` 决定哪些列收进分组，分组列在 `order` 里固定排末尾，拖动下标要用
  `(order 下标, 矩形)` 映射。卧铺一格并列三档 / 两档，超宽省略号收尾；所有票价列共用 `Fare`
  与同一份悬停提示（四档 + `p*` / `rwp` / `dwp` 两价记录）。
- **车次页的在线查询默认就开，没有开关**：输入停顿 450 ms 且格式合规（0 或 1 个字母加数字，
  如 `G1` / `54`）就自动联网，不再等 `search_trains` 返回空；本地命中时后台照样查，界面仍优先
  显示本地结果。请求在 `gui/src/train_online.rs` 排队
  （单 worker + `mpsc`，换车次 / 换日期作废在途结果，清空输入 `cancel`），
  `lltnet::Client::timetable` 先查 `search/v1/train/search`（只认车次号完全相等的那条），
  再拉 `otn/queryTrainInfo`。**查询页只画一行结果，停站表进详情**：`ONLINE_TRAIN_INDEX`（`-1`）
  是合成出来的假下标，详情由 `online_detail()` 造的一个 `TrainDetail` 表达，走同一套 `detail_ui`。
  因此停站列只留在线给得出的五列（`ONLINE_STOP_COLUMNS`；用户勾的里程 / 累计均速 / 区间均速会被滤掉，
  只勾了它们时回到默认五列）、没有经由 / 交路 / 餐车，开行计划靠 `RunPlan::available = false`
  关掉；「← 上一个车次」回在线车次时用 `online_detail_cache`。不要再另写一套停站表。
- **在线详情只有一个入口 `open_online_train(车次, 日期)`**（车次页兜底、站站补录行、「← 上一个
  车次」都走它）：手上已经有时刻表（本次会话查过 / 车次页刚查过 / 上次看过）就直接换成详情页，
  否则先占住详情位画「正在查询」，`resolve_detail_pending` 拿到结果再换页；失败留在这一档给
  「重试在线查询」（文案与车次页的 `online_train_failed_ui` 分开：这里点的是真在跑的车次，
  差的只是那一天的时刻表）。它用**自己**的查询器 `detail_lookup` + `sync_now`（跳过输入防抖），
  不要和车次页的 `train_online` 共用：那个每帧按输入框 `sync`，共用一份状态会互相作废、
  来回发请求。拿到的时刻表按（车次，日期）核对后才用（`cached_online_detail`），12306 按日期给表，
  拿前一天的停站去画今天的车是错的。没有详情可画时详情栏也得在（`detail_open()`），
  否则「正在查询」和失败页都没地方画。
- **在线查询**是站站页唯一的在线开关（`OdSettings.online`，旧键 `online_fares` 仍可读，默认关）：
  `gui/src/online.rs` 用单 worker + `mpsc`，只调 `lltnet::Client::tickets`，按
  `(from, to, date)` 去重、缓存 60 秒，普通失败 30 秒后再自动重试。**确定性的失败（如 12306
  不卖这一天）不自动重试**：`lltnet::Error::deterministic()` 为真的那种（`Rejected` / `Config` /
  `NoTelecode`）在 `Entry` 里记成「确定性」、`entry_due` 直接返回 false，只留手动「重试」；
  状态行也不能写成「失败，在线数据不可用」（那是给网络 / 接口故障的，不是给「这个日期查不到」的）。
  这类判定见 `lltnet` 的 `html_error`：12306 超出预售期不是返回空结果，而是 302 到
  `mormhweb/logFiles/error.html`，只有最终地址是那个页才算拒绝（别单凭「响应是 HTML」）；
  余票只查所选日期
  （今天就是今天，不再自动改查明天），查不到按默认 `—` 显示。每帧 `poll()` 收结果，`od_results_ui` 里
  `sync()` 排队。票价用 `yp_info_new` 的实时价（不再走公布价接口），余票用 `*_num`；
  在线价缺失 / 失败时票价和余票都显示 `—`，不再回落到本地票价表。票价列按
  `OdResult.seat_mask`（`xw.dat` 的 `seatMask`）过滤：普通车 1/2/4/8、G/D/C/S 32/16/64/8。
  「余票」摘要列只在开关打开时进 `auto`（宽 ≥ 760），四个分档列收进「余票明细」分组；
  摘要一格显示「席别短名 + 有/张数」，与票价列共用 `online_offer`（有票里最便宜，全无票才退回
  最便宜的一档并写「无票」），不会再出现票价二档、余票一档对不上的组合；
  在线还不知道结果时（行上没数据）写 `…`（查询中）或 `—`，悬停说明是查询中 / 12306 没返回 /
  失败可重试，开关关着才提示打开「在线查询」；盘上旧缓存只有价、不含余票，余票格写 `—`
  并在悬停说明旧缓存正在刷新。开关桌面在排序行、触摸屏在底栏；
  worker 读 `LLT_ONLINE_BASE` 便于本地 mock，不要在 UI 线程里直接联网。
  在线查询会把「同一站对、12306 有而本地没有」的车次补成结果行（类型「在线」、里程 `—`，
  `train_index = ONLINE_TRAIN_INDEX`；点行 / 回车都用**行自己的车次号 + 站站页的查询日期**
  开在线详情（见上面那条）——补录行下标全是 `-1`，认哪一趟只能靠 `od_pick` 回头看光标那一行）。
  本地一条直达都没有时，用 `od_from_stations` / `od_to_stations` 里查询选中的实际出发站 /
  到达站直接查在线。**12306 的余票接口按城市
  返回**（查北京丰台→上海松江，板里也有北京南→上海虹桥、北京→上海），同城各站共用一板：
  `OnlineQueries::sync` 用 `aliases` 把同侧各站归到组内代表站，只查一次；合成行的上下车站
  取余票行自己的 `from_station_name` / `to_station_name`，并按 `(车次, 上车站, 下车站)`
  去重——不能按查询站对补，否则同城模糊查询会把同一趟车复制到每个站对上，还会给它安上
  并不经停的站名。反向的「本地有、在线没有」
  对本地判定开行、且该站对在线结果已返回的行补查 `Client::train_status`；状态为
  `未查到该车次` / `列车运输组织调整，本日不开行` 时按不开行分组；余票板里明确
  `列车停运` / `列车运行图调整,暂停发售` 的占位行（`OnlineTicket::is_running` 为假）也按
  不开行分组，且不补录成在线新行。在线票价 / 余票只匹配本地 `state == Running` 的行——
  本地同号的旧区间（已过期）不能借用新车次的实时价，否则灰着的行会显示票价。本地方案后缀
  不只有 `B`（还有 `C` / `D` / `E`），统一由 `lltnet::base_code` 去掉末尾字母再比。
  查状态用实际乘车日期（跨天车不是站站页的查询日期）；查今天时只补查还没发车的车次——
  已经开走的车本来就不在余票板里，缺行不代表停运。完整补信息仍未实现，`online.rs` 里保留
  `unimplemented!()` 占位。
- **详情停站表的「车次变化 / 调向」用车站名旁的小标记**（橙色 `→Z323`、绿色 `调向`，
  与深蓝站名区分；悬停给说明），不新增列：
  列配置与表格宽度都不动，避免多一列后窄屏 / 侧栏要横向滚动。判断只比相邻停站的
  `display_train`。
- **标记并排放不下就换行**（`StopBadges` + `StopRowPlan`）：站名自然宽度加上标记还塞得进
  站名列就并排（桌面宽窗）；塞不进就把标记挪到站名**下面一行**，那一行长出
  `theme::detail_marker_line_height()` 那么高。**站名本身仍在普通行高（`plan.band`）里
  垂直居中**，其余列也按 `plan.band` 收窄内容矩形（`cell_pad_band`）——站名与时刻
  始终同一条水平线，标记占的是行高多出来的那一条，不是把站名顶上去。
  触摸屏 / 窄窗里站名列只有 76–88 点，并排会把站名挤成「齐齐…」——站名是链接，不能被
  标记吃掉。因此停站表的行高**逐行不同**：`body.rows()` 的固定行高已改成逐行
  `body.row(h)`，表格高度按 `StopRowPlan::total` 累加；新增按行下标算位置的代码不要再
  假设「行高 × 行号」。列宽拖动后标记排法跟着重算（每次都按当前站名列宽量一遍）。
- **`TableCursor` 记行下标，不记车次下标**：站站 / 车站结果里同一趟车可能出现多次
  （同城多站、多段），用车次当光标会在重复行之间循环、并让多行同时高亮。高亮只认
  `cursor.row`，`selected` 只在没有光标时兜底。
- **结果表的键盘操作统一走 `result_table` + `TableCursor`**：方向键 / Home / End / PageUp /
  PageDown 移动光标并**立即切详情**（调用方拿返回的 id 走 `select_train`），目标行用
  `ui.scroll_to_rect` 滚到可视区（表格外层已有滚动区，`TableBuilder::scroll_to_row` 在这里
  不起作用）。`select_train` 换车次时**不关**经由窗口，只整体替换 detail 与 extras；
  新车上没有经由数据时才收起。行只给 `Sense::CLICK`，不要再让它抢键盘焦点；单行搜索框里
  `↑` / `↓` 会把键盘交给表格（`stop_text_input`），其它键仍归输入框。弹窗 / 模态打开时默认
  不碰按键，只有经由页（`through_modal`）允许继续切车次。新增结果表直接复用，
  不要自己读键。
- **结果表排序**：`od_sort` / `station_sort` 是会话状态；桌面画在表格上方，`bottom_bar()`
  时画在底栏动作行上方（`action_bar`），别两处都画。非排序变化（筛选 / 在线行增减）**每一帧**
  都把光标按 id 重新定位；排序变化走下面的收尾规则。只在「当日开行 / 不开行」两组内部排，
  不要打乱组间顺序。时间按表上看到的钟点排，**不能直接拿 `depart_min` / `arrive_min`
  当排序键**：那一对是「从列车始发日午夜起算」的累计分钟，跨天车会整块跑到后面
  （南京→上海按出发排会变成晚上 22:21 之后接次日 00:08）。锚点算术在 lltdb：站站页的
  查询日是**离站日**，用 `OdResult::minutes_on_departure_date()`；车站页是**到站日**，
  用 `StationStop::minutes_on_arrival_date()`。界面只挑用哪一头，别再自己减 `1440`。
  「票价」键只在在线查询打开时加进 chips（`od_sort_options(online)`，基础四键在前、票价在后）；
  排序值取在线实时价，缺价的行固定排最后（chip 悬停用 `OD_FARE_SORT_TIP` 说明口径）；
  在线开关关掉时 `normalize_od_sort` 把排序退回出发时间，别留下一个看不见的「票价↑」状态。
  取光标车次前必须先按**当前排序**排好（光标行号对应的是排序后的列表），否则排序后会
  指到别的车次、每帧再错一次，看起来像选中行在列表里跳。排序变化后光标分两种：用户还没
  接管（`TableCursor.armed` 为假，结果默认停在第一行）就从**新排序第一行**看起，并把
  `TableCursor.row` 落到第一行、`reveal` 回顶部——不能把默认第一行当成选中车次拖着滚到
  列表末尾；用户已经接管（点过行 / 方向键选过，详情也开着）才按行身份找回原来那一趟，
  再用 `TableCursor.reveal` 滚回可视区（已可见时不滚，减少滚动动画）。排序状态可能来自
  表格上方、三栏带或触摸底栏（早于 `*_results_ui` 画），这时旧行号已经对不上新顺序，用
  上一帧记下的行身份（`od_cursor_key` / `station_cursor_key`）；`TableCursor.reorder` 负责
  把这次换排序待处理的状态交给结果表收尾。路线视图同理：`RouteState::after_sort_change`
  在未接管时清掉 `selected_primary` / 卡片下标回到新第一项，已接管则保留。如果新增可排序
  的表，把键加进 `SortKey` 和对应的 `sort_*` 函数即可。
- **站站页有两个视图：表格 / 路线**：`OdView`（会话状态、不落盘）记在 `LltApp.od_view`，
  顶栏那颗「路线 / 表格」按钮（`od_view_switch`）只翻它，下半部分由 `od_view_ui` 分发。
  按钮写的是**点它会去的那一视图**（同深浅色按钮），三处入口：桌面顶栏（深浅色按钮左侧）、
  触摸屏顶栏（「列设置」左侧，预留宽度要一起算）、触摸屏横屏没有顶栏时落在 `od_bar`
  （跟「列设置」同一行）。
- **路线视图在 `gui/src/route.rs`**：**桌面宽屏（鼠标且可用宽 ≥ `theme::ROUTE_TREE_MIN_WIDTH`=680）
  走「首程 / 接续」两栏树**——左栏按当前排序列一级节点（直达各自一条；中转按第一程分组，标出
  「N 个接续」），右栏画选中节点：直达用原卡片；中转先画第一程（可展开票务与经停），再以带树干
  连线的分支列出来自转乘站 / 同城站的接续车次（按当前排序留前 `TRANSFER_CHILDREN_PER_BRANCH`=6 趟：
  顶上一行摘要写换乘等待 / 异站换乘强调色标记、全程历时与合计票价，下面和第一程同款用
  `station_ui` 的粗体站名 + 等宽时刻画接续段上下车站与车次块，可单独展开；选中节点记在
  `RouteState::selected_primary`，换查询清空）。窄窗 / 触摸屏仍走单列行程卡片（抬头出发 → 到达 + 总历时，
  下面一段一块：上车站 → 车次（段历时 + 灰字票价与余票 + 「展开」）→ 下车站，段间画「换乘 x 分」）。
  `Route.legs` 是 `Vec<Leg>`，视图按长度画、不写死段数：数据侧直达走 `Route::direct`
  （一个 `OdResult` 一段），中转走 `Route::from_plan`（一套 `lltdb::TransferPlan` 一段一段搬，
  换乘等待挂在后一段的 `wait_min` 上）。`LltApp::od_routes` 把两边拼在一起交给
  `cards_ui`。卡片上**每段车次后面跟该段票价、总历时后面跟合计**（`￥` + 一位小数，
  等宽弱化，缺价写 `—`）；票价由 `LltApp::ensure_od_fares` 在查询时算好放进
  `Route::fare` / `od_fares`（卡片逐帧画，那一层不许查库），口径与结果表「票价」列同一个
  函数 `lowest_local_fare`（最低席别 + 席别掩码）。合计是各段之和，
  任一段没价就整条不给价；在线开关打开时每段换成实时价（见后面「在线查询」那条）。
  **跨天的时刻在时间后面跟 `(+N)`、与时间同格式**（`17:16 (+1)`），
  抬头与站行都标，基准是本卡首段发车日（`route::day_offset`；别拿绝对分钟直接除——
  卡片里有多段上车，除出来会和表格「相对本行上车日」的口径对不上）。表格列窄，
  仍用弱化的 `+N`（`app::time_cell`），口径同一条。
- **中转候选按需查、只查一次**：`LltApp::refresh_od_transfers` 在切到路线视图时才跑
  `Db::transfer_search`（`max_transfers = OD_TRANSFER_STOPS`、`min_transfers = 1`、
  `depart_after = 0`、`limit = OD_TRANSFER_LIMIT`、`max_per_first_leg =
  route::TRANSFER_FETCH_PER_FIRST_LEG`=24）。表格视图用不到它，第一次查询还要
  建整张停站图（约 140 ms），所以别挪回 `refresh_od` 里跟着每次输入跑。
  `min_transfers = 1` 是必须的：中转查询本身也会返回 0 次换乘的方案，和 `od_results`
  重复；窗口（「出发晚于」）不进查询，交给 `keeps` 现筛。树视图按 `primary_forest` 分组：
  直达一条不删，中转首程内按当前排序去重留前 6 趟接续，首程节点按最好行程排、每发车小时
  最多 6 个中转首程，超过线上最快中转 2 倍的仍去掉；单列卡片仍用 `pareto_transfers`。
- **路线视图的在线查询只查「看得见的那几张」**（`route::online_keys`，入参是全部 `routes`）：
  按树的一级节点组算额度——`ONLINE_CARDS`（4）个**中转首程组** + 当前选中的组 + 用户展开过
  的组；按「票价」排时额度提到 `ONLINE_CARDS_FARE`（8）组——要凑够真实价才能挑出最便宜的；
  组内所有接续的站对都排进去（同组通常共用首程与终到站对，只在跨站时多一个）。直达不另发
  请求——`leftTicket` 按城市站对返回、`aliases` 已归一，查查询那一板就覆盖所有直达。
  集合**不随滚动变**（别改成 `is_rect_visible`）：切视图 / 切排序会增减几个站对，
  `OnlineQueries::sync` 在**同一查询身份**（`QueryId`：起终站 + 日期）内只做增量
  （`adopt_keys`：只有身份变才换代），已到的结果和飞行中的请求都不丢；换视图就是白 switch，
  不该重发。换代时 worker 跳过排队中的旧 job（`stale_job`），连请求都不发。
  `online_keys` 内部算树时必须用 `online = None`（**按本地参考价排**）：票价排序键里
  已经含实时价，用带在线价的排序去挑组会形成「排序 → 要查的组 → 新数据 → 换排序」的
  回环；按本地价挑，集合稳定，而且按票价排时它正好就是「本地价最低的几个首程组」。
  树视图的「票价补全 x/y」按组计数，补全口径与单列卡片的按张计数分开。
  开关复用表格那个 `od.online`（一个 App 一个联网开关），默认仍关。
  **票价与余票是折叠灰字、明细在站名上方**：每段折叠态仍是原来的小字灰字
  `￥598 二等 有`，不另做按钮，也不拼 `查余票 / 查询中 / 12306 未返回` 这类状态后缀；
  只有「展开 / 收起」一颗开关，点开自动把卡排进 `online_wanted` 并查这一段。12306 板子回了
  却没这趟车时，把参考价划线（`LegOnline::price_struck`，类似 `<s>`）；还在查不划线。
  展开后**先列票务明细、再列经停站**：在线按席别竖排 `席名  ￥价  余票`
  （`online_seat_details`；余票 `有票 / N 张 / 无票 / —`；旧缓存只有价、余票写 `—` 并注明
  正在刷新）；查询中给转圈，失败就地给「重试」（`RouteAction::retry_online`，app 接回
  `OnlineQueries::retry`），12306 没返回就直写。手机上也不拆两行占竖向空间：车次、历时、
  灰字票价/余票、「展开」在一条 `horizontal_wrapped` 里（窄屏 `item_spacing.x` 收紧到
  `GAP_XS`）；只有极窄（可用宽 < 285，如 320 点屏）才退回两行，免得只有「展开」单独
  掉到下一行。明细每行一个席别、行内不够再折，不靠横向 chip 组，避免把灰块连同经停站
  横向撑出屏外。离线展开则列本地票价表的各席别
  参考价并注明是估算（`local_seat_details`，整份 `Fare` 按 `LegKey` 缓存在
  `RouteState::local_fares`，点开才查一次库）。抬头只放合计，打开开关时
  用实时价（`Route::fare_total_of`：实时价优先、缺了退回那段的本地价，所以合计
  永远等于下面各段之和）。合计里混了本地参考价时，后面跟一个弱化的 `(估)`
  （`FARE_MIXED_MARK`；半角括号，与跨天的 `(+1)` 同一形式）并在悬停说明——不然用户会以为它和旁边的实时价是同一把尺子。
  **「票价」排序排的就是这个合计**：`listed(routes, state, online)` 把 online 一路传给
  `sorted` / `route_sort_key`，所以列表顺序与卡上的数字同源（以前只按本地价排，
  显示却是实时价，两张卡一个 ￥500 一个 ￥800 却排反了）。在线打开时排序键分档：
  每段都拿到 12306 实时价的卡在前档（按抬头合计排），混了本地参考价（标 `(估)`）
  的卡固定排后档，不在实价与估算之间直接比大小；升 / 降序都不改变档位与缺价先后。
  chip 悬停用 `FARE_SORT_TIP`。
  **盘上旧价**（`fares` 模块，配置旁的 `llt-fares.json`）：只存票价、不存余票，键含日期，
  过期日期 / 超 7 天 / 第 301 个以后的丢。首帧就用它把排序做对；卡片抬头标 `(旧)`
  （`FARE_STALE_MARK`，和 `(估)` 互斥）、悬停写「12-19 查询的旧价格」；这一轮查到了
  （成功）就不再标，查失败也不退回旧数据（刚试过这一天查不到，别拿旧价冒充）。**补录逻辑
  （`rows_for`）不读盘上旧价**，只读这一轮内存结果。
  写盘在 `update()` 里节流（`FLUSH_EVERY` = 3 秒）原子替换，失败只说一次。
  **并发**：`start_worker` 开 `DEFAULT_WORKERS`（2）个 worker + 共享 `JobQueue`，
  但发请求的时刻由一个 `Gate` 统一按 `REQUEST_GAP`（400 ms）排——并发只叠网络等待，
  请求速率不变；`LLT_ONLINE_WORKERS`（1..=4）可调，设 1 退回单线程。
  按票价排时列表上方还有一行 `票价补全 6/8`（已全是实时价的中转卡 / 要补的卡，
  `FARE_FILL_TIP`）：价格是陆续到的，顺序会跟着调，这行是给那次重排的解释；
  全部补完就不画。**不做「冻结到补全完再排」**：那需要额外的快照状态机，
  而渐进重排的位移被「本地价与实价偏差有界」限制。
  `leg_row` 过期了也返回上一次成功的数据——别让卡片一分钟闪一次状态小字。
- **中转要筛，直达一条不删**（`pareto_transfers`，在 `keeps` 之后、`sorted` 之前）：
  按发车小时分档，档内一条中转若被**同一首段、同一换乘站**（或任意直达）里「发车不更早、到达不更晚、
  换乘不多于它」的走法支配就删；不同首段、同首段不同换乘站（同城异站）各自保留，
  不再互相淘汰（否则早班车或北京南那条只因为别的站早到几分钟就被删光）。再按这条线上最快中转的 `TRANSFER_MAX_SLOWDOWN` 倍砍掉过慢的；
  每档最多留 `TRANSFER_PER_BUCKET`（4）条。`lltdb` 中转标签也按首段发车小时分档保留
  （`LABELS_PER_BUCKET`），同一站不再只留全天最早 3 条，后半天首段才有机会展开；GUI 查询
  打开同城异站换乘（`allow_cross_station`，如 良乡→北京西 后从 北京南 走）。
  **票价不参与筛选**（它是按里程分档的普速表价，不是真钱：动车二等座差 4 倍以上，
  拿它当门槛会把动车按硬座算）——只在卡片上给人看，并配「参考价」的悬停说明。
- **路线的「筛 / 排」在 `cards_ui` 里现做，不在 `od_routes`**：`RouteState` 存
  「出发晚于」窗口（`after`，查询日的第几分钟）、换乘等待上限和自己的 `sort`（默认出发升序）。
  `keeps` 只放**当日开行**且出发不早于窗口的——当日不开行的车没有开关，一律不列
  （别再加「含不开行」这种勾选框：点开才发现走不了，比空列表更糟）。
  `sorted` 的键是 `(缺值, 值)`，完全没价的恒排最后（和站站页 `od_sort_key` 同一约定）；
  票价键取的是卡上那个合计（见上一条），不是纯本地价；
  选项是出发 / 到达 / 历时 / 票价（不给里程——挑走法时它没意义）；
  排序 chips 的逐个说明由 `sort_chips(ui, state, options, tips)` 的 `tips` 传入（站站表
  与路线视图的「票价」口径不同，各写各的）。
  **排序 chips 画在哪由调用方决定**：桌面在卡片上方（`cards_ui(..., sort_here)`），
  触摸屏在底栏（`action_bar` 里 `route::sort_ui`，`sort_here` 传 `false`）——
  底栏那排是拇指够得到的位置，卡片上方只留参数摘要。
  **参数在触摸屏上折叠**（`controls_ui(..., fold)`，`RouteState::params_open`）：折叠时是
  一行摘要（`出发：不限` / `出发晚于 06:03` + `换乘等待 ≤ 14 时` 两颗 chip，后跟「定制中转」），
  点开才铺成两行参数 + 独立一行「定制中转」入口（`mobile_params_ui`）：「现在」「收起」用
  `Sides` 贴同一右缘；中文用 `form_label_cell` 标签列，英 / 日窄屏复用 `custom_form_stacked`
  把标签放在控件上方；时间窗时 / 分两格按可用宽在标准宽与 `CLOCK_DRAG_WIDTH` 间收紧。
  竖屏结果列与横屏控件列 `fold = true`，桌面左栏 `fold = false`——手机上这两行各 45 点，
  铺开就是屏高的六分之一，卡片只剩一两张。`reset_window` 会把 `params_open` 收回摘要态，
  和 `od_filter_open` 在 `refresh_od` 里收起同一口径；`params_dirty` 的语义不受折叠影响。
  **触摸端定制中转弹窗**（`custom_sheet_overlay`）：弹窗按内容自适应高度（最高屏高 70%，
  超出才在 `ScrollArea` 内滚，头尾固定），底部「清除条件 / 完成」等宽两列走
  `action_button_ui`（文字居中，完成是强调主按钮）；弹窗内表单行距 `GAP_S`，换乘站 / 车次
  输入用 `Sides::shrink_left` 铺满剩余宽，接续等级 chip 走 `chip_button_ui`，时间窗每节
  「时 : 分」按固定宽整块交给 `horizontal_wrapped`，窄屏整节换行不拆散。
  `after` 由 `RouteState::reset_window` 在每次 `refresh_od` 里重开：查今天取现在
  的下一分钟（`next_minute`，窗口只精确到分钟），别的日期取 `0`——窗口是钟点不是绝对
  时刻，查明天时不能因为「现在是晚上」把早班车全滤掉；同时把 `today` 记下来，
  「现在」那颗按钮只在查今天时画。
  **时间控件是小时 / 分钟两个 `DragValue`**（`time_ui`），不是下拉列表：能拖也能点开敲
  数字（键盘输入），两格各自带 `0..=23` / `0..=59` 夹取，`{:02}` 格式化免得「9 时」。
  别改回一长串候选的 `ComboBox`——288 项的下拉在手机上没法用，而且 egui 的 `ComboBox`
  不会滚到选中项。第三方时间选择器也不用（`egui_timepicker` 钉在 egui 0.33 + chrono；
  `alumina-datetime` 虽是 egui 0.38 + jiff，但为一个控件多引一个新 crate 不划算）。
  展开的经停站是点开时查一次 `Db::train_detail` 存进 `RouteState`，不要每帧查库；
  展开后票务明细下方用弱化「经停」开头，**只画站名**（`ui.horizontal_wrapped` + `·` 分隔，
  字号 `FONT_BODY` 比小字大一号），不画到发时刻、不画表头、不作为表格——那两列时刻在
  卡片自己的上下车行里已经有了，一列一列排下来只会把卡片拉长。站名那一颗 `Label` 要
  `wrap_mode(Extend)`：egui 的换行能在汉字中间断，不加就会把末一个站拆成「昆山 / 南」两行；
  空状态与「出发 / 到达」筛选 chips 也只属于表格那一半，别让路线跟着判 `od_results`。
- **卡片上的车次是链接**（`link_cell` + `cards_ui` 返回 `RouteAction::open_train`，`od_route_ui` 交给
  `select_train`，与点结果表同一落点）。`link_cell` 借「下一个自动 id」放宽命中区，调用点
  必须像表格单元格那样独占一个 `ui`——路线卡片里要包一层 `ui.scope`，否则它会跟紧跟的
  段历时抢同一个 id（egui 会画「Second use of widget ID」）。
- **「状态」列默认不显示、不开行整行灰字**：三张结果表的 `auto()` 都不再带 `Status`
  （设置里还能勾回来）；`result_table` 按 `index >= rows.running` 统一给整行文字设
  `theme::meta_color`，各表不要自己判断颜色。灰字是两组之间唯一的分界，别再把它去掉。
- **站站两侧筛选 chips 在触摸屏上折叠**（`od_filter_open`）：`bottom_bar()`（触摸）时默认只画
  一行摘要（「出发：全部」「到达：全部」，有筛选时多一个「清除筛选」），点摘要展开原来的
  两组 chips；「收起」接在 chips 末尾，展开不多占一行。选中后**不自动收起**（这时候在比
  几个站），只在 `refresh_od`（换查询 / 换日期 / 模糊开关）和「清除筛选」时收起。桌面
  （鼠标）不走折叠，保持一行铺开的原样。箭头要用 `▼/▲`：Android 的 NotoSansCJK 没有
  `▾/▴`，会渲染成豆腐块——实际现在按钮不带箭头，别再往摘要里加难找的字形。
- **触摸端筛选弹窗**（`filter_sheet_overlay`）：字头 / 类型 / 车站 chip 统一走
  `chip_button_ui`（`theme::chip_min_width()`：鼠标 28 / 触摸 40，单字母 G/T/K 与双字类型
  按同一列宽对齐、文字居中），弹窗底部「清除筛选」和头部「完成」走 `action_button_ui`
  （整宽清除是禁用态可变的普通按钮，完成是主按钮）。桌面筛选面板仍用同一份 chip 与标签列
  宽度，只是 `item_spacing.x` 更紧；`Button::min_size` 在竖排 `Align::Min` 下会把文字贴到
  左上，不要绕开 `action_button_ui` / `centered_text_atoms` 自己写。
- **候选下拉的键盘按键在画输入框之前处理**（`suggestion_keys`）：egui 的焦点导航在帧首就会
  因 ↑/↓ 挪走焦点，弹窗随之收起；所以要先 `consume_key`，并在弹窗开着时把 TextEdit 的
  `vertical_arrows` 设成 true（`query_input` 里按 popup 状态动态给）。回车在 `query_input`
  里用 `return_key(None)`，由页面决定「跳下一格 / 打开第一条 / 选中候选」。
- **软键盘动作键与普通回车分开**（`ImeAction` / `ImeInput::Action`）：焦点字段变了要
  `ImeBridge::set_action`（站站「出发」给「下一项」，其余给「搜索」）；动作键在手机上当
  「回车」用，但**不能**走「打开第一条」——`enter_or_open` 看到 `ime_action` 只收键盘。
- **触摸屏点输入框是「全选」不是「清空」**（`query_field` + `select_all_text`）：用
  `gained_focus` 判断第一次进入（egui 按下那一帧就给焦点，`clicked()` 要到松手）；
  站站选完出发站会把焦点交给到达框（`focus_query_field`），到达框里已有的字同样全选。
  只填出发站时 `refresh_od` 也会准备候选，`od_ui` 不能因此提前 return（空状态还要画）。
- **车次号一律大写，改写放在 `refresh_train_search` 开头**（`uppercase_in_place`）：egui 没有
  CSS 的 `text-transform` 那一层，只能改文本本身，所以「显示大写」＝「存的就是大写」。光标 / 选区
  在 `TextEditState` 里按字符下标存，改写**必须保持字符数不变**（`ß` → `SS` 这种变长的原样留着）；
  别在画输入框的地方改文本，否则光标会在打字时跳位。落盘与查库因此天然同一个口径。
- **全局快捷键用 `Modifiers::CTRL` / `MAC_CMD`**：物理 Ctrl 在 egui 里是 `ctrl:true,
  command:false`，用 `Modifiers::COMMAND` 匹配不上。
- **切页与 Esc 在 `handle_tab_keys` / `handle_escape` 统一处理**：`←/→` 调 `switch_tab(tab, false)`
  （不抢输入框焦点，便于连续翻页），点击标签页用 `switch_tab(tab, true)`；`Esc` 按
  「表格列清单 → 经由 → 详情」顺序收；没有可关的东西时**不要消费 Esc**，
  这样日期选择这类 egui 原生弹窗才能自己收到 Esc（消费了它们就关不掉）。
- **宽度阈值集中**在 `theme`：`WIDE_MIN_WIDTH`、`STACKED_DETAIL_MAX_WIDTH`、
  `INLINE_DATE_MIN_WIDTH`、`TRAIN_COLUMNS_MIN_WIDTH`、`STATION_COLUMNS_MIN_WIDTH`、
  `OD_COLUMNS_MIN_WIDTH`。新增响应式列时从这里取，不要写字面量。
- **桌面竖屏也是左右两栏**（`body` 里的 `rail` 分支）：左栏放「查询条件 + 当前页筛选 +
  在线开关」，右栏只放结果。左栏画的是 `tab_ui(ui, TabPart::Controls)`，所以四个页面共用
  同一套控件代码；`side_controls` 这个每帧标记告诉 `od_ui` / `od_route_ui`「控件已经画过了」，
  结果列不再重复（`route::CardHeader::None`）。
  - 出现条件：宽 ≥ `WIDE_MIN_WIDTH`、不是触摸页、不是设置页、用户没点「收起左栏」；
    详情栏打开时只要窗口 ≥ `RAIL_WITH_DETAIL_MIN_WIDTH`（左栏最小 + 详情最小 + 结果区最小）
    仍保留左栏，避免右栏弹出时左栏突然消失、控件全跳到结果表上方造成跳动；只有窗口实在
    放不下两块侧栏时才暂时让位，那颗折叠按钮也随之隐藏。
  - 宽度默认 `theme::RAIL_WIDTH_RATIO` clamp 到 `RAIL_MIN_WIDTH..RAIL_MAX_WIDTH`（300–360），
    比横屏控件列窄：桌面顶栏已有标签页与版本，左栏不放入口。边界可拖（官方
    `egui::Panel::left(...).resizable(true)`），范围 `RAIL_MIN_WIDTH..` 动态上限（不超过
    `RAIL_RESIZE_MAX_WIDTH` = 560，并给右侧结果区留至少 `SPLIT_MIN_CONTENT_WIDTH` = 360）；
    右侧详情栏同样用官方 `Panel::right(...).resizable(true)`，max 同时保证左侧留够 360。
  - 左栏 / 详情切换后结果侧变宽变窄，输入框长度随 `available_width` 实时变化
    （上限 `QUERY_INPUT_MAX_WIDTH` = 460，别再用 200 / 240 卡死）。
  - **左栏竖着分区**（`rail_divider` 分隔），不把配置平铺：查询 →
    视图（`视图 表格 路线` 一行，标题与按钮并排）→ 筛选（表格是出发·到达 chips，两组间
    留 `GAP_XS`；路线是出发晚于 + **换乘等待上限** + 排序）→ 在线（`od_rail_online`：
    勾选框与更新时刻 / 查询中 / 失败状态同一行）。灰色分区标题不单独占行，
    也**不再有统计块**（`od_rail_stats` / `route::counts` 已删）：结果区自己写着条数。
    横屏控件列不走这套（高度最紧，仍旧紧凑平铺），用 `rail_on` 区分。
  - 「换乘等待上限」（`RouteState::max_wait_hours`，默认 14 小时，不过夜）是**查询参数**：
    进 `TransferQuery::max_wait`，改了要重查中转，所以走 `params_dirty` →
    `od_route_ui` 清 `od_transfers_ready` 再跑一次；别当成显示筛选。
  - **表格 / 路线切换与在线查询都只在左栏**：`rail_on` 时顶栏不画那颗切换按钮
    （`header` 里判 `!self.rail_on`），表格自己那行也不画在线开关（`side_controls`），
    否则同一件事会出现两次。
  - 顶栏那颗左栏开关折叠/展开左栏（`rail_collapsed`，会话状态、不落盘）；详情栏打开且窗口
    够宽时左栏保留，那颗按钮也照常可用；只有容不下左栏 + 详情时才隐藏。
  - 左栏收起（或详情把左栏挤掉）且结果区可用宽 ≥ `CONTROLS_COLUMNS_MIN_WIDTH` 时，结果区上方不再竖着
    堆控件：站站表格的「出发 / 到达」筛选、排序与在线开关排成三栏（`od_wide_controls_ui`）；
    路线视图的「出发晚于 / 换乘等待上限 / 排序」三组并排（`route::controls_ui`）；车站页的
    筛选与排序 / 计数两栏并排。窄窗和触摸屏仍走原来的单列 / 折叠布局。
  - **和横屏的区别**：横屏（触摸）多一条竖排入口窄栏，控件列底部放版本 + 主题 + 折叠 +
    动作行，排序 chips 在底栏；桌面这些都在顶栏/底栏以外，左栏只有控件与在线开关，
    桌面排序 chips 在结果表 / 卡片上方一行（左栏收起时并进多栏带）。
- **横屏（触摸、高 < 520、宽 ≥ 640）的入口是竖排窄栏**（`landscape_rail`）：站站 / 车次 /
  车站 / 设置竖着排，宽度 `theme::LANDSCAPE_RAIL_WIDTH`（72 点），**不要再把入口横铺成一行**——
  那是 43 点 `bar_height` 加一条分隔线，横屏最紧的正是高度。控件列底部那行的「折叠」只收起
  控件列（`landscape_collapsed`，会话状态、不落盘），窄栏底部这时换成「展开」；折叠时
  站站 / 车次 / 车站的空状态由结果区自己说（`od_results_ui` 里区分「没查过」和「筛选筛空」），
  控件列不再重复画。
  **横屏分支里 `side_controls` 必须先置位**（`body` 里那句 `self.side_controls = landscape || rail;`
  要在横屏 `return` 之前）：那个分支没有再赋值的机会，沿用上一帧会出现结果列重复画一遍
  路线参数（在线开关一路画到三个）。同理，在线开关在触摸屏只留底栏（`od_bar`）那一份，
  路线视图的结果列与横屏控件列都不再画。

## 修改约束

- 优先进行局部、渐进式修改。
- 不重写已经正常工作的功能。
- 不改变 SQL 查询逻辑、日期换算及开行判断。
- 不改变查询结果、详情信息和数据含义。
- 不随意修改数据库结构及数据访问方式。
- 不删除现有功能以简化界面。
- 如确需改变布局或交互，应保证原有能力不丢失。

## 验证要求

每次 UI 修改后：

1. 执行 `cargo fmt`。
2. 执行 `cargo check`。
3. 运行应用，检查实际界面。
4. 截图并检查视觉效果。
5. 重点检查字号、对齐、间距、布局及溢出。
6. 检查宽屏和窄屏下的显示效果。
7. 发现问题后继续修改并重新截图。

不能仅以编译通过作为 UI 修改完成的标准。

需要按坐标点击、读界面树 / 控件矩形、或以代码的固定尺寸改窗口时，不必依赖 Win32 脚本
（远程会话里合成鼠标经常不生效）：跑 `pwsh -File scripts\debug\scenario.ps1` 做确定性
快速验证（自动固定日期 / 钟点 / 全新配置、断言界面树并截图到 `out\agent\`），或自行用
`cargo run -p llt-gui --features inspection` 配合 `inspect_client` / `egui-mcp`，用法见
[`../scripts/debug/README.md`](../scripts/debug/README.md)。
注意点表格**行**要落在单元格的空白处（文字标签会把点击吃掉）。

## 完成标准

- 整体视觉风格统一。
- 字体、字号和字重协调一致。
- 各区域排版整齐、对齐准确。
- 查询结果清晰易读。
- 列车详情信息层次明确。
- 不同窗口尺寸下布局合理。
- 原有功能和交互保持正常。