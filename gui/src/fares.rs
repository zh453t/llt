//! 在线票价的盘上缓存（配置旁的 `llt-fares.json`）。
//!
//! 目的只有一个：同一个站对下次进来，**首帧就能按真价排序**，然后后台照旧刷新。
//! 刷新的那批请求本来就要发，所以用户感知是「又快又准」，不是多花请求。
//!
//! 存什么、不存什么：
//! - 只存票价（四列 + 附加席别），**余票不落盘**——一小时前的「有票」会骗人；
//!   重建出来的 [`OnlineRow`] 里 `count` 全是 `None`，界面该列显示 `—`，等这一轮刷回来。
//! - 只存成功的站对：失败 / 12306 拒卖（预售期、缺电报码）留给下次重查，
//!   否则一次网络抖动会被永久记住。
//! - 补录行（12306 有、本地库没有的车次）不走这里：`OnlineQueries::rows_for` 只读内存。
//!
//! 失效：键里带日期（票价随日期浮动），过期日期在加载时就丢；超过 [`STALE_DAYS`] 的
//! 记录不再用于首帧排序；条数按 [`MAX_PAIRS`] 截断，先丢最旧的。

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use jiff::civil::Date;
use lltnet::seat::SeatClass;
use serde::{Deserialize, Serialize};

use crate::online::{Key, OnlineFare, OnlineRow, SeatFare};

/// 盘上结构版本；对不上整份丢弃（宁可没有缓存，也不能按错的结构读）。
const SCHEMA_VERSION: u32 = 1;
/// 超过这么多天的记录不再用于首帧排序。
const STALE_DAYS: i64 = 7;
/// 最多留这么多个站对，按 `fetched_at` 丢最旧的。
const MAX_PAIRS: usize = 300;

/// 一个站对的陈旧结果：这一轮还没查到之前，先用它顶着。
#[derive(Clone, Debug)]
pub(crate) struct StalePair {
    /// 上次查到的时间（unix 秒）。
    pub(crate) fetched_at: i64,
    /// 车次号 → 一行在线数据（`count` 一律为 `None`）。
    pub(crate) rows: HashMap<String, OnlineRow>,
}

/// 盘上的一个站对。
#[derive(Serialize, Deserialize)]
struct PairRecord {
    from: String,
    to: String,
    date: Date,
    fetched_at: i64,
    #[serde(default)]
    trains: Vec<TrainRecord>,
}

/// 盘上的一趟车：只要车次号与票价，余票不存。
#[derive(Serialize, Deserialize)]
struct TrainRecord {
    code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hard: Option<SeatRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    soft: Option<SeatRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hard_sleeper: Option<SeatRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    soft_sleeper: Option<SeatRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extra: Vec<SeatRecord>,
}

/// 一档席位价：席别用 12306 的代码记，价格单位「角」。
#[derive(Serialize, Deserialize)]
struct SeatRecord {
    seat: String,
    price: i64,
}

#[derive(Serialize, Deserialize)]
struct FaresFile {
    schema_version: u32,
    #[serde(default)]
    pairs: Vec<PairRecord>,
}

/// 读回盘上的缓存。文件不存在 / 坏掉 / 版本不对都返回空表，不报错——
/// 缓存坏了只是回到「首帧没有价」，不该打断用户。
pub(crate) fn load(path: &Path, today: Date) -> HashMap<Key, StalePair> {
    let Ok(text) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    let Ok(file) = serde_json::from_str::<FaresFile>(&text) else {
        return HashMap::new();
    };
    if file.schema_version != SCHEMA_VERSION {
        return HashMap::new();
    }
    let mut pairs: HashMap<Key, StalePair> = HashMap::new();
    for record in retain_fresh(file.pairs, today, now_seconds()) {
        let rows = record
            .trains
            .into_iter()
            .filter_map(|train| Some((train.code.clone(), train.into_row()?)))
            .collect();
        pairs.insert(
            Key {
                from: record.from,
                to: record.to,
                date: record.date,
            },
            StalePair {
                fetched_at: record.fetched_at,
                rows,
            },
        );
    }
    pairs
}

/// 落盘：`fresh` 是这一轮内存里查到的（覆盖同名站对的旧记录），`stale` 是加载进来的
/// 那一份。合并、剪枝后原子替换（先写临时文件再 rename），失败只返回错误、不留下半份文件。
pub(crate) fn save<'a>(
    path: &Path,
    fresh: impl IntoIterator<Item = (Key, i64, &'a HashMap<String, OnlineRow>)>,
    stale: &HashMap<Key, StalePair>,
    today: Date,
) -> io::Result<()> {
    let mut records: HashMap<Key, PairRecord> = HashMap::new();
    for (key, pair) in stale {
        records.insert(key.clone(), pair.record(key));
    }
    // 新查到的覆盖旧记录：同一站对同一天只留一份。
    for (key, fetched_at, rows) in fresh {
        records.insert(
            key.clone(),
            PairRecord {
                from: key.from,
                to: key.to,
                date: key.date,
                fetched_at,
                trains: rows.values().map(TrainRecord::from_row).collect(),
            },
        );
    }
    let pairs = retain_fresh(records.into_values().collect(), today, now_seconds());
    let file = FaresFile {
        schema_version: SCHEMA_VERSION,
        pairs,
    };
    let text = serde_json::to_string(&file).map_err(io::Error::other)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temp, text)?;
    fs::rename(&temp, path).inspect_err(|_| {
        let _ = fs::remove_file(&temp);
    })
}

/// 「12-19 查询的旧价格」里的那个日期。
pub(crate) fn stale_label(fetched_at: i64) -> String {
    jiff::Timestamp::from_second(fetched_at)
        .map(|time| {
            time.to_zoned_datetime(jiff::tz::TimeZone::system())
                .date()
                .strftime("%m-%d")
                .to_string()
        })
        .unwrap_or_else(|_| "—".to_owned())
}

/// 当前的 unix 秒：盘上用墙钟（`Instant` 跨进程没有意义）。
pub(crate) fn now_seconds() -> i64 {
    jiff::Timestamp::now().as_second()
}

/// 丢掉过期日期与太旧的记录，再按 `fetched_at` 保留最新的 [`MAX_PAIRS`] 个。
fn retain_fresh(mut pairs: Vec<PairRecord>, today: Date, now: i64) -> Vec<PairRecord> {
    let horizon = now - STALE_DAYS * 24 * 60 * 60;
    pairs.retain(|pair| pair.date >= today && pair.fetched_at >= horizon);
    // 新的在前；同一秒的按站对排序，保证同样的输入写出同样的文件。
    pairs.sort_by(|a, b| {
        b.fetched_at
            .cmp(&a.fetched_at)
            .then_with(|| (&a.from, &a.to, a.date).cmp(&(&b.from, &b.to, b.date)))
    });
    pairs.truncate(MAX_PAIRS);
    pairs
}

impl StalePair {
    fn record(&self, key: &Key) -> PairRecord {
        PairRecord {
            from: key.from.clone(),
            to: key.to.clone(),
            date: key.date,
            fetched_at: self.fetched_at,
            trains: self.rows.values().map(TrainRecord::from_row).collect(),
        }
    }
}

impl TrainRecord {
    fn from_row(row: &OnlineRow) -> Self {
        Self {
            code: row.ticket.code.clone(),
            hard: row.fare.hard.as_ref().map(SeatRecord::from_seat),
            soft: row.fare.soft.as_ref().map(SeatRecord::from_seat),
            hard_sleeper: row.fare.hard_sleeper.as_ref().map(SeatRecord::from_seat),
            soft_sleeper: row.fare.soft_sleeper.as_ref().map(SeatRecord::from_seat),
            extra: row.fare.extra.iter().map(SeatRecord::from_seat).collect(),
        }
    }

    /// 还成一行的在线数据。余票一律为空（见模块文档）。
    fn into_row(self) -> Option<OnlineRow> {
        let fare = OnlineFare {
            hard: self.hard.and_then(SeatRecord::into_seat),
            soft: self.soft.and_then(SeatRecord::into_seat),
            hard_sleeper: self.hard_sleeper.and_then(SeatRecord::into_seat),
            soft_sleeper: self.soft_sleeper.and_then(SeatRecord::into_seat),
            extra: self
                .extra
                .into_iter()
                .filter_map(SeatRecord::into_seat)
                .collect(),
        };
        if !fare.has_price() {
            return None;
        }
        Some(OnlineRow {
            fare,
            ticket: lltnet::ticket::OnlineTicket {
                code: self.code,
                ..Default::default()
            },
        })
    }
}

impl SeatRecord {
    fn from_seat(seat: &SeatFare) -> Self {
        Self {
            seat: seat_tag(seat.seat).to_owned(),
            price: seat.price,
        }
    }

    fn into_seat(self) -> Option<SeatFare> {
        Some(SeatFare {
            seat: seat_from_tag(&self.seat)?,
            price: self.price,
            count: None,
        })
    }
}

/// 席别 → 盘上的短名：12306 的席别代码，`Yb` 没有代码、单独给 `yb`。
fn seat_tag(seat: SeatClass) -> &'static str {
    match seat {
        SeatClass::Yb => "yb",
        other => other.code(),
    }
}

/// 盘上的短名 → 席别；认不出来就当这档价不存在。
fn seat_from_tag(tag: &str) -> Option<SeatClass> {
    match tag {
        "yb" => Some(SeatClass::Yb),
        other => SeatClass::from_code(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> Date {
        Date::new(2026, 12, 10).unwrap()
    }

    fn key(from: &str, to: &str, date: Date) -> Key {
        Key {
            from: from.to_owned(),
            to: to.to_owned(),
            date,
        }
    }

    fn seat(seat: SeatClass, price: i64) -> SeatFare {
        SeatFare {
            seat,
            price,
            count: Some("有".to_owned()),
        }
    }

    fn rows() -> HashMap<String, OnlineRow> {
        let mut row = OnlineRow {
            fare: OnlineFare::default(),
            ticket: lltnet::ticket::OnlineTicket {
                code: "G1".to_owned(),
                ..Default::default()
            },
        };
        row.fare.hard = Some(seat(SeatClass::Ze, 5530));
        row.fare.soft = Some(seat(SeatClass::Zy, 9330));
        row.fare.extra = vec![seat(SeatClass::Swz, 17480)];
        HashMap::from([("G1".to_owned(), row)])
    }

    /// 临时文件名带进程号，测试之间互不干扰。
    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("llt-fares-{name}-{}.json", std::process::id()))
    }

    #[test]
    fn round_trip_keeps_prices_and_drops_counts() {
        let path = temp_path("round-trip");
        let _ = fs::remove_file(&path);
        let key = key("北京南", "上海虹桥", today());
        let now = now_seconds();
        save(
            &path,
            [(key.clone(), now, &rows())],
            &HashMap::new(),
            today(),
        )
        .unwrap();

        let loaded = load(&path, today());
        let pair = loaded.get(&key).expect("同一天同站对该读回来");
        assert_eq!(pair.fetched_at, now);
        let row = &pair.rows["G1"];
        assert_eq!(row.fare.hard_price(), Some(5530), "硬座 / 二等座价不能变");
        assert_eq!(row.fare.soft_price(), Some(9330));
        assert_eq!(row.fare.extra.len(), 1);
        assert_eq!(
            row.fare.extra[0].count, None,
            "余票不落盘：界面该列显示 —，等这一轮刷回来"
        );
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn expired_dates_older_records_and_bad_files_are_dropped() {
        let path = temp_path("prune");
        let _ = fs::remove_file(&path);
        let now = now_seconds();
        let yesterday = today().yesterday().unwrap();
        let stale = [
            (key("北京南", "上海虹桥", yesterday), now),
            (key("北京南", "上海虹桥", today()), now - 8 * 24 * 3600),
        ];
        let fresh = [(key("北京南", "南京南", today()), now)];
        let empty = empty_rows();
        save(
            &path,
            fresh.iter().map(|(key, at)| (key.clone(), *at, &empty)),
            &stale
                .iter()
                .map(|(key, at)| {
                    (
                        key.clone(),
                        StalePair {
                            fetched_at: *at,
                            rows: HashMap::new(),
                        },
                    )
                })
                .collect(),
            today(),
        )
        .unwrap();

        let loaded = load(&path, today());
        assert_eq!(loaded.len(), 1, "昨天的、超 7 天的都该丢掉");
        assert!(loaded.contains_key(&key("北京南", "南京南", today())));

        fs::write(&path, "{ 这不是 JSON").unwrap();
        assert!(
            load(&path, today()).is_empty(),
            "坏文件当没有缓存，不 panic"
        );

        fs::write(&path, r#"{"schema_version":999,"pairs":[]}"#).unwrap();
        assert!(load(&path, today()).is_empty(), "版本不对整份丢弃");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn keeps_the_newest_pairs_when_over_capacity() {
        let now = now_seconds();
        let mut fresh = Vec::new();
        for index in 0..MAX_PAIRS + 5 {
            fresh.push((
                key(&format!("站{index}"), "上海虹桥", today()),
                now - index as i64,
            ));
        }
        let path = temp_path("cap");
        let _ = fs::remove_file(&path);
        let empty = empty_rows();
        save(
            &path,
            fresh.iter().map(|(key, at)| (key.clone(), *at, &empty)),
            &HashMap::new(),
            today(),
        )
        .unwrap();
        let loaded = load(&path, today());
        assert_eq!(loaded.len(), MAX_PAIRS);
        assert!(
            loaded.contains_key(&key("站0", "上海虹桥", today())),
            "先丢最旧的"
        );
        assert!(!loaded.contains_key(&key(&format!("站{}", MAX_PAIRS + 4), "上海虹桥", today())));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn every_seat_round_trips_through_its_tag() {
        for seat in SeatClass::ALL {
            let tag = seat_tag(*seat);
            assert_eq!(seat_from_tag(tag), Some(*seat), "{tag} 认不回来");
        }
    }

    #[test]
    fn stale_label_is_month_and_day() {
        // 2026-12-19 12:00 +08:00 的 unix 秒。
        let at = 1_797_566_400;
        assert_eq!(stale_label(at).len(), 5, "形如 12-19");
        assert!(stale_label(0).len() <= 5);
    }

    fn empty_rows() -> HashMap<String, OnlineRow> {
        HashMap::new()
    }
}
