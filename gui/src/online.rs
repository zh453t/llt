//! 站站在线票价：后台串行查询 12306，按 `(出发站, 到达站, 日期)` 缓存。
//!
//! 只在用户打开「在线票价」时工作；查询失败 / 车次缺失时由界面回落本地票价表。
//! 一个站对只发一次请求，worker 串行执行并留出间隔，避免打爆 12306。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use jiff::civil::Date;
use lltdb::OdResult;
use lltnet::{FareSlot, OnlineTrain, SeatClass, StationCodes};

/// 在线票价缓存时间。
const CACHE_TTL: Duration = Duration::from_secs(300);
/// 失败后多久内不再自动重试。
const FAIL_TTL: Duration = Duration::from_secs(30);
/// 一次同步最多排队的站对数（模糊查询可能命中很多站对）。
const MAX_PAIRS: usize = 12;
/// worker 两次请求之间的间隔。
const REQUEST_GAP: Duration = Duration::from_millis(400);

/// 在线票价的缓存键。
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
    /// 从接口的一条车次取四列价格。
    fn from_train(train: &OnlineTrain) -> Self {
        let slot = |slot: FareSlot| {
            let (seat, price) = train.price_for_slot(slot)?;
            Some(SeatFare {
                seat,
                price,
                count: train.count(seat).map(str::to_owned),
            })
        };
        let extra = SeatClass::ALL
            .iter()
            .filter(|seat| seat.slot().is_none())
            .filter_map(|seat| {
                train.price_tenths(*seat).map(|price| SeatFare {
                    seat: *seat,
                    price,
                    count: train.count(*seat).map(str::to_owned),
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

struct Entry {
    at: Instant,
    data: Result<HashMap<String, OnlineFare>, String>,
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
    result: Result<HashMap<String, OnlineFare>, String>,
}

/// 在线票价管理器：缓存 + 单 worker。
#[derive(Default)]
pub struct OnlineFares {
    tx: Option<Sender<Job>>,
    rx: Option<Receiver<Msg>>,
    generation: Arc<AtomicU64>,
    current: u64,
    entries: HashMap<Key, Entry>,
    requested: HashSet<Key>,
    active_date: Option<Date>,
    active_keys: Vec<Key>,
    /// 与 `active_keys` 同内容，只用于判断「站对集合没变」，不受行序影响。
    active_set: HashSet<Key>,
    overflow: usize,
    last_success: Option<Instant>,
    last_error: Option<String>,
}

impl OnlineFares {
    /// 换库 / 重开库时清空全部状态并停掉 worker。
    pub fn reset(&mut self) {
        self.tx = None;
        self.rx = None;
        self.entries.clear();
        self.requested.clear();
        self.active_date = None;
        self.active_keys.clear();
        self.active_set.clear();
        self.overflow = 0;
        self.last_success = None;
        self.last_error = None;
        self.next_generation();
    }

    /// 查询条件变了：旧结果作废，但保留已缓存的票价。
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
                    match msg.result {
                        Ok(data) => {
                            self.last_success = Some(at);
                            self.last_error = None;
                            self.entries.insert(msg.key, Entry { at, data: Ok(data) });
                        }
                        Err(error) => {
                            self.last_error = Some(error.clone());
                            self.entries.insert(
                                msg.key,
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

        // App 在「查今天」时固定向 12306 查明天：今天的余票/价格接口常常返回空。
        let api_date = if date == lltdb::date::today() {
            date.tomorrow().unwrap_or(date)
        } else {
            date
        };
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

    /// 当前日期 + 结果行的在线票价。
    pub fn fare(&self, date: Date, hit: &OdResult) -> Option<OnlineFare> {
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
        let data = entry.data.as_ref().ok()?;
        data.get(&hit.display_train)
            .or_else(|| hit.code.split('/').find_map(|part| data.get(part.trim())))
            .cloned()
            .filter(OnlineFare::has_price)
    }

    /// 状态栏文案。开关自己已经写着「在线票价」，这里只写状态，不再重复那四个字。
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
                let result = match client.prices(&job.key.from, &job.key.to, job.api_date) {
                    // 空数组不是「成功」：多半是日期不在预售期 / 接口没给数据，
                    // 要让界面显示失败并回落本地，而不是假装已更新。
                    Ok(board) if board.trains.is_empty() => Err("在线接口没有返回车次".to_owned()),
                    Ok(board) => Ok(board
                        .trains
                        .into_iter()
                        .map(|train| (train.code.clone(), OnlineFare::from_train(&train)))
                        .collect::<HashMap<_, _>>()),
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
