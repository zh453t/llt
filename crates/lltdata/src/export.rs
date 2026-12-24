//! 导出：SQLite（默认）或 CSV（`--csv`）。
//!
//! ```sql
//! meta         (key, value)
//! lines        (line_code, line_name)                     线路
//! line_stations(line_code, seq, station, tele_code, flag, km)
//! route_lines  (line_id, name)                           经由里出现的线路名（含跨线合并名）
//! route_nodes  (node_id, name)                           经由里的非车站点名（线路所等）
//! train_routes (train_index, points BLOB)                车次经由（按车次压缩的点序列）
//! duties       (duty_id, start_date, end_date, company, formation, chain)   交路
//! duty_segments(duty_id, seq, label, code)
//! duty_trains  (train_index, duty_id, seq)          交路段 -> 车次（构建时解析）
//! dining_cars  (train_index, start_date, end_date, coach)
//! city_nodes      (node_id, city)                      城市名虚拟节点
//! same_city_groups(group_id, group_name, head_station_index, is_city_node)
//! same_city_members(group_id, station_index, station, seq)
//! tele_aliases (station, tele_code)                    站名-电报码
//! price_rates  (km_from, km_to, ...)                    普通票价表（113 档）
//! price_pairs  (pair_id, file, station_a, station_b)     特殊计价站对
//! price_items  (pair_id, kind, type_id, flag, item, seq, value)
//!              站对的默认 / 车型覆盖 / pk 四组价（item 保持原始顺序）
//! public_fares (train_index, stops, fares)              12306 公布票价（脚本同步写入）
//! ```

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, params};

use crate::decode::Dataset;
use crate::extras::Extras;
use crate::price::{self, Prices};
use crate::samecity;

/// SQLite 输出文件名（写在输出目录下）。
pub const SQLITE_FILE: &str = "llt-timetable.sqlite";

/// `meta.schema_version`，表结构变化时 +1
/// （2 = 经由 / 交路 / 餐车；3 = 经由点标注是否为车站；4 = 同城车站；
/// 5 = 停站增加 `display_train` / `platform`；6 = 车次增加 `type_id`，票价表；
/// 7 = 停站增加 `is_turn`（调向站）；8 = ？；9 = `public_fares`（12306 公布票价）；
/// 10 = 删冗余索引；`stops` 改 `WITHOUT ROWID` 并去掉可推导列；
/// `train_routes` 改按车次压缩 BLOB + `route_lines` / `route_nodes` 字典）。
pub const SCHEMA_VERSION: i64 = 10;

/// SQLite `application_id`：`"LLT"` + 版本 1，用于识别本工具生成的库。
const APPLICATION_ID: i64 = 0x4C4C_5401;

/// 写进 `meta` 表的数据包来源信息。
#[derive(Debug, Clone, Default)]
pub struct Meta {
    /// 数据包里的 `ver.txt`（YYYYMMDD），即官方数据版本；缺失时为 `None`。
    pub data_version: Option<String>,
    /// 生成时间（RFC3339，UTC）。
    pub built_at: String,
    /// 下载地址，或本地输入路径。
    pub source: String,
    /// HTTP `Last-Modified`（只有下载时有）。
    pub source_last_modified: Option<String>,
    /// HTTP `ETag`（只有下载时有）。
    pub etag: Option<String>,
    /// 数据包字节数。
    pub archive_bytes: Option<u64>,
    /// 线上版本接口声明的数据版本（用于对照 `ver.txt`，可选）。
    pub remote_data_version: Option<String>,
    /// 线上 APK 版本（用于提醒解码器是否需要适配）。
    pub remote_app_version: Option<String>,
    /// 版本接口地址。
    pub version_source: Option<String>,
}

impl Meta {
    /// `20261108` -> `2026-11-08`，格式不对时返回 `None`。
    pub fn data_date(&self) -> Option<String> {
        lltdb::date::parse_version(self.data_version.as_deref()?).map(lltdb::date::date_ymd)
    }

    /// 数据版本作为 `PRAGMA user_version` 整数（YYYYMMDD）。
    pub fn data_version_int(&self) -> Option<i64> {
        lltdb::date::parse_version(self.data_version.as_deref()?)
    }
}

/// Python 的 `csv.writer` 用 utf-8-sig，这里保持一致（Excel 打开不乱码）。
const BOM: &[u8] = b"\xEF\xBB\xBF";

const STATIONS_CSV: &str = "stations.csv";
const TRAINS_CSV: &str = "trains.csv";
const STOPS_CSV: &str = "stops.csv";
const TRAIN_ROUTES_CSV: &str = "train_routes.csv";
const DUTIES_CSV: &str = "duties.csv";
const DINING_CARS_CSV: &str = "dining_cars.csv";
const SAME_CITY_CSV: &str = "same_city.csv";
const CITY_NODES_CSV: &str = "city_nodes.csv";
const TELE_ALIASES_CSV: &str = "tele_aliases.csv";
const PRICES_CSV: &str = "prices.csv";
/// `--csv` 模式下与 CSV 并排写的元信息文件（内容同 `meta` 表）。
pub const META_JSON: &str = "meta.json";

/// `--csv` 模式必须存在的文件；缺一个就说明这次构建没写完。
///
/// 文件名只在上面的常量里定，[`crate::local`] 检查时直接用这一份，
/// 改文件名不会漏掉检查。（`dining_cars` / `city_nodes` / `tele_aliases` /
/// `prices` 只在有数据时才写，不算必须。）
pub const REQUIRED_CSVS: [&str; 6] = [
    STATIONS_CSV,
    TRAINS_CSV,
    STOPS_CSV,
    TRAIN_ROUTES_CSV,
    DUTIES_CSV,
    SAME_CITY_CSV,
];

const DDL: &str = "
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT NOT NULL);
CREATE TABLE trains (train_index INTEGER PRIMARY KEY, train TEXT NOT NULL,
    train_no TEXT, type TEXT,
    date_from INTEGER, date_to INTEGER, total_km INTEGER, days INTEGER,
    first_station TEXT, last_station TEXT,
    -- t.rule 的行号：配合 date_from 推出每一天开不开行。
    rule_index INTEGER,
    -- 车型 id（t.i 头里第 1 字节）：票价公式用它分空调/非空调、快速/普快。
    type_id INTEGER,
    -- xw.dat 的席别掩码：决定票价列的四个席位显不显示；缺省全 1。
    seat_mask INTEGER NOT NULL DEFAULT 65535);
-- 开行周期（t.rule）：period 天一轮，mask 的第 k 位为 1 表示第 k 天开行。
CREATE TABLE train_rules (rule_index INTEGER PRIMARY KEY,
    period INTEGER NOT NULL, mask INTEGER NOT NULL);
CREATE TABLE stops (
    train_index INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    station_index INTEGER NOT NULL,
    display_train TEXT NOT NULL,
    km INTEGER NOT NULL,
    arrive_min INTEGER NOT NULL,
    depart_min INTEGER NOT NULL,
    platform TEXT,
    -- extra.dat S4：该站是这趟车的调向站。
    is_turn INTEGER NOT NULL DEFAULT 0,
    -- 时刻 / 停留 / 第几天都从累计分钟推导，避免同一事实存两份。
    arrive TEXT GENERATED ALWAYS AS
        (printf('%02d:%02d', (arrive_min % 1440) / 60, arrive_min % 60)) VIRTUAL,
    depart TEXT GENERATED ALWAYS AS
        (printf('%02d:%02d', (depart_min % 1440) / 60, depart_min % 60)) VIRTUAL,
    dwell_min INTEGER GENERATED ALWAYS AS (depart_min - arrive_min) VIRTUAL,
    day INTEGER GENERATED ALWAYS AS (arrive_min / 1440 + 1) VIRTUAL,
    PRIMARY KEY (train_index, seq)
) WITHOUT ROWID;
CREATE TABLE lines (line_code INTEGER PRIMARY KEY, line_name TEXT NOT NULL);
CREATE TABLE line_stations (line_code INTEGER NOT NULL, seq INTEGER NOT NULL,
    station TEXT NOT NULL, tele_code TEXT, flag INTEGER, km INTEGER,
    PRIMARY KEY (line_code, seq)) WITHOUT ROWID;
-- 经由名 / 非车站经由点名（线路所等）；`train_routes` 只存 id + 里程增量。
CREATE TABLE route_lines (line_id INTEGER PRIMARY KEY, name TEXT NOT NULL);
CREATE TABLE route_nodes (node_id INTEGER PRIMARY KEY, name TEXT NOT NULL);
-- 每个车次一行：点按站序连续排开，不存 seq 和点数；格式见 `write_train_routes`。
CREATE TABLE train_routes (train_index INTEGER PRIMARY KEY, points BLOB NOT NULL);
CREATE TABLE duties (duty_id INTEGER PRIMARY KEY, start_date INTEGER NOT NULL,
    end_date INTEGER NOT NULL, company TEXT NOT NULL, formation TEXT NOT NULL,
    chain TEXT NOT NULL);
CREATE TABLE duty_segments (duty_id INTEGER NOT NULL, seq INTEGER NOT NULL,
    label TEXT NOT NULL, code TEXT NOT NULL, PRIMARY KEY (duty_id, seq)) WITHOUT ROWID;
CREATE TABLE duty_trains (train_index INTEGER NOT NULL, duty_id INTEGER NOT NULL,
    seq INTEGER NOT NULL, PRIMARY KEY (train_index, duty_id, seq)) WITHOUT ROWID;
CREATE TABLE dining_cars (train_index INTEGER NOT NULL, start_date INTEGER NOT NULL,
    end_date INTEGER NOT NULL, coach TEXT NOT NULL,
    PRIMARY KEY (train_index, start_date, coach)) WITHOUT ROWID;
CREATE TABLE city_nodes (node_id INTEGER PRIMARY KEY, city TEXT NOT NULL);
CREATE TABLE same_city_groups (group_id INTEGER PRIMARY KEY, group_name TEXT NOT NULL,
    head_station_index INTEGER, is_city_node INTEGER NOT NULL
        CHECK (is_city_node IN (0, 1)),
    CHECK ((is_city_node = 1) = (head_station_index IS NULL)));
CREATE TABLE same_city_members (group_id INTEGER NOT NULL, station_index INTEGER NOT NULL,
    station TEXT NOT NULL, seq INTEGER NOT NULL,
    PRIMARY KEY (group_id, station_index)) WITHOUT ROWID;
CREATE TABLE tele_aliases (station TEXT NOT NULL, tele_code TEXT NOT NULL,
    PRIMARY KEY (station, tele_code)) WITHOUT ROWID;
-- 普通票价表（PriceQuery.OooO0O0，113 档，单位「角」）。
CREATE TABLE price_rates (km_from INTEGER PRIMARY KEY, km_to INTEGER NOT NULL,
    hard INTEGER, soft INTEGER, express_add INTEGER,
    hw_up INTEGER, hw_mid INTEGER, hw_down INTEGER, sw_up INTEGER, sw_down INTEGER,
    unused INTEGER, ac_hard INTEGER, ac_soft INTEGER, ac_express INTEGER,
    ac_hw_up INTEGER, ac_hw_mid INTEGER, ac_hw_down INTEGER, ac_sw_up INTEGER,
    ac_sw_down INTEGER, ac_fee INTEGER);
-- 特殊计价站对：p0–p4 / rwp / dwp / pk0–pk9 里出现的 (站 A, 站 B)。
CREATE TABLE price_pairs (pair_id INTEGER PRIMARY KEY, file TEXT NOT NULL,
    station_a INTEGER NOT NULL, station_b INTEGER NOT NULL);
-- 站对的价目：kind = default（seq 0 = pA，1 = pB）/ override（车型覆盖）
-- / pk（flag 见 price.rs，seq 依次为各档价）。单位一律「角」。
CREATE TABLE price_items (pair_id INTEGER NOT NULL, kind TEXT NOT NULL,
    type_id INTEGER, flag INTEGER, item INTEGER NOT NULL, seq INTEGER NOT NULL,
    value INTEGER NOT NULL);
-- 12306 公布票价：每个车次一行，fares 按停站顺序压缩所有区间的 7 个价目槽位
-- （格式见 `lltdb::fare`；`llt build` 先建空表，`scripts/data/sync_fares.py` 写入）。
CREATE TABLE public_fares (train_index INTEGER PRIMARY KEY,
    stops INTEGER NOT NULL, fares BLOB NOT NULL);
";

/// 非主键索引在数据写完之后再建：一次性排序建树比逐行随机插入快，页也更紧凑。
const INDEXES: &str = "
CREATE INDEX stops_station ON stops(station_index);
CREATE INDEX same_city_members_station ON same_city_members(station_index);
CREATE INDEX price_pairs_pair ON price_pairs(station_a, station_b);
CREATE INDEX price_items_pair ON price_items(pair_id, item, seq);
";

/// 统一后的「站对 + 价目」视图，CSV 与 SQLite 共用。
struct PriceRecord {
    file: String,
    station_a: u32,
    station_b: u32,
    items: Vec<PriceItem>,
}

struct PriceItem {
    /// `default` / `override`（LAYOUT_P）/ `pk`（LAYOUT_PK）。
    kind: &'static str,
    type_id: Option<u32>,
    flag: Option<u8>,
    /// 记录内第几个条目（默认两价是 0，车型覆盖 / pk 条目按原始顺序递增）。
    item: i64,
    seq: i64,
    /// 单位「角」。
    value: u32,
}

/// 把 LAYOUT_P（默认两价 + 车型覆盖）与 LAYOUT_PK（四组价）摊平成逐条价目。
fn price_records(prices: &Prices) -> Vec<PriceRecord> {
    let mut out = Vec::new();
    let mut push_pair = |file: String, record: &price::PairRecord| {
        let mut items = vec![
            PriceItem {
                kind: "default",
                type_id: None,
                flag: None,
                item: 0,
                seq: 0,
                value: record.price_a,
            },
            PriceItem {
                kind: "default",
                type_id: None,
                flag: None,
                item: 0,
                seq: 1,
                value: record.price_b,
            },
        ];
        for (position, &(type_id, first, second)) in record.items.iter().enumerate() {
            let item = position as i64 + 1;
            items.push(PriceItem {
                kind: "override",
                type_id: Some(type_id),
                flag: None,
                item,
                seq: 0,
                value: first,
            });
            items.push(PriceItem {
                kind: "override",
                type_id: Some(type_id),
                flag: None,
                item,
                seq: 1,
                value: second,
            });
        }
        out.push(PriceRecord {
            file,
            station_a: record.station_a,
            station_b: record.station_b,
            items,
        });
    };

    for (index, table) in prices.p.iter().enumerate() {
        for record in table {
            push_pair(format!("p{index}"), record);
        }
    }
    for (file, table) in [("rwp", &prices.rwp), ("dwp", &prices.dwp)] {
        for record in table {
            push_pair(file.to_owned(), record);
        }
    }

    for (index, table) in prices.pk.iter().enumerate() {
        for record in table {
            out.push(PriceRecord {
                file: format!("pk{index}"),
                station_a: record.station_a,
                station_b: record.station_b,
                items: record
                    .items
                    .iter()
                    .enumerate()
                    .flat_map(|(position, item)| {
                        item.values
                            .iter()
                            .enumerate()
                            .map(move |(seq, value)| PriceItem {
                                kind: "pk",
                                type_id: Some(item.type_id),
                                flag: Some(item.flag),
                                item: position as i64,
                                seq: seq as i64,
                                value: *value,
                            })
                    })
                    .collect(),
            });
        }
    }

    out
}

/// 写 CSV（3 张主表 + 经由 / 交路 / 餐车），返回文件路径。
pub fn write_csvs(
    dir: &Path,
    data: &Dataset,
    extras: &Extras,
    meta: &Meta,
) -> Result<Vec<PathBuf>> {
    let mut written = Vec::with_capacity(10);

    let mut csv = CsvFile::create(&dir.join(STATIONS_CSV))?;
    csv.header(&["station_index", "station", "trains_in_station_shard"])?;
    for (index, name) in data.stations.iter().enumerate() {
        let count = data.station_train_counts.get(index).copied().unwrap_or(0);
        let index_text = index.to_string();
        let count_text = count.to_string();
        csv.record(&[index_text.as_str(), name.as_str(), count_text.as_str()])?;
    }
    written.push(csv.finish()?);

    let mut csv = CsvFile::create(&dir.join(TRAINS_CSV))?;
    csv.header(&[
        "train_index",
        "train",
        "train_no",
        "type",
        "date_from",
        "date_to",
        "stops",
        "first_station",
        "depart",
        "last_station",
        "arrive",
        "total_km",
        "days",
        "rule_index",
    ])?;
    for train in &data.trains {
        let (Some(first), Some(last)) = (train.stops.first(), train.stops.last()) else {
            // 与 Python 一致：没有停站的车次不进 trains.csv（sqlite 里仍然保留）。
            continue;
        };
        let index = train.index.to_string();
        let date_from = train.date_from.to_string();
        let date_to = train.date_to.to_string();
        let stops = train.stops.len().to_string();
        let first_station = first.station(&data.stations);
        let depart = first.depart();
        let last_station = last.station(&data.stations);
        let arrive = last.arrive();
        let total_km = last.km.to_string();
        let days = last.day().to_string();
        let rule_index = train.rule_index.to_string();
        csv.record(&[
            index.as_str(),
            train.code.as_str(),
            train.train_no.as_str(),
            train.kind.as_str(),
            date_from.as_str(),
            date_to.as_str(),
            stops.as_str(),
            first_station.as_ref(),
            depart.as_str(),
            last_station.as_ref(),
            arrive.as_str(),
            total_km.as_str(),
            days.as_str(),
            rule_index.as_str(),
        ])?;
    }
    written.push(csv.finish()?);

    let mut csv = CsvFile::create(&dir.join(STOPS_CSV))?;
    csv.header(&[
        "train",
        "display_train",
        "seq",
        "station",
        "station_index",
        "km",
        "arrive",
        "depart",
        "dwell_min",
        "day",
        "platform",
        "is_turn",
    ])?;
    for train in &data.trains {
        for (index, stop) in train.stops.iter().enumerate() {
            let seq = (index + 1).to_string();
            let station = stop.station(&data.stations);
            let station_index = stop.station_index.to_string();
            let km = stop.km.to_string();
            let arrive = stop.arrive();
            let depart = stop.depart();
            let dwell = stop.dwell().to_string();
            let day = stop.day().to_string();
            let is_turn = u8::from(stop.is_turn).to_string();
            csv.record(&[
                train.code.as_str(),
                stop.display(&train.code),
                seq.as_str(),
                station.as_ref(),
                station_index.as_str(),
                km.as_str(),
                arrive.as_str(),
                depart.as_str(),
                dwell.as_str(),
                day.as_str(),
                stop.platform.as_str(),
                is_turn.as_str(),
            ])?;
        }
    }
    written.push(csv.finish()?);

    // ---- 经由 / 交路 / 餐车 ----
    if !extras.vias.is_empty() {
        let mut csv = CsvFile::create(&dir.join(TRAIN_ROUTES_CSV))?;
        csv.header(&[
            "train_index",
            "seq",
            "station",
            "line",
            "km",
            "is_station",
            "station_index",
        ])?;
        for via in &extras.vias {
            let train_index = via.train_index.to_string();
            for (index, point) in via.points.iter().enumerate() {
                let station_index = extras.station_of(point.station.as_ref());
                let seq = (index + 1).to_string();
                let km = point.km.to_string();
                let is_station = u8::from(station_index.is_some()).to_string();
                let station_index = station_index
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                csv.record(&[
                    train_index.as_str(),
                    seq.as_str(),
                    point.station.as_ref(),
                    point.line.as_ref(),
                    km.as_str(),
                    is_station.as_str(),
                    station_index.as_str(),
                ])?;
            }
        }
        written.push(csv.finish()?);
    }

    if let Some(duties) = &extras.duties {
        let mut csv = CsvFile::create(&dir.join(DUTIES_CSV))?;
        csv.header(&[
            "duty_id",
            "start_date",
            "end_date",
            "company",
            "formation",
            "chain",
            "segments",
        ])?;
        for (id, duty) in duties.items.iter().enumerate() {
            let labels = duty
                .segments
                .iter()
                .map(|segment| segment.label.as_str())
                .collect::<Vec<_>>()
                .join(" -> ");
            let id = id.to_string();
            let start_date = duty.start_date.to_string();
            let end_date = duty.end_date.to_string();
            csv.record(&[
                id.as_str(),
                start_date.as_str(),
                end_date.as_str(),
                duty.company.as_str(),
                duty.formation.as_str(),
                duty.chain.as_str(),
                labels.as_str(),
            ])?;
        }
        written.push(csv.finish()?);

        let mut csv = CsvFile::create(&dir.join(DINING_CARS_CSV))?;
        csv.header(&["train_index", "start_date", "end_date", "coach"])?;
        for car in &duties.dining {
            let train_index = car.train_index.to_string();
            let start_date = car.start_date.to_string();
            let end_date = car.end_date.to_string();
            csv.record(&[
                train_index.as_str(),
                start_date.as_str(),
                end_date.as_str(),
                car.coach.as_str(),
            ])?;
        }
        written.push(csv.finish()?);
    }

    // ---- 票价（与 tools/decode_price.py --dump 同源，值按「元」输出）----
    if extras.price_record_count() > 0 {
        let mut csv = CsvFile::create(&dir.join(PRICES_CSV))?;
        csv.header(&[
            "file",
            "station_a",
            "station_b",
            "kind",
            "type_id",
            "flag",
            "item",
            "seq",
            "value",
        ])?;
        for record in price_records(&extras.prices) {
            let name_a = data
                .stations
                .get(record.station_a as usize)
                .map(String::as_str)
                .unwrap_or("");
            let name_b = data
                .stations
                .get(record.station_b as usize)
                .map(String::as_str)
                .unwrap_or("");
            for item in &record.items {
                let type_id = item
                    .type_id
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                let flag = item.flag.map(|value| value.to_string()).unwrap_or_default();
                let number = item.item.to_string();
                let seq = item.seq.to_string();
                let value = price::yuan(item.value);
                csv.record(&[
                    record.file.as_str(),
                    name_a,
                    name_b,
                    item.kind,
                    type_id.as_str(),
                    flag.as_str(),
                    number.as_str(),
                    seq.as_str(),
                    value.as_str(),
                ])?;
            }
        }
        written.push(csv.finish()?);
    }

    write_meta_json(dir, data, extras, meta)?;

    // ---- 同城车站 / 城市名节点 / 电报码 ----
    if let Some(sn) = &extras.same_city {
        let mut csv = CsvFile::create(&dir.join(SAME_CITY_CSV))?;
        csv.header(&[
            "group_id",
            "group_name",
            "station_index",
            "station",
            "is_group_head",
        ])?;
        for group in &sn.groups {
            let name = extras.group_name(group);
            let group_id = group.id.to_string();
            // gid 自身排首位（App 查询时也是这么插的），成员按原顺序跟随。
            for node in group.nodes() {
                let is_head = node == group.id;
                // 城市名节点的「站名」就是城市名；它的节点 id 也写在 station_index 列里
                // （与 tools/decode_sn.py --dump 的输出保持一致）。
                let station = if is_head {
                    name.as_str()
                } else {
                    extras.station_name(node as usize).unwrap_or("?")
                };
                let node = node.to_string();
                let is_head = u8::from(is_head).to_string();
                csv.record(&[
                    group_id.as_str(),
                    name.as_str(),
                    node.as_str(),
                    station,
                    is_head.as_str(),
                ])?;
            }
        }
        written.push(csv.finish()?);

        let mut csv = CsvFile::create(&dir.join(CITY_NODES_CSV))?;
        csv.header(&["node_id", "node_name", "members"])?;
        for group in sn.groups.iter().filter(|group| group.is_city_node()) {
            let members = group
                .members
                .iter()
                .map(|member| extras.station_name(*member as usize).unwrap_or("?"))
                .collect::<Vec<_>>()
                .join(" ");
            let id = group.id.to_string();
            let name = extras.group_name(group);
            csv.record(&[id.as_str(), name.as_str(), members.as_str()])?;
        }
        written.push(csv.finish()?);

        let mut csv = CsvFile::create(&dir.join(TELE_ALIASES_CSV))?;
        csv.header(&["station", "tele_code"])?;
        for (station, code) in &sn.aliases {
            csv.record(&[station.as_str(), code.as_str()])?;
        }
        written.push(csv.finish()?);
    }

    Ok(written)
}

/// CSV 目录没有 sqlite 的 `meta` 表，另写 `meta.json` 记录版本。
fn write_meta_json(dir: &Path, data: &Dataset, extras: &Extras, meta: &Meta) -> Result<()> {
    let path = dir.join(META_JSON);
    let value = serde_json::json!({
        "schema_version": SCHEMA_VERSION,
        "generator": format!("llt {}", env!("CARGO_PKG_VERSION")),
        "data_version": meta.data_version,
        "data_date": meta.data_date(),
        "built_at": meta.built_at,
        "source": meta.source,
        "archive_bytes": meta.archive_bytes,
        "remote_data_version": meta.remote_data_version,
        "remote_app_version": meta.remote_app_version,
        "version_source": meta.version_source,
        "station_count": data.stations.len(),
        "train_count": data.trains.len(),
        "stop_count": data.stop_count(),
        "route_point_count": extras.route_point_count(),
        "duty_count": extras.duty_count(),
        "same_city_group_count": extras.same_city_group_count(),
        "platform_record_count": extras.platform_record_count(),
        "train_change_count": extras.train_change_count(),
        "price_pair_count": extras.price_pair_count(),
        "price_record_count": extras.price_record_count(),
        "turn_train_count": extras.turn_train_count(),
        "turn_station_count": extras.turn_station_count(),
        "turn_unmatched_count": turn_unmatched(data, extras),
    });
    let text = serde_json::to_string_pretty(&value)?;
    std::fs::write(&path, text).with_context(|| format!("无法写入 {}", path.display()))?;
    Ok(())
}

/// 写 SQLite。先写同目录的临时文件，成功后改名，避免留下半个库。
pub fn write_sqlite(path: &Path, data: &Dataset, extras: &Extras, meta: &Meta) -> Result<()> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| SQLITE_FILE.to_owned());
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);

    match write_sqlite_at(&tmp, data, extras, meta) {
        Ok(()) => {}
        Err(err) => {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
    }

    if let Err(err) = replace_file(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| {
            format!(
                "无法写入 {}（文件可能正被其他程序占用，例如 llt-gui）",
                path.display()
            )
        });
    }
    Ok(())
}

/// 原子替换文件。
///
/// Windows 上目标库刚被 SQLite 关闭时，句柄释放可能比 UI 那一帧慢一点点；
/// 这里对「拒绝访问 / 共享冲突」重试约 1 秒，避免下载完成后仍报 os error 5。
pub fn replace_file(tmp: &Path, target: &Path) -> std::io::Result<()> {
    let mut last = None;
    for _ in 0..20 {
        match fs::rename(tmp, target) {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retry = matches!(
                    err.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Other
                );
                if !retry {
                    return Err(err);
                }
                last = Some(err);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::other(format!("无法替换 {}", target.display()))))
}

fn write_sqlite_at(path: &Path, data: &Dataset, extras: &Extras, meta: &Meta) -> Result<()> {
    let conn = Connection::open(path).with_context(|| format!("无法创建 {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode = OFF;\nPRAGMA synchronous = OFF;\nPRAGMA temp_store = MEMORY;",
    )
    .context("初始化 SQLite 连接失败")?;
    // 文件级标识：application_id 表明是本工具的库，user_version 直接存数据版本。
    conn.pragma_update(None, "application_id", APPLICATION_ID)?;
    conn.pragma_update(
        None,
        "user_version",
        meta.data_version_int().unwrap_or_default(),
    )?;
    conn.execute_batch(DDL)
        .with_context(|| format!("建表失败：{}", path.display()))?;

    let tx = conn
        .unchecked_transaction()
        .context("开启 SQLite 事务失败")?;

    // 分片里的车次按 `% 20` 轮流分布，直接插会让 `trains` / `stops` 的主键 B 树
    // 来回分裂。按 train_index 排一遍再写，主键都是顺序追加，文件也就不用靠
    // VACUUM 重新压紧。
    let mut trains: Vec<_> = data.trains.iter().collect();
    trains.sort_unstable_by_key(|train| train.index);

    {
        let mut insert = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")?;
        for (key, value) in meta_rows(data, extras, meta) {
            insert.execute(params![key, value])?;
        }
    }

    {
        let mut insert = tx.prepare("INSERT INTO stations VALUES (?1, ?2)")?;
        for (index, name) in data.stations.iter().enumerate() {
            insert.execute(params![index as i64, name])?;
        }
    }

    {
        let mut insert = tx.prepare(
            "INSERT INTO trains VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        for train in &trains {
            let first = train.stops.first();
            let last = train.stops.last();
            let first_station = first.map(|stop| stop.station(&data.stations));
            let last_station = last.map(|stop| stop.station(&data.stations));
            insert.execute(params![
                i64::from(train.index),
                train.code,
                train.train_no,
                train.kind,
                i64::from(train.date_from),
                i64::from(train.date_to),
                last.map(|stop| i64::from(stop.km)),
                last.map(|stop| i64::from(stop.day())),
                first_station.as_deref(),
                last_station.as_deref(),
                i64::from(train.rule_index),
                i64::from(train.type_id),
                i64::from(train.seat_mask),
            ])?;
        }
    }

    {
        let mut insert = tx.prepare("INSERT INTO train_rules VALUES (?1, ?2, ?3)")?;
        for (index, rule) in extras.rules.iter().enumerate() {
            insert.execute(params![index as i64, rule.period, rule.mask])?;
        }
    }

    {
        let mut insert = tx.prepare(
            "INSERT INTO stops (train_index, seq, station_index, display_train, km,
                                arrive_min, depart_min, platform, is_turn)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for train in &trains {
            for (index, stop) in train.stops.iter().enumerate() {
                insert.execute(params![
                    i64::from(train.index),
                    (index + 1) as i64,
                    i64::from(stop.station_index),
                    stop.display(&train.code),
                    i64::from(stop.km),
                    i64::from(stop.arrive_min),
                    i64::from(stop.depart_min),
                    (!stop.platform.is_empty()).then_some(stop.platform.as_str()),
                    i64::from(stop.is_turn),
                ])?;
            }
        }
    }

    write_extras(&tx, extras)?;
    tx.execute_batch(INDEXES).context("创建索引失败")?;

    tx.commit().context("提交 SQLite 事务失败")?;
    conn.execute_batch("VACUUM;")
        .context("压缩 SQLite 文件失败")?;
    drop(conn);
    Ok(())
}

/// 写入经由 / 交路 / 餐车等附加表。
fn write_extras(tx: &rusqlite::Transaction<'_>, extras: &Extras) -> Result<()> {
    if let Some(routes) = &extras.routes {
        // `routes.lines()` 是 HashMap 顺序：按线路号排一遍，主键表顺序追加。
        let mut lines: Vec<_> = routes.lines().collect();
        lines.sort_unstable_by_key(|line| line.code);
        let mut insert_line = tx.prepare("INSERT INTO lines VALUES (?1, ?2)")?;
        for line in &lines {
            insert_line.execute(params![line.code, line.name])?;
        }

        let mut insert_item =
            tx.prepare("INSERT INTO line_stations VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        for line in lines {
            for (index, item) in line.items.iter().enumerate() {
                insert_item.execute(params![
                    line.code,
                    (index + 1) as i64,
                    item.station,
                    item.tele_code,
                    item.flag,
                    item.km,
                ])?;
            }
        }
    }

    write_train_routes(tx, extras)?;

    if let Some(duties) = &extras.duties {
        let mut insert_duty = tx.prepare("INSERT INTO duties VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?;
        let mut insert_segment = tx.prepare("INSERT INTO duty_segments VALUES (?1, ?2, ?3, ?4)")?;
        for (id, duty) in duties.items.iter().enumerate() {
            let id = id as i64;
            insert_duty.execute(params![
                id,
                duty.start_date,
                duty.end_date,
                duty.company,
                duty.formation,
                duty.chain,
            ])?;
            for (index, segment) in duty.segments.iter().enumerate() {
                insert_segment.execute(params![
                    id,
                    (index + 1) as i64,
                    segment.label,
                    segment.code,
                ])?;
            }
        }

        // 原始数据里有少量完全重复的餐车记录，去重后写入。
        // 两张表都是按 train_index 起头的主键，解析顺序按交路 / 原始记录排，
        // 这里按主键排一遍再插，避免主键 B 树随机分裂。
        let mut links: Vec<_> = extras.duty_trains.iter().collect();
        links.sort_by_key(|link| (link.train_index, link.duty_id, link.seq));
        let mut insert_train =
            tx.prepare("INSERT OR IGNORE INTO duty_trains VALUES (?1, ?2, ?3)")?;
        for link in links {
            insert_train.execute(params![
                link.train_index as i64,
                link.duty_id as i64,
                link.seq as i64,
            ])?;
        }

        let mut dining: Vec<_> = duties.dining.iter().collect();
        // 稳定排序：重复主键时保留原始记录顺序，`INSERT OR IGNORE` 选中的那条不变。
        dining.sort_by_key(|car| (car.train_index, car.start_date, car.coach.as_str()));
        let mut insert_dining =
            tx.prepare("INSERT OR IGNORE INTO dining_cars VALUES (?1, ?2, ?3, ?4)")?;
        for car in dining {
            insert_dining.execute(params![
                car.train_index,
                car.start_date,
                car.end_date,
                car.coach,
            ])?;
        }
    }

    if let Some(sn) = &extras.same_city {
        let mut insert_city = tx.prepare("INSERT INTO city_nodes VALUES (?1, ?2)")?;
        for (index, city) in sn.cities.iter().enumerate() {
            insert_city.execute(params![samecity::VIRTUAL_BASE + index as i64, city])?;
        }

        let mut insert_group =
            tx.prepare("INSERT INTO same_city_groups VALUES (?1, ?2, ?3, ?4)")?;
        let mut insert_member =
            tx.prepare("INSERT INTO same_city_members VALUES (?1, ?2, ?3, ?4)")?;
        for group in &sn.groups {
            let city = group.is_city_node();
            let name = if city {
                sn.node_name(group.id).unwrap_or("?").to_owned()
            } else {
                extras
                    .station_name(group.id as usize)
                    .unwrap_or("?")
                    .to_owned()
            };
            insert_group.execute(params![
                group.id,
                name,
                (!city).then_some(group.id),
                i64::from(city),
            ])?;
            for (seq, member) in group.members.iter().enumerate() {
                insert_member.execute(params![
                    group.id,
                    member,
                    extras.station_name(*member as usize).unwrap_or("?"),
                    (seq + 1) as i64,
                ])?;
            }
        }

        let mut insert_alias = tx.prepare("INSERT INTO tele_aliases VALUES (?1, ?2)")?;
        for (station, code) in &sn.aliases {
            insert_alias.execute(params![station, code])?;
        }
    }

    // ---- 票价：普通票价表 + 特殊计价站对 ----
    {
        let mut insert = tx.prepare(
            "INSERT INTO price_rates VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, \
                        ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)",
        )?;
        for row in price::NORMAL_RATES {
            insert.execute(params![
                i64::from(row[0]),
                i64::from(row[1]),
                i64::from(row[2]),
                i64::from(row[3]),
                i64::from(row[4]),
                i64::from(row[5]),
                i64::from(row[6]),
                i64::from(row[7]),
                i64::from(row[8]),
                i64::from(row[9]),
                i64::from(row[10]),
                i64::from(row[11]),
                i64::from(row[12]),
                i64::from(row[13]),
                i64::from(row[14]),
                i64::from(row[15]),
                i64::from(row[16]),
                i64::from(row[17]),
                i64::from(row[18]),
                i64::from(row[19]),
            ])?;
        }
    }

    {
        let mut insert_pair = tx.prepare("INSERT INTO price_pairs VALUES (?1, ?2, ?3, ?4)")?;
        let mut insert_item =
            tx.prepare("INSERT INTO price_items VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)")?;
        for (index, record) in price_records(&extras.prices).into_iter().enumerate() {
            let pair_id = (index + 1) as i64;
            insert_pair.execute(params![
                pair_id,
                record.file,
                i64::from(record.station_a),
                i64::from(record.station_b),
            ])?;
            for item in &record.items {
                insert_item.execute(params![
                    pair_id,
                    item.kind,
                    item.type_id.map(i64::from),
                    item.flag.map(i64::from),
                    item.item,
                    item.seq,
                    i64::from(item.value),
                ])?;
            }
        }
    }

    Ok(())
}

/// 写 `train_routes`：每个车次一行紧凑 BLOB。
///
/// 点按站序连续排开，不存点数和 `seq`（读端按读到的第几个点给 `seq`）。每点三个
/// 无符号 LEB128 数：
/// 1. `km` 相对上一点的增量（zigzag，首点从 0 起算）；
/// 2. 站点：车站 `station_index << 1`（最低位 0），非车站 `node_id << 1 | 1`；
/// 3. 线路 `line_id`（1 起）。
///
/// `route_lines` / `route_nodes` 存名字，按出现频次从高到低分小编号（同频按名字排序）。
/// 读取端在 `lltdb::extras::Db::via_points`，两边格式必须一致。
fn write_train_routes(tx: &rusqlite::Transaction<'_>, extras: &Extras) -> Result<()> {
    let mut line_counts: HashMap<&str, usize> = HashMap::new();
    let mut node_counts: HashMap<&str, usize> = HashMap::new();
    for via in &extras.vias {
        for point in &via.points {
            *line_counts.entry(point.line.as_ref()).or_default() += 1;
            if extras.station_of(point.station.as_ref()).is_none() {
                *node_counts.entry(point.station.as_ref()).or_default() += 1;
            }
        }
    }

    let mut lines: Vec<(&str, usize)> = line_counts.into_iter().collect();
    lines.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let line_ids: HashMap<&str, i64> = lines
        .iter()
        .enumerate()
        .map(|(index, (name, _))| (*name, index as i64 + 1))
        .collect();
    let mut nodes: Vec<(&str, usize)> = node_counts.into_iter().collect();
    nodes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let node_ids: HashMap<&str, i64> = nodes
        .iter()
        .enumerate()
        .map(|(index, (name, _))| (*name, index as i64 + 1))
        .collect();

    {
        let mut insert = tx.prepare("INSERT INTO route_lines VALUES (?1, ?2)")?;
        for (index, (name, _)) in lines.iter().enumerate() {
            insert.execute(params![index as i64 + 1, *name])?;
        }
    }
    {
        let mut insert = tx.prepare("INSERT INTO route_nodes VALUES (?1, ?2)")?;
        for (index, (name, _)) in nodes.iter().enumerate() {
            insert.execute(params![index as i64 + 1, *name])?;
        }
    }

    let mut insert = tx.prepare("INSERT INTO train_routes VALUES (?1, ?2)")?;
    for via in &extras.vias {
        let mut blob = Vec::new();
        let mut km = 0i64;
        for point in &via.points {
            let delta = point.km - km;
            km = point.km;
            write_varint(&mut blob, zigzag(delta));
            let code = match extras.station_of(point.station.as_ref()) {
                Some(index) => (index as u64) << 1,
                None => (node_ids[point.station.as_ref()] as u64) << 1 | 1,
            };
            write_varint(&mut blob, code);
            write_varint(&mut blob, line_ids[point.line.as_ref()] as u64);
        }
        insert.execute(params![via.train_index as i64, blob])?;
    }
    Ok(())
}

/// 有符号整数映射到无符号（-1 -> 1，1 -> 2，……）。
fn zigzag(value: i64) -> u64 {
    ((value as u64) << 1) ^ ((value >> 63) as u64)
}

/// 无符号 LEB128。
fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            return;
        }
    }
}

/// `extra.dat` 的调向站里没能对应到停站的条数（正常应为 0）。
fn turn_unmatched(data: &Dataset, extras: &Extras) -> i64 {
    let applied = data
        .trains
        .iter()
        .flat_map(|train| &train.stops)
        .filter(|stop| stop.is_turn)
        .count();
    (extras.turn_station_count() as i64 - applied as i64).max(0)
}

/// `meta` 表的内容：数据版本、生成时间、来源，以及便于校验的行数。
fn meta_rows(data: &Dataset, extras: &Extras, meta: &Meta) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        ("schema_version", SCHEMA_VERSION.to_string()),
        ("generator", format!("llt {}", env!("CARGO_PKG_VERSION"))),
        ("built_at", meta.built_at.clone()),
        ("source", meta.source.clone()),
        ("station_count", data.stations.len().to_string()),
        ("train_count", data.trains.len().to_string()),
        ("stop_count", data.stop_count().to_string()),
        ("train_route_count", extras.vias.len().to_string()),
        ("route_point_count", extras.route_point_count().to_string()),
        (
            "route_point_station_count",
            extras.route_point_station_count().to_string(),
        ),
        ("duty_count", extras.duty_count().to_string()),
        ("dining_car_count", extras.dining_count().to_string()),
        ("duty_train_count", extras.duty_trains.len().to_string()),
        (
            "same_city_group_count",
            extras.same_city_group_count().to_string(),
        ),
        ("tele_alias_count", extras.tele_alias_count().to_string()),
        (
            "platform_record_count",
            extras.platform_record_count().to_string(),
        ),
        (
            "train_change_count",
            extras.train_change_count().to_string(),
        ),
        ("price_pair_count", extras.price_pair_count().to_string()),
        (
            "price_record_count",
            extras.price_record_count().to_string(),
        ),
        ("turn_train_count", extras.turn_train_count().to_string()),
        (
            "turn_station_count",
            extras.turn_station_count().to_string(),
        ),
        (
            "turn_unmatched_count",
            turn_unmatched(data, extras).to_string(),
        ),
    ];
    if let Some(version) = &meta.data_version {
        rows.push(("data_version", version.clone()));
    }
    if let Some(date) = meta.data_date() {
        rows.push(("data_date", date));
    }
    if let Some(value) = &meta.source_last_modified {
        rows.push(("source_last_modified", value.clone()));
    }
    if let Some(value) = &meta.etag {
        rows.push(("etag", value.clone()));
    }
    if let Some(bytes) = meta.archive_bytes {
        rows.push(("archive_bytes", bytes.to_string()));
    }
    if let Some(value) = &meta.remote_data_version {
        rows.push(("remote_data_version", value.clone()));
    }
    if let Some(value) = &meta.remote_app_version {
        rows.push(("remote_app_version", value.clone()));
    }
    if let Some(value) = &meta.version_source {
        rows.push(("version_source", value.clone()));
    }
    rows
}

/// 带 BOM、CRLF 行尾的 CSV 写入器（与 Python `csv` 模块的输出一致）。
struct CsvFile {
    path: PathBuf,
    writer: csv::Writer<BufWriter<File>>,
}

impl CsvFile {
    fn create(path: &Path) -> Result<Self> {
        let file = File::create(path).with_context(|| format!("无法创建 {}", path.display()))?;
        let mut inner = BufWriter::new(file);
        inner
            .write_all(BOM)
            .with_context(|| format!("无法写入 {}", path.display()))?;
        let writer = csv::WriterBuilder::new()
            .terminator(csv::Terminator::CRLF)
            .from_writer(inner);
        Ok(Self {
            path: path.to_path_buf(),
            writer,
        })
    }

    fn header(&mut self, fields: &[&str]) -> Result<()> {
        self.write(fields)
    }

    fn record(&mut self, fields: &[&str]) -> Result<()> {
        self.write(fields)
    }

    fn write(&mut self, fields: &[&str]) -> Result<()> {
        self.writer
            .write_record(fields)
            .with_context(|| format!("写入 {} 失败", self.path.display()))
    }

    fn finish(mut self) -> Result<PathBuf> {
        self.writer
            .flush()
            .with_context(|| format!("写入 {} 失败", self.path.display()))?;
        Ok(self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{Dataset, Stop, Train};

    fn sample() -> Dataset {
        let stop = |index: u32| Stop {
            station_index: index,
            display_train: None,
            platform: if index == 0 {
                "3".to_owned()
            } else {
                String::new()
            },
            is_turn: index == 1,
            km: index * 100,
            arrive_min: (8 + index) * 60,
            depart_min: (8 + index) * 60 + 2,
        };
        Dataset {
            stations: vec!["甲".to_owned(), "乙".to_owned()],
            train_codes: vec!["G1".to_owned()],
            trains: vec![Train {
                index: 0,
                code: "G1".to_owned(),
                train_no: "1".to_owned(),
                type_id: 0x04,
                kind: "高速动车".to_owned(),
                seat_mask: 0x0030,
                date_from: 20260101,
                date_to: 20261231,
                rule_index: 0,
                stops: vec![stop(0), stop(1)],
            }],
            station_train_counts: vec![1, 1],
            notes: Vec::new(),
        }
    }

    /// 最小附加数据：一条线路、一趟车的经由、一条交路和一条餐车记录。
    fn sample_extras() -> Extras {
        use crate::duty::{DiningCar, Duties, Duty, Segment};
        use crate::extras::TrainVia;
        use crate::routes::{Line, LineItem, Routes, ViaPoint};

        let routes = Routes::from_lines(vec![Line {
            code: 7,
            name: "京沪线".to_owned(),
            items: vec![
                LineItem {
                    station: "甲".to_owned(),
                    tele_code: "AAA".to_owned(),
                    flag: 0,
                    km: 0,
                },
                LineItem {
                    station: "乙".to_owned(),
                    tele_code: "BBB".to_owned(),
                    flag: 1,
                    km: 100,
                },
            ],
        }]);
        Extras {
            rules: Vec::new(),
            changes: None,
            platforms: None,
            extra: None,
            prices: crate::price::Prices::default(),
            routes: Some(routes),
            duties: Some(Duties {
                items: vec![Duty {
                    start_date: 20260101,
                    end_date: 20261231,
                    company: "上局上海段".to_owned(),
                    formation: "CR400BF".to_owned(),
                    chain: "G1#G2".to_owned(),
                    segments: vec![
                        Segment {
                            label: "G1".to_owned(),
                            code: "G1".to_owned(),
                        },
                        Segment {
                            label: "G2".to_owned(),
                            code: "G2".to_owned(),
                        },
                    ],
                }],
                dining: vec![DiningCar {
                    train_index: 0,
                    start_date: 20260101,
                    end_date: 20261231,
                    coach: "9车[餐]".to_owned(),
                }],
            }),
            duty_trains: vec![crate::extras::DutyTrain {
                duty_id: 0,
                seq: 1,
                train_index: 0,
            }],
            vias: vec![TrainVia {
                train_index: 0,
                points: vec![
                    ViaPoint {
                        station: "甲".into(),
                        line: "京沪线".into(),
                        km: 0,
                    },
                    ViaPoint {
                        station: "乙".into(),
                        line: "京沪线".into(),
                        km: 100,
                    },
                ],
            }],
            station_index: [("甲".to_owned(), 0usize), ("乙".to_owned(), 1usize)]
                .into_iter()
                .collect(),
            station_names: vec!["甲".to_owned(), "乙".to_owned()],
            same_city: Some(crate::samecity::SameCity {
                cities: vec!["甲城".to_owned()],
                groups: vec![
                    crate::samecity::Group {
                        id: 0,
                        members: vec![1],
                    },
                    crate::samecity::Group {
                        id: sample_virtual_node(),
                        members: vec![0, 1],
                    },
                ],
                aliases: vec![("甲".to_owned(), "AA".to_owned())],
            }),
            notes: Vec::new(),
        }
    }

    fn sample_virtual_node() -> i64 {
        crate::samecity::VIRTUAL_BASE
    }

    fn sample_meta() -> Meta {
        Meta {
            remote_data_version: Some("20261108".to_owned()),
            remote_app_version: Some("5.3.7".to_owned()),
            version_source: Some("http://down.lltskb.com/android.ver".to_owned()),
            data_version: Some("20261108".to_owned()),
            built_at: "2026-10-31T13:00:00Z".to_owned(),
            source: "http://down.lltskb.com/an.db".to_owned(),
            source_last_modified: Some("Sat, 31 Oct 2026 02:01:24 GMT".to_owned()),
            etag: Some("\"07245bbdb68dd1:0\"".to_owned()),
            archive_bytes: Some(2_312_058),
        }
    }

    fn meta_value(path: &Path, key: &str) -> Option<String> {
        let conn = Connection::open(path).unwrap();
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get::<_, String>(0)
        })
        .ok()
    }

    #[test]
    fn sqlite_records_data_version() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        write_sqlite(&path, &sample(), &sample_extras(), &sample_meta()).unwrap();

        let conn = Connection::open(&path).unwrap();
        let user_version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let application_id: i64 = conn
            .pragma_query_value(None, "application_id", |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, 20261108);
        assert_eq!(application_id, APPLICATION_ID);
        let mask: i64 = conn
            .query_row(
                "SELECT seat_mask FROM trains WHERE train_index = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(mask, 0x30);
        drop(conn);

        assert_eq!(
            meta_value(&path, "data_version").as_deref(),
            Some("20261108")
        );
        assert_eq!(
            meta_value(&path, "data_date").as_deref(),
            Some("2026-11-08")
        );
        assert_eq!(meta_value(&path, "station_count").as_deref(), Some("2"));
        assert_eq!(meta_value(&path, "stop_count").as_deref(), Some("2"));
        assert_eq!(
            meta_value(&path, "schema_version").as_deref(),
            Some(SCHEMA_VERSION.to_string().as_str())
        );
        assert_eq!(meta_value(&path, "route_point_count").as_deref(), Some("2"));
        assert_eq!(
            meta_value(&path, "route_point_station_count").as_deref(),
            Some("2")
        );
        assert_eq!(meta_value(&path, "duty_count").as_deref(), Some("1"));
        assert_eq!(meta_value(&path, "dining_car_count").as_deref(), Some("1"));
        assert_eq!(
            meta_value(&path, "archive_bytes").as_deref(),
            Some("2312058")
        );
        assert_eq!(
            meta_value(&path, "source_last_modified").as_deref(),
            Some("Sat, 31 Oct 2026 02:01:24 GMT")
        );
    }

    #[test]
    fn sqlite_without_version_keeps_zero_user_version() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        let meta = Meta {
            built_at: "2026-10-31T13:00:00Z".to_owned(),
            source: "an.db".to_owned(),
            ..Default::default()
        };
        write_sqlite(&path, &sample(), &Extras::default(), &meta).unwrap();

        let conn = Connection::open(&path).unwrap();
        let user_version: i64 = conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(user_version, 0);
        drop(conn);

        assert_eq!(meta_value(&path, "data_version"), None);
        assert_eq!(meta_value(&path, "data_date"), None);
    }

    #[test]
    fn data_date_accepts_only_plausible_dates() {
        let date = |version: &str| {
            Meta {
                data_version: Some(version.to_owned()),
                ..Default::default()
            }
            .data_date()
        };
        assert_eq!(date("20261108").as_deref(), Some("2026-11-08"));
        assert_eq!(date("20261308"), None);
        assert_eq!(date("20261132"), None);
        assert_eq!(date("2026110"), None);
        assert_eq!(date("2026-11-"), None);
        assert_eq!(date(""), None);
    }

    #[test]
    fn sqlite_records_same_city_groups() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        write_sqlite(&path, &sample(), &sample_extras(), &sample_meta()).unwrap();
        let conn = Connection::open(&path).unwrap();

        let groups: i64 = conn
            .query_row("SELECT count(*) FROM same_city_groups", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(groups, 2);

        let turns: i64 = conn
            .query_row("SELECT count(*) FROM stops WHERE is_turn = 1", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(turns, 1);

        // 车站组：gid 是车站下标，head 有下标；城市名节点：head 为 NULL。
        let (name, head, is_city): (String, Option<i64>, i64) = conn
            .query_row(
                "SELECT group_name, head_station_index, is_city_node
                 FROM same_city_groups WHERE group_id = 0",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((name.as_str(), head, is_city), ("甲", Some(0), 0));

        let city: (String, Option<i64>, i64) = conn
            .query_row(
                "SELECT group_name, head_station_index, is_city_node
                 FROM same_city_groups WHERE group_id = 10000",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!((city.0.as_str(), city.1, city.2), ("甲城", None, 1));

        let members: Vec<String> = conn
            .prepare("SELECT station FROM same_city_members WHERE group_id = 0 ORDER BY seq")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(members, ["乙"]);
    }

    #[test]
    fn sqlite_stops_derive_time_columns() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        write_sqlite(&path, &sample(), &sample_extras(), &sample_meta()).unwrap();
        let conn = Connection::open(&path).unwrap();

        let first: (String, String, i64, i64, Option<String>) = conn
            .query_row(
                "SELECT arrive, depart, dwell_min, day, platform FROM stops
                 WHERE train_index = 0 AND seq = 1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            first,
            (
                "08:00".to_owned(),
                "08:02".to_owned(),
                2,
                1,
                Some("3".to_owned())
            )
        );
        let second: (String, String, i64, i64, Option<String>) = conn
            .query_row(
                "SELECT arrive, depart, dwell_min, day, platform FROM stops
                 WHERE train_index = 0 AND seq = 2",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(second, ("09:00".to_owned(), "09:02".to_owned(), 2, 1, None));
    }

    #[test]
    fn sqlite_drops_redundant_indexes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        write_sqlite(&path, &sample(), &sample_extras(), &sample_meta()).unwrap();
        let conn = Connection::open(&path).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name IN (
                     'stops_train', 'trains_code', 'trains_no', 'train_routes_station',
                     'duty_segments_code', 'duty_trains_duty')",
            )
            .unwrap();
        let names: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(names.is_empty(), "不应再建冗余 / 无效索引：{names:?}");

        let stops_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'stops'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(stops_sql.contains("WITHOUT ROWID"), "{stops_sql}");
        assert!(stops_sql.contains("GENERATED ALWAYS AS"), "{stops_sql}");
    }

    /// 非主键索引改到数据写完之后再建，别漏建或影响完整性。
    #[test]
    fn sqlite_builds_deferred_indexes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        write_sqlite(&path, &sample(), &sample_extras(), &sample_meta()).unwrap();
        let conn = Connection::open(&path).unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
            )
            .unwrap();
        let names: Vec<String> = stmt
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(
            names,
            [
                "price_items_pair",
                "price_pairs_pair",
                "same_city_members_station",
                "stops_station",
            ],
            "索引清单应与 DDL 一致"
        );
        let check: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(check, "ok", "写出的库应通过完整性检查");
    }

    #[test]
    fn sqlite_train_routes_roundtrip() {
        use crate::routes::ViaPoint;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("db.sqlite");
        let mut extras = sample_extras();
        extras.vias[0].points = vec![
            ViaPoint {
                station: "甲".into(),
                line: "京沪线".into(),
                km: 0,
            },
            ViaPoint {
                station: "丙所".into(),
                line: "京沪线".into(),
                km: 50,
            },
            ViaPoint {
                station: "乙".into(),
                line: "京沪线".into(),
                km: 100,
            },
        ];
        write_sqlite(&path, &sample(), &extras, &sample_meta()).unwrap();

        {
            let conn = Connection::open(&path).unwrap();
            let lines: i64 = conn
                .query_row("SELECT count(*) FROM route_lines", [], |row| row.get(0))
                .unwrap();
            let nodes: i64 = conn
                .query_row("SELECT count(*) FROM route_nodes", [], |row| row.get(0))
                .unwrap();
            assert_eq!((lines, nodes), (1, 1));
        }

        let db = lltdb::Db::open(&path).unwrap();
        let points = db.via_points(0).unwrap();
        assert_eq!(points.len(), 3);
        assert_eq!(points[0].seq, 1);
        assert_eq!(points[0].station, "甲");
        assert!(points[0].is_station);
        assert_eq!(points[0].station_index, Some(0));
        assert_eq!(points[0].km, 0);
        assert_eq!(points[1].station, "丙所");
        assert!(!points[1].is_station);
        assert_eq!(points[1].station_index, None);
        assert_eq!(points[1].km, 50);
        assert_eq!(points[2].station, "乙");
        assert_eq!(points[2].km, 100);
        assert!(points.iter().all(|point| point.line == "京沪线"));
        assert!(db.via_points(-1).unwrap().is_empty());
    }

    #[test]
    fn csv_writes_extras() {
        let tmp = tempfile::tempdir().unwrap();
        let written = write_csvs(tmp.path(), &sample(), &sample_extras(), &sample_meta()).unwrap();
        let names: Vec<String> = written
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "stations.csv",
                "trains.csv",
                "stops.csv",
                "train_routes.csv",
                "duties.csv",
                "dining_cars.csv",
                "same_city.csv",
                "city_nodes.csv",
                "tele_aliases.csv"
            ]
        );

        let body = std::fs::read_to_string(tmp.path().join("train_routes.csv")).unwrap();
        assert!(body.starts_with('\u{feff}'), "应带 UTF-8 BOM");
        assert!(body.contains("train_index,seq,station,line,km,is_station,station_index"));
        assert!(body.contains("0,1,甲,京沪线,0,1,0"), "{body}");
        assert!(body.contains("0,2,乙,京沪线,100,1,1"), "{body}");

        let duties = std::fs::read_to_string(tmp.path().join("duties.csv")).unwrap();
        assert!(duties.contains("上局上海段"));
        assert!(duties.contains("G1 -> G2"));

        let stops = std::fs::read_to_string(tmp.path().join("stops.csv")).unwrap();
        assert!(
            stops.contains("train,display_train,seq,station,station_index,km,arrive,depart,dwell_min,day,platform,is_turn"),
            "{stops}"
        );
        // 第 2 站（乙）是调向站。
        assert!(stops.contains("G1,G1,2,乙,1,100"), "{stops}");
        assert!(stops.lines().any(|line| line.ends_with(",1")), "{stops}");
    }

    #[test]
    fn csv_writes_prices() {
        let tmp = tempfile::tempdir().unwrap();
        let mut extras = sample_extras();
        extras.prices.p.push(vec![price::PairRecord {
            station_a: 0,
            station_b: 1,
            price_a: 100,
            price_b: 200,
            items: vec![(1, 300, 400), (1, 500, 600)],
        }]);
        let written = write_csvs(tmp.path(), &sample(), &extras, &sample_meta()).unwrap();
        assert!(
            written
                .iter()
                .any(|path| path.file_name().is_some_and(|name| name == "prices.csv"))
        );
        let body = std::fs::read_to_string(tmp.path().join("prices.csv")).unwrap();
        assert!(
            body.contains("file,station_a,station_b,kind,type_id,flag,item,seq,value"),
            "{body}"
        );
        assert!(body.contains("p0,甲,乙,default,,,0,0,10"), "{body}");
        assert!(body.contains("p0,甲,乙,default,,,0,1,20"), "{body}");
        // 同一车型的两条覆盖要分开保留（item 1 / 2）。
        assert!(body.contains("p0,甲,乙,override,1,,1,0,30"), "{body}");
        assert!(body.contains("p0,甲,乙,override,1,,1,1,40"), "{body}");
        assert!(body.contains("p0,甲,乙,override,1,,2,0,50"), "{body}");
    }

    #[test]
    fn csv_uses_bom_crlf_and_minimal_quotes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("t.csv");
        let mut csv = CsvFile::create(&path).unwrap();
        csv.header(&["a", "b"]).unwrap();
        csv.record(&["普通", "含,逗号"]).unwrap();
        csv.record(&["引\"号", ""]).unwrap();
        csv.finish().unwrap();

        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..3], BOM);
        assert_eq!(
            String::from_utf8(bytes[3..].to_vec()).unwrap(),
            "a,b\r\n普通,\"含,逗号\"\r\n\"引\"\"号\",\r\n"
        );
    }
}
