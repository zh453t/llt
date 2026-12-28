//! egui 界面：车次 / 车站 / 站站三种查询。

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::epaint::MarginF32;
use eframe::egui::{self, Align, Color32, Key, Layout, Modifiers, RichText, Sense, Ui};
use egui_extras::{Column, DatePickerButton, TableBuilder};
use jiff::civil::Date;

use crate::clock;
use crate::columns::ColumnGroup;
use crate::config::Tab;
use crate::online::{OnlineFare, OnlineQueries, OnlineRow};
use crate::route;
use crate::train_online::{State as OnlineTrainState, TrainLookup, is_valid_code};
use crate::{columns, config, fonts, theme};
use lltdb::date::{date_window, date_ymd, from_ymd, weekday_cn, ymd};
use lltdb::extras::{DiningCar, Duty, DutySegment, StationSelection, ViaPoint};
use lltdb::fare::{Fare, FareQuery, yuan};
use lltdb::filter::{
    TrainClass, TrainClassFilter, TrainCodeFilter, TrainCodeRow, TrainLetterFilter, train_letter,
};
use lltdb::transfer::{TransferPlan, TransferQuery};
use lltdb::{Db, OdResult, StationStop, Stop, TrainDetail, TrainRule, TrainSummary};
use lltnet::{FareSlot, OnlineTicket, SeatClass, TicketAvailability, TrainTimetable};

const OD_RESULT_LIMIT: usize = 500;
/// 路线视图里接几次中转：一次（与 12306 同口径）；核心支持更多，见 `lltdb::transfer`。
const OD_TRANSFER_STOPS: usize = 1;
/// 中转候选取多少套：结果按发车时间截，取小了会把下午的车全切掉。
const OD_TRANSFER_LIMIT: usize = 500;
/// 输入/点击停止多久之后才落盘：逐键写盘既浪费，也会把半截输入写进配置。
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// 触摸屏上按住列分隔线多久才开始调整列宽（秒）。
///
/// 手指从行上开始拖动通常是滚动，不能因为擦到列边就把列宽改了；按住这一小会儿
/// 才进入「调整列宽」模式。鼠标没有这个限制。
const RESIZE_LONG_PRESS: f64 = 0.4;
const STATION_SUGGESTIONS: usize = 24;
/// 在线时刻表的列：12306 只给站名 / 到点 / 开点 / 跨天，所以详情里只留这几列。
///
/// 里程、站台、票价在线接口都没有，不摆占位列——原应用那张表把「速度」列写成车型名、
/// 里程写死 `-`（见 `docs/llt-format-reverse-engineering.md` §15），不照抄。
const ONLINE_STOP_COLUMNS: &[columns::StopColumn] = &[
    columns::StopColumn::Station,
    columns::StopColumn::Arrive,
    columns::StopColumn::Depart,
    columns::StopColumn::Dwell,
    columns::StopColumn::Day,
];
/// 在线车次在界面里的假下标：它在本地库里没有 `train_index`。
const ONLINE_TRAIN_INDEX: i64 = -1;

/// 空的开行周期表：没开库时开行计划拿它顶着（与「区间内天天开行」同义）。
static EMPTY_RULES: std::sync::LazyLock<std::collections::HashMap<i64, TrainRule>> =
    std::sync::LazyLock::new(std::collections::HashMap::new);
/// 表格滚动条的宽度（[`scrollable_table`] 里写进 `bar_width` 的那个值）。
const TABLE_SCROLL_BAR: f32 = 8.0;
/// 站站票价缓存：`(train_index, 上车站, 下车站) -> 票价`。
type FareCache = std::collections::HashMap<(i64, i64, i64), Option<Fare>>;
/// 宽屏布局（右侧详情栏、自动聚焦输入框）的最小窗口宽度。
use theme::WIDE_MIN_WIDTH;

/// 详情栏打开时左栏是否能继续保留：窗口要同时放下左栏、详情与结果区，
/// 否则两块侧栏会把结果表挤到不可用。
fn rail_with_detail_fits(width: f32) -> bool {
    width >= theme::RAIL_WITH_DETAIL_MIN_WIDTH
}
/// 读系统栏缩进的最小间隔：软键盘、导航栏、旋转屏幕都会改它，但不必逐帧过 JNI。
const INSET_PROBE_INTERVAL: Duration = Duration::from_millis(150);

// 系统栏缩进用 `egui::epaint::MarginF32`（4 个 f32），**不要**用 `egui::Margin`：
// 后者字段是 `i8`，手机上软键盘能有 350 多点高，换算时会被截断到 127，
// 底栏就停在键盘后面不动。`MarginF32` 还自带 `Rect - MarginF32` 与 `sum()`。

/// 标签页的文案与焦点规则。可写入配置的那份定义在 [`config::Tab`]（带 serde + 默认值）。
impl Tab {
    fn label(self) -> &'static str {
        match self {
            Tab::Od => "站站",
            Tab::Train => "车次",
            Tab::Station => "车站",
            Tab::Data => "设置",
        }
    }
}

/// 详情里点出去的去处。
#[derive(Clone, PartialEq, Eq)]
enum DetailLink {
    /// 停站表里的车站：切到「按车站查询」，只看这一站。
    Station(String),
    /// 交路里的另一个车次（段首车次号）：就地换详情。
    Train(String),
    /// 详情标题旁的「← G105」：回到上一个看过的车次。
    PreviousTrain(i64),
}

/// 从详情跳到车站页之前的现场：够一键回到「原来那一页、那一趟车」。
struct ReturnPoint {
    tab: Tab,
    station_query: String,
    station_fuzzy: bool,
    /// 跳走时正在看的车次（重新打开的详情）。
    train_index: i64,
    /// 给按钮用的文案：上一个车站名（原来不在车站页时是上一页的名字）。
    label: String,
}

/// 交路里以 `0` 开头的是回送 / 空送车，`DJ` 是检测车，都没有独立时刻表可查。
fn jumpable_train_code(code: &str) -> bool {
    let code = code.trim();
    !code.is_empty() && !code.starts_with('0') && !code.to_ascii_uppercase().starts_with("DJ")
}

/// 需要自动接管的输入框：切标签页 / 启动 / 清空后把焦点还给它。
#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusField {
    Train,
    Station,
    OdFrom,
    OdTo,
}

/// 三个查询页各自的查询日期。
///
/// 分开存：站站常用「今天」，车次可能在看某天的具体车，车站可能翻到周末，
/// 一个全局日期会让三个页面互相打架。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Dates {
    od: Date,
    train: Date,
    station: Date,
}

impl Dates {
    fn get(&self, tab: Tab) -> Date {
        match tab {
            Tab::Train => self.train,
            Tab::Station => self.station,
            _ => self.od,
        }
    }
}

/// 启动时确定各查询页的日期。
///
/// 配置里存的是上次退出时选的日期：早于今天的一律改为今天，今天与未来日期保留。
/// 调整后的日期会在第一帧由 `LltApp::persist` 照常写回配置。
fn startup_date(saved: Option<Date>) -> Date {
    let today = clock::today();
    let Some(date) = saved else { return today };
    if date < today { today } else { date }
}

/// 一个查询页要画哪一半。
///
/// 竖屏是「控件在上、结果在下」的一整页；横屏把两半拆到左右两栏
/// （左栏控件、右栏结果），表格才能拿到完整高度。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabPart {
    /// 竖屏：控件 + 结果上下排（原有行为）。
    Stacked,
    /// 横屏左栏：只画控件。
    Controls,
    /// 横屏右栏：只画结果。
    Results,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OdField {
    From,
    To,
}

/// 站站页的两个视图：直达车次表格（默认）与「路线」。
///
/// 两者的查询条件完全相同（`od_from` / `od_to` / `dates.od`），区别只在结果区画什么：
/// 表格画 `OdResult` 直达车次，路线将来画按经由 / 换乘排出来的走法。
/// 会话状态，不落盘（和 `od_sort` / `od_filter_open` 一样）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum OdView {
    /// 直达车次表格（原有行为）。
    Table,
    /// 路线视图（直达 + 中转的行程卡片），见 [`LltApp::od_route_ui`]。
    Route,
}

impl OdView {
    /// 点一下会切到的视图。
    fn switched(self) -> Self {
        match self {
            OdView::Table => OdView::Route,
            OdView::Route => OdView::Table,
        }
    }

    /// 顶栏按钮上的文案：写的是「点它去哪个视图」，和深浅色按钮同一习惯。
    fn next_label(self) -> &'static str {
        match self {
            OdView::Table => "路线",
            OdView::Route => "表格",
        }
    }
}

/// 站站查询解析出来的站集合与日期。
///
/// 中转候选不跟着每次输入就跑（建图 + 一次中转查询是几十毫秒），切到路线视图时
/// 按这份计划现查一次，见 [`LltApp::refresh_od_transfers`]。
#[derive(Clone)]
struct OdPlanQuery {
    from: Vec<i64>,
    to: Vec<i64>,
    date: Date,
}

/// 同城查询/车站筛选里的一个车站。
#[derive(Clone)]
struct StationOption {
    index: i64,
    name: String,
}

/// 当前结果里实际出现过的车次等级与字头，用来生成筛选项。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FilterChoices {
    classes: Vec<TrainClass>,
    letters: Vec<char>,
}

impl FilterChoices {
    /// 是否有值得展示的车次筛选（某一维至少有两种选择）。
    fn has_choices(&self) -> bool {
        self.classes.len() > 1 || self.letters.len() > 1
    }
}

/// 一次刷新后站站出发 / 到达车站的可用集合（用于禁用另一侧不可达的 chip）。
struct OdFilterAvailability {
    from: BTreeSet<String>,
    to: BTreeSet<String>,
    /// 本轮是否清掉了不兼容的车站选择。
    changed: bool,
}

/// 按结果行里实际出现的车次等级与字头汇总筛选项。
fn filter_choices<'a, T: TrainCodeRow + 'a>(
    rows: impl IntoIterator<Item = &'a T>,
) -> FilterChoices {
    let mut present_classes = [false; 3];
    let mut letters = BTreeSet::new();
    for row in rows {
        if let Some(class) = row.train_class() {
            let slot = match class {
                TrainClass::HighSpeed => 0,
                TrainClass::Regular => 1,
                TrainClass::Suburban => 2,
            };
            present_classes[slot] = true;
        }
        if let Some(letter) = train_letter(row.display_code()) {
            letters.insert(letter);
        }
    }
    let classes = TrainClass::ALL
        .into_iter()
        .filter(|class| {
            let slot = match class {
                TrainClass::HighSpeed => 0,
                TrainClass::Regular => 1,
                TrainClass::Suburban => 2,
            };
            present_classes[slot]
        })
        .collect();
    FilterChoices {
        classes,
        letters: letters.into_iter().collect(),
    }
}

/// 筛选区块的标题行：左边「筛选」，有激活条件时右侧给「清除筛选」。
fn filter_header_ui(ui: &mut Ui, active: bool) -> bool {
    let mut clear = false;
    ui.horizontal(|ui| {
        ui.label(meta("筛选").weak());
        if active {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(meta("清除筛选"))).clicked() {
                    clear = true;
                }
            });
        }
    });
    clear
}

/// 车次等级 chips（可多选；未选任何等级 = 全部）。
fn filter_class_chips_ui(
    ui: &mut Ui,
    filter: &mut TrainClassFilter,
    classes: &[TrainClass],
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(meta("类型").weak());
        if ui
            .selectable_label(
                !filter.is_active(),
                RichText::new("全部").size(theme::FONT_META),
            )
            .on_hover_text("不限车次类型")
            .clicked()
        {
            filter.clear();
            changed = true;
        }
        for class in classes {
            let active = filter.contains(*class);
            let prefixes = class
                .prefixes()
                .iter()
                .map(char::to_string)
                .collect::<Vec<_>>()
                .join(" / ");
            let response = ui
                .add(egui::Button::selectable(
                    active,
                    RichText::new(class.label()).size(theme::FONT_META),
                ))
                .on_hover_text(format!("只看{}车次（{prefixes}）", class.label()));
            if response.clicked() {
                // 从「全部」点某个等级时直接只选它；已经选了等级再点是多选切换。
                if !filter.is_active() {
                    filter.select(*class, true);
                } else {
                    filter.toggle(*class);
                }
                changed = true;
            }
        }
    });
    changed
}

/// 单字头 chips（单选；点已选中的字头退回「全部」）。
fn filter_letter_chips_ui(ui: &mut Ui, filter: &mut TrainLetterFilter, letters: &[char]) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(meta("字头").weak());
        if ui
            .selectable_label(
                !filter.is_active(),
                RichText::new("全部").size(theme::FONT_META),
            )
            .on_hover_text("不限车次字头")
            .clicked()
        {
            filter.clear();
            changed = true;
        }
        for letter in letters {
            let active = filter.letter() == Some(*letter);
            if ui
                .selectable_label(
                    active,
                    RichText::new(letter.to_string()).size(theme::FONT_META),
                )
                .on_hover_text(format!("只看 {letter} 字头车次"))
                .clicked()
            {
                if active {
                    filter.clear();
                } else {
                    filter.select(Some(*letter));
                }
                changed = true;
            }
        }
    });
    changed
}

/// 画车次筛选行（只在某一维至少有两种选择时出现）。
fn code_filter_rows_ui(ui: &mut Ui, filter: &mut TrainCodeFilter, choices: &FilterChoices) -> bool {
    let mut changed = false;
    if choices.classes.len() > 1 {
        changed |= filter_class_chips_ui(ui, &mut filter.classes, &choices.classes);
    }
    if choices.letters.len() > 1 {
        if choices.classes.len() > 1 {
            ui.add_space(theme::GAP_XS);
        }
        changed |= filter_letter_chips_ui(ui, &mut filter.letter, &choices.letters);
    }
    changed
}

/// 车次详情里的附加数据（交路 / 经由 / 餐车）。
///
/// 某趟车没有某一类数据时字段为空数组，详情面板相应隐藏那一块，不占额外空间。
#[derive(Default)]
struct TrainExtras {
    duties: Vec<Duty>,
    via: Vec<ViaPoint>,
    dining: Vec<DiningCar>,
    /// 交路明细：`(交路 id, 段序号)` → 该段车次当天首末站的时刻。查不到就没有这个键。
    ///
    /// 选中车次时一次查完（`duty_runs`），界面每帧只查表——展开交路不能逐帧翻库。
    runs: HashMap<(i64, i64), DutyRun>,
}

/// 交路里一段车次的首末站与时刻，展开「交路明细」时逐行显示。
#[derive(Clone, Debug)]
struct DutyRun {
    from: String,
    /// 首站发车时刻（`hh:mm`，数据里就是这个写法）。
    from_time: String,
    to: String,
    /// 末站到达时刻。
    to_time: String,
}

impl TrainExtras {
    /// 只保留查询日期有效的记录；当天没有有效记录时退回全部，避免整块消失。
    fn for_date(&self, date: i64) -> (Vec<&Duty>, Vec<&DiningCar>, bool) {
        let duties: Vec<&Duty> = self
            .duties
            .iter()
            .filter(|duty| duty.runs_on(date))
            .collect();
        let dining: Vec<&DiningCar> = self.dining.iter().filter(|car| car.runs_on(date)).collect();
        let matched = !duties.is_empty() || !dining.is_empty();
        if matched {
            (duties, dining, true)
        } else {
            (
                self.duties.iter().collect(),
                self.dining.iter().collect(),
                false,
            )
        }
    }
}

pub struct LltApp {
    db: Option<Db>,
    /// 后台正在替换库文件：连接已被主动放开（Windows 上不释放句柄就改不了名），
    /// 但界面不能因此掉进「还没有时刻表数据」页。
    db_suspended: bool,
    db_path: PathBuf,
    db_error: Option<String>,
    /// 数据库里记录的数据包版本（`20261108`），供标题栏显示数据日期。
    data_version: Option<i64>,
    /// 开行周期表：`rule_index -> (period, mask)`，打开数据库时一次读全。
    /// 详情里开行计划日历正在看的月份（`yyyymm`），换车次时按查询日期重置。
    plan_month: i64,

    tab: Tab,
    /// 深浅色偏好（`ThemeChoice`），改了就落盘。
    theme: config::ThemeChoice,
    /// 界面缩放（1.0 = 100%）：字号、按钮、间距一起放大。
    ui_scale: f32,
    /// 表格行高百分比（90–180），和 `ui_scale` 相乘：行高 = 基准 × 百分比 × 缩放。
    row_percent: u16,
    /// 刚调用过 `set_zoom_factor`、等 egui 在帧末生效的目标值。
    pending_zoom: Option<f32>,
    /// 三个查询页各自的查询日期（互不影响，各自落盘）。
    dates: Dates,

    train_query: String,
    train_results: Vec<TrainSummary>,
    /// 车次输入停下来且格式合规时，向 12306 查这趟车的在线时刻表（见 `train_online`）。
    train_online: TrainLookup,
    /// 站站补录行 / 「← 上一个车次」点开的在线详情：单独一个查询器，不和车次页那个抢
    /// （车次页在自己那一帧按输入框 `sync`，两边共用一份状态会互相作废、来回发请求）。
    detail_lookup: TrainLookup,

    station_query: String,
    /// 模糊搜索：把输入解析成同城组，匹配组内所有车站。
    station_fuzzy: bool,
    /// 自定义列：`None` = 按窗口宽度自动（默认）。
    od_columns: Option<Vec<columns::OdColumn>>,
    train_columns: Option<Vec<columns::TrainColumn>>,
    station_columns: Option<Vec<columns::StationColumn>>,
    stop_columns: Option<Vec<columns::StopColumn>>,
    /// 设置页「表格列」展开的是哪张表（`None` = 都收起）。
    station_suggestions: Vec<String>,
    /// 当前同城组的全部车站，供车站筛选。
    station_options: Vec<StationOption>,
    /// 车站筛选里勾选的车站下标。
    station_selected: BTreeSet<i64>,
    /// 车站页的车次等级 / 单字头筛选。
    station_filter_code: TrainCodeFilter,
    /// 车站时刻表里实际出现过的等级 / 字头（加载 / 重载时缓存）。
    station_filter_choices: FilterChoices,
    station_board_for: Option<String>,
    station_board: Vec<StationStop>,

    od_from: String,
    od_to: String,
    /// 模糊搜索：出发/到达都按同城组匹配。
    od_fuzzy: bool,
    /// 站站是否查 12306 在线实时票价 / 余票；打开后不再使用本地票价表。
    online_enabled: bool,
    /// 桌面竖屏的左栏是否被用户收起（会话状态，不落盘）。
    rail_collapsed: bool,
    /// 本帧查询控件画在侧栏（桌面左栏 / 横屏控件列）里：结果列不再重复画。
    ///
    /// 由 [`LltApp::body`] 每帧算一次，`od_ui` / `od_route_ui` 读它决定哪些控件归自己画。
    side_controls: bool,
    /// 本帧画的是**桌面左栏**（不是横屏控件列）：左栏要竖着分区摆，横屏那边高度最紧，
    /// 仍旧紧凑平铺。
    rail_on: bool,
    /// 当前查询选中的车次等级 / 单字头筛选（站站 / 车次 / 车站各一份）。
    train_filter_code: TrainCodeFilter,
    /// 车次页结果里实际出现过的等级 / 字头（数据变化时缓存，避免逐帧扫描）。
    train_filter_choices: FilterChoices,
    /// 结果表按实际出发站/到达站筛选。
    od_filter_from: Option<String>,
    od_filter_to: Option<String>,
    /// 站站表另外按车次等级 / 单字头筛选。
    od_filter_code: TrainCodeFilter,
    /// 站站结果缓存的筛选项：车次条件、出发站集合、到达站集合（结果变化时更新）。
    od_filter_choices: FilterChoices,
    od_from_options: BTreeSet<String>,
    od_to_options: BTreeSet<String>,
    /// 触摸端站站表格上方的车站快捷筛选是否展开（会话状态）。
    od_filter_open: bool,
    /// 触摸端底部「筛选」弹层是否打开（只在当前页生效）。
    filter_sheet_open: bool,
    /// 站站页下半部分画哪个视图（表格 / 路线），由顶栏那颗按钮切换。
    od_view: OdView,
    od_last: OdField,
    od_missing: Option<OdField>,
    od_suggestions: Vec<String>,
    od_results: Vec<OdResult>,
    /// 这次查询解析出的站集合与日期：路线视图按需再查中转时用。
    od_plan_query: Option<OdPlanQuery>,
    /// 中转方案（`lltdb` 的结果，还没摊成 [`route::Route`]）。
    od_transfers: Vec<TransferPlan>,
    /// 中转方案是否已与当前查询同步：切到路线视图时才现查，表格视图不查。
    od_transfers_ready: bool,
    /// 路线卡片要显示的段票价（车次 + 站对 → 最低席别价，角）。
    ///
    /// 卡片逐帧画，票价在这里一次算好，视图只查表。
    od_fares: route::FareTable,
    /// 路线视图的界面状态（哪几段展开了、展开的段的经停站）。
    route_state: route::RouteState,
    /// 当前查询选中的实际出发站 / 到达站名；本地一条直达都没有时，用它们
    /// 直接向 12306 查在线车次。
    od_from_stations: Vec<String>,
    od_to_stations: Vec<String>,
    od_truncated: bool,
    od_message: Option<String>,

    selected: Option<i64>,
    /// 站站票价缓存：只有结果表里显示到票价时才算，避免每次重查。
    fare_cache: FareCache,
    /// 站站在线查询：实时票价 + 余票，后台查询 + 内存缓存。
    online: OnlineQueries,
    /// 站站结果的排序（会话内有效；新一次查询沿用同一选择）。
    od_sort: SortState,
    /// 车站结果的排序。
    station_sort: SortState,
    /// 结果表的键盘光标：上下键 / Home / End / PageUp / PageDown / 点行都会动它，
    /// `Enter` 打开它指向的车次。和 `selected`（已打开详情的那一趟）分开。
    table_cursor: TableCursor,
    /// 当前详情是不是 12306 的在线时刻表（本地库没这趟车时）。
    ///
    /// 在线详情走同一套 `detail_ui`（抬头 + 停站表 + 杂项），差别只在：停站表去掉
    /// 里程 / 均速（累计与区间）几列、没有经由 / 交路 / 开行计划，抬头写明「在线」。
    detail_online: bool,
    /// 上一次打开的在线详情：「← 上一个车次」回到它时，12306 的那份结果可能已经被
    /// 取消（本地一命中就 `cancel`），所以留一份现成的。
    online_detail_cache: Option<TrainDetail>,
    /// 正在等 12306 时刻表的在线详情：车次号 + 查询日期。
    ///
    /// 打开在线详情时如果手上还没有这趟车（站站补录行点进来），先落到这一档画
    /// 「正在查询」，`resolve_detail_pending` 拿到结果才换成 `detail`。
    detail_pending: Option<(String, Date)>,
    detail: Option<TrainDetail>,
    extras: TrainExtras,
    /// 经由列表是否只看车站（记住用户选择，切换车次时不重置）。
    via_stations_only: bool,
    /// 横屏（矮而宽）时左栏是否折叠成一条竖排标签窄栏。
    ///
    /// 折叠后左栏只剩四个入口 + 「展开」，控件、动作行、版本 / 主题全部收起，
    /// 宽度还给结果表。只在本次会话里有效，不落盘（和 `via_side_open` 一样）。
    landscape_collapsed: bool,
    /// 经由独立页面是否打开：触屏上和车次详情一样是整页（替换详情，由 `body` 画），
    /// 桌面窄窗或宽屏分栏放不下时用弹窗显示。
    via_page_open: bool,
    /// 桌面经由弹窗打开时的窗口尺寸；尺寸变化时关掉弹窗，避免停在旧位置。
    /// 触屏整页不受此限：转屏直接按新尺寸重排。
    via_page_size: Option<egui::Vec2>,
    /// 宽屏经由分栏是否打开（点详情入口条上的「经由」分出的右侧块，
    /// 同点车次分出详情栏）。换车次即收起；窗口窄得分不出地方时触屏转整页、桌面转弹窗。
    via_side_open: bool,
    /// 下一次绘制时要抢焦点的输入框；宽屏生效，用完即清。
    focus_request: Option<FocusField>,
    /// 从详情跳去车站页之前的现场，用来一键回到原处。
    return_point: Option<ReturnPoint>,
    /// 这一帧画不画顶栏（触摸屏横屏与整页详情都不画）：决定「← 上一处」
    /// 是挂在顶栏里还是内容区顶上。
    header_visible: bool,
    /// 上一个看过的车次（索引、车次号），详情标题旁显示「← G105」。
    train_back: Option<(i64, String)>,
    error: Option<String>,
    window_fitted: bool,
    /// 平台差异：安全区、输入法、指针类型、数据目录。
    platform: crate::Platform,
    /// 「数据」页的状态（当前库、线上版本、后台任务、备份列表）。
    data: crate::data::DataPage,
    /// 用户已经「忽略」掉的那句「发现新数据」（存线上版本号）：同一个版本只提一次，
    /// 线上再出新版本时重新提示。只在本次会话里有效，不落盘。
    dismissed_update: Option<String>,
    /// 启动时是否自动检查数据更新（落盘在 `data.check_on_startup`，缺省开）。
    check_updates_on_startup: bool,
    /// 上一帧拿着键盘焦点的控件（而不是「有没有焦点」）：从出发框跳到到达框时
    /// 焦点一直是 `Some`，但输入法连接需要重挂一次。
    ime_focus: Option<egui::Id>,
    /// 这一帧的软键盘动作键（下一项 / 搜索）。只在 `pump_ime` 里写，下一帧开头清空：
    /// 动作键不能像普通回车那样顺手打开第一条详情。
    ime_action: Option<crate::ImeAction>,
    /// 上一帧的可用尺寸（逻辑点），用来发现横竖屏/分屏变化。
    last_screen: egui::Vec2,
    /// 点击输入框后还要补几次「弹键盘」：egui 每次点击都会 interrupt_ime，
    /// egui-winit 随之 set_ime_allowed(false)+(true)，Android 上先收后弹，
    /// 而「弹」会被系统忽略（焦点在我们的桥 View 上），所以要自己补一次。
    ime_reshow: u8,
    /// 上一次读到的缩进。
    safe_area: crate::ScreenInsets,
    /// 上一次询问缩进的时间，用作最小间隔。
    inset_probe_at: Option<Instant>,
    /// 上一次报给平台的「系统栏图标是否要深色」（浅色主题）；`None` = 还没报过。
    bars_light: Option<bool>,
    /// 上一次从平台读到的系统深浅色（Android 才用得上）；`None` = 还没读过。
    ///
    /// 只在平台提供了 [`crate::SystemTheme`] 时才填：桌面由 winit 每帧报进
    /// `RawInput::system_theme`，这边不插手。
    system_dark: Option<bool>,
    /// 上一次从界面状态里读出来的列宽（落盘快照用；`on_exit` 拿不到 `ctx`）。
    column_widths: config::ColumnWidths,
    /// 详情页的身份：每打开一次车次就加一。
    ///
    /// 详情里的滚动区、停站表都把它拼进 `id_salt`，于是换车次就是一份全新的滚动状态——
    /// 新打开的车次从页首开始，不会继承上一趟车翻到的位置。
    detail_gen: u64,

    /// 配置文件路径：默认紧挨可执行文件，见 [`config::resolve`]。
    config_path: PathBuf,
    /// 在线票价的盘上缓存：与配置同级，启动时读一次、查询过程中节流写回。
    fares_path: PathBuf,
    /// 上一次交给写盘的状态；与当前状态不同就会触发一次去抖保存。
    persisted: config::Settings,
    /// 第一次发现改动的时间，用于 [`SAVE_DEBOUNCE`] 去抖。
    dirty_since: Option<Instant>,
    /// 已经提示过保存失败：同一条错误只打扰一次，写成功后再复位。
    save_failed: bool,
}

impl LltApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db_path: PathBuf,
        config_path: PathBuf,
        platform: crate::Platform,
    ) -> Self {
        fonts::install(&cc.egui_ctx, &platform.font_dirs);
        theme::install(&cc.egui_ctx, platform.pointer);
        // 输入法上屏发生在别的线程：先把界面句柄交给它，它才催得动帧。
        if let Some(ime) = &platform.ime {
            ime.attach_context(&cc.egui_ctx);
        }
        // 系统切深浅色也一样：不催一帧，界面空闲时不会去问新的值。
        if let Some(system_theme) = &platform.system_theme {
            system_theme.attach_context(&cc.egui_ctx);
        }

        // 配置读取失败只降级，不阻断启动：返回默认值 + 一句提示。
        let (settings, config_warning) = config::load(&config_path);
        // 在线票价的盘上缓存（`llt-fares.json`）就放在配置旁边；读不到只是没有旧价可用。
        let fares_path = config_path.with_file_name("llt-fares.json");
        // 上次选的深浅色（默认跟随系统）。
        cc.egui_ctx.set_theme(settings.ui.theme.preference());
        // 界面缩放：字号与控件尺寸一起缩放（Ctrl +/-/0 也是同一套）。
        let ui_scale = settings.appearance.scale();
        cc.egui_ctx.set_zoom_factor(ui_scale);
        // 表格行高：只动行距，字号与控件不跟（缩放已经在上面乘进 egui 了）。
        let row_percent = settings.appearance.row_percent();
        theme::set_row_percent(row_percent);
        let data_page = crate::data::DataPage::new(platform.dirs.clone(), platform.files.clone());
        let mut app = Self {
            db: None,
            db_suspended: false,
            data: data_page,
            dismissed_update: None,
            check_updates_on_startup: settings.data.check_on_startup,
            db_path,
            db_error: None,
            data_version: None,
            // 上次停留的标签页；第一次启动是第一位（站站）。
            tab: settings.ui.tab,
            theme: settings.ui.theme,
            ui_scale,
            row_percent,
            pending_zoom: Some(ui_scale),
            dates: Dates {
                od: startup_date(settings.od.date),
                train: startup_date(settings.train.date),
                station: startup_date(settings.station.date),
            },
            train_query: settings.train.query.clone(),
            train_results: Vec::new(),
            train_online: TrainLookup::default(),
            detail_lookup: TrainLookup::default(),
            station_query: settings.station.query.clone(),
            station_fuzzy: settings.station.fuzzy,
            od_columns: settings
                .columns
                .od
                .as_deref()
                .map(|keys| columns::parse(keys, columns::OdColumn::from_key))
                .filter(|picked| !picked.is_empty()),
            train_columns: settings
                .columns
                .train
                .as_deref()
                .map(|keys| columns::parse(keys, columns::TrainColumn::from_key))
                .filter(|picked| !picked.is_empty()),
            station_columns: settings
                .columns
                .station
                .as_deref()
                .map(|keys| columns::parse(keys, columns::StationColumn::from_key))
                .filter(|picked| !picked.is_empty()),
            stop_columns: settings
                .columns
                .stops
                .as_deref()
                .map(restore_stop_columns)
                .filter(|picked| !picked.is_empty()),
            station_suggestions: Vec::new(),
            station_options: Vec::new(),
            station_selected: BTreeSet::new(),
            station_filter_code: TrainCodeFilter::new(),
            station_filter_choices: FilterChoices::default(),
            station_board_for: None,
            station_board: Vec::new(),
            od_from: settings.od.from.clone(),
            od_to: settings.od.to.clone(),
            od_fuzzy: settings.od.fuzzy,
            online_enabled: settings.od.online,
            rail_collapsed: false,
            side_controls: false,
            rail_on: false,
            train_filter_code: TrainCodeFilter::new(),
            train_filter_choices: FilterChoices::default(),
            od_filter_from: None,
            od_filter_to: None,
            od_filter_code: TrainCodeFilter::new(),
            od_filter_choices: FilterChoices::default(),
            od_from_options: BTreeSet::new(),
            od_to_options: BTreeSet::new(),
            od_filter_open: false,
            filter_sheet_open: false,
            od_view: OdView::Table,
            od_last: OdField::From,
            od_missing: None,
            od_suggestions: Vec::new(),
            od_results: Vec::new(),
            od_plan_query: None,
            od_transfers: Vec::new(),
            od_transfers_ready: false,
            od_fares: route::FareTable::new(),
            route_state: route::RouteState::default(),
            od_from_stations: Vec::new(),
            od_to_stations: Vec::new(),
            od_truncated: false,
            od_message: None,
            selected: None,
            table_cursor: TableCursor::default(),
            detail_online: false,
            online_detail_cache: None,
            detail_pending: None,
            fare_cache: FareCache::default(),
            online: OnlineQueries::default(),
            od_sort: SortState::default(),
            station_sort: SortState::default(),
            detail: None,
            extras: TrainExtras::default(),
            via_stations_only: settings.detail.via_stations_only,
            landscape_collapsed: false,
            via_page_open: false,
            via_page_size: None,
            via_side_open: false,
            // 恢复到上次停留的标签页；焦点在构造完再按当前页决定（见下）。
            focus_request: None,
            return_point: None,
            header_visible: false,
            train_back: None,
            error: None,
            window_fitted: false,
            plan_month: 0,
            platform,
            safe_area: crate::ScreenInsets::default(),
            inset_probe_at: None,
            column_widths: settings.columns.widths.clone(),
            detail_gen: 0,
            bars_light: None,
            system_dark: None,
            fares_path,
            config_path,
            persisted: settings,
            dirty_since: None,
            save_failed: false,
            ime_focus: None,
            ime_action: None,
            last_screen: egui::Vec2::ZERO,
            ime_reshow: 0,
        };
        // 列宽记忆：把配置里记住的列宽塞回界面状态（绘制时按它排），
        // 同时记住「按哪套布局存的」——窗口尺寸变了就不再硬套。
        seed_column_widths(&cc.egui_ctx, &app.persisted.columns.widths);
        // 打开就能打字：焦点落在恢复出来的那一页的输入框。
        app.focus_request = Some(app.focus_field(app.tab));
        app.open_db();
        app.online.load_fares(&app.fares_path, clock::today());
        // 启动时静默查一次线上数据版本（后台线程，不在首帧里联网）：
        // 有更新的数据会在顶栏下面提示一句，用户不必自己去「设置」里点「检查更新」。
        // 场景脚本用 LLT_OFFLINE=1 关掉，截图才不会被线上版本变化影响。
        if std::env::var_os("LLT_OFFLINE").is_none() && app.check_updates_on_startup {
            app.data.check_on_startup(&cc.egui_ctx);
        }
        // 提示放在 open_db 之后：恢复查询会先清空 `error`。
        if let Some(warning) = config_warning {
            app.error = Some(warning);
        }
        app
    }

    /// 车次页某趟车在 `date` 那天的开行状态。
    ///
    /// 车次页的查询日期就是**始发日**，与站站 / 车站的「站点日」不同；那两页的
    /// 状态由 lltdb 在查询时算好写进每行（`OdResult::state` / `StationStop::state`）。
    fn train_state(&self, train: &TrainSummary, date: i64) -> lltdb::date::RunState {
        match &self.db {
            Some(db) => db.run_state(train, date),
            // 没库时不该有结果行；真走到这里当「开行」，免得把整表染灰。
            None => lltdb::date::RunState::Running,
        }
    }

    fn open_db(&mut self) {
        self.db = None;
        self.fare_cache.clear();
        self.online.reset();
        self.train_online.reset();
        self.detail_lookup.reset();
        self.db_suspended = false;
        self.data_version = None;
        self.db_error = None;

        // 先读一遍本地状态（「数据」页用的就是这一份）：结构过旧的库 `Db::open` 也放得进来
        // ——它只看三张主表在不在，之后每条查询都在界面上怼 `no such column: …`。认出来就不
        // 开库，界面落到恢复页（下载并重建 / 导入备份），而不是把一串 SQL 错怼给用户。
        self.data.refresh(&self.db_path);
        if self.data.local_problem().is_some() {
            return;
        }

        match Db::open(&self.db_path) {
            Ok(db) => {
                self.data_version = db.data_version();
                self.db = Some(db);
                // 配置里恢复出来的查询词要立刻查一次，否则页面上只有输入、没有结果。
                // `open_db` 也是错误页「重试」的入口，所以恢复逻辑放在这里而非 new()。
                self.refresh_restored_queries();
                self.demo_preselect();
            }
            Err(err) => self.db_error = Some(err),
        }
    }

    /// 调试用：`LLT_DEMO_TRAIN=G531` 时启动直接查这趟车并打开详情。
    ///
    /// 截图验证详情页（尤其开行计划日历）时省掉「点行」这一步——自动化点击
    /// 在不同窗口尺寸下很容易打偏，而这里走的是同一条 `select_train` 路径。
    fn demo_preselect(&mut self) {
        let Ok(code) = std::env::var("LLT_DEMO_TRAIN") else {
            return;
        };
        if code.trim().is_empty() || self.db.is_none() {
            return;
        }
        self.tab = Tab::Train;
        self.train_query = code;
        self.refresh_train_search();
        if let Some(first) = self.train_results.first().map(|train| train.index) {
            self.select_train(first);
        }
    }

    /// 把配置文件恢复的查询词跑一遍；空查询跳过，重试成功后会再走一次。
    fn refresh_restored_queries(&mut self) {
        if !self.train_query.trim().is_empty() {
            self.refresh_train_search();
        }
        if !self.station_query.trim().is_empty() {
            self.refresh_station();
        }
        // 只填了出发站时 `refresh_od` 也会把出发站候选准备好（还没进到查询）。
        if !self.od_from.trim().is_empty() {
            self.refresh_od();
        }
    }

    // ------------------------------------------------------------ 输入法

    /// 把平台输入法这一帧的上屏事件塞进 egui。
    ///
    /// 必须赶在所有控件之前：`TextEdit` 是在自己的 `show` 里读 `input.events` 的，
    /// 事件晚一步推进去，这一帧就打不出来。桌面没有这个通道（`ime` 为 `None`），
    /// 走 egui-winit 的 `WindowEvent::Ime`。
    fn pump_ime(&mut self, ctx: &egui::Context) {
        let Some(ime) = self.platform.ime.clone() else {
            return;
        };
        let mut dismissed = false;
        let events: Vec<egui::Event> = ime
            .drain()
            .into_iter()
            .filter_map(|input| match input {
                crate::ImeInput::Commit(text) => {
                    Some(egui::Event::Ime(egui::ImeEvent::Commit(text)))
                }
                crate::ImeInput::Preedit(text) => Some(egui::Event::Ime(egui::ImeEvent::Preedit {
                    text,
                    active_range_chars: None,
                })),
                crate::ImeInput::Delete { before, after } => {
                    Some(egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
                        before_chars: before,
                        after_chars: after,
                    }))
                }
                crate::ImeInput::Enter => Some(enter_key()),
                // 软键盘的动作键：先按回车走一遍（候选列表开着时选中它），
                // 再让页面按 `ime_action` 决定是跳下一格还是只收键盘。
                crate::ImeInput::Action(action) => {
                    if ctx.text_edit_focused() {
                        self.ime_action = Some(action);
                        Some(enter_key())
                    } else {
                        None
                    }
                }
                // 用户自己把键盘收了（返回键 / 键盘上的「收起」）。系统不会告诉 egui，
                // 输入框会一直保持焦点、光标还在闪，之后再点一下界面又把键盘弹回来。
                // 这里替它放手：焦点一没，下面那段「补两次 show」也就不会触发。
                crate::ImeInput::Hidden => {
                    dismissed = true;
                    None
                }
            })
            .collect();
        if dismissed {
            // `stop_text_input` 只放开焦点，不动输入框里的文字。
            ctx.memory_mut(|memory| memory.stop_text_input());
            self.ime_reshow = 0;
        }
        let typed = !events.is_empty();
        if typed {
            ctx.input_mut(|input| input.events.extend(events));
        }
        // 焦点变化时过一次 JNI：Android 靠它把输入法连接挂到自己的 View 上、并弹键盘。
        //
        // 三件事都会让 egui 调 `Memory::request_focus` → `interrupt_ime`，
        // egui-winit 收到后就在帧末 `set_ime_allowed(false)` + `(true)`：
        // Android 上等于先收键盘，「再弹」又被系统忽略（焦点在我们的桥 View 上）。
        // 用户看到的是「打一个字键盘就没了」/「回车跳格后键盘没了」。所以这三处之后
        // 都补两次 show（跨过那一帧的 hide）：
        //   1. 焦点换到另一个输入框（`Some(id)` → `Some(other)` 也算）；
        //   2. 点了一下界面（egui 每次点击都会 request_focus）；
        //   3. 刚刚输入了内容（打字本身不该影响键盘）。
        let focused = ctx.memory(|memory| memory.focused());
        let clicked = ctx.input(|input| input.pointer.any_click());
        if focused != self.ime_focus {
            self.ime_focus = focused;
            self.ime_reshow = 0;
            // 先换动作键再挂连接：Java 侧这次 restartInput 会重新读 EditorInfo。
            if let Some(action) = focused.and_then(ime_action_for) {
                ime.set_action(action);
            }
            ime.set_text_focus(focused.is_some());
            if focused.is_some() {
                self.ime_reshow = 2;
                ctx.request_repaint_after(std::time::Duration::from_millis(40));
            }
        } else if focused.is_some() && (clicked || typed) {
            self.ime_reshow = 2;
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        } else if self.ime_reshow > 0 && focused.is_some() {
            self.ime_reshow -= 1;
            ime.ensure_shown();
            if self.ime_reshow > 0 {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
    }

    // ------------------------------------------------------------ 配置

    /// 切到某个标签页时该抢焦点的输入框（站站落在还空着的那一侧）。
    fn focus_field(&self, tab: Tab) -> FocusField {
        match tab {
            Tab::Train => FocusField::Train,
            Tab::Station => FocusField::Station,
            Tab::Data => self.focus_field(Tab::Od),
            Tab::Od if self.od_from.trim().is_empty() => FocusField::OdFrom,
            Tab::Od if self.od_to.trim().is_empty() => FocusField::OdTo,
            Tab::Od => FocusField::OdFrom,
        }
    }

    /// 当前需要落盘的状态。
    fn settings(&self) -> config::Settings {
        config::Settings {
            version: config::CONFIG_VERSION,
            ui: config::UiSettings {
                tab: self.tab,
                theme: self.theme,
            },
            train: config::TrainSettings {
                query: self.train_query.clone(),
                date: Some(self.dates.train),
            },
            station: config::StationSettings {
                query: self.station_query.clone(),
                fuzzy: self.station_fuzzy,
                date: Some(self.dates.station),
            },
            od: config::OdSettings {
                from: self.od_from.clone(),
                to: self.od_to.clone(),
                fuzzy: self.od_fuzzy,
                online: self.online_enabled,
                date: Some(self.dates.od),
            },
            detail: config::DetailSettings {
                via_stations_only: self.via_stations_only,
            },
            data: config::DataSettings {
                check_on_startup: self.check_updates_on_startup,
            },
            appearance: config::AppearanceSettings {
                scale_percent: (self.ui_scale * 100.0).round().clamp(80.0, 160.0) as u16,
                row_percent: self.row_percent,
            },
            columns: config::ColumnSettings {
                od: self
                    .od_columns
                    .as_deref()
                    .map(|picked| columns::keys(picked, columns::OdColumn::key)),
                train: self
                    .train_columns
                    .as_deref()
                    .map(|picked| columns::keys(picked, columns::TrainColumn::key)),
                station: self
                    .station_columns
                    .as_deref()
                    .map(|picked| columns::keys(picked, columns::StationColumn::key)),
                stops: self
                    .stop_columns
                    .as_deref()
                    .map(|picked| columns::keys(picked, columns::StopColumn::key)),
                widths: self.column_widths.clone(),
            },
            // 后端只在启动时用一次，界面上没有入口：原样带回去，不要让一次落盘把它抹成 `auto`。
            render: self.persisted.render.clone(),
        }
    }

    /// 从界面状态里读各表当前的列宽（只记拖过、或者从配置里恢复回来的）。
    ///
    /// 宽度的工作副本在 egui 的界面状态里（`table_widths` 那一套），这里读出来取整；
    /// 这一轮还没画过的表沿用上次的值，不要抹掉。
    fn live_column_widths(&self, ctx: &egui::Context) -> config::ColumnWidths {
        let mut widths = config::ColumnWidths::default();
        for table in WidthTable::ALL {
            let stored: Option<Vec<f32>> =
                ctx.data(|data| data.get_temp(egui::Id::unique((table.salt(), "widths"))));
            let viewport: Option<i32> =
                ctx.data(|data| data.get_temp(egui::Id::unique(("table_viewport", table.salt()))));
            let live = match (stored, viewport) {
                (Some(stored), Some(viewport)) if !stored.is_empty() => Some(config::ColumnWidth {
                    viewport,
                    widths: stored
                        .iter()
                        .map(|width| width.round().clamp(1.0, f32::from(u16::MAX)) as u16)
                        .collect(),
                }),
                _ => None,
            };
            let kept = live.or_else(|| table.get(&self.column_widths).cloned());
            table.set(&mut widths, kept);
        }
        widths
    }

    /// 帧首调用：状态与上次落盘的快照不同时，停手 [`SAVE_DEBOUNCE`] 后写一次。
    ///
    /// 放在帧首而不是帧尾，是为了覆盖所有提前 `return` 的分支（库打不开时也会
    /// 记下当前状态）；快照最多落后一帧，对这几个开关和输入框没有影响。
    fn persist(&mut self, ctx: &egui::Context) {
        self.column_widths = self.live_column_widths(ctx);
        let snapshot = self.settings();
        if snapshot == self.persisted {
            self.dirty_since = None;
            return;
        }
        let now = Instant::now();
        let since = *self.dirty_since.get_or_insert(now);
        if now.duration_since(since) < SAVE_DEBOUNCE {
            // 没有输入时界面不再重绘，这里补一次唤醒，保证去抖到点。
            ctx.request_repaint_after(SAVE_DEBOUNCE);
            return;
        }
        self.store(&snapshot);
        self.dirty_since = None;
    }

    /// 写盘并记录「已处理过的快照」。
    fn store(&mut self, snapshot: &config::Settings) {
        if let Err(err) = config::save(&self.config_path, snapshot) {
            // 只读目录（Program Files、只读共享盘）会一直失败：提示一次就够。
            if !self.save_failed {
                self.save_failed = true;
                self.error = Some(format!(
                    "保存配置失败（{}）：{err}。可以用 --config 或环境变量 LLT_CONFIG 换一个可写位置。",
                    self.config_path.display()
                ));
            }
        } else {
            self.save_failed = false;
        }
        // 无论成功与否都记作「已处理」，否则失败时会每 500 ms 重试一次。
        self.persisted = snapshot.clone();
    }

    // ------------------------------------------------------------ 查询

    /// 写入站站结果并刷新筛选缓存（出发 / 到达站集合、车次等级 / 字头）。
    fn set_od_results(&mut self, rows: Vec<OdResult>) {
        self.od_filter_choices = filter_choices(rows.iter());
        self.od_from_options = rows.iter().map(|hit| hit.from_station.clone()).collect();
        self.od_to_options = rows.iter().map(|hit| hit.to_station.clone()).collect();
        self.od_results = rows;
    }

    fn clear_od_results(&mut self) {
        self.od_results.clear();
        self.od_filter_choices = FilterChoices::default();
        self.od_from_options.clear();
        self.od_to_options.clear();
    }

    fn set_train_results(&mut self, rows: Vec<TrainSummary>) {
        self.train_filter_choices = filter_choices(rows.iter());
        self.train_results = rows;
    }

    fn clear_train_results(&mut self) {
        self.train_results.clear();
        self.train_filter_choices = FilterChoices::default();
    }

    fn set_station_board(&mut self, board: Vec<StationStop>) {
        self.station_filter_choices = filter_choices(board.iter());
        self.station_board = board;
    }

    fn clear_station_board(&mut self) {
        self.station_board.clear();
        self.station_filter_choices = FilterChoices::default();
    }

    fn refresh_train_search(&mut self) {
        self.error = None;
        // 车次号原地转大写再查（像 CSS 的 `text-transform: uppercase`）：输入 g1 当场
        // 变成 G1，显示、落盘、结果三者一个口径；改写只在这里做，别的入口都会走一遍。
        uppercase_in_place(&mut self.train_query);
        self.train_filter_code.clear();
        self.filter_sheet_open = false;
        let query = normalize_code(&self.train_query);
        if query.is_empty() {
            self.clear_train_results();
            self.train_online.cancel();
            return;
        }

        let mut error = None;
        let results = if let Some(db) = &self.db {
            match db.search_trains(&query, None) {
                Ok(rows) => rows,
                Err(err) => {
                    error = Some(format!("车次查询失败：{err}"));
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        self.error = error;
        self.set_train_results(results);
        // 不再因本地命中取消在线查询：输入停下来后照样自动查 12306（见 `train_results_ui`），
        // 换车次 / 换日期由 `TrainLookup::sync` 自己按 key 作废旧结果。
        self.table_cursor = TableCursor::at(self.train_results.len());
    }

    fn refresh_station(&mut self) {
        self.error = None;
        self.station_filter_code.clear();
        self.filter_sheet_open = false;
        let query = normalize_station(&self.station_query);
        if query.is_empty() {
            self.station_suggestions.clear();
            self.station_options.clear();
            self.station_selected.clear();
            self.station_board_for = None;
            self.clear_station_board();
            return;
        }

        let mut error = None;
        let mut suggestions = Vec::new();
        let mut fuzzy_selection = None;
        let mut exact_station = None;

        if let Some(db) = &self.db {
            match db.station_suggestions(&query, STATION_SUGGESTIONS) {
                Ok(rows) => suggestions = rows,
                Err(err) => error = Some(format!("车站查询失败：{err}")),
            }
            if self.station_fuzzy {
                match db.same_city_selection(&query) {
                    Ok(selection) => fuzzy_selection = selection,
                    Err(err) => error = Some(format!("同城查询失败：{err}")),
                }
            } else {
                match db.find_station(&query) {
                    Ok(Some(name)) => match db.station_index(&name) {
                        Ok(Some(index)) => exact_station = Some((name, index)),
                        Ok(None) => {}
                        Err(err) => error = Some(format!("车站查询失败：{err}")),
                    },
                    Ok(None) => {}
                    Err(err) => error = Some(format!("车站查询失败：{err}")),
                }
            }
        }
        self.error = error;
        self.station_suggestions = suggestions;

        if let Some(selection) = fuzzy_selection {
            self.apply_station_selection(selection);
        } else if let Some((name, index)) = exact_station {
            self.apply_station_selection(StationSelection::single(index, name));
        } else {
            self.station_options.clear();
            self.station_selected.clear();
            self.station_board_for = None;
            self.clear_station_board();
        }
    }

    /// 写入同城组/单站选择，并加载所有选中车站的时刻表。
    fn apply_station_selection(&mut self, selection: StationSelection) {
        self.station_board_for = Some(selection.title);
        self.station_options = selection
            .stations
            .into_iter()
            .map(|choice| StationOption {
                index: choice.index,
                name: choice.name,
            })
            .collect();
        self.station_selected = self
            .station_options
            .iter()
            .map(|option| option.index)
            .collect();
        self.reload_station_board();
    }

    /// 按当前车站筛选重新加载时刻表（状态按车站页的查询日期算）。
    fn reload_station_board(&mut self) {
        self.clear_station_board();
        let indices: Vec<i64> = self
            .station_options
            .iter()
            .filter(|option| self.station_selected.contains(&option.index))
            .map(|option| option.index)
            .collect();
        if indices.is_empty() {
            return;
        }

        let mut error = None;
        let mut board = Vec::new();
        let date = self.dates.get(Tab::Station);
        if let Some(db) = &self.db {
            match db.station_board_multi_on(&indices, date) {
                Ok(rows) => board = rows,
                Err(err) => error = Some(format!("读取车站时刻表失败：{err}")),
            }
        }
        self.set_station_board(board);
        self.table_cursor = TableCursor::at(self.station_board.len());
        if let Some(err) = error {
            self.error = Some(err);
        }
    }

    fn refresh_od(&mut self) {
        self.error = None;
        self.online.cancel();
        self.clear_od_results();
        self.od_transfers.clear();
        self.od_transfers_ready = false;
        self.od_plan_query = None;
        self.od_from_stations.clear();
        self.od_to_stations.clear();
        self.od_truncated = false;
        self.od_message = None;
        self.od_missing = None;
        self.od_suggestions.clear();
        self.od_filter_from = None;
        self.od_filter_to = None;
        self.od_filter_code.clear();
        self.od_filter_open = false;
        self.filter_sheet_open = false;
        // 路线视图的「出发晚于」跟着查询重开：查今天就从现在（向上取整到步长）开始，
        // 查别的日期整天都算——列出来却已经开走的车比空列表更糟。
        self.route_state
            .reset_window(self.dates.od == clock::today(), now_minute());

        let from = normalize_station(&self.od_from);
        let to = normalize_station(&self.od_to);
        if from.is_empty() {
            return;
        }
        // 只填了出发站：先把出发站的候选摆出来（和车站页同一套下拉）。选完候选由
        // `od_ui` 把焦点交给到达框；这里不写 `od_message`——还没轮到到达站，不是错误。
        if to.is_empty() {
            self.od_missing = Some(OdField::From);
            if let Some(db) = &self.db {
                match db.station_suggestions(&from, 8) {
                    Ok(rows) => self.od_suggestions = rows,
                    Err(err) => self.error = Some(format!("车站查询失败：{err}")),
                }
            }
            return;
        }

        let Some(db) = &self.db else { return };

        let mut error = None;
        let mut from_selection = None;
        let mut to_selection = None;
        if self.od_fuzzy {
            match db.same_city_selection(&from) {
                Ok(selection) => from_selection = selection,
                Err(err) => error = Some(format!("同城查询失败：{err}")),
            }
            match db.same_city_selection(&to) {
                Ok(selection) => to_selection = selection,
                Err(err) => error = Some(format!("同城查询失败：{err}")),
            }
        } else {
            match db.find_station(&from) {
                Ok(Some(name)) => match db.station_index(&name) {
                    Ok(Some(index)) => {
                        from_selection = Some(StationSelection::single(index, name));
                    }
                    Ok(None) => {}
                    Err(err) => error = Some(format!("车站查询失败：{err}")),
                },
                Ok(None) => {}
                Err(err) => error = Some(format!("车站查询失败：{err}")),
            }
            match db.find_station(&to) {
                Ok(Some(name)) => match db.station_index(&name) {
                    Ok(Some(index)) => {
                        to_selection = Some(StationSelection::single(index, name));
                    }
                    Ok(None) => {}
                    Err(err) => error = Some(format!("车站查询失败：{err}")),
                },
                Ok(None) => {}
                Err(err) => error = Some(format!("车站查询失败：{err}")),
            }
        }
        self.error = error;

        let missing = match (&from_selection, &to_selection) {
            (Some(_), Some(_)) => None,
            (None, Some(_)) => Some(OdField::From),
            (Some(_), None) => Some(OdField::To),
            (None, None) => Some(self.od_last),
        };
        if let Some(field) = missing {
            let query = if field == OdField::From { &from } else { &to };
            self.od_missing = Some(field);
            self.od_message = Some(if self.od_fuzzy {
                format!("没有找到名为「{query}」的同城组或车站，点输入框挑候选。")
            } else {
                format!("没有名为「{query}」的车站，点输入框挑候选站。")
            });
            match db.station_suggestions(query, 8) {
                Ok(rows) => self.od_suggestions = rows,
                Err(err) => self.error = Some(format!("车站查询失败：{err}")),
            }
            return;
        }
        let (Some(from_selection), Some(to_selection)) = (from_selection, to_selection) else {
            return;
        };
        let from_title = from_selection.title;
        let to_title = to_selection.title;
        self.od_from_stations = from_selection
            .stations
            .iter()
            .map(|choice| choice.name.clone())
            .collect();
        self.od_to_stations = to_selection
            .stations
            .iter()
            .map(|choice| choice.name.clone())
            .collect();

        let from_indices: Vec<i64> = from_selection
            .stations
            .iter()
            .map(|choice| choice.index)
            .collect();
        let to_indices: Vec<i64> = to_selection
            .stations
            .iter()
            .map(|choice| choice.index)
            .collect();
        let from_set: BTreeSet<i64> = from_indices.iter().copied().collect();
        let to_set: BTreeSet<i64> = to_indices.iter().copied().collect();
        if from_set == to_set {
            self.od_message =
                Some("出发与到达是同城/同一车站，请选择不同的城市或车站。".to_owned());
            return;
        }

        let date = self.dates.get(Tab::Od);
        self.od_plan_query = Some(OdPlanQuery {
            from: from_indices.clone(),
            to: to_indices.clone(),
            date,
        });
        match db.od_search_multi_on(&from_indices, &to_indices, date, OD_RESULT_LIMIT) {
            Ok((rows, truncated)) => {
                self.set_od_results(rows);
                self.table_cursor = TableCursor::at(self.od_results.len());
                self.od_truncated = truncated;
                if self.od_results.is_empty() {
                    self.od_message =
                        Some(format!("没有找到 {from_title} → {to_title} 的直达车次。"));
                }
            }
            Err(err) => self.error = Some(format!("站站查询失败：{err}")),
        }
    }

    /// 中转候选：只在要看路线视图时查一次。
    ///
    /// 表格视图用不到它，而第一次查询要建整张停站图（约 140 ms），后面每次几十毫秒，
    /// 所以不跟着每次输入跑；`refresh_od` 会把 `od_transfers_ready` 清掉，
    /// 下一次画路线视图时现查。窗口（「出发晚于」）不进查询：那是视图里可调的，
    /// 交给 `route::keeps` 现筛，改了窗口不用重查。
    fn refresh_od_transfers(&mut self) {
        self.od_transfers_ready = true;
        self.od_transfers.clear();
        let outcome = {
            let (Some(db), Some(plan)) = (self.db.as_ref(), self.od_plan_query.as_ref()) else {
                return;
            };
            let mut request = TransferQuery::new(&plan.from, &plan.to, plan.date);
            request.max_wait = Some(self.route_state.max_wait_min());
            request.max_transfers = OD_TRANSFER_STOPS;
            // 同城异站换乘（如 良乡→北京西 后从 北京南 去南京）本身就是可走的换乘方案。
            request.allow_cross_station = true;
            // 直达走站站结果那一路，这里只要真的换乘过的方案，别重复也别占 `limit`。
            request.min_transfers = 1;
            request.depart_after = 0;
            request.limit = OD_TRANSFER_LIMIT;
            // 路线树按首程分组，组内要留多趟接续比较：多要一些，别让默认的 3 套
            // 在换排序时把合适的选择挡在外面（树视图再按当前排序留前几趟）。
            request.max_per_first_leg = route::TRANSFER_FETCH_PER_FIRST_LEG;
            db.transfer_search(&request)
        };
        match outcome {
            Ok((plans, _)) => self.od_transfers = plans,
            Err(err) => self.error = Some(format!("中转查询失败：{err}")),
        }
    }

    /// 路线卡片要的段票价：把当前这批结果里每一段的「最低席别价」算一遍。
    ///
    /// 卡片是逐帧画的，那一层不能查库；这里按 (车次, 站对) 记账——整份票价进
    /// `fare_cache`（结果表也用），压成最低价后进 `od_fares`（卡片用）。
    /// 键里没有日期：同一段的表价不随查询日期变，所以跨查询直接复用。
    fn ensure_od_fares(&mut self) {
        let Some(db) = self.db.as_ref() else {
            return;
        };
        let mut cache = std::mem::take(&mut self.fare_cache);
        let mut fares = std::mem::take(&mut self.od_fares);
        for hit in &self.od_results {
            let key = (
                hit.train_index,
                hit.from_station_index,
                hit.to_station_index,
            );
            if fares.contains_key(&key) {
                continue;
            }
            let fare = od_fare(db, &mut cache, hit);
            fares.insert(
                key,
                lowest_local_fare(fare.as_ref(), &hit.code, hit.seat_mask),
            );
        }
        for plan in &self.od_transfers {
            for leg in &plan.legs {
                let key = (
                    leg.train_index,
                    leg.from_station_index,
                    leg.to_station_index,
                );
                if fares.contains_key(&key) {
                    continue;
                }
                let fare = cache.get(&key).cloned().unwrap_or_else(|| {
                    db.fare(FareQuery {
                        train_index: key.0,
                        from_station: key.1,
                        to_station: key.2,
                    })
                    .ok()
                    .flatten()
                });
                let lowest = lowest_local_fare(fare.as_ref(), &leg.code, leg.seat_mask);
                cache.insert(key, fare);
                fares.insert(key, lowest);
            }
        }
        self.fare_cache = cache;
        self.od_fares = fares;
    }

    fn select_train(&mut self, index: i64) {
        // 负数下标是在线详情（本地库没这趟车）：它没有可查的 `train_index`，
        // 数据来自 12306。「← 上一个车次」退回来时车次号在 `online_detail_cache` 里。
        if index == ONLINE_TRAIN_INDEX {
            self.reopen_online_detail();
            return;
        }
        // 换车次时把日历拨回查询日期那一月；已经打开的经由窗口不关，
        // 内容跟着新选中的车次走（详情与 extras 在本函数末尾整体替换）。
        self.plan_month = 0;
        // 换到本地车次以后，上一帧还在等的在线详情不能再顶掉它。
        self.detail_pending = None;
        if let Some(detail) = &self.detail {
            if detail.summary.index == index {
                self.selected = Some(index);
                return;
            }
            // 记住上一个车次，详情标题旁给一条回头路「← G105」。
            self.train_back = Some((detail.summary.index, detail.summary.code.clone()));
        }
        self.error = None;
        // 新页面从头开始：详情里的滚动区按 `detail_gen` 换 id，上一趟车的滚动位置不继承。
        self.detail_gen = self.detail_gen.wrapping_add(1);

        let mut error = None;
        let mut detail = None;
        let mut extras = TrainExtras::default();
        let date = ymd(self.dates.get(self.tab));
        if let Some(db) = &self.db {
            match db.train_detail(index) {
                Ok(d) => detail = Some(d),
                Err(err) => error = Some(format!("读取车次详情失败：{err}")),
            }
            // 某类附加数据缺失时返回空数组，不影响停站表。
            extras.duties = db.duties_for(index).unwrap_or_default();
            extras.via = db.via_points(index).unwrap_or_default();
            extras.dining = db.dining_cars(index).unwrap_or_default();
            extras.runs = duty_runs(db, &extras.duties, date);
        }
        if let Some(err) = error {
            self.error = Some(err);
        }
        // 新车上没有经由数据时，开着的窗口没有内容可替换，只能收起。
        if extras.via.is_empty() {
            self.via_page_open = false;
            self.via_page_size = None;
            self.via_side_open = false;
        }
        if let Some(detail) = detail {
            self.selected = Some(index);
            self.detail = Some(detail);
            self.detail_online = false;
            self.extras = extras;
        }
    }

    /// 打开在线详情：本地库没有这趟车，停站来自 12306（见 `train_online`）。
    ///
    /// 数据只够画停站表，所以没有经由 / 交路 / 餐车 / 开行计划；
    /// 里程与站台也是空的（`lltnet::OnlineStop` 里就没有这两项）。
    fn select_online_train(&mut self) {
        let code = normalize_code(&self.train_query);
        let date = self.dates.train;
        self.open_online_train(&code, date);
    }

    /// 「← 上一个车次」回到在线车次：车次页的那份结果可能已经被取消
    /// （本地一命中就 `cancel`），用上次存下的详情与它自己的日期重开一遍：
    /// 现成的时刻表直接画，没存过就退回到「正在查询」那一档（见 `open_online_train`）。
    fn reopen_online_detail(&mut self) {
        let Some((code, date)) = self
            .online_detail_cache
            .as_ref()
            .map(|detail| (detail.summary.code.clone(), detail.summary.date_from))
        else {
            return;
        };
        // `date_from` 是 `YYYYMMDD`，换回 `Date` 才能和 `TrainLookup` 的查询条件对上。
        let Some(date) = from_ymd(date) else {
            return;
        };
        self.open_online_train(&code, date);
    }

    /// 打开某趟车、某一天的在线详情（车次页兜底、站站补录行、「← 上一个车次」共用）。
    ///
    /// 手上已经有时刻表（本次会话查过 / 车次页刚查过 / 上次看过）就直接换成详情页，
    /// 否则先按「正在查询」占住详情位，`resolve_detail_pending` 拿到结果再换页。
    fn open_online_train(&mut self, code: &str, date: Date) {
        let code = normalize_code(code).to_owned();
        if code.is_empty() {
            return;
        }
        if let Some(detail) = cached_online_detail(
            &self.detail_lookup,
            &self.train_online,
            self.online_detail_cache.as_ref(),
            &code,
            date,
        ) {
            self.show_online_detail(detail);
            return;
        }
        // 已经在等这一趟：别重置进度，也别把刚出来的失败信息清掉（重试由详情里的按钮给）。
        if self
            .detail_pending
            .as_ref()
            .is_some_and(|pending| pending.0.eq_ignore_ascii_case(&code) && pending.1 == date)
        {
            self.selected = Some(ONLINE_TRAIN_INDEX);
            return;
        }
        if let Some(current) = &self.detail {
            self.train_back = Some((current.summary.index, current.summary.code.clone()));
        }
        // 新页面从头开始（`detail_gen` 换了，详情里的滚动区不继承位置）。
        self.detail_gen = self.detail_gen.wrapping_add(1);
        self.error = None;
        self.detail = None;
        self.detail_online = false;
        self.detail_pending = Some((code, date));
        self.selected = Some(ONLINE_TRAIN_INDEX);
        // 在线数据没有这些支线：已打开的面板没有内容可替换，只能收起。
        self.extras = TrainExtras::default();
        self.via_page_open = false;
        self.via_page_size = None;
        self.via_side_open = false;
    }

    /// 把一份在线时刻表换成详情页（`online_detail` 造出来的 `TrainDetail`）。
    fn show_online_detail(&mut self, detail: TrainDetail) {
        // 同一趟车再看一次：不动滚动位置，也不改「上一个车次」。
        if self.detail_online
            && self.detail.as_ref().is_some_and(|current| {
                current.summary.code == detail.summary.code
                    && current.summary.date_from == detail.summary.date_from
            })
        {
            self.selected = Some(ONLINE_TRAIN_INDEX);
            self.detail_pending = None;
            return;
        }
        if let Some(current) = &self.detail {
            self.train_back = Some((current.summary.index, current.summary.code.clone()));
        }
        // 新页面从头开始（`detail_gen` 换了，详情里的滚动区不继承位置）。
        self.detail_gen = self.detail_gen.wrapping_add(1);
        self.error = None;
        self.online_detail_cache = Some(detail.clone());
        self.detail = Some(detail);
        self.detail_online = true;
        self.detail_pending = None;
        self.selected = Some(ONLINE_TRAIN_INDEX);
        // 在线数据没有这些支线：已打开的面板没有内容可替换，只能收起。
        self.extras = TrainExtras::default();
        self.via_page_open = false;
        self.via_page_size = None;
        self.via_side_open = false;
    }

    /// 在等的在线详情拿到时刻表了没有：拿到了就换成详情页（每帧 `poll` 之后调）。
    fn resolve_detail_pending(&mut self) {
        let Some((code, date)) = self.detail_pending.clone() else {
            return;
        };
        let detail = match self.detail_lookup.state(&code, date) {
            OnlineTrainState::Ready(timetable) => online_detail(&code, date, timetable),
            _ => return,
        };
        self.show_online_detail(detail);
    }

    /// 详情栏要不要占位：本地详情、在线详情，或正在等 12306 的那一档。
    fn detail_open(&self) -> bool {
        self.detail.is_some() || self.detail_pending.is_some()
    }

    /// 切标签页：更新当前页、键盘光标与输入框焦点（点击标签页和 ←/→ 共用）。
    ///
    /// `focus_input = false` 给键盘切页用：不把焦点吸到搜索框，
    /// 这样连续按 ←/→ 能一路翻页，接着按 ↑/↓ 也是表格在响应。
    fn switch_tab(&mut self, tab: Tab, focus_input: bool) {
        self.tab = tab;
        self.filter_sheet_open = false;
        self.table_cursor = TableCursor::at(self.row_count_of(tab));
        if focus_input {
            self.focus_request = Some(self.focus_field(tab));
        }
    }

    /// 某个标签页当前有多少行（切页时给键盘光标用）。
    fn row_count_of(&self, tab: Tab) -> usize {
        match tab {
            Tab::Od => self.od_results.len(),
            Tab::Train => self.train_results.len(),
            Tab::Station => self.station_board.len(),
            Tab::Data => 0,
        }
    }

    /// 收起详情：连带清掉经由页与「上一个车次」，避免下次打开时串味。
    fn close_detail(&mut self) {
        self.selected = None;
        self.detail = None;
        self.detail_online = false;
        self.detail_pending = None;
        self.extras = TrainExtras::default();
        self.via_page_open = false;
        self.via_page_size = None;
        self.via_side_open = false;
        self.train_back = None;
    }

    // ------------------------------------------------------------ 界面

    fn header(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let touch = self.platform.pointer == theme::Pointer::Touch;
        // 手机再小一号标题，抵掉一部分安全区。
        let title_size = if touch && width < WIDE_MIN_WIDTH {
            theme::FONT_SECTION
        } else {
            theme::FONT_TITLE
        };
        // 触摸屏：标签页在底栏（见 `body`），顶栏变成这一页的抬头——
        // 「← 上一处 + 页名 + 正在看什么」，应用名与数据版本只对桌面有意义
        // （版本在设置页「当前数据」里），主题开关也在设置页，都从手机上撤掉。
        if touch {
            ui.horizontal(|ui| {
                // 36 点足够手指点中，也省下 8 点给表格。
                ui.spacing_mut().interact_size.y = theme::header_height();
                if self.header_back(ui) {
                    ui.add_space(theme::GAP_XS);
                }
                // 页名与数据版本是一段富文本（同一条基线），不是两个 Label。
                let version = self
                    .data_version
                    .map(|version| format!("数据 {}", date_ymd(version)));
                let job = header_text(
                    ui,
                    self.tab_title(),
                    title_size,
                    version.as_deref().map(|text| (text, theme::mono_font())),
                );
                // 右上角是「列设置」（原来浅色按钮的位置）：触屏没有右键表头，
                // 「先配好列再查」全靠这颗常驻按钮。先把它的宽度留出来，抬头
                // 才不会被挤出界；站站页旁边还有一颗「路线 / 表格」，一起算进预留。
                let mut button =
                    text_width(ui, "列设置", egui::FontId::proportional(theme::FONT_META))
                        + 2.0 * ui.spacing().button_padding.x
                        + theme::GAP_S;
                if self.tab == Tab::Od {
                    button += text_width(
                        ui,
                        self.od_view.next_label(),
                        egui::FontId::proportional(theme::FONT_META),
                    ) + 2.0 * ui.spacing().button_padding.x
                        + ui.spacing().item_spacing.x;
                }
                ui.scope(|ui| {
                    ui.set_max_width((ui.available_width() - button).max(0.0));
                    ui.add(egui::Label::new(job).truncate());
                });
                let screen = self.safe_screen(ui.ctx());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    self.header_columns(ui, screen);
                    self.od_view_switch(ui);
                });
            });
            return;
        }

        // 一行：品牌 + 数据版本（一段富文本，同一条中心线）+ 右侧主题 / 库名。
        // 这一行必须包在 `ui.horizontal` 里：`with_layout` 取的是「剩余矩形」，
        // 放在竖直布局里它会一直撑到面板底部，面板于是每帧长高一点（内容往下跑）。
        ui.horizontal(|ui| {
            let version = (width > 300.0).then_some(self.data_version).flatten();
            let meta_text =
                version.map(|version| (format!("数据 {}", date_ymd(version)), theme::mono_font()));
            let job = header_text(
                ui,
                "路路通时刻表",
                title_size,
                meta_text
                    .as_ref()
                    .map(|(text, font)| (text.as_str(), font.clone())),
            );
            let response = ui.label(job);
            if let Some(version) = version {
                response.on_hover_text(format!("数据包版本 {version}（库内 meta.data_version）"));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.theme_button(ui);
                // 站站页的「路线 / 表格」切换：换的是这一页下半部分画什么，
                // 不是另一个标签页；跟在深浅色按钮旁边，不另占一行高度。
                if !self.rail_on {
                    self.od_view_switch(ui);
                }
                // 桌面竖屏左栏的开关。只有窗口窄到容不下「左栏 + 详情 + 结果区」
                // 时才在详情打开后暂时收起左栏，那种情况下不画这颗按钮，免得点了没反应。
                if width >= WIDE_MIN_WIDTH
                    && self.tab != Tab::Data
                    && (!self.detail_open() || rail_with_detail_fits(width))
                {
                    let label = if self.rail_collapsed {
                        "左栏：收起"
                    } else {
                        "左栏：展开"
                    };
                    if ui
                        .add(egui::Button::new(meta(label)))
                        .on_hover_text(if self.rail_collapsed {
                            "点击展开左栏"
                        } else {
                            "点击收起左栏"
                        })
                        .clicked()
                    {
                        self.rail_collapsed = !self.rail_collapsed;
                    }
                }
                if width > 980.0 {
                    let file_name = self
                        .db_path
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| self.db_path.display().to_string());
                    ui.label(meta(file_name).weak())
                        .on_hover_text(self.db_path.display().to_string());
                }
            });
        });

        ui.add_space(theme::GAP_S);
        self.tab_bar(ui);
    }

    /// 当前标签页的页名，触摸屏顶栏用。
    fn tab_title(&self) -> &'static str {
        match self.tab {
            Tab::Od => "站站查询",
            Tab::Train => "车次查询",
            Tab::Station => "车站查询",
            Tab::Data => "设置",
        }
    }

    /// 顶栏右上角的「列设置」：按当前页给对应那张结果表的列清单。
    ///
    /// `auto` 那一列看的是窗口宽度（顶栏里没有表格可量），和表格宽度差不多。
    fn header_columns(&mut self, ui: &mut Ui, screen: egui::Vec2) {
        let width = screen.x;
        match self.tab {
            Tab::Od => {
                let auto = self.od_auto_columns(width);
                column_picker(
                    ui,
                    ColumnTable {
                        salt: "od_results",
                        title: "站站",
                        picked: &mut self.od_columns,
                        auto,
                    },
                    columns::OdColumn::ALL,
                    columns::OdColumn::spec,
                    screen,
                )
            }
            Tab::Train => column_picker(
                ui,
                ColumnTable {
                    salt: "train_results",
                    title: "车次",
                    picked: &mut self.train_columns,
                    auto: columns::TrainColumn::auto(width),
                },
                columns::TrainColumn::ALL,
                columns::TrainColumn::spec,
                screen,
            ),
            Tab::Station => column_picker(
                ui,
                ColumnTable {
                    salt: "station_board",
                    title: "车站",
                    picked: &mut self.station_columns,
                    auto: columns::StationColumn::auto(width, self.station_selected.len() > 1),
                },
                columns::StationColumn::ALL,
                columns::StationColumn::spec,
                screen,
            ),
            Tab::Data => {}
        }
    }

    /// 顶栏左上角的「← 上一处」：从车次详情点站名跳到车站页后才有。
    ///
    /// 和内容区那条（[`Self::return_banner`]）是同一颗按钮，只是位置不同：
    /// 有顶栏时放顶栏，横屏没有顶栏时仍由内容区顶上。
    fn header_back(&mut self, ui: &mut Ui) -> bool {
        if self.tab != Tab::Station {
            return false;
        }
        let Some(point) = &self.return_point else {
            return false;
        };
        let label = point.label.clone();
        let clicked = ui
            .add(egui::Button::new(meta(format!("← {label}"))))
            .on_hover_text(format!("回到上一处：{label}"))
            .clicked();
        if clicked {
            self.go_back();
        }
        true
    }

    /// 站站页的「路线 / 表格」切换（顶栏，其它页不画）。
    ///
    /// 按钮上写的是点它会去的那一视图，和顶栏的深浅色按钮同一习惯。两个视图共用
    /// 同一组「出发 / 到达 / 日期」条件，按下去只换结果区（见 [`Self::od_view_ui`]），
    /// 不重查、不动输入框，也不收详情。
    ///
    /// 三处入口共用：桌面顶栏（深浅色按钮旁）、触摸屏顶栏（「列设置」旁）、
    /// 触摸屏横屏没有顶栏时落在底栏动作行（`od_bar`）。
    fn od_view_switch(&mut self, ui: &mut Ui) {
        if self.tab != Tab::Od {
            return;
        }
        let next = self.od_view.switched();
        let tip = match next {
            OdView::Route => "路线视图（包含中转车次）",
            OdView::Table => "表格视图",
        };
        if ui
            .add(egui::Button::new(meta(self.od_view.next_label())))
            .on_hover_text(tip)
            .clicked()
        {
            self.od_view = next;
        }
    }

    /// 标签页那一行。触摸窄屏与宽屏共用，只有日期控件的位置不同。
    fn tab_bar(&mut self, ui: &mut Ui) {
        // 自己起一个水平布局：宽屏时调用方本来就在 `ui.horizontal` 里，
        // 嵌套只是把标签页圈成一组；触摸窄屏那一行是竖的，这里必须横过来。
        ui.horizontal(|ui| {
            // 标签页之间只靠内边距分隔，避免多余的分隔线。
            ui.spacing_mut().item_spacing.x = 2.0;
            let tabs = [
                (Tab::Od, "站站"),
                (Tab::Train, "车次"),
                (Tab::Station, "车站"),
                (Tab::Data, "设置"),
            ];
            let entered = self.tab;
            for (tab, label) in tabs {
                if ui
                    .selectable_value(
                        &mut self.tab,
                        tab,
                        RichText::new(label).size(theme::FONT_BODY),
                    )
                    .clicked()
                {
                    // 点标签页（含重复点当前页）就把焦点交回该页的输入框。
                    self.switch_tab(tab, true);
                }
            }
            if self.tab != entered && self.tab == Tab::Data {
                // 进数据页时重读一次：库可能刚被命令行或别的进程换掉。
                self.data.refresh(&self.db_path);
            }
        });
    }

    /// 底栏里的标签页：四等分、整块可点（屏幕上最小的点击单位也够大）。
    fn tab_bar_segments(&mut self, ui: &mut Ui) {
        let tabs = [
            (Tab::Od, "站站"),
            (Tab::Train, "车次"),
            (Tab::Station, "车站"),
            (Tab::Data, "设置"),
        ];
        let entered = self.tab;
        let height = theme::bar_height();
        ui.columns(tabs.len(), |columns| {
            for (index, (tab, label)) in tabs.iter().enumerate() {
                let column = &mut columns[index];
                let selected = self.tab == *tab;
                let button = egui::Button::selectable(
                    selected,
                    RichText::new(*label).size(theme::FONT_BODY),
                );
                let width = column.available_width();
                if column.add_sized([width, height], button).clicked() {
                    self.switch_tab(*tab, true);
                }
            }
        });
        if self.tab != entered && self.tab == Tab::Data {
            // 进数据页时重读一次：库可能刚被命令行或别的进程换掉。
            self.data.refresh(&self.db_path);
        }
    }

    /// 横屏左栏那条竖排入口窄栏：站站 / 车次 / 车站 / 设置，折叠时再加一条「展开」。
    ///
    /// 入口横着铺成一行要吃掉一整行高度（[`theme::bar_height`] 43 点 + 分隔线，
    /// 约横屏高度的七分之一），竖排就一点高度也不占：展开只是多出一列控件，
    /// 折叠则把那列收起来、宽度全还给结果表——窄栏 [`theme::LANDSCAPE_RAIL_WIDTH`]
    /// 把 851×393 横屏里的结果表从约 450 点拉到 780 点（六列不再被挤）。
    /// 文字都只有两个汉字，窄栏里正好排开。
    fn landscape_rail(&mut self, ui: &mut Ui) {
        let tabs = [
            (Tab::Od, "站站"),
            (Tab::Train, "车次"),
            (Tab::Station, "车站"),
            (Tab::Data, "设置"),
        ];
        let entered = self.tab;
        let height = theme::bar_height();
        let width = ui.available_width();
        // 窄栏里的按钮只有两个字，左右内边距收到最小，宽度全给可点区域。
        ui.spacing_mut().button_padding.x = theme::GAP_XS;
        // 四个入口贴在一起（同底栏那一整块）；折叠时下面再加一条「展开」，用细线分开。
        ui.spacing_mut().item_spacing.y = 2.0;
        for (tab, label) in tabs {
            let button = egui::Button::selectable(
                self.tab == tab,
                RichText::new(label).size(theme::FONT_BODY),
            );
            if ui.add_sized([width, height], button).clicked() {
                // 折叠着的时候输入框不在画面上：别把焦点预存给看不见的控件，
                // 否则展开的那一帧会顺势把软键盘弹出来。
                let focus_input = !self.landscape_collapsed;
                self.switch_tab(tab, focus_input);
            }
        }
        if self.tab != entered && self.tab == Tab::Data {
            // 进数据页时重读一次：库可能刚被命令行或别的进程换掉。
            self.data.refresh(&self.db_path);
        }
        // 设置页没有可展开的控件（那一页自己有版本与深浅色）：不画「展开」。
        if !self.landscape_collapsed || self.tab == Tab::Data {
            return;
        }
        ui.add_space(theme::GAP_S);
        ui.separator();
        ui.add_space(theme::GAP_S);
        if ui
            .add_sized([width, height], egui::Button::new(meta("展开")))
            .on_hover_text("展开左栏，显示查询控件")
            .clicked()
        {
            self.landscape_collapsed = false;
        }
    }

    /// 浅色 / 深色切换。
    /// 切换深浅色并记住选择（头部按钮与设置页共用同一个入口）。
    fn set_theme(&mut self, ctx: &egui::Context, choice: config::ThemeChoice) {
        self.theme = choice;
        ctx.set_theme(choice.preference());
    }

    fn theme_button(&mut self, ui: &mut Ui) {
        let dark = ui.visuals().dark_mode;
        let (label, next) = if dark {
            ("浅色", config::ThemeChoice::Light)
        } else {
            ("深色", config::ThemeChoice::Dark)
        };
        if ui.add(egui::Button::new(meta(label))).clicked() {
            self.set_theme(ui.ctx(), next);
        }
    }

    /// 内容区顶部的提示行：线上有新数据（可去看、可忽略）+ 出错信息。
    ///
    /// 两个横幅都画在这里，因为横屏左栏与竖屏中央都只调这一个入口。
    fn notice_banner(&mut self, ui: &mut Ui) {
        self.update_banner(ui);
        self.error_banner(ui);
    }

    /// 「发现新数据」：启动时静默查到的线上版本比本地新时提示一句。
    ///
    /// 已经在设置页就不提示了（那一页自己写着「线上数据 … 发现新数据 …」）；
    /// 点「查看」跳过去，点「忽略」就在本次会话里不再提这一个版本。
    fn update_banner(&mut self, ui: &mut Ui) {
        if self.tab == Tab::Data {
            return;
        }
        let mut view = false;
        let mut dismiss: Option<String> = None;
        if let Some((local, latest)) = self.data.newer_data()
            && self.dismissed_update.as_deref() != Some(latest)
        {
            let color = ui.visuals().hyperlink_color;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("发现新数据 {local} → {latest}"))
                        .size(theme::FONT_META)
                        .color(color),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 横幅上的按钮要按控件高度取尺寸：触摸屏上 `small_button` 那点高度手指点不中。
                    let size = egui::vec2(0.0, theme::control_height());
                    if ui
                        .add(egui::Button::new(meta("忽略")).min_size(size))
                        .clicked()
                    {
                        dismiss = Some(latest.to_owned());
                    }
                    if ui
                        .add(egui::Button::new(meta("查看")).min_size(size))
                        .clicked()
                    {
                        view = true;
                    }
                });
            });
            ui.add_space(theme::GAP_S);
        }
        if let Some(latest) = dismiss {
            self.dismissed_update = Some(latest);
        }
        if view {
            // 与点「设置」标签页走同一条路径：重读库状态、把焦点交回查询框。
            self.tab = Tab::Data;
            self.focus_request = Some(self.focus_field(Tab::Data));
            self.data.refresh(&self.db_path);
        }
    }

    fn error_banner(&mut self, ui: &mut Ui) {
        let mut dismiss = false;
        if let Some(error) = &self.error {
            let color = ui.visuals().error_fg_color;
            ui.horizontal(|ui| {
                ui.label(RichText::new(error).size(theme::FONT_META).color(color));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("忽略").clicked() {
                        dismiss = true;
                    }
                });
            });
            ui.add_space(theme::GAP_S);
        }
        if dismiss {
            self.error = None;
        }
    }

    /// 把焦点交给输入框：只在启动、切标签页、清空这三个「用户刚做完动作」的时刻触发，
    /// 不做逐帧抢占，否则点复选框、日期控件、筛选 chips 都会被抢回去。
    ///
    /// 窄屏不接管：小窗口常对应触屏，弹出行内键盘比省一次点击更烦。
    fn take_focus(&mut self, ui: &Ui, field: FocusField, response: &egui::Response) {
        if self.focus_request != Some(field) {
            return;
        }
        self.focus_request = None;
        if ui.ctx().content_rect().width() >= WIDE_MIN_WIDTH {
            response.request_focus();
        }
    }

    /// 车次页界面是否值得显示筛选入口。
    fn train_filter_visible(&self) -> bool {
        self.train_filter_choices.has_choices()
    }

    /// 车次页筛选区块（带标题与「清除筛选」），返回是否改动。
    fn train_filter_panel_ui(&mut self, ui: &mut Ui) -> bool {
        if !self.train_filter_visible() {
            return false;
        }
        let active = self.train_filter_code.is_active();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.spacing_mut().button_padding = theme::chip_padding();
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.spacing_mut().item_spacing.y = 3.0;
            let mut changed = false;
            if filter_header_ui(ui, active) {
                self.train_filter_code.clear();
                changed = true;
            }
            changed |=
                code_filter_rows_ui(ui, &mut self.train_filter_code, &self.train_filter_choices);
            changed
        })
        .inner
    }

    fn train_ui(&mut self, ui: &mut Ui, part: TabPart) {
        let bar = self.bottom_bar();
        let screen = self.safe_screen(ui.ctx());
        let width = ui.available_width();
        let field_width = (width * 0.34).clamp(140.0, theme::QUERY_INPUT_MAX_WIDTH);
        let mut clear = false;
        if part == TabPart::Results {
            self.train_results_ui(ui, bar);
            return;
        }
        // 三个查询页的输入行同一个格式：输入 → 日期（星期 + 今天）→ 模糊 → 清空 → 摘要。
        // 占位符代替了原来的「车次」标签，省下的宽度给输入。
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            let response = query_field(
                ui,
                "train",
                None,
                &mut self.train_query,
                "车次",
                field_width,
            );
            self.take_focus(ui, FocusField::Train, &response);
            if response.changed() {
                self.refresh_train_search();
            }
            if response.has_focus() && enter_pressed(ui) {
                self.enter_or_open(ui.ctx(), Tab::Train);
            }
            // 触摸屏上「清空 + 计数」在底栏（`train_bar`），这里不重复画。
            let tail = query_row_tail(
                ui,
                &mut self.dates.train,
                "train_date",
                None,
                !bar && !self.train_query.trim().is_empty(),
                None,
            );
            clear = tail.cleared;
            // 桌面：按钮跟在查询行末尾；触屏在底栏（`train_bar`），那里和清空、
            // 计数并排，永远在屏幕最下面。
            if !bar {
                column_picker(
                    ui,
                    ColumnTable {
                        salt: "train_results",
                        title: "车次",
                        picked: &mut self.train_columns,
                        auto: columns::TrainColumn::auto(ui.available_width()),
                    },
                    columns::TrainColumn::ALL,
                    columns::TrainColumn::spec,
                    screen,
                );
            }
        });
        if clear {
            self.train_query.clear();
            self.clear_train_results();
            self.train_filter_code.clear();
            self.filter_sheet_open = false;
            // 清空是为了立刻重输，焦点留在（还给）输入框。
            self.focus_request = Some(FocusField::Train);
        }
        if part == TabPart::Controls && self.rail_on {
            if self.train_filter_visible() {
                rail_divider(ui);
                if self.train_filter_panel_ui(ui) {
                    self.table_cursor.reveal = true;
                }
            }
        } else if part == TabPart::Stacked && !bar && self.train_filter_visible() {
            ui.add_space(theme::GAP_XS);
            if self.train_filter_panel_ui(ui) {
                self.table_cursor.reveal = true;
            }
        }
        if part == TabPart::Stacked {
            self.train_results_ui(ui, bar);
        }
    }

    /// 按车次的结果半页：空状态或（分「当日开行 / 不开行」的）车次表。
    fn train_results_ui(&mut self, ui: &mut Ui, bar: bool) {
        ui.add_space(theme::GAP_S);

        let code = normalize_code(&self.train_query);
        if code.is_empty() {
            self.train_online.cancel();
            empty_state(ui, "车次", "输入车次号开始查询，支持部分匹配（如 902）。");
            return;
        }
        let date = self.dates.train;
        // 本地是否命中都按「输入停顿」自动联网；`sync` 内部先校验格式、按防抖排队。
        self.train_online.sync(ui.ctx(), &code, date);
        if self.train_results.is_empty() {
            if !is_valid_code(&code) {
                self.train_online.cancel();
                empty_state(
                    ui,
                    "车次格式不正确",
                    "车次号应为 0 或 1 个字母加数字，例如 G1、54。",
                );
                return;
            }
            self.online_train_ui(ui, bar, &code, date);
            return;
        }

        let filtered_results: Vec<&TrainSummary> = self
            .train_results
            .iter()
            .filter(|train| self.train_filter_code.matches_row(*train))
            .collect();
        if filtered_results.is_empty() {
            empty_state(ui, "当前筛选没有车次", "调整筛选条件，或清除筛选。");
            return;
        }
        let selected_ymd = ymd(self.dates.train);
        let (running, not_running): (Vec<&TrainSummary>, Vec<&TrainSummary>) =
            filtered_results.into_iter().partition(|train| {
                self.train_state(train, selected_ymd) == lltdb::date::RunState::Running
            });
        let rows: Vec<&TrainSummary> = running.iter().chain(not_running.iter()).copied().collect();
        let running_count = running.len();
        if !bar {
            show_counts(ui, None, running_count, rows.len() - running_count);
        }
        let clicked = Self::train_rows_table(
            ui,
            &rows,
            running_count,
            &mut self.table_cursor,
            self.via_page_open,
            "train_results",
            self.train_columns.as_deref(),
        );
        if let Some(index) = clicked {
            self.select_train(index);
        }
    }

    /// 车次结果表。列同上，`custom = None` 时按宽度自动挑。
    #[allow(clippy::too_many_arguments)]
    fn train_rows_table(
        ui: &mut Ui,
        rows: &[&TrainSummary],
        running_count: usize,
        cursor: &mut TableCursor,
        through_modal: bool,
        salt: &str,
        custom: Option<&[columns::TrainColumn]>,
    ) -> Option<i64> {
        use columns::TrainColumn as Col;
        let specs = table_specs(custom, Col::auto, Col::spec, table_layout_width(ui));
        result_table(
            ui,
            salt,
            &specs,
            Col::key,
            Col::resizable,
            ResultRows {
                count: rows.len(),
                running: running_count,
                id: &|index| rows[index].index,
            },
            cursor,
            through_modal,
            |ui, column, index| {
                let train = rows[index];
                let running = index < running_count;
                let window = date_window(train.date_from, train.date_to);
                match column {
                    Col::Status => status_cell(ui, running),
                    Col::Code => train_code_cell(ui, &train.code, Some(window.as_str())),
                    Col::Kind => {
                        ui.add(egui::Label::new(&train.kind).truncate());
                    }
                    Col::Route => route_cell(ui, &train.first, &train.last),
                    Col::Km => right_label(ui, format!("{} km", train.total_km)),
                    Col::Days => right_label(ui, format!("{} 天", train.days)),
                    Col::Date => {
                        ui.label(meta(window.clone()));
                    }
                }
            },
        )
    }

    /// 本地一条都没搜到时的在线结果：展示 12306 查回来的这趟车时刻表。
    ///
    /// 请求由 `train_results_ui` 在输入停顿后统一发起（本地命中也会在后台查）；
    /// 本地命中时结果表仍优先画本地数据，这里只负责本地不命中时整表换成在线结果。
    /// 查询页只画一行结果，停站表放在详情里（点行 / 方向键 + 回车就开）。
    fn online_train_ui(&mut self, ui: &mut Ui, bar: bool, code: &str, date: Date) {
        // `state` 会借住 `train_online`：要改它（重试）或改别的字段之前先把状态用完。
        let mut open_detail = false;
        {
            let Self {
                train_online,
                table_cursor,
                train_columns,
                ..
            } = self;
            match train_online.state(code, date) {
                OnlineTrainState::Ready(timetable) => {
                    // 一行结果也要能用方向键 / 回车打开详情，先把光标落上。
                    if table_cursor.row.is_none() {
                        table_cursor.row = Some(0);
                    }
                    if !bar {
                        online_query_line(ui, code, date, timetable);
                    }
                    open_detail = Self::online_row_table(
                        ui,
                        code,
                        date,
                        timetable,
                        table_cursor,
                        train_columns.as_deref(),
                    );
                }
                OnlineTrainState::Loading => {
                    empty_state(ui, "本地没有这趟车", "正在向 12306 查询这趟车的时刻表…")
                }
                OnlineTrainState::Failed(error) => {
                    let error = error.to_owned();
                    // 先画失去借用的那一半：`train_online` 已经是 `&mut`，可以重试。
                    online_train_failed_ui(ui, &error, || train_online.retry());
                }
                // 走到这里说明查询被取消了（清空输入 / 换库），按常规空状态收尾。
                OnlineTrainState::Idle => empty_state(
                    ui,
                    "没有匹配的车次",
                    "试试完整车次（G1）或去掉前缀的车次号（54）。",
                ),
            }
        }
        if open_detail {
            self.select_online_train();
        }
    }

    /// 在线结果的那一行（与本地结果表同一套列 / 列宽）：点行开详情。
    fn online_row_table(
        ui: &mut Ui,
        code: &str,
        date: Date,
        timetable: &TrainTimetable,
        cursor: &mut TableCursor,
        custom: Option<&[columns::TrainColumn]>,
    ) -> bool {
        use columns::TrainColumn as Col;
        let specs = table_specs(custom, Col::auto, Col::spec, table_layout_width(ui));
        let first = timetable
            .first()
            .map(|stop| stop.station.as_str())
            .unwrap_or_default();
        let last = timetable
            .last()
            .map(|stop| stop.station.as_str())
            .unwrap_or_default();
        let kind = if timetable.class_name.is_empty() {
            "-"
        } else {
            timetable.class_name.as_str()
        };
        let day = date_ymd(ymd(date));
        let clicked = result_table(
            ui,
            "train_results",
            &specs,
            Col::key,
            Col::resizable,
            ResultRows {
                count: 1,
                // 12306 能给出这趟车这一刻的停站，就说明当日开行。
                running: 1,
                id: &|_| ONLINE_TRAIN_INDEX,
            },
            cursor,
            false,
            |ui, column, _| match column {
                Col::Status => status_cell(ui, true),
                Col::Code => train_code_cell(ui, code, Some("在线时刻表（12306）")),
                Col::Kind => {
                    ui.add(egui::Label::new(kind).truncate());
                }
                Col::Route => route_cell(ui, first, last),
                // 在线接口没有里程。
                Col::Km => right_label(ui, "-"),
                Col::Days => right_label(ui, format!("{} 天", timetable.days())),
                Col::Date => {
                    ui.label(meta(format!("{day} (在线)")).color(theme::accent(ui)))
                        .on_hover_text("12306 在线查询日期");
                }
            },
        );
        clicked.is_some()
    }

    /// 车站页界面是否值得显示筛选入口。
    fn station_filter_visible(&self) -> bool {
        self.station_options.len() > 1 || self.station_filter_choices.has_choices()
    }

    /// 车站页是否有同城站快捷筛选行。
    fn station_quick_visible(&self) -> bool {
        self.station_options.len() > 1
    }

    /// 车站页是否有激活的筛选条件（同城站未全选，或选了车次条件）。
    fn station_filter_active(&self) -> bool {
        self.station_filter_code.is_active()
            || (self.station_options.len() > 1
                && self.station_selected.len() != self.station_options.len())
    }

    /// 同城站多选行（车站页筛选与快捷入口共用）；返回是否改动。
    fn station_options_row_ui(&mut self, ui: &mut Ui) -> bool {
        if self.station_options.len() <= 1 {
            return false;
        }
        let mut toggle = None;
        let mut select_all = false;
        let mut select_none = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(meta("车站").weak());
            for option in &self.station_options {
                let selected = self.station_selected.contains(&option.index);
                if ui
                    .selectable_label(selected, RichText::new(&option.name).size(theme::FONT_META))
                    .clicked()
                {
                    toggle = Some(option.index);
                }
            }
            ui.add_space(theme::GAP_S);
            if ui.add(egui::Button::new(meta("全选"))).clicked() {
                select_all = true;
            }
            if ui.add(egui::Button::new(meta("全不选"))).clicked() {
                select_none = true;
            }
        });
        if let Some(index) = toggle {
            if !self.station_selected.remove(&index) {
                self.station_selected.insert(index);
            }
            self.reload_station_board();
            true
        } else if select_all {
            self.station_selected = self
                .station_options
                .iter()
                .map(|option| option.index)
                .collect();
            self.reload_station_board();
            true
        } else if select_none {
            self.station_selected.clear();
            self.reload_station_board();
            true
        } else {
            false
        }
    }

    /// 触摸端车站页的快捷入口：只保留同城站多选一行，车次条件仍走底部筛选弹层。
    fn station_quick_ui(&mut self, ui: &mut Ui) -> bool {
        if !self.station_quick_visible() {
            return false;
        }
        ui.add_space(theme::GAP_XS);
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.spacing_mut().button_padding = theme::chip_padding();
            self.station_options_row_ui(ui)
        })
        .inner
    }

    /// 车站页筛选内容：同城站多选 + 车次等级 / 单字头；返回是否有改动。
    fn station_filter_body_ui(&mut self, ui: &mut Ui) -> bool {
        let mut changed = self.station_options_row_ui(ui);
        if self.station_filter_choices.has_choices() {
            if self.station_options.len() > 1 {
                ui.add_space(theme::GAP_XS);
            }
            changed |= code_filter_rows_ui(
                ui,
                &mut self.station_filter_code,
                &self.station_filter_choices,
            );
        }
        changed
    }

    /// 车站页筛选区块（带标题与「清除筛选」），返回是否改动。
    fn station_filter_panel_ui(&mut self, ui: &mut Ui) -> bool {
        if !self.station_filter_visible() {
            return false;
        }
        let active = self.station_filter_active();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.spacing_mut().button_padding = theme::chip_padding();
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.spacing_mut().item_spacing.y = 3.0;
            let mut changed = false;
            if filter_header_ui(ui, active) {
                self.station_selected = self
                    .station_options
                    .iter()
                    .map(|option| option.index)
                    .collect();
                self.station_filter_code.clear();
                self.reload_station_board();
                changed = true;
            }
            changed |= self.station_filter_body_ui(ui);
            changed
        })
        .inner
    }

    fn station_ui(&mut self, ui: &mut Ui, part: TabPart) {
        let bar = self.bottom_bar();
        let screen = self.safe_screen(ui.ctx());
        if part == TabPart::Results {
            self.station_results_ui(ui);
            return;
        }
        let mut clear = false;
        let mut changed = false;
        let mut input_response = None;
        // 和另两页同格式：输入 → 日期（星期 + 今天）→ 模糊 → 清空 → 摘要。
        // 占位符代替了原来的「车站」标签；放不下时自动换行，不再靠预留宽度算。
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            let field_width =
                (ui.available_width() * 0.4).clamp(96.0, theme::QUERY_INPUT_MAX_WIDTH);
            let picked = suggestion_keys(ui, "station_candidates", &self.station_suggestions);
            if let Some(station) = &picked {
                self.station_query = station.clone();
            }
            let response = query_field(
                ui,
                "station",
                Some("station_candidates"),
                &mut self.station_query,
                "车站名",
                field_width,
            );
            self.take_focus(ui, FocusField::Station, &response);
            if response.changed() || picked.is_some() {
                changed = true;
            }
            input_response = Some(response);
            // 只报「查的是哪一站、选了几个站」：经停条数在下面那行 `● N ○ M` 里已有。
            let summary = self
                .station_board_for
                .as_ref()
                .filter(|_| !bar)
                .map(|title| {
                    if self.station_options.len() > 1 {
                        format!("{} · {} 站", title, self.station_selected.len())
                    } else {
                        title.clone()
                    }
                });
            // 「模糊」是「怎么匹配这个输入」的开关，紧跟着输入框；触摸屏也放这儿
            // （底栏只剩清空与计数）。清空在触摸端归底栏。
            let tail = query_row_tail(
                ui,
                &mut self.dates.station,
                "station_date",
                Some(FuzzyToggle {
                    value: &mut self.station_fuzzy,
                    label: "模糊站名",
                    tip: "模糊搜索：按城市/同城组匹配，包含同城所有车站",
                }),
                !bar && !self.station_query.trim().is_empty(),
                summary,
            );
            changed |= tail.fuzzy_changed || tail.date_changed;
            clear = tail.cleared;
            if !bar {
                column_picker(
                    ui,
                    ColumnTable {
                        salt: "station_board",
                        title: "车站",
                        picked: &mut self.station_columns,
                        auto: columns::StationColumn::auto(
                            ui.available_width(),
                            self.station_selected.len() > 1,
                        ),
                    },
                    columns::StationColumn::ALL,
                    columns::StationColumn::spec,
                    screen,
                );
            }
        });
        if clear {
            self.station_query.clear();
            self.station_suggestions.clear();
            self.station_options.clear();
            self.station_selected.clear();
            self.station_filter_code.clear();
            self.station_board_for = None;
            self.clear_station_board();
            self.filter_sheet_open = false;
            self.focus_request = Some(FocusField::Station);
        } else if changed {
            self.refresh_station();
        }

        if let Some(input) = input_response {
            let picked = candidates_popup(
                ui,
                &input,
                "station_candidates",
                &self.station_suggestions,
                self.station_board_for.as_deref(),
            );
            if let Some(station) = picked {
                self.station_query = station;
                self.refresh_station();
            } else if input.has_focus()
                && !popup_open(ui, "station_candidates")
                && enter_pressed(ui)
            {
                self.enter_or_open(ui.ctx(), Tab::Station);
            }
        }

        // 筛选入口：桌面左栏 / 竖排结果上方；触摸端改用底栏「筛选」弹层。
        if part == TabPart::Controls && self.rail_on {
            if self.station_filter_visible() {
                rail_divider(ui);
                let changed = self.station_filter_panel_ui(ui);
                if changed {
                    self.table_cursor.reveal = true;
                }
            }
        } else if part == TabPart::Stacked && bar {
            if self.station_quick_visible() && self.station_quick_ui(ui) {
                self.table_cursor.reveal = true;
            }
        } else if part == TabPart::Controls && bar && !self.rail_on && self.station_quick_visible()
        {
            if self.station_quick_ui(ui) {
                self.table_cursor.reveal = true;
            }
        } else if part == TabPart::Stacked && !bar && self.station_filter_visible() {
            if self.station_wide_band(ui) {
                // 左栏收起后结果区变宽：筛选与排序 / 计数并排成两栏，少占表格高度。
                ui.add_space(theme::GAP_XS);
                ui.columns(2, |columns| {
                    if self.station_filter_panel_ui(&mut columns[0]) {
                        self.table_cursor.reveal = true;
                    }
                    let (running, not_running) = self.running_split();
                    let row_count = running + not_running;
                    let mut sort_changed = false;
                    if row_count > 1 {
                        sort_changed = sort_chips(
                            &mut columns[1],
                            &mut self.station_sort,
                            &STATION_SORT_OPTIONS,
                            &[],
                        );
                    }
                    if row_count > 0 {
                        columns[1].add_space(theme::GAP_S);
                        counts_line(&mut columns[1], None, running, not_running);
                    }
                    if sort_changed {
                        self.table_cursor.reveal = true;
                    }
                });
            } else {
                ui.add_space(theme::GAP_XS);
                if self.station_filter_panel_ui(ui) {
                    self.table_cursor.reveal = true;
                }
            }
        }

        if part == TabPart::Stacked {
            self.station_results_ui(ui);
        }
    }

    /// 按车站的结果半页：空状态或按到达时刻排序的停站表。
    fn station_results_ui(&mut self, ui: &mut Ui) {
        ui.add_space(theme::GAP_S);
        if self.station_board_for.is_none() {
            if self.station_query.trim().is_empty() {
                empty_state(
                    ui,
                    "车站",
                    "输入车站名或城市名，查询在该站/同城停靠的列车。",
                );
            } else {
                empty_state(
                    ui,
                    "没有找到这个车站或同城组",
                    "点输入框从候选站里挑一个；模糊模式下输入城市名可查同城所有车站。",
                );
            }
            return;
        }
        if self.station_selected.is_empty() {
            empty_state(ui, "未选择车站", "在车站筛选里勾选至少一个车站。");
            return;
        }
        if self.station_board.is_empty() {
            empty_state(ui, "所选车站暂无经停列车", "换一个车站，或检查数据库。");
            return;
        }
        let filtered_board: Vec<&StationStop> = self
            .station_board
            .iter()
            .filter(|stop| self.station_filter_code.matches_row(*stop))
            .collect();
        if filtered_board.is_empty() {
            empty_state(ui, "当前筛选没有车次", "调整筛选条件，或清除筛选。");
            return;
        }

        let (mut running, mut not_running): (Vec<&StationStop>, Vec<&StationStop>) = filtered_board
            .into_iter()
            .partition(|stop| stop.state == lltdb::date::RunState::Running);
        let row_count = running.len() + not_running.len();
        sort_station(&mut running, self.station_sort);
        sort_station(&mut not_running, self.station_sort);
        let cursor_row = {
            let before: Vec<&StationStop> =
                running.iter().chain(not_running.iter()).copied().collect();
            self.table_cursor
                .row
                .and_then(|row| before.get(row))
                .map(|stop| (stop.train_index, stop.station.clone()))
        };
        // 和站站页一样：桌面端「排序 + 计数」并排一行，窄了计数自动换行；
        // 触摸屏两者都在底栏，这里不画。左栏收起后的两栏带已在上面画过排序与计数。
        let mut sort_changed = false;
        if !self.bottom_bar() && !self.station_wide_band(ui) {
            ui.horizontal_wrapped(|ui| {
                if row_count > 1 {
                    sort_changed =
                        sort_chips(ui, &mut self.station_sort, &STATION_SORT_OPTIONS, &[]);
                    ui.add_space(theme::GAP_S);
                }
                counts_line(ui, None, running.len(), row_count - running.len());
            });
            ui.add_space(theme::GAP_XS);
        }
        if sort_changed {
            sort_station(&mut running, self.station_sort);
            sort_station(&mut not_running, self.station_sort);
        }
        let rows: Vec<&StationStop> = running.iter().chain(not_running.iter()).copied().collect();
        let running_count = running.len();
        if sort_changed {
            self.table_cursor.reveal = true;
        }
        if let Some((train, station)) = cursor_row
            && let Some(index) = rows
                .iter()
                .position(|stop| stop.train_index == train && stop.station == station)
        {
            self.table_cursor.row = Some(index);
        }
        let show_station = self.station_selected.len() > 1;
        let clicked = Self::station_rows_table(
            ui,
            &rows,
            running_count,
            &mut self.table_cursor,
            self.via_page_open,
            "station_board",
            show_station,
            self.station_columns.as_deref(),
        );
        if let Some(index) = clicked {
            self.select_train(index);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn station_rows_table(
        ui: &mut Ui,
        rows: &[&StationStop],
        running_count: usize,
        cursor: &mut TableCursor,
        through_modal: bool,
        salt: &str,
        show_station: bool,
        custom: Option<&[columns::StationColumn]>,
    ) -> Option<i64> {
        use columns::StationColumn as Col;
        let specs = table_specs(
            custom,
            |width| Col::auto(width, show_station),
            Col::spec,
            table_layout_width(ui),
        );
        result_table(
            ui,
            salt,
            &specs,
            Col::key,
            Col::resizable,
            ResultRows {
                count: rows.len(),
                running: running_count,
                id: &|index| rows[index].train_index,
            },
            cursor,
            through_modal,
            |ui, column, index| {
                let stop = rows[index];
                let running = index < running_count;
                let route = format!("{} → {} · 全程车次 {}", stop.first, stop.last, stop.code);
                // 车站页的查询日是**到站日**（按「当日在本站有车」归类）：到达不再标
                // 「+N 天」，只有跨零点的发车（23:57 到、00:08 发）才是第二天。
                // 行程第几天仍看 `第 N 天` 那一列。
                let (_, depart_on) = stop.minutes_on_arrival_date();
                match column {
                    Col::Status => status_cell(ui, running),
                    Col::Code => train_code_cell(ui, &stop.display_train, Some(route.as_str())),
                    Col::Station => station_name_cell(ui, &stop.station),
                    Col::Arrive => time_cell(ui, &stop.arrive, 0),
                    Col::Depart => time_cell(ui, &stop.depart, depart_on / (24 * 60)),
                    Col::Dwell => right_label(ui, format!("{} 分", stop.dwell_min)),
                    Col::Day => right_label(ui, format!("第 {} 天", stop.arrive_day())),
                    Col::Km => right_label(ui, format!("{} km", stop.km)),
                    Col::Kind => {
                        ui.add(egui::Label::new(&stop.kind).truncate());
                    }
                    Col::Route => route_cell(ui, &stop.first, &stop.last),
                }
            },
        )
    }

    /// 站站表格视图是否值得显示筛选入口。
    fn od_filter_visible(&self) -> bool {
        self.od_has_filter_choices()
    }

    /// 站站表格是否有同城出发 / 到达快捷筛选。
    fn od_station_quick_visible(&self) -> bool {
        self.od_from_options.len() > 1 || self.od_to_options.len() > 1
    }

    /// 清理与另一侧不兼容的出发 / 到达选择，并返回两侧可用站集合。
    fn od_filter_availability(&mut self) -> OdFilterAvailability {
        let mut to = od_to_available(&self.od_results, self.od_filter_from.as_deref());
        let mut changed = false;
        if self
            .od_filter_to
            .as_ref()
            .is_some_and(|name| !to.contains(name))
        {
            self.od_filter_to = None;
            changed = true;
        }
        let mut from = od_from_available(&self.od_results, self.od_filter_to.as_deref());
        if self
            .od_filter_from
            .as_ref()
            .is_some_and(|name| !from.contains(name))
        {
            self.od_filter_from = None;
            from = od_from_available(&self.od_results, self.od_filter_to.as_deref());
            to = od_to_available(&self.od_results, None);
            changed = true;
        }
        OdFilterAvailability { from, to, changed }
    }

    /// 站站表格是否有激活的筛选条件。
    fn od_filter_active(&self) -> bool {
        self.od_filter_from.is_some()
            || self.od_filter_to.is_some()
            || self.od_filter_code.is_active()
    }

    /// 触摸端站站表格上方的快捷入口：只放出发 / 到达车站 chips。
    ///
    /// 默认收成一行摘要（出发：全部 / 到达：全部），点开才铺完整 chips；
    /// 车次等级 / 单字头仍由底栏「筛选」弹层负责。
    fn od_station_quick_ui(&mut self, ui: &mut Ui) -> bool {
        if !self.od_station_quick_visible() {
            return false;
        }
        let availability = self.od_filter_availability();
        let mut changed = availability.changed;
        let active = self.od_filter_active();
        ui.add_space(theme::GAP_XS);
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.spacing_mut().button_padding = theme::chip_padding();
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.spacing_mut().item_spacing.y = 3.0;
            if !self.od_filter_open {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::GAP_S;
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (label, picked) in [
                        ("出发", self.od_filter_from.as_deref()),
                        ("到达", self.od_filter_to.as_deref()),
                    ] {
                        let text = format!("{label}：{}", picked.unwrap_or("全部"));
                        if ui
                            .add(egui::Button::new(
                                RichText::new(text).size(theme::FONT_META),
                            ))
                            .clicked()
                        {
                            self.od_filter_open = true;
                        }
                    }
                    if active && ui.add(egui::Button::new(meta("清除筛选"))).clicked() {
                        self.od_filter_from = None;
                        self.od_filter_to = None;
                        self.od_filter_code.clear();
                        self.od_filter_open = false;
                        changed = true;
                    }
                });
            } else {
                let mut drew = false;
                if self.od_from_options.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        changed |= Self::filter_chips(
                            ui,
                            "出发",
                            &self.od_from_options,
                            &availability.from,
                            &mut self.od_filter_from,
                        );
                    });
                    drew = true;
                }
                if self.od_to_options.len() > 1 {
                    if drew {
                        ui.add_space(theme::GAP_XS);
                    }
                    ui.horizontal_wrapped(|ui| {
                        changed |= Self::filter_chips(
                            ui,
                            "到达",
                            &self.od_to_options,
                            &availability.to,
                            &mut self.od_filter_to,
                        );
                    });
                    drew = true;
                }
                if active || self.od_filter_open {
                    if drew {
                        ui.add_space(theme::GAP_XS);
                    }
                    ui.horizontal_wrapped(|ui| {
                        if active && ui.add(egui::Button::new(meta("清除筛选"))).clicked() {
                            self.od_filter_from = None;
                            self.od_filter_to = None;
                            self.od_filter_code.clear();
                            self.od_filter_open = false;
                            changed = true;
                        }
                        if ui.add(egui::Button::new(meta("收起"))).clicked() {
                            self.od_filter_open = false;
                        }
                    });
                }
            }
        });
        changed
    }

    /// 站站筛选内容（车次等级 / 字头 + 同城出发 / 到达站），返回是否有改动。
    fn od_filter_body_ui(&mut self, ui: &mut Ui) -> bool {
        let availability = self.od_filter_availability();
        let mut changed = availability.changed;
        let mut drew_any = false;
        if self.od_filter_choices.has_choices() {
            changed |= code_filter_rows_ui(ui, &mut self.od_filter_code, &self.od_filter_choices);
            drew_any = true;
        }
        if self.od_from_options.len() > 1 {
            if drew_any {
                ui.add_space(theme::GAP_XS);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                ui.spacing_mut().item_spacing.y = 3.0;
                changed |= Self::filter_chips(
                    ui,
                    "出发",
                    &self.od_from_options,
                    &availability.from,
                    &mut self.od_filter_from,
                );
            });
            drew_any = true;
        }
        if self.od_to_options.len() > 1 {
            if drew_any {
                ui.add_space(theme::GAP_XS);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                ui.spacing_mut().item_spacing.y = 3.0;
                changed |= Self::filter_chips(
                    ui,
                    "到达",
                    &self.od_to_options,
                    &availability.to,
                    &mut self.od_filter_to,
                );
            });
        }
        changed
    }

    /// 站站筛选区块（带标题与「清除筛选」），返回是否改动。
    fn od_filter_panel_ui(&mut self, ui: &mut Ui) -> bool {
        if !self.od_filter_visible() {
            return false;
        }
        let active = self.od_filter_active();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.spacing_mut().button_padding = theme::chip_padding();
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.spacing_mut().item_spacing.y = 3.0;
            let mut changed = false;
            if filter_header_ui(ui, active) {
                self.od_filter_from = None;
                self.od_filter_to = None;
                self.od_filter_code.clear();
                changed = true;
            }
            changed |= self.od_filter_body_ui(ui);
            changed
        })
        .inner
    }

    fn od_ui(&mut self, ui: &mut Ui, part: TabPart) {
        if part == TabPart::Results {
            self.od_view_ui(ui);
            return;
        }
        let bar = self.bottom_bar();
        let screen = self.safe_screen(ui.ctx());
        // 左栏收起后结果区变宽：站站两个输入框不必再撑到 460 点，否则尾部的日期 /
        // 模糊 / 清空 / 列设置会被挤到第二行（只剩一颗按钮单占一行，白费高度）。
        let wide_controls = part == TabPart::Stacked && self.results_controls_in_columns(ui);
        // 输入行只放「出发框 ⇌ 到达框」（模糊挪到日期那一行，见下）。站名最长 5 个
        // 汉字（5 × 15 点 = 75），所以输入框下限取 96 点。
        let swap_width = theme::control_height();
        let mut changed = false;
        // 候选站下拉要贴在被编辑 / 没解析出来的那个输入框下面，所以留着两个 Response。
        let mut from_response = None;
        let mut to_response = None;
        // 选完出发站（候选或回车）后把焦点交给到达框；到达框里已经有字时只在回车时跳。
        let mut focus_to = false;
        // 触摸屏上「清空 / 计数」在底栏（`od_bar`），这里只有输入框、交换按钮、日期与模糊。
        // 它们排在同一条流里：宽屏一行放得下就并排（右边本来也是空着），放不下时
        // `horizontal_wrapped` 自动换到下一行，窄屏仍是原来的两行。输入框这一组自己
        // 不换行——`出发 ⇌ 到达` 必须并排，拆开会让到达框单独掉到下一行。
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                // 输入框宽度按「模糊之后还剩多少」现算：侧栏（横屏左栏）本来就窄，
                // 用估算常量会算多半行，到达框就被挤到下一行去了。
                // TextEdit 的 `desired_width` 不含它自己的左右内边距（合计约 8 点），
                // 所以每个框要多预留一份，否则两个框加起来会超出这一行。
                const INPUT_CHROME: f32 = 10.0;
                let rest = ui.available_width();
                let max_field = if wide_controls {
                    (rest * 0.22).clamp(140.0, 340.0)
                } else {
                    theme::QUERY_INPUT_MAX_WIDTH
                };
                let field_width = ((rest - swap_width - theme::GAP_S * 2.0) / 2.0 - INPUT_CHROME)
                    .clamp(96.0, max_field);
                // 两个框不再带标签：占位符已经说明了是出发站还是到达站，省下的宽度给输入。
                let picked = suggestion_keys(ui, "od_candidates_from", &self.od_suggestions);
                let from_picked = picked.is_some();
                if let Some(station) = &picked {
                    self.od_from = station.clone();
                }
                let from = query_field(
                    ui,
                    "od-from",
                    Some("od_candidates_from"),
                    &mut self.od_from,
                    "出发站",
                    field_width,
                );
                self.take_focus(ui, FocusField::OdFrom, &from);
                if from.changed() || picked.is_some() {
                    self.od_last = OdField::From;
                    changed = true;
                }
                from_response = Some(from.clone());
                // 在出发框按 Enter / 软键盘「下一项」：焦点直接落到到达框。
                // 候选列表开着时 Enter 归列表（选中高亮项），不跳格。
                let advance =
                    !popup_open(ui, "od_candidates_from") && from.has_focus() && enter_pressed(ui);
                // 从候选里挑好了出发站、到达框还空着：接着让用户填到达站。
                if advance || (from_picked && self.od_to.trim().is_empty()) {
                    focus_to = true;
                }

                // 交换放在两个框中间：箭头方向就是「对调」的意思。
                // 字号按「字形行高 + 按钮内边距 ≤ 控件高度」反推，而不是写死 22 点：
                // 写死时桌面（控件 30 点、按钮内边距 5+5）会被撑到 36 点，整行就对不齐。
                let glyph = swap_glyph_size(ui, swap_width);
                let swap = ui
                    .add(
                        egui::Button::new(RichText::new("⇌").size(glyph))
                            .min_size(egui::vec2(swap_width, swap_width))
                            .wrap_mode(egui::TextWrapMode::Extend),
                    )
                    .on_hover_text("对调出发站与到达站");
                if swap.clicked() {
                    std::mem::swap(&mut self.od_from, &mut self.od_to);
                    changed = true;
                }

                let picked = suggestion_keys(ui, "od_candidates_to", &self.od_suggestions);
                if let Some(station) = &picked {
                    self.od_to = station.clone();
                }
                let to = query_field(
                    ui,
                    "od-to",
                    Some("od_candidates_to"),
                    &mut self.od_to,
                    "到达站",
                    field_width,
                );
                self.take_focus(ui, FocusField::OdTo, &to);
                if to.changed() || picked.is_some() {
                    self.od_last = OdField::To;
                    changed = true;
                }
                to_response = Some(to.clone());
            });
            // 清空：两个站名与两侧筛选一起还原，触摸端在底栏（`od_bar`）。
            let can_clear = !self.od_from.trim().is_empty()
                || !self.od_to.trim().is_empty()
                || self.od_filter_from.is_some()
                || self.od_filter_to.is_some();
            let tail = query_row_tail(
                ui,
                &mut self.dates.od,
                "od_date",
                Some(FuzzyToggle {
                    value: &mut self.od_fuzzy,
                    label: "模糊站名",
                    tip: "模糊搜索：出发/到达按城市或同城组匹配所有车站",
                }),
                !bar && can_clear,
                None,
            );
            changed |= tail.fuzzy_changed || tail.date_changed;
            if tail.cleared {
                self.clear_od();
            }
            if !bar {
                let auto = self.od_auto_columns(ui.available_width());
                column_picker(
                    ui,
                    ColumnTable {
                        salt: "od_results",
                        title: "站站",
                        picked: &mut self.od_columns,
                        auto,
                    },
                    columns::OdColumn::ALL,
                    columns::OdColumn::spec,
                    screen,
                );
            }
        });
        if focus_to {
            focus_query_field(ui.ctx(), egui::Id::unique("od-to"), &self.od_to);
        }
        if changed {
            self.refresh_od();
        }

        if let Some(message) = &self.od_message {
            ui.add_space(theme::GAP_XS);
            ui.label(meta(message).weak());
        }

        // 候选站：贴在「没解析出来」的那个输入框下方，和车站页同一套下拉。
        // 原来是在这里铺两排 chip（同城组 + 候选站），解析不出结果时会把结果区往下压。
        if let Some(field) = self.od_missing {
            let (input, salt) = match field {
                OdField::From => (from_response, "od_candidates_from"),
                OdField::To => (to_response.clone(), "od_candidates_to"),
            };
            if let Some(input) = input {
                let picked = candidates_popup(ui, &input, salt, &self.od_suggestions, None);
                if let Some(station) = picked {
                    match field {
                        OdField::From => self.od_from = station,
                        OdField::To => self.od_to = station,
                    }
                    self.od_last = field;
                    self.refresh_od();
                    // 出发站从候选里挑定、到达框还空着：顺手把焦点交给到达框，
                    // 键盘保持弹出（选完就收会让用户还得再点一下）。
                    if field == OdField::From && self.od_to.trim().is_empty() {
                        focus_query_field(ui.ctx(), egui::Id::unique("od-to"), &self.od_to);
                    }
                }
            }
            // 还在填第一站：候选画完继续往下画空状态。
            // 两站都有字时这里只是兜底，画完就收。
            if !self.od_to.trim().is_empty() {
                return;
            }
        }

        // 到达框里按 Enter（且没有候选列表挡着）：直接打开第一条直达车次。
        if to_response.as_ref().is_some_and(egui::Response::has_focus)
            && !popup_open(ui, "od_candidates_to")
            && enter_pressed(ui)
        {
            self.enter_or_open(ui.ctx(), Tab::Od);
        }

        // 桌面左栏：竖着分区摆（查询 / 视图 / 筛选 / 在线 / 统计），不再把每一件都平铺
        // 在一行里。横屏控件列不走这里——那边高度最紧，仍旧紧凑平铺。
        if part == TabPart::Controls && self.rail_on {
            self.od_rail_sections(ui);
            if self.od_view == OdView::Route {
                self.od_rail_route_sections(ui);
                return;
            }
        } else if part == TabPart::Controls && self.od_view == OdView::Route {
            // 横屏控件列：路线筛选放这里，结果列就只剩结果。
            ui.add_space(theme::GAP_S);
            ui.separator();
            ui.add_space(theme::GAP_XS);
            let sort_here = !self.bottom_bar();
            // 横屏控件列高度最紧：参数折成一行摘要。
            route::controls_ui(ui, &mut self.route_state, sort_here, true);
            // 在线开关不在这里：触摸屏的底栏（`od_bar`）已经有一份，再画一次就是
            // 同一列里两个勾选框（表格视图也只有底栏那一个）。
            return;
        }

        // 「路线」视图和表格互斥：空状态、「出发 / 到达」筛选 chips 都是给表格的，
        // 路线自己管那一半（它有直达也可能有换乘，不能按 `od_results` 判）。
        if self.od_view == OdView::Route {
            if part == TabPart::Stacked {
                self.od_route_ui(ui);
            }
            return;
        }

        if self.od_results.is_empty() {
            // 横屏的控件列不重复写空状态：右边结果区已经写着同一句话（那个区域
            // 折叠后就是整块结果区，所以它必须自己说清楚）。
            if part == TabPart::Stacked && self.od_message.is_none() {
                empty_state(ui, "站站查询", "输入出发站和到达站，查询直达车次。");
            }
            return;
        }

        if self.od_filter_visible() {
            if part == TabPart::Controls && self.rail_on {
                rail_divider(ui);
                if self.od_filter_panel_ui(ui) {
                    self.table_cursor.reveal = true;
                }
            } else if part == TabPart::Stacked && !bar {
                if self.od_wide_controls(ui) {
                    // 桌面左栏收起后结果区变宽：筛选、排序、在线并排成三栏。
                    ui.add_space(theme::GAP_XS);
                    let show_sort = self
                        .od_results
                        .iter()
                        .filter(|hit| self.od_filtered(hit))
                        .count()
                        > 1;
                    self.od_wide_controls_ui(ui, show_sort);
                } else {
                    ui.add_space(theme::GAP_XS);
                    if self.od_filter_panel_ui(ui) {
                        self.table_cursor.reveal = true;
                    }
                }
            }
        }

        if bar && self.od_station_quick_visible() {
            let show_quick =
                part == TabPart::Stacked || (part == TabPart::Controls && !self.rail_on);
            if show_quick && self.od_station_quick_ui(ui) {
                self.table_cursor.reveal = true;
            }
        }

        if part == TabPart::Controls && self.rail_on {
            self.od_rail_online(ui);
        }
        if part == TabPart::Stacked {
            self.od_results_ui(ui);
        }
    }

    /// 桌面左栏收起后的站站筛选带：车次条件 / 出发到达 / 排序与在线并排三栏。
    ///
    /// 多栏只在足够宽时走（[`Self::od_wide_controls`]）；窄栏 / 触摸屏仍按原来的
    /// 两行铺或弹层。排序与在线开关也在这里画，结果区不再重复一份。
    fn od_wide_controls_ui(&mut self, ui: &mut Ui, show_sort: bool) {
        let availability = self.od_filter_availability();
        let mut changed = availability.changed;
        let had_filter = self.od_filter_active();
        let mut sort_changed = false;
        ui.columns(3, |columns| {
            for column in columns.iter_mut().take(2) {
                column.spacing_mut().interact_size.y = theme::chip_height();
                column.spacing_mut().button_padding = theme::chip_padding();
                column.spacing_mut().item_spacing.x = theme::GAP_XS;
                column.spacing_mut().item_spacing.y = 3.0;
            }
            if self.od_filter_choices.has_choices() {
                changed |= code_filter_rows_ui(
                    &mut columns[0],
                    &mut self.od_filter_code,
                    &self.od_filter_choices,
                );
            }
            if self.od_from_options.len() > 1 {
                columns[1].horizontal_wrapped(|ui| {
                    changed |= Self::filter_chips(
                        ui,
                        "出发",
                        &self.od_from_options,
                        &availability.from,
                        &mut self.od_filter_from,
                    );
                });
            }
            if self.od_to_options.len() > 1 {
                if self.od_from_options.len() > 1 {
                    columns[1].add_space(theme::GAP_XS);
                }
                columns[1].horizontal_wrapped(|ui| {
                    changed |= Self::filter_chips(
                        ui,
                        "到达",
                        &self.od_to_options,
                        &availability.to,
                        &mut self.od_filter_to,
                    );
                });
            }
            columns[2].horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                if show_sort {
                    sort_changed = sort_chips(
                        ui,
                        &mut self.od_sort,
                        od_sort_options(self.online_enabled),
                        &[(SortKey::Fare, OD_FARE_SORT_TIP)],
                    );
                }
                online_toggle(ui, &mut self.online_enabled, &mut self.online);
                if self.online_enabled {
                    online_status(ui, &mut self.online);
                }
                if had_filter && ui.add(egui::Button::new(meta("清除筛选"))).clicked() {
                    self.od_filter_from = None;
                    self.od_filter_to = None;
                    self.od_filter_code.clear();
                    changed = true;
                }
            });
        });
        if sort_changed || changed {
            self.table_cursor.reveal = true;
        }
    }

    /// 桌面左栏的分区：视图切换、当前视图的筛选、在线查询。
    ///
    /// 竖着排是为了「一件配置一个位置」：左栏高度富余，平铺成一行反而要横向找。
    /// 灰标题不单独占一行——跟它管的控件并在一行里，省下的高度留给结果表。
    fn od_rail_sections(&mut self, ui: &mut Ui) {
        ui.add_space(theme::GAP_S);
        ui.separator();
        ui.add_space(theme::GAP_XS);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.label(meta("视图").weak());
            ui.add_space(theme::GAP_XS);
            for (view, label) in [(OdView::Table, "表格"), (OdView::Route, "路线")] {
                if ui
                    .selectable_label(self.od_view == view, meta(label))
                    .on_hover_text(match view {
                        OdView::Table => "表格视图：显示直达车次",
                        OdView::Route => "路线视图（含中转路线）",
                    })
                    .clicked()
                {
                    self.od_view = view;
                }
            }
        });
    }

    /// 路线视图在左栏里的下半段：筛选 → 在线。
    ///
    /// 表格视图的「出发 / 到达」chips 由它自己的路径画，所以只共用后半段。
    fn od_rail_route_sections(&mut self, ui: &mut Ui) {
        rail_divider(ui);
        let sort_here = !self.bottom_bar();
        // 桌面左栏高度富余：两行参数铺开，不折叠。
        route::controls_ui(ui, &mut self.route_state, sort_here, false);
        self.od_rail_online(ui);
    }

    /// 左栏的「在线查询」：勾选框与状态（更新时刻 / 查询中 / 失败）并在一行。
    ///
    /// 原来「在线」灰标题单独一行、勾选框一行、状态再一行，左栏最松的一块只是
    /// 一个开关；现在只有分隔线 + 一行。
    fn od_rail_online(&mut self, ui: &mut Ui) {
        rail_divider(ui);
        ui.horizontal_wrapped(|ui| {
            online_toggle(ui, &mut self.online_enabled, &mut self.online);
            if self.online_enabled {
                ui.add_space(theme::GAP_S);
                online_status(ui, &mut self.online);
            }
        });
    }

    /// 站站页下半部分：按当前视图画直达车次表格或路线。
    ///
    /// 表格与路线共用上半部分的查询条件，这里只换下面那一块；详情栏、顶栏、
    /// 底栏都不受影响。
    fn od_view_ui(&mut self, ui: &mut Ui) {
        match self.od_view {
            OdView::Table => self.od_results_ui(ui),
            OdView::Route => self.od_route_ui(ui),
        }
    }

    /// 站站页的「路线」视图。
    ///
    /// 一趟直达就是一段，含中转按方案里的段数；卡片排版、展开经停站在 [`route`] 里，
    /// 这里只管两件事：没结果时的空状态（与表格那一半同一套口径），
    /// 以及把站站结果摊成路线清单。
    ///
    /// 数据只有本地库：12306 补录的行没有 `train_index`，摊不成段，不画在这里。
    fn od_route_ui(&mut self, ui: &mut Ui) {
        // 「换乘等待上限」是查询参数：改了要重跑一次中转搜索，不能只重画。
        if self.route_state.take_params_dirty() {
            self.od_transfers_ready = false;
        }
        if !self.od_transfers_ready {
            self.refresh_od_transfers();
        }
        if self.od_results.is_empty() && self.od_transfers.is_empty() {
            ui.add_space(theme::GAP_XS);
            match self.od_message.as_deref() {
                Some(message) => empty_state(ui, "站站", message),
                None => empty_state(ui, "路线", "输入出发站和到达站，查出可以走的行程。"),
            }
            return;
        }
        self.ensure_od_fares();
        let routes = self.od_routes();
        let date = self.dates.get(Tab::Od);
        // 侧栏（桌面左栏 / 横屏控件列）已经画过这些控件时，结果列不再重复；
        // 触摸屏的在线开关在底栏（`od_bar`），这里也不重复。
        if !self.side_controls && !self.bottom_bar() {
            ui.horizontal_wrapped(|ui| {
                online_toggle(ui, &mut self.online_enabled, &mut self.online);
                if self.online_enabled {
                    online_status(ui, &mut self.online);
                }
            });
            ui.add_space(theme::GAP_XS);
        }
        // 在线查询：只查主站对 + 排序前几张中转卡 + 用户点开的卡（`route::online_keys`）。
        // 集合不随滚动变化；也不跟在线数据变，所以这里传 `None`（按本地参考价排），
        // 排序键里的实时价不会反过来改集合。身份（起终站 + 日期）变了才换代。
        let online_view = if self.online_enabled {
            let mut keys: Vec<crate::online::Key> = Vec::new();
            let mut query = None;
            if let (Some(from), Some(to)) =
                (self.od_from_stations.first(), self.od_to_stations.first())
            {
                keys.push(crate::online::Key {
                    from: from.clone(),
                    to: to.clone(),
                    date,
                });
                query = Some(crate::online::QueryId {
                    from: from.clone(),
                    to: to.clone(),
                    date,
                });
            }
            keys.extend(route::online_keys(&routes, &self.route_state, date));
            let aliases = self.od_online_aliases();
            match query {
                Some(query) => {
                    self.online
                        .sync(ui.ctx(), self.db.as_ref(), true, query, &keys, &aliases);
                }
                None => self.online.cancel(),
            }
            Some(route::OnlineView {
                queries: &self.online,
                date,
            })
        } else {
            self.online.cancel();
            None
        };
        if self.od_truncated {
            // 与表格上方那句同一口径：截断发生在 `lltdb` 里，开场就交代一声。
            ui.label(
                meta(format!(
                    "直达车次超过 {OD_RESULT_LIMIT} 趟，只显示前 {OD_RESULT_LIMIT} 趟"
                ))
                .weak(),
            );
            ui.add_space(theme::GAP_XS);
        }
        // 控件在侧栏里就什么都不画；触摸屏的排序在底栏（`action_bar`），卡片上方也不画。
        let header = if self.side_controls {
            route::CardHeader::None
        } else if self.bottom_bar() {
            route::CardHeader::WindowOnly
        } else {
            route::CardHeader::Full
        };
        let action = route::cards_ui(
            ui,
            &routes,
            &mut self.route_state,
            self.db.as_ref(),
            online_view,
            header,
        );
        if action.retry_online {
            self.online.retry();
        }
        if let Some(index) = action.open_train {
            self.select_train(index);
        }
    }

    /// 路线视图的数据：站站结果 + 中转方案 → 路线清单。
    ///
    /// 顺序与表格一致（开行的在前，两组各自按当前排序），所以表格 ↔ 路线切来切去
    /// 不会洗牌。直达与中转混在一起交给 [`route::cards_ui`]：那里按窗口筛，
    /// 直达一条不删，中转只留同一发车档内不受支配的（见 `route::pareto_transfers`）。
    fn od_routes(&self) -> Vec<route::Route> {
        let mut routes = route::from_od_results(&self.od_results, &self.od_fares);
        routes.extend(
            self.od_transfers
                .iter()
                .map(|plan| route::Route::from_plan(plan, &self.od_fares)),
        );
        routes
    }

    /// 12306 的余票接口按城市返回，同城各站共用一板车次：同一侧只查一个代表站，
    /// 其余同城站归到它，缓存键与查询都归一。表格与路线视图共用这一份。
    fn od_online_aliases(&self) -> HashMap<String, String> {
        let mut aliases = HashMap::new();
        if let Some(first) = self.od_from_stations.first() {
            for name in &self.od_from_stations {
                aliases.insert(name.clone(), first.clone());
            }
        }
        if let Some(first) = self.od_to_stations.first() {
            for name in &self.od_to_stations {
                aliases.insert(name.clone(), first.clone());
            }
        }
        aliases
    }

    /// 站站自动列：在线查询关着时不摆余票列，避免空列占地方。
    fn od_auto_columns(&self, width: f32) -> Vec<columns::OdColumn> {
        let mut picked = columns::OdColumn::auto(width);
        if !self.online_enabled {
            picked.retain(|column| !column.is_ticket());
        }
        picked
    }

    /// 在线查询关掉时，把「按票价」退回默认的出发时间排序（按钮已经隐藏）。
    fn normalize_od_sort(&mut self) {
        if !self.online_enabled && self.od_sort.key == SortKey::Fare {
            self.od_sort = SortState::default();
        }
    }

    /// 用 12306 结果补齐「本地库没有的车次」。
    ///
    /// 12306 的余票接口按**城市**返回：查北京丰台→上海松江，整板里也包含
    /// 北京南→上海虹桥、北京→上海这些车次，每一行带自己的实际上下车站。
    /// 所以只补「实际上下车站都在查询城市组内」的车次，并按
    /// `(车次, 上车站, 下车站)` 去重——不能按查询站对补，否则同城查询会把
    /// 同一趟车复制到每个站对上，还会给它安上并不经停的站名。
    ///
    /// 只新增在线独有车次；两边都有的车次仍保留本地行，不用在线行覆盖。
    /// 合成行的 `train_index = ONLINE_TRAIN_INDEX`：本地没有这趟车，点击时用行自己的
    /// 车次号开在线详情（见 `od_pick` / `open_online_train`），不能当本地下标用。
    #[allow(clippy::too_many_arguments)]
    fn od_online_rows(
        online: &OnlineQueries,
        date: Date,
        local: &[&OdResult],
        from_group: &[String],
        to_group: &[String],
        keys: &[crate::online::Key],
        from_filter: Option<&str>,
        to_filter: Option<&str>,
        code_filter: TrainCodeFilter,
    ) -> Vec<OdResult> {
        let mut extra = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for key in keys {
            let Some(rows) = online.rows_for(date, &key.from, &key.to) else {
                continue;
            };
            for (code, row) in rows {
                if !online_row_in_groups(&row.ticket, from_group, to_group) {
                    continue;
                }
                // 余票板里停运 / 暂停发售的占位行不能补成「当日开行」的新车次。
                if !row.ticket.is_running() {
                    continue;
                }
                let from = row.ticket.from_station_name.trim();
                let to = row.ticket.to_station_name.trim();
                if local.iter().any(|hit| {
                    hit.from_station == from && hit.to_station == to && od_matches_code(hit, code)
                }) {
                    continue;
                }
                if !seen.insert((code.clone(), from.to_owned(), to.to_owned())) {
                    continue;
                }
                if let Some(result) = online_od_result(&row.ticket, date) {
                    // 在线补录行也要过车站 / 车次筛选，不能因为它是补录行就绕过。
                    if od_station_filter_matches(&result, from_filter, to_filter)
                        && code_filter.matches_row(&result)
                    {
                        extra.push(result);
                    }
                }
            }
        }
        extra.sort_by(|a, b| a.code.cmp(&b.code));
        extra
    }

    /// 站站的结果半页：筛选后的直达车次表（触摸竖屏走六列可横向滚动的版本）。
    fn od_results_ui(&mut self, ui: &mut Ui) {
        self.normalize_od_sort();
        let filtered: Vec<&OdResult> = self
            .od_results
            .iter()
            .filter(|hit| self.od_filtered(hit))
            .collect();
        let date = self.dates.get(self.tab);
        let aliases = self.od_online_aliases();
        let online_keys: Vec<crate::online::Key> =
            match (self.od_from_stations.first(), self.od_to_stations.first()) {
                (Some(from), Some(to)) => vec![crate::online::Key {
                    from: from.clone(),
                    to: to.clone(),
                    date,
                }],
                _ => Vec::new(),
            };
        let query = match (self.od_from_stations.first(), self.od_to_stations.first()) {
            (Some(from), Some(to)) => crate::online::QueryId {
                from: from.clone(),
                to: to.clone(),
                date,
            },
            // 没有查询就没身份；`sync` 会因空 keys 走 `cancel()`。
            _ => crate::online::QueryId {
                from: String::new(),
                to: String::new(),
                date,
            },
        };
        self.online.sync(
            ui.ctx(),
            self.db.as_ref(),
            self.online_enabled,
            query,
            &online_keys,
            &aliases,
        );
        if self.online_enabled {
            // 本地有、在线 leftTicket 没返回：再补查列车状态。只查本地判定当日
            // 开行、且该站对在线结果已经拿到的少量车次，避免对空结果整片补查。
            // 今天已经开走的车不在余票板里，缺行不代表停运；今天只补查还没发车的车次
            // （跨天车按实际出发日期算，仍会查）。
            let today_query = date == clock::today();
            let now_minutes = if today_query {
                clock::minute_of_day()
            } else {
                0
            };
            for hit in &filtered {
                // 每行都在这天离站，所以「已经开走」按离站钟点比（跨天车也一样）。
                if today_query && hit.minutes_on_departure_date().0 < now_minutes {
                    continue;
                }
                if hit.state != lltdb::date::RunState::Running {
                    continue;
                }
                if self
                    .online
                    .rows_for(date, &hit.from_station, &hit.to_station)
                    .is_none()
                    || self.online.row(date, hit).is_some()
                {
                    continue;
                }
                self.online
                    .ensure_status(ui.ctx(), self.db.as_ref(), date, hit);
            }
        }
        let extra_rows = if self.online_enabled {
            Self::od_online_rows(
                &self.online,
                date,
                &filtered,
                &self.od_from_stations,
                &self.od_to_stations,
                &online_keys,
                self.od_filter_from.as_deref(),
                self.od_filter_to.as_deref(),
                self.od_filter_code,
            )
        } else {
            Vec::new()
        };
        let mut all_rows: Vec<&OdResult> = filtered.to_vec();
        all_rows.extend(extra_rows.iter());
        if all_rows.is_empty() {
            ui.add_space(theme::GAP_XS);
            // 横屏右栏（折叠后就是整块结果区）只有这半边：没查过时说「输入…」；
            // 查过但没直达 / 站名没解析出来时把左边那句 `od_message` 再摆一次
            // （折叠后左栏整块收起，提示不能只画在看不见的地方）；
            // 真的被筛选筛空时才说「当前筛选没有车次」。
            match self.od_message.as_deref() {
                Some(message) => empty_state(ui, "站站", message),
                None if self.od_results.is_empty() => {
                    empty_state(ui, "站站", "输入出发站和到达站，查询可直达的列车。")
                }
                None => empty_state(ui, "当前筛选没有车次", "调整筛选条件，或清除筛选。"),
            }
            return;
        }
        let (mut running, mut not_running): (Vec<&OdResult>, Vec<&OdResult>) =
            all_rows.into_iter().partition(|hit| {
                hit.state == lltdb::date::RunState::Running
                    && !(self.online_enabled && self.online.status_not_running(date, hit))
            });
        // 先把「当前排序」应用到列表上，再按行下标取光标对应的车次；
        // 否则光标下标是排序后的行号，却去未排序的表里取，排序后会指错车次
        // （每帧再错一次 → 选中行像跑马灯一样依次跳）。
        let row_count = running.len() + not_running.len();
        sort_od_groups(
            &mut running,
            &mut not_running,
            self.od_sort,
            &self.online,
            date,
        );
        let cursor_row = {
            let before: Vec<&OdResult> =
                running.iter().chain(not_running.iter()).copied().collect();
            self.table_cursor
                .row
                .and_then(|row| before.get(row))
                .map(|hit| {
                    (
                        hit.train_index,
                        hit.from_station.clone(),
                        hit.to_station.clone(),
                        od_display_code(hit).to_owned(),
                    )
                })
        };
        // 桌面端的「排序 + 计数」并排一行：宽了就横向铺开，窄到放不下时计数自动
        // 换到下一行（跟以前一样两行）。触摸屏两者都在底栏，这里不画。
        let running_count = running.len();
        // 「N 趟直达」就是两个圆点相加，不再重复写；只有加不出来的才作补充说明。
        let note = if self.bottom_bar() {
            None
        } else if self.od_truncated {
            // 截断发生在 lltdb 里，且当日开行的已经优先保住，这里只报「还有更晚的」。
            Some(format!(
                "候选超过 {OD_RESULT_LIMIT} 趟，只显示前 {OD_RESULT_LIMIT} 趟"
            ))
        } else if filtered.len() != self.od_results.len() {
            Some(format!("筛选前共 {} 趟", self.od_results.len()))
        } else {
            None
        };
        let mut sort_changed = false;
        if !self.bottom_bar() {
            let wide_band = self.od_wide_controls(ui);
            if wide_band {
                // 筛选 / 排序 / 在线已经在上方的三栏带里画过了，这里只留统计一行。
                ui.horizontal(|ui| {
                    counts_line(ui, note, running_count, row_count - running_count);
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    if row_count > 1 {
                        sort_changed = sort_chips(
                            ui,
                            &mut self.od_sort,
                            od_sort_options(self.online_enabled),
                            &[(SortKey::Fare, OD_FARE_SORT_TIP)],
                        );
                        ui.add_space(theme::GAP_S);
                    }
                    counts_line(ui, note, running_count, row_count - running_count);
                    // 在线开关在左栏里（桌面左栏 / 横屏控件列），这里不重复。
                    if !self.side_controls {
                        ui.add_space(theme::GAP_S);
                        online_toggle(ui, &mut self.online_enabled, &mut self.online);
                        ui.add_space(theme::GAP_XS);
                        online_status(ui, &mut self.online);
                    }
                });
            }
            ui.add_space(theme::GAP_XS);
        }
        if sort_changed {
            sort_od_groups(
                &mut running,
                &mut not_running,
                self.od_sort,
                &self.online,
                date,
            );
            self.table_cursor.reveal = true;
        }
        let rows: Vec<&OdResult> = running.iter().chain(not_running.iter()).copied().collect();
        // 排序可能来自表格上方或底栏，任何时候都把光标挪到同一趟车上。
        if let Some((train, from, to, code)) = cursor_row
            && let Some(index) = rows.iter().position(|hit| {
                hit.train_index == train
                    && hit.from_station == from
                    && hit.to_station == to
                    && od_display_code(hit) == code
            })
        {
            self.table_cursor.row = Some(index);
        }
        // 在线行按最终排序取；本地车次与在线补录车次共用同一份查询结果。
        // 盘上旧价按每一行自己的站对取：同城查询里不同行可能落在不同的站对上。
        let online_rows: Vec<OdOnline> = if self.online_enabled {
            rows.iter()
                .enumerate()
                .map(|(index, hit)| {
                    let row = self.online.row(date, hit);
                    OdOnline {
                        enabled: true,
                        running: index < running_count,
                        row,
                        stale_at: row.and(self.online.stale_at(
                            date,
                            &hit.from_station,
                            &hit.to_station,
                        )),
                        pending: self
                            .online
                            .pending(date, &hit.from_station, &hit.to_station),
                        returned: self
                            .online
                            .rows_for(date, &hit.from_station, &hit.to_station)
                            .is_some(),
                    }
                })
                .collect()
        } else {
            vec![OdOnline::off(); rows.len()]
        };
        let clicked = Self::od_rows_table(
            ui,
            &rows,
            running_count,
            &mut self.table_cursor,
            self.via_page_open,
            self.db.as_ref(),
            &mut self.fare_cache,
            &online_rows,
            self.online_enabled,
            "od_results",
            self.od_columns.as_deref(),
        );
        if let Some(pick) = od_pick(clicked, self.table_cursor.row, &rows) {
            match pick {
                // 在线补录行只有站站结果，没有本地 `train_index`：用行自己的车次号
                // 与站站页的查询日期去问 12306（停站表进详情，和车次页一样）。
                OdPick::Online(code) => self.open_online_train(&code, date),
                OdPick::Local(index) => self.select_train(index),
            }
        }
    }

    /// 一站一 chips 的筛选；`全部` 取消筛选。
    ///
    /// `options` 是结果里出现过的全部车站，`available` 是与另一侧筛选兼容的子集；
    /// 不在 `available` 里的车站会禁用并说明原因。
    fn filter_chips(
        ui: &mut Ui,
        label: &str,
        options: &BTreeSet<String>,
        available: &BTreeSet<String>,
        selected: &mut Option<String>,
    ) -> bool {
        let mut changed = false;
        ui.label(meta(label).weak());
        if ui
            .selectable_label(
                selected.is_none(),
                RichText::new("全部").size(theme::FONT_META),
            )
            .clicked()
        {
            *selected = None;
            changed = true;
        }
        for option in options {
            let active = selected.as_deref() == Some(option.as_str());
            let enabled = available.contains(option);
            let response = ui.add_enabled(
                enabled,
                egui::Button::selectable(active, RichText::new(option).size(theme::FONT_META)),
            );
            if response.clicked() {
                *selected = Some(option.clone());
                changed = true;
            }
            if !enabled {
                response.on_disabled_hover_text(format!("另一侧已选车站没有到{option}的直达车次"));
            }
        }
        changed
    }

    /// 站站结果表。
    ///
    /// 列由「设置 → 表格列」决定（`custom = None` 时按窗口宽度自动挑）。
    /// 初始列宽 + 外层两向滚动：手机竖屏六列约 428 点放不下，宁可横向滑，
    /// 也别把站名和时间挤成省略号；桌面端还可以拖动列分隔线微调。
    #[allow(clippy::too_many_arguments)]
    fn od_rows_table(
        ui: &mut Ui,
        rows: &[&OdResult],
        running_count: usize,
        cursor: &mut TableCursor,
        through_modal: bool,
        db: Option<&Db>,
        fares: &mut FareCache,
        online_rows: &[OdOnline<'_>],
        online_enabled: bool,
        salt: &str,
        custom: Option<&[columns::OdColumn]>,
    ) -> Option<i64> {
        use columns::OdColumn as Col;
        let specs = table_specs(
            custom,
            |width| {
                let mut picked = Col::auto(width);
                if !online_enabled {
                    picked.retain(|column| !column.is_ticket());
                }
                picked
            },
            Col::spec,
            table_layout_width(ui),
        );
        result_table(
            ui,
            salt,
            &specs,
            Col::key,
            Col::resizable,
            ResultRows {
                count: rows.len(),
                running: running_count,
                id: &|index| rows[index].train_index,
            },
            cursor,
            through_modal,
            |ui, column, index| {
                let hit = rows[index];
                let running = index < running_count;
                let fare = if column.is_fare() && !online_enabled {
                    db.and_then(|db| od_fare(db, fares, hit))
                } else {
                    None
                };
                let online = online_rows.get(index).copied().unwrap_or(OdOnline::off());
                od_cell(ui, column, hit, running, fare.as_ref(), online);
            },
        )
    }

    /// 还没拿到时刻表时的那一档：抬头的车次 / 日期 / 关闭，下面一行「正在查询」，
    /// 失败时给原因与重试。拿到时刻表后由 `resolve_detail_pending` 换成正常详情页。
    ///
    /// 站站页点进来时用的是行自己的车次号 + 站站页的查询日期（不是车次页输入框里那趟）。
    fn pending_detail_ui(&mut self, ui: &mut Ui, close_label: &str) {
        let Some((code, date)) = self.detail_pending.clone() else {
            ui.label("未选择车次");
            return;
        };
        let mut close = false;
        let mut back = None;
        let previous = self.train_back.clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = theme::header_height();
            ui.label(bold(&code).size(theme::FONT_CODE));
            ui.add_space(theme::GAP_S);
            ui.label(meta(format!(
                "在线时刻表 · {} 开行（12306）",
                date_ymd(ymd(date))
            )));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(meta(close_label))).clicked() {
                    close = true;
                }
                // 和详情抬头一样给一条「← G105」：换车次时能退回去。
                if let Some((index, previous)) = &previous {
                    let text = RichText::new(format!("← {previous}"))
                        .size(theme::FONT_META)
                        .color(ui.visuals().hyperlink_color);
                    if ui
                        .add(egui::Link::new(text))
                        .on_hover_text(format!("返回 {previous}"))
                        .clicked()
                    {
                        back = Some(*index);
                    }
                }
            });
        });
        ui.add_space(theme::GAP_S);
        // 点了行 / 回车就是明确要看这趟车：跳过车次页那 450 ms 的输入防抖。
        let lookup = &mut self.detail_lookup;
        lookup.sync_now(ui.ctx(), &code, date);
        match lookup.state(&code, date) {
            OnlineTrainState::Failed(error) => {
                let error = error.to_owned();
                online_detail_failed_ui(ui, &code, &error, || lookup.retry());
            }
            _ => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(theme::FONT_META));
                    ui.add_space(theme::GAP_S);
                    ui.label(meta(format!("正在向 12306 查询 {code} 的停站…")));
                });
                // 请求在途：界面空闲时不会自己重绘，催一帧等结果。
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            }
        }
        if close {
            self.close_detail();
        }
        if let Some(index) = back {
            self.select_train(index);
        }
    }

    /// `compact` 为真时（窗口窄、详情在底部），改为左右分栏：
    /// 左边是车次信息，右边是停站表；经由不再内嵌，而是在停站表下方
    /// 放一个入口，点开后用独立页面显示。更窄时改为上下排列。
    fn detail_ui(&mut self, ui: &mut Ui, compact: bool, close_label: &str) {
        let Some(detail) = &self.detail else {
            // 还没拿到时刻表（站站补录行刚点进来）：先画「正在查询」那一档。
            self.pending_detail_ui(ui, close_label);
            return;
        };

        let mut close = false;
        // 详情里的跳转先记下来，等 `self.detail` 的借用结束再执行。
        let mut link: Option<DetailLink> = None;
        // 标题栏的「← 上一个车次」：只在换过车次时出现。
        let previous = self.train_back.clone();
        let mut stations_only = self.via_stations_only;
        let mut via_page_open = self.via_page_open;
        // 宽屏经由分栏的开关：入口条点一下切换，`body` 里据此分出右栏。
        let mut via_side_open = self.via_side_open;
        // 模态窗按「去掉系统栏」的尺寸排版，否则整页会画到状态栏下面。
        let screen = self.safe_screen(ui.ctx());
        // 窗口尺寸变了就收起经由页，避免模态停在旧位置；`None` 是「还没画过」
        // （宽屏分栏放不下时在 `body` 里刚转成弹窗的那一帧），不能当成尺寸不符——
        // 那样这一页第一帧就被关掉，点「经由」看起来什么也没发生。
        let touch = self.platform.pointer == theme::Pointer::Touch;
        if !touch && via_page_open && self.via_page_size.is_some_and(|size| size != screen) {
            via_page_open = false;
        }
        let extras = &self.extras;
        if extras.via.is_empty() {
            via_page_open = false;
        }
        let date = ymd(self.dates.get(self.tab));
        // 在线时刻表（本地库没这趟车）：停站列去掉里程 / 均速，没有经由 / 开行计划。
        let online = self.detail_online;
        let stop_columns = stop_table_columns(online, self.stop_columns.as_deref());
        let stop_all: &'static [columns::StopColumn] = if online {
            ONLINE_STOP_COLUMNS
        } else {
            columns::StopColumn::ALL
        };
        // 开行计划日历：周期表只读、月份要写回界面状态。
        let rules = match &self.db {
            Some(db) => db.rules(),
            None => &EMPTY_RULES,
        };
        let mut plan = RunPlan {
            rules,
            month: &mut self.plan_month,
            // 开行计划是「区间 + 周期」算出来的，在线数据只有一个日期的时刻表。
            available: !online,
        };
        let open = online.then(|| {
            format!(
                "在线时刻表 · {} 开行（12306）",
                date_ymd(detail.summary.date_from)
            )
        });
        let mut header = HeaderState {
            open,
            close_label,
            close: false,
            back: None,
            stop_all,
        };

        if compact && ui.available_width() < theme::STACKED_DETAIL_MAX_WIDTH {
            // 手机上整页：标题栏 + 经由入口固定在上面，下面只有一个滚动块
            // （时刻表 → 杂项）。经由不跟着滚——它是一条入口/摘要，翻停站表时
            // 滑走就再也找不回来，还得先滚回顶部。
            let has_via = !extras.via.is_empty();
            header_ui(
                ui,
                detail,
                true,
                previous_code(&previous, detail),
                &mut header,
                ColumnTable {
                    salt: "train_stops",
                    title: "停站表",
                    picked: &mut self.stop_columns,
                    auto: columns::StopColumn::auto(ui.available_width()),
                },
                screen,
            );
            ui.add_space(theme::GAP_S);
            if has_via {
                // 入口自带上下两条细线，这里再补 `ui.separator()` 就成了双线。
                via_page_trigger(ui, &extras.via, &mut via_page_open);
            } else {
                ui.separator();
            }
            ui.add_space(theme::GAP_S);
            // 整页只有一个滚动块，而且是两向的：
            // - 纵向滚整页。手指按在停站表上往下拖，滚的也是整页——以前给表格单独
            //   套一层横向滚动区，那一层的拖动会把手指整段吃掉，按在表上怎么拖页面都不动。
            // - 横向滚停站表溢出的列。整页共用同一个滚动量，横向滚动条浮在视口底边。
            // 杂项（含日历）反过来抵消掉横向滚动量、按视口宽度铺：表格右侧溢出不会把
            // 它们撑宽，横滚时也不跟着左右跑（见下面的 `extras_left`）。
            let page_left = ui.available_rect_before_wrap().left();
            egui::ScrollArea::both()
                .id_salt(("detail_page_scroll", self.detail_gen))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // 滚动区内容带一圈 `content_margin`，表格和杂项都从这里起算。
                    let margin = f32::from(ui.spacing().scroll.content_margin.left);
                    // 扣掉纵向滚动条：内容正好铺满可用宽度时，最后那一列会被滚动条蓋掉一截。
                    let viewport = ui.available_width() - TABLE_SCROLL_BAR;
                    let stale = column_layout_stale(ui, "train_stops");
                    let natural = stops_table_width(stop_columns.as_deref(), viewport);
                    // 用户把列拖宽后表格内容宽度要跟上去；窗口尺寸变了的那一帧
                    // 回到自然宽度，让列重新自适应。
                    let needed = if stale {
                        natural
                    } else {
                        remembered_table_width(ui, "train_stops").unwrap_or(natural)
                    };
                    let table_width = needed.max(viewport);
                    // 停站表按行数撑开（而不是吃满剩余高度），竖向跟着页面滚。
                    if let Some(station) =
                        stops_table_ui(ui, &detail.stops, stop_columns.as_deref(), table_width)
                    {
                        link = Some(DetailLink::Station(station));
                    }
                    ui.add_space(theme::GAP_M);
                    // 杂项画在一个「摆回视口左沿」的子 Ui 里：宽度还是视口宽，
                    // 位置钉在不滚时的内容左沿（`page_left` + 滚动区内边距），
                    // 高度照旧跟在停站表下面。内容整体被横向滚走多少与这里无关。
                    let extras_left = page_left + margin;
                    let top = ui.cursor().top();
                    let extras_rect = egui::Rect::from_min_max(
                        egui::pos2(extras_left, top),
                        egui::pos2(
                            extras_left + viewport,
                            ui.max_rect().bottom().max(top + 1.0),
                        ),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(extras_rect), |ui| {
                        // 杂项铺满视口宽度、自己没有横向内容：手指在这儿横划，
                        // 别把上面的停站表带走（见 `drag_scrolls_page_vertically`）。
                        // 必须在内容之前注册，否则这块区域的点击也一起被吃掉。
                        drag_scrolls_page_vertically(
                            ui,
                            top,
                            ui.make_persistent_id(("detail_extras_drag", self.detail_gen)),
                        );
                        extras_ui(
                            ui,
                            &detail.summary,
                            extras,
                            &detail.stops,
                            date,
                            &mut link,
                            &mut plan,
                        );
                    });
                });
        } else if compact {
            let height = ui.available_height();
            let left_width = (ui.available_width() * 0.42).clamp(260.0, 460.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(left_width, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        header_ui(
                            ui,
                            detail,
                            true,
                            previous_code(&previous, detail),
                            &mut header,
                            ColumnTable {
                                salt: "train_stops",
                                title: "停站表",
                                picked: &mut self.stop_columns,
                                auto: columns::StopColumn::auto(ui.available_width()),
                            },
                            screen,
                        );
                        ui.add_space(theme::GAP_S);
                        ui.separator();
                        ui.add_space(theme::GAP_S);
                        egui::ScrollArea::vertical()
                            .id_salt("detail_info_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                extras_ui(
                                    ui,
                                    &detail.summary,
                                    extras,
                                    &detail.stops,
                                    date,
                                    &mut link,
                                    &mut plan,
                                );
                            });
                    },
                );
                ui.separator();
                ui.vertical(|ui| {
                    // 右栏：停站表占满，经由入口固定在表格下方。
                    let total = ui.available_height();
                    let has_via = !extras.via.is_empty();
                    let trigger_height = if has_via {
                        theme::control_height() + theme::GAP_S
                    } else {
                        0.0
                    };
                    let stops_height = (total - trigger_height).max(80.0);
                    let picked = fixed_height(ui, stops_height, |ui| {
                        scrollable_table(
                            ui,
                            ("train_stops_page", self.detail_gen),
                            stops_height,
                            theme::detail_header_total(),
                            |ui| {
                                // 这一页的停站表要铺满滚动区：内容宽度就是它自己的可用宽度。
                                let content_width = ui.available_width();
                                stops_table_ui(
                                    ui,
                                    &detail.stops,
                                    stop_columns.as_deref(),
                                    content_width,
                                )
                            },
                        )
                    });
                    if let Some(station) = picked {
                        link = Some(DetailLink::Station(station));
                    }
                    if has_via {
                        ui.add_space(theme::GAP_S);
                        via_page_trigger(ui, &extras.via, &mut via_page_open);
                    }
                });
            });
        } else {
            // 宽屏侧栏：抬头固定，经由入口固定在时刻表上方——翻停站表时要
            // 随时点得到，不能跟着内容滚走。下面是一个两向滚动块，按
            // 「时刻表 → 杂项」排：时刻表是详情的主体放最前，杂项（含开行计划
            // 月历）跟在表后一起滚。点「经由」分出右侧的 `via_right` 分栏
            // （`body` 里画，同点车次分出详情栏）；表格列多时横向自己滑，杂项
            // 画在「摆回视口左沿」的子 Ui 里、钉在视口宽度上，不跟着横移
            // （同手机整页的做法）。
            let has_via = !extras.via.is_empty();
            header_ui(
                ui,
                detail,
                false,
                previous_code(&previous, detail),
                &mut header,
                ColumnTable {
                    salt: "train_stops",
                    title: "停站表",
                    picked: &mut self.stop_columns,
                    auto: columns::StopColumn::auto(ui.available_width()),
                },
                screen,
            );
            ui.add_space(theme::GAP_S);
            // 入口条只留经由（它自带上下两条细线，接在抬头下面就是分隔线，
            // 别再补 `separator()`）；在线详情没有经由，画一条分隔线即可。
            // 开行计划和手机端一样内嵌在杂项下方，不放进入口条。
            if has_via {
                let summary = via_entry_summary(&extras.via);
                let entries = [Entry {
                    id: "via-side",
                    title: "经由",
                    summary: &summary,
                    hint: "",
                    arrow: Some(via_side_open),
                    hover: if via_side_open {
                        "收起经由分栏"
                    } else {
                        "在右侧分出经由表"
                    },
                }];
                if entry_bar_ui(ui, &entries) == Some("via-side") {
                    via_side_open = !via_side_open;
                }
            } else {
                ui.separator();
            }
            ui.add_space(theme::GAP_S);
            let page_left = ui.available_rect_before_wrap().left();
            // 细滚动条：同 `scrollable_table` 的做法，在继承的样式上只改宽度，
            // 并用 `scope` 让改动只活在这个滚动块里。
            let mut scroll_style = ui.spacing().scroll;
            scroll_style.bar_width = TABLE_SCROLL_BAR;
            scroll_style.floating_width = 4.0;
            ui.scope(|ui| {
                ui.style_mut().spacing.scroll = scroll_style;
                egui::ScrollArea::both()
                    .id_salt(("detail_side_scroll", self.detail_gen))
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(
                        egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                    )
                    .show(ui, |ui| {
                        // 滚动区内容带一圈 `content_margin`，表格、入口条和杂项都从这里起算。
                        let margin = f32::from(ui.spacing().scroll.content_margin.left);
                        // 扣掉纵向滚动条：内容正好铺满可用宽度时，最后那一列会被滚动条蓋掉一截。
                        let viewport = ui.available_width() - TABLE_SCROLL_BAR;
                        let stale = column_layout_stale(ui, "train_stops");
                        let natural = stops_table_width(stop_columns.as_deref(), viewport);
                        // 用户把列拖宽后表格内容宽度要跟上去；窗口尺寸变了的那一帧
                        // 回到自然宽度，让列重新自适应。
                        let needed = if stale {
                            natural
                        } else {
                            remembered_table_width(ui, "train_stops").unwrap_or(natural)
                        };
                        let table_width = needed.max(viewport);
                        // 停站表按行数撑开（而不是吃满剩余高度），竖向跟着页面滚。
                        if let Some(station) =
                            stops_table_ui(ui, &detail.stops, stop_columns.as_deref(), table_width)
                        {
                            link = Some(DetailLink::Station(station));
                        }
                        ui.add_space(theme::GAP_M);
                        let pinned_left = page_left + margin;
                        let top = ui.cursor().top();
                        let pinned_rect = egui::Rect::from_min_max(
                            egui::pos2(pinned_left, top),
                            egui::pos2(
                                pinned_left + viewport,
                                ui.max_rect().bottom().max(top + 1.0),
                            ),
                        );
                        ui.scope_builder(egui::UiBuilder::new().max_rect(pinned_rect), |ui| {
                            // 同手机整页：杂项横向没有内容，横划不该滚停站表。
                            drag_scrolls_page_vertically(
                                ui,
                                top,
                                ui.make_persistent_id(("detail_extras_drag", self.detail_gen)),
                            );
                            extras_ui(
                                ui,
                                &detail.summary,
                                extras,
                                &detail.stops,
                                date,
                                &mut link,
                                &mut plan,
                            );
                        });
                    });
            });
        }

        // 触屏的经由页是整页（由 `body` 在下一帧替换详情画出来），这里不叠模态；
        // 桌面窄窗 / 宽屏分栏放不下时才用居中弹窗。
        if !touch && via_page_open && !extras.via.is_empty() {
            // 刚打开时记下尺寸；之后窗口一变化就关页，避免模态位置和大小错位。
            if self.via_page_size.is_none() {
                self.via_page_size = Some(screen);
            }
            via_page_ui(
                ui,
                detail,
                extras,
                &mut stations_only,
                &mut via_page_open,
                compact,
                screen,
            );
        }
        if header.close {
            close = true;
        }
        if header.back.is_some() {
            link = header.back;
        }
        self.via_stations_only = stations_only;
        self.via_page_open = via_page_open;
        self.via_side_open = via_side_open;
        if touch || !via_page_open {
            self.via_page_size = None;
        }
        if close {
            self.close_detail();
        }
        if let Some(link) = link {
            self.follow_detail_link(link, compact);
        }
    }

    /// 宽屏经由分栏（`body` 里的 `via_right` 面板）里的内容。
    ///
    /// 分栏本身由 `body` 从窗口右侧分出（同点车次分出详情栏）；这里只管栏内：
    /// 标题行（经由 · 车次 · 始发 → 终到，右侧「关闭」）与图例行钉在上不随表滚，
    /// 表格占满剩余高度、内部滚动，排法与经由弹窗一致。
    fn via_side_ui(&mut self, ui: &mut Ui) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let index = detail.summary.index;
        let code = detail.summary.code.clone();
        let via = &self.extras.via;
        let stops = &detail.stops;
        let mut stations_only = self.via_stations_only;
        let mut close = false;

        ui.add_space(theme::GAP_S);
        // 标题行：先给右侧「关闭」留好宽度（`right_to_left` 是叠加，不预留就会把
        // 标题压到按钮底下）。经由表里站点自上而下就是走行，抬头不必再报始发终到。
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = theme::header_height();
            let reserve = 76.0;
            let title_width = (ui.available_width() - reserve).max(120.0);
            ui.allocate_ui_with_layout(
                egui::vec2(title_width, theme::header_height()),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.label(bold("经由").size(theme::FONT_SECTION));
                    ui.add_space(theme::GAP_S);
                    ui.label(bold(&code).size(theme::FONT_BODY));
                },
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(meta("关闭"))).clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(theme::GAP_XS);
        // 图例行：「只看车站」在左，图例靠右。
        ui.horizontal(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.checkbox(&mut stations_only, meta("只看车站"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                via_legend_ui(ui);
            });
        });
        ui.add_space(theme::GAP_XS);
        // 高度按整行取整（同经由弹窗），避免表格底部出现半截行。
        let height = ui.available_height();
        let pitch = theme::detail_row_height() + theme::table_row_gap();
        let rows = ((height - theme::detail_header_total()) / pitch)
            .floor()
            .max(1.0);
        let max_height = theme::detail_header_total() + rows * pitch;
        via_table_ui(ui, via, stations_only, stops, index, max_height, "side");
        self.via_stations_only = stations_only;
        if close {
            self.via_side_open = false;
        }
    }

    /// 表头拖动换序的结果落回列设置（下一帧生效，并存进配置）。
    ///
    /// 表格只认「当前这一帧的列序」，换序的愿望写在界面状态里；在这里统一读出来，
    /// 免得四个表的绘制函数都要往回传一个「换过的列序」。
    fn apply_column_order(&mut self, ctx: &egui::Context) {
        fn take(ctx: &egui::Context, salt: &str) -> Option<Vec<String>> {
            ctx.data_mut(|data| data.remove_temp(egui::Id::unique((salt, "column_order"))))
        }
        if let Some(keys) = take(ctx, WidthTable::Od.salt()) {
            let picked = columns::parse(&keys, columns::OdColumn::from_key);
            if !picked.is_empty() && self.od_columns.as_ref() != Some(&picked) {
                self.od_columns = Some(picked);
            }
        }
        if let Some(keys) = take(ctx, WidthTable::Train.salt()) {
            let picked = columns::parse(&keys, columns::TrainColumn::from_key);
            if !picked.is_empty() && self.train_columns.as_ref() != Some(&picked) {
                self.train_columns = Some(picked);
            }
        }
        if let Some(keys) = take(ctx, WidthTable::Station.salt()) {
            let picked = columns::parse(&keys, columns::StationColumn::from_key);
            if !picked.is_empty() && self.station_columns.as_ref() != Some(&picked) {
                self.station_columns = Some(picked);
            }
        }
        if let Some(keys) = take(ctx, WidthTable::Stops.salt()) {
            let picked = columns::parse(&keys, columns::StopColumn::from_key);
            if !picked.is_empty() && self.stop_columns.as_ref() != Some(&picked) {
                self.stop_columns = Some(picked);
            }
        }
    }

    /// 执行详情里的跳转。
    ///
    /// - 车站：切到「按车站查询」并只查这一站。宽屏保留右侧详情，方便对照原车次；
    ///   窄屏先收起详情——底部面板要占掉大半高度，留着会把新的车站表压得只剩两三行。
    /// - 车次：就地换详情，不动左侧列表。交路本身就是来回的路径，
    ///   跳过去以后还能点回来；列表保留用户原先的查询结果。
    fn follow_detail_link(&mut self, link: DetailLink, compact: bool) {
        match link {
            DetailLink::Station(name) => {
                // 记下现场：跳过去以后左上角出现「← 上一个车站」。
                // 文案只说车站这一维：原来在车站页就写站名，否则写上一页的名字；
                // 不混车次号——在车站页看到车次号，会让人以为是要跳去那趟车。
                if let Some(detail) = &self.detail {
                    let label = if self.tab == Tab::Station && !self.station_query.trim().is_empty()
                    {
                        self.station_query.trim().to_string()
                    } else {
                        self.tab.label().to_string()
                    };
                    self.return_point = Some(ReturnPoint {
                        tab: self.tab,
                        station_query: self.station_query.clone(),
                        station_fuzzy: self.station_fuzzy,
                        train_index: detail.summary.index,
                        label,
                    });
                }
                if compact {
                    self.close_detail();
                }
                self.tab = Tab::Station;
                self.station_query = name;
                // 点的是具体车站，就该只查这一站，不要展开同城组。
                self.station_fuzzy = false;
                self.refresh_station();
            }
            DetailLink::Train(code) => self.jump_to_train(&code),
            DetailLink::PreviousTrain(index) => self.select_train(index),
        }
    }

    /// 回到跳走之前的那一页：标签页、车站查询词与模糊开关、正在看的车次。
    fn go_back(&mut self) {
        let Some(point) = self.return_point.take() else {
            return;
        };
        self.tab = point.tab;
        if self.station_query != point.station_query || self.station_fuzzy != point.station_fuzzy {
            self.station_query = point.station_query;
            self.station_fuzzy = point.station_fuzzy;
            self.refresh_station();
        }
        self.select_train(point.train_index);
    }

    /// 「← 天津」：跳到别的车站以后的一键回退（文案只写车站这一维）。
    fn return_banner(&mut self, ui: &mut Ui) {
        let Some(point) = &self.return_point else {
            return;
        };
        let label = point.label.clone();
        let mut go_back = false;
        // 不再补一句「刚才在停站表里点了车站」：按钮本身就是 `← 天津`，
        // 悬停提示也写了去向，旁边再挂一句解释只是噪音。
        if ui
            .add(egui::Button::new(meta(format!("← {label}"))))
            .on_hover_text(format!("返回 {label}"))
            .clicked()
        {
            go_back = true;
        }
        ui.add_space(theme::GAP_XS);
        if go_back {
            self.go_back();
        }
    }

    /// 按交路段的车次号打开车次详情。
    ///
    /// 同一个车次号可能有多段开行区间（如 `G1057/G1…` 有两条），优先选当天开行的那一条；
    /// 都不开行时退回第一条，详情里仍能看到完整信息。
    fn jump_to_train(&mut self, code: &str) {
        let Some(db) = &self.db else {
            return;
        };
        let date = ymd(self.dates.get(self.tab));
        match find_train(db, code, date) {
            Ok(Some(index)) => self.select_train(index),
            Ok(None) => self.error = Some(format!("交路里的车次 {code} 在数据里查不到")),
            Err(err) => self.error = Some(format!("查询车次失败：{err}")),
        }
    }
}

impl eframe::App for LltApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        // 表头拖动换序：表格那边只把新顺序写进界面状态，这里落回列设置。
        self.apply_column_order(ui.ctx());
        // 横竖屏切换 / 分屏改尺寸时，系统不一定会再推一帧；尺寸一变就自己请求一次，
        // 否则会看到旧宽度排出来的画面，得等下一次触摸才刷新。
        let screen = ui.ctx().content_rect().size();
        if self.last_screen != screen {
            self.last_screen = screen;
            ui.ctx().request_repaint();
        }
        self.ime_action = None;
        self.pump_ime(ui.ctx());
        self.handle_back(ui.ctx());
        self.handle_shortcuts(ui.ctx());
        self.handle_tab_keys(ui.ctx());
        self.handle_escape(ui.ctx());
        // 数据页的后台任务（启动时的版本检查、下载重建）在任何页面都要收尾：
        // 否则用户不打开「设置」就永远看不到结果，库也一直不重开。
        self.poll_data(ui.ctx());
        self.online.poll();
        // 查到的站对节流写回盘上（`FLUSH_EVERY`），下次同一查询首帧就能按真价排。
        self.online.flush_fares(&self.fares_path, clock::today());
        if let Some(warning) = self.online.take_fares_warning() {
            // 和配置写失败同一个口径：只说一次，不阻断使用。
            self.error = Some(warning);
        }
        self.train_online.poll();
        self.detail_lookup.poll();
        // 在等的在线详情到了就换页：要赶在本帧画详情之前换。
        self.resolve_detail_pending();
        self.sync_zoom(ui.ctx());
        self.persist(ui.ctx());
        // 深浅色先定下来：`跟随系统` 时下面画的每一帧都要用它（见 `sync_system_theme`）。
        self.sync_system_theme(ui.ctx());
        self.sync_system_bars(ui.ctx());
        if !self.window_fitted {
            self.window_fitted = true;
            fit_window(ui.ctx());
        }

        // Android 的窗口是 edge-to-edge 的：先给整个屏幕铺一层底色，再把内容
        // 框缩进安全区，免得上栏被状态栏盖住、底部表格被导航条盖住。
        let full = ui.max_rect();
        let insets = self.safe_insets(ui.ctx());
        if insets == MarginF32::ZERO {
            self.body(ui);
            self.filter_sheet_overlay(ui.ctx());
            return;
        }
        ui.painter().rect_filled(full, 0.0, ui.visuals().panel_fill);
        // `Rect - MarginF32` 是 epaint 自带实现：左上角加、右下角减。
        let safe = full - insets;
        ui.scope_builder(egui::UiBuilder::new().max_rect(safe), |ui| self.body(ui));
        self.filter_sheet_overlay(ui.ctx());
    }

    /// 正常关窗时兜底一次（`persist` 的去抖窗口内可能还没写）。
    ///
    /// 签名随 eframe 的 `glow` feature 变化：本仓库只启用 wgpu 默认 feature，
    /// 所以是无参版本；哪天 feature 统一把 `glow` 打开，这里会编译失败提醒改签名。
    fn on_exit(&mut self) {
        let snapshot = self.settings();
        if snapshot != self.persisted {
            self.store(&snapshot);
        }
    }
}

impl LltApp {
    /// 「跟随系统」在 Android 上得自己问系统。
    ///
    /// egui 的深浅色由 `RawInput::system_theme` 决定，而 egui-winit 只在 winit 报得出
    /// 系统主题时才填它；Android 的 winit 后端 `theme()` 恒为 `None`，于是「跟随系统」退到
    /// egui 的 `fallback_theme`（默认深色）——系统明明是浅色，界面还是深色（真机实测）。
    /// 平台给了 [`crate::SystemTheme`] 就把它的值写进 `fallback_theme`：`跟随系统` 时
    /// egui 取这一份，选了浅/深色时不受影响。
    ///
    /// 平台侧缓存了值（系统切换时 `onConfigurationChanged` 报一次并催一帧），这里每帧问
    /// 一次也只是查一个原子量，不过 JNI。
    fn sync_system_theme(&mut self, ctx: &egui::Context) {
        let Some(source) = &self.platform.system_theme else {
            return;
        };
        // winit 已经报了系统主题（桌面）：以它为准，别用兜底值盖住。
        if ctx.system_theme().is_some() {
            return;
        }
        let Some(dark) = source.dark() else {
            return;
        };
        if self.system_dark == Some(dark) {
            return;
        }
        self.system_dark = Some(dark);
        apply_system_dark(ctx, dark);
    }

    /// 系统栏图标跟着界面深浅色走。
    ///
    /// 窗口是 edge-to-edge 的，状态栏/导航栏的图标画在界面上面：深色主题下系统默认的
    /// 白色正好，浅色主题下不改就是白字白底，状态栏上的时间、信号、电量全看不见。
    /// 每帧比一下 egui **实际生效**的主题（`跟随系统` 时由系统决定，切深浅色时会跟着变），
    /// 变了才过一次桥，不逐帧走 JNI。
    fn sync_system_bars(&mut self, ctx: &egui::Context) {
        let Some(bars) = &self.platform.bars else {
            return;
        };
        let light = ctx.theme() == egui::Theme::Light;
        if self.bars_light == Some(light) {
            return;
        }
        self.bars_light = Some(light);
        bars.set_light(light);
    }

    /// 系统栏缩进换算成逻辑点（egui 的 `Margin` 单位）。
    ///
    /// 有回调时最多每 [`INSET_PROBE_INTERVAL`] 问一次：`WindowInsets` 会因
    /// 软键盘弹出、导航栏隐藏、旋转屏幕而变，这些都不是应用能直接感知的事件；
    /// 帧本来就在跟着事件走，所以「每帧最多问一次」就够了，而且不逐帧过 JNI。
    fn safe_insets(&mut self, ctx: &egui::Context) -> MarginF32 {
        let due = self
            .inset_probe_at
            .is_none_or(|at| at.elapsed() >= INSET_PROBE_INTERVAL);
        if (self.platform.insets.is_probe() && due)
            || self.safe_area == crate::ScreenInsets::default()
        {
            self.safe_area = self.platform.insets.read();
            self.inset_probe_at = Some(Instant::now());
        }
        self.insets_points(ctx)
    }

    /// 缩进换算成逻辑点。只读，不触发询问。
    fn insets_points(&self, ctx: &egui::Context) -> MarginF32 {
        if self.safe_area == crate::ScreenInsets::default() {
            return MarginF32::ZERO;
        }
        let scale = 1.0 / ctx.pixels_per_point();
        let points = |value: u32| (value as f32 * scale).round();
        MarginF32 {
            left: points(self.safe_area.left),
            right: points(self.safe_area.right),
            top: points(self.safe_area.top),
            bottom: points(self.safe_area.bottom),
        }
    }

    /// 去掉系统栏后的逻辑屏幕尺寸，给模态窗（经由页 / 放大弹窗）排版用。
    ///
    /// egui 的 `content_rect()` 在 Android 上不会扣掉状态栏和导航栏（egui-winit
    /// 只在 iOS 上填 `safe_area_insets`），所以这里自己扣。
    fn safe_screen(&self, ctx: &egui::Context) -> egui::Vec2 {
        let full = ctx.content_rect().size();
        let insets = self.insets_points(ctx);
        (full - insets.sum()).max(egui::vec2(240.0, 240.0))
    }

    /// 除系统栏缩进以外的主体布局。
    fn body(&mut self, ui: &mut Ui) {
        if self.db.is_none() && !self.db_suspended {
            // 没有可用库时直接落到恢复页：第一次启动（Android 不再内置数据库）、应用升级后
            // 的旧结构库、库被删了或打不开，都在同一个地方解决——下载重建 / 导入备份。
            egui::Panel::top("header")
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.header(ui));
            egui::CentralPanel::default()
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| {
                    // 真正打开失败（文件在、元信息也对，却读不出来）时把 SQLite 的原话递过去。
                    let open_error = self.db_error.clone();
                    let outcome = self
                        .data
                        .recovery_ui(ui, &self.db_path, open_error.as_deref());
                    self.apply_data_outcome(outcome);
                });
            return;
        }

        // 触摸窄屏（手机）不建底部面板：列表和面板各分一半后谁都看不清，
        // 改成「整车次一页」——详情直接 replace 掉列表，而不是叠一个会自己长高的模态。
        // 触摸宽屏（平板横屏）右栏够用，仍保留列表与详情并排。
        let touch_page = self.detail_open()
            && self.platform.pointer == theme::Pointer::Touch
            && ui.available_width() < WIDE_MIN_WIDTH;
        // 触屏从宽屏分栏收窄成整页详情时，分栏没地方摆了：转成整页经由，
        // 别留一个看不见的 `via_side_open`（之后转回宽屏会莫名其妙又弹出分栏）。
        if touch_page && self.via_side_open {
            self.via_side_open = false;
            self.via_page_open = !self.extras.via.is_empty();
        }
        // 触屏的经由页和车次详情一样是整页：直接替换列表与详情，不叠模态。
        // 不论宽窄都走这里，转屏后按新尺寸重排；桌面仍用居中弹窗。
        let touch_via_page = self.platform.pointer == theme::Pointer::Touch
            && self.detail.is_some()
            && self.via_page_open
            && !self.extras.via.is_empty();
        if touch_via_page {
            self.header_visible = false;
            self.via_side_open = false;
            self.via_page_size = None;
            egui::CentralPanel::default()
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.via_touch_page_ui(ui));
            return;
        }

        // 横屏（矮而宽）不画头部：标签页和版本都在左栏里，纵向空间让给内容。
        let landscape = self.bottom_bar()
            && ui.available_height() < theme::LANDSCAPE_MAX_HEIGHT
            && ui.available_width() >= theme::LANDSCAPE_MIN_WIDTH
            && !self.detail_open();
        // 手机上看整页详情时也不画头部：那一页自己有车次抬头和「返回」，
        // 上面再顶一条「页名 + 查询词」同样是白占一行（竖屏横屏都一样）。
        self.header_visible = !landscape && !touch_page;
        // 桌面竖屏的左栏：宽够、不是设置页、用户没收起；详情栏打开时只要窗口还能
        // 同时放下左栏、详情栏与结果区就继续保留，别让结果表忽然左移、控件跳到
        // 表格上方。判断放在 header 之前——左栏里放了「表格 / 路线」切换，顶栏那颗就不画了。
        let rail = !landscape
            && !touch_page
            && self.tab != Tab::Data
            && ui.available_width() >= WIDE_MIN_WIDTH
            && (!self.detail_open() || rail_with_detail_fits(ui.available_width()))
            && !self.rail_collapsed;
        self.rail_on = rail;
        if !landscape && !touch_page {
            egui::Panel::top("header")
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.header(ui));
        }
        // 右侧的详情栏与经由分栏是**临时**面板：它们占掉的宽度要还给结果表，
        // 否则每开一次详情，表格就要重新挑列、重新分配列宽。先清零，铺完面板再记。
        let mut side_panels = 0.0;
        if self.detail_open() && !touch_page {
            let available = ui.available_width();
            // 左栏保留时，右侧面板要给左栏留出默认宽度，保证结果区仍不少于
            // `SPLIT_MIN_CONTENT_WIDTH`；窄到放不下时上面的 `rail` 已经是 false。
            let rail_reserve = if rail {
                (available * theme::RAIL_WIDTH_RATIO)
                    .clamp(theme::RAIL_MIN_WIDTH, theme::RAIL_MAX_WIDTH)
            } else {
                0.0
            };
            if available >= WIDE_MIN_WIDTH {
                // 宽屏经由分栏：点详情入口条上的「经由」后从右侧再分出一块
                // （先 show 的右面板占最右，详情栏随之左移）。宽度假定同详情栏的
                // 36% 分法，下限 300 点保证站点/线路/里程三列都不被挤掉。
                let via_width = (available * 0.24).clamp(320.0, 400.0);
                if self.via_side_open && !self.extras.via.is_empty() {
                    if available >= WIDE_MIN_WIDTH + via_width + rail_reserve {
                        let shown = egui::Panel::right("via_right")
                            .resizable(true)
                            .default_size(via_width)
                            .min_size(300.0)
                            .max_size(480.0)
                            .frame(theme::detail_frame(ui))
                            .show(ui, |ui| self.via_side_ui(ui));
                        side_panels += shown.response.rect.width();
                    } else {
                        // 窗口分不出这一块：收起分栏；触屏下一帧按整页画，桌面用居中弹窗。
                        self.via_side_open = false;
                        self.via_page_open = true;
                    }
                }
                // 宽屏：右侧详情栏占窗口宽度的约 36%，仍保证至少 320 点。
                // 官方 `Panel::right(...).resizable(true)` 自带拖边界；上限同时给左侧
                // 内容（含已分出的 `via_right` 与保留的左栏）留出至少 [`SPLIT_MIN_CONTENT_WIDTH`]。
                let detail_budget =
                    (available - side_panels - rail_reserve - theme::SPLIT_MIN_CONTENT_WIDTH)
                        .max(theme::DETAIL_MIN_WIDTH);
                let detail_width = (available * theme::DETAIL_WIDTH_RATIO)
                    .clamp(theme::DETAIL_DEFAULT_MIN_WIDTH, theme::DETAIL_MAX_WIDTH)
                    .min(detail_budget);
                let detail_max =
                    (available - side_panels - rail_reserve - theme::SPLIT_MIN_CONTENT_WIDTH)
                        .clamp(theme::DETAIL_MIN_WIDTH, theme::DETAIL_RESIZE_MAX_WIDTH);
                let shown = egui::Panel::right("detail_right")
                    .resizable(true)
                    .default_size(detail_width)
                    .min_size(theme::DETAIL_MIN_WIDTH)
                    .max_size(detail_max)
                    .frame(theme::detail_frame(ui))
                    .show(ui, |ui| self.detail_ui(ui, false, "关闭"));
                side_panels += shown.response.rect.width();
            } else {
                // 窄屏：右侧栏会把结果表挤得不可用，改为底部详情面板。
                let detail_height = (ui.available_height() * 0.62).clamp(180.0, 560.0);
                egui::Panel::bottom("detail_bottom")
                    .resizable(true)
                    .default_size(detail_height)
                    .min_size(90.0)
                    .max_size(560.0)
                    .frame(theme::detail_frame(ui))
                    .show(ui, |ui| self.detail_ui(ui, true, "关闭"));
            }
        }
        set_side_panels_width(ui, side_panels);

        // 横屏：改成左右三栏——竖排入口窄栏 + 控件列 + 结果表。
        // `side_controls` 要先置位：横屏下面没有机会再赋值（分支末尾就 return 了），
        // 沿用上一帧的值会让路线视图把控件在结果列里再画一遍（在线开关画到三个）。
        self.side_controls = landscape || rail;
        if landscape && !touch_page {
            // 入口横着铺成一行要吃掉一整行（43 点 + 分隔线 = 横屏高度的七分之一），
            // 所以这里跟折叠后一样竖排：入口常驻，折叠只收起右边的控件列。
            egui::Panel::left("query_rail")
                .resizable(false)
                .exact_size(theme::LANDSCAPE_RAIL_WIDTH)
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.landscape_rail(ui));
            // 设置页没有查询控件，不占那一列（页内自己就写着数据版本与深浅色）。
            if !self.landscape_collapsed && self.tab != Tab::Data {
                // 0.44 是量出来的：站站那行要「模糊 + 两个 96 点的框 + ⇌ + 间距」≈ 312 点，
                // 侧栏内容宽（扣掉左右各 12 点留白）得比它再宽一点才不会换行。
                let side_width = (ui.available_width() * 0.44).clamp(312.0, 400.0);
                egui::Panel::left("query_side")
                    .resizable(false)
                    .exact_size(side_width)
                    .frame(theme::panel_frame(ui))
                    .show(ui, |ui| {
                        // 底部：版本 + 主题（头部在横屏隐藏了，这里补上）+ 折叠 + 动作行。
                        egui::Panel::bottom("side_actions")
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                ui.add_space(theme::GAP_XS);
                                ui.separator();
                                ui.horizontal(|ui| {
                                    if let Some(version) = self.data_version {
                                        ui.label(
                                            theme::mono(format!("数据 {}", date_ymd(version)))
                                                .weak(),
                                        )
                                        .on_hover_text("数据库版本 (meta.data_version)");
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        // 右到左：先放的在最右，所以「折叠」落在浅色右边、
                                        // 紧贴它要折叠的那一栏。
                                        if ui
                                            .add(egui::Button::new(meta("折叠")))
                                            .on_hover_text("收起左栏，只留标签页入口")
                                            .clicked()
                                        {
                                            self.landscape_collapsed = true;
                                        }
                                        self.theme_button(ui);
                                    });
                                });
                                if self.action_bar_needed() {
                                    self.action_bar(ui);
                                }
                            });
                        egui::ScrollArea::vertical()
                            .id_salt("side_controls")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                self.notice_banner(ui);
                                self.tab_ui(ui, TabPart::Controls);
                            });
                    });
            }
            egui::CentralPanel::default()
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.tab_ui(ui, TabPart::Results));
            return;
        }

        // 桌面竖屏：左栏放查询条件 + 视图切换 + 筛选 + 在线开关，右栏是结果。
        if rail {
            let available = ui.available_width();
            let width = (available * theme::RAIL_WIDTH_RATIO)
                .clamp(theme::RAIL_MIN_WIDTH, theme::RAIL_MAX_WIDTH);
            let max_width = (available - theme::SPLIT_MIN_CONTENT_WIDTH)
                .clamp(theme::RAIL_MIN_WIDTH, theme::RAIL_RESIZE_MAX_WIDTH);
            egui::Panel::left("query_rail")
                .resizable(true)
                .default_size(width)
                .min_size(theme::RAIL_MIN_WIDTH)
                .max_size(max_width)
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| {
                    egui::Panel::bottom("rail_actions")
                        .frame(egui::Frame::NONE)
                        .show(ui, |ui| {
                            ui.add_space(theme::GAP_XS);
                            ui.separator();
                            ui.horizontal(|ui| {
                                if ui
                                    .add(egui::Button::new(meta("收起左栏")))
                                    .on_hover_text(
                                        "把左栏收起来，结果区占满宽度（顶栏「参数」可以再展开）",
                                    )
                                    .clicked()
                                {
                                    self.rail_collapsed = true;
                                }
                            });
                        });
                    egui::ScrollArea::vertical()
                        .id_salt("rail_controls")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            self.notice_banner(ui);
                            self.tab_ui(ui, TabPart::Controls);
                        });
                });
            egui::CentralPanel::default()
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.tab_ui(ui, TabPart::Results));
            return;
        }

        // 触摸屏的底栏：标签页在最底下，动作行在它上面。
        // 之所以放底部：标签页与「查询/清空/模糊」这些都不是输入框，却是表格上方
        // 最占高度的东西；挪到拇指能够到的地方，表格就能多几行。
        if self.bottom_bar() && !touch_page {
            egui::Panel::bottom("tab_bar_bottom")
                .frame(theme::bar_frame(ui))
                .show(ui, |ui| self.tab_bar_segments(ui));
            if self.action_bar_needed() {
                egui::Panel::bottom("action_bar")
                    .frame(theme::bar_frame(ui))
                    .show(ui, |ui| self.action_bar(ui));
            }
        }

        egui::CentralPanel::default()
            .frame(theme::panel_frame(ui))
            .show(ui, |ui| {
                if touch_page {
                    // 整页详情：一页就是这一趟车，顶栏留着标签页与日期。
                    self.detail_page_ui(ui);
                    return;
                }
                self.notice_banner(ui);
                self.tab_ui(ui, TabPart::Stacked);
            });
    }

    /// 按当前标签页画它的某一半（竖屏整页 / 横屏左栏控件 / 横屏右栏结果）。
    fn tab_ui(&mut self, ui: &mut Ui, part: TabPart) {
        match self.tab {
            Tab::Train => self.train_ui(ui, part),
            Tab::Station => {
                // 触摸屏的「← 上一处」在顶栏里（`header_back`）；没有顶栏的横屏
                // 仍由内容区顶上，别让这条回头路在横屏上断掉。
                if part != TabPart::Results && !(self.bottom_bar() && self.header_visible) {
                    self.return_banner(ui);
                }
                self.station_ui(ui, part);
            }
            Tab::Od => self.od_ui(ui, part),
            Tab::Data => {
                if part != TabPart::Controls {
                    self.settings_ui(ui);
                }
            }
        }
    }

    /// 是否是触摸屏（底栏只在触摸屏上出现；桌面保持原来的三行头部）。
    fn bottom_bar(&self) -> bool {
        self.platform.pointer == theme::Pointer::Touch
    }

    /// 桌面没有左栏（左栏收起 / 被详情挤掉）且宽度够时，结果区上方的筛选、
    /// 排序与在线开关排成多栏，横向用满腾出来的空间、少占表格高度。
    fn results_controls_in_columns(&self, ui: &Ui) -> bool {
        !self.bottom_bar()
            && !self.side_controls
            && ui.available_width() >= theme::CONTROLS_COLUMNS_MIN_WIDTH
    }

    /// 站站结果里出发 / 到达是否有多座可选车站（决定显示不显示两组筛选）。
    fn od_has_filter_choices(&self) -> bool {
        self.od_filter_choices.has_choices()
            || self.od_from_options.len() > 1
            || self.od_to_options.len() > 1
    }

    /// 站站表格视图在结果区顶上的多栏控件带是否启用（筛选 + 排序 + 在线同一排）。
    fn od_wide_controls(&self, ui: &Ui) -> bool {
        self.results_controls_in_columns(ui) && self.od_has_filter_choices()
    }

    /// 车站页在左栏收起后把同城站筛选与排序并成两栏。
    fn station_wide_band(&self, ui: &Ui) -> bool {
        self.results_controls_in_columns(ui) && self.station_filter_visible()
    }

    /// 当前页有没有动作可放：没输入时底栏只剩一条空栏，不如收起来。
    ///
    /// 三个查询页的底栏是「清空 + 列设置（只在横屏）+ 开行统计」。
    ///
    /// 「列设置」常驻（竖屏在顶栏右上），所以三个查询页的底栏一直要有——「先把列配好
    /// 再查」正是没有输入的时候想做的事（数据页没有底栏）。
    fn action_bar_needed(&self) -> bool {
        !matches!(self.tab, Tab::Data)
    }

    /// 底栏的动作行：把「不是输入框、又占表格上方空间」的控件收在这里。
    ///
    /// 三个查询页统一成同一行：左边「清空」，右跟这一页的开行统计
    /// （`● 当日开行 ○ 当日不开行`，原来那一行「当日开行 N 趟」）。
    /// 数据页不需要动作行。
    fn action_bar(&mut self, ui: &mut Ui) {
        // 触摸屏的排序 chips 放这里：表格上方少一行，排序又落在拇指够得到的位置。
        // 路线视图也有自己的一套（出发 / 到达 / 历时），同样落在这里，卡片上方就只剩
        // 输入框与「出发晚于」。
        let sort_changed = match self.tab {
            Tab::Od if self.od_view == OdView::Route => {
                route::sort_ui(ui, &mut self.route_state);
                false
            }
            Tab::Od if self.od_results.len() > 1 => {
                self.normalize_od_sort();
                sort_chips(
                    ui,
                    &mut self.od_sort,
                    od_sort_options(self.online_enabled),
                    &[(SortKey::Fare, OD_FARE_SORT_TIP)],
                )
            }
            Tab::Station if self.station_board.len() > 1 => {
                sort_chips(ui, &mut self.station_sort, &STATION_SORT_OPTIONS, &[])
            }
            _ => false,
        };
        if sort_changed {
            self.table_cursor.reveal = true;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            match self.tab {
                Tab::Od => self.od_bar(ui),
                Tab::Train => self.train_bar(ui),
                Tab::Station => self.station_bar(ui),
                Tab::Data => {}
            }
        });
    }

    /// 筛选条件数（用于底栏按钮的激活计数）。
    fn code_filter_active_count(filter: TrainCodeFilter) -> usize {
        usize::from(filter.classes.is_active()) + usize::from(filter.letter.is_active())
    }

    /// 当前页的筛选条件数。
    fn filter_active_count(&self, tab: Tab) -> usize {
        match tab {
            Tab::Od => {
                usize::from(self.od_filter_from.is_some())
                    + usize::from(self.od_filter_to.is_some())
                    + Self::code_filter_active_count(self.od_filter_code)
            }
            Tab::Train => Self::code_filter_active_count(self.train_filter_code),
            Tab::Station => {
                usize::from(
                    self.station_options.len() > 1
                        && self.station_selected.len() != self.station_options.len(),
                ) + Self::code_filter_active_count(self.station_filter_code)
            }
            Tab::Data => 0,
        }
    }

    /// 触摸端底栏的筛选入口：替换原先低频的「清空」按钮。
    fn filter_entry_ui(&mut self, ui: &mut Ui, tab: Tab, visible: bool) {
        if !visible {
            return;
        }
        let count = self.filter_active_count(tab);
        let label = if count > 0 {
            format!("筛选 · {count}")
        } else {
            "筛选".to_owned()
        };
        let height = theme::bar_height() - 8.0;
        let mut button = egui::Button::new(meta(label))
            .min_size(egui::vec2(0.0, height))
            .frame(true);
        if count > 0 {
            button = button.fill(ui.visuals().selection.bg_fill);
        }
        if ui.add(button).clicked() {
            self.filter_sheet_open = !self.filter_sheet_open;
        }
    }

    /// 清除当前页的全部筛选条件。
    fn clear_filters(&mut self, tab: Tab) {
        match tab {
            Tab::Od => {
                self.od_filter_from = None;
                self.od_filter_to = None;
                self.od_filter_code.clear();
                self.od_filter_open = false;
            }
            Tab::Train => self.train_filter_code.clear(),
            Tab::Station => {
                self.station_selected = self
                    .station_options
                    .iter()
                    .map(|option| option.index)
                    .collect();
                self.station_filter_code.clear();
                self.reload_station_board();
            }
            Tab::Data => {}
        }
        self.table_cursor.reveal = true;
    }

    /// 触摸端筛选弹层：从底栏「筛选」打开，所有条件集中在一处，
    /// 不再把结果表上方挤掉几行。
    fn filter_sheet_overlay(&mut self, ctx: &egui::Context) {
        if !self.filter_sheet_open || !self.bottom_bar() {
            return;
        }
        let tab = self.tab;
        let visible = match tab {
            Tab::Od => self.od_view == OdView::Table && self.od_filter_visible(),
            Tab::Train => self.train_filter_visible(),
            Tab::Station => self.station_filter_visible(),
            Tab::Data => false,
        };
        if !visible {
            self.filter_sheet_open = false;
            return;
        }
        let screen = self.safe_screen(ctx);
        let outer_margin = 12.0;
        let inner_margin = 16.0;
        // Frame 的 inner_margin 是在内容宽度之外再加一圈，所以这里先把两侧边距扣掉，
        // 真机上才不会顶到屏幕边缘、把圆角裁掉。
        let width = (screen.x - outer_margin * 2.0 - inner_margin * 2.0).clamp(240.0, 480.0);
        // 弹窗别缩成一条窄卡片：给足纵向空间，筛选行较少时也保持稳定的拇指操作区。
        let sheet_height = (screen.y * 0.5).clamp(320.0, 560.0);
        let header_height = theme::control_height();
        let footer_height = theme::bar_height();
        let body_height = (sheet_height
            - header_height
            - footer_height
            - theme::GAP_S * 2.0
            - inner_margin * 2.0)
            .max(140.0);
        let actual_height =
            body_height + header_height + footer_height + theme::GAP_S * 2.0 + inner_margin * 2.0;
        let frame = egui::Frame::new()
            .fill(ctx.style_of(ctx.theme()).visuals.panel_fill)
            .stroke(
                ctx.style_of(ctx.theme())
                    .visuals
                    .widgets
                    .noninteractive
                    .bg_stroke,
            )
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(inner_margin as i8);
        let size_key = (width.round() as i32, actual_height.round() as i32);
        let mut close = false;
        let mut clear = false;
        let _ = egui::Modal::new(egui::Id::unique((
            "llt-filter-sheet",
            tab.label(),
            size_key,
        )))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(140))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_min_height(actual_height - inner_margin * 2.0);
            ui.horizontal(|ui| {
                ui.label(bold(format!("筛选 · {}", tab.label())).size(theme::FONT_SECTION));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(setting_label("完成"))
                                .min_size(egui::vec2(0.0, theme::control_height())),
                        )
                        .clicked()
                    {
                        close = true;
                    }
                });
            });
            ui.add_space(theme::GAP_XS);
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = theme::control_height();
                ui.spacing_mut().button_padding = theme::chip_padding();
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                ui.spacing_mut().item_spacing.y = theme::GAP_S;
                egui::ScrollArea::vertical()
                    .id_salt("filter_sheet_scroll")
                    .min_scrolled_height(body_height)
                    .max_height(body_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let changed = match tab {
                            Tab::Od => self.od_filter_body_ui(ui),
                            Tab::Train => code_filter_rows_ui(
                                ui,
                                &mut self.train_filter_code,
                                &self.train_filter_choices,
                            ),
                            Tab::Station => self.station_filter_body_ui(ui),
                            Tab::Data => false,
                        };
                        if changed {
                            self.table_cursor.reveal = true;
                        }
                    });
            });
            ui.add_space(theme::GAP_S);
            ui.separator();
            ui.add_space(theme::GAP_XS);
            let height = theme::bar_height() - 8.0;
            let active = self.filter_active_count(tab) > 0;
            if ui
                .add_enabled(
                    active,
                    egui::Button::new(setting_label("清除筛选"))
                        .min_size(egui::vec2(ui.available_width(), height)),
                )
                .clicked()
            {
                clear = true;
            }
        });
        if clear {
            self.clear_filters(tab);
        }
        if close {
            self.filter_sheet_open = false;
        }
    }

    /// 站站的动作行：筛选 / 列设置 / 在线查询（开关 / 状态），开行计数贴右。
    ///
    /// 触摸屏底栏就两行（排序 chips + 这一行），所以在线查询的状态不单独占一行，
    /// 而是接在计数后面当 note；失败了也只给一个「重试」。
    fn od_bar(&mut self, ui: &mut Ui) {
        self.filter_entry_ui(
            ui,
            Tab::Od,
            self.od_view == OdView::Table && self.od_filter_visible(),
        );
        // 手机竖屏的「列设置」在顶栏右上（`header_columns`）；横屏没有顶栏，仍在这里
        // （触屏没有右键表头，查询行末尾又容易被键盘顶走）。
        let screen = self.safe_screen(ui.ctx());
        if !self.header_visible {
            let auto = self.od_auto_columns(ui.available_width());
            column_picker(
                ui,
                ColumnTable {
                    salt: "od_results",
                    title: "站站",
                    picked: &mut self.od_columns,
                    auto,
                },
                columns::OdColumn::ALL,
                columns::OdColumn::spec,
                screen,
            );
            // 横屏没有顶栏：「路线 / 表格」跟着「列设置」落在这一行。
            self.od_view_switch(ui);
        }
        online_toggle(ui, &mut self.online_enabled, &mut self.online);
        // 失败时只给一个「重试」，原文（「失败，在线数据不可用：…」）进悬停：
        // 这句话太长，摆在底栏里不是折行就是挤掉计数。
        if self.online.has_error() {
            let hover = self.online.status().unwrap_or_default();
            if ui.small_button("重试").on_hover_text(hover).clicked() {
                self.online.retry();
            }
        }
        // 查到的联网状态并进计数那一行当 note（`● 22 ○ 0 · 19:56 更新`）：
        // 底栏就两行，不为了这一句小字再抬一行。放不下就整句省掉——计数在最前面，
        // 不能让它把计数拖成两行（窄屏实测被裁成「6」「4」碎片）。
        let (running, not_running) = self.running_split();
        let font = egui::FontId::proportional(theme::FONT_META);
        let note = self.online.status().filter(|status| {
            let needed = counts_width(ui, running, not_running)
                + text_width(ui, NOTE_SEPARATOR, font.clone())
                + text_width(ui, status, font.clone());
            // `available_width()` 已经扣掉上一个控件后面的间距，不用再加一次。
            ui.available_width() >= needed
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            counts_line(ui, note, running, not_running);
        });
    }

    /// 站站页的清空：两个站名都清掉、结果跟着空，焦点还给出发框。
    fn clear_od(&mut self) {
        self.od_from.clear();
        self.od_to.clear();
        self.od_last = OdField::From;
        self.focus_request = Some(FocusField::OdFrom);
        self.refresh_od();
    }

    /// 按车次的动作行：筛选 + 计数。
    fn train_bar(&mut self, ui: &mut Ui) {
        self.filter_entry_ui(ui, Tab::Train, self.train_filter_visible());
        // 手机竖屏的「列设置」在顶栏右上（`header_columns`）；横屏没有顶栏，仍在这里
        // （触屏没有右键表头，查询行末尾又容易被键盘顶走）。
        let screen = self.safe_screen(ui.ctx());
        if !self.header_visible {
            column_picker(
                ui,
                ColumnTable {
                    salt: "train_results",
                    title: "车次",
                    picked: &mut self.train_columns,
                    auto: columns::TrainColumn::auto(ui.available_width()),
                },
                columns::TrainColumn::ALL,
                columns::TrainColumn::spec,
                screen,
            );
        }
        let (running, not_running) = self.running_split();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            counts_line(ui, None, running, not_running);
        });
    }

    /// 按车站的动作行：筛选 + 计数。
    fn station_bar(&mut self, ui: &mut Ui) {
        self.filter_entry_ui(ui, Tab::Station, self.station_filter_visible());
        // 手机竖屏的「列设置」在顶栏右上（`header_columns`）；横屏没有顶栏，仍在这里
        // （触屏没有右键表头，查询行末尾又容易被键盘顶走）。
        let screen = self.safe_screen(ui.ctx());
        if !self.header_visible {
            column_picker(
                ui,
                ColumnTable {
                    salt: "station_board",
                    title: "车站",
                    picked: &mut self.station_columns,
                    auto: columns::StationColumn::auto(
                        ui.available_width(),
                        self.station_selected.len() > 1,
                    ),
                },
                columns::StationColumn::ALL,
                columns::StationColumn::spec,
                screen,
            );
        }
        let (running, not_running) = self.running_split();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            counts_line(ui, None, running, not_running);
        });
    }

    /// 当前列表里「当日开行 / 不开行」的条数（只统计已经在手上的结果）。
    fn running_split(&self) -> (usize, usize) {
        let selected = ymd(self.dates.get(self.tab));
        match self.tab {
            Tab::Train => self
                .train_results
                .iter()
                .filter(|train| self.train_filter_code.matches_row(*train))
                .fold((0, 0), |(on, off), train| {
                    if self.train_state(train, selected) == lltdb::date::RunState::Running {
                        (on + 1, off)
                    } else {
                        (on, off + 1)
                    }
                }),
            // 车站 / 站站两页的状态是查询时按页面日期算好的，直接数（车站页要过车次筛选）。
            Tab::Station => self
                .station_board
                .iter()
                .filter(|stop| self.station_filter_code.matches_row(*stop))
                .fold((0, 0), |(on, off), stop| {
                    if stop.state == lltdb::date::RunState::Running {
                        (on + 1, off)
                    } else {
                        (on, off + 1)
                    }
                }),
            Tab::Od => self
                .od_results
                .iter()
                .filter(|hit| self.od_filtered(hit))
                .fold((0, 0), |(on, off), hit| {
                    if hit.state == lltdb::date::RunState::Running {
                        (on + 1, off)
                    } else {
                        (on, off + 1)
                    }
                }),
            _ => (0, 0),
        }
    }

    /// 站站结果是否通过了「出发站 / 到达站」与车次筛选。
    fn od_filtered(&self, hit: &OdResult) -> bool {
        od_station_filter_matches(
            hit,
            self.od_filter_from.as_deref(),
            self.od_filter_to.as_deref(),
        ) && self.od_filter_code.matches_row(hit)
    }

    /// 系统「返回」（Android 的左/右边缘滑动、返回键都是它）。
    ///
    /// 顺序与常见手机应用一致：先关最上面那层自己开的页面（列清单 →
    /// 经由 → 车次详情），再退掉「从详情跳到车站」的那一跳，都没有时才把控制权
    /// 交回系统退出应用。软键盘由系统自己先收，不会走到这里。
    fn handle_back(&mut self, ctx: &egui::Context) {
        if !ctx.input(|input| input.key_pressed(egui::Key::BrowserBack)) {
            return;
        }
        if self.filter_sheet_open {
            self.filter_sheet_open = false;
        } else if close_columns_ui(ctx) {
            // 列清单：返回键先收它，再轮到详情/退出。
        } else if self.via_side_open {
            // 宽屏经由分栏：它比经由弹窗更靠「外」，先收它。
            self.via_side_open = false;
        } else if self.via_page_open {
            self.via_page_open = false;
        } else if self.detail_open() && !self.back_undoes_jump() {
            self.close_detail();
        } else if self.tab == Tab::Station && self.return_point.is_some() {
            // 车站页左上角顶着「← 站站 / 车次」（从车次详情点站名跳过来的）。
            // 返回手势要和那颗按钮一个效果：退这一跳，而不是一头撞到「退出应用」。
            self.go_back();
        } else if let Some(control) = &self.platform.control {
            control.exit();
        }
    }

    /// 这一下系统返回是在退「从详情跳到车站」的那一跳吗？
    ///
    /// 条件：当前在车站页且记着现场；而且左边那层详情要么没开，要么就是当时那一趟车
    /// （宽屏跳站名时详情不关）。若详情是刚在车站结果里点开的另一趟车，返回还是先关它。
    fn back_undoes_jump(&self) -> bool {
        let Some(point) = &self.return_point else {
            return false;
        };
        self.tab == Tab::Station
            && self
                .detail
                .as_ref()
                .is_none_or(|detail| detail.summary.index == point.train_index)
    }

    /// 桌面键盘：Esc 依次收起列设置 / 经由 / 车次详情。
    ///
    /// 文本输入与日期选择这类 egui 弹窗自己处理 Escape，这里不抢；
    /// 列设置、经由页是应用自己的模态，由这里统一收。
    fn handle_escape(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused() {
            return;
        }
        // 先看这一下 Esc 有没有「自己的东西」可关；没有就不消费，
        // 留给 egui 的日期选择 / 下拉（它们只在没被吃掉时才能收到 Esc）。
        let target = if self.filter_sheet_open {
            Some(EscapeTarget::FilterSheet)
        } else if columns_ui_open(ctx) {
            Some(EscapeTarget::Columns)
        } else if self.via_page_open {
            Some(EscapeTarget::ViaPage)
        } else if self.via_side_open {
            Some(EscapeTarget::ViaSide)
        } else if self.detail_open() {
            Some(EscapeTarget::Detail)
        } else {
            None
        };
        let Some(target) = target else {
            return;
        };
        if !ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
            return;
        }
        match target {
            EscapeTarget::FilterSheet => self.filter_sheet_open = false,
            EscapeTarget::Columns => {
                close_columns_ui(ctx);
            }
            EscapeTarget::ViaPage => {
                self.via_page_open = false;
                self.via_page_size = None;
            }
            EscapeTarget::ViaSide => self.via_side_open = false,
            EscapeTarget::Detail => self.close_detail(),
        }
    }

    /// 桌面快捷键：Ctrl+1..4 直接切页，Ctrl+F（或不在输入框时的 `/`）聚焦搜索框。
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.memory(|memory| memory.top_modal_layer().is_some()) || ctx.any_popup_open() {
            return;
        }
        let mut target = None;
        ctx.input_mut(|input| {
            for (key, tab) in [
                (Key::Num1, Tab::Od),
                (Key::Num2, Tab::Train),
                (Key::Num3, Tab::Station),
                (Key::Num4, Tab::Data),
            ] {
                // 物理 Ctrl 在 egui 里是 ctrl:true / command:false，用 COMMAND 匹配不上；
                // 两个都试，Windows/Linux 与 macOS 的 Cmd 都能用。
                if input.consume_key(Modifiers::CTRL, key)
                    || input.consume_key(Modifiers::MAC_CMD, key)
                {
                    target = Some(tab);
                }
            }
        });
        if let Some(tab) = target {
            self.switch_tab(tab, true);
            return;
        }

        let text_focus = ctx.text_edit_focused();
        let focus = ctx.input_mut(|input| {
            input.consume_key(Modifiers::CTRL, Key::F)
                || input.consume_key(Modifiers::MAC_CMD, Key::F)
                || (!text_focus && input.consume_key(Modifiers::NONE, Key::Slash))
        });
        if focus && self.tab != Tab::Data {
            self.focus_request = Some(self.focus_field(self.tab));
        }
    }

    /// Enter 在搜索框里：直接打开当前结果第一条。
    fn open_first_result(&mut self, tab: Tab) {
        let id = match tab {
            Tab::Od => self.od_results.first().map(|hit| hit.train_index),
            Tab::Train => self.train_results.first().map(|train| train.index),
            Tab::Station => self.station_board.first().map(|stop| stop.train_index),
            Tab::Data => None,
        };
        if let Some(id) = id {
            self.table_cursor = TableCursor {
                row: Some(0),
                armed: true,
                reveal: false,
            };
            self.select_train(id);
        }
    }

    /// 输入框里按回车：桌面打开第一条；手机软键盘的「搜索 / 完成」只收键盘。
    ///
    /// 手机上的结果本来就是边打边查，动作键把用户带进详情反而要再退回来；
    /// 打开详情统一交给点行。站站「出发」的「下一项」不走这里（见 `od_ui`）。
    fn enter_or_open(&mut self, ctx: &egui::Context, tab: Tab) {
        if self.ime_action.is_some() {
            ctx.memory_mut(|memory| memory.stop_text_input());
        } else {
            self.open_first_result(tab);
        }
    }

    /// 桌面键盘：←/→ 切换标签页（站站 / 车次 / 车站 / 设置）。
    ///
    /// 输入框里不抢（←/→ 是移光标）；弹窗 / 模态打开时也不抢，避免在弹窗背后换页。
    fn handle_tab_keys(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused()
            || ctx.memory(|memory| memory.focused().is_some())
            || ctx.any_popup_open()
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
        {
            return;
        }
        let mut direction = 0;
        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
                direction -= 1;
            }
            if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
                direction += 1;
            }
        });
        if direction == 0 {
            return;
        }
        let tabs = [Tab::Od, Tab::Train, Tab::Station, Tab::Data];
        let current = tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0) as isize;
        let next = (current + direction).clamp(0, tabs.len() as isize - 1) as usize;
        if tabs[next] != self.tab {
            self.switch_tab(tabs[next], false);
        }
    }

    /// 「设置」页：外观 + 表格 + 启动 + 数据 + 配置与关于（子章节）。
    fn settings_ui(&mut self, ui: &mut Ui) {
        let mut outcome = crate::data::DataOutcome::default();
        egui::ScrollArea::vertical()
            .id_salt("settings_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // 设置页条目多，纵向间距比别处再紧一档（8 → 4）。
                ui.spacing_mut().item_spacing.y = theme::GAP_XS;
                self.appearance_settings_ui(ui);
                settings_section_divider(ui);
                self.table_settings_ui(ui);
                settings_section_divider(ui);
                self.startup_settings_ui(ui);
                settings_section_divider(ui);
                // 数据是设置的一个子章节：复用它的内容，但滚动容器由本页统一提供。
                self.data.contents(ui, &self.db_path, &mut outcome);
                settings_section_divider(ui);
                self.config_about_ui(ui);
            });
        self.apply_data_outcome(outcome);
    }

    /// 等 egui 把 `set_zoom_factor` 应用完；之后把键盘（Ctrl +/-/0）改的缩放读回来。
    fn sync_zoom(&mut self, ctx: &egui::Context) {
        let zoom = ctx.zoom_factor();
        if let Some(target) = self.pending_zoom {
            if (zoom - target).abs() < 0.001 {
                self.pending_zoom = None;
            }
            return;
        }
        if (zoom - self.ui_scale).abs() > 0.001 {
            self.ui_scale = zoom;
        }
    }

    /// 设置界面缩放（0.8–1.6），下一帧生效；落盘由 `persist` 的快照比较负责。
    fn set_ui_scale(&mut self, ctx: &egui::Context, scale: f32) {
        let scale = scale.clamp(0.8, 1.6);
        self.ui_scale = scale;
        self.pending_zoom = Some(scale);
        ctx.set_zoom_factor(scale);
    }

    /// 「外观」小节：深浅色、界面缩放（字号、按钮、间距一起变）与表格行高（只动行距）。
    fn appearance_settings_ui(&mut self, ui: &mut Ui) {
        setting_heading(ui, "外观");
        let label_width = theme::SETTING_LABEL_WIDTH_WIDE;
        ui.horizontal(|ui| {
            setting_label_cell(ui, "深浅色", label_width);
            for (choice, label) in [
                (config::ThemeChoice::System, "跟随系统"),
                (config::ThemeChoice::Light, "浅色"),
                (config::ThemeChoice::Dark, "深色"),
            ] {
                // `Button::selectable` 只在选中时画边框，未选中的看起来像正文；
                // `frame_when_inactive(true)` 让三个选项都长成按钮。
                if ui
                    .add(
                        egui::Button::new(setting_label(label))
                            .selected(self.theme == choice)
                            .frame_when_inactive(true),
                    )
                    .clicked()
                {
                    self.set_theme(ui.ctx(), choice);
                }
            }
        });
        ui.add_space(theme::GAP_XS);
        let scale = (self.ui_scale * 100.0).round() as u16;
        if let Some(percent) = percent_setting_row(ui, "界面缩放", label_width, scale, 80, 160)
        {
            self.set_ui_scale(ui.ctx(), f32::from(percent) / 100.0);
        }
        ui.label(meta("字号、按钮和间距一起缩放；Ctrl + / Ctrl - / Ctrl 0 也能调。").weak());
        if let Some(percent) = percent_setting_row(
            ui,
            "表格行高（相对）",
            label_width,
            self.row_percent,
            90,
            180,
        ) {
            self.set_row_percent(percent);
        }
    }

    /// 设置表格行高百分比（90–180）；行高下一帧直接跟上，不用等 egui 应用什么。
    fn set_row_percent(&mut self, percent: u16) {
        theme::set_row_percent(percent);
        self.row_percent = theme::row_percent();
    }

    /// 「表格」小节：一键把四张表的自定义列与列宽恢复默认。
    fn table_settings_ui(&mut self, ui: &mut Ui) {
        setting_heading(ui, "表格");
        ui.add_space(theme::GAP_XS);
        let confirmed = confirm_action(
            ui,
            egui::Id::unique("settings_reset_tables"),
            "恢复默认列与列宽",
            "确认清除四张结果表的自定义列与列宽？",
            "确认重置",
        );
        if confirmed {
            self.reset_table_columns(ui.ctx());
        }
        ui.label(
            meta("站站 / 车次 / 车站结果表与详情停站表的列显隐、顺序与列宽一并恢复为按窗口宽度自动。")
                .weak(),
        );
    }

    /// 清掉四张表的自定义列、列序与列宽（工作副本 + 落盘快照）。
    fn reset_table_columns(&mut self, ctx: &egui::Context) {
        self.od_columns = None;
        self.train_columns = None;
        self.station_columns = None;
        self.stop_columns = None;
        self.column_widths = config::ColumnWidths::default();
        ctx.data_mut(|data| {
            for table in WidthTable::ALL {
                let salt = table.salt();
                data.remove::<Vec<f32>>(egui::Id::unique((salt, "widths")));
                data.remove::<Vec<&'static str>>(egui::Id::unique((salt, "widths_keys")));
                data.remove::<i32>(egui::Id::unique((salt, "widths_seeded")));
                data.remove::<u8>(egui::Id::unique((salt, "widths_seed_grace")));
                data.remove::<i32>(egui::Id::unique(("table_viewport", salt)));
                data.remove::<f32>(egui::Id::unique(("table_width", salt)));
                data.remove_temp::<Vec<String>>(egui::Id::unique((salt, "column_order")));
            }
        });
    }

    /// 「启动」小节：启动时是否自动检查线上数据版本。
    fn startup_settings_ui(&mut self, ui: &mut Ui) {
        setting_heading(ui, "启动");
        let label_width = theme::SETTING_LABEL_WIDTH_WIDE;
        ui.horizontal(|ui| {
            setting_label_cell(ui, "启动时", label_width);
            ui.checkbox(
                &mut self.check_updates_on_startup,
                setting_label("检查数据更新"),
            );
        });
        ui.label(
            meta("开启时每次启动只请求线上版本号（约 2 KB）；关闭后仍可在下方「更新」里手动检查。")
                .weak(),
        );
    }

    /// 「配置与关于」小节：应用版本、渲染后端、配置文件路径与恢复默认外观/表格。
    fn config_about_ui(&mut self, ui: &mut Ui) {
        setting_heading(ui, "配置与关于");
        let label_width = theme::SETTING_LABEL_WIDTH_WIDE;
        setting_info_row(
            ui,
            "应用版本",
            env!("CARGO_PKG_VERSION").to_owned(),
            label_width,
        );
        let backend = if self.platform.active_gpu.is_empty() {
            "未知".to_owned()
        } else {
            self.platform.active_gpu.clone()
        };
        setting_info_row(ui, "渲染后端", backend, label_width);
        settings_config_path_ui(ui, &self.config_path, label_width);
        ui.add_space(theme::GAP_XS);
        let confirmed = confirm_action(
            ui,
            egui::Id::unique("settings_reset_defaults"),
            "恢复默认设置",
            "确认恢复默认外观、行高、表格列与启动项？查询词与数据库不受影响。",
            "确认恢复",
        );
        if confirmed {
            self.reset_display_settings(ui.ctx());
        }
    }

    /// 恢复设置页能改的外观 / 表格 / 启动项（不动查询词与数据库）。
    fn reset_display_settings(&mut self, ctx: &egui::Context) {
        self.set_theme(ctx, config::ThemeChoice::System);
        self.set_ui_scale(ctx, 1.0);
        self.set_row_percent(100);
        self.check_updates_on_startup = true;
        self.reset_table_columns(ctx);
    }

    /// 数据页的副作用：替换库文件前放开连接，完成后重开并重跑查询。
    fn apply_data_outcome(&mut self, outcome: crate::data::DataOutcome) {
        if outcome.close_db && self.db.is_some() {
            self.db = None;
            self.db_suspended = true;
        }
        if outcome.reload_db {
            self.db_suspended = false;
            // `open_db` 自己会重读一遍本地状态（与「数据」页用的是同一份），这里不再重复 refresh。
            self.open_db();
        }
    }

    /// 推进数据页的后台任务（每帧一次，不等数据页被绘制）。
    fn poll_data(&mut self, ctx: &egui::Context) {
        let mut outcome = crate::data::DataOutcome::default();
        self.data.poll(&self.db_path, &mut outcome);
        self.apply_data_outcome(outcome);
        if self.data.busy() {
            // 任务没结束前偶尔催一帧：界面空闲时不会自己重绘，进度与结果就没人来收。
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Android（触摸）上的车次详情：整页，而不是把列表压成半屏的底部面板。
    ///
    /// 手机的逻辑宽度只有约 440 点，底部面板和列表各分一半后停站表只剩几行。
    /// 这里直接把列表换成详情（不是叠一个模态）：中央面板本来就给了确定的宽高，
    /// 「按行取整」的停站表才有稳定高度。之前用模态时，模态是按内容自动长高的，
    /// 停站表又拿 `available_height()` 算行数，两者互相喂——手指按住不放（每帧都在
    /// 重绘）时整页会一路往上跑。
    fn detail_page_ui(&mut self, ui: &mut Ui) {
        self.detail_ui(ui, true, "返回");
    }

    /// 触屏的经由页：和车次详情一样是整页，替换列表与详情，不叠模态。
    ///
    /// 页面自带「返回」；返回键 / Esc 先收这一页，再退回详情。
    fn via_touch_page_ui(&mut self, ui: &mut Ui) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let mut stations_only = self.via_stations_only;
        let close =
            via_page_content_ui(ui, detail, &self.extras.via, &mut stations_only, true, true);
        self.via_stations_only = stations_only;
        if close {
            self.via_page_open = false;
        }
    }
}

// ---------------------------------------------------------------- 辅助函数

/// 某个查询页的日期选择。`salt` 区分三个页面各自的日历弹窗状态。
///
/// `with_weekday` 为假时只画按钮本身（星期与「今天」从弹窗里也能看到），
/// 用在横屏侧栏这种窄地方。
/// 返回 `true` 表示日期被改过。
///
/// 站站 / 车站的「当日开行」是查询时按日期算好写进每行的（`*_on` 系列），
/// 所以改日期必须重查一次，不能只重画。
fn date_picker(ui: &mut Ui, date: &mut Date, salt: &'static str) -> bool {
    let mut changed = ui
        .add(
            DatePickerButton::new(date)
                .id_salt(salt)
                .show_icon(false)
                .highlight_weekends(false)
                .calendar_week(false)
                .start_end_years(2000..=2100),
        )
        .changed();
    // 日期后面固定跟星期：只看「12-03」看不出是周几，排行程时要现算。
    // 星期必须整块不折行：剩余宽度不够时由外层 `horizontal_wrapped` 把整个「周五」
    // 挪到下一行；之前默认逐字折行会把「周 / 五」拆开，两半各占一行，行距也塌了。
    ui.add(egui::Label::new(meta(weekday_cn(*date)).weak()).wrap_mode(egui::TextWrapMode::Extend));
    let current_date = clock::today();
    if *date != current_date {
        ui.add_space(theme::GAP_XS);
        if ui.add(egui::Button::new(meta("今天"))).clicked() {
            *date = current_date;
            changed = true;
        }
    }
    changed
}

/// 查询行里的「模糊搜索」开关（车次页没有这个开关）。
struct FuzzyToggle<'a> {
    value: &'a mut bool,
    label: &'a str,
    tip: &'a str,
}

/// 查询行末尾那一截的处理结果。
#[derive(Default)]
struct TailResponse {
    /// 日期变了：站站 / 车站要重查（开行状态按日期算）。
    date_changed: bool,
    fuzzy_changed: bool,
    cleared: bool,
}

/// 查询行的公共尾巴：日期（星期 + 「今天」）、模糊开关、清空、摘要。
///
/// 三个查询页的输入行都是「输入 → 日期 → 模糊 → 清空 → 摘要」，差别只在有没有
/// 模糊开关、要不要摘要。以前三处各抄一份，日期带不带星期、清空在不在都靠自觉，
/// 于是同一件事三个样；现在尾巴统一走这里，输入框与刷新仍由各页自己管。
fn query_row_tail(
    ui: &mut Ui,
    date: &mut Date,
    date_salt: &'static str,
    fuzzy: Option<FuzzyToggle<'_>>,
    clear: bool,
    summary: Option<String>,
) -> TailResponse {
    let mut out = TailResponse {
        date_changed: date_picker(ui, date, date_salt),
        ..TailResponse::default()
    };
    if let Some(FuzzyToggle { value, label, tip }) = fuzzy {
        out.fuzzy_changed = ui.checkbox(value, meta(label)).on_hover_text(tip).changed();
    }
    if clear {
        out.cleared = ui.add(egui::Button::new(meta("清空"))).clicked();
    }
    if let Some(summary) = summary {
        ui.label(meta(summary).weak());
    }
    out
}

/// 交换按钮里「⇌」的字号：按「字形行高 + 按钮内边距 ≤ 控件高度」反推。
///
/// 写死字号会出事：桌面控件高 30、按钮内边距 5+5，22 点字的行高约 27，
/// 加起来 37 点，按钮比输入框高一截，整行就对不齐了。
fn swap_glyph_size(ui: &Ui, button_size: f32) -> f32 {
    let padding = 2.0 * ui.spacing().button_padding.y;
    let row_height = |glyph: f32| {
        ui.ctx()
            .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(glyph)))
    };
    let mut glyph = (button_size * 0.7).round();
    while glyph > 8.0 && row_height(glyph) + padding > button_size {
        glyph -= 1.0;
    }
    glyph
}

/// 查询输入框。触摸屏上文字居中（水平和垂直），鼠标端保持默认的左对齐。
/// 查询输入框。
///
/// `salt` 必须给一个固定值：这几个输入框所在的布局会随结果有无、底栏位置变化
/// （`TabPart` 的 Input / Results / Stacked 三态），自动 id 跟着位置走，一刷新
/// 就变成“另一个输入框”——egui 的焦点随即丢掉，表现是**只能打进第一个字符**
/// （之后的输入法上屏事件因为没有焦点全被丢弃）。
/// 画一个查询输入框，返回它的 `Response`。
///
/// 触摸屏上**第一次点进一个已经有字的输入框会全选**：接着打字就是替换，原文还看得见；
/// 再点一次才把光标挪到某个字上改。鼠标端不动，还是普通的点击定位光标。
fn query_field(
    ui: &mut Ui,
    salt: &'static str,
    suggestion: Option<&'static str>,
    text: &mut String,
    hint: &str,
    width: f32,
) -> egui::Response {
    let popup_open = suggestion.is_some_and(|salt| popup_open(ui, salt));
    // 点进输入框就全选原来的字（桌面与触屏一致）：打字即替换、原文还看得见；
    // 再点一次才是把光标挪到某个字上（以前是直接清空，连结果一起没了）。
    // 用 `gained_focus` 而不是点击：egui 在按下那一帧就给焦点，`clicked()` 要到松手。
    let id = egui::Id::unique(salt);
    let response = ui.add(query_input(salt, popup_open, text, hint, width));
    if response.gained_focus() && !text.is_empty() {
        select_all_text(ui.ctx(), id, text);
    }
    response
}

/// 「跟随系统」时 egui 拿不到系统主题（Android 的 winit 后端不报），用平台报的值填
/// `fallback_theme`。
///
/// 只动兜底值，不动偏好：选了「浅色 / 深色」时 egui 根本不会查 `fallback_theme`。
/// 单独抽出来是因为 `LltApp` 在测试里造不出来（要 `eframe::CreationContext`）。
fn apply_system_dark(ctx: &egui::Context, dark: bool) {
    ctx.options_mut(|options| {
        options.fallback_theme = if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
    });
}

/// 选中某个查询框里的全部文字（下一次输入直接替换它们）。
///
/// 只改 `TextEditState`；焦点由调用方负责（点击时 egui 已经请求过）。
fn select_all_text(ctx: &egui::Context, id: egui::Id, text: &str) {
    if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, id) {
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::select_all_str(text)));
        state.store(ctx, id);
    }
}

/// 把焦点交给某个查询框；顺带全选，与点输入框的第一次点击一致。
fn focus_query_field(ctx: &egui::Context, id: egui::Id, text: &str) {
    select_all_text(ctx, id, text);
    ctx.memory_mut(|memory| memory.request_focus(id));
}

/// 焦点输入框对应的软键盘动作键：「出发站」给「下一项」，其余查询框给「搜索」。
///
/// id 必须与 `query_input` 里的 `egui::Id::unique(salt)` 一致。
fn ime_action_for(id: egui::Id) -> Option<crate::ImeAction> {
    [
        ("od-from", crate::ImeAction::Next),
        ("od-to", crate::ImeAction::Search),
        ("train", crate::ImeAction::Search),
        ("station", crate::ImeAction::Search),
    ]
    .into_iter()
    .find_map(|(salt, action)| (id == egui::Id::unique(salt)).then_some(action))
}

fn query_input<'a>(
    salt: &'static str,
    popup_open: bool,
    text: &'a mut String,
    hint: &str,
    width: f32,
) -> egui::TextEdit<'a> {
    let edit = egui::TextEdit::singleline(text)
        .id(egui::Id::unique(salt))
        .hint_text(hint)
        .desired_width(width)
        // Enter 由页面处理（OD 跳下一格 / 其它页打开第一条）。
        // 候选开着时上下键算输入框自己的键，避免 egui 焦点导航把焦点挪走；
        // 按键已在 `suggestion_keys` 里提前消费。没候选时上下键留给结果表。
        .return_key(None)
        .event_filter(egui::EventFilter {
            horizontal_arrows: true,
            vertical_arrows: popup_open,
            ..Default::default()
        });
    if theme::pointer() == theme::Pointer::Touch {
        // 44 点的框里文字贴左上角很难看，居中更像系统输入框。
        edit.align(egui::Align2::CENTER_CENTER)
    } else {
        edit
    }
}

/// 就地转大写，且保证字符数不变。
///
/// `text-transform: uppercase` 只是显示层的把戏，egui 的输入框没有这一层，只能改文本本身。
/// 光标 / 选区在 `TextEditState` 里按字符下标存，长度一变下标就错位，所以只接受「一个大写
/// 字符换一个字符」的映射，`ß` → `SS` 这种变长的原样留着——车次号里本来也只有数字和字母。
fn uppercase_in_place(text: &mut String) {
    if !text.chars().any(|c| c.is_lowercase()) {
        return;
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let mut upper = c.to_uppercase();
        match (upper.next(), upper.next()) {
            (Some(single), None) => out.push(single),
            _ => out.push(c),
        }
    }
    *text = out;
}

/// 首帧根据屏幕大小收敛一次窗口尺寸，避免高 DPI/远程桌面下窗口超出屏幕。
fn fit_window(ctx: &egui::Context) {
    let Some(monitor) = ctx.input(|i| i.viewport().monitor_size) else {
        return;
    };
    if monitor.x < 2.0 || monitor.y < 2.0 {
        return;
    }

    // monitor_size 已经是逻辑点（egui 点），不要再除以 pixels_per_point。
    // 留出标题栏和任务栏的余量，避免窗口底部超出屏幕。
    let desired = egui::vec2(crate::DEFAULT_WINDOW_SIZE[0], crate::DEFAULT_WINDOW_SIZE[1]);
    let target = egui::vec2(
        desired.x.min((monitor.x * 0.94).max(480.0)),
        desired.y.min((monitor.y * 0.84).max(300.0)),
    );
    let current = ctx.input(|i| {
        i.viewport()
            .inner_rect
            .map(|rect| rect.size())
            .unwrap_or(desired)
    });

    if (target.x - current.x).abs() > 2.0 || (target.y - current.y).abs() > 2.0 {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
        // 自动缩小后把窗口挪到屏幕左上角附近，避免沿用原来的大窗口坐标。
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(16.0, 16.0)));
    }
}

/// 出发站已定时，还能作为到达站出现的车站。
fn od_to_available(hits: &[OdResult], from: Option<&str>) -> BTreeSet<String> {
    hits.iter()
        .filter(|hit| from.is_none_or(|name| hit.from_station == name))
        .map(|hit| hit.to_station.clone())
        .collect()
}

/// 到达站已定时，还能作为出发站出现的车站。
fn od_from_available(hits: &[OdResult], to: Option<&str>) -> BTreeSet<String> {
    hits.iter()
        .filter(|hit| to.is_none_or(|name| hit.to_station == name))
        .map(|hit| hit.from_station.clone())
        .collect()
}

/// 半角/全角归一化，并去掉所有空白。
fn normalize_code(input: &str) -> String {
    normalize_width(input)
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// 按车次号找一趟车，返回 `trains` 表主键。
///
/// 同号多区间（同一车次号有多个开行区间）时优先取「当天在开」的那条，否则取第一条——
/// 交路跳转与交路明细里的站名时刻用的是同一口径。
fn find_train(db: &Db, code: &str, date: i64) -> rusqlite::Result<Option<i64>> {
    let query = normalize_code(code);
    let hits = db.search_trains(&query, None)?;
    Ok(hits
        .iter()
        .find(|train| train.runs_on(date))
        .or(hits.first())
        .map(|train| train.index))
}

/// 交路明细要用的「每段车次：出发站/时刻 → 到达站/时刻」。
///
/// 选中车次时一次查完（每段两个轻查），查不到的那段不放进 map——展开后
/// 那一行就只写车次号（回送 / 检测车、数据缺失都是这种情况）。
fn duty_runs(db: &Db, duties: &[Duty], date: i64) -> HashMap<(i64, i64), DutyRun> {
    let mut runs = HashMap::new();
    for duty in duties {
        for segment in &duty.segments {
            let Ok(Some(index)) = find_train(db, &segment.code, date) else {
                continue;
            };
            let Ok(detail) = db.train_detail(index) else {
                continue;
            };
            let (Some(first), Some(last)) = (detail.stops.first(), detail.stops.last()) else {
                continue;
            };
            runs.insert(
                (duty.id, segment.seq),
                DutyRun {
                    from: first.station.clone(),
                    from_time: first.depart.clone(),
                    to: last.station.clone(),
                    to_time: last.arrive.clone(),
                },
            );
        }
    }
    runs
}

/// 站名只做全角转半角并去掉首尾空白，中文本身不改动。
fn normalize_station(input: &str) -> String {
    normalize_width(input).trim().to_owned()
}

fn normalize_width(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .collect()
}

/// 时刻单元格：时间用等宽字体，「+N天」用更小一档的弱化文字紧跟其后。
///
/// 跨日时刻如果把「23:58 +2天」凑成一段等宽文字，宽度会超过列宽（74 点）；
/// egui_extras 的单元格背景是按“列宽与内容宽度取并集”铺的，一旦内容超宽，
/// 该单元格的占位就被撑到列外、后面几列整体右移——同一张表里跨日的行于是
/// 看起来“排版不一样”，选中行的底色还会被撑开的缝隙切成几段。
///
/// `offset_days` 是相对该行基准日的天数，为 0 时不画后缀。基准日各表不同：
/// 车站表是查询日期（即“本站第几天 - 1”），站站查询的到达是**上车日期**——
/// 出发日期本来就等于查询日期，所以出发列不需要后缀，到达列才用“当天 / 次日到”。
/// 左栏里的一小节之间那条细线（标题不再单独占一行，跟控件并在同一行）。
fn rail_divider(ui: &mut Ui) {
    ui.add_space(theme::GAP_S);
    ui.separator();
    ui.add_space(theme::GAP_XS);
}

/// 表格里的一个时刻格子：等宽时间 + 跨天的 `+N`。
///
/// `offset_days` 是「比本表的基准日晚几天」，基准各表不同（站站是上车日、车站是查询日），
/// 由调用方算好；口径和路线卡片的 `(+N)` 是同一条（非基准日才标），只是列窄所以弱化、
/// 也不写括号（见 `route::day_offset`）。
fn time_cell(ui: &mut Ui, time: &str, offset_days: i64) {
    ui.spacing_mut().item_spacing.x = 2.0;
    ui.label(RichText::new(time).monospace());
    if offset_days > 0 {
        // 站站/车站结果表的列很窄，「+1」就够了（「天」在详情/表头里有说明）。
        ui.label(meta(format!("+{offset_days}")).weak());
    }
}

pub(crate) fn fmt_duration(minutes: i64) -> String {
    let minutes = minutes.max(0);
    let days = minutes / 1440;
    let hours = (minutes % 1440) / 60;
    let mins = minutes % 60;

    if days > 0 {
        format!("{days}天{hours}小时{mins:02}分")
    } else if hours > 0 {
        format!("{hours}小时{mins:02}分")
    } else {
        format!("{mins}分")
    }
}

/// 辅助信息（13 号字）：表头、日期区间、计数、字段名。
/// 一次「回车」按键事件；输入法的「完成」也走它，与实体回车等价。
fn enter_key() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(crate) fn meta(text: impl Into<String>) -> RichText {
    RichText::new(text).size(theme::FONT_META)
}

/// 顶栏抬头：「大标题 + 弱化小字」拼成**一段**富文本。
///
/// 两段字号不同，各画一个 `Label` 时 egui 只按盒子居中对齐，基线对不上——小字
/// 明显偏上，这就是顶栏「查询摘要偏上」那个老毛病。拼成一份 `LayoutJob` 后由文字
/// 排版统一到一条基线上；顺带截断也变成只截后面那一截，页名不会先被砍掉。
fn header_text(
    ui: &Ui,
    title: &str,
    title_size: f32,
    meta: Option<(&str, egui::FontId)>,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        title,
        0.0,
        egui::TextFormat {
            font_id: egui::FontId::new(title_size, fonts::bold_family()),
            color: ui.visuals().text_color(),
            ..Default::default()
        },
    );
    if let Some((text, font)) = meta {
        let color = theme::meta_color(ui);
        let format = egui::TextFormat {
            font_id: font,
            color,
            // 小字按**中心线**对齐，而不是压在基线上：CJK 的字形重心在基线上方，
            // 贴着基线的小字看着就比标题低半截（默认的 `Align::BOTTOM`）。
            valign: egui::Align::Center,
            ..Default::default()
        };
        // 两段之间用两个空格，跟原来 `add_space(GAP_XS)` 的观感接近。
        job.append("  ", 0.0, format.clone());
        job.append(text, 0.0, format);
    }
    job
}

/// 设置页里的选项文字：用正文号，比弱化小字好读。
fn setting_label(text: impl Into<String>) -> RichText {
    RichText::new(text).size(theme::FONT_BODY)
}

/// 设置页各小节的标题（与数据页 `heading` 同一个字号 / 字重）。
fn setting_heading(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .size(theme::FONT_SECTION)
            .family(fonts::bold_family()),
    );
    ui.add_space(theme::GAP_XS);
}

/// 设置页小节之间的分隔。
fn settings_section_divider(ui: &mut Ui) {
    ui.add_space(theme::GAP_S);
    ui.separator();
    ui.add_space(theme::GAP_S);
}

/// 设置页「标签 + 值」一行（版本、渲染后端等）。
fn setting_info_row(ui: &mut Ui, label: &str, value: String, label_width: f32) {
    ui.horizontal(|ui| {
        setting_label_cell(ui, label, label_width);
        ui.label(theme::mono(value));
    });
}

/// 设置页「配置文件」一行：路径可换行，旁边给复制按钮，点击后短时回显「已复制」。
fn settings_config_path_ui(ui: &mut Ui, path: &std::path::Path, label_width: f32) {
    let path_text = path.display().to_string();
    let copy_id = egui::Id::unique("settings_copy_config_path");
    let copied_at = ui.data(|data| data.get_temp::<Instant>(copy_id));
    let recently = copied_at.is_some_and(|at| at.elapsed() < Duration::from_secs(2));
    ui.horizontal_top(|ui| {
        setting_label_cell(ui, "配置文件", label_width);
        ui.vertical(|ui| {
            ui.add(egui::Label::new(theme::mono(path_text.clone())).wrap());
            let label = if recently {
                "已复制"
            } else {
                "复制路径"
            };
            if ui.add(egui::Button::new(meta(label))).clicked() {
                ui.ctx().copy_text(path_text.clone());
                ui.data_mut(|data| data.insert_temp(copy_id, Instant::now()));
                ui.ctx().request_repaint_after(Duration::from_secs(2));
            }
        });
    });
}

/// 设置页破坏性操作的两步确认：先点按钮进入确认态，再点确认才返回 `true`。
///
/// 确认态存在界面会话里（`ctx.data`），不落盘；切换页签后回来会重问一次。
fn confirm_action(
    ui: &mut Ui,
    id: egui::Id,
    label: &str,
    prompt: &str,
    confirm_label: &str,
) -> bool {
    let armed = ui.data(|data| data.get_temp::<bool>(id).unwrap_or(false));
    if !armed {
        if ui.add(egui::Button::new(setting_label(label))).clicked() {
            ui.data_mut(|data| data.insert_temp(id, true));
        }
        return false;
    }
    ui.label(meta(prompt).color(ui.visuals().warn_fg_color));
    let mut confirmed = false;
    ui.horizontal(|ui| {
        if ui.add(egui::Button::new(bold(confirm_label))).clicked() {
            confirmed = true;
        }
        if ui.add(egui::Button::new(meta("取消"))).clicked() {
            ui.data_mut(|data| data.remove_temp::<bool>(id));
        }
    });
    if confirmed {
        ui.data_mut(|data| data.remove_temp::<bool>(id));
    }
    confirmed
}

/// 设置页「标签 + 控件」一行里的标签格：固定宽度，右一列的控件才能对得齐。
fn setting_label_cell(ui: &mut Ui, text: &str, width: f32) {
    let height = ui.spacing().interact_size.y;
    // 先把这一格按固定宽度占下来（光标按它推进），再在格子左侧把字画出来。
    // 不能写成 `allocate_ui_with_layout(... left_to_right ...)`：那种子 Ui 只占内容
    // 宽度，「界面缩放」和「表格行高（相对）」就会因为标签字数不同而左右错开；
    // 而占位之后再用 `scope_builder` 画，又会把光标退回内容宽度。
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let mut label_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    label_ui.add(egui::Label::new(setting_label(text)).truncate());
}

/// 设置页里「标签 + − 百分比 + + + 重置」一行；返回用户改后的百分比。
///
/// 用 − / + 而不是滑杆：egui 的滑杆没有键盘步进，鼠标拖动在远程桌面 / 触摸屏上
/// 也不稳；按钮可点、可 Tab 聚焦、可回车。步长固定 5%，到边界自动置灰。
fn percent_setting_row(
    ui: &mut Ui,
    label: &str,
    label_width: f32,
    value: u16,
    min: u16,
    max: u16,
) -> Option<u16> {
    const STEP: u16 = 5;
    let mut changed = None;
    ui.horizontal(|ui| {
        setting_label_cell(ui, label, label_width);
        if ui
            .add_enabled(value > min, egui::Button::new("−"))
            .clicked()
        {
            changed = Some(value.saturating_sub(STEP).max(min));
        }
        ui.add_sized(
            [52.0, theme::control_height()],
            egui::Label::new(RichText::new(format!("{value}%")).strong()),
        );
        if ui
            .add_enabled(value < max, egui::Button::new("+"))
            .clicked()
        {
            changed = Some((value + STEP).min(max));
        }
        if ui.button(meta("重置")).clicked() {
            changed = Some(100);
        }
    });
    changed
}

/// 真粗体：`RichText::strong()` 只改颜色，真正加粗要指定字体族。
pub(crate) fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(fonts::bold_family())
}

fn table_head(ui: &mut Ui, text: &str) {
    let color = theme::meta_color(ui);
    ui.label(bold(text).size(theme::FONT_META).color(color));
}

fn table_head_right(ui: &mut Ui, text: &str) {
    let color = theme::meta_color(ui);
    right_label(ui, bold(text).size(theme::FONT_META).color(color));
}

/// 详情标题区：车次号（粗体）+ 线路 + 关闭按钮。
///
/// 不随宽度改变结构：车次号一行、线路一行，窄侧栏与底部面板一致。
/// 在线时刻表在抬头补一行「在线时刻表 · 日期 开行（12306）」；本地车次的
/// 开行区间改画在开行计划下方（见 `run_plan_ui`）。
/// 上一个看过的车次；和当前车次相同（理论上不会）时不显示，避免出现「← 自己」。
fn previous_code<'a>(
    previous: &'a Option<(i64, String)>,
    detail: &TrainDetail,
) -> Option<(i64, &'a str)> {
    previous
        .as_ref()
        .filter(|(index, _)| *index != detail.summary.index)
        .map(|(index, code)| (*index, code.as_str()))
}

/// 详情标题栏。`previous` 是上一个看过的车次（索引、车次号），
/// 有值时在「关闭」左边给一条「← G105」的回头路。
/// 详情标题栏的入参与回执。
///
/// 摞成结构体是为了不把参数写成八股：`open` 是在线时刻表的抬头说明（本地车次为
/// `None`，开行区间画在开行计划下方），`close_label` 决定按钮写「关闭」还是「返回」
/// （面板 / 整页），`close` 与 `back` 是这一帧的回执。
struct HeaderState<'a> {
    open: Option<String>,
    close_label: &'a str,
    close: bool,
    back: Option<DetailLink>,
    /// 停站表列清单里能勾的列：在线时刻表没有里程 / 均速（累计、区间）。
    stop_all: &'static [columns::StopColumn],
}

/// 一张表的列配置（清单要的那几样打包，省得调用点排一长串参数）。
///
/// `salt` 用表格自己的 salt：弹窗 id、清单里的拖动/顺序状态、以及表头右键写下的
/// 「请打开」都按它分，三处才对得上。
struct ColumnTable<'a, C> {
    salt: &'static str,
    /// 弹窗标题里的表名（「停站表」「站站」…）。
    title: &'static str,
    /// 用户选的列；`None` = 按窗口宽度自动挑。
    picked: &'a mut Option<Vec<C>>,
    /// 当前宽度下自动挑的列（「自动」行的勾选状态、按钮上的列数都看它）。
    auto: Vec<C>,
}

fn header_ui(
    ui: &mut Ui,
    detail: &TrainDetail,
    compact: bool,
    previous: Option<(i64, &str)>,
    state: &mut HeaderState<'_>,
    stop_columns: ColumnTable<'_, columns::StopColumn>,
    screen: egui::Vec2,
) {
    let route = format!("{} → {}", detail.summary.first, detail.summary.last);
    ui.horizontal(|ui| {
        // 先把右侧按钮/上一个车次的宽度量出来留好：`right_to_left` 是叠加，
        // 不预留的话长车次号（K1061/K1064）会把「始发 → 终到」压到按钮底下。
        let reserve = {
            let pad = 2.0 * ui.spacing().button_padding.x;
            let measure = |text: &str| {
                ui.ctx().fonts_mut(|fonts| {
                    fonts
                        .layout_no_wrap(
                            text.to_owned(),
                            egui::FontId::proportional(theme::FONT_META),
                            egui::Color32::PLACEHOLDER,
                        )
                        .size()
                        .x
                })
            };
            let close = measure(state.close_label) + pad;
            let previous = previous
                .map(|(_, code)| measure(&format!("← {code}")) + theme::GAP_S)
                .unwrap_or(0.0);
            let columns = measure("列设置") + pad + theme::GAP_S;
            close + previous + columns + theme::GAP_S
        };
        let title_width = (ui.available_width() - reserve).max(96.0);
        // 标题块的高度：单行取车次那一行，双行取两行之和；再按行高（= 右侧按钮高）
        // 上下各留一半，让文字与按钮在垂直方向对齐。
        let line_height = |id: egui::FontId| ui.ctx().fonts_mut(|fonts| fonts.row_height(&id));
        let code_h = line_height(egui::FontId::new(theme::FONT_CODE, fonts::bold_family()));
        let route_h = line_height(egui::FontId::proportional(theme::FONT_BODY));
        let content_h = code_h + route_h;
        let single_line_h = code_h.max(route_h);
        let row_height = theme::control_height().max(content_h);
        ui.allocate_ui_with_layout(
            egui::vec2(title_width, row_height),
            Layout::top_down(Align::Min),
            |ui| {
                // 一行放不下就整体换行（车次一行、始发 → 终到一行），
                // 而不是把「哈尔滨西」从中间掰开或被返回按钮压住。
                let route_width = ui.ctx().fonts_mut(|fonts| {
                    fonts
                        .layout_no_wrap(
                            route.clone(),
                            egui::FontId::proportional(theme::FONT_BODY),
                            egui::Color32::PLACEHOLDER,
                        )
                        .size()
                        .x
                });
                let code_width = ui.ctx().fonts_mut(|fonts| {
                    fonts
                        .layout_no_wrap(
                            detail.summary.code.clone(),
                            egui::FontId::new(theme::FONT_CODE, fonts::bold_family()),
                            egui::Color32::PLACEHOLDER,
                        )
                        .size()
                        .x
                });
                let fits = code_width + theme::GAP_S + route_width <= title_width;
                let two_lines = compact && !fits;
                let content = if two_lines { content_h } else { single_line_h };
                // 单行时按「行盒」居中，字形（等宽数字 + 汉字）看上去仍比右侧按钮低
                // 约 6 点：24 点字的下缘比 13 点按钮文字更低。往上抬一档补偿掉。
                let bias = if two_lines { 0.0 } else { 9.0 };
                ui.add_space(((row_height - content) / 2.0 - bias).max(0.0));
                if two_lines {
                    // 两行：车次在上、始发 → 终到在下，靠左对齐。
                    ui.label(bold(&detail.summary.code).size(theme::FONT_CODE));
                    ui.add(egui::Label::new(
                        RichText::new(&route).size(theme::FONT_BODY),
                    ))
                    .on_hover_text(&route);
                } else if compact {
                    ui.horizontal(|ui| {
                        ui.label(bold(&detail.summary.code).size(theme::FONT_CODE));
                        ui.add_space(theme::GAP_S);
                        ui.add(egui::Label::new(
                            RichText::new(&route).size(theme::FONT_BODY),
                        ))
                        .on_hover_text(&route);
                    });
                } else {
                    ui.label(bold(&detail.summary.code).size(theme::FONT_CODE));
                }
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(egui::Button::new(meta(state.close_label))).clicked() {
                state.close = true;
            }
            column_picker(
                ui,
                stop_columns,
                state.stop_all,
                columns::StopColumn::spec,
                screen,
            );
            if let Some((index, code)) = previous {
                // `override_text_color` 会盖掉 `Link` 的回退色，这里显式指定。
                let text = RichText::new(format!("← {code}"))
                    .size(theme::FONT_META)
                    .color(ui.visuals().hyperlink_color);
                if ui
                    .add(egui::Link::new(text))
                    .on_hover_text(format!("回到上一个车次 {code}"))
                    .clicked()
                {
                    state.back = Some(DetailLink::PreviousTrain(index));
                }
            }
        });
    });
    if !compact {
        ui.add_space(2.0);
        ui.label(RichText::new(&route).size(theme::FONT_BODY));
    }
    if let Some(open) = &state.open {
        ui.add_space(2.0);
        ui.label(meta(open.clone()).weak());
    }
}

/// 停站表要占多宽：列比可用宽度窄时就是可用宽度（铺满），否则是各列自然宽度之和。
fn stops_table_width(custom: Option<&[columns::StopColumn]>, content_width: f32) -> f32 {
    let specs = table_specs(
        custom,
        columns::StopColumn::auto,
        columns::StopColumn::spec,
        content_width,
    );
    let (_, total) = column_widths(&specs, content_width, theme::CELL_GAP_X);
    total
}

/// 停站行上的两个小标记：从本站起换了车次、本站调向。
///
/// 桌面宽窗里并排画在站名后面（橙色 `→Z323`、绿色 `调向`，与深蓝站名区分）；站名旁边
/// 放不下时改成站名一行、标记一行（见 [`StopRowPlan`]）。两种排法都不新增列，
/// 表格宽度与列配置都不动。判断只比相邻停站的 `display_train`。
struct StopBadges {
    /// 从本站起显示的车次；`None` = 本站没换车次。
    switched: Option<String>,
    /// 本站是否调向。
    turn: bool,
}

/// 每站的标记，和 `stops` 一一对应；没标记的那些行是 `None`（绝大多数）。
fn stop_badges(stops: &[Stop]) -> Vec<Option<StopBadges>> {
    stops
        .iter()
        .enumerate()
        .map(|(index, stop)| {
            let switched = (index > 0 && stops[index - 1].display_train != stop.display_train)
                .then(|| stop.display_train.clone());
            (switched.is_some() || stop.is_turn).then_some(StopBadges {
                switched,
                turn: stop.is_turn,
            })
        })
        .collect()
}

impl StopBadges {
    /// 画出来要用的（文字, 悬停说明, 颜色）。
    fn items(&self, ui: &Ui) -> Vec<(String, String, egui::Color32)> {
        let mut items = Vec::new();
        if let Some(train) = &self.switched {
            // 橙色：和站名的深蓝链接分开，语义同经由页的「换线」。
            items.push((
                format!("→{train}"),
                format!("从本站起车次改为 {train}"),
                ui.visuals().warn_fg_color,
            ));
        }
        if self.turn {
            items.push((
                "调向".to_owned(),
                "列车在本站调向（换向运行）".to_owned(),
                theme::turn_color(ui.visuals().dark_mode),
            ));
        }
        items
    }

    /// 并排时占的宽度（含每项后面的 `GAP_XS`）。
    fn width(&self, ui: &Ui) -> f32 {
        let font = egui::FontId::proportional(theme::FONT_META);
        let mut width = 0.0;
        if let Some(train) = &self.switched {
            width += text_width(ui, &format!("→{train}"), font.clone()) + theme::GAP_XS;
        }
        if self.turn {
            width += text_width(ui, "调向", font) + theme::GAP_XS;
        }
        width
    }
}

/// 站名列的可用文字宽度（列宽减掉左右单元格内边距）；没显示站名列时是 `None`。
fn station_width(specs: &[columns::Spec<columns::StopColumn>], widths: &[f32]) -> Option<f32> {
    let index = specs
        .iter()
        .position(|spec| spec.column == columns::StopColumn::Station)?;
    let width = widths.get(index).copied().unwrap_or(0.0);
    Some((width - 2.0 * theme::CELL_PAD_X).max(0.0))
}

/// 停站表每行的行高，以及标记跟站名并排还是换行。
///
/// 「并排放不下就换行」：站名的自然宽度加上标记之后还塞得进站名列，就照桌面宽窗的
/// 样子并排；塞不进（触摸屏 / 窄窗里站名列只有 76–88 点）就把标记挪到站名下面的
/// 一行里，那一行长出一条标记行的高度。否则站名会被标记挤成「齐齐…」。
///
/// 换行行里**只有站名和标记分两条**，其余列（时刻 / 里程 / 天数）照旧居中在上面
/// 那一条（`band`）里：站名与时刻仍然在同一条水平线上，只是这一行比別的行矮不了——
/// 标记占的是加高的那一条，不是把站名顶上去。
struct StopRowPlan {
    /// 每行高度，和 `stops` 一一对应。
    heights: Vec<f32>,
    /// 标记是否并排；`false` 时换行。
    inline: Vec<bool>,
    /// 上面那一条的高度（= 普通行高），换行行里站名与其余列都居中在这一条里。
    band: f32,
}

impl StopRowPlan {
    fn new(
        ui: &Ui,
        stops: &[Stop],
        badges: &[Option<StopBadges>],
        last_seq: Option<i64>,
        station_width: Option<f32>,
    ) -> Self {
        let band = theme::detail_row_height();
        let mut heights = vec![band; stops.len()];
        let mut inline = vec![true; stops.len()];
        // 没显示站名列就没有标记，也不用量宽度。
        let Some(station_width) = station_width else {
            return Self {
                heights,
                inline,
                band,
            };
        };
        // 标记行高：按字体量一行 `FONT_META` 文字，外加一点上下余量（主题给的下限兜底）。
        let meta_row = ui
            .ctx()
            .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_META)));
        let marker_line = (meta_row + theme::GAP_XS * 0.5).max(theme::detail_marker_line_height());
        for (index, stop) in stops.iter().enumerate() {
            let Some(badge) = &badges[index] else {
                continue;
            };
            // 始发 / 终到站名是粗体，量宽度要用粗体字体，否则差出一点就误判换行。
            let terminal = stop.seq == 1 || Some(stop.seq) == last_seq;
            let name_font = if terminal {
                egui::FontId::new(theme::FONT_BODY, fonts::bold_family())
            } else {
                egui::FontId::proportional(theme::FONT_BODY)
            };
            let needed = text_width(ui, &stop.station, name_font) + badge.width(ui);
            if needed > station_width {
                inline[index] = false;
                heights[index] = band + marker_line;
            }
        }
        Self {
            heights,
            inline,
            band,
        }
    }

    /// 表格内容高度（不含表头）：各行高度加行间距。
    fn total(&self, spacing_y: f32) -> f32 {
        self.heights.iter().sum::<f32>() + self.heights.len() as f32 * spacing_y
    }
}

/// 停站表。
///
/// 列由「设置 → 表格列」决定（`custom = None` 时按宽度自动挑：窄屏先收起里程）。
/// 这里**只画表**、不自己建滚动区：窄屏整页由外层的两向滚动块管，宽屏右栏和桌面侧栏
/// 由调用方包一层 [`scrollable_table`]。`content_width` 是外层给的内容宽度，
/// 列比它宽时表格就按内容宽度画，横着滑。
/// 返回被点中的车站名（只有站名字形是入口，其余单元格不响应点击）。
fn stops_table_ui(
    ui: &mut Ui,
    stops: &[Stop],
    custom: Option<&[columns::StopColumn]>,
    content_width: f32,
) -> Option<String> {
    use columns::StopColumn as Col;
    let specs: Vec<columns::Spec<Col>> = table_specs(custom, Col::auto, Col::spec, content_width);
    let spacing = theme::CELL_GAP_X;
    let (widths, _) = column_widths(&specs, content_width, spacing);
    let width = content_width;
    // 首站开车时刻：累计均速的起点（首站本身没有均速可言，显示 ---）。
    let origin_depart = stops.first().map(|stop| stop.depart_min).unwrap_or(0);
    let last_seq = stops.last().map(|stop| stop.seq);
    // 行高不再一律：标记挤不下时那一行要多出一条标记行（见 [`StopRowPlan`]）。
    // 先按自然列宽估一份给 `allocate_ui`，真正画之前再按拖动后的实际列宽算一次。
    let badges = stop_badges(stops);
    let estimate = StopRowPlan::new(ui, stops, &badges, last_seq, station_width(&specs, &widths));
    // 表头、每一行都比「内容高度」多一份行距（见 `theme::table_row_gap`）。
    let height =
        theme::detail_header_total() + estimate.total(theme::table_row_gap()) + theme::GAP_S;
    let mut clicked = None;
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        Layout::top_down(Align::Min),
        |ui| {
            let header_top = ui.cursor().top();
            let mut widths = table_widths(
                ui,
                "train_stops",
                &specs,
                widths,
                Col::key,
                column_viewport(ui),
            );
            apply_resize_drag(ui, "train_stops", &specs, &mut widths, Col::resizable);
            // 列宽拖过之后站名列能放下多少字会变，标记的排法跟着重算。
            let plan =
                StopRowPlan::new(ui, stops, &badges, last_seq, station_width(&specs, &widths));
            let active = table_active_column(ui, "train_stops");
            let table = exact_columns(
                TableBuilder::new(ui)
                    .id_salt("train_stops")
                    .striped(true)
                    .drag_to_scroll(egui::scroll_area::DragScroll::Never)
                    .auto_shrink([false, false])
                    .cell_layout(cell_layout()),
                &widths,
            );
            let mut edges: Vec<f32> = Vec::with_capacity(specs.len());
            let mut cells: Vec<egui::Rect> = Vec::with_capacity(specs.len());
            let mut first_row: Option<egui::Rect> = None;
            table
                .header(theme::detail_header_height(), |mut header| {
                    for (index, spec) in specs.iter().enumerate() {
                        header.col(|ui| {
                            edges.push(ui.max_rect().right());
                            cells.push(ui.max_rect());
                            cell_pad(ui, |ui| column_head(ui, spec, active == Some(index)));
                        });
                    }
                })
                .body(|mut body| {
                    // 整页内容宽度要跟着实际列宽走（用户可能把列拖宽），
                    // 否则窄屏整页的横向滚动区会把表格右边裁掉。
                    let drawn = body.widths();
                    let total =
                        drawn.iter().sum::<f32>() + spacing * drawn.len().saturating_sub(1) as f32;
                    remember_table_width(body.ui_mut(), "train_stops", total);
                    // 行高跟着列宽走（标记并排还是换行），用 `heterogeneous_rows` 交给
                    // 表格：逐行 `body.row` 会把不可见的行也画一遍（见 egui_extras
                    // `TableBody::row` 上的 ⚠️），这里只画可见行。
                    body.heterogeneous_rows(plan.heights.iter().copied(), |mut row| {
                        let index = row.index();
                        let stop = &stops[index];
                        // 始发站没有到达时刻（数据里是发车时刻的拷贝）、终到站没有出发时刻：
                        // 详情停站表把这两格留空，不再把同一个钟点重复写两遍。
                        let is_first = index == 0;
                        let is_last = index + 1 == stops.len();
                        // 换行行：站名与其余列留在上面那一条（`band`）里，标记挂在多出来的
                        // 那条里，所以非站名列要把内容矩形收窄到上面那一条，否则会整格居中。
                        let band = (!plan.inline[index]).then_some(plan.band);
                        // 不再按「第 N 天」画跨日分隔线：「天」列本身已经写明第几天，
                        // 那条横线在密集表格里只会和斑马纹、行分隔线抢注意力。
                        for spec in &specs {
                            row.col(|ui| {
                                let cell_band = match spec.column {
                                    Col::Station => None,
                                    _ => band,
                                };
                                cell_pad_band(ui, cell_band, |ui| match spec.column {
                                    Col::Station => {
                                        let is_terminal =
                                            stop.seq == 1 || Some(stop.seq) == last_seq;
                                        let text = if is_terminal {
                                            bold(&stop.station)
                                        } else {
                                            RichText::new(&stop.station)
                                        };
                                        let tip = format!(
                                            "{} · 停留 {} 分
点击查看该站的时刻表",
                                            stop.station, stop.dwell_min
                                        );
                                        // 车次切换 / 调向都只做车站名旁的小标记：
                                        // 不新增列，表格宽度与列配置都不变。
                                        let marks = badges[index]
                                            .as_ref()
                                            .map(|badge| badge.items(ui))
                                            .unwrap_or_default();
                                        if plan.inline[index] {
                                            // 并排：站名占掉标记之外的宽度（放得下才走这里）。
                                            // 不用 `ui.horizontal`：它按 `interact_size.y`（触摸 37 点）
                                            // 定高，比停站表行高（30 点）高；多出来的部分被 egui 往下推，
                                            // 站名就沉到格子下缘（见 gui/AGENTS.md）。这里和换行分支
                                            // 一样按 `plan.band` 显式定高，站名与时刻才在同一条水平线上。
                                            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                                            let reserve = badges[index]
                                                .as_ref()
                                                .map_or(0.0, |badge| badge.width(ui));
                                            ui.allocate_ui_with_layout(
                                                egui::vec2(
                                                    (ui.available_width() - reserve).max(24.0),
                                                    plan.band,
                                                ),
                                                cell_layout(),
                                                |ui| {
                                                    if link_cell(ui, text, tip) {
                                                        clicked = Some(stop.station.clone());
                                                    }
                                                },
                                            );
                                            for (text, tip, color) in marks {
                                                ui.label(
                                                    RichText::new(text)
                                                        .color(color)
                                                        .size(theme::FONT_META),
                                                )
                                                .on_hover_text(tip);
                                            }
                                        } else {
                                            // 换行：站名占上面那一条（与时刻同一水平线），
                                            // 标记占下面多出来的那一条。
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                                                let width = ui.available_width();
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(width, plan.band),
                                                    cell_layout(),
                                                    |ui| {
                                                        if link_cell(ui, text, tip) {
                                                            clicked = Some(stop.station.clone());
                                                        }
                                                    },
                                                );
                                                // 标记那条的高度 = 这一行比普通行多出来的部分。
                                                let rest = ui.available_height().max(0.0);
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(width, rest),
                                                    Layout::left_to_right(Align::Center),
                                                    |ui| {
                                                        ui.spacing_mut().item_spacing.x =
                                                            theme::GAP_XS;
                                                        for (text, tip, color) in marks {
                                                            ui.label(
                                                                RichText::new(text)
                                                                    .color(color)
                                                                    .size(theme::FONT_META),
                                                            )
                                                            .on_hover_text(tip);
                                                        }
                                                    },
                                                );
                                            });
                                        }
                                    }
                                    Col::Arrive => {
                                        if !is_first {
                                            ui.label(RichText::new(&stop.arrive).monospace());
                                        }
                                    }
                                    Col::Depart => {
                                        if !is_last {
                                            ui.label(RichText::new(&stop.depart).monospace());
                                        }
                                    }
                                    // 始发/终到没有停留：`---` 比「0 分」少一点误会。
                                    Col::Dwell => right_label(ui, dwell_text(stop.dwell_min)),
                                    Col::Km => right_label(ui, format!("{} km", stop.km)),
                                    Col::Day => right_label(ui, format!("第 {} 天", stop.day)),
                                    Col::Speed => right_label(
                                        ui,
                                        cumulative_speed_text(index, stop, origin_depart),
                                    ),
                                    Col::IntervalSpeed => {
                                        right_label(ui, interval_speed_text(index, stops))
                                    }
                                })
                            });
                        }
                        // 记第一行画出来的位置给分隔线用：只画可见行之后，滚下去时
                        // 第 1 行并不在眼前，任何一行都能当基准（行高逐行不同，
                        // 但表头顶是从第一行上沿反推的，位置照样准）。
                        if first_row.is_none() {
                            first_row = Some(row.response().rect);
                        }
                    });
                });
            table_header_drag(ui, "train_stops", &specs, &cells, Col::key, Col::resizable);
            table_resize_handles(
                ui,
                "train_stops",
                &specs,
                &mut widths,
                TableGeometry {
                    edges: &edges,
                    first_row,
                    header_height: theme::detail_header_total(),
                },
                Col::resizable,
            );
            paint_header_line(ui, header_top, theme::detail_header_total());
        },
    );
    clicked
}

/// 停留时长：始发/终到站没有意义，显示 `---`。
fn dwell_text(dwell_min: i64) -> String {
    if dwell_min > 0 {
        format!("{dwell_min} 分")
    } else {
        "---".to_owned()
    }
}

/// 在线结果的摘要行：日期 · 站数 · 车型，后面跟一个「在线」标记。
fn online_query_line(ui: &mut Ui, code: &str, date: Date, timetable: &TrainTimetable) {
    let mut summary = format!(
        "{code} · {} · {} 站",
        date_ymd(ymd(date)),
        timetable.stops.len()
    );
    if !timetable.class_name.is_empty() {
        summary.push_str(" · ");
        summary.push_str(&timetable.class_name);
    }
    // 和计数行同高：它占的就是原来 `● N ○ M` 那一行。
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal_wrapped(|ui| {
            ui.label(meta(summary));
            ui.label(meta("在线").color(theme::accent(ui)))
                .on_hover_text("本地库没有这趟车，时刻来自 12306：没有里程、站台与票价");
        });
    });
    ui.add_space(theme::GAP_XS);
}

/// 在线没查到时：保留原来的空状态 + 一行原因 + 重试。
fn online_train_failed_ui(ui: &mut Ui, error: &str, retry: impl FnOnce()) {
    empty_state(
        ui,
        "没有匹配的车次",
        "车次号格式正确，但本地库没有收录、12306 也没查到这趟车。",
    );
    ui.add_space(theme::GAP_S);
    ui.vertical_centered(|ui| {
        ui.label(meta(format!("12306：{error}")));
        ui.add_space(theme::GAP_XS);
        if ui
            .add(egui::Button::new(meta("重试在线查询")))
            .on_hover_text("同一车次、同一日期再问一次 12306")
            .clicked()
        {
            retry();
        }
    });
}

/// 手上有没有这趟车、这一天的在线时刻表（详情用的那份）。
///
/// 三个来源按新旧排序：本次会话为在线详情查过的（`detail_lookup`）、车次页兜底刚查过的
/// （`train_online`）、上一次看过的详情（`cache`：12306 的结果在本地命中时就被
/// `cancel` 掉了，得靠这份现成的）。
///
/// 日期也要对上：12306 的时刻表是按日期查的，拿前一天的停站去画今天的车是错的。
fn cached_online_detail(
    detail_lookup: &TrainLookup,
    train_lookup: &TrainLookup,
    cache: Option<&TrainDetail>,
    code: &str,
    date: Date,
) -> Option<TrainDetail> {
    for lookup in [detail_lookup, train_lookup] {
        if let OnlineTrainState::Ready(timetable) = lookup.state(code, date) {
            return Some(online_detail(code, date, timetable));
        }
    }
    cache
        .filter(|detail| {
            detail.summary.code.eq_ignore_ascii_case(code) && detail.summary.date_from == ymd(date)
        })
        .cloned()
}

/// 在线详情没拿到时刻表：原因 + 重试。
///
/// 和车次页的 `online_train_failed_ui` 分开写：那边是「本地库没收录、12306 也没有」，
/// 这边点的是站站表里真实在跑的车次，差的只是**那一天**的时刻表（12306 按日期给）。
fn online_detail_failed_ui(ui: &mut Ui, code: &str, error: &str, retry: impl FnOnce()) {
    empty_state(
        ui,
        "没拿到这天的在线时刻表",
        "在线时刻表按日期给：换一个日期，或稍后再试。",
    );
    ui.add_space(theme::GAP_S);
    ui.vertical_centered(|ui| {
        ui.label(meta(format!("{code} · 12306：{error}")));
        ui.add_space(theme::GAP_XS);
        if ui
            .add(egui::Button::new(meta("重试在线查询")))
            .on_hover_text("同一车次、同一日期再问一次 12306")
            .clicked()
        {
            retry();
        }
    });
}

/// 在线时刻表 → 详情页用的 [`TrainDetail`]。
///
/// 12306 只给站名 / 到点 / 开点 / 跨天，所以里程与站台留空（`km = 0`、`platform` 空），
/// 停站表也因此不画「里程 / 均速」几列（见 [`ONLINE_STOP_COLUMNS`]）。
/// 首站与终到站缺的那一头时刻按本地数据的口径补齐（首站到达 = 发车、终到发车 = 到达），
/// 「用时」这类按 `arrive_min - depart_min` 算的地方才对得上；开行区间只写查询那一天
/// ——12306 只告诉我们那一天的时刻表。
fn online_detail(code: &str, date: Date, timetable: &TrainTimetable) -> TrainDetail {
    let day = ymd(date);
    let first = timetable
        .first()
        .map(|stop| stop.station.clone())
        .unwrap_or_default();
    let last = timetable
        .last()
        .map(|stop| stop.station.clone())
        .unwrap_or_default();
    let stops = timetable
        .stops
        .iter()
        .enumerate()
        .map(|(index, stop)| {
            let day = stop.day.max(1);
            // 首站没有到达、终到站没有发车：缺的那一头按「到达 = 发车 / 发车 = 到达」补
            // （本地数据的口径），「用时」那类按 `depart_min - arrive_min` 算才对得上。
            let arrive_min = stop
                .arrive_minutes()
                .or_else(|| stop.depart_minutes())
                .unwrap_or(0);
            let depart_min = stop.depart_minutes().unwrap_or(arrive_min);
            let arrive = stop
                .arrive
                .clone()
                .or_else(|| stop.depart.clone())
                .unwrap_or_default();
            let depart = stop
                .depart
                .clone()
                .or_else(|| stop.arrive.clone())
                .unwrap_or_default();
            Stop {
                seq: index as i64 + 1,
                station: stop.station.clone(),
                // 在线数据没有车站下标（票价 / 跳转都用站名）。
                station_index: 0,
                display_train: if stop.code.is_empty() {
                    code.to_owned()
                } else {
                    stop.code.clone()
                },
                platform: String::new(),
                is_turn: false,
                arrive,
                depart,
                dwell_min: stop.dwell_min.unwrap_or(0),
                km: 0,
                day,
                arrive_min,
                depart_min,
            }
        })
        .collect();
    TrainDetail {
        summary: TrainSummary {
            index: ONLINE_TRAIN_INDEX,
            code: code.to_owned(),
            kind: timetable.class_name.clone(),
            first,
            last,
            total_km: 0,
            days: timetable.days(),
            date_from: day,
            date_to: day,
            rule_index: None,
            type_id: None,
        },
        stops,
    }
}

/// 恢复停站列配置：老配置只勾了 `speed` 时，把新增的 `interval_speed` 接在它后面。
///
/// 新列在旧版本里不存在，旧配置不可能明确表示“不要它”；已经有区间均速的保持原顺序。
fn restore_stop_columns(keys: &[String]) -> Vec<columns::StopColumn> {
    let mut picked = columns::parse(keys, columns::StopColumn::from_key);
    if let Some(at) = picked
        .iter()
        .position(|column| *column == columns::StopColumn::Speed)
        && !picked.contains(&columns::StopColumn::IntervalSpeed)
    {
        picked.insert(at + 1, columns::StopColumn::IntervalSpeed);
    }
    picked
}

/// 停站表要画的列：本地车次按用户勾的（`None` = 按宽度自动），在线车次先把里程 / 均速滤掉。
///
/// 别把本地车次也走 [`online_stop_columns`]：那样用户勾的列就白勾了（传 `None` 等于回到自动）。
fn stop_table_columns(
    online: bool,
    picked: Option<&[columns::StopColumn]>,
) -> Option<Vec<columns::StopColumn>> {
    if online {
        Some(online_stop_columns(picked))
    } else {
        picked.map(<[columns::StopColumn]>::to_vec)
    }
}

/// 在线详情能显示的停站列：用户勾的列里去掉里程 / 累计均速 / 区间均速（在线没有这些）。
///
/// 一列都不剩（只勾了里程 / 均速）时回到在线默认的那五列，而不是画一张空表。
fn online_stop_columns(picked: Option<&[columns::StopColumn]>) -> Vec<columns::StopColumn> {
    let mut columns: Vec<_> = picked
        .map(|picked| {
            picked
                .iter()
                .copied()
                .filter(|column| ONLINE_STOP_COLUMNS.contains(column))
                .collect()
        })
        .unwrap_or_default();
    if columns.is_empty() {
        columns = ONLINE_STOP_COLUMNS.to_vec();
    }
    columns
}

/// 累计均速：本站里程 ÷ 从始发开车到本站到达的时间。
///
/// 首站（`index == 0`）没有区间可言，按约定显示 `---`；里程或时间算不出正数时同样。
fn cumulative_speed_text(index: usize, stop: &Stop, origin_depart: i64) -> String {
    if index == 0 || stop.km <= 0 {
        return "---".to_owned();
    }
    let minutes = stop.arrive_min - origin_depart;
    if minutes <= 0 {
        return "---".to_owned();
    }
    let speed = stop.km as f64 * 60.0 / minutes as f64;
    format!("{speed:.0} km/h")
}

/// 区间均速：与上一站之间的里程 ÷（上一站开车 → 本站到达）。
///
/// 与累计均速统一四舍五入（常州 39 km / 27 min 显示 87，原版截断显示 86）。
/// 首站没有上一站，显示 `---`；里程或时间算不出正数时同样。
fn interval_speed_text(index: usize, stops: &[Stop]) -> String {
    if index == 0 {
        return "---".to_owned();
    }
    let (Some(previous), Some(stop)) = (
        index.checked_sub(1).and_then(|i| stops.get(i)),
        stops.get(index),
    ) else {
        return "---".to_owned();
    };
    let km = stop.km - previous.km;
    let minutes = stop.arrive_min - previous.depart_min;
    if km <= 0 || minutes <= 0 {
        return "---".to_owned();
    }
    let speed = km as f64 * 60.0 / minutes as f64;
    format!("{speed:.0} km/h")
}

/// 详情里的「标签 + 值」行：标签固定窄列、弱化，值可以换行。
fn detail_row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_S;
        ui.allocate_ui_with_layout(egui::vec2(38.0, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.add_space(1.0);
            ui.label(meta(label).weak());
        });
        ui.vertical(|ui| add(ui));
    });
}

/// 交路串里的一个车次号：当前车次加粗高亮、查得到的画成链接、其余弱化。
///
/// 交路串和展开后的明细框共用这一个画法，「点击→跳转」由调用方处理。
fn duty_segment_ui(ui: &mut Ui, segment: &DutySegment) -> Option<String> {
    let text = RichText::new(&segment.label).size(theme::FONT_BODY);
    if segment.current {
        ui.label(
            text.family(fonts::bold_family())
                .background_color(ui.visuals().selection.bg_fill),
        )
        .on_hover_text("当前车次");
        None
    } else if jumpable_train_code(&segment.code) {
        // `override_text_color` 会盖掉 `Link` 的回退色，这里显式指定，
        // 保证和停站表里的车站链接是同一支深蓝；悬停时 Link 自己加下划线。
        let text = text.color(ui.visuals().hyperlink_color);
        let clicked = ui
            .add(egui::Link::new(text))
            .on_hover_text(format!("查看 {} 的时刻表", segment.label))
            .clicked();
        clicked.then(|| segment.code.clone())
    } else {
        ui.label(text.weak())
            .on_hover_text("回送 / 检测车次，没有独立时刻表");
        None
    }
}

/// 交路串：`G1806/7 → G82/79 → [G1]`，当前车次高亮
///（有效区间不写在这里了：展开后写在明细框的尾部）。
///
/// 除当前车次外，其它车次都可以点过去（`0` 开头的回送车与 `DJ` 检测车除外），
/// 返回被点中的段首车次号。
fn duty_chain_ui(ui: &mut Ui, duty: &Duty, extra_duties: bool, index: usize) -> Option<String> {
    let mut clicked = None;
    // 交路只有一行文字，不需要按钮级别的行高。
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            if extra_duties {
                ui.label(meta(format!("{}.", index + 1)).weak());
            }
            for (position, segment) in duty.segments.iter().enumerate() {
                if position > 0 {
                    ui.label(RichText::new("→").size(theme::FONT_BODY).weak());
                }
                if let Some(code) = duty_segment_ui(ui, segment) {
                    clicked = Some(code);
                }
            }
        });
    });
    clicked
}

/// 「交路明细」展开状态按车次保存：换车次就回到收起，不留上次的展开。
fn duty_fold_id(train_index: i64) -> egui::Id {
    egui::Id::unique(("llt-duty-fold", train_index))
}

/// 交路明细框：圆角描边的一段长方形，一行一段车次，尾部写交路有效期。
///
/// 每行是「车次号 +（出发站 出发时刻 → 到达站 到达时刻）」；车次号的可点性、
/// 当前车次高亮都与交路串一致，查不到那趟车时只写车次号。框撑满内容列宽宽，
/// 四周内边距一样。
fn duty_box_ui(
    ui: &mut Ui,
    duties: &[&Duty],
    runs: &HashMap<(i64, i64), DutyRun>,
    multiple: bool,
    link: &mut Option<DetailLink>,
) {
    let frame = egui::Frame::new()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(theme::GAP_S as i8));
    frame.show(ui, |ui| {
        // 框要撑满父容器，而 `Frame` 默认按内容收缩。
        ui.set_min_width(ui.available_width());
        // 一行一段车次，就一行字的高度——不然每一行都会被抬到控件高度（触摸屏 44 点）。
        ui.spacing_mut().interact_size.y = 20.0;
        for (index, duty) in duties.iter().enumerate() {
            if index > 0 {
                ui.add_space(theme::GAP_S);
            }
            for (position, segment) in duty.segments.iter().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                    // 同号多区间时标出序号，与交路串上的序号对得上。
                    if multiple && position == 0 {
                        ui.label(meta(format!("{}.", index + 1)).weak());
                    }
                    if let Some(code) = duty_segment_ui(ui, segment) {
                        *link = Some(DetailLink::Train(code));
                    }
                    if let Some(run) = runs.get(&(duty.id, segment.seq)) {
                        ui.label(
                            meta(format!(
                                "({} {} → {} {})",
                                run.from, run.from_time, run.to, run.to_time
                            ))
                            .weak(),
                        )
                        .on_hover_text(format!(
                            "{} {} 开，{} {} 到（按查询当天的数据）",
                            run.from, run.from_time, run.to, run.to_time
                        ));
                    }
                });
            }
            ui.label(
                meta(format!(
                    "有效期 {}",
                    date_window(duty.start_date, duty.end_date)
                ))
                .weak(),
            )
            .on_hover_text(format!(
                "该交路有效区间：{} ~ {}",
                date_ymd(duty.start_date),
                date_ymd(duty.end_date)
            ));
        }
    });
}

/// 交路行的折叠三角按钮：18×18 的点击区，悬停有底色。
fn duty_fold_button_ui(ui: &mut Ui, open: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let color = if hovered {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    paint_collapse_arrow(ui, rect, open, color);
    response
        .on_hover_text(if open {
            "收起交路明细"
        } else {
            "展开交路明细（每段车次的首末站与时刻）"
        })
        .clicked()
}

/// 把 `京包张包段/包西线` 拆成线路集合。
fn line_set(line: &str) -> std::collections::HashSet<&str> {
    line.split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// 经由表：站点 / 线路 / 里程。
///
/// 三种标记互不干扰：
/// - 停站：本站是车次的办客停站，站名用强调色；
/// - 换线：与上一行不是同一条线路，线路名用警示色；
/// - 非办客点（线路所 / 信号所 / 未收录站点）：弱化斜体，勾上「只看车站」后隐藏。
fn via_table_ui(
    ui: &mut Ui,
    via: &[ViaPoint],
    stations_only: bool,
    stops: &[Stop],
    id: i64,
    max_height: f32,
    salt: &'static str,
) {
    let stop_names: std::collections::HashSet<&str> =
        stops.iter().map(|stop| stop.station.as_str()).collect();

    // 过滤后仍然按原始顺序显示，换线判断基于「上一行显示的点」，
    // 这样隐藏线路所之后，新线路的首个可见站依然会被标出来。
    let shown: Vec<&ViaPoint> = via
        .iter()
        .filter(|point| !stations_only || point.is_station)
        .collect();

    let width = ui.available_width();
    let show_km = width >= 300.0;
    let station_width = (width * 0.32).clamp(96.0, 132.0) + theme::CELL_PAD_X * 2.0;
    let header_top = ui.cursor().top();
    // max_height 是「表头 + 表体」的总高度；max_scroll_height 只约束表体。
    let pitch = theme::detail_row_height() + theme::table_row_gap();
    // 多出来的那一条到底多高由字体决定，别写死「字号 + 常数」。
    let line_height = ui
        .ctx()
        .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_BODY)));
    let body_max = (max_height - theme::detail_header_total()).max(pitch);
    let mut table = TableBuilder::new(ui)
        .id_salt(("via_table", id, salt, width.round() as i32))
        .striped(true)
        .auto_shrink([false, false])
        .min_scrolled_height(0.0)
        .max_scroll_height(body_max)
        .cell_layout(cell_layout())
        .column(Column::initial(station_width).at_least(96.0))
        .column(Column::remainder().at_least(96.0));
    if show_km {
        table = table.column(Column::initial(76.0 + theme::CELL_PAD_X * 2.0));
    }

    table
        .header(theme::detail_header_height(), |mut header| {
            header.col(|ui| cell_pad(ui, |ui| table_head(ui, "站点")));
            header.col(|ui| cell_pad(ui, |ui| table_head(ui, "线路")));
            if show_km {
                header.col(|ui| cell_pad(ui, |ui| table_head_right(ui, "里程")));
            }
        })
        .body(|body| {
            let draw = |mut row: egui_extras::TableRow<'_, '_>, index: usize| {
                let point = shown[index];
                let is_stop = stop_names.contains(point.station.as_str());
                // 跨线站的线路名会写成 `京包张包段/包西线`（两条线共用本站）。
                // 因此换线 = 当前线路集合里有上一行没有的线路；这样
                // 「A」→「A/B」会标在共用站，「A/B」→「B」则不会重复标。
                let current = line_set(&point.line);
                let new_lines: Vec<&str> = if index == 0 {
                    Vec::new()
                } else {
                    let previous = line_set(&shown[index - 1].line);
                    current
                        .iter()
                        .filter(|line| !previous.contains(*line))
                        .copied()
                        .collect()
                };
                let changed = !new_lines.is_empty();

                row.col(|ui| {
                    cell_pad(ui, |ui| {
                        let text = RichText::new(&point.station);
                        let text = if !point.is_station {
                            text.weak().italics()
                        } else if is_stop {
                            text.color(ui.visuals().hyperlink_color)
                        } else {
                            text
                        };
                        ui.add(egui::Label::new(text).truncate()).on_hover_text(
                            if point.is_station {
                                if is_stop {
                                    "本站停靠"
                                } else {
                                    "通过（不停站）"
                                }
                            } else {
                                "非办客站点（线路所 / 信号所 / 未收录等）"
                            },
                        );
                    })
                });
                row.col(|ui| {
                    cell_pad(ui, |ui| {
                        let warn = ui.visuals().warn_fg_color;
                        let tip = if changed {
                            format!("由此进入 {}", new_lines.join(" / "))
                        } else {
                            point.line.clone()
                        };
                        // 跨线站的线路名写作 `A/B`（共用本站）。不截成「A/…」，而是按 `/`
                        // 拆开、每条线占一行——手机与桌面读法一致，行高由下面的循环按段数放大。
                        // 只有单条线路（没有 `/`）的名太长时才退回截断，那种行不放大行高。
                        if point.line.contains('/') {
                            // 用一个带换行符的 Label，而不是 ui.vertical + 多个 Label：
                            // 前者的垂直居中与其它单元格完全一致；ui.vertical 在单元格里
                            // 会贴顶，上下内边距一多一少。
                            let joined = point
                                .line
                                .split('/')
                                .map(str::trim)
                                .filter(|segment| !segment.is_empty())
                                .collect::<Vec<_>>()
                                .join("\n");
                            let mut text = RichText::new(joined);
                            if changed {
                                text = text.color(warn);
                            }
                            ui.add(egui::Label::new(text)).on_hover_text(tip);
                        } else {
                            let text = if changed {
                                RichText::new(&point.line).color(warn)
                            } else {
                                RichText::new(&point.line)
                            };
                            ui.add(egui::Label::new(text).truncate()).on_hover_text(tip);
                        }
                    })
                });
                if show_km {
                    row.col(|ui| {
                        cell_pad(ui, |ui| {
                            right_label(ui, format!("{} km", point.km));
                        })
                    });
                }
            };
            // 线路被拆成多行的那几行要高一点，但行高可以预先算出来（按 `/` 的段数），
            // 所以照样交给 `heterogeneous_rows`：它和 `rows` 一样只画可见行，
            // 逐个 `body.row` 才会把每一行都画一遍。
            let row_height = theme::detail_row_height();
            let heights = shown
                .iter()
                .map(move |point| via_row_height(&point.line, row_height, line_height));
            body.heterogeneous_rows(heights, |row| {
                let index = row.index();
                draw(row, index);
            });
        });
    paint_header_line(ui, header_top, theme::detail_header_total());
}

/// 经由表的行高：线路名按 `/` 拆成多行的那一行要高一点。
///
/// 多出来的每一条是一行正文的高度（`line_height`），由字体算、不写死。
fn via_row_height(line: &str, row_height: f32, line_height: f32) -> f32 {
    let segments = line
        .split('/')
        .filter(|segment| !segment.trim().is_empty())
        .count()
        .max(1);
    row_height + (segments as f32 - 1.0) * line_height
}

/// 经由图例三项的文案与悬停说明，颜色按顺序取「停站（蓝）/ 换线（橙）/ 非办客（灰）」。
///
/// 不只线路所：数据里没有收录、或不办理客运的车站都会落到第三类，
/// 所以图例用「非办客」而不是具体的「线路所」。
///
/// 文案放这里而不是直接写在 [`via_legend_ui`] 里，是因为 [`via_legend_width`] 要按
/// 同一份文案量宽度——抬头把图例并进同一行时靠它定宽，两处写成两份就会对不上。
const VIA_LEGEND: [(&str, &str); 3] = [
    ("停站", "车次在该站办理客运，站名用蓝色"),
    ("换线", "由此进入另一条线路，线路名用橙色"),
    (
        "非办客",
        "不办理客运的站点：线路所、信号所、未收录的货运站等，可被「只看车站」隐藏",
    ),
];

/// 图例项里圆点与文字之间的间距（[`via_legend_width`] 要和它一致）。
const LEGEND_DOT_GAP: f32 = 3.0;

/// 经由的图例：圆点颜色和表格一一对应，文字保持常规颜色。
fn via_legend_ui(ui: &mut Ui) {
    let colors = [
        ui.visuals().hyperlink_color,
        ui.visuals().warn_fg_color,
        ui.visuals().weak_text_color(),
    ];
    for (color, &(label, tip)) in colors.into_iter().zip(&VIA_LEGEND) {
        legend_item(ui, color, label, tip);
    }
}

/// 图例的自然宽度，给拿它并进抬头的布局定宽用。
///
/// 与 [`legend_item`] 一一对应：圆点、点后间距、文字，加上每项行尾的
/// [`theme::GAP_XS`]；项与项之间也按 [`theme::GAP_XS`] 算，再多留一份当取整余量
/// ——宽度只能多不能少，少了最后一项「非办客」会挤出定宽、压到旁边的「只看车站」。
/// `legend_width_matches_rendered_legend` 拿着实际排出来的宽度守这一点。
fn via_legend_width(ui: &Ui) -> f32 {
    let dot = theme::dot_diameter(theme::FONT_META);
    let font = egui::FontId::proportional(theme::FONT_META);
    let items: f32 = VIA_LEGEND
        .iter()
        .map(|(label, _)| {
            dot + LEGEND_DOT_GAP + text_width(ui, label, font.clone()) + theme::GAP_XS
        })
        .sum();
    items + theme::GAP_XS * VIA_LEGEND.len() as f32
}

/// 经由抬头左块（「返回 / 关闭」按钮 + 经由 + 车次 + 路由）的自然宽度。
///
/// 左块的 `item_spacing.x` 被置 0、间距全由显式的 `add_space` 给，所以这里把同一串
/// 间距照抄一遍：它和 [`via_legend_width`] 相加，决定图例能不能并进抬头这一行。
fn via_head_width(ui: &Ui, detail: &TrainDetail, compact: bool, touch: bool) -> f32 {
    let button = text_width(
        ui,
        if compact { "返回" } else { "关闭" },
        egui::FontId::proportional(theme::FONT_BODY),
    ) + 2.0 * ui.spacing().button_padding.x;
    let code = egui::FontId::new(theme::FONT_BODY, fonts::bold_family());
    let mut width = button.max(56.0) + theme::GAP_S;
    if touch {
        width += text_width(ui, &detail.summary.code, code);
    } else {
        width += text_width(
            ui,
            "经由",
            egui::FontId::new(theme::FONT_SECTION, fonts::bold_family()),
        ) + theme::GAP_S;
        width += text_width(ui, &detail.summary.code, code) + theme::GAP_XS;
        let route = format!("{} → {}", detail.summary.first, detail.summary.last);
        width += text_width(ui, &route, theme::meta_font());
    }
    width
}

fn legend_item(ui: &mut Ui, color: Color32, label: &str, tip: &str) {
    // 包一层 horizontal：放进 `horizontal_wrapped` 时整项作为一组换行，
    // 不会把「非办客」拆成「非办」+「客」。
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LEGEND_DOT_GAP;
        status_dot(ui, true, color);
        ui.label(meta(label)).on_hover_text(tip);
    });
    ui.add_space(theme::GAP_XS);
}

/// 折叠标题的三角箭头（不依赖字体里的几何符号）。
fn collapse_arrow(ui: &mut Ui, open: bool, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 18.0), Sense::hover());
    paint_collapse_arrow(ui, rect, open, color);
}

/// 在 `rect` 里画折叠三角（`open` 朝下、否则朝右），不分配空间。
fn paint_collapse_arrow(ui: &Ui, rect: egui::Rect, open: bool, color: Color32) {
    let center = rect.center();
    let radius = 3.5;
    let points = if open {
        vec![
            egui::pos2(center.x - radius, center.y - radius * 0.55),
            egui::pos2(center.x + radius, center.y - radius * 0.55),
            egui::pos2(center.x, center.y + radius * 0.9),
        ]
    } else {
        vec![
            egui::pos2(center.x - radius * 0.55, center.y - radius),
            egui::pos2(center.x - radius * 0.55, center.y + radius),
            egui::pos2(center.x + radius * 0.9, center.y),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
}

/// 经由入口的一行摘要：`61 途经点 · 1463 km`。
///
/// 只写这两项：点数、里程在经由页里能数出来，但入口收起时它们是最有用的两个量；
/// 「车站 N」就省了——那要看「只看车站」勾上以后的条数，和入口无关。
fn via_entry_summary(via: &[ViaPoint]) -> String {
    let total = via.last().map(|point| point.km).unwrap_or(0);
    format!("{} 途经点 · {total} km", via.len())
}

/// 量一行文字的宽度（不换行、不截断），用来给固定宽的格子定宽。
fn text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.ctx().fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// 明细页入口条里的一格：折叠三角 + 标题 + 弱化摘要 + 尾部「查看 ▸」。
///
/// 经由（窄屏、宽屏、宽屏分栏）走这一个格子：行高、细线、箭头只有一套，
/// 不会再叠成「双线 + 错位」。
struct Entry<'a> {
    /// 悬停/点击用的 id，同时也是点中后的回传值。
    id: &'a str,
    /// 粗体标题。
    title: &'a str,
    /// 标题后面的弱化摘要，空串表示不画。
    summary: &'a str,
    /// 右端的弱化提示（「查看」），空串表示不画（连箭头一起）。
    hint: &'a str,
    /// 左端的折叠三角：`Some(展开状态)`；`None` 表示这一格不折叠。
    arrow: Option<bool>,
    /// 整格的悬停提示，空串表示没有。
    hover: &'a str,
}

/// 入口条：一条上细线 + 一行入口 + 一条下细线，返回被点中那一格的 `id`。
///
/// 细线由这里统一画，调用方前后**只留空白**，不要再补 `ui.separator()`。
fn entry_bar_ui<'a>(ui: &mut Ui, entries: &'a [Entry<'a>]) -> Option<&'a str> {
    if entries.is_empty() {
        return None;
    }
    let height = theme::control_height();
    let total = ui.available_width();
    let gap = theme::GAP_M;
    let gaps = gap * (entries.len() - 1) as f32;
    let width = ((total - gaps) / entries.len() as f32).max(48.0);

    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, height), Sense::hover());
    let hairline = egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
    ui.painter().hline(rect.x_range(), rect.top(), hairline);
    ui.painter().hline(rect.x_range(), rect.bottom(), hairline);

    let mut clicked = None;
    let mut left = rect.left();
    for entry in entries {
        let cell =
            egui::Rect::from_min_size(egui::pos2(left, rect.top()), egui::vec2(width, height));
        if entry_cell_ui(ui, cell, entry) {
            clicked = Some(entry.id);
        }
        left += width + gap;
    }
    clicked
}

/// 入口条里的一格；返回是否被点中。
///
/// 文字用子 UI 画，点击区域在这之后用 `interact` 叠在整个格子上——点到文字也能中；
/// 悬停底色在画内容之前按指针位置判断。
fn entry_cell_ui(ui: &mut Ui, cell: egui::Rect, entry: &Entry<'_>) -> bool {
    let hovered = ui.rect_contains_pointer(cell);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(
            cell,
            egui::CornerRadius::same(4),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let weak = ui.visuals().weak_text_color();
    // 尾部「查看 ▸」先量出来，摘要按剩下的宽度截断，长摘要不会压到箭头底下。
    let arrow_width = 14.0;
    let trailing = if entry.hint.is_empty() {
        0.0
    } else {
        text_width(ui, entry.hint, egui::FontId::proportional(theme::FONT_META))
            + theme::GAP_XS
            + arrow_width
            + theme::GAP_S
    };
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::left_to_right(Align::Center)),
    );
    // 间距全由下面显式 `add_space` 给：留默认的 `item_spacing` 会和它叠成两倍，
    // 格子会被撑宽、挤到叠字。
    row.spacing_mut().item_spacing.x = 0.0;
    row.add_space(theme::GAP_S);
    if let Some(open) = entry.arrow {
        collapse_arrow(&mut row, open, weak);
        row.add_space(theme::GAP_XS);
    }
    row.label(bold(entry.title).size(theme::FONT_BODY));
    if !entry.summary.is_empty() {
        row.add_space(theme::GAP_S);
        let used = row.cursor().left() - cell.left();
        let budget = (cell.width() - used - trailing).max(0.0);
        row.allocate_ui_with_layout(
            egui::vec2(budget, cell.height()),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(egui::Label::new(meta(entry.summary).weak()).truncate());
            },
        );
    }
    if !entry.hint.is_empty() {
        row.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(theme::GAP_S);
            collapse_arrow(ui, false, weak);
            ui.add_space(theme::GAP_XS);
            ui.label(meta(entry.hint).weak());
        });
    }
    drop(row);

    let response = ui.interact(
        cell,
        ui.make_persistent_id(("llt-entry", entry.id)),
        Sense::click(),
    );
    let clicked = response.clicked();
    if !entry.hover.is_empty() {
        response.on_hover_text(entry.hover);
    }
    clicked
}

/// 交路 / 车型 / 餐车等信息行；经由由调用方在下方单独绘制。
/// 开行计划日历要用的两样东西：周期表与正在看的月份。
///
/// 拆成结构体是因为 `extras_ui` 的参数已经到极限，而这两项又必须可变
/// （翻月要写回界面状态）。
struct RunPlan<'a> {
    rules: &'a std::collections::HashMap<i64, TrainRule>,
    /// `yyyymm`。
    month: &'a mut i64,
    /// 能不能画开行计划：它靠「开行区间 + 周期掩码」算，在线时刻表只有一个日期。
    available: bool,
}

fn extras_ui(
    ui: &mut Ui,
    train: &TrainSummary,
    extras: &TrainExtras,
    stops: &[Stop],
    date: i64,
    link: &mut Option<DetailLink>,
    plan: &mut RunPlan<'_>,
) {
    let (duties, dining, matched) = extras.for_date(date);
    ui.spacing_mut().item_spacing.y = 6.0;

    // 用时：首末站之间的运行时间。跨天时补一个 (n 天) 说明，
    // 避免「25小时38分」这类读数看不出实际跨了几天。
    let run_min = stops.last().map(|stop| stop.arrive_min).unwrap_or(0)
        - stops.first().map(|stop| stop.depart_min).unwrap_or(0);
    let span_days = train.days.max(run_min / 1440 + 1);
    // 统一按小时计（可超过 24），跨天时再补 (n 天)，避免「2天11小时」与
    // 「59小时」两种口径混用。
    let hours = run_min / 60;
    let minutes = run_min % 60;
    let duration = if hours > 0 {
        format!("{hours}小时{minutes:02}分")
    } else {
        format!("{minutes}分")
    };
    let duration = if span_days > 1 {
        format!("{duration} ({span_days}天)")
    } else {
        duration
    };
    detail_row(ui, "用时", |ui| {
        ui.label(RichText::new(&duration).size(theme::FONT_BODY))
            .on_hover_text("首站发车到末站到达，括号内为跨天天数");
    });

    if !duties.is_empty() {
        let multiple = duties.len() > 1;
        let fold_id = duty_fold_id(train.index);
        let mut open = ui.data(|data| data.get_temp::<bool>(fold_id).unwrap_or(false));
        detail_row(ui, "交路", |ui| {
            // 串占左边、折叠三角贴右：串换行时三角不动，不会被挤到下一行。
            ui.horizontal_top(|ui| {
                let chain_width = (ui.available_width() - 18.0 - theme::GAP_XS).max(0.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(chain_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        for (index, duty) in duties.iter().enumerate() {
                            if index > 0 {
                                ui.add_space(theme::GAP_XS);
                            }
                            // 同号多区间时标出序号，避免两条交路看起来像一条。
                            if let Some(code) = duty_chain_ui(ui, duty, multiple, index) {
                                *link = Some(DetailLink::Train(code));
                            }
                        }
                    },
                );
                if duty_fold_button_ui(ui, open) {
                    open = !open;
                }
            });
            // 展开后在交路行与车型之间插一个明细框（每一行一段车次）。
            if open {
                ui.add_space(theme::GAP_S);
                duty_box_ui(ui, &duties, &extras.runs, multiple, link);
            }
        });
        ui.data_mut(|data| data.insert_temp(fold_id, open));
    }

    // 车型：优先用交路里的编组（如 CR400BF-S型重联），没有就用车次类别。
    let formation = duties
        .iter()
        .map(|duty| duty.formation.trim())
        .find(|formation| !formation.is_empty());
    let company = duties
        .iter()
        .map(|duty| duty.company.trim())
        .find(|company| !company.is_empty());

    detail_row(ui, "车型", |ui| {
        match formation {
            Some(formation) => {
                ui.add(egui::Label::new(RichText::new(formation).size(theme::FONT_BODY)).wrap())
                    .on_hover_text(formation);
            }
            // 没有编组信息时退回车次类别，保证这一行总有内容。
            None => {
                ui.label(RichText::new(&train.kind).size(theme::FONT_BODY));
            }
        }
    });
    if let Some(company) = company {
        detail_row(ui, "担当", |ui| {
            ui.label(RichText::new(company).size(theme::FONT_BODY));
        });
    }

    if !dining.is_empty() {
        let cars: Vec<&str> = dining.iter().map(|car| car.coach.trim()).collect();
        let text = cars.join("、");
        detail_row(ui, "餐车", |ui| {
            ui.add(egui::Label::new(RichText::new(&text).size(theme::FONT_BODY)).truncate())
                .on_hover_text(text);
        });
    }

    if !matched && (!duties.is_empty() || !dining.is_empty()) {
        detail_row(ui, "", |ui| {
            ui.label(
                meta("查询日期不在上述区间内，显示的是全部区间").color(ui.visuals().warn_fg_color),
            );
        });
    }

    // 月历直接内嵌在杂项下方（手机整页与桌面详情一致，不再另开弹窗）：
    // 本来就是滚动的一页，再开一层弹窗反而绕。
    // 在线时刻表不画：「明天开不开」不能拿一天的时刻表去推。
    if !plan.available {
        return;
    }
    ui.add_space(theme::GAP_S);
    run_plan_ui(ui, train, plan, true, date);
}

/// 开行计划翻月按钮里的箭头三点（中心在 `rect` 正中，`next` 朝右否则朝左）。
fn plan_arrow_points(rect: egui::Rect, next: bool) -> [egui::Pos2; 3] {
    let center = rect.center();
    let half_h = rect.height() * 0.16;
    let half_w = half_h * 0.62;
    if next {
        [
            egui::pos2(center.x - half_w, center.y - half_h),
            egui::pos2(center.x + half_w, center.y),
            egui::pos2(center.x - half_w, center.y + half_h),
        ]
    } else {
        [
            egui::pos2(center.x + half_w, center.y - half_h),
            egui::pos2(center.x - half_w, center.y),
            egui::pos2(center.x + half_w, center.y + half_h),
        ]
    }
}

/// 画一个翻月按钮：官方 `Button` 负责底色 / 边框 / hover，这里只补正中的矢量箭头。
fn plan_nav_button(ui: &mut Ui, size: egui::Vec2, next: bool, label: &str) -> bool {
    let response = ui
        .add(egui::Button::new("").min_size(size))
        .on_hover_text(label);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let color = ui.style().interact(&response).fg_stroke.color;
    let stroke = egui::Stroke::new((size.y * 0.06).max(1.5), color);
    ui.painter().add(egui::Shape::line(
        plan_arrow_points(response.rect, next).to_vec(),
        stroke,
    ));
    response.clicked()
}

/// 开行计划日历：一天一格，可翻月。
///
/// 数据完全来自本地：`date_from`/`date_to` 两个日期 + `t.rule` 里的一行
/// 「周期 / 掩码」（见 `docs/llt-format-reverse-engineering.md` §12）。
/// 用 egui 自己的绘图与 jiff 的日期运算，不引第三方日历控件。
/// 开行计划月历。
///
/// 月历的「当下」是**查询日期**（不是今天）：详情是按查询日期算开不开行的，
/// 圈出的那一天、以及首次打开落在哪个月，都跟着查询日期走。
fn run_plan_ui(
    ui: &mut Ui,
    train: &TrainSummary,
    plan: &mut RunPlan<'_>,
    with_title: bool,
    date: i64,
) {
    let rule = train
        .rule_index
        .and_then(|index| plan.rules.get(&index).copied())
        .unwrap_or(TrainRule::always());
    let (period, mask) = (rule.period, rule.mask);
    if *plan.month <= 0 {
        *plan.month = date / 100;
    }

    let cell = theme::plan_cell_size(ui.available_width());
    let cell_height = theme::plan_cell_height(cell);
    // 星期表头与日期格固定 7 列、格间距 2 点：月份选择器要和这块网格右对齐，
    // 不能按弹窗/侧栏的整个宽度右对齐（那样会跑到日历右边去）。
    let grid_width = cell * 7.0 + 2.0 * 6.0;
    ui.allocate_ui_with_layout(
        egui::vec2(grid_width, theme::control_height()),
        Layout::left_to_right(Align::Center),
        |ui| {
            // 弹窗自己有标题，这里只留区间与翻月。
            if with_title {
                ui.label(bold("开行计划").size(theme::FONT_BODY));
                ui.add_space(theme::GAP_S);
            }
            // 开行区间画在月历下方，不再塞进抬头；翻月按钮左边只留标题。
            // 区间文案与旧抬头一致（`开行 2026-11-25 ~ 2026-12-27`）。
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 翻月：扁一些的矩形按钮，箭头用矢量画在按钮正中。
                // 之前用 `‹`/`›` 字形，字体自带的边距 / 上下不对你，视觉上总偏一边；
                // 改成从按钮中心算三点折线，hover 也走官方 Button 样式。
                let nav = theme::plan_nav_size();
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                ui.spacing_mut().interact_size = nav;
                ui.spacing_mut().button_padding = egui::vec2(0.0, 0.0);
                if plan_nav_button(ui, nav, true, "下一个月") {
                    *plan.month = shift_month(*plan.month, 1);
                }
                ui.label(
                    RichText::new(month_label(*plan.month))
                        .size(theme::FONT_BODY)
                        .weak(),
                );
                if plan_nav_button(ui, nav, false, "上一个月") {
                    *plan.month = shift_month(*plan.month, -1);
                }
            });
        },
    );

    let year = (*plan.month / 100) as i16;
    let month = (*plan.month % 100) as i8;
    let Ok(first) = jiff::civil::Date::new(year, month, 1) else {
        return;
    };
    let days = i64::from(first.days_in_month());
    // 周一为第一列，与「工作日/周末」的直觉一致。
    let lead = i64::from(first.weekday().to_monday_zero_offset());
    // 查询日期那格画一圈：这里是「查的哪天」，不是「今天」。
    let query_ymd = date;

    let visuals = ui.visuals().clone();
    let running_fg = visuals.hyperlink_color;
    let running_bg = visuals.selection.bg_fill;
    let weak_fg = visuals.weak_text_color();
    let dim_fg = weak_fg.gamma_multiply(0.55);
    let font = egui::FontId::proportional(theme::FONT_META);

    ui.add_space(theme::GAP_XS);
    ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
    // 星期表头：只写一个字，和格子同宽，对齐天然成立。
    ui.horizontal(|ui| {
        for name in ["一", "二", "三", "四", "五", "六", "日"] {
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(cell, cell_height * 0.7), Sense::hover());
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                name,
                font.clone(),
                weak_fg,
            );
        }
    });
    let weeks = (lead + days + 6) / 7;
    for week in 0..weeks {
        ui.horizontal(|ui| {
            for weekday in 0..7 {
                let index = week * 7 + weekday - lead;
                if !(0..days).contains(&index) {
                    // 月首、月末的空格：占位保持列对齐。
                    ui.allocate_exact_size(egui::vec2(cell, cell_height), Sense::hover());
                    continue;
                }
                let day = index + 1;
                let date = year as i64 * 10_000 + month as i64 * 100 + day;
                let state =
                    lltdb::date::run_state(train.date_from, train.date_to, date, period, mask);
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(cell, cell_height), Sense::hover());
                let painter = ui.painter();
                let running = state == lltdb::date::RunState::Running;
                if running {
                    painter.rect_filled(rect.shrink(1.0), 5.0, running_bg);
                }
                let color = if running {
                    running_fg
                } else if state == lltdb::date::RunState::Stopped {
                    // 规则停开：和「区间外」区分开，画一条斜杠。
                    painter.line_segment(
                        [
                            egui::pos2(rect.left() + 5.0, rect.bottom() - 5.0),
                            egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                        ],
                        egui::Stroke::new(1.0, dim_fg),
                    );
                    weak_fg
                } else {
                    dim_fg
                };
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    day.to_string(),
                    font.clone(),
                    color,
                );
                if date == query_ymd {
                    painter.rect_stroke(
                        rect.shrink(1.0),
                        5.0,
                        egui::Stroke::new(1.0, running_fg),
                        egui::StrokeKind::Inside,
                    );
                }
                let note = if date == query_ymd {
                    " · 查询日"
                } else {
                    ""
                };
                response.on_hover_text(format!("{} · {}{note}", date_ymd(date), state.label()));
            }
        });
    }

    ui.add_space(theme::GAP_XS);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        legend_swatch(ui, SwatchKind::Filled, running_bg, running_fg, "开行");
        legend_swatch(ui, SwatchKind::Struck, weak_fg, weak_fg, "规则停开");
        legend_swatch(ui, SwatchKind::Plain, dim_fg, dim_fg, "区间外 / 已过期");
        legend_swatch(ui, SwatchKind::Plain, running_fg, running_fg, "查询日");
    });
    ui.add_space(theme::GAP_XS);
    ui.label(
        meta(format!(
            "开行 {}",
            date_window(train.date_from, train.date_to)
        ))
        .weak(),
    );
}

/// 图例小方块的三种画法，与格子里的表现一一对应。
enum SwatchKind {
    /// 开行：实心块。
    Filled,
    /// 规则停开：一条斜杠。
    Struck,
    /// 区间外 / 已过期：只描边。
    Plain,
}

fn legend_swatch(ui: &mut Ui, kind: SwatchKind, fill: Color32, color: Color32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(11.0, 11.0), Sense::hover());
    let painter = ui.painter();
    match kind {
        SwatchKind::Filled => {
            painter.rect_filled(rect, 3.0, fill);
        }
        SwatchKind::Struck => {
            painter.line_segment(
                [
                    egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0),
                    egui::pos2(rect.right() - 1.0, rect.top() + 1.0),
                ],
                egui::Stroke::new(1.5, color),
            );
        }
        SwatchKind::Plain => {
            painter.rect_stroke(
                rect,
                3.0,
                egui::Stroke::new(1.0, color),
                egui::StrokeKind::Inside,
            );
        }
    }
    ui.label(meta(text).color(color));
}

/// `yyyymm` 前后挪若干个月。
fn shift_month(month: i64, delta: i64) -> i64 {
    let year = month / 100;
    let index = year * 12 + (month % 100) - 1 + delta;
    index.div_euclid(12) * 100 + index.rem_euclid(12) + 1
}

/// `yyyymm` -> `2026 年 11 月`。
fn month_label(month: i64) -> String {
    format!("{} 年 {} 月", month / 100, month % 100)
}

/// 窄屏时停站表上方的经由入口：整条可点，打开独立经由页。
///
/// 行高、悬停底色、上下两条细线都在 `entry_bar_ui` 里，和宽屏那条「经由」
/// 入口用的是同一个格子。调用方前后只要各留 `GAP_S`，**不要**再补 `ui.separator()`
/// ——那样会变成两条线，且入口看上去离上面的细线远、离下面的近。
fn via_page_trigger(ui: &mut Ui, via: &[ViaPoint], open: &mut bool) {
    if via.is_empty() {
        return;
    }
    let summary = via_entry_summary(via);
    let entries = [Entry {
        id: "via-page",
        title: "经由",
        summary: &summary,
        hint: "查看",
        arrow: None,
        hover: "打开经由页",
    }];
    if entry_bar_ui(ui, &entries).is_some() {
        *open = true;
    }
}

/// 经由页内容：抬头（返回 / 关闭 + 车次 + 路由 + 只看车站 + 图例）与经由表。
///
/// 触屏整页（[`LltApp::via_touch_page_ui`]）和桌面的居中弹窗共用这一份，
/// 调用方负责定尺寸 / 画容器；返回值表示点了返回 / 关闭。
///
/// 抬头只占一行：「返回 / 关闭 + 经由 + 车次 + 路由」在左，「图例 + 只看车站」在右
/// （`via_head_width` 量出左块、`via_legend_width` 量出图例，放不下才让图例另起一行）。
/// 图例以前固定单占一行，32 点的控件行高加行距白白吃掉表格将近一行的高度。
fn via_page_content_ui(
    ui: &mut Ui,
    detail: &TrainDetail,
    via: &[ViaPoint],
    stations_only: &mut bool,
    compact: bool,
    touch: bool,
) -> bool {
    let mut close = false;
    // 抬头只有一行：左边 `返回 经由 车次 路由`，右边 `图例 + 只看车站`。
    // 图例三项加起来一百多点宽，抬头右半本来就空着，单独占一行只是把表格
    // 往下压一行（32 点行高 + 7 点行距）；宽度不够（手机竖屏）时它才另起一行，
    // 那一行也按「一行小字」取高，不再按控件高兜底。
    let route = format!("{} → {}", detail.summary.first, detail.summary.last);
    let legend_width = via_legend_width(ui);
    // 「只看车站」固定在右端：先把它的宽度留出来，左边标题区才不会
    // 被截断的站名盖住（`with_layout(right_to_left)` 是叠加，不会挤）。
    let reserve = 104.0;
    let available = ui.available_width();
    let inline_legend =
        via_head_width(ui, detail, compact, touch) + theme::GAP_S + legend_width + reserve
            <= available;
    let title_width = (available
        - reserve
        - if inline_legend {
            legend_width + theme::GAP_S
        } else {
            0.0
        })
    .max(120.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().interact_size.y = theme::header_height();
        ui.allocate_ui_with_layout(
            egui::vec2(title_width, theme::header_height()),
            Layout::left_to_right(Align::Center),
            |ui| {
                // 间距全由下面的 `add_space` 给：左块和右边的图例 / 勾选框
                // 都要按 `via_head_width` 算出来的宽度摆，自动的
                // `item_spacing` 会让量出来的宽度对不上。
                ui.spacing_mut().item_spacing.x = 0.0;
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(if compact { "返回" } else { "关闭" })
                                .size(theme::FONT_BODY),
                        )
                        .min_size(egui::vec2(56.0, theme::header_height())),
                    )
                    .clicked()
                {
                    close = true;
                }
                ui.add_space(theme::GAP_S);
                // Android：抬头只留粗体车次（路由在表格里已经写全，不必重复）；
                // 桌面保持「经由 + 车次 + 路由」的完整抬头。
                if touch {
                    ui.label(bold(&detail.summary.code).size(theme::FONT_SECTION));
                } else {
                    ui.label(bold("经由").size(theme::FONT_SECTION));
                    ui.add_space(theme::GAP_S);
                    ui.label(bold(&detail.summary.code).size(theme::FONT_BODY));
                    ui.add_space(theme::GAP_XS);
                    ui.add(egui::Label::new(meta(&route)).truncate())
                        .on_hover_text(&route);
                }
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.checkbox(stations_only, meta("只看车站"));
            if inline_legend {
                ui.add_space(theme::GAP_S);
                ui.allocate_ui_with_layout(
                    egui::vec2(legend_width, theme::chip_height()),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                        via_legend_ui(ui);
                    },
                );
            }
        });
    });
    // 只留图例：第二行原来还写「61点 · 1463km · 车站 38」，可这三个数
    // 表里数得出来，抬头上也已经只有车次，留着只是把表格往下压一行。
    if !inline_legend {
        ui.add_space(theme::GAP_XS);
        let line = ui
            .ctx()
            .fonts_mut(|fonts| fonts.row_height(&theme::meta_font()));
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = line;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                via_legend_ui(ui);
            });
        });
    }
    ui.add_space(theme::GAP_XS);
    // 整页也按整行取整，避免首屏最下面出现半截行。
    let height = ui.available_height();
    let pitch = theme::detail_row_height() + theme::table_row_gap();
    let rows = ((height - theme::detail_header_total()) / pitch)
        .floor()
        .max(1.0);
    let max_height = theme::detail_header_total() + rows * pitch;
    via_table_ui(
        ui,
        via,
        *stations_only,
        &detail.stops,
        detail.summary.index,
        max_height,
        "page",
    );
    close
}

/// 桌面端的经由弹窗：窄窗接近整页、宽屏封顶 760×82% 居中，
/// 背景变暗并拦截下层输入，点返回/关闭、点遮罩或按 Esc 关闭。
/// 触屏不用它，直接走 [`LltApp::via_touch_page_ui`] 整页。
/// 窗口尺寸变化时由调用方关闭，避免模态停在旧位置。
fn via_page_ui(
    ui: &mut Ui,
    detail: &TrainDetail,
    extras: &TrainExtras,
    stations_only: &mut bool,
    open: &mut bool,
    compact: bool,
    screen: egui::Vec2,
) {
    let ctx = ui.ctx().clone();
    let touch = theme::pointer() == theme::Pointer::Touch;
    // 窄屏留 12 点边距，基本就是整页；宽屏改成封顶 760×82% 的居中弹窗。
    let page = if compact {
        (screen - egui::vec2(24.0, 24.0)).max(egui::vec2(240.0, 240.0))
    } else {
        egui::vec2(
            (screen.x - 24.0).min(760.0),
            ((screen.y - 24.0) * 0.82).max(320.0),
        )
    };
    let frame = egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(12);
    // Area 会按 id 记住上一帧的尺寸（`AreaState::size`）。横屏开过经由再转回
    // 竖屏时，如果 id 不变就会沿用横屏那份 760 点的宽度，弹窗直接溢出屏幕——
    // 「转屏时先关掉」也挡不住，因为下次打开还是同一个 id。所以把屏幕尺寸编进 id：
    // 每种尺寸各算各的尺寸状态，横竖屏互不影响。
    let size_key = (page.x.round() as i32, page.y.round() as i32);
    let inner = page - egui::vec2(24.0, 24.0);
    let mut close = false;
    let response = egui::Modal::new(egui::Id::unique(("llt-via-page", compact, size_key)))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(120))
        .show(&ctx, |ui| {
            // 只给下限，别再压上限：`set_max_width` 会把内容钉在「屏宽 - 48」
            // 上，正好比经由表「显示里程列」的阈值（300 点）少半格，里程列就没了。
            ui.set_min_size(inner);
            close = via_page_content_ui(ui, detail, &extras.via, stations_only, compact, touch);
        });
    if close
        || response.backdrop_response.clicked()
        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        *open = false;
    }
}

/// 两级空状态：标题 + 支持说明，纵向放在内容区偏上位置，避免大面积空白。
pub(crate) fn empty_state(ui: &mut Ui, title: &str, hint: &str) {
    let top = ((ui.available_height() - 80.0) * 0.34).clamp(32.0, 180.0);
    ui.add_space(top);
    ui.vertical_centered(|ui| {
        ui.label(bold(title).size(theme::FONT_SECTION));
        ui.add_space(theme::GAP_S);
        ui.label(RichText::new(hint).size(theme::FONT_HINT).weak());
    });
}

/// 表格单元格统一布局：水平靠左、垂直居中。
///
/// `egui_extras::TableBuilder` 的单元格默认继承外层 `ui.layout()`，在
/// 垂直面板里就是 `top_down(Align::Min)`，会让表头和内容都贴在 cell 左上角；
/// 显式指定这个布局后，单行的 `ui.label` 也会垂直居中。
/// 表格里的可跳转文字：常态用链接色，悬停补一条下划线 + 手型光标。
///
/// 用 `Label` 而不是 `egui::Link`，是为了保留 `.truncate()`——
/// 窄列里的长站名要截断，链接不能把列撑破。
pub(crate) fn link_cell(ui: &mut Ui, text: RichText, tip: impl Into<egui::WidgetText>) -> bool {
    let color = ui.visuals().hyperlink_color;
    let label = ui.add(
        egui::Label::new(text.color(color))
            .truncate()
            .selectable(false),
    );
    // 只有字形本身是入口；命中区向外放宽一点（鼠标 2/4，触摸 6/8），
    // 免得「缩小热区」变成「点不中」。放宽量仍小于行高的一半，不会串到相邻行。
    let pad = theme::link_hot_pad();
    let hit = label.rect.expand2(pad);
    let response = ui
        .interact(hit, ui.next_auto_id(), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if response.hovered() || response.has_focus() {
        let rect = label.rect;
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 1.0,
            egui::Stroke::new(1.0, color),
        );
    }
    response.clicked()
}

fn cell_layout() -> Layout {
    Layout::left_to_right(Align::Center)
}

/// 单元格内容左右各留 `theme::CELL_PAD_X` 的内边距。
///
/// 各列的自然宽度（`columns::spec`）已经按「文字 + 两份内边距」量过，所以缩进的
/// 只是内容的可用矩形，文字不会被挤掉；右对齐的列（`right_label`）跟着缩进右侧，
/// 表格左右两沿、以及相邻两列的中间才会留出同样的空白。
fn cell_pad(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    cell_pad_band(ui, None, add);
}

/// 同上，但内容只对齐到格子顶部高 `band` 的一条里（`None` = 整个格子）。
///
/// 停站表的换行行比普通行多出一条「标记行」：站名与时刻要留在上面那条里
/// （和上下行的水平线对齐），标记才挂在多出来的那条里，所以其余列不能整格居中。
fn cell_pad_band(ui: &mut Ui, band: Option<f32>, add: impl FnOnce(&mut Ui)) {
    let rect = ui.max_rect();
    let pad = theme::CELL_PAD_X;
    let bottom = match band {
        Some(band) => (rect.top() + band).clamp(rect.top(), rect.bottom()),
        None => rect.bottom(),
    };
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + pad, rect.top()),
        egui::pos2((rect.right() - pad).max(rect.left() + pad), bottom),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), add);
}

/// 列清单的弹窗 id（每张表一个：弹窗开关、表头右键都认它）。
fn columns_picker_id(salt: &str) -> egui::Id {
    egui::Id::unique((salt, "picker"))
}

/// 有列清单的四张表（`salt` 就是表格自己的 salt）。
const COLUMNS_SALTS: [&str; 4] = [
    "od_results",
    "train_results",
    "station_board",
    "train_stops",
];

/// 触摸端整页列清单的开关（桌面那份走 egui 的 popup memory）。
fn columns_page_id(salt: &str) -> egui::Id {
    egui::Id::unique((salt, "page"))
}

/// 有没有哪张表的列清单开着（桌面弹窗或触屏整页）。
fn columns_ui_open(ctx: &egui::Context) -> bool {
    COLUMNS_SALTS.iter().any(|salt| {
        egui::Popup::is_id_open(ctx, columns_picker_id(salt))
            || ctx
                .data(|data| data.get_temp::<bool>(columns_page_id(salt)))
                .unwrap_or(false)
    })
}

/// 收掉开着的列清单，返回是否真的收过（返回键 / Esc 用）。
fn close_columns_ui(ctx: &egui::Context) -> bool {
    let mut closed = false;
    for salt in COLUMNS_SALTS {
        let popup = columns_picker_id(salt);
        if egui::Popup::is_id_open(ctx, popup) {
            egui::Popup::close_id(ctx, popup);
            closed = true;
        }
        let page = columns_page_id(salt);
        if ctx
            .data(|data| data.get_temp::<bool>(page))
            .unwrap_or(false)
        {
            ctx.data_mut(|data| data.insert_temp(page, false));
            closed = true;
        }
    }
    closed
}

/// 「列设置」按钮：点开一张表的列清单，「显示哪些列」和「什么顺序」在这里一次改完。
///
/// 桌面弹在按钮下面，触屏整页弹（手指在小弹层里拖排序容易拖飞）；两种形态共用
/// [`column_list`]，勾选与拖动都直接改调用方传进来的 `picked`，下一帧就生效。
///
/// 按钮要放在比表格活得久的地方（查询行 / 详情抬头）：三张结果表在没有结果时都会
/// 提前 return，那时表头根本不存在，而"先把列配好再查"恰恰是常见顺序。
///
/// `salt` 用表格自己的 salt：弹窗 id、清单里的拖动/顺序状态都按它分，
/// 且表头右键（`table_header_drag`）写下的「请打开」也按这个 key 对上。
fn column_picker<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
) {
    let ColumnTable {
        salt,
        title,
        picked,
        auto,
    } = table;
    let id = columns_picker_id(salt);
    let touch = theme::pointer() == theme::Pointer::Touch;
    let tip = match picked.as_ref() {
        Some(cols) => format!(
            "表格的列（当前 {} 列）：勾选显示哪些列、拖动调整顺序（桌面也能右键表头打开）",
            cols.len()
        ),
        None => {
            "表格的列（自动按窗口宽度挑）：勾选显示哪些列、拖动调整顺序（桌面也能右键表头打开）"
                .to_owned()
        }
    };
    let response = ui.add(egui::Button::new(meta("列设置"))).on_hover_text(tip);
    // 表头右键写下的「请打开」：表头比按钮后画，所以要到下一帧才被读到。
    let requested = ui
        .data_mut(|data| data.remove_temp::<bool>(egui::Id::unique((salt, "open_request"))))
        .unwrap_or(false);
    if touch {
        // 触屏不用 egui 的 popup（整页弹窗是自己画的，没人替它 keep alive）：
        // 开关存在 data 里，`column_page` 自己认它。
        let page = columns_page_id(salt);
        let mut open = ui.data(|data| data.get_temp::<bool>(page)).unwrap_or(false);
        if response.clicked() {
            open = !open;
        }
        if requested {
            open = true;
        }
        ui.data_mut(|data| data.insert_temp(page, open));
    } else {
        if response.clicked() {
            egui::Popup::toggle_id(ui.ctx(), id);
        }
        if requested {
            egui::Popup::open_id(ui.ctx(), id);
        }
    }
    if touch {
        column_page(
            ui.ctx(),
            ColumnTable {
                salt,
                title,
                picked,
                auto,
            },
            all,
            spec,
            screen,
        );
    } else {
        egui::Popup::from_response(&response)
            .id(id)
            .open_memory(None)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(260.0)
            .show(|ui| column_list(ui, salt, picked, auto, all, spec, true));
    }
}

/// 触摸端的列清单：整页弹窗（表格上方那点空间放不下 13 行 + 拖动手柄）。
fn column_page<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ctx: &egui::Context,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
) {
    let open = ctx
        .data(|data| data.get_temp::<bool>(columns_page_id(table.salt)))
        .unwrap_or(false);
    if !open {
        return;
    }
    let ColumnTable {
        salt,
        title,
        picked,
        auto,
    } = table;
    // 一屏放得下整张清单：折叠分组只占一行，弹窗高度按实际行数算。
    let mut groups: Vec<&str> = Vec::new();
    for column in all {
        if let Some(name) = column.group()
            && !groups.contains(&name)
        {
            groups.push(name);
        }
    }
    let plain = all.iter().filter(|column| column.group().is_none()).count();
    let rows = plain + groups.len() + 1; // 「自动」行
    let list_needed = rows as f32 * (theme::popup_column_row_height() + 2.0);
    let page = egui::vec2(
        (screen.x - 24.0).max(240.0),
        (theme::control_height() + theme::GAP_XS + list_needed + 24.0)
            .min(screen.y - 24.0)
            .max(240.0),
    );
    let inner = page - egui::vec2(24.0, 24.0);
    let visual = ctx.style_of(ctx.theme()).visuals.clone();
    let frame = egui::Frame::new()
        .fill(visual.panel_fill)
        .stroke(visual.widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(12);
    // 与经由页同一个坑：`Area` 按 id 记住上一帧的尺寸，横屏开过再转回竖屏会沿用
    // 横屏那份宽度（比屏还宽，控件直接看不见），而且关掉重开还是同一个 id，一直错下去。
    // 所以把算出来的页面尺寸编进 id，并顺手把内容宽度钉死在 `inner.x`，
    // 让每份状态报回去的尺寸就是这一屏算出来的尺寸。
    let size_key = (page.x.round() as i32, page.y.round() as i32);
    let mut close = false;
    let _ = egui::Modal::new(egui::Id::unique(("llt-columns-page", salt, size_key)))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(140))
        .show(ctx, |ui| {
            ui.set_width(inner.x);
            ui.set_min_height(inner.y);
            ui.horizontal(|ui| {
                ui.label(bold(format!("表格列 · {title}")).size(theme::FONT_SECTION));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(setting_label("完成"))).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(theme::GAP_XS);
            let list_height = (inner.y - theme::control_height() - theme::GAP_XS - 8.0).max(120.0);
            egui::ScrollArea::vertical()
                .id_salt(("columns_page_scroll", salt))
                .max_height(list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    column_list(ui, salt, picked, auto, all, spec, true)
                });
        });
    // 打开它的那一下点击会被背景层当成「点了外面」，所以只认「完成」；
    // 返回键与 Esc 由 `handle_back` / `handle_escape` 收。
    if close {
        ctx.data_mut(|data| data.insert_temp(columns_page_id(salt), false));
    }
}

/// 一张表的列清单：上半是已显示的列（按用户顺序），下半是没显示的列。
///
/// `picked = None`（自动）时清单显示当前宽度下自动挑的列；任何勾选/拖动都会切成
/// 自定义，并照眼前这份加减。勾选把列排到已显示块的末尾；取消勾选把它送到清单最后；
/// 拖动只在已显示的行之间换顺序（没显示的行没有拖动把手）。
fn column_list<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    salt: &'static str,
    picked: &mut Option<Vec<C>>,
    auto: Vec<C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    compact: bool,
) {
    if compact {
        // 弹窗里行距再紧一档：普通列 + 折叠分组一屏能放下，少滚一次。
        ui.spacing_mut().item_spacing.y = 2.0;
    }
    // 这张表画不出来的列（在线时刻表没有里程 / 均速）不进清单：它们在 `all` 之外，
    // 既不能勾也不能拖，但用户为本地车次存下的那份要留着（写回时原样带回去）。
    let unavailable: Vec<C> = picked
        .iter()
        .flatten()
        .copied()
        .filter(|column| !all.contains(column))
        .collect();
    let visible: Vec<C> = picked
        .clone()
        .unwrap_or(auto)
        .into_iter()
        .filter(|column| all.contains(column))
        .collect();
    // 写回时把「这张表没有的列」接在后面，换个车次（本地 ↔ 在线）列不会丢。
    let keep = |shown: Vec<C>| {
        let mut columns = shown;
        columns.extend(unavailable.iter().copied());
        Some(columns)
    };

    // 顺序：显示中的列先按用户顺序排；没显示的按声明顺序兜底。之后整份顺序都会
    // 被拖动改写并存起来，所以「没显示」的列也可以先拖到想要的位置再勾上。
    let order_id = egui::Id::unique((salt, "order"));
    let mut order: Vec<C> = ui.data(|data| data.get_temp(order_id)).unwrap_or_default();
    order.retain(|column| all.contains(column));
    for (index, column) in visible.iter().enumerate() {
        if order.contains(column) {
            continue;
        }
        // 新出现的列（比如窗口变宽后自动加进来的）接在上一个可见列后面。
        let at = if index == 0 {
            0
        } else {
            order
                .iter()
                .position(|other| other == &visible[index - 1])
                .map_or(order.len(), |position| position + 1)
        };
        order.insert(at.min(order.len()), *column);
    }
    for column in all {
        if !order.contains(column) {
            order.push(*column);
        }
    }
    // 折叠分组的列固定排到末尾：清单里它们收在分组里，拖动时的行号才和界面一致。
    order.sort_by_key(|column| column.group().is_some());

    // 「自动」行：勾着表示按窗口宽度挑列；点它清掉自定义。已经是自动时点它不做事，
    // 想改成自定义直接勾选/拖动任意一列即可。
    let auto_on = picked.is_none();
    if column_row(ui, "自动", auto_on, false, false, compact)
        .response
        .clicked()
        && !auto_on
    {
        *picked = None;
    }

    let drag_id = egui::Id::unique((salt, "drag"));
    // 存的是 `Option<usize>`，取出来也是 `Option<Option<usize>>`，要再摊平一次。
    let mut drag_from: Option<usize> = ui
        .data(|data| data.get_temp::<Option<usize>>(drag_id))
        .flatten();
    let mut drag_started = None;
    // (order 下标, 行矩形)：折叠组没展开时不画行，不能用 row_rects 的下标当 order 下标。
    let mut row_rects: Vec<(usize, egui::Rect)> = Vec::new();
    let mut toggled: Option<C> = None;

    for (index, column) in order.iter().enumerate() {
        if column.group().is_some() {
            continue;
        }
        let checked = visible.contains(column);
        let cell = column_row(
            ui,
            spec(*column).head,
            checked,
            checked,
            drag_from == Some(index),
            compact,
        );
        row_rects.push((index, cell.rect));
        if cell.response.drag_started() {
            drag_started = Some(index);
        }
        if cell.response.clicked() {
            toggled = Some(*column);
        }
    }

    // 折叠分组：主清单只占一行，展开后才逐列显示；勾选/拖动仍走 column_row 那一套。
    let mut groups: Vec<&'static str> = Vec::new();
    for column in &order {
        if let Some(name) = column.group()
            && !groups.contains(&name)
        {
            groups.push(name);
        }
    }
    for name in groups {
        let total = order
            .iter()
            .filter(|column| column.group() == Some(name))
            .count();
        let shown = visible
            .iter()
            .filter(|column| column.group() == Some(name))
            .count();
        egui::CollapsingHeader::new(format!("{name}（已显示 {shown}/{total}）"))
            .id_salt((salt, "column_group", name))
            .show(ui, |ui| {
                for (index, column) in order.iter().enumerate() {
                    if column.group() != Some(name) {
                        continue;
                    }
                    let checked = visible.contains(column);
                    let cell = column_row(
                        ui,
                        spec(*column).head,
                        checked,
                        checked,
                        drag_from == Some(index),
                        compact,
                    );
                    row_rects.push((index, cell.rect));
                    if cell.response.drag_started() {
                        drag_started = Some(index);
                    }
                    if cell.response.clicked() {
                        toggled = Some(*column);
                    }
                }
            });
    }

    if let Some(column) = toggled {
        if visible.contains(&column) {
            // 取消勾选：至少留一列，最后一列点了就当没点。取消的列排到清单最后，
            // 想再勾回来也能一眼找到；显示中的列顺序保持不变。
            if visible.len() > 1 {
                order.retain(|other| other != &column);
                order.push(column);
                *picked = keep(
                    order
                        .iter()
                        .copied()
                        .filter(|other| visible.contains(other) && other != &column)
                        .collect(),
                );
            }
        } else {
            // 勾选：排到已显示块的末尾（即清单里第一个没显示的项之前）。
            order.retain(|other| other != &column);
            let at = visible.len().min(order.len());
            order.insert(at, column);
            *picked = keep(
                order
                    .iter()
                    .copied()
                    .filter(|other| visible.contains(other) || other == &column)
                    .collect(),
            );
        }
    } else {
        if drag_from.is_none() {
            drag_from = drag_started;
        }
        if let Some(from) = drag_from {
            if ui.input(|input| input.pointer.any_down()) {
                if let Some(pointer) = ui.ctx().pointer_latest_pos() {
                    // 只有指针越过相邻行的中线才换位：拖着自己那行的下半边不会误触发。
                    let mut to = from;
                    for (index, rect) in &row_rects {
                        let center = rect.center().y;
                        if *index > from && pointer.y > center {
                            to = *index;
                        } else if *index < from && pointer.y < center {
                            to = *index;
                            break;
                        }
                    }
                    if to != from && from < order.len() {
                        let column = order.remove(from);
                        // 只在已显示块内换位：拖出这块就贴到已显示列的末尾。
                        let to = to.min(visible.len().saturating_sub(1)).min(order.len());
                        order.insert(to, column);
                        *picked = keep(
                            order
                                .iter()
                                .copied()
                                .filter(|other| visible.contains(other))
                                .collect(),
                        );
                        drag_from = Some(to);
                    }
                }
            } else {
                drag_from = None;
            }
        }
    }

    ui.data_mut(|data| data.insert_temp(order_id, order));
    ui.data_mut(|data| data.insert_temp(drag_id, drag_from));
}

/// 列清单的一行：左边拖动把手 + 复选框 + 名称。
///
/// 整行一个 `click_and_drag` 命中区：触摸时点一下切换显示、按住拖动换顺序，
/// 不用瞄着那个小复选框点。隐藏的列不可拖（顺序只对显示中的列有意义）。
fn column_row(
    ui: &mut Ui,
    label: &str,
    checked: bool,
    draggable: bool,
    dragging: bool,
    compact: bool,
) -> ColumnRow {
    let height = if compact {
        theme::popup_column_row_height()
    } else {
        theme::column_row_height()
    };
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), sense);

    let fill = if dragging {
        Some(ui.visuals().selection.bg_fill)
    } else if response.hovered() {
        Some(ui.visuals().widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, 6.0, fill);
    }

    let check = if compact {
        theme::popup_checkbox_size()
    } else {
        theme::checkbox_size()
    };
    let pad = 6.0;
    let grip = if draggable { check } else { 0.0 };
    let box_rect = egui::Rect::from_center_size(
        egui::pos2(
            rect.left() + pad + grip + check * 0.5 + if draggable { 6.0 } else { 0.0 },
            rect.center().y,
        ),
        egui::vec2(check, check),
    );

    // 拖动把手：六个小点，比一条横线更像「可抓」，触摸时也看得清。
    if draggable {
        let color = if dragging {
            theme::accent(ui)
        } else {
            theme::meta_color(ui)
        };
        let dot = if dragging { 2.0 } else { 1.6 };
        let center_x = rect.left() + pad + grip * 0.5;
        for row in 0..3 {
            for col in 0..2 {
                let offset = egui::vec2(
                    (col as f32 - 0.5) * dot * 4.0,
                    (row as f32 - 1.0) * dot * 4.0,
                );
                ui.painter().circle_filled(
                    egui::pos2(center_x, rect.center().y) + offset,
                    dot,
                    color,
                );
            }
        }
    }

    if checked {
        ui.painter().rect_filled(box_rect, 4.0, theme::accent(ui));
        let stroke = egui::Stroke::new((check * 0.11).max(1.5), theme::on_accent_text(ui));
        let point =
            |x: f32, y: f32| egui::pos2(box_rect.left() + check * x, box_rect.top() + check * y);
        ui.painter()
            .line_segment([point(0.22, 0.52), point(0.42, 0.72)], stroke);
        ui.painter()
            .line_segment([point(0.42, 0.72), point(0.78, 0.30)], stroke);
    } else {
        ui.painter().rect_stroke(
            box_rect,
            4.0,
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
            egui::StrokeKind::Inside,
        );
    }

    let color = if checked {
        ui.visuals().strong_text_color()
    } else {
        theme::meta_color(ui)
    };
    ui.painter().text(
        egui::pos2(box_rect.right() + theme::GAP_S, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(theme::FONT_BODY),
        color,
    );

    ColumnRow { response, rect }
}

struct ColumnRow {
    response: egui::Response,
    rect: egui::Rect,
}

/// 输入框下方的候选站下拉列表（车站页与站站页共用）。
///
/// 候选多的时候这比在输入框下面铺一排 chip 省得多：chip 排横着换行，单字查询的 24 个
/// 候选在 393 点的手机上要 4 行、347 点上要 5 行（150–190 点，竖屏结果区的两到三成）。
/// 列表浮在结果上面，最多 8 行、再多自己滚，选完就收。
///
/// 开合交给 egui 的 popup 记忆：点输入框 / 打字时打开，点别处或 Esc 关闭
/// （`CloseOnClickOutside` 不会因为点列表里的项而关掉，挑选由这里处理）。
/// 返回用户点中的那个站名。
/// 候选下拉的稳定 id：输入框和下拉不在同一个 `Ui` 里，不能用 `make_persistent_id`。
fn candidate_popup_id(salt: &str) -> egui::Id {
    egui::Id::unique(("llt_candidates", salt))
}

/// 这个候选下拉现在开着吗。
fn popup_open(ui: &Ui, salt: &str) -> bool {
    egui::Popup::is_id_open(ui.ctx(), candidate_popup_id(salt))
}

/// 在画输入框**之前**消费 ↑/↓/Enter：上下键移候选高亮，Enter 选中。
///
/// 必须提前消费：egui 的焦点导航在帧首就把焦点挪走（弹窗会失焦收起），
/// 而 TextEdit 又会把上下键当成自己的键。返回被选中的站名。
fn suggestion_keys(ui: &Ui, salt: &str, stations: &[String]) -> Option<String> {
    if stations.is_empty() {
        return None;
    }
    let popup_id = candidate_popup_id(salt);
    if !egui::Popup::is_id_open(ui.ctx(), popup_id) {
        return None;
    }
    let highlight_id = popup_id.with("highlight");
    let mut highlight = ui
        .data(|data| data.get_temp::<usize>(highlight_id))
        .unwrap_or(0)
        .min(stations.len() - 1);
    let mut moved = false;
    let mut picked = None;
    ui.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
            highlight = (highlight + 1) % stations.len();
            moved = true;
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
            highlight = (highlight + stations.len() - 1) % stations.len();
            moved = true;
        }
        if input.consume_key(Modifiers::NONE, Key::Enter) {
            picked = Some(stations[highlight].clone());
        }
    });
    ui.data_mut(|data| {
        data.insert_temp(highlight_id, highlight);
        if moved {
            data.insert_temp(popup_id.with("moved"), true);
        }
    });
    if picked.is_some() {
        ui.ctx().memory_mut(|memory| memory.stop_text_input());
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    picked
}

/// 吃掉一次 Enter（无修饰键）。
fn enter_pressed(ui: &Ui) -> bool {
    ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter))
}

fn candidates_popup(
    ui: &mut Ui,
    input: &egui::Response,
    salt: &'static str,
    stations: &[String],
    current: Option<&str>,
) -> Option<String> {
    if stations.is_empty() {
        return None;
    }
    let popup_id = candidate_popup_id(salt);
    let mut open_command = None;
    if input.clicked() || input.changed() {
        open_command = Some(egui::SetOpenCommand::Bool(true));
    }
    let width = input.rect.width().max(200.0);
    let row_height = theme::list_row_height();
    // 高度上限按窗口高度给：手机上键盘还占着下半屏，列表再高就顶到键盘上沿了。
    // 一头一尾各留 4 行打底（候选少时不要缩成一条），最多 8 行左右。
    let max_height =
        (ui.ctx().content_rect().height() * 0.35).clamp(row_height * 4.0, row_height * 8.0);
    let mut picked = None;

    // 键盘高亮由 `suggestion_keys` 提前维护（上下键 / Enter），这里只负责画和滚动。
    let highlight_id = popup_id.with("highlight");
    let mut highlight = ui
        .data(|data| data.get_temp::<usize>(highlight_id))
        .unwrap_or(0)
        .min(stations.len() - 1);
    if open_command.is_some() {
        highlight = current
            .and_then(|current| stations.iter().position(|station| station == current))
            .unwrap_or(0);
    }
    let moved = ui.data_mut(|data| {
        data.remove_temp::<bool>(popup_id.with("moved"))
            .unwrap_or(false)
    });

    egui::Popup::from_response(input)
        .id(popup_id)
        .open_memory(open_command)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme::GAP_XS)
        .frame(egui::Frame::popup(ui.style()))
        .show(|ui| {
            ui.set_min_width(width);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (index, station) in stations.iter().enumerate() {
                        let selected = index == highlight;
                        // 整行可点、整行高亮：`frame_when_inactive(selected)` 让未选中的
                        // 行平时不画框，悬停/选中才有底色。
                        let row = egui::Button::new(RichText::new(station).size(theme::FONT_BODY))
                            .selected(selected)
                            .frame_when_inactive(selected)
                            .min_size(egui::vec2(ui.available_width(), row_height));
                        let response = ui.add(row);
                        if response.hovered() {
                            highlight = index;
                        }
                        if moved && index == highlight {
                            ui.scroll_to_rect(response.rect, None);
                        }
                        if response.clicked() {
                            picked = Some(station.clone());
                        }
                    }
                });
        });
    ui.data_mut(|data| data.insert_temp(highlight_id, highlight));
    if picked.is_some() {
        // 选完就结束编辑：键盘与列表一起收起（否则新查询又会带出新的候选）。
        ui.ctx().memory_mut(|memory| memory.stop_text_input());
        egui::Popup::close_id(ui.ctx(), popup_id);
    } else if input.lost_focus() {
        // 单行输入框按 Tab / Esc 会失焦：候选跟着收起来，
        // 否则下拉会盖住结果表，把方向键和 Enter 都吃掉。
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    picked
}

/// 让一块区域的拖动只滚页面的纵向，横向丢掉。
///
/// 详情页整页是一个两向 `ScrollArea`：纵向滚整页，横向滚停站表溢出的列。表格下面那块
/// 杂项（交路、车型、餐车、开行计划……）是按视口宽度钉住的，自己并没有横向内容；可手指
/// 在那儿横着划，滚动区照样横移，上方的停站表就跟着左右跑。egui 没给「这块区域不许横向
/// 滚」的开关：`hscroll(false)` 是整块区域一起关，而滚动区只在自己那块区域上注册一个拖动
/// 命中区、没有按区域分轴的余地。
///
/// 所以这里自己注册一个只感知拖动的命中区：后注册的胜出
/// （`ScrollArea::begin` 特意在加内容之前注册背景拖动，就是为了让内容里的控件能抢过它），
/// 拖动落到这里，滚动区的背景拖动就收不到，表格不动；纵向位移再用 [`Ui::scroll_with_delta`]
/// 交回去，翻页照旧。动画显式传 `none()`：默认走 `style.scroll_animation` 补间，逐帧
/// 调用会一直追不上手指。
///
/// **必须在该区域的内容之前调用**（它是同一帧里更早注册的，排在内容下面）：命中测试里
/// 只感知拖动的控件压在点击目标上时，点击会被整个丢掉（`hit_test.rs` 的
/// `(Some(hit_click), Some(hit_drag))` 分支），放在内容后面会让这块区域的按钮、链接全点不动。
/// 反过来，内容在手势上方的写法正是想要的：点击各归各的控件，拖动仍然落在滚动区背景之上。
/// 滚动条也不受影响——它在滚动区的 `end` 里注册，比这些都晚。
///
/// **惯性**自己做：滚动区那条拖动路径被抢走了，它的 `state.vel` 就不会被设，
/// `AxisPhysics` 的指数衰减对这一段失效——松手就硬停，跟整页其它地方手感不一致。
/// 这里照同一份公式补上（`v(t) = v₀·e^(-t/decay_time)`，一帧位移取积分
/// `decay_time·(v − v_new)`，总滑行距离 `v₀ × decay_time`），参数读
/// `style.scroll.kinetic`，主题改参数这里跟着变。到边不回弹：`rubber_band` 在主题里是关的。
fn drag_scrolls_page_vertically(ui: &mut Ui, top: f32, id: egui::Id) {
    // 这条是「从 `top` 到视口下沿」，每帧按当前可见范围重算：内容滚走之后这块
    // 自然落空（`interact` 会把它裁进 clip，负矩形直接不参与命中）。
    let clip = ui.clip_rect();
    let band = egui::Rect::from_min_max(
        egui::pos2(clip.left(), top),
        egui::pos2(clip.right(), clip.bottom()),
    );
    let response = ui.interact(band, id, Sense::drag());

    // 与滚动区自己的拖动开关（默认 `DragScroll::OnTouch`）保持一致：
    // 鼠标拖动本来就不滚，桌面上别凭空多出一种手势。
    if !egui::scroll_area::DragScroll::OnTouch.enabled(ui.ctx()) {
        return;
    }

    let fling_id = id.with("fling");
    let scroll = |dy: f32| {
        ui.scroll_with_delta_animation(egui::vec2(0.0, dy), egui::style::ScrollAnimation::none());
    };
    let store = |velocity: f32| ui.data_mut(|data| data.insert_temp(fling_id, velocity));

    if response.dragged() {
        // 拖动 1:1 跟手（跟滚动区里的 `AxisPhysics::drag` 一致）。
        scroll(response.drag_delta().y);
        store(0.0);
        return;
    }

    if response.drag_stopped() {
        // 记的是「手指」速度（同 `drag_delta` 一套符号：正 = 内容往下走），
        // 这样后面每一帧的位移可以直接喂给 `scroll_with_delta`。
        store(ui.input(|i| i.pointer.velocity().y));
        ui.ctx().request_repaint();
        return;
    }

    let velocity = ui
        .data(|data| data.get_temp::<f32>(fling_id))
        .unwrap_or(0.0);
    if velocity == 0.0 {
        return;
    }
    // 手指又按下了（不管按在哪）：立刻停。
    if ui.input(|i| i.pointer.any_down()) {
        store(0.0);
        return;
    }
    let kinetic = ui.style().spacing.scroll.kinetic;
    let Some((delta, decayed)) = coast_step(velocity, ui.input(|i| i.stable_dt), kinetic) else {
        store(0.0);
        return;
    };
    scroll(delta);
    store(decayed);
    ui.ctx().request_repaint();
}

/// 惯性滑行一步：返回这一帧该滚的位移与衰减后的速度；该停了返回 `None`。
///
/// 与 `egui` 的 `AxisPhysics::step` 滑行分支同一份公式：`v(t) = v₀·e^(-t/decay_time)`，
/// 一帧的位移取速度在这一帧上的积分 `∫v dt = decay_time·(v − v_new)`（与帧率无关，
/// 总计 `v₀ × decay_time`），剩下的距离不到 `stop_distance` 就收尾——指数衰减自己到不了零。
///
/// 符号跟 [`Ui::scroll_with_delta`] 一致：正 = 内容往下走、手指往下划。
fn coast_step(
    velocity: f32,
    dt: f32,
    kinetic: egui::style::KineticScrollStyle,
) -> Option<(f32, f32)> {
    if kinetic.decay_time <= 0.0 || velocity == 0.0 {
        return None;
    }
    if velocity.abs() * kinetic.decay_time < kinetic.stop_distance {
        return None;
    }
    // 掉帧时别一步跳出去太远（正常一帧十几毫秒）。
    let dt = dt.clamp(0.0, 0.1);
    let decayed = velocity * (-dt / kinetic.decay_time).exp();
    Some((kinetic.decay_time * (velocity - decayed), decayed))
}

/// 一张「横竖都能滚」的列表表格：外层负责滚动，表格只负责铺行列。
///
/// `TableBuilder` 自带的滚动区只有纵向：列宽超出视口时右边直接被裁掉，手势也拖不出
/// 横向滚动；而「外层管横向 + 内层管纵向」两个 `ScrollArea` 也不行——内层会把手指拖动
/// 整段吃掉。所以四张表统一成：外层一个两向 `ScrollArea` 负责滚动，表格自己
/// `drag_to_scroll(Never)`，列宽由 [`resizable_columns`] 铺（初始宽度按可用宽度算，
/// 用户可以拖分隔线改）。
///
/// `height` 是内容高度（表头 + 全部行）；`build` 拿到的是**内容可用宽度**——已经扣掉
/// 滚动条，按它算列宽才不会因为多算 8 点而凭空多出一条横向滚动条。
fn scrollable_table<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    height: f32,
    header_height: f32,
    build: impl FnOnce(&mut Ui) -> R,
) -> R {
    // 滚动区是 `auto_shrink([false, false])`，会吃满当前可用高度：`height` 只当内容高度
    // 用，它在下面还会继续要屏幕。要它「就占这么高」得先拿 [`fixed_height`] 框住。
    // 滚动条做成「浮动 + 细」：平时不占位、几乎看不见，拖动时才浮出来一点。
    // 注意必须**继承**当前 style 再改宽度：新建一份 `ScrollStyle::floating()`
    // 会把 `kinetic.rubber_band` 一并拉回默认的「开」，边界橡皮筋就又回来了。
    let mut scroll_style = ui.spacing().scroll;
    scroll_style.bar_width = TABLE_SCROLL_BAR;
    scroll_style.floating_width = 4.0;
    // `scope` 让样式改动只活在这个滚动区里，不污染同一页后面的控件。
    ui.scope(|ui| {
        ui.style_mut().spacing.scroll = scroll_style;
        egui::ScrollArea::both()
            .id_salt((salt, "scroll"))
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        let header_top = ui.cursor().top();
                        let value = build(ui);
                        paint_header_line(ui, header_top, header_height);
                        value
                    },
                )
                .inner
            })
            .inner
    })
    .inner
}

/// 把 `build` 框在一个固定高度的子 Ui 里，返回它的结果。
///
/// [`scrollable_table`] 里的滚动区是 `auto_shrink([false, false])`，会吃满当前可用高度——
/// 直接调它再往下叠控件，那一片就落到容器底边外面：详情底部面板的经由入口就这么掉出了
/// 窗口（鼠标点不到、手机也少了这个入口）。框一层后表格只占给定的这块高。
fn fixed_height<R>(ui: &mut Ui, height: f32, build: impl FnOnce(&mut Ui) -> R) -> R {
    let size = egui::vec2(ui.available_width(), height);
    ui.allocate_ui_with_layout(size, Layout::top_down(Align::Min), build)
        .inner
}

/// 算每列宽度与内容总宽。
///
/// 自然宽度之和小于可用宽度时，多出来的空间按 `grow` 分给文本列（站名、区段）；
/// 一个可长宽的列都没有时全给最后一列。放不下则保持自然宽度，交给外层横向滚动——
/// 时刻和站名宁可横着滑，也不挤成省略号。
fn column_widths<C>(specs: &[columns::Spec<C>], available: f32, spacing: f32) -> (Vec<f32>, f32) {
    let gaps = spacing * specs.len().saturating_sub(1) as f32;
    let natural: f32 = specs.iter().map(|spec| spec.width).sum::<f32>() + gaps;
    let mut widths: Vec<f32> = specs.iter().map(|spec| spec.width).collect();
    let slack = available - natural;
    if slack > 0.0 && !widths.is_empty() {
        let growers: u32 = specs.iter().map(|spec| u32::from(spec.grow)).sum();
        if growers == 0 {
            if let Some(last) = widths.last_mut() {
                *last += slack;
            }
        } else {
            for (width, spec) in widths.iter_mut().zip(specs) {
                if spec.grow > 0 {
                    *width += slack * f32::from(spec.grow) / growers as f32;
                }
            }
        }
    }
    let total = widths.iter().sum::<f32>() + gaps;
    (widths, total.max(available))
}

/// 按列宽铺列。宽度由 [`table_widths`] 统一管，拖动改的是那份宽度。
fn exact_columns<'a>(mut table: TableBuilder<'a>, widths: &[f32]) -> TableBuilder<'a> {
    for width in widths {
        table = table.column(Column::exact(*width));
    }
    table
}

/// 列集合：设置里挑过就按挑的来，否则按布局宽度自动挑（见 [`table_layout_width`]）。
///
/// 自然宽度里已经含了单元格的左右内边距（见 `columns::spec`），所以 [`cell_pad`]
/// 缩进的那份空白不会挤掉文字。
fn table_specs<C: Copy>(
    custom: Option<&[C]>,
    auto: impl FnOnce(f32) -> Vec<C>,
    spec: fn(C) -> columns::Spec<C>,
    width: f32,
) -> Vec<columns::Spec<C>> {
    let picked = match custom {
        Some(picked) => picked.to_vec(),
        None => auto(width),
    };
    picked.iter().map(|column| spec(*column)).collect()
}

/// 结果表的行参数：车次 / 车站 / 站站三张表的行状态是同一套，只有列与每格内容不同。
/// 站站 / 车站的排序键（chips 与底栏共用）。
///
/// 「票价」只在在线查询打开时出现；基础四个键固定在前，在线键追加在末尾，
/// 这样两套选项共用同一份数组，不会出现两处各改一半。
const OD_SORT_OPTIONS_ALL: [(SortKey, &str); 5] = [
    (SortKey::Depart, "出发"),
    (SortKey::Arrive, "到达"),
    (SortKey::Duration, "历时"),
    (SortKey::Km, "里程"),
    (SortKey::Fare, "票价"),
];
const STATION_SORT_OPTIONS: [(SortKey, &str); 3] = [
    (SortKey::Depart, "发车"),
    (SortKey::Arrive, "到达"),
    (SortKey::Km, "里程"),
];

/// 站站表「票价」chip 的说明：这里排的是 12306 实时价（一板查询覆盖全部行）。
const OD_FARE_SORT_TIP: &str = "按 12306 实时价排；缺价的行（没查到、站点缺电报码）固定排在最后";

/// 站站排序 chips：在线查询关着时不提供「票价」。
fn od_sort_options(online: bool) -> &'static [(SortKey, &'static str)] {
    if online {
        &OD_SORT_OPTIONS_ALL
    } else {
        &OD_SORT_OPTIONS_ALL[..4]
    }
}

/// 结果表可用的排序键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortKey {
    Depart,
    Arrive,
    Duration,
    Km,
    /// 站站在线实时票价；只有在线查询打开时可选。
    Fare,
}

/// 排序键 + 升/降序。
#[derive(Clone, Copy)]
pub(crate) struct SortState {
    pub(crate) key: SortKey,
    pub(crate) desc: bool,
}

impl Default for SortState {
    fn default() -> Self {
        Self {
            key: SortKey::Depart,
            desc: false,
        }
    }
}

/// 站站结果排序：开行 / 不开行两组各自排，组间顺序不变。
///
/// 票价排序只看在线实时价；缺价的行排在最后（升序 / 降序都一样），这样切换方向时
/// 不会让「没有价」的车次在表头跳来跳去。
fn sort_od(
    rows: &mut [&OdResult],
    sort: SortState,
    mut fare_of: impl FnMut(&OdResult) -> Option<i64>,
) {
    rows.sort_by_cached_key(|hit| {
        let fare = (sort.key == SortKey::Fare).then(|| fare_of(hit)).flatten();
        od_sort_key(hit, sort, fare)
    });
}

/// 站站两个分组一起排：开行 / 不开行各自排，组间顺序不变。
fn sort_od_groups(
    running: &mut [&OdResult],
    not_running: &mut [&OdResult],
    sort: SortState,
    online: &OnlineQueries,
    date: Date,
) {
    sort_od(running, sort, |hit| online_lowest_fare(online, date, hit));
    sort_od(not_running, sort, |hit| {
        online_lowest_fare(online, date, hit)
    });
}

/// 单行的排序键：`(没有在线价, 方向修正后的值)`。
///
/// 第一个分量让缺价行稳稳排在最后；第二个分量在 `desc` 时取负。
fn od_sort_key(hit: &OdResult, sort: SortState, fare: Option<i64>) -> (bool, i64) {
    let (missing, value) = match sort.key {
        SortKey::Fare => match fare {
            Some(price) => (false, price),
            None => (true, 0),
        },
        // 站站页按「离站日」对齐（`OdResult::minutes_on_departure_date`）：
        // 累计分钟是始发日锚点，直接比会把跨天车排到当晚 23:00 后面。
        SortKey::Depart => (false, hit.minutes_on_departure_date().0),
        SortKey::Arrive => (false, hit.minutes_on_departure_date().1),
        // 历时、里程与始发日无关，直接用累计值相减。
        SortKey::Duration => (false, hit.duration_min()),
        SortKey::Km => (false, hit.km()),
    };
    (missing, if sort.desc { -value } else { value })
}

/// 站站结果行是否符合「出发 / 到达」车站筛选（两侧未选时都通过）。
fn od_station_filter_matches(hit: &OdResult, from: Option<&str>, to: Option<&str>) -> bool {
    from.is_none_or(|name| hit.from_station == name) && to.is_none_or(|name| hit.to_station == name)
}

/// 结果行的车次号：优先「出发站的车次」，为空时退回全程车次。
pub(crate) fn od_display_code(hit: &OdResult) -> &str {
    if hit.display_train.is_empty() {
        &hit.code
    } else {
        &hit.display_train
    }
}

/// 本地车次是否就是 12306 返回的这个车次号（兼容 `Z132/Z133` 这种方向写法与 `B` 后缀）。
///
/// 本地数据会给部分车次加 `B` 后缀（`G532B`、`C5225/C5228B`），12306 用
/// 基础号（`G532` / `C5228`）；口径在 `lltnet::code_matches`，这里只是逐个候选试一遍。
fn od_matches_code(hit: &OdResult, online_code: &str) -> bool {
    lltnet::code_matches(&hit.display_train, online_code)
        || lltnet::code_matches(&hit.code, online_code)
}

/// 在线行是否落在查询的同城组内。
///
/// 余票板按城市返回，行里的 `from_station_name` / `to_station_name` 才是这趟车
/// 实际的上 / 下车站；不能拿查询时输入的站对去套。
fn online_row_in_groups(ticket: &OnlineTicket, from_group: &[String], to_group: &[String]) -> bool {
    let from = ticket.from_station_name.trim();
    let to = ticket.to_station_name.trim();
    !from.is_empty()
        && !to.is_empty()
        && from_group.iter().any(|name| name == from)
        && to_group.iter().any(|name| name == to)
}

/// 把 12306 的一趟车补成站站结果行。
///
/// 上下车站取余票行的 `from_station_name` / `to_station_name`（这趟车实际的
/// 上下车站），不能用查询时输入的站对：12306 按城市返回，同一板里既有
/// 北京南→上海虹桥，也有北京→上海、北京丰台→上海松江。
/// 在线结果只有查询区间的发到站 / 时刻 / 历时，没有全程里程、站序和本地
/// `train_index`；这些字段用 0 / `-1` 占位，点击时用行自己的车次号开在线详情
/// （见 [`od_pick`]）。
fn online_od_result(ticket: &OnlineTicket, date: Date) -> Option<OdResult> {
    let code = ticket.code.trim();
    let from = ticket.from_station_name.trim();
    let to = ticket.to_station_name.trim();
    if code.is_empty() || from.is_empty() || to.is_empty() {
        return None;
    }
    let depart = ticket.start_time.trim().to_owned();
    let arrive = ticket.arrive_time.trim().to_owned();
    // 分钟与跨天口径都在 `lltnet`（`OnlineTicket`）里，这里只做字段搬运。
    let depart_min = ticket.depart_minutes().unwrap_or(0);
    let arrive_min = depart_min + ticket.duration_minutes().unwrap_or(0);
    // 在线结果已经是按查询日期筛过的；跨天车也按查询日算开行，不能拿
    // `start_train_date`（可能是前一天）去和查询日比。
    let travel_date = ymd(date);
    let first = if ticket.start_station_name.is_empty() {
        from.to_owned()
    } else {
        ticket.start_station_name.clone()
    };
    let last = if ticket.end_station_name.is_empty() {
        to.to_owned()
    } else {
        ticket.end_station_name.clone()
    };
    Some(OdResult {
        train_index: ONLINE_TRAIN_INDEX,
        code: code.to_owned(),
        display_train: code.to_owned(),
        kind: "在线".to_owned(),
        first,
        last,
        depart,
        depart_min,
        from_km: 0,
        arrive,
        arrive_min,
        to_km: 0,
        from_station: from.to_owned(),
        from_station_index: -1,
        to_station: to.to_owned(),
        to_station_index: -1,
        date_from: travel_date,
        date_to: travel_date,
        rule_index: None,
        seat_mask: 0xFFFF,
        // 12306 的板子已经按查询日期筛过：板上有的就是开行。
        state: lltdb::date::RunState::Running,
    })
}

/// 站站结果表点中（或键盘选中）一行之后该开哪一趟。
enum OdPick {
    /// 本地车次：拿 `train_index` 开本地详情。
    Local(i64),
    /// 在线补录行：本地库没这趟车，只能拿车次号去开在线详情。
    Online(String),
}

/// 结果表回执（车次下标）+ 光标行 → 用户点的是哪一趟。
///
/// 在线补录行的下标全是 `ONLINE_TRAIN_INDEX`（`-1`），光看下标分不出是哪趟车，
/// 只能回到光标所在行取车次号：`result_table` 点行和方向键都会把光标落到那一行。
fn od_pick(clicked: Option<i64>, cursor_row: Option<usize>, rows: &[&OdResult]) -> Option<OdPick> {
    let clicked = clicked?;
    if clicked != ONLINE_TRAIN_INDEX {
        return Some(OdPick::Local(clicked));
    }
    let hit = rows.get(cursor_row?)?;
    // 光标没落在补录行上（理论上不会）就当没点，别去问一趟不相干的车。
    (hit.train_index == ONLINE_TRAIN_INDEX).then(|| OdPick::Online(od_display_code(hit).to_owned()))
}

/// 结果行的席别掩码，和票价列 / 余票列共用同一套口径。
fn od_seat_mask(hit: &OdResult) -> SeatMask {
    SeatMask::for_train(od_display_code(hit), hit.seat_mask)
}

/// 在线结果里的最低价（有票席别里最便宜的；与票价 / 余票列同一套口径）。
fn online_lowest_fare(online: &OnlineQueries, date: Date, hit: &OdResult) -> Option<i64> {
    let row = online.row(date, hit)?;
    online_offer(row, od_seat_mask(hit)).and_then(|offer| offer.price)
}

/// 车站结果排序：到达 / 发车 / 里程。
///
/// 车站页的查询日期是**到站日期**（开行判定按 `origin_ymd(date, stop.day)`），
/// 所以到达取钟点、发车再加跨零点的天数：23:57 到、00:08 发的停站，发车其实
/// 已经是第二天，不能与当天早上 06:00 的发车并列按钟点比。
fn sort_station(rows: &mut [&StationStop], sort: SortState) {
    rows.sort_by_key(|stop| {
        // 车站页按「到站日」对齐（`StationStop::minutes_on_arrival_date`），
        // 锚点算术在 lltdb，这里只挑用哪一头。
        let (arrive, depart) = stop.minutes_on_arrival_date();
        let value = match sort.key {
            SortKey::Arrive => arrive,
            SortKey::Depart | SortKey::Duration | SortKey::Fare => depart,
            SortKey::Km => stop.km,
        };
        if sort.desc { -value } else { value }
    });
}

/// 现在是一天里的第几分钟（本地时区）。
///
/// 路线视图的「出发晚于」默认值用它：只有「今天」才按时钟卡，别的日期整天都算。
pub(crate) fn now_minute() -> i64 {
    clock::minute_of_day()
}

/// 排序 chips：点当前键切换升降序，点别的键切过去（升序）。
pub(crate) fn sort_chips(
    ui: &mut Ui,
    state: &mut SortState,
    options: &[(SortKey, &str)],
    tips: &[(SortKey, &str)],
) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = theme::chip_height();
        ui.spacing_mut().button_padding = theme::chip_padding();
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.horizontal_wrapped(|ui| {
            ui.label(meta("排序").weak());
            for (key, label) in options {
                let active = state.key == *key;
                let text = if active {
                    format!("{label} {}", if state.desc { "↓" } else { "↑" })
                } else {
                    (*label).to_owned()
                };
                let response = ui.add(egui::Button::selectable(
                    active,
                    RichText::new(text).size(theme::FONT_META),
                ));
                if response.clicked() {
                    if active {
                        state.desc = !state.desc;
                    } else {
                        state.key = *key;
                        state.desc = false;
                    }
                    changed = true;
                }
                let tip = tips
                    .iter()
                    .find(|(tip_key, _)| tip_key == key)
                    .map(|(_, text)| *text);
                match (active, tip) {
                    (true, Some(tip)) => {
                        response.on_hover_text(format!("{tip}\n再点一次切换升序 / 降序"));
                    }
                    (true, None) => {
                        response.on_hover_text("再点一次切换升序 / 降序");
                    }
                    (false, Some(tip)) => {
                        response.on_hover_text(tip);
                    }
                    (false, None) => {}
                }
            }
        });
    });
    changed
}

/// Esc 一次只关最上面的一层。
enum EscapeTarget {
    FilterSheet,
    Columns,
    ViaPage,
    ViaSide,
    Detail,
}

/// 结果表的键盘光标。
#[derive(Default)]
struct TableCursor {
    /// 指向结果表里的**第几行**（不是车次下标）：同一趟车可能因为同城 / 多站
    /// 在站站结果里出现多次，用 train_index 当光标会在重复行之间来回跳。
    row: Option<usize>,
    /// 是否已经用方向键 / 点行「接管」了键盘：接管之后 `Enter` 才打开详情。
    /// 搜索框里按 Enter 只到失焦（或跳到下一个输入框），不会顺手打开第一条。
    /// 方向键本身就会切详情，所以这里只影响 `Enter`。
    armed: bool,
    /// 下一次渲染把光标行滚到可视区（排序后保持选中行可见）。
    reveal: bool,
}

impl TableCursor {
    /// 新结果默认落在第一行（没有结果时为空）。
    fn at(count: usize) -> Self {
        Self {
            row: (count > 0).then_some(0),
            armed: false,
            reveal: false,
        }
    }
}

struct ResultRows<'a> {
    /// 数据行数。
    count: usize,
    /// 「当日开行」的行数：它之后的行算不开行（上面加一条横线）。
    running: usize,
    /// 第 `index` 行对应的车次下标：打开详情时交给调用方。
    id: &'a dyn Fn(usize) -> i64,
}

/// 一张结果表：列宽（含拖动 / 记忆）、表头换序与分隔线、行高与点击。
///
/// 三张结果表本来各抄了一遍这段骨架，差别只在「列集合」和「每格画什么」——
/// 这里只留一份：`cell` 画一格，返回被点中的车次下标。
///
/// 「当日不开行」的行整行画成灰字（状态列默认不显示，颜色就是两组的区分）。
///
/// 自适应列宽按 [`table_layout_width`]（不含右侧临时面板）算：打开、关闭详情时
/// 表格只会多出横向滚动，列与列宽都不动。
#[allow(clippy::too_many_arguments)]
fn result_table<C: Copy>(
    ui: &mut Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    key: fn(C) -> &'static str,
    resizable: fn(C) -> bool,
    rows: ResultRows<'_>,
    cursor: &mut TableCursor,
    through_modal: bool,
    mut cell: impl FnMut(&mut Ui, C, usize),
) -> Option<i64> {
    let layout = table_layout_width(ui);
    let spacing = theme::CELL_GAP_X;
    let dim_color = theme::meta_color(ui);
    let pitch = theme::list_row_height() + theme::table_row_gap();
    let height = theme::list_header_total() + rows.count as f32 * pitch + theme::GAP_S;
    // 键盘光标：上下 / Home / End / PageUp / PageDown 先算好，滚动到它，
    // `Enter` 当成点行（打开详情）。被文本输入、弹窗或模态吃掉时不抢键。
    // 结果变少（筛选 / 日期）时把光标夹回最后一行。
    if cursor.row.is_some_and(|row| row >= rows.count) {
        cursor.row = rows.count.checked_sub(1);
    }
    let page = ((ui.available_height() / pitch).floor() as isize).max(1) - 1;
    let intent = table_keys(
        ui,
        rows.count,
        cursor.row,
        cursor.armed,
        page.max(1),
        through_modal,
    );
    let mut scroll_to = cursor.reveal.then_some(cursor.row).flatten();
    cursor.reveal = false;
    let mut opened = None;
    if let Some(intent) = intent {
        if intent.moved {
            scroll_to = Some(intent.index);
        }
        cursor.row = Some(intent.index);
        cursor.armed = true;
        // 方向键 / Home / End / 翻页都直接切到这一趟（不按 Enter）：
        // 和点行一样交给调用方 `select_train`，已打开的经由窗口保持不动。
        opened = Some((rows.id)(intent.index));
    }
    let mut clicked = None;
    let mut clicked_index = None;
    scrollable_table(ui, salt, height, theme::list_header_total(), |ui| {
        let (computed, _) = column_widths(specs, layout, spacing);
        let mut widths = table_widths(ui, salt, specs, computed, key, column_viewport_of(layout));
        apply_resize_drag(ui, salt, specs, &mut widths, resizable);
        let active = table_active_column(ui, salt);
        // 表格自己不再套滚动区（外面 `scrollable_table` 已经是一层），
        // 所以把目标行折算成 rect 交给外层滚动区，`scroll_to_row` 在这里不起作用。
        if let Some(index) = scroll_to {
            let top = ui.cursor().top() + theme::list_header_total();
            let rect = egui::Rect::from_min_size(
                egui::pos2(ui.max_rect().left(), top + index as f32 * pitch),
                egui::vec2(1.0, pitch),
            );
            // 已经看得到的行不要为了「居中」再滚一下：排序/方向键时列表少动一次，
            // 也避免滚动动画把行从鼠标底下扫过去。
            if !ui.clip_rect().contains_rect(rect) {
                ui.scroll_to_rect(rect, Some(egui::Align::Center));
            }
        }
        let table = exact_columns(
            TableBuilder::new(ui)
                .id_salt(salt)
                .striped(true)
                // 行只要点击、不要键盘焦点：焦点会被 Tab 逐个停住，且和「光标」两套高亮打架；
                // 键盘上下键统一走 `table_keys`，`Enter` 也由它转成点行。
                .sense(Sense::CLICK)
                .drag_to_scroll(egui::scroll_area::DragScroll::Never)
                .auto_shrink([false, false])
                .cell_layout(cell_layout()),
            &widths,
        );
        // 单元格右边界直接取自表头实际画出来的位置：滚动、内边距都由它兜底，
        // 不用自己拿宽度累加（累加对不上只会在滚动时偏几十点）。
        let mut edges: Vec<f32> = Vec::with_capacity(specs.len());
        let mut cells: Vec<egui::Rect> = Vec::with_capacity(specs.len());
        let mut first_row: Option<egui::Rect> = None;
        table
            .header(theme::list_header_height(), |mut header| {
                for (index, spec) in specs.iter().enumerate() {
                    header.col(|ui| {
                        edges.push(ui.max_rect().right());
                        cells.push(ui.max_rect());
                        cell_pad(ui, |ui| column_head(ui, spec, active == Some(index)));
                    });
                }
            })
            .body(|body| {
                body.rows(theme::list_row_height(), rows.count, |mut row| {
                    let index = row.index();
                    let id = (rows.id)(index);
                    // 只高亮光标所在的那一行：同一趟车的重复行不会一起被选中。
                    row.set_selected(cursor.row == Some(index));
                    if rows.running > 0 && index == rows.running {
                        row.set_overline(true);
                    }
                    for spec in specs {
                        row.col(|ui| {
                            cell_pad(ui, |ui| {
                                if index >= rows.running {
                                    // 不开行的行统一灰字：状态列只是可选信息，颜色才是分界。
                                    ui.visuals_mut().override_text_color = Some(dim_color);
                                }
                                cell(ui, spec.column, index);
                            });
                        });
                    }
                    // 记第一个画出来的行（滚动后不一定是第 1 行）给分隔线做基准：
                    // 只写 `index == 0` 的话，滚下去就没有可拖的分隔线了。
                    if first_row.is_none() {
                        first_row = Some(row.response().rect);
                    }
                    if row.response().clicked() {
                        clicked = Some(id);
                        clicked_index = Some(index);
                    }
                });
            });
        table_header_drag(ui, salt, specs, &cells, key, resizable);
        table_resize_handles(
            ui,
            salt,
            specs,
            &mut widths,
            TableGeometry {
                edges: &edges,
                first_row,
                header_height: theme::list_header_total(),
            },
            resizable,
        );
    });
    if let Some(id) = clicked {
        cursor.row = clicked_index;
        cursor.armed = true;
        opened = opened.or(Some(id));
    }
    opened
}

/// 键盘把光标移到哪一行：`delta` 是上下 / 翻页的偏移，`jump` 是 Home / End。
///
/// 单独拎出来便于测试：没有光标时向下从第一行开始、向上从最后一行开始；
/// 越界一律夹到 `0..count`。
fn keyboard_index(
    count: usize,
    current: Option<usize>,
    delta: isize,
    jump: Option<usize>,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    if let Some(index) = jump {
        return Some(index.min(count - 1));
    }
    let base = current.map_or(if delta >= 0 { -1 } else { count as isize }, |index| {
        index as isize
    });
    Some((base + delta).clamp(0, count as isize - 1) as usize)
}

struct TableKey {
    index: usize,
    moved: bool,
}

/// 读一次键盘：返回要移动到的行与是否要打开它。
///
/// 只在没有文本输入、没有弹窗 / 模态时接管，避免和搜索框、日期选择、列设置抢键。
fn table_keys(
    ui: &Ui,
    count: usize,
    cursor: Option<usize>,
    armed: bool,
    page: isize,
    through_modal: bool,
) -> Option<TableKey> {
    if count == 0 {
        return None;
    }
    let ctx = ui.ctx();
    // 经由这类「详情自己的窗口」打开时仍然允许切车次（内容跟着换）；
    // 列设置、日期弹窗等其它模态照旧挡住方向键。
    if ctx.any_popup_open()
        || (!through_modal && ctx.memory(|memory| memory.top_modal_layer().is_some()))
    {
        return None;
    }
    let current = cursor.filter(|row| *row < count);

    // 单行搜索框里按 ↑↓：把键盘直接交给结果表（←/→/Home/End 仍归输入框）。
    // 桌面常见操作——查完直接上下挑车次，不用先 Tab 或点一下表格。
    if ctx.text_edit_focused() {
        let mut delta = 0;
        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                delta += 1;
            }
            if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                delta -= 1;
            }
        });
        if delta == 0 {
            return None;
        }
        ctx.memory_mut(|memory| memory.stop_text_input());
        let index = keyboard_index(count, current, delta, None)?;
        return Some(TableKey { index, moved: true });
    }

    let mut delta = 0;
    let mut jump = None;
    let mut enter = false;
    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
            delta += 1;
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
            delta -= 1;
        }
        if input.consume_key(Modifiers::NONE, Key::PageDown) {
            delta += page;
        }
        if input.consume_key(Modifiers::NONE, Key::PageUp) {
            delta -= page;
        }
        if input.consume_key(Modifiers::NONE, Key::Home) {
            jump = Some(0);
        }
        if input.consume_key(Modifiers::NONE, Key::End) {
            jump = Some(count - 1);
        }
        // 方向键已经会切详情；Enter 只当成「再选一次当前行」，顺手吃掉，
        // 免得被别的按钮捡走。空表 / 没接管过键盘时不碰。
        if armed && current.is_some() && input.consume_key(Modifiers::NONE, Key::Enter) {
            enter = true;
        }
    });
    if delta == 0 && jump.is_none() && !enter {
        return None;
    }
    // 用方向键接管之后，把键盘焦点从按钮 / 链接上收回来：
    // 否则下一帧的 Enter 会先被那个按钮吃掉（比如 Tab 到「清空」后按 Enter 会清掉查询）。
    if let Some(focused) = ctx.memory(|memory| memory.focused()) {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    let index = keyboard_index(count, current, delta, jump)?;
    Some(TableKey {
        index,
        moved: current != Some(index),
    })
}

/// 有「列宽记忆」的四张表：配置里按 od / train / station / stops 分开存，
/// 界面状态里按绘制用的 `salt` 分开存，两边靠这张表对应。
#[derive(Debug, Clone, Copy)]
enum WidthTable {
    Od,
    Train,
    Station,
    Stops,
}

impl WidthTable {
    const ALL: [Self; 4] = [Self::Od, Self::Train, Self::Station, Self::Stops];

    /// 绘制这些表时用的 `salt`（与 `table_widths` 的入参一致）。
    fn salt(self) -> &'static str {
        match self {
            Self::Od => "od_results",
            Self::Train => "train_results",
            Self::Station => "station_board",
            Self::Stops => "train_stops",
        }
    }

    fn get(self, widths: &config::ColumnWidths) -> Option<&config::ColumnWidth> {
        match self {
            Self::Od => widths.od.as_ref(),
            Self::Train => widths.train.as_ref(),
            Self::Station => widths.station.as_ref(),
            Self::Stops => widths.stops.as_ref(),
        }
    }

    fn set(self, widths: &mut config::ColumnWidths, value: Option<config::ColumnWidth>) {
        match self {
            Self::Od => widths.od = value,
            Self::Train => widths.train = value,
            Self::Station => widths.station = value,
            Self::Stops => widths.stops = value,
        }
    }
}

/// 启动时窗口还在收敛（`fit_window` 异步改尺寸）最多允许几帧不匹配。
///
/// 配置里的 `viewport` 是上一次**最终**窗口宽度量的，而启动首帧可能还是建议尺寸；
/// 先按保存宽度画，等窗口收敛到保存宽度；宽限用完仍对不上（用户真的换了窗口尺寸）
/// 才按新宽度重排。
const SEED_SETTLE_DRAWS: u8 = 6;

/// 把配置里记住的列宽塞回界面状态，并记下「是按哪套布局量的」。
fn seed_column_widths(ctx: &egui::Context, widths: &config::ColumnWidths) {
    for table in WidthTable::ALL {
        let Some(saved) = table.get(widths) else {
            continue;
        };
        if saved.widths.is_empty() {
            continue;
        }
        let values: Vec<f32> = saved.widths.iter().map(|width| f32::from(*width)).collect();
        let viewport = saved.viewport;
        let salt = table.salt();
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::unique((salt, "widths")), values);
            data.insert_temp(egui::Id::unique((salt, "widths_seeded")), viewport);
            data.insert_temp(
                egui::Id::unique((salt, "widths_seed_grace")),
                SEED_SETTLE_DRAWS,
            );
        });
    }
}

/// 每张表的列宽。
///
/// 首次、可视宽度变化、列集合变化时按内容重算；其余时候保留用户拖出来的宽度
/// （存在 egui 界面状态里，按 `salt` 区分；也会写进配置，下次启动照旧）。
/// `computed` 是这一帧算出的自适应宽度；`viewport` 是这帧按哪份宽度量的
/// （结果表用 [`table_layout_width`]，见那里的说明）。
fn table_widths<C: Copy>(
    ui: &Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    computed: Vec<f32>,
    key: fn(C) -> &'static str,
    viewport: i32,
) -> Vec<f32> {
    let id = egui::Id::unique((salt, "widths"));
    let keys_id = egui::Id::unique((salt, "widths_keys"));
    let seeded_id = egui::Id::unique((salt, "widths_seeded"));
    let grace_id = egui::Id::unique((salt, "widths_seed_grace"));
    let keys: Vec<&'static str> = specs.iter().map(|spec| key(spec.column)).collect();
    let previous: Option<Vec<&'static str>> = ui.data(|data| data.get_temp(keys_id));
    ui.data_mut(|data| data.insert_temp(keys_id, keys.clone()));
    // 启动时从配置恢复的那一份：窗口尺寸对得上就认领；首帧窗口还没来得及被
    // `fit_window` 收敛时，宽限几个绘制帧先照保存宽度画，别把用户拖好的宽度洗掉。
    let (saved_viewport, widths_ok) = ui.data(|data| {
        (
            data.get_temp::<i32>(seeded_id),
            data.get_temp::<Vec<f32>>(id)
                .is_some_and(|widths| widths.len() == specs.len()),
        )
    });
    let mut seeded = false;
    let mut drop_seed = true;
    if let Some(saved_viewport) = saved_viewport {
        if (saved_viewport - viewport).abs() <= VIEWPORT_SLACK {
            seeded = widths_ok;
        } else {
            let grace = ui
                .data(|data| data.get_temp::<u8>(grace_id))
                .unwrap_or(SEED_SETTLE_DRAWS);
            if grace > 0 {
                // 窗口还在收敛：当前临时宽度可能连自动列集合都与保存时不同
                // （阀值边缘多/少一列），这一帧用 computed 画，但保存的宽度先留着，
                // 等窗口收敛到保存宽度再认领。
                seeded = widths_ok;
                drop_seed = false;
                ui.data_mut(|data| data.insert_temp(grace_id, grace - 1));
            }
        }
    }
    if drop_seed {
        ui.data_mut(|data| {
            data.remove::<i32>(seeded_id);
            data.remove::<u8>(grace_id);
            if saved_viewport.is_some() && !seeded {
                // 真的换了窗口尺寸（或列数已变）：旧布局量出来的宽度作废重算。
                data.remove::<Vec<f32>>(id);
            }
        });
    }
    let keep_saved_widths = !drop_seed;
    let changed = column_layout_changed(ui, salt, viewport);
    let stored: Option<Vec<f32>> = ui.data(|data| data.get_temp(id));
    let stored = stored.filter(|widths| widths.len() == specs.len());
    let stored = stored.and_then(|widths| {
        // 启动时从配置恢复的那份已经按保存时的列集合/顺序量好，不再拿首帧临时的
        // 不同列集合去重排它。
        if seeded {
            return Some(widths);
        }
        // 列序变了但列还是那几列（表头拖动、设置页拖清单）：宽度跟着自己那一列走，
        // 不能整份丢掉——用户刚调好的宽度不能因为换个位置就回到默认。
        // 真换了列（取消一个又勾上一个）就对不上号了，交给下面重算。
        if let Some(previous) = previous.filter(|previous| *previous != keys) {
            let same_set =
                previous.len() == keys.len() && keys.iter().all(|key| previous.contains(key));
            if !same_set {
                return None;
            }
            let moved: Vec<f32> = keys
                .iter()
                .map(|key| {
                    let index = previous.iter().position(|old| old == key).unwrap_or(0);
                    widths.get(index).copied().unwrap_or_default()
                })
                .collect();
            ui.data_mut(|data| data.insert_temp(id, moved.clone()));
            return Some(moved);
        }
        Some(widths)
    });
    match stored {
        Some(widths) if !changed || seeded => widths,
        _ => {
            // 宽限期内当前临时列集合与保存宽度对不上：只这一帧用 computed，
            // 不要盖掉留着等窗口收敛的保存宽度。
            if !keep_saved_widths {
                ui.data_mut(|data| data.insert_temp(id, computed.clone()));
            }
            computed
        }
    }
}

/// 指针按下到现在多久（秒）。调宽与表头换序共用一份计时。
///
/// egui 没有公开 `press_start_time()`，自己按 `salt` 记一笔。
fn pointer_held(ui: &Ui, salt: &str) -> f64 {
    let press_id = egui::Id::unique((salt, "resize_press_at"));
    let now = ui.input(|input| input.time);
    if ui.input(|input| input.pointer.any_pressed()) {
        ui.data_mut(|data| data.insert_temp(press_id, now));
    } else if !ui.input(|input| input.pointer.any_down()) {
        ui.data_mut(|data| data.remove::<f64>(press_id));
    }
    ui.data(|data| data.get_temp::<f64>(press_id))
        .map_or(0.0, |start| now - start)
}

/// 表头文字水平拖动换列序：指针越过相邻列的中线就把这两列换位。
///
/// 换序结果只写进界面状态（`("column_order", salt)`），由 `LltApp` 下一帧落回列设置——
/// 表格这边只认「这一帧的列序」，不直接改配置。触摸屏和调宽一样要先按住
/// [`RESIZE_LONG_PRESS`] 秒，否则从表头起手的横拖本来是滚动。
fn table_header_drag<C: Copy>(
    ui: &mut Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    cells: &[egui::Rect],
    key: fn(C) -> &'static str,
    movable: fn(C) -> bool,
) {
    let touch = theme::pointer() == theme::Pointer::Touch;
    let armed = !touch || pointer_held(ui, salt) >= RESIZE_LONG_PRESS;
    let drag_id = egui::Id::unique((salt, "head_drag"));
    // 存的是 `Option<usize>`，取出来也是 `Option<Option<usize>>`，要再摊平一次。
    let mut dragged: Option<usize> = ui.data(|data| data.get_temp(drag_id)).flatten();
    if !ui.input(|input| input.pointer.any_down()) {
        dragged = None;
    }
    for (index, spec) in specs.iter().enumerate() {
        if !movable(spec.column) {
            continue;
        }
        let Some(cell) = cells.get(index).copied() else {
            continue;
        };
        // id 用列名而不是下标：换完序这列会挪到别的格子，拖动不能断。
        let response = ui.interact(
            cell,
            ui.make_persistent_id((salt, "head", key(spec.column))),
            Sense::click_and_drag(),
        );
        if response.dragged() && armed {
            ui.set_cursor_icon(egui::CursorIcon::Grabbing);
            dragged = Some(index);
        } else if response.hovered() && armed {
            ui.set_cursor_icon(egui::CursorIcon::Grab);
        }
        // 桌面：右键表头直接调出这张表的列清单（触屏没有右键，用查询行那个「列设置」）。
        // 表和按钮不在同一处画，借 `ui.data` 传一下，下一帧由 `column_picker` 消费。
        if response.secondary_clicked() {
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::unique((salt, "open_request")), true);
            });
        }
    }
    let pointer = ui.input(|input| input.pointer.interact_pos());
    if let (Some(index), Some(pointer)) = (dragged, pointer) {
        // 只跟紧挨着的那一列换：越过它的中线才动手，原地小幅抖动不会误触发。
        let movable_at = |target: usize| specs.get(target).is_some_and(|spec| movable(spec.column));
        let mut target = None;
        if let Some(next) = cells.get(index + 1)
            && pointer.x > next.center().x
            && movable_at(index + 1)
        {
            target = Some(index + 1);
        }
        if target.is_none()
            && let Some(previous) = index.checked_sub(1)
            && pointer.x < cells[previous].center().x
            && movable_at(previous)
        {
            target = Some(previous);
        }
        if let Some(target) = target {
            let mut order: Vec<String> = specs
                .iter()
                .map(|spec| key(spec.column).to_owned())
                .collect();
            order.swap(index, target);
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::unique((salt, "column_order")), order);
            });
            dragged = Some(target);
        }
    }
    ui.data_mut(|data| data.insert_temp(drag_id, dragged));
}

/// 正在拖动的那一列（表头加粗、分隔线加粗用）。读的是上一帧记下的结果。
fn table_active_column(ui: &Ui, salt: &str) -> Option<usize> {
    let read = |key: &str| {
        ui.data(|data| data.get_temp::<Option<usize>>(egui::Id::unique((salt, key))))
            .flatten()
    };
    // 调宽、换序都算「正在动这一列」：表头加粗变强调色，分隔线也加粗——
    // 手指按住不放时得看得出在改哪一列。都是上一帧记下的结果（绘制在写入之前）。
    read("resize_active").or_else(|| read("head_drag"))
}

/// 拖列宽时，在**画表之前**把这一帧的指针位移落进列宽。
///
/// 拖动的判定本来在表画完之后（要表的实际几何），可那样列宽永远晚一帧生效：
/// 手指快速滑动时，分隔线（下一帧才挪过去）会明显跟不上手指。这里先按锚点算一遍，
/// 表就按新宽度画；`table_resize_handles` 里再算一次只是补上「松手那一帧」
/// （那时表已经按旧宽度画完了），同一个绝对公式，重复应用无副作用。
fn apply_resize_drag<C: Copy>(
    ui: &Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    widths: &mut [f32],
    resizable: fn(C) -> bool,
) {
    let anchor: Option<ResizeAnchor> = ui
        .data(|data| data.get_temp(egui::Id::unique((salt, "resize_anchor"))))
        .flatten();
    let Some(anchor) = anchor else {
        return;
    };
    let Some(spec) = specs
        .get(anchor.index)
        .filter(|spec| resizable(spec.column))
    else {
        return;
    };
    let touch = theme::pointer() == theme::Pointer::Touch;
    if touch && pointer_held(ui, salt) < RESIZE_LONG_PRESS {
        return;
    }
    let (pointer, down, released) = ui.input(|input| {
        (
            input.pointer.interact_pos(),
            input.pointer.any_down(),
            input.pointer.any_released(),
        )
    });
    let Some(pointer) = pointer else {
        return;
    };
    if !down && !released {
        return;
    }
    if let Some(width) = widths.get_mut(anchor.index) {
        let wanted = (anchor.width + (pointer.x - anchor.pointer_x)).max(spec.min);
        if (*width - wanted).abs() > 0.01 {
            *width = wanted;
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::unique((salt, "widths")), widths.to_vec());
            });
        }
    }
}

/// 拖列宽时的锚点：按下那一刻在哪一列、当时多宽、指针在哪。
#[derive(Debug, Clone, Copy)]
struct ResizeAnchor {
    index: usize,
    width: f32,
    pointer_x: f32,
}

/// 列分隔线的拖动调整。
///
/// 拖列宽要用到的表格几何：表头各列右边界、首行矩形、表头高度。
///
/// 打包成一个结构体只是为了让 `table_resize_handles` 的参数别太长（clippy 的
/// `too_many_arguments`），三者本来就是一整套、总是一起传。
struct TableGeometry<'a> {
    /// 表头里每一列右边界（含分隔线位置）。
    edges: &'a [f32],
    /// 第一个画出来的数据行的位置（滚动后不一定是第 1 行）；还没有行时是 `None`
    /// （那就无处可拖）。行高逐行不同也不影响：只拿它的上沿反推表头顶。
    first_row: Option<egui::Rect>,
    header_height: f32,
}

/// 触摸屏上只在**表头**那一条横带里认分隔线，而且要先按住约 [`RESIZE_LONG_PRESS`]
/// 秒才进入调整：手指从行上开始拖动是滚动，不能因为擦到列边就把列宽改了。
/// 鼠标没有长按限制，整根分隔线都能拖。
///
/// 拖动中的那一列表头加粗、分隔线加粗成强调色。
fn table_resize_handles<C: Copy>(
    ui: &mut Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    widths: &mut [f32],
    geometry: TableGeometry<'_>,
    resizable: fn(C) -> bool,
) {
    let Some(first_row) = geometry.first_row else {
        return;
    };
    let (edges, header_height) = (geometry.edges, geometry.header_height);
    let touch = theme::pointer() == theme::Pointer::Touch;
    let line_bottom = ui.min_rect().bottom();
    let spacing = theme::CELL_GAP_X;
    let grab = theme::resize_grab_radius();
    // 只有表头那一条横带能调宽：行上的拖动（哪怕贴着分隔线）全部留给外层
    // 滚动区，表格该横滚/竖滚照常。触摸时还要先按住约 0.4 秒。
    // 表头顶从第一行上沿反推——第一行的命中坐标是准的（点行是好的）。
    let top = first_row.top() - header_height;
    let band_bottom = first_row.top();

    let armed = !touch || pointer_held(ui, salt) >= RESIZE_LONG_PRESS;

    let idle = ui.visuals().widgets.noninteractive.bg_stroke;
    let hot = ui.visuals().widgets.active.bg_stroke;
    let widths_id = egui::Id::unique((salt, "widths"));
    let anchor_id = egui::Id::unique((salt, "resize_anchor"));
    // 按下那一刻记住「哪一列、多宽、指针在哪」，之后按**绝对位移**算宽度：
    // 只累加 `pointer.delta()` 有两个毛病——触摸屏上按住的那 0.4 秒里移动的部分
    // 会被整段丢掉（列宽比手指走过的距离少一截），松手那一帧的位移也来不及算。
    let pointer = ui.input(|input| input.pointer.interact_pos());
    let mut anchor: Option<ResizeAnchor> = ui.data(|data| data.get_temp(anchor_id)).flatten();
    let mut active = None;
    for (index, spec) in specs.iter().enumerate() {
        let center = edges.get(index).copied().unwrap_or_default() + spacing * 0.5;
        if !resizable(spec.column) {
            continue;
        }
        let rect = egui::Rect::from_min_max(
            egui::pos2(center - grab, top),
            egui::pos2(center + grab, band_bottom),
        );
        let response = ui.interact(
            rect,
            ui.make_persistent_id((salt, "resize", index)),
            Sense::click_and_drag(),
        );
        if response.hovered() {
            ui.set_cursor_icon(egui::CursorIcon::ResizeColumn);
        }
        if response.is_pointer_button_down_on() && anchor.is_none() {
            anchor = Some(ResizeAnchor {
                index,
                width: widths[index],
                pointer_x: pointer.map_or(0.0, |pointer| pointer.x),
            });
        }
        // 松手那一帧也算：`dragged()` 已经为假，但最后一段位移还没落进宽度里。
        let dragging = (response.dragged() || response.drag_stopped())
            && armed
            && anchor.is_some_and(|anchor| anchor.index == index);
        if dragging {
            active = Some(index);
            let anchor = anchor.expect("dragging 蕴含 anchor");
            if let Some(pointer) = pointer {
                // 松手那一帧也补一次：那时表已经按旧宽度画完了，这条记录留给下一帧。
                widths[index] = (anchor.width + (pointer.x - anchor.pointer_x)).max(spec.min);
                ui.data_mut(|data| data.insert_temp(widths_id, widths.to_vec()));
            }
        }
        if response.is_pointer_button_down_on() && armed {
            active = Some(index);
        }
        if response.double_clicked() {
            ui.data_mut(|data| data.remove::<Vec<f32>>(widths_id));
        }
        let stroke = if dragging {
            egui::Stroke::new(hot.width.max(2.0), theme::accent(ui))
        } else if response.hovered() || response.is_pointer_button_down_on() {
            hot
        } else {
            idle
        };
        // 平时分隔线只画在表头这一段（就是拖动的把手）；拖动中的那一列才恢复
        // 贯穿整个表格的强调色竖线，方便看清自己正在调哪一列的宽度。
        let line_end = if dragging { line_bottom } else { band_bottom };
        ui.painter().line_segment(
            [egui::pos2(center, top), egui::pos2(center, line_end)],
            stroke,
        );
    }
    if !ui.input(|input| input.pointer.any_down()) {
        anchor = None;
    }
    ui.data_mut(|data| data.insert_temp(anchor_id, anchor));
    ui.data_mut(|data| {
        data.insert_temp(egui::Id::unique((salt, "resize_active")), active);
    });
}

/// 表格的可视宽度。只在窗口 / 面板尺寸变化时变，滚动条、列宽拖动的变化不算。
fn column_viewport(ui: &Ui) -> i32 {
    column_viewport_of(ui.clip_rect().width())
}

/// 把一份宽度换成列宽记忆里用的整数口径（逻辑点 ×2，避免亚像素抖动）。
fn column_viewport_of(width: f32) -> i32 {
    (width * 2.0).round() as i32
}

/// 结果表的「布局宽度」：当前可用宽度加上右侧临时面板（详情栏 / 经由分栏）占掉的那段。
///
/// 打开、关闭详情时结果表只是多出横向滚动条；列集合与列宽都不该跟着重排——
/// 否则同一块地方三张表各变各的（站站表列多、常常本来就要横滚，看上去反而没变）。
/// `body` 铺完这两块分栏后把它们的宽度记下来，这里加回去。
fn table_layout_width(ui: &Ui) -> f32 {
    let side: f32 = ui
        .data(|data| data.get_temp(egui::Id::unique("side_panels_width")))
        .unwrap_or(0.0);
    ui.available_width() + side
}

fn set_side_panels_width(ui: &Ui, width: f32) {
    // 每帧都写：`body` 里先清零，铺完右侧分栏再加；不写会读到上一帧的旧值。
    let id = egui::Id::unique("side_panels_width");
    ui.data_mut(|data| {
        data.insert_temp(id, width);
    });
}

/// 可视宽度变了多少才算「换了布局」（逻辑点 ×2）。
///
/// 浮动滚动条出现/消失只会让可视宽度差 6 点左右，窗口或面板真的变了才会超出这个量；
/// 差得少的时候不该把用户拖好的列宽丢掉。
const VIEWPORT_SLACK: i32 = 32;

/// 列宽由 `TableBuilder` 按 `id_salt` 记着，窗口变宽变窄时不会自己重新分配；
/// 这里按「可视宽度」记一笔，变化超过 [`VIEWPORT_SLACK`] 就返回 `true`，
/// 让调用方 `reset()` 重新自适应。
///
/// 判据不用内容宽度：拖动列宽或出现滚动条都会改变内容宽度，那会把用户刚拖好的
/// 列宽又重置掉。
fn column_layout_changed(ui: &Ui, salt: &str, viewport: i32) -> bool {
    let id = egui::Id::unique(("table_viewport", salt));
    let changed = ui
        .data(|data| data.get_temp::<i32>(id))
        .is_none_or(|previous| (previous - viewport).abs() > VIEWPORT_SLACK);
    // 记最新的值（差得少也算更新），下次比较才不会一直拿旧值。
    ui.data_mut(|data| data.insert_temp(id, viewport));
    changed
}

/// 只查询「这一帧会不会重置列宽」，不写回。
///
/// 窄屏整页要先知道结果，再决定内容宽度：重置帧要用按视口算出的自然宽度，
/// 不然会把上一轮拖宽的表宽又带进新窗口。
fn column_layout_stale(ui: &Ui, salt: &str) -> bool {
    let id = egui::Id::unique(("table_viewport", salt));
    ui.data(|data| data.get_temp::<i32>(id))
        .is_none_or(|previous| (previous - column_viewport(ui)).abs() > VIEWPORT_SLACK)
}

/// 记下停站表实际铺开的宽度。
///
/// 窄屏整页只有一个两向滚动区，内容宽度由表宽决定；不跟着记的话，把列拖宽后
/// 表格右边会被页面裁掉。
fn remember_table_width(ui: &Ui, salt: &str, width: f32) {
    ui.data_mut(|data| data.insert_temp(egui::Id::unique(("table_width", salt)), width));
}

fn remembered_table_width(ui: &Ui, salt: &str) -> Option<f32> {
    ui.data(|data| data.get_temp::<f32>(egui::Id::unique(("table_width", salt))))
}

/// 表头格：`spec.right` 决定右对齐（数字列表头也跟着靠右）。
fn column_head<C>(ui: &mut Ui, spec: &columns::Spec<C>, hot: bool) {
    if hot {
        // 正在调宽的那一列：表头加粗 + 强调色，告诉手指改的是哪一列。
        let text = bold(spec.head)
            .size(theme::FONT_META)
            .color(theme::accent(ui));
        if spec.right {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(text);
            });
        } else {
            ui.label(text);
        }
    } else if spec.right {
        table_head_right(ui, spec.head);
    } else {
        table_head(ui, spec.head);
    }
}

/// 站站结果里一段行程的最低价（懒加载 + 缓存，算不出时缓存 `None`）。
fn od_fare(db: &Db, cache: &mut FareCache, hit: &OdResult) -> Option<Fare> {
    let key = (
        hit.train_index,
        hit.from_station_index,
        hit.to_station_index,
    );
    cache
        .entry(key)
        .or_insert_with(|| {
            db.fare(FareQuery {
                train_index: hit.train_index,
                from_station: hit.from_station_index,
                to_station: hit.to_station_index,
            })
            .ok()
            .flatten()
        })
        .clone()
}

/// 本地「最低价」：硬座 / 软座里便宜的，且这一趟真有那个席别。
///
/// 离线时的结果表「票价」列（`FareView::lowest`）就是这个口径，值后面要标 `(估)`：
/// 本地票价表是按里程分档的普速表，不等于 12306 真实价（尤其动车组）。路线卡片逐帧画、
/// 那一层不能查库，所以在查询时先算成数字缓存起来——两处必须用同一个函数，
/// 否则同一趟车会在表格和卡片上显示两个价。
fn lowest_local_fare(fare: Option<&Fare>, code: &str, seat_mask: i64) -> Option<i64> {
    FareView::from_parts(fare, None, None, SeatMask::for_train(code, seat_mask))
        .and_then(|view| view.lowest())
}

/// 一段的在线余票摘要：路线卡片用，与结果表「余票」列同一套口径。
pub(crate) fn leg_ticket_summary(
    row: Option<&OnlineRow>,
    code: &str,
    seat_mask: i64,
) -> TicketSummary {
    let mask = SeatMask::for_train(code, seat_mask);
    ticket_summary(row, mask)
}

/// 卡片徽标上的短文案：`二等 12` / `无票`；没数据时 `None`（卡片按状态写
/// 「查余票 / 查询中 / 12306 未返回」）。
pub(crate) fn ticket_badge(summary: &TicketSummary) -> Option<String> {
    match summary {
        TicketSummary::Available(seat, av) => {
            Some(format!("{} {}", seat.short_label(), ticket_text(*av)))
        }
        TicketSummary::SoldOut => Some("无票".to_owned()),
        TicketSummary::Unknown => None,
    }
}

/// 一段的在线最低价（角）：卡片明细用，与结果表票价列同一套口径。
pub(crate) fn online_lowest_price(row: &OnlineRow, code: &str, seat_mask: i64) -> Option<i64> {
    online_offer(row, SeatMask::for_train(code, seat_mask)).and_then(|offer| offer.price)
}

/// 一趟车的席别掩码（`xw.dat` 的 `seatMask`，即 App 里的 `i14`）。
#[derive(Clone, Copy)]
struct SeatMask {
    bits: u16,
    high_speed: bool,
}

impl SeatMask {
    fn for_train(code: &str, mask: i64) -> Self {
        Self {
            bits: mask as u16,
            // 2026-12-28 车次改革：高速 / 动车组为 X/G/T/K/D/C/S，普速只剩 Z/N/V。
            // K/T 旧时是普速，现在按动车组的席别位（32/16/64/8）过滤，否则票价列全丢。
            high_speed: matches!(
                code.chars().next(),
                Some('X' | 'G' | 'T' | 'K' | 'D' | 'C' | 'S')
            ),
        }
    }

    fn shows(self, slot: FareSlot) -> bool {
        let bit = match (self.high_speed, slot) {
            (true, FareSlot::Hard) => 32,
            (true, FareSlot::Soft) => 16,
            (true, FareSlot::HardSleeper) => 64,
            (true, FareSlot::SoftSleeper) => 8,
            (false, FareSlot::Hard) => 1,
            (false, FareSlot::Soft) => 2,
            (false, FareSlot::HardSleeper) => 4,
            (false, FareSlot::SoftSleeper) => 8,
        };
        self.bits & bit != 0
    }
}

/// 票价列的数据来源：在线优先，单行内不混用两种来源。
#[derive(Clone, Copy)]
enum FareView<'a> {
    Local(&'a Fare, SeatMask),
    /// `Option<i64>` 是「盘上旧价」的查到时间：数是真的，但不是这一轮查的。
    Online(&'a OnlineFare, SeatMask, Option<i64>),
}

impl<'a> FareView<'a> {
    fn from_parts(
        fare: Option<&'a Fare>,
        online: Option<&'a OnlineFare>,
        stale_at: Option<i64>,
        mask: SeatMask,
    ) -> Option<Self> {
        online
            .filter(|online| online.has_price())
            .map(|online| Self::Online(online, mask, stale_at))
            .or_else(|| fare.map(|fare| Self::Local(fare, mask)))
    }

    fn lowest(self) -> Option<i64> {
        self.hard().into_iter().chain(self.soft()).min()
    }

    fn hard(self) -> Option<i64> {
        let (value, mask) = match self {
            Self::Local(fare, mask) => (fare.hard, mask),
            Self::Online(online, mask, _) => (online.hard_price(), mask),
        };
        value.filter(|_| mask.shows(FareSlot::Hard))
    }

    fn soft(self) -> Option<i64> {
        let (value, mask) = match self {
            Self::Local(fare, mask) => (fare.soft, mask),
            Self::Online(online, mask, _) => (online.soft_price(), mask),
        };
        value.filter(|_| mask.shows(FareSlot::Soft))
    }

    fn hard_sleeper_text(self) -> Option<String> {
        let (values, mask) = match self {
            Self::Local(fare, mask) => (local_sleeper_values(&fare.hard_sleepers), mask),
            Self::Online(online, mask, _) => (online.hard_sleeper_price().map(yuan), mask),
        };
        values.filter(|_| mask.shows(FareSlot::HardSleeper))
    }

    fn soft_sleeper_text(self) -> Option<String> {
        let (values, mask) = match self {
            Self::Local(fare, mask) => (local_sleeper_values(&fare.soft_sleepers), mask),
            Self::Online(online, mask, _) => (online.soft_sleeper_price().map(yuan), mask),
        };
        values.filter(|_| mask.shows(FareSlot::SoftSleeper))
    }

    fn tip(self) -> String {
        match self {
            Self::Local(fare, mask) => local_fare_tip(fare, mask),
            // 旧价：价本身没问题，只是不是这一轮查的，得说清楚。
            Self::Online(online, mask, stale) => {
                let mut tip = online_fare_tip(online, mask);
                if let Some(at) = stale {
                    tip.push_str(&format!(
                        "
{} 查询的旧价格，正在刷新",
                        crate::fares::stale_label(at)
                    ));
                }
                tip
            }
        }
    }
}

/// 结果一行在线数据的「主推席别」：票价列与余票列共用同一份口径。
///
/// 有票的席别里取最便宜的（二等有票就推二等，二等无票才推到一等）；都没票时
/// 退回最便宜的那一档并显示「无票」——两列永远指同一个席别，不会出现
/// 「￥598 / 一等 12」这种对不上的组合。盘上旧缓存只有价、没有余票，
/// `availability` 自然是 `Unknown`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OnlineOffer {
    seat: SeatClass,
    price: Option<i64>,
    availability: TicketAvailability,
}

fn online_offer(row: &OnlineRow, mask: SeatMask) -> Option<OnlineOffer> {
    let fare = &row.fare;
    let slot_fare = |slot: FareSlot| match slot {
        FareSlot::Hard => fare.hard.as_ref(),
        FareSlot::Soft => fare.soft.as_ref(),
        FareSlot::HardSleeper => fare.hard_sleeper.as_ref(),
        FareSlot::SoftSleeper => fare.soft_sleeper.as_ref(),
    };
    let mut offers: Vec<OnlineOffer> = Vec::new();
    for slot in [
        FareSlot::Hard,
        FareSlot::Soft,
        FareSlot::HardSleeper,
        FareSlot::SoftSleeper,
    ] {
        if !mask.shows(slot) {
            continue;
        }
        let priced = slot_fare(slot);
        for seat in slot.seats() {
            // 旧缓存只把价存在 `OnlineFare` 里、`ticket.prices` 是空的，所以先看它。
            let price = priced
                .filter(|fare| fare.seat == *seat)
                .map(|fare| fare.price)
                .or_else(|| row.ticket.price_tenths(*seat));
            let availability = row.ticket.availability(*seat);
            if price.is_some() || availability != TicketAvailability::Unknown {
                offers.push(OnlineOffer {
                    seat: *seat,
                    price,
                    availability,
                });
            }
        }
    }
    let rank = |offer: &OnlineOffer| (offer.price.is_none(), offer.price.unwrap_or(i64::MAX));
    // 1) 有票的里最便宜的（同价按席别顺序）。
    if let Some(offer) = offers
        .iter()
        .filter(|offer| offer.availability.has_seat())
        .min_by_key(|offer| rank(offer))
    {
        return Some(*offer);
    }
    // 2) 都没票时取最便宜的一档，票价列仍有个参考价。
    if let Some(offer) = offers
        .iter()
        .filter(|offer| offer.price.is_some())
        .min_by_key(|offer| rank(offer))
    {
        return Some(*offer);
    }
    // 3) 连价都没有，只剩一个「无」可显示。
    offers
        .iter()
        .find(|offer| matches!(offer.availability, TicketAvailability::SoldOut))
        .copied()
}

/// 结果一行的在线状态：把「没开关 / 正在查 / 板子上没这趟 / 查询失败」分开，
/// 这样缺数据时格子能写清是 `…` 还是 `—`，悬停也说得准。
#[derive(Clone, Copy)]
struct OdOnline<'a> {
    enabled: bool,
    /// 这一行在结果表里是否属于「当日开行」组（灰着的行不显示在线票价 / 余票）。
    running: bool,
    row: Option<&'a OnlineRow>,
    stale_at: Option<i64>,
    pending: bool,
    /// 这个站对这一轮是否已经有 12306 的一板结果（有结果却没这趟车 = 没返回）。
    returned: bool,
}

impl OdOnline<'_> {
    fn off() -> Self {
        Self {
            enabled: false,
            running: true,
            row: None,
            stale_at: None,
            pending: false,
            returned: false,
        }
    }

    /// 在线开着、行上却还没有数据时：这一格写什么、悬停解释什么。
    /// 盘上旧价 / 新鲜结果都算有数据，返回 `None` 交给正常渲染。
    fn waiting(&self) -> Option<(&'static str, &'static str)> {
        if !self.enabled {
            return None;
        }
        if !self.running {
            return Some(("—", "当日不开行的车次不显示在线票价与余票"));
        }
        if self.row.is_some() {
            return None;
        }
        Some(if self.pending {
            ("…", "正在向 12306 查询这趟车的票价与余票…")
        } else if self.returned {
            ("—", "12306 没有返回这趟车的票价与余票")
        } else {
            ("—", "没查到 12306 实时数据，可点「重试」")
        })
    }
}

/// 右对齐的一格，带悬停；票价 / 余票数字与「有 / 无」都走这里。
fn right_value_cell(ui: &mut Ui, text: impl Into<String>, tip: Option<String>) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let response = ui.add(egui::Label::new(text.into()).truncate());
        if let Some(tip) = tip {
            response.on_hover_text(tip);
        }
    });
}

/// 「票价」摘要列：在线时是主推席别 + 实时价（盘上旧价标 `(旧)`），离线时是
/// 本地估算的最低价并标 `(估)`；与「余票」列共用同一个 [`OnlineOffer`]。
fn fare_cell(
    ui: &mut Ui,
    online: OdOnline<'_>,
    view: Option<FareView<'_>>,
    offer: Option<OnlineOffer>,
) {
    if let Some((text, tip)) = online.waiting() {
        right_value_cell(ui, text, Some(tip.to_owned()));
        return;
    }
    if online.enabled {
        let Some(offer) = offer else {
            right_value_cell(ui, "—", Some("12306 没有返回这趟车的票价".to_owned()));
            return;
        };
        let Some(price) = offer.price else {
            right_value_cell(ui, "—", Some("12306 没有返回这趟车的票价".to_owned()));
            return;
        };
        let mut text = format!("{} ￥{}", offer.seat.short_label(), yuan(price));
        if online.stale_at.is_some() {
            text.push_str("(旧)");
        }
        right_value_cell(ui, text, view.map(|view| view.tip()));
        return;
    }
    let Some(view) = view else {
        right_value_cell(ui, "—", Some("本地票价表里没有这段的票价".to_owned()));
        return;
    };
    let Some(lowest) = view.lowest() else {
        right_value_cell(ui, "—", Some("本地票价表里没有这段的票价".to_owned()));
        return;
    };
    let estimate = match view {
        FareView::Local(fare, _) if fare.is_official() => "",
        _ => "(估)",
    };
    right_value_cell(
        ui,
        format!("￥{}{estimate}", yuan(lowest)),
        Some(view.tip()),
    );
}

/// 明细票价列缺一格时的悬停：区分「本地没有」和「12306 没返回 / 旧缓存没有」。
fn missing_fare_tip(online: OdOnline<'_>) -> String {
    if !online.enabled {
        "本地票价表里没有这档票价".to_owned()
    } else if online.stale_at.is_some() {
        "盘上的旧缓存里没有这档票价，正在刷新".to_owned()
    } else {
        "12306 没有返回这档票价".to_owned()
    }
}

/// 硬座 / 软座列：一格一档，右对齐；悬停看全部分档。
fn fare_value_cell(
    ui: &mut Ui,
    online: OdOnline<'_>,
    view: Option<FareView<'_>>,
    value: Option<i64>,
) {
    if let Some((text, tip)) = online.waiting() {
        right_value_cell(ui, text, Some(tip.to_owned()));
        return;
    }
    let Some(value) = value else {
        right_value_cell(ui, "—", Some(missing_fare_tip(online)));
        return;
    };
    fare_text_cell(ui, yuan(value), view);
}

/// 硬卧 / 软卧列：本地并排三档 / 两档，在线只有一个价；超宽省略号收尾。
fn fare_sleeper_cell(ui: &mut Ui, online: OdOnline<'_>, view: Option<FareView<'_>>, hard: bool) {
    if let Some((text, tip)) = online.waiting() {
        right_value_cell(ui, text, Some(tip.to_owned()));
        return;
    }
    let text = view.and_then(|view| {
        if hard {
            view.hard_sleeper_text()
        } else {
            view.soft_sleeper_text()
        }
    });
    let Some(text) = text else {
        right_value_cell(ui, "—", Some(missing_fare_tip(online)));
        return;
    };
    fare_text_cell(ui, text, view);
}

/// 票价数字格：等宽、右对齐，窄列省略号收尾。
fn fare_text_cell(ui: &mut Ui, text: String, view: Option<FareView<'_>>) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let response = ui.add(egui::Label::new(RichText::new(text).monospace()).truncate());
        if let Some(view) = view {
            response.on_hover_text(view.tip());
        }
    });
}

/// 本地卧铺价的展示文本（只有数值，位次放在悬停里）。
fn local_sleeper_values(values: &[i64]) -> Option<String> {
    (!values.is_empty()).then(|| {
        values
            .iter()
            .map(|value| yuan(*value))
            .collect::<Vec<_>>()
            .join("/")
    })
}

/// 本地卧铺价的位次：普通表是「上/中/下」，`pk*` 是「下/中/上」。
fn local_sleeper_order(source: &lltdb::fare::FareSource, hard: bool) -> &'static str {
    match (source, hard) {
        (lltdb::fare::FareSource::Normal { .. } | lltdb::fare::FareSource::Official, true) => {
            "上/中/下"
        }
        (lltdb::fare::FareSource::Pk { .. }, true) => "下/中/上",
        (lltdb::fare::FareSource::Normal { .. } | lltdb::fare::FareSource::Official, false) => {
            "上/下"
        }
        (lltdb::fare::FareSource::Pk { .. }, false) => "下/上",
    }
}

/// 本地票价悬停：硬座 / 软座 / 硬卧 / 软卧逐档列出，再附上 `p*` / `rwp` / `dwp` 的两价记录。
fn local_fare_tip(fare: &Fare, mask: SeatMask) -> String {
    let mut tip = Vec::new();
    let (hard_label, soft_label) = local_seat_labels(fare, mask);
    if mask.shows(FareSlot::Hard)
        && let Some(value) = fare.hard
    {
        tip.push(format!("{hard_label} {}", yuan(value)));
    }
    if mask.shows(FareSlot::Soft)
        && let Some(value) = fare.soft
    {
        tip.push(format!("{soft_label} {}", yuan(value)));
    }
    if mask.shows(FareSlot::HardSleeper)
        && let Some(values) = local_sleeper_values(&fare.hard_sleepers)
    {
        tip.push(format!(
            "硬卧{} {}",
            local_sleeper_order(&fare.source, true),
            values
        ));
    }
    if mask.shows(FareSlot::SoftSleeper)
        && let Some(values) = local_sleeper_values(&fare.soft_sleepers)
    {
        tip.push(format!(
            "软卧{} {}",
            local_sleeper_order(&fare.source, false),
            values
        ));
    }
    for entry in &fare.pairs {
        let mut detail = Vec::new();
        if let Some(prices) = pair_prices(entry.price_a, entry.price_b) {
            detail.push(format!("默认 {prices}"));
        }
        for (type_id, v2, v1) in &entry.overrides {
            if let Some(prices) = pair_prices(*v2, *v1) {
                detail.push(format!("车型 {type_id}：{prices}"));
            }
        }
        if !detail.is_empty() {
            tip.push(format!("{}：{}", entry.file, detail.join("；")));
        }
    }
    if fare.is_official() {
        tip.push("12306 公布票价（无折扣全价）".to_owned());
    } else {
        tip.push("本地票价表估算，仅供参考".to_owned());
    }
    tip.join("\n")
}

/// 在线票价悬停：四列对应的席别、价格与余票；卧铺注明未分上下铺；价格直接写数字。
fn online_fare_tip(online: &OnlineFare, mask: SeatMask) -> String {
    let mut tip = Vec::new();
    let mut push = |seat: Option<&crate::online::SeatFare>, note: &str| {
        if let Some(seat) = seat {
            let count = seat
                .count
                .as_ref()
                .map(|count| format!("（余票 {count}）"))
                .unwrap_or_default();
            tip.push(format!(
                "{} {}{count}{note}",
                seat.seat.label(),
                yuan(seat.price)
            ));
        }
    };
    if mask.shows(FareSlot::Hard) {
        push(online.hard.as_ref(), "");
    }
    if mask.shows(FareSlot::Soft) {
        push(online.soft.as_ref(), "");
    }
    if mask.shows(FareSlot::HardSleeper) {
        push(online.hard_sleeper.as_ref(), "（未分上中下）");
    }
    if mask.shows(FareSlot::SoftSleeper) {
        push(online.soft_sleeper.as_ref(), "（未分上下铺）");
    }
    for seat in &online.extra {
        push(Some(seat), "");
    }
    tip.push("12306 票价".to_owned());
    tip.join("\n")
}

/// 路线卡片展开后「各席别票价与余票」的一行。
///
/// 在线行 `ticket` 是「有票 / 12 张 / 无票 / —」；离线本地估算只有 `price`，
/// `ticket` 为 `None`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeatDetail {
    pub label: String,
    pub price: Option<String>,
    pub ticket: Option<String>,
}

/// 展开明细里的余票文案：写明单位和「有票」，与表格格子的短文案（[`ticket_text`]）分开。
pub(crate) fn ticket_detail_text(av: TicketAvailability) -> String {
    match av {
        TicketAvailability::Available => "有票".to_owned(),
        TicketAvailability::Count(count) => format!("{count} 张"),
        TicketAvailability::SoldOut => "无票".to_owned(),
        TicketAvailability::Unknown => "—".to_owned(),
    }
}

/// 某席别的在线价：先看是否命中四列里已选定的那一档（与票价摘要同源），
/// 再看附加席别，最后看余票接口原始价表——旧缓存的 `ticket` 是空壳，前两者兜住。
fn online_seat_price(fare: &OnlineFare, ticket: &OnlineTicket, seat: SeatClass) -> Option<i64> {
    if let Some(slot) = seat.slot() {
        let slot_fare = match slot {
            FareSlot::Hard => fare.hard.as_ref(),
            FareSlot::Soft => fare.soft.as_ref(),
            FareSlot::HardSleeper => fare.hard_sleeper.as_ref(),
            FareSlot::SoftSleeper => fare.soft_sleeper.as_ref(),
        };
        if let Some(entry) = slot_fare.filter(|entry| entry.seat == seat) {
            return Some(entry.price);
        }
    } else if let Some(entry) = fare.extra.iter().find(|entry| entry.seat == seat) {
        return Some(entry.price);
    }
    ticket.price_tenths(seat)
}

/// 12306 返回的各席别票价与余票：列出四列覆盖的席别（受这趟车的席别掩码限制），
/// 再追加商务座 / 特等座等附加席别；只要接口给了价或给了余票就列出来。
///
/// 顺序固定：二等/硬座 → 一等/软座 → 硬卧 → 软卧 → 附加席别，界面直接照着画。
pub(crate) fn online_seat_details(row: &OnlineRow, code: &str, seat_mask: i64) -> Vec<SeatDetail> {
    let mask = SeatMask::for_train(code, seat_mask);
    let mut details = Vec::new();
    let mut push = |seat: SeatClass| {
        let price = online_seat_price(&row.fare, &row.ticket, seat);
        let has_count = row.ticket.count(seat).is_some();
        if price.is_none() && !has_count {
            return;
        }
        details.push(SeatDetail {
            label: seat.label().to_owned(),
            price: price.map(|value| format!("￥{}", yuan(value))),
            ticket: Some(ticket_detail_text(row.ticket.availability(seat))),
        });
    };
    for slot in [
        FareSlot::Hard,
        FareSlot::Soft,
        FareSlot::HardSleeper,
        FareSlot::SoftSleeper,
    ] {
        if !mask.shows(slot) {
            continue;
        }
        for seat in slot.seats() {
            push(*seat);
        }
    }
    for seat in SeatClass::ALL.iter().copied() {
        if seat.slot().is_none() {
            push(seat);
        }
    }
    details
}

/// 本地票价表的各席别参考价：硬座 / 软座 / 硬卧（上中下或下中上）/ 软卧（上下或下上）。
///
/// 这是按里程分档的普速表估算，不是 12306 实价；没有余票，`ticket` 一律 `None`。
/// 本地票价里硬座 / 软座两格的名字：12306 公布票价的动车组叫二等座 / 一等座。
fn local_seat_labels(fare: &Fare, mask: SeatMask) -> (&'static str, &'static str) {
    if fare.is_official() && mask.high_speed {
        ("二等座", "一等座")
    } else {
        ("硬座", "软座")
    }
}

pub(crate) fn local_seat_details(fare: &Fare, code: &str, seat_mask: i64) -> Vec<SeatDetail> {
    let mask = SeatMask::for_train(code, seat_mask);
    let (hard_label, soft_label) = local_seat_labels(fare, mask);
    let mut details = Vec::new();
    let mut push = |label: String, value: Option<String>| {
        if let Some(price) = value {
            details.push(SeatDetail {
                label,
                price: Some(price),
                ticket: None,
            });
        }
    };
    if mask.shows(FareSlot::Hard) {
        push(
            hard_label.to_owned(),
            fare.hard.map(|value| format!("￥{}", yuan(value))),
        );
    }
    if mask.shows(FareSlot::Soft) {
        push(
            soft_label.to_owned(),
            fare.soft.map(|value| format!("￥{}", yuan(value))),
        );
    }
    if mask.shows(FareSlot::HardSleeper) && !fare.hard_sleepers.is_empty() {
        let price = fare
            .hard_sleepers
            .iter()
            .map(|value| format!("￥{}", yuan(*value)))
            .collect::<Vec<_>>()
            .join("/");
        push(
            format!("硬卧{}", local_sleeper_order(&fare.source, true)),
            Some(price),
        );
    }
    if mask.shows(FareSlot::SoftSleeper) && !fare.soft_sleepers.is_empty() {
        let price = fare
            .soft_sleepers
            .iter()
            .map(|value| format!("￥{}", yuan(*value)))
            .collect::<Vec<_>>()
            .join("/");
        push(
            format!("软卧{}", local_sleeper_order(&fare.source, false)),
            Some(price),
        );
    }
    details
}

/// 两价记录的一对价格：0 表示无价（与 App 的 `OooO0o0` 一致），两边都 0 就不显示。
fn pair_prices(v1: i64, v2: i64) -> Option<String> {
    if v1 == 0 && v2 == 0 {
        return None;
    }
    let text = |value: i64| {
        if value == 0 {
            "－".to_owned()
        } else {
            yuan(value)
        }
    };
    Some(format!("{} / {}", text(v1), text(v2)))
}

/// 站站结果表的一格。
///
/// 车次的悬停里带上「区段 · 历时 · 全程」，这样用户只留几列时也不至于丢信息。
fn od_cell(
    ui: &mut Ui,
    column: columns::OdColumn,
    hit: &OdResult,
    running: bool,
    fare: Option<&Fare>,
    online: OdOnline<'_>,
) {
    use columns::OdColumn as Col;
    let mask = od_seat_mask(hit);
    let fare_view =
        FareView::from_parts(fare, online.row.map(|row| &row.fare), online.stale_at, mask);
    let offer = online.row.and_then(|row| online_offer(row, mask));
    match column {
        Col::Status => status_cell(ui, running),
        Col::Code => {
            // 车次列显示**出发站**的车次（多车次号时如 Z322/Z323 会随上车站变），
            // 全程全名放进悬停提示。
            let mut tip = format!(
                "{} → {} · 历时 {}
全程：{} → {}",
                hit.from_station,
                hit.to_station,
                fmt_duration(hit.duration_min()),
                hit.first,
                hit.last
            );
            if hit.display_train != hit.code {
                tip.push_str(&format!(
                    "
全程车次：{}",
                    hit.code
                ));
            }
            if hit.train_index == ONLINE_TRAIN_INDEX {
                tip.push_str(
                    "
在线补录：本地库没有这趟车，点行看 12306 时刻表",
                );
            }
            train_code_cell(ui, &hit.display_train, Some(tip.as_str()));
        }
        Col::From => station_name_cell(ui, &hit.from_station),
        // 出发日期就是查询日期，标「+N 天」只会让人以为上车不是当天。
        Col::Depart => time_cell(ui, &hit.depart, 0),
        Col::To => station_name_cell(ui, &hit.to_station),
        Col::Arrive => time_cell(ui, &hit.arrive, hit.arrive_day_diff()),
        Col::Duration => {
            let text = fmt_duration(hit.duration_min());
            ui.add(egui::Label::new(text.as_str()).truncate())
                .on_hover_text(text);
        }
        Col::Fare => fare_cell(ui, online, fare_view, offer),
        Col::FareHard => fare_value_cell(
            ui,
            online,
            fare_view,
            fare_view.and_then(|view| view.hard()),
        ),
        Col::FareSoft => fare_value_cell(
            ui,
            online,
            fare_view,
            fare_view.and_then(|view| view.soft()),
        ),
        Col::FareHardSleeper => fare_sleeper_cell(ui, online, fare_view, true),
        Col::FareSoftSleeper => fare_sleeper_cell(ui, online, fare_view, false),
        Col::Tickets => ticket_summary_cell(ui, online, offer),
        Col::TicketHard => ticket_slot_cell(ui, online, FareSlot::Hard, mask),
        Col::TicketSoft => ticket_slot_cell(ui, online, FareSlot::Soft, mask),
        Col::TicketHardSleeper => ticket_slot_cell(ui, online, FareSlot::HardSleeper, mask),
        Col::TicketSoftSleeper => ticket_slot_cell(ui, online, FareSlot::SoftSleeper, mask),
        Col::Km => {
            if hit.train_index == ONLINE_TRAIN_INDEX {
                right_label(ui, meta("—"));
            } else {
                right_label(ui, format!("{} km", hit.km()));
            }
        }
        Col::Kind => {
            ui.add(egui::Label::new(&hit.kind).truncate());
        }
        Col::Segment => {
            let text = format!("{} → {}", hit.from_station, hit.to_station);
            ui.add(egui::Label::new(text.as_str()).truncate())
                .on_hover_text(format!(
                    "{text}
全程：{} → {}",
                    hit.first, hit.last
                ));
        }
        Col::Date => {
            ui.label(meta(date_window(hit.date_from, hit.date_to)));
        }
    }
}

/// 余票摘要的三种结果：有具体席别、全无票、接口没给。
pub(crate) enum TicketSummary {
    Available(SeatClass, TicketAvailability),
    SoldOut,
    Unknown,
}

/// 摘要选席：与票价列共用 [`OnlineOffer`]（有票里最便宜的席别）；
/// 全都没票才算「无票」，接口没给就留 `—`。
fn ticket_summary(row: Option<&OnlineRow>, mask: SeatMask) -> TicketSummary {
    let Some(offer) = row.and_then(|row| online_offer(row, mask)) else {
        return TicketSummary::Unknown;
    };
    if offer.availability.has_seat() {
        TicketSummary::Available(offer.seat, offer.availability)
    } else if matches!(offer.availability, TicketAvailability::SoldOut) {
        TicketSummary::SoldOut
    } else {
        TicketSummary::Unknown
    }
}

/// 余票原文 → 一格短文案。
pub(crate) fn ticket_text(av: TicketAvailability) -> String {
    match av {
        TicketAvailability::Available => "有".to_owned(),
        TicketAvailability::Count(count) => count.to_string(),
        TicketAvailability::SoldOut => "无".to_owned(),
        TicketAvailability::Unknown => "—".to_owned(),
    }
}

/// 一列对应的席别：先看有没有票，再看接口有没有给这个席别。
fn ticket_for_slot(
    ticket: &OnlineTicket,
    slot: FareSlot,
    mask: SeatMask,
) -> Option<(SeatClass, TicketAvailability)> {
    if !mask.shows(slot) {
        return None;
    }
    let mut fallback = None;
    for seat in slot.seats() {
        let av = ticket.availability(*seat);
        if matches!(
            av,
            TicketAvailability::Available | TicketAvailability::Count(_)
        ) {
            return Some((*seat, av));
        }
        if fallback.is_none() && !matches!(av, TicketAvailability::Unknown) {
            fallback = Some((*seat, av));
        }
    }
    fallback
}

/// 余票列的悬停：全部席别一次列清，价格直接写数字（不再标「实时价」）。
fn ticket_tip(ticket: &OnlineTicket) -> String {
    let mut lines = Vec::new();
    for seat in SeatClass::ALL {
        if ticket.count(*seat).is_none() {
            continue;
        }
        let price = ticket
            .price_yuan(*seat)
            .map(|price| format!("（￥{price}）"))
            .unwrap_or_default();
        lines.push(format!(
            "{} {}{}",
            seat.label(),
            ticket_text(ticket.availability(*seat)),
            price
        ));
    }
    if lines.is_empty() {
        lines.push("12306 没有返回这趟车的余票".to_owned());
    }
    if !ticket.is_running() {
        lines.push(if ticket.button_text.contains("暂停") {
            ticket.button_text.clone()
        } else {
            "列车停运".to_owned()
        });
    } else if !ticket.can_buy() {
        lines.push("当前不可购票".to_owned());
    }
    lines.push("12306 余票".to_owned());
    lines.join("\n")
}

/// 在线行旧缓存（只有价、没有余票）的悬停：别让用户以为是「12306 没给余票」。
fn stale_ticket_tip(stale_at: i64) -> String {
    format!(
        "{} 查询的旧价：盘上缓存不含余票，正在刷新",
        crate::fares::stale_label(stale_at)
    )
}

/// 「余票」摘要列：与票价同一主推席别（席别短名 + 有 / 数字），悬停看全部席别。
fn ticket_summary_cell(ui: &mut Ui, online: OdOnline<'_>, offer: Option<OnlineOffer>) {
    if !online.enabled {
        right_value_cell(
            ui,
            "—",
            Some("打开「在线查询」后显示 12306 实时余票".to_owned()),
        );
        return;
    }
    if let Some((text, tip)) = online.waiting() {
        right_value_cell(ui, text, Some(tip.to_owned()));
        return;
    }
    let Some(row) = online.row else { return };
    if let Some(stale_at) = online.stale_at {
        right_value_cell(ui, "—", Some(stale_ticket_tip(stale_at)));
        return;
    }
    let tip = ticket_tip(&row.ticket);
    let Some(offer) = offer else {
        right_value_cell(ui, "—", Some(tip));
        return;
    };
    match offer.availability {
        TicketAvailability::Available | TicketAvailability::Count(_) => {
            right_value_cell(
                ui,
                format!(
                    "{} {}",
                    offer.seat.short_label(),
                    ticket_text(offer.availability)
                ),
                Some(tip),
            );
        }
        TicketAvailability::SoldOut => right_value_cell(ui, "无票", Some(tip)),
        TicketAvailability::Unknown => right_value_cell(ui, "—", Some(tip)),
    }
}

/// 「余票明细」四列：每格一个席别，只有短文案，悬停给全名与价格。
fn ticket_slot_cell(ui: &mut Ui, online: OdOnline<'_>, slot: FareSlot, mask: SeatMask) {
    if !online.enabled {
        right_value_cell(
            ui,
            "—",
            Some("打开「在线查询」后显示 12306 实时余票".to_owned()),
        );
        return;
    }
    if let Some((text, tip)) = online.waiting() {
        right_value_cell(ui, text, Some(tip.to_owned()));
        return;
    }
    let Some(row) = online.row else { return };
    if let Some(stale_at) = online.stale_at {
        right_value_cell(ui, "—", Some(stale_ticket_tip(stale_at)));
        return;
    }
    let ticket = &row.ticket;
    let Some((seat, av)) = ticket_for_slot(ticket, slot, mask) else {
        right_value_cell(ui, "—", Some(ticket_tip(ticket)));
        return;
    };
    let mut tip = format!("{}：{}", seat.label(), ticket_text(av));
    if let Some(price) = ticket.price_yuan(seat) {
        tip.push_str(&format!("（￥{price}）"));
    }
    right_value_cell(ui, ticket_text(av), Some(tip));
}

/// 站名一格：窄列用省略号收尾，悬停看全名。
fn station_name_cell(ui: &mut Ui, name: &str) {
    ui.add(egui::Label::new(name).truncate())
        .on_hover_text(name);
}

/// 列表表头下方的细线：给表头一个明确的下边界，避免表头“浮”在数据行上。
fn paint_header_line(ui: &Ui, header_top: f32, height: f32) {
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter()
        .hline(ui.max_rect().x_range(), header_top + height, stroke);
}

/// 表格里的数值列右对齐，便于纵向比较。
fn right_label(ui: &mut Ui, text: impl Into<egui::WidgetText>) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(text);
    });
}

fn train_code_cell(ui: &mut Ui, code: &str, extra: Option<&str>) {
    let response = ui.add(egui::Label::new(bold(code).size(theme::FONT_BODY)).truncate());
    match extra {
        Some(extra) => response.on_hover_text(format!("{code} · {extra}")),
        None => response.on_hover_text(code),
    };
}

/// 始发 / 终到合并显示；窄列用省略号，悬停看全文。
fn route_cell(ui: &mut Ui, first: &str, last: &str) {
    let text = format!("{first} → {last}");
    ui.add(egui::Label::new(text.as_str()).truncate())
        .on_hover_text(&text);
}

/// 在合并后的列表上方显示两组数量；列表本身按“开行在前、不开行在后”排序。
fn show_counts(ui: &mut Ui, prefix: Option<String>, running: usize, not_running: usize) {
    // 计数只有一行文字，用比控件更矮的行高，避免结果列表上方出现多余留白。
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal(|ui| counts_line(ui, prefix, running, not_running));
    });
    ui.add_space(theme::GAP_XS);
}

/// 计数与后面那句 note 之间的分隔（`● 22 ○ 0   ·   19:56 更新`）。
const NOTE_SEPARATOR: &str = "   ·   ";

/// 计数：`● 291 ○ 32`（当日开行 / 当日不开行），宽屏列表上方与触摸端底栏共用这一份。
///
/// 两者之和就是总数，所以不再另写一遍「N 趟直达」「N 条匹配」——窄屏那套一直是这么
/// 做的，宽屏现在统一过来。`note` 只放「加不出来」的信息：结果被截断、筛选前的总数、
/// 选中了几个站。没有结果时什么都不画。
///
/// 拼成**一段富文本**而不是一串 `ui.label`：只有「一个控件」才能在
/// `horizontal_wrapped` 里正确换行——一串 label 的宽度要在画完才知道，外层判定
/// 放不下时它已经画出界，右边会被裁掉（窄窗里实测就是「○ 当日不…」缺一截）。
/// 圆点占的是字形的位置，但画的是图元（见 [`paint_count_dots`]）：字形大小听回退
/// 字体的，同一行里 `●` 与 `○` 差一圈，换台机器又得重调字号。
fn counts_line(ui: &mut Ui, note: Option<String>, running: usize, not_running: usize) {
    let Some(job) = counts_job(ui, note.as_deref(), running, not_running) else {
        return;
    };
    let accent = theme::accent(ui);
    let weak = theme::meta_color(ui);
    // 整行放得下就「不许内部折行」，让外层 `horizontal_wrapped` 把它整体挪到下一行
    // （和排序 chip 挤一行时，窄窗才不会折成半截）；连一整行都放不下时才退回自动折行。
    let text_width = ui
        .ctx()
        .fonts_mut(|fonts| fonts.layout_job(job.clone()))
        .size()
        .x;
    let wrap = if text_width <= ui.max_rect().width() {
        egui::TextWrapMode::Extend
    } else {
        egui::TextWrapMode::Wrap
    };
    // 用 `layout_in_ui` 而不是 `ui.add`：要把 Label 自己排版得到的 galley 拿回来，
    // 圆点才知道该落在哪一行、哪个位置（右对齐那一栏的起始 x 也由它算）。
    let (pos, galley, response) = egui::Label::new(job)
        .selectable(false)
        .wrap_mode(wrap)
        .layout_in_ui(ui);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
    });
    if ui.is_rect_visible(response.rect) {
        ui.painter()
            .galley(pos, galley.clone(), ui.visuals().text_color());
        paint_count_dots(ui.painter(), pos, &galley, accent, weak);
    }
}

/// 计数的富文本：[`counts_line`] 画它；要量宽度（决定放不放得下别的东西）也用它，
/// 两边不能各写一份。
fn counts_job(
    ui: &Ui,
    note: Option<&str>,
    running: usize,
    not_running: usize,
) -> Option<egui::text::LayoutJob> {
    if running + not_running == 0 {
        return None;
    }
    let weak = theme::meta_color(ui);
    let text = theme::meta_color(ui);
    let meta_size = theme::FONT_META;
    let mut job = egui::text::LayoutJob::default();
    let push = |job: &mut egui::text::LayoutJob, text: &str, color: egui::Color32, size: f32| {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(size),
                color,
                ..Default::default()
            },
        );
    };
    // 圆点留字形占位但画成透明：位置（第几行、贴哪个数字）还是文字排版算出来的，
    // 真正画下去的是一对同外径的正圆，见 `paint_count_dots`。
    push(&mut job, "●", egui::Color32::TRANSPARENT, 9.0);
    push(&mut job, &format!(" {running}"), text, meta_size);
    push(&mut job, "  ", text, meta_size);
    push(&mut job, "○", egui::Color32::TRANSPARENT, 9.0);
    push(&mut job, &format!(" {not_running}"), weak, meta_size);
    if let Some(note) = note {
        push(&mut job, NOTE_SEPARATOR, weak, meta_size);
        push(&mut job, note, weak, meta_size);
    }
    Some(job)
}

/// 计数那一行占多宽：要不要把一句话当 note 挂在后面，先按这个量一下。
fn counts_width(ui: &Ui, running: usize, not_running: usize) -> f32 {
    counts_job(ui, None, running, not_running)
        .map(|job| ui.ctx().fonts_mut(|fonts| fonts.layout_job(job)).size().x)
        .unwrap_or(0.0)
}

/// 在线查询的开关：一次打开实时票价、余票（线路校正待实现）。
fn online_toggle(ui: &mut Ui, enabled: &mut bool, online: &mut OnlineQueries) {
    let before = *enabled;
    ui.checkbox(enabled, meta("在线查询"))
        .on_hover_text("查 12306 实时票价与余票；打开后不再使用本地票价表，缺价显示 —");
    if before && !*enabled {
        online.cancel();
    }
}

/// 在线查询的状态文字 + 「重试」，给桌面的排序行用（触摸屏底栏另有一套：
/// 状态并进计数当 note，见 [`LltApp::od_bar`]）。
///
/// 这里按「截断」画：外层是 `horizontal_wrapped`，整块放不下时它会自己挪到下一行，
/// 文字自己再折一次只会把一行拆成两半。
fn online_status(ui: &mut Ui, online: &mut OnlineQueries) {
    if let Some(status) = online.status() {
        ui.add(egui::Label::new(meta(status).weak()).truncate());
    }
    if online.has_error() && ui.small_button("重试").clicked() {
        online.retry();
    }
}

/// 画一个开行状态圆点：实心 = 当日开行，空心 = 当日不开行。
///
/// 用图元画而不是写 `●` / `○`：字形大小由回退字体决定，`○` 往往比 `●` 小一圈
/// （本机是六成），一条计数里两个点看起来像两个层级。空心取同一个外径
/// （`radius` 减掉半个描边），两个圆外沿正好一样大。
fn paint_status_dot(
    painter: &egui::Painter,
    center: egui::Pos2,
    diameter: f32,
    filled: bool,
    color: Color32,
) {
    let radius = diameter * 0.5;
    if filled {
        painter.circle_filled(center, radius, color);
    } else {
        let stroke = (diameter * 0.2).max(1.0);
        painter.circle_stroke(
            center,
            radius - stroke * 0.5,
            egui::Stroke::new(stroke, color),
        );
    }
}

/// 占一个圆点大小的位置并画出来：图例与状态列用（它们是独立的那一格）。
fn status_dot(ui: &mut Ui, filled: bool, color: Color32) -> egui::Response {
    let diameter = theme::dot_diameter(theme::FONT_META);
    let (rect, response) = ui.allocate_exact_size(egui::Vec2::splat(diameter), Sense::hover());
    paint_status_dot(ui.painter(), rect.center(), diameter, filled, color);
    response
}

/// 按 `galley` 里 `●` / `○` 的位置补画圆点（那两个字形本身是透明的）。
///
/// 圆点落在字形的**进给格**中间、基线以上 `0.35 em` 处（数字的上下中线），
/// 所以折行、右对齐、和数字的间距都还是文字排版说了算，换字体也不会跑位。
fn paint_count_dots(
    painter: &egui::Painter,
    origin: egui::Pos2,
    galley: &egui::Galley,
    accent: Color32,
    weak: Color32,
) {
    let diameter = theme::dot_diameter(theme::FONT_META);
    let above_baseline = theme::FONT_META * 0.35;
    for row in &galley.rows {
        for glyph in &row.glyphs {
            let (filled, color) = match glyph.chr {
                '●' => (true, accent),
                '○' => (false, weak),
                _ => continue,
            };
            let center = egui::pos2(
                origin.x + row.pos.x + glyph.pos.x + glyph.advance_width * 0.5,
                origin.y + row.pos.y + glyph.pos.y - above_baseline,
            );
            paint_status_dot(painter, center, diameter, filled, color);
        }
    }
}

/// 合并列表中的状态圆点：● 当日开行，○ 当日不开行。
fn status_cell(ui: &mut Ui, running: bool) {
    let (color, tip) = if running {
        (ui.visuals().hyperlink_color, "当日开行")
    } else {
        (ui.visuals().weak_text_color(), "当日不开行")
    };
    let diameter = theme::dot_diameter(theme::FONT_META);
    // 先把整格占下来，再画在格子中心：只要圆点那么大的一块时，justified 布局
    // 会把它顶到列尾（实测状态列的点贴在右边框上）。
    ui.centered_and_justified(|ui| {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        paint_status_dot(ui.painter(), rect.center(), diameter, running, color);
        response.on_hover_text(tip)
    });
}

#[cfg(test)]
mod swap_glyph_tests {
    use super::*;

    /// 「⇌」不能把交换按钮撑得比输入框高：两种指针各验一次。
    ///
    /// 这正是桌面端「输入框对不齐」的根因（写死 22 点字 + 按钮内边距 5+5 = 37 > 30）。
    #[test]
    fn swap_glyph_fits_the_button() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let mut measured = None;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let size = theme::control_height();
                    let glyph = swap_glyph_size(ui, size);
                    let padding = 2.0 * ui.spacing().button_padding.y;
                    let row = ui
                        .ctx()
                        .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(glyph)));
                    measured = Some((glyph, row + padding, size));
                });
            });
            // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();
            let (glyph, needed, size) = measured.expect("没画出界面");
            assert!(
                needed <= size,
                "{pointer:?}: 字形 {glyph} 点需要 {needed} 点，超过控件高度 {size}"
            );
            assert!(glyph >= 12.0, "{pointer:?}: 字形太小（{glyph}）");
        }
    }
}

#[cfg(test)]
mod system_theme_tests {
    use super::*;

    /// 系统是浅色时「跟随系统」必须真画成浅色。
    ///
    /// 回归：Android 的 winit 后端不报系统主题，egui 于是一直用 `fallback_theme`
    /// （默认深色）——系统浅色也画成深色（真机实测）。平台报的值要能顶掉那个默认值。
    #[test]
    fn system_preference_follows_the_platform_report() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::System);
        apply_system_dark(&ctx, false);
        assert_eq!(
            ctx.theme(),
            egui::Theme::Light,
            "系统浅色时「跟随系统」应当画浅色"
        );
        apply_system_dark(&ctx, true);
        assert_eq!(
            ctx.theme(),
            egui::Theme::Dark,
            "系统切到深色后「跟随系统」应当跟着变"
        );
    }

    /// 明确选了浅色 / 深色时，平台报的系统主题不该插一脚。
    #[test]
    fn explicit_choice_ignores_the_platform_report() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::Dark);
        apply_system_dark(&ctx, false);
        assert_eq!(ctx.theme(), egui::Theme::Dark, "选了深色就画深色");
        ctx.set_theme(egui::ThemePreference::Light);
        apply_system_dark(&ctx, true);
        assert_eq!(ctx.theme(), egui::Theme::Light, "选了浅色就画浅色");
    }
}

#[cfg(test)]
mod status_dot_tests {
    use super::*;

    /// 计数那一行画的是两个**图元圆点**，外径一样大（实心 = 空心半径 + 半个描边）。
    ///
    /// 以前用的是 `●` / `○` 字形：`○` 在回退字体里只有 `●` 的六成，一条计数里
    /// 两个点看着像两个层级。这个用例守住「两个圆 + 外径相等、而且真的画了圆」。
    #[test]
    fn counts_draw_two_even_dots() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| counts_line(ui, None, 7, 3));
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();

        let mut circles = Vec::new();
        for clipped in &output.shapes {
            collect_circles(&clipped.shape, &mut circles);
        }
        assert_eq!(circles.len(), 2, "应当正好画两个圆点（● 与 ○）");

        let diameter = theme::dot_diameter(theme::FONT_META);
        let filled = circles
            .iter()
            .find(|circle| circle.fill != egui::Color32::TRANSPARENT)
            .expect("少一个实心圆点");
        let hollow = circles
            .iter()
            .find(|circle| circle.fill == egui::Color32::TRANSPARENT)
            .expect("少一个空心圆点");
        assert!((filled.radius - diameter * 0.5).abs() < 0.01);
        // 空心圆的外沿（半径 + 半个描边）要和实心圆一样大。
        assert!(
            (hollow.radius + hollow.stroke.width * 0.5 - filled.radius).abs() < 0.01,
            "空心圈外径 {}，实心圆 {}，两者应当一样大",
            hollow.radius + hollow.stroke.width * 0.5,
            filled.radius
        );
    }

    fn collect_circles(shape: &egui::Shape, out: &mut Vec<egui::epaint::CircleShape>) {
        match shape {
            egui::Shape::Circle(circle) => out.push(*circle),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_circles(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 放不下、折成两行时，两个圆点要各跟着自己那一行走（位置取自 galley 的字形）。
    #[test]
    fn dots_follow_wrapped_rows() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // 够窄，一行肯定放不下：计数那一行会自己折成两行。
                ui.allocate_ui_with_layout(
                    egui::vec2(70.0, 80.0),
                    Layout::left_to_right(Align::Min),
                    |ui| counts_line(ui, None, 1_234_567, 7_654_321),
                );
            });
        });
        output.textures_delta.clear();

        let mut circles = Vec::new();
        for clipped in &output.shapes {
            collect_circles(&clipped.shape, &mut circles);
        }
        assert_eq!(circles.len(), 2, "应当正好画两个圆点（● 与 ○）");
        let ys: Vec<f32> = circles.iter().map(|circle| circle.center.y).collect();
        assert!(
            (ys[0] - ys[1]).abs() > 5.0,
            "两个圆点应当分在两行，实测 y = {ys:?}"
        );
    }
}

#[cfg(test)]
mod fixed_height_tests {
    use super::*;

    /// 跟在一张滚动表格下面的控件（详情底部面板里的「经由」入口）不能掉出栏外。
    ///
    /// `scrollable_table` 里的滚动区是 `auto_shrink([false, false])`：不框高度的话它会
    /// 把整栏剩余高度全占完，后面的控件于是画到了栏（以及窗口）底边外面，鼠标点不到。
    #[test]
    fn content_below_the_table_stays_inside() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let column = egui::vec2(400.0, 400.0);
        let mut trigger = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(column, Layout::top_down(Align::Min), |ui| {
                    fixed_height(ui, 320.0, |ui| {
                        scrollable_table(ui, "fixed_height_test", 320.0, 30.0, |_| {});
                    });
                    ui.add_space(theme::GAP_S);
                    trigger = ui.label("经由").rect;
                });
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        assert!(
            trigger.bottom() <= column.y + 0.5,
            "入口画到了栏外：{trigger:?}，栏高 {}。表格吃满了剩余高度，`fixed_height` 没起作用？",
            column.y
        );
    }
}

#[cfg(test)]
mod stops_table_tests {
    use super::*;

    fn stop(seq: i64, station: &str, time: &str) -> Stop {
        Stop {
            seq,
            station: station.to_owned(),
            station_index: seq,
            display_train: "G1".to_owned(),
            platform: String::new(),
            is_turn: false,
            arrive: time.to_owned(),
            depart: time.to_owned(),
            dwell_min: 2,
            km: seq * 100,
            day: 1,
            arrive_min: 300 + seq * 60,
            depart_min: 300 + seq * 60,
        }
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 详情停站表：首站到达、末站出发留空，其余时刻照常画。
    #[test]
    fn origin_arrival_and_terminus_departure_are_hidden() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut stops = vec![
            stop(1, "北京南", "05:50"),
            stop(2, "天津南", "06:10"),
            stop(3, "上海虹桥", "06:35"),
        ];
        stops[0].depart = "05:56".to_owned();
        stops[1].arrive = "06:10".to_owned();
        stops[1].depart = "06:12".to_owned();
        stops[2].arrive = "06:30".to_owned();
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 200.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stops_table_ui(ui, &stops, None, 520.0);
                    },
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let has = |value: &str| texts.iter().any(|text| text.galley.text() == value);
        assert!(!has("05:50"), "首站到达时刻应隐去");
        assert!(has("05:56"), "首站出发时刻仍应显示");
        assert!(has("06:30"), "末站到达时刻仍应显示");
        assert!(!has("06:35"), "末站出发时刻应隐去");
    }

    /// 站名与时刻必须落在同一条水平线上。并排分支以前套 `ui.horizontal`，它按
    /// `interact_size.y`（触摸 37 点）定高、比停站表行高（30 点）高，多出来的
    /// 部分被 egui 往下推，站名就沉到格子下缘。两种指针各量一次，防再犯。
    #[test]
    fn station_and_time_centers_align() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let stops = vec![stop(1, "乔庄东", "05:56"), stop(2, "齐齐哈尔", "06:30")];
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(520.0, 200.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            stops_table_ui(ui, &stops, None, 520.0);
                        },
                    );
                });
            });
            // 字体纹理增量必须被消费掉，否则 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();

            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_text(&clipped.shape, &mut texts);
            }
            let center = |name: &str| -> f32 {
                let text = texts
                    .iter()
                    .find(|text| text.galley.text() == name)
                    .unwrap_or_else(|| panic!("{pointer:?}: 没画出 {name}"));
                text.pos.y + text.galley.rect.height() * 0.5
            };
            let station = center("乔庄东");
            let time = center("05:56");
            assert!(
                (station - time).abs() < 0.5,
                "{pointer:?}: 站名中心 {station}、时刻中心 {time}，应当在同一条水平线上"
            );
        }
    }

    fn timed_stop(seq: i64, station: &str, km: i64, arrive_min: i64, depart_min: i64) -> Stop {
        Stop {
            seq,
            station: station.to_owned(),
            station_index: seq,
            display_train: "V1332".to_owned(),
            platform: String::new(),
            is_turn: false,
            arrive: format!("{:02}:{:02}", arrive_min / 60 % 24, arrive_min % 60),
            depart: format!("{:02}:{:02}", depart_min / 60 % 24, depart_min % 60),
            dwell_min: depart_min - arrive_min,
            km,
            day: 1,
            arrive_min,
            depart_min,
        }
    }

    /// V1332/V1333 昆山 → 苏州 → 无锡 → 常州：累计均速走始发，区间均速走上一站开车。
    fn v1332_stops() -> Vec<Stop> {
        vec![
            timed_stop(1, "昆山", 0, 1160, 1160),
            timed_stop(2, "苏州", 35, 1184, 1199),
            timed_stop(3, "无锡", 77, 1227, 1230),
            timed_stop(4, "常州", 116, 1257, 1260),
        ]
    }

    #[test]
    fn old_stop_config_gets_interval_speed_after_speed() {
        let keys = |items: &[&str]| -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        };
        assert_eq!(
            restore_stop_columns(&keys(&["station", "speed", "arrive"])),
            vec![
                columns::StopColumn::Station,
                columns::StopColumn::Speed,
                columns::StopColumn::IntervalSpeed,
                columns::StopColumn::Arrive,
            ]
        );
        // 没勾均速的配置不动。
        assert_eq!(
            restore_stop_columns(&keys(&["station", "arrive"])),
            vec![columns::StopColumn::Station, columns::StopColumn::Arrive]
        );
        // 已经有区间均速的保持原顺序。
        assert_eq!(
            restore_stop_columns(&keys(&["interval_speed", "speed"])),
            vec![
                columns::StopColumn::IntervalSpeed,
                columns::StopColumn::Speed,
            ]
        );
    }

    #[test]
    fn cumulative_and_interval_speed_use_their_own_definitions() {
        let stops = v1332_stops();
        let origin_depart = stops[0].depart_min;
        // 累计：始发开车 → 本站到达，含中间停站。
        assert_eq!(cumulative_speed_text(0, &stops[0], origin_depart), "---");
        assert_eq!(
            cumulative_speed_text(2, &stops[2], origin_depart),
            "69 km/h"
        );
        // 区间：上一站开车 → 本站到达，四舍五入与累计均速一致。
        assert_eq!(interval_speed_text(0, &stops), "---");
        assert_eq!(interval_speed_text(1, &stops), "88 km/h");
        assert_eq!(interval_speed_text(2, &stops), "90 km/h");
        assert_eq!(interval_speed_text(3, &stops), "87 km/h");
    }

    #[test]
    fn speed_columns_render_both_headers_and_values() {
        use columns::StopColumn as Col;
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let stops = v1332_stops();
        let picked = [Col::Station, Col::Speed, Col::IntervalSpeed];
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 200.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stops_table_ui(ui, &stops, Some(&picked), 520.0);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let has = |value: &str| texts.iter().any(|text| text.galley.text() == value);
        assert!(has("累计均速"), "应画出累计均速表头");
        assert!(has("区间均速"), "应画出区间均速表头");
        assert!(has("69 km/h"), "无锡行应显示累计均速 69 km/h");
        assert!(has("88 km/h"), "苏州行应显示区间均速 88 km/h");
        assert!(has("90 km/h"), "无锡行应显示区间均速 90 km/h");
        assert!(has("87 km/h"), "常州行应显示区间均速 87 km/h");
    }
}

#[cfg(test)]
mod via_table_tests {
    use super::*;

    fn point(seq: i64, station: &str, line: &str, km: i64) -> ViaPoint {
        ViaPoint {
            seq,
            station: station.to_owned(),
            line: line.to_owned(),
            km,
            is_station: true,
            station_index: Some(seq),
        }
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, out);
                }
            }
            _ => {}
        }
    }

    fn run(via: &[ViaPoint], pointer: theme::Pointer) -> Vec<egui::epaint::TextShape> {
        let ctx = egui::Context::default();
        theme::install(&ctx, pointer);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 260.0),
                    Layout::top_down(Align::Min),
                    |ui| via_table_ui(ui, via, false, &[], 1, 260.0, "test"),
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        texts
    }

    /// 跨线站的线路名（`A/B`）在**两种指针**下都要拆成两行。
    ///
    /// 以前只有触摸屏拆，桌面把它截成「A/…」，同一份数据两种读法。
    #[test]
    fn cross_line_wraps_on_both_pointers() {
        let via = vec![
            point(1, "北京北", "京包张包段", 0),
            point(2, "沙河", "京包张包段/包西线", 20),
        ];
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let texts = run(&via, pointer);
            let wrapped = texts
                .iter()
                .find(|text| text.galley.text() == "京包张包段\n包西线")
                .unwrap_or_else(|| panic!("{pointer:?}: 跨线站没按 `/` 拆成两行"));
            assert_eq!(wrapped.galley.rows.len(), 2, "{pointer:?}: 行数不对");
        }
    }

    /// 拆成两行的行要高一条，否则第二条会被行高截掉。
    ///
    /// 以前固定行高只对触摸屏有效，桌面即便拆了也装不下——所以行高跟着段数走，
    /// 两种指针都必须一样。
    #[test]
    fn row_height_grows_with_segments() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let row = theme::detail_row_height();
            let line = ctx
                .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_BODY)));
            assert!(line > 0.0, "{pointer:?}: 量不出一行正文的高度");
            assert_eq!(
                via_row_height("京包张包段", row, line),
                row,
                "{pointer:?}: 单条线路不该加高"
            );
            let wrapped = via_row_height("京包张包段/包西线", row, line);
            assert!(
                (wrapped - (row + line)).abs() < 0.01,
                "{pointer:?}: 拆成两行 {wrapped} 应当比单行 {row} 高一条 {line}"
            );
            // `/` 两边多余的空段不算行，否则会多留一条空白。
            assert_eq!(
                via_row_height("京包张包段/ /包西线", row, line),
                wrapped,
                "{pointer:?}: 空段被算成了一行"
            );
        }
    }

    /// 图例的定宽（`via_legend_width`）不能比实际排出来的窄。
    ///
    /// 宽弹窗把图例并进抬头那一行，带宽就是按这个函数分配的：量窄了最后一项
    /// 「非办客」会挤出定宽、压到旁边的「只看车站」上，量宽了只是白留几个点。
    #[test]
    fn legend_width_matches_rendered_legend() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let mut measured = 0.0;
            let mut rendered = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    measured = via_legend_width(ui);
                    let response = ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                        via_legend_ui(ui);
                    });
                    rendered = response.response.rect.width();
                });
            });
            // 字体纹理增量必须被消费掉，否则 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();

            // 差一点点是字体取整（`text_width` 量的是排版宽度，实际摆放还带亚像素）
            // 所以留半点的容差，但不能再多。
            assert!(
                measured + 0.5 >= rendered,
                "{pointer:?}: 量出来 {measured} 比实际排出来的 {rendered} 窄"
            );
            assert!(
                measured - rendered <= theme::GAP_XS * 2.0,
                "{pointer:?}: 量出来 {measured} 比实际排出来的 {rendered} 多留了不止两格"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    fn online_test_hit() -> OdResult {
        OdResult {
            train_index: 1,
            code: "G1".to_owned(),
            display_train: "G1".to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            depart: "06:30".to_owned(),
            depart_min: 390,
            from_km: 0,
            arrive: "11:24".to_owned(),
            arrive_min: 684,
            to_km: 1318,
            from_station: "北京南".to_owned(),
            from_station_index: 1,
            to_station: "上海虹桥".to_owned(),
            to_station_index: 2,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            seat_mask: 0xFFFF,
            state: lltdb::date::RunState::Running,
        }
    }

    /// 启动首帧窗口还没被 `fit_window` 收敛到上次的宽度，也不能把保存的列宽洗掉；
    /// 就算首帧自动列集合多一列（宽度跨阀值），收敛后仍按保存宽度画。
    #[test]
    fn seeded_column_widths_survive_startup_fit_resize() {
        let ctx = egui::Context::default();
        let saved_specs: Vec<_> = [
            columns::OdColumn::Code,
            columns::OdColumn::From,
            columns::OdColumn::Depart,
        ]
        .iter()
        .map(|column| column.spec())
        .collect();
        // 首帧临时宽度比保存时宽，自动多选了一列（区段）。
        let wider_specs: Vec<_> = [
            columns::OdColumn::Code,
            columns::OdColumn::From,
            columns::OdColumn::Depart,
            columns::OdColumn::Segment,
        ]
        .iter()
        .map(|column| column.spec())
        .collect();
        let saved = vec![200.0, 150.0, 68.0];
        let mut widths = config::ColumnWidths::default();
        widths.od = Some(config::ColumnWidth {
            viewport: 2120,
            widths: saved.iter().map(|width| *width as u16).collect(),
        });
        seed_column_widths(&ctx, &widths);

        let draw =
            |ctx: &egui::Context, specs: &[columns::Spec<columns::OdColumn>], viewport: i32| {
                let mut got = Vec::new();
                let computed = vec![84.0; specs.len()];
                let mut output = ctx.run_ui(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        got = table_widths(
                            ui,
                            "od_results",
                            specs,
                            computed.clone(),
                            columns::OdColumn::key,
                            viewport,
                        );
                    });
                });
                output.textures_delta.clear();
                got
            };
        assert_eq!(
            draw(&ctx, &wider_specs, 2360),
            vec![84.0; 4],
            "首帧列集合对不上时先用临时自适应宽度"
        );
        assert_eq!(
            draw(&ctx, &saved_specs, 2120),
            saved,
            "窗口收敛到保存宽度后要用保存列宽"
        );
        assert_eq!(
            draw(&ctx, &saved_specs, 2120),
            saved,
            "收敛后继续保留，不因标记被清而重置"
        );
    }

    /// 窗口尺寸真的变了（不是启动首帧的暂时尺寸），宽限用完还是按新宽度重排。
    #[test]
    fn seeded_column_widths_reset_when_window_really_changed() {
        let ctx = egui::Context::default();
        let specs: Vec<_> = [
            columns::OdColumn::Code,
            columns::OdColumn::From,
            columns::OdColumn::Depart,
        ]
        .iter()
        .map(|column| column.spec())
        .collect();
        let computed = vec![84.0, 84.0, 68.0];
        let saved = [200.0, 150.0, 68.0];
        let mut widths = config::ColumnWidths::default();
        widths.od = Some(config::ColumnWidth {
            viewport: 2120,
            widths: saved.iter().map(|width| *width as u16).collect(),
        });
        seed_column_widths(&ctx, &widths);

        let mut got = Vec::new();
        for _ in 0..=usize::from(SEED_SETTLE_DRAWS) {
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    got = table_widths(
                        ui,
                        "od_results",
                        &specs,
                        computed.clone(),
                        columns::OdColumn::key,
                        2600,
                    );
                });
            });
            output.textures_delta.clear();
        }
        assert_eq!(got, computed, "最终宽度对不上保存宽度时，宽限完要重算列宽");
    }

    /// 详情栏打开时，窗口够宽就保留左栏，不再把所有控件一下挤到结果表上方；
    /// 只有窄到左右栏 + 结果区放不下才让位。
    #[test]
    fn detail_keeps_left_rail_when_window_is_wide_enough() {
        assert!(
            rail_with_detail_fits(1280.0),
            "1280 宽应能同时放下左栏、详情与结果区"
        );
        assert!(
            rail_with_detail_fits(theme::RAIL_WITH_DETAIL_MIN_WIDTH),
            "临界宽度应保留左栏"
        );
        assert!(
            !rail_with_detail_fits(theme::RAIL_WITH_DETAIL_MIN_WIDTH - 1.0),
            "低一档才该暂时让位"
        );
    }

    /// 站站按出发时间排：跨天车只能比**钟点**，不能比「自始发日起的累计分钟」。
    ///
    /// 报告里的顺序是 G1939 22:21 → D61 00:49 → D111 13:13 → Z175 00:08：
    /// 全天第 1 天的车（1341）后面才轮到第 2 / 3 天出发的 00:49（1489）、13:13（2233）、
    /// 00:08（2888）。查询日是离站日，正确顺序是 00:08 → 00:49 → 13:13 → 22:21。
    #[test]
    fn od_sort_by_departure_uses_the_clock_not_the_journey_day() {
        let rows = [
            od_row("G1939", "22:21", 1341, "23:57", 1437),
            od_row("D61", "00:49", 1489, "04:21", 1701),
            od_row("D111", "13:13", 2233, "16:29", 2429),
            od_row("Z175", "00:08", 2888, "04:08", 3128),
        ];
        let mut sorted: Vec<&OdResult> = rows.iter().collect();
        sort_od(&mut sorted, SortState::default(), |_| None);
        assert_eq!(
            codes(&sorted),
            vec!["Z175", "D61", "D111", "G1939"],
            "跨天车要按钟点排"
        );

        // 到达同理：23:58 发、次日 00:30 到的那趟，到达要排在当晚的车之后。
        let rows = [
            od_row("K1", "23:58", 1438, "00:30", 1750),
            od_row("K2", "06:00", 360, "07:00", 420),
        ];
        let mut sorted: Vec<&OdResult> = rows.iter().collect();
        sort_od(
            &mut sorted,
            SortState {
                key: SortKey::Arrive,
                desc: false,
            },
            |_| None,
        );
        assert_eq!(
            codes(&sorted),
            vec!["K2", "K1"],
            "次日凌晨到达不能排到当天早上前面"
        );
    }

    /// 车站页的发车排序同理：查询日是到站日，23:57 到、00:08 发的发车其实在第二天。
    #[test]
    fn station_sort_counts_a_departure_past_midnight_as_next_day() {
        let rows = [
            station_stop("Z175", 23 * 60 + 57, 2888), // 第 2 天 23:57 到，次日 00:08 发
            station_stop("G1939", 6 * 60, 6 * 60 + 5), // 当天 06:00 到，06:05 发
        ];
        let mut sorted: Vec<&StationStop> = rows.iter().collect();
        sort_station(
            &mut sorted,
            SortState {
                key: SortKey::Depart,
                desc: false,
            },
        );
        let order: Vec<&str> = sorted.iter().map(|stop| stop.code.as_str()).collect();
        assert_eq!(
            order,
            vec!["G1939", "Z175"],
            "跨零点的发车不能与当天早上比钟点"
        );
    }

    fn codes<'a>(rows: &'a [&'a OdResult]) -> Vec<&'a str> {
        rows.iter().map(|hit| hit.code.as_str()).collect()
    }

    /// 造一行站站结果：分钟值按本地库的口径（自始发日午夜起的累计分钟）。
    fn od_row(
        code: &str,
        depart: &str,
        depart_min: i64,
        arrive: &str,
        arrive_min: i64,
    ) -> OdResult {
        OdResult {
            code: code.to_owned(),
            display_train: code.to_owned(),
            depart: depart.to_owned(),
            depart_min,
            arrive: arrive.to_owned(),
            arrive_min,
            ..online_test_hit()
        }
    }

    fn station_stop(code: &str, arrive_min: i64, depart_min: i64) -> StationStop {
        StationStop {
            station: "南京".to_owned(),
            train_index: 1,
            code: code.to_owned(),
            display_train: code.to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            arrive: String::new(),
            depart: String::new(),
            dwell_min: 0,
            arrive_min,
            depart_min,
            km: 0,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            state: lltdb::date::RunState::Running,
        }
    }

    /// 站站表的「到达 +N 天」按出发日算：22:21 发、次日 00:49 到就是 +1。
    /// 分钟是现算的（`OdResult::arrive_day_diff`），不再存一份 day。
    #[test]
    fn od_arrival_day_diff_counts_from_the_departure_day() {
        let hit = od_row("G1", "22:21", 1341, "00:49", 1489);
        assert_eq!(hit.arrive_day_diff(), 1);
        assert_eq!(hit.arrive_day(), 2);
        assert_eq!(hit.depart_day(), 1);
        // 同一天到达就不标天。
        let same_day = od_row("G2", "06:30", 390, "11:24", 684);
        assert_eq!(same_day.arrive_day_diff(), 0);
    }

    #[test]
    fn pair_prices_hides_empty_and_keeps_half_steps() {
        assert_eq!(pair_prices(0, 0), None);
        assert_eq!(pair_prices(0, 385).as_deref(), Some("－ / 38.5"));
        assert_eq!(pair_prices(615, 0).as_deref(), Some("61.5 / －"));
        assert_eq!(pair_prices(1365, 1305).as_deref(), Some("136.5 / 130.5"));
    }

    #[test]
    fn uppercase_in_place_keeps_char_count() {
        let mut code = "g1".to_owned();
        uppercase_in_place(&mut code);
        assert_eq!(code, "G1");

        // 已经是小写以外的内容：不动（包括全角、汉字、已经大写的）。
        let mut mixed = "G105".to_owned();
        uppercase_in_place(&mut mixed);
        assert_eq!(mixed, "G105");

        // 全角小写字母也是「一换一」，跟着转。
        let mut wide = "ｇ1".to_owned();
        uppercase_in_place(&mut wide);
        assert_eq!(wide, "Ｇ1");

        // 变长的映射原样保留，光标下标才不会错位。
        let mut sharp = "ß1".to_owned();
        uppercase_in_place(&mut sharp);
        assert_eq!(sharp.chars().count(), 2);
        assert_eq!(sharp, "ß1");
    }

    /// 造一条停站，只把测试关心的字段填上真值。
    fn stop(seq: i64, station: &str, display_train: &str, is_turn: bool) -> Stop {
        Stop {
            seq,
            station: station.to_owned(),
            station_index: seq,
            display_train: display_train.to_owned(),
            platform: String::new(),
            is_turn,
            arrive: "08:00".to_owned(),
            depart: "08:05".to_owned(),
            dwell_min: 5,
            km: 10 * seq,
            day: 1,
            arrive_min: 480,
            depart_min: 485,
        }
    }

    #[test]
    fn badges_mark_train_switch_and_turn_only() {
        let stops = vec![
            stop(1, "北京", "Z322", false),
            stop(2, "天津", "Z322", true),
            stop(3, "济南", "Z323", false),
            stop(4, "南京", "Z323", false),
        ];
        let badges = stop_badges(&stops);
        // 首站不可能是「换车次」；调向是独立标记。
        assert!(badges[0].is_none());
        let turn = badges[1].as_ref().expect("调向站要有标记");
        assert!(turn.turn && turn.switched.is_none());
        // 车次变化标在新车次的第一个站，只比相邻停站。
        let switched = badges[2].as_ref().expect("换车次的站要有标记");
        assert_eq!(switched.switched.as_deref(), Some("Z323"));
        assert!(!switched.turn);
        assert!(badges[3].is_none());
    }

    #[test]
    fn ime_action_follows_field() {
        use crate::ImeAction;
        assert_eq!(
            ime_action_for(egui::Id::unique("od-from")),
            Some(ImeAction::Next)
        );
        for salt in ["od-to", "train", "station"] {
            assert_eq!(
                ime_action_for(egui::Id::unique(salt)),
                Some(ImeAction::Search)
            );
        }
        assert_eq!(ime_action_for(egui::Id::unique("nowhere")), None);
    }

    #[test]
    fn unknown_ticket_defaults_to_dash() {
        assert_eq!(ticket_text(TicketAvailability::Unknown), "—");
    }

    /// 造一条在线行：`prices` / `counts` 按席别给（不传价为 `None`）。
    fn offer_row(
        code: &str,
        prices: &[(SeatClass, i64)],
        counts: &[(SeatClass, &str)],
    ) -> OnlineRow {
        let mut ticket = OnlineTicket {
            code: code.to_owned(),
            ..Default::default()
        };
        for (seat, price) in prices {
            ticket.prices.insert(*seat, *price);
        }
        for (seat, count) in counts {
            ticket.counts.insert(*seat, (*count).to_owned());
        }
        let fare = OnlineFare::from_ticket(&ticket);
        OnlineRow { fare, ticket }
    }

    /// 票价列与余票列必须指向同一个席别：二等无票、一等有票时不能再显示
    /// 「二等 ￥598 / 一等 12」这种对不上的组合。
    #[test]
    fn online_offer_keeps_fare_and_ticket_on_the_same_seat() {
        let mask = SeatMask::for_train("G1", 48); // 高铁：二等 / 一等
        let row = offer_row(
            "G1",
            &[(SeatClass::Ze, 5980), (SeatClass::Zy, 10050)],
            &[(SeatClass::Ze, "无"), (SeatClass::Zy, "12")],
        );
        let offer = online_offer(&row, mask).expect("有价有票就该选出主推席别");
        assert_eq!(offer.seat, SeatClass::Zy, "二等无票时要推到有票的一等");
        assert_eq!(offer.price, Some(10050));
        assert_eq!(offer.availability, TicketAvailability::Count(12));
        match ticket_summary(Some(&row), mask) {
            TicketSummary::Available(seat, av) => {
                assert_eq!(seat, SeatClass::Zy);
                assert_eq!(av, TicketAvailability::Count(12));
            }
            _ => panic!("余票摘要也应该是有一等 12 张"),
        }
        assert_eq!(
            online_lowest_price(&row, "G1", 48),
            Some(10050),
            "路线卡片的最低价也要跟着有票的席别走"
        );

        // 两档都无票：退回最便宜的二等并显示无票。
        let row = offer_row(
            "G1",
            &[(SeatClass::Ze, 5980), (SeatClass::Zy, 10050)],
            &[(SeatClass::Ze, "无"), (SeatClass::Zy, "无")],
        );
        let offer = online_offer(&row, mask).unwrap();
        assert_eq!(offer.seat, SeatClass::Ze);
        assert_eq!(offer.price, Some(5980));
        assert_eq!(offer.availability, TicketAvailability::SoldOut);
        assert!(matches!(
            ticket_summary(Some(&row), mask),
            TicketSummary::SoldOut
        ));

        // 有票但没给价：余票仍显示，票价留空。
        let row = offer_row("G1", &[], &[(SeatClass::Ze, "有")]);
        let offer = online_offer(&row, mask).unwrap();
        assert_eq!(offer.seat, SeatClass::Ze);
        assert_eq!(offer.price, None);
        assert_eq!(offer.availability, TicketAvailability::Available);
    }

    /// 盘上旧缓存只有 `OnlineFare` 里的价、`ticket` 是空壳；卧铺车也不能只看硬座 / 软座。
    #[test]
    fn online_offer_reads_stale_fare_and_sleeper_slots() {
        let row = OnlineRow {
            fare: OnlineFare {
                hard: Some(crate::online::SeatFare {
                    seat: SeatClass::Ze,
                    price: 5980,
                    count: None,
                }),
                ..Default::default()
            },
            ticket: OnlineTicket {
                code: "G1".to_owned(),
                ..Default::default()
            },
        };
        let offer = online_offer(&row, SeatMask::for_train("G1", 48)).unwrap();
        assert_eq!(offer.seat, SeatClass::Ze);
        assert_eq!(offer.price, Some(5980));
        assert_eq!(
            offer.availability,
            TicketAvailability::Unknown,
            "旧缓存不含余票，只能显示票价"
        );

        // 普速车（掩码 15，Z 开头不在高速名单里）只有硬卧有票：票价与余票都要落在硬卧。
        let mask = SeatMask::for_train("Z54", 15);
        let row = offer_row("Z54", &[(SeatClass::Yw, 3045)], &[(SeatClass::Yw, "5")]);
        let offer = online_offer(&row, mask).unwrap();
        assert_eq!(offer.seat, SeatClass::Yw);
        assert_eq!(offer.price, Some(3045));
        assert_eq!(offer.availability, TicketAvailability::Count(5));
    }

    /// 展开明细：每个席别一行「席名 / 价 / 余票」，含商务座等附加席别，不列没数据的。
    #[test]
    fn online_seat_details_list_every_bookable_seat() {
        let row = offer_row(
            "G1",
            &[
                (SeatClass::Ze, 5980),
                (SeatClass::Zy, 10050),
                (SeatClass::Swz, 19950),
            ],
            &[
                (SeatClass::Ze, "有"),
                (SeatClass::Zy, "12"),
                (SeatClass::Swz, "无"),
            ],
        );
        assert_eq!(
            online_seat_details(&row, "G1", 48),
            vec![
                SeatDetail {
                    label: "二等座".to_owned(),
                    price: Some("￥598".to_owned()),
                    ticket: Some("有票".to_owned()),
                },
                SeatDetail {
                    label: "一等座".to_owned(),
                    price: Some("￥1005".to_owned()),
                    ticket: Some("12 张".to_owned()),
                },
                SeatDetail {
                    label: "商务座".to_owned(),
                    price: Some("￥1995".to_owned()),
                    ticket: Some("无票".to_owned()),
                },
            ]
        );

        // 旧缓存只有价、没有余票：仍列出价，余票写 —。
        let row = OnlineRow {
            fare: OnlineFare {
                hard: Some(crate::online::SeatFare {
                    seat: SeatClass::Ze,
                    price: 5980,
                    count: None,
                }),
                ..Default::default()
            },
            ticket: OnlineTicket {
                code: "G1".to_owned(),
                ..Default::default()
            },
        };
        assert_eq!(
            online_seat_details(&row, "G1", 48),
            vec![SeatDetail {
                label: "二等座".to_owned(),
                price: Some("￥598".to_owned()),
                ticket: Some("—".to_owned()),
            }]
        );

        // 普速车的硬卧也要列出来（只给余票没给价时价写 —）。
        let row = offer_row("Z54", &[], &[(SeatClass::Yw, "5")]);
        assert_eq!(
            online_seat_details(&row, "Z54", 15),
            vec![SeatDetail {
                label: "硬卧".to_owned(),
                price: None,
                ticket: Some("5 张".to_owned()),
            }]
        );
    }

    /// 离线展开明细：硬座 / 软座 / 硬卧（带位次顺序）/ 软卧，都标成本地估算。
    #[test]
    fn local_seat_details_list_reference_prices_by_slot() {
        let fare = Fare {
            source: lltdb::fare::FareSource::Normal {
                row: 0,
                km_from: 0,
                km_to: 1000,
            },
            hard: Some(1235),
            soft: Some(2185),
            hard_sleepers: vec![1000, 1100, 1200],
            soft_sleepers: vec![2500, 3000],
            pairs: Vec::new(),
        };
        assert_eq!(
            local_seat_details(&fare, "Z54", 15),
            vec![
                SeatDetail {
                    label: "硬座".to_owned(),
                    price: Some("￥123.5".to_owned()),
                    ticket: None,
                },
                SeatDetail {
                    label: "软座".to_owned(),
                    price: Some("￥218.5".to_owned()),
                    ticket: None,
                },
                SeatDetail {
                    label: "硬卧上/中/下".to_owned(),
                    price: Some("￥100/￥110/￥120".to_owned()),
                    ticket: None,
                },
                SeatDetail {
                    label: "软卧上/下".to_owned(),
                    price: Some("￥250/￥300".to_owned()),
                    ticket: None,
                },
            ]
        );
        // 动车组掩码里没有卧铺位：只列硬座 / 软座。
        let labels: Vec<_> = local_seat_details(&fare, "G1", 48)
            .into_iter()
            .map(|detail| detail.label)
            .collect();
        assert_eq!(labels, vec!["硬座", "软座"]);
    }

    /// 在线时刻表 → 详情：首站没到达、终到站没发车要补成同一刻，跨天要用累计分钟。
    ///
    /// 详情列的「用时」按 `depart_min - arrive_min` 算，漏补一头就会多出负一个小时。
    #[test]
    fn online_detail_fills_missing_clocks_and_accumulates_days() {
        let timetable = lltnet::TrainTimetable {
            train_no: "24000000G10L".to_owned(),
            class_name: "高速动车".to_owned(),
            stops: vec![
                lltnet::OnlineStop {
                    station: "北京南".to_owned(),
                    code: String::new(),
                    arrive: None,
                    depart: Some("20:00".to_owned()),
                    dwell_min: None,
                    day: 1,
                    day_text: "当日到达".to_owned(),
                },
                lltnet::OnlineStop {
                    station: "天津南".to_owned(),
                    code: "G1".to_owned(),
                    arrive: Some("02:30".to_owned()),
                    depart: Some("02:40".to_owned()),
                    dwell_min: Some(10),
                    day: 2,
                    day_text: "次日到达".to_owned(),
                },
                lltnet::OnlineStop {
                    station: "上海虹桥".to_owned(),
                    code: "G1".to_owned(),
                    arrive: Some("05:10".to_owned()),
                    depart: None,
                    dwell_min: None,
                    day: 2,
                    day_text: "次日到达".to_owned(),
                },
            ],
        };
        let date = Date::new(2026, 12, 12).unwrap();
        let detail = online_detail("G1", date, &timetable);

        // 首站：到达按发车补。
        assert_eq!(detail.stops[0].arrive, "20:00");
        assert_eq!(detail.stops[0].arrive_min, 20 * 60);
        assert_eq!(detail.stops[0].depart_min, 20 * 60);
        // 次日：累计分钟 = 1440 + 钟点（排序与「用时」靠它）。
        assert_eq!(detail.stops[1].arrive_min, 24 * 60 + 150);
        assert_eq!(detail.stops[1].depart_min, 24 * 60 + 160);
        assert_eq!(detail.stops[1].dwell_min, 10);
        // 终到站：发车按到达补。
        assert_eq!(detail.stops[2].depart, "05:10");
        assert_eq!(detail.stops[2].depart_min, detail.stops[2].arrive_min);
        // 在线数据没有里程与车站下标，开行区间就写查询那一天。
        assert_eq!(detail.stops[1].km, 0);
        assert_eq!(detail.summary.days, 2);
        assert_eq!(detail.summary.date_from, 20261212);
        assert_eq!(detail.summary.date_to, 20261212);
    }

    /// 站站表里点在线补录行：认得出是哪一趟，且不会误开本地详情。
    ///
    /// 补录行的 `train_index` 全是 `-1`，只能靠光标行取车次号——取错行就会去查
    /// 另一趟车的时刻表，而那个错误只有联网才看得出来。
    #[test]
    fn od_pick_reads_the_clicked_online_row() {
        let local = online_test_hit();
        let mut first = online_test_hit();
        first.train_index = ONLINE_TRAIN_INDEX;
        first.code = "G105".to_owned();
        first.display_train = "G105".to_owned();
        let mut second = first.clone();
        second.code = "G532B".to_owned();
        second.display_train = "G532B".to_owned();
        let rows = [&local, &first, &second];

        assert!(matches!(
            od_pick(Some(7), Some(0), &rows),
            Some(OdPick::Local(7))
        ));
        match od_pick(Some(ONLINE_TRAIN_INDEX), Some(2), &rows) {
            Some(OdPick::Online(code)) => {
                assert_eq!(code, "G532B", "要拿光标那一行的车次号");
            }
            _ => panic!("在线补录行应当开在线详情"),
        }
        // 光标不在补录行上 / 根本没有光标：宁可不做事，也别去查一趟不相干的车。
        assert!(od_pick(Some(ONLINE_TRAIN_INDEX), Some(0), &rows).is_none());
        assert!(od_pick(Some(ONLINE_TRAIN_INDEX), None, &rows).is_none());
        assert!(od_pick(None, Some(1), &rows).is_none());
    }

    #[test]
    fn online_row_uses_online_times_without_local_index() {
        let mut fields = vec![""; 59];
        fields[1] = "预订";
        fields[2] = "24000000G999";
        fields[3] = "G999";
        fields[4] = "VNP";
        fields[5] = "AOH";
        fields[6] = "VNP";
        fields[7] = "AOH";
        fields[8] = "23:30";
        fields[9] = "01:30";
        fields[10] = "02:00";
        fields[13] = "20261212";
        let row = fields.join("|");
        let body = format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"],"map":{{"VNP":"北京南","AOH":"上海虹桥"}}}}}}"#
        );
        let board = lltnet::parse_left_tickets(&body).unwrap();
        let hit = online_od_result(&board.trains[0], Date::new(2026, 12, 12).unwrap()).unwrap();
        assert_eq!(hit.train_index, ONLINE_TRAIN_INDEX);
        assert_eq!(hit.kind, "在线");
        assert_eq!(hit.from_station, "北京南");
        assert_eq!(hit.to_station, "上海虹桥");
        assert_eq!(hit.depart_min, 23 * 60 + 30);
        assert_eq!(hit.duration_min(), 120);
        assert_eq!(hit.arrive_day(), 2);
        assert_eq!(hit.date_from, 20261212);
        assert_eq!(hit.from_station_index, -1);
        assert_eq!(hit.km(), 0);
    }

    #[test]
    fn online_row_keeps_ticket_stations_outside_query_pair() {
        // 12306 按城市返回：查北京丰台→上海松江，板里也有北京南→上海虹桥的车。
        // 这一行不能补成「北京丰台→上海松江」，否则同城查询会出现大量错误重复行。
        let mut fields = vec![""; 59];
        fields[1] = "预订";
        fields[2] = "24000000G531";
        fields[3] = "G531";
        fields[4] = "VNP";
        fields[5] = "AOH";
        fields[6] = "VNP";
        fields[7] = "AOH";
        fields[8] = "06:08";
        fields[9] = "12:04";
        fields[10] = "05:56";
        let row = fields.join("|");
        let body = format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"],"map":{{"VNP":"北京南","AOH":"上海虹桥","FTP":"北京丰台","IMH":"上海松江"}}}}}}"#
        );
        let board = lltnet::parse_left_tickets(&body).unwrap();
        let ticket = &board.trains[0];
        let from_group = vec!["北京丰台".to_owned()];
        let to_group = vec!["上海松江".to_owned()];
        assert!(!online_row_in_groups(ticket, &from_group, &to_group));
        let hit = online_od_result(ticket, Date::new(2026, 12, 12).unwrap()).unwrap();
        assert_eq!(hit.from_station, "北京南");
        assert_eq!(hit.to_station, "上海虹桥");
    }

    /// 站站的车站筛选也要管到在线补录行：查北京→良乡、筛选北京站时，
    /// 北京西站始发的在线车次不能留在结果里。
    #[test]
    fn online_rows_follow_station_filter() {
        let date = Date::new(2026, 12, 12).unwrap();
        let ticket = |code: &str, from: &str| OnlineRow {
            fare: OnlineFare::default(),
            ticket: OnlineTicket {
                code: code.to_owned(),
                from_station_name: from.to_owned(),
                to_station_name: "良乡".to_owned(),
                start_time: "08:00".to_owned(),
                arrive_time: "08:40".to_owned(),
                button_text: "预订".to_owned(),
                ..Default::default()
            },
        };
        let mut online = OnlineQueries::default();
        online.seed_for_test(
            date,
            "北京",
            "良乡",
            vec![ticket("G101", "北京站"), ticket("G102", "北京西站")],
        );
        let keys = [crate::online::Key {
            from: "北京".to_owned(),
            to: "良乡".to_owned(),
            date,
        }];
        let from_group = ["北京站".to_owned(), "北京西站".to_owned()];
        let to_group = ["良乡".to_owned()];
        let rows = LltApp::od_online_rows(
            &online,
            date,
            &[],
            &from_group,
            &to_group,
            &keys,
            Some("北京站"),
            None,
            TrainCodeFilter::new(),
        );
        assert_eq!(rows.len(), 1, "筛选北京站只该留下北京站始发的在线车次");
        assert_eq!(rows[0].code, "G101");
        assert_eq!(rows[0].from_station, "北京站");
        let rows = LltApp::od_online_rows(
            &online,
            date,
            &[],
            &from_group,
            &to_group,
            &keys,
            Some("北京西站"),
            Some("良乡"),
            TrainCodeFilter::new(),
        );
        assert_eq!(rows.len(), 1, "出发站 / 到达站都匹配时仍应保留在线车次");
        assert_eq!(rows[0].code, "G102");
    }

    #[test]
    fn filter_choices_follow_present_classes_and_letters() {
        let rows = [
            od_row("G1", "08:00", 480, "09:00", 540),
            od_row("D2", "08:10", 490, "09:10", 550),
            od_row("C3", "08:20", 500, "09:20", 560),
            od_row("S4", "08:30", 510, "09:30", 570),
        ];
        let choices = filter_choices(rows.iter());
        assert_eq!(
            choices.classes,
            vec![
                TrainClass::HighSpeed,
                TrainClass::Regular,
                TrainClass::Suburban
            ]
        );
        assert_eq!(choices.letters, vec!['C', 'D', 'G', 'S']);
        assert!(choices.has_choices());

        // 只有一种等级 / 一个字头时没有可筛项。
        let only_g = [od_row("G5", "08:00", 480, "09:00", 540)];
        let choices = filter_choices(only_g.iter());
        assert!(!choices.has_choices());
    }

    #[test]
    fn online_rows_follow_code_filter() {
        let date = Date::new(2026, 12, 12).unwrap();
        let ticket = |code: &str| OnlineRow {
            fare: OnlineFare::default(),
            ticket: OnlineTicket {
                code: code.to_owned(),
                from_station_name: "北京南".to_owned(),
                to_station_name: "上海虹桥".to_owned(),
                start_time: "08:00".to_owned(),
                arrive_time: "12:00".to_owned(),
                button_text: "预订".to_owned(),
                ..Default::default()
            },
        };
        let mut online = OnlineQueries::default();
        online.seed_for_test(
            date,
            "北京南",
            "上海虹桥",
            vec![ticket("G101"), ticket("D102")],
        );
        let keys = [crate::online::Key {
            from: "北京南".to_owned(),
            to: "上海虹桥".to_owned(),
            date,
        }];
        let from_group = ["北京南".to_owned()];
        let to_group = ["上海虹桥".to_owned()];
        let mut filter = TrainCodeFilter::new();
        filter.classes.select(TrainClass::HighSpeed, true);
        let rows = LltApp::od_online_rows(
            &online,
            date,
            &[],
            &from_group,
            &to_group,
            &keys,
            None,
            None,
            filter,
        );
        assert_eq!(rows.len(), 1, "选高速只保留 G 字头在线车次");
        assert_eq!(rows[0].code, "G101");

        let mut filter = TrainCodeFilter::new();
        filter.letter.select(Some('d'));
        let rows = LltApp::od_online_rows(
            &online,
            date,
            &[],
            &from_group,
            &to_group,
            &keys,
            None,
            None,
            filter,
        );
        assert_eq!(rows.len(), 1, "选 D 字头只保留 D 字头在线车次");
        assert_eq!(rows[0].code, "D102");
    }

    #[test]
    fn online_code_matches_direction_variants() {
        let hit = OdResult {
            train_index: 1,
            code: "Z132/Z133".to_owned(),
            display_train: "Z133".to_owned(),
            ..online_test_hit()
        };
        assert!(od_matches_code(&hit, "Z133"));
        assert!(od_matches_code(&hit, "Z132"));
        assert!(!od_matches_code(&hit, "Z134"));

        let hit = OdResult {
            train_index: 2,
            code: "C5225/C5228B".to_owned(),
            display_train: "C5225".to_owned(),
            ..online_test_hit()
        };
        assert!(od_matches_code(&hit, "C5228"));
        assert!(od_matches_code(&hit, "C5225"));
        assert!(!od_matches_code(&hit, "C5229"));
    }

    /// 2026-12-28 车次改革：K/T 晋身动车组，席别掩码要按 32/16/64/8 读。
    #[test]
    fn seat_mask_follows_train_code_reform() {
        let emu = 0x0030; // 二等座 + 一等座
        assert!(SeatMask::for_train("K1234", emu).shows(FareSlot::Hard));
        assert!(SeatMask::for_train("T1234", emu).shows(FareSlot::Soft));
        assert!(SeatMask::for_train("X1", emu).shows(FareSlot::Hard));
        // 旧判定会把 K/T 当普速，拿 0x0001 去查硬座位——动车掩码里不该有这一位。
        assert!(!SeatMask::for_train("K1234", 0x0001).shows(FareSlot::Hard));
        // 普速新字头 V/N 仍按旧位读。
        assert!(SeatMask::for_train("V1234", 0x0001).shows(FareSlot::Hard));
        assert!(SeatMask::for_train("N1234", 0x0002).shows(FareSlot::Soft));
    }

    #[test]
    fn fare_sort_keeps_missing_prices_last() {
        let hit = OdResult {
            train_index: 1,
            code: "G1".to_owned(),
            display_train: "G1".to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            depart: "06:30".to_owned(),
            depart_min: 390,
            from_km: 0,
            arrive: "11:24".to_owned(),
            arrive_min: 684,
            to_km: 1318,
            from_station: "北京南".to_owned(),
            from_station_index: 1,
            to_station: "上海虹桥".to_owned(),
            to_station_index: 2,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            seat_mask: 0xFFFF,
            state: lltdb::date::RunState::Running,
        };
        let asc = SortState {
            key: SortKey::Fare,
            desc: false,
        };
        let desc = SortState {
            key: SortKey::Fare,
            desc: true,
        };
        let priced = od_sort_key(&hit, asc, Some(5530));
        let missing = od_sort_key(&hit, asc, None);
        assert_eq!(priced, (false, 5530));
        assert_eq!(missing, (true, 0));
        // 降序只翻转价格，缺价行仍然排在最后。
        assert_eq!(od_sort_key(&hit, desc, Some(5530)), (false, -5530));
        assert_eq!(od_sort_key(&hit, desc, None), (true, 0));
        assert!(missing > priced);
        assert!(od_sort_key(&hit, desc, None) > od_sort_key(&hit, desc, Some(5530)));
        // 「票价」只在在线查询打开时出现在 chips 里。
        assert!(
            !od_sort_options(false)
                .iter()
                .any(|(key, _)| *key == SortKey::Fare)
        );
        assert!(
            od_sort_options(true)
                .iter()
                .any(|(key, _)| *key == SortKey::Fare)
        );
    }

    #[test]
    fn keyboard_index_moves_and_clamps() {
        // 没有光标：向下从第一行开始，向上从最后一行开始。
        assert_eq!(keyboard_index(5, None, 1, None), Some(0));
        assert_eq!(keyboard_index(5, None, -1, None), Some(4));
        // 普通移动与翻页。
        assert_eq!(keyboard_index(5, Some(2), 1, None), Some(3));
        assert_eq!(keyboard_index(5, Some(2), -1, None), Some(1));
        assert_eq!(keyboard_index(50, Some(10), 9, None), Some(19));
        // 越界夹住，不绕回。
        assert_eq!(keyboard_index(5, Some(4), 1, None), Some(4));
        assert_eq!(keyboard_index(5, Some(0), -1, None), Some(0));
        assert_eq!(keyboard_index(5, Some(1), 99, None), Some(4));
        // Home / End。
        assert_eq!(keyboard_index(5, Some(3), 0, Some(0)), Some(0));
        assert_eq!(keyboard_index(5, Some(1), 0, Some(4)), Some(4));
        assert_eq!(keyboard_index(5, Some(1), 0, Some(99)), Some(4));
        // 空表。
        assert_eq!(keyboard_index(0, None, 1, None), None);
    }

    fn summary(date_from: i64, date_to: i64) -> TrainSummary {
        TrainSummary {
            index: 1,
            code: "X1".to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            total_km: 0,
            days: 1,
            date_from,
            date_to,
            rule_index: None,
            type_id: None,
        }
    }

    #[test]
    fn run_state_honours_period() {
        // 周期 7 天、掩码 0b1111：前四天开行，后三天停开。
        let on = lltdb::date::RunState::Running;
        let off = lltdb::date::RunState::Stopped;
        assert_eq!(
            lltdb::date::run_state(20261101, 20261130, 20261101, 7, 15),
            on
        );
        assert_eq!(
            lltdb::date::run_state(20261101, 20261130, 20261104, 7, 15),
            on
        );
        assert_eq!(
            lltdb::date::run_state(20261101, 20261130, 20261105, 7, 15),
            off
        );
        assert_eq!(
            lltdb::date::run_state(20261101, 20261130, 20261108, 7, 15),
            on
        );
        // 查询日期跨过区间两端。
        assert_eq!(
            lltdb::date::run_state(20261101, 20261130, 20261031, 7, 15),
            lltdb::date::RunState::NotYet
        );
        assert_eq!(
            lltdb::date::run_state(20261101, 20261130, 20261201, 7, 15),
            lltdb::date::RunState::Expired
        );
    }

    /// 日期后的星期「周五」必须整块不折行。
    ///
    /// 以前默认逐字折行，窄窗/左栏剩余宽度不足时会把「周 / 五」拆成两行，
    /// 抬头行高跟着塌掉；现在剩余宽度不够时整块由 `horizontal_wrapped` 挪到下一行。
    #[test]
    fn weekday_label_never_splits_between_characters() {
        fn visit(shape: &egui::Shape, f: &mut impl FnMut(&egui::epaint::TextShape)) {
            match shape {
                egui::Shape::Text(text) => f(text),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        visit(shape, f);
                    }
                }
                _ => {}
            }
        }
        for width in [96.0, 112.0, 124.0, 132.0, 144.0, 160.0, 188.0, 224.0] {
            let ctx = egui::Context::default();
            theme::install(&ctx, theme::Pointer::Mouse);
            let mut date = from_ymd(20261225).expect("2026-12-25 应为合法日期");
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 120.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                                date_picker(ui, &mut date, "weekday_test");
                            });
                        },
                    );
                });
            });
            // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();
            let mut weekday_rows = None;
            for clipped in &output.shapes {
                visit(&clipped.shape, &mut |text| {
                    if text.galley.text() == weekday_cn(date) {
                        weekday_rows = Some(text.galley.rows.len());
                    }
                });
            }
            assert_eq!(
                weekday_rows,
                Some(1),
                "宽 {width} 点时星期应完整成一块、不拆字"
            );
        }
    }

    #[test]
    fn month_shifts_across_year() {
        assert_eq!(shift_month(202612, 1), 202701);
        assert_eq!(shift_month(202601, -1), 202512);
        assert_eq!(shift_month(202611, 0), 202611);
        assert_eq!(shift_month(202601, 12), 202701);
    }

    #[test]
    fn plan_arrow_points_are_centered() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(30.0, 24.0));
        for next in [true, false] {
            let pts = plan_arrow_points(rect, next);
            let xs = pts.map(|p| p.x);
            let ys = pts.map(|p| p.y);
            let min_x = xs.into_iter().fold(f32::INFINITY, f32::min);
            let max_x = xs.into_iter().fold(f32::NEG_INFINITY, f32::max);
            let min_y = ys.into_iter().fold(f32::INFINITY, f32::min);
            let max_y = ys.into_iter().fold(f32::NEG_INFINITY, f32::max);
            assert!((min_x + max_x) * 0.5 - rect.center().x < 1e-4);
            assert!((min_y + max_y) * 0.5 - rect.center().y < 1e-4);
            let tip_x = if next { max_x } else { min_x };
            assert!(
                if next {
                    tip_x > rect.center().x
                } else {
                    tip_x < rect.center().x
                },
                "箭头尖端方向应随按钮朝向变化"
            );
        }
    }

    /// 桌面端与手机端一致：开行计划月历直接内嵌在杂项下方，不再只画一行入口等弹窗。
    #[test]
    fn desktop_extras_embeds_run_plan_calendar() {
        fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let render = |available: bool, width: f32| -> (Vec<String>, i64, f32) {
            let ctx = egui::Context::default();
            theme::install(&ctx, theme::Pointer::Mouse);
            let mut train = summary(20261101, 20261130);
            train.rule_index = Some(1);
            let rules = std::collections::HashMap::from([(
                1,
                TrainRule {
                    period: 7,
                    mask: 15,
                },
            )]);
            let mut month = 0;
            let mut link = None;
            let used_width = std::cell::Cell::new(0.0_f32);
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 520.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            let mut plan = RunPlan {
                                rules: &rules,
                                month: &mut month,
                                available,
                            };
                            extras_ui(
                                ui,
                                &train,
                                &TrainExtras::default(),
                                &[],
                                20261110,
                                &mut link,
                                &mut plan,
                            );
                            used_width.set(ui.min_rect().width());
                        },
                    );
                });
            });
            // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();
            let mut labels = Vec::new();
            for clipped in &output.shapes {
                collect_text(&clipped.shape, &mut labels);
            }
            (labels, month, used_width.get())
        };

        let (labels, month, used_width) = render(true, 520.0);
        assert_eq!(month, 202611, "月历应按查询日期落在 2026 年 11 月");
        assert!(
            used_width >= 520.0 - 0.5,
            "月历应铺满详情栏宽度：{used_width}"
        );
        assert!(
            labels.iter().any(|label| label == "开行计划"),
            "桌面杂项下方应直接画出开行计划月历：{labels:?}"
        );
        assert!(
            labels.iter().any(|label| label == "2026 年 11 月"),
            "月历抬头应直接显示月份：{labels:?}"
        );
        let plan_index = labels
            .iter()
            .position(|label| label == "开行计划")
            .expect("应画出开行计划标题");
        let window_index = labels
            .iter()
            .position(|label| label == "开行 2026-11-01 ~ 2026-11-30")
            .expect("开行区间应画在开行计划下方");
        assert!(
            window_index > plan_index,
            "开行区间应位于开行计划下方：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "查看"),
            "桌面不该再保留「开行计划 查看」入口：{labels:?}"
        );

        let (labels, _, _) = render(false, 320.0);
        assert!(
            !labels.iter().any(|label| label == "开行计划"),
            "在线时刻表没有开行计划，不该画月历：{labels:?}"
        );
        assert!(
            !labels
                .iter()
                .any(|label| label == "开行 2026-11-01 ~ 2026-11-30"),
            "在线时刻表不画开行计划，也不画开行区间：{labels:?}"
        );
    }

    #[test]
    fn running_window_is_inclusive() {
        let train = summary(20261124, 20261125);
        assert!(!train.runs_on(20261123));
        assert!(train.runs_on(20261124));
        assert!(train.runs_on(20261125));
        assert!(!train.runs_on(20261126));
    }

    /// 触摸屏 / 桌面第一次点进已有文字的查询框都全选：紧接着打字是替换而不是追加。
    #[test]
    fn first_click_selects_existing_query_text_for_replacement() {
        struct QueryState {
            text: String,
        }
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(320.0, 120.0),
            QueryState {
                text: "北京南".to_owned(),
            },
            |ui, state| {
                ui.add_space(8.0);
                query_field(ui, "test_query", None, &mut state.text, "出发站", 180.0);
            },
        );
        // TextInput 的可见文字存在 value，placeholder 是「出发站」；按角色找输入框。
        let input = harness.get_by_role(egui::Role::TextInput);
        input.click();
        harness.run();
        harness
            .get_by_role(egui::Role::TextInput)
            .type_text("上海虹桥");
        harness.run();
        assert_eq!(
            harness.state().text,
            "上海虹桥",
            "点进已有内容的输入框应先全选，下一段输入替换原文而不是拼在后面"
        );
    }

    #[test]
    fn startup_date_drops_past_saved_dates() {
        // 默认读系统时钟（测试里所有日期都相对它构造）；场景脚本可用 LLT_TODAY 固定。
        let today = clock::today();
        let shift = |days: i64| {
            today
                .checked_add(jiff::Span::new().days(days))
                .expect("日期加减失败")
        };
        // 配置缺失：今天。
        assert_eq!(startup_date(None), today);
        // 今天与未来日期：原样保留。
        assert_eq!(startup_date(Some(shift(0))), today);
        assert_eq!(startup_date(Some(shift(7))), shift(7));
        // 早于今天：包括昨天在内一律回到今天。
        assert_eq!(startup_date(Some(shift(-1))), today);
        assert_eq!(startup_date(Some(shift(-2))), today);
        assert_eq!(startup_date(Some(shift(-90))), today);
    }
}

/// 在线时刻表 → 详情 / 列集合的换算（纯逻辑，不碰库与网络）。
#[cfg(test)]
mod online_train_tests {
    use super::*;
    use lltnet::OnlineStop;

    fn stop(station: &str, arrive: Option<&str>, depart: Option<&str>, day: i64) -> OnlineStop {
        OnlineStop {
            station: station.to_owned(),
            code: "V3472".to_owned(),
            arrive: arrive.map(str::to_owned),
            depart: depart.map(str::to_owned),
            dwell_min: None,
            day,
            day_text: String::new(),
        }
    }

    fn timetable() -> TrainTimetable {
        let mut middle = stop("南京", Some("01:09"), Some("01:17"), 2);
        middle.dwell_min = Some(8);
        TrainTimetable {
            train_no: "56000V347200".to_owned(),
            class_name: "快速".to_owned(),
            stops: vec![
                // 始发站：12306 不给到达时刻。
                stop("杭州", None, Some("19:09"), 1),
                middle,
                // 终到站：12306 不给发车时刻。
                stop("连云港东", Some("08:17"), None, 2),
            ],
        }
    }

    #[test]
    fn detail_fills_missing_terminus_times() {
        let date = Date::new(2026, 12, 10).unwrap();
        let detail = online_detail("V3472", date, &timetable());
        assert_eq!(detail.summary.index, ONLINE_TRAIN_INDEX);
        assert_eq!(detail.summary.code, "V3472");
        assert_eq!(detail.summary.kind, "快速");
        assert_eq!(detail.summary.first, "杭州");
        assert_eq!(detail.summary.last, "连云港东");
        assert_eq!(detail.summary.days, 2);
        // 在线数据只有一个日期，开行区间就写查询那一天。
        assert_eq!(detail.summary.date_from, ymd(date));
        assert_eq!(detail.summary.date_to, ymd(date));
        assert_eq!(detail.stops.len(), 3);
        // 首站到达 = 发车、终到发车 = 到达（本地数据就是这个口径），
        // 否则「用时」按 `arrive_min - depart_min` 会算成负的。
        assert_eq!(detail.stops[0].arrive, "19:09");
        assert_eq!(detail.stops[0].depart, "19:09");
        assert_eq!(detail.stops[2].depart, "08:17");
        assert_eq!(detail.stops[0].arrive_min, 19 * 60 + 9);
        assert_eq!(detail.stops[2].arrive_min, 1440 + 8 * 60 + 17);
        // 在线没有里程与站台。
        assert!(
            detail
                .stops
                .iter()
                .all(|stop| stop.km == 0 && stop.platform.is_empty())
        );
        assert_eq!(detail.stops[1].dwell_min, 8);
        assert_eq!(detail.stops[2].seq, 3);
    }

    #[test]
    fn detail_falls_back_to_the_queried_code() {
        let mut timetable = timetable();
        timetable.stops[1].code.clear();
        let detail = online_detail("v3472", Date::new(2026, 12, 10).unwrap(), &timetable);
        // 站名旁的「车次变化」标记只比 `display_train`：缺了就退回查询用的车次号。
        assert_eq!(detail.stops[1].display_train, "v3472");
        assert_eq!(detail.stops[0].display_train, "V3472");
    }

    /// 手上那份在线详情只能给同一趟车、同一天：12306 的时刻表是按日期查的。
    #[test]
    fn cached_detail_must_match_both_train_and_date() {
        let date = Date::new(2026, 12, 10).unwrap();
        let detail = online_detail("V3472", date, &timetable());
        let fresh = TrainLookup::default();
        // 车次页查过、后来本地命中被 `cancel` 掉的那份：还能拿来直接开详情。
        assert!(
            cached_online_detail(&fresh, &fresh, Some(&detail), "v3472", date).is_some(),
            "同一趟车、同一天：应当用手上那份"
        );
        // 换一天要重查，不能拿这天的停站冒充那天（在线结果只覆盖查询那一天）。
        assert!(
            cached_online_detail(
                &fresh,
                &fresh,
                Some(&detail),
                "V3472",
                Date::new(2026, 12, 11).unwrap()
            )
            .is_none()
        );
        // 换车次同理。
        assert!(cached_online_detail(&fresh, &fresh, Some(&detail), "V3473", date).is_none());
        // 什么都没有（刚点开站站补录行）→ `None`，该去问 12306。
        assert!(cached_online_detail(&fresh, &fresh, None, "V3472", date).is_none());
    }

    #[test]
    fn stop_columns_drop_what_the_api_does_not_have() {
        use columns::StopColumn as Col;
        // 默认（用户没挑过）：在线那五列。
        assert_eq!(online_stop_columns(None), ONLINE_STOP_COLUMNS.to_vec());
        // 挑了里程 / 两种均速：过滤掉；剩下的照用户顺序。
        assert_eq!(
            online_stop_columns(Some(&[
                Col::Day,
                Col::Km,
                Col::Station,
                Col::Speed,
                Col::IntervalSpeed,
            ])),
            vec![Col::Day, Col::Station]
        );
        // 只挑了在线没有的列：回到默认，而不是画一张空表。
        assert_eq!(
            online_stop_columns(Some(&[Col::Km, Col::Speed, Col::IntervalSpeed])),
            ONLINE_STOP_COLUMNS.to_vec()
        );
    }

    #[test]
    fn local_detail_keeps_the_picked_columns() {
        use columns::StopColumn as Col;
        // 回归：本地车次必须照用户勾的画（之前把本地也传成 `None`，列设置看着像失效）。
        assert_eq!(
            stop_table_columns(false, Some(&[Col::Station, Col::Dwell])),
            Some(vec![Col::Station, Col::Dwell])
        );
        // 没勾过 → `None`，交回 `Col::auto(宽度)` 自动挑。
        assert_eq!(stop_table_columns(false, None), None);
        // 在线：里程 / 均速滤掉。
        assert_eq!(
            stop_table_columns(
                true,
                Some(&[Col::Km, Col::Arrive, Col::Day, Col::IntervalSpeed])
            ),
            Some(vec![Col::Arrive, Col::Day])
        );
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 在给定的 context 里跑一帧列清单，返回画出来的文字与文字图元。
    fn show_columns(
        ctx: &egui::Context,
        picked: &mut Option<Vec<columns::StopColumn>>,
        all: &[columns::StopColumn],
        input: egui::RawInput,
    ) -> (Vec<String>, Vec<egui::epaint::TextShape>) {
        let mut output = ctx.run_ui(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(240.0, 600.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        column_list(
                            ui,
                            "test_columns",
                            picked,
                            Vec::new(),
                            all,
                            columns::StopColumn::spec,
                            true,
                        );
                    },
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 `TexturesDelta` 在 drop 时 panic。
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let labels = texts
            .iter()
            .map(|text| text.galley.text().to_owned())
            .collect();
        (labels, texts)
    }

    fn fresh_context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        ctx
    }

    /// 点清单里某一列（位置取自上一帧的文字图元）。
    fn click_column(
        picked: &mut Option<Vec<columns::StopColumn>>,
        all: &[columns::StopColumn],
        label: &str,
    ) {
        let ctx = fresh_context();
        let (labels, texts) = show_columns(&ctx, picked, all, egui::RawInput::default());
        let row = texts
            .iter()
            .find(|text| text.galley.text() == label)
            .unwrap_or_else(|| panic!("列清单里没有「{label}」：{labels:?}"));
        let pos = row.visual_bounding_rect().center();
        let press = |pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(pos), press(true), press(false)],
            ..Default::default()
        };
        show_columns(&ctx, picked, all, input);
    }

    /// 回归：在线时刻表的列清单里不出现里程 / 累计均速 / 区间均速，本地那份也不被改。
    #[test]
    fn online_column_list_hides_columns_without_data() {
        use columns::StopColumn as Col;
        let mut picked = Some(vec![Col::Station, Col::Arrive, Col::Km, Col::Day]);
        let ctx = fresh_context();
        let (labels, _) = show_columns(
            &ctx,
            &mut picked,
            ONLINE_STOP_COLUMNS,
            egui::RawInput::default(),
        );
        assert!(
            labels.iter().any(|label| label == "车站"),
            "清单里应有车站：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "里程"),
            "在线没有里程，不该列出来：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "累计均速"),
            "在线没有累计均速，不该列出来：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "区间均速"),
            "在线没有区间均速，不该列出来：{labels:?}"
        );
        // 只是不列出来，用户为本地车次存的那份不能被改。
        assert_eq!(
            picked,
            Some(vec![Col::Station, Col::Arrive, Col::Km, Col::Day])
        );
    }

    /// 在线详情里改列：改的是能画的那几列，里程（本地才有）留在配置里。
    #[test]
    fn online_column_toggle_keeps_unavailable_columns() {
        use columns::StopColumn as Col;
        let mut picked = Some(vec![
            Col::Station,
            Col::Arrive,
            Col::Km,
            Col::Day,
            Col::Dwell,
        ]);
        click_column(&mut picked, ONLINE_STOP_COLUMNS, "停留");
        assert_eq!(
            picked,
            Some(vec![Col::Station, Col::Arrive, Col::Day, Col::Km])
        );
    }
}

#[cfg(test)]
mod coast_tests {
    use super::*;

    /// 每帧走一遍，返回累计位移与帧数。
    fn coast(velocity: f32, dt: f32, kinetic: egui::style::KineticScrollStyle) -> (f32, u32) {
        let (mut velocity, mut total, mut frames) = (velocity, 0.0, 0);
        while let Some((delta, decayed)) = coast_step(velocity, dt, kinetic) {
            total += delta;
            velocity = decayed;
            frames += 1;
            assert!(frames < 100_000, "滑行没能停下来");
        }
        (total, frames)
    }

    /// 总滑行距离就是「松手速度 × 衰减时间」，且换帧率不该变——这条对着
    /// egui 的 `AxisPhysics::step` 的注释（`coast distance = v₀ × decay_time`）。
    #[test]
    fn coast_distance_matches_velocity_times_decay() {
        let kinetic = egui::style::KineticScrollStyle::default();
        for velocity in [200.0, 1_000.0, 4_000.0] {
            let (slow, _) = coast(velocity, 1.0 / 30.0, kinetic);
            let (normal, _) = coast(velocity, 1.0 / 60.0, kinetic);
            let (fast, _) = coast(velocity, 1.0 / 144.0, kinetic);
            let expected = velocity * kinetic.decay_time;
            for (label, actual) in [("30fps", slow), ("60fps", normal), ("144fps", fast)] {
                let err = (actual - expected).abs() / expected;
                assert!(
                    err < 0.01,
                    "{label} 下 {velocity} 点/秒滑了 {actual}，期望约 {expected}"
                );
            }
        }
    }

    /// 符号跟着手指：往下划（正速度）内容往下走，往上划反过来；两者对称。
    #[test]
    fn coast_keeps_drag_direction() {
        let kinetic = egui::style::KineticScrollStyle::default();
        let (down, _) = coast(800.0, 1.0 / 60.0, kinetic);
        let (up, _) = coast(-800.0, 1.0 / 60.0, kinetic);
        assert!(down > 0.0, "往下划的滑行位移应为正，实际 {down}");
        assert!(up < 0.0, "往上划的滑行位移应为负，实际 {up}");
        assert!((down + up).abs() < 0.01, "两个方向应对称：{down} / {up}");
    }

    /// 关掉惯性（`decay_time = 0`）、速度小到滑不出 `stop_distance`、松手时速度为 0，
    /// 都不该再滚。
    #[test]
    fn coast_stops_when_disabled_or_negligible() {
        let default = egui::style::KineticScrollStyle::default();
        let off = egui::style::KineticScrollStyle {
            decay_time: 0.0,
            ..default
        };
        assert!(
            coast_step(1_000.0, 1.0 / 60.0, off).is_none(),
            "关掉惯性不该滑"
        );
        assert!(
            coast_step(0.0, 1.0 / 60.0, default).is_none(),
            "速度为 0 不该滑"
        );
        // 滑行距离 = v × decay_time，默认 stop_distance 0.5 → 速度低于 1 点/秒就停。
        let slow = default.stop_distance / default.decay_time;
        assert!(
            coast_step(slow * 0.99, 1.0 / 60.0, default).is_none(),
            "滑不出 stop_distance 就该停"
        );
        assert!(
            coast_step(slow * 1.01, 1.0 / 60.0, default).is_some(),
            "刚超过阈值还该继续滑"
        );
    }
}
