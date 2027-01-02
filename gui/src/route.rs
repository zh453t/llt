//! 站站页的「路线」视图：把查询结果摊成一条条行程。
//!
//! **桌面宽屏（鼠标且可用宽 ≥ `theme::ROUTE_TREE_MIN_WIDTH`）走两栏树**：左栏按当前
//! 排序列一级节点（直达各自一条；中转按**第一程**分组，标出可接续几趟），右栏画选中
//! 节点的行程——中转先画第一程，再以树干分支列出来自转乘站 / 同城站的推荐接续车次
//! （单首程最多 6 趟，按当前排序挑；每趟带换乘等待、全程到达、全程历时与合计票价，
//! 可分别展开票务与经停）。选中节点与在线组查询记在 [`RouteState::selected_primary`]。
//!
//! 窄窗 / 触摸屏仍是单列行程卡片，骨架照 `out/notes/todo.html`（本机笔记，不进版本库）：
//!
//! ```text
//! 06:12 → 09:48  3小时36分
//! 北京南 06:12
//! │ C2201  1小时12分  ￥123.5 二等 有  [展开]
//! 天津 07:24
//! 换乘 36分
//! 天津 08:00
//! │ G1234  40分                             [展开]
//! 唐山 08:40
//! ```
//!
//! 一条路线是若干段：直达一段，含中转两段以上。段与段之间画一行「换乘 x 分」
//! （[`Leg::wait_min`] 挂在后一段上）。跨天的时刻在时间后面跟 `(+N)`，与时间同格式：
//! 中转可能跨天，「哪天到」是行程的第一性问题，不该弱化成小字。基准是**本卡首段的
//! 发车日**（[`day_offset`]），所以同一张卡里的 `(+1)`、`(+2)` 可比。
//!
//! 视图按 `Route::legs` 的长度画，不写死段数：数据侧直达走 [`Route::direct`]
//! （一个 `OdResult` 一段），中转走 [`Route::from_plan`]（一段 `TransferLeg` 一段，
//! 段数跟着方案走）。
//!
//! 列表顶上那一行是这一页自己的条件：**「出发晚于」时间窗口**（默认取当前时刻，见
//! [`RouteState::reset_window`]）、**换乘等待上限**与**定制中转入口**（[`custom_entry_buttons`]，
//! 每种布局只画一次），排序在桌面跟着这一行、在触摸屏落在底栏（见 [`sort_ui`]）。触摸屏上
//! 前两项折叠成一行摘要（[`summary_ui`]），点开才铺成两行——它们各占 45 点，铺开就是屏高的
//! 六分之一，卡片只剩一两张；定制条件在触摸端走弹窗（`LltApp::custom_sheet_overlay`），
//! 桌面则内嵌在结果区上方（[`custom_form_ui`]）。
//! 只列当天真能走的：当日不开行的一律不列，出发早于窗口的也排出去——列出来却走不了的
//! 路线比空列表更糟。**直达一条不删**（这是时刻表视图，用户按发车挑）；树视图的中转
//! 按 [`primary_forest`] 分组保留同首程下的多趟接续（只去重 / 限趟数 / 按小时限节点数），
//! 单列卡片仍走 [`pareto_transfers`] 去掉档内被支配的中转；同城异站换乘（北京西→北京南）
//! 在两边都照常列出。
//!
//! 时间窗口用**小时 / 分钟两个 `DragValue`**，不用「288 项的下拉列表」：`DragValue` 既能
//! 拖也能点开直接敲数字（键盘输入），也是 egui 作者在 Q&A 里给的做法（emilk/egui#4379）。
//! 现成的第三方时间选择器都比这贵：`egui_timepicker` 钉在 egui 0.33 + `chrono`，
//! `alumina-datetime` 虽然正好是 egui 0.38 + `jiff`（鼓轮 + 输入框），但为了一个控件
//! 多引一个只有几百次下载的新 crate（还要跟着它升级），不值得。

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::epaint::MarginF32;
use eframe::egui::{self, Align, Layout, RichText, Ui, UiBuilder};
use jiff::civil::Date;
use llt_i18n::{Key as TrKey, Locale, text as ui_text};
use lltdb::date::RunState;
use lltdb::fare::{Fare, FareQuery, yuan};
use lltdb::filter::TrainClass;
use lltdb::transfer::{ClockWindow, DEFAULT_MIN_WAIT, LegFilter, TransferLeg, TransferPlan};
use lltdb::{Db, OdResult, Stop};

use crate::app::{
    SeatDetail, SortKey, SortState, bold, candidates_popup, centered_text_atoms, chip_button_ui,
    empty_state, form_label_cell, form_row_with_width, leg_ticket_summary, link_cell,
    local_seat_details, meta, now_minute, od_display_code, online_lowest_price,
    online_seat_details, query_field, sort_chips, sort_chips_labeled, suggestion_keys, table_keys,
    ticket_badge,
};
use crate::fares;
use crate::i18n;
use crate::online::{Key as OnlineKey, OnlineQueries};
use crate::theme;

/// 画卡片时的在线查询上下文：开关打开才构造。
///
/// 带上查询日期——卡片里每段的日历日期由「查询日 + 段内偏移」现算（`leg_date`），
/// 这样不必给 `Leg` 多存一份日期。
#[derive(Clone, Copy)]
pub(crate) struct OnlineView<'a> {
    pub queries: &'a OnlineQueries,
    pub date: Date,
}

/// 自动查在线余票的中转卡张数（按当前排序取前几张）。
///
/// 一屏本来只放得下 3–5 张，多查的没人看；而每张中转卡要 2 个站对，
/// 站对数直接决定 12306 那边的请求量。用户点开的卡片不受这个限制。
const ONLINE_CARDS: usize = 4;

/// 按「票价」排序时的额度：要凑够足够多的实时价，才能按真价挑最便宜的那几张。
///
/// 挑卡片用的是不含在线价的排序（`listed(…, None)`），按票价排时就是「本地参考价前 8 张」；
/// 去重后通常 10–12 个站对，刚好顶到 `online::MAX_PAIRS`。
const ONLINE_CARDS_FARE: usize = 8;

/// 每条首程向 `lltdb` 要多少套接续。
///
/// 默认查询只留 3 套，换排序（按票价 / 历时）时容易把真正合适的接续挡在结果外；
/// 这里多要一些，再由树视图按当前排序留前 [`TRANSFER_CHILDREN_PER_BRANCH`] 趟。
/// 真正的上限仍是查询自己的 `limit`（`app::OD_TRANSFER_LIMIT`）。
pub(crate) const TRANSFER_FETCH_PER_FIRST_LEG: usize = 24;

/// 树里一级节点下最多摆几趟接续：够比较，又不至于把右栏刷成一堵墙。
const TRANSFER_CHILDREN_PER_BRANCH: usize = 6;

/// 每个发车小时最多保留几个「首程」节点：同一小时里只选最值得看的几条起法。
const TRANSFER_BRANCHES_PER_BUCKET: usize = 6;

/// 非本日查询时「出发晚于」的默认钟点（小时）：六点以前的车默认不列。
///
/// 查**今天**不用它：那时默认从现在之后开始（见 `RouteState::reset_window`）。
/// 想看红眼车就把两颗 `DragValue` 调回 00:00。
const DEFAULT_AFTER_HOURS: i64 = 6;

/// 段票价的预取表：(车次, 上车站, 下车站) → 最低席别价（角）。
///
/// 画卡片是逐帧的，那一层不能查库：票价在查询时一次算好放进这里，视图只查表
/// （见 `LltApp::ensure_od_fares`）。同一个键的价不随日期变，跨查询复用。
pub(crate) type FareTable = std::collections::HashMap<(i64, i64, i64), Option<i64>>;

/// 一段行程：一趟车从哪个站上、到哪个站下。
#[derive(Clone, Debug)]
pub(crate) struct Leg {
    /// 车次下标（展开经停站用）。
    pub train_index: i64,
    /// 车次号（`stops.display_train`，可能带 `/`）。
    pub train: String,
    /// 上车站。
    pub from_station: String,
    /// 上车站的 `station_index`（在这一趟车的停站表里定位这一段）。
    pub from_index: i64,
    /// 下车站。
    pub to_station: String,
    /// 下车站的 `station_index`。
    pub to_index: i64,
    /// 上车站的发车时刻（`HH:MM`）。
    pub depart: String,
    /// 下车站的到达时刻（`HH:MM`）。
    pub arrive: String,
    /// 上车站的发车钟点：**查询日 00:00** 起的分钟（`lltdb` 的
    /// `minutes_on_departure_date`，跨天车已经减掉始发日之前的整天）。
    pub depart_min: i64,
    /// 下车站的到达钟点，口径同上；跨天到达会大于 1440。
    pub arrive_min: i64,
    /// 这一段的历时（分钟）。
    pub duration_min: i64,
    /// 这一段按查询日开不开行（开行判定在 `lltdb`，这里只是搬运结果）。
    pub running: bool,
    /// 与上一段之间的换乘等待（分钟）：第一段是 `None`。
    pub wait_min: Option<i64>,
    /// 这一段的席别掩码（判有没有某个席别，算价与余票都要）。
    pub seat_mask: i64,
    /// 这一段的票价（角）：本地区间表价的最低席别，取不到就是 `None`。
    ///
    /// 口径与结果表的「票价」列一致（同一套席别掩码），在线实时价不参与
    /// ——卡片是逐帧画的，拿不到按行查的在线票。
    pub fare: Option<i64>,
}

impl Leg {
    /// 站站结果的一行就是一段（直达）。
    fn from_od(hit: &OdResult, fare: Option<i64>) -> Self {
        let (depart_min, arrive_min) = hit.minutes_on_departure_date();
        Self {
            train_index: hit.train_index,
            train: od_display_code(hit).to_owned(),
            from_station: hit.from_station.clone(),
            from_index: hit.from_station_index,
            to_station: hit.to_station.clone(),
            to_index: hit.to_station_index,
            depart: hit.depart.clone(),
            arrive: hit.arrive.clone(),
            depart_min,
            arrive_min,
            duration_min: hit.duration_min(),
            running: hit.state == RunState::Running,
            wait_min: None,
            seat_mask: hit.seat_mask,
            fare,
        }
    }

    /// 中转方案里的一段：口径与 [`Leg::from_od`] 一致（钟点都是查询日 00:00 起算）。
    ///
    /// `lltdb` 只返回各段都开行的组合，所以这里恒 `running`。
    fn from_plan_leg(leg: &TransferLeg, wait_min: Option<i64>, fare: Option<i64>) -> Self {
        Self {
            train_index: leg.train_index,
            // `lltdb` 已经算好上车站显示的车次（`display_train`）。
            train: leg.display_train.clone(),
            from_station: leg.from_station.clone(),
            from_index: leg.from_station_index,
            to_station: leg.to_station.clone(),
            to_index: leg.to_station_index,
            depart: leg.depart.clone(),
            arrive: leg.arrive.clone(),
            depart_min: leg.depart_abs,
            arrive_min: leg.arrive_abs,
            duration_min: leg.duration_min(),
            running: true,
            wait_min,
            seat_mask: leg.seat_mask,
            fare,
        }
    }

    /// 一段的身份。同一趟车在一次查询里可能出现多次（上 / 下车站不同），
    /// 所以键要带上站对，不能只用车次。
    fn key(&self) -> LegKey {
        LegKey {
            train_index: self.train_index,
            from_index: self.from_index,
            to_index: self.to_index,
        }
    }
}

/// 一条路线：依次乘坐的段，至少一段；段数由数据侧（直达 / 中转方案）决定。
#[derive(Clone, Debug)]
pub(crate) struct Route {
    /// 依次乘坐的段，至少一段。
    pub legs: Vec<Leg>,
}

impl Route {
    /// 直达：一趟车直达。
    fn direct(hit: &OdResult, fare: Option<i64>) -> Self {
        Self {
            legs: vec![Leg::from_od(hit, fare)],
        }
    }

    /// 含中转的路线：段数与等待都按 `lltdb` 的方案走，不写死两段。
    ///
    /// 调用方把每套 [`TransferPlan`] 交给它，段数跟着方案走，视图不用改。
    pub(crate) fn from_plan(plan: &TransferPlan, fares: &FareTable) -> Self {
        let mut legs = Vec::with_capacity(plan.legs.len());
        for (index, leg) in plan.legs.iter().enumerate() {
            // 等待挂在后一段上：第 i 段（i ≥ 1）的等待就是第 i-1 处换乘。
            let wait_min = index
                .checked_sub(1)
                .and_then(|point| plan.points.get(point))
                .map(|point| point.wait_min.max(0));
            let fare = fare_of(
                fares,
                leg.train_index,
                leg.from_station_index,
                leg.to_station_index,
            );
            legs.push(Leg::from_plan_leg(leg, wait_min, fare));
        }
        let route = Self { legs };
        debug_assert!(
            route
                .legs
                .windows(2)
                .all(|pair| pair[0].arrive_min <= pair[1].depart_min),
            "中转方案里的段应当首尾相接、不倒流"
        );
        route
    }

    /// 整条路线的出发钟点：第一段的发车（查询日 00:00 起算）。
    fn depart_min(&self) -> i64 {
        self.legs.first().map_or(0, |leg| leg.depart_min)
    }

    /// 整条路线的到达钟点：出发钟点 + 整条历时（跨天会大于 1440）。
    fn arrive_min(&self) -> i64 {
        self.depart_min() + self.total_min()
    }

    /// 整条路线的历时：各段历时之和 + 各次换乘等待。
    fn total_min(&self) -> i64 {
        let legs: i64 = self.legs.iter().map(|leg| leg.duration_min).sum();
        let waits: i64 = self.legs.iter().filter_map(|leg| leg.wait_min).sum();
        legs + waits
    }

    /// 抬头那个合计：在线开着时按每段**实际显示的**价（实时价优先、缺了退回本地
    /// 参考价）加起来，所以合计永远等于下面各段之和；**任何一段都没价就是 `None`**
    /// ——宁可不显示，也不给一个少算了某段的数。
    ///
    /// 「票价」排序仍以它为数，但只有每段都拿到 12306 实时价的路线先排；混了本地
    /// 参考价的合计（卡面会标 `(估)`）固定排后面、不在完整实价和估算之间直接比
    /// 大小（见 [`route_sort_key`]）。
    fn fare_total_of(&self, online: Option<OnlineView<'_>>) -> Option<i64> {
        let mut total = 0;
        for leg in &self.legs {
            let price = leg_online(online, leg, Locale::ZhCn).price;
            total += price.or(leg.fare)?;
        }
        Some(total)
    }

    /// 每一段都拿到了 12306 实时价（合计里没混本地参考价）。
    ///
    /// 只在在线查询打开时有意义：没拿到的那几段是本地表价，卡上会标 `(估)`。
    /// 「按票价排」时它决定这条路线在完整实价档还是未查全档（见 [`route_sort_key`]）。
    fn priced_all_online(&self, online: OnlineView<'_>) -> bool {
        self.legs
            .iter()
            .all(|leg| leg_online(Some(online), leg, Locale::ZhCn).price.is_some())
    }

    /// 合计里用的是盘上的旧价时，返回最早的那个查到时间（unix 秒）。
    ///
    /// 只有每段都有价的时候才算「旧」：缺价是 `(估)`，两种标记互斥。
    fn stale_at(&self, online: OnlineView<'_>) -> Option<i64> {
        self.legs
            .iter()
            .filter_map(|leg| leg_online(Some(online), leg, Locale::ZhCn).stale_at)
            .min()
    }

    /// 每一段都开行才算这条路线开行。
    fn running(&self) -> bool {
        self.legs.iter().all(|leg| leg.running)
    }
}

/// 把站站结果摊成路线清单（一趟直达车一条路线，顺序不动）。
///
/// 筛掉已开走 / 当日不开行的、以及排序，都在 `cards_ui` 里按 [`RouteState`] 现做：
/// 摆到界面上再筛，"看着像能走其实走不了"的车次就不会混进来。
pub(crate) fn from_od_results(hits: &[OdResult], fares: &FareTable) -> Vec<Route> {
    hits.iter()
        .map(|hit| {
            let fare = fare_of(
                fares,
                hit.train_index,
                hit.from_station_index,
                hit.to_station_index,
            );
            Route::direct(hit, fare)
        })
        .collect()
}

/// 查一段的票价；表里没有这一项也算 `None`（还没算过 / 算不出来）。
fn fare_of(fares: &FareTable, train: i64, from: i64, to: i64) -> Option<i64> {
    fares.get(&(train, from, to)).copied().flatten()
}

/// 一段的身份，用来记住「这一段展开了没有」。
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
struct LegKey {
    train_index: i64,
    from_index: i64,
    to_index: i64,
}

/// 定制中转的条件表单状态（会话内有效，不落盘）。
///
/// 换乘站按城市名 / 站名解析：「北京」是整座城市的同城车站组，具体站名如
/// 「北京南」只匹配这一站（解析与查询在 `app` 里做）。
#[derive(Clone, Debug)]
pub(crate) struct CustomState {
    /// 是否处于定制模式（桌面「定制中转 / 返回路线」切换；触摸打开条件弹窗即进入）。
    pub open: bool,
    /// 触摸屏的条件弹窗是否打开；关闭弹窗不退出定制模式。
    pub sheet_open: bool,
    /// 桌面条件区是否展开；收起时只留一行摘要 chip。
    pub form_open: bool,
    /// 换乘站输入（城市名或站名）。
    pub station: String,
    /// 换乘站输入候选。
    pub suggestions: Vec<String>,
    /// 生成 `suggestions` 时的输入原文，用来判断要不要重查候选。
    pub suggestions_for: String,
    /// 接续车次等级（空 = 不限）。
    pub classes: Vec<TrainClass>,
    /// 接续发车钟点窗口起（当天分钟，含）。
    pub depart_from: i64,
    /// 接续发车钟点窗口止（当天分钟，含）；早于起点表示跨午夜。
    pub depart_to: i64,
    /// 指定接续车次号（空 = 不限）。
    pub train: String,
    /// 允许同城异站换乘（换乘站解析到多个车站时生效；就是表单里的「同城」勾选）。
    pub same_city: bool,
    /// 换乘最低时限（分钟）：同站 / 同城异站都生效；默认与路线视图一致。
    pub min_wait_min: i64,
    /// 解析出来的换乘站展示文案（如 `北京（9 站：…）`）。
    pub resolved: Option<String>,
    /// 换乘站是否解析到多个车站（决定跨站开关是否生效）。
    pub resolved_multi: bool,
    /// 表单 / 搜索提示（找不到车站、无匹配方案之外的原因）。
    pub message: Option<String>,
}

impl Default for CustomState {
    fn default() -> Self {
        Self {
            open: false,
            sheet_open: false,
            form_open: true,
            station: String::new(),
            suggestions: Vec::new(),
            suggestions_for: String::new(),
            classes: Vec::new(),
            depart_from: 0,
            depart_to: 24 * 60 - 1,
            train: String::new(),
            same_city: true,
            min_wait_min: DEFAULT_MIN_WAIT,
            resolved: None,
            resolved_multi: false,
            message: None,
        }
    }
}

impl CustomState {
    /// 有没有设过非默认条件（决定「清除条件」是否可用、结果是否区别于自动路线）。
    pub(crate) fn has_conditions(&self) -> bool {
        !crate::app::normalize_station(&self.station).is_empty()
            || !self.train.trim().is_empty()
            || !self.classes.is_empty()
            || self.depart_from > 0
            || self.depart_to < 24 * 60 - 1
            || !self.same_city
            || self.min_wait_min != DEFAULT_MIN_WAIT
    }

    /// 只恢复条件字段；`open` / `sheet_open` / 折叠态由调用方按页面语义决定。
    pub(crate) fn reset_conditions(&mut self) {
        let defaults = Self::default();
        self.station = defaults.station;
        self.suggestions = defaults.suggestions;
        self.suggestions_for = defaults.suggestions_for;
        self.classes = defaults.classes;
        self.depart_from = defaults.depart_from;
        self.depart_to = defaults.depart_to;
        self.train = defaults.train;
        self.same_city = defaults.same_city;
        self.min_wait_min = defaults.min_wait_min;
        self.resolved = defaults.resolved;
        self.resolved_multi = defaults.resolved_multi;
        self.message = defaults.message;
    }

    /// 触摸端入口上的一行条件摘要；没有定制条件时返回空串。
    pub(crate) fn active_summary(&self, locale: Locale, data_locale: Locale) -> String {
        let mut parts = Vec::new();
        let station_raw = crate::app::normalize_station(&self.station);
        let station = llt_i18n::data::place(data_locale, &station_raw);
        if !station.is_empty() {
            parts.push(if self.resolved_multi && !self.same_city {
                ui_text(TrKey::RouteSameStation, locale).replace("{station}", station)
            } else {
                station.to_owned()
            });
        }
        if !self.classes.is_empty() {
            parts.push(
                self.classes
                    .iter()
                    .map(|class| class.label(locale))
                    .collect::<Vec<_>>()
                    .join("/"),
            );
        }
        let train = self.train.trim();
        if !train.is_empty() {
            parts.push(train.to_owned());
        }
        if self.depart_from > 0 || self.depart_to < 24 * 60 - 1 {
            parts.push(format!(
                "{:02}:{:02}–{:02}:{:02}",
                self.depart_from / 60,
                self.depart_from % 60,
                self.depart_to / 60,
                self.depart_to % 60
            ));
        }
        if self.min_wait_min != DEFAULT_MIN_WAIT {
            parts.push(
                ui_text(TrKey::RouteMinWaitMin, locale)
                    .replace("{minutes}", &self.min_wait_min.to_string()),
            );
        }
        if !self.same_city {
            parts.push(ui_text(TrKey::RouteNoSameCity, locale).to_owned());
        }
        parts.join(" · ")
    }
}

/// 定制中转的一程过滤条件：把表单里的等级 / 车次号 / 发车窗口翻成 `lltdb` 条件。
///
/// 不选等级、不填车次、时间窗是整天时返回默认（不限）条件。
pub(crate) fn custom_leg_filter(custom: &CustomState) -> LegFilter {
    let mut filter = LegFilter::default();
    if !custom.classes.is_empty() {
        filter.classes = custom.classes.clone();
    }
    let train = custom.train.trim();
    if !train.is_empty() {
        filter.codes = vec![train.to_owned()];
    }
    if custom.depart_from > 0 || custom.depart_to < 24 * 60 - 1 {
        filter.depart = Some(ClockWindow::new(custom.depart_from, custom.depart_to));
    }
    filter
}

/// 路线结果的键盘光标（与结果表的 `TableCursor` 同口径）。
///
/// 桌面宽屏树视图复用 `RouteState::selected_primary` 选一级节点，这里主要给单列
/// 卡片记第几张；`armed` / `reveal` 两种视图共用 —— 方向键接管后 `Enter` 才打开
/// 车次详情，排序或换查询后下一帧把光标滚进可视区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RouteCursor {
    /// 单列卡片在 `listed()` 里的下标；没有结果时为 `None`。
    pub(crate) card: Option<usize>,
    /// 是否已经用方向键 / 点击接管键盘（接管之后 `Enter` 才打开详情）。
    pub(crate) armed: bool,
    /// 这次选中是不是由键盘导航（方向键 / 翻页 / Home / End）驱动的。
    ///
    /// 触摸端默认不画选中卡片的外框——手指点卡片本来就会直接打开车次或展开明细，
    /// 常驻一圈聚焦框只会显得多余；真接了键盘 / DPAD 导航时才把框画出来。
    pub(crate) keyboard: bool,
    /// 下一次渲染把选中项滚到可视区。
    pub(crate) reveal: bool,
}

impl Default for RouteCursor {
    fn default() -> Self {
        Self {
            card: Some(0),
            armed: false,
            keyboard: false,
            reveal: false,
        }
    }
}

/// 路线视图的界面状态：哪几段展开了、展开的段要画的票务明细与经停站。
///
/// 会话内有效、不落盘（和列宽、展开的筛选一样）。换查询时不清理：同一个
/// 「车次 + 上下车站」再出现时还是展开的，看着不跳。
pub(crate) struct RouteState {
    expanded: BTreeSet<LegKey>,
    /// 展开过的那一段的经停站：点开时查一次库，之后从这里取。
    stop_cache: BTreeMap<LegKey, Vec<Stop>>,
    /// 展开过的那一段的整份本地票价（含各席别）：点开才查库，之后从这里取。
    local_fares: BTreeMap<LegKey, Option<Fare>>,
    /// 「出发晚于」窗口：查询日当天的第几分钟（`0..=1439`）。
    ///
    /// 只比钟点，不比绝对时刻：查今天时它默认是现在（过了就过滤），查别的日期时
    /// 默认从 `DEFAULT_AFTER_HOURS` 起。换查询就重开，见 [`RouteState::reset_window`]。
    after: i64,
    /// 这次查询查的是不是今天：「现在」那颗按钮只有查今天才有意义。
    today: bool,
    /// 这一页自己的排序，默认出发时间升序；和表格的 `od_sort` 互不影响。
    sort: SortState,
    /// 点开过在线明细的卡片：这些卡即使不在排序前几张，也要查在线。
    online_wanted: BTreeSet<CardKey>,
    /// 换乘等待上限（小时）：换乘时最多等多久，超过的方案不列。
    ///
    /// 这是**查询参数**（进 `TransferQuery::max_wait`），不是显示筛选——改了要重查中转，
    /// 所以由 [`RouteState::params_dirty`] 通知调用方。
    max_wait_hours: i64,
    /// 上面那个参数被改过：下一帧 `od_route_ui` 看到就把中转查询重开。
    params_dirty: bool,
    /// 触摸屏上这两项参数有没有被点开（折叠态是一行摘要，见 [`summary_ui`]）。
    ///
    /// 会话内有效、不落盘；换查询时跟着 [`RouteState::reset_window`] 收起来，
    /// 和站站页两侧筛选的 `od_filter_open` 同一口径。
    params_open: bool,
    /// 桌面路线树当前选中的一级节点（首程的 `LegKey`）。
    ///
    /// 为空时自动落在排序后的第一个节点；换查询时清掉（`reset_window`）。
    selected_primary: Option<LegKey>,
    /// 路线结果的键盘光标（单列卡片下标与是否已接管键盘）。
    pub(crate) cursor: RouteCursor,
    /// 定制中转的表单与模式状态。
    pub(crate) custom: CustomState,
}

impl Default for RouteState {
    fn default() -> Self {
        Self {
            expanded: BTreeSet::new(),
            stop_cache: BTreeMap::new(),
            local_fares: BTreeMap::new(),
            after: 0,
            today: false,
            sort: SortState::default(),
            online_wanted: BTreeSet::new(),
            // 14 小时：不过夜（`lltdb::transfer::DEFAULT_MAX_WAIT` 是一天，这里显式收窄）。
            max_wait_hours: 14,
            params_dirty: false,
            params_open: false,
            selected_primary: None,
            cursor: RouteCursor::default(),
            custom: CustomState::default(),
        }
    }
}

impl RouteState {
    /// 重开「出发晚于」窗口：查的是今天就取现在，别的日期默认从早上六点起。
    ///
    /// 换查询（出发 / 到达 / 日期 / 模糊）时调一次。窗口按**钟点**理解，所以查明天
    /// 时不会因为「现在是 21:00」把明天的早班车全滤掉；六点以前的车默认不看（红眼车
    /// 很少是首选），想看就把两颗 `DragValue` 调回 00:00。
    /// 换乘等待上限（分钟），给 `TransferQuery::max_wait` 用。
    pub(crate) fn max_wait_min(&self) -> i64 {
        self.max_wait_hours.max(1) * 60
    }

    /// 换乘等待上限（小时），给定制表单的「最低时限」旁提示用。
    pub(crate) fn max_wait_hours(&self) -> i64 {
        self.max_wait_hours
    }

    /// 查询参数（换乘等待上限）改过没有；读到就清掉，调用方据此重查中转。
    pub(crate) fn take_params_dirty(&mut self) -> bool {
        std::mem::take(&mut self.params_dirty)
    }

    /// 排序 chip 改过排序后的光标收尾。
    ///
    /// 用户还没接管光标（默认停在排序第一项）时，换排序回到新顺序的第一项，
    /// 不把旧的「第一项」当成选中项拖着滚到列表末尾；已经接管（点过 / 方向键选过）
    /// 则保留原来的选择并滚到它的新位置。
    fn after_sort_change(&mut self) {
        if !self.cursor.armed {
            self.cursor.card = Some(0);
            self.selected_primary = None;
        }
        self.cursor.reveal = true;
    }

    pub(crate) fn reset_window(&mut self, date_is_today: bool, now_min: i64) {
        // 新查询从摘要态开始：结果区是这一页的主体，参数只在要调的时候铺开。
        self.params_open = false;
        self.selected_primary = None;
        self.cursor = RouteCursor::default();
        self.today = date_is_today;
        self.after = if date_is_today {
            next_minute(now_min)
        } else {
            DEFAULT_AFTER_HOURS * 60
        };
    }
}

/// 严格晚于「现在」的第一分钟：19:47 → 19:48。
///
/// 窗口只精确到分钟，取下一分钟才能保证「列出来的车发车时间真的还在将来」——
/// 取 `19:47` 会把 19:47 开的那趟也列出来。末尾停在 23:59（再往后今天就没车了）。
fn next_minute(now_min: i64) -> i64 {
    (now_min + 1).clamp(0, 24 * 60 - 1)
}

/// 这条路线要不要列出来：当日开行、且出发不早于窗口。
///
/// 不开行的车直接不列：它们当天根本走不了，混进行程卡片里只会让人点开才发现。
fn keeps(route: &Route, state: &RouteState) -> bool {
    route.running() && route.depart_min() >= state.after
}

/// 中转候选按发车小时分档：档内比一比，档与档之间不比。
///
/// 列表本来就是按发车时间排的菜单，10 点出发不是 8 点出发的替代品：拿全天的
/// 最优当标尺会把一天里除了最早那几条以外的全删掉。
const TRANSFER_BUCKET_MIN: i64 = 60;

/// 每个发车小时最多摆几条中转：多了就是同一小时里「差十几分钟」的同款卡片。
const TRANSFER_PER_BUCKET: usize = 4;

/// 耗时超过「这条线上最快的中转」几倍就不要了。
///
/// 相对口径：长线（两三天才到、车又稀）自动放宽，短线（高铁一天几十趟）收得紧。
/// 用来兜住「等 7 小时换一趟车」那种虽然合法、但不该当推荐摆出来的方案。
const TRANSFER_MAX_SLOWDOWN: i64 = 2;

/// 中转只留同一发车小时里、**同一首段且同一换乘站**内「不输给同档任何走法」的那几条，
/// 直达车次**一条不删**。
///
/// 同一小时里，若有一条首段和换乘站都相同（或任意直达）的走法发车不更早、到达不更晚、
/// 换乘次数不多于它，这条中转就没有留的理由——换个接续更慢的那条已经被包圆了。只跟
/// 同首段同换乘站比：不同首段（不同车次 / 上车时刻）各算各的，同城异站换乘（北京西下车
/// 去北京南上车）也各自保留，不能因为另一站慢几分钟就整条删掉。直达仍可淘汰同小时中转。
/// 另外，耗时超过这条线上最快中转 [`TRANSFER_MAX_SLOWDOWN`] 倍的也一并去掉。比的是
/// 到达 / 出发 / 换乘次数 / 历时，**不比票价**：本地票价是按里程分档的普速表价，
/// 不是真钱，拿它当门槛会把动车按硬座算，反而误删。
///
/// 跨小时不比较（晚一小时出发是用户的选择，不是这条路线的毛病），最后每个小时按到达取前
/// [`TRANSFER_PER_BUCKET`] 条，档内按到达、再按出发定序，保证同一输入同一结果。
fn pareto_transfers(routes: Vec<&Route>) -> Vec<&Route> {
    let mut keep = vec![false; routes.len()];
    let mut hours: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for (index, route) in routes.iter().enumerate() {
        if route.legs.len() == 1 {
            // 直达一条不删，但它也是这一小时里的「更优走法」。
            keep[index] = true;
        }
        let slot = route.depart_min().div_euclid(TRANSFER_BUCKET_MIN);
        hours.entry(slot).or_default().push(index);
    }
    let fastest_transfer = routes
        .iter()
        .filter(|route| route.legs.len() > 1)
        .map(|route| route.total_min())
        .min()
        .unwrap_or(0);
    for (_, group) in hours {
        let mut survivors: Vec<usize> = group
            .iter()
            .copied()
            .filter(|&index| {
                routes[index].legs.len() > 1
                    && routes[index].total_min() <= fastest_transfer * TRANSFER_MAX_SLOWDOWN
                    && !group.iter().any(|&other| {
                        other != index
                            && (routes[other].legs.len() == 1
                                || same_first_leg(routes[other], routes[index]))
                            && routes[other].depart_min() >= routes[index].depart_min()
                            && routes[other].arrive_min() <= routes[index].arrive_min()
                            && routes[other].legs.len() <= routes[index].legs.len()
                            && (routes[other].depart_min() > routes[index].depart_min()
                                || routes[other].arrive_min() < routes[index].arrive_min()
                                || routes[other].legs.len() < routes[index].legs.len())
                    })
            })
            .collect();
        survivors.sort_by_key(|&index| {
            (
                routes[index].arrive_min(),
                routes[index].depart_min(),
                routes[index].legs.len(),
            )
        });
        for &index in survivors.iter().take(TRANSFER_PER_BUCKET) {
            keep[index] = true;
        }
    }
    routes
        .into_iter()
        .enumerate()
        .filter(|(index, _)| keep[*index])
        .map(|(_, route)| route)
        .collect()
}

/// 两条路线是不是同一首段（车次 + 上车站 + 下车站）且在同一换乘站上车。
///
/// `pareto_transfers` 只在这层内比较支配关系；不同首段是用户按时刻表挑的
/// 不同出发选项，同首段不同换乘站（同站换乘 vs 同城异站换乘）也各算各的。
fn same_first_leg(left: &Route, right: &Route) -> bool {
    let (Some(left_first), Some(right_first)) = (left.legs.first(), right.legs.first()) else {
        return false;
    };
    if left_first.train_index != right_first.train_index
        || left_first.from_index != right_first.from_index
        || left_first.to_index != right_first.to_index
    {
        return false;
    }
    let left_board = left.legs.get(1).map(|leg| leg.from_index);
    let right_board = right.legs.get(1).map(|leg| leg.from_index);
    left_board == right_board
}

/// 卡片身份：首段与末段的 (车次, 上车站, 下车站)。
///
/// 「点开这张查在线」要一个跨帧稳定的键：段数会变，拿 `Vec` 当键不划算。
/// 首段 + 末段足够区分列表里的两张卡——同首段同末段只可能差中间换乘站，
/// 那种重复已经被 `lltdb` 的车次串去重合并掉了。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct CardKey {
    first: (i64, i64, i64),
    last: (i64, i64, i64),
}

impl Route {
    /// 卡片身份，见 [`CardKey`]。
    fn card_key(&self) -> Option<CardKey> {
        let first = self.legs.first()?;
        let last = self.legs.last()?;
        Some(CardKey {
            first: (first.train_index, first.from_index, first.to_index),
            last: (last.train_index, last.from_index, last.to_index),
        })
    }
}

/// 卡片上方画哪些控件：控件搬到侧栏（桌面左栏 / 横屏控件列）后就什么都不画。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardHeader {
    /// 单列桌面：「出发晚于」+ 排序 chips。
    Full,
    /// 触摸竖屏：只画「出发晚于」，排序在底栏。
    WindowOnly,
    /// 控件在侧栏里。
    None,
}

/// 列表最终要画的那一批：窗口筛 → 中转去支配 → 排序。
///
/// 画卡片传当前的在线上下文，排序键就是卡上显示的那个数；**挑「给哪几张卡查在线」
/// 时必须传 `None`**（见 [`online_keys`]），否则键集合会跟着在线数据自己转圈。
pub(crate) fn listed<'a>(
    routes: &'a [Route],
    state: &RouteState,
    online: Option<OnlineView<'_>>,
) -> Vec<&'a Route> {
    let visible = routes
        .iter()
        .filter(|route| keeps(route, state))
        .collect::<Vec<_>>();
    sorted(pareto_transfers(visible), state.sort, online)
}

/// 路线树的一级节点：一条直达，或共享同一第一程的一组中转方案。
struct Primary<'a> {
    /// 第一程（直达就是那一趟）的身份，也是树里的选中键。
    key: LegKey,
    /// 节点下的行程：直达一条；中转按当前排序排好，只留最好的几趟接续。
    routes: Vec<&'a Route>,
}

impl Primary<'_> {
    fn is_transfer(&self) -> bool {
        self.routes
            .first()
            .is_some_and(|route| route.legs.len() > 1)
    }

    fn first_leg(&self) -> Option<&Leg> {
        self.routes.first().and_then(|route| route.legs.first())
    }
}

/// 一条中转路线在「第一程之后」的身份：去掉首段后的各段。
///
/// 同一第一程下可能因为换乘站 / 接续车次不同出现多条路线；只按剩余段去重，
/// 不把「到不同换乘站」误合并。
fn tail_key(route: &Route) -> Vec<LegKey> {
    route.legs.iter().skip(1).map(Leg::key).collect()
}

/// 把当前窗口内能走的路线整理成树：
/// - 直达各自成一个一级节点（一条不删）；
/// - 中转按**第一程**分组，组内按当前排序留前 [`TRANSFER_CHILDREN_PER_BRANCH`] 趟接续；
/// - 节点按各自最好的一条行程排序（当前排序键），中转节点再按首程发车小时限量。
///
/// 旧单列卡片里的 [`pareto_transfers`] 会把同一首程下「到得晚」的接续全删掉；
/// 树视图要保留同一首程下的多个接续供比较，所以这里只做组内去重 / 限量，不互相支配。
fn primary_forest<'a>(
    routes: &'a [Route],
    state: &RouteState,
    online: Option<OnlineView<'_>>,
) -> Vec<Primary<'a>> {
    let visible = routes
        .iter()
        .filter(|route| keeps(route, state))
        .collect::<Vec<_>>();
    if visible.is_empty() {
        return Vec::new();
    }
    let fastest_transfer = visible
        .iter()
        .filter(|route| route.legs.len() > 1)
        .map(|route| route.total_min())
        .min()
        .unwrap_or(0);

    let mut primaries: Vec<Primary<'a>> = Vec::new();
    let mut groups: BTreeMap<LegKey, Vec<&'a Route>> = BTreeMap::new();
    for route in visible {
        let Some(first) = route.legs.first() else {
            continue;
        };
        if route.legs.len() == 1 {
            primaries.push(Primary {
                key: first.key(),
                routes: vec![route],
            });
            continue;
        }
        if fastest_transfer > 0 && route.total_min() > fastest_transfer * TRANSFER_MAX_SLOWDOWN {
            continue;
        }
        groups.entry(first.key()).or_default().push(route);
    }
    for (key, mut children) in groups {
        children.sort_by_cached_key(|route| child_order_key(route, state.sort, online));
        let mut seen: BTreeSet<Vec<LegKey>> = BTreeSet::new();
        children.retain(|route| seen.insert(tail_key(route)));
        children.truncate(TRANSFER_CHILDREN_PER_BRANCH);
        if children.is_empty() {
            continue;
        }
        primaries.push(Primary {
            key,
            routes: children,
        });
    }
    primaries.sort_by_cached_key(|primary| {
        primary.routes.first().map_or((u8::MAX, true, 0), |route| {
            sort_order_key(route, state.sort, online)
        })
    });
    let mut per_hour: BTreeMap<i64, usize> = BTreeMap::new();
    primaries.retain(|primary| {
        if !primary.is_transfer() {
            return true;
        }
        let Some(first) = primary.first_leg() else {
            return false;
        };
        let slot = first.depart_min.div_euclid(TRANSFER_BUCKET_MIN);
        let count = per_hour.entry(slot).or_default();
        if *count >= TRANSFER_BRANCHES_PER_BUCKET {
            false
        } else {
            *count += 1;
            true
        }
    });
    primaries
}

/// 这次要给哪些站对查在线：前 [`ONLINE_CARDS`] 个中转**首程组**（按票价排时
/// [`ONLINE_CARDS_FARE`] 个）+ 当前选中的 / 用户展开过的那些组。
///
/// 同一组下的所有接续共用首程站对与（通常）同一个终到站对，所以组级挑选比
/// 按「卡片张数」更贴近树视图的一次展示量；直达仍在查询那一板里，不单独排。
/// 集合**不随滚动变化**——拿视口当触发条件会让请求全废在滚动里。
///
/// 传进来的 `state` 必须是不含在线价的排序（这里内部用 `None` 算树）：
/// 票价排序键里有实时价，拿在线数据决定要查哪些组会形成「排序 → 要查的卡 →
/// 新数据 → 换排序」的回环。
pub(crate) fn online_keys(routes: &[Route], state: &RouteState, date: Date) -> Vec<OnlineKey> {
    let quota = if state.sort.key == SortKey::Fare {
        ONLINE_CARDS_FARE
    } else {
        ONLINE_CARDS
    };
    let forest = primary_forest(routes, state, None);
    let mut keys: Vec<OnlineKey> = Vec::new();
    let mut transfer_groups = 0usize;
    for primary in &forest {
        let wanted = primary.routes.iter().any(|route| {
            route
                .card_key()
                .is_some_and(|key| state.online_wanted.contains(&key))
        });
        let selected = state.selected_primary.as_ref() == Some(&primary.key);
        if primary.is_transfer() {
            let include = wanted || selected || transfer_groups < quota;
            transfer_groups += 1;
            if !include {
                continue;
            }
        } else if !wanted {
            // 直达的那一板已经在查了，不必再排。
            continue;
        }
        for route in &primary.routes {
            for leg in &route.legs {
                let key = OnlineKey {
                    from: leg.from_station.clone(),
                    to: leg.to_station.clone(),
                    date: leg_date(date, leg),
                };
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
    }
    keys
}

/// 一段的出发日期：`depart_min` 是相对查询日 00:00 的分钟，跨天就是 +N 天。
fn leg_date(date: Date, leg: &Leg) -> Date {
    let days = leg.depart_min.div_euclid(24 * 60);
    date.checked_add(jiff::Span::new().days(days))
        .unwrap_or(date)
}

/// 路线自己的排序键（都是查询日 00:00 起算的分钟数）：`(价格档位, 缺价, 数值)`。
///
/// `online` 只影响票价键：
/// - 在线关闭（`None`）时所有路线同档，按本地参考价合计排，缺价的恒排最后；
/// - 在线打开时，**每段都拿到 12306 实时价**的卡（档位 0）先排，还没查全、合计里
///   混了本地参考价（卡面标 `(估)`）的卡（档位 1）固定排后面——不拿估算合计和
///   完整实价直接比大小，档内才按抬头那个合计排；升 / 降序都不改变档位与缺价的
///   先后，和站站页 `od_sort_key` 同一约定。
fn route_sort_key(route: &Route, key: SortKey, online: Option<OnlineView<'_>>) -> (u8, bool, i64) {
    match key {
        SortKey::Depart => (0, false, route.depart_min()),
        SortKey::Arrive => (0, false, route.arrive_min()),
        SortKey::Duration => (0, false, route.total_min()),
        SortKey::Fare => {
            let tier = match online {
                Some(view) if !route.priced_all_online(view) => 1,
                _ => 0,
            };
            match route.fare_total_of(online) {
                Some(fare) => (tier, false, fare),
                None => (tier, true, 0),
            }
        }
        // 路线视图不提供里程排序（见 `ROUTE_SORT_OPTIONS`），真问到就按出发时间。
        SortKey::Km => (0, false, route.depart_min()),
    }
}

/// 路线视图的排序选项：里程对这种「挑一趟走法」的列表没多大意义，不给。
///
/// 票价按卡片抬头那个合计排——在线查询打开时，已查全 12306 实时价的卡排前面，
/// 还没查全（合计标 `(估)`）的卡固定排后面；和站站表「一板查询覆盖全部行」的
/// 真价排序不是一回事，chip 上带说明（[`FARE_SORT_TIP`]）。
const ROUTE_SORT_OPTIONS: &[(SortKey, &str)] = &[
    (SortKey::Depart, "depart"),
    (SortKey::Arrive, "arrive"),
    (SortKey::Duration, "duration"),
    (SortKey::Fare, "fare"),
];

/// 一条路线在给定排序下的完整键（升 / 降序只翻数值列，缺值恒在最后）。
fn sort_order_key(
    route: &Route,
    sort: SortState,
    online: Option<OnlineView<'_>>,
) -> (u8, bool, i64) {
    let (tier, missing, value) = route_sort_key(route, sort.key, online);
    let value = if sort.desc { -value } else { value };
    (tier, missing, value)
}

/// 同一首程组里的接续排序：先按整条路线口径，再按接续段自己的发车时刻分先后。
///
/// 「出发」排序下组内每条路线的首程发车都相同，没有这一层就退回成输入顺序。
fn child_order_key(
    route: &Route,
    sort: SortState,
    online: Option<OnlineView<'_>>,
) -> ((u8, bool, i64), i64, i64) {
    let base = sort_order_key(route, sort, online);
    let (depart, arrive) = match route.legs.get(1) {
        Some(leg) => (leg.depart_min, route.arrive_min()),
        None => (route.depart_min(), route.arrive_min()),
    };
    let depart = if sort.desc { -depart } else { depart };
    (base, depart, arrive)
}

/// 按 `sort` 排一遍（升 / 降序只翻符号，缺值不存在）。
fn sorted<'a>(
    routes: Vec<&'a Route>,
    sort: SortState,
    online: Option<OnlineView<'_>>,
) -> Vec<&'a Route> {
    let mut routes = routes;
    routes.sort_by_cached_key(|route| sort_order_key(route, sort, online));
    routes
}

/// 路线列表这一帧的回执：打开车次详情 / 用户在明细里点了「重试」。
///
/// 合并成一个结构体把「点了哪个」传回 app（不在逐帧画卡片的层直接改 `OnlineQueries`）。
#[derive(Default)]
pub(crate) struct RouteAction {
    /// 点中的那段路线的车次下标。
    pub open_train: Option<i64>,
    /// 用户点了明细里的「重试」：调用方清掉缓存、重新排在线查询。
    pub retry_online: bool,
}

/// 路线清单：顶上一行条件；桌面宽屏是「首程 / 接续」两栏树，其余是单列卡片。
///
/// 返回这一段里点开的车次与票务明细的回执（见 [`RouteAction`]）。
pub(crate) fn cards_ui(
    ui: &mut Ui,
    routes: &[Route],
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    header: CardHeader,
) -> RouteAction {
    match header {
        CardHeader::Full => controls_ui(ui, state, true, false),
        // 触摸屏竖屏：排序在底栏，两行参数折成一行摘要（`fold`）。
        CardHeader::WindowOnly => controls_ui(ui, state, false, true),
        CardHeader::None => {}
    }
    let mut action = RouteAction::default();
    let tree = theme::pointer() == theme::Pointer::Mouse
        && ui.available_width() >= theme::ROUTE_TREE_MIN_WIDTH;
    if tree {
        let forest = primary_forest(routes, state, online);
        if forest.is_empty() {
            empty_state(
                ui,
                i18n::tr(ui.ctx(), TrKey::RouteEmptyTitle),
                i18n::tr(ui.ctx(), TrKey::RouteEmptyTip),
            );
            return action;
        }
        fare_fill_groups_ui(ui, &forest, state, online);
        tree_ui(ui, &forest, state, db, online, &mut action);
        return action;
    }
    cards_legacy_ui(ui, routes, state, db, online, &mut action);
    action
}

/// 单列卡片视图（窄窗 / 触摸屏）：保持原来的平铺行程卡片。
fn cards_legacy_ui(
    ui: &mut Ui,
    routes: &[Route],
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) {
    // 先按窗口筛，再删档内被支配的中转，最后才排序：窗口一动，筛的就是新的那一批。
    // 这里传入在线上下文：票价排序排的必须是卡上显示的那个数。
    let listed = listed(routes, state, online);
    if listed.is_empty() {
        state.cursor.card = None;
        empty_state(
            ui,
            i18n::tr(ui.ctx(), TrKey::RouteEmptyTitle),
            i18n::tr(ui.ctx(), TrKey::RouteEmptyTip),
        );
        return;
    }
    // 单列卡片的键盘操作与结果表同口径：↑↓ / Home / End / PageUp / PageDown 换卡片，
    // Enter 打开选中卡片首程的车次详情。卡片高度随段数变化，翻页按约两段卡估算。
    const CARD_PAGE_HEIGHT: f32 = 200.0;
    let count = listed.len();
    if state.cursor.card.is_none_or(|row| row >= count) {
        state.cursor.card = Some(0);
    }
    let page = ((ui.available_height() / CARD_PAGE_HEIGHT).floor() as isize).max(1);
    let mut reveal = std::mem::take(&mut state.cursor.reveal);
    if let Some(intent) = table_keys(
        ui,
        count,
        state.cursor.card,
        state.cursor.armed,
        page,
        false,
    ) {
        state.cursor.card = Some(intent.index);
        state.cursor.armed = true;
        state.cursor.keyboard = true;
        if intent.moved {
            reveal = true;
        }
        if intent.enter
            && let Some(first) = listed
                .get(intent.index)
                .and_then(|route| route.legs.first())
        {
            action.open_train = Some(first.train_index);
        }
    }
    let selected = state.cursor.card.unwrap_or(0);
    // 鼠标端保留常驻选中框（和结果表行高亮同档）；触摸端只在键盘导航时画出来。
    let show_focus = theme::pointer() == theme::Pointer::Mouse || state.cursor.keyboard;
    // 按票价排时会多要几张卡的实时价（`ONLINE_CARDS_FARE`），价格陆续到达、顺序跟着调；
    // 把「已经全是实时价」的数摆出来，那次重排才有解释。
    if let Some(view) = online
        && state.sort.key == SortKey::Fare
    {
        let transfers = listed
            .iter()
            .filter(|route| route.legs.len() > 1)
            .collect::<Vec<_>>();
        let target = transfers.len().min(ONLINE_CARDS_FARE);
        let filled = transfers
            .iter()
            .take(target)
            .filter(|route| route.priced_all_online(view))
            .count();
        if filled < target {
            ui.label(
                meta(
                    i18n::tr(ui.ctx(), TrKey::RouteFareFilling)
                        .replace("{filled}", &filled.to_string())
                        .replace("{target}", &target.to_string()),
                )
                .weak(),
            )
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteFareSortPendingTip));
            ui.add_space(theme::GAP_XS);
        }
    }
    egui::ScrollArea::vertical()
        .id_salt("od_routes")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for (index, route) in listed.iter().enumerate() {
                if index > 0 {
                    // 卡片之间一条细线（HTML 里的 `<hr>`），上下各留一档间距。
                    ui.add_space(theme::GAP_S);
                    ui.separator();
                    ui.add_space(theme::GAP_S);
                }
                let start = ui.cursor().min;
                let width = ui.available_width();
                card_ui(ui, route, state, db, online, action);
                let rect = egui::Rect::from_min_max(
                    start,
                    egui::pos2(start.x + width, ui.min_rect().bottom()),
                );
                if index == selected {
                    if reveal && !ui.clip_rect().contains_rect(rect) {
                        ui.scroll_to_rect(rect, Some(egui::Align::Center));
                    }
                    if show_focus {
                        // 选中框画在内容外侧留一点边，不压卡片里的字与段背景。
                        ui.painter().rect_stroke(
                            rect.expand2(egui::vec2(theme::GAP_XS, theme::GAP_XS)),
                            6.0,
                            egui::Stroke::new(1.5, theme::accent(ui)),
                            egui::StrokeKind::Inside,
                        );
                    }
                }
                // 点卡片里的任何地方（车次链接 / 展开 / 空白）都把键盘光标交给这张卡，
                // 和结果表点行后方向键 / Enter 的作用对象一致。
                let clicked_inside = ui.input(|input| input.pointer.any_click())
                    && ui
                        .input(|input| input.pointer.interact_pos())
                        .is_some_and(|pos| rect.contains(pos));
                if clicked_inside {
                    state.cursor.card = Some(index);
                    state.cursor.armed = true;
                }
            }
        });
}

/// 桌面路线树的补全进度：按「首程组」计数（[`online_keys`] 按组配额）。
fn fare_fill_groups_ui(
    ui: &mut Ui,
    forest: &[Primary<'_>],
    state: &RouteState,
    online: Option<OnlineView<'_>>,
) {
    let Some(view) = online else {
        return;
    };
    if state.sort.key != SortKey::Fare {
        return;
    }
    let groups = forest
        .iter()
        .filter(|primary| primary.is_transfer())
        .take(ONLINE_CARDS_FARE)
        .collect::<Vec<_>>();
    let target = groups.len();
    let filled = groups
        .iter()
        .filter(|primary| {
            primary
                .routes
                .iter()
                .all(|route| route.priced_all_online(view))
        })
        .count();
    if filled < target {
        ui.label(
            meta(
                i18n::tr(ui.ctx(), TrKey::RouteFareFilling)
                    .replace("{filled}", &filled.to_string())
                    .replace("{target}", &target.to_string()),
            )
            .weak(),
        )
        .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteFareSortPendingTip));
        ui.add_space(theme::GAP_XS);
    }
}

/// 两栏树：左栏按当前排序列一级节点（直达 / 第一程），右栏展示选中节点的明细与接续。
fn tree_ui(
    ui: &mut Ui,
    forest: &[Primary<'_>],
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) {
    let height = ui.available_height().max(theme::control_height());
    let mut selected = forest
        .iter()
        .position(|primary| state.selected_primary.as_ref() == Some(&primary.key))
        .unwrap_or(0);
    let mut reveal = std::mem::take(&mut state.cursor.reveal);
    // 左栏一级节点的键盘操作与结果表同口径：↑↓ / Home / End / PageUp / PageDown
    // 换选中节点（右栏跟着切），Enter 打开选中首程的车次详情。
    let row_pitch = theme::route_tree_row_height() + theme::GAP_XS;
    let page = (((height / row_pitch).floor() as isize).max(1) - 1).max(1);
    if let Some(intent) = table_keys(
        ui,
        forest.len(),
        Some(selected),
        state.cursor.armed,
        page,
        false,
    ) {
        selected = intent.index;
        state.selected_primary = Some(forest[selected].key.clone());
        state.cursor.armed = true;
        state.cursor.keyboard = true;
        if intent.moved {
            reveal = true;
        }
        if intent.enter
            && let Some(first) = forest[selected].first_leg()
        {
            action.open_train = Some(first.train_index);
        }
    }
    let selected_key = forest[selected].key.clone();
    if state.selected_primary.as_ref() != Some(&selected_key) {
        state.selected_primary = Some(selected_key);
    }
    let total_width = ui.available_width();
    let left_width = (total_width * 0.36).clamp(260.0, 360.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_S;
        ui.allocate_ui_with_layout(
            egui::vec2(left_width, height),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_min_size(egui::vec2(left_width, height));
                egui::ScrollArea::vertical()
                    .id_salt("route_primary_tree")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        primary_list_ui(ui, forest, selected, reveal.then_some(selected), state);
                    });
            },
        );
        ui.separator();
        let right_width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(right_width, height),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_min_size(egui::vec2(right_width, height));
                egui::ScrollArea::vertical()
                    .id_salt("route_branch_tree")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        branch_detail_ui(ui, &forest[selected], state, db, online, action);
                    });
            },
        );
    });
}

/// 左栏：一级节点列表，点击切换右栏；`scroll_to` 指向的一行滚进可视区。
fn primary_list_ui(
    ui: &mut Ui,
    forest: &[Primary<'_>],
    selected: usize,
    scroll_to: Option<usize>,
    state: &mut RouteState,
) {
    for (index, primary) in forest.iter().enumerate() {
        if let Some(response) = primary_row_ui(ui, primary, index == selected) {
            if response.clicked() {
                state.selected_primary = Some(primary.key.clone());
                state.cursor.armed = true;
            }
            if scroll_to == Some(index) && !ui.clip_rect().contains_rect(response.rect) {
                response.scroll_to_me(Some(egui::Align::Center));
            }
        }
        ui.add_space(theme::GAP_XS);
    }
}

/// 左栏一行一级节点：两行摘要（时刻 + 车次 + 数量 / 站名 + 首程或全程历时）。
fn primary_row_ui(ui: &mut Ui, primary: &Primary<'_>, selected: bool) -> Option<egui::Response> {
    let first = primary.first_leg()?;
    let route = primary.routes.first()?;
    let base = first.depart_min;
    let (rect, allocated) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), theme::route_tree_row_height()),
        egui::Sense::hover(),
    );
    let hovered = ui.rect_contains_pointer(rect);
    if selected || hovered {
        let fill = if selected {
            ui.visuals().widgets.active.weak_bg_fill
        } else {
            ui.visuals().widgets.hovered.weak_bg_fill
        };
        ui.painter().rect_filled(rect, 4.0, fill);
    }
    if selected {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(rect.left_top(), egui::vec2(3.0, rect.height())),
            1.5,
            theme::accent(ui),
        );
    }
    let inner = rect.shrink2(egui::vec2(theme::GAP_S, theme::GAP_XS));
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.spacing_mut().interact_size.y = theme::route_tree_line_height();
            ui.spacing_mut().item_spacing = egui::vec2(theme::GAP_S, theme::GAP_XS);
            let transfer = primary.is_transfer();
            let last = route.legs.last().unwrap_or(first);
            let data_locale = i18n::data_locale(ui.ctx());
            let (depart, arrive, arrive_min, station_text, metric) = if transfer {
                (
                    first.depart.as_str(),
                    first.arrive.as_str(),
                    first.arrive_min,
                    format!(
                        "{} → {}",
                        llt_i18n::data::place(data_locale, &first.from_station),
                        llt_i18n::data::place(data_locale, &first.to_station)
                    ),
                    i18n::tr(ui.ctx(), TrKey::RouteFirstLeg).replace(
                        "{duration}",
                        &llt_i18n::ui::duration(i18n::locale(ui.ctx()), first.duration_min),
                    ),
                )
            } else {
                (
                    first.depart.as_str(),
                    last.arrive.as_str(),
                    route.arrive_min(),
                    format!(
                        "{} → {}",
                        llt_i18n::data::place(data_locale, &first.from_station),
                        llt_i18n::data::place(data_locale, &last.to_station)
                    ),
                    i18n::tr(ui.ctx(), TrKey::RouteTotalDuration).replace(
                        "{duration}",
                        &llt_i18n::ui::duration(i18n::locale(ui.ctx()), route.total_min()),
                    ),
                )
            };
            let line_height = theme::route_tree_line_height();
            let tag = if transfer {
                i18n::tr(ui.ctx(), TrKey::RouteConnectionCount)
                    .replace("{count}", &primary.routes.len().to_string())
            } else {
                i18n::tr(ui.ctx(), TrKey::RouteDirect).to_owned()
            };
            let times = format!("{depart} → {}", timed_text(arrive, arrive_min, base));
            // 右端标签/历时固定完整显示，左侧时刻车次 / 站名在窄列里截断：
            // 以前用 `extend()` 时两侧各自按自然宽度从左右画，英文长站名会直接压到
            // 右侧文字上（`Beijing South → Shanghai HongqiaoFirst leg 5h 42m`）。
            egui::Sides::new()
                .height(line_height)
                .spacing(theme::GAP_S)
                .shrink_right()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        ui.label(theme::mono(times).strong());
                        ui.label(bold(&first.train));
                    },
                    |ui| {
                        ui.label(meta(tag).weak());
                    },
                );
            egui::Sides::new()
                .height(line_height)
                .spacing(theme::GAP_S)
                .shrink_left()
                .truncate()
                .show(
                    ui,
                    |ui| {
                        ui.add(egui::Label::new(meta(&station_text).weak()).truncate());
                    },
                    |ui| {
                        ui.label(meta(metric).weak());
                    },
                );
        },
    );
    // 命中区在内容之后再登记并移到最上层：盖在文字标签之上，整行（包括文字）都点得中。
    let response = ui
        .interact_opt(
            rect,
            allocated.id,
            egui::Sense::click(),
            egui::InteractOptions { move_to_top: true },
        )
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let response = if primary.is_transfer() {
        response.on_hover_text(
            i18n::tr(ui.ctx(), TrKey::RouteViewConnectionsTip)
                .replace("{train}", &first.train)
                .replace(
                    "{station}",
                    llt_i18n::data::place(i18n::data_locale(ui.ctx()), &first.to_station),
                ),
        )
    } else {
        response.on_hover_text(
            i18n::tr(ui.ctx(), TrKey::RouteViewDirectTip).replace("{train}", &first.train),
        )
    };
    Some(response)
}

/// 右栏：选中的直达行程，或「第一程 + 推荐接续」的树状分支。
fn branch_detail_ui(
    ui: &mut Ui,
    primary: &Primary<'_>,
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) {
    if !primary.is_transfer() {
        if let Some(route) = primary.routes.first() {
            card_ui(ui, route, state, db, online, action);
        }
        return;
    }
    let (Some(first), Some(first_route)) = (primary.first_leg(), primary.routes.first()) else {
        return;
    };
    let base = first_route.depart_min();
    let first_card = first_route.card_key();
    station_ui(
        ui,
        &first.from_station,
        &first.depart,
        first.depart_min,
        base,
    );
    leg_ui(ui, first, first_card, state, db, online, action);
    station_ui(ui, &first.to_station, &first.arrive, first.arrive_min, base);
    ui.add_space(theme::GAP_S);
    ui.label(bold(
        i18n::tr(ui.ctx(), TrKey::RouteOnwardAvailable)
            .replace("{count}", &primary.routes.len().to_string()),
    ));
    ui.add_space(theme::GAP_XS);
    let mut rects = Vec::with_capacity(primary.routes.len());
    ui.vertical(|ui| {
        for (index, route) in primary.routes.iter().enumerate() {
            if index > 0 {
                ui.add_space(theme::GAP_XS);
            }
            rects.push(branch_child_ui(ui, first, route, state, db, online, action));
        }
    });
    paint_branch_lines(ui, &rects);
}

/// 右栏一条接续分支：换乘 / 全程摘要 + 与第一程同款的「上车站 → 车次块 → 下车站」。
///
/// 接续段的上下车站与第一程一样用 [`station_ui`] 的粗体站名 + 等宽时刻；
/// 等待 / 全程历时 / 合计票价收在分支顶上的一行摘要里，不和站名抢层级。
fn branch_child_ui(
    ui: &mut Ui,
    first: &Leg,
    route: &Route,
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) -> egui::Rect {
    let base = first.depart_min;
    let frame = egui::Frame::new()
        .inner_margin(MarginF32::symmetric(theme::GAP_M, theme::GAP_S))
        .fill(ui.visuals().faint_bg_color);
    let built = frame.show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        let Some(onward) = route.legs.get(1) else {
            return;
        };
        let wait = onward.wait_min.unwrap_or(0);
        let cross_station = onward.from_index != first.to_index;
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = theme::route_tree_line_height();
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            ui.spacing_mut().item_spacing.y = theme::GAP_XS;
            ui.horizontal_wrapped(|ui| {
                let wait_text = if cross_station {
                    i18n::tr(ui.ctx(), TrKey::RouteCrossStationWait).replace(
                        "{duration}",
                        &llt_i18n::ui::duration(i18n::locale(ui.ctx()), wait),
                    )
                } else {
                    i18n::tr(ui.ctx(), TrKey::RouteTransferWaitDuration).replace(
                        "{duration}",
                        &llt_i18n::ui::duration(i18n::locale(ui.ctx()), wait),
                    )
                };
                if cross_station {
                    ui.label(
                        RichText::new(wait_text)
                            .size(theme::FONT_META)
                            .color(theme::accent(ui)),
                    );
                } else {
                    ui.label(meta(wait_text).weak());
                }
                ui.label(
                    meta(i18n::tr(ui.ctx(), TrKey::RouteTotalDuration).replace(
                        "{duration}",
                        &llt_i18n::ui::duration(i18n::locale(ui.ctx()), route.total_min()),
                    ))
                    .weak(),
                );
                ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteTotal)).weak());
                fare_total_ui(ui, route, online);
            });
        });
        for (index, leg) in route.legs.iter().enumerate().skip(1) {
            if index > 1
                && let Some(wait) = leg.wait_min
            {
                ui.label(
                    meta(
                        i18n::tr(ui.ctx(), TrKey::RouteTransferWaitDuration).replace(
                            "{duration}",
                            &llt_i18n::ui::duration(i18n::locale(ui.ctx()), wait),
                        ),
                    )
                    .weak(),
                );
            }
            station_ui(ui, &leg.from_station, &leg.depart, leg.depart_min, base);
            leg_ui(ui, leg, route.card_key(), state, db, online, action);
            station_ui(ui, &leg.to_station, &leg.arrive, leg.arrive_min, base);
        }
    });
    built.response.rect
}

/// 在接续列表左侧画出树干与每条分支的短横线（树状层级提示）。
fn paint_branch_lines(ui: &Ui, rects: &[egui::Rect]) {
    let Some(first_rect) = rects.first() else {
        return;
    };
    let line_x = first_rect.left() + theme::GAP_XS;
    let stroke = egui::Stroke::new(1.0, ui.visuals().weak_text_color());
    let row_center =
        |rect: &egui::Rect| rect.top() + theme::GAP_S + theme::route_tree_line_height() * 0.5;
    if let Some(last_rect) = rects.last()
        && rects.len() > 1
    {
        let top = row_center(first_rect);
        let bottom = row_center(last_rect);
        ui.painter().vline(line_x, top..=bottom, stroke);
    }
    for rect in rects {
        let y = row_center(rect);
        ui.painter()
            .hline(line_x..=rect.left() + theme::GAP_M, y, stroke);
    }
}

/// 时 / 分两个 `DragValue`：拖动改数，点一下（或双击）直接敲数字。
///
/// 分开两格而不是一个「21:20」的输入框：`hours * 60 + minutes` 拼回去没有歧义，
/// 也让两格各自带上 0..=23 / 0..=59 的范围夹取，敲错数字不会跳成乱七八糟的时刻。
fn time_ui(ui: &mut Ui, after: &mut i64) {
    let (mut hour, mut minute) = (*after / 60, *after % 60);
    let mut changed = false;
    changed |= ui
        .add(
            egui::DragValue::new(&mut hour)
                .range(0..=23)
                .speed(0.25)
                .custom_formatter(|value, _| format!("{:02}", value as i64)),
        )
        .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteHourTip))
        .changed();
    ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteHourUnit)).weak());
    changed |= ui
        .add(
            egui::DragValue::new(&mut minute)
                .range(0..=59)
                .speed(0.5)
                .custom_formatter(|value, _| format!("{:02}", value as i64)),
        )
        .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteMinuteTip))
        .changed();
    ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteMinuteUnit)).weak());
    if changed {
        *after = (hour * 60 + minute).clamp(0, 24 * 60 - 1);
    }
}

/// 列表顶上的条件：「出发晚于」时间窗口 + 换乘等待上限 + 定制中转入口。
///
/// `sort_here` 决定排序 chips 画在哪：桌面画在这些下面，触摸屏画在底栏
/// （`LltApp::action_bar` 调 [`sort_ui`]），列表上方就只剩输入框与这两项条件。
/// 结果区够宽（桌面左栏收起）时三组条件并排成多栏，压缩上方高度。
///
/// `fold` 决定要不要折叠：触摸屏（竖屏结果列 / 横屏控件列）为真、桌面左栏为假。
/// 手机上这两行各 45 点，铺开就是屏高的六分之一，卡片只剩一两张；折叠后是一行
/// chip（[`summary_ui`]），点开才铺回两行，第二行末尾跟一颗「收起」。
/// 定制中转的入口 [`custom_entry_buttons`] 在本函数每种布局里只画一次，
/// 不再藏在各行控件里，免得同一入口在附近出现两三颗。
pub(crate) fn controls_ui(ui: &mut Ui, state: &mut RouteState, sort_here: bool, fold: bool) {
    // 左栏收起后结果区足够宽：把「出发晚于」「换乘等待上限」「排序」并排成多栏，
    // 别再竖着叠三行占掉卡片高度（左栏内部宽度窄，不会走到这里）。
    if !fold && ui.available_width() >= theme::CONTROLS_COLUMNS_MIN_WIDTH {
        let columns = if sort_here { 3 } else { 2 };
        ui.columns(columns, |columns| {
            window_ui(&mut columns[0], state, false);
            wait_ui(&mut columns[1], state, false);
            let tail = if sort_here {
                &mut columns[2]
            } else {
                &mut columns[1]
            };
            if sort_here {
                sort_ui(tail, state);
                tail.add_space(theme::GAP_XS);
            }
            // 竖排的 ui.columns 里直接放 Button 会拉成整栏宽，套一层 horizontal 保持按钮本色。
            tail.horizontal(|ui| custom_entry_buttons(ui, state));
        });
        return;
    }
    // 桌面左栏 / 窄列：标签列与查询区的「日期 / 匹配」对齐，三行控件从同一条竖线开始；
    // 触摸端折叠态仍是原来的紧凑横排（`summary_ui` / 展开两行）。
    let indented = !fold;
    if fold && !state.params_open {
        summary_ui(ui, state);
    } else if indented {
        window_ui(ui, state, true);
        wait_ui(ui, state, true);
        form_row_with_width(
            ui,
            i18n::tr(ui.ctx(), TrKey::RouteCustomLabel),
            theme::route_label_width(i18n::locale(ui.ctx())),
            |ui| {
                custom_entry_buttons(ui, state);
            },
        );
    } else if fold {
        mobile_params_ui(ui, state);
    } else {
        window_ui(ui, state, false);
        ui.horizontal_wrapped(|ui| {
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteTransferWaitLabel)).weak());
            wait_fields_ui(ui, state);
            ui.add_space(theme::GAP_XS);
            custom_entry_buttons(ui, state);
        });
    }
    if sort_here {
        if indented {
            sort_ui_indented(ui, state);
        } else {
            sort_ui(ui, state);
        }
    }
}

/// 折叠态的一行摘要：两颗 chip，点哪一颗都把两行参数铺开。
///
/// 尺寸跟站站页两侧筛选的摘要同一档（比控件矮一档，手指仍点得中）。不给箭头：
/// Android 的 NotoSansCJK 缺 `▾/▴`，会渲染成豆腐块。
fn summary_ui(ui: &mut Ui, state: &mut RouteState) {
    let locale = i18n::locale(ui.ctx());
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = theme::chip_height();
        ui.spacing_mut().button_padding = theme::chip_padding();
        ui.spacing_mut().item_spacing.x = theme::GAP_S;
        ui.spacing_mut().item_spacing.y = theme::GAP_XS;
        ui.horizontal_wrapped(|ui| {
            for text in [
                window_summary(state.after, locale),
                wait_summary(state.max_wait_hours, locale),
            ] {
                if action_chip_ui(ui, &text, false).clicked() {
                    state.params_open = true;
                }
            }
            custom_entry_buttons(ui, state);
        });
    });
}

/// 摘要 / 操作类 chip：整宽热区至少到 `theme::chip_min_width()`，文字水平垂直居中，
/// 未选中时也保留可见边框（和筛选摘要同一手感）。
fn action_chip_ui(ui: &mut Ui, text: &str, selected: bool) -> egui::Response {
    let button = egui::Button::new(centered_text_atoms(meta(text)))
        .frame_when_inactive(true)
        .min_size(egui::vec2(theme::chip_min_width(), 0.0))
        .gap(0.0);
    let button = if selected {
        button.selected(true)
    } else {
        button
    };
    ui.add(button)
}

/// 一段小字在当前字体下的排版宽度（按实际字宽决定控件是否收紧 / 对齐单位）。
fn meta_text_width(ui: &Ui, text: &str) -> f32 {
    ui.ctx().fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                text.to_owned(),
                theme::meta_font(),
                egui::Color32::PLACEHOLDER,
            )
            .size()
            .x
    })
}

/// 触摸端展开后的参数区：两行参数（出发晚于 / 换乘等待）+ 一行定制入口。
///
/// 中文窄屏沿用标签列（与桌面左栏同一条竖线），英 / 日文窄屏和桌面定制表单一样
/// 把标签挪到控件上方，避免长标签把时间窗和按钮挤到折行。每行右侧的「现在」「收起」
/// 用 `Sides` 贴右对齐；定制入口单独一行，不再和第二行的等待上限、收起按钮挤在一起。
fn mobile_params_ui(ui: &mut Ui, state: &mut RouteState) {
    let locale = i18n::locale(ui.ctx());
    let width = ui.available_width();
    let stacked = custom_form_stacked(width, locale);
    let label_width = theme::route_label_width(locale);
    let height = theme::control_height();
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = height;
        ui.spacing_mut().button_padding = theme::chip_padding();
        ui.spacing_mut().item_spacing.y = theme::GAP_S;
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        let depart_label = i18n::tr(ui.ctx(), TrKey::RouteDepartAfterLabel);
        let wait_label = i18n::tr(ui.ctx(), TrKey::RouteTransferWaitLabel);
        let now_label = i18n::tr(ui.ctx(), TrKey::RouteNow);
        let collapse_label = i18n::tr(ui.ctx(), TrKey::RouteCollapse);
        let now = mobile_param_row(
            ui,
            depart_label,
            label_width,
            stacked,
            |ui| mobile_time_fields(ui, state),
            |ui| {
                action_chip_ui(ui, now_label, false)
                    .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteNowTip))
            },
        );
        if now.clicked() {
            state.after = next_minute(now_minute());
        }
        let collapse = mobile_param_row(
            ui,
            wait_label,
            label_width,
            stacked,
            |ui| mobile_wait_fields_ui(ui, state),
            |ui| action_chip_ui(ui, collapse_label, false),
        );
        if collapse.clicked() {
            state.params_open = false;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            custom_entry_buttons(ui, state);
        });
    });
}

/// 触摸端的一行路线参数：左栏标签（或堆叠标签）+ 控件，右侧操作按钮对齐右缘。
fn mobile_param_row(
    ui: &mut Ui,
    label: &str,
    label_width: f32,
    stacked: bool,
    fields: impl FnOnce(&mut Ui),
    action: impl FnOnce(&mut Ui) -> egui::Response,
) -> egui::Response {
    let height = theme::control_height();
    if stacked {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.add(egui::Label::new(meta(label).weak()).wrap());
            egui::Sides::new()
                .height(height)
                .spacing(theme::GAP_S)
                .shrink_left()
                .show(ui, fields, action)
                .1
        })
        .inner
    } else {
        egui::Sides::new()
            .height(height)
            .spacing(theme::GAP_S)
            .shrink_left()
            .show(
                ui,
                |ui| {
                    ui.spacing_mut().item_spacing.x = theme::GAP_S;
                    form_label_cell(ui, label, label_width);
                    fields(ui);
                },
                action,
            )
            .1
    }
}

/// 触摸端「出发晚于」的时 / 分两格（保留单位和悬停提示，按可用宽选标准 / 紧凑宽度）。
fn mobile_time_fields(ui: &mut Ui, state: &mut RouteState) {
    let hour_unit = i18n::tr(ui.ctx(), TrKey::RouteHourUnit);
    let minute_unit = i18n::tr(ui.ctx(), TrKey::RouteMinuteUnit);
    let height = ui.spacing().interact_size.y;
    let wide = ui.spacing().interact_size.x;
    let unit_width = meta_text_width(ui, hour_unit) + meta_text_width(ui, minute_unit);
    let needed = wide * 2.0 + unit_width + theme::GAP_XS * 3.0 + 2.0;
    let drag_width = if ui.available_width() >= needed {
        wide
    } else {
        theme::CLOCK_DRAG_WIDTH
    };
    let (mut hour, mut minute) = (state.after / 60, state.after % 60);
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        changed |= ui
            .add(
                egui::DragValue::new(&mut hour)
                    .range(0..=23)
                    .speed(0.25)
                    .min_size(egui::vec2(drag_width, height))
                    .custom_formatter(|value, _| format!("{:02}", value as i64)),
            )
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteHourTip))
            .changed();
        ui.label(meta(hour_unit).weak());
        changed |= ui
            .add(
                egui::DragValue::new(&mut minute)
                    .range(0..=59)
                    .speed(0.5)
                    .min_size(egui::vec2(drag_width, height))
                    .custom_formatter(|value, _| format!("{:02}", value as i64)),
            )
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteMinuteTip))
            .changed();
        ui.label(meta(minute_unit).weak());
    });
    if changed {
        state.after = (hour * 60 + minute).clamp(0, 24 * 60 - 1);
    }
}

/// 触摸端「换乘等待」上限：固定宽度，改值仍通知调用方重查中转。
fn mobile_wait_fields_ui(ui: &mut Ui, state: &mut RouteState) {
    let locale = i18n::locale(ui.ctx());
    let suffix = format!(" {}", ui_text(TrKey::RouteHoursSuffix, locale));
    let height = ui.spacing().interact_size.y;
    let mut hours = state.max_wait_hours;
    if ui
        .add(
            egui::DragValue::new(&mut hours)
                .range(1..=24)
                .speed(0.25)
                .min_size(egui::vec2(CUSTOM_WAIT_DRAG_WIDTH, height))
                .suffix(suffix),
        )
        .on_hover_text(ui_text(TrKey::RouteWaitHoursTip, locale))
        .changed()
    {
        state.max_wait_hours = hours.clamp(1, 24);
        // 这是查询参数：调用方要重跑一次中转搜索，不能只当显示筛选。
        state.params_dirty = true;
    }
}

/// 定制中转的唯一入口：桌面是「定制中转 / 返回路线」开关（条件内嵌在结果上方），
/// 触摸是「定制中转」或带条件摘要的「定制条件」弹窗入口（另跟「返回路线」退出）。
///
/// 触摸端只开弹窗、不直接切回自动路线：关弹窗后结果仍按定制条件显示，
/// 想退回自动路线点旁边的「返回路线」（条件留着，下次还能再开）。
pub(crate) fn custom_entry_buttons(ui: &mut Ui, state: &mut RouteState) {
    let touch = theme::pointer() == theme::Pointer::Touch;
    let open = state.custom.open;
    let locale = i18n::locale(ui.ctx());
    let label = if !touch && open {
        ui_text(TrKey::RouteReturnToRoutes, locale).to_owned()
    } else if touch && open {
        let summary = state
            .custom
            .active_summary(locale, i18n::data_locale(ui.ctx()));
        if summary.is_empty() {
            ui_text(TrKey::RouteCustomConditions, locale).to_owned()
        } else {
            ui_text(TrKey::RouteCustomWithSummary, locale).replace("{summary}", &summary)
        }
    } else {
        ui_text(TrKey::RouteCustomTransfer, locale).to_owned()
    };
    let tip = if !touch && open {
        ui_text(TrKey::RouteCustomExitTip, locale)
    } else if touch {
        ui_text(TrKey::RouteCustomSheetTip, locale)
    } else {
        ui_text(TrKey::RouteCustomHint, locale)
    };
    if action_chip_ui(ui, &label, open && touch)
        .on_hover_text(tip)
        .clicked()
    {
        if touch {
            state.custom.open = true;
            state.custom.sheet_open = true;
        } else {
            state.custom.open = !open;
            if state.custom.open {
                state.custom.form_open = true;
            }
        }
    }
    if touch
        && open
        && action_chip_ui(ui, ui_text(TrKey::RouteReturnToRoutes, locale), false).clicked()
    {
        state.custom.open = false;
        state.custom.sheet_open = false;
    }
}

/// 「出发晚于」那一行：时 / 分两格 + 查今天时的「现在」。
fn window_ui(ui: &mut Ui, state: &mut RouteState, indented: bool) {
    if indented {
        form_row_with_width(
            ui,
            i18n::tr(ui.ctx(), TrKey::RouteDepartAfterLabel),
            theme::route_label_width(i18n::locale(ui.ctx())),
            |ui| window_fields_ui(ui, state),
        );
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteDepartAfterLabel)).weak());
            window_fields_ui(ui, state);
        });
    }
}

fn window_fields_ui(ui: &mut Ui, state: &mut RouteState) {
    time_ui(ui, &mut state.after);
    if state.today {
        // 和日期行的「今天」同一手感：一键回到现在。
        if ui
            .add(egui::Button::new(meta(i18n::tr(ui.ctx(), TrKey::RouteNow))))
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteNowTip))
            .clicked()
        {
            state.after = next_minute(now_minute());
        }
    }
}

/// 「换乘等待」那一行（上限值带「小时」后缀）。
fn wait_ui(ui: &mut Ui, state: &mut RouteState, indented: bool) {
    if indented {
        form_row_with_width(
            ui,
            i18n::tr(ui.ctx(), TrKey::RouteTransferWaitLabel),
            theme::route_label_width(i18n::locale(ui.ctx())),
            |ui| wait_fields_ui(ui, state),
        );
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteTransferWaitLabel)).weak());
            wait_fields_ui(ui, state);
        });
    }
}

fn wait_fields_ui(ui: &mut Ui, state: &mut RouteState) {
    let locale = i18n::locale(ui.ctx());
    let suffix = format!(" {}", ui_text(TrKey::RouteHoursSuffix, locale));
    let mut hours = state.max_wait_hours;
    if ui
        .add(
            egui::DragValue::new(&mut hours)
                .range(1..=24)
                .speed(0.25)
                .suffix(suffix),
        )
        .on_hover_text(ui_text(TrKey::RouteWaitHoursTip, locale))
        .changed()
    {
        state.max_wait_hours = hours.clamp(1, 24);
        // 这是查询参数：调用方要重跑一次中转搜索，不能只当显示筛选。
        state.params_dirty = true;
    }
}

/// 「出发晚于」的摘要文案：窗口没开（查的不是今天）写「不限」，别让人以为筛着东西。
fn window_summary(after: i64, locale: Locale) -> String {
    if after <= 0 {
        ui_text(TrKey::RouteWindowNoLimit, locale).to_owned()
    } else {
        ui_text(TrKey::RouteWindowAfter, locale)
            .replace("{time}", &format!("{:02}:{:02}", after / 60, after % 60))
    }
}

/// 换乘等待上限的摘要文案。
fn wait_summary(hours: i64, locale: Locale) -> String {
    ui_text(TrKey::RouteWaitSummary, locale).replace("{hours}", &hours.to_string())
}

/// 排序 chips（出发 / 到达 / 历时，点当前键翻升降序）。
///
/// 与表格共用 `sort_chips`，所以两边手感一致；换的是路线自己的 `state.sort`，
/// 不动表格的 `od_sort`。触摸屏上由底栏调用。
pub(crate) fn sort_ui(ui: &mut Ui, state: &mut RouteState) {
    let tip = i18n::tr(ui.ctx(), TrKey::RouteFareSortTip);
    if sort_chips(
        ui,
        &mut state.sort,
        ROUTE_SORT_OPTIONS,
        &[(SortKey::Fare, tip)],
    ) {
        state.after_sort_change();
    }
}

/// 桌面左栏的排序行：把「排序」放进固定宽标签格，与日期 / 出发晚于等行对齐。
fn sort_ui_indented(ui: &mut Ui, state: &mut RouteState) {
    let tip = i18n::tr(ui.ctx(), TrKey::RouteFareSortTip);
    if sort_chips_labeled(
        ui,
        &mut state.sort,
        ROUTE_SORT_OPTIONS,
        &[(SortKey::Fare, tip)],
        Some(theme::route_label_width(i18n::locale(ui.ctx()))),
    ) {
        state.after_sort_change();
    }
}

/// 定制中转表单这一帧的变更：要不要重查候选、要不要重查方案。
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CustomChange {
    /// 条件有改动，需要重跑定制中转查询。
    pub changed: bool,
    /// 换乘站输入变了，需要刷新候选。
    pub station_changed: bool,
    /// 点了「清除条件」：恢复默认并退回自动路线。
    pub cleared: bool,
}

/// 换乘站候选：同城组名在前、车站名在后，按输入内容现查。
pub(crate) fn custom_suggestions(db: Option<&Db>, raw: &str, locale: Locale) -> Vec<String> {
    let Some(db) = db else {
        return Vec::new();
    };
    let query = raw.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut suggestions = Vec::new();
    if let Ok(cities) = db.city_suggestions_in(query, locale, 4) {
        suggestions.extend(cities);
    }
    if let Ok(stations) = db.station_suggestions_in(query, locale, 8) {
        for name in stations {
            if !suggestions.contains(&name) {
                suggestions.push(name);
            }
        }
    }
    suggestions
}

/// 定制条件区可用宽 ≥ 它时横排三列（桌面宽屏），把五个字段压到两行内。
const CUSTOM_FORM_THREE_COLS_MIN_WIDTH: f32 = 780.0;

/// 定制条件区可用宽 ≥ 它时横排两列；更窄（触摸竖屏）维持逐行表单。
const CUSTOM_FORM_TWO_COLS_MIN_WIDTH: f32 = 600.0;

/// 英文 / 日文界面下，条件区窄于它就把标签挪到控件上方（逐行堆叠）。
///
/// 非中文标签列 [`theme::CUSTOM_FORM_LABEL_WIDTH_INTL`] 已经占 112 点；在 347 / 420
/// 点触摸屏的弹窗内容宽只有 290–360 点，留给控件的宽度连发车窗的两对时分格与
/// 等级多选都放不下，会被挤到折行、再被滚动区裁掉。中文标签列只有 56 点，保持
/// 原来的左标签右控件布局不变。取 380：比 420 屏弹窗内容宽（约 360）再宽一档，
/// 避免弹窗高度判断与实际表单可用宽在边界上不一致。
const CUSTOM_FORM_STACK_MIN_WIDTH: f32 = 380.0;

/// 当前可用宽与界面语言下，定制表单是否改成「标签在控件上方」的逐行排法。
pub(crate) fn custom_form_stacked(width: f32, locale: Locale) -> bool {
    locale != Locale::ZhCn && width < CUSTOM_FORM_STACK_MIN_WIDTH
}

/// 定制表单「最低时限」的输入宽度：留够 `240 分` / `240 m` / `240 分` 加后缀和拖动热区。
const CUSTOM_WAIT_DRAG_WIDTH: f32 = 72.0;

/// 定制中转的条件区：桌面折叠时是一行摘要 chip，展开后是 5 行表单；
/// 触摸弹窗里（`in_sheet`）不画自己的抬头与折叠按钮，直接铺表单。
///
/// 不画「查询」按钮：条件改了就即时更新（与站站页输入即查同一手感），
/// 搜索本身在 `lltdb` 里剪枝，改条件不用等很久。宽屏时按可用宽把字段排成
/// 两 / 三列（见 [`CUSTOM_FORM_THREE_COLS_MIN_WIDTH`] / [`CUSTOM_FORM_TWO_COLS_MIN_WIDTH`]），
/// 不把右半边留成空白。
pub(crate) fn custom_form_ui(
    ui: &mut Ui,
    custom: &mut CustomState,
    db: Option<&Db>,
    max_wait_hours: i64,
    in_sheet: bool,
) -> CustomChange {
    let mut change = CustomChange::default();
    let locale = i18n::locale(ui.ctx());
    if !in_sheet {
        // 标题与入口按钮区分开：按钮是「定制中转 / 返回路线」，这里是条件区。
        egui::Sides::new().extend().show(
            ui,
            |ui| {
                ui.label(bold(i18n::tr(ui.ctx(), TrKey::RouteCustomConditions)));
            },
            |ui| {
                if custom.has_conditions()
                    && ui
                        .add(egui::Button::new(meta(i18n::tr(
                            ui.ctx(),
                            TrKey::RouteClearConditions,
                        ))))
                        .clicked()
                {
                    custom.reset_conditions();
                    change.cleared = true;
                    change.changed = true;
                }
                let label = if custom.form_open {
                    i18n::tr(ui.ctx(), TrKey::RouteCollapseConditions)
                } else {
                    i18n::tr(ui.ctx(), TrKey::RouteExpandConditions)
                };
                if ui.add(egui::Button::new(meta(label))).clicked() {
                    custom.form_open = !custom.form_open;
                }
            },
        );
        if !custom.form_open {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = theme::chip_height();
                ui.spacing_mut().button_padding = theme::chip_padding();
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                ui.horizontal_wrapped(|ui| {
                    for chip in custom_summary_chips(
                        custom,
                        crate::i18n::locale(ui.ctx()),
                        crate::i18n::data_locale(ui.ctx()),
                    ) {
                        if ui.add(egui::Button::new(meta(chip))).clicked() {
                            custom.form_open = true;
                        }
                    }
                });
            });
            return change;
        }
    }

    // 弹窗里行距放宽一点，五行控件之间不会贴在一起；桌面内嵌仍保持紧凑。
    ui.spacing_mut().item_spacing.y = if in_sheet {
        theme::GAP_S
    } else {
        theme::GAP_XS
    };
    let width = ui.available_width();
    let lbl_station = ui_text(TrKey::RouteTransferStationLabel, locale);
    let lbl_class = ui_text(TrKey::RouteConnectingClassLabel, locale);
    let lbl_train = ui_text(TrKey::RouteSpecifyTrainLabel, locale);
    let lbl_depart = ui_text(TrKey::RouteConnectingDepartLabel, locale);
    let lbl_wait = ui_text(TrKey::RouteMinWaitLabel, locale);
    let label_width = theme::custom_form_label_width(locale);
    let extra_label = label_width - theme::CUSTOM_FORM_LABEL_WIDTH;
    let stacked = custom_form_stacked(width, locale);
    if width >= CUSTOM_FORM_THREE_COLS_MIN_WIDTH + extra_label * 3.0 {
        // 宽屏：左列换乘站（含同城勾选与解析结果下一行），中列接续等级 + 车次，
        // 右列发车窗 + 最低时限。
        ui.columns(3, |columns| {
            form_row_with_width(&mut columns[0], lbl_station, label_width, |ui| {
                custom_station_fields_ui(ui, custom, db, &mut change);
            });
            form_row_with_width(&mut columns[1], lbl_class, label_width, |ui| {
                custom_class_fields_ui(ui, custom, &mut change);
            });
            form_row_with_width(&mut columns[1], lbl_train, label_width, |ui| {
                custom_train_fields_ui(ui, custom, &mut change);
            });
            form_row_with_width(&mut columns[2], lbl_depart, label_width, |ui| {
                custom_depart_fields_ui(ui, custom, &mut change);
            });
            form_row_with_width(&mut columns[2], lbl_wait, label_width, |ui| {
                custom_min_wait_fields_ui(ui, custom, &mut change, max_wait_hours);
            });
        });
    } else if width >= CUSTOM_FORM_TWO_COLS_MIN_WIDTH + extra_label * 2.0 {
        // 中等宽：左列换乘站 + 等级，右列发车窗 + 车次 + 最低时限。
        ui.columns(2, |columns| {
            form_row_with_width(&mut columns[0], lbl_station, label_width, |ui| {
                custom_station_fields_ui(ui, custom, db, &mut change);
            });
            form_row_with_width(&mut columns[0], lbl_class, label_width, |ui| {
                custom_class_fields_ui(ui, custom, &mut change);
            });
            form_row_with_width(&mut columns[1], lbl_depart, label_width, |ui| {
                custom_depart_fields_ui(ui, custom, &mut change);
            });
            form_row_with_width(&mut columns[1], lbl_train, label_width, |ui| {
                custom_train_fields_ui(ui, custom, &mut change);
            });
            form_row_with_width(&mut columns[1], lbl_wait, label_width, |ui| {
                custom_min_wait_fields_ui(ui, custom, &mut change, max_wait_hours);
            });
        });
    } else {
        // 窄屏 / 触摸竖屏：中文按标签列对齐；英 / 日标签太宽时改成标签在控件上方，
        // 把整行宽度留给时间窗与多选。
        custom_form_row(ui, lbl_station, label_width, stacked, |ui| {
            custom_station_fields_ui(ui, custom, db, &mut change);
        });
        custom_form_row(ui, lbl_class, label_width, stacked, |ui| {
            custom_class_fields_ui(ui, custom, &mut change);
        });
        custom_form_row(ui, lbl_depart, label_width, stacked, |ui| {
            custom_depart_fields_ui(ui, custom, &mut change);
        });
        custom_form_row(ui, lbl_train, label_width, stacked, |ui| {
            custom_train_fields_ui(ui, custom, &mut change);
        });
        custom_form_row(ui, lbl_wait, label_width, stacked, |ui| {
            custom_min_wait_fields_ui(ui, custom, &mut change, max_wait_hours);
        });
    }
    change
}

/// 定制表单的一行：宽屏 / 中文沿用固定标签列，国际语言窄屏把标签放在控件上方。
fn custom_form_row(ui: &mut Ui, label: &str, width: f32, stacked: bool, add: impl FnOnce(&mut Ui)) {
    if stacked {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme::GAP_XS;
            ui.add(egui::Label::new(meta(label).weak()).wrap());
            add(ui);
        });
    } else {
        form_row_with_width(ui, label, width, add);
    }
}

/// 换乘站输入 + 同城勾选 + 候选弹层；解析结果单独放下一行（窄屏也不会把输入挤掉）。
///
/// 输入框用 `Sides::shrink_left` 铺满「同城」勾选剩下的整行；触摸下勾选热区跟控件同高。
fn custom_station_fields_ui(
    ui: &mut Ui,
    custom: &mut CustomState,
    db: Option<&Db>,
    change: &mut CustomChange,
) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let picked = suggestion_keys(ui, "custom_station_candidates", &custom.suggestions);
        if let Some(station) = picked {
            custom.station = station;
            custom.resolved = None;
            custom.resolved_multi = false;
            custom.message = None;
            change.changed = true;
            change.station_changed = true;
        }
        let hint = i18n::tr(ui.ctx(), TrKey::RouteTransferStationHint);
        let same_city_label = i18n::tr(ui.ctx(), TrKey::RouteSameCity);
        let same_city_tip = i18n::tr(ui.ctx(), TrKey::RouteSameCityTip);
        let mut response = None;
        {
            let station_text = &mut custom.station;
            let same_city = &mut custom.same_city;
            egui::Sides::new()
                .height(ui.spacing().interact_size.y)
                .spacing(theme::GAP_S)
                .shrink_left()
                .show(
                    ui,
                    |ui| {
                        let width = ui.available_width().max(80.0);
                        response = Some(query_field(
                            ui,
                            "custom-station",
                            Some("custom_station_candidates"),
                            station_text,
                            hint,
                            width,
                        ));
                    },
                    |ui| {
                        if ui
                            .checkbox(same_city, meta(same_city_label))
                            .on_hover_text(same_city_tip)
                            .changed()
                        {
                            change.changed = true;
                        }
                    },
                );
        }
        let response = response.expect("station input always drawn");
        if response.changed() {
            custom.resolved = None;
            custom.resolved_multi = false;
            custom.message = None;
            custom.suggestions =
                custom_suggestions(db, &custom.station, i18n::data_locale(ui.ctx()));
            custom.suggestions_for = custom.station.clone();
            change.changed = true;
            change.station_changed = true;
        }
        if let Some(station) = candidates_popup(
            ui,
            &response,
            "custom_station_candidates",
            &custom.suggestions,
            None,
        ) {
            custom.station = station;
            custom.resolved = None;
            custom.resolved_multi = false;
            custom.message = None;
            change.changed = true;
            change.station_changed = true;
        }
        if let Some(resolved) = &custom.resolved {
            ui.add(egui::Label::new(meta(resolved).weak()).truncate());
        }
    });
}

fn custom_class_fields_ui(ui: &mut Ui, custom: &mut CustomState, change: &mut CustomChange) {
    let locale = crate::i18n::locale(ui.ctx());
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.spacing_mut().item_spacing.y = theme::GAP_XS;
        ui.horizontal_wrapped(|ui| {
            for class in TrainClass::ALL {
                let selected = custom.classes.contains(&class);
                let label = class.label(locale);
                let tip = match class {
                    TrainClass::HighSpeed => i18n::tr(ui.ctx(), TrKey::RouteClassHighSpeedTip),
                    TrainClass::Regular => i18n::tr(ui.ctx(), TrKey::RouteClassRegularTip),
                    TrainClass::Suburban => i18n::tr(ui.ctx(), TrKey::RouteClassSuburbanTip),
                };
                if chip_button_ui(ui, selected, meta(label), theme::chip_min_width())
                    .on_hover_text(tip)
                    .clicked()
                {
                    if selected {
                        custom.classes.retain(|item| *item != class);
                    } else {
                        custom.classes.push(class);
                    }
                    change.changed = true;
                }
            }
            // 「不限」也做成可点 chip：选中过等级后点它清空，且那一行不会忽然少一项。
            let any_label = i18n::tr(ui.ctx(), TrKey::RouteAnyClass);
            if chip_button_ui(
                ui,
                custom.classes.is_empty(),
                meta(any_label),
                theme::chip_min_width(),
            )
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteAnyClassTip))
            .clicked()
                && !custom.classes.is_empty()
            {
                custom.classes.clear();
                change.changed = true;
            }
        });
    });
}

/// 两个钟点并排时每个小时 / 分钟格用标准宽还是 [`theme::CLOCK_DRAG_WIDTH`]。
fn clock_pair_drag_width(ui: &Ui, locale: Locale, available: f32) -> f32 {
    let wide = ui.spacing().interact_size.x;
    let colon = meta_text_width(ui, ":");
    let to_width = meta_text_width(ui, ui_text(TrKey::RouteTo, locale));
    let needed = 2.0 * (wide * 2.0 + colon + theme::GAP_XS) + to_width + theme::GAP_XS * 2.0 + 2.0;
    if available >= needed {
        wide
    } else {
        theme::CLOCK_DRAG_WIDTH
    }
}

fn custom_depart_fields_ui(ui: &mut Ui, custom: &mut CustomState, change: &mut CustomChange) {
    let locale = i18n::locale(ui.ctx());
    let drag_width = clock_pair_drag_width(ui, locale, ui.available_width());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        change.changed |= clock_drag_ui(ui, &mut custom.depart_from, drag_width);
        ui.label(meta(ui_text(TrKey::RouteTo, locale)).weak())
            .on_hover_text(ui_text(TrKey::RouteToTip, locale));
        change.changed |= clock_drag_ui(ui, &mut custom.depart_to, drag_width);
        if custom.depart_from > custom.depart_to {
            ui.label(meta(ui_text(TrKey::RouteCrossMidnight, locale)).weak());
        }
    });
}

/// 指定车次输入 + 清除按钮：输入框铺满剩余宽度，清除按钮贴右。
fn custom_train_fields_ui(ui: &mut Ui, custom: &mut CustomState, change: &mut CustomChange) {
    let hint = i18n::tr(ui.ctx(), TrKey::RouteTrainHint);
    let clear_label = i18n::tr(ui.ctx(), TrKey::RouteClear);
    let show_clear = !custom.train.trim().is_empty();
    let mut response = None;
    let mut clear_clicked = false;
    {
        let train = &mut custom.train;
        egui::Sides::new()
            .height(ui.spacing().interact_size.y)
            .spacing(theme::GAP_S)
            .shrink_left()
            .show(
                ui,
                |ui| {
                    let width = ui.available_width().max(80.0);
                    response = Some(query_field(ui, "custom-train", None, train, hint, width));
                },
                |ui| {
                    if show_clear {
                        clear_clicked = action_chip_ui(ui, clear_label, false).clicked();
                    }
                },
            );
    }
    let response = response.expect("train input always drawn");
    if response.changed() {
        change.changed = true;
    }
    if clear_clicked {
        custom.train.clear();
        change.changed = true;
    }
}

fn custom_min_wait_fields_ui(
    ui: &mut Ui,
    custom: &mut CustomState,
    change: &mut CustomChange,
    max_wait_hours: i64,
) {
    let locale = i18n::locale(ui.ctx());
    let suffix = format!(" {}", ui_text(TrKey::RouteMinutesSuffix, locale));
    let height = ui.spacing().interact_size.y;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        if ui
            .add(
                egui::DragValue::new(&mut custom.min_wait_min)
                    .range(0..=240)
                    .speed(1.0)
                    .min_size(egui::vec2(CUSTOM_WAIT_DRAG_WIDTH, height))
                    .suffix(suffix),
            )
            .on_hover_text(ui_text(TrKey::RouteAllTransfersTip, locale))
            .changed()
        {
            change.changed = true;
        }
        ui.label(
            meta(
                ui_text(TrKey::RouteWaitLimit, locale)
                    .replace("{hours}", &max_wait_hours.to_string()),
            )
            .weak(),
        )
        .on_hover_text(ui_text(TrKey::RouteWaitLimitTip, locale));
    });
}

/// 折叠态的定制条件摘要：每一颗 chip 点下去都展开表单。
fn custom_summary_chips(custom: &CustomState, locale: Locale, data_locale: Locale) -> Vec<String> {
    let mut chips = Vec::new();
    let station = llt_i18n::data::place(data_locale, custom.station.trim());
    if station.is_empty() {
        chips.push(ui_text(TrKey::RouteTransferAny, locale).to_owned());
    } else if custom.resolved_multi && custom.same_city {
        chips
            .push(ui_text(TrKey::RouteTransferMultiSameCity, locale).replace("{station}", station));
    } else if custom.resolved_multi {
        chips.push(
            ui_text(TrKey::RouteTransferMultiSameStation, locale).replace("{station}", station),
        );
    } else {
        chips.push(ui_text(TrKey::RouteTransferAt, locale).replace("{station}", station));
    }
    if !custom.classes.is_empty() {
        let labels = custom
            .classes
            .iter()
            .map(|class| class.label(locale))
            .collect::<Vec<_>>()
            .join("/");
        chips.push(ui_text(TrKey::RouteConnectionsLabel, locale).replace("{labels}", &labels));
    }
    if custom.depart_from > 0 || custom.depart_to < 24 * 60 - 1 {
        chips.push(
            ui_text(TrKey::RouteConnectionsWindow, locale)
                .replace(
                    "{from}",
                    &format!(
                        "{:02}:{:02}",
                        custom.depart_from / 60,
                        custom.depart_from % 60
                    ),
                )
                .replace(
                    "{to}",
                    &format!("{:02}:{:02}", custom.depart_to / 60, custom.depart_to % 60),
                ),
        );
    }
    if !custom.train.trim().is_empty() {
        chips.push(ui_text(TrKey::RouteTrainLabel, locale).replace("{train}", custom.train.trim()));
    }
    chips.push(
        ui_text(TrKey::RouteMinWaitChip, locale)
            .replace("{minutes}", &custom.min_wait_min.to_string()),
    );
    if chips.is_empty() {
        chips.push(ui_text(TrKey::RouteConditionsAny, locale).to_owned());
    }
    chips
}

/// 一节钟点（小时 / 分钟两个 `DragValue` + 居中的冒号）：返回有没有改动。
///
/// 时 / 分格固定宽度，整节作为一个不拆开的块交给外层 `horizontal_wrapped`，
/// 窄屏放不下时整节换行，不会把冒号和分钟格拆散。
fn clock_drag_ui(ui: &mut Ui, minutes: &mut i64, drag_width: f32) -> bool {
    let height = ui.spacing().interact_size.y;
    let colon_width = meta_text_width(ui, ":").max(4.0);
    let group_width = drag_width * 2.0 + colon_width + theme::GAP_XS;
    let (mut hour, mut minute) = (*minutes / 60, *minutes % 60);
    let changed = ui
        .allocate_ui_with_layout(
            egui::vec2(group_width, height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_XS * 0.5;
                let mut changed = false;
                let hour_value = egui::DragValue::new(&mut hour)
                    .range(0..=23)
                    .speed(0.25)
                    .min_size(egui::vec2(drag_width, height))
                    .custom_formatter(|value, _| format!("{:02}", value as i64));
                changed |= ui
                    .add(hour_value)
                    .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteConnectingHourTip))
                    .changed();
                ui.allocate_ui_with_layout(
                    egui::vec2(colon_width, height),
                    Layout::centered_and_justified(egui::Direction::LeftToRight),
                    |ui| {
                        ui.label(meta(":").weak());
                    },
                );
                let minute_value = egui::DragValue::new(&mut minute)
                    .range(0..=59)
                    .speed(0.5)
                    .min_size(egui::vec2(drag_width, height))
                    .custom_formatter(|value, _| format!("{:02}", value as i64));
                changed |= ui
                    .add(minute_value)
                    .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteConnectingMinuteTip))
                    .changed();
                changed
            },
        )
        .inner;
    if changed {
        *minutes = (hour.clamp(0, 23) * 60 + minute.clamp(0, 59)).clamp(0, 24 * 60 - 1);
    }
    changed
}

/// 一条路线：抬头「出发 → 到达 + 总历时」，下面按段画。
fn card_ui(
    ui: &mut Ui,
    route: &Route,
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) {
    let (Some(first), Some(last)) = (route.legs.first(), route.legs.last()) else {
        return;
    };
    let total = route.total_min();
    // 跨天是行程的第一性问题，标在到达时间后面、与时间同格式（`17:16 (+1)`）。
    let base = first.depart_min;
    let arrival = format!(
        "{} → {}",
        first.depart,
        timed_text(&last.arrive, route.arrive_min(), base)
    );
    ui.horizontal_wrapped(|ui| {
        ui.label(bold(arrival));
        ui.label(meta(llt_i18n::ui::duration(i18n::locale(ui.ctx()), total)).weak());
        fare_total_ui(ui, route, online);
        if !route.running() {
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteNotRunningToday)).weak());
        }
    });
    ui.add_space(theme::GAP_XS);
    let card = route.card_key();
    for leg in &route.legs {
        if let Some(wait) = leg.wait_min {
            ui.add_space(theme::GAP_XS);
            ui.label(
                meta(
                    i18n::tr(ui.ctx(), TrKey::RouteTransferWaitDuration).replace(
                        "{duration}",
                        &llt_i18n::ui::duration(i18n::locale(ui.ctx()), wait),
                    ),
                )
                .weak(),
            );
            ui.add_space(theme::GAP_XS);
        }
        station_ui(ui, &leg.from_station, &leg.depart, leg.depart_min, base);
        leg_ui(ui, leg, card, state, db, online, action);
        station_ui(ui, &leg.to_station, &leg.arrive, leg.arrive_min, base);
    }
}

/// 跨天标记：这个时刻比 `base` 晚几天；当天返回 `None`。
///
/// `base` 传**本卡首段的发车分钟**（就是查询日的钟点），标出来的是「比第一趟车
/// 出发那天晚几天」。不能拿绝对分钟直接除：卡片里有好几段上车，除出来的是
/// 「相对查询日第几天」，跟表格那边「相对本行上车日」的 `+N` 对不上。
///
/// 非基准日才标，所以一条路线里 `(+1)` 与 `(+2)` 读起来是同一个基准，跨段可比。
/// 表格列窄，只写弱化的 `+N`（`app::time_cell`），口径是同一个。
fn day_offset(minute: i64, base: i64) -> Option<i64> {
    let days = minute.div_euclid(24 * 60) - base.div_euclid(24 * 60);
    (days > 0).then_some(days)
}

/// 时刻 + 跨天标记（`17:16 (+1)`）；`base` 口径同 [`day_offset`]。
fn timed_text(time: &str, minute: i64, base: i64) -> String {
    match day_offset(minute, base) {
        Some(days) => format!("{time} (+{days})"),
        None => time.to_owned(),
    }
}

/// 一段的在线数据。
///
/// 除了票价与余票摘要，还带「行在不在 / 是旧是新鲜 / 站对是否还在查」，
/// 折叠态划线判断与展开后的票务明细共用这一份口径，状态不会两处对不上。
#[derive(Clone, Default)]
struct LegOnline {
    /// 最低价（角），有票席别里最便宜的。
    price: Option<i64>,
    /// 余票徽标文案（`二等 有`）；没数据时 `None`。
    badge: Option<String>,
    /// 这一段用的是盘上的旧价时，上次查到的时间（unix 秒）。
    stale_at: Option<i64>,
    /// 这一轮 12306 的板子里有这趟车（可能缺价或缺余票）。
    has_row: bool,
    /// 这一段站对还在等 12306 回话。
    pending: bool,
    /// 这一轮这个站对已经拿回过一板（有板却没这趟车 = 未返回）。
    returned: bool,
}

/// 一段的在线数据：价、余票徽标、以及「是不是盘上的旧价 / 还在查」。
///
/// 余票文案与结果表「余票」列同一套口径（`leg_ticket_summary` + `ticket_badge`），
/// 多段不在这里合并——每段各自显示，缺哪段一眼看得出来。
fn leg_online(view: Option<OnlineView<'_>>, leg: &Leg, locale: Locale) -> LegOnline {
    let Some(view) = view else {
        return LegOnline::default();
    };
    let date = leg_date(view.date, leg);
    let row = view
        .queries
        .leg_row(date, &leg.from_station, &leg.to_station, &leg.train);
    let summary = leg_ticket_summary(row, &leg.train, leg.seat_mask);
    LegOnline {
        price: row.and_then(|row| online_lowest_price(row, &leg.train, leg.seat_mask)),
        badge: ticket_badge(&summary, locale),
        stale_at: view
            .queries
            .stale_at(date, &leg.from_station, &leg.to_station),
        has_row: row.is_some(),
        pending: view
            .queries
            .pending(date, &leg.from_station, &leg.to_station),
        returned: view
            .queries
            .rows_for(date, &leg.from_station, &leg.to_station)
            .is_some(),
    }
}

impl LegOnline {
    /// 12306 已经回过一板、里面却没有这趟车：折叠态把价格划线（类似 `<s>`），
    /// 不再挂「12306 未返回」小字；还在查的时候不划线，免得一开查询先闪一下。
    fn price_struck(&self, online_on: bool) -> bool {
        online_on && !self.has_row && self.returned && !self.pending
    }
}

/// 一段在折叠态显示的票价文案：在线价优先，缺了退回本地参考价（与原来一致）。
///
/// 不拼 `(估)` / `(旧)` / 状态后缀：未返回用划线表达，其余交给展开明细和抬头合计。
fn leg_fare_text(leg: &Leg, step: &LegOnline, online_on: bool) -> String {
    let online_price = if online_on { step.price } else { None };
    match online_price.or(leg.fare) {
        Some(value) => format!("￥{}", yuan(value)),
        None => "—".to_owned(),
    }
}

/// 折叠态的小字票价：灰字、等宽、与历时同字号，和原来一样紧跟在历时后面。
///
/// 不是按钮；展开由旁边的「展开」按钮负责（点开自动查这一段）。
fn leg_fare_ui(ui: &mut Ui, leg: &Leg, step: &LegOnline, online_on: bool) {
    let struck = step.price_struck(online_on);
    let text = RichText::new(leg_fare_text(leg, step, online_on))
        .monospace()
        .size(theme::FONT_META)
        .weak();
    let text = if struck { text.strikethrough() } else { text };
    let tip = if struck {
        i18n::tr(ui.ctx(), TrKey::RouteFareStruckLegTip)
    } else if online_on && step.price.is_some() {
        i18n::tr(ui.ctx(), TrKey::RouteFareOnlineLegTip)
    } else {
        i18n::tr(ui.ctx(), TrKey::RouteFareLegTip)
    };
    ui.label(text).on_hover_text(tip);
}

/// 折叠态的余票摘要（有票 / 无票）：按原来的弱化小字显示，没有就不画。
fn leg_badge_ui(ui: &mut Ui, step: &LegOnline) {
    if let Some(text) = &step.badge {
        ui.label(meta(text).weak());
    }
}

/// 票价：`￥123.5`；没有价就 `—`（和结果表的票价列一个写法）。
///
/// 等宽、与历时同字号同权重：数字对得齐，又不抢时刻。合计抬头用它。
fn fare_ui(ui: &mut Ui, fare: Option<i64>, tip: &str) {
    let text = match fare {
        Some(value) => format!("￥{}", yuan(value)),
        None => "—".to_owned(),
    };
    let text = RichText::new(text)
        .monospace()
        .size(theme::FONT_META)
        .weak();
    ui.label(text).on_hover_text(tip);
}

/// 整条路线的合计票价与 `(估)` / `(旧)` 标记（卡片抬头与树右栏的接续共用口径）。
fn fare_total_ui(ui: &mut Ui, route: &Route, online: Option<OnlineView<'_>>) {
    // 开关打开就用 12306 实时价（缺哪段就退回那段的本地参考价），合计始终等于
    // 下面各段显示的数之和——用户能对着加。
    let mixed = online.is_some_and(|view| !route.priced_all_online(view));
    // 盘上缓存顶着的那几张卡：价是真的，但是上次查的（`(旧)`）。
    let stale = match (online, mixed) {
        (Some(view), false) => route.stale_at(view),
        _ => None,
    };
    fare_ui(
        ui,
        route.fare_total_of(online),
        match (online.is_some(), mixed, stale) {
            (_, true, _) => i18n::tr(ui.ctx(), TrKey::RouteFareMixedTip),
            (true, false, Some(_)) => i18n::tr(ui.ctx(), TrKey::RouteFareStaleTotalTip),
            (true, false, None) => i18n::tr(ui.ctx(), TrKey::RouteFareOnlineTotalTip),
            (false, false, _) => i18n::tr(ui.ctx(), TrKey::RouteFareTotalTip),
        },
    );
    // 混了本地参考价就标一个 (估)：按票价排时它归到未查全档，不拿它和旁边的
    // 完整实价直接比大小；不标出来，用户会以为两把尺子一样。
    if mixed {
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteFareMixedMark)).weak())
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::RouteFareMixedTip));
    }
    // 旧价同理：数是 12306 的真价，但不是今天查的，别当成刚查过的。
    if let Some(at) = stale {
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteFareStaleMark)).weak())
            .on_hover_text(
                i18n::tr(ui.ctx(), TrKey::RouteStalePrice)
                    .replace("{time}", &fares::stale_label(at)),
            );
    }
}

/// 上车站 / 下车站那一行：站名（粗体）+ 时刻（等宽）+ 跨天的 `(+N)`。
///
/// `minute` 是查询日 00:00 起的分钟，`base` 是本卡首段的发车分钟；时间与标记
/// 拼在同一个等宽 label 里，窄窗换行时不会与时刻拆开。
fn station_ui(ui: &mut Ui, station: &str, time: &str, minute: i64, base: i64) {
    let clock = timed_text(time, minute, base);
    let shown = llt_i18n::data::place(i18n::data_locale(ui.ctx()), station);
    ui.horizontal_wrapped(|ui| {
        ui.label(bold(shown));
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.label(theme::mono(clock));
    });
}

/// 车次号链接：点开就是这一趟车的详情（和结果表点行同一个落点）。
fn leg_train_link(ui: &mut Ui, leg: &Leg, action: &mut RouteAction) {
    // `link_cell` 借「下一个自动 id」放宽命中区，得单独起一层 `ui` 用它——
    // 否则它会跟紧跟着的「段历时」抢同一个 id。
    ui.scope(|ui| {
        if link_cell(
            ui,
            bold(&leg.train),
            i18n::tr(ui.ctx(), TrKey::RouteOpenTrainDetail).replace("{train}", &leg.train),
        ) {
            action.open_train = Some(leg.train_index);
        }
    });
}

/// 「展开 / 收起」：只管当前这一段的票务明细与经停站，展开时把卡排进在线查询。
fn expand_button(ui: &mut Ui, open: bool) -> bool {
    let text = if open {
        i18n::tr(ui.ctx(), TrKey::RouteCollapse)
    } else {
        i18n::tr(ui.ctx(), TrKey::RouteExpand)
    };
    ui.add(egui::Button::new(meta(text))).clicked()
}

/// 段内那一块：左侧一条竖线 + 车次 + 段历时 + 灰字票价/余票 + 「展开」。
///
/// 手机上也一行：车次、历时、灰字票价/余票、「展开」都在一条 `horizontal_wrapped` 里
/// （窄屏 `item_spacing.x` 收紧到 `GAP_XS`），不再拆两行占竖向空间。只有极窄（可用宽
/// < 285 点，如 320 点屏）才退回上一版的两行：第一行车次/历时/展开，第二行票价/余票，
/// 免得只有「展开」单独掉到下一行。
/// HTML 里是 `border-left: 5px solid gray` 加内边距；egui 的 `Frame` 只画整圈边框，
/// 所以底色用 `faint_bg_color`，竖线画完内容后按矩形补一条。
fn leg_ui(
    ui: &mut Ui,
    leg: &Leg,
    card: Option<CardKey>,
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) {
    let key = leg.key();
    let open = state.expanded.contains(&key);
    let rail = theme::GAP_XS;
    let frame = egui::Frame::new()
        .inner_margin(MarginF32::symmetric(rail + theme::GAP_M, theme::GAP_S))
        .fill(ui.visuals().faint_bg_color);
    let built = frame.show(ui, |ui| {
        // 块要铺满整行：竖线跟着这一块到底，几条路线叠起来才对得齐。
        ui.set_min_width(ui.available_width());
        let step = leg_online(online, leg, crate::i18n::locale(ui.ctx()));
        let online_on = online.is_some();
        let width = ui.available_width();
        let cramped = width < 285.0;
        let compact = width < 400.0;
        let mut expand_clicked = false;
        if cramped {
            egui::Sides::new().extend().show(
                ui,
                |ui| {
                    leg_train_link(ui, leg, action);
                    ui.label(
                        meta(llt_i18n::ui::duration(
                            i18n::locale(ui.ctx()),
                            leg.duration_min,
                        ))
                        .weak(),
                    );
                },
                |ui| {
                    expand_clicked = expand_button(ui, open);
                },
            );
            ui.add_space(theme::GAP_XS);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                leg_fare_ui(ui, leg, &step, online_on);
                leg_badge_ui(ui, &step);
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x =
                    if compact { theme::GAP_XS } else { theme::GAP_S };
                leg_train_link(ui, leg, action);
                ui.label(
                    meta(llt_i18n::ui::duration(
                        i18n::locale(ui.ctx()),
                        leg.duration_min,
                    ))
                    .weak(),
                );
                leg_fare_ui(ui, leg, &step, online_on);
                leg_badge_ui(ui, &step);
                // 按钮紧跟车次信息，不靠右边：一行的重点就是「这趟车、多久、能不能看停站」。
                expand_clicked = expand_button(ui, open);
            });
        }
        if expand_clicked {
            if open {
                state.expanded.remove(&key);
            } else {
                state.expanded.insert(key.clone());
                // 展开就代表想看这段的票务明细：把这张卡排进在线查询队列，
                // 不再靠一颗独立的「查余票」按钮。
                if let Some(card) = card {
                    state.online_wanted.insert(card);
                }
            }
        }
        if open {
            leg_detail_ui(ui, leg, state, db, online, action);
            stops_ui(ui, leg, state, db);
        }
    });
    let rect = built.response.rect;
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.left_top(), egui::vec2(rail, rect.height())),
        0.0,
        ui.visuals().weak_text_color(),
    );
}

/// 展开后的票务明细：在经停站站名上方列出各席别票价与余票。
fn leg_detail_ui(
    ui: &mut Ui,
    leg: &Leg,
    state: &mut RouteState,
    db: Option<&Db>,
    online: Option<OnlineView<'_>>,
    action: &mut RouteAction,
) {
    ui.add_space(theme::GAP_S);
    match online {
        Some(view) => online_detail_ui(ui, leg, view, action),
        None => local_detail_ui(ui, leg, state, db),
    }
}

/// 在线明细：有数据就按席别列 `席别 ￥价 余票`；没数据写清是查询中 / 失败可重试 / 未返回。
fn online_detail_ui(ui: &mut Ui, leg: &Leg, view: OnlineView<'_>, action: &mut RouteAction) {
    let date = leg_date(view.date, leg);
    let row = view
        .queries
        .leg_row(date, &leg.from_station, &leg.to_station, &leg.train);
    let stale_at = view
        .queries
        .stale_at(date, &leg.from_station, &leg.to_station);
    let pending = view
        .queries
        .pending(date, &leg.from_station, &leg.to_station);
    let returned = view
        .queries
        .rows_for(date, &leg.from_station, &leg.to_station)
        .is_some();
    if let Some(row) = row {
        let details = online_seat_details(
            row,
            &leg.train,
            leg.seat_mask,
            crate::i18n::locale(ui.ctx()),
        );
        if details.is_empty() {
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteNoSeatFareTip)).weak());
            return;
        }
        seat_details_ui(ui, &details);
        if let Some(at) = stale_at {
            ui.add_space(theme::GAP_XS);
            let key = if pending {
                TrKey::RouteStaleUncachedTicket
            } else {
                TrKey::RouteStaleNoTicket
            };
            let note = i18n::tr(ui.ctx(), key).replace("{time}", &fares::stale_label(at));
            ui.label(meta(note).weak());
        }
        return;
    }
    let loading = i18n::tr(ui.ctx(), TrKey::RouteLoadingFaresTip);
    if pending {
        detail_loading_ui(ui, loading);
    } else if returned {
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteNoFaresTip)).weak());
    } else if view.queries.has_error() {
        ui.horizontal_wrapped(|ui| {
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteQueryFailedTip)).weak());
            if ui
                .add(egui::Button::new(meta(i18n::tr(
                    ui.ctx(),
                    TrKey::RouteRetry,
                ))))
                .clicked()
            {
                action.retry_online = true;
            }
        });
    } else {
        // 刚展开、刚排进队列：下一帧 pending 就会为真，这里先按查询中画。
        detail_loading_ui(ui, loading);
    }
}

/// 查询中的一行：小转圈 + 说明。
fn detail_loading_ui(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(theme::FONT_META));
        ui.label(meta(text).weak());
    });
}

/// 本地明细：离线时列出本地票价表的各席别参考价，并说明不是实时价。
fn local_detail_ui(ui: &mut Ui, leg: &Leg, state: &mut RouteState, db: Option<&Db>) {
    let key = leg.key();
    if !state.local_fares.contains_key(&key)
        && let Some(db) = db
    {
        let fare = db
            .fare(FareQuery {
                train_index: leg.train_index,
                from_station: leg.from_index,
                to_station: leg.to_index,
            })
            .ok()
            .flatten();
        state.local_fares.insert(key.clone(), fare);
    }
    let details = state
        .local_fares
        .get(&key)
        .and_then(|fare| fare.as_ref())
        .map(|fare| {
            local_seat_details(
                fare,
                &leg.train,
                leg.seat_mask,
                crate::i18n::locale(ui.ctx()),
            )
        })
        .unwrap_or_default();
    if details.is_empty() {
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteNoLocalFareTip)).weak());
        return;
    }
    seat_details_ui(ui, &details);
    ui.add_space(theme::GAP_XS);
    let note = if state
        .local_fares
        .get(&key)
        .and_then(Option::as_ref)
        .is_some_and(Fare::is_official)
    {
        i18n::tr(ui.ctx(), TrKey::RouteOfficialFareNote)
    } else {
        i18n::tr(ui.ctx(), TrKey::RouteLocalEstimateNote)
    };
    ui.label(meta(note).weak());
}

/// 把各席别画成竖排小表：每席一行 `席名  ￥价  余票`，行内放不下就自动折行。
///
/// 不用横向 chip 组：手机窄到 320 点时一颗颗 chip 会抵着灰块边缘甚至横向撑出，
/// 连带下面经停站一块溢出。一行一个席别、各自 `horizontal_wrapped` 就不会撑宽卡片。
fn seat_details_ui(ui: &mut Ui, details: &[SeatDetail]) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = theme::GAP_XS;
        for detail in details {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                ui.add(
                    egui::Label::new(RichText::new(&detail.label).size(theme::FONT_BODY))
                        .wrap_mode(egui::TextWrapMode::Extend),
                );
                let price = match &detail.price {
                    Some(price) => theme::mono(price),
                    None => theme::mono("—").weak(),
                };
                ui.add(egui::Label::new(price).wrap_mode(egui::TextWrapMode::Extend));
                if let Some(ticket) = &detail.ticket {
                    let sold_out = ui_text(TrKey::FareTicketSoldOut, i18n::locale(ui.ctx()));
                    let weak = ticket == sold_out || ticket == "—";
                    let text = meta(ticket);
                    ui.add(
                        egui::Label::new(if weak { text.weak() } else { text })
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            });
        }
    });
}

/// 展开后的经停站：这一段上车站与下车站之间的那几站，只列站名。
///
/// 点开才查库（`Db::train_detail`），查到的停站缓存在 [`RouteState`] 里，
/// 展开期间每帧只是照着画，不再碰数据库。
fn stops_ui(ui: &mut Ui, leg: &Leg, state: &mut RouteState, db: Option<&Db>) {
    let key = leg.key();
    if !state.stop_cache.contains_key(&key) {
        // 查不到也记一条空表，免得每帧重试同一个查不到的车次。
        let stops = db.map(|db| leg_stops(db, leg)).unwrap_or_default();
        state.stop_cache.insert(key.clone(), stops);
    }
    let Some(stops) = state.stop_cache.get(&key) else {
        return;
    };
    ui.add_space(theme::GAP_XS);
    if stops.is_empty() {
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteNoIntermediateStops)).weak());
        return;
    }
    // 经停 + 站名：到发时刻这一段自己的上下车行里已经写了，这里回答的是「中间还停哪几站」。
    // 一行铺开、放不下自动换行，比一格一格的表格省纵向空间，也不会因为多出两列时刻
    // 让人误以为这是一张数据表。站名用 [`theme::FONT_BODY`]，前面一颗弱化的「经停」
    // 把票务明细和站名分开。
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.label(meta(i18n::tr(ui.ctx(), TrKey::RouteIntermediateStops)).weak());
        for (index, stop) in stops.iter().enumerate() {
            if index > 0 {
                ui.label(
                    RichText::new("·")
                        .size(theme::FONT_BODY)
                        .color(theme::meta_color(ui)),
                );
            }
            // 站名不许内部折行：`horizontal_wrapped` 判放不下时才会把整站挪到下一行，
            // 否则末一个站会被拆成「昆山 / 南」两半（egui 的换行能在汉字中间断）。
            let station = llt_i18n::data::place(i18n::data_locale(ui.ctx()), &stop.station);
            ui.add(
                egui::Label::new(RichText::new(station).size(theme::FONT_BODY))
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        }
    });
}

/// 从库里取这一段之间的经停站。
fn leg_stops(db: &Db, leg: &Leg) -> Vec<Stop> {
    match db.train_detail(leg.train_index) {
        Ok(detail) => between(&detail.stops, leg),
        // 车次被删了 / 库读失败：这一段就没有经停站可画，不弹错。
        Err(_) => Vec::new(),
    }
}

/// 停站表里上车站与下车站之间的那几站。
///
/// 两头不算：它们已经画在块的上下两行了。站序找不到（数据对不上）时给空表。
fn between(stops: &[Stop], leg: &Leg) -> Vec<Stop> {
    let from = stops
        .iter()
        .position(|stop| stop.station_index == leg.from_index);
    let to = stops
        .iter()
        .rposition(|stop| stop.station_index == leg.to_index);
    match (from, to) {
        (Some(from), Some(to)) if from < to => stops[from + 1..to].to_vec(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_ui::ui_harness;
    use egui_kittest::kittest::Queryable;
    use jiff::civil::Date;
    use lltdb::transfer::TransferPoint;

    fn leg(train_index: i64, from_index: i64, to_index: i64, depart: &str, arrive: &str) -> Leg {
        Leg {
            train_index,
            train: format!("G{train_index}"),
            from_station: format!("站{from_index}"),
            from_index,
            to_station: format!("站{to_index}"),
            to_index,
            depart: depart.to_owned(),
            arrive: arrive.to_owned(),
            depart_min: clock_min(depart),
            arrive_min: clock_min(arrive),
            duration_min: 90,
            running: true,
            wait_min: None,
            seat_mask: 48,
            fare: None,
        }
    }

    /// `06:35` → 395（测试里手写钟点用）。
    fn clock_min(text: &str) -> i64 {
        let (hour, minute) = text.split_once(':').expect("测试时刻写 HH:MM");
        hour.parse::<i64>().expect("小时") * 60 + minute.parse::<i64>().expect("分钟")
    }

    /// `395` → `06:35`（造多段用例时用）。
    fn hhmm(minutes: i64) -> String {
        format!("{:02}:{:02}", minutes.div_euclid(60) % 24, minutes % 60)
    }

    /// 按绝对分钟造一段（筛选只看发车 / 到达，段内时刻按分钟给）。
    fn timed_leg(train: i64, from: i64, to: i64, depart: i64, arrive: i64) -> Leg {
        Leg {
            train_index: train,
            train: format!("G{train}"),
            from_station: format!("站{from}"),
            from_index: from,
            to_station: format!("站{to}"),
            to_index: to,
            depart: hhmm(depart),
            arrive: hhmm(arrive),
            depart_min: depart,
            arrive_min: arrive,
            duration_min: arrive - depart,
            running: true,
            wait_min: None,
            seat_mask: 48,
            fare: None,
        }
    }

    /// 造一条 `legs` 段、发车 `depart`、到达 `arrive` 的路线（中途站在 9000 号，互不影响）。
    fn timed_route(from: i64, to: i64, depart: i64, arrive: i64, legs: usize) -> Route {
        let legs = legs.max(1);
        let span = arrive - depart;
        let mut built = Vec::with_capacity(legs);
        for index in 0..legs {
            let leg_from = if index == 0 { from } else { 9000 };
            let leg_to = if index + 1 == legs { to } else { 9000 };
            let start = depart + span * index as i64 / legs as i64;
            let end = depart + span * (index as i64 + 1) / legs as i64;
            built.push(timed_leg(index as i64 + 1, leg_from, leg_to, start, end));
        }
        Route { legs: built }
    }

    /// 一条直达路线（一段）：出发钟点 + 历时，到达钟点现算。
    fn direct(depart: &str, duration_min: i64) -> Route {
        let depart_min = clock_min(depart);
        Route {
            legs: vec![Leg {
                train_index: 1,
                train: "G1".to_owned(),
                from_station: "甲".to_owned(),
                from_index: 10,
                to_station: "乙".to_owned(),
                to_index: 20,
                depart: depart.to_owned(),
                arrive: String::new(),
                depart_min,
                arrive_min: depart_min + duration_min,
                duration_min,
                running: true,
                wait_min: None,
                seat_mask: 48,
                fare: None,
            }],
        }
    }

    fn state(after: &str) -> RouteState {
        RouteState {
            after: clock_min(after),
            ..RouteState::default()
        }
    }

    fn stop(index: i64, station: &str, arrive: &str, depart: &str) -> Stop {
        Stop {
            seq: index,
            station: station.to_owned(),
            station_index: index,
            display_train: String::new(),
            platform: String::new(),
            is_turn: false,
            arrive: arrive.to_owned(),
            depart: depart.to_owned(),
            dwell_min: 0,
            km: 0,
            day: 1,
            arrive_min: 0,
            depart_min: 0,
        }
    }

    /// 测试用的方案段：`lltdb` 那边的 `TransferLeg` 字段很多，这里只填用得到的。
    fn plan_leg(
        train_index: i64,
        from_index: i64,
        to_index: i64,
        depart: &str,
        arrive: &str,
        depart_abs: i64,
        arrive_abs: i64,
    ) -> TransferLeg {
        TransferLeg {
            train_index,
            code: format!("G{train_index}"),
            display_train: format!("G{train_index}"),
            kind: "高速动车".to_owned(),
            first: format!("站{from_index}"),
            last: format!("站{to_index}"),
            from_station: format!("站{from_index}"),
            from_station_index: from_index,
            to_station: format!("站{to_index}"),
            to_station_index: to_index,
            depart: depart.to_owned(),
            arrive: arrive.to_owned(),
            depart_min: depart_abs,
            arrive_min: arrive_abs,
            depart_date: Date::new(2027, 3, 1).unwrap(),
            arrive_date: Date::new(2027, 3, 1).unwrap(),
            depart_abs,
            arrive_abs,
            km: 100,
            date_from: 20270101,
            date_to: 20271231,
            rule_index: None,
            seat_mask: 48,
        }
    }

    /// 测试用的中转方案：段与段的等待按 `waits` 贴在换乘点上。
    fn plan(legs: Vec<TransferLeg>, waits: &[i64]) -> TransferPlan {
        let points = legs
            .windows(2)
            .zip(waits.iter())
            .map(|(pair, wait)| TransferPoint {
                arrive_station: pair[0].to_station.clone(),
                arrive_station_index: pair[0].to_station_index,
                board_station: pair[1].from_station.clone(),
                board_station_index: pair[1].from_station_index,
                arrive_abs: pair[0].arrive_abs,
                depart_abs: pair[1].depart_abs,
                wait_min: *wait,
                same_station: pair[0].to_station_index == pair[1].from_station_index,
            })
            .collect();
        let depart_abs = legs.first().map_or(0, |leg| leg.depart_abs);
        let arrive_abs = legs.last().map_or(0, |leg| leg.arrive_abs);
        TransferPlan {
            legs,
            points,
            depart_abs,
            arrive_abs,
            total_min: arrive_abs - depart_abs,
            total_km: 0,
        }
    }

    #[test]
    fn transfer_route_adds_the_wait_to_the_total() {
        let route = Route::from_plan(
            &plan(
                vec![
                    plan_leg(1, 10, 20, "06:00", "07:30", 360, 450),
                    plan_leg(2, 20, 30, "08:05", "09:35", 485, 575),
                ],
                &[35],
            ),
            &FareTable::new(),
        );
        // 两段各 90 分 + 换乘 35 分；换乘只挂在后一段上，前一段不带。
        assert_eq!(route.total_min(), 215, "总历时要把换乘等待算进去");
        assert_eq!(route.legs[0].wait_min, None, "第一段前面没有换乘");
        assert_eq!(
            route.legs[1].wait_min,
            Some(35),
            "第二段记与上一段之间的等待"
        );
        assert_eq!(route.depart_min(), 360);
        assert_eq!(route.arrive_min(), 575);
        assert!(route.running(), "两段都开行时整条路线开行");
    }

    /// 三段以上也按方案的段数走：两个换乘各自的等待都算进总历时。
    #[test]
    fn three_legs_add_both_waits() {
        let route = Route::from_plan(
            &plan(
                vec![
                    plan_leg(1, 10, 20, "06:00", "07:00", 360, 420),
                    plan_leg(2, 20, 30, "08:00", "10:00", 480, 600),
                    plan_leg(3, 30, 40, "10:20", "11:40", 620, 700),
                ],
                &[60, 20],
            ),
            &FareTable::new(),
        );
        assert_eq!(route.legs.len(), 3);
        assert_eq!(route.total_min(), 340, "60 + 120 + 20 + 80，两处等待都要算");
        assert_eq!(route.legs[0].wait_min, None);
        assert_eq!(route.legs[1].wait_min, Some(60));
        assert_eq!(route.legs[2].wait_min, Some(20));
        assert_eq!(route.arrive_min(), 700, "到达时刻按首段发车 + 总历时");
        assert_eq!(route.legs[2].train, "G3", "后一段的车次照搬方案");
    }

    #[test]
    fn any_leg_not_running_makes_the_route_not_running() {
        let mut second = leg(2, 20, 30, "08:05", "09:35");
        second.running = false;
        let route = Route {
            legs: vec![leg(1, 10, 20, "06:00", "07:30"), second],
        };
        assert!(!route.running(), "有一段不开行，整条路线就不算开行");
    }

    #[test]
    fn leg_key_tells_apart_the_same_train_on_different_station_pairs() {
        let first = leg(7, 1, 2, "06:00", "07:00");
        let second = leg(7, 2, 3, "07:10", "08:00");
        assert_ne!(first.key(), second.key(), "同一趟车的不同站对是不同的段");
    }

    #[test]
    fn between_keeps_only_the_stops_inside_the_leg() {
        let stops = vec![
            stop(10, "甲", "", "06:00"),
            stop(11, "乙", "06:30", "06:32"),
            stop(12, "丙", "07:00", "07:02"),
            stop(20, "丁", "07:30", ""),
        ];
        let leg = leg(1, 10, 20, "06:00", "07:30");
        let inside = between(&stops, &leg);
        let names: Vec<&str> = inside.iter().map(|stop| stop.station.as_str()).collect();
        assert_eq!(names, ["乙", "丙"], "上下车站本身不重复列在经停站里");
    }

    #[test]
    fn the_window_starts_strictly_after_now() {
        // 19:47 → 19:48：窗口只精确到分钟，取「现在」会把 19:47 正开的那趟也列出来。
        assert_eq!(
            next_minute(19 * 60 + 47),
            19 * 60 + 48,
            "默认窗口是下一分钟"
        );
        assert_eq!(next_minute(0), 1, "零点过后第一分钟");
        assert_eq!(
            next_minute(24 * 60 - 1),
            24 * 60 - 1,
            "末尾停在 23:59，不跨到不存在的 24:00"
        );
    }

    #[test]
    fn reset_window_only_uses_the_clock_when_the_date_is_today() {
        let mut state = RouteState::default();
        state.reset_window(true, 6 * 60 + 2);
        assert_eq!(state.after, 6 * 60 + 3, "查今天：默认从现在之后开始");
        assert!(state.today, "「现在」按钮只在查今天时画");
        state.reset_window(false, 21 * 60);
        assert_eq!(
            state.after,
            DEFAULT_AFTER_HOURS * 60,
            "查别的日期：默认从六点起（不看红眼车，也不把明天的早班滤掉）"
        );
        assert!(!state.today, "查别的日期不画「现在」");
    }

    #[test]
    fn the_list_skips_departed_and_not_running_routes() {
        let early = direct("06:00", 30);
        let later = direct("09:10", 30);
        let mut holiday = direct("10:00", 30);
        holiday.legs[0].running = false;

        let listed: Vec<i64> = [&early, &later, &holiday]
            .into_iter()
            .filter(|route| keeps(route, &state("09:00")))
            .map(|route| route.depart_min())
            .collect();
        assert_eq!(
            listed,
            [clock_min("09:10")],
            "开走的、当日不开行的都不列（后者没有开关，一律排掉）"
        );
    }

    #[test]
    fn the_window_boundary_keeps_the_route_departing_exactly_then() {
        let on_window = direct("09:00", 30);
        assert!(
            keeps(&on_window, &state("09:00")),
            "正好在窗口上（不早于窗口）要留下"
        );
        assert!(!keeps(&on_window, &state("09:05")), "过了窗口就滤掉");
    }

    #[test]
    fn routes_sort_by_departure_by_default() {
        let morning = direct("06:00", 200);
        let noon = direct("12:00", 10);
        let night = direct("21:00", 60);

        let listed = sorted(vec![&noon, &night, &morning], SortState::default(), None);
        let order: Vec<i64> = listed.iter().map(|route| route.depart_min()).collect();
        assert_eq!(
            order,
            vec![clock_min("06:00"), clock_min("12:00"), clock_min("21:00")],
            "默认按出发时间升序"
        );
    }

    #[test]
    fn sorting_by_duration_puts_the_fastest_first() {
        let slow = direct("06:00", 200);
        let fast = direct("12:00", 10);
        let listed = sorted(
            vec![&slow, &fast],
            SortState {
                key: SortKey::Duration,
                desc: false,
            },
            None,
        );
        assert_eq!(listed[0].total_min(), 10, "按历时升序时最快的在前");
    }

    /// 整条路线的票价是各段之和；有一段没价就整条不给价（不显示少算了的数）。
    #[test]
    fn fare_total_sums_every_leg() {
        let mut route = Route::from_plan(
            &plan(
                vec![
                    plan_leg(1, 10, 20, "06:00", "07:30", 360, 450),
                    plan_leg(2, 20, 30, "08:05", "09:35", 485, 575),
                ],
                &[35],
            ),
            &FareTable::new(),
        );
        route.legs[0].fare = Some(1235);
        route.legs[1].fare = Some(505);
        assert_eq!(route.fare_total_of(None), Some(1740), "两段加起来");

        route.legs[1].fare = None;
        assert_eq!(route.fare_total_of(None), None, "缺一段就不给合计");
    }

    /// 排序切换后的路线光标：被动默认第一项回到新顺序开头；用户已接管则保留原选择。
    #[test]
    fn route_sort_change_resets_passive_selection_and_keeps_armed() {
        let key = LegKey {
            train_index: 1,
            from_index: 10,
            to_index: 20,
        };
        let mut state = RouteState {
            selected_primary: Some(key.clone()),
            cursor: RouteCursor {
                card: Some(3),
                ..RouteCursor::default()
            },
            ..RouteState::default()
        };
        state.after_sort_change();
        assert_eq!(state.selected_primary, None, "被动默认选择回到新排序第一项");
        assert_eq!(state.cursor.card, Some(0));
        assert!(state.cursor.reveal);

        state.selected_primary = Some(key.clone());
        state.cursor.card = Some(3);
        state.cursor.armed = true;
        state.cursor.reveal = false;
        state.after_sort_change();
        assert_eq!(state.selected_primary, Some(key), "用户选过的路线应保留");
        assert_eq!(state.cursor.card, Some(3));
        assert!(state.cursor.reveal);
    }

    /// 换乘等待上限的默认值与换算：14 小时（不过夜），给 `TransferQuery::max_wait` 用。
    /// 路线视图的排序 chips：点另一个键切过去（升序），再点当前键翻降序。
    #[test]
    fn route_sort_chips_switch_key_and_toggle_direction() {
        let mut harness = ui_harness(
            egui::Vec2::new(360.0, 160.0),
            RouteState::default(),
            sort_ui,
        );
        assert!(harness.query_by_label("出发 ↑").is_some(), "默认出发升序");

        harness.get_by_label("到达").click();
        harness.run();
        assert_eq!(harness.state().sort.key, SortKey::Arrive, "点到到达列");
        assert!(!harness.state().sort.desc, "换键回到升序");
        assert!(harness.query_by_label("到达 ↑").is_some());

        harness.get_by_label("到达 ↑").click();
        harness.run();
        assert!(harness.state().sort.desc, "再点当前键翻成降序");
        assert!(harness.query_by_label("到达 ↓").is_some());

        harness.get_by_label("票价").click();
        harness.run();
        assert_eq!(harness.state().sort.key, SortKey::Fare);
        assert!(!harness.state().sort.desc, "换到票价时仍是升序");
    }

    /// 左栏收起后结果区够宽：路线参数三组并排成多栏，不再竖着叠三行。
    #[test]
    fn wide_route_controls_lay_out_in_columns() {
        let state = RouteState {
            after: 0,
            ..RouteState::default()
        };
        let harness = ui_harness(egui::Vec2::new(1000.0, 180.0), state, |ui, state| {
            controls_ui(ui, state, true, false)
        });
        let window = harness.get_by_label("出发晚于").rect();
        let wait = harness.get_by_label("换乘等待").rect();
        let sort = harness.get_by_label("排序").rect();
        assert!(
            (window.top() - wait.top()).abs() < 1.5 && (wait.top() - sort.top()).abs() < 1.5,
            "三组条件应在同一行：出发晚于 {window:?}、换乘等待 {wait:?}、排序 {sort:?}"
        );
        assert!(
            window.right() < wait.left() && wait.right() < sort.left(),
            "三组条件应分栏从左到右排开：{window:?} / {wait:?} / {sort:?}"
        );
    }

    /// 触摸屏的参数折叠：点摘要展开两行，点「收起」回到一行。
    #[test]
    fn folded_route_params_expand_and_fold_back() {
        let state = RouteState {
            after: 0,
            ..RouteState::default()
        };
        let mut harness = ui_harness(egui::Vec2::new(420.0, 180.0), state, |ui, state| {
            controls_ui(ui, state, false, true)
        });
        assert!(harness.query_by_label("出发：不限").is_some());
        assert!(
            harness.query_by_label("出发晚于").is_none(),
            "折叠态不铺开参数行"
        );

        harness.get_by_label("出发：不限").click();
        harness.run();
        assert!(harness.state().params_open, "点摘要应展开参数");
        assert!(harness.query_by_label("出发晚于").is_some());
        assert!(harness.query_by_label("换乘等待").is_some());

        harness.get_by_label("收起").click();
        harness.run();
        assert!(!harness.state().params_open, "点收起回到摘要态");
        assert!(harness.query_by_label("出发：不限").is_some());
        assert!(harness.query_by_label("出发晚于").is_none());
    }

    /// 路线卡片的跨天标记画在抬头上；点卡片上的车次链接返回那趟车的下标。
    #[test]
    fn route_card_marks_cross_day_and_link_opens_train() {
        struct CardsState {
            route: RouteState,
            opened: Option<i64>,
        }
        let mut route = Route {
            legs: vec![timed_leg(7, 10, 20, 23 * 60 + 10, 23 * 60 + 10 + 115)],
        };
        route.legs[0].fare = Some(1235);
        let routes = vec![route];
        let mut harness = ui_harness(
            egui::Vec2::new(360.0, 300.0),
            CardsState {
                route: RouteState::default(),
                opened: None,
            },
            move |ui, state| {
                if let Some(id) =
                    cards_ui(ui, &routes, &mut state.route, None, None, CardHeader::None).open_train
                {
                    state.opened = Some(id);
                }
            },
        );
        assert!(
            harness.query_by_label("23:10 → 01:05 (+1)").is_some(),
            "跨天到达应在卡片抬头标 (+1)"
        );
        assert!(
            harness.query_by_label("G7").is_some(),
            "车次号应作为链接显示在卡片里"
        );

        harness.get_by_label("G7").click();
        harness.run();
        assert_eq!(
            harness.state().opened,
            Some(7),
            "点卡片上的车次链接应打开对应车次"
        );
    }

    /// 路线结果（单列卡片与桌面树）的键盘光标：方向键 / Home / End / 翻页移动选中，
    /// Enter 打开选中首程车次详情；方向键接管前不抢 Enter。
    #[test]
    fn route_results_support_keyboard_navigation() {
        struct KeysState {
            route: RouteState,
            opened: Option<i64>,
        }
        let routes = vec![
            Route {
                legs: vec![timed_leg(11, 10, 20, 480, 540)],
            },
            Route {
                legs: vec![timed_leg(12, 10, 20, 500, 560)],
            },
            Route {
                legs: vec![timed_leg(13, 10, 20, 520, 580)],
            },
        ];
        let mut harness = ui_harness(
            egui::Vec2::new(360.0, 700.0),
            KeysState {
                route: RouteState::default(),
                opened: None,
            },
            move |ui, state| {
                let action = cards_ui(ui, &routes, &mut state.route, None, None, CardHeader::None);
                if let Some(id) = action.open_train {
                    state.opened = Some(id);
                }
            },
        );
        assert_eq!(
            harness.state().route.cursor.card,
            Some(0),
            "卡片结果默认光标在第一张"
        );
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert!(
            harness.state().opened.is_none(),
            "还没用方向键接管时 Enter 不抢键"
        );

        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        assert_eq!(
            harness.state().route.cursor.card,
            Some(1),
            "下键移到下一张卡片"
        );
        assert!(
            harness.state().opened.is_none(),
            "方向键只移动选中卡片，不直接打开详情"
        );
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        assert_eq!(
            harness.state().route.cursor.card,
            Some(2),
            "到底后停在最后一张"
        );
        harness.key_press(egui::Key::PageUp);
        harness.run();
        assert_eq!(
            harness.state().route.cursor.card,
            Some(0),
            "PageUp 翻回开头"
        );
        harness.key_press(egui::Key::End);
        harness.run();
        assert_eq!(harness.state().route.cursor.card, Some(2), "End 跳到最后");
        harness.key_press(egui::Key::Home);
        harness.run();
        assert_eq!(harness.state().route.cursor.card, Some(0), "Home 跳到开头");
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(
            harness.state().opened,
            Some(12),
            "Enter 打开选中卡片首程的车次详情"
        );
    }

    /// 桌面宽屏树视图：↑↓ 换一级节点（右栏跟着切），Enter 打开选中首程车次详情。
    #[test]
    fn route_tree_supports_keyboard_navigation() {
        struct KeysState {
            route: RouteState,
            opened: Option<i64>,
        }
        let routes = vec![
            Route {
                legs: vec![timed_leg(11, 10, 20, 480, 540)],
            },
            Route {
                legs: vec![timed_leg(12, 10, 20, 500, 560)],
            },
            Route {
                legs: vec![timed_leg(13, 10, 20, 520, 580)],
            },
        ];
        let keys: Vec<LegKey> = routes.iter().map(|route| route.legs[0].key()).collect();
        let mut harness = ui_harness(
            egui::Vec2::new(900.0, 600.0),
            KeysState {
                route: RouteState::default(),
                opened: None,
            },
            move |ui, state| {
                let action = cards_ui(ui, &routes, &mut state.route, None, None, CardHeader::None);
                if let Some(id) = action.open_train {
                    state.opened = Some(id);
                }
            },
        );
        assert_eq!(
            harness.state().route.selected_primary,
            Some(keys[0].clone()),
            "树视图默认选中第一个一级节点"
        );
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert!(harness.state().opened.is_none(), "未接管前 Enter 不抢键");

        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        assert_eq!(
            harness.state().route.selected_primary,
            Some(keys[1].clone()),
            "下键切到下一个一级节点，右栏跟着切"
        );
        assert!(harness.state().opened.is_none(), "方向键不直接打开详情");
        harness.key_press(egui::Key::ArrowDown);
        harness.run();
        assert_eq!(
            harness.state().route.selected_primary,
            Some(keys[2].clone())
        );
        harness.key_press(egui::Key::ArrowUp);
        harness.run();
        assert_eq!(
            harness.state().route.selected_primary,
            Some(keys[1].clone())
        );
        harness.key_press(egui::Key::Home);
        harness.run();
        assert_eq!(
            harness.state().route.selected_primary,
            Some(keys[0].clone())
        );
        harness.key_press(egui::Key::End);
        harness.run();
        assert_eq!(
            harness.state().route.selected_primary,
            Some(keys[2].clone())
        );
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(
            harness.state().opened,
            Some(13),
            "Enter 打开选中节点的首程车次详情"
        );
    }

    #[test]
    fn max_wait_defaults_to_fourteen_hours_and_converts_to_minutes() {
        let mut state = RouteState::default();
        assert_eq!(state.max_wait_min(), 14 * 60);
        state.max_wait_hours = 4;
        assert_eq!(state.max_wait_min(), 4 * 60);
        // 0 / 负数按 1 小时兜底，别把搜索窗口压成 0。
        state.max_wait_hours = 0;
        assert_eq!(state.max_wait_min(), 60);
    }

    /// 参数改了要能被调用方看到一次（读到就清）。
    #[test]
    fn params_dirty_is_taken_once() {
        let mut state = RouteState::default();
        assert!(!state.take_params_dirty(), "默认没有改动");
        state.params_dirty = true;
        assert!(state.take_params_dirty());
        assert!(!state.take_params_dirty(), "读过一次就清掉");
    }

    /// 折叠态的两颗 chip 要说出当前的窗口与等待上限（不点开也能看出筛着什么）。
    #[test]
    fn summary_text_reports_the_current_params() {
        assert_eq!(
            window_summary(0, Locale::ZhCn),
            "出发：不限",
            "窗口没开时不写 00:00"
        );
        assert_eq!(window_summary(6 * 60 + 3, Locale::ZhCn), "出发晚于 06:03");
        assert_eq!(wait_summary(24, Locale::ZhCn), "换乘等待 ≤ 24 时");
    }

    /// 换查询回到摘要态：新结果别还铺着上一次点开的参数行。
    #[test]
    fn a_new_query_folds_the_params_again() {
        let mut state = RouteState::default();
        assert!(!state.params_open, "默认是折叠的一行摘要");
        state.params_open = true;
        state.reset_window(false, 12 * 60);
        assert!(!state.params_open, "reset_window 把参数收回摘要态");
    }

    /// 在线查询开着、但一段实时价都没拿到时，合计退回本地参考价（不会变成 `—`）。
    #[test]
    fn fare_total_falls_back_to_local_when_online_is_empty() {
        let mut route = Route::from_plan(
            &plan(
                vec![
                    plan_leg(1, 10, 20, "06:00", "07:30", 360, 450),
                    plan_leg(2, 20, 30, "08:05", "09:35", 485, 575),
                ],
                &[35],
            ),
            &FareTable::new(),
        );
        route.legs[0].fare = Some(1235);
        route.legs[1].fare = Some(505);
        let online = OnlineQueries::default();
        let view = OnlineView {
            queries: &online,
            date: test_date(),
        };
        assert_eq!(
            route.fare_total_of(Some(view)),
            Some(1740),
            "没有实时价就用本地价"
        );
    }

    /// 一板余票里的一行：只填车次号与硬座价（单位「角」）。
    fn online_row(code: &str, hard: i64) -> crate::online::OnlineRow {
        let mut ticket = lltnet::OnlineTicket {
            code: code.to_owned(),
            ..Default::default()
        };
        ticket.prices.insert(lltnet::SeatClass::Ze, hard);
        crate::online::OnlineRow {
            fare: crate::online::OnlineFare::from_ticket(&ticket),
            ticket,
        }
    }

    /// 展开明细用的一行：二等 / 一等都有价有余票。
    fn detailed_online_row(code: &str) -> crate::online::OnlineRow {
        use lltnet::SeatClass;
        let mut ticket = lltnet::OnlineTicket {
            code: code.to_owned(),
            ..Default::default()
        };
        ticket.prices.insert(SeatClass::Ze, 5980);
        ticket.prices.insert(SeatClass::Zy, 10050);
        ticket.counts.insert(SeatClass::Ze, "有".to_owned());
        ticket.counts.insert(SeatClass::Zy, "12".to_owned());
        crate::online::OnlineRow {
            fare: crate::online::OnlineFare::from_ticket(&ticket),
            ticket,
        }
    }

    /// 折叠态票价仍是原来的灰字小字，不拼状态后缀；
    /// 12306 未返回时按 HTML `<s>` 划线。
    #[test]
    fn leg_fare_text_is_plain_and_struck_when_train_missing() {
        let mut leg = timed_leg(1, 10, 20, 360, 450);
        leg.fare = Some(1235);
        let blank = LegOnline::default();
        assert_eq!(leg_fare_text(&leg, &blank, false), "￥123.5");
        assert_eq!(
            leg_fare_text(&leg, &blank, true),
            "￥123.5",
            "在线开着但还没结果：仍显示参考价，不挂后缀"
        );
        assert!(!blank.price_struck(false));
        assert!(!blank.price_struck(true), "还没确认未返回时不划线");

        let pending = LegOnline {
            pending: true,
            returned: true,
            ..LegOnline::default()
        };
        assert!(!pending.price_struck(true), "正在刷新时不划线");

        let missing = LegOnline {
            returned: true,
            ..LegOnline::default()
        };
        assert!(missing.price_struck(true));
        assert!(!missing.price_struck(false), "离线没有 12306 这回事");
        assert_eq!(leg_fare_text(&leg, &missing, true), "￥123.5");

        let ready = LegOnline {
            price: Some(5980),
            badge: Some("二等 有".to_owned()),
            has_row: true,
            ..LegOnline::default()
        };
        assert_eq!(leg_fare_text(&leg, &ready, true), "￥598");
        assert!(!ready.price_struck(true));

        // 在线行没给价：退回本地参考价，同样不挂「查余票」之类的后缀。
        let no_price = LegOnline {
            badge: Some("二等 有".to_owned()),
            has_row: true,
            ..LegOnline::default()
        };
        assert_eq!(leg_fare_text(&leg, &no_price, true), "￥123.5");
        assert!(!no_price.price_struck(true));

        leg.fare = None;
        assert_eq!(leg_fare_text(&leg, &blank, true), "—");
    }

    /// 点「展开」展开这一段：上方按席别列票价与余票，并把这张卡排进在线查询；
    /// 折叠态不再有一颗「查余票」按钮，也没有未返回等状态小字。
    #[test]
    fn expanding_leg_shows_seat_prices_above_stops() {
        use egui_kittest::kittest::Queryable;
        let date = test_date();
        let route = Route {
            legs: vec![timed_leg(1, 10, 20, 480, 540)],
        };
        let mut queries = OnlineQueries::default();
        queries.seed_for_test(date, "站10", "站20", vec![detailed_online_row("G1")]);
        let view = OnlineView {
            queries: &queries,
            date,
        };
        let mut harness = ui_harness(
            egui::Vec2::new(520.0, 420.0),
            RouteState::default(),
            |ui, state| {
                cards_ui(
                    ui,
                    std::slice::from_ref(&route),
                    state,
                    None,
                    Some(view),
                    CardHeader::None,
                );
            },
        );
        assert!(
            harness.query_by_label("查余票").is_none(),
            "折叠态不应再单独画「查余票」"
        );
        harness.get_by_label("展开").click();
        harness.run();

        let card = route.card_key().unwrap();
        assert!(
            harness.state().online_wanted.contains(&card),
            "点展开要把这张卡排进在线查询"
        );
        assert!(
            harness.state().expanded.contains(&route.legs[0].key()),
            "点展开就是展开这一段"
        );
        for text in ["二等座", "有票", "一等座", "￥1005", "12 张"] {
            assert!(
                harness.query_by_label(text).is_some(),
                "展开明细里应有「{text}」"
            );
        }
        assert!(
            harness.query_by_label("这一段中间没有经停站").is_some(),
            "经停站在明细下方仍要画"
        );
    }

    /// 窄屏（手机）：摘要不丢，点展开能看明细。
    #[test]
    fn narrow_card_keeps_summary_visible_and_expands() {
        use egui_kittest::kittest::Queryable;
        let date = test_date();
        let mut leg = timed_leg(1, 10, 20, 480, 540);
        leg.fare = Some(70);
        let route = Route { legs: vec![leg] };
        let queries = OnlineQueries::default();
        let view = OnlineView {
            queries: &queries,
            date,
        };
        let mut harness = ui_harness(
            egui::Vec2::new(280.0, 360.0),
            RouteState::default(),
            |ui, state| {
                cards_ui(
                    ui,
                    std::slice::from_ref(&route),
                    state,
                    None,
                    Some(view),
                    CardHeader::None,
                );
            },
        );
        assert!(
            harness.query_all_by_label("￥7").count() >= 2,
            "折叠态票价仍是原来的灰字小字（抬头合计 + 段票价）"
        );
        harness.get_by_label("展开").click();
        // 展开后正在查询的转圈会持续请求重绘，跑几帧看不要求它停下。
        harness.run_steps(3);

        let card = route.card_key().unwrap();
        assert!(harness.state().online_wanted.contains(&card));
        assert!(
            harness
                .query_by_label("正在查询 12306 票价与余票…")
                .is_some(),
            "刚点开、还没数据时应有查询中状态"
        );
    }

    /// 查询失败时，展开明细里就地给「重试」；点它把重试回执交回 app。
    #[test]
    fn failed_query_offers_retry_in_expanded_details() {
        use egui_kittest::kittest::Queryable;
        struct RetryState {
            route: RouteState,
            retried: bool,
        }
        let date = test_date();
        let route = Route {
            legs: vec![timed_leg(1, 10, 20, 480, 540)],
        };
        let queries = {
            let mut queries = OnlineQueries::default();
            queries.seed_error_for_test("网络错误");
            queries
        };
        let view = OnlineView {
            queries: &queries,
            date,
        };
        let mut harness = ui_harness(
            egui::Vec2::new(520.0, 380.0),
            RetryState {
                route: RouteState::default(),
                retried: false,
            },
            |ui, state| {
                let action = cards_ui(
                    ui,
                    std::slice::from_ref(&route),
                    &mut state.route,
                    None,
                    Some(view),
                    CardHeader::None,
                );
                if action.retry_online {
                    state.retried = true;
                }
            },
        );
        harness.get_by_label("展开").click();
        harness.run();
        assert!(
            harness.query_by_label("没查到 12306 票价与余票").is_some(),
            "失败时应说明没查到，并给重试"
        );
        harness.get_by_label("重试").click();
        harness.run();
        assert!(harness.state().retried, "点重试要把回执交回 app");
    }

    /// 「票价」排序排的就是卡片抬头那个数：在线开着时实时价优先，
    /// 不能拿本地参考价排（那样卡上写 ￥500 的会排在 ￥800 后面）。
    #[test]
    fn fare_sort_uses_the_price_the_card_shows() {
        let date = test_date();
        let mut online_route = Route {
            legs: vec![timed_leg(1, 10, 20, 480, 540)],
        };
        online_route.legs[0].fare = Some(900);
        let mut local_route = Route {
            legs: vec![timed_leg(2, 30, 40, 480, 540)],
        };
        local_route.legs[0].fare = Some(800);

        // 只查到第一段那个站对的实时价 500：比它 900 的本地参考价便宜，
        // 但比另一条卡的本地 800 也便宜——两种口径下结论相反。
        let mut queries = OnlineQueries::default();
        queries.seed_for_test(date, "站10", "站20", vec![online_row("G1", 500)]);
        let view = OnlineView {
            queries: &queries,
            date,
        };
        let sort = SortState {
            key: SortKey::Fare,
            desc: false,
        };

        assert_eq!(online_route.fare_total_of(Some(view)), Some(500));
        assert!(
            online_route.priced_all_online(view),
            "一段都查到实时价：合计不标 (估)"
        );
        assert_eq!(
            local_route.fare_total_of(Some(view)),
            Some(800),
            "没查到的段退回本地参考价"
        );
        assert!(
            !local_route.priced_all_online(view),
            "合计里混了本地参考价：要标 (估)"
        );

        let shown = sorted(vec![&local_route, &online_route], sort, Some(view));
        assert_eq!(
            shown[0].legs[0].train, "G1",
            "已查全实价的 G1 排在未查全（本地 800）的 G2 前面"
        );
        // 同一组数据、关掉在线：只按本地价排，结论反过来。
        let local_only = sorted(vec![&local_route, &online_route], sort, None);
        assert_eq!(
            local_only[0].legs[0].train, "G2",
            "只看本地价时 800 在前（证明排序键真的用了在线价）"
        );
    }

    /// 在线打开时，未查全（合计混了本地估算的 `(估)`）的卡即使估算更便宜，
    /// 也不能排到已查全 12306 实时价的卡前面；升序降序都一样。
    #[test]
    fn fare_sort_keeps_unpriced_tier_after_fully_online() {
        let date = test_date();
        let mut full = direct("06:00", 30);
        full.legs[0].fare = Some(900); // 本地参考价 900，稍后被实时价替代
        let mut partial = Route {
            legs: vec![timed_leg(2, 10, 20, 420, 450)],
        };
        partial.legs[0].fare = Some(100); // 没查在线，只有更便宜的本地估算

        let mut queries = OnlineQueries::default();
        queries.seed_for_test(date, "甲", "乙", vec![online_row("G1", 500)]);
        let view = OnlineView {
            queries: &queries,
            date,
        };
        for desc in [false, true] {
            let shown = sorted(
                vec![&partial, &full],
                SortState {
                    key: SortKey::Fare,
                    desc,
                },
                Some(view),
            );
            assert_eq!(
                shown[0].legs[0].train, "G1",
                "已查全实价（500）的卡排在未查全估算（100）前（desc={desc}）"
            );
            assert_eq!(
                shown[1].legs[0].train, "G2",
                "估算卡归在未查全档，不因更便宜跨到实价档前面"
            );
        }
    }

    /// 盘上的旧价：首帧就能用它排序，但合计标 `(旧)` 而不是 `(估)`；
    /// 这一轮查回来之后旧标记消失。
    #[test]
    fn stale_fares_fill_the_first_frame_and_are_marked() {
        let date = test_date();
        let mut route = Route {
            legs: vec![timed_leg(1, 10, 20, 480, 540)],
        };
        route.legs[0].fare = Some(900);
        let mut queries = OnlineQueries::default();
        queries.seed_for_test(date, "站10", "站20", vec![online_row("G1", 500)]);
        // 把这条结果挪进「盘上」那一层：这一轮还没查过它。
        queries.move_to_stale_for_test(date, "站10", "站20", 1_797_566_400);
        let view = OnlineView {
            queries: &queries,
            date,
        };

        assert_eq!(route.fare_total_of(Some(view)), Some(500), "旧价也能排序");
        assert!(route.priced_all_online(view), "有价，不是 (估)");
        assert_eq!(
            route.stale_at(view),
            Some(1_797_566_400),
            "要标出是旧价，并带上上次查到的时间"
        );

        // 这一轮查回来：旧标记消失。
        queries.seed_for_test(date, "站10", "站20", vec![online_row("G1", 500)]);
        let view = OnlineView {
            queries: &queries,
            date,
        };
        assert_eq!(route.stale_at(view), None, "查到了就不标 (旧)");
    }

    /// 按票价排序：便宜的在前，缺价的恒排最后（升序降序都一样）。
    #[test]
    fn sorting_by_fare_puts_missing_last() {
        let cheap = direct("06:00", 100);
        let pricey = direct("07:00", 100);
        let unknown = direct("08:00", 100);
        let mut cheap = cheap;
        let mut pricey = pricey;
        cheap.legs[0].fare = Some(500);
        pricey.legs[0].fare = Some(2000);
        for desc in [false, true] {
            let listed = sorted(
                vec![&unknown, &pricey, &cheap],
                SortState {
                    key: SortKey::Fare,
                    desc,
                },
                None,
            );
            assert_eq!(listed.len(), 3);
            assert_eq!(
                listed[2].legs[0].fare, None,
                "缺价的永远在最后（desc={desc}）"
            );
            if desc {
                assert_eq!(listed[0].legs[0].fare, Some(2000), "降序贵的在前");
            } else {
                assert_eq!(listed[0].legs[0].fare, Some(500), "升序便宜的在前");
            }
        }
    }

    #[test]
    fn sorting_by_arrival_uses_the_journey_day_not_the_clock() {
        // 23:50 出发、次日 01:10 到（历时 80 分）不该排到当天 02:00 到前面。
        let overnight = direct("23:50", 80);
        let same_day = direct("00:30", 90);
        let listed = sorted(
            vec![&overnight, &same_day],
            SortState {
                key: SortKey::Arrive,
                desc: false,
            },
            None,
        );
        assert_eq!(
            listed[0].depart_min(),
            clock_min("00:30"),
            "到达钟点要带上跨天，不能只比 HH:MM"
        );
    }

    #[test]
    fn between_is_empty_when_the_stops_do_not_cover_the_leg() {
        let stops = vec![stop(10, "甲", "", "06:00"), stop(11, "乙", "06:30", "")];
        // 下车站不在这趟车的停站表里：宁可不画经停站，也不要画错。
        let leg = leg(1, 10, 99, "06:00", "07:30");
        assert!(between(&stops, &leg).is_empty(), "站对不上时返回空");
    }

    #[test]
    fn direct_routes_are_never_filtered() {
        // 直达是时刻表视图：同一小时里又慢又晚的也照画，用户按发车挑。
        let early = timed_route(1, 2, 480, 780, 1);
        let slow = timed_route(1, 2, 500, 900, 1);
        let slowest = timed_route(1, 2, 520, 1000, 1);
        let kept = pareto_transfers(vec![&early, &slow, &slowest]);
        assert_eq!(kept.len(), 3, "直达一条都不该被筛掉");
    }

    #[test]
    fn dominated_transfer_is_dropped() {
        // 同一发车档（08:xx）里：05 分后开发、20 分后到，没有任何理由留它。
        let good = timed_route(1, 2, 500, 780, 2);
        let bad = timed_route(1, 2, 480, 800, 2);
        let kept = pareto_transfers(vec![&bad, &good]);
        assert_eq!(kept.len(), 1);
        assert!(std::ptr::eq(kept[0], &good), "留更晚出发、更早到的那条");
    }

    #[test]
    fn later_departure_with_the_same_arrival_wins() {
        // 同样 13:00 到：08:00 走的要在中转站多等 40 分钟，留 08:40 那条。
        let early = timed_route(1, 2, 480, 780, 2);
        let late = timed_route(1, 2, 520, 780, 2);
        let kept = pareto_transfers(vec![&early, &late]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].depart_min(), 520);
    }

    #[test]
    fn different_departure_buckets_are_not_compared() {
        // 07:xx 出发的哪怕更慢，也不是 08:xx 那条的替代品。
        let earlier = timed_route(1, 2, 470, 900, 2);
        let later = timed_route(1, 2, 480, 780, 2);
        let kept = pareto_transfers(vec![&earlier, &later]);
        assert_eq!(kept.len(), 2, "跨档不互相比");
    }

    #[test]
    fn same_hour_direct_beats_the_transfer() {
        // 同一小时里直达 08:40 发、13:00 到：08:00 发、13:10 到的中转没有理由留着。
        let direct = timed_route(1, 2, 520, 780, 1);
        let transfer = timed_route(1, 2, 480, 790, 2);
        let kept = pareto_transfers(vec![&transfer, &direct]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].legs.len(), 1, "留下的应当是直达");
    }

    /// 比这条线上最快中转慢一倍以上的不留：等 7 小时那种方案不该当推荐摆出来。
    #[test]
    fn transfers_far_slower_than_the_best_are_dropped() {
        let quick = timed_route(1, 2, 480, 660, 2); // 3 小时
        let slow = timed_route(1, 2, 700, 1300, 2); // 10 小时，另一个小时档
        let kept = pareto_transfers(vec![&quick, &slow]);
        assert_eq!(kept.len(), 1, "慢过两倍的整条去掉");
        assert_eq!(kept[0].arrive_min(), 660);
    }

    /// 一张两段的中转卡：甲→中`index`→乙，方便造互不相同的站对。
    fn transfer_card(index: i64, depart: i64) -> Route {
        let mid = 100 + index;
        Route {
            legs: vec![
                timed_leg(1, 10, mid, depart, depart + 60),
                timed_leg(2, mid, 20, depart + 90, depart + 200),
            ],
        }
    }

    /// 同一首程（车次 1，站 10 → 站 100，08:00 → 09:00）接不同续程的路线。
    fn branch_route(first: &Leg, train: i64, depart: i64, arrive: i64) -> Route {
        let mut onward = timed_leg(train, 100, 20, depart, arrive);
        onward.wait_min = Some(depart - first.arrive_min);
        Route {
            legs: vec![first.clone(), onward],
        }
    }

    /// 树按第一程分组：同一首程的多趟接续都留下并按当前排序排好，不同首程各成节点。
    #[test]
    fn tree_groups_transfers_by_first_leg_and_keeps_onward_choices() {
        let first = timed_leg(1, 10, 100, 480, 540);
        let later_first = timed_leg(4, 10, 100, 500, 560);
        let mut routes = vec![
            branch_route(&first, 3, 700, 800),
            branch_route(&first, 2, 570, 660),
            branch_route(&later_first, 5, 590, 680),
            timed_route(10, 20, 600, 780, 1),
        ];
        routes[3].legs[0].train_index = 9;
        routes[3].legs[0].train = "G9".to_owned();
        let state = RouteState::default();
        let forest = primary_forest(&routes, &state, None);
        assert_eq!(forest.len(), 3, "两个首程节点 + 一条直达");
        assert_eq!(forest[0].key, first.key(), "按发车排序，最早的 first 在前");
        assert!(forest[0].is_transfer());
        let trains: Vec<&str> = forest[0]
            .routes
            .iter()
            .map(|route| route.legs[1].train.as_str())
            .collect();
        assert_eq!(trains, ["G2", "G3"], "同一首程下保留两趟接续，按接续发车排");
        assert_eq!(forest[1].key, later_first.key());
        assert!(!forest[2].is_transfer(), "直达自成一个一级节点");
        assert_eq!(forest[2].routes.len(), 1);

        let ascending = RouteState {
            sort: SortState {
                key: SortKey::Depart,
                desc: true,
            },
            ..RouteState::default()
        };
        let forest = primary_forest(&routes, &ascending, None);
        let group = forest
            .iter()
            .find(|primary| primary.key == first.key())
            .expect("降序排序下仍保留首程组");
        let trains: Vec<&str> = group
            .routes
            .iter()
            .map(|route| route.legs[1].train.as_str())
            .collect();
        assert_eq!(trains, ["G3", "G2"], "降序时组内接续也按接续发车倒排");
    }

    /// 一棵分支最多摆六趟接续：同首程要多少给多少，右栏不至于无限长。
    #[test]
    fn tree_caps_one_branch_to_six_onward_choices() {
        let first = timed_leg(1, 10, 100, 480, 540);
        let routes: Vec<Route> = (0..8)
            .map(|index| branch_route(&first, 10 + index, 570 + index * 20, 660 + index * 20))
            .collect();
        let state = RouteState::default();
        let forest = primary_forest(&routes, &state, None);
        assert_eq!(forest.len(), 1);
        assert_eq!(forest[0].routes.len(), TRANSFER_CHILDREN_PER_BRANCH);
        let trains: Vec<&str> = forest[0]
            .routes
            .iter()
            .map(|route| route.legs[1].train.as_str())
            .collect();
        assert_eq!(trains, ["G10", "G11", "G12", "G13", "G14", "G15"]);
    }

    /// 桌面宽屏路线视图：左栏首程节点（含接续数），右栏第一程 + 接续分支；
    /// 点另一条一级节点（直达）右栏就切到它。
    #[test]
    fn wide_route_tree_groups_children_and_switches_primary() {
        struct TreeState {
            route: RouteState,
            opened: Option<i64>,
        }
        let first = timed_leg(1, 10, 100, 480, 540);
        let mut direct = timed_route(10, 20, 600, 780, 1);
        direct.legs[0].train_index = 9;
        direct.legs[0].train = "G9".to_owned();
        let routes = vec![
            branch_route(&first, 2, 570, 660),
            branch_route(&first, 3, 600, 700),
            direct,
        ];
        let direct_key = routes[2].legs[0].key();
        let mut harness = ui_harness(
            egui::Vec2::new(920.0, 460.0),
            TreeState {
                route: RouteState::default(),
                opened: None,
            },
            move |ui, state| {
                let action = cards_ui(ui, &routes, &mut state.route, None, None, CardHeader::None);
                if let Some(id) = action.open_train {
                    state.opened = Some(id);
                }
            },
        );
        assert!(
            harness.query_by_label("2 个接续").is_some(),
            "左栏一级节点标出该首程有几趟接续"
        );
        assert!(
            harness.query_by_label("可接续 2 趟").is_some(),
            "右栏展开选中首程的接续分支"
        );
        assert!(
            harness.query_by_label("换乘 30分").is_some()
                && harness.query_by_label("换乘 1小时00分").is_some(),
            "每趟接续带上自己的换乘等待"
        );
        assert!(
            harness.query_all_by_label("G2").count() >= 1
                && harness.query_all_by_label("G3").count() >= 1,
            "同一首程下的两趟接续车次都要列出来"
        );
        assert!(
            harness.query_all_by_label("站20").count() >= 2,
            "每趟接续的终到站也要像第一程那样单独成行（粗体站名 + 时刻）"
        );
        assert!(
            harness.query_by_label("第一程").is_none()
                && harness
                    .query_by_label("点车次看详情，点展开看票价与经停")
                    .is_none(),
            "不再用弱化说明行占位，车站与车次本身承担层级"
        );

        harness.get_by_label("10:00 → 13:00").click();
        harness.run();
        assert_eq!(
            harness.state().route.selected_primary,
            Some(direct_key),
            "点直达一级节点应切换右栏"
        );
        assert!(
            harness.query_all_by_label("G9").count() >= 2,
            "右栏切到直达后，卡片里也画出这趟车"
        );
        assert!(
            harness.query_by_label("可接续 2 趟").is_none(),
            "右栏不再显示上一个首程的分支"
        );
    }

    /// 测试用的查询日。
    fn test_date() -> Date {
        Date::new(2027, 3, 1).unwrap()
    }

    /// 中转卡的额度：默认 `ONLINE_CARDS`，按「票价」排时提到 `ONLINE_CARDS_FARE`；
    /// 用户点开的卡始终在里面。
    #[test]
    fn online_keys_take_the_first_cards_and_opened_ones() {
        // 一张一小时档，免得被档内上限（`TRANSFER_PER_BUCKET`）先筛掉。
        let mut routes: Vec<Route> = (0..10)
            .map(|index| transfer_card(index, 480 + index * 60))
            .collect();
        routes.push(timed_route(10, 20, 600, 900, 1)); // 一张直达
        let mut state = RouteState::default();
        let date = test_date();

        let keys = online_keys(&routes, &state, date);
        // 前 4 张中转 × 2 段；直达不单独排（它已经在查询那一板里）。
        assert_eq!(keys.len(), ONLINE_CARDS * 2, "只查前几张中转");
        // 第 5、6 张（中转站 站104 / 站105）不在前几张里。
        assert!(
            !keys
                .iter()
                .any(|key| key.from == "站104" || key.to == "站104")
        );
        assert!(
            !keys
                .iter()
                .any(|key| key.from == "站105" || key.to == "站105")
        );

        // 按票价排时多查几张：本地价就差不小，只看 4 张挑不出最便宜的。
        state.sort = SortState {
            key: SortKey::Fare,
            desc: false,
        };
        let keys = online_keys(&routes, &state, date);
        assert_eq!(
            keys.len(),
            ONLINE_CARDS_FARE * 2,
            "按票价排时额度提到 ONLINE_CARDS_FARE 张"
        );
        assert!(keys.iter().any(|key| key.from == "站107"), "第 8 张也要查");
        assert!(!keys.iter().any(|key| key.from == "站108"), "第 9 张起不查");

        // 点开第 10 张：它即使排在后面也要查。
        let opened = routes[9].card_key().unwrap();
        state.online_wanted.insert(opened);
        let keys = online_keys(&routes, &state, date);
        assert_eq!(keys.len(), ONLINE_CARDS_FARE * 2 + 2, "点开的那张也排进去");
        assert!(keys.iter().any(|key| key.from == "站109"));

        // 树里选中的首程节点也始终排进去（即使排在额度之外）。
        state.online_wanted.clear();
        state.selected_primary = Some(routes[8].legs[0].key());
        let keys = online_keys(&routes, &state, date);
        assert!(keys.iter().any(|key| key.from == "站108"), "选中的组要查");
        assert_eq!(keys.len(), ONLINE_CARDS_FARE * 2 + 2, "额度外只多这一个组");
    }

    /// 跨天的那一段要按它自己的出发日期查（不是查询日）。
    #[test]
    fn online_keys_use_each_leg_date() {
        let route = Route {
            legs: vec![
                timed_leg(1, 10, 100, 480, 540),
                // 第二段是次日 07:30 出发。
                timed_leg(2, 100, 20, 24 * 60 + 450, 24 * 60 + 600),
            ],
        };
        let state = RouteState::default();
        let date = test_date();
        let keys = online_keys(std::slice::from_ref(&route), &state, date);
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0].date, date);
        assert_eq!(keys[1].date, date.tomorrow().unwrap(), "次日那一段按次日查");
    }

    #[test]
    fn day_offset_counts_days_after_the_first_departure() {
        let six = 6 * 60;
        assert_eq!(day_offset(17 * 60, six), None, "当天到不标");
        assert_eq!(day_offset(24 * 60 + 17 * 60, six), Some(1), "次日到");
        assert_eq!(day_offset(2 * 24 * 60 + 17 * 60, six), Some(2));
        // 基准自己就在第 2 天（将来卡片跨日时）：相对基准算，不是拿绝对分钟直接除。
        assert_eq!(day_offset(2 * 24 * 60 + 17 * 60, 24 * 60 + six), Some(1));
        // 早于基准（不该出现）按当天处理，不吐负数。
        assert_eq!(day_offset(60, six), None);
    }

    #[test]
    fn each_departure_hour_keeps_at_most_the_bucket_cap() {
        // 同一小时里 5 条互不支配（到达越来越晚）的中转：只摆到得最早的 4 条。
        let routes: Vec<Route> = (0..5)
            .map(|index| timed_route(1, 2, 480 + index * 5, 900 + index * 10, 2))
            .collect();
        let kept = pareto_transfers(routes.iter().collect());
        assert_eq!(kept.len(), TRANSFER_PER_BUCKET, "同一小时最多摆档内上限条");
        // 留下的是到达最早的那几条。
        let arrives: Vec<i64> = kept.iter().map(|route| route.arrive_min()).collect();
        assert_eq!(arrives, vec![900, 910, 920, 930]);
    }

    #[test]
    fn same_first_leg_with_another_transfer_station_is_kept() {
        // 同一趟首段到北京西，一条从北京丰台接 Z281、一条同城跨站去北京南接 D13；
        // Z281 早到 6 分钟，也不能把北京南那条同城换乘删掉。
        let fengtai = Route {
            legs: vec![
                timed_leg(1, 10, 100, 453, 490),
                timed_leg(2, 101, 20, 1150, 1746),
            ],
        };
        let south = Route {
            legs: vec![
                timed_leg(1, 10, 100, 453, 490),
                timed_leg(3, 102, 20, 1176, 1752),
            ],
        };
        let kept = pareto_transfers(vec![&fengtai, &south]);
        assert_eq!(kept.len(), 2, "同首段不同换乘站的两条都要留");
    }

    #[test]
    fn different_first_legs_are_kept_even_when_a_later_one_arrives_same_time() {
        // 两条中转走同一趟接续、同一时刻到；首段是不同车次（早一班 / 晚一班）。
        // 早一班仍是按时刻表可挑的选项，不能被晚一班那条支配删掉。
        let early = Route {
            legs: vec![
                timed_leg(1, 10, 100, 480, 600),
                timed_leg(3, 100, 20, 620, 780),
            ],
        };
        let later = Route {
            legs: vec![
                timed_leg(2, 10, 100, 500, 600),
                timed_leg(3, 100, 20, 620, 780),
            ],
        };
        let kept = pareto_transfers(vec![&early, &later]);
        assert_eq!(kept.len(), 2, "不同首段的方案各留一条");
    }

    #[test]
    fn more_transfers_with_a_later_arrival_is_dropped() {
        // 两段就到的，比三段还晚到的那条更值得留。
        let two = timed_route(1, 2, 500, 780, 2);
        let three = timed_route(1, 2, 480, 820, 3);
        let kept = pareto_transfers(vec![&three, &two]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].legs.len(), 2);
    }

    #[test]
    fn custom_leg_filter_maps_form_conditions() {
        let mut custom = CustomState::default();
        let empty = custom_leg_filter(&custom);
        assert!(
            empty.classes.is_empty() && empty.codes.is_empty() && empty.depart.is_none(),
            "默认表单不附加任何接续限制"
        );

        custom.classes = vec![TrainClass::Regular];
        custom.train = "  z322 ".to_owned();
        custom.depart_from = 18 * 60;
        custom.depart_to = 24 * 60 - 1;
        let filter = custom_leg_filter(&custom);
        assert_eq!(filter.classes, vec![TrainClass::Regular]);
        assert_eq!(filter.codes, vec!["z322"], "车次号去掉首尾空白后传下去");
        let window = filter.depart.expect("限定 18:00 之后应生成发车窗口");
        assert!(window.contains(18 * 60), "窗口起点含在条件里");
        assert!(window.contains(23 * 60 + 59), "窗口终点含在条件里");
        assert!(!window.contains(12 * 60), "下午发车不在晚间窗口里");

        custom.depart_from = 22 * 60;
        custom.depart_to = 2 * 60;
        let window = custom_leg_filter(&custom).depart.unwrap();
        assert!(window.contains(23 * 60) && window.contains(60));
        assert!(!window.contains(12 * 60), "跨午夜窗口不含中午");

        custom.depart_from = 0;
        custom.depart_to = 24 * 60 - 1;
        assert!(
            custom_leg_filter(&custom).depart.is_none(),
            "全天窗口等于不限制"
        );
    }

    #[test]
    fn custom_state_defaults_and_summary() {
        let mut custom = CustomState::default();
        assert!(!custom.has_conditions(), "默认条件等价于自动路线");
        assert!(
            custom.active_summary(Locale::ZhCn, Locale::ZhCn).is_empty(),
            "默认没有条件摘要"
        );

        custom.station = "北京南".to_owned();
        custom.classes = vec![TrainClass::HighSpeed];
        custom.min_wait_min = 30;
        assert!(custom.has_conditions(), "设了条件后区别于自动路线");
        assert_eq!(
            custom.active_summary(Locale::ZhCn, Locale::ZhCn),
            "北京南 · 高速 · ≥30分",
            "摘要列出生效的条件"
        );
        custom.reset_conditions();
        assert!(!custom.has_conditions(), "清除条件后恢复默认");
        assert!(custom.active_summary(Locale::ZhCn, Locale::ZhCn).is_empty());
    }

    #[test]
    fn custom_form_ui_toggles_classes_and_collapses() {
        let mut harness = ui_harness(
            egui::Vec2::new(520.0, 460.0),
            CustomState::default(),
            |ui, custom| {
                let _ = custom_form_ui(ui, custom, None, 14, false);
            },
        );
        assert!(
            harness.query_by_label("普速").is_some(),
            "表单列出等级 chip"
        );
        assert!(
            harness.query_by_label("同城").is_some(),
            "换乘站旁有同城勾选"
        );
        harness.get_by_label("同城").click();
        harness.run();
        assert!(!harness.state().same_city, "点同城可以取消同城异站换乘");
        harness.get_by_label("同城").click();
        harness.run();
        assert!(harness.state().same_city, "再点恢复允许同城异站");
        harness.get_by_label("普速").click();
        harness.run();
        assert_eq!(
            harness.state().classes,
            vec![TrainClass::Regular],
            "点普速只保留普速等级"
        );
        harness.get_by_label("不限").click();
        harness.run();
        assert!(harness.state().classes.is_empty(), "点不限清空等级限制");

        harness.get_by_label("普速").click();
        harness.run();
        harness.get_by_label("收起条件").click();
        harness.run();
        assert!(!harness.state().form_open, "点收起条件折叠表单");
        assert!(
            harness.query_by_label("换乘：不限").is_some(),
            "折叠后留一行条件摘要"
        );
        assert!(
            harness.query_by_label("普速").is_none(),
            "折叠后表单行不再占位"
        );
        harness.get_by_label("换乘：不限").click();
        harness.run();
        assert!(harness.state().form_open, "点摘要重新展开表单");
        harness.get_by_label("清除条件").click();
        harness.run();
        assert!(!harness.state().has_conditions(), "清除条件恢复默认");
    }

    #[test]
    fn custom_entry_button_toggles_mode_and_expands_form() {
        let mut harness = ui_harness(
            egui::Vec2::new(420.0, 300.0),
            RouteState::default(),
            custom_entry_buttons,
        );
        harness.get_by_label("定制中转").click();
        harness.run();
        assert!(harness.state().custom.open, "侧栏按钮进入定制模式");
        assert!(harness.state().custom.form_open, "进入时默认展开条件");
        harness.get_by_label("返回路线").click();
        harness.run();
        assert!(!harness.state().custom.open, "再点退回自动路线");
    }

    /// 英文路线树一级行：长站名在窄左栏里必须截断，不能和右侧历时相撞。
    #[test]
    fn english_tree_row_truncates_station_before_duration() {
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
        let route = Route {
            legs: vec![Leg {
                train_index: 1,
                train: "G1".to_owned(),
                from_station: "北京南".to_owned(),
                from_index: 10,
                to_station: "上海虹桥".to_owned(),
                to_index: 20,
                depart: "06:14".to_owned(),
                arrive: "11:56".to_owned(),
                depart_min: clock_min("06:14"),
                arrive_min: clock_min("11:56"),
                duration_min: 342,
                running: true,
                wait_min: None,
                seat_mask: 48,
                fare: None,
            }],
        };
        let routes = vec![route];
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, &[], Locale::En);
        i18n::install(&ctx, Locale::En, Locale::En);
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(700.0, 420.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        let mut state = RouteState::default();
                        let _ = cards_ui(ui, &routes, &mut state, None, None, CardHeader::None);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let station = texts
            .iter()
            .find(|text| text.galley.text().starts_with("Beijing South"))
            .expect("应画出英文站名行");
        let metric = texts
            .iter()
            .find(|text| text.galley.text().starts_with("Total "))
            .expect("应画出英文全程历时");
        let station_right = station.visual_bounding_rect().right();
        let metric_left = metric.visual_bounding_rect().left();
        assert!(
            station_right + 1.0 <= metric_left,
            "站名（右缘 {station_right:.1}）不应压到历时（左缘 {metric_left:.1}）：{} / {}",
            station.galley.text(),
            metric.galley.text()
        );
    }

    /// 英文窄屏（291 点）定制表单：标签应在控件上方，控件整行不超出可用宽。
    #[test]
    fn english_narrow_custom_form_stacks_labels_above_controls() {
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
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        i18n::install(&ctx, Locale::En, Locale::En);
        let mut custom = CustomState::default();
        let mut left = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(291.0, 600.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        left = ui.cursor().left();
                        let _ = custom_form_ui(ui, &mut custom, None, 14, true);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let label = texts
            .iter()
            .find(|text| text.galley.text() == "Connecting depart")
            .expect("应画出接续发车标签");
        let hour = texts
            .iter()
            .find(|text| text.galley.text() == "23")
            .expect("应画出结束时间的小时格");
        assert!(
            hour.pos.y > label.pos.y + 8.0,
            "窄屏英文表单里标签应在时间控件上方（标签 y={}，控件 y={}）",
            label.pos.y,
            hour.pos.y
        );
        for text in &texts {
            if text.galley.text().is_empty() {
                continue;
            }
            let rect = text.visual_bounding_rect();
            assert!(
                rect.right().is_finite() && rect.right() <= left + 291.0 + 0.5,
                "控件文字「{}」右缘 {:.1} 超出可用宽 {:.1}",
                text.galley.text(),
                rect.right(),
                left + 291.0
            );
        }
    }

    #[test]
    fn custom_form_uses_columns_on_wide_panels() {
        let wide = ui_harness(
            egui::Vec2::new(900.0, 420.0),
            CustomState::default(),
            |ui, custom| {
                let _ = custom_form_ui(ui, custom, None, 14, false);
            },
        );
        let class = wide.get_by_label("接续等级").rect();
        let depart = wide.get_by_label("接续发车").rect();
        let train = wide.get_by_label("指定车次").rect();
        assert!(
            (class.center().y - depart.center().y).abs() < 1.0,
            "宽屏下接续等级与接续发车应并排在同一行"
        );
        assert!(
            train.center().y > class.center().y + 10.0,
            "三列时的第二行应另起一行"
        );

        let narrow = ui_harness(
            egui::Vec2::new(420.0, 500.0),
            CustomState::default(),
            |ui, custom| {
                let _ = custom_form_ui(ui, custom, None, 14, false);
            },
        );
        let class = narrow.get_by_label("接续等级").rect();
        let depart = narrow.get_by_label("接续发车").rect();
        assert!(
            depart.center().y > class.center().y + 10.0,
            "窄屏仍逐行排，不压成多列"
        );
    }

    fn collect_test_text(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_test_text(shape, out);
                }
            }
            _ => {}
        }
    }

    fn test_texts(output: &egui::FullOutput) -> Vec<egui::epaint::TextShape> {
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_test_text(&clipped.shape, &mut texts);
        }
        texts
    }

    fn assert_texts_fit(texts: &[egui::epaint::TextShape], left: f32, width: f32, context: &str) {
        for text in texts {
            if text.galley.text().is_empty() {
                continue;
            }
            let rect = text.visual_bounding_rect();
            assert!(
                rect.left().is_finite()
                    && rect.right().is_finite()
                    && rect.left() >= left - 0.5
                    && rect.right() <= left + width + 0.5,
                "{context}：文字「{}」[{:.1}, {:.1}] 超出可用宽 [{:.1}, {:.1}]",
                text.galley.text(),
                rect.left(),
                rect.right(),
                left,
                left + width
            );
        }
    }

    /// 手机弹窗内容宽（347 屏约 291、420 屏约 364）下，中文表单与英 / 日堆叠表单都不溢出；
    /// 换乘站 / 指定车次铺满行内剩余宽，时间窗与最低时限仍在同一行。
    #[test]
    fn narrow_custom_form_fits_without_overflow_in_all_locales() {
        for (locale, width) in [
            (Locale::ZhCn, 291.0),
            (Locale::ZhCn, 364.0),
            (Locale::En, 291.0),
            (Locale::En, 364.0),
            (Locale::Ja, 291.0),
            (Locale::Ja, 364.0),
        ] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx, &[], locale);
            i18n::install(&ctx, locale, locale);
            theme::install(&ctx, theme::Pointer::Mouse);
            let mut custom = CustomState {
                station: "北京".to_owned(),
                train: "G1".to_owned(),
                depart_from: 22 * 60,
                depart_to: 2 * 60,
                ..Default::default()
            };
            let mut left = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 900.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            left = ui.cursor().left();
                            let _ = custom_form_ui(ui, &mut custom, None, 14, true);
                        },
                    );
                });
            });
            output.textures_delta.clear();
            let texts = test_texts(&output);
            assert_texts_fit(
                &texts,
                left,
                width,
                &format!("定制表单 {locale:?} {width} 宽"),
            );
            assert!(
                texts.iter().any(|text| text.galley.text() == "G1"),
                "{locale:?} 窄屏应画出指定车次输入"
            );
        }
    }

    /// 等级 chip 按最小触摸宽度撑开并居中（单字 / 双字都不再缩成 36 点的小块）。
    #[test]
    fn custom_class_chips_meet_min_width_and_center_text() {
        let mut harness = ui_harness(
            egui::Vec2::new(291.0, 700.0),
            CustomState::default(),
            |ui, custom| {
                let _ = custom_form_ui(ui, custom, None, 14, true);
            },
        );
        harness.run();
        let texts = test_texts(harness.output());
        for label in ["高速", "普速", "市郊", "不限"] {
            let rect = harness.get_by_label(label).rect();
            assert!(
                rect.width() >= theme::chip_min_width() - 0.5,
                "等级 chip「{label}」宽度 {:.1} 应不小于最小热区 {:.1}",
                rect.width(),
                theme::chip_min_width()
            );
            assert!(
                rect.height() >= theme::chip_height() - 0.5,
                "等级 chip「{label}」高度 {:.1} 应不小于 chip 高度 {:.1}",
                rect.height(),
                theme::chip_height()
            );
            let text = texts
                .iter()
                .find(|text| text.galley.text() == label)
                .unwrap_or_else(|| panic!("应画出等级 chip「{label}」文字"));
            let center = text.visual_bounding_rect().center();
            assert!(
                (center.x - rect.center().x).abs() < 2.0
                    && (center.y - rect.center().y).abs() < 2.0,
                "等级 chip「{label}」文字应居中：文字中心 {center:?}，chip 中心 {:?}",
                rect.center()
            );
        }
    }

    /// 展开态手机参数：两行控件同高、同中心线，右侧「现在」「收起」对齐右缘且热区够大；
    /// 347 / 420 宽与英 / 日长标签都不溢出。
    #[test]
    fn touch_route_params_align_and_fit_in_narrow_widths() {
        let state = RouteState {
            after: 12 * 60 + 1,
            today: true,
            params_open: true,
            ..RouteState::default()
        };
        let mut harness = ui_harness(egui::Vec2::new(347.0, 260.0), state, |ui, state| {
            controls_ui(ui, state, false, true)
        });
        harness.run();
        let texts = test_texts(harness.output());
        assert_texts_fit(&texts, 0.0, 347.0, "展开态参数 347 宽");
        let now = harness.get_by_label("现在").rect();
        let collapse = harness.get_by_label("收起").rect();
        let custom = harness.get_by_label("定制中转").rect();
        for (label, rect) in [("现在", now), ("收起", collapse), ("定制中转", custom)] {
            assert!(
                rect.height() >= theme::control_height() - 0.5,
                "「{label}」高度 {:.1} 应达到控件高度 {:.1}",
                rect.height(),
                theme::control_height()
            );
            assert!(
                rect.width() >= theme::chip_min_width() - 0.5,
                "「{label}」宽度 {:.1} 应不小于最小热区 {:.1}",
                rect.width(),
                theme::chip_min_width()
            );
        }
        assert!(
            (now.right() - collapse.right()).abs() < 1.0,
            "「现在」与「收起」应贴同一右缘对齐：{now:?} / {collapse:?}"
        );
        let find_center_y = |predicate: &dyn Fn(&str) -> bool| {
            texts
                .iter()
                .find(|text| predicate(text.galley.text()))
                .map(|text| text.visual_bounding_rect().center().y)
                .expect("应找到对应文字")
        };
        let depart_y = find_center_y(&|text| text == "出发晚于");
        let hour_y = find_center_y(&|text| text == "12");
        let minute_y = find_center_y(&|text| text == "01");
        let now_y = find_center_y(&|text| text == "现在");
        assert!(
            (depart_y - hour_y).abs() < 3.0
                && (depart_y - minute_y).abs() < 3.0
                && (depart_y - now_y).abs() < 3.0,
            "出发晚于一行控件中心应对齐：标签 {depart_y:.1}、时 {hour_y:.1}、分 {minute_y:.1}、现在 {now_y:.1}"
        );
        let wait_y = find_center_y(&|text| text == "换乘等待");
        let hours_y = find_center_y(&|text| text.starts_with("14"));
        let collapse_y = find_center_y(&|text| text == "收起");
        assert!(
            (wait_y - hours_y).abs() < 3.0 && (wait_y - collapse_y).abs() < 3.0,
            "换乘等待一行控件中心应对齐：标签 {wait_y:.1}、上限 {hours_y:.1}、收起 {collapse_y:.1}"
        );
        assert!(
            wait_y > depart_y + theme::control_height() * 0.5,
            "两行参数应上下排开"
        );

        for (locale, width) in [
            (Locale::ZhCn, 347.0),
            (Locale::En, 323.0),
            (Locale::Ja, 323.0),
        ] {
            let ctx = egui::Context::default();
            crate::fonts::install(&ctx, &[], locale);
            i18n::install(&ctx, locale, locale);
            theme::install(&ctx, theme::Pointer::Mouse);
            let mut state = RouteState {
                after: 12 * 60 + 1,
                today: true,
                params_open: true,
                ..RouteState::default()
            };
            let mut left = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 400.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            left = ui.cursor().left();
                            controls_ui(ui, &mut state, false, true);
                        },
                    );
                });
            });
            output.textures_delta.clear();
            let texts = test_texts(&output);
            assert_texts_fit(
                &texts,
                left,
                width,
                &format!("展开态参数 {locale:?} {width} 宽"),
            );
        }
    }

    /// 折叠摘要三颗 chip 达到 chip 高度 / 最小宽度，点摘要展开、点「收起」折回。
    #[test]
    fn touch_route_summary_chips_are_tappable_and_toggle() {
        let state = RouteState {
            after: 12 * 60 + 1,
            today: false,
            params_open: false,
            ..RouteState::default()
        };
        let mut harness = ui_harness(egui::Vec2::new(347.0, 200.0), state, |ui, state| {
            controls_ui(ui, state, false, true)
        });
        harness.run();
        let window = harness.get_by_label("出发晚于 12:01").rect();
        let wait = harness.get_by_label("换乘等待 ≤ 14 时").rect();
        let custom = harness.get_by_label("定制中转").rect();
        for (label, rect) in [
            ("出发晚于 12:01", window),
            ("换乘等待 ≤ 14 时", wait),
            ("定制中转", custom),
        ] {
            assert!(
                rect.height() >= theme::chip_height() - 0.5,
                "摘要 chip「{label}」高度 {:.1} 应达到 chip 高度 {:.1}",
                rect.height(),
                theme::chip_height()
            );
            assert!(
                rect.width() >= theme::chip_min_width() - 0.5,
                "摘要 chip「{label}」宽度 {:.1} 应不小于最小热区 {:.1}",
                rect.width(),
                theme::chip_min_width()
            );
        }
        let texts = test_texts(harness.output());
        assert_texts_fit(&texts, 0.0, 347.0, "摘要态 347 宽");
        assert!(
            harness.query_by_label("出发晚于").is_none(),
            "摘要态默认不铺开参数行"
        );
        harness.get_by_label("出发晚于 12:01").click();
        harness.run();
        assert!(harness.state().params_open, "点摘要 chip 应展开参数");
        assert!(
            harness.query_by_label("换乘等待").is_some(),
            "展开后应画出换乘等待行"
        );
        harness.get_by_label("收起").click();
        harness.run();
        assert!(!harness.state().params_open, "点收起应折回摘要");
        assert!(harness.query_by_label("出发晚于 12:01").is_some());
    }
}
