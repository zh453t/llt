//! 站站在线查询：12306 实时票价 / 余票，以及在线独有车次补录。
//!
//! 只在用户打开「在线查询」时工作；打开后票价和余票都只信在线结果，
//! 查不到的席别 / 行显示 `—`，不再回落到本地票价表。
//! 同一站对的本地结果里，12306 有而本地没有的车次会补成新行（见 `app::od_online_rows`）；
//! 「本地有、在线没有」的车次补查列车状态，明确不开行的移入不开行组。
//! 一个站对只发一次请求，worker 串行执行并留出间隔，避免打爆 12306；
//! 普通失败按 `FAIL_TTL` 自动重试，12306 明确拒绝的那一天（超出预售期，
//! `lltnet::Error::deterministic`）不重试，只留手动「重试」。
//!
//! 同一日期内站对集合是**增量生效**的：切视图 / 切排序只会多排几个站对，
//! 不会把已到的结果和飞行中的请求作废（只有换日期才换代）——路线视图按票价排时
//! 会随数据到达调整候选卡，靠的就是这条。
//!
//! 数据源统一为 `lltnet::Client::tickets`：它返回的 `yp_info_new` 是实时
//! 票价，`*_num` 是余票，票价不再走公布价接口。二者口径一致，悬停里直接显示价格。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use jiff::civil::Date;
use llt_i18n::{Key as TrKey, Locale, text as ui_text};
use lltdb::OdResult;
use lltdb::date::{from_ymd, origin_ymd};
use lltnet::{FareSlot, OnlineTicket, SeatClass, StationCodes, TicketBoard, TrainStatus};

use crate::fares::{self, StalePair};
use crate::i18n;

/// 在线查询的缓存时间。
const CACHE_TTL: Duration = Duration::from_secs(60);
/// 列车状态缓存时间（状态变化不频繁，避免每次刷新都补查）。
const STATUS_TTL: Duration = Duration::from_secs(300);
/// 失败后多久内不再自动重试。
const FAIL_TTL: Duration = Duration::from_secs(30);
/// 一次同步最多排队的站对数（模糊查询可能命中很多站对）。
const MAX_PAIRS: usize = 12;
/// worker 两次请求之间的间隔。
const REQUEST_GAP: Duration = Duration::from_millis(400);
/// 默认并发 worker 数：2 个能把网络等待叠起来（请求速率不变）；再多收益递减。
const DEFAULT_WORKERS: usize = 2;
/// 最多几个 worker：再多只是在等闸，还占连接。
const MAX_WORKERS: usize = 4;

/// 落盘的节流间隔：填充过程中不必每查到几个站对就往盘上写一次。
const FLUSH_EVERY: Duration = Duration::from_secs(3);

/// 在线查询的缓存键。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// 查询侧的出发站；同城查询时是组内代表站。
    pub from: String,
    /// 查询侧的到达站；同城查询时是组内代表站。
    pub to: String,
    /// 站站页查询日期。
    pub date: Date,
}

/// 一个席位的一档在线价。
#[derive(Clone, Debug)]
pub struct SeatFare {
    /// 命中的席别（用于悬停显示「二等座」而不是列头的「硬座」）。
    pub seat: SeatClass,
    /// 价格，单位「角」。
    pub price: i64,
    /// 余票原文；接口不返回时为 `None`。
    pub count: Option<String>,
}

/// 映射到站站四列的在线票价。
#[derive(Clone, Debug, Default)]
pub struct OnlineFare {
    /// 硬座 / 二等座。
    pub hard: Option<SeatFare>,
    /// 软座 / 一等座。
    pub soft: Option<SeatFare>,
    /// 硬卧。
    pub hard_sleeper: Option<SeatFare>,
    /// 软卧 / 动卧。
    pub soft_sleeper: Option<SeatFare>,
    /// 没有对应列、但接口给了价的席别（商务座 / 特等座等），只放在悬停里。
    pub extra: Vec<SeatFare>,
}

impl OnlineFare {
    /// 从余票接口的一趟车取四列实时价与余票。
    pub fn from_ticket(ticket: &OnlineTicket) -> Self {
        let slot = |slot: FareSlot| {
            let (seat, price) = ticket.price_for_slot(slot)?;
            Some(SeatFare {
                seat,
                price,
                count: ticket.count(seat).map(str::to_owned),
            })
        };
        let extra = SeatClass::ALL
            .iter()
            .copied()
            .filter(|seat| seat.slot().is_none())
            .filter_map(|seat| {
                ticket.price_tenths(seat).map(|price| SeatFare {
                    seat,
                    price,
                    count: ticket.count(seat).map(str::to_owned),
                })
            })
            .collect();
        Self {
            hard: slot(FareSlot::Hard),
            soft: slot(FareSlot::Soft),
            hard_sleeper: slot(FareSlot::HardSleeper),
            soft_sleeper: slot(FareSlot::SoftSleeper),
            extra,
        }
    }

    /// 四列里至少有一个价；只有商务座等附加席别时票价列显示 `—`。
    pub fn has_price(&self) -> bool {
        self.hard.is_some()
            || self.soft.is_some()
            || self.hard_sleeper.is_some()
            || self.soft_sleeper.is_some()
    }

    /// 硬座 / 二等座价格（角）。
    pub fn hard_price(&self) -> Option<i64> {
        self.hard.as_ref().map(|seat| seat.price)
    }

    /// 软座 / 一等座价格（角）。
    pub fn soft_price(&self) -> Option<i64> {
        self.soft.as_ref().map(|seat| seat.price)
    }

    /// 硬卧价格（角）；在线接口只有一个价，不分上中下。
    pub fn hard_sleeper_price(&self) -> Option<i64> {
        self.hard_sleeper.as_ref().map(|seat| seat.price)
    }

    /// 软卧价格（角）；在线接口只有一个价，不分上下铺。
    pub fn soft_sleeper_price(&self) -> Option<i64> {
        self.soft_sleeper.as_ref().map(|seat| seat.price)
    }
}

/// 站站结果一行的在线数据：票价视图与余票原文都在这一份里。
#[derive(Clone, Debug)]
pub struct OnlineRow {
    /// 四列票价视图。
    pub fare: OnlineFare,
    /// 12306 的车次原文，余票列直接用它。
    pub ticket: OnlineTicket,
}

/// 把接口返回的一整板车次收成「车次号 → 一行在线数据」。
fn rows_from_board(board: TicketBoard) -> HashMap<String, OnlineRow> {
    board
        .trains
        .into_iter()
        .map(|ticket| {
            let code = ticket.code.clone();
            (
                code,
                OnlineRow {
                    fare: OnlineFare::from_ticket(&ticket),
                    ticket,
                },
            )
        })
        .collect()
}

/// 按车次号取一行；大小写不敏感，兼容本地方案后缀（`G532B` / `G1015C`）与
/// 方向写法 `Z132/Z133` 这些写法。
fn find_row<'a>(rows: &'a HashMap<String, OnlineRow>, code: &str) -> Option<&'a OnlineRow> {
    rows.get(code)
        .or_else(|| rows.get(lltnet::base_code(code)))
        .or_else(|| {
            rows.iter()
                .find(|(key, _)| lltnet::code_matches(code, key))
                .map(|(_, row)| row)
        })
}

/// 列车状态接口只能问一个车次号：取出发站显示的那个、空时退回全名，
/// 去掉本地数据的方案后缀与 `/` 后的另一方向（12306 只认 `G532`，查 `G532B` 会说未查到）。
fn status_code(hit: &OdResult) -> &str {
    let code = if hit.display_train.is_empty() {
        &hit.code
    } else {
        &hit.display_train
    };
    lltnet::query_code(code)
}

/// 列车状态接口按「乘车日期」查：跨天车用实际出发日期，而不是站站页的查询日期。
fn status_date(date: Date, hit: &OdResult) -> Date {
    from_ymd(origin_ymd(date, hit.depart_day())).unwrap_or(date)
}

struct Entry {
    at: Instant,
    /// 查到这一份的墙钟时间（unix 秒）：盘上记录用，`Instant` 跨进程没意义。
    fetched_at: i64,
    data: Result<HashMap<String, OnlineRow>, Failure>,
}

/// 一次失败：给界面看的文案 + 重发同样的条件还有没有意义。
#[derive(Clone)]
struct Failure {
    message: String,
    /// 确定性失败（12306 不卖这一天 / 车站没电报码）：不按 `FAIL_TTL` 自动重排。
    deterministic: bool,
}

impl Failure {
    fn new(error: lltnet::Error, locale: Locale) -> Self {
        Self {
            deterministic: error.deterministic(),
            message: error.message(locale),
        }
    }

    /// 线程已退出 / 数据库没打开这类本地故障。
    fn local(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            deterministic: false,
        }
    }
}

/// 缓存条目现在该不该重新排队。
///
/// 成功按 `CACHE_TTL` 过期；普通失败按 `FAIL_TTL` 自动重试；确定性失败
/// （12306 就不卖这一天）永远不自动重排，等用户点「重试」。
fn entry_due(entry: &Entry, now: Instant) -> bool {
    match &entry.data {
        Ok(_) => now.duration_since(entry.at) >= CACHE_TTL,
        Err(failure) if failure.deterministic => false,
        Err(_) => now.duration_since(entry.at) >= FAIL_TTL,
    }
}

/// 补查「本地有、在线 leftTicket 没返回」的列车状态键。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct StatusKey {
    date: Date,
    from: String,
    to: String,
    code: String,
}

struct StatusEntry {
    at: Instant,
    result: Result<TrainStatus, String>,
}

enum Job {
    Pair { generation: u64, key: Key },
    Status { generation: u64, key: StatusKey },
}

impl Job {
    /// 这个 job 是在哪一代排进去的。
    fn generation(&self) -> u64 {
        match self {
            Self::Pair { generation, .. } | Self::Status { generation, .. } => *generation,
        }
    }
}

/// 一次在线查询的身份：起终站 + 日期。
///
/// **换它才换代**。键集合的增减（切视图、切排序、按票价排时多要几张卡）只做增量，
/// 已到的结果和飞行中的请求都不作废；换了起终站 / 日期，旧结果对新查询没有意义，
/// 换代后 worker 连排队中的旧 job 都直接跳过（连请求都不发）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryId {
    /// 查询的出发站（同城组内的实际站名）。
    pub from: String,
    /// 查询的到达站。
    pub to: String,
    /// 查询日期。
    pub date: Date,
}

/// 这个 job 是不是已经被淘汰了（排进去之后又换了一轮查询）。
///
/// 淘汰的 job 不再发请求、也不占 `REQUEST_GAP`：换了起终站之后旧的 12 个站对如果还
/// 一个个跑完，新查询要干等十来秒。
fn stale_job(generation: u64, current: u64) -> bool {
    generation != current
}

enum Msg {
    Pair {
        generation: u64,
        key: Key,
        result: Result<HashMap<String, OnlineRow>, Failure>,
    },
    Status {
        generation: u64,
        key: StatusKey,
        result: Result<TrainStatus, String>,
    },
}

/// 站站在线查询管理器：缓存 + 单 worker。
#[derive(Default)]
pub struct OnlineQueries {
    tx: Option<Sender<Job>>,
    rx: Option<Receiver<Msg>>,
    generation: Arc<AtomicU64>,
    current: u64,
    entries: HashMap<Key, Entry>,
    requested: HashSet<Key>,
    /// 补查的列车状态缓存（只对 leftTicket 没返回的本地车次）。
    status_entries: HashMap<StatusKey, StatusEntry>,
    status_requested: HashSet<StatusKey>,
    /// 同城查询的站名归一：站名 → 组内代表站。
    ///
    /// 12306 的余票接口按**城市**返回（查北京丰台→上海松江，返回的仍是
    /// 北京各站→上海各站的整板车次），所以同一组站只查一次，缓存键用代表站。
    aliases: HashMap<String, String>,
    /// 当前这一轮查询（起终站 + 日期）；`None` 表示还没查过。
    query: Option<QueryId>,
    /// 这一轮要查的站对（已去重）；与 `requested` / `entries` 一起决定排哪些。
    active_keys: Vec<Key>,
    /// 盘上的陈旧站对（这一轮还没查到的才能用）；见 `fares` 子模块。
    stale: HashMap<Key, StalePair>,
    /// 有新的查询结果还没落盘；以及上次落盘的时间（节流）。
    dirty: bool,
    flushed_at: Option<Instant>,
    /// 落盘失败只说一次（与配置写失败同一个口径）。
    fares_warning: Option<String>,
    overflow: usize,
    last_success: Option<Instant>,
    last_error: Option<Failure>,
}

impl OnlineQueries {
    /// 换库 / 重开库时清空全部状态并停掉 worker。
    pub fn reset(&mut self) {
        self.tx = None;
        self.rx = None;
        self.entries.clear();
        self.requested.clear();
        self.status_entries.clear();
        self.status_requested.clear();
        self.aliases.clear();
        self.query = None;
        self.active_keys.clear();
        self.overflow = 0;
        self.last_success = None;
        self.last_error = None;
        self.next_generation();
    }

    /// 查询条件变了：旧结果作废，但保留已缓存的数据。
    pub fn cancel(&mut self) {
        if self.query.is_none()
            && self.active_keys.is_empty()
            && self.requested.is_empty()
            && self.status_requested.is_empty()
        {
            return;
        }
        self.requested.clear();
        self.status_requested.clear();
        self.query = None;
        self.active_keys.clear();
        self.overflow = 0;
        self.next_generation();
    }

    /// 显式重试：丢掉缓存，下一次同步重新排队。
    pub fn retry(&mut self) {
        self.entries.clear();
        self.status_entries.clear();
        self.cancel();
        self.last_error = None;
    }

    /// 每帧收 worker 的结果。
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    let at = Instant::now();
                    match msg {
                        Msg::Pair {
                            generation,
                            key,
                            result,
                        } => {
                            if generation != self.current {
                                continue;
                            }
                            self.requested.remove(&key);
                            match result {
                                Ok(board) => {
                                    self.last_success = Some(at);
                                    self.last_error = None;
                                    // 空板（该站对那天一趟车都没有）不落盘，只算「查过了」。
                                    self.dirty |= board.values().any(|row| row.fare.has_price());
                                    self.entries.insert(
                                        key,
                                        Entry {
                                            at,
                                            fetched_at: fares::now_seconds(),
                                            data: Ok(board),
                                        },
                                    );
                                }
                                Err(error) => {
                                    self.last_error = Some(error.clone());
                                    self.entries.insert(
                                        key,
                                        Entry {
                                            at,
                                            fetched_at: fares::now_seconds(),
                                            data: Err(error),
                                        },
                                    );
                                }
                            }
                        }
                        Msg::Status {
                            generation,
                            key,
                            result,
                        } => {
                            if generation != self.current {
                                continue;
                            }
                            self.status_requested.remove(&key);
                            self.status_entries.insert(key, StatusEntry { at, result });
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.rx = None;
                    self.tx = None;
                    break;
                }
            }
        }
    }

    /// 根据当前结果表同步请求队列。
    ///
    /// `query` 是这一轮查询的身份（起终站 + 日期）：**换它才换代**，换代时 worker 连
    /// 排队中的旧 job 都跳过。`keys` 只决定这一轮要查哪些站对，集合增减（切视图、
    /// 切排序、按票价排时多要几张卡）只做增量——已查到的不重查、已排队的不重发、
    /// 多出来的排到队尾（见 [`OnlineQueries::adopt_keys`]）。
    /// `aliases` 把同城各站归到组内代表站：12306 余票板按城市返回，同城只需查一次。
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        db: Option<&lltdb::Db>,
        enabled: bool,
        query: QueryId,
        keys: &[Key],
        aliases: &HashMap<String, String>,
    ) {
        if !enabled || keys.is_empty() {
            self.cancel();
            return;
        }

        self.aliases = aliases.clone();
        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for key in keys {
            let key = Key {
                from: self.alias(&key.from).to_owned(),
                to: self.alias(&key.to).to_owned(),
                date: key.date,
            };
            if seen.insert(key.clone()) {
                unique.push(key.clone());
            }
        }
        self.adopt_keys(query, unique);

        if !self.ensure_worker(ctx, db) {
            return;
        }

        // 余票只查所选日期；今天查不到就按默认值显示，不再自动改查明天。
        let (jobs, overflow) = self.plan_jobs(Instant::now());
        self.overflow = overflow;
        for key in jobs {
            let Some(tx) = &self.tx else { break };
            if tx
                .send(Job::Pair {
                    generation: self.current,
                    key: key.clone(),
                })
                .is_ok()
            {
                self.requested.insert(key);
            } else {
                self.tx = None;
                self.rx = None;
                self.last_error = Some(Failure::local(ui_text(
                    TrKey::OnlineWorkerExited,
                    i18n::locale(ctx),
                )));
                break;
            }
        }
    }

    /// 按这一轮的查询身份更新状态：**身份（起终站 + 日期）变了才换代**
    /// （清在飞请求 + `generation`），集合本身只做增量替换。
    ///
    /// 集合跟着排序 / 视图变（路线视图按票价排时还会跟着数据变），如果跟身份一样触发
    /// `cancel()`，等于每次多排几个站对就把刚发出、刚回来的结果全部丢掉。
    /// 换起终站 / 日期才是真的换了查询，旧结果对新查询没用。
    fn adopt_keys(&mut self, query: QueryId, unique: Vec<Key>) {
        if self.query.as_ref() != Some(&query) {
            self.cancel();
            self.query = Some(query);
        }
        self.active_keys = unique;
    }

    /// 这一轮真正要排队的键：已在排队的不重发、未到期的不重查、超 `MAX_PAIRS`
    /// 的计入 `overflow`。不改任何状态，`sync` 拿到之后才把发出去的写进 `requested`。
    fn plan_jobs(&self, now: Instant) -> (Vec<Key>, usize) {
        let mut jobs = Vec::new();
        let mut overflow = 0;
        for key in &self.active_keys {
            if self.requested.contains(key) {
                continue;
            }
            if let Some(entry) = self.entries.get(key)
                && !entry_due(entry, now)
            {
                continue;
            }
            if jobs.len() >= MAX_PAIRS {
                overflow += 1;
                continue;
            }
            jobs.push(key.clone());
        }
        (jobs, overflow)
    }

    /// 对 leftTicket 没返回的本地车次补查列车状态。
    ///
    /// 只对「本地判定当日开行、在线站对已有结果、但 leftTicket 没有这趟车」的行
    /// 调用；`queryTrainInfo` 只给停站，判断不了开行，必须用 `queryTrainStatus`。
    pub fn ensure_status(
        &mut self,
        ctx: &egui::Context,
        db: Option<&lltdb::Db>,
        date: Date,
        hit: &OdResult,
    ) {
        let code = status_code(hit);
        if code.is_empty() {
            return;
        }
        let key = StatusKey {
            date: status_date(date, hit),
            from: hit.from_station.clone(),
            to: hit.to_station.clone(),
            code: code.to_owned(),
        };
        if let Some(entry) = self.status_entries.get(&key) {
            let ttl = if entry.result.is_ok() {
                STATUS_TTL
            } else {
                FAIL_TTL
            };
            if entry.at.elapsed() < ttl {
                return;
            }
        }
        if self.status_requested.contains(&key) {
            return;
        }
        if !self.ensure_worker(ctx, db) {
            return;
        }
        let Some(tx) = &self.tx else { return };
        if tx
            .send(Job::Status {
                generation: self.current,
                key: key.clone(),
            })
            .is_ok()
        {
            self.status_requested.insert(key);
        } else {
            self.tx = None;
            self.rx = None;
            self.last_error = Some(Failure::local(ui_text(
                TrKey::OnlineWorkerExited,
                i18n::locale(ctx),
            )));
        }
    }

    /// 列车状态是否明确为「本日不开行」（含「未查到该车次」与在线明确停运 / 暂停发售）。
    ///
    /// 状态缓存过期后仍保留上一次结果；`ensure_status` 会按 TTL 重新补查，
    /// 避免过期瞬间把已经判为不开行的行又弹回开行组。
    ///
    /// 12306 余票板子里也会出现「列车停运 / 列车运行图调整,暂停发售」的占位行：
    /// 它们同样不是当天能坐的车，按不开行分组，别再显示成「当日开行、没有票价」。
    pub fn status_not_running(&self, date: Date, hit: &OdResult) -> bool {
        if self
            .row(date, hit)
            .is_some_and(|row| !row.ticket.is_running())
        {
            return true;
        }
        let code = status_code(hit);
        if code.is_empty() {
            return false;
        }
        let key = StatusKey {
            date: status_date(date, hit),
            from: hit.from_station.clone(),
            to: hit.to_station.clone(),
            code: code.to_owned(),
        };
        let Some(entry) = self.status_entries.get(&key) else {
            return false;
        };
        matches!(&entry.result, Ok(TrainStatus::NotRunning))
    }

    /// 这个站对现在是否还在等 12306 回话（已排队 / 请求中）。
    ///
    /// 界面用它区分「正在查（…）」和「没查到（—）」；同城站按代表站归一。
    pub fn pending(&self, date: Date, from: &str, to: &str) -> bool {
        self.requested.contains(&self.key(date, from, to))
    }

    /// 站名 → 同城代表站；没有配置时原样返回。
    fn alias<'a>(&'a self, name: &'a str) -> &'a str {
        self.aliases.get(name).map(String::as_str).unwrap_or(name)
    }

    /// 当前日期 + 结果行的在线票价与余票。
    ///
    /// 只在本地判定「当日开行」的行上匹配：本地库里同号的旧区间（已过期）和新方案
    /// 会落在同一基础车次号上，若不看 `state`，灰着的旧车也会拿到新车的实时票价。
    pub fn row(&self, date: Date, hit: &OdResult) -> Option<&OnlineRow> {
        if hit.state != lltdb::date::RunState::Running {
            return None;
        }
        let key = self.key(date, &hit.from_station, &hit.to_station);
        let rows = self.rows_for_display(&key)?;
        find_row(rows, &hit.display_train).or_else(|| {
            hit.code
                .split('/')
                .find_map(|part| find_row(rows, part.trim()))
        })
    }

    /// 中转卡片里的一段：站对 + 车次。
    ///
    /// 与 [`OnlineQueries::row`] 同一套容错（同城站归一到代表站、`G532B` / `G532`、
    /// `Z132/Z133` 两种写法），只是这一段没有 `OdResult`，直接给站名与车次。
    /// 过期了也返回上一次成功的结果：卡片上写着「截至 HH:MM」，比一会儿有票、
    /// 一会儿「查余票」地闪要好；`sync` 到点会自己重查。
    pub fn leg_row(&self, date: Date, from: &str, to: &str, code: &str) -> Option<&OnlineRow> {
        let rows = self.rows_for_display(&self.key(date, from, to))?;
        find_row(rows, code)
    }

    /// 这一对站现在显示的是不是盘上的旧数据；是就给上次查到的时间（unix 秒）。
    ///
    /// 界面据此在合计后面标 `(旧)`、悬停写「12-19 查询的旧价格」。这一轮只要已经有
    /// 结果（成功或失败）就返回 `None`：失败说明刚试过，拿旧价冒充会掩盖「这一天查不到」。
    pub fn stale_at(&self, date: Date, from: &str, to: &str) -> Option<i64> {
        let key = self.key(date, from, to);
        if self.entries.contains_key(&key) {
            return None;
        }
        self.stale.get(&key).map(|pair| pair.fetched_at)
    }

    /// 展示用的行：本轮内存里的成功结果（过期了也继续用）→ 盘上的旧数据；
    /// 本轮已经查过但失败了就不退回旧数据（与 [`OnlineQueries::stale_at`] 同口径，
    /// 别让旧价冒充「这一天有票」）。
    fn rows_for_display(&self, key: &Key) -> Option<&HashMap<String, OnlineRow>> {
        match self.entries.get(key) {
            Some(entry) => entry.data.as_ref().ok(),
            None => self.stale.get(key).map(|pair| &pair.rows),
        }
    }

    fn key(&self, date: Date, from: &str, to: &str) -> Key {
        Key {
            from: self.alias(from).to_owned(),
            to: self.alias(to).to_owned(),
            date,
        }
    }

    /// 某个站对的全部在线车次；给「补充本地库没有的车次」用。
    ///
    /// **只读内存里的新鲜结果**：盘上的旧数据不能拿来补录（那会把上次在线才有、
    /// 这次没有的车次重新摆回表里）。
    pub fn rows_for(
        &self,
        date: Date,
        from: &str,
        to: &str,
    ) -> Option<&HashMap<String, OnlineRow>> {
        self.entry_rows(&self.key(date, from, to))
    }

    /// 测试用：假装某个站对已经查到一板余票（只塞缓存，不发请求）。
    #[cfg(test)]
    pub(crate) fn seed_for_test(&mut self, date: Date, from: &str, to: &str, rows: Vec<OnlineRow>) {
        let rows = rows
            .into_iter()
            .map(|row| (row.ticket.code.clone(), row))
            .collect();
        self.entries.insert(
            Key {
                from: from.to_owned(),
                to: to.to_owned(),
                date,
            },
            Entry {
                at: Instant::now(),
                fetched_at: fares::now_seconds(),
                data: Ok(rows),
            },
        );
    }

    /// 测试用：假装上一轮查询失败了，界面应给出「重试」。
    #[cfg(test)]
    pub(crate) fn seed_error_for_test(&mut self, message: &str) {
        self.last_error = Some(Failure::local(message.to_owned()));
    }

    /// 测试用：把内存里查到的站对挪进「盘上」那一层，假装这一轮还没查过它。
    #[cfg(test)]
    pub(crate) fn move_to_stale_for_test(
        &mut self,
        date: Date,
        from: &str,
        to: &str,
        fetched_at: i64,
    ) {
        let key = self.key(date, from, to);
        let Some(entry) = self.entries.remove(&key) else {
            return;
        };
        if let Ok(rows) = entry.data {
            self.stale = HashMap::from([(key, StalePair { fetched_at, rows })]);
        }
    }

    /// 读盘上的旧票价（启动时一次）。文件坏了也不报错，只是没有旧价可用。
    pub fn load_fares(&mut self, path: &std::path::Path, today: Date) {
        self.stale = fares::load(path, today);
    }

    /// 把新查到的站对写回盘上（节流：最多每 [`FLUSH_EVERY`] 一次）。
    ///
    /// 只写成功的站对（`has_price`），并且与盘中已有的合并——这样一次查询不会把
    /// 其他日期 / 其他线路的缓存冲掉。写失败只记一条提示，**不清 dirty**：
    /// 下次节流到期再试，用户不会因为一次磁盘错误就丢掉缓存。
    pub fn flush_fares(&mut self, path: &std::path::Path, today: Date, locale: Locale) {
        if !self.dirty {
            return;
        }
        if self.flushed_at.is_some_and(|at| at.elapsed() < FLUSH_EVERY) {
            return;
        }
        self.flushed_at = Some(Instant::now());
        let fresh = self
            .entries
            .iter()
            .filter_map(|(key, entry)| match &entry.data {
                Ok(rows) if rows.values().any(|row| row.fare.has_price()) => {
                    Some((key.clone(), entry.fetched_at, rows))
                }
                _ => None,
            });
        match fares::save(path, fresh, &self.stale, today) {
            Ok(()) => {
                self.dirty = false;
                self.fares_warning = None;
            }
            Err(error) => {
                self.fares_warning = Some(
                    ui_text(TrKey::OnlineCacheWriteFailed, locale)
                        .replace("{path}", &path.display().to_string())
                        .replace("{error}", &error.to_string()),
                );
            }
        }
    }

    /// 落盘失败的提示（只取一次）。
    pub fn take_fares_warning(&mut self) -> Option<String> {
        self.fares_warning.take()
    }

    /// 缓存条目的有效行；过期 / 失败都返回 `None`。
    fn entry_rows(&self, key: &Key) -> Option<&HashMap<String, OnlineRow>> {
        let entry = self.entries.get(key)?;
        let ttl = if entry.data.is_ok() {
            CACHE_TTL
        } else {
            FAIL_TTL
        };
        if entry.at.elapsed() >= ttl {
            return None;
        }
        entry.data.as_ref().ok()
    }
    /// 状态栏文案。开关自己已经写着「在线查询」，这里只写状态。
    pub fn status(&self, locale: Locale) -> Option<String> {
        self.query.as_ref()?;
        if !self.requested.is_empty() || !self.status_requested.is_empty() {
            return Some(ui_text(TrKey::OnlineStatusLoading, locale).to_owned());
        }
        if let Some(error) = &self.last_error {
            // 确定性失败（12306 不卖这一天）不是「在线数据不可用」，别把这两种写成一个词；
            // 那种情况下也不会自动重试，只有旁边的手动「重试」。
            return Some(if error.deterministic {
                error.message.clone()
            } else {
                ui_text(TrKey::OnlineStatusFailed, locale).replace("{message}", &error.message)
            });
        }
        self.last_success?;
        let time = crate::clock::hm();
        let mut text = ui_text(TrKey::OnlineStatusUpdated, locale).replace("{time}", &time);
        if self.overflow > 0 {
            text.push_str(
                &ui_text(TrKey::OnlineUnqueriedPairs, locale)
                    .replace("{count}", &self.overflow.to_string()),
            );
        }
        Some(text)
    }

    /// 状态栏要不要显示「重试」。
    pub fn has_error(&self) -> bool {
        self.last_error.is_some()
    }

    /// 确保 worker 已启动；启动失败返回 `false`（错误已写进 `last_error`）。
    fn ensure_worker(&mut self, ctx: &egui::Context, db: Option<&lltdb::Db>) -> bool {
        if self.tx.is_some() {
            return true;
        }
        let locale = i18n::locale(ctx);
        let Some(db) = db else {
            self.last_error = Some(Failure::local(ui_text(TrKey::OnlineDbNotOpen, locale)));
            return false;
        };
        let codes = match db.station_tele_codes() {
            Ok(codes) => codes,
            Err(error) => {
                self.last_error = Some(Failure::local(
                    ui_text(TrKey::OnlineTelecodeReadFailed, locale)
                        .replace("{error}", &error.to_string()),
                ));
                return false;
            }
        };
        self.start_worker(ctx, StationCodes::from_iter(codes));
        true
    }

    fn next_generation(&mut self) {
        self.current = self.current.wrapping_add(1);
        self.generation.store(self.current, Ordering::Relaxed);
    }

    fn start_worker(&mut self, ctx: &egui::Context, stations: StationCodes) {
        let (job_tx, job_rx) = channel::<Job>();
        let (msg_tx, msg_rx) = channel::<Msg>();
        let ctx = ctx.clone();
        // 换代后不要再跑排队中的旧 job：那些请求发了也白发，还会把新查询拖在后面。
        let current = Arc::clone(&self.generation);
        let queue = Arc::new(JobQueue::default());
        // 分发：把 UI 发来的 job 放进共享队列（队列满了不阻塞 UI，线程间同步只在这里）。
        let dispatch_queue = Arc::clone(&queue);
        let dispatch_current = Arc::clone(&current);
        std::thread::spawn(move || {
            while let Ok(job) = job_rx.recv() {
                if stale_job(job.generation(), dispatch_current.load(Ordering::Relaxed)) {
                    continue;
                }
                dispatch_queue.push(job);
            }
            dispatch_queue.close();
        });

        // 全局发请求的节奏：多个 worker 并发**不等**于多发请求——每个请求的发起时刻仍
        // 按 `REQUEST_GAP` 排队（间隔由 `Gate` 统一计），并发只是把网络等待叠起来：
        // 12 个站对从 ~12 s 降到 ~7 s，而对 12306 的请求速率与单 worker 完全一样。
        let gate = Arc::new(Gate::new(REQUEST_GAP));
        let locale = i18n::locale(&ctx);
        for _ in 0..worker_count() {
            let queue = Arc::clone(&queue);
            let gate = Arc::clone(&gate);
            let current = Arc::clone(&current);
            let ctx = ctx.clone();
            let msg_tx = msg_tx.clone();
            // 每个 worker 自己的 `Client`（各自一个连接池）：TLS 会话不复用也无妨。
            let stations = stations.clone();
            std::thread::spawn(move || {
                let mut config = lltnet::Config::default();
                // 本地调试 / 镜像：与 CLI 共用同一个环境变量。
                if let Ok(base) = std::env::var("LLT_ONLINE_BASE") {
                    config.base_url = base;
                }
                let client = lltnet::Client::new(config, stations);
                while let Some(job) = queue.pop() {
                    // 换代了就直接扔：不请求、也不占发请求的节奏。
                    if stale_job(job.generation(), current.load(Ordering::Relaxed)) {
                        continue;
                    }
                    gate.wait_turn();
                    // 等节奏的当口可能又换了查询：再判一次，别为旧查询发请求。
                    if stale_job(job.generation(), current.load(Ordering::Relaxed)) {
                        continue;
                    }
                    let msg = match job {
                        Job::Pair { generation, key } => {
                            // 空数组也算成功：该站对当天确实可能一趟车都没有（如南通→哈尔滨西），
                            // 后面的列车状态补查还要靠这份「查过了、没有」的结论；预售期外接口
                            // 返回 HTML 页面，`lltnet` 会把它们分类成 `Rejected`。
                            let result = match client.tickets(&key.from, &key.to, key.date) {
                                Ok(board) => Ok(rows_from_board(board)),
                                Err(error) => Err(Failure::new(error, locale)),
                            };
                            Msg::Pair {
                                generation,
                                key,
                                result,
                            }
                        }
                        Job::Status { generation, key } => {
                            let result = client
                                .train_status(&key.code, &key.from, &key.to, key.date)
                                .map_err(|error| error.message(locale));
                            Msg::Status {
                                generation,
                                key,
                                result,
                            }
                        }
                    };
                    if msg_tx.send(msg).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
        }
        self.tx = Some(job_tx);
        self.rx = Some(msg_rx);
    }
}

/// 在线查询的并发 worker 数：默认 2（叠网络等待，请求速率不变）。
///
/// 环境变量 `LLT_ONLINE_WORKERS` 可调（1..=4）：本地排查频控时设 1 就退回单线程。
fn worker_count() -> usize {
    std::env::var("LLT_ONLINE_WORKERS")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .map(|count| count.clamp(1, MAX_WORKERS))
        .unwrap_or(DEFAULT_WORKERS)
}

/// worker 之间共享的 job 队列（`std::sync::mpsc` 的 `Receiver` 不能多线程分）。
#[derive(Default)]
struct JobQueue {
    jobs: std::sync::Mutex<(std::collections::VecDeque<Job>, bool)>,
    wake: std::sync::Condvar,
}

impl JobQueue {
    fn push(&self, job: Job) {
        let mut guard = self.jobs.lock().expect("job 队列锁");
        guard.0.push_back(job);
        drop(guard);
        self.wake.notify_one();
    }

    /// 上游关了：正在等的 worker 都退出。
    fn close(&self) {
        self.jobs.lock().expect("job queue lock").1 = true;
        self.wake.notify_all();
    }

    fn pop(&self) -> Option<Job> {
        let mut guard = self.jobs.lock().expect("job 队列锁");
        loop {
            if let Some(job) = guard.0.pop_front() {
                return Some(job);
            }
            if guard.1 {
                return None;
            }
            guard = self.wake.wait(guard).expect("job queue lock");
        }
    }
}

/// 发请求的全局节奏闸：不管有几个 worker，两次请求的**发起时刻**至少隔 `gap`。
///
/// 排队方式是「取号」——先等下一个可发时刻，再把它往后推 `gap`；后面的 worker 拿到的
/// 就是更晚的时刻。网络等待不占这个预算，所以并发只缩短总耗时，不提高请求速率。
struct Gate {
    gap: Duration,
    next_start: std::sync::Mutex<Instant>,
}

impl Gate {
    fn new(gap: Duration) -> Self {
        Self {
            gap,
            next_start: std::sync::Mutex::new(Instant::now()),
        }
    }

    /// 等到轮到再走，并把下一次可发时刻推后 `gap`（加一点抖动，避免整点对齐）。
    fn wait_turn(&self) {
        let slot = {
            let mut next = self.next_start.lock().expect("gate lock");
            let now = Instant::now();
            let slot = (*next).max(now);
            // 抖动 0–80 ms：确定性序列对服务器更「像机器人」。
            let jitter = Duration::from_millis(
                (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos())
                    .unwrap_or(0) as u64)
                    % 80,
            );
            *next = slot + self.gap + jitter;
            slot
        };
        let now = Instant::now();
        if slot > now {
            std::thread::sleep(slot - now);
        }
    }
}

// ── 在线站站校正（补充在线独有车次 + 本地独有车次补查状态）───────────
//
// 目标：用 12306 站站结果修正本地结果——两边都有的车次以在线实时票价 / 余票为准；
// 在线有、本地没有的车次新增一行（合成 `OdResult`，沿用 `ONLINE_TRAIN_INDEX = -1`）；
// 本地有、在线没有的车次保留，并按 `queryTrainStatus` 决定开行分组。
// 在线独有车次由 `app::od_online_rows` 生成；「用本地库补齐在线缺失字段」的完整合并
// 仍是占位，调用会 panic，界面暂不接线。

/// 用 12306 站站结果校正本地结果，返回最终展示的行。
#[allow(dead_code)]
pub(crate) fn reconcile_od_rows(
    _local: &[OdResult],
    _online: &TicketBoard,
    _date: Date,
) -> Vec<OdResult> {
    unimplemented!("not implemented yet: reconcile local OD rows with 12306 results")
}

/// 本地有、在线没有的车次：保留本地行，并把在线没有的字段由本地库补齐。
#[allow(dead_code)]
pub(crate) fn local_only_rows<'a>(
    local: &'a [OdResult],
    _online: &TicketBoard,
) -> Vec<&'a OdResult> {
    unimplemented!(
        "not implemented yet: keep local-only trains ({} local rows)",
        local.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use lltnet::TicketAvailability;

    fn od_hit(code: &str, display_train: &str) -> OdResult {
        OdResult {
            train_index: 1,
            code: code.to_owned(),
            display_train: display_train.to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            depart: String::new(),
            depart_min: 0,
            from_km: 0,
            arrive: String::new(),
            arrive_min: 0,
            to_km: 0,
            from_station: "北京丰台".to_owned(),
            from_station_index: 1,
            to_station: "广州白云".to_owned(),
            to_station_index: 2,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            seat_mask: 0xFFFF,
            state: lltdb::date::RunState::Running,
        }
    }

    #[test]
    fn status_code_strips_b_suffix_and_falls_back_to_code() {
        let hit = od_hit("G532B", "G532B");
        assert_eq!(status_code(&hit), "G532");
        let hit = od_hit("G2655/G2658", "");
        assert_eq!(status_code(&hit), "G2655");
        let hit = od_hit("Z132/Z133", "Z133");
        assert_eq!(status_code(&hit), "Z133");
    }

    #[test]
    fn status_date_uses_actual_departure_day() {
        let date = Date::new(2026, 12, 10).unwrap();
        let mut hit = od_hit("G1", "G1");
        assert_eq!(status_date(date, &hit), date);
        // 站站页查 12-10、车次实际 12-09 从始发站开出：状态接口要查 12-09。
        hit.depart_min += 24 * 60;
        assert_eq!(status_date(date, &hit), Date::new(2026, 12, 9).unwrap());
    }

    fn entry(data: Result<HashMap<String, OnlineRow>, Failure>, age: Duration) -> Entry {
        Entry {
            at: Instant::now() - age,
            fetched_at: fares::now_seconds(),
            data,
        }
    }

    /// 12306 不卖这一天：不能按 `FAIL_TTL` 每 30 秒自动重发。
    #[test]
    fn rejected_dates_are_not_requeued() {
        let now = Instant::now();
        let rejected = Failure::new(
            lltnet::Error::Rejected("查询日期可能超出预售期，或请求被 12306 拦下".to_owned()),
            Locale::ZhCn,
        );
        let ok = Ok(HashMap::new());
        let transient = Failure::local("在线查询网络错误：timed out");

        assert!(
            !entry_due(&entry(Err(rejected), Duration::from_secs(3600)), now),
            "确定性失败等一天也不该自动重试"
        );
        assert!(
            !entry_due(&entry(ok.clone(), Duration::from_secs(30)), now),
            "刚查到的结果在 CACHE_TTL 内不重查"
        );
        assert!(
            entry_due(&entry(ok, Duration::from_secs(90)), now),
            "过期的结果该重查"
        );
        assert!(
            !entry_due(&entry(Err(transient.clone()), Duration::from_secs(5)), now),
            "普通失败先等 FAIL_TTL"
        );
        assert!(
            entry_due(&entry(Err(transient), Duration::from_secs(60)), now),
            "普通失败过了 FAIL_TTL 自动重试"
        );
    }

    /// 状态行要把「这个日期查不到」与「在线数据不可用」分开说。
    #[test]
    fn rejected_status_does_not_claim_the_whole_feature_is_broken() {
        let status_of = |error: Failure| {
            let online = OnlineQueries {
                query: Some(QueryId {
                    from: "北京南".to_owned(),
                    to: "上海虹桥".to_owned(),
                    date: Date::new(2026, 12, 10).unwrap(),
                }),
                last_error: Some(error),
                ..OnlineQueries::default()
            };
            assert!(online.has_error(), "失败一律给「重试」按钮");
            online.status(Locale::ZhCn).expect("有错误就该有状态文字")
        };

        let rejected = status_of(Failure::new(
            lltnet::Error::Rejected("查询日期可能超出预售期，或请求被 12306 拦下".to_owned()),
            Locale::ZhCn,
        ));
        assert_eq!(
            rejected,
            "在线查询被拒绝：查询日期可能超出预售期，或请求被 12306 拦下"
        );

        let transient = status_of(Failure::local("在线查询网络错误：timed out"));
        assert!(
            transient.starts_with("失败，在线数据不可用："),
            "{transient}"
        );
    }

    #[test]
    fn aliases_normalize_same_city_stations() {
        let mut online = OnlineQueries::default();
        online
            .aliases
            .insert("北京".to_owned(), "北京南".to_owned());
        assert_eq!(online.alias("北京"), "北京南");
        assert_eq!(online.alias("北京南"), "北京南");
        // 没有配置的站原样返回。
        assert_eq!(online.alias("上海"), "上海");
    }

    fn query(from: &str, to: &str, date: Date) -> QueryId {
        QueryId {
            from: from.to_owned(),
            to: to.to_owned(),
            date,
        }
    }

    fn pair(from: &str, to: &str, date: Date) -> Key {
        Key {
            from: from.to_owned(),
            to: to.to_owned(),
            date,
        }
    }

    /// 刚查到的结果（拿一板空车次就够：`plan_jobs` 只看得到没得到）。
    fn fresh() -> Entry {
        Entry {
            at: Instant::now(),
            fetched_at: fares::now_seconds(),
            data: Ok(HashMap::new()),
        }
    }

    /// 同一轮查询里集合变大（切视图、换排序、多要几张卡）不能换代：
    /// 已经拿到的结果留着，只补新键。
    #[test]
    fn adding_station_pairs_keeps_generation_and_results() {
        let date = Date::new(2026, 12, 10).unwrap();
        let mut online = OnlineQueries::default();
        let id = query("北京南", "上海虹桥", date);
        let first = pair("北京南", "上海虹桥", date);
        let second = pair("北京南", "济南西", date);
        online.adopt_keys(id.clone(), vec![first.clone()]);
        let generation = online.current;
        online.entries.insert(first.clone(), fresh());

        online.adopt_keys(id, vec![first.clone(), second.clone()]);
        assert_eq!(online.current, generation, "同一日期内集合变化不换代");
        assert!(
            online.entries.contains_key(&first),
            "已经查到的结果不能因为多排了几个站对就没了"
        );
        let (jobs, overflow) = online.plan_jobs(Instant::now());
        assert_eq!(jobs, vec![second], "只补没查过的那个");
        assert_eq!(overflow, 0);
    }

    /// 换了起终站或日期才是真的换了查询：换代、丢掉旧查询的在飞请求。
    #[test]
    fn changing_the_query_starts_a_new_generation() {
        let monday = Date::new(2026, 12, 10).unwrap();
        let tuesday = Date::new(2026, 12, 11).unwrap();
        let mut online = OnlineQueries::default();
        online.adopt_keys(
            query("北京南", "上海虹桥", monday),
            vec![pair("北京南", "上海虹桥", monday)],
        );
        online.requested.insert(pair("北京南", "上海虹桥", monday));
        let generation = online.current;

        online.adopt_keys(
            query("北京南", "上海虹桥", tuesday),
            vec![pair("北京南", "上海虹桥", tuesday)],
        );
        assert_ne!(online.current, generation, "换日期要换代");
        assert!(online.requested.is_empty(), "旧日期的在飞请求作废");
        let (jobs, _) = online.plan_jobs(Instant::now());
        assert_eq!(jobs, vec![pair("北京南", "上海虹桥", tuesday)]);

        // 同一天换到达站也是换查询：旧的在飞请求同样作废。
        let generation = online.current;
        online.adopt_keys(
            query("北京南", "杭州东", tuesday),
            vec![pair("北京南", "杭州东", tuesday)],
        );
        assert_ne!(online.current, generation, "换站对要换代");
        assert!(online.requested.is_empty());
    }

    /// 刚查到的不重查，过期的要重查，一轮最多 `MAX_PAIRS` 个，多出来的计入 `overflow`。
    /// 被淘汰的 job 直接跳过（不发请求、不进结果），新代际的照常跑。
    #[test]
    fn stale_jobs_are_skipped_without_a_request() {
        assert!(stale_job(1, 2), "上一代的 job 不该再跑");
        assert!(!stale_job(2, 2), "当前代的正常跑");
        assert!(!stale_job(u64::MAX, u64::MAX));
    }

    /// 盘上旧价的取用顺序：内存里的结果优先，哪怕是过期的；这一轮完全没查过才用盘上的；
    /// 而且失败（刚试过、这一天查不到）不能拿旧价冒充。
    #[test]
    fn stale_rows_only_fill_in_when_this_round_has_nothing() {
        let date = Date::new(2026, 12, 10).unwrap();
        let key = pair("北京南", "上海虹桥", date);
        let deadline = Date::new(2026, 12, 10).unwrap();
        let path =
            std::env::temp_dir().join(format!("llt-online-stale-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);

        // 盘上先放一板：只有 G1。
        let mut online = OnlineQueries::default();
        online.entries.insert(
            key.clone(),
            Entry {
                at: Instant::now(),
                fetched_at: fares::now_seconds(),
                data: Ok(HashMap::from([(
                    "G1".to_owned(),
                    OnlineRow {
                        fare: OnlineFare {
                            hard: Some(SeatFare {
                                seat: SeatClass::Ze,
                                price: 100,
                                count: None,
                            }),
                            ..OnlineFare::default()
                        },
                        ticket: OnlineTicket {
                            code: "G1".to_owned(),
                            ..Default::default()
                        },
                    },
                )])),
            },
        );
        online.dirty = true;
        online.flush_fares(&path, deadline, Locale::ZhCn);
        assert!(path.exists(), "落盘该写出文件");

        // 新开一轮：这一轮没查过，盘上的价先顶上，并能给出旧价时间。
        let mut fresh = OnlineQueries::default();
        fresh.load_fares(&path, deadline);
        assert!(
            fresh.leg_row(date, "北京南", "上海虹桥", "G1").is_some(),
            "首帧就能用旧价"
        );
        assert!(
            fresh.stale_at(date, "北京南", "上海虹桥").is_some(),
            "要标出这是旧价"
        );
        assert!(
            fresh.rows_for(date, "北京南", "上海虹桥").is_none(),
            "补录逻辑只读内存：旧数据不能拿来补录"
        );

        // 这一轮查过了（哪怕过期）：用这一轮的，不再标旧价。
        fresh.entries.insert(
            key,
            Entry {
                at: Instant::now() - CACHE_TTL - Duration::from_secs(1),
                fetched_at: fares::now_seconds(),
                data: Ok(HashMap::new()),
            },
        );
        assert!(fresh.stale_at(date, "北京南", "上海虹桥").is_none());

        // 这一轮查失败（12306 说查不到）：不能用旧价冒充「有价」。
        fresh.entries.insert(
            pair("北京南", "上海虹桥", date),
            Entry {
                at: Instant::now(),
                fetched_at: fares::now_seconds(),
                data: Err(Failure::local("在线查询网络错误：timed out")),
            },
        );
        assert!(fresh.stale_at(date, "北京南", "上海虹桥").is_none());
        assert!(
            fresh.leg_row(date, "北京南", "上海虹桥", "G1").is_none(),
            "这一轮查失败不能继续拿旧价冒充"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn plan_skips_fresh_results_and_caps_the_batch() {
        let date = Date::new(2026, 12, 10).unwrap();
        let mut online = OnlineQueries::default();
        let keys = (0..MAX_PAIRS + 2)
            .map(|index| pair(&format!("站{index}"), "上海虹桥", date))
            .collect::<Vec<_>>();
        online.adopt_keys(query("北京南", "上海虹桥", date), keys.clone());
        let now = Instant::now();
        online.entries.insert(keys[0].clone(), fresh());
        online.entries.insert(
            keys[1].clone(),
            Entry {
                at: now - CACHE_TTL - Duration::from_secs(1),
                fetched_at: fares::now_seconds(),
                data: Ok(HashMap::new()),
            },
        );

        let (jobs, overflow) = online.plan_jobs(now);
        assert!(!jobs.contains(&keys[0]), "刚查到的不重查");
        assert!(jobs.contains(&keys[1]), "过期的要重查");
        assert_eq!(jobs.len(), MAX_PAIRS, "一轮最多排 MAX_PAIRS 个站对");
        assert_eq!(overflow, 1, "多出来的一个计入 overflow，不静默丢掉");
    }

    #[test]
    fn from_ticket_uses_real_time_prices_and_counts() {
        let mut fields = vec![""; 59];
        fields[1] = "预订";
        fields[2] = "24000000G1";
        fields[3] = "G1";
        fields[6] = "VNP";
        fields[7] = "AOH";
        fields[8] = "06:30";
        fields[9] = "11:24";
        fields[26] = "无";
        fields[30] = "有";
        fields[31] = "有";
        fields[32] = "无";
        fields[39] = "9199500000M100500021O059800021O059803000";
        let row = fields.join("|");
        let body = format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"],"map":{{"VNP":"北京南","AOH":"上海虹桥"}}}}}}"#
        );
        let board = lltnet::parse_left_tickets(&body).unwrap();
        let ticket = board.find("G1").unwrap();
        let fare = OnlineFare::from_ticket(ticket);
        assert_eq!(fare.hard_price(), Some(5980));
        assert_eq!(fare.soft_price(), Some(10050));
        assert_eq!(fare.hard.as_ref().unwrap().seat, SeatClass::Ze);
        assert_eq!(fare.hard.as_ref().unwrap().count.as_deref(), Some("有"));
        assert_eq!(
            fare.extra
                .iter()
                .find(|seat| seat.seat == SeatClass::Swz)
                .map(|seat| seat.price),
            Some(19950)
        );
        assert_eq!(
            ticket.availability(SeatClass::Swz),
            TicketAvailability::SoldOut
        );
    }

    /// 本地同号的旧区间（已过期）不能拿在线数据：灰着的行不该显示实时票价。
    #[test]
    fn non_running_rows_do_not_borrow_online_data() {
        let date = Date::new(2027, 1, 2).unwrap();
        let mut online = OnlineQueries::default();
        let paused = OnlineRow {
            fare: OnlineFare::default(),
            ticket: OnlineTicket {
                code: "G1057".to_owned(),
                button_text: "列车运行图调整,暂停发售".to_owned(),
                ..Default::default()
            },
        };
        online.seed_for_test(date, "北京南", "南京南", vec![paused]);

        let mut hit = od_hit("G1057", "G1057");
        hit.from_station = "北京南".to_owned();
        hit.to_station = "南京南".to_owned();
        assert!(online.row(date, &hit).is_some(), "开行行应该能匹配到在线行");
        assert!(
            online.status_not_running(date, &hit),
            "暂停发售的在线行按不开行分组，不能再挂在开行组里没有票价"
        );

        let mut expired = od_hit("G1057", "G1057");
        expired.from_station = "北京南".to_owned();
        expired.to_station = "南京南".to_owned();
        expired.state = lltdb::date::RunState::Expired;
        assert!(
            online.row(date, &expired).is_none(),
            "当日不开行的行不能显示在线票价 / 余票"
        );
    }

    /// 本地方案后缀 C 也要能和 12306 的基础车次号匹配。
    #[test]
    fn row_matches_suffix_c_and_strips_suffix_for_status() {
        let date = Date::new(2027, 1, 2).unwrap();
        let mut online = OnlineQueries::default();
        let row = OnlineRow {
            fare: OnlineFare::default(),
            ticket: OnlineTicket {
                code: "G1015".to_owned(),
                button_text: "预订".to_owned(),
                ..Default::default()
            },
        };
        online.seed_for_test(date, "北京南", "南京南", vec![row]);
        let mut hit = od_hit("G1015C", "G1015C");
        hit.from_station = "北京南".to_owned();
        hit.to_station = "南京南".to_owned();
        assert!(
            online.row(date, &hit).is_some(),
            "G1015C 要能匹配在线 G1015"
        );
        assert!(!online.status_not_running(date, &hit));
    }
}
