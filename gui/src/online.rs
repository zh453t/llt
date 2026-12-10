//! 站站在线查询：12306 实时票价 / 余票，以及待实现的在线站站校正。
//!
//! 只在用户打开「在线查询」时工作；查询失败 / 车次缺失时由界面回落本地票价表。
//! 一个站对只发一次请求，worker 串行执行并留出间隔，避免打爆 12306。
//!
//! 数据源统一为 `lltnet::Client::left_tickets`：它返回的 `yp_info_new` 是实时
//! 票价，`*_num` 是余票，票价不再走公布价接口。二者口径一致，悬停里直接显示价格。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use jiff::civil::Date;
use lltdb::OdResult;
use lltnet::{FareSlot, OnlineTicket, SeatClass, StationCodes, TicketBoard};

/// 在线查询的缓存时间。
const CACHE_TTL: Duration = Duration::from_secs(60);
/// 失败后多久内不再自动重试。
const FAIL_TTL: Duration = Duration::from_secs(30);
/// 一次同步最多排队的站对数（模糊查询可能命中很多站对）。
const MAX_PAIRS: usize = 12;
/// worker 两次请求之间的间隔。
const REQUEST_GAP: Duration = Duration::from_millis(400);

/// 在线查询的缓存键。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    /// 实际出发站名。
    pub from: String,
    /// 实际到达站名。
    pub to: String,
    /// 站站页查询日期。
    pub date: Date,
}

impl Key {
    /// 从一条站站结果取键（同城多站时按实际站名区分）。
    pub fn from_hit(date: Date, hit: &OdResult) -> Self {
        Self {
            from: hit.from_station.clone(),
            to: hit.to_station.clone(),
            date,
        }
    }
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

    /// 四列里至少有一个价；只有商务座等附加席别时不覆盖本地表。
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

struct Entry {
    at: Instant,
    data: Result<HashMap<String, OnlineRow>, String>,
}

struct Job {
    generation: u64,
    key: Key,
    /// 真正发给 12306 的日期；选「今天」时按 App 的口径查明天。
    api_date: Date,
}

struct Msg {
    generation: u64,
    key: Key,
    result: Result<HashMap<String, OnlineRow>, String>,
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
    active_date: Option<Date>,
    active_api_date: Option<Date>,
    active_keys: Vec<Key>,
    /// 与 `active_keys` 同内容，只用于判断「站对集合没变」，不受行序影响。
    active_set: HashSet<Key>,
    overflow: usize,
    last_success: Option<Instant>,
    last_error: Option<String>,
}

impl OnlineQueries {
    /// 换库 / 重开库时清空全部状态并停掉 worker。
    pub fn reset(&mut self) {
        self.tx = None;
        self.rx = None;
        self.entries.clear();
        self.requested.clear();
        self.active_date = None;
        self.active_api_date = None;
        self.active_keys.clear();
        self.active_set.clear();
        self.overflow = 0;
        self.last_success = None;
        self.last_error = None;
        self.next_generation();
    }

    /// 查询条件变了：旧结果作废，但保留已缓存的数据。
    pub fn cancel(&mut self) {
        if self.active_date.is_none()
            && self.active_keys.is_empty()
            && self.active_set.is_empty()
            && self.requested.is_empty()
        {
            return;
        }
        self.requested.clear();
        self.active_date = None;
        self.active_api_date = None;
        self.active_keys.clear();
        self.active_set.clear();
        self.overflow = 0;
        self.next_generation();
    }

    /// 显式重试：丢掉缓存，下一次同步重新排队。
    pub fn retry(&mut self) {
        self.entries.clear();
        self.cancel();
        self.last_error = None;
    }

    /// 每帧收 worker 的结果。
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        loop {
            match rx.try_recv() {
                Ok(msg) => {
                    if msg.generation != self.current {
                        continue;
                    }
                    self.requested.remove(&msg.key);
                    let at = Instant::now();
                    let key = msg.key;
                    match msg.result {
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
                                key.clone(),
                                Entry {
                                    at,
                                    data: Err(error),
                                },
                            );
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
    /// `keys` 只用来决定要查哪些站对；排序变化不会改变键集合，因此不会重复请求。
    pub fn sync(
        &mut self,
        ctx: &egui::Context,
        db: Option<&lltdb::Db>,
        enabled: bool,
        date: Date,
        keys: &[Key],
    ) {
        if !enabled || keys.is_empty() {
            self.cancel();
            return;
        }

        let mut unique = Vec::new();
        let mut seen = HashSet::new();
        for key in keys {
            if seen.insert(key.clone()) {
                unique.push(key.clone());
            }
        }
        if self.active_date != Some(date) || self.active_set != seen {
            self.cancel();
            self.active_date = Some(date);
            self.active_keys = unique;
            self.active_set = seen;
        }

        if self.tx.is_none() {
            let Some(db) = db else {
                self.last_error = Some("数据库未打开".to_owned());
                return;
            };
            let codes = match db.station_tele_codes() {
                Ok(codes) => codes,
                Err(error) => {
                    self.last_error = Some(format!("读取车站电报码失败：{error}"));
                    return;
                }
            };
            self.start_worker(ctx, StationCodes::from_iter(codes));
        }

        // App 在「查今天」时固定向 12306 查明天：今天的接口常常返回空。
        let api_date = if date == lltdb::date::today() {
            date.tomorrow().unwrap_or(date)
        } else {
            date
        };
        self.active_api_date = Some(api_date);
        let now = Instant::now();
        self.overflow = 0;
        let mut enqueued = 0;
        for key in &self.active_keys {
            if self.requested.contains(key) {
                continue;
            }
            if let Some(entry) = self.entries.get(key) {
                let ttl = if entry.data.is_ok() {
                    CACHE_TTL
                } else {
                    FAIL_TTL
                };
                if now.duration_since(entry.at) < ttl {
                    continue;
                }
            }
            if enqueued >= MAX_PAIRS {
                self.overflow += 1;
                continue;
            }
            let Some(tx) = &self.tx else { break };
            if tx
                .send(Job {
                    generation: self.current,
                    key: key.clone(),
                    api_date,
                })
                .is_ok()
            {
                self.requested.insert(key.clone());
                enqueued += 1;
            } else {
                self.tx = None;
                self.rx = None;
                self.last_error = Some("在线查询线程已退出".to_owned());
                break;
            }
        }
    }

    /// 当前日期 + 结果行的在线票价与余票。
    pub fn row(&self, date: Date, hit: &OdResult) -> Option<&OnlineRow> {
        let key = Key::from_hit(date, hit);
        let entry = self.entries.get(&key)?;
        let ttl = if entry.data.is_ok() {
            CACHE_TTL
        } else {
            FAIL_TTL
        };
        if entry.at.elapsed() >= ttl {
            return None;
        }
        let rows = entry.data.as_ref().ok()?;
        let find = |code: &str| {
            rows.get(code).or_else(|| {
                rows.iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(code))
                    .map(|(_, row)| row)
            })
        };
        find(&hit.display_train).or_else(|| hit.code.split('/').find_map(|part| find(part.trim())))
    }

    /// 真正发给 12306 的日期；和查询日期不同就说明在看「明日余票」。
    pub fn api_date(&self) -> Option<Date> {
        self.active_api_date
    }

    /// 状态栏文案。开关自己已经写着「在线查询」，这里只写状态。
    pub fn status(&self) -> Option<String> {
        self.active_date?;
        if !self.requested.is_empty() {
            return Some("查询中…".to_owned());
        }
        if let Some(error) = &self.last_error {
            return Some(format!("失败，已用本地表：{error}"));
        }
        self.last_success?;
        let time = jiff::ZonedDateTime::now().strftime("%H:%M").to_string();
        let mut text = if self
            .active_api_date
            .is_some_and(|api| Some(api) != self.active_date)
        {
            format!("明日余票 · {time} 更新")
        } else {
            format!("{time} 更新")
        };
        if self.overflow > 0 {
            text.push_str(&format!(" · {} 个站对未查询", self.overflow));
        }
        Some(text)
    }

    /// 状态栏要不要显示「重试」。
    pub fn has_error(&self) -> bool {
        self.last_error.is_some()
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
                let result = match client.left_tickets(&job.key.from, &job.key.to, job.api_date) {
                    // 空数组不是「成功」：多半是日期不在预售期 / 接口没给数据，
                    // 要让界面显示失败并回落本地，而不是假装已更新。
                    Ok(board) if board.trains.is_empty() => Err("在线接口没有返回车次".to_owned()),
                    Ok(board) => Ok(rows_from_board(board)),
                    Err(error) => Err(error.to_string()),
                };
                if msg_tx
                    .send(Msg {
                        generation: job.generation,
                        key: job.key,
                        result,
                    })
                    .is_err()
                {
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

// ── 在线站站校正（规划，本次不实现）─────────────────────────────────
//
// 目标：用 12306 站站结果修正本地结果——两边都有的车次以在线实时票价 / 余票为准；
// 在线有、本地没有的车次新增一行（合成 `OdResult`，沿用 `ONLINE_TRAIN_INDEX = -1`）；
// 本地有、在线没有的车次保留，并用本地库补齐信息。
// 这些函数只占位置，调用会 panic，界面暂不接线。

/// 用 12306 站站结果校正本地结果，返回最终展示的行。
#[allow(dead_code)]
pub(crate) fn reconcile_od_rows(
    _local: &[OdResult],
    _online: &TicketBoard,
    _date: Date,
) -> Vec<OdResult> {
    unimplemented!("待实现：用 12306 站站结果校正本地结果（新增在线车次 / 保留本地车次并补信息）")
}

/// 在线有、本地没有的车次：要新增到结果表里。
#[allow(dead_code)]
pub(crate) fn online_only_trains<'a>(
    _local: &[OdResult],
    online: &'a TicketBoard,
) -> Vec<&'a OnlineTicket> {
    unimplemented!(
        "待实现：找出 12306 有而本地库没有的车次（当前在线共 {} 趟）",
        online.trains.len()
    )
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

    #[test]
    fn key_uses_actual_stations_and_date() {
        let hit = OdResult {
            train_index: 1,
            code: "Z132/Z133".to_owned(),
            display_train: "Z133".to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            depart: String::new(),
            depart_min: 0,
            depart_day: 1,
            from_km: 0,
            arrive: String::new(),
            arrive_min: 0,
            arrive_day: 1,
            to_km: 0,
            from_station: "北京丰台".to_owned(),
            from_station_index: 1,
            to_station: "广州白云".to_owned(),
            to_station_index: 2,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            seat_mask: 0xFFFF,
        };
        let date = Date::new(2026, 12, 5).unwrap();
        let key = Key::from_hit(date, &hit);
        assert_eq!(key.from, "北京丰台");
        assert_eq!(key.to, "广州白云");
        assert_eq!(key.date, date);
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
