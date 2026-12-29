//! 中转换乘：在离线时刻表上搜「起点 → 若干中转站 → 终点」的可行行程。
//!
//! 输入见 [`TransferQuery`]：起点 / 终点的车站集合、首段出发日期与最早出发时刻、
//! 最大换乘次数、换乘时间窗与全程上限；每一程还可以用 [`LegFilter`] 约束车次等级、
//! 车次号、到发钟点与席别。输出见 [`TransferPlan`]，**按首段发车时间升序**。
//! 换乘次数由调用方给（`0` 只查直达），不是按「一次中转」写死的。
//!
//! 本模块只查库、只读、不联网；同城展开仍由调用方用 [`Db::same_city_selection`]
//! 解析好再传进来，跨站换乘只在这里按 `same_city_members` 判断。
//!
//! # 时间口径
//!
//! 全程用「相对查询日 00:00 的绝对分钟」`abs` 串起来，不比较 `HH:MM` 字符串，
//! 也不读 `stops.day`（那一列记的是**到站**日，23:57 到、00:08 发的停站，
//! 发车已经进了下一天）：
//!
//! - 首段：`abs` 就是首段的钟点，出发日期恒为 `query.date`，不早于 `depart_after`，
//!   也不往后顺延——查询日期就是这一天。
//! - 后续段：本站发车日期由 `abs` 的整天部分算出，车次的**始发日期**再用
//!   [`date::day_index`] 从累计分钟倒推（[`date::origin_ymd`] 的口径），
//!   拿去判开行；开行周期导致停开时就往后顺延一天，直到超出等待上限。
//! - 到达：`arr_abs = dep_abs + (到达累计分钟 - 发车累计分钟)`。同一趟车的
//!   停站先后有序，所以这个差值就是这一段在途时间，跨天已经含在里面。
//!
//! # 为什么不是把两次直达查询拼起来
//!
//! 分别查 `起点 → 中转站` 与 `中转站 → 终点` 只能证明两段各自存在，不能证明
//! 第一段到得比第二段发车早、等得够久、两段在各自那天都开行。这里的连接
//! 条件全部落在上面的绝对时间与开行判定上。
//!
//! # 搜索方式
//!
//! 分轮（第 k 轮 = 已乘 k 段）做标签扩散：
//!
//! 1. 第一次转移查询时把 `stations` / `trains` / `stops` 读进内存建一张
//!    「车站 → 当日发车」的索引（约 200k 停站、5 MB 上下），之后每轮只在内存里跑，
//!    不再回 SQL 做多表 join；
//! 2. 先用「结构性可达集」剪枝：`near[j]` = 再坐 j 段（或更少）能到终点的车站集合，
//!    第 k 段的下车站必须落在 `near[max_legs - k]` 里；跨站换乘时同城车站算进来；
//! 3. 每个（车站，已乘段数）按**首段发车小时**分档保留最早到达的标签（档内最多 3 个），
//!    同一个车站重复到达且不更早的直接丢掉；回到已经过的车站、回到出发站的直接丢掉；
//!    不按全站只留最早 3 条——否则从枢纽一早有好几趟车时，后面的首段根本不被展开；
//! 4. 到终点的标签即为方案，最后按首段发车时间排序，按「车次串 + 起终点 + 发到时刻」
//!    去重（同一对车换个中转站只留一条），再按首段收一遍、截断。
//!
//! 只有各段都**开行**的组合才会返回：中转方案是「真能坐」的行程，中途停开的
//! 组合拼不成行程（直达查询里的「未开行」分组是时刻表视图，不适用于这里）。
//!
//! # 性能
//!
//! 本机（23k 趟车 / 212k 停站）release 构建实测：首次查询要建图，约 145 ms
//! （其中 85 ms 是 SQLite 扫 `stops`），之后一次换乘约 15 ms、两次约 45 ms、
//! 三次约 115 ms（北京 → 上海，取 20～100 条）。建好的图跟着 [`Db`] 走，
//! 换数据版本要重新 `Db::open`，图自然重建。
//!
//! # 票价
//!
//! 这里不算票价：每段都带着 `train_index` 与上下车站，调用方按需自己调
//! [`Db::fare`]，本地票价也只是参考价，不能当成联程票价。

use std::collections::HashMap;

use jiff::civil::Date;
use rusqlite::Connection;

use crate::filter::TrainClass;
use crate::{Db, TrainRule, date};

/// 一天的分分母数。
const DAY: i64 = 24 * 60;

/// 两段之间默认的最短换乘时间（分钟，含边界）。
pub const DEFAULT_MIN_WAIT: i64 = 10;

/// 默认的换乘等待上限（分钟）：`TransferQuery::max_wait` 为 `None` 时用它，正好一天。
///
/// 因此默认允许过夜换乘；想只看当天就把它压到几小时。
pub const DEFAULT_MAX_WAIT: i64 = DAY;

/// 默认的全程耗时上限（分钟）：`TransferQuery::max_total` 为 `None` 时用它，三天。
///
/// 影响搜索范围，也影响末段能顺延几天。
pub const DEFAULT_MAX_TOTAL: i64 = 3 * DAY;

/// 最大换乘次数的上界。
///
/// 再多就不是中转而是绕路了，搜索范围也会随段数明显变大；超过按这个值算。
pub const MAX_TRANSFERS: usize = 5;

/// 每个（车站，已乘段数、首段发车小时档）最多保留几个标签。
///
/// 留多个是为了「快车到得早」之外还能看到别的接续：同一个档里只留最早的一条，
/// 后面的车次就只能在更慢的路径上出现。取 3 是对结果多样性与耗时的折中。
const LABELS_PER_BUCKET: usize = 3;

/// 标签分档宽度（分钟）：按**首段发车时刻**的小时分档。
///
/// 不能按车站只留全局最早的几条：市域 / 城际枢纽一早有好几趟去同一换乘站的车，
/// 全局只留 3 条会把下午出发的首段全剪掉，路线视图只剩早上两三条方案。
const LABEL_BUCKET_MIN: i64 = 60;

/// 每个（车站，已乘段数）的标签总数上限，防止首段在枢纽站铺出整天几十条。
const LABELS_PER_STATION_MAX: usize = 24;

/// 开行周期表最多往后顺延几天（防脏数据把循环拖长）。
const MAX_RULE_DAYS: i64 = 32;

/// 日期表至少往前留几天：跨零点的停站要按 `day_index` 倒推回查询日之前。
const YMD_BACK_MIN: i64 = 8;

/// 日期表往前最多留几天（防脏数据把表撑大）。
const YMD_BACK_MAX: i64 = 64;

/// 一天内的发车 / 到达钟点窗口（分辨率到分钟，含两端）。
///
/// 字段是当天分钟数（`0..=1440`，`1440` 表示 24:00）。`from <= to` 时匹配
/// `from <= 钟点 <= to`；`from > to` 时表示跨午夜，匹配 `钟点 >= from` 或
/// `钟点 <= to`。超出范围的字段按边界截断。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockWindow {
    /// 起始钟点（当天分钟，含）。
    pub from: i64,
    /// 结束钟点（当天分钟，含）。
    pub to: i64,
}

impl ClockWindow {
    /// 按起止分钟造一个窗口；两端都会截断到 `0..=1440`。
    pub fn new(from: i64, to: i64) -> Self {
        Self {
            from: from.clamp(0, DAY),
            to: to.clamp(0, DAY),
        }
    }

    /// 某个钟点（当天分钟，自动按一天取模）是否落在窗口里。
    pub fn contains(&self, minutes: i64) -> bool {
        let clock = minutes.rem_euclid(DAY);
        let from = self.from.clamp(0, DAY);
        let to = self.to.clamp(0, DAY);
        if from <= to {
            clock >= from && clock <= to
        } else {
            clock >= from || clock <= to
        }
    }
}

/// 一程行程的约束条件，放在 [`TransferQuery::leg_filters`] 里按乘车顺序生效。
///
/// 所有字段留空表示不限。过滤在搜索剪枝之前执行：不满足条件的车次不会进入
/// 标签队列，也不会占用 `limit`、每首程配额或按小时分档的名额。
#[derive(Clone, Debug, Default)]
pub struct LegFilter {
    /// 只允许这些车次等级；空表示不限。
    ///
    /// 按上车站显示车次的字头判定（[`TrainClass`]）；纯数字车次没有字母字头，
    /// 列表非空时不会命中。
    pub classes: Vec<TrainClass>,
    /// 只允许这些车次号；空表示不限。
    ///
    /// 不区分大小写，匹配上车站显示车次、车次全名（含 `/`）以及 `/` 拆开的每一段。
    pub codes: Vec<String>,
    /// 这一程上车站的发车钟点窗口；`None` 表示不限。
    pub depart: Option<ClockWindow>,
    /// 这一程下车站的到达钟点窗口；`None` 表示不限。
    pub arrive: Option<ClockWindow>,
    /// 至少具备其中一种席别（`seat_mask` 与它按位与非零）；`None` 表示不限。
    pub seat_mask: Option<i64>,
}

impl LegFilter {
    /// 车次本身的属性（等级 / 车次号 / 席别）是否满足这一程的限制。
    fn matches_train(&self, graph: &RideGraph, train_pos: u32, board_stop: usize) -> bool {
        let train = &graph.trains[train_pos as usize];
        if let Some(required) = self.seat_mask
            && train.seat_mask & required == 0
        {
            return false;
        }
        let display = graph.display_ref(train_pos, board_stop);
        if !self.classes.is_empty() {
            let Some(class) =
                TrainClass::from_code(display).or_else(|| TrainClass::from_code(&train.code))
            else {
                return false;
            };
            if !self.classes.contains(&class) {
                return false;
            }
        }
        self.codes.is_empty() || code_matches(&self.codes, display, &train.code)
    }
}

/// 中转换乘查询的输入。
#[derive(Clone, Debug)]
pub struct TransferQuery {
    /// 出发站集合（`station_index`）。
    ///
    /// 同城模糊搜索由调用方先展开（[`Db::same_city_selection`]），这里不再解析站名。
    pub from_indices: Vec<i64>,
    /// 到达站集合（`station_index`），口径同上。
    pub to_indices: Vec<i64>,
    /// 首段的出发日期（**站点日期**，不是车次始发日期）。
    pub date: Date,
    /// 首段最早发车时刻（当天分钟数，0 起）：这天更早的车次不出现。
    pub depart_after: i64,
    /// 最大换乘次数：`0` 只查直达，`1` 查一次换乘，……上限见 [`MAX_TRANSFERS`]。
    pub max_transfers: usize,
    /// 最少换乘几次才收进结果（默认 `0`，即直达也要）。
    ///
    /// 只想看「真的换乘」的方案时设为 `1`：直达已经有站站查询那一路，重复收进来
    /// 既会跟那边打架，也会把 `limit` 占掉。
    pub min_transfers: usize,
    /// 最短换乘时间（分钟，含边界）：同站换乘也按它。
    pub min_wait: i64,
    /// 同城异站换乘的最短等待（分钟，含边界）；`None` 时与 [`min_wait`](Self::min_wait) 相同。
    ///
    /// 只约束上下车站不同的换乘，同站换乘仍看 `min_wait`。跨站要留出换乘路程时设它。
    pub cross_min_wait: Option<i64>,
    /// 最长换乘时间（分钟，含边界）；`None` 用 [`DEFAULT_MAX_WAIT`]。
    pub max_wait: Option<i64>,
    /// 全程耗时上限（分钟）；`None` 用 [`DEFAULT_MAX_TOTAL`]。
    pub max_total: Option<i64>,
    /// 只允许在这些车站中转（`station_index`）；`None` 不限。
    ///
    /// 按**到达**的中转站判定；跨站换乘时换乘上车站可以不是它。
    pub mid_filter: Option<Vec<i64>>,
    /// 允许同城异站换乘（默认只在同一个车站换）。
    pub allow_cross_station: bool,
    /// 允许连着两段坐同一趟车（默认不允许：同车能直达就不该当中转）。
    pub allow_same_train: bool,
    /// 最多返回几套方案。
    pub limit: usize,
    /// 同一趟行程只留一条：上车站、下车站、发车与到达时刻、坐的车次串都相同，
    /// 只是换了中转站（`Z135` 换 `Z105` 在宝鸡 / 甘谷 / 哈密都成立）时留一条。
    ///
    /// 一次换乘里这种重复能占三到六成（本机实测：京沪 35%、京西 37%、
    /// 穗乌 61%、蓉齐 40%）；它们只是在哪儿等车不一样，不算「被截断」。
    /// 留哪条：少跨站 → 最短换乘更从容 → 车次与站序定序。
    pub dedupe_train_sets: bool,
    /// 同一条首段（车次 + 上车站）最多留几套；`0` 表示不限。
    ///
    /// 默认 3：同一趟车往后能接的车往往有十几趟，不限制的话列表会被
    /// 「同一条首段 + 不同接续」占满，晚一点发车但更快的方案反而看不到。
    pub max_per_first_leg: usize,
    /// 每一程的过滤条件，按乘车顺序（下标 `0` 是首程）；长度不足或 `None` 表示该程不限。
    ///
    /// 例如一次换乘只要「第二程是普速、18:00 以后发车」：
    /// 把 `leg_filters[1]` 设为 `Some(LegFilter { classes: vec![TrainClass::Regular],
    /// depart: Some(ClockWindow::new(18 * 60, 24 * 60)), ..LegFilter::default() })`。
    pub leg_filters: Vec<Option<LegFilter>>,
}

impl TransferQuery {
    /// 按默认值建一次查询：首段当天 00:00 之后、一次换乘、等 10 分钟起、
    /// 最多 3 天、同站换乘、不重复坐同一趟车、返回 20 条且同一首段最多 3 套。
    pub fn new(from_indices: &[i64], to_indices: &[i64], date: Date) -> Self {
        Self {
            from_indices: from_indices.to_vec(),
            to_indices: to_indices.to_vec(),
            date,
            depart_after: 0,
            max_transfers: 1,
            min_transfers: 0,
            min_wait: DEFAULT_MIN_WAIT,
            cross_min_wait: None,
            max_wait: None,
            max_total: None,
            mid_filter: None,
            allow_cross_station: false,
            allow_same_train: false,
            limit: 20,
            max_per_first_leg: 3,
            dedupe_train_sets: true,
            leg_filters: Vec::new(),
        }
    }
}

/// 换乘方案里的一段乘车。
#[derive(Clone, Debug)]
pub struct TransferLeg {
    /// 车次下标（跳详情 / 算票价用）。
    pub train_index: i64,
    /// `trains.train` 全名（可能带 `/`，如 `Z322/Z323`）。
    pub code: String,
    /// 这一段的**上车站**显示的车次。
    pub display_train: String,
    /// 车型名。
    pub kind: String,
    /// 车次始发站。
    pub first: String,
    /// 车次终到站。
    pub last: String,
    /// 这一段的实际乘车站。
    pub from_station: String,
    /// 乘车站的 `station_index`（算票价用）。
    pub from_station_index: i64,
    /// 这一段的实际下车站。
    pub to_station: String,
    /// 下车站的 `station_index`。
    pub to_station_index: i64,
    /// 上车站发车时刻（`HH:MM`）。
    pub depart: String,
    /// 下车站到达时刻（`HH:MM`）。
    pub arrive: String,
    /// 上车站发车累计分钟（从车次始发日 0 点起算）。
    pub depart_min: i64,
    /// 下车站到达累计分钟（同上）。
    pub arrive_min: i64,
    /// 上车站的日历日期。
    pub depart_date: Date,
    /// 下车站的日历日期。
    pub arrive_date: Date,
    /// 上车站发车相对查询日 00:00 的绝对分钟。
    pub depart_abs: i64,
    /// 下车站到达相对查询日 00:00 的绝对分钟。
    pub arrive_abs: i64,
    /// 这一段的里程。
    pub km: i64,
    /// 开行区间首日（`YYYYMMDD`）。
    pub date_from: i64,
    /// 开行区间末日（`YYYYMMDD`）。
    pub date_to: i64,
    /// `train_rules` 的行号；老数据没有这一列时是 `None`。
    pub rule_index: Option<i64>,
    /// 席别掩码（`trains.seat_mask`）：判这一趟有没有某个席别，算参考价要用。
    ///
    /// 与站站结果行上的 `OdResult::seat_mask` 同源，调用方按同一套位判断，
    /// 两处才不会对同一趟车给出不同的「最低价」。
    pub seat_mask: i64,
}

impl TransferLeg {
    /// 这一段的历时（分钟）。
    pub fn duration_min(&self) -> i64 {
        (self.arrive_abs - self.depart_abs).max(0)
    }
}

/// 一处换乘：上一段下车、下一段上车。
#[derive(Clone, Debug)]
pub struct TransferPoint {
    /// 上一段的下车站。
    pub arrive_station: String,
    /// 上一段下车站的 `station_index`。
    pub arrive_station_index: i64,
    /// 下一段的上车站（同城异站时与 `arrive_station` 不同）。
    pub board_station: String,
    /// 下一段上车站的 `station_index`。
    pub board_station_index: i64,
    /// 到达相对查询日 00:00 的绝对分钟。
    pub arrive_abs: i64,
    /// 下一段发车相对查询日 00:00 的绝对分钟。
    pub depart_abs: i64,
    /// 在这里等了多久（分钟）。
    pub wait_min: i64,
    /// 是不是在同一个车站换乘。
    pub same_station: bool,
}

/// 一套换乘方案：`legs` 依次相接，`legs.len() - 1` 就是换乘次数。
#[derive(Clone, Debug)]
pub struct TransferPlan {
    /// 各段乘车，按先后顺序。
    pub legs: Vec<TransferLeg>,
    /// 各段之间的换乘（比 `legs` 少一条）。
    pub points: Vec<TransferPoint>,
    /// 首段发车相对查询日 00:00 的绝对分钟（排序键）。
    pub depart_abs: i64,
    /// 末段到达相对查询日 00:00 的绝对分钟。
    pub arrive_abs: i64,
    /// 全程耗时（分钟）：从首段发车到末段到达。
    pub total_min: i64,
    /// 全程里程。
    pub total_km: i64,
}

impl TransferPlan {
    /// 换乘次数（`legs.len() - 1`）。
    pub fn transfers(&self) -> usize {
        self.legs.len().saturating_sub(1)
    }

    /// 各次换乘里最短的等待（分钟）；直达为 0。
    pub fn min_wait(&self) -> i64 {
        self.points
            .iter()
            .map(|point| point.wait_min)
            .min()
            .unwrap_or(0)
    }

    /// 各次换乘里最长的等待（分钟）；直达为 0。
    pub fn max_wait(&self) -> i64 {
        self.points
            .iter()
            .map(|point| point.wait_min)
            .max()
            .unwrap_or(0)
    }
}

impl Db {
    /// 中转换乘查询：见 [`TransferQuery`]。
    ///
    /// 返回 `(方案, 是否被截断)`：方案按首段发车时间升序，`truncated` 表示还有方案
    /// 没返回（被 `limit` 或首段去重挡掉了）。第一次调用要建全库停站图（约 140 ms），
    /// 之后复用。
    pub fn transfer_search(
        &self,
        query: &TransferQuery,
    ) -> rusqlite::Result<(Vec<TransferPlan>, bool)> {
        if query.limit == 0 || query.from_indices.is_empty() || query.to_indices.is_empty() {
            return Ok((Vec::new(), false));
        }
        let graph = self.ride_graph()?;
        let cross: &[Vec<u32>] = if query.allow_cross_station {
            &graph.cross
        } else {
            &[]
        };
        Ok(search(graph, query, cross))
    }

    /// 中转换乘用的全库停站图，第一次查询时建好，之后复用。
    fn ride_graph(&self) -> rusqlite::Result<&RideGraph> {
        if let Some(graph) = self.ride_graph.get() {
            return Ok(graph);
        }
        let graph = RideGraph::load(&self.conn)?;
        let _ = self.ride_graph.set(graph);
        Ok(self.ride_graph.get().expect("刚写入的停站图"))
    }
}

/// 全库停站图：一趟车按站序排好的停站，加上「车站 → 发车」索引。
pub(crate) struct RideGraph {
    /// `station_index` -> 内部下标用的车站表。
    stations: Vec<StationSlot>,
    /// `station_index` -> 内部下标。
    by_index: HashMap<i64, u32>,
    /// 车次行。
    trains: Vec<TrainRow>,
    /// 每趟车的停站，按站序。
    stops: Vec<Vec<Stop>>,
    /// `station_index` 下标 -> 该站发车，按钟点排序。
    boards: Vec<Vec<Board>>,
    /// 非默认显示车次的字符串表（`Stop::display` 指向它）。
    displays: Vec<String>,
    /// 停站最晚落在车次的第几天减一：日期表要往前留这么多天。
    back_days: i64,
    /// 每个车站可以换乘的同城车站（含自身以外的成员）；建图时从 `same_city_members` 一次读好。
    cross: Vec<Vec<u32>>,
}

/// 车站表的一行。
struct StationSlot {
    index: i64,
    name: String,
}

/// 车次表的一行（只留转移查询要用的列）。
struct TrainRow {
    index: i64,
    code: String,
    kind: String,
    first: String,
    last: String,
    date_from: i64,
    date_to: i64,
    rule_index: Option<i64>,
    rule: TrainRule,
    seat_mask: i64,
}

/// 一趟车的一个停站。
#[derive(Clone, Copy)]
struct Stop {
    /// 车站内部下标。
    station: u32,
    /// 到达累计分钟（从车次始发日 0 点起算）。
    arrive: i32,
    /// 发车累计分钟。
    depart: i32,
    /// 累计里程。
    km: i32,
    /// 显示车次在 [`RideGraph::displays`] 里的下标；`u32::MAX` 表示用全名 `/` 前第一段。
    display: u32,
}

/// 某站的一次发车（指向某趟车的某个停站）。
#[derive(Clone, Copy)]
struct Board {
    /// `RideGraph::trains` 下标。
    train: u32,
    /// `RideGraph::stops[train]` 里的停站下标。
    stop: u16,
    /// 当天钟点（分钟）。
    clock: u16,
}

impl RideGraph {
    /// 把主表读进内存。
    fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut stations = Vec::with_capacity(4096);
        let mut by_index = HashMap::with_capacity(4096);
        {
            let mut stmt =
                conn.prepare("SELECT station_index, station FROM stations ORDER BY station_index")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let index: i64 = row.get(0)?;
                by_index.insert(index, stations.len() as u32);
                stations.push(StationSlot {
                    index,
                    name: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                });
            }
        }

        let mut rules = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT rule_index, period, mask FROM train_rules")
            && let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    int(row, 0)?,
                    TrainRule {
                        period: int(row, 1)?,
                        mask: int(row, 2)?,
                    },
                ))
            })
        {
            for row in rows.flatten() {
                rules.insert(row.0, row.1);
            }
        }

        let mut trains = Vec::with_capacity(16_384);
        let mut train_slot = HashMap::with_capacity(16_384);
        {
            let mut stmt = conn.prepare(
                "SELECT train_index, train, type, first_station, last_station,
                        date_from, date_to, rule_index, seat_mask
                 FROM trains ORDER BY train_index",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                train_slot.insert(row.get::<_, i64>(0)?, trains.len() as u32);
                let rule_index: Option<i64> = row.get(7)?;
                let rule = rule_index
                    .and_then(|index| rules.get(&index).copied())
                    .unwrap_or(TrainRule::always());
                trains.push(TrainRow {
                    index: row.get(0)?,
                    code: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    kind: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    first: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    last: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    date_from: int(row, 5)?,
                    date_to: int(row, 6)?,
                    rule_index,
                    rule,
                    seat_mask: int(row, 8)?,
                });
            }
        }

        // 停站按车次分组：行按 (车次, 站序) 排好，所以直接往对应的车里追加。
        // `display_train` 走 `get_ref`：这一列绝大多数是空串，逐行 `String` 分配太浪费。
        let mut displays = Vec::new();
        let mut display_ids: HashMap<String, u32> = HashMap::new();
        let mut stops: Vec<Vec<Stop>> = (0..trains.len()).map(|_| Vec::with_capacity(8)).collect();
        {
            let mut stmt = conn.prepare(
                "SELECT train_index, station_index, arrive_min, depart_min, km, display_train
                 FROM stops ORDER BY train_index, seq",
            )?;
            let mut rows = stmt.query([])?;
            let mut current: Option<(i64, u32)> = None;
            while let Some(row) = rows.next()? {
                let train_index: i64 = row.get(0)?;
                let slot = match current {
                    Some((index, slot)) if index == train_index => slot,
                    _ => {
                        let Some(&slot) = train_slot.get(&train_index) else {
                            continue;
                        };
                        current = Some((train_index, slot));
                        slot
                    }
                };
                let station_index: i64 = row.get(1)?;
                let station = match by_index.get(&station_index) {
                    Some(&station) => station,
                    None => {
                        // `stations` 里没有这个站（数据异常）：补一个空名站，别把停站丢了。
                        by_index.insert(station_index, stations.len() as u32);
                        stations.push(StationSlot {
                            index: station_index,
                            name: String::new(),
                        });
                        stations.len() as u32 - 1
                    }
                };
                let display = match row.get_ref(5)? {
                    rusqlite::types::ValueRef::Text(bytes) if !bytes.is_empty() => {
                        // 绝大多数停站的显示车次都是同一个字符串：先借 `&str` 查表，
                        // 只有新出现的写法才分配一次。
                        let lookup = match std::str::from_utf8(bytes) {
                            Ok(text) => display_ids.get(text).copied(),
                            Err(_) => None,
                        };
                        match lookup {
                            Some(id) => id,
                            None => {
                                let text = match std::str::from_utf8(bytes) {
                                    Ok(text) => text.to_owned(),
                                    Err(_) => String::from_utf8_lossy(bytes).into_owned(),
                                };
                                let id = displays.len() as u32;
                                display_ids.insert(text.clone(), id);
                                displays.push(text);
                                id
                            }
                        }
                    }
                    _ => u32::MAX,
                };
                stops[slot as usize].push(Stop {
                    station,
                    arrive: int(row, 2)?.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    depart: int(row, 3)?.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    km: int(row, 4)?.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    display,
                });
            }
        }

        let back_days = stops
            .iter()
            .flatten()
            .map(|stop| date::day_index(i64::from(stop.depart)) - 1)
            .max()
            .unwrap_or(0)
            .clamp(YMD_BACK_MIN, YMD_BACK_MAX);

        let mut boards: Vec<Vec<Board>> =
            (0..stations.len()).map(|_| Vec::with_capacity(8)).collect();
        for (train, rows) in stops.iter().enumerate() {
            for (stop, row) in rows.iter().enumerate() {
                let depart = i64::from(row.depart);
                boards[row.station as usize].push(Board {
                    train: train as u32,
                    stop: stop as u16,
                    clock: (depart - date::day_start(depart)).clamp(0, DAY - 1) as u16,
                });
            }
        }
        for station in &mut boards {
            station.sort_unstable_by_key(|board| (board.clock, board.train));
        }

        let cross = load_cross_groups(conn, &by_index, stations.len());
        Ok(Self {
            stations,
            by_index,
            trains,
            stops,
            boards,
            displays,
            back_days,
            cross,
        })
    }

    /// `station_index` -> 内部下标。
    fn slot(&self, station_index: i64) -> Option<u32> {
        self.by_index.get(&station_index).copied()
    }

    /// 站名（内部下标）。
    fn name(&self, slot: u32) -> &str {
        self.stations
            .get(slot as usize)
            .map_or("", |station| station.name.as_str())
    }

    /// 停站的上车站显示车次（借用版，过滤热路径不分配字符串）。
    fn display_ref(&self, train: u32, stop: usize) -> &str {
        let row = &self.stops[train as usize][stop];
        if row.display == u32::MAX {
            let code = &self.trains[train as usize].code;
            code.split('/').next().unwrap_or(code)
        } else {
            self.displays
                .get(row.display as usize)
                .map(String::as_str)
                .unwrap_or("")
        }
    }

    /// 停站的上车站显示车次。
    fn display(&self, train: u32, stop: usize) -> String {
        self.display_ref(train, stop).to_owned()
    }
}

/// 每个车站可以换乘的同城车站（含自身以外的成员）；老库没有同城表时全空。
fn load_cross_groups(
    conn: &Connection,
    by_index: &HashMap<i64, u32>,
    station_count: usize,
) -> Vec<Vec<u32>> {
    let mut groups: HashMap<i64, Vec<i64>> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT group_id, station_index FROM same_city_members")
        && let Ok(rows) = stmt.query_map([], |row| Ok((int(row, 0)?, int(row, 1)?)))
    {
        for row in rows.flatten() {
            groups.entry(row.0).or_default().push(row.1);
        }
    }
    let mut union: HashMap<i64, Vec<i64>> = HashMap::new();
    for members in groups.values() {
        for &station in members {
            let entry = union.entry(station).or_default();
            for &other in members {
                if other != station && !entry.contains(&other) {
                    entry.push(other);
                }
            }
        }
    }
    if union.is_empty() {
        return vec![Vec::new(); station_count];
    }
    let mut out: Vec<Vec<u32>> = vec![Vec::new(); station_count];
    for (&station_index, members) in &union {
        let Some(&slot) = by_index.get(&station_index) else {
            continue;
        };
        out[slot as usize] = members
            .iter()
            .filter_map(|&index| by_index.get(&index).copied())
            .collect();
    }
    out
}

/// 查询上下文 + 搜索状态。
struct Search<'a> {
    graph: &'a RideGraph,
    query: &'a TransferQuery,
    min_wait: i64,
    cross_min_wait: i64,
    max_wait: i64,
    max_total: i64,
    /// 最多乘几段（换乘次数 + 1）。
    max_legs: usize,
    /// 最少乘几段才收进结果。
    min_legs: u8,
    from_slots: Vec<u32>,
    from_set: Vec<bool>,
    to_set: Vec<bool>,
    mid: Option<Vec<bool>>,
    /// 换乘可用的同城车站（含自身）；空表示不跨站。
    cross: &'a [Vec<u32>],
    /// 日期表：下标 `offset + ymd_base` 对应「查询日 + offset 天」。
    ymd: Vec<i64>,
    ymd_base: i64,
    arena: Vec<Label>,
    results: Vec<u32>,
}

/// 去重时的候选：一条结果的车次串签名与比较用的成本。
struct DedupeCandidate {
    /// 结果标签号。
    id: u32,
    /// 起点站、终点站、段数、各段车次。
    signature: Vec<u32>,
    /// 跨站换乘次数。
    cross: usize,
    /// 最短换乘等待。
    min_wait: i64,
}

/// 搜索过程中的一条「已经到达某站」的状态。
#[derive(Clone, Copy)]
struct Label {
    /// 到达的车站内部下标。
    station: u32,
    /// 到达相对查询日 00:00 的绝对分钟。
    arr_abs: i64,
    /// 这一段的发车绝对分钟。
    dep_abs: i64,
    /// 首段的发车绝对分钟（排序键）。
    start_abs: i64,
    /// 已经乘了几段。
    legs: u8,
    /// 乘坐的车次（[`RideGraph::trains`] 下标）。
    train: u32,
    /// 上车站的停站下标。
    board: u16,
    /// 下车站的停站下标。
    alight: u16,
    /// 上一条标签；`u32::MAX` 表示这是首段。
    parent: u32,
}

/// 转移查询的纯搜索部分（不碰 SQL），测试直接调它。
fn search(
    graph: &RideGraph,
    query: &TransferQuery,
    cross: &[Vec<u32>],
) -> (Vec<TransferPlan>, bool) {
    let Some(search) = Search::new(graph, query, cross) else {
        return (Vec::new(), false);
    };
    let mut search = search;
    search.run();
    search.finish()
}

impl<'a> Search<'a> {
    fn new(graph: &'a RideGraph, query: &'a TransferQuery, cross: &'a [Vec<u32>]) -> Option<Self> {
        let from_slots: Vec<u32> = query
            .from_indices
            .iter()
            .filter_map(|&index| graph.slot(index))
            .collect();
        let to_slots: Vec<u32> = query
            .to_indices
            .iter()
            .filter_map(|&index| graph.slot(index))
            .collect();
        if from_slots.is_empty() || to_slots.is_empty() || query.limit == 0 {
            return None;
        }

        let size = graph.stations.len();
        let mut from_set = vec![false; size];
        for &slot in &from_slots {
            from_set[slot as usize] = true;
        }
        let mut to_set = vec![false; size];
        for &slot in &to_slots {
            to_set[slot as usize] = true;
            // `from` 与 `to` 重叠时（同城查询里可能），别把终点当成「回到出发站」跳过。
            from_set[slot as usize] = false;
        }

        let mid = query.mid_filter.as_ref().map(|list| {
            let mut allowed = vec![false; size];
            for &index in list {
                if let Some(slot) = graph.slot(index) {
                    allowed[slot as usize] = true;
                }
            }
            allowed
        });

        let min_wait = query.min_wait.max(0);
        let cross_min_wait = query.cross_min_wait.unwrap_or(min_wait).max(0);
        let max_wait = query.max_wait.unwrap_or(DEFAULT_MAX_WAIT).max(min_wait);
        let max_total = query.max_total.unwrap_or(DEFAULT_MAX_TOTAL).max(0);
        let max_day = max_total / DAY + 3;
        let ymd_base = graph.back_days;
        let mut ymd = Vec::new();
        for offset in -ymd_base..=max_day {
            ymd.push(shift(query.date, offset));
        }

        Some(Self {
            graph,
            query,
            min_wait,
            cross_min_wait,
            max_wait,
            max_total,
            max_legs: query.max_transfers.min(MAX_TRANSFERS) + 1,
            min_legs: (query.min_transfers.min(query.max_transfers) + 1) as u8,
            from_slots,
            from_set,
            to_set,
            mid,
            cross,
            ymd,
            ymd_base,
            arena: Vec::new(),
            results: Vec::new(),
        })
    }

    fn run(&mut self) {
        let near = self.near_sets();
        let size = self.graph.stations.len();
        let mut frontier: Vec<Vec<u32>> = vec![Vec::new(); size];
        for leg in 1..=self.max_legs {
            let allowed = self.allowed_set(&near, leg);
            let mut next: Vec<Vec<u32>> = vec![Vec::new(); size];
            if leg == 1 {
                for index in 0..self.from_slots.len() {
                    let slot = self.from_slots[index];
                    self.first_leg(slot, &allowed, &mut next);
                }
            } else {
                let cross = self.cross;
                for (station, labels) in frontier.iter().enumerate() {
                    if labels.is_empty() {
                        continue;
                    }
                    let station = station as u32;
                    let members: &[u32] = cross.get(station as usize).map_or(&[], Vec::as_slice);
                    for &label in labels {
                        self.expand(label, station, &allowed, &mut next);
                        for &board_slot in members {
                            if board_slot != station {
                                self.expand(label, board_slot, &allowed, &mut next);
                            }
                        }
                    }
                }
            }
            frontier = next;
        }
    }

    /// 排序、按首段收一遍、截断，最后按标签链还原方案。
    fn finish(mut self) -> (Vec<TransferPlan>, bool) {
        let mut ids = std::mem::take(&mut self.results);
        let labels = &self.arena;
        ids.sort_by(|&left, &right| {
            let (left, right) = (&labels[left as usize], &labels[right as usize]);
            left.start_abs
                .cmp(&right.start_abs)
                .then_with(|| left.arr_abs.cmp(&right.arr_abs))
                .then_with(|| left.legs.cmp(&right.legs))
        });

        if self.query.dedupe_train_sets {
            ids = self.collapse_train_sets(ids);
        }

        let cap = self.query.max_per_first_leg;
        let mut per_first: HashMap<(u32, u16), usize> = HashMap::new();
        let mut kept = Vec::new();
        let mut truncated = false;
        for id in ids {
            if kept.len() >= self.query.limit {
                truncated = true;
                break;
            }
            if cap > 0 {
                let key = self.first_leg_key(id);
                let count = per_first.entry(key).or_default();
                if *count >= cap {
                    truncated = true;
                    continue;
                }
                *count += 1;
            }
            kept.push(id);
        }
        let plans = kept
            .into_iter()
            .map(|id| self.build_plan(id))
            .collect::<Vec<_>>();
        (plans, truncated)
    }

    /// 方案首段的 (车次, 上车站) —— 首段去重要用。
    fn first_leg_key(&self, id: u32) -> (u32, u16) {
        let mut label = self.arena[id as usize];
        while label.parent != u32::MAX {
            label = self.arena[label.parent as usize];
        }
        (label.train, label.board)
    }

    /// 同一趟行程只留一条：留哪条见 [`Search::prefer_candidate`]。
    ///
    /// 只比 (发车, 到达, 段数) 都相同的记录：排序后它们挨在一起，扫一遍就能分组，
    /// 不用给每条结果算散列。
    fn collapse_train_sets(&self, ids: Vec<u32>) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::with_capacity(ids.len());
        let mut index = 0;
        while index < ids.len() {
            let head = self.arena[ids[index] as usize];
            let mut end = index + 1;
            while end < ids.len() {
                let other = self.arena[ids[end] as usize];
                if other.start_abs != head.start_abs
                    || other.arr_abs != head.arr_abs
                    || other.legs != head.legs
                {
                    break;
                }
                end += 1;
            }
            let mut groups: Vec<DedupeCandidate> = Vec::new();
            for &id in &ids[index..end] {
                let candidate = self.dedupe_candidate(id);
                match groups
                    .iter_mut()
                    .find(|other| other.signature == candidate.signature)
                {
                    Some(best) => {
                        let replace = self.prefer_candidate(&candidate, best);
                        if replace {
                            *best = candidate;
                        }
                    }
                    None => groups.push(candidate),
                }
            }
            out.extend(groups.iter().map(|candidate| candidate.id));
            index = end;
        }
        out
    }

    /// 一条结果去重用的签名与成本（一次链走法算完）。
    fn dedupe_candidate(&self, id: u32) -> DedupeCandidate {
        let chain = self.chain_of(id);
        let first = *chain.first().expect("标签链非空");
        let last = *chain.last().expect("标签链非空");
        // 起点、终点、段数、车次串：四项都相同就是同一趟行程，只是换乘站不同。
        let mut signature = Vec::with_capacity(chain.len() + 3);
        signature.push(self.board_station(&first));
        signature.push(self.alight_station(&last));
        signature.push(chain.len() as u32);
        signature.extend(chain.iter().map(|label| label.train));
        let (cross, min_wait) = self.transfer_cost(&chain);
        DedupeCandidate {
            id,
            signature,
            cross,
            min_wait,
        }
    }

    /// 同一趟行程里留哪条：少跨站 → 最短换乘更从容 → 车次与站序定序。
    ///
    /// 两条只是换乘站不同（车的坐法、到发时刻都一样），所以先比换乘方便程度；
    /// 最后一步是为了同一输入总是给出同一条。
    fn prefer_candidate(&self, candidate: &DedupeCandidate, best: &DedupeCandidate) -> bool {
        if candidate.cross != best.cross {
            return candidate.cross < best.cross;
        }
        if candidate.min_wait != best.min_wait {
            return candidate.min_wait > best.min_wait;
        }
        self.leg_keys(candidate.id) < self.leg_keys(best.id)
    }

    /// 一条结果的 (车次, 上车站序, 下车站序) 序列，只用来定序。
    fn leg_keys(&self, id: u32) -> Vec<(u32, u16, u16)> {
        self.chain_of(id)
            .iter()
            .map(|label| (label.train, label.board, label.alight))
            .collect()
    }

    /// 第 `leg` 段允许的下车站集合。
    ///
    /// 这一段之后还要换 `max_legs - leg` 次，所以下车站必须在「换这么多次能到终点」
    /// 的集合里；不是最后一段时还要满足调用方的中转站限制。
    fn allowed_set(&self, near: &[Vec<bool>], leg: usize) -> Vec<bool> {
        let mut allowed = near[near.len() - leg].clone();
        if leg < self.max_legs
            && let Some(mid) = &self.mid
        {
            for (allowed, &mid) in allowed.iter_mut().zip(mid.iter()) {
                *allowed &= mid;
            }
        }
        allowed
    }

    /// `near[j]` = 换 `j` 次以内能到终点的车站集合（`near[0]` 就是终点集合）。
    ///
    /// 只看停站先后、不看时刻，属于结构性剪枝：真的能成行的方案，每一段的下车
    /// 站一定在里面。`near[j]` 要含 `near[j-1]`，否则「少换一次也能到」的车站
    /// 会在多段的搜索里被误剪。
    fn near_sets(&self) -> Vec<Vec<bool>> {
        let size = self.graph.stations.len();
        let mut levels = vec![self.to_set.clone()];
        while levels.len() < self.max_legs {
            let mut cur = vec![false; size];
            {
                let prev = &levels[levels.len() - 1];
                for stops in &self.graph.stops {
                    let mut later = false;
                    for stop in stops.iter().rev() {
                        if later {
                            cur[stop.station as usize] = true;
                        }
                        if prev[stop.station as usize] {
                            later = true;
                        }
                    }
                }
                for (cur, &prev) in cur.iter_mut().zip(prev.iter()) {
                    *cur |= prev;
                }
            }
            self.widen_groups(&mut cur);
            levels.push(cur);
        }
        levels
    }

    /// 把同城车站并进可达集：跨站换乘时，中转站自己没有直达终点的车，
    /// 只要同城伙伴有，它也是可用中转站。
    fn widen_groups(&self, set: &mut [bool]) {
        if self.cross.is_empty() {
            return;
        }
        loop {
            let mut changed = false;
            let snapshot = set.to_vec();
            for station in 0..snapshot.len() {
                let group = &self.cross[station];
                let reachable = snapshot[station]
                    || group
                        .iter()
                        .any(|&member| snapshot.get(member as usize).copied().unwrap_or(false));
                if !reachable {
                    continue;
                }
                for member in std::iter::once(station as u32).chain(group.iter().copied()) {
                    if let Some(flag) = set.get_mut(member as usize)
                        && !*flag
                    {
                        *flag = true;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// 第 `index` 程（0 起）的过滤条件。
    fn leg_filter(&self, index: usize) -> Option<&'a LegFilter> {
        self.query.leg_filters.get(index).and_then(Option::as_ref)
    }

    /// 首段：只在这一天、这个时刻之后。
    fn first_leg(&mut self, board_slot: u32, allowed: &[bool], next: &mut [Vec<u32>]) {
        let graph = self.graph;
        let after = self.query.depart_after.rem_euclid(DAY);
        let filter = self.leg_filter(0);
        let boards = &graph.boards[board_slot as usize];
        for (lo, hi) in window_ranges(boards, after, DAY - 1) {
            for board in &boards[lo..hi] {
                if let Some(filter) = filter {
                    if !filter.matches_train(graph, board.train, board.stop as usize) {
                        continue;
                    }
                    if filter
                        .depart
                        .is_some_and(|window| !window.contains(i64::from(board.clock)))
                    {
                        continue;
                    }
                }
                let train = &graph.trains[board.train as usize];
                let board_stop = &graph.stops[board.train as usize][board.stop as usize];
                // 首段不往后顺延：查询日期就是首段出发日期。
                let origin = self.ymd_at(-(date::day_index(i64::from(board_stop.depart)) - 1));
                if !self.running(train, origin) {
                    continue;
                }
                self.ride(
                    None,
                    board.train,
                    board.stop as usize,
                    i64::from(board.clock),
                    allowed,
                    next,
                );
            }
        }
    }

    /// 从一条已到达的状态继续换乘。
    fn expand(&mut self, parent: u32, board_slot: u32, allowed: &[bool], next: &mut [Vec<u32>]) {
        let graph = self.graph;
        let label = self.arena[parent as usize];
        // 同城异站换乘可以要求更长的路程等待；同站仍按 `min_wait`。
        let wait = if board_slot == label.station {
            self.min_wait
        } else {
            self.cross_min_wait
        };
        let ready = label.arr_abs + wait;
        // 等待上限算的是「到达 → 下一段发车」，不是从 `ready` 起算。
        let latest = (label.arr_abs + self.max_wait).min(label.start_abs + self.max_total);
        if latest < ready {
            return;
        }
        let prev_train = if self.query.allow_same_train {
            None
        } else {
            Some(label.train)
        };
        // 当前已乘 `label.legs` 段，下一段的 0 起下标就是 `label.legs`。
        let filter = self.leg_filter(usize::from(label.legs));
        let boards = &graph.boards[board_slot as usize];
        for (lo, hi) in window_ranges(boards, ready, latest) {
            for board in &boards[lo..hi] {
                if Some(board.train) == prev_train {
                    continue;
                }
                if let Some(filter) = filter {
                    if !filter.matches_train(graph, board.train, board.stop as usize) {
                        continue;
                    }
                    if filter
                        .depart
                        .is_some_and(|window| !window.contains(i64::from(board.clock)))
                    {
                        continue;
                    }
                }
                let train = &graph.trains[board.train as usize];
                let board_stop = &graph.stops[board.train as usize][board.stop as usize];
                let Some(dep_abs) = self.earliest_departure(
                    train,
                    board_stop,
                    i64::from(board.clock),
                    ready,
                    latest,
                ) else {
                    continue;
                };
                self.ride(
                    Some(parent),
                    board.train,
                    board.stop as usize,
                    dep_abs,
                    allowed,
                    next,
                );
            }
        }
    }

    /// 从 `board` 站上车之后，枚举所有可用的下车站。
    fn ride(
        &mut self,
        parent: Option<u32>,
        train_pos: u32,
        board: usize,
        dep_abs: i64,
        allowed: &[bool],
        next: &mut [Vec<u32>],
    ) {
        let graph = self.graph;
        let stops = &graph.stops[train_pos as usize];
        let board_stop = &stops[board];
        let depart = i64::from(board_stop.depart);
        let (start_abs, legs, deadline) = match parent {
            Some(parent) => {
                let label = self.arena[parent as usize];
                (
                    label.start_abs,
                    label.legs + 1,
                    label.start_abs + self.max_total,
                )
            }
            None => (dep_abs, 1, dep_abs + self.max_total),
        };
        let arrive_filter = self
            .leg_filter(usize::from(legs) - 1)
            .and_then(|filter| filter.arrive);

        for (position, alight) in stops.iter().enumerate().skip(board + 1) {
            let arr_abs = dep_abs + (i64::from(alight.arrive) - depart);
            if arr_abs > deadline {
                // 同一趟车越往后到得越晚，后面的都不用看了。
                break;
            }
            if arrive_filter.is_some_and(|window| !window.contains(arr_abs)) {
                continue;
            }
            let station = alight.station;
            if station == board_stop.station
                || !allowed[station as usize]
                || self.from_set[station as usize]
            {
                continue;
            }
            let label = Label {
                station,
                arr_abs,
                dep_abs,
                start_abs,
                legs,
                train: train_pos,
                board: board as u16,
                alight: position as u16,
                parent: parent.unwrap_or(u32::MAX),
            };
            if self.to_set[station as usize] {
                if legs >= self.min_legs {
                    let id = self.push(label);
                    self.results.push(id);
                }
                continue;
            }
            if self.visited(parent, station) {
                continue;
            }
            self.offer(label, next);
        }
    }

    /// 这条路径上是不是已经过这个车站（防止绕圈）。
    fn visited(&self, parent: Option<u32>, station: u32) -> bool {
        let mut current = parent;
        while let Some(id) = current {
            let label = self.arena[id as usize];
            if label.station == station {
                return true;
            }
            current = (label.parent != u32::MAX).then_some(label.parent);
        }
        false
    }

    /// 收进下一轮：同一站按首段发车小时分档，档内只留最早到的几条。
    ///
    /// 先做支配剔除（更晚发车、更早到达的标签支配另一条），再管档内与总上限；
    /// 这样既能留住各时段的首段，又不会让同一小时里的同款路径把队列撑爆。
    fn offer(&mut self, label: Label, next: &mut [Vec<u32>]) {
        let arena = &self.arena;
        let slots = &mut next[label.station as usize];
        if slots.iter().any(|&id| {
            let other = &arena[id as usize];
            other.arr_abs == label.arr_abs
                || (other.start_abs >= label.start_abs
                    && other.arr_abs <= label.arr_abs
                    && other.legs <= label.legs)
        }) {
            return;
        }
        slots.retain(|&id| {
            let other = &arena[id as usize];
            !(label.start_abs >= other.start_abs
                && label.arr_abs <= other.arr_abs
                && label.legs <= other.legs)
        });
        let bucket_of = |id: u32| arena[id as usize].start_abs.div_euclid(LABEL_BUCKET_MIN);
        let bucket = label.start_abs.div_euclid(LABEL_BUCKET_MIN);
        let mut same_bucket = 0usize;
        let mut worst: Option<(usize, (i64, u32))> = None;
        for (position, &id) in slots.iter().enumerate() {
            if bucket_of(id) != bucket {
                continue;
            }
            same_bucket += 1;
            let key = (arena[id as usize].arr_abs, id);
            if worst.is_none_or(|(_, worst_key)| key > worst_key) {
                worst = Some((position, key));
            }
        }
        if same_bucket >= LABELS_PER_BUCKET {
            let Some((position, _)) = worst else {
                unreachable!("same_bucket 计数非零时必有最差标签");
            };
            if arena[slots[position] as usize].arr_abs <= label.arr_abs {
                return;
            }
            slots.remove(position);
        }
        if slots.len() >= LABELS_PER_STATION_MAX {
            // 总上限到了：从最挤的档里删掉到得最晚的那条，让各时段都留着种子。
            // 单站最多留几十条，固定小数组计数，省得每次溢出都建一个 HashMap。
            let mut buckets = [(0i64, 0usize); LABELS_PER_STATION_MAX + 1];
            let mut used = 0usize;
            for &id in slots.iter() {
                let candidate = bucket_of(id);
                if let Some(entry) = buckets[..used]
                    .iter_mut()
                    .find(|entry| entry.0 == candidate)
                {
                    entry.1 += 1;
                } else {
                    buckets[used] = (candidate, 1);
                    used += 1;
                }
            }
            let crowded = *buckets[..used]
                .iter()
                .max_by_key(|&&(bucket, count)| (count, std::cmp::Reverse(bucket)))
                .map(|entry| &entry.0)
                .unwrap_or(&bucket);
            if let Some(victim) = slots
                .iter()
                .enumerate()
                .filter(|&(_, &id)| bucket_of(id) == crowded)
                .max_by_key(|&(_, &id)| (arena[id as usize].arr_abs, id))
                .map(|(position, _)| position)
            {
                slots.remove(victim);
            }
        }
        let id = self.push(label);
        let position = slots.partition_point(|&id| self.arena[id as usize].arr_abs < label.arr_abs);
        slots.insert(position, id);
    }

    fn push(&mut self, label: Label) -> u32 {
        let id = self.arena.len() as u32;
        self.arena.push(label);
        id
    }

    /// 这趟车在 `clock` 这个钟点上，从 `ready` 之后最早能开出的绝对分钟。
    ///
    /// `board` 的停站可能落在车次的第 2、3 天，所以要按站点日期倒推始发日期再判
    /// 开行；停开就往后顺延一天，超过 `latest` 或顺延太多次就放弃。
    fn earliest_departure(
        &self,
        train: &TrainRow,
        board: &Stop,
        clock: i64,
        ready: i64,
        latest: i64,
    ) -> Option<i64> {
        let mut day = ready.div_euclid(DAY);
        if clock < ready.rem_euclid(DAY) {
            day += 1;
        }
        let index = date::day_index(i64::from(board.depart));
        let last_day = latest.div_euclid(DAY);
        let mut tries = 0;
        while day <= last_day && tries < MAX_RULE_DAYS {
            let abs = day * DAY + clock;
            if abs > latest {
                return None;
            }
            let origin = self.ymd_at(day - (index - 1));
            if self.running(train, origin) {
                return Some(abs);
            }
            day += 1;
            tries += 1;
        }
        None
    }

    /// 这趟车在 `origin` 那天开不开行（口径统一走 [`date::run_state`]）。
    fn running(&self, train: &TrainRow, origin: i64) -> bool {
        date::run_state(
            train.date_from,
            train.date_to,
            origin,
            train.rule.period,
            train.rule.mask,
        ) == date::RunState::Running
    }

    /// 相对查询日 `offset` 天那天的 `YYYYMMDD`。
    fn ymd_at(&self, offset: i64) -> i64 {
        let index = offset + self.ymd_base;
        self.ymd
            .get(index as usize)
            .copied()
            .unwrap_or_else(|| date::ymd(self.query.date))
    }

    /// 相对查询日 `abs` 分钟对应的日历日期。
    fn date_of(&self, abs: i64) -> Date {
        date::shifted(self.query.date, abs.div_euclid(DAY)).unwrap_or(self.query.date)
    }

    /// 一条结果标签的完整链条，首段在前。
    fn chain_of(&self, id: u32) -> Vec<Label> {
        let mut chain = Vec::new();
        let mut current = Some(id);
        while let Some(label_id) = current {
            let label = self.arena[label_id as usize];
            chain.push(label);
            current = (label.parent != u32::MAX).then_some(label.parent);
        }
        chain.reverse();
        chain
    }

    /// 某一段的上车站内部下标。
    fn board_station(&self, label: &Label) -> u32 {
        self.graph.stops[label.train as usize][label.board as usize].station
    }

    /// 某一段的下车站内部下标。
    fn alight_station(&self, label: &Label) -> u32 {
        self.graph.stops[label.train as usize][label.alight as usize].station
    }

    /// 一条链条的 (跨站换乘次数, 最短换乘等待)。
    fn transfer_cost(&self, chain: &[Label]) -> (usize, i64) {
        let mut cross = 0;
        let mut shortest = i64::MAX;
        for pair in chain.windows(2) {
            let (arrive, board) = (&pair[0], &pair[1]);
            if self.alight_station(arrive) != self.board_station(board) {
                cross += 1;
            }
            shortest = shortest.min(board.dep_abs - arrive.arr_abs);
        }
        // 直达没有换乘，最短等待按 0 算。
        let shortest = if shortest == i64::MAX { 0 } else { shortest };
        (cross, shortest)
    }

    /// 把一条结果标签还原成方案。
    fn build_plan(&self, id: u32) -> TransferPlan {
        let chain = self.chain_of(id);

        let mut legs = Vec::with_capacity(chain.len());
        for label in &chain {
            let train = &self.graph.trains[label.train as usize];
            let stops = &self.graph.stops[label.train as usize];
            let board = &stops[label.board as usize];
            let alight = &stops[label.alight as usize];
            legs.push(TransferLeg {
                train_index: train.index,
                code: train.code.clone(),
                display_train: self.graph.display(label.train, label.board as usize),
                kind: train.kind.clone(),
                first: train.first.clone(),
                last: train.last.clone(),
                from_station: self.graph.name(board.station).to_owned(),
                from_station_index: self.graph.stations[board.station as usize].index,
                to_station: self.graph.name(alight.station).to_owned(),
                to_station_index: self.graph.stations[alight.station as usize].index,
                depart: clock_text(i64::from(board.depart)),
                arrive: clock_text(i64::from(alight.arrive)),
                depart_min: i64::from(board.depart),
                arrive_min: i64::from(alight.arrive),
                depart_date: self.date_of(label.dep_abs),
                arrive_date: self.date_of(label.arr_abs),
                depart_abs: label.dep_abs,
                arrive_abs: label.arr_abs,
                km: i64::from(alight.km) - i64::from(board.km),
                date_from: train.date_from,
                date_to: train.date_to,
                rule_index: train.rule_index,
                seat_mask: train.seat_mask,
            });
        }

        let points = legs
            .windows(2)
            .map(|pair| {
                let (arrive, board) = (&pair[0], &pair[1]);
                TransferPoint {
                    arrive_station: arrive.to_station.clone(),
                    arrive_station_index: arrive.to_station_index,
                    board_station: board.from_station.clone(),
                    board_station_index: board.from_station_index,
                    arrive_abs: arrive.arrive_abs,
                    depart_abs: board.depart_abs,
                    wait_min: board.depart_abs - arrive.arrive_abs,
                    same_station: arrive.to_station_index == board.from_station_index,
                }
            })
            .collect();

        let first = *chain.first().expect("标签链非空");
        let last = *chain.last().expect("标签链非空");
        TransferPlan {
            depart_abs: first.dep_abs,
            arrive_abs: last.arr_abs,
            total_min: last.arr_abs - first.dep_abs,
            total_km: legs.iter().map(|leg| leg.km).sum(),
            legs,
            points,
        }
    }
}

/// 站内发车在 `[ready, latest]` 这段绝对时间里的下标区间。
///
/// 发车按钟点排序，窗口可能跨过零点，所以最多返回两段（各自左闭右开）。
fn window_ranges(boards: &[Board], ready: i64, latest: i64) -> [(usize, usize); 2] {
    let mut ranges = [(0, 0), (0, 0)];
    if boards.is_empty() || latest < ready {
        return ranges;
    }
    let first_day = ready.div_euclid(DAY);
    let last_day = latest.div_euclid(DAY);
    let start = (ready - first_day * DAY) as u16;
    let end = (latest - last_day * DAY) as u16;
    let lo = boards.partition_point(|board| board.clock < start);
    if first_day == last_day {
        ranges[0] = (lo, boards.partition_point(|board| board.clock <= end));
    } else if last_day - first_day == 1 {
        ranges[0] = (lo, boards.len());
        ranges[1] = (0, boards.partition_point(|board| board.clock <= end));
    } else {
        // 窗跨两天以上：中间那些整天全在窗口里，钟点剪不掉任何车。
        ranges[0] = (0, boards.len());
    }
    ranges
}

/// 过滤用的车次号比较：显示车次、全名与 `/` 分段都算命中，不区分大小写。
fn code_matches(wanted: &[String], display: &str, full: &str) -> bool {
    wanted.iter().any(|wanted| {
        let wanted = wanted.trim();
        !wanted.is_empty()
            && (wanted.eq_ignore_ascii_case(display.trim())
                || wanted.eq_ignore_ascii_case(full.trim())
                || full
                    .split('/')
                    .any(|part| wanted.eq_ignore_ascii_case(part.trim()))
                || display
                    .split('/')
                    .any(|part| wanted.eq_ignore_ascii_case(part.trim())))
    })
}

/// 累计分钟 → `HH:MM`（钟点）。
fn clock_text(minutes: i64) -> String {
    let clock = minutes.rem_euclid(DAY);
    format!("{:02}:{:02}", clock / 60, clock % 60)
}

/// 日期前后平移几天（超出范围时保持原样）。
fn shift(date: Date, days: i64) -> i64 {
    date::shifted(date, days)
        .map(date::ymd)
        .unwrap_or_else(|| date::ymd(date))
}

fn int(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<i64> {
    Ok(row.get::<_, Option<i64>>(index)?.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一趟车：开行区间 + 可选周期规则 + 停站 (站名, 到达累计分钟, 发车累计分钟)。
    struct Spec {
        code: &'static str,
        from: i64,
        to: i64,
        rule: Option<TrainRule>,
        stops: &'static [(&'static str, i64, i64)],
    }

    const RANGE: (i64, i64) = (20270101, 20271231);

    fn spec(code: &'static str, stops: &'static [(&'static str, i64, i64)]) -> Spec {
        Spec {
            code,
            from: RANGE.0,
            to: RANGE.1,
            rule: None,
            stops,
        }
    }

    struct Fixture {
        graph: RideGraph,
    }

    impl Fixture {
        fn at(&self, station: &str) -> i64 {
            self.graph
                .stations
                .iter()
                .find(|slot| slot.name == station)
                .unwrap_or_else(|| panic!("没有车站 {station}"))
                .index
        }

        fn search(&self, from: &[&str], to: &[&str], query: TransferQuery) -> Vec<TransferPlan> {
            let mut query = query;
            if query.from_indices.is_empty() {
                query.from_indices = from.iter().map(|name| self.at(name)).collect();
            }
            if query.to_indices.is_empty() {
                query.to_indices = to.iter().map(|name| self.at(name)).collect();
            }
            let (plans, _) = search(&self.graph, &query, &[]);
            plans
        }
    }

    fn build(specs: &[Spec]) -> Fixture {
        let mut stations: Vec<StationSlot> = Vec::new();
        let mut by_index = HashMap::new();
        let mut trains = Vec::new();
        let mut stops: Vec<Vec<Stop>> = Vec::new();

        for (position, spec) in specs.iter().enumerate() {
            let mut row = Vec::new();
            for (seq, &(name, arrive, depart)) in spec.stops.iter().enumerate() {
                let slot = match stations.iter().position(|slot| slot.name == name) {
                    Some(slot) => slot as u32,
                    None => {
                        stations.push(StationSlot {
                            index: stations.len() as i64,
                            name: name.to_owned(),
                        });
                        by_index.insert(stations.len() as i64 - 1, stations.len() as u32 - 1);
                        stations.len() as u32 - 1
                    }
                };
                row.push(Stop {
                    station: slot,
                    arrive: arrive as i32,
                    depart: depart as i32,
                    km: (seq as i32 + 1) * 100,
                    display: u32::MAX,
                });
            }
            trains.push(TrainRow {
                index: position as i64 + 1,
                code: spec.code.to_owned(),
                kind: "高速动车".to_owned(),
                first: spec
                    .stops
                    .first()
                    .map(|stop| stop.0)
                    .unwrap_or("")
                    .to_owned(),
                last: spec
                    .stops
                    .last()
                    .map(|stop| stop.0)
                    .unwrap_or("")
                    .to_owned(),
                date_from: spec.from,
                date_to: spec.to,
                rule_index: spec.rule.map(|_| position as i64 + 1),
                rule: spec.rule.unwrap_or(TrainRule::always()),
                seat_mask: 48,
            });
            stops.push(row);
        }

        let mut boards: Vec<Vec<Board>> = vec![Vec::new(); stations.len()];
        for (train, row) in stops.iter().enumerate() {
            for (position, stop) in row.iter().enumerate() {
                let depart = i64::from(stop.depart);
                boards[stop.station as usize].push(Board {
                    train: train as u32,
                    stop: position as u16,
                    clock: (depart - date::day_start(depart)) as u16,
                });
            }
        }
        for station in &mut boards {
            station.sort_by_key(|board| (board.clock, board.train));
        }

        Fixture {
            graph: RideGraph {
                stations,
                by_index,
                trains,
                stops,
                boards,
                displays: Vec::new(),
                back_days: YMD_BACK_MIN,
                cross: Vec::new(),
            },
        }
    }

    fn date() -> Date {
        Date::new(2027, 3, 1).unwrap()
    }

    /// 给某一程（0 起）挂上过滤条件，中间缺的程用 `None` 补满。
    fn with_leg_filter(mut query: TransferQuery, leg: usize, filter: LegFilter) -> TransferQuery {
        if query.leg_filters.len() <= leg {
            query.leg_filters.resize(leg + 1, None);
        }
        query.leg_filters[leg] = Some(filter);
        query
    }

    /// 甲 06:00 出发、乙 08:00 到；再接 10:00 乙 开、13:00 丙 到。
    fn two_legs() -> Fixture {
        build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
        ])
    }

    #[test]
    fn connects_two_legs_in_order() {
        let fixture = two_legs();
        let plans = fixture.search(&["甲"], &["丙"], TransferQuery::new(&[], &[], date()));
        assert_eq!(plans.len(), 1, "应有一套一次换乘方案");
        let plan = &plans[0];
        assert_eq!(plan.transfers(), 1);
        assert_eq!(plan.legs[0].code, "G1");
        assert_eq!(plan.legs[1].code, "G2");
        assert_eq!(plan.legs[0].from_station, "甲");
        assert_eq!(plan.legs[0].to_station, "乙");
        assert_eq!(plan.legs[1].from_station, "乙");
        assert_eq!(plan.legs[1].to_station, "丙");
        assert_eq!(plan.legs[0].depart, "06:00");
        assert_eq!(plan.legs[1].arrive, "13:00");
        // 08:00 到、10:00 发：等 120 分钟，全程 07:00。
        assert_eq!(plan.points[0].wait_min, 120);
        assert_eq!(plan.total_min, 420);
        assert_eq!(plan.depart_abs, 360);
        assert_eq!(plan.arrive_abs, 780);
        assert_eq!(plan.legs[0].km, 100);
        assert_eq!(plan.total_km, 200);
        assert!(plan.points[0].same_station);
        assert_eq!(plan.legs[0].depart_date, date());
        assert_eq!(plan.legs[1].arrive_date, date());
    }

    #[test]
    fn min_wait_boundary_is_inclusive() {
        let fixture = two_legs();
        // 08:00 到、10:00 发：正好等 120。
        let mut query = TransferQuery::new(&[], &[], date());
        query.min_wait = 120;
        assert_eq!(fixture.search(&["甲"], &["丙"], query).len(), 1);

        let mut query = TransferQuery::new(&[], &[], date());
        query.min_wait = 121;
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert!(plans.is_empty(), "等不够 121 分钟就不该出方案");
    }

    #[test]
    fn max_wait_boundary_is_inclusive() {
        let fixture = two_legs();
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_wait = Some(120);
        assert_eq!(fixture.search(&["甲"], &["丙"], query).len(), 1);

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_wait = Some(119);
        assert!(
            fixture.search(&["甲"], &["丙"], query).is_empty(),
            "等待超过上限就不该出方案"
        );
    }

    #[test]
    fn second_leg_cannot_leave_before_the_first_arrives() {
        // 乙 07:00 到、第二段 08:00 已开走，等不到当天，隔天又超出上限。
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 420, 420)]),
            spec("G2", &[("乙", 400, 400), ("丙", 520, 520)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_wait = Some(600);
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert!(plans.is_empty(), "第二段当天已经开走，不应硬拼");

        // 上限放宽到一天以上时，同一个方案会在次日接上（等待 +1440 分钟）。
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_wait = Some(DAY + 600);
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].points[0].wait_min, 400 + DAY - 420);
        assert_eq!(plans[0].legs[1].depart_date, date().tomorrow().unwrap());
    }

    #[test]
    fn overnight_arrival_and_departure_use_absolute_minutes() {
        // 第一段 23:00 发、次日 00:05 到乙；第二段在中转站 00:30 发（累计第 2 天）。
        let fixture = build(&[
            spec("G1", &[("甲", 1380, 1380), ("乙", 1445, 1445)]),
            spec("G2", &[("乙", 1470, 1470), ("丙", 1590, 1590)]),
        ]);
        let plans = fixture.search(&["甲"], &["丙"], TransferQuery::new(&[], &[], date()));
        assert_eq!(plans.len(), 1);
        let plan = &plans[0];
        assert_eq!(plan.legs[0].arrive_date, date().tomorrow().unwrap());
        assert_eq!(plan.legs[1].depart_date, date().tomorrow().unwrap());
        assert_eq!(plan.legs[0].depart, "23:00");
        assert_eq!(plan.legs[0].arrive, "00:05");
        assert_eq!(plan.legs[1].depart, "00:30");
        assert_eq!(plan.points[0].wait_min, 25);
        assert_eq!(plan.total_min, 1590 - 1380);
    }

    /// 停站跨零点（23:57 到、00:08 发）时，等待要按累计分钟算，不能按 `stops.day`。
    #[test]
    fn crossing_midnight_stop_keeps_the_dwell() {
        // G2 在乙：第 2 天 23:57 到、第 3 天 00:08 发，然后 02:00 到丙。
        let fixture = build(&[
            spec("G1", &[("甲", 2800, 2800), ("乙", 2877, 2877)]),
            spec(
                "G2",
                &[("丁", 2800, 2800), ("乙", 2877, 2888), ("丙", 3000, 3000)],
            ),
        ]);
        // 甲 46:40 发、乙 47:57 到，第二段 00:08（第 3 天）发：等 11 分钟。
        let plans = fixture.search(&["甲"], &["丙"], TransferQuery::new(&[], &[], date()));
        assert_eq!(plans.len(), 1, "跨零点的停站也该接得上");
        assert_eq!(plans[0].legs[1].depart, "00:08");
        assert_eq!(plans[0].points[0].wait_min, 11);
    }

    #[test]
    fn first_leg_from_an_intermediate_stop_derives_the_origin_date() {
        // 甲 在 G1 的第 2 天 07:00 发；查询日是甲的发车日，车次始发日是前一天。
        let mut first = spec(
            "G1",
            &[("丁", 360, 360), ("甲", 1800, 1800), ("乙", 1920, 1920)],
        );
        first.from = 20270228;
        let fixture = build(&[
            first,
            Spec {
                from: 20270301,
                to: 20271231,
                ..spec("G2", &[("乙", 600, 600), ("丙", 780, 780)])
            },
        ]);
        let plans = fixture.search(&["甲"], &["丙"], TransferQuery::new(&[], &[], date()));
        assert_eq!(plans.len(), 1, "始发日应当按第 2 天倒推成 02-28");
        assert_eq!(plans[0].legs[0].depart_min, 1800);

        // 开行区间从查询日算起（没有往前一天）时，这一趟按“未开行”跳过。
        let mut strict = spec(
            "G1",
            &[("丁", 360, 360), ("甲", 1800, 1800), ("乙", 1920, 1920)],
        );
        strict.from = 20270301;
        let fixture = build(&[
            strict,
            Spec {
                from: 20270301,
                to: 20271231,
                ..spec("G2", &[("乙", 600, 600), ("丙", 780, 780)])
            },
        ]);
        assert!(
            fixture
                .search(&["甲"], &["丙"], TransferQuery::new(&[], &[], date()))
                .is_empty()
        );
    }

    #[test]
    fn second_leg_slides_to_the_next_running_day() {
        // G2 隔日开行（1/3/5…），中转日 03-02 停开，只能等到 03-03。
        let mut second = spec("G2", &[("乙", 480, 480), ("丙", 660, 660)]);
        second.rule = Some(TrainRule {
            period: 2,
            mask: 0b01,
        });
        second.from = 20270301;
        let fixture = build(&[
            Spec {
                from: 20270301,
                to: 20271231,
                ..spec("G1", &[("甲", 300, 300), ("乙", 540, 540)])
            },
            second,
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_wait = Some(3 * DAY);
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "停开那天应当顺延到开行日");
        assert_eq!(plans[0].legs[1].depart_date, Date::new(2027, 3, 3).unwrap());
        assert_eq!(plans[0].points[0].wait_min, 480 + 2 * DAY - 540);
    }

    #[test]
    fn later_first_legs_survive_label_pruning() {
        // 甲→乙 上午四趟，下午还有一趟 12:00→13:00；乙→丙 14:00 开。
        // 旧口径每站只留最早 3 条标签，会在乙把下午的首段剪掉，只剩早班方案。
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 420, 420)]),
            spec("G2", &[("甲", 380, 380), ("乙", 440, 440)]),
            spec("G3", &[("甲", 400, 400), ("乙", 460, 460)]),
            spec("G4", &[("甲", 420, 420), ("乙", 480, 480)]),
            spec("G5", &[("甲", 720, 720), ("乙", 780, 780)]),
            spec("G6", &[("乙", 840, 840), ("丙", 900, 900)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_wait = Some(90);
        query.max_per_first_leg = 0;
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "下午首段不该被早班标签挤掉");
        assert_eq!(plans[0].legs[0].code, "G5");
        assert_eq!(plans[0].points[0].wait_min, 60);
    }

    #[test]
    fn departure_time_filters_the_first_leg() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("甲", 900, 900), ("乙", 1020, 1020)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.depart_after = 600;
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "早于 depart_after 的首段不该出现");
        assert_eq!(plans[0].legs[0].code, "G3");
        assert_eq!(plans[0].depart_abs, 900);
    }

    #[test]
    fn results_are_sorted_by_departure_time() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G5", &[("甲", 420, 420), ("丙", 700, 700)]),
            spec("G3", &[("甲", 900, 900), ("乙", 1020, 1020)]),
        ]);
        let plans = fixture.search(&["甲"], &["丙"], TransferQuery::new(&[], &[], date()));
        let departure: Vec<i64> = plans.iter().map(|plan| plan.depart_abs).collect();
        assert_eq!(departure, vec![360, 420, 900]);
        assert_eq!(plans[0].legs[1].code, "G2");
        assert_eq!(plans[1].transfers(), 0, "直达也应当出现");
    }

    #[test]
    fn transfer_limit_is_respected() {
        // 甲→乙→丙 要换一次；甲→丁→戊→丙 要换两次。
        let specs = [
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("甲", 360, 360), ("丁", 480, 480)]),
            spec("G4", &[("丁", 600, 600), ("戊", 720, 720)]),
            spec("G5", &[("戊", 780, 780), ("丙", 900, 900)]),
        ];
        let fixture = build(&specs);

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_transfers = 1;
        let one = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].legs[1].code, "G2");

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_transfers = 2;
        let two = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(two.len(), 2);
        // 按发车时间排序，同发车的按到达时间：先到丙的排前面。
        assert_eq!(two[0].legs[1].code, "G2");
        assert_eq!(two[1].transfers(), 2);
        assert_eq!(two[1].legs[2].code, "G5");
    }

    /// 只要「真的换乘过」的方案：直达已经有站站查询那一路，别在这里重复收一份。
    #[test]
    fn min_transfers_can_drop_direct_plans() {
        let fixture = two_legs();
        let mut query = TransferQuery::new(&[], &[], date());
        query.min_transfers = 1;
        let direct = fixture.search(&["甲"], &["乙"], query.clone());
        assert!(
            direct.is_empty(),
            "min_transfers=1 时 0 次换乘的方案不该出现"
        );

        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].transfers(), 1, "换乘过的方案照常返回");
    }

    #[test]
    fn zero_transfers_only_returns_direct_trains() {
        let fixture = two_legs();
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_transfers = 0;
        assert!(fixture.search(&["甲"], &["丙"], query).is_empty());

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_transfers = 0;
        let direct = fixture.search(&["甲"], &["乙"], query);
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].transfers(), 0);
    }

    #[test]
    fn same_train_continues_only_when_allowed() {
        // G7 一趟车停 甲→乙→丙，乙 到 480、发 500（停 20 分钟）。
        let fixture = build(&[
            spec(
                "G7",
                &[("甲", 360, 360), ("乙", 480, 500), ("丙", 660, 660)],
            ),
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.min_wait = 10;
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "默认不允许同车“中转”");
        assert_eq!(plans[0].transfers(), 0);

        let mut query = TransferQuery::new(&[], &[], date());
        query.allow_same_train = true;
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 2);
        let same = plans
            .iter()
            .find(|plan| plan.transfers() == 1)
            .expect("允许后应出现同车接续");
        assert_eq!(same.legs[0].code, "G7");
        assert_eq!(same.legs[1].code, "G7");
        assert_eq!(same.points[0].wait_min, 20);
    }

    #[test]
    fn cross_station_transfer_needs_the_switch() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙东", 600, 600), ("丙", 780, 780)]),
        ]);
        let from = vec![fixture.at("甲")];
        let to = vec![fixture.at("丙")];
        let mut query = TransferQuery::new(&from, &to, date());
        let (plans, _) = search(&fixture.graph, &query, &[]);
        assert!(plans.is_empty(), "默认不跨站");

        // 乙 与 乙东 同城：把同城表当作「乙 可以去 乙东」喂进去。
        let mut cross = vec![Vec::new(); fixture.graph.stations.len()];
        cross[fixture.graph.slot(fixture.at("乙")).unwrap() as usize] =
            vec![fixture.graph.slot(fixture.at("乙东")).unwrap()];
        query.allow_cross_station = true;
        let (plans, _) = search(&fixture.graph, &query, &cross);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].legs[1].from_station, "乙东");
        assert!(!plans[0].points[0].same_station);
    }

    #[test]
    fn mid_filter_limits_the_transfer_station() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("甲", 360, 360), ("丁", 480, 480)]),
            spec("G4", &[("丁", 600, 600), ("丙", 780, 780)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.mid_filter = Some(vec![fixture.at("丁")]);
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].legs[0].to_station, "丁");
    }

    #[test]
    fn clock_windows_follow_normal_and_overnight_ranges() {
        let evening = ClockWindow::new(18 * 60, 24 * 60);
        assert!(evening.contains(18 * 60), "起点含在窗口里");
        assert!(evening.contains(23 * 60 + 59), "23:59 在晚间窗口里");
        assert!(!evening.contains(17 * 60 + 59), "17:59 不在晚间窗口里");
        assert!(!evening.contains(30), "00:30 不在 18:00～24:00 里");

        let overnight = ClockWindow::new(22 * 60, 2 * 60);
        assert!(overnight.contains(23 * 60), "跨午夜窗口含 23:00");
        assert!(overnight.contains(60), "跨午夜窗口含次日 01:00");
        assert!(!overnight.contains(12 * 60), "中午不在跨午夜窗口里");
    }

    #[test]
    fn leg_filters_apply_by_leg_order() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("Z1", &[("甲", 370, 370), ("乙", 490, 490)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("Z2", &[("乙", 720, 720), ("丙", 900, 900)]),
        ]);

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 0;
        query = with_leg_filter(
            query,
            1,
            LegFilter {
                classes: vec![TrainClass::Regular],
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert!(!plans.is_empty(), "普速第二程应当有方案");
        assert!(
            plans.iter().all(|plan| plan.legs[1].code == "Z2"),
            "第二程只该留下普速 Z2"
        );

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 0;
        query = with_leg_filter(
            query,
            0,
            LegFilter {
                classes: vec![TrainClass::Regular],
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert!(!plans.is_empty(), "普速首程应当有方案");
        assert!(
            plans.iter().all(|plan| plan.legs[0].code == "Z1"),
            "首程只该留下普速 Z1"
        );
    }

    /// 过滤要在搜索剪枝之前生效：非目标接续不能占掉每条首程的配额或标签名额。
    #[test]
    fn leg_filter_runs_before_result_pruning() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("乙", 610, 610), ("丙", 790, 790)]),
            spec("G4", &[("乙", 620, 620), ("丙", 800, 800)]),
            spec("G5", &[("乙", 630, 630), ("丙", 810, 810)]),
            spec("Z9", &[("乙", 1200, 1200), ("丙", 1380, 1380)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 1;
        query = with_leg_filter(
            query,
            1,
            LegFilter {
                codes: vec!["Z9".to_owned()],
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "目标车次不该被更早的接续挤掉");
        assert_eq!(plans[0].legs[1].code, "Z9");
    }

    #[test]
    fn leg_filter_codes_match_display_full_and_slash_parts() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("Z322/Z323", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("Z105", &[("乙", 700, 700), ("丙", 880, 880)]),
        ]);
        // 停站没写显示车次时，显示车次取全名 `/` 前第一段 Z322；用第二段也能查到。
        let query = with_leg_filter(
            TransferQuery::new(&[], &[], date()),
            1,
            LegFilter {
                codes: vec!["z323".to_owned()],
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "全名分段且忽略大小写应命中");
        assert_eq!(plans[0].legs[1].code, "Z322/Z323");

        let query = with_leg_filter(
            TransferQuery::new(&[], &[], date()),
            1,
            LegFilter {
                codes: vec!["Z105".to_owned()],
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].legs[1].code, "Z105");
    }

    #[test]
    fn leg_filter_depart_and_arrive_windows() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("乙", 1140, 1140), ("丙", 1320, 1320)]),
            spec("G4", &[("乙", 1200, 1200), ("丙", 1410, 1410)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 0;
        query = with_leg_filter(
            query,
            1,
            LegFilter {
                depart: Some(ClockWindow::new(18 * 60, 24 * 60)),
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 2, "晚间发车的两趟都该保留");
        assert!(plans.iter().all(|plan| plan.legs[1].depart_abs >= 18 * 60));

        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 0;
        query = with_leg_filter(
            query,
            1,
            LegFilter {
                arrive: Some(ClockWindow::new(18 * 60, 23 * 60)),
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "到达窗只留 18:00～23:00 之间到的 G3");
        assert_eq!(plans[0].legs[1].code, "G3");
    }

    #[test]
    fn leg_filter_seat_mask_requires_one_of_the_bits() {
        let mut fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("Z2", &[("乙", 700, 700), ("丙", 880, 880)]),
        ]);
        fixture.graph.trains[1].seat_mask = 48;
        fixture.graph.trains[2].seat_mask = 1;
        let query = with_leg_filter(
            TransferQuery::new(&[], &[], date()),
            1,
            LegFilter {
                seat_mask: Some(1 | 4),
                ..LegFilter::default()
            },
        );
        let plans = fixture.search(&["甲"], &["丙"], query);
        assert_eq!(plans.len(), 1, "只有带硬座 / 卧铺位的那趟符合");
        assert_eq!(plans[0].legs[1].code, "Z2");
    }

    #[test]
    fn cross_station_min_wait_only_affects_cross_transfers() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙东", 510, 510), ("丙", 690, 690)]),
            spec("G3", &[("乙", 510, 510), ("丙", 700, 700)]),
        ]);
        let mut cross = vec![Vec::new(); fixture.graph.stations.len()];
        let west = fixture.graph.slot(fixture.at("乙")).unwrap() as usize;
        let east = fixture.graph.slot(fixture.at("乙东")).unwrap() as usize;
        cross[west] = vec![east as u32];
        cross[east] = vec![west as u32];

        let mut query = TransferQuery::new(&[fixture.at("甲")], &[fixture.at("丙")], date());
        query.allow_cross_station = true;
        query.max_wait = Some(90);
        let (plans, _) = search(&fixture.graph, &query, &cross);
        assert_eq!(plans.len(), 2, "默认跨站与同站都按 10 分钟等待");

        query.cross_min_wait = Some(60);
        let (plans, _) = search(&fixture.graph, &query, &cross);
        assert_eq!(plans.len(), 1, "跨站只等 30 分钟不够，同站仍可换");
        assert_eq!(plans[0].legs[1].code, "G3");
        assert!(plans[0].points[0].same_station);
    }

    #[test]
    fn limit_truncates_and_reports_it() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("甲", 900, 900), ("乙", 1020, 1020)]),
            spec("G4", &[("乙", 1080, 1080), ("丙", 1200, 1200)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.limit = 1;
        let from = fixture.at("甲");
        let to = fixture.at("丙");
        query.from_indices = vec![from];
        query.to_indices = vec![to];
        let (plans, truncated) = search(&fixture.graph, &query, &[]);
        assert_eq!(plans.len(), 1);
        assert!(truncated, "两套方案只留一套应当报告截断");
    }

    /// 同一趟车往后能接十几趟车：默认每条首段只留 3 套，别把列表占满。
    #[test]
    fn first_leg_dedupe_keeps_the_list_useful() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("乙", 660, 660), ("丙", 840, 840)]),
            spec("G5", &[("甲", 480, 480), ("丙", 700, 700)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.limit = 10;
        let (plans, truncated) = {
            query.from_indices = vec![fixture.at("甲")];
            query.to_indices = vec![fixture.at("丙")];
            search(&fixture.graph, &query, &[])
        };
        // G1 只有 2 套接续，全留；首段去重不该把 G5 挤掉。
        assert_eq!(plans.len(), 3);
        assert!(!truncated, "没有超出 limit，不算截断");
        assert!(plans.iter().any(|plan| plan.legs[0].code == "G5"));

        let mut query = TransferQuery::new(&[], &[], date());
        query.limit = 10;
        query.max_per_first_leg = 1;
        query.from_indices = vec![fixture.at("甲")];
        query.to_indices = vec![fixture.at("丙")];
        let (plans, truncated) = search(&fixture.graph, &query, &[]);
        assert_eq!(plans.len(), 2);
        assert_eq!(
            plans
                .iter()
                .filter(|plan| plan.legs[0].code == "G1")
                .count(),
            1
        );
        assert!(truncated);
    }

    /// 同一对车换个中转站只算一条：车的坐法、到发时刻都一样，差异只在哪儿等车。
    #[test]
    fn same_trains_one_route() {
        // G1 沿 甲→乙→丙→丁 跑，G2 沿 乙→丙→丁 跑：
        // 在 乙 换或在 丙 换，坐的都是这两趟车，都是 06:00 发、13:00 到。
        let fixture = build(&[
            spec(
                "G1",
                &[
                    ("甲", 360, 360),
                    ("乙", 480, 480),
                    ("丙", 600, 600),
                    ("丁", 720, 720),
                ],
            ),
            spec(
                "G2",
                &[("乙", 500, 500), ("丙", 620, 620), ("丁", 780, 780)],
            ),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 0;
        query.limit = 10;
        let transfers =
            |plans: &Vec<TransferPlan>| plans.iter().filter(|plan| plan.transfers() == 1).count();
        let plans = fixture.search(&["甲"], &["丁"], query.clone());
        assert_eq!(transfers(&plans), 1, "同一对车的两种换乘站只留一条");
        // 同分时按站序定序：留 乙 那次（G1 的下车站序更靠前）。
        let plan = plans
            .iter()
            .find(|plan| plan.transfers() == 1)
            .expect("应当有一条换乘");
        assert_eq!(plan.points[0].arrive_station, "乙");
        assert_eq!(plan.arrive_abs, 780);

        query.dedupe_train_sets = false;
        let plans = fixture.search(&["甲"], &["丁"], query);
        assert_eq!(transfers(&plans), 2, "关掉去重后两种换乘站都在");
    }

    /// 同一对车、同样到发时，留哪条：最短换乘更从容的优先。
    #[test]
    fn longer_shortest_wait_wins_the_duplicate() {
        let fixture = build(&[
            spec(
                "G1",
                &[
                    ("甲", 360, 360),
                    ("乙", 480, 480),
                    ("丙", 600, 600),
                    ("丁", 720, 720),
                ],
            ),
            // 乙 只等 15 分，丙 等 80 分：留 丙 那条。
            spec(
                "G2",
                &[("乙", 495, 495), ("丙", 680, 680), ("丁", 780, 780)],
            ),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_per_first_leg = 0;
        let plans = fixture.search(&["甲"], &["丁"], query);
        let plan = plans
            .iter()
            .find(|plan| plan.transfers() == 1)
            .expect("应当有一条换乘");
        assert_eq!(plan.points[0].arrive_station, "丙");
        assert_eq!(plan.points[0].wait_min, 80);
    }

    /// 跨站换乘吃亏：同站换乘即使等得短也优先。
    #[test]
    fn same_station_transfer_beats_cross_station() {
        // G1 一趟车先停 乙 再停 乙东，G2 也停这两个站：几种换乘坐的都是同一对车。
        let fixture = build(&[
            spec(
                "G1",
                &[("甲", 360, 360), ("乙", 480, 480), ("乙东", 500, 500)],
            ),
            spec(
                "G2",
                &[("乙", 495, 495), ("乙东", 560, 560), ("丁", 700, 700)],
            ),
        ]);
        let mut cross = vec![Vec::new(); fixture.graph.stations.len()];
        let east = fixture.graph.slot(fixture.at("乙东")).unwrap() as usize;
        let west = fixture.graph.slot(fixture.at("乙")).unwrap() as usize;
        cross[west] = vec![east as u32];
        cross[east] = vec![west as u32];

        let mut query = TransferQuery::new(&[], &[], date());
        query.limit = 10;
        // 等待上限压到 10 小时：隔天才接上的那套不掺进来。
        query.max_wait = Some(600);
        let (plans, _) = {
            query.from_indices = vec![fixture.at("甲")];
            query.to_indices = vec![fixture.at("丁")];
            search(&fixture.graph, &query, &cross)
        };
        assert_eq!(plans.len(), 1, "同一对车只留一条");
        assert!(plans[0].points[0].same_station, "同站换乘优先于跨站");
    }

    /// 车次不同就不能合并：到发时刻一样也各算各的。
    #[test]
    fn different_trains_are_not_collapsed() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 500, 500), ("丁", 700, 700)]),
            spec("G3", &[("乙", 500, 500), ("丁", 700, 700)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.limit = 10;
        let (plans, truncated) = {
            query.from_indices = vec![fixture.at("甲")];
            query.to_indices = vec![fixture.at("丁")];
            search(&fixture.graph, &query, &[])
        };
        assert_eq!(plans.len(), 2, "两趟不同的接续车各算一条");
        assert!(!truncated);
    }

    /// 去重不算「被截断」：留下的就是用户要的那几条，没有别的方案被藏起来。
    #[test]
    fn dedupe_does_not_report_truncation() {
        let fixture = build(&[
            spec(
                "G1",
                &[
                    ("甲", 360, 360),
                    ("乙", 480, 480),
                    ("丙", 600, 600),
                    ("丁", 720, 720),
                ],
            ),
            spec(
                "G2",
                &[("乙", 500, 500), ("丙", 620, 620), ("丁", 780, 780)],
            ),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.limit = 10;
        query.max_per_first_leg = 0;
        let (plans, truncated) = {
            query.from_indices = vec![fixture.at("甲")];
            query.to_indices = vec![fixture.at("丁")];
            search(&fixture.graph, &query, &[])
        };
        assert_eq!(plans.iter().filter(|plan| plan.transfers() == 1).count(), 1);
        assert!(!truncated, "去重掉的只是同一趟行程的另一种换乘站");
    }

    /// 绕回去再出发的路径不算方案：同一个车站不能在中途出现两次。
    #[test]
    fn paths_never_revisit_a_station() {
        let fixture = build(&[
            spec("G1", &[("甲", 360, 360), ("乙", 480, 480)]),
            spec("G2", &[("乙", 600, 600), ("丙", 780, 780)]),
            spec("G3", &[("丙", 900, 900), ("乙", 1080, 1080)]),
            spec("G4", &[("乙", 400, 400), ("丁", 520, 520)]),
        ]);
        let mut query = TransferQuery::new(&[], &[], date());
        query.max_transfers = 3;
        // 等待上限压到 600 分钟：绕一圈回来赶 G4 得等到第二天，超出上限。
        query.max_wait = Some(600);
        query.from_indices = vec![fixture.at("甲")];
        query.to_indices = vec![fixture.at("丁")];
        let (plans, _) = search(&fixture.graph, &query, &[]);
        assert!(plans.is_empty(), "唯一走法要两次经过乙，应当直接排除");
    }

    #[test]
    fn unknown_or_empty_stations_return_nothing() {
        let fixture = two_legs();
        let mut query = TransferQuery::new(&[], &[], date());
        query.from_indices = vec![999];
        query.to_indices = vec![fixture.at("丙")];
        let (plans, truncated) = search(&fixture.graph, &query, &[]);
        assert!(plans.is_empty());
        assert!(!truncated);

        let query = TransferQuery::new(&[], &[], date());
        let (plans, _) = search(&fixture.graph, &query, &[]);
        assert!(plans.is_empty());
    }

    #[test]
    fn backwards_alighting_does_not_happen() {
        // G1 先停 丙 再停 乙：从甲经乙到丙不该用倒着的区间。
        let fixture = build(&[spec(
            "G1",
            &[("甲", 360, 360), ("丙", 420, 420), ("乙", 480, 480)],
        )]);
        assert!(
            fixture
                .search(&["乙"], &["丙"], TransferQuery::new(&[], &[], date()))
                .is_empty(),
            "站序在后的区间不能反向使用"
        );
    }

    /// 内存图和 `stops` 表对账：段的上下车站、时刻、站序都要一致，排序与等待也要成立。
    #[test]
    fn transfer_legs_match_the_stop_table() {
        let path = crate::test_db_path();
        let db = Db::open(&path).expect("fixture database");
        let day = date::parse_date(&db.data_date().expect("数据日期")).unwrap();
        let from = db.same_city_selection("北京").unwrap().unwrap();
        let to = db.same_city_selection("上海").unwrap().unwrap();
        let mut query = TransferQuery::new(
            &from
                .stations
                .iter()
                .map(|choice| choice.index)
                .collect::<Vec<_>>(),
            &to.stations
                .iter()
                .map(|choice| choice.index)
                .collect::<Vec<_>>(),
            day,
        );
        query.limit = 5;
        let (plans, _) = db.transfer_search(&query).unwrap();
        assert!(!plans.is_empty(), "北京→上海 应当有中转方案");

        let mut previous = i64::MIN;
        for plan in &plans {
            assert!(plan.depart_abs >= previous, "方案要按首段发车时间升序");
            previous = plan.depart_abs;
            assert_eq!(plan.total_min, plan.arrive_abs - plan.depart_abs);
            assert_eq!(
                plan.total_km,
                plan.legs.iter().map(|leg| leg.km).sum::<i64>()
            );
            for leg in &plan.legs {
                let detail = db.train_detail(leg.train_index).unwrap();
                let board = detail
                    .stops
                    .iter()
                    .find(|stop| stop.station_index == leg.from_station_index)
                    .expect("上车站应当在这趟车的停站里");
                let alight = detail
                    .stops
                    .iter()
                    .find(|stop| stop.station_index == leg.to_station_index)
                    .expect("下车站应当在这趟车的停站里");
                assert_eq!(board.depart, leg.depart, "{}", leg.code);
                assert_eq!(board.depart_min, leg.depart_min, "{}", leg.code);
                assert_eq!(alight.arrive, leg.arrive, "{}", leg.code);
                assert_eq!(alight.arrive_min, leg.arrive_min, "{}", leg.code);
                assert_eq!(alight.km - board.km, leg.km, "{}", leg.code);
                assert!(alight.seq > board.seq, "{} 的站序要往后", leg.code);
            }
            for point in &plan.points {
                assert!(point.wait_min >= query.min_wait, "换乘时间不该短于下限");
                assert_eq!(point.wait_min, point.depart_abs - point.arrive_abs);
            }
        }
    }

    /// 从临时库读整张图：覆盖 `RideGraph::load` 的列映射与显示车次兜底。
    #[test]
    fn loads_graph_from_the_database() {
        let path = std::env::temp_dir().join(format!(
            "llt-transfer-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT);
                 CREATE TABLE trains (train_index INTEGER PRIMARY KEY, train TEXT, type TEXT,
                     first_station TEXT, last_station TEXT, date_from INTEGER, date_to INTEGER,
                     rule_index INTEGER, seat_mask INTEGER);
                 CREATE TABLE stops (train_index INTEGER, seq INTEGER, station_index INTEGER,
                     arrive_min INTEGER, depart_min INTEGER, km INTEGER, display_train TEXT);
                 CREATE TABLE train_rules (rule_index INTEGER PRIMARY KEY, period INTEGER, mask INTEGER);
                 INSERT INTO stations VALUES (1, '甲'), (2, '乙'), (3, '丙');
                 INSERT INTO trains VALUES (7, 'G7/G8', '高速动车', '甲', '丙',
                     20270301, 20271231, 3, 48),
                    (8, 'G9', '动车', '乙', '丙', 20270301, 20271231, NULL, 32);
                 INSERT INTO train_rules VALUES (3, 2, 1);
                 INSERT INTO stops VALUES (7, 1, 1, 360, 360, 0, ''),
                    (7, 2, 2, 480, 480, 100, 'G8'),
                    (7, 3, 3, 780, 780, 250, ''),
                    (8, 4, 2, 600, 600, 0, ''), (8, 5, 3, 900, 900, 150, '');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let mut query = TransferQuery::new(
            &[db.station_index("乙").unwrap().unwrap()],
            &[db.station_index("丙").unwrap().unwrap()],
            date(),
        );
        query.max_transfers = 0;
        let (plans, _) = db.transfer_search(&query).unwrap();
        // 乙→丙 有 G7/G8（08:00 发）与 G9（10:00 发），按发车时间排。
        assert_eq!(plans.len(), 2);
        assert_eq!(plans[0].legs[0].code, "G7/G8");
        assert_eq!(plans[0].legs[0].depart, "08:00");
        assert_eq!(plans[1].legs[0].code, "G9");
        assert_eq!(plans[1].legs[0].depart, "10:00");
        // 停站有 display_train 时用它，空的时候用全名 `/` 前第一段。
        assert_eq!(plans[0].legs[0].display_train, "G8");
        assert_eq!(plans[1].legs[0].display_train, "G9");
        assert_eq!(plans[1].legs[0].rule_index, None);
        // 席别掩码跟着车次走，调用方算参考价时不用再查一趟库。
        assert_eq!(plans[0].legs[0].seat_mask, 48);
        assert_eq!(plans[1].legs[0].seat_mask, 32);
        assert_eq!(plans[0].legs[0].rule_index, Some(3));
        // 吉日之外的那天：G7 隔日开行，03-02 停开，只剩 G9。
        let mut query = query.clone();
        query.date = Date::new(2027, 3, 2).unwrap();
        let (plans, _) = db.transfer_search(&query).unwrap();
        assert_eq!(plans.len(), 1, "隔日停开的那天不该出现 G7");
        assert_eq!(plans[0].legs[0].code, "G9");
        drop(db);
        let _ = std::fs::remove_file(&path);
    }
}
