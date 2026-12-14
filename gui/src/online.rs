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
use lltdb::OdResult;
use lltdb::date::{from_ymd, origin_ymd};
use lltnet::{FareSlot, OnlineTicket, SeatClass, StationCodes, TicketBoard, TrainStatus};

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

/// 按车次号取一行；大小写不敏感，兼容本地 `G532B` / `G532` / `Z132/Z133` 这些写法。
fn find_row<'a>(rows: &'a HashMap<String, OnlineRow>, code: &str) -> Option<&'a OnlineRow> {
    rows.get(code)
        .or_else(|| rows.get(lltnet::train::base_code(code)))
        .or_else(|| {
            rows.iter()
                .find(|(key, _)| lltnet::train::code_matches(code, key))
                .map(|(_, row)| row)
        })
}

/// 列车状态接口只能问一个车次号：取出发站显示的那个、空时退回全名，
/// 去掉本地数据的 `B` 后缀与 `/` 后的另一方向（12306 只认 `G532`，查 `G532B` 会说未查到）。
fn status_code(hit: &OdResult) -> &str {
    let code = if hit.display_train.is_empty() {
        &hit.code
    } else {
        &hit.display_train
    };
    lltnet::train::query_code(code)
}

/// 列车状态接口按「乘车日期」查：跨天车用实际出发日期，而不是站站页的查询日期。
fn status_date(date: Date, hit: &OdResult) -> Date {
    from_ymd(origin_ymd(date, hit.depart_day())).unwrap_or(date)
}

struct Entry {
    at: Instant,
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
    fn new(error: lltnet::Error) -> Self {
        Self {
            deterministic: error.deterministic(),
            message: error.to_string(),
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
    active_date: Option<Date>,
    /// 这一轮要查的站对（已去重）；与 `requested` / `entries` 一起决定排哪些。
    active_keys: Vec<Key>,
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
        self.active_date = None;
        self.active_keys.clear();
        self.overflow = 0;
        self.last_success = None;
        self.last_error = None;
        self.next_generation();
    }

    /// 查询条件变了：旧结果作废，但保留已缓存的数据。
    pub fn cancel(&mut self) {
        if self.active_date.is_none()
            && self.active_keys.is_empty()
            && self.requested.is_empty()
            && self.status_requested.is_empty()
        {
            return;
        }
        self.requested.clear();
        self.status_requested.clear();
        self.active_date = None;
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
                                    self.entries.insert(
                                        key,
                                        Entry {
                                            at,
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
    /// `keys` 决定这一轮要查哪些站对；同一日期内**只做增量**：已查到的不重查，
    /// 已排队的不重发，多出来的排到队尾（见 [`OnlineQueries::adopt_keys`]）。
    /// 所以切排序 / 切视图不会把飞行中的结果全废掉。
    /// `aliases` 把同城各站归到组内代表站：12306 余票板按城市返回，同城只需查一次。
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        db: Option<&lltdb::Db>,
        enabled: bool,
        date: Date,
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
        self.adopt_keys(date, unique);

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
                self.last_error = Some(Failure::local("在线查询线程已退出"));
                break;
            }
        }
    }

    /// 按这一轮的键更新查询身份：**只有日期变才换代**（清在飞请求 + `generation`），
    /// 集合本身只做增量替换。
    ///
    /// 集合跟着排序 / 视图变（路线视图按票价排时还会跟着数据变），如果跟日期一样触发
    /// `cancel()`，等于每次多排几个站对就把刚发出、刚回来的结果全部丢掉。换日期才是真的
    /// 换了查询，旧结果对新日期没用。
    fn adopt_keys(&mut self, date: Date, unique: Vec<Key>) {
        if self.active_date != Some(date) {
            self.cancel();
            self.active_date = Some(date);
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
            self.last_error = Some(Failure::local("在线查询线程已退出"));
        }
    }

    /// 列车状态是否明确为「本日不开行」（含「未查到该车次」）。
    ///
    /// 状态缓存过期后仍保留上一次结果；`ensure_status` 会按 TTL 重新补查，
    /// 避免过期瞬间把已经判为不开行的行又弹回开行组。
    pub fn status_not_running(&self, date: Date, hit: &OdResult) -> bool {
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

    /// 站名 → 同城代表站；没有配置时原样返回。
    fn alias<'a>(&'a self, name: &'a str) -> &'a str {
        self.aliases.get(name).map(String::as_str).unwrap_or(name)
    }

    /// 当前日期 + 结果行的在线票价与余票。
    pub fn row(&self, date: Date, hit: &OdResult) -> Option<&OnlineRow> {
        let key = Key {
            from: self.alias(&hit.from_station).to_owned(),
            to: self.alias(&hit.to_station).to_owned(),
            date,
        };
        let rows = self.entry_rows(&key)?;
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
        let key = Key {
            from: self.alias(from).to_owned(),
            to: self.alias(to).to_owned(),
            date,
        };
        let rows = match self.entry_rows(&key) {
            Some(rows) => rows,
            None => self.entries.get(&key)?.data.as_ref().ok()?,
        };
        find_row(rows, code)
    }

    /// 某个站对的全部在线车次；给「补充本地库没有的车次」用。
    pub fn rows_for(
        &self,
        date: Date,
        from: &str,
        to: &str,
    ) -> Option<&HashMap<String, OnlineRow>> {
        self.entry_rows(&Key {
            from: self.alias(from).to_owned(),
            to: self.alias(to).to_owned(),
            date,
        })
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
                data: Ok(rows),
            },
        );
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
    pub fn status(&self) -> Option<String> {
        self.active_date?;
        if !self.requested.is_empty() || !self.status_requested.is_empty() {
            return Some("查询中…".to_owned());
        }
        if let Some(error) = &self.last_error {
            // 确定性失败（12306 不卖这一天）不是「在线数据不可用」，别把这两种写成一个词；
            // 那种情况下也不会自动重试，只有旁边的手动「重试」。
            return Some(if error.deterministic {
                error.message.clone()
            } else {
                format!("失败，在线数据不可用：{}", error.message)
            });
        }
        self.last_success?;
        let time = jiff::ZonedDateTime::now().strftime("%H:%M").to_string();
        let mut text = format!("{time} 更新");
        if self.overflow > 0 {
            text.push_str(&format!(" · {} 个站对未查询", self.overflow));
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
        let Some(db) = db else {
            self.last_error = Some(Failure::local("数据库未打开"));
            return false;
        };
        let codes = match db.station_tele_codes() {
            Ok(codes) => codes,
            Err(error) => {
                self.last_error = Some(Failure::local(format!("读取车站电报码失败：{error}")));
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
        std::thread::spawn(move || {
            let mut config = lltnet::Config::default();
            // 本地调试 / 镜像：与 CLI 共用同一个环境变量。
            if let Ok(base) = std::env::var("LLT_ONLINE_BASE") {
                config.base_url = base;
            }
            let client = lltnet::Client::new(config, stations);
            while let Ok(job) = job_rx.recv() {
                let msg = match job {
                    Job::Pair { generation, key } => {
                        // 空数组也算成功：该站对当天确实可能一趟车都没有（如南通→哈尔滨西），
                        // 后面的列车状态补查还要靠这份「查过了、没有」的结论；预售期外接口
                        // 返回 HTML 页面，`lltnet` 会把它们分类成 `Rejected`。
                        let result = match client.tickets(&key.from, &key.to, key.date) {
                            Ok(board) => Ok(rows_from_board(board)),
                            Err(error) => Err(Failure::new(error)),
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
                            .map_err(|error| error.to_string());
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
                std::thread::sleep(REQUEST_GAP);
            }
        });
        self.tx = Some(job_tx);
        self.rx = Some(msg_rx);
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
    unimplemented!("待实现：用 12306 站站结果校正本地结果（本地独有车次补信息）")
}

/// 本地有、在线没有的车次：保留本地行，并把在线没有的字段由本地库补齐。
#[allow(dead_code)]
pub(crate) fn local_only_rows<'a>(
    local: &'a [OdResult],
    _online: &TicketBoard,
) -> Vec<&'a OdResult> {
    unimplemented!(
        "待实现：保留本地独有车次并补信息（当前本地共 {} 行）",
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
            data,
        }
    }

    /// 12306 不卖这一天：不能按 `FAIL_TTL` 每 30 秒自动重发。
    #[test]
    fn rejected_dates_are_not_requeued() {
        let now = Instant::now();
        let rejected = Failure::new(lltnet::Error::Rejected(
            "查询日期可能超出预售期，或请求被 12306 拦下".to_owned(),
        ));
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
                active_date: Some(Date::new(2026, 12, 10).unwrap()),
                last_error: Some(error),
                ..OnlineQueries::default()
            };
            assert!(online.has_error(), "失败一律给「重试」按钮");
            online.status().expect("有错误就该有状态文字")
        };

        let rejected = status_of(Failure::new(lltnet::Error::Rejected(
            "查询日期可能超出预售期，或请求被 12306 拦下".to_owned(),
        )));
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
            data: Ok(HashMap::new()),
        }
    }

    /// 同一日期内集合变大（切视图、换排序、多要几张卡）不能换代：
    /// 已经拿到的结果留着，只补新键。
    #[test]
    fn adding_station_pairs_keeps_generation_and_results() {
        let date = Date::new(2026, 12, 10).unwrap();
        let mut online = OnlineQueries::default();
        let first = pair("北京南", "上海虹桥", date);
        let second = pair("北京南", "济南西", date);
        online.adopt_keys(date, vec![first.clone()]);
        let generation = online.current;
        online.entries.insert(first.clone(), fresh());

        online.adopt_keys(date, vec![first.clone(), second.clone()]);
        assert_eq!(online.current, generation, "同一日期内集合变化不换代");
        assert!(
            online.entries.contains_key(&first),
            "已经查到的结果不能因为多排了几个站对就没了"
        );
        let (jobs, overflow) = online.plan_jobs(Instant::now());
        assert_eq!(jobs, vec![second], "只补没查过的那个");
        assert_eq!(overflow, 0);
    }

    /// 换日期才是真的换了查询：换代、丢掉旧日期的在飞请求。
    #[test]
    fn changing_the_date_starts_a_new_generation() {
        let monday = Date::new(2026, 12, 10).unwrap();
        let tuesday = Date::new(2026, 12, 11).unwrap();
        let mut online = OnlineQueries::default();
        online.adopt_keys(monday, vec![pair("北京南", "上海虹桥", monday)]);
        online.requested.insert(pair("北京南", "上海虹桥", monday));
        let generation = online.current;

        online.adopt_keys(tuesday, vec![pair("北京南", "上海虹桥", tuesday)]);
        assert_ne!(online.current, generation, "换日期要换代");
        assert!(online.requested.is_empty(), "旧日期的在飞请求作废");
        let (jobs, _) = online.plan_jobs(Instant::now());
        assert_eq!(jobs, vec![pair("北京南", "上海虹桥", tuesday)]);
    }

    /// 刚查到的不重查，过期的要重查，一轮最多 `MAX_PAIRS` 个，多出来的计入 `overflow`。
    #[test]
    fn plan_skips_fresh_results_and_caps_the_batch() {
        let date = Date::new(2026, 12, 10).unwrap();
        let mut online = OnlineQueries::default();
        let keys = (0..MAX_PAIRS + 2)
            .map(|index| pair(&format!("站{index}"), "上海虹桥", date))
            .collect::<Vec<_>>();
        online.adopt_keys(date, keys.clone());
        let now = Instant::now();
        online.entries.insert(keys[0].clone(), fresh());
        online.entries.insert(
            keys[1].clone(),
            Entry {
                at: now - CACHE_TTL - Duration::from_secs(1),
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
}
