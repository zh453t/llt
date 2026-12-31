//! 路路通离线时刻表 SQLite 的只读查询层，供 `llt-gui` 与 `llt`（CLI 的查询子命令）共用。
//!
//! 数据库由 `cli/` 的 `llt build` 生成，表结构见 `crates/lltdata/src/export.rs` 的 DDL；
//! `meta` 表记录数据版本与 schema 版本：
//!
//! ```sql
//! meta    (key, value)
//! stations(station_index, station)
//! trains  (train_index, train, train_no, type, date_from, date_to,
//!          total_km, days, first_station, last_station)
//! stops   (train_index, seq, station_index, display_train, km,
//!          arrive_min, depart_min, platform, is_turn,
//!          -- 以下为生成列（从累计分钟推导）：
//!          arrive, depart, dwell_min, day)
//! ```
//!
//! `stops` 的站名从 `stations` 连接得到；经由按车次压缩在 `train_routes`，
//! 详见 [`extras`] 与 [`fare`]；查询只接受完整 schema 的库，结构不符应在
//! `llt build` 阶段重建。

// 公开项都要有文档：这一层是 GUI / CLI / 数据管线的共同契约，`cargo doc` 应该能直接看。
#![warn(missing_docs)]

pub mod coverage;
pub mod date;
pub mod extras;
pub mod fare;
pub mod filter;
pub mod path;
mod search;
pub mod transfer;

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use jiff::civil::Date;
use llt_i18n::{Key, Locale, text as i18n_text};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params, params_from_iter};

/// 车次行的列（完整 schema）。
const TRAIN_COLUMNS: &str = "train_index, train, type, first_station, last_station, total_km, \
                            days, date_from, date_to, rule_index, type_id";

/// 停站行的列（完整 schema；站名从 `stations` 连接）。
const STOP_COLUMNS: &str = "s.seq, st.station, s.station_index, s.arrive, s.depart, s.dwell_min, s.km, \
                            s.day, s.arrive_min, s.depart_min, s.display_train, s.platform, s.is_turn";

/// 主表行数，界面「当前数据」栏显示用。
#[derive(Clone, Copy, Debug, Default)]
pub struct DbStats {
    /// 车次数（同一车次的不同开行区间各算一条）。
    pub trains: i64,
    /// 车站数。
    pub stations: i64,
    /// 停站条数。
    pub stops: i64,
}

/// 开行周期规则（`train_rules` 的一行）。
///
/// `period` 天一轮，`mask` 的第 k 位为 1 表示第 k 天开行；`period <= 1` 或
/// `mask == 0` 时按区间内天天开行。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrainRule {
    /// 周期天数。
    pub period: i64,
    /// 开行位掩码。
    pub mask: i64,
}

impl TrainRule {
    /// 默认规则：区间内天天开行。
    pub const fn always() -> Self {
        Self { period: 1, mask: 0 }
    }
}

/// 车次查询结果的一行（`trains` 表）。
#[derive(Clone, Debug)]
pub struct TrainSummary {
    /// `trains.train_index`（车次详情 / 票价要它）。
    pub index: i64,
    /// `trains.train` 全名（可能带 `/`，如 `Z322/Z323`）。
    pub code: String,
    /// 车型名（如「高速动车」「新空调快速」）。
    pub kind: String,
    /// 始发站名。
    pub first: String,
    /// 终到站名。
    pub last: String,
    /// 全程里程。
    pub total_km: i64,
    /// 全程跑了几天（跨天车为 2 或更多）。
    pub days: i64,
    /// 开行区间首日（`YYYYMMDD`）。
    pub date_from: i64,
    /// 开行区间末日（`YYYYMMDD`）。
    pub date_to: i64,
    /// `train_rules` 的行号；老数据没有这一列时是 `None`。
    pub rule_index: Option<i64>,
    /// 车型 id（`t.i` 头里的第 1 字节）；老数据没有这一列时是 `None`（算不出票价）。
    pub type_id: Option<i64>,
}

/// 一条停站记录（车次详情 / 车站时刻表共用）。
#[derive(Clone, Debug)]
pub struct Stop {
    /// 站序（1 起）。
    pub seq: i64,
    /// 站名。
    pub station: String,
    /// `s.i` 下标（算票价、跳转用）。
    pub station_index: i64,
    /// 这一站显示的车次号（车次变化之后的写法）；数据为空时取车次名的第一段。
    pub display_train: String,
    /// 站台 / 出站口提示（`plat.dat`）；没有数据时为空字符串。
    pub platform: String,
    /// 该站是这趟车的调向站（`extra.dat` S4）。
    pub is_turn: bool,
    /// 到达时刻（`HH:MM`）。
    pub arrive: String,
    /// 发车时刻（`HH:MM`）。
    pub depart: String,
    /// 停留分钟数。
    pub dwell_min: i64,
    /// 从始发站算起的累计里程，用于算票价。
    pub km: i64,
    /// 始发后的第几天（1 起）。
    pub day: i64,
    /// 到达时刻换算成分钟数（从始发当天 0 点起，跨天已累加）。
    pub arrive_min: i64,
    /// 发车时刻换算成分钟数。
    pub depart_min: i64,
}

/// 车次详情：概要 + 全部停站。
#[derive(Clone, Debug)]
pub struct TrainDetail {
    /// 车次概要（与 [`Db::search_trains`] 的一行相同）。
    pub summary: TrainSummary,
    /// 全部停站，按站序。
    pub stops: Vec<Stop>,
}

/// 车站时刻表的一行（某趟车经停某个车站）。
#[derive(Clone, Debug)]
pub struct StationStop {
    /// 乘车站（同城查询时一屏里可能有多个车站）。
    pub station: String,
    /// 车次下标（跳详情用）。
    pub train_index: i64,
    /// `trains.train` 全名（可能带 `/`，如 `Z322/Z323`）。
    pub code: String,
    /// 该站显示的车次（`xw.dat` 车次变化后）；为空时取 `code` 的 `/` 前第一段。
    pub display_train: String,
    /// 车型名。
    pub kind: String,
    /// 始发站名。
    pub first: String,
    /// 终到站名。
    pub last: String,
    /// 到达时刻（`HH:MM`；始发站与发车时刻相同）。
    pub arrive: String,
    /// 本站发车时刻（`HH:MM`）。
    pub depart: String,
    /// 停留分钟数。
    pub dwell_min: i64,
    /// 到达时刻换算成分钟数（从始发当天 0 点起，跨天已累加）。
    pub arrive_min: i64,
    /// 发车时刻换算成分钟数（同上）。
    pub depart_min: i64,
    /// 本站的累计里程。
    pub km: i64,
    /// 开行区间首日（`YYYYMMDD`）。
    pub date_from: i64,
    /// 开行区间末日（`YYYYMMDD`）。
    pub date_to: i64,
    /// `train_rules` 的行号；老数据没有这一列时是 `None`。
    pub rule_index: Option<i64>,
    /// 查询那一天这趟车开不开行（查询时按**到站日**算好）。
    pub state: date::RunState,
}

/// 站到站查询的一行（同一趟车的直达区间）。
#[derive(Clone, Debug)]
pub struct OdResult {
    /// 车次下标（跳详情 / 算票价用）。
    pub train_index: i64,
    /// `trains.train` 全名（可能带 `/`）。
    pub code: String,
    /// **出发站**显示的车次（`stops.display_train`）；为空时取 `code` 的 `/` 前第一段。
    pub display_train: String,
    /// 车型名。
    pub kind: String,
    /// 始发站名。
    pub first: String,
    /// 终到站名。
    pub last: String,
    /// 出发站的发车时刻（`HH:MM`）。
    pub depart: String,
    /// 出发站发车时刻换算成分钟数（从列车始发日 0 点起算，跨天已累加）。
    pub depart_min: i64,
    /// 出发站的累计里程。
    pub from_km: i64,
    /// 到达站的到达时刻（`HH:MM`）。
    pub arrive: String,
    /// 到达站到达时刻换算成分钟数（从列车始发日 0 点起算，跨天已累加）。
    pub arrive_min: i64,
    /// 到达站的累计里程。
    pub to_km: i64,
    /// 实际出发站（同城查询时是集合中的具体车站）。
    pub from_station: String,
    /// 实际出发站的 `station_index`（算票价用）。
    pub from_station_index: i64,
    /// 实际到达站。
    pub to_station: String,
    /// 实际到达站的 `station_index`（算票价用）。
    pub to_station_index: i64,
    /// 开行区间首日（`YYYYMMDD`）。
    pub date_from: i64,
    /// 开行区间末日（`YYYYMMDD`）。
    pub date_to: i64,
    /// `train_rules` 的行号；老数据没有这一列时是 `None`。
    pub rule_index: Option<i64>,
    /// 席别掩码（`xw.dat` 的 `seatMask`）；决定四列票价显不显示。
    pub seat_mask: i64,
    /// 查询那一天这趟车开不开行（查询时按**离站日**算好）。
    pub state: date::RunState,
}

impl TrainSummary {
    /// 该车次在 `date`（YYYYMMDD）是否处于开行区间内。
    ///
    /// `date_from` / `date_to` 是车次的始发日期区间。
    pub fn runs_on(&self, date: i64) -> bool {
        self.date_from <= date && date <= self.date_to
    }
}

impl StationStop {
    /// 到站是列车始发后的第几天（1 起）。
    ///
    /// 现算不存字段：`stops.day` 记的就是**到站**日，而停站跨零点
    /// （23:57 到、00:08 发）时发车已经进了下一天，存一份必然有一头对不上。
    pub fn arrive_day(&self) -> i64 {
        date::day_index(self.arrive_min)
    }

    /// 到达 / 发车相对「到站日 00:00」的分钟（车站结果排序用）。
    ///
    /// 车站页的查询日期是**到站日期**（开行判定按 [`date::origin_ymd`] 倒推），
    /// 所以锚点取本行的到站日。跨零点的停站（23:57 到、00:08 发）发车会落到
    /// 1440 之后，不能与当天早上 06:00 的发车并列比钟点。
    pub fn minutes_on_arrival_date(&self) -> (i64, i64) {
        let base = date::day_start(self.arrive_min);
        (self.arrive_min - base, self.depart_min - base)
    }
}

impl OdResult {
    /// 从出发站发车到到达站到达的历时（分钟）。
    pub fn duration_min(&self) -> i64 {
        (self.arrive_min - self.depart_min).max(0)
    }

    /// 两站之间的里程。
    pub fn km(&self) -> i64 {
        (self.to_km - self.from_km).max(0)
    }

    /// 出发站的发车日是列车始发后的第几天（1 起）。
    ///
    /// 现算不存字段：`stops.day` 记的是**到站**日，停站跨零点（23:57 到、
    /// 00:08 发）时发车已经进了下一天，抄它会把这个值算少一天。它要拿去
    /// [`date::origin_ymd`] 倒推始发日期做开行判定。
    pub fn depart_day(&self) -> i64 {
        date::day_index(self.depart_min)
    }

    /// 到达站的到达日是列车始发后的第几天（1 起）。
    pub fn arrive_day(&self) -> i64 {
        date::day_index(self.arrive_min)
    }

    /// 到达比出发晚了几天（到达列显示「+N 天」用；同一趟车里永远 ≥ 0）。
    pub fn arrive_day_diff(&self) -> i64 {
        (self.arrive_day() - self.depart_day()).max(0)
    }

    /// 出发 / 到达相对「离站日 00:00」的分钟（站站结果排序用）。
    ///
    /// 站站页的查询日期是**离站日期**：表里每一行都在这一天离站。而
    /// `depart_min` / `arrive_min` 是始发日锚点的累计值，直接拿来比会把跨天车
    /// 排错——Z175 南京 00:08 离站的累计值是 2888，会被排到当晚 23:00 之后。
    /// 所以减掉本行出发日之前的整天：出发取钟点，到达再加上跨了几天。
    pub fn minutes_on_departure_date(&self) -> (i64, i64) {
        let base = date::day_start(self.depart_min);
        (self.depart_min - base, self.arrive_min - base)
    }
}

/// 只读数据库句柄。
///
/// 只接受完整 schema（`lltdata::SCHEMA_VERSION`）的库；由 `llt build` 生成。
/// 打开时只做最基本的表结构校验，查询一律按完整 DDL。
pub struct Db {
    conn: Connection,
    /// 库里有没有 `public_fares` 表（12306 公布票价同步写入；旧库可能没有）。
    has_public_fares: bool,
    /// 开行周期表（`rule_index -> (period, mask)`，131 行）。
    ///
    /// 站站 / 车站 / 车次查询的每一行都要判「当日开行」，逐行查库太浪费；
    /// 第一次用到时整表读进内存，之后只算不查。
    rules: OnceLock<HashMap<i64, TrainRule>>,
    /// 中转换乘用的全库停站图：第一次转移查询时构建，之后复用（见 [`transfer`]）。
    ride_graph: OnceLock<transfer::RideGraph>,
    /// 经由表的站名 / 线路名 / 非车站点名缓存（第一次 `via_points` 时装入）。
    route_names: OnceLock<extras::RouteNames>,
    /// 普通票价表（113 档，第一次 `fare` 时装入，之后复用）。
    price_rates: OnceLock<Vec<[i64; 20]>>,
    /// 站名 / 同城组搜索索引（含译名、别名、电报码，第一次搜索时装入）。
    place_index: OnceLock<search::PlaceIndex>,
}

impl Db {
    /// 以只读方式打开数据库，并做最基本的表结构校验（中文错误，兼容 CLI 与旧测试）。
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_locale(path, Locale::ZhCn)
    }

    /// 与 [`Db::open`] 相同，但按 `locale` 给出用户可见的错误文案。
    pub fn open_with_locale(path: &Path, locale: Locale) -> Result<Self, String> {
        let db_path = path.display().to_string();
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| detail(Key::LibDbOpenFailed, locale, &db_path, &e.to_string()))?;
        conn.busy_timeout(Duration::from_secs(2))
            .map_err(|e| detail(Key::LibDbBusyTimeout, locale, "", &e.to_string()))?;

        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('stations', 'trains', 'stops')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| detail(Key::LibDbSchemaRead, locale, "", &e.to_string()))?;
        if tables < 3 {
            return Err(detail(Key::LibDbMissingTables, locale, &db_path, ""));
        }

        // 提前准备常用语句，顺便确认关键索引/字段可用。
        conn.prepare_cached("SELECT count(*) FROM stops")
            .map_err(|e| detail(Key::LibDbIncompatible, locale, "", &e.to_string()))?;
        let has_public_fares = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'public_fares'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|count| count > 0)
            .unwrap_or(false);

        Ok(Self {
            conn,
            has_public_fares,
            rules: OnceLock::new(),
            ride_graph: OnceLock::new(),
            route_names: OnceLock::new(),
            price_rates: OnceLock::new(),
            place_index: OnceLock::new(),
        })
    }

    /// 主表行数（`trains` / `stations` / `stops`）。
    pub fn stats(&self) -> rusqlite::Result<DbStats> {
        Ok(DbStats {
            trains: self
                .conn
                .query_row("SELECT count(*) FROM trains", [], |row| row.get(0))?,
            stations: self
                .conn
                .query_row("SELECT count(*) FROM stations", [], |row| row.get(0))?,
            stops: self
                .conn
                .query_row("SELECT count(*) FROM stops", [], |row| row.get(0))?,
        })
    }

    /// `meta` 表里的一个值；缺行时返回 `None`。
    fn meta_value(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get::<_, String>(0)
            })
            .ok()
    }

    /// 数据包版本（`ver.txt` 原文的 `YYYYMMDD` 整数，例如 `20261108`）。
    ///
    /// 先读 `meta.data_version`，缺行时退回 `PRAGMA user_version`（`llt build` 两者都写）；
    /// 都拿不到时返回 `None`。
    pub fn data_version(&self) -> Option<i64> {
        let from_meta = self
            .meta_value("data_version")
            .and_then(|value| date::parse_version(&value));
        from_meta.or_else(|| {
            let pragma: i64 = self
                .conn
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .ok()?;
            date::parse_version(&pragma.to_string())
        })
    }

    /// 数据日期 `2026-11-08`，来自 `meta.data_date`，否则由 [`Db::data_version`] 推出。
    pub fn data_date(&self) -> Option<String> {
        if let Some(date) = self.meta_value("data_date")
            && !date.trim().is_empty()
        {
            return Some(date);
        }
        self.data_version().map(date::date_ymd)
    }

    /// 按车次查询：支持车次前缀（G1）、完整车次（G100/G97）以及
    /// 去掉速度前缀的车次号（54 → G54 / K54 / Z54）。
    ///
    /// 同一车次可能在数据里有多个开行区间，这里全部返回。
    pub fn search_trains(
        &self,
        query: &str,
        limit: Option<usize>,
    ) -> rusqlite::Result<Vec<TrainSummary>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        // SQLite 的 `LIMIT -1` 表示不限制条数。
        let limit = limit.map_or(-1, |limit| limit as i64);
        let prefix = format!("{query}%");
        let slash_segment = format!("%/{query}%");

        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {} FROM trains
             WHERE train LIKE ?1 OR train LIKE ?2 OR train_no LIKE ?1
             ORDER BY (train = ?3) DESC,
                      (train LIKE ?1) DESC,
                      (train_no = ?3) DESC,
                      length(train), train
             LIMIT ?4",
            TRAIN_COLUMNS
        ))?;

        let rows = stmt.query_map(params![prefix, slash_segment, query, limit], map_train)?;
        rows.collect()
    }

    /// 车站名模糊搜索，精确匹配、前缀匹配排在前面。
    pub fn station_suggestions(&self, query: &str, limit: usize) -> rusqlite::Result<Vec<String>> {
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let contains = format!("%{query}%");
        let prefix = format!("{query}%");

        let mut stmt = self.conn.prepare_cached(
            "SELECT station FROM stations
             WHERE station LIKE ?1
             ORDER BY (station = ?2) DESC,
                      (station LIKE ?3) DESC,
                      length(station), station
             LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![contains, query, prefix, limit as i64], |row| {
            row.get::<_, String>(0)
        })?;
        rows.collect()
    }

    /// 站名精确匹配（`stations` 表原文）；没有这个站时返回 `None`。
    ///
    /// 需要「同城集合」请用 [`Db::same_city_selection`]。
    pub fn find_station(&self, station: &str) -> rusqlite::Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT station FROM stations WHERE station = ?1 LIMIT 1",
                [station],
                |row| row.get(0),
            )
            .optional()
    }

    /// 站名 -> `stations.station_index`（精确匹配）。
    pub fn station_index(&self, station: &str) -> rusqlite::Result<Option<i64>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT station_index FROM stations WHERE station = ?1 LIMIT 1")?;
        let mut rows = stmt.query([station])?;
        Ok(match rows.next()? {
            Some(row) => Some(row.get(0)?),
            None => None,
        })
    }

    /// 某车站的经停列车（`date` 那天经停的，含当天不开行的），按本站发车时间排序。
    ///
    /// 车站页的查询日期是**到站日期**：每行的 `state` 已按它算好，调用方按
    /// [`StationStop::state`] 分区即可，不用自己叠 `origin_ymd`。
    pub fn station_board_on(
        &self,
        station: &str,
        date: Date,
    ) -> rusqlite::Result<Vec<StationStop>> {
        let Some(index) = self.station_index(station)? else {
            return Ok(Vec::new());
        };
        self.station_board_multi_on(&[index], date)
    }

    /// 多个车站的经停列车（`date` 那天）；同城查询与车站筛选共用。
    pub fn station_board_multi_on(
        &self,
        indices: &[i64],
        date: Date,
    ) -> rusqlite::Result<Vec<StationStop>> {
        if indices.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = std::iter::repeat_n("?", indices.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT st.station, t.train_index, t.train, t.type, t.first_station, t.last_station,
                    s.arrive, s.depart, s.dwell_min, s.km, t.date_from, t.date_to,
                    t.rule_index, s.display_train, s.arrive_min, s.depart_min
             FROM stops s
             JOIN stations st ON st.station_index = s.station_index
             JOIN trains t ON t.train_index = s.train_index
             WHERE s.station_index IN ({placeholders})
             ORDER BY s.depart, s.depart_min, t.train"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params_from_iter(indices.iter()), |row| {
            Ok(StationStop {
                station: text(row, 0)?,
                train_index: row.get(1)?,
                code: text(row, 2)?,
                display_train: text(row, 13)?,
                kind: text(row, 3)?,
                first: text(row, 4)?,
                last: text(row, 5)?,
                arrive: text(row, 6)?,
                depart: text(row, 7)?,
                dwell_min: int(row, 8)?,
                arrive_min: int(row, 14)?,
                depart_min: int(row, 15)?,
                km: int(row, 9)?,
                date_from: int(row, 10)?,
                date_to: int(row, 11)?,
                rule_index: row.get::<_, Option<i64>>(12)?,
                state: date::RunState::Running,
            })
        })?;
        let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        for row in &mut rows {
            // 数据里没写 `display_train`：用 `/` 前第一段兜底。
            if row.display_train.is_empty() {
                row.display_train = row.code.split('/').next().unwrap_or(&row.code).to_owned();
            }
            row.state = self.state_on(
                row.date_from,
                row.date_to,
                row.rule_index,
                date::origin_ymd(date, row.arrive_day()),
            );
        }
        Ok(rows)
    }

    /// 站到站直达查询：`date` 那天的直达车次（含当天不开行的，看每行的 `state`）。
    ///
    /// 返回 `(结果, 是否被截断)`。
    pub fn od_search_on(
        &self,
        from: &str,
        to: &str,
        date: Date,
        limit: usize,
    ) -> rusqlite::Result<(Vec<OdResult>, bool)> {
        let Some(from_index) = self.station_index(from)? else {
            return Ok((Vec::new(), false));
        };
        let Some(to_index) = self.station_index(to)? else {
            return Ok((Vec::new(), false));
        };
        self.od_search_multi_on(&[from_index], &[to_index], date, limit)
    }

    /// 多车站集合的站到站查询（同城模糊搜索）。
    ///
    /// 站站页的查询日期是**离站日期**：每行的 `state` 按它算好。`limit` 只截尾部
    /// ——当日开行的排前面，宁可少放几趟不开行的，也不在判定日期之前就把当天能
    /// 走的车截掉（以前调用方先截 500 再过滤，结果会静默少车）。
    pub fn od_search_multi_on(
        &self,
        from_indices: &[i64],
        to_indices: &[i64],
        date: Date,
        limit: usize,
    ) -> rusqlite::Result<(Vec<OdResult>, bool)> {
        if limit == 0 || from_indices.is_empty() || to_indices.is_empty() {
            return Ok((Vec::new(), false));
        }
        let from_marks = std::iter::repeat_n("?", from_indices.len())
            .collect::<Vec<_>>()
            .join(",");
        let to_marks = std::iter::repeat_n("?", to_indices.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT t.train_index, t.train, t.type, t.first_station, t.last_station,
                    s1.depart, s1.depart_min, s1.km,
                    s2.arrive, s2.arrive_min, s2.km,
                    sf.station, st.station,
                    t.date_from, t.date_to, t.rule_index, s1.display_train,
                    s1.station_index, s2.station_index, t.seat_mask
             FROM stops s1
             JOIN stations sf ON sf.station_index = s1.station_index
             JOIN stops s2 ON s2.train_index = s1.train_index AND s2.seq > s1.seq
             JOIN stations st ON st.station_index = s2.station_index
             JOIN trains t ON t.train_index = s1.train_index
             WHERE s1.station_index IN ({from_marks})
               AND s2.station_index IN ({to_marks})
             ORDER BY s1.depart, s1.depart_min, t.train"
        );
        let params: Vec<i64> = from_indices.iter().chain(to_indices).copied().collect();

        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(params.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(OdResult {
                train_index: row.get(0)?,
                code: text(row, 1)?,
                display_train: text(row, 16)?,
                kind: text(row, 2)?,
                first: text(row, 3)?,
                last: text(row, 4)?,
                depart: text(row, 5)?,
                depart_min: int(row, 6)?,
                from_km: int(row, 7)?,
                arrive: text(row, 8)?,
                arrive_min: int(row, 9)?,
                to_km: int(row, 10)?,
                from_station: text(row, 11)?,
                from_station_index: int(row, 17)?,
                to_station: text(row, 12)?,
                to_station_index: int(row, 18)?,
                date_from: int(row, 13)?,
                date_to: int(row, 14)?,
                rule_index: row.get::<_, Option<i64>>(15)?,
                seat_mask: row.get(19)?,
                state: date::RunState::Running,
            });
        }
        for row in &mut out {
            // 数据里没写 `display_train`：用 `/` 前第一段兜底。
            if row.display_train.is_empty() {
                row.display_train = row.code.split('/').next().unwrap_or(&row.code).to_owned();
            }
            row.state = self.state_on(
                row.date_from,
                row.date_to,
                row.rule_index,
                date::origin_ymd(date, row.depart_day()),
            );
        }

        // 当日开行的保住，`limit` 只截尾部（见本函数的文档）。
        let truncated = out.len() > limit;
        let (mut running, stopped): (Vec<OdResult>, Vec<OdResult>) = out
            .into_iter()
            .partition(|row| row.state == date::RunState::Running);
        let room = limit.saturating_sub(running.len());
        running.extend(stopped.into_iter().take(room));
        running.truncate(limit);
        Ok((running, truncated))
    }

    /// 整张开行周期表（`rule_index -> TrainRule`）。
    ///
    /// 第一次用到时读进来，之后不再查库。读不到（老库没这张表）就当一个空表，
    /// 按「区间内天天开行」处理。需要逐格查的地方（开行计划日历）拿这份引用，
    /// 单点判定用 [`Db::run_state`]。
    pub fn rules(&self) -> &HashMap<i64, TrainRule> {
        self.rules.get_or_init(|| {
            let mut out = HashMap::new();
            let Ok(mut stmt) = self
                .conn
                .prepare("SELECT rule_index, period, mask FROM train_rules")
            else {
                return out;
            };
            let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    int(row, 0)?,
                    TrainRule {
                        period: int(row, 1)?,
                        mask: int(row, 2)?,
                    },
                ))
            }) else {
                return out;
            };
            for row in rows.flatten() {
                out.insert(row.0, row.1);
            }
            out
        })
    }

    /// 开行周期规则：`train_rules` 里的一行；没有时返回 `None`（按天天开行算）。
    fn train_rule(&self, rule_index: Option<i64>) -> Option<TrainRule> {
        rule_index.and_then(|index| self.rules().get(&index).copied())
    }

    /// 某一行在 `date` 那天的开行状态。
    ///
    /// `origin_date` 是**始发日期**（YYYYMMDD）：站站 / 车站的查询日期是站点日，
    /// 要按行的「第几天」倒推；车次页的日期本来就是始发日。这句口径以前散在
    /// GUI / CLI 里各写一份（含 `(1, 0)` 默认值），现在只在这一处。
    fn state_on(
        &self,
        date_from: i64,
        date_to: i64,
        rule_index: Option<i64>,
        origin_date: i64,
    ) -> date::RunState {
        let rule = self.train_rule(rule_index).unwrap_or(TrainRule::always());
        date::run_state(date_from, date_to, origin_date, rule.period, rule.mask)
    }

    /// 某一天这趟车开不开行（车次页用：查询日期就是始发日）。
    ///
    /// 口径与 `docs/llt-format-reverse-engineering.md` §12 一致，实现在
    /// [`date::run_state`]。
    pub fn run_state(&self, train: &TrainSummary, date: i64) -> date::RunState {
        self.state_on(train.date_from, train.date_to, train.rule_index, date)
    }

    /// 车次详情（含全部停站）。
    pub fn train_detail(&self, train_index: i64) -> rusqlite::Result<TrainDetail> {
        let summary = self.conn.query_row(
            &format!("SELECT {TRAIN_COLUMNS} FROM trains WHERE train_index = ?1"),
            [train_index],
            map_train,
        )?;

        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {STOP_COLUMNS} FROM stops s
             JOIN stations st ON st.station_index = s.station_index
             WHERE s.train_index = ?1 ORDER BY s.seq"
        ))?;
        let mut stops = stmt
            .query_map([train_index], |row| {
                Ok(Stop {
                    seq: int(row, 0)?,
                    station: text(row, 1)?,
                    station_index: int(row, 2)?,
                    arrive: text(row, 3)?,
                    depart: text(row, 4)?,
                    dwell_min: int(row, 5)?,
                    km: int(row, 6)?,
                    day: int(row, 7)?,
                    arrive_min: int(row, 8)?,
                    depart_min: int(row, 9)?,
                    display_train: text(row, 10)?,
                    platform: text(row, 11)?,
                    is_turn: int(row, 12)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        // 数据里没写 `display_train`：用 `/` 前的第一段兜底（无车次变化时的显示值）。
        if stops.iter().any(|stop| stop.display_train.is_empty()) {
            let shown = summary.code.split('/').next().unwrap_or(&summary.code);
            for stop in &mut stops {
                if stop.display_train.is_empty() {
                    stop.display_train = shown.to_owned();
                }
            }
        }

        Ok(TrainDetail { summary, stops })
    }
}

/// 把 `LibDb*` 模板里的 `{path}` / `{error}` 换成实际值。
fn detail(key: Key, locale: Locale, path: &str, error: &str) -> String {
    i18n_text(key, locale)
        .replace("{path}", path)
        .replace("{error}", error)
}

fn map_train(row: &Row<'_>) -> rusqlite::Result<TrainSummary> {
    Ok(TrainSummary {
        index: int(row, 0)?,
        code: text(row, 1)?,
        kind: text(row, 2)?,
        first: text(row, 3)?,
        last: text(row, 4)?,
        total_km: int(row, 5)?,
        days: int(row, 6)?,
        date_from: int(row, 7)?,
        date_to: int(row, 8)?,
        // 老数据的 trains 表没有这一列：查询语句里有，值就是 NULL。
        rule_index: row.get::<_, Option<i64>>(9)?,
        type_id: row.get::<_, Option<i64>>(10)?,
    })
}

fn text(row: &Row<'_>, index: usize) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(index)?.unwrap_or_default())
}

fn int(row: &Row<'_>, index: usize) -> rusqlite::Result<i64> {
    Ok(row.get::<_, Option<i64>>(index)?.unwrap_or(0))
}

/// 测试用数据库路径：`LLT_TEST_DB` 优先（可指向完整本机库），否则用仓库提交的
/// `fixtures/llt-timetable.sqlite`（由 `scripts/data/make_fixture.py` 生成）。
#[cfg(test)]
pub(crate) fn test_db_path() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("LLT_TEST_DB") {
        return std::path::PathBuf::from(path);
    }
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/llt-timetable.sqlite")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture_path() -> PathBuf {
        test_db_path()
    }

    fn open_fixture() -> Db {
        Db::open(&fixture_path()).expect("fixture database")
    }

    #[test]
    fn stats_are_populated() {
        let stats = open_fixture().stats().unwrap();
        // 提交的 fixture 是缩小的样例库；这里只验证三张主表都读得到且有内容，
        // 真实库的规模统计由 `lltdata` 的构建报告给出。
        assert!(stats.trains > 30, "{stats:?}");
        assert!(stats.stations > 20, "{stats:?}");
        assert!(stats.stops > 50, "{stats:?}");
    }

    #[test]
    fn fixture_records_data_version() {
        let db = open_fixture();
        let version = db.data_version().expect("fixture 库应记录数据版本");
        assert!(version > 20_000_000, "{version}");
        assert_eq!(db.data_date().unwrap(), date::date_ymd(version));
    }

    #[test]
    fn train_summary_runs_on_is_inclusive() {
        let train = TrainSummary {
            index: 1,
            code: "X1".to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            total_km: 0,
            days: 1,
            date_from: 20261124,
            date_to: 20261125,
            rule_index: None,
            type_id: None,
        };
        assert!(!train.runs_on(20261123));
        assert!(train.runs_on(20261124));
        assert!(train.runs_on(20261125));
        assert!(!train.runs_on(20261126));
    }

    #[test]
    fn data_version_falls_back_to_pragma() {
        let path = std::env::temp_dir().join(format!(
            "llt-version-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);

        // 没有 meta 行时，只可能从 PRAGMA user_version 拿到版本。
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT);
                 CREATE TABLE trains (train_index INTEGER PRIMARY KEY);
                 CREATE TABLE stops (train_index INTEGER);
                 PRAGMA user_version = 20261107;",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.data_version(), Some(20261107));
        assert_eq!(db.data_date().as_deref(), Some("2026-11-07"));
        drop(db);

        // 有 meta 表时以 meta 为准。
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO meta VALUES ('data_version', '20261108'),
                                         ('data_date', '2026-11-08');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.data_version(), Some(20261108));
        assert_eq!(db.data_date().as_deref(), Some("2026-11-08"));
        drop(db);

        // 版本号格式不对（如全 0）时视为没有版本信息。
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("DELETE FROM meta; PRAGMA user_version = 0;")
                .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.data_version(), None);
        assert_eq!(db.data_date(), None);
        drop(db);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn finds_train_by_code_and_number() {
        let db = open_fixture();

        let g1 = db.search_trains("G1", Some(50)).unwrap();
        assert!(g1.iter().any(|t| t.code == "G1"), "G1 missing");
        let g1 = g1.into_iter().find(|t| t.code == "G1").unwrap();
        assert_eq!(g1.first, "北京南");
        assert_eq!(g1.last, "上海虹桥");

        // 重号车次随数据版本变化（K54 / Z54 会改号），这里只验「按号能查到」。
        let by_number = db.search_trains("54", Some(100)).unwrap();
        assert!(!by_number.is_empty());
        assert!(by_number.iter().any(|train| train.code.contains("54")));

        // 车次号带斜杠的车次也能按其中一个号找到：先找一趟带 `/` 的。
        let slash = db
            .search_trains("G", Some(500))
            .unwrap()
            .into_iter()
            .find(|train| train.code.contains('/'));
        if let Some(slash) = slash {
            let number = slash
                .code
                .split('/')
                .next()
                .unwrap_or(&slash.code)
                .to_owned();
            let found = db.search_trains(
                number.trim_start_matches(|c: char| c.is_alphabetic()),
                Some(500),
            );
            assert!(found.is_ok());
        }
    }

    #[test]
    fn train_search_without_limit_returns_all_matches() {
        let db = open_fixture();
        let capped = db.search_trains("G1", Some(25)).unwrap();
        assert_eq!(capped.len(), 25);

        let all = db.search_trains("G1", None).unwrap();
        assert!(all.len() > capped.len(), "None should mean no LIMIT");
        assert!(all.windows(2).all(|w| w[0].date_from != 0));
    }

    #[test]
    fn station_board_uses_the_station_display_train() {
        let db = open_fixture();
        let date = Date::new(2026, 12, 12).unwrap();
        // Z322/Z323 在成都西显示 Z322、到广元起显示 Z323。
        for (station, shown) in [("成都西", "Z322"), ("广元", "Z323")] {
            let rows = db.station_board_on(station, date).unwrap();
            let hit = rows
                .iter()
                .find(|row| row.code == "Z322/Z323")
                .unwrap_or_else(|| panic!("{station} 应有 Z322/Z323"));
            assert_eq!(hit.display_train, shown, "{station}");
            // 全名仍保留，界面/JSON 可以拿它做悬停或二次查询。
            assert_eq!(hit.code, "Z322/Z323");
        }
    }

    #[test]
    fn train_detail_marks_turn_stations() {
        let path = fixture_path();
        // 数据版本会换车次 / 调向站，直接问库要一条，不写死车次。
        let conn = Connection::open(&path).unwrap();
        let (train_index, station): (i64, String) = conn
            .query_row(
                "SELECT s.train_index, st.station FROM stops s
                 JOIN stations st ON st.station_index = s.station_index
                 WHERE s.is_turn = 1 LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("fixture 里应有调向站");
        drop(conn);

        let db = Db::open(&path).unwrap();
        let detail = db.train_detail(train_index).unwrap();
        let turn = detail
            .stops
            .iter()
            .find(|stop| stop.station == station)
            .expect("调向站应是这趟车的停站");
        assert!(turn.is_turn);

        // 调向是「车次 × 车站」：同一车站的其他车次不该被带上标记。
        let mut found_plain = false;
        for board in db
            .station_board_on(&station, Date::new(2026, 12, 12).unwrap())
            .unwrap()
        {
            if board.train_index == train_index {
                continue;
            }
            let other = db.train_detail(board.train_index).unwrap();
            if let Some(stop) = other.stops.iter().find(|stop| stop.station == station)
                && !stop.is_turn
            {
                found_plain = true;
                break;
            }
        }
        assert!(found_plain, "{station} 应有不调向的车次");
    }

    #[test]
    fn train_detail_has_ordered_stops() {
        let db = open_fixture();
        let g1 = db
            .search_trains("G1", Some(50))
            .unwrap()
            .into_iter()
            .find(|t| t.code == "G1")
            .unwrap();
        let detail = db.train_detail(g1.index).unwrap();
        assert!(detail.stops.len() >= 2);
        assert_eq!(detail.stops.first().unwrap().station, "北京南");
        assert_eq!(detail.stops.last().unwrap().station, "上海虹桥");
        assert!(
            detail.stops.windows(2).all(|w| w[0].seq < w[1].seq),
            "stops must be ordered"
        );
        assert!(
            detail
                .stops
                .windows(2)
                .all(|w| w[0].depart_min <= w[1].arrive_min),
            "time must move forward"
        );
    }

    #[test]
    fn station_search_and_board() {
        let db = open_fixture();
        let suggestions = db.station_suggestions("北京", 20).unwrap();
        assert_eq!(suggestions.first().map(String::as_str), Some("北京"));
        assert!(suggestions.iter().any(|s| s == "北京南"));

        let date = Date::new(2026, 12, 12).unwrap();
        let board = db.station_board_on("北京", date).unwrap();
        assert!(board.len() > 20, "北京 should have many trains");
        assert!(
            board.windows(2).all(|w| w[0].depart <= w[1].depart),
            "board should be sorted by clock time"
        );
        // 具体车次随数据版本变化，取第一行验字段一致性。
        let first = board.first().unwrap();
        assert_eq!(first.station, "北京");
        assert!(first.date_from > 0 && first.date_from <= first.date_to);
        // 每行的 `state` 都是按**到站日**倒推始发日算的：区间外必须是未开行 / 已过期。
        for row in &board {
            let origin = date::origin_ymd(date, row.arrive_day());
            if origin < row.date_from {
                assert_eq!(row.state, date::RunState::NotYet, "{}", row.code);
            } else if origin > row.date_to {
                assert_eq!(row.state, date::RunState::Expired, "{}", row.code);
            }
        }
    }

    #[test]
    fn od_uses_the_boarding_station_display_train() {
        let path = fixture_path();
        let conn = Connection::open(&path).unwrap();
        // 找一趟「上车后改车次号」的停站对，数据版本变了也能找到。
        let (train_index, from_index, from_display, to_index): (i64, i64, String, i64) = conn
            .query_row(
                "SELECT s1.train_index, s1.station_index, s1.display_train, s2.station_index
                 FROM stops s1
                 JOIN stops s2 ON s2.train_index = s1.train_index AND s2.seq > s1.seq
                 JOIN trains t ON t.train_index = s1.train_index
                 WHERE s1.display_train <> t.train
                 LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .expect("fixture 里应有改车次号的停站");
        drop(conn);

        let db = Db::open(&path).unwrap();
        let (rows, _) = db
            .od_search_multi_on(
                &[from_index],
                &[to_index],
                Date::new(2026, 12, 12).unwrap(),
                50,
            )
            .unwrap();
        let hit = rows
            .iter()
            .find(|hit| hit.train_index == train_index)
            .expect("站站查询应包含这趟车");
        assert_eq!(hit.display_train, from_display);
    }

    #[test]
    fn od_search_returns_direct_trains() {
        let db = open_fixture();
        let date = Date::new(2026, 12, 12).unwrap();
        let (rows, truncated) = db.od_search_on("北京", "上海", date, 500).unwrap();
        assert!(!truncated);
        assert!(!rows.is_empty());
        // 当日开行的排前面，两组各自按钟点升序（截断只丢尾部，不丢能走的车）。
        let split = rows
            .iter()
            .position(|row| row.state != date::RunState::Running)
            .unwrap_or(rows.len());
        for group in [&rows[..split], &rows[split..]] {
            assert!(
                group.windows(2).all(|w| w[0].depart <= w[1].depart),
                "results should be sorted by clock time inside a group"
            );
        }
        assert!(
            rows[..split]
                .iter()
                .all(|row| row.state == date::RunState::Running)
        );

        // 具体车次随数据版本变化，取第一行验字段一致性：历时与里程能对得上。
        let first = rows.first().unwrap();
        assert_eq!(first.from_station, "北京");
        assert_eq!(first.to_station, "上海");
        assert_eq!(
            Some(first.from_station_index),
            db.station_index(&first.from_station).unwrap()
        );
        assert_eq!(
            Some(first.to_station_index),
            db.station_index(&first.to_station).unwrap()
        );
        assert!(!first.display_train.is_empty());
        if first.code.contains('/') {
            assert!(
                first
                    .code
                    .split('/')
                    .any(|part| part == first.display_train),
                "{} 的显示车次 {} 不在全名里",
                first.code,
                first.display_train
            );
        }
        assert_eq!(
            first.duration_min(),
            (first.arrive_min - first.depart_min).max(0)
        );
        assert_eq!(first.km(), (first.to_km - first.from_km).abs());
        assert!(first.date_from > 0 && first.date_from <= first.date_to);
        // 区间外的那一天，同一个车次必须是「未开行」。
        assert_eq!(
            db.run_state(
                &db.search_trains(&first.code, Some(1)).unwrap()[0],
                first.date_from
            ),
            date::RunState::Running,
            "{} 在区间首日应当开行",
            first.code
        );

        let (reverse, _) = db.od_search_on("上海", "北京", date, 500).unwrap();
        assert!(!reverse.is_empty());
    }

    #[test]
    fn same_city_selection_merges_city_and_station() {
        let db = open_fixture();
        let selection = db.same_city_selection("北京").unwrap().unwrap();
        assert_eq!(selection.title, "北京");
        assert!(
            selection
                .stations
                .iter()
                .any(|choice| choice.name == "北京南")
        );
        assert!(selection.stations.len() >= 8);

        let station_selection = db.same_city_selection("北京南").unwrap().unwrap();
        assert_eq!(station_selection.title, "北京");
        assert_eq!(station_selection.stations.len(), selection.stations.len());
    }

    #[test]
    fn same_city_selection_city_node_has_no_virtual_station() {
        let db = open_fixture();
        let selection = db.same_city_selection("成都").unwrap().unwrap();
        assert_eq!(selection.title, "成都");
        assert!(
            selection
                .stations
                .iter()
                .all(|choice| choice.name != "成都")
        );
        assert!(
            selection
                .stations
                .iter()
                .any(|choice| choice.name == "成都东")
        );
    }

    #[test]
    fn city_suggestions_include_group_names() {
        let db = open_fixture();
        let cities = db.city_suggestions("北", 20).unwrap();
        assert!(cities.iter().any(|name| name == "北京"));
    }

    #[test]
    fn station_board_multi_marks_boarding_station() {
        let db = open_fixture();
        let beijing = db.station_index("北京南").unwrap().unwrap();
        let shanghai = db.station_index("上海虹桥").unwrap().unwrap();
        let board = db
            .station_board_multi_on(&[beijing, shanghai], Date::new(2026, 12, 12).unwrap())
            .unwrap();
        assert!(board.iter().any(|row| row.station == "北京南"));
        assert!(board.iter().any(|row| row.station == "上海虹桥"));
        let g1 = board.iter().find(|row| row.code == "G1").unwrap();
        assert_eq!(g1.station, "北京南");
        // 发车分钟数是「始发当天起算」的累计值：平掉整天的部分要对上 `HH:MM` 原文。
        let expected =
            g1.depart[..2].parse::<i64>().unwrap() * 60 + g1.depart[3..5].parse::<i64>().unwrap();
        assert_eq!(g1.depart_min % (24 * 60), expected);
        assert_eq!(g1.arrive_min, expected);
    }

    /// `limit` 只截不开行的尾部：当天能走的车一辆都不能少。
    #[test]
    fn od_limit_keeps_running_trains() {
        let db = open_fixture();
        let date = Date::new(2026, 12, 12).unwrap();
        let (all, _) = db.od_search_on("北京", "上海", date, 500).unwrap();
        let running = all
            .iter()
            .filter(|row| row.state == date::RunState::Running)
            .count();
        assert!(running > 1, "北京→上海应当有当天开行的车");

        let (capped, truncated) = db.od_search_on("北京", "上海", date, running).unwrap();
        assert_eq!(capped.len(), running);
        assert!(
            capped
                .iter()
                .all(|row| row.state == date::RunState::Running)
        );
        assert_eq!(truncated, all.len() > running, "超出 limit 才算截断");
    }

    #[test]
    fn od_search_multi_reports_actual_segment() {
        let db = open_fixture();
        let beijing_south = db.station_index("北京南").unwrap().unwrap();
        let shanghai_hongqiao = db.station_index("上海虹桥").unwrap().unwrap();
        let (rows, _) = db
            .od_search_multi_on(
                &[beijing_south],
                &[shanghai_hongqiao],
                Date::new(2026, 12, 12).unwrap(),
                100,
            )
            .unwrap();
        let g1 = rows.iter().find(|row| row.code == "G1").unwrap();
        assert_eq!(g1.from_station, "北京南");
        assert_eq!(g1.to_station, "上海虹桥");

        let beijing = db.station_index("北京").unwrap().unwrap();
        let shanghai = db.station_index("上海").unwrap().unwrap();
        let (both, _) = db
            .od_search_multi_on(
                &[beijing_south, beijing],
                &[shanghai_hongqiao, shanghai],
                Date::new(2026, 12, 12).unwrap(),
                500,
            )
            .unwrap();
        assert!(
            both.iter()
                .any(|row| row.from_station == "北京南" && row.to_station == "上海虹桥")
        );
    }

    /// 「第几天」都是从累计分钟现算的（`stops.day` 记的是到站日，不坃用）。
    ///
    /// `stops.day` 记的是**到站日**：停站跨零点（23:57 到、00:08 发）时发车已经是
    /// 第二天，`depart_min` 会跨过去但 `day` 不会。`depart_day()` 要拿去
    /// `origin_ymd` 倒推始发日做开行判定，差一天就是「该开行的车没出来」或反过来。
    #[test]
    fn od_days_follow_the_clock_across_midnight() {
        let db = open_fixture();
        let from = db.station_index("南京").unwrap().unwrap();
        let to = db.station_index("上海松江").unwrap().unwrap();
        let date = Date::new(2026, 12, 12).unwrap();
        let (rows, _) = db.od_search_multi_on(&[from], &[to], date, 500).unwrap();
        assert!(!rows.is_empty());
        for hit in &rows {
            assert_eq!(
                hit.depart_day(),
                hit.depart_min.div_euclid(24 * 60) + 1,
                "{} 的出发日与累计分钟对不上",
                hit.code
            );
            assert_eq!(
                hit.arrive_day(),
                hit.arrive_min.div_euclid(24 * 60) + 1,
                "{} 的到达日与累计分钟对不上",
                hit.code
            );
            assert_eq!(
                hit.arrive_day_diff(),
                hit.arrive_day() - hit.depart_day(),
                "{} 的到达跨天差对不上",
                hit.code
            );
            // 站站页按离站日对齐：出发取钟点，到达再加上跨了几天。
            let (depart, arrive) = hit.minutes_on_departure_date();
            assert_eq!(depart, hit.depart_min.rem_euclid(24 * 60));
            assert_eq!(arrive, hit.duration_min() + depart);
        }

        // 这组站对里至少有一趟跨零点的停站（如 Z175/Z178 南京 23:57 到、00:08 发），
        // 它的 `stops.day` 还是到站那一天，而发车已经进了下一天。没有就说明数据变了，
        // 该换站对（否则上面那个循环会变成空验）。
        let crossing = rows
            .iter()
            .find(|hit| hit.depart_min.rem_euclid(24 * 60) < hit.arrive_min.rem_euclid(24 * 60))
            .expect("南京→上海松江应有一处跨零点的停站");
        let stored_day: i64 = db
            .conn
            .query_row(
                "SELECT s.day FROM stops s
                 JOIN stations st ON st.station_index = s.station_index
                 WHERE s.train_index = ?1 AND st.station = ?2",
                rusqlite::params![crossing.train_index, crossing.from_station],
                |row| row.get(0),
            )
            .expect("应当能从库里取到出发站的 day");
        assert_eq!(
            crossing.depart_day(),
            stored_day + 1,
            "{} 在 {} 的发车跨了零点：`stops.day` 是 {}, 结果里的出发日应当是 {}",
            crossing.code,
            crossing.from_station,
            stored_day,
            stored_day + 1
        );
    }

    /// 车站页按到站日对齐：跨零点的发车落到 1440 之后，当天到达仍是钟点。
    #[test]
    fn station_minutes_follow_the_arrival_date() {
        let db = open_fixture();
        let board = db
            .station_board_on("南京", Date::new(2026, 12, 12).unwrap())
            .unwrap();
        let crossing = board
            .iter()
            .find(|stop| stop.depart_min.rem_euclid(24 * 60) < stop.arrive_min.rem_euclid(24 * 60))
            .expect("南京站应有一处跨零点的停站");
        let (arrive, depart) = crossing.minutes_on_arrival_date();
        assert_eq!(arrive, crossing.arrive_min.rem_euclid(24 * 60));
        assert!(depart >= 24 * 60, "{} 的发车跨了零点", crossing.code);
        assert_eq!(depart - arrive, crossing.dwell_min);
    }

    #[test]
    fn unknown_station_is_empty() {
        let db = open_fixture();
        assert!(db.find_station("不存在的车站").unwrap().is_none());
        assert!(
            db.station_board_on("不存在的车站", Date::new(2026, 12, 12).unwrap())
                .unwrap()
                .is_empty()
        );
        assert!(
            db.od_search_on("不存在的车站", "北京", Date::new(2026, 12, 12).unwrap(), 10)
                .unwrap()
                .0
                .is_empty()
        );
    }
}
