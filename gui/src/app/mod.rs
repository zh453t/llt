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
use crate::history::{History, OdQuery};
use crate::online::{OnlineFare, OnlineQueries, OnlineRow};
use crate::route;
use crate::train_online::{State as OnlineTrainState, TrainLookup, is_valid_code};
use crate::{columns, config, fonts, i18n, theme};
use llt_i18n::{Key as TrKey, Locale, text as ui_text};
use lltdb::date::{date_window, date_ymd, from_ymd, ymd};
use lltdb::extras::{DiningCar, Duty, DutySegment, StationSelection, ViaPoint};
use lltdb::fare::{Fare, FareQuery, yuan};
use lltdb::filter::{TrainClass, TrainCodeFilter, TrainCodeRow, train_letter};
use lltdb::transfer::{TransferPlan, TransferQuery};
use lltdb::{Db, OdResult, StationStop, Stop, TrainDetail, TrainRule, TrainSummary};
use lltnet::{FareSlot, OnlineTicket, SeatClass, TicketAvailability, TrainTimetable};

mod cells;
mod columns_picker;
mod detail;
mod fare;
mod resize;
mod sort;
mod stops;
mod table;
mod via;

#[cfg(test)]
mod test_support;

use self::cells::*;
use self::columns_picker::*;
use self::detail::*;
use self::fare::*;
use self::resize::*;
use self::sort::*;
use self::stops::*;
use self::table::*;
use self::via::*;

pub(crate) use self::cells::{
    action_button_ui, centered_text_atoms, chip_button_ui, empty_state, link_cell,
};
pub(crate) use self::fare::{
    SeatDetail, leg_ticket_summary, local_seat_details, online_lowest_price, online_seat_details,
    ticket_badge,
};
pub(crate) use self::sort::{
    SortKey, SortState, now_minute, od_display_code, sort_chips, sort_chips_labeled,
};
pub(crate) use self::table::table_keys;

const OD_RESULT_LIMIT: usize = 500;
/// 路线视图里接几次中转：一次（与 12306 同口径）；核心支持更多，见 `lltdb::transfer`。
const OD_TRANSFER_STOPS: usize = 1;
/// 中转候选取多少套：结果按发车时间截，取小了会把下午的车全切掉。
const OD_TRANSFER_LIMIT: usize = 500;
/// 输入/点击停止多久之后才落盘：逐键写盘既浪费，也会把半截输入写进配置。
const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);
/// 查询停顿多久才记作一条搜索历史：避免把逐键输入的半截前缀（`G` / `G1` / `G12`）
/// 塞进历史；按 Enter、挑候选站或点历史项时立即记录，不等这段去抖。
const HISTORY_SETTLE: Duration = Duration::from_millis(1200);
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
fn rail_with_detail_fits(width: f32, locale: Locale) -> bool {
    width
        >= theme::rail_min_width(locale) + theme::DETAIL_MIN_WIDTH + theme::SPLIT_MIN_CONTENT_WIDTH
}

/// 桌面左栏开场的宽度：拖过就用配置里存的宽度（夹回可拖范围），没拖过按窗口宽度的比例算；
/// 两者都要让出 `max_width` 的上限。非中文界面的最小宽度见 `theme::RAIL_MIN_WIDTH_INTL`。
fn resolved_rail_width(available: f32, saved: Option<u16>, max_width: f32, locale: Locale) -> f32 {
    let min = theme::rail_min_width(locale);
    let width = match saved {
        Some(width) => f32::from(width).clamp(min, theme::RAIL_RESIZE_MAX_WIDTH),
        None => (available * theme::RAIL_WIDTH_RATIO).clamp(min, theme::rail_max_width(locale)),
    };
    width.min(max_width.max(min)).max(min)
}
/// 读系统栏缩进的最小间隔：软键盘、导航栏、旋转屏幕都会改它，但不必逐帧过 JNI。
const INSET_PROBE_INTERVAL: Duration = Duration::from_millis(150);

// 系统栏缩进用 `egui::epaint::MarginF32`（4 个 f32），**不要**用 `egui::Margin`：
// 后者字段是 `i8`，手机上软键盘能有 350 多点高，换算时会被截断到 127，
// 底栏就停在键盘后面不动。`MarginF32` 还自带 `Rect - MarginF32` 与 `sum()`。

/// 界面或数据任一侧需要日文字形时都装日文字族（日文数据 + 英文界面也能正确显示汉字）。
fn font_locale(locale: Locale, data_locale: Locale) -> Locale {
    if locale == Locale::Ja || data_locale == Locale::Ja {
        Locale::Ja
    } else {
        locale
    }
}

/// 标签页的文案与焦点规则。可写入配置的那份定义在 [`config::Tab`]（带 serde + 默认值）。
impl Tab {
    fn label(self, locale: Locale) -> &'static str {
        match self {
            Tab::Od => ui_text(TrKey::TabOd, locale),
            Tab::Train => ui_text(TrKey::TabTrain, locale),
            Tab::Station => ui_text(TrKey::TabStation, locale),
            Tab::Data => ui_text(TrKey::TabSettings, locale),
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

/// 设置页的栏目（宽屏导航与窄屏顺序共用同一份清单）。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SettingsSection {
    #[default]
    Appearance,
    Tables,
    Startup,
    History,
    Data,
    About,
}

impl SettingsSection {
    const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Tables,
        Self::Startup,
        Self::History,
        Self::Data,
        Self::About,
    ];

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Appearance => ui_text(TrKey::SettingsAppearance, locale),
            Self::Tables => ui_text(TrKey::SettingsTables, locale),
            Self::Startup => ui_text(TrKey::SettingsStartup, locale),
            Self::History => ui_text(TrKey::SettingsHistory, locale),
            Self::Data => ui_text(TrKey::SettingsData, locale),
            Self::About => ui_text(TrKey::SettingsAbout, locale),
        }
    }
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
    fn next_label(self, locale: Locale) -> &'static str {
        match self {
            OdView::Table => ui_text(TrKey::SwitchToRoute, locale),
            OdView::Route => ui_text(TrKey::SwitchToTable, locale),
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
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::AppFilter)).weak());
        if active {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if chip_button_ui(
                    ui,
                    false,
                    meta(i18n::tr(ui.ctx(), TrKey::AppClearFilter)),
                    theme::chip_min_width(),
                )
                .clicked()
                {
                    clear = true;
                }
            });
        }
    });
    clear
}

/// 车次类型按钮的本地化文案（`lltdb::filter::TrainClass::label` 是 canonical 中文）。
fn train_class_label(class: TrainClass, locale: Locale) -> &'static str {
    match class {
        TrainClass::HighSpeed => ui_text(TrKey::LibTrainClassHighSpeed, locale),
        TrainClass::Regular => ui_text(TrKey::LibTrainClassRegular, locale),
        TrainClass::Suburban => ui_text(TrKey::LibTrainClassSuburban, locale),
    }
}

/// 日期后面的星期标签（`lltdb::date::weekday_cn` 是 canonical 中文）。
fn weekday_label(date: Date, locale: Locale) -> &'static str {
    match date.weekday() {
        jiff::civil::Weekday::Monday => ui_text(TrKey::LibWeekdayMon, locale),
        jiff::civil::Weekday::Tuesday => ui_text(TrKey::LibWeekdayTue, locale),
        jiff::civil::Weekday::Wednesday => ui_text(TrKey::LibWeekdayWed, locale),
        jiff::civil::Weekday::Thursday => ui_text(TrKey::LibWeekdayThu, locale),
        jiff::civil::Weekday::Friday => ui_text(TrKey::LibWeekdayFri, locale),
        jiff::civil::Weekday::Saturday => ui_text(TrKey::LibWeekdaySat, locale),
        jiff::civil::Weekday::Sunday => ui_text(TrKey::LibWeekdaySun, locale),
    }
}

/// 「X / G / T / K / C」这种字头提示文案。
fn letters_text(letters: &[char]) -> String {
    letters
        .iter()
        .map(char::to_string)
        .collect::<Vec<_>>()
        .join(" / ")
}

/// 量出一段文字在给定字体下的排版宽度（用来给自适应宽度的按钮留够热区）。
fn measured_text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.ctx().fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// 类型筛选按钮的宽度：标签列至少满足 chip 最小热区，也放得下英文 / 日文的
/// 本地化类型名，避免按钮文字撑出分配区、压到后面的字头 chip。
fn class_toggle_width(ui: &Ui, label: &str, locale: Locale) -> f32 {
    let padding = ui.spacing().button_padding.x * 2.0;
    let text_width = measured_text_width(ui, label, theme::meta_font());
    filter_base_label_width(locale).max(text_width + padding)
}

/// 筛选面板标签列的兜底宽度：短标签列与 chip 最小热区取宽者。
///
/// 触摸下类型按钮本身也要 40 点宽，标签格跟着放宽，后面的 chip 才能对齐。
fn filter_base_label_width(locale: Locale) -> f32 {
    theme::rail_label_width(locale).max(theme::chip_min_width())
}

/// 车次类型标签列宽度：按结果里出现的类型名（含按钮内边距）取最宽者；
/// 同一面板里的「出发 / 到达 / 车站」标签格共用它，保证所有 chip 从同一条竖线开始。
fn filter_label_width(ui: &Ui, choices: &FilterChoices, locale: Locale) -> f32 {
    choices
        .classes
        .iter()
        .filter(|class| {
            class
                .prefixes()
                .iter()
                .any(|letter| choices.letters.contains(letter))
        })
        .map(|class| class_toggle_width(ui, train_class_label(*class, locale), locale))
        .fold(filter_base_label_width(locale), f32::max)
}

/// 单个字头 chip（可多选）：默认选中；点一下取消 / 补选这个字头。
fn letter_filter_chip_ui(ui: &mut Ui, filter: &mut TrainCodeFilter, letter: char) -> bool {
    let active = filter.contains_letter(letter);
    let tip = if active {
        i18n::tr(ui.ctx(), TrKey::AppToggleLetterOff).replace("{letter}", &letter.to_string())
    } else {
        i18n::tr(ui.ctx(), TrKey::AppToggleLetterOn).replace("{letter}", &letter.to_string())
    };
    if chip_button_ui(
        ui,
        active,
        RichText::new(letter.to_string()).size(theme::FONT_META),
        theme::chip_min_width(),
    )
    .on_hover_text(tip)
    .clicked()
    {
        filter.toggle_letter(letter);
        true
    } else {
        false
    }
}

/// 车次类型 / 字头筛选：每个类型单独一行，该类型的字头前缀跟在后面。
///
/// ```text
/// 高速   G  C          ← 默认全选；点「高速」= 取消这一行全部字头，再点恢复
/// 普速   D  Z
/// 市郊   S
/// ```
///
/// 没有「全部」按钮：进入查询时所有类型 / 字头默认选中（等于不筛选）；取消的类型与
/// 字头可多选，取并集排除。类型按钮只是这一行字头的分组开关，类内仍可单独取消 / 补选。
/// 只有结果里实际出现过的类型与字头才会列出来；不属于三大类的其它首字母收进「其他」行。
fn code_filter_rows_ui(ui: &mut Ui, filter: &mut TrainCodeFilter, choices: &FilterChoices) -> bool {
    let mut changed = false;
    let locale = i18n::locale(ui.ctx());
    let row_letters = |class: &TrainClass| -> Vec<char> {
        class
            .prefixes()
            .iter()
            .copied()
            .filter(|prefix| choices.letters.contains(prefix))
            .collect()
    };
    // 类型标签列和「其他」行共用一列宽：至少能放下本地化类型名，并满足 chip 最小热区。
    let label_width = filter_label_width(ui, choices, locale);
    for class in &choices.classes {
        // 只列结果里出现过的字头，按该类型的前缀顺序（高速：X/G/T/K/C）排。
        let letters = row_letters(class);
        if letters.is_empty() {
            continue;
        }
        let row_changed = ui
            .scope(|ui| {
                // x 间距沿用调用方：桌面紧凑面板用 GAP_XS，触摸弹窗用更松的间距。
                ui.spacing_mut().item_spacing.y = theme::GAP_XS;
                ui.horizontal_wrapped(|ui| {
                    let all_selected = letters.iter().all(|letter| filter.contains_letter(*letter));
                    let class_label = train_class_label(*class, locale);
                    let tip = if all_selected {
                        i18n::tr(ui.ctx(), TrKey::AppClassToggleOff)
                            .replace("{class}", class_label)
                            .replace("{letters}", &letters_text(&letters))
                    } else {
                        i18n::tr(ui.ctx(), TrKey::AppClassToggleOn)
                            .replace("{class}", class_label)
                            .replace("{letters}", &letters_text(&letters))
                    };
                    // 类型按钮占住标签列，后面的字头 chip 才能和「出发 / 到达」等行对齐。
                    let toggle = ui
                        .allocate_ui_with_layout(
                            egui::vec2(label_width, ui.spacing().interact_size.y),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                chip_button_ui(
                                    ui,
                                    all_selected,
                                    RichText::new(class_label).size(theme::FONT_META),
                                    label_width,
                                )
                                .on_hover_text(tip)
                            },
                        )
                        .inner;
                    let mut changed = false;
                    if toggle.clicked() {
                        filter.select_letters(&letters, !all_selected);
                        changed = true;
                    }
                    for letter in letters {
                        changed |= letter_filter_chip_ui(ui, filter, letter);
                    }
                    changed
                })
                .inner
            })
            .inner;
        changed |= row_changed;
    }
    let others: Vec<char> = choices
        .letters
        .iter()
        .copied()
        .filter(|letter| TrainClass::from_prefix(*letter).is_none())
        .collect();
    if !others.is_empty() {
        let row_changed = ui
            .scope(|ui| {
                ui.spacing_mut().item_spacing.y = theme::GAP_XS;
                ui.horizontal_wrapped(|ui| {
                    form_label_cell(ui, i18n::tr(ui.ctx(), TrKey::AppFilterOther), label_width);
                    let mut changed = false;
                    for letter in others {
                        changed |= letter_filter_chip_ui(ui, filter, letter);
                    }
                    changed
                })
                .inner
            })
            .inner;
        changed |= row_changed;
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
    /// 已经解析出来的界面语言（每帧文案按它取）。
    locale: Locale,
    /// 已经解析出来的数据语言（站名 / 线路 / 车种等内容的显示语言）。
    data_locale: Locale,
    /// 界面语言偏好（落盘在 `ui.locale`）；`System` 时按 `system_language` 解析。
    locale_choice: config::LocaleChoice,
    /// 数据语言偏好（落盘在 `data.locale`）。
    data_locale_choice: config::DataLocaleChoice,
    /// 启动时从平台探到的系统语言标签，缓存一次，改「跟随系统」时不再过 JNI/注册表。
    system_language: Option<String>,
    /// 界面缩放（1.0 = 100%）：字号、按钮、间距一起放大。
    ui_scale: f32,
    /// 表格行高百分比（90–180），和 `ui_scale` 相乘：行高 = 基准 × 百分比 × 缩放。
    row_percent: u16,
    /// 配置里的渲染后端（`render.backend`），改了下次启动生效。
    gpu_backend: config::GpuBackend,
    /// 启动时读到的渲染后端：和 `gpu_backend` 不同时提示「重启后生效」。
    gpu_backend_at_start: config::GpuBackend,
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
    /// 桌面竖屏左栏拖出来的宽度（逻辑点，落盘在 `ui.rail_width`）；`None` = 按比例自适应。
    rail_width: Option<u16>,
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
    /// 定制中转的方案（按侧栏里的换乘站 / 接续条件现查，和自动中转分开存）。
    custom_transfers: Vec<TransferPlan>,
    /// 定制中转方案是否与当前条件同步。
    custom_transfers_ready: bool,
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
    /// 站站查询解析出的 canonical 出发 / 到达标题（组名或站名），用于历史与提示。
    od_from_resolved: Option<String>,
    od_to_resolved: Option<String>,
    od_truncated: bool,
    /// 站站查询的提示 / 报错（站名未解析、出发到达同城、无直达车次等）。
    ///
    /// 只在结果区的空状态（或定制页面的提示）里画一次，不在侧栏 / 输入区重复。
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
    /// 站站结果表当前光标指向的行身份：排序变化后按它找回用户选中的那一趟。
    od_cursor_key: Option<OdRowKey>,
    /// 车站结果表当前光标指向的行身份。
    station_cursor_key: Option<StationRowKey>,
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
    /// 从「发现新数据」的「更新」跳进设置页时，下一次绘制直接把「数据」小节滚到眼前。
    focus_data_section: bool,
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
    /// 焦点换到另一个输入框后还要补几次「弹键盘」：egui 换焦点会 interrupt_ime，
    /// egui-winit 随之 set_ime_allowed(false)+(true)，Android 上先收后弹，
    /// 而「弹」会被系统忽略（焦点在我们的桥 View 上），所以要自己补一次。
    /// 同一输入框上的再次点按不走这里，由 `ImeBridge::keep_shown` 同步处理。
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

    /// 三个查询页的最近查询（落盘在 `history` 段）。
    history: History,
    /// 等用户停手后再记历史的那一页；`None` = 没有待记录的有效查询。
    history_pending: Option<Tab>,
    /// 最近一次有效查询改动的时间，配合 [`HISTORY_SETTLE`]。
    history_pending_at: Option<Instant>,
}

impl LltApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        db_path: PathBuf,
        config_path: PathBuf,
        platform: crate::Platform,
    ) -> Self {
        // 系统语言只探一次并缓存；没有平台探针（测试 / 特殊构造）时回落中文。
        let system_language = platform
            .system_locale
            .as_ref()
            .and_then(|probe| probe.language_tag());
        // 配置读取失败只降级，不阻断启动：提示按初始界面语言输出。
        let initial_locale =
            config::load_ui_locale(&config_path).resolve(system_language.as_deref());
        let (settings, config_warning) = config::load_with_locale(&config_path, initial_locale);
        let locale_choice = settings.ui.locale;
        let data_locale_choice = settings.data.locale;
        let locale = locale_choice.resolve(system_language.as_deref());
        let data_locale = data_locale_choice.resolve(locale);
        fonts::install(
            &cc.egui_ctx,
            &platform.font_dirs,
            font_locale(locale, data_locale),
        );
        i18n::install(&cc.egui_ctx, locale, data_locale);
        theme::install(&cc.egui_ctx, platform.pointer);
        // 输入法上屏发生在别的线程：先把界面句柄交给它，它才催得动帧。
        if let Some(ime) = &platform.ime {
            ime.attach_context(&cc.egui_ctx);
        }
        // 系统切深浅色也一样：不催一帧，界面空闲时不会去问新的值。
        if let Some(system_theme) = &platform.system_theme {
            system_theme.attach_context(&cc.egui_ctx);
        }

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
        let gpu_backend = settings.render.backend;
        let data_page = crate::data::DataPage::new(platform.dirs.clone(), platform.files.clone());
        let history = settings.history.clone();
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
            locale,
            data_locale,
            locale_choice,
            data_locale_choice,
            system_language,
            ui_scale,
            row_percent,
            gpu_backend,
            gpu_backend_at_start: gpu_backend,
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
            rail_width: settings.ui.rail_width,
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
            custom_transfers: Vec::new(),
            custom_transfers_ready: false,
            od_fares: route::FareTable::new(),
            route_state: route::RouteState::default(),
            od_from_stations: Vec::new(),
            od_to_stations: Vec::new(),
            od_from_resolved: None,
            od_to_resolved: None,
            od_truncated: false,
            od_message: None,
            selected: None,
            table_cursor: TableCursor::default(),
            od_cursor_key: None,
            station_cursor_key: None,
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
            focus_data_section: false,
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
            history,
            history_pending: None,
            history_pending_at: None,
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
        // egui 换焦点会 `Memory::request_focus` → `interrupt_ime`，egui-winit 收到后
        // 就在帧末 `set_ime_allowed(false)` + `(true)`：Android 上等于先收键盘，
        // 「再弹」又被系统忽略（焦点在我们的桥 View 上）。所以换框之后补两次 show
        // （跨过那一帧的 hide）。
        //
        // 同一输入框上的再次点按（挪光标）焦点没变，但 egui 0.38 仍会为新按下调
        // `interrupt_ime`；Android 16+ 已让 `HIDE_IMPLICIT_ONLY` 失效，这次开关会真的
        // 收起键盘。走 `keep_shown` 在本帧同步标记抖动，由平台侧在 insets 回调里
        // 立刻补回，不再等 40 ms 后的补弹（那会看到键盘收下又弹出）。
        let focused = ctx.memory(|memory| memory.focused());
        // `TextEdit` 是在**按下**那一帧（不是松手的 click）为新按下调 `interrupt_ime` 的，
        // 所以要在 pressed 帧同步标记抖动，赶在帧末 winit 的 `set_ime_allowed(false)` 之前。
        let pressed = ctx.input(|input| input.pointer.any_pressed());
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
        } else if focused.is_some() && pressed {
            ime.keep_shown();
        }
        if focused.is_some() && self.ime_reshow > 0 {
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
                locale: self.locale_choice,
                rail_width: self.rail_width,
            },
            train: config::TrainSettings {
                query: self.train_query.clone(),
                date: Some(self.dates.train),
            },
            station: config::StationSettings {
                query: canonical_query(&self.station_query, self.station_board_for.as_deref()),
                fuzzy: self.station_fuzzy,
                date: Some(self.dates.station),
            },
            od: config::OdSettings {
                from: canonical_query(&self.od_from, self.od_from_resolved.as_deref()),
                to: canonical_query(&self.od_to, self.od_to_resolved.as_deref()),
                fuzzy: self.od_fuzzy,
                online: self.online_enabled,
                date: Some(self.dates.od),
            },
            detail: config::DetailSettings {
                via_stations_only: self.via_stations_only,
            },
            data: config::DataSettings {
                check_on_startup: self.check_updates_on_startup,
                locale: self.data_locale_choice,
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
            render: config::RenderSettings {
                backend: self.gpu_backend,
            },
            history: self.history.clone(),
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
                self.error = Some(
                    ui_text(TrKey::AppSaveConfigFailed, self.locale)
                        .replace("{path}", &self.config_path.display().to_string())
                        .replace("{err}", &err.to_string()),
                );
            }
        } else {
            self.save_failed = false;
        }
        // 无论成功与否都记作「已处理」，否则失败时会每 500 ms 重试一次。
        self.persisted = snapshot.clone();
    }

    // ------------------------------------------------------------ 搜索历史

    /// 当前页可记入历史的那一条有效查询；无效或还没解析出来时返回 `None`。
    fn history_entry(&self, tab: Tab) -> Option<HistoryEntry> {
        match tab {
            Tab::Train => {
                let code = normalize_code(&self.train_query);
                (!code.is_empty()).then_some(HistoryEntry::Train(code))
            }
            // 车站页只记真正解析到车站 / 同城组的输入，错字不污染历史。
            Tab::Station => self
                .station_board_for
                .as_ref()
                .map(|title| HistoryEntry::Station(title.clone())),
            // 站站页只记两站都已解析且不是同一同城组的站对；记 canonical 名，切语言历史仍有效。
            Tab::Od => self.od_plan_query.as_ref().map(|_| {
                HistoryEntry::Od(OdQuery {
                    from: self
                        .od_from_resolved
                        .clone()
                        .unwrap_or_else(|| normalize_station(&self.od_from)),
                    to: self
                        .od_to_resolved
                        .clone()
                        .unwrap_or_else(|| normalize_station(&self.od_to)),
                })
            }),
            Tab::Data => None,
        }
    }

    fn history_entries(&self, tab: Tab) -> Vec<HistoryEntry> {
        match tab {
            Tab::Train => self
                .history
                .train
                .iter()
                .cloned()
                .map(HistoryEntry::Train)
                .collect(),
            Tab::Station => self
                .history
                .station
                .iter()
                .cloned()
                .map(HistoryEntry::Station)
                .collect(),
            Tab::Od => self
                .history
                .od
                .iter()
                .cloned()
                .map(HistoryEntry::Od)
                .collect(),
            Tab::Data => Vec::new(),
        }
    }

    /// 一次有效查询改动后重置记历史的去抖：停手 [`HISTORY_SETTLE`] 再记。
    fn schedule_history(&mut self, ctx: &egui::Context, tab: Tab) {
        if self.history_entry(tab).is_none() {
            self.history_pending = None;
            self.history_pending_at = None;
            return;
        }
        self.history_pending = Some(tab);
        self.history_pending_at = Some(Instant::now());
        // 停手后没有输入事件就不会再画下一帧，这里补一次唤醒（`settle_history` 到点记下）。
        ctx.request_repaint_after(HISTORY_SETTLE);
    }

    /// 立刻记下当前页的有效查询（Enter、挑候选、点历史项时走这条）。
    fn commit_history(&mut self, tab: Tab) {
        if let Some(entry) = self.history_entry(tab) {
            entry.push_into(&mut self.history);
        }
        if self.history_pending == Some(tab) {
            self.history_pending = None;
            self.history_pending_at = None;
        }
    }

    /// 帧首检查去抖是否到点；没到就补一次重绘，保证停手后一定会记下。
    fn settle_history(&mut self, ctx: &egui::Context) {
        let Some(tab) = self.history_pending else {
            return;
        };
        let Some(since) = self.history_pending_at else {
            return;
        };
        let elapsed = since.elapsed();
        if elapsed >= HISTORY_SETTLE {
            self.commit_history(tab);
        } else {
            ctx.request_repaint_after(HISTORY_SETTLE - elapsed);
        }
    }

    /// 关窗前把还没到点的那一条补记上，交给 `on_exit` 的快照写盘。
    fn flush_pending_history(&mut self) {
        if let Some(tab) = self.history_pending.take() {
            self.history_pending_at = None;
            if let Some(entry) = self.history_entry(tab) {
                entry.push_into(&mut self.history);
            }
        }
    }

    /// 点历史项：填回输入框、立即查询，并把这一条提到最前。
    fn apply_history(&mut self, entry: &HistoryEntry) {
        match entry {
            HistoryEntry::Train(code) => {
                self.train_query = code.clone();
                self.refresh_train_search();
            }
            HistoryEntry::Station(name) => {
                self.station_query = name.clone();
                self.refresh_station();
            }
            HistoryEntry::Od(query) => {
                self.od_from = query.from.clone();
                self.od_to = query.to.clone();
                self.refresh_od();
            }
        }
        entry.push_into(&mut self.history);
        self.history_pending = None;
        self.history_pending_at = None;
    }

    /// 处理「历史」下拉里点中的那一条或「清空」。
    fn apply_history_popup_action(
        &mut self,
        ctx: &egui::Context,
        tab: Tab,
        action: HistoryPopupAction,
    ) {
        match action {
            HistoryPopupAction::Clear => self.history.clear(),
            HistoryPopupAction::Pick(index) => {
                if let Some(entry) = self.history_entries(tab).get(index).cloned() {
                    self.apply_history(&entry);
                }
            }
        }
        if theme::pointer() == theme::Pointer::Touch {
            // 点完历史就收起软键盘，把屏幕还给结果表。
            ctx.memory_mut(|memory| memory.stop_text_input());
        }
        self.focus_request = Some(self.focus_field(tab));
    }

    /// 历史下拉开着的这一帧：↑/↓ 移动高亮、Enter 选中、Esc 收起。
    ///
    /// 与 `suggestion_keys` 同样要在画输入框**之前**消费按键，否则方向键会先被
    /// 结果表 / 焦点导航吃掉。
    fn poll_history_keys(&mut self, ctx: &egui::Context) {
        let tab = self.tab;
        let popup_id = history_popup_id(tab);
        if !egui::Popup::is_id_open(ctx, popup_id) {
            return;
        }
        let items = self.history_entries(tab);
        if items.is_empty() {
            return;
        }
        let highlight_id = popup_id.with("highlight");
        let mut highlight = ctx
            .data(|data| data.get_temp::<usize>(highlight_id))
            .unwrap_or(0)
            .min(items.len() - 1);
        let mut moved = false;
        let mut picked = None;
        let mut escape = false;
        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                highlight = (highlight + 1) % items.len();
                moved = true;
            }
            if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                highlight = (highlight + items.len() - 1) % items.len();
                moved = true;
            }
            if input.consume_key(Modifiers::NONE, Key::Enter) {
                picked = Some(items[highlight].clone());
            }
            if input.consume_key(Modifiers::NONE, Key::Escape) {
                escape = true;
            }
        });
        ctx.data_mut(|data| {
            data.insert_temp(highlight_id, highlight);
            if moved {
                data.insert_temp(popup_id.with("moved"), true);
            }
        });
        if escape {
            egui::Popup::close_id(ctx, popup_id);
        }
        if let Some(entry) = picked {
            egui::Popup::close_id(ctx, popup_id);
            ctx.memory_mut(|memory| memory.stop_text_input());
            self.apply_history(&entry);
        }
        if moved || escape {
            ctx.request_repaint();
        }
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
                    error = Some(
                        ui_text(TrKey::AppTrainQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    );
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
            match db.station_suggestions_in(&query, self.data_locale, STATION_SUGGESTIONS) {
                Ok(rows) => suggestions = rows,
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppStationQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
            }
            if self.station_fuzzy {
                match db.same_city_selection_in(&query, self.data_locale) {
                    Ok(selection) => fuzzy_selection = selection,
                    Err(err) => {
                        error = Some(
                            ui_text(TrKey::AppSameCityQueryFailed, self.locale)
                                .replace("{err}", &err.to_string()),
                        )
                    }
                }
            } else {
                match db.find_station_in(&query) {
                    Ok(Some(name)) => match db.station_index(&name) {
                        Ok(Some(index)) => exact_station = Some((name, index)),
                        Ok(None) => {}
                        Err(err) => {
                            error = Some(
                                ui_text(TrKey::AppStationQueryFailed, self.locale)
                                    .replace("{err}", &err.to_string()),
                            )
                        }
                    },
                    Ok(None) => {}
                    Err(err) => {
                        error = Some(
                            ui_text(TrKey::AppStationQueryFailed, self.locale)
                                .replace("{err}", &err.to_string()),
                        )
                    }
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
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppStationBoardFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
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
        self.custom_transfers.clear();
        self.custom_transfers_ready = false;
        self.route_state.custom.message = None;
        self.od_plan_query = None;
        self.od_from_stations.clear();
        self.od_to_stations.clear();
        self.od_from_resolved = None;
        self.od_to_resolved = None;
        self.od_truncated = false;
        self.od_message = None;
        self.od_missing = None;
        self.od_suggestions.clear();
        self.od_filter_from = None;
        self.od_filter_to = None;
        self.od_filter_code.clear();
        self.od_filter_open = false;
        self.filter_sheet_open = false;
        self.close_custom_sheet();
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
                match db.station_suggestions_in(&from, self.data_locale, 8) {
                    Ok(rows) => self.od_suggestions = rows,
                    Err(err) => {
                        self.error = Some(
                            ui_text(TrKey::AppStationQueryFailed, self.locale)
                                .replace("{err}", &err.to_string()),
                        )
                    }
                }
            }
            return;
        }

        let Some(db) = &self.db else { return };

        let mut error = None;
        let mut from_selection = None;
        let mut to_selection = None;
        if self.od_fuzzy {
            match db.same_city_selection_in(&from, self.data_locale) {
                Ok(selection) => from_selection = selection,
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppSameCityQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
            }
            match db.same_city_selection_in(&to, self.data_locale) {
                Ok(selection) => to_selection = selection,
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppSameCityQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
            }
        } else {
            match db.find_station_in(&from) {
                Ok(Some(name)) => match db.station_index(&name) {
                    Ok(Some(index)) => {
                        from_selection = Some(StationSelection::single(index, name));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        error = Some(
                            ui_text(TrKey::AppStationQueryFailed, self.locale)
                                .replace("{err}", &err.to_string()),
                        )
                    }
                },
                Ok(None) => {}
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppStationQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
            }
            match db.find_station_in(&to) {
                Ok(Some(name)) => match db.station_index(&name) {
                    Ok(Some(index)) => {
                        to_selection = Some(StationSelection::single(index, name));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        error = Some(
                            ui_text(TrKey::AppStationQueryFailed, self.locale)
                                .replace("{err}", &err.to_string()),
                        )
                    }
                },
                Ok(None) => {}
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppStationQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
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
                ui_text(TrKey::AppOdStationNotFoundFuzzy, self.locale).replace("{query}", query)
            } else {
                ui_text(TrKey::AppOdStationNotFound, self.locale).replace("{query}", query)
            });
            match db.station_suggestions_in(query, self.data_locale, 8) {
                Ok(rows) => self.od_suggestions = rows,
                Err(err) => {
                    self.error = Some(
                        ui_text(TrKey::AppStationQueryFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
            }
            return;
        }
        let (Some(from_selection), Some(to_selection)) = (from_selection, to_selection) else {
            return;
        };
        let from_title = from_selection.title;
        let to_title = to_selection.title;
        self.od_from_resolved = Some(from_title.clone());
        self.od_to_resolved = Some(to_title.clone());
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
            self.od_message = Some(ui_text(TrKey::AppOdSameStation, self.locale).to_owned());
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
                    self.od_message = Some(
                        ui_text(TrKey::AppOdNoDirect, self.locale)
                            .replace(
                                "{from}",
                                llt_i18n::data::place(self.data_locale, &from_title),
                            )
                            .replace("{to}", llt_i18n::data::place(self.data_locale, &to_title)),
                    );
                }
            }
            Err(err) => {
                self.error = Some(
                    ui_text(TrKey::AppOdQueryFailed, self.locale)
                        .replace("{err}", &err.to_string()),
                )
            }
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
            Err(err) => {
                self.error = Some(
                    ui_text(TrKey::AppTransferQueryFailed, self.locale)
                        .replace("{err}", &err.to_string()),
                )
            }
        }
    }

    /// 定制中转的站名候选：输入变了才查库，组名在前、车站名在后。
    fn sync_custom_suggestions(&mut self) {
        let raw = self.route_state.custom.station.clone();
        if raw == self.route_state.custom.suggestions_for {
            return;
        }
        let suggestions = route::custom_suggestions(self.db.as_ref(), &raw, self.data_locale);
        self.route_state.custom.suggestions = suggestions;
        self.route_state.custom.suggestions_for = raw;
    }

    /// 定制中转：按当前表单条件（换乘站 + 同城勾选 + 第二程等级 / 车次 / 发车窗口 +
    /// 最低时限）现查一次；换乘站留空时不限制换乘站，其余条件照常生效。
    ///
    /// 换乘站按「北京 = 同城多站，北京南 = 单站」解析；单站固定同站换乘，
    /// 多站才看表单里的「同城」勾选。`min_wait` 对同站与同城异站都生效；
    /// 过滤条件交给 `lltdb::transfer::LegFilter` 在搜索剪枝前生效，不在 GUI 事后筛。
    fn refresh_custom_transfers(&mut self) {
        self.custom_transfers_ready = true;
        self.custom_transfers.clear();
        self.route_state.custom.message = None;
        let station_query = normalize_station(&self.route_state.custom.station);
        // `None` 表示换乘站留空：不设 `mid_filter`，也不要求指定站。
        let resolved_station = if station_query.is_empty() {
            self.route_state.custom.resolved = None;
            self.route_state.custom.resolved_multi = false;
            None
        } else {
            let resolved = self.db.as_ref().and_then(|db| {
                resolve_custom_station(db, &station_query, self.locale, self.data_locale)
            });
            let Some((indices, label, multi)) = resolved else {
                self.route_state.custom.resolved = None;
                self.route_state.custom.resolved_multi = false;
                self.route_state.custom.message = Some(
                    ui_text(TrKey::AppTransferStationNotFound, self.locale)
                        .replace("{station_query}", &station_query),
                );
                return;
            };
            self.route_state.custom.resolved = Some(label);
            self.route_state.custom.resolved_multi = multi;
            Some((indices, multi))
        };

        let outcome = {
            let Some(db) = self.db.as_ref() else {
                return;
            };
            let Some(plan) = self.od_plan_query.as_ref() else {
                return;
            };
            let custom = &self.route_state.custom;
            let mut request = TransferQuery::new(&plan.from, &plan.to, plan.date);
            request.max_wait = Some(self.route_state.max_wait_min());
            request.min_wait = custom.min_wait_min.max(0);
            request.max_transfers = 1;
            request.min_transfers = 1;
            // 指定具体单站时只允许同站换乘，避免「指定北京南却从北京西上车」；
            // 换乘站留空时没有绑站，按顶部勾选决定要不要跨站（默认允许，同路线视图）。
            request.allow_cross_station = match resolved_station.as_ref() {
                Some((_, multi)) => custom.same_city && *multi,
                None => custom.same_city,
            };
            request.mid_filter = resolved_station
                .as_ref()
                .map(|(indices, _)| indices.clone());
            request.depart_after = 0;
            request.limit = OD_TRANSFER_LIMIT;
            request.max_per_first_leg = route::TRANSFER_FETCH_PER_FIRST_LEG;
            let filter = route::custom_leg_filter(custom);
            request.leg_filters = vec![None, Some(filter)];
            db.transfer_search(&request)
        };
        match outcome {
            Ok((plans, _)) => self.custom_transfers = plans,
            Err(err) => {
                self.route_state.custom.message = Some(
                    ui_text(TrKey::AppCustomTransferFailed, self.locale)
                        .replace("{err}", &err.to_string()),
                );
            }
        }
    }

    /// 定制条件是否全部处于默认（等价于自动路线视图的筛选条件）。
    fn custom_is_default(&self) -> bool {
        !self.route_state.custom.has_conditions()
    }

    /// 定制中转没有方案时的提示文案；条件均为默认时与路线视图的空状态一致。
    fn custom_empty_message(&self) -> String {
        if let Some(message) = &self.route_state.custom.message {
            return message.clone();
        }
        if self.od_plan_query.is_none() {
            return self
                .od_message
                .clone()
                .unwrap_or_else(|| ui_text(TrKey::AppCustomNeedStations, self.locale).to_owned());
        }
        let min_wait = self.route_state.custom.min_wait_min.max(0);
        let max_wait_min = self.route_state.max_wait_min();
        if min_wait > max_wait_min {
            return ui_text(TrKey::AppCustomWaitTooLong, self.locale)
                .replace("{min_wait}", &min_wait.to_string())
                .replace("{max_wait}", &self.route_state.max_wait_hours().to_string());
        }
        let station_query = normalize_station(&self.route_state.custom.station);
        if station_query.is_empty() {
            let place = |name: &str| llt_i18n::data::place(self.data_locale, name).to_owned();
            let from = self
                .od_from_resolved
                .as_deref()
                .map(place)
                .unwrap_or_else(|| place(self.od_from.trim()));
            let to = self
                .od_to_resolved
                .as_deref()
                .map(place)
                .unwrap_or_else(|| place(self.od_to.trim()));
            return if self.custom_is_default() {
                ui_text(TrKey::AppNoOdPlanDefault, self.locale)
                    .replace("{from}", &from)
                    .replace("{to}", &to)
            } else {
                ui_text(TrKey::AppNoOdPlanCustom, self.locale)
                    .replace("{from}", &from)
                    .replace("{to}", &to)
            };
        }
        let station = self
            .route_state
            .custom
            .resolved
            .as_deref()
            .unwrap_or(station_query.as_str());
        ui_text(TrKey::AppNoTransferAtStation, self.locale).replace("{station}", station)
    }

    /// 定制模式的结果路线。
    ///
    /// 条件全是默认（换乘站 / 车次留空且没有额外限制）时，连同直达一起列，
    /// 与默认路线视图完全一致；一旦加了任何定制条件，直达不再符合「定制中转」，
    /// 只列定制查询得到的换乘方案。
    fn custom_routes(&self) -> Vec<route::Route> {
        let mut routes = if self.custom_is_default() {
            route::from_od_results(&self.od_results, &self.od_fares)
        } else {
            Vec::new()
        };
        routes.extend(
            self.custom_transfers
                .iter()
                .map(|plan| route::Route::from_plan(plan, &self.od_fares)),
        );
        routes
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
        for plan in self.od_transfers.iter().chain(self.custom_transfers.iter()) {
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
                Err(err) => {
                    error = Some(
                        ui_text(TrKey::AppTrainDetailFailed, self.locale)
                            .replace("{err}", &err.to_string()),
                    )
                }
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
        if self.tab != tab {
            // 离开某页前把这一页还有效的查询立即记进历史，不用等去抖。
            self.commit_history(self.tab);
        }
        self.tab = tab;
        self.filter_sheet_open = false;
        self.close_custom_sheet();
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
        let theme_key = if ui.visuals().dark_mode {
            TrKey::Light
        } else {
            TrKey::Dark
        };
        // 顶栏右侧按钮 / 标签的自然宽度：版本号放不下时整段省掉，不要把
        // `Data 2027-01-03` 从中间截开或压在按钮底下（`Sides::extend` 会溢出）。
        let button_w = |text: &str| {
            text_width(ui, text, egui::FontId::proportional(theme::FONT_META))
                + 2.0 * ui.spacing().button_padding.x
                + 2.0
        };
        let gap = ui.spacing().item_spacing.x;
        // 触摸屏：标签页在底栏（见 `body`），顶栏变成这一页的抬头——
        // 「← 上一处 + 页名 + 正在看什么」，应用名与数据版本只对桌面有意义
        // （版本在设置页「当前数据」里），主题开关也在设置页，都从手机上撤掉。
        if touch {
            let title = self.tab_title();
            let version = self
                .data_version
                .map(|version| llt_i18n::data_version(self.locale, &date_ymd(version)));
            let back_label = (self.tab == Tab::Station)
                .then(|| self.return_point.as_ref().map(|point| point.label.clone()))
                .flatten();
            let mut right = 0.0;
            if self.tab != Tab::Data {
                right += button_w(i18n::tr(ui.ctx(), TrKey::PickerButton));
            }
            if self.tab == Tab::Od {
                if right > 0.0 {
                    right += gap;
                }
                right += button_w(self.od_view.next_label(self.locale));
            }
            let back_width = back_label
                .as_deref()
                .map(|label| button_w(&format!("← {label}")) + theme::GAP_XS)
                .unwrap_or(0.0);
            let label_available = (width - right - gap - back_width).max(0.0);
            let (job, _) = fitted_header_job(
                ui,
                title,
                title_size,
                version
                    .as_deref()
                    .map(|version| (version, theme::mono_font())),
                label_available,
            );
            let screen = self.safe_screen(ui.ctx());
            ui.scope(|ui| {
                // 36 点足够手指点中，也省下 8 点给表格。
                ui.spacing_mut().interact_size.y = theme::header_height();
                let (go_back, ()) = egui::Sides::new()
                    .height(theme::header_height())
                    .shrink_left()
                    .truncate()
                    .show(
                        ui,
                        |ui| {
                            let mut clicked = false;
                            if let Some(label) = back_label.as_deref() {
                                clicked = ui
                                    .add(egui::Button::new(meta(format!("← {label}"))))
                                    .on_hover_text(
                                        i18n::tr(ui.ctx(), TrKey::AppBackTo)
                                            .replace("{label}", label),
                                    )
                                    .clicked();
                                ui.add_space(theme::GAP_XS);
                            }
                            ui.add(egui::Label::new(job).truncate());
                            clicked
                        },
                        |ui| {
                            // 右上角是「列设置」（原来浅色按钮的位置）：触屏没有右键表头，
                            // 「先配好列再查」全靠这颗常驻按钮；站站页旁边还有一颗「路线 / 表格」。
                            self.header_columns(ui, screen);
                            self.od_view_switch(ui);
                        },
                    );
                if go_back {
                    self.go_back();
                }
            });
            return;
        }

        // 一行：品牌 + 数据版本（一段富文本，同一条中心线）+ 右侧主题 / 库名。
        let rail_toggle_label = (width >= WIDE_MIN_WIDTH
            && self.tab != Tab::Data
            && (!self.detail_open() || rail_with_detail_fits(width, self.locale)))
        .then(|| {
            if self.rail_collapsed {
                i18n::tr(ui.ctx(), TrKey::AppRailCollapsed)
            } else {
                i18n::tr(ui.ctx(), TrKey::AppRailExpanded)
            }
        });
        let file_name = (width > 980.0).then(|| {
            self.db_path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.db_path.display().to_string())
        });
        let mut right = button_w(ui_text(theme_key, self.locale));
        if !self.rail_on && self.tab == Tab::Od {
            right += gap + button_w(self.od_view.next_label(self.locale));
        }
        if let Some(label) = rail_toggle_label {
            right += gap + button_w(label);
        }
        if let Some(file_name) = &file_name {
            right += gap + text_width(ui, file_name, theme::meta_font());
        }
        let left_available = (width - right - gap).max(0.0);
        let version = (width > 300.0).then_some(self.data_version).flatten();
        let title = ui_text(TrKey::AppTitle, self.locale);
        let version_text = version.map(|version| {
            (
                llt_i18n::data_version(self.locale, &date_ymd(version)),
                theme::mono_font(),
            )
        });
        let (job, version_shown) = fitted_header_job(
            ui,
            title,
            title_size,
            version_text
                .as_ref()
                .map(|(text, font)| (text.as_str(), font.clone())),
            left_available,
        );
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| {
                let response = ui.add(egui::Label::new(job).truncate());
                if let Some(version) = version.filter(|_| version_shown) {
                    response.on_hover_text(
                        i18n::tr(ui.ctx(), TrKey::AppDataVersionTip)
                            .replace("{version}", &date_ymd(version)),
                    );
                }
            },
            |ui| {
                self.theme_button(ui);
                // 站站页的「路线 / 表格」切换：换的是这一页下半部分画什么，
                // 不是另一个标签页；跟在深浅色按钮旁边，不另占一行高度。
                if !self.rail_on {
                    self.od_view_switch(ui);
                }
                // 桌面竖屏左栏的开关。只有窗口窄到容不下「左栏 + 详情 + 结果区」
                // 时才在详情打开后暂时收起左栏，那种情况下不画这颗按钮，免得点了没反应。
                if let Some(label) = rail_toggle_label
                    && ui
                        .add(egui::Button::new(meta(label)))
                        .on_hover_text(if self.rail_collapsed {
                            i18n::tr(ui.ctx(), TrKey::AppRailClickExpand)
                        } else {
                            i18n::tr(ui.ctx(), TrKey::AppRailClickCollapse)
                        })
                        .clicked()
                {
                    self.rail_collapsed = !self.rail_collapsed;
                }
                if let Some(file_name) = file_name {
                    ui.label(meta(file_name).weak())
                        .on_hover_text(self.db_path.display().to_string());
                }
            },
        );

        ui.add_space(theme::GAP_S);
        self.tab_bar(ui);
    }

    /// 当前标签页的页名，触摸屏顶栏用。
    fn tab_title(&self) -> &'static str {
        match self.tab {
            Tab::Od => ui_text(TrKey::TabOdTitle, self.locale),
            Tab::Train => ui_text(TrKey::TabTrainTitle, self.locale),
            Tab::Station => ui_text(TrKey::TabStationTitle, self.locale),
            Tab::Data => ui_text(TrKey::TabSettings, self.locale),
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
                        title: ui_text(TrKey::TabOd, self.locale),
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
                    title: ui_text(TrKey::TabTrain, self.locale),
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
                    title: ui_text(TrKey::TabStation, self.locale),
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
            OdView::Route => i18n::tr(ui.ctx(), TrKey::AppRouteViewTip),
            OdView::Table => i18n::tr(ui.ctx(), TrKey::SwitchToTable),
        };
        if ui
            .add(egui::Button::new(meta(
                self.od_view.next_label(self.locale),
            )))
            .on_hover_text(tip)
            .clicked()
        {
            self.od_view = next;
            self.close_custom_sheet();
        }
    }

    /// 标签页那一行。触摸窄屏与宽屏共用，只有日期控件的位置不同。
    fn tab_bar(&mut self, ui: &mut Ui) {
        // 自己起一个水平布局：宽屏时调用方本来就在 `ui.horizontal` 里，
        // 嵌套只是把标签页圈成一组；触摸窄屏那一行是竖的，这里必须横过来。
        ui.horizontal(|ui| {
            // 标签页之间只靠内边距分隔，避免多余的分隔线。
            ui.spacing_mut().item_spacing.x = 2.0;
            let locale = self.locale;
            let tabs = [
                (Tab::Od, Tab::Od.label(locale)),
                (Tab::Train, Tab::Train.label(locale)),
                (Tab::Station, Tab::Station.label(locale)),
                (Tab::Data, Tab::Data.label(locale)),
            ];
            let entered = self.tab;
            for (tab, label) in tabs {
                let button = egui::Button::selectable(
                    self.tab == tab,
                    RichText::new(label).size(theme::FONT_BODY),
                );
                if ui.add(button).clicked() {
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
        let locale = self.locale;
        let tabs = [
            (Tab::Od, Tab::Od.label(locale)),
            (Tab::Train, Tab::Train.label(locale)),
            (Tab::Station, Tab::Station.label(locale)),
            (Tab::Data, Tab::Data.label(locale)),
        ];
        let entered = self.tab;
        let height = theme::bar_height();
        ui.scope(|ui| {
            // 底部四个标签等分整屏宽度；英文 `Journey` / `Settings` 在 347 点窄屏上
            // 再叠默认左右各 11 点的按钮内边距就会被折成两行。按钮宽度由等分格子决定，
            // 这里只收左右内边距，让整词放进同一行（中文两个汉字观感不变）。
            ui.spacing_mut().button_padding.x = theme::GAP_XS;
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
        let locale = self.locale;
        let tabs = [
            (Tab::Od, Tab::Od.label(locale)),
            (Tab::Train, Tab::Train.label(locale)),
            (Tab::Station, Tab::Station.label(locale)),
            (Tab::Data, Tab::Data.label(locale)),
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
            .add_sized(
                [width, height],
                egui::Button::new(meta(i18n::tr(ui.ctx(), TrKey::AppExpand))),
            )
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::AppExpandRailTip))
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

    /// 改界面语言：立刻重算实际语言、必要时换字体并同步窗口标题；落盘走 `persist`。
    fn set_locale_choice(&mut self, ctx: &egui::Context, choice: config::LocaleChoice) {
        self.locale_choice = choice;
        let next = choice.resolve(self.system_language.as_deref());
        let next_data = self.data_locale_choice.resolve(next);
        let locale_changed = next != self.locale;
        let changed = locale_changed || next_data != self.data_locale;
        self.locale = next;
        self.data_locale = next_data;
        if changed {
            fonts::install(ctx, &self.platform.font_dirs, font_locale(next, next_data));
            i18n::install(ctx, next, next_data);
        }
        if locale_changed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                ui_text(TrKey::AppTitle, next).to_owned(),
            ));
        }
        ctx.request_repaint();
    }

    /// 改数据语言：只影响站名 / 线路 / 车种等内容的显示，界面语言不变；落盘走 `persist`。
    fn set_data_locale_choice(&mut self, ctx: &egui::Context, choice: config::DataLocaleChoice) {
        self.data_locale_choice = choice;
        let next = choice.resolve(self.locale);
        if next != self.data_locale {
            self.data_locale = next;
            fonts::install(
                ctx,
                &self.platform.font_dirs,
                font_locale(self.locale, next),
            );
            i18n::install(ctx, self.locale, next);
        }
        ctx.request_repaint();
    }

    fn theme_button(&mut self, ui: &mut Ui) {
        let dark = ui.visuals().dark_mode;
        let (key, next) = if dark {
            (TrKey::Light, config::ThemeChoice::Light)
        } else {
            (TrKey::Dark, config::ThemeChoice::Dark)
        };
        if ui
            .add(egui::Button::new(meta(ui_text(key, self.locale))))
            .clicked()
        {
            self.set_theme(ui.ctx(), next);
        }
    }

    /// 内容区顶部的提示行：线上有新数据（可直接更新、可忽略）+ 出错信息。
    ///
    /// 两个横幅都画在这里，因为横屏左栏与竖屏中央都只调这一个入口。
    fn notice_banner(&mut self, ui: &mut Ui) {
        self.update_banner(ui);
        self.error_banner(ui);
    }

    /// 「发现新数据」：启动时静默查到的线上版本比本地新时提示一句。
    ///
    /// 已经在设置页就不提示了（那一页自己写着「线上数据 … 发现新数据 …」），
    /// 后台任务进行中也不提示；点「更新」直接下载重建并跳到数据页看进度，
    /// 点「忽略」就在本次会话里不再提这一个版本。
    fn update_banner(&mut self, ui: &mut Ui) {
        if self.tab == Tab::Data || self.data.busy() {
            return;
        }
        let mut update = false;
        let mut dismiss: Option<String> = None;
        if let Some((local, latest)) = self.data.newer_data()
            && self.dismissed_update.as_deref() != Some(latest)
        {
            let color = ui.visuals().hyperlink_color;
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(
                        ui_text(TrKey::AppDataFound, self.locale)
                            .replace("{local}", local)
                            .replace("{latest}", latest),
                    )
                    .size(theme::FONT_META)
                    .color(color),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 横幅上的按钮要按控件高度取尺寸：触摸屏上 `small_button` 那点高度手指点不中。
                    let size = egui::vec2(0.0, theme::control_height());
                    if ui
                        .add(
                            egui::Button::new(meta(ui_text(TrKey::AppIgnore, self.locale)))
                                .min_size(size),
                        )
                        .clicked()
                    {
                        dismiss = Some(latest.to_owned());
                    }
                    if ui
                        .add(
                            egui::Button::new(meta(ui_text(TrKey::AppUpdate, self.locale)))
                                .min_size(size),
                        )
                        .clicked()
                    {
                        update = true;
                    }
                });
            });
            ui.add_space(theme::GAP_S);
        }
        if let Some(latest) = dismiss {
            self.dismissed_update = Some(latest);
        }
        if update {
            // 与数据页「下载并重建」同一路径：先放开库文件句柄，任务跑完自动重开并重跑查询。
            if self.data.start_update(ui.ctx(), &self.db_path) {
                self.apply_data_outcome(crate::data::DataOutcome {
                    close_db: true,
                    ..Default::default()
                });
            }
            self.tab = Tab::Data;
            self.focus_data_section = true;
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
                    if ui
                        .small_button(ui_text(TrKey::AppIgnore, self.locale))
                        .clicked()
                    {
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
        let rail_controls = part == TabPart::Controls && self.rail_on;
        let width = ui.available_width();
        let field_width = if rail_controls {
            // 桌面左栏：输入框独占一整行，利用侧栏宽度。
            ui.available_width()
        } else {
            (width * 0.34).clamp(140.0, theme::QUERY_INPUT_MAX_WIDTH)
        };
        let mut clear = false;
        if part == TabPart::Results {
            self.train_results_ui(ui, bar);
            return;
        }
        // 三个查询页的输入行同一个格式：输入 → 日期（星期 + 今天）→ 模糊 → 清空 → 摘要。
        // 占位符代替了原来的「车次」标签，省下的宽度给输入。
        // 桌面左栏只画输入框，选项统一放进下面的 `rail_query_options_ui` 表单。
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            let response = query_field(
                ui,
                "train",
                None,
                &mut self.train_query,
                i18n::tr(ui.ctx(), TrKey::TabTrain),
                field_width,
            );
            self.take_focus(ui, FocusField::Train, &response);
            if response.changed() {
                self.refresh_train_search();
                self.schedule_history(ui.ctx(), Tab::Train);
            }
            if response.has_focus() && enter_pressed(ui) {
                self.commit_history(Tab::Train);
                self.enter_or_open(ui.ctx(), Tab::Train);
            }
            if response.lost_focus() {
                self.commit_history(Tab::Train);
            }
            if !rail_controls {
                // 触摸屏上「清空 + 计数」在底栏（`train_bar`），这里不重复画。
                let tail = query_row_tail(
                    ui,
                    Tab::Train,
                    &self.history_entries(Tab::Train),
                    &mut self.dates.train,
                    "train_date",
                    None,
                    !bar && !self.train_query.trim().is_empty(),
                    None,
                );
                if let Some(action) = tail.history {
                    self.apply_history_popup_action(ui.ctx(), Tab::Train, action);
                }
                clear = tail.cleared;
                // 桌面：按钮跟在查询行末尾；触屏在底栏（`train_bar`），那里和清空、
                // 计数并排，永远在屏幕最下面。
                if !bar {
                    column_picker(
                        ui,
                        ColumnTable {
                            salt: "train_results",
                            title: ui_text(TrKey::TabTrain, self.locale),
                            picked: &mut self.train_columns,
                            auto: columns::TrainColumn::auto(ui.available_width()),
                        },
                        columns::TrainColumn::ALL,
                        columns::TrainColumn::spec,
                        screen,
                    );
                }
            }
        });
        if rail_controls {
            let auto = columns::TrainColumn::auto(ui.available_width());
            let opts = rail_query_options_ui(
                ui,
                Tab::Train,
                &self.history_entries(Tab::Train),
                &mut self.dates.train,
                "train_date",
                None,
                ColumnTable {
                    salt: "train_results",
                    title: ui_text(TrKey::TabTrain, self.locale),
                    picked: &mut self.train_columns,
                    auto,
                },
                columns::TrainColumn::ALL,
                columns::TrainColumn::spec,
                screen,
                !self.train_query.trim().is_empty(),
                None,
            );
            if let Some(action) = opts.history {
                self.apply_history_popup_action(ui.ctx(), Tab::Train, action);
            }
            clear = opts.cleared;
        }
        if clear {
            self.train_query.clear();
            self.clear_train_results();
            self.train_filter_code.clear();
            self.filter_sheet_open = false;
            self.schedule_history(ui.ctx(), Tab::Train);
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
            empty_state(
                ui,
                ui_text(TrKey::TabTrain, self.locale),
                i18n::tr(ui.ctx(), TrKey::AppTrainEmptyHint),
            );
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
                    i18n::tr(ui.ctx(), TrKey::AppTrainBadFormat),
                    i18n::tr(ui.ctx(), TrKey::AppTrainBadFormatHint),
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
            empty_state(
                ui,
                i18n::tr(ui.ctx(), TrKey::AppFilterNoTrains),
                i18n::tr(ui.ctx(), TrKey::AppFilterNoTrainsHint),
            );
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
                let locale = i18n::locale(ui.ctx());
                let window = date_window(locale, train.date_from, train.date_to);
                match column {
                    Col::Status => status_cell(ui, running),
                    Col::Code => train_code_cell(ui, &train.code, Some(window.as_str())),
                    Col::Kind => kind_cell(ui, &train.kind),
                    Col::Route => route_cell(ui, &train.first, &train.last),
                    Col::Km => right_label(ui, format!("{} km", train.total_km)),
                    Col::Days => right_label(
                        ui,
                        i18n::tr(ui.ctx(), TrKey::AppDays)
                            .replace("{days}", &train.days.to_string()),
                    ),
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
                OnlineTrainState::Loading => empty_state(
                    ui,
                    i18n::tr(ui.ctx(), TrKey::AppTrainNotFoundLocal),
                    i18n::tr(ui.ctx(), TrKey::AppTrainOnlineLoading),
                ),
                OnlineTrainState::Failed(error) => {
                    let error = error.message(i18n::locale(ui.ctx()));
                    // 先画失去借用的那一半：`train_online` 已经是 `&mut`，可以重试。
                    online_train_failed_ui(ui, &error, || train_online.retry());
                }
                // 走到这里说明查询被取消了（清空输入 / 换库），按常规空状态收尾。
                OnlineTrainState::Idle => empty_state(
                    ui,
                    i18n::tr(ui.ctx(), TrKey::AppNoMatchingTrains),
                    i18n::tr(ui.ctx(), TrKey::AppNoMatchingTrainsHint),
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
                Col::Code => train_code_cell(
                    ui,
                    code,
                    Some(i18n::tr(ui.ctx(), TrKey::AppOnlineTimetable)),
                ),
                Col::Kind => kind_cell(ui, kind),
                Col::Route => route_cell(ui, first, last),
                // 在线接口没有里程。
                Col::Km => right_label(ui, "-"),
                Col::Days => right_label(
                    ui,
                    i18n::tr(ui.ctx(), TrKey::AppDays)
                        .replace("{days}", &timetable.days().to_string()),
                ),
                Col::Date => {
                    ui.label(
                        meta(i18n::tr(ui.ctx(), TrKey::AppOnlineDate).replace("{day}", &day))
                            .color(theme::accent(ui)),
                    )
                    .on_hover_text(i18n::tr(ui.ctx(), TrKey::AppOnlineDateTip));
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
    fn station_options_row_ui(&mut self, ui: &mut Ui, label_width: f32) -> bool {
        if self.station_options.len() <= 1 {
            return false;
        }
        let mut toggle = None;
        let mut select_all = false;
        let mut select_none = false;
        ui.horizontal_wrapped(|ui| {
            form_label_cell(ui, i18n::tr(ui.ctx(), TrKey::ColumnsStation), label_width);
            let data_locale = i18n::data_locale(ui.ctx());
            for option in &self.station_options {
                let selected = self.station_selected.contains(&option.index);
                let name = llt_i18n::data::place(data_locale, &option.name);
                if chip_button_ui(
                    ui,
                    selected,
                    RichText::new(name).size(theme::FONT_META),
                    theme::chip_min_width(),
                )
                .clicked()
                {
                    toggle = Some(option.index);
                }
            }
            ui.add_space(theme::GAP_S);
            if chip_button_ui(
                ui,
                false,
                meta(i18n::tr(ui.ctx(), TrKey::AppSelectAll)),
                theme::chip_min_width(),
            )
            .clicked()
            {
                select_all = true;
            }
            if chip_button_ui(
                ui,
                false,
                meta(i18n::tr(ui.ctx(), TrKey::AppSelectNone)),
                theme::chip_min_width(),
            )
            .clicked()
            {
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
        let label_width = filter_base_label_width(i18n::locale(ui.ctx()));
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::chip_height();
            ui.spacing_mut().button_padding = theme::chip_padding();
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            ui.spacing_mut().item_spacing.y = 3.0;
            self.station_options_row_ui(ui, label_width)
        })
        .inner
    }

    /// 车站页筛选内容：同城站多选 + 车次等级 / 单字头；返回是否有改动。
    fn station_filter_body_ui(&mut self, ui: &mut Ui) -> bool {
        let locale = i18n::locale(ui.ctx());
        let label_width = if self.station_filter_choices.has_choices() {
            filter_label_width(ui, &self.station_filter_choices, locale)
        } else {
            filter_base_label_width(locale)
        };
        let mut changed = self.station_options_row_ui(ui, label_width);
        if self.station_filter_choices.has_choices() {
            if self.station_options.len() > 1 {
                // 跟随所在面板的纵向间距：桌面左栏紧凑，触摸弹窗分组更松。
                ui.add_space(ui.spacing().item_spacing.y.max(theme::GAP_XS));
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
        let rail_controls = part == TabPart::Controls && self.rail_on;
        if part == TabPart::Results {
            self.station_results_ui(ui);
            return;
        }
        let mut clear = false;
        let mut changed = false;
        let mut direct_commit = false;
        let mut input_response = None;
        // 只报「查的是哪一站、选了几个站」：经停条数在下面那行 `● N ○ M` 里已有。
        let summary = self
            .station_board_for
            .as_ref()
            .filter(|_| !bar)
            .map(|title| {
                let title = llt_i18n::data::place(i18n::data_locale(ui.ctx()), title);
                if self.station_options.len() > 1 {
                    i18n::tr(ui.ctx(), TrKey::AppStationCount)
                        .replace("{title}", title)
                        .replace("{count}", &self.station_selected.len().to_string())
                } else {
                    title.to_owned()
                }
            });
        // 和另两页同格式：输入 → 历史 → 日期（星期 + 今天）→ 模糊 → 清空 → 摘要。
        // 占位符代替了原来的「车站」标签；放不下时自动换行，不再靠预留宽度算。
        // 桌面左栏只画输入框（占满整栏），选项统一放进下面的 `rail_query_options_ui` 表单。
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            let field_width = if rail_controls {
                ui.available_width()
            } else {
                (ui.available_width() * 0.4).clamp(96.0, theme::QUERY_INPUT_MAX_WIDTH)
            };
            let picked = suggestion_keys(ui, "station_candidates", &self.station_suggestions);
            if let Some(station) = &picked {
                self.station_query = station.clone();
            }
            let response = query_field(
                ui,
                "station",
                Some("station_candidates"),
                &mut self.station_query,
                i18n::tr(ui.ctx(), TrKey::AppStationName),
                field_width,
            );
            self.take_focus(ui, FocusField::Station, &response);
            if response.changed() || picked.is_some() {
                changed = true;
                direct_commit |= picked.is_some();
            }
            if response.lost_focus() {
                self.commit_history(Tab::Station);
            }
            input_response = Some(response);
            if !rail_controls {
                // 「模糊」是「怎么匹配这个输入」的开关，紧跟着输入框；触摸屏也放这儿
                // （底栏只剩清空与计数）。清空在触摸端归底栏。
                let tail = query_row_tail(
                    ui,
                    Tab::Station,
                    &self.history_entries(Tab::Station),
                    &mut self.dates.station,
                    "station_date",
                    Some(FuzzyToggle {
                        value: &mut self.station_fuzzy,
                        label: i18n::tr(ui.ctx(), TrKey::AppFuzzyName),
                        tip: i18n::tr(ui.ctx(), TrKey::AppStationFuzzyTip),
                    }),
                    !bar && !self.station_query.trim().is_empty(),
                    summary.clone(),
                );
                if let Some(action) = tail.history {
                    self.apply_history_popup_action(ui.ctx(), Tab::Station, action);
                }
                changed |= tail.fuzzy_changed || tail.date_changed;
                clear = tail.cleared;
                if !bar {
                    column_picker(
                        ui,
                        ColumnTable {
                            salt: "station_board",
                            title: ui_text(TrKey::TabStation, self.locale),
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
            }
        });
        if rail_controls {
            let auto =
                columns::StationColumn::auto(ui.available_width(), self.station_selected.len() > 1);
            let opts = rail_query_options_ui(
                ui,
                Tab::Station,
                &self.history_entries(Tab::Station),
                &mut self.dates.station,
                "station_date",
                Some(FuzzyToggle {
                    value: &mut self.station_fuzzy,
                    label: i18n::tr(ui.ctx(), TrKey::AppFuzzyName),
                    tip: i18n::tr(ui.ctx(), TrKey::AppStationFuzzyTip),
                }),
                ColumnTable {
                    salt: "station_board",
                    title: ui_text(TrKey::TabStation, self.locale),
                    picked: &mut self.station_columns,
                    auto,
                },
                columns::StationColumn::ALL,
                columns::StationColumn::spec,
                screen,
                !self.station_query.trim().is_empty(),
                summary,
            );
            if let Some(action) = opts.history {
                self.apply_history_popup_action(ui.ctx(), Tab::Station, action);
            }
            changed |= opts.fuzzy_changed || opts.date_changed;
            clear = opts.cleared;
        }
        if clear {
            self.station_query.clear();
            self.station_suggestions.clear();
            self.station_options.clear();
            self.station_selected.clear();
            self.station_filter_code.clear();
            self.station_board_for = None;
            self.clear_station_board();
            self.filter_sheet_open = false;
            self.schedule_history(ui.ctx(), Tab::Station);
            self.focus_request = Some(FocusField::Station);
        } else if changed {
            self.refresh_station();
            if direct_commit {
                self.commit_history(Tab::Station);
            } else {
                self.schedule_history(ui.ctx(), Tab::Station);
            }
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
                self.commit_history(Tab::Station);
            } else if input.has_focus()
                && !popup_open(ui, "station_candidates")
                && enter_pressed(ui)
            {
                self.commit_history(Tab::Station);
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
                        self.table_cursor.reorder = true;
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
                    ui_text(TrKey::TabStation, self.locale),
                    i18n::tr(ui.ctx(), TrKey::AppStationEmptyHint),
                );
            } else {
                empty_state(
                    ui,
                    i18n::tr(ui.ctx(), TrKey::AppStationNotFound),
                    i18n::tr(ui.ctx(), TrKey::AppStationNotFoundHint),
                );
            }
            return;
        }
        if self.station_selected.is_empty() {
            empty_state(
                ui,
                i18n::tr(ui.ctx(), TrKey::AppNoStationSelected),
                i18n::tr(ui.ctx(), TrKey::AppNoStationSelectedHint),
            );
            return;
        }
        if self.station_board.is_empty() {
            empty_state(
                ui,
                i18n::tr(ui.ctx(), TrKey::AppNoStationTrains),
                i18n::tr(ui.ctx(), TrKey::AppNoStationTrainsHint),
            );
            return;
        }
        let filtered_board: Vec<&StationStop> = self
            .station_board
            .iter()
            .filter(|stop| self.station_filter_code.matches_row(*stop))
            .collect();
        if filtered_board.is_empty() {
            empty_state(
                ui,
                i18n::tr(ui.ctx(), TrKey::AppFilterNoTrains),
                i18n::tr(ui.ctx(), TrKey::AppFilterNoTrainsHint),
            );
            return;
        }

        let (mut running, mut not_running): (Vec<&StationStop>, Vec<&StationStop>) = filtered_board
            .into_iter()
            .partition(|stop| stop.state == lltdb::date::RunState::Running);
        let row_count = running.len() + not_running.len();
        sort_station(&mut running, self.station_sort);
        sort_station(&mut not_running, self.station_sort);
        let mut cursor_key = if self.table_cursor.reorder {
            self.station_cursor_key.clone()
        } else {
            let before: Vec<&StationStop> =
                running.iter().chain(not_running.iter()).copied().collect();
            self.table_cursor
                .row
                .and_then(|row| before.get(row).copied())
                .map(station_row_key)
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
            self.table_cursor.reorder = true;
        }
        let rows: Vec<&StationStop> = running.iter().chain(not_running.iter()).copied().collect();
        let running_count = running.len();
        if self.table_cursor.reorder {
            let previous = cursor_key
                .as_ref()
                .and_then(|key| rows.iter().position(|stop| station_row_key(stop) == *key));
            self.table_cursor.settle_after_sort(rows.len(), previous);
        } else if let Some(key) = cursor_key.take()
            && let Some(index) = rows.iter().position(|stop| station_row_key(stop) == key)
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
        self.station_cursor_key = self
            .table_cursor
            .row
            .and_then(|row| rows.get(row))
            .map(|stop| station_row_key(stop));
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
                let data_locale = i18n::data_locale(ui.ctx());
                let route = i18n::tr(ui.ctx(), TrKey::AppStationRoute)
                    .replace("{first}", llt_i18n::data::place(data_locale, &stop.first))
                    .replace("{last}", llt_i18n::data::place(data_locale, &stop.last))
                    .replace("{code}", &stop.code);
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
                    Col::Dwell => right_label(
                        ui,
                        i18n::tr(ui.ctx(), TrKey::AppDwell)
                            .replace("{dwell}", &stop.dwell_min.to_string()),
                    ),
                    Col::Day => right_label(
                        ui,
                        i18n::tr(ui.ctx(), TrKey::AppDayIndex)
                            .replace("{day}", &stop.arrive_day().to_string()),
                    ),
                    Col::Km => right_label(ui, format!("{} km", stop.km)),
                    Col::Kind => kind_cell(ui, &stop.kind),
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
                        (
                            i18n::tr(ui.ctx(), TrKey::AppOrigin),
                            self.od_filter_from.as_deref(),
                        ),
                        (
                            i18n::tr(ui.ctx(), TrKey::AppDestination),
                            self.od_filter_to.as_deref(),
                        ),
                    ] {
                        let text = i18n::tr(ui.ctx(), TrKey::AppFilterSummary)
                            .replace("{label}", label)
                            .replace(
                                "{picked}",
                                picked.unwrap_or(i18n::tr(ui.ctx(), TrKey::AppAll)),
                            );
                        if chip_button_ui(
                            ui,
                            false,
                            RichText::new(text).size(theme::FONT_META),
                            theme::chip_min_width(),
                        )
                        .clicked()
                        {
                            self.od_filter_open = true;
                        }
                    }
                    if active
                        && chip_button_ui(
                            ui,
                            false,
                            meta(i18n::tr(ui.ctx(), TrKey::AppClearFilter)),
                            theme::chip_min_width(),
                        )
                        .clicked()
                    {
                        self.od_filter_from = None;
                        self.od_filter_to = None;
                        self.od_filter_code.clear();
                        self.od_filter_open = false;
                        changed = true;
                    }
                });
            } else {
                let mut drew = false;
                let label_width = filter_base_label_width(i18n::locale(ui.ctx()));
                if self.od_from_options.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        changed |= Self::filter_chips(
                            ui,
                            label_width,
                            i18n::tr(ui.ctx(), TrKey::AppOrigin),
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
                            label_width,
                            i18n::tr(ui.ctx(), TrKey::AppDestination),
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
                        if active
                            && chip_button_ui(
                                ui,
                                false,
                                meta(i18n::tr(ui.ctx(), TrKey::AppClearFilter)),
                                theme::chip_min_width(),
                            )
                            .clicked()
                        {
                            self.od_filter_from = None;
                            self.od_filter_to = None;
                            self.od_filter_code.clear();
                            self.od_filter_open = false;
                            changed = true;
                        }
                        if chip_button_ui(
                            ui,
                            false,
                            meta(i18n::tr(ui.ctx(), TrKey::AppCollapse)),
                            theme::chip_min_width(),
                        )
                        .clicked()
                        {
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
        let group_gap = ui.spacing().item_spacing.y.max(theme::GAP_XS);
        let locale = i18n::locale(ui.ctx());
        let label_width = if self.od_filter_choices.has_choices() {
            filter_label_width(ui, &self.od_filter_choices, locale)
        } else {
            filter_base_label_width(locale)
        };
        if self.od_filter_choices.has_choices() {
            changed |= code_filter_rows_ui(ui, &mut self.od_filter_code, &self.od_filter_choices);
            drew_any = true;
        }
        if self.od_from_options.len() > 1 {
            if drew_any {
                ui.add_space(group_gap);
            }
            ui.horizontal_wrapped(|ui| {
                changed |= Self::filter_chips(
                    ui,
                    label_width,
                    i18n::tr(ui.ctx(), TrKey::AppOrigin),
                    &self.od_from_options,
                    &availability.from,
                    &mut self.od_filter_from,
                );
            });
            drew_any = true;
        }
        if self.od_to_options.len() > 1 {
            if drew_any {
                ui.add_space(group_gap);
            }
            ui.horizontal_wrapped(|ui| {
                changed |= Self::filter_chips(
                    ui,
                    label_width,
                    i18n::tr(ui.ctx(), TrKey::AppDestination),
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
        let rail_controls = part == TabPart::Controls && self.rail_on;
        // 输入行只放「出发框 ⇌ 到达框」（模糊挪到日期那一行，见下）。站名最长 5 个
        // 汉字（5 × 15 点 = 75），所以输入框下限取 96 点。
        let swap_width = theme::control_height();
        let mut changed = false;
        let mut direct_commit = false;
        // 清空：两个站名与两侧筛选一起还原，触摸端在底栏（`od_bar`）。
        let can_clear = !self.od_from.trim().is_empty()
            || !self.od_to.trim().is_empty()
            || self.od_filter_from.is_some()
            || self.od_filter_to.is_some();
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
                    i18n::tr(ui.ctx(), TrKey::ColumnsFrom),
                    field_width,
                );
                self.take_focus(ui, FocusField::OdFrom, &from);
                if from.changed() || picked.is_some() {
                    self.od_last = OdField::From;
                    changed = true;
                    direct_commit |= picked.is_some();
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
                    .on_hover_text(i18n::tr(ui.ctx(), TrKey::AppSwapStations));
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
                    i18n::tr(ui.ctx(), TrKey::ColumnsTo),
                    field_width,
                );
                self.take_focus(ui, FocusField::OdTo, &to);
                if to.changed() || picked.is_some() {
                    self.od_last = OdField::To;
                    changed = true;
                    direct_commit |= picked.is_some();
                }
                to_response = Some(to.clone());
                if from.lost_focus() || to.lost_focus() {
                    self.commit_history(Tab::Od);
                }
            });
            if !rail_controls {
                let tail = query_row_tail(
                    ui,
                    Tab::Od,
                    &self.history_entries(Tab::Od),
                    &mut self.dates.od,
                    "od_date",
                    Some(FuzzyToggle {
                        value: &mut self.od_fuzzy,
                        label: i18n::tr(ui.ctx(), TrKey::AppFuzzyName),
                        tip: i18n::tr(ui.ctx(), TrKey::AppOdFuzzyTip),
                    }),
                    !bar && can_clear,
                    None,
                );
                if let Some(action) = tail.history {
                    self.apply_history_popup_action(ui.ctx(), Tab::Od, action);
                }
                changed |= tail.fuzzy_changed || tail.date_changed;
                if tail.cleared {
                    self.clear_od(ui.ctx());
                }
                if !bar {
                    let auto = self.od_auto_columns(ui.available_width());
                    column_picker(
                        ui,
                        ColumnTable {
                            salt: "od_results",
                            title: ui_text(TrKey::TabOd, self.locale),
                            picked: &mut self.od_columns,
                            auto,
                        },
                        columns::OdColumn::ALL,
                        columns::OdColumn::spec,
                        screen,
                    );
                }
            }
        });
        if rail_controls {
            let auto = self.od_auto_columns(ui.available_width());
            let opts = rail_query_options_ui(
                ui,
                Tab::Od,
                &self.history_entries(Tab::Od),
                &mut self.dates.od,
                "od_date",
                Some(FuzzyToggle {
                    value: &mut self.od_fuzzy,
                    label: i18n::tr(ui.ctx(), TrKey::AppFuzzyName),
                    tip: i18n::tr(ui.ctx(), TrKey::AppOdFuzzyTip),
                }),
                ColumnTable {
                    salt: "od_results",
                    title: ui_text(TrKey::TabOd, self.locale),
                    picked: &mut self.od_columns,
                    auto,
                },
                columns::OdColumn::ALL,
                columns::OdColumn::spec,
                screen,
                can_clear,
                None,
            );
            if let Some(action) = opts.history {
                self.apply_history_popup_action(ui.ctx(), Tab::Od, action);
            }
            changed |= opts.fuzzy_changed || opts.date_changed;
            if opts.cleared {
                self.clear_od(ui.ctx());
            }
        }
        if focus_to {
            focus_query_field(ui.ctx(), egui::Id::unique("od-to"), &self.od_to);
        }
        if changed {
            self.refresh_od();
            if direct_commit {
                self.commit_history(Tab::Od);
            } else {
                self.schedule_history(ui.ctx(), Tab::Od);
            }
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
                    self.commit_history(Tab::Od);
                    // 出发站从候选里挑定、到达框还空着：顺手把焦点交给到达框，
                    // 键盘保持弹出（选完就收会让用户还得再点一下）。
                    if field == OdField::From && self.od_to.trim().is_empty() {
                        focus_query_field(ui.ctx(), egui::Id::unique("od-to"), &self.od_to);
                    }
                }
            }
            // 还在填第一站：候选画完继续往下画空状态。
            // 分栏时（左栏 / 结果栏）两站都有字就收住，单栏（触摸 / 窄窗）继续往下，
            // 由结果区的空状态统一报错，不在输入区重复一遍。
            if !self.od_to.trim().is_empty() && part != TabPart::Stacked {
                return;
            }
        }

        // 到达框里按 Enter（且没有候选列表挡着）：直接打开第一条直达车次。
        if to_response.as_ref().is_some_and(egui::Response::has_focus)
            && !popup_open(ui, "od_candidates_to")
            && enter_pressed(ui)
        {
            self.commit_history(Tab::Od);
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
            // 分栏时留给结果栏的空状态；单栏（Stacked）这里就是结果区，
            // 统一由 `od_results_ui` 画空状态（含 `od_message`），不另起一份提示。
            if part == TabPart::Stacked {
                self.od_results_ui(ui);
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
        let label_width = filter_base_label_width(i18n::locale(ui.ctx()));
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
                        label_width,
                        i18n::tr(ui.ctx(), TrKey::AppOrigin),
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
                        label_width,
                        i18n::tr(ui.ctx(), TrKey::AppDestination),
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
                if had_filter
                    && ui
                        .add(egui::Button::new(meta(i18n::tr(
                            ui.ctx(),
                            TrKey::AppClearFilter,
                        ))))
                        .clicked()
                {
                    self.od_filter_from = None;
                    self.od_filter_to = None;
                    self.od_filter_code.clear();
                    changed = true;
                }
            });
        });
        if sort_changed {
            self.table_cursor.reorder = true;
        }
        if sort_changed || changed {
            self.table_cursor.reveal = true;
        }
    }

    /// 桌面左栏的分区：视图切换、当前视图的筛选、在线查询。
    ///
    /// 竖着排是为了「一件配置一个位置」：左栏高度富余，平铺成一行反而要横向找。
    /// 标签列与查询区对齐（同一条竖线），视图切换做成一等分的两段按钮，
    /// 和查询区的三等分操作条同一套节奏。
    fn od_rail_sections(&mut self, ui: &mut Ui) {
        rail_divider(ui);
        form_row(ui, i18n::tr(ui.ctx(), TrKey::AppViewLabel), |ui| {
            let gap = theme::GAP_S;
            let width = ((ui.available_width() - gap) / 2.0).floor().max(48.0);
            let size = egui::vec2(width, theme::control_height());
            for (view, label) in [
                (OdView::Table, i18n::tr(ui.ctx(), TrKey::AppTableView)),
                (OdView::Route, i18n::tr(ui.ctx(), TrKey::AppRouteView)),
            ] {
                if ui
                    .add(
                        egui::Button::new(meta(label))
                            .selected(self.od_view == view)
                            .frame_when_inactive(true)
                            .min_size(size),
                    )
                    .on_hover_text(match view {
                        OdView::Table => i18n::tr(ui.ctx(), TrKey::AppTableViewTip),
                        OdView::Route => i18n::tr(ui.ctx(), TrKey::AppRouteViewTip),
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
        form_row(ui, i18n::tr(ui.ctx(), TrKey::AppTickets), |ui| {
            let online = &mut self.online;
            let enabled = &mut self.online_enabled;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                online_toggle(ui, enabled, online);
                if *enabled {
                    online_status(ui, online);
                }
            });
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
            self.custom_transfers_ready = false;
        }
        let custom = self.route_state.custom.open;
        let custom_default = custom && self.custom_is_default();
        let routes = if custom {
            // 共享参数（出发晚于 / 换乘等待 / 排序 / 定制按钮）：侧栏已经画过就不重复。
            if !self.side_controls {
                if self.bottom_bar() {
                    route::controls_ui(ui, &mut self.route_state, false, true);
                } else {
                    route::controls_ui(ui, &mut self.route_state, true, false);
                }
                ui.add_space(theme::GAP_XS);
            }
            // 触摸端条件在弹窗里改，结果区不铺表单，把空间留给行程卡片。
            if !self.bottom_bar() {
                self.sync_custom_suggestions();
                let max_wait_hours = self.route_state.max_wait_hours();
                let change = route::custom_form_ui(
                    ui,
                    &mut self.route_state.custom,
                    self.db.as_ref(),
                    max_wait_hours,
                    false,
                );
                if change.station_changed {
                    self.sync_custom_suggestions();
                }
                if change.cleared {
                    self.route_state.custom.open = false;
                    self.route_state.custom.form_open = true;
                }
                if change.changed {
                    self.custom_transfers_ready = false;
                }
                // 条件区与结果之间画一条分界线，别让表单行和行程卡片粘连。
                ui.add_space(theme::GAP_S);
                ui.separator();
                ui.add_space(theme::GAP_S);
            }
            if !self.custom_transfers_ready {
                self.refresh_custom_transfers();
            }
            if self.custom_transfers.is_empty() && !(custom_default && !self.od_results.is_empty())
            {
                ui.add_space(theme::GAP_XS);
                let message = self.custom_empty_message();
                empty_state(ui, i18n::tr(ui.ctx(), TrKey::AppCustomTransfer), &message);
                return;
            }
            self.ensure_od_fares();
            self.custom_routes()
        } else {
            if !self.od_transfers_ready {
                self.refresh_od_transfers();
            }
            if self.od_results.is_empty() && self.od_transfers.is_empty() {
                ui.add_space(theme::GAP_XS);
                if self.od_plan_query.is_none() {
                    match self.od_message.as_deref() {
                        Some(message) => {
                            empty_state(ui, ui_text(TrKey::TabOd, self.locale), message)
                        }
                        None => empty_state(
                            ui,
                            i18n::tr(ui.ctx(), TrKey::AppRouteView),
                            i18n::tr(ui.ctx(), TrKey::AppRouteEmptyHint),
                        ),
                    }
                } else {
                    let from = self.od_from.trim();
                    let to = self.od_to.trim();
                    empty_state(
                        ui,
                        i18n::tr(ui.ctx(), TrKey::AppRouteView),
                        &i18n::tr(ui.ctx(), TrKey::AppNoOdPlanDefault)
                            .replace("{from}", from)
                            .replace("{to}", to),
                    );
                }
                return;
            }
            self.ensure_od_fares();
            self.od_routes()
        };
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
        if (!custom || custom_default) && self.od_truncated {
            // 与表格上方那句同一口径：截断发生在 `lltdb` 里，开场就交代一声。
            let limit = OD_RESULT_LIMIT.to_string();
            ui.label(
                meta(
                    i18n::tr(ui.ctx(), TrKey::AppDirectTruncated)
                        .replace("{limit}", &limit)
                        .replace("{limit}", &limit),
                )
                .weak(),
            );
            ui.add_space(theme::GAP_XS);
        }
        // 控件在侧栏里 / 定制页里都不再画；触摸屏的排序在底栏（`action_bar`）。
        let header = if custom || self.side_controls {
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
            self.table_cursor.reorder = true;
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
            // 结果区只有这半边：没查过时说「输入…」；查过但没直达 / 站名没解析出来时
            // 在这里显示 `od_message`；真的被筛选筛空时才说「当前筛选没有车次」。
            match self.od_message.as_deref() {
                Some(message) => empty_state(ui, ui_text(TrKey::TabOd, self.locale), message),
                None if self.od_results.is_empty() => empty_state(
                    ui,
                    ui_text(TrKey::TabOd, self.locale),
                    i18n::tr(ui.ctx(), TrKey::AppOdEmptyHint),
                ),
                None => empty_state(
                    ui,
                    i18n::tr(ui.ctx(), TrKey::AppFilterNoTrains),
                    i18n::tr(ui.ctx(), TrKey::AppFilterNoTrainsHint),
                ),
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
        // 排序可能来自本帧更早画的三栏带 / 触摸底栏：那时旧排序的行号已经对不上新列表，
        // 只能拿上一帧记下的行身份；本帧才点排序 chip 时，上面这份排序还是旧顺序，
        // 直接按当前光标行取身份即可。
        let mut cursor_key = if self.table_cursor.reorder {
            self.od_cursor_key.clone()
        } else {
            let before: Vec<&OdResult> =
                running.iter().chain(not_running.iter()).copied().collect();
            self.table_cursor
                .row
                .and_then(|row| before.get(row).copied())
                .map(od_row_key)
        };
        // 桌面端的「排序 + 计数」并排一行：宽了就横向铺开，窄到放不下时计数自动
        // 换到下一行（跟以前一样两行）。触摸屏两者都在底栏，这里不画。
        let running_count = running.len();
        // 「N 趟直达」就是两个圆点相加，不再重复写；只有加不出来的才作补充说明。
        let note = if self.bottom_bar() {
            None
        } else if self.od_truncated {
            // 截断发生在 lltdb 里，且当日开行的已经优先保住，这里只报「还有更晚的」。
            {
                let limit = OD_RESULT_LIMIT.to_string();
                Some(
                    i18n::tr(ui.ctx(), TrKey::AppCandidatesTruncated)
                        .replace("{limit}", &limit)
                        .replace("{limit}", &limit),
                )
            }
        } else if filtered.len() != self.od_results.len() {
            Some(
                i18n::tr(ui.ctx(), TrKey::AppBeforeFilterCount)
                    .replace("{count}", &self.od_results.len().to_string()),
            )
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
            self.table_cursor.reorder = true;
        }
        let rows: Vec<&OdResult> = running.iter().chain(not_running.iter()).copied().collect();
        if self.table_cursor.reorder {
            // 换排序：默认被动停在第一行时从新顺序开头看起；用户已经选过车次则
            // 把原来那一趟找回来，不让选中行／详情跟列表错开。
            let previous = cursor_key
                .as_ref()
                .and_then(|key| rows.iter().position(|hit| od_row_key(hit) == *key));
            self.table_cursor.settle_after_sort(rows.len(), previous);
        } else if let Some(key) = cursor_key.take()
            && let Some(index) = rows.iter().position(|hit| od_row_key(hit) == key)
        {
            // 非排序变化（筛选 / 在线行增减）仍把光标留在同一趟车上。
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
        self.od_cursor_key = self
            .table_cursor
            .row
            .and_then(|row| rows.get(row))
            .map(|hit| od_row_key(hit));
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
        label_width: f32,
        label: &str,
        options: &BTreeSet<String>,
        available: &BTreeSet<String>,
        selected: &mut Option<String>,
    ) -> bool {
        let mut changed = false;
        let data_locale = i18n::data_locale(ui.ctx());
        form_label_cell(ui, label, label_width);
        if chip_button_ui(
            ui,
            selected.is_none(),
            RichText::new(i18n::tr(ui.ctx(), TrKey::AppAll)).size(theme::FONT_META),
            theme::chip_min_width(),
        )
        .clicked()
        {
            *selected = None;
            changed = true;
        }
        for option in options {
            let active = selected.as_deref() == Some(option.as_str());
            let enabled = available.contains(option);
            let shown = llt_i18n::data::place(data_locale, option);
            let response = ui.add_enabled(
                enabled,
                egui::Button::selectable(
                    active,
                    centered_text_atoms(RichText::new(shown).size(theme::FONT_META)),
                )
                .min_size(egui::vec2(theme::chip_min_width(), 0.0))
                .gap(0.0)
                .frame_when_inactive(true),
            );
            if response.clicked() {
                *selected = Some(option.clone());
                changed = true;
            }
            if !enabled {
                response.on_disabled_hover_text(
                    i18n::tr(ui.ctx(), TrKey::AppNoDirectToOption).replace("{option}", shown),
                );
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
            ui.label(i18n::tr(ui.ctx(), TrKey::AppNoTrainSelected));
            return;
        };
        let mut close = false;
        let mut back = None;
        let previous = self.train_back.clone();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::header_height();
            egui::Sides::new()
                .height(theme::header_height())
                .extend()
                .show(
                    ui,
                    |ui| {
                        ui.label(bold(&code).size(theme::FONT_CODE));
                        ui.add_space(theme::GAP_S);
                        ui.label(meta(
                            i18n::tr(ui.ctx(), TrKey::AppOnlineRunningTitle)
                                .replace("{date}", &date_ymd(ymd(date))),
                        ));
                    },
                    |ui| {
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
                                .on_hover_text(
                                    i18n::tr(ui.ctx(), TrKey::AppBackToPrevious)
                                        .replace("{previous}", previous),
                                )
                                .clicked()
                            {
                                back = Some(*index);
                            }
                        }
                    },
                );
        });
        ui.add_space(theme::GAP_S);
        // 点了行 / 回车就是明确要看这趟车：跳过车次页那 450 ms 的输入防抖。
        let lookup = &mut self.detail_lookup;
        lookup.sync_now(ui.ctx(), &code, date);
        match lookup.state(&code, date) {
            OnlineTrainState::Failed(error) => {
                let error = error.message(i18n::locale(ui.ctx()));
                online_detail_failed_ui(ui, &code, &error, || lookup.retry());
            }
            _ => {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(theme::FONT_META));
                    ui.add_space(theme::GAP_S);
                    ui.label(meta(
                        i18n::tr(ui.ctx(), TrKey::AppQueryingStops).replace("{code}", &code),
                    ));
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
            i18n::tr(ui.ctx(), TrKey::AppOnlineRunningTitle)
                .replace("{date}", &date_ymd(detail.summary.date_from))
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
                    title: i18n::tr(ui.ctx(), TrKey::AppStopsTable),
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
                    let natural = stops_table_width(ui, stop_columns.as_deref(), viewport);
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
                                title: i18n::tr(ui.ctx(), TrKey::AppStopsTable),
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
                    let picked = {
                        scrollable_table_with_max_height(
                            ui,
                            ("train_stops_page", self.detail_gen),
                            stops_height,
                            theme::detail_header_total(),
                            Some(stops_height),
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
                    };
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
                    title: i18n::tr(ui.ctx(), TrKey::AppStopsTable),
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
                let summary = via_entry_summary(&extras.via, self.locale);
                let entries = [Entry {
                    id: "via-side",
                    title: i18n::tr(ui.ctx(), TrKey::AppVia),
                    summary: &summary,
                    hint: "",
                    arrow: Some(via_side_open),
                    hover: if via_side_open {
                        i18n::tr(ui.ctx(), TrKey::AppViaCollapse)
                    } else {
                        i18n::tr(ui.ctx(), TrKey::AppViaSplit)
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
                        let natural = stops_table_width(ui, stop_columns.as_deref(), viewport);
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
        // 标题行：左标题右「关闭」。经由表里站点自上而下就是走行，抬头不必再报始发终到。
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::header_height();
            egui::Sides::new()
                .height(theme::header_height())
                .extend()
                .show(
                    ui,
                    |ui| {
                        ui.label(bold(i18n::tr(ui.ctx(), TrKey::AppVia)).size(theme::FONT_SECTION));
                        ui.add_space(theme::GAP_S);
                        ui.label(bold(&code).size(theme::FONT_BODY));
                    },
                    |ui| {
                        if ui
                            .add(egui::Button::new(meta(i18n::tr(ui.ctx(), TrKey::AppClose))))
                            .clicked()
                        {
                            close = true;
                        }
                    },
                );
        });
        ui.add_space(theme::GAP_XS);
        // 图例行：「只看车站」在左，图例靠右。英文 / 日文图例更宽，栏内放不下时
        // 先把图例整体换到下一行按项折行，别在分栏右侧互相挤压 / 裁切。
        let legend_width = via_legend_width(ui);
        let stations_width = via_stations_only_reserve(ui);
        if stations_width + theme::GAP_S + legend_width <= ui.available_width() {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = theme::chip_height();
                egui::Sides::new()
                    .height(theme::chip_height())
                    .extend()
                    .show(
                        ui,
                        |ui| {
                            ui.checkbox(
                                &mut stations_only,
                                meta(i18n::tr(ui.ctx(), TrKey::AppStationsOnly)),
                            );
                        },
                        |ui| {
                            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                            via_legend_ui(ui);
                        },
                    );
            });
        } else {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = theme::chip_height();
                ui.checkbox(
                    &mut stations_only,
                    meta(i18n::tr(ui.ctx(), TrKey::AppStationsOnly)),
                );
            });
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
                        let canonical = self
                            .station_board_for
                            .as_deref()
                            .unwrap_or(self.station_query.trim());
                        llt_i18n::data::place(self.data_locale, canonical).to_owned()
                    } else {
                        self.tab.label(self.locale).to_string()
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
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::AppBackToLabel).replace("{label}", &label))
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
            Ok(None) => {
                self.error =
                    Some(ui_text(TrKey::AppDutyTrainNotFound, self.locale).replace("{code}", code))
            }
            Err(err) => {
                self.error = Some(
                    ui_text(TrKey::AppLookupTrainFailed, self.locale)
                        .replace("{err}", &err.to_string()),
                )
            }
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
        self.settle_history(ui.ctx());
        // 历史下拉开着时先消费 ↑/↓/Enter/Esc，别让焦点导航或结果表抢走。
        self.poll_history_keys(ui.ctx());
        self.handle_shortcuts(ui.ctx());
        self.handle_tab_keys(ui.ctx());
        self.handle_escape(ui.ctx());
        // 数据页的后台任务（启动时的版本检查、下载重建）在任何页面都要收尾：
        // 否则用户不打开「设置」就永远看不到结果，库也一直不重开。
        self.poll_data(ui.ctx());
        self.online.poll();
        // 查到的站对节流写回盘上（`FLUSH_EVERY`），下次同一查询首帧就能按真价排。
        self.online
            .flush_fares(&self.fares_path, clock::today(), self.locale);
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
        self.sync_system_bars(ui.ctx());
        if !self.window_fitted {
            self.window_fitted = true;
            fit_window(ui.ctx());
        }

        // Android 的窗口是 edge-to-edge 的：先给整个屏幕铺一层底色，再把内容
        // 框缩进安全区，免得上栏被状态栏盖住、底部表格被导航条盖住。
        let full = ui.max_rect();
        let safe = ui.ctx().content_rect();
        if safe == full {
            self.body(ui);
            self.filter_sheet_overlay(ui.ctx());
            self.custom_sheet_overlay(ui.ctx());
            return;
        }
        ui.painter().rect_filled(full, 0.0, ui.visuals().panel_fill);
        ui.scope_builder(egui::UiBuilder::new().max_rect(safe), |ui| self.body(ui));
        self.filter_sheet_overlay(ui.ctx());
        self.custom_sheet_overlay(ui.ctx());
    }

    /// 每帧开画之前，把平台侧探到的安全区与系统深浅色写进 `RawInput`。
    ///
    /// 这两件事都走 egui 的官方输入通道：`safe_area_insets` 被 `content_rect()`、
    /// `Modal`、`Popup`、`Area` 自动消费；`system_theme` 进入 `Memory`，点「跟随系统」时
    /// 直接生效。Windows/Linux/macOS 上 winit 自己填值，这里只在平台给了回调时补缺。
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.inject_platform_input(ctx, raw_input);
    }

    /// 正常关窗时兜底一次（`persist` 的去抖窗口内可能还没写）。
    ///
    /// 签名随 eframe 的 `glow` feature 变化：本仓库只启用 wgpu 默认 feature，
    /// 所以是无参版本；哪天 feature 统一把 `glow` 打开，这里会编译失败提醒改签名。
    fn on_exit(&mut self) {
        self.flush_pending_history();
        let snapshot = self.settings();
        if snapshot != self.persisted {
            self.store(&snapshot);
        }
    }
}

impl LltApp {
    /// 平台输入补缺：安全区探针 + Android 系统深浅色。
    ///
    /// 有回调时最多每 [`INSET_PROBE_INTERVAL`] 问一次：`WindowInsets` 会因
    /// 软键盘弹出、导航栏隐藏、旋转屏幕而变，这些都不是应用能直接感知的事件；
    /// 帧本来就在跟着事件走，所以「每帧最多问一次」就够了，而且不逐帧过 JNI。
    fn inject_platform_input(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        let due = self
            .inset_probe_at
            .is_none_or(|at| at.elapsed() >= INSET_PROBE_INTERVAL);
        if (self.platform.insets.is_probe() && due)
            || self.safe_area == crate::ScreenInsets::default()
        {
            self.safe_area = self.platform.insets.read();
            self.inset_probe_at = Some(Instant::now());
        }
        if self.platform.insets.is_probe() || self.safe_area != crate::ScreenInsets::default() {
            let native_ppp = raw_input
                .viewports
                .get(&raw_input.viewport_id)
                .and_then(|viewport| viewport.native_pixels_per_point)
                .or_else(|| ctx.native_pixels_per_point())
                .unwrap_or(1.0);
            raw_input.safe_area_insets = Some(safe_area_points(
                self.safe_area,
                native_ppp * ctx.zoom_factor(),
            ));
        }
        let report = self
            .platform
            .system_theme
            .as_ref()
            .and_then(|source| source.dark());
        inject_system_theme(raw_input, report, &mut self.system_dark);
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

    /// 去掉系统栏后的逻辑屏幕尺寸，给模态窗（经由页 / 放大弹窗）排版用。
    ///
    /// `content_rect()` 已经扣掉通过 `RawInput::safe_area_insets` 注入的安全区。
    fn safe_screen(&self, ctx: &egui::Context) -> egui::Vec2 {
        ctx.content_rect().size().max(egui::vec2(240.0, 240.0))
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
            && (!self.detail_open() || rail_with_detail_fits(ui.available_width(), self.locale))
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
                (available * theme::RAIL_WIDTH_RATIO).clamp(
                    theme::rail_min_width(self.locale),
                    theme::rail_max_width(self.locale),
                )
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
                    .show(ui, |ui| {
                        let close = i18n::tr(ui.ctx(), TrKey::AppClose);
                        self.detail_ui(ui, false, close);
                    });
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
                    .show(ui, |ui| {
                        let close = i18n::tr(ui.ctx(), TrKey::AppClose);
                        self.detail_ui(ui, true, close);
                    });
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
                .exact_size(theme::landscape_rail_width(self.locale))
                .frame(theme::panel_frame(ui))
                .show(ui, |ui| self.landscape_rail(ui));
            // 设置页没有查询控件，不占那一列（页内自己就写着数据版本与深浅色）。
            if !self.landscape_collapsed && self.tab != Tab::Data {
                // 0.44 是量出来的：站站那行要「模糊 + 两个 96 点的框 + ⇌ + 间距」≈ 312 点，
                // 侧栏内容宽（扣掉左右各 12 点留白）得比它再宽一点才不会换行；英文 / 日文的
                // 排序 chips 和底栏按钮更长，最小宽度由 `theme::landscape_side_min_width` 抬高，
                // 但给结果区至少留 `LANDSCAPE_RESULT_MIN_WIDTH`。
                let available = ui.available_width();
                let side_width = (available * 0.44)
                    .clamp(
                        theme::landscape_side_min_width(self.locale),
                        theme::LANDSCAPE_SIDE_MAX_WIDTH,
                    )
                    .min((available - theme::LANDSCAPE_RESULT_MIN_WIDTH).max(0.0));
                egui::Panel::left("query_side")
                    .resizable(false)
                    .exact_size(side_width)
                    .frame(theme::panel_frame(ui))
                    .show(ui, |ui| {
                        // 底部：版本 + 主题（头部在横屏隐藏了，这里补上）+ 折叠 + 动作行。
                        egui::Panel::bottom("side_actions")
                            .frame(egui::Frame::NONE)
                            .show(ui, |ui| {
                                // 横屏控件列很窄：版本号 + 主题 + 折叠要在同一行；
                                // 收掉按钮左右内边距（高度仍是触摸热区），日文「折りたたむ」
                                // 和英文 `Side panel` 这一类标签才不会压到版本号上。
                                ui.spacing_mut().button_padding.x = theme::GAP_XS;
                                ui.add_space(theme::GAP_XS);
                                ui.separator();
                                ui.horizontal(|ui| {
                                    if let Some(version) = self.data_version {
                                        ui.label(
                                            theme::mono(llt_i18n::data_version(
                                                self.locale,
                                                &date_ymd(version),
                                            ))
                                            .weak(),
                                        )
                                        .on_hover_text(i18n::tr(ui.ctx(), TrKey::AppDbVersionTip));
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        // 右到左：先放的在最右，所以「折叠」落在浅色右边、
                                        // 紧贴它要折叠的那一栏。
                                        if ui
                                            .add(egui::Button::new(meta(i18n::tr(
                                                ui.ctx(),
                                                TrKey::AppFold,
                                            ))))
                                            .on_hover_text(i18n::tr(
                                                ui.ctx(),
                                                TrKey::AppFoldRailTip,
                                            ))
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
            let rail_min = theme::rail_min_width(self.locale);
            let max_width = (available - theme::SPLIT_MIN_CONTENT_WIDTH)
                .clamp(rail_min, theme::RAIL_RESIZE_MAX_WIDTH);
            let width = resolved_rail_width(available, self.rail_width, max_width, self.locale);
            // 只认用户在左栏边界上的拖动：读 egui 的 resize-handle 响应（id 与
            // `Panel::left(...).resizable(true)` 内部一致），窗口被动收窄时的 clamp
            // 不会覆盖配置里存的宽度。
            let resize_id = ui.scope_id().with("query_rail").with("__resize");
            let shown = egui::Panel::left("query_rail")
                .resizable(true)
                .default_size(width)
                .min_size(rail_min)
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
                                    .add(egui::Button::new(meta(i18n::tr(
                                        ui.ctx(),
                                        TrKey::AppHideRail,
                                    ))))
                                    .on_hover_text(i18n::tr(ui.ctx(), TrKey::AppHideRailTip))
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
            let resized = ui
                .ctx()
                .read_response(resize_id)
                .is_some_and(|response| response.dragged() || response.drag_stopped());
            if resized {
                let actual = shown
                    .response
                    .rect
                    .width()
                    .round()
                    .clamp(theme::RAIL_MIN_WIDTH, theme::RAIL_RESIZE_MAX_WIDTH);
                self.rail_width = Some(actual as u16);
            }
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
            self.table_cursor.reorder = true;
            self.table_cursor.reveal = true;
        }
        ui.horizontal(|ui| {
            // 横屏没有顶栏，列设置 / 视图切换都挤进这一行，间距收紧一点给计数留位置。
            ui.spacing_mut().item_spacing.x = if !self.header_visible && self.bottom_bar() {
                theme::GAP_XS
            } else {
                theme::GAP_S
            };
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
        usize::from(filter.is_active())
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
        let locale = self.locale;
        let label = if count > 0 {
            ui_text(TrKey::AppFilterCount, locale).replace("{count}", &count.to_string())
        } else {
            ui_text(TrKey::AppFilter, locale).to_owned()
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
        let locale = self.locale;
        let response = egui::Modal::new(egui::Id::unique((
            "llt-filter-sheet",
            tab.label(Locale::ZhCn),
            size_key,
        )))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(140))
        .show(ctx, |ui| {
            ui.set_width(width);
            ui.set_min_height(actual_height - inner_margin * 2.0);
            egui::Sides::new().height(header_height).extend().show(
                ui,
                |ui| {
                    ui.label(
                        bold(
                            ui_text(TrKey::AppFilterSheetTitle, locale)
                                .replace("{tab}", tab.label(locale)),
                        )
                        .size(theme::FONT_SECTION),
                    );
                },
                |ui| {
                    let done = ui_text(TrKey::AppDone, locale);
                    let done_width = (measured_text_width(
                        ui,
                        done,
                        egui::FontId::proportional(theme::FONT_BODY),
                    ) + ui.spacing().button_padding.x * 2.0)
                        .max(theme::chip_min_width());
                    if action_button_ui(ui, done, egui::vec2(done_width, header_height), true, true)
                        .clicked()
                    {
                        close = true;
                    }
                },
            );
            ui.add_space(theme::GAP_S);
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = theme::control_height();
                ui.spacing_mut().button_padding = theme::chip_padding();
                // 弹窗比桌面左栏宽松一档：chip 之间留 8 点，分组也在纵向拉开。
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                ui.spacing_mut().item_spacing.y = theme::GAP_S;
                egui::ScrollArea::vertical()
                    .id_salt("filter_sheet_scroll")
                    .min_scrolled_height(body_height)
                    .max_height(body_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(theme::GAP_XS);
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
                        ui.add_space(theme::GAP_S);
                    });
            });
            ui.add_space(theme::GAP_S);
            ui.separator();
            ui.add_space(theme::GAP_XS);
            let clear_height = (footer_height - 8.0).max(theme::control_height());
            let active = self.filter_active_count(tab) > 0;
            if action_button_ui(
                ui,
                i18n::tr(ui.ctx(), TrKey::AppClearFilter),
                egui::vec2(ui.available_width(), clear_height),
                active,
                false,
            )
            .clicked()
            {
                clear = true;
            }
        });
        if clear {
            self.clear_filters(tab);
        }
        if close || response.should_close() {
            self.filter_sheet_open = false;
        }
    }

    /// 触摸端定制中转弹窗：从路线参数行的「定制中转」进入，条件集中在一处，
    /// 行程卡片不再被 5 行表单挤掉。条件改了就即时更新（和桌面同一手感），
    /// 点「完成」只收弹窗、保留定制条件，点「清除条件」恢复默认并退回自动路线。
    fn custom_sheet_overlay(&mut self, ctx: &egui::Context) {
        if !self.bottom_bar() || !self.route_state.custom.sheet_open {
            return;
        }
        let screen = self.safe_screen(ctx);
        let outer_margin = 12.0;
        let inner_margin = 16.0;
        let width = (screen.x - outer_margin * 2.0 - inner_margin * 2.0).clamp(240.0, 480.0);
        // 弹窗按内容自适应高度（五项条件不再固定成大框、把后面的卡片压住），
        // 只给 body 一个上限：内容超出才在内部滚动，头尾（关闭 / 完成）始终固定可见。
        let header_height = theme::control_height();
        let footer_height = (theme::bar_height() - 8.0).max(theme::control_height());
        // 除表单外的固定开销：边距 + 抬头 + 底部按钮 + 两段间隙与分隔线。
        // 只用来封顶弹窗总高（不超过屏高 70%）；滚动区本身按内容自动收缩。
        let chrome = inner_margin * 2.0
            + header_height
            + footer_height
            + theme::GAP_S * 2.0
            + theme::GAP_XS * 2.0
            + 8.0;
        let max_sheet_height = (screen.y * 0.70).min((screen.y - outer_margin * 2.0).max(160.0));
        let body_max = (max_sheet_height - chrome).max(48.0);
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
        let size_key = (width.round() as i32, body_max.round() as i32);
        let mut close = false;
        let mut clear = false;
        let response = egui::Modal::new(egui::Id::unique(("llt-custom-sheet", size_key)))
            .frame(frame)
            .backdrop_color(egui::Color32::from_black_alpha(140))
            .show(ctx, |ui| {
                ui.set_width(width);
                egui::Sides::new().height(header_height).extend().show(
                    ui,
                    |ui| {
                        ui.label(
                            bold(i18n::tr(ui.ctx(), TrKey::AppCustomTransfer))
                                .size(theme::FONT_SECTION),
                        );
                    },
                    |ui| {
                        if ui
                            .add(
                                egui::Button::new(setting_label(i18n::tr(
                                    ui.ctx(),
                                    TrKey::AppClose,
                                )))
                                .min_size(egui::vec2(0.0, header_height)),
                            )
                            .clicked()
                        {
                            close = true;
                        }
                    },
                );
                ui.add_space(theme::GAP_XS);
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = header_height;
                    ui.spacing_mut().button_padding = theme::chip_padding();
                    ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                    ui.spacing_mut().item_spacing.y = theme::GAP_S;
                    egui::ScrollArea::vertical()
                        .id_salt("custom_sheet_scroll")
                        .max_height(body_max)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            self.sync_custom_suggestions();
                            let max_wait_hours = self.route_state.max_wait_hours();
                            let change = route::custom_form_ui(
                                ui,
                                &mut self.route_state.custom,
                                self.db.as_ref(),
                                max_wait_hours,
                                true,
                            );
                            if change.station_changed {
                                self.sync_custom_suggestions();
                            }
                            if change.changed {
                                self.custom_transfers_ready = false;
                            }
                        });
                });
                ui.add_space(theme::GAP_S);
                ui.separator();
                ui.add_space(theme::GAP_XS);
                let has_conditions = self.route_state.custom.has_conditions();
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::GAP_S;
                    ui.columns_const::<2, _>(|columns| {
                        let [first, second] = columns;
                        let size = egui::vec2(first.available_width(), footer_height);
                        if action_button_ui(
                            first,
                            ui_text(TrKey::AppClearConditions, self.locale),
                            size,
                            has_conditions,
                            false,
                        )
                        .clicked()
                        {
                            clear = true;
                        }
                        if action_button_ui(
                            second,
                            ui_text(TrKey::AppDone, self.locale),
                            size,
                            true,
                            true,
                        )
                        .clicked()
                        {
                            close = true;
                        }
                    });
                });
            });
        if clear {
            self.route_state.custom.reset_conditions();
            self.route_state.custom.open = false;
            self.custom_transfers_ready = false;
            close = true;
        }
        if close || response.should_close() {
            self.close_custom_sheet();
        }
    }

    /// 关掉触摸条件弹窗：条件全是默认时顺手退出定制模式，别留下「返回路线」空态。
    fn close_custom_sheet(&mut self) {
        self.route_state.custom.sheet_open = false;
        if self.custom_is_default() {
            self.route_state.custom.open = false;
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
                    title: ui_text(TrKey::TabOd, self.locale),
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
            let hover = self.online.status(self.locale).unwrap_or_default();
            if ui
                .small_button(i18n::tr(ui.ctx(), TrKey::CellsRetry))
                .on_hover_text(hover)
                .clicked()
            {
                self.online.retry();
            }
        }
        // 查到的联网状态并进计数那一行当 note（`● 22 ○ 0 · 19:56 更新`）：
        // 底栏就两行，不为了这一句小字再抬一行。放不下就整句省掉——计数在最前面，
        // 不能让它把计数拖成两行（窄屏实测被裁成「6」「4」碎片）。
        let (running, not_running) = self.running_split();
        let font = egui::FontId::proportional(theme::FONT_META);
        let note = self.online.status(self.locale).filter(|status| {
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
    fn clear_od(&mut self, ctx: &egui::Context) {
        self.od_from.clear();
        self.od_to.clear();
        self.od_last = OdField::From;
        self.focus_request = Some(FocusField::OdFrom);
        self.refresh_od();
        self.schedule_history(ctx, Tab::Od);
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
                    title: ui_text(TrKey::TabTrain, self.locale),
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
                    title: ui_text(TrKey::TabStation, self.locale),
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
        if self.route_state.custom.sheet_open {
            self.close_custom_sheet();
        } else if self.filter_sheet_open {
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

    /// 桌面键盘：Esc 依次收起经由 / 车次详情。
    ///
    /// 文本输入、日期选择、列设置 / 历史 Popup（含触屏列清单 Modal）以及筛选 / 定制中转
    /// Modal 都自己处理 Escape（`Popup::show` / `Modal::should_close`），这里不抢，
    /// 免得把下层详情关掉、最上面的弹层却还留在原地。
    fn handle_escape(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused()
            || ctx.any_popup_open()
            || columns_ui_open(ctx)
            || self.route_state.custom.sheet_open
            || self.filter_sheet_open
        {
            return;
        }
        let target = if self.via_page_open {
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
                if input.consume_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, key)) {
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
            input.consume_shortcut(&egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::F))
                || (!text_focus
                    && input.consume_shortcut(&egui::KeyboardShortcut::new(
                        Modifiers::NONE,
                        Key::Slash,
                    )))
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
                reorder: false,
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
        if ctx.egui_wants_keyboard_input()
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

    /// 「设置」页：宽屏左侧栏目导航 + 右侧单栏内容，窄屏仍是单列整页滚动。
    fn settings_ui(&mut self, ui: &mut Ui) {
        let mut outcome = crate::data::DataOutcome::default();
        let wide = ui.available_width() >= theme::WIDE_MIN_WIDTH;
        let focus_data = std::mem::take(&mut self.focus_data_section);
        if wide {
            let section_id = egui::Id::unique("settings_section");
            let mut section = ui
                .data(|data| data.get_temp::<SettingsSection>(section_id))
                .unwrap_or_default();
            if focus_data {
                section = SettingsSection::Data;
            }
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(theme::SETTINGS_NAV_WIDTH);
                    ui.spacing_mut().item_spacing.y = theme::GAP_XS;
                    for item in SettingsSection::ALL {
                        let button = egui::Button::selectable(
                            item == section,
                            RichText::new(item.label(self.locale)).size(theme::FONT_BODY),
                        )
                        .min_size(egui::vec2(
                            theme::SETTINGS_NAV_WIDTH,
                            theme::control_height(),
                        ));
                        if ui.add(button).clicked() {
                            section = item;
                        }
                    }
                    ui.data_mut(|data| data.insert_temp(section_id, section));
                });
                ui.add_space(theme::GAP_M);
                egui::ScrollArea::vertical()
                    .id_salt("settings_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // 外层是 horizontal_top；ScrollArea 内部会沿用父布局，必须显式改回竖排。
                        ui.with_layout(Layout::top_down(Align::Min), |ui| {
                            ui.set_max_width(
                                theme::SETTINGS_CONTENT_MAX_WIDTH.min(ui.available_width()),
                            );
                            ui.spacing_mut().item_spacing.y = theme::GAP_XS;
                            self.settings_section_ui(ui, section, &mut outcome, true);
                        });
                    });
            });
        } else {
            egui::ScrollArea::vertical()
                .id_salt("settings_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = theme::GAP_XS;
                    for (index, section) in SettingsSection::ALL.into_iter().enumerate() {
                        if index > 0 {
                            settings_section_divider(ui);
                        }
                        if focus_data && section == SettingsSection::Data {
                            let rect = ui
                                .scope(|ui| {
                                    self.settings_section_ui(ui, section, &mut outcome, false)
                                })
                                .response
                                .rect;
                            ui.scroll_to_rect(rect, Some(Align::Min));
                        } else {
                            self.settings_section_ui(ui, section, &mut outcome, false);
                        }
                    }
                });
        }
        self.apply_data_outcome(outcome);
    }

    /// 画一个设置栏目；宽屏导航选中它、窄屏按顺序逐段画。
    fn settings_section_ui(
        &mut self,
        ui: &mut Ui,
        section: SettingsSection,
        outcome: &mut crate::data::DataOutcome,
        wide: bool,
    ) {
        match section {
            SettingsSection::Appearance => self.appearance_settings_ui(ui),
            SettingsSection::Tables => self.table_settings_ui(ui, wide),
            SettingsSection::Startup => self.startup_settings_ui(ui),
            SettingsSection::History => self.history_settings_ui(ui),
            SettingsSection::Data => {
                // 数据是设置的一个子章节：复用它的内容，滚动容器由本页统一提供。
                setting_heading(ui, ui_text(TrKey::SettingsData, self.locale));
                self.data.contents(ui, &self.db_path, outcome);
            }
            SettingsSection::About => self.config_about_ui(ui, wide),
        }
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

    /// 「外观」小节：深浅色、界面/数据语言、界面缩放、表格行高，以及桌面上的渲染后端。
    fn appearance_settings_ui(&mut self, ui: &mut Ui) {
        let loc = self.locale;
        setting_heading(ui, ui_text(TrKey::SettingsAppearance, loc));
        let label_width = theme::setting_label_width(loc);
        setting_wrapped_row(ui, ui_text(TrKey::Theme, loc), label_width, |ui| {
            for (choice, key) in [
                (config::ThemeChoice::System, TrKey::FollowSystem),
                (config::ThemeChoice::Light, TrKey::Light),
                (config::ThemeChoice::Dark, TrKey::Dark),
            ] {
                // `Button::selectable` 只在选中时画边框，未选中的看起来像正文；
                // `frame_when_inactive(true)` 让三个选项都长成按钮。
                if ui
                    .add(
                        egui::Button::new(setting_label(ui_text(key, loc)))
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
        let language_label = match self.locale_choice {
            config::LocaleChoice::System => ui_text(TrKey::FollowSystem, loc),
            config::LocaleChoice::ZhCn => Locale::ZhCn.native_name(),
            config::LocaleChoice::En => Locale::En.native_name(),
            config::LocaleChoice::Ja => Locale::Ja.native_name(),
        };
        let language_options = [
            (
                config::LocaleChoice::System,
                ui_text(TrKey::FollowSystem, loc),
            ),
            (config::LocaleChoice::ZhCn, Locale::ZhCn.native_name()),
            (config::LocaleChoice::En, Locale::En.native_name()),
            (config::LocaleChoice::Ja, Locale::Ja.native_name()),
        ];
        if let Some(choice) = setting_choice_row(
            ui,
            ui_text(TrKey::Language, loc),
            label_width,
            "settings_language",
            self.locale_choice,
            language_label,
            &language_options,
        ) {
            self.set_locale_choice(ui.ctx(), choice);
        }
        ui.add_space(theme::GAP_XS);
        let data_language_label = match self.data_locale_choice {
            config::DataLocaleChoice::FollowUi => ui_text(TrKey::FollowInterface, loc),
            config::DataLocaleChoice::ZhCn => Locale::ZhCn.native_name(),
            config::DataLocaleChoice::En => Locale::En.native_name(),
            config::DataLocaleChoice::Ja => Locale::Ja.native_name(),
        };
        let data_language_options = [
            (
                config::DataLocaleChoice::FollowUi,
                ui_text(TrKey::FollowInterface, loc),
            ),
            (config::DataLocaleChoice::ZhCn, Locale::ZhCn.native_name()),
            (config::DataLocaleChoice::En, Locale::En.native_name()),
            (config::DataLocaleChoice::Ja, Locale::Ja.native_name()),
        ];
        if let Some(choice) = setting_choice_row(
            ui,
            ui_text(TrKey::DataLanguage, loc),
            label_width,
            "settings_data_language",
            self.data_locale_choice,
            data_language_label,
            &data_language_options,
        ) {
            self.set_data_locale_choice(ui.ctx(), choice);
        }
        ui.add_space(theme::GAP_XS);
        setting_text_row(ui, label_width, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(ui_text(TrKey::DataLanguageNote, loc))
                        .size(theme::FONT_HINT)
                        .weak(),
                )
                .wrap(),
            );
        });
        ui.add_space(theme::GAP_XS);
        let scale = (self.ui_scale * 100.0).round() as u16;
        if let Some(percent) = percent_setting_row(
            ui,
            ui_text(TrKey::InterfaceScale, loc),
            label_width,
            scale,
            80,
            160,
            loc,
        ) {
            self.set_ui_scale(ui.ctx(), f32::from(percent) / 100.0);
        }
        if let Some(percent) = percent_setting_row(
            ui,
            ui_text(TrKey::TableRowHeight, loc),
            label_width,
            self.row_percent,
            90,
            180,
            loc,
        ) {
            self.set_row_percent(percent);
        }
        if self.platform.gpu.allows_backend_choice() {
            ui.add_space(theme::GAP_XS);
            setting_wrapped_row(ui, ui_text(TrKey::RenderBackend, loc), label_width, |ui| {
                for (choice, label) in [
                    (config::GpuBackend::Auto, ui_text(TrKey::Auto, loc)),
                    (config::GpuBackend::Dx12, "DX12"),
                    (config::GpuBackend::Vulkan, "Vulkan"),
                    (config::GpuBackend::Gl, "OpenGL"),
                ] {
                    if ui
                        .add(
                            egui::Button::new(setting_label(label))
                                .selected(self.gpu_backend == choice)
                                .frame_when_inactive(true),
                        )
                        .clicked()
                    {
                        self.gpu_backend = choice;
                    }
                }
            });
            if self.gpu_backend != self.gpu_backend_at_start {
                setting_wrapped_row(ui, "", label_width, |ui| {
                    ui.label(
                        RichText::new(ui_text(TrKey::RestartToApply, loc))
                            .size(theme::FONT_BODY)
                            .color(theme::accent(ui)),
                    );
                });
            }
        }
    }

    /// 设置表格行高百分比（90–180）；行高下一帧直接跟上，不用等 egui 应用什么。
    fn set_row_percent(&mut self, percent: u16) {
        theme::set_row_percent(percent);
        self.row_percent = theme::row_percent();
    }

    /// 「表格」小节：四张表的列清单入口 + 一键恢复默认列与列宽。
    fn table_settings_ui(&mut self, ui: &mut Ui, wide: bool) {
        setting_heading(ui, ui_text(TrKey::SettingsTables, self.locale));
        let label_width = if wide {
            theme::setting_label_width(self.locale)
        } else {
            theme::SETTING_COMPACT_LABEL_WIDTH
        };
        let screen = ui.ctx().content_rect().size();
        let width = screen.x;
        let od_auto = self.od_auto_columns(width);
        let train_auto = columns::TrainColumn::auto(width);
        let station_auto = columns::StationColumn::auto(width, self.station_selected.len() > 1);
        let stop_auto = columns::StopColumn::auto(width);
        if wide {
            settings_column_picker_row(
                ui,
                ui_text(TrKey::TabOd, self.locale),
                label_width,
                ColumnTable {
                    salt: "od_results",
                    title: ui_text(TrKey::TabOd, self.locale),
                    picked: &mut self.od_columns,
                    auto: od_auto,
                },
                columns::OdColumn::ALL,
                columns::OdColumn::spec,
                screen,
            );
            settings_column_picker_row(
                ui,
                ui_text(TrKey::TabTrain, self.locale),
                label_width,
                ColumnTable {
                    salt: "train_results",
                    title: ui_text(TrKey::TabTrain, self.locale),
                    picked: &mut self.train_columns,
                    auto: train_auto,
                },
                columns::TrainColumn::ALL,
                columns::TrainColumn::spec,
                screen,
            );
            settings_column_picker_row(
                ui,
                ui_text(TrKey::TabStation, self.locale),
                label_width,
                ColumnTable {
                    salt: "station_board",
                    title: ui_text(TrKey::TabStation, self.locale),
                    picked: &mut self.station_columns,
                    auto: station_auto,
                },
                columns::StationColumn::ALL,
                columns::StationColumn::spec,
                screen,
            );
            settings_column_picker_row(
                ui,
                i18n::tr(ui.ctx(), TrKey::AppStops),
                label_width,
                ColumnTable {
                    salt: "train_stops",
                    title: i18n::tr(ui.ctx(), TrKey::AppStops),
                    picked: &mut self.stop_columns,
                    auto: stop_auto,
                },
                columns::StopColumn::ALL,
                columns::StopColumn::spec,
                screen,
            );
        } else {
            // 手机 / 窄屏：四项排成两栏两行，省掉一半纵向高度。
            let locale = self.locale;
            let od_title = ui_text(TrKey::TabOd, locale);
            let train_title = ui_text(TrKey::TabTrain, locale);
            let station_title = ui_text(TrKey::TabStation, locale);
            let stops_title = i18n::tr(ui.ctx(), TrKey::AppStops);
            ui.columns(2, |columns| {
                let (left_cols, right_cols) = columns.split_at_mut(1);
                let left = &mut left_cols[0];
                let right = &mut right_cols[0];
                settings_column_picker_row(
                    left,
                    od_title,
                    label_width,
                    ColumnTable {
                        salt: "od_results",
                        title: od_title,
                        picked: &mut self.od_columns,
                        auto: od_auto,
                    },
                    columns::OdColumn::ALL,
                    columns::OdColumn::spec,
                    screen,
                );
                settings_column_picker_row(
                    right,
                    train_title,
                    label_width,
                    ColumnTable {
                        salt: "train_results",
                        title: train_title,
                        picked: &mut self.train_columns,
                        auto: train_auto,
                    },
                    columns::TrainColumn::ALL,
                    columns::TrainColumn::spec,
                    screen,
                );
                left.add_space(theme::GAP_XS);
                right.add_space(theme::GAP_XS);
                settings_column_picker_row(
                    left,
                    station_title,
                    label_width,
                    ColumnTable {
                        salt: "station_board",
                        title: station_title,
                        picked: &mut self.station_columns,
                        auto: station_auto,
                    },
                    columns::StationColumn::ALL,
                    columns::StationColumn::spec,
                    screen,
                );
                settings_column_picker_row(
                    right,
                    stops_title,
                    label_width,
                    ColumnTable {
                        salt: "train_stops",
                        title: stops_title,
                        picked: &mut self.stop_columns,
                        auto: stop_auto,
                    },
                    columns::StopColumn::ALL,
                    columns::StopColumn::spec,
                    screen,
                );
            });
        }
        ui.add_space(theme::GAP_S);
        let confirmed = confirm_action(
            ui,
            egui::Id::unique("settings_reset_tables"),
            ui_text(TrKey::AppResetTables, self.locale),
            ui_text(TrKey::AppResetTablesPrompt, self.locale),
            ui_text(TrKey::AppConfirmReset, self.locale),
        );
        if confirmed {
            self.reset_table_columns(ui.ctx());
        }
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
        setting_heading(ui, ui_text(TrKey::SettingsStartup, self.locale));
        ui.checkbox(
            &mut self.check_updates_on_startup,
            setting_label(ui_text(TrKey::AppStartupUpdate, self.locale)),
        );
    }

    /// 「搜索历史」小节：显示各页条数，并提供带确认的一键清空。
    fn history_settings_ui(&mut self, ui: &mut Ui) {
        setting_heading(ui, ui_text(TrKey::SettingsHistory, self.locale));
        let label_width = theme::setting_label_width(self.locale);
        setting_wrapped_row(
            ui,
            ui_text(TrKey::AppRecorded, self.locale),
            label_width,
            |ui| {
                ui.label(setting_label(
                    ui_text(TrKey::AppHistorySummary, self.locale)
                        .replace("{trains}", &self.history.train.len().to_string())
                        .replace("{stations}", &self.history.station.len().to_string())
                        .replace("{od}", &self.history.od.len().to_string()),
                ));
            },
        );
        if self.history.is_empty() {
            return;
        }
        ui.add_space(theme::GAP_XS);
        let confirmed = confirm_action(
            ui,
            egui::Id::unique("settings_clear_history"),
            ui_text(TrKey::AppClearHistory, self.locale),
            ui_text(TrKey::AppClearHistoryPrompt, self.locale),
            ui_text(TrKey::AppConfirmClear, self.locale),
        );
        if confirmed {
            self.history.clear();
            self.history_pending = None;
            self.history_pending_at = None;
        }
    }

    /// 「关于」小节：应用版本、当前渲染后端、配置文件路径与恢复默认设置。
    ///
    /// 宽屏按标签列逐行排；窄屏把版本与渲染合成一行，复制按钮并到路径标签行，
    /// 整块少占两三行。
    fn config_about_ui(&mut self, ui: &mut Ui, wide: bool) {
        setting_heading(ui, ui_text(TrKey::SettingsAboutHeading, self.locale));
        let backend = renderer_label(&self.platform.active_gpu, self.locale);
        let version = env!("CARGO_PKG_VERSION");
        let info_label_width = theme::setting_meta_label_width(self.locale);
        setting_info_row(
            ui,
            ui_text(TrKey::AppVersion, self.locale),
            version.to_owned(),
            info_label_width,
        );
        setting_info_row(
            ui,
            ui_text(TrKey::AppCurrentRenderer, self.locale),
            backend,
            info_label_width,
        );
        settings_config_path_ui(ui, &self.config_path, info_label_width, !wide);
        ui.add_space(if wide { theme::GAP_S } else { theme::GAP_XS });
        let confirmed = confirm_action(
            ui,
            egui::Id::unique("settings_reset_defaults"),
            ui_text(TrKey::AppResetDefaults, self.locale),
            ui_text(TrKey::AppResetDefaultsPrompt, self.locale),
            ui_text(TrKey::AppConfirmRestore, self.locale),
        );
        if confirmed {
            self.reset_display_settings(ui.ctx());
        }
    }

    /// 恢复设置页能改的外观 / 表格 / 启动项（不动查询词、搜索历史与数据库）。
    fn reset_display_settings(&mut self, ctx: &egui::Context) {
        self.set_theme(ctx, config::ThemeChoice::System);
        self.set_ui_scale(ctx, 1.0);
        self.set_row_percent(100);
        self.gpu_backend = config::GpuBackend::Auto;
        self.rail_width = None;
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
        self.data
            .poll(&self.db_path, &mut outcome, i18n::locale(ctx));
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
        let back = ui_text(TrKey::AppBack, self.locale);
        self.detail_ui(ui, true, back);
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
    let locale = i18n::locale(ui.ctx());
    ui.add(
        egui::Label::new(meta(weekday_label(*date, locale)).weak())
            .wrap_mode(egui::TextWrapMode::Extend),
    );
    let current_date = clock::today();
    if *date != current_date {
        ui.add_space(theme::GAP_XS);
        if ui
            .add(egui::Button::new(meta(ui_text(TrKey::AppToday, locale))))
            .clicked()
        {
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

/// 历史列表里的一条，按所属查询页区分。
#[derive(Clone)]
enum HistoryEntry {
    Train(String),
    Station(String),
    Od(OdQuery),
}

impl HistoryEntry {
    fn label(&self, _locale: Locale, data_locale: Locale) -> String {
        match self {
            Self::Train(code) => code.clone(),
            Self::Station(name) => llt_i18n::data::place_with_original(data_locale, name),
            Self::Od(query) => query.label(data_locale),
        }
    }

    fn push_into(&self, history: &mut History) {
        match self {
            Self::Train(code) => {
                history.push_train(code);
            }
            Self::Station(name) => {
                history.push_station(name);
            }
            Self::Od(query) => {
                history.push_od(&query.from, &query.to);
            }
        }
    }
}

/// 历史下拉的稳定 id：不管控件画在左栏、顶行还是底栏，都认同一份开合与高亮状态。
fn history_popup_id(tab: Tab) -> egui::Id {
    egui::Id::unique(("llt_search_history", tab))
}

/// 收起三个查询页的历史下拉（点输入框、切页时用）。
fn close_history_popups(ctx: &egui::Context) {
    for tab in [Tab::Od, Tab::Train, Tab::Station] {
        egui::Popup::close_id(ctx, history_popup_id(tab));
    }
}

/// 查询行末尾那一截的处理结果。
#[derive(Default)]
struct TailResponse {
    /// 日期变了：站站 / 车站要重查（开行状态按日期算）。
    date_changed: bool,
    fuzzy_changed: bool,
    cleared: bool,
    history: Option<HistoryPopupAction>,
}

/// 查询行的公共尾巴：历史、日期（星期 + 「今天」）、模糊开关、清空、摘要。
///
/// 三个查询页的输入行都是「输入 → 历史 → 日期 → 模糊 → 清空 → 摘要」，差别只在有没有
/// 模糊开关、要不要摘要。以前三处各抄一份，日期带不带星期、清空在不在都靠自觉，
/// 于是同一件事三个样；现在尾巴统一走这里，输入框与刷新仍由各页自己管。
// 参数多是因为「历史 + 日期 + 模糊 + 清空 + 摘要」本来就是同一行的几件独立控件；
// 打成结构体反而让三个调用点都要多写一遍字段名。
#[allow(clippy::too_many_arguments)]
fn query_row_tail(
    ui: &mut Ui,
    tab: Tab,
    history: &[HistoryEntry],
    date: &mut Date,
    date_salt: &'static str,
    fuzzy: Option<FuzzyToggle<'_>>,
    clear: bool,
    summary: Option<String>,
) -> TailResponse {
    let mut out = TailResponse {
        history: history_button_ui(ui, tab, history, None),
        date_changed: date_picker(ui, date, date_salt),
        ..TailResponse::default()
    };
    if let Some(FuzzyToggle { value, label, tip }) = fuzzy {
        out.fuzzy_changed = ui.checkbox(value, meta(label)).on_hover_text(tip).changed();
    }
    if clear {
        out.cleared = ui
            .add(egui::Button::new(meta(i18n::tr(ui.ctx(), TrKey::AppClear))))
            .clicked();
    }
    if let Some(summary) = summary {
        ui.label(meta(summary).weak());
    }
    out
}

/// 桌面左栏查询选项区的回执（字段含义同 [`TailResponse`]）。
#[derive(Default)]
struct RailOptionsResponse {
    date_changed: bool,
    fuzzy_changed: bool,
    cleared: bool,
    history: Option<HistoryPopupAction>,
}

/// 桌面左栏的查询选项区：把输入框下那堆控件从「平铺换行」改成三行整齐的表单。
///
/// ```text
/// 日期   [2026-11-08 周日] [今天]
/// 匹配   [ ] 模糊站名              （车次页没有这一行）
/// [ 历史 ] [ 列设置 ] [ 清空 ]      （三等分整行按钮条）
/// 当前   北京 · 11 站               （车站页有摘要时才有）
/// ```
///
/// 左栏高度富余而宽度固定（300–360，内宽约 276–336），标签列和按钮条用同一份宽度：
/// 右侧控件都从 `RAIL_LABEL_WIDTH` 那条竖线开始；操作按钮三等分铺满整栏，不再随字数
/// 和可用宽度随机换行。「清空」没有可清的内容时置灰常驻，行高和按钮位置保持稳定。
/// 窄窗 / 触摸屏不走这里，仍用 `query_row_tail` 的紧凑横排。
#[allow(clippy::too_many_arguments)]
fn rail_query_options_ui<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    tab: Tab,
    history: &[HistoryEntry],
    date: &mut Date,
    date_salt: &'static str,
    fuzzy: Option<FuzzyToggle<'_>>,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
    can_clear: bool,
    summary: Option<String>,
) -> RailOptionsResponse {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = theme::GAP_S;
        let locale = i18n::locale(ui.ctx());
        let date_changed = form_row(ui, ui_text(TrKey::AppDateLabel, locale), |ui| {
            // 栏宽压到最小（300）又遇到非今天的日期时，「今天」按钮放不下也不会被裁掉。
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                date_picker(ui, date, date_salt)
            })
            .inner
        });
        let fuzzy_changed = fuzzy.is_some_and(|FuzzyToggle { value, label, tip }| {
            form_row(ui, ui_text(TrKey::AppMatchLabel, locale), |ui| {
                ui.checkbox(value, meta(label)).on_hover_text(tip).changed()
            })
        });
        let gap = theme::GAP_S;
        let button_width = ((ui.available_width() - gap * 2.0) / 3.0).floor().max(48.0);
        let size = egui::vec2(button_width, theme::control_height());
        let mut history_action = None;
        let mut cleared = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            history_action = history_button_ui(ui, tab, history, Some(size));
            column_picker_sized(ui, table, all, spec, screen, size);
            if ui
                .add_enabled(
                    can_clear,
                    egui::Button::new(meta(ui_text(TrKey::AppClear, locale))).min_size(size),
                )
                .clicked()
            {
                cleared = true;
            }
        });
        if let Some(summary) = summary {
            form_row(ui, ui_text(TrKey::AppCurrentLabel, locale), |ui| {
                ui.label(meta(summary).weak());
            });
        }
        RailOptionsResponse {
            date_changed,
            fuzzy_changed,
            cleared,
            history: history_action,
        }
    })
    .inner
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

/// 查询输入框：文字与占位符水平、垂直都居中（桌面与触摸屏一致）。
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
pub(crate) fn query_field(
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
    if response.clicked() || response.changed() {
        close_history_popups(ui.ctx());
    }
    response
}

/// 把物理像素的安全区换算成 egui 要的逻辑点（`SafeAreaInsets`）。
fn safe_area_points(area: crate::ScreenInsets, pixels_per_point: f32) -> egui::SafeAreaInsets {
    if area == crate::ScreenInsets::default() {
        return egui::SafeAreaInsets::default();
    }
    let scale = 1.0 / pixels_per_point.max(f32::EPSILON);
    let points = |value: u32| (value as f32 * scale).round();
    egui::SafeAreaInsets(MarginF32 {
        left: points(area.left),
        right: points(area.right),
        top: points(area.top),
        bottom: points(area.bottom),
    })
}

/// 「跟随系统」时用平台报的深浅色补上 `RawInput::system_theme`。
///
/// winit 已经报了值（桌面）就以 winit 为准；平台报 `None` 时沿用上一次记住的值。
fn inject_system_theme(
    raw_input: &mut egui::RawInput,
    report: Option<bool>,
    cached: &mut Option<bool>,
) {
    if let Some(dark) = report {
        *cached = Some(dark);
    }
    if raw_input.system_theme.is_none()
        && let Some(dark) = *cached
    {
        raw_input.system_theme = Some(if dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
    }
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
    egui::TextEdit::singleline(text)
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
        })
        // 桌面与触摸屏统一：文字与占位符在框内水平、垂直居中，更像查询框而不是表单输入。
        .align(egui::Align2::CENTER_CENTER)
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

/// 配置 / 历史落盘用的查询词：已经解析到 canonical 站名或同城组时写 canonical，
/// 尚未解析时保留用户原始输入（下一次解析成功后再收敛）。
fn canonical_query(input: &str, resolved: Option<&str>) -> String {
    resolved.unwrap_or(input).trim().to_owned()
}

/// 站名只做全角转半角并去掉首尾空白，中文本身不改动。
pub(crate) fn normalize_station(input: &str) -> String {
    normalize_width(input).trim().to_owned()
}

/// 解析定制中转的换乘站：城市名取同城组全部车站，具体站名只取这一站。
///
/// 返回 `(station_index 列表, 展示文案, 是否多站)`。判据：`same_city_selection`
/// 查到站名且标题不是输入本身（如输入「北京南」返回组标题「北京」）时按单站；
/// 输入就是组名（如「北京」）时按整组。
fn resolve_custom_station(
    db: &Db,
    query: &str,
    locale: Locale,
    data_locale: Locale,
) -> Option<(Vec<i64>, String, bool)> {
    let selection = db.same_city_selection_in(query, data_locale).ok()??;
    let canonical = db.find_station_in(query).ok().flatten();
    if let Some(canonical) = canonical.as_deref()
        && let Some(index) = db.station_index(canonical).ok().flatten()
        && selection.title != query
        && canonical != selection.title
    {
        return Some((
            vec![index],
            ui_text(TrKey::AppSingleStation, locale)
                .replace("{name}", llt_i18n::data::place(data_locale, canonical)),
            false,
        ));
    }
    let indices: Vec<i64> = selection
        .stations
        .iter()
        .map(|choice| choice.index)
        .collect();
    if indices.is_empty() {
        return None;
    }
    if indices.len() == 1 {
        let name = llt_i18n::data::place(data_locale, &selection.stations[0].name);
        return Some((
            indices,
            ui_text(TrKey::AppSingleStation, locale).replace("{name}", name),
            false,
        ));
    }
    let sep = llt_i18n::ui::list_separator(data_locale);
    let mut preview = selection
        .stations
        .iter()
        .take(2)
        .map(|choice| llt_i18n::data::place(data_locale, &choice.name))
        .collect::<Vec<_>>()
        .join(sep);
    if selection.stations.len() > 2 {
        preview = ui_text(TrKey::AppStationListPreviewMore, locale).replace("{preview}", &preview);
    }
    let title = llt_i18n::data::place(data_locale, &selection.title);
    Some((
        indices,
        ui_text(TrKey::AppStationListPreview, locale)
            .replace("{title}", title)
            .replace("{count}", &selection.stations.len().to_string())
            .replace("{preview}", &preview),
        true,
    ))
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
/// 固定宽度的灰色表单标签格：桌面左栏与筛选 / 路线参数行共用。
///
/// 与设置页的 [`setting_label_cell`] 同一个做法（先占位再画，光标按固定宽度推进），
/// 尺寸跟当前作用域的控件高度走（左栏普通行是 `control_height`，筛选 chips 行是
/// `chip_height`），所有右侧控件就从同一条竖线开始，换行也回到这一列。
pub(crate) fn form_label_cell(ui: &mut Ui, text: &str, width: f32) {
    let height = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    let mut label_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    label_ui.add(egui::Label::new(meta(text).weak()).truncate());
}

/// 用指定标签列宽度画一行表单（路线参数用 [`theme::ROUTE_LABEL_WIDTH`]，其余用短标签）。
pub(crate) fn form_row_with_width<R>(
    ui: &mut Ui,
    label: &str,
    width: f32,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_S;
        form_label_cell(ui, label, width);
        add(ui)
    })
    .inner
}

/// 桌面左栏的一行表单：左侧固定宽短标签，右侧控件（整行从同一条竖线开始）。
pub(crate) fn form_row<R>(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    form_row_with_width(
        ui,
        label,
        theme::rail_label_width(i18n::locale(ui.ctx())),
        add,
    )
}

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

/// 一段 `LayoutJob` 的排版宽度（用于判断顶栏标题 + 数据版本放不放得下）。
fn layout_job_width(ui: &Ui, job: &egui::text::LayoutJob) -> f32 {
    ui.ctx()
        .fonts_mut(|fonts| fonts.layout_job(job.clone()))
        .size()
        .x
}

/// 顶栏抬头排版：标题 + 数据版本整段放得下才带上版本，否则只留标题（返回的 bool
/// 表示版本是否真的画进了 `job`）。宁可整段省掉版本，也不要把日期从中间截掉。
fn fitted_header_job(
    ui: &Ui,
    title: &str,
    title_size: f32,
    version: Option<(&str, egui::FontId)>,
    available: f32,
) -> (egui::text::LayoutJob, bool) {
    let title_job = header_text(ui, title, title_size, None);
    match version {
        Some((text, font)) => {
            let full = header_text(ui, title, title_size, Some((text, font)));
            if layout_job_width(ui, &full) <= available {
                (full, true)
            } else {
                (title_job, false)
            }
        }
        None => (title_job, false),
    }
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

/// 设置页「表格」里的一个列设置入口：标签 + 「列设置」按钮。
fn settings_column_picker_row<C>(
    ui: &mut Ui,
    label: &str,
    label_width: f32,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
) where
    C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup,
{
    ui.horizontal(|ui| {
        setting_label_cell(ui, label, label_width);
        column_picker(ui, table, all, spec, screen);
    });
}

/// 设置页「标签 + 值」一行（版本、渲染后端等）：标签用灰色小字，与数据页信息行一致。
fn setting_info_row(ui: &mut Ui, label: &str, value: String, label_width: f32) {
    ui.horizontal(|ui| {
        setting_meta_label_cell(ui, label, label_width);
        ui.label(theme::mono(value));
    });
}

/// 设置页「配置文件」一行：路径可换行，旁边给复制按钮，点击后短时回显「已复制」。
///
/// `compact` 时按钮并到「配置文件」标签行右侧，路径独占下一行。
fn settings_config_path_ui(ui: &mut Ui, path: &std::path::Path, label_width: f32, compact: bool) {
    let path_text = path.display().to_string();
    let copy_id = egui::Id::unique("settings_copy_config_path");
    let copied_at = ui.data(|data| data.get_temp::<Instant>(copy_id));
    let recently = copied_at.is_some_and(|at| at.elapsed() < Duration::from_secs(2));
    let locale = i18n::locale(ui.ctx());
    let label = if recently {
        ui_text(TrKey::AppCopied, locale)
    } else {
        ui_text(TrKey::AppCopyPath, locale)
    };
    let copy = |ui: &mut Ui| {
        if ui.add(egui::Button::new(setting_label(label))).clicked() {
            ui.ctx().copy_text(path_text.clone());
            ui.data_mut(|data| data.insert_temp(copy_id, Instant::now()));
            ui.ctx().request_repaint_after(Duration::from_secs(2));
        }
    };
    if compact {
        // 窄屏下按钮并到「配置文件」标签行右侧，路径独占下一行：英文 / 日文的
        // `Copy path` / `パスをコピー` 比中文按钮宽，挤在同一行会把按钮推出面板。
        egui::Sides::new().shrink_left().show(
            ui,
            |ui| {
                setting_meta_label_cell(ui, ui_text(TrKey::AppConfigFile, locale), label_width);
            },
            |ui| copy(ui),
        );
        ui.add(egui::Label::new(theme::mono(compact_path_text(path))).truncate())
            .on_hover_text(path_text.clone());
    } else {
        ui.horizontal_top(|ui| {
            setting_meta_label_cell(ui, ui_text(TrKey::AppConfigFile, locale), label_width);
            ui.vertical(|ui| {
                ui.add(egui::Label::new(theme::mono(path_text.clone())).wrap());
                copy(ui);
            });
        });
    }
}

/// 窄屏「配置文件」只显示末两级（`…/files/llt-gui.json`），完整路径在悬停提示和复制里。
fn compact_path_text(path: &std::path::Path) -> String {
    let parts: Vec<String> = path
        .components()
        .rev()
        .take(2)
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    if path.components().count() > 2 && parts.len() == 2 {
        let sep = std::path::MAIN_SEPARATOR;
        format!("…{sep}{}{sep}{}", parts[1], parts[0])
    } else {
        path.display().to_string()
    }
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
        if ui
            .add(egui::Button::new(setting_label(i18n::tr(
                ui.ctx(),
                TrKey::AppCancel,
            ))))
            .clicked()
        {
            ui.data_mut(|data| data.remove_temp::<bool>(id));
        }
    });
    if confirmed {
        ui.data_mut(|data| data.remove_temp::<bool>(id));
    }
    confirmed
}

/// 设置页信息行的灰色小字标签格：与 [`setting_label_cell`] 同一套占位方式。
fn setting_meta_label_cell(ui: &mut Ui, text: &str, width: f32) {
    let height = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let mut label_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    label_ui.add(egui::Label::new(meta(text).weak()).truncate());
}

/// 设置页「标签 + 一组可换行控件」：标签仍占左侧固定列，控件在右侧列内换行。
///
/// 直接对整行用 `horizontal_wrapped` 时，折到第二行的按钮会退回到页边、
/// 跑到标签下面；把可换行的控件放进右侧竖列后，第二行仍与第一行控件左对齐。
fn setting_wrapped_row(ui: &mut Ui, label: &str, label_width: f32, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        setting_label_cell(ui, label, label_width);
        ui.vertical(|ui| {
            ui.horizontal_wrapped(add);
        });
    });
}

/// 设置页「固定标签列 + 整段说明文字」行。
///
/// 说明文字是单个可换行的 `Label`；不能塞进 [`setting_wrapped_row`] 的
/// `horizontal_wrapped`：那会把第一行按交互行高占位，折行后首行与后续行距不一致。
fn setting_text_row(ui: &mut Ui, label_width: f32, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        setting_label_cell(ui, "", label_width);
        let width = ui.available_width();
        ui.allocate_ui_with_layout(egui::vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            add(ui);
        });
    });
}

/// 关于页「当前渲染」显示：启动时自动选后端的行为存为空串，按当前界面语言显示
/// `Auto` / `自动` / `自動`；明确探测 / 指定了后端则直接显示名字。
fn renderer_label(active_gpu: &str, locale: Locale) -> String {
    if active_gpu.is_empty() {
        ui_text(TrKey::Auto, locale).to_owned()
    } else {
        active_gpu.to_owned()
    }
}

/// 设置页「标签 + 单选下拉」一行。
///
/// 语言 / 数据语言各有四项，且文案本身会随界面语言变长；把它们全部展开成按钮时，
/// 手机窄屏会被挤成 2–3 行。这里收成一颗显示当前值的下拉按钮：平时只占一行，
/// 点开后整行选项都可点、当前项高亮，选中即回写。
fn setting_choice_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    label: &str,
    label_width: f32,
    id_salt: &'static str,
    selected: T,
    selected_text: &str,
    options: &[(T, &str)],
) -> Option<T> {
    let mut picked = None;
    ui.horizontal(|ui| {
        setting_label_cell(ui, label, label_width);
        let width = ui.available_width().min(theme::SETTING_CHOICE_WIDTH);
        egui::ComboBox::from_id_salt(id_salt)
            .selected_text(setting_label(selected_text))
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for (choice, text) in options {
                    let response = ui.selectable_label(selected == *choice, setting_label(*text));
                    if response.clicked() && *choice != selected {
                        picked = Some(*choice);
                    }
                }
            });
    });
    picked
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
    locale: Locale,
) -> Option<u16> {
    const STEP: u16 = 5;
    let mut changed = None;
    // 沿用设置页的固定标签列 + 右侧可换行控件区：英文 / 日文的 `Reset` / `リセット`
    // 比中文「重置」宽，347 点窄屏上原来把整行直接推出面板外；放不下时 Reset 换到
    // 下一行、与第一行控件左对齐，而不是裁剪按钮。
    setting_wrapped_row(ui, label, label_width, |ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        if ui
            .add_enabled(value > min, egui::Button::new("−"))
            .clicked()
        {
            changed = Some(value.saturating_sub(STEP).max(min));
        }
        ui.add_sized(
            [44.0, theme::control_height()],
            egui::Label::new(RichText::new(format!("{value}%")).strong()),
        );
        if ui
            .add_enabled(value < max, egui::Button::new("+"))
            .clicked()
        {
            changed = Some((value + STEP).min(max));
        }
        if ui
            .button(setting_label(ui_text(TrKey::Reset, locale)))
            .clicked()
        {
            changed = Some(100);
        }
    });
    changed
}

/// 真粗体：`RichText::strong()` 只改颜色，真正加粗要指定字体族。
pub(crate) fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(fonts::bold_family())
}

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
pub(crate) fn popup_open(ui: &Ui, salt: &str) -> bool {
    egui::Popup::is_id_open(ui.ctx(), candidate_popup_id(salt))
}

/// 在画输入框**之前**消费 ↑/↓/Enter：上下键移候选高亮，Enter 选中。
///
/// 必须提前消费：egui 的焦点导航在帧首就把焦点挪走（弹窗会失焦收起），
/// 而 TextEdit 又会把上下键当成自己的键。返回被选中的站名。
pub(crate) fn suggestion_keys(ui: &Ui, salt: &str, stations: &[String]) -> Option<String> {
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

pub(crate) fn candidates_popup(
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
    let locale = i18n::locale(ui.ctx());
    let max_width =
        (ui.ctx().content_rect().width() - theme::PANEL_MARGIN_X as f32 * 2.0).max(180.0);
    let width = input
        .rect
        .width()
        .max(theme::candidate_popup_width(locale))
        .min(max_width);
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
            ui.set_width(width);
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (index, station) in stations.iter().enumerate() {
                        let selected = index == highlight;
                        // 整行可点、整行高亮：`frame_when_inactive(selected)` 让未选中的
                        // 行平时不画框，悬停/选中才有底色。
                        let shown = llt_i18n::data::place_with_original(
                            i18n::data_locale(ui.ctx()),
                            station,
                        );
                        let row = egui::Button::new(RichText::new(shown).size(theme::FONT_BODY))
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

/// 查询行里的「历史」入口和它的最近查询下拉。
///
/// 排版上不放常驻的历史 chip 行：那样每次查询都会把结果表往下压一截，窄窗和横屏更吃紧。
/// 改成一颗小按钮 + 按需弹出的下拉（点按钮、或键盘 ↑/↓/Enter 选一条直接重查），
/// 平时零额外高度，和候选站下拉同一套交互口径。返回点中的历史下标或「清空」指令。
fn history_button_ui(
    ui: &mut Ui,
    tab: Tab,
    items: &[HistoryEntry],
    min_size: Option<egui::Vec2>,
) -> Option<HistoryPopupAction> {
    let popup_id = history_popup_id(tab);
    let was_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let enabled = !items.is_empty();
    let locale = i18n::locale(ui.ctx());
    let size = min_size
        .unwrap_or_else(|| egui::vec2(theme::chip_height() * 1.6, ui.spacing().interact_size.y));
    let button = ui
        .add_enabled(
            enabled,
            egui::Button::new(meta(ui_text(TrKey::HistoryButton, locale))).min_size(size),
        )
        .on_hover_text(if enabled {
            ui_text(TrKey::HistoryHover, locale)
        } else {
            ui_text(TrKey::HistoryEmptyHover, locale)
        });
    // 再点一次「历史」收起（与点别处关闭一致），不是重新打开。
    let toggled = button.clicked().then_some(!was_open);
    let open_command = toggled.map(egui::SetOpenCommand::Bool);
    if toggled == Some(true) {
        // 历史与候选站下拉不同时开：否则两层弹层会叠在一起抢按键。
        for salt in [
            "station_candidates",
            "od_candidates_from",
            "od_candidates_to",
        ] {
            egui::Popup::close_id(ui.ctx(), candidate_popup_id(salt));
        }
    }
    if !enabled && !was_open {
        return None;
    }

    let highlight_id = popup_id.with("highlight");
    let mut highlight = ui
        .data(|data| data.get_temp::<usize>(highlight_id))
        .unwrap_or(0)
        .min(items.len().saturating_sub(1));
    if toggled == Some(true) {
        // 每次重新打开都从最新一条开始，不沿用上一次停留的高亮。
        highlight = 0;
    }
    let moved = ui.data_mut(|data| {
        data.remove_temp::<bool>(popup_id.with("moved"))
            .unwrap_or(false)
    });
    let max_width =
        (ui.ctx().content_rect().width() - theme::PANEL_MARGIN_X as f32 * 2.0).max(180.0);
    let width = theme::history_popup_width(locale).min(max_width);
    let row_height = theme::list_row_height();
    let max_height =
        (ui.ctx().content_rect().height() * 0.35).clamp(row_height * 4.0, row_height * 8.0);
    let clear_id = popup_id.with("clear_armed");
    let mut action = None;

    egui::Popup::from_response(&button)
        .id(popup_id)
        .open_memory(open_command)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .gap(theme::GAP_XS)
        .frame(egui::Frame::popup(ui.style()))
        .show(|ui| {
            // 固定宽度：`min_width` 会让整行按钮按「可用宽度」把弹层撑到窗口那么宽。
            ui.set_width(width);
            egui::Sides::new().extend().show(
                ui,
                |ui| {
                    ui.label(meta(ui_text(TrKey::HistoryRecent, locale)).weak());
                },
                |ui| {
                    let armed = ui.data(|data| data.get_temp::<bool>(clear_id).unwrap_or(false));
                    if !armed {
                        if ui
                            .add(egui::Button::new(meta(ui_text(TrKey::AppClear, locale))))
                            .clicked()
                        {
                            ui.data_mut(|data| data.insert_temp(clear_id, true));
                        }
                    } else {
                        if ui
                            .add(egui::Button::new(meta(ui_text(TrKey::AppConfirm, locale))))
                            .clicked()
                        {
                            action = Some(HistoryPopupAction::Clear);
                            ui.data_mut(|data| data.remove_temp::<bool>(clear_id));
                        }
                        if ui
                            .add(egui::Button::new(meta(ui_text(TrKey::AppCancel, locale))))
                            .clicked()
                        {
                            ui.data_mut(|data| data.remove_temp::<bool>(clear_id));
                        }
                    }
                },
            );
            ui.separator();
            if items.is_empty() {
                ui.label(meta(ui_text(TrKey::HistoryEmpty, locale)).weak());
                return;
            }
            egui::ScrollArea::vertical()
                .max_height(max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (index, entry) in items.iter().enumerate() {
                        let selected = index == highlight;
                        let row = egui::Button::new(
                            RichText::new(
                                entry.label(i18n::locale(ui.ctx()), i18n::data_locale(ui.ctx())),
                            )
                            .size(theme::FONT_BODY),
                        )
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
                            action = Some(HistoryPopupAction::Pick(index));
                        }
                    }
                });
        });
    ui.data_mut(|data| data.insert_temp(highlight_id, highlight));
    if action.is_some() || button.lost_focus() {
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    action
}

/// 历史下拉里的操作。
#[derive(Debug)]
enum HistoryPopupAction {
    Pick(usize),
    Clear,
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

    fn render_theme(ctx: &egui::Context, report: Option<bool>) -> egui::Theme {
        let mut raw_input = egui::RawInput::default();
        let mut cached = None;
        inject_system_theme(&mut raw_input, report, &mut cached);
        let mut output = ctx.run_ui(raw_input, |_| {});
        output.textures_delta.clear();
        ctx.theme()
    }

    /// 系统是浅色时「跟随系统」必须真画成浅色。
    ///
    /// 回归：Android 的 winit 后端不报系统主题，egui 于是一直用 `fallback_theme`
    /// （默认深色）——系统浅色也画成深色（真机实测）。平台报的值要能顶掉那个默认值。
    #[test]
    fn system_preference_follows_the_platform_report() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::System);
        assert_eq!(
            render_theme(&ctx, Some(false)),
            egui::Theme::Light,
            "系统浅色时「跟随系统」应当画浅色"
        );
        assert_eq!(
            render_theme(&ctx, Some(true)),
            egui::Theme::Dark,
            "系统切到深色后「跟随系统」应当跟着变"
        );
    }

    /// 明确选了浅色 / 深色时，平台报的系统主题不该插一脚。
    #[test]
    fn explicit_choice_ignores_the_platform_report() {
        let ctx = egui::Context::default();
        ctx.set_theme(egui::ThemePreference::Dark);
        assert_eq!(
            render_theme(&ctx, Some(false)),
            egui::Theme::Dark,
            "选了深色就画深色"
        );
        ctx.set_theme(egui::ThemePreference::Light);
        assert_eq!(
            render_theme(&ctx, Some(true)),
            egui::Theme::Light,
            "选了浅色就画浅色"
        );
    }

    #[test]
    fn winit_theme_wins_over_platform_report() {
        let mut raw_input = egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        let mut cached = None;
        inject_system_theme(&mut raw_input, Some(true), &mut cached);
        assert_eq!(raw_input.system_theme, Some(egui::Theme::Light));
        assert_eq!(cached, Some(true));
    }

    #[test]
    fn safe_area_insets_convert_from_physical_pixels() {
        let area = crate::ScreenInsets {
            top: 48,
            bottom: 24,
            left: 12,
            right: 0,
        };
        let points = safe_area_points(area, 3.0);
        assert_eq!(points.0.top, 16.0);
        assert_eq!(points.0.bottom, 8.0);
        assert_eq!(points.0.left, 4.0);
        assert_eq!(points.0.right, 0.0);
        assert_eq!(
            safe_area_points(crate::ScreenInsets::default(), 2.0).0,
            MarginF32::ZERO
        );
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{od_row, online_ticket};
    use super::*;
    use egui_kittest::kittest::Queryable;

    /// 详情栏打开时，窗口够宽就保留左栏，不再把所有控件一下挤到结果表上方；
    /// 只有窄到左右栏 + 结果区放不下才让位。
    #[test]
    fn detail_keeps_left_rail_when_window_is_wide_enough() {
        assert!(
            rail_with_detail_fits(1280.0, Locale::ZhCn),
            "1280 宽应能同时放下左栏、详情与结果区"
        );
        assert!(
            rail_with_detail_fits(theme::RAIL_WITH_DETAIL_MIN_WIDTH, Locale::ZhCn),
            "临界宽度应保留左栏"
        );
        assert!(
            !rail_with_detail_fits(theme::RAIL_WITH_DETAIL_MIN_WIDTH - 1.0, Locale::ZhCn),
            "低一档才该暂时让位"
        );
        // 英文 / 日文左栏更宽，临界宽度也随之抬高。
        let intl_min = theme::rail_min_width(Locale::En)
            + theme::DETAIL_MIN_WIDTH
            + theme::SPLIT_MIN_CONTENT_WIDTH;
        assert!(rail_with_detail_fits(intl_min, Locale::En));
        assert!(!rail_with_detail_fits(intl_min - 1.0, Locale::En));
    }

    /// 左栏宽度：没拖过按窗口宽度比例，拖过优先用配置值并夹回可拖范围；
    /// 超过当前窗口能给出的上限时让位给结果区。
    #[test]
    fn rail_width_follows_saved_value_and_viewport_cap() {
        let ratio =
            (1280.0 * theme::RAIL_WIDTH_RATIO).clamp(theme::RAIL_MIN_WIDTH, theme::RAIL_MAX_WIDTH);
        assert_eq!(
            resolved_rail_width(1280.0, None, 920.0, Locale::ZhCn),
            ratio
        );
        assert_eq!(
            resolved_rail_width(1280.0, Some(420), 920.0, Locale::ZhCn),
            420.0
        );
        assert_eq!(
            resolved_rail_width(1280.0, Some(100), 920.0, Locale::ZhCn),
            theme::RAIL_MIN_WIDTH,
            "太小的配置值夹回最小宽度"
        );
        assert_eq!(
            resolved_rail_width(1280.0, Some(900), 920.0, Locale::ZhCn),
            theme::RAIL_RESIZE_MAX_WIDTH,
            "太大的配置值夹回可拖上限"
        );
        assert_eq!(
            resolved_rail_width(900.0, Some(560), 540.0, Locale::ZhCn),
            540.0,
            "窗口变窄时让出结果区的最小宽度"
        );
        // 英文 / 日文至少留出路线排序一行放得下的宽度。
        assert_eq!(
            resolved_rail_width(820.0, None, 460.0, Locale::En),
            theme::RAIL_MIN_WIDTH_INTL
        );
    }

    #[test]
    fn settings_persist_parsed_station_names_as_canonical() {
        assert_eq!(canonical_query("Beijing South", Some("北京南")), "北京南");
        assert_eq!(canonical_query("Beijing", Some("北京")), "北京");
        assert_eq!(
            canonical_query(" 未解析 ", None),
            "未解析",
            "未解析输入保持原样，不丢用户正在输入的内容"
        );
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

    /// 车次筛选：每个类型单独一行，字头前缀跟在类名后面；点类型自动选上它的全部字头，
    /// 字头可多选、可在类内单独取消。
    #[test]
    fn class_toggle_selects_its_prefixes_and_letters_are_multiselect() {
        struct State {
            filter: TrainCodeFilter,
            choices: FilterChoices,
        }
        let rows = [
            od_row("G1", "08:00", 480, "09:00", 540),
            od_row("C2", "08:10", 490, "09:10", 550),
            od_row("D3", "08:20", 500, "09:20", 560),
            od_row("Z4", "08:30", 510, "09:30", 570),
            od_row("S5", "08:40", 520, "09:40", 580),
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
        assert_eq!(choices.letters, vec!['C', 'D', 'G', 'S', 'Z']);
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(420.0, 220.0),
            State {
                filter: TrainCodeFilter::new(),
                choices,
            },
            |ui, state| {
                ui.add_space(8.0);
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = theme::chip_height();
                    ui.spacing_mut().button_padding = theme::chip_padding();
                    code_filter_rows_ui(ui, &mut state.filter, &state.choices);
                });
            },
        );
        harness.run();

        // 每个类型单独一行；属于它的字头紧跟在后面、与类名同一行。
        let fast = harness.get_by_label("高速").rect();
        let regular = harness.get_by_label("普速").rect();
        let suburban = harness.get_by_label("市郊").rect();
        assert!(
            fast.bottom() <= regular.top() && regular.bottom() <= suburban.top(),
            "高速 / 普速 / 市郊应各占一行：{fast:?} / {regular:?} / {suburban:?}"
        );
        let g = harness.get_by_label("G").rect();
        let c = harness.get_by_label("C").rect();
        let d = harness.get_by_label("D").rect();
        let z = harness.get_by_label("Z").rect();
        let s = harness.get_by_label("S").rect();
        let chip_min = theme::chip_min_width();
        for (name, rect) in [
            ("高速", fast),
            ("G", g),
            ("C", c),
            ("普速", regular),
            ("D", d),
            ("Z", z),
            ("市郊", suburban),
            ("S", s),
        ] {
            assert!(
                rect.width() >= chip_min - 0.5,
                "{name} chip 热区应不小于最小宽度 {chip_min}：{rect:?}"
            );
        }
        assert!(
            (g.center().y - fast.center().y).abs() <= 3.0
                && (c.center().y - fast.center().y).abs() <= 3.0,
            "G / C 应与「高速」同一行：{fast:?} / {g:?} / {c:?}"
        );
        assert!(
            fast.right() <= g.left() && g.right() <= c.left(),
            "类型按钮与字头 chip 不能重叠：{fast:?} / {g:?} / {c:?}"
        );
        assert!(
            (d.center().y - regular.center().y).abs() <= 3.0
                && (z.center().y - regular.center().y).abs() <= 3.0,
            "D / Z 应跟在「普速」同一行：{regular:?} / {d:?} / {z:?}"
        );
        assert!(
            regular.right() <= d.left() && d.right() <= z.left(),
            "类型按钮与字头 chip 不能重叠：{regular:?} / {d:?} / {z:?}"
        );

        // 没有「全部」按钮；默认所有类型与字头全部选中（不筛选）。
        assert!(harness.query_by_label("全部").is_none());
        assert!(!harness.state().filter.is_active());
        for letter in ['C', 'D', 'G', 'S', 'Z'] {
            assert!(
                harness.state().filter.contains_letter(letter),
                "{letter} 默认应选中"
            );
        }

        // 点「高速」：一次取消这一行全部字头 G / C，其它类型保持选中。
        harness.get_by_label("高速").click();
        harness.run();
        assert!(harness.state().filter.is_active());
        assert!(
            !harness.state().filter.contains_letter('G')
                && !harness.state().filter.contains_letter('C'),
            "点高速应取消 G / C"
        );
        for letter in ['D', 'S', 'Z'] {
            assert!(
                harness.state().filter.contains_letter(letter),
                "{letter} 不应受高速影响"
            );
        }

        // 再点「普速」：取消 D / Z；取消可多选，与高速的取消一起生效。
        harness.get_by_label("普速").click();
        harness.run();
        let filter = harness.state().filter;
        for letter in ['C', 'D', 'G', 'Z'] {
            assert!(!filter.contains_letter(letter), "{letter} 应已取消");
        }
        assert!(filter.contains_letter('S'));

        // 再点「高速」：恢复 G / C，普速的字头仍保持取消。
        harness.get_by_label("高速").click();
        harness.run();
        let filter = harness.state().filter;
        assert!(filter.contains_letter('G') && filter.contains_letter('C'));
        assert!(!filter.contains_letter('D') && !filter.contains_letter('Z'));

        // 单独点 G：只取消 G，同类的 C 与另一类状态不受影响（多选 + 类内增删）。
        harness.get_by_label("G").click();
        harness.run();
        let filter = harness.state().filter;
        assert!(!filter.contains_letter('G'));
        assert!(filter.contains_letter('C'));
        assert!(!filter.contains_letter('D'));
        assert!(filter.contains_letter('S'));

        // 再点「高速」（此时部分取消）：把该类剩余字头一起恢复。
        harness.get_by_label("高速").click();
        harness.run();
        let filter = harness.state().filter;
        assert!(filter.contains_letter('G') && filter.contains_letter('C'));
        assert!(!filter.contains_letter('D'));
    }

    /// 字头 chip：窄字（G / D / S）按最小热区撑开，文字水平垂直居中；
    /// 类型按钮也跟着撑宽，且与同行字头 chip 之间不重叠。
    #[test]
    fn filter_letter_chips_center_text_at_min_width() {
        struct State {
            filter: TrainCodeFilter,
            choices: FilterChoices,
        }
        let rows = [
            od_row("G1", "08:00", 480, "09:00", 540),
            od_row("C2", "08:10", 490, "09:10", 550),
            od_row("D3", "08:20", 500, "09:20", 560),
            od_row("Z4", "08:30", 510, "09:30", 570),
            od_row("S5", "08:40", 520, "09:40", 580),
        ];
        let choices = filter_choices(rows.iter());
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(420.0, 220.0),
            State {
                filter: TrainCodeFilter::new(),
                choices,
            },
            |ui, state| {
                ui.add_space(8.0);
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = theme::control_height();
                    ui.spacing_mut().button_padding = theme::chip_padding();
                    ui.spacing_mut().item_spacing.x = theme::GAP_S;
                    ui.spacing_mut().item_spacing.y = theme::GAP_S;
                    code_filter_rows_ui(ui, &mut state.filter, &state.choices);
                });
            },
        );
        harness.run();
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
        let mut texts = Vec::new();
        for clipped in &harness.output().shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let chip_min = theme::chip_min_width();
        for label in ["高速", "G", "C", "普速", "D", "Z", "市郊", "S"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.width() >= chip_min - 0.5,
                "「{label}」chip 热区应不小于最小宽度 {chip_min}：{rect:?}"
            );
            let text = texts
                .iter()
                .find(|text| text.galley.text() == label)
                .unwrap_or_else(|| panic!("应画出「{label}」chip 文字"));
            let center = text.visual_bounding_rect().center();
            assert!(
                (center.x - rect.center().x).abs() < 2.0,
                "「{label}」文字应水平居中：文字中心 {center:?}，chip 中心 {:?}",
                rect.center()
            );
            assert!(
                (center.y - rect.center().y).abs() < 2.0,
                "「{label}」文字应垂直居中：文字中心 {center:?}，chip 中心 {:?}",
                rect.center()
            );
        }
        let fast = harness.get_by_label("高速").rect();
        let g = harness.get_by_label("G").rect();
        let c = harness.get_by_label("C").rect();
        assert!(
            fast.right() <= g.left() + 0.5 && g.right() <= c.left() + 0.5,
            "类型按钮与字头 chip 不能重叠：高速 {fast:?} / G {g:?} / C {c:?}"
        );
    }

    /// 站站「全部 / 车站」chip 共用同一套最小热区与居中；不可达车站保持禁用，
    /// 点了不改变筛选，「全部」仍能清掉筛选。
    #[test]
    fn station_filter_chips_share_min_width_and_keep_disabled_state() {
        let options: BTreeSet<String> = ["北京站", "北京西站"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let available: BTreeSet<String> = ["北京站"].into_iter().map(str::to_owned).collect();
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(420.0, 120.0),
            Some("北京站".to_owned()),
            |ui, selected| {
                ui.add_space(8.0);
                ui.scope(|ui| {
                    ui.spacing_mut().interact_size.y = theme::chip_height();
                    ui.spacing_mut().button_padding = theme::chip_padding();
                    ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let label_width = filter_base_label_width(Locale::ZhCn);
                    ui.horizontal_wrapped(|ui| {
                        LltApp::filter_chips(
                            ui,
                            label_width,
                            "出发",
                            &options,
                            &available,
                            selected,
                        );
                    });
                });
            },
        );
        harness.run();
        let chip_min = theme::chip_min_width();
        for label in ["全部", "北京站", "北京西站"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.width() >= chip_min - 0.5,
                "「{label}」chip 热区应不小于最小宽度 {chip_min}：{rect:?}"
            );
        }
        harness.get_by_label("北京西站").click();
        harness.run();
        assert_eq!(
            harness.state().as_deref(),
            Some("北京站"),
            "不可达车站应保持禁用，点击不能改变筛选"
        );
        harness.get_by_label("全部").click();
        harness.run();
        assert!(harness.state().is_none(), "点「全部」应清除车站筛选");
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
                    if text.galley.text() == weekday_label(date, Locale::ZhCn) {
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

    /// 站站的车站筛选也要管到在线补录行：查北京→良乡、筛选北京站时，
    /// 北京西站始发的在线车次不能留在结果里。
    #[test]
    fn online_rows_follow_station_filter() {
        let date = Date::new(2026, 12, 12).unwrap();
        let mut online = OnlineQueries::default();
        online.seed_for_test(
            date,
            "北京",
            "良乡",
            vec![
                online_ticket("G101", "北京站", "良乡"),
                online_ticket("G102", "北京西站", "良乡"),
            ],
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
    fn online_rows_follow_code_filter() {
        let date = Date::new(2026, 12, 12).unwrap();
        let mut online = OnlineQueries::default();
        online.seed_for_test(
            date,
            "北京南",
            "上海虹桥",
            vec![
                online_ticket("G101", "北京南", "上海虹桥"),
                online_ticket("D102", "北京南", "上海虹桥"),
            ],
        );
        let keys = [crate::online::Key {
            from: "北京南".to_owned(),
            to: "上海虹桥".to_owned(),
            date,
        }];
        let from_group = ["北京南".to_owned()];
        let to_group = ["上海虹桥".to_owned()];
        let mut filter = TrainCodeFilter::new();
        filter.select_class(TrainClass::Regular, false);
        filter.select_class(TrainClass::Suburban, false);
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
        filter.select_class(TrainClass::HighSpeed, false);
        filter.select_class(TrainClass::Suburban, false);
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

    /// 历史下拉：点「历史」弹出最近查询，点其中一条把下标交回页面；「清空」要两步确认。
    #[test]
    fn history_popup_lists_entries_and_reports_pick_and_clear() {
        use egui_kittest::kittest::Queryable;

        struct PopupState {
            history: History,
            action: Option<HistoryPopupAction>,
        }
        let mut history = History::default();
        history.push_od("北京南", "上海虹桥");
        history.push_od("北京", "天津");
        history.push_train("G1");
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(420.0, 360.0),
            PopupState {
                history,
                action: None,
            },
            |ui, state| {
                let items: Vec<HistoryEntry> = state
                    .history
                    .od
                    .iter()
                    .cloned()
                    .map(HistoryEntry::Od)
                    .collect();
                if let Some(action) = history_button_ui(ui, Tab::Od, &items, None) {
                    state.action = Some(action);
                }
            },
        );
        harness.run();
        // 没点开时不占内容区：只有一行入口按钮，没有「最近查询」。
        assert!(harness.query_by_label("最近查询").is_none());
        harness.get_by_label("历史").click();
        harness.run();
        assert!(harness.query_by_label("最近查询").is_some());
        assert!(harness.query_by_label("北京南 → 上海虹桥").is_some());
        assert!(harness.query_by_label("北京 → 天津").is_some());

        // 最新一条在最前：点第二条（较旧的「北京南 → 上海虹桥」）交回 Pick(1)。
        harness.get_by_label("北京南 → 上海虹桥").click();
        harness.run();
        assert!(
            matches!(harness.state().action, Some(HistoryPopupAction::Pick(1))),
            "点中第二条应回报 Pick(1)，实际 {:?}",
            harness.state().action
        );

        // 重新打开并点「清空」：要点「确认」才真的清，不会误触。
        harness.state_mut().action = None;
        harness.get_by_label("历史").click();
        harness.run();
        harness.get_by_label("清空").click();
        harness.run();
        assert!(
            harness.state().action.is_none(),
            "第一次点「清空」只是进入确认态"
        );
        harness.get_by_label("确认").click();
        harness.run();
        assert!(matches!(
            harness.state().action,
            Some(HistoryPopupAction::Clear)
        ));
    }

    /// 设置页语言选项改成单项下拉：默认只显示当前选中项（不再把四个选项都铺开
    /// 占两三行），点开后能选其他语言并回报选中值。
    #[test]
    fn setting_language_is_a_compact_dropdown() {
        struct ChoiceState {
            choice: config::LocaleChoice,
            picked: Option<config::LocaleChoice>,
        }
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(360.0, 160.0),
            ChoiceState {
                choice: config::LocaleChoice::System,
                picked: None,
            },
            |ui, state| {
                let selected_text = match state.choice {
                    config::LocaleChoice::System => "跟随系统",
                    config::LocaleChoice::ZhCn => "中文",
                    config::LocaleChoice::En => "English",
                    config::LocaleChoice::Ja => "日本語",
                };
                let options = [
                    (config::LocaleChoice::System, "跟随系统"),
                    (config::LocaleChoice::ZhCn, "中文"),
                    (config::LocaleChoice::En, "English"),
                    (config::LocaleChoice::Ja, "日本語"),
                ];
                if let Some(picked) = setting_choice_row(
                    ui,
                    "语言",
                    88.0,
                    "test_settings_language",
                    state.choice,
                    selected_text,
                    &options,
                ) {
                    state.picked = Some(picked);
                    state.choice = picked;
                }
            },
        );
        harness.run();
        assert!(
            harness.query_by_label("English").is_none(),
            "下拉收起时不应把四个语言选项都铺在页面上"
        );
        harness.get_by_role(egui::Role::ComboBox).click();
        harness.run();
        assert!(
            harness.query_by_label("English").is_some(),
            "点开下拉后应显示全部可选语言"
        );
        harness.get_by_label("English").click();
        harness.run();
        assert_eq!(harness.state().picked, Some(config::LocaleChoice::En));
    }

    /// 桌面左栏的查询选项区：日期 / 匹配两行标签左对齐，历史·列设置·清空三等分同一行。
    #[test]
    fn rail_query_options_align_labels_and_split_action_buttons_evenly() {
        use egui_kittest::kittest::Queryable;

        struct RailState {
            date: Date,
            fuzzy: bool,
            columns: Option<Vec<columns::OdColumn>>,
        }
        let mut harness = crate::test_ui::ui_harness(
            egui::Vec2::new(360.0, 240.0),
            RailState {
                date: Date::new(2026, 11, 8).unwrap(),
                fuzzy: false,
                columns: None,
            },
            |ui, state| {
                ui.add_space(8.0);
                let _ = rail_query_options_ui(
                    ui,
                    Tab::Od,
                    &[],
                    &mut state.date,
                    "test_od_date",
                    Some(FuzzyToggle {
                        value: &mut state.fuzzy,
                        label: "模糊站名",
                        tip: "测试",
                    }),
                    ColumnTable {
                        salt: "test_rail_od",
                        title: ui_text(TrKey::TabOd, Locale::ZhCn),
                        picked: &mut state.columns,
                        auto: vec![columns::OdColumn::Code],
                    },
                    columns::OdColumn::ALL,
                    columns::OdColumn::spec,
                    egui::Vec2::new(1280.0, 800.0),
                    false,
                    None,
                );
            },
        );
        harness.run();

        let date_label = harness.get_by_label("日期").rect();
        let fuzzy_label = harness.get_by_label("匹配").rect();
        assert!(
            (date_label.min.x - fuzzy_label.min.x).abs() < 0.5,
            "日期 / 匹配两行的标签应左对齐"
        );
        if let Some(date_button) = harness.query_by_label("2026-11-08") {
            assert!(
                date_label.max.x < date_button.rect().min.x,
                "日期控件应排在标签列之后"
            );
        }

        let history = harness.get_by_label("历史").rect();
        let columns = harness.get_by_label("列设置").rect();
        let clear = harness.get_by_label("清空").rect();
        assert!(
            (history.min.y - columns.min.y).abs() < 0.5
                && (columns.min.y - clear.min.y).abs() < 0.5,
            "历史 / 列设置 / 清空应在同一行"
        );
        assert!(history.max.x < columns.min.x && columns.max.x < clear.min.x);
        for (name, width) in [
            ("历史", history.width()),
            ("列设置", columns.width()),
            ("清空", clear.width()),
        ] {
            assert!(
                (width - history.width()).abs() <= 1.0,
                "{name} 应与其余两颗按钮等宽，实际 {width} vs {}",
                history.width()
            );
        }
        assert!(
            clear.max.x <= 360.0 - 8.0,
            "按钮条不应超出侧栏宽度：右沿 {}",
            clear.max.x
        );
    }
    /// 关于页的渲染后端：自动选择不固化中文，按界面语言显示；明确后端保持原名。
    #[test]
    fn renderer_auto_label_follows_interface_locale() {
        assert_eq!(renderer_label("", Locale::ZhCn), "自动");
        assert_eq!(renderer_label("", Locale::En), "Auto");
        assert_eq!(renderer_label("", Locale::Ja), "自動");
        assert_eq!(renderer_label("DX12", Locale::Ja), "DX12");
    }

    /// 顶栏标题 + 数据版本放不下时整段省掉版本，不截成半截日期，也不压住右侧按钮。
    #[test]
    fn header_drops_version_when_it_does_not_fit() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut measured = None;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let meta = ("Data 2027-01-03", theme::mono_font());
                let (full, shown) = fitted_header_job(
                    ui,
                    "LLT Timetable",
                    theme::FONT_TITLE,
                    Some((meta.0, meta.1.clone())),
                    1000.0,
                );
                let full_width = layout_job_width(ui, &full);
                let (_, fits) = fitted_header_job(
                    ui,
                    "LLT Timetable",
                    theme::FONT_TITLE,
                    Some((meta.0, meta.1.clone())),
                    full_width + 0.5,
                );
                let (_, too_narrow) = fitted_header_job(
                    ui,
                    "LLT Timetable",
                    theme::FONT_TITLE,
                    Some((meta.0, meta.1)),
                    full_width - 0.5,
                );
                measured = Some((shown, fits, too_narrow));
            });
        });
        output.textures_delta.clear();
        let (shown, fits, too_narrow) = measured.expect("没画出界面");
        assert!(shown, "宽屏应带上数据版本");
        assert!(fits, "刚好放得下时保留版本");
        assert!(!too_narrow, "差半像素也要整段省掉版本，而不是裁掉日期");
    }
}
