//! 解码数据分片，得到站表 / 车次 / 停站。
//!
//! 布局与 `tools/decode_llt.py` 一致：
//!
//! ```text
//! 车次分片 tN.dat（车次 i 在 t[(i+1)%20].dat）
//!   key  2B base255 车次编号
//!   head 15B [0]车型id [1][2]保留 [3..6]开行起 YYYYMMDD [7..10]开行止
//!            [11..12] 未知 [13..14] base255 停站数 N
//!   停站 N × 7B：站号 base255 | 时 | 分 | 停留分 | 累计 km base255
//!
//! 站台（`plat.dat`）与途中改车次号（`xw.dat`）不在这里解析，
//! 属于附加信息，由 `extras` 补进 [`Stop::platform`] / [`Stop::display_train`]。
//!
//! 车站分片 sN.dat（车站 i 在 s[(i+1)%10].dat）
//!   key 2B base255 站号 | count 2B base255 车次数 M | M × 2B base255 车次编号
//! ```

use std::borrow::Cow;
use std::fs;

use anyhow::{Context, Result, bail};

use crate::archive::{ShardDir, summarize};
use crate::format::{b128, b255, read_index, train_no, type_name};
use crate::xw;

/// 一趟车的全部信息。
#[derive(Debug)]
pub struct Train {
    /// 车次下标（`t.i` 的行号），后来写入 `trains.train_index`。
    pub index: u32,
    /// 车次名全名（`t.i` 原文，可能带 `/`，如 `Z322/Z323`）。
    pub code: String,
    /// 车次号（去掉可选前缀，如 `G1` -> `1`），模糊搜索用。
    pub train_no: String,
    /// 车型 id（`t.i` 头里的第 1 字节）：票价公式用它分空调/非空调、快速/普快。
    pub type_id: u8,
    /// 车型名（如「高速动车」「新空调快速」）。
    pub kind: String,
    /// 席别掩码（`xw.dat` 的 `seatMask`；没有记录时 0xFFFF）。
    pub seat_mask: u16,
    /// 开行区间首日（`YYYYMMDD`）。
    pub date_from: u32,
    /// 开行区间末日（`YYYYMMDD`）。
    pub date_to: u32,
    /// `t.rule` 的行号（0 起）：开行周期的「周期 + 掩码」。
    ///
    /// `(rule_index, date_from)` 两个数就能推出每一天开不开行，见
    /// `docs/llt-format-reverse-engineering.md` §12。
    pub rule_index: u32,
    /// 停站列表，按站序排列。
    pub stops: Vec<Stop>,
}

/// 一条停站记录（时间已按跨天累加）。
///
/// 站名、时刻文本、第几天、停留分钟都不存副本：它们都能从车站表或
/// `arrive_min` / `depart_min` 现算，解码时省下几十万次字符串分配。
#[derive(Debug)]
pub struct Stop {
    /// 车站下标（`s.i` 的行号）。
    pub station_index: u32,
    /// 途中改车次号后的显示车次；`None` 表示用 `t.i` 车次名的第一段。
    pub display_train: Option<String>,
    /// 站台 / 出站口提示（`plat.dat`），没有数据时为空字符串。
    pub platform: String,
    /// 该站是否为这趟车的调向站（`extra.dat` S4）。
    pub is_turn: bool,
    /// 从始发站算起的累计里程。
    pub km: u32,
    /// 到达时刻换算成「始发当天 0 点起的分钟数」，跨天已累加。
    pub arrive_min: u32,
    /// 发车时刻换算成「始发当天 0 点起的分钟数」。
    pub depart_min: u32,
}

impl Stop {
    /// 站名（按 `stations` 取；越界时给出 `?<下标>` 占位）。
    pub fn station<'a>(&self, stations: &'a [String]) -> Cow<'a, str> {
        station_name(stations, self.station_index)
    }

    /// 这一站在整趟车里显示的车次号。
    pub fn display<'a>(&'a self, train_code: &'a str) -> &'a str {
        self.display_train
            .as_deref()
            .unwrap_or_else(|| xw::first_part(train_code))
    }

    /// 到达时刻文本 `HH:MM`。
    pub fn arrive(&self) -> String {
        hhmm(self.arrive_min)
    }

    /// 发车时刻文本 `HH:MM`。
    pub fn depart(&self) -> String {
        hhmm(self.depart_min)
    }

    /// 停留分钟数。
    pub fn dwell(&self) -> u32 {
        self.depart_min.saturating_sub(self.arrive_min)
    }

    /// 到达日是始发后的第几天（1 起）。
    pub fn day(&self) -> u32 {
        self.arrive_min / 1440 + 1
    }
}

/// 解析后的完整数据集。
#[derive(Debug)]
pub struct Dataset {
    /// 站表（`s.i` 原文顺序），下标即 `station_index`。
    pub stations: Vec<String>,
    /// `t.i` 的车次号，下标即 `train_index`。
    pub train_codes: Vec<String>,
    /// 解出的全部车次（已按 [`Train::index`] 排序）。
    pub trains: Vec<Train>,
    /// 与 `stations` 等长：`sN.dat` 里该站的车次数。
    pub station_train_counts: Vec<usize>,
    /// 值得告诉用户的非致命问题。
    pub notes: Vec<String>,
}

impl Dataset {
    /// 全部停站条数（写库进度的分母）。
    pub fn stop_count(&self) -> usize {
        self.trains.iter().map(|train| train.stops.len()).sum()
    }
}

/// 从分片目录解出全部数据。
pub fn load(shards: &ShardDir) -> Result<Dataset> {
    let stations = read_index(&shards.read("s.i")?, "s.i")?;
    let codes = read_index(&shards.read("t.i")?, "t.i")?;

    let mut trains = Vec::new();
    for shard in 0..20 {
        let name = format!("t{shard}.dat");
        let bytes = shards.read(&name)?;
        let mut parsed =
            parse_train_shard(&bytes, &codes).with_context(|| format!("解析 {name} 失败"))?;
        trains.append(&mut parsed);
    }
    trains.sort_by_key(|train| train.index);

    let mut station_train_counts = vec![0usize; stations.len()];
    let mut missing_shards = Vec::new();
    for shard in 0..10 {
        let name = format!("s{shard}.dat");
        let Some(path) = shards.path(&name) else {
            missing_shards.push(name);
            continue;
        };
        let bytes = fs::read(&path).with_context(|| format!("无法读取 {}", path.display()))?;
        for (station, count) in
            parse_station_shard(&bytes).with_context(|| format!("解析 {name} 失败"))?
        {
            if let Some(slot) = station_train_counts.get_mut(station as usize) {
                *slot = count;
            }
        }
    }

    let notes = collect_notes(&trains, &codes, &stations, &missing_shards);

    Ok(Dataset {
        stations,
        train_codes: codes,
        trains,
        station_train_counts,
        notes,
    })
}

fn collect_notes(
    trains: &[Train],
    codes: &[String],
    stations: &[String],
    missing_shards: &[String],
) -> Vec<String> {
    let mut notes = Vec::new();
    if !missing_shards.is_empty() {
        notes.push(format!(
            "缺少 {} 个车站分片（{}），stations.csv 的「车站车次数」会记为 0",
            missing_shards.len(),
            summarize(missing_shards)
        ));
    }

    let unnamed_trains = trains
        .iter()
        .filter(|train| train.index as usize >= codes.len())
        .count();
    if unnamed_trains > 0 {
        notes.push(format!(
            "{unnamed_trains} 个车次编号超出 t.i 范围，车次号用 ?<编号> 占位"
        ));
    }

    let unknown_stops = trains
        .iter()
        .flat_map(|train| &train.stops)
        .filter(|stop| stop.station_index as usize >= stations.len())
        .count();
    if unknown_stops > 0 {
        notes.push(format!(
            "{unknown_stops} 条停站记录的站号超出 s.i 范围，站名用 ?<编号> 占位"
        ));
    }
    notes
}

/// 解析一个车次分片。记录长度不足时保留已解析部分，与 Python 实现一致。
fn parse_train_shard(bytes: &[u8], codes: &[String]) -> Result<Vec<Train>> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset + 17 <= bytes.len() {
        let index = b255(bytes, offset);
        let header = &bytes[offset + 2..offset + 17];
        let count = b255(header, 13) as usize;

        let mut raw = Vec::with_capacity(count.min(64));
        let mut cursor = offset + 17;
        for _ in 0..count {
            if cursor + 7 > bytes.len() {
                break;
            }
            let record = &bytes[cursor..cursor + 7];
            raw.push(RawStop {
                station_index: b255(record, 0),
                hour: record[2],
                minute: record[3],
                dwell: record[4],
                km: b255(record, 5),
            });
            cursor += 7;
        }

        let code = codes
            .get(index as usize)
            .cloned()
            .unwrap_or_else(|| format!("?{index}"));
        let stops = build_stops(raw);
        out.push(Train {
            index,
            train_no: train_no(&code).to_owned(),
            type_id: header[0],
            kind: type_name(&code, header[0]),
            // `extras.annotate_stops` 会按 xw.dat 覆盖；缺数据时按「全部席别」处理。
            seat_mask: 0xFFFF,
            code,
            date_from: b128(header, 3, 4),
            date_to: b128(header, 7, 4),
            rule_index: b255(header, 11),
            stops,
        });
        offset = cursor;
    }
    Ok(out)
}

struct RawStop {
    station_index: u32,
    hour: u8,
    minute: u8,
    dwell: u8,
    km: u32,
}

/// 把「时:分 + 停留」换算成自首站起的绝对分钟数，并处理跨天。
fn build_stops(raw: Vec<RawStop>) -> Vec<Stop> {
    let mut stops = Vec::with_capacity(raw.len());
    let mut previous_departure: Option<u32> = None;

    for stop in raw {
        let clock = u32::from(stop.hour) * 60 + u32::from(stop.minute);
        let arrive_min = match previous_departure {
            None => clock,
            Some(previous) => {
                let day = previous.saturating_sub(clock).div_ceil(1440);
                clock + 1440 * day
            }
        };
        let depart_min = arrive_min + u32::from(stop.dwell);

        stops.push(Stop {
            station_index: stop.station_index,
            display_train: None,
            platform: String::new(),
            is_turn: false,
            km: stop.km,
            arrive_min,
            depart_min,
        });
        previous_departure = Some(depart_min);
    }
    stops
}

fn hhmm(minutes: u32) -> String {
    format!("{:02}:{:02}", (minutes / 60) % 24, minutes % 60)
}

/// `stations[index]`；越界时返回 `?<下标>`。
pub(crate) fn station_name(stations: &[String], index: u32) -> Cow<'_, str> {
    match stations.get(index as usize) {
        Some(name) => Cow::Borrowed(name.as_str()),
        None => Cow::Owned(format!("?{index}")),
    }
}

/// 解析车站分片：站号 -> 车次编号数量。
///
/// 这里只需要每个站的车次数（写 `stations.csv`），不必把整份编号表建出来。
fn parse_station_shard(bytes: &[u8]) -> Result<Vec<(u32, usize)>> {
    let mut out = Vec::new();
    let mut offset = 0;
    while offset + 4 <= bytes.len() {
        let station = b255(bytes, offset);
        let count = b255(bytes, offset + 2) as usize;
        offset += 4;
        for i in 0..count {
            if offset + 2 > bytes.len() {
                bail!("记录被截断：车站 {station} 的第 {} 个车次编号缺失", i + 1);
            }
            offset += 2;
        }
        out.push((station, count));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::progress::Silent;

    fn fixture() -> Option<PathBuf> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../out/data/an.db");
        path.exists().then_some(path)
    }

    #[test]
    fn decodes_repo_fixture() {
        let Some(archive) = fixture() else {
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let shards = crate::archive::unpack(&archive, tmp.path(), &Silent).unwrap();
        let data = load(&shards).unwrap();

        assert!(data.stations.len() > 3_000, "{}", data.stations.len());
        assert!(data.trains.len() > 13_000, "{}", data.trains.len());
        assert!(data.stop_count() > 120_000, "{}", data.stop_count());
        assert!(
            data.trains
                .windows(2)
                .all(|pair| pair[0].index < pair[1].index),
            "车次应按编号排序"
        );

        // README 里的已知样例：G1 北京南 06:30 -> 上海虹桥 11:24，1318 km。
        let g1 = data
            .trains
            .iter()
            .find(|train| train.code == "G1" && train.stops.len() > 2)
            .expect("G1");
        assert_eq!(g1.stops.first().unwrap().station(&data.stations), "北京南");
        assert_eq!(g1.stops.first().unwrap().depart(), "06:30");
        assert_eq!(g1.stops.last().unwrap().station(&data.stations), "上海虹桥");
        assert_eq!(g1.stops.last().unwrap().arrive(), "11:24");
        assert_eq!(g1.stops.last().unwrap().km, 1318);
        assert_eq!(g1.train_no, "1");

        // 跨天：1461 北京 11:59 -> 次日 06:45，1463 km。
        let t1461 = data
            .trains
            .iter()
            .find(|train| train.code == "1461")
            .expect("1461");
        let last = t1461.stops.last().unwrap();
        assert_eq!(last.station(&data.stations), "上海");
        assert_eq!(last.arrive(), "06:45");
        assert_eq!(last.day(), 2);
        assert_eq!(last.km, 1463);
    }

    #[test]
    fn keeps_partially_parsed_shard() {
        // 15 字节头 + 1 条完整停站 + 1 条残缺停站。
        let mut bytes = vec![0x00, 0x00];
        let mut header = [0u8; 15];
        header[13] = 0;
        header[14] = 2;
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(&[0x00, 0x01, 7, 30, 3, 0x00, 0x0A]);
        bytes.extend_from_slice(&[0x00]);

        let stations = vec!["甲".to_string(), "乙".to_string(), "丙".to_string()];
        let codes = vec!["G1".to_string()];
        let trains = parse_train_shard(&bytes, &codes).unwrap();
        assert_eq!(trains.len(), 1);
        assert_eq!(trains[0].index, 0);
        assert_eq!(trains[0].code, "G1");
        assert_eq!(trains[0].stops.len(), 1);
        assert_eq!(trains[0].stops[0].station(&stations), "乙");
        assert_eq!(trains[0].stops[0].arrive(), "07:30");
        assert_eq!(trains[0].stops[0].depart(), "07:33");
    }

    #[test]
    fn rolls_day_over_midnight() {
        let raw = vec![
            RawStop {
                station_index: 0,
                hour: 23,
                minute: 50,
                dwell: 5,
                km: 0,
            },
            RawStop {
                station_index: 1,
                hour: 0,
                minute: 20,
                dwell: 0,
                km: 100,
            },
            RawStop {
                station_index: 2,
                hour: 1,
                minute: 0,
                dwell: 0,
                km: 150,
            },
        ];
        let stops = build_stops(raw);
        assert_eq!(stops[0].day(), 1);
        assert_eq!(stops[0].depart_min, 23 * 60 + 55);
        assert_eq!(stops[1].day(), 2);
        assert_eq!(stops[1].arrive(), "00:20");
        assert_eq!(stops[1].arrive_min, 1440 + 20);
        assert_eq!(stops[2].day(), 2);
        assert_eq!(stops[2].arrive_min, 1440 + 60);
    }

    #[test]
    fn detects_truncated_station_shard() {
        // 站号 3，车次数 2，但只有 1 个车次编号。
        let bytes = [0x00, 0x03, 0x00, 0x02, 0x00, 0x01];
        let err = parse_station_shard(&bytes).unwrap_err().to_string();
        assert!(err.contains("截断"), "{err}");
    }
}
