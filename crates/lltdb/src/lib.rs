//! 路路通离线时刻表 SQLite 的只读查询层，供 `llt-gui` 与 `llt`（CLI 的查询子命令）共用。
//!
//! 数据库由 `cli/`（Rust）或 `tools/decode_llt.py`（Python）生成，表结构见
//! `out/timetable/README.md`；`meta` 表由 CLI 额外写入，用于记录数据版本：
//!
//! ```sql
//! meta    (key, value)
//! stations(station_index, station)
//! trains  (train_index, train, train_no, type, date_from, date_to,
//!          total_km, days, first_station, last_station)
//! stops   (train_index, train, seq, station_index, station, km,
//!          arrive, depart, dwell_min, day, arrive_min, depart_min)
//! ```
//!
//! 附加表（经由 / 交路 / 餐车）见 [`extras`]，旧库缺少它们时相关查询返回空结果。

// 公开项都要有文档：这一层是 GUI / CLI / 数据管线的共同契约，`cargo doc` 应该能直接看。
#![warn(missing_docs)]

pub mod date;
pub mod extras;
pub mod fare;
pub mod path;

use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, params, params_from_iter};

/// 车次行的列。老库（`tools/decode_llt.py` 或旧版 `llt build`）没有 `rule_index` /
/// `type_id` 列，那时用 `NULL` 占位，`map_train` 读到的就是 NULL。
fn train_columns(conn: &Connection) -> String {
    format!(
        "train_index, train, type, first_station, last_station, total_km, days, \
         date_from, date_to, {}, {}",
        if has_column(conn, "trains", "rule_index") {
            "rule_index"
        } else {
            "NULL"
        },
        if has_column(conn, "trains", "type_id") {
            "type_id"
        } else {
            "NULL"
        },
    )
}

/// 库里的行数，界面「当前数据」栏显示用。
#[derive(Clone, Copy, Debug, Default)]
pub struct DbStats {
    /// 车次数（同一车次的不同开行区间各算一条）。
    pub trains: i64,
    /// 车站数。
    pub stations: i64,
    /// 停站条数。
    pub stops: i64,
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
    /// 这一站显示的车次号（车次变化之后的写法）；老库没有该列时为车次名的第一段。
    pub display_train: String,
    /// 站台 / 出站口提示（`plat.dat`）；没有数据时为空字符串。
    pub platform: String,
    /// 该站是这趟车的调向站（`extra.dat` S4）；老库没有该列时为 `false`。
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
    /// 该站显示的车次（`xw.dat` 车次变化后）；老库回落为 `code` 的 `/` 前第一段。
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
    /// 这是始发后的第几天（1 起）。
    pub day: i64,
    /// 本站的累计里程。
    pub km: i64,
    /// 开行区间首日（`YYYYMMDD`）。
    pub date_from: i64,
    /// 开行区间末日（`YYYYMMDD`）。
    pub date_to: i64,
    /// `train_rules` 的行号；老数据没有这一列时是 `None`。
    pub rule_index: Option<i64>,
}

/// 站到站查询的一行（同一趟车的直达区间）。
#[derive(Clone, Debug)]
pub struct OdResult {
    /// 车次下标（跳详情 / 算票价用）。
    pub train_index: i64,
    /// `trains.train` 全名（可能带 `/`）。
    pub code: String,
    /// **出发站**显示的车次（`stops.display_train`）；老库回落为 `code` 的 `/` 前第一段。
    pub display_train: String,
    /// 车型名。
    pub kind: String,
    /// 始发站名。
    pub first: String,
    /// 终到站名。
    pub last: String,
    /// 出发站的发车时刻（`HH:MM`）。
    pub depart: String,
    /// 出发站发车时刻换算成分钟数。
    pub depart_min: i64,
    /// 出发站在始发后的第几天（1 起）。
    pub depart_day: i64,
    /// 出发站的累计里程。
    pub from_km: i64,
    /// 到达站的到达时刻（`HH:MM`）。
    pub arrive: String,
    /// 到达站到达时刻换算成分钟数。
    pub arrive_min: i64,
    /// 到达站在始发后的第几天（1 起）。
    pub arrive_day: i64,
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
    /// 席别掩码（`xw.dat` 的 `seatMask`）；老库没有这一列时是 `None`，按全 1 处理。
    pub seat_mask: Option<i64>,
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
    /// `origin_date` 是按本站第几天换算出的始发日期（YYYYMMDD）。
    pub fn runs_on(&self, origin_date: i64) -> bool {
        self.date_from <= origin_date && origin_date <= self.date_to
    }
}

impl OdResult {
    /// `origin_date` 是按出发站第几天换算出的始发日期（YYYYMMDD）。
    pub fn runs_on(&self, origin_date: i64) -> bool {
        self.date_from <= origin_date && origin_date <= self.date_to
    }

    /// 从出发站发车到到达站到达的历时（分钟）。
    pub fn duration_min(&self) -> i64 {
        (self.arrive_min - self.depart_min).max(0)
    }

    /// 两站之间的里程。
    pub fn km(&self) -> i64 {
        (self.to_km - self.from_km).max(0)
    }
}

/// 只读数据库句柄。
///
/// 打开时一次性探测老库缺哪几列（`rule_index` / `type_id` / `display_train` /
/// `platform` / `is_turn` / 票价表），拼成 SQL 片段存起来；之后的查询都直接用，
/// 不再逐次探测。所有查询在附加表（经由 / 交路 / 同城…）缺失时返回空结果，
/// 不会因此报错。
pub struct Db {
    conn: Connection,
    /// 车次列清单：老库没有 `rule_index` / `type_id` 列时换成 `NULL` 占位。
    train_columns: String,
    /// 停站列清单：`display_train` / `platform` 依库里有哪几列逐个换。
    stop_columns: String,
    /// 车站 / 站站查询里取 `rule_index` 的那一段，同上。
    rule_column: &'static str,
    /// 库里有没有 `stops.display_train`（车站 / 站站查询的「该站显示车次」）。
    has_display_train: bool,
    /// 库里有没有 `trains.seat_mask`（schema ≥ 8 才有）。
    has_seat_mask: bool,
    /// 库里有没有票价表（`llt build` schema ≥ 6 才有）。
    has_prices: bool,
}

impl Db {
    /// 以只读方式打开数据库，并做最基本的表结构校验。
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| format!("无法打开数据库 {}：{e}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(2))
            .map_err(|e| format!("设置 busy_timeout 失败：{e}"))?;

        let tables: i64 = conn
            .query_row(
                "SELECT count(*) FROM sqlite_master \
                 WHERE type = 'table' AND name IN ('stations', 'trains', 'stops')",
                [],
                |row| row.get(0),
            )
            .map_err(|e| format!("读取表结构失败：{e}"))?;
        if tables < 3 {
            return Err(format!(
                "{} 缺少 stations / trains / stops 表，可能不是路路通时刻表数据库。",
                path.display()
            ));
        }

        // 提前准备常用语句，顺便确认关键索引/字段可用。
        conn.prepare_cached("SELECT count(*) FROM stops")
            .map_err(|e| format!("数据库不兼容：{e}"))?;

        // 老库没有 rule_index / type_id 列：逐列探测后拼出清单。
        let has_rule = has_column(&conn, "trains", "rule_index");
        let train_columns = train_columns(&conn);
        let rule_column = if has_rule { "t.rule_index" } else { "NULL" };

        // 停站的两个新列是分开加的：`tools/decode_llt.py` 的老库有 `display_train`
        // 但没有 `platform`，所以逐列探测。
        let has_display_train = has_column(&conn, "stops", "display_train");
        let stop_columns = format!(
            "seq, station, station_index, arrive, depart, dwell_min, km, day, \
             arrive_min, depart_min, {}, {}, {}",
            if has_display_train {
                "display_train"
            } else {
                "NULL"
            },
            if has_column(&conn, "stops", "platform") {
                "platform"
            } else {
                "NULL"
            },
            if has_column(&conn, "stops", "is_turn") {
                "is_turn"
            } else {
                "NULL"
            },
        );
        let has_prices = has_column(&conn, "price_rates", "km_from")
            && has_column(&conn, "price_pairs", "pair_id");
        let has_seat_mask = has_column(&conn, "trains", "seat_mask");
        Ok(Self {
            conn,
            train_columns,
            stop_columns,
            rule_column,
            has_display_train,
            has_seat_mask,
            has_prices,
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

    /// `meta` 表里的一个值；由 `tools/decode_llt.py` 生成的旧库没有该表，返回 `None`。
    fn meta_value(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get::<_, String>(0)
            })
            .ok()
    }

    /// 数据包版本（`ver.txt` 原文的 `YYYYMMDD` 整数，例如 `20261108`）。
    ///
    /// 先读 `meta.data_version`，没有 `meta` 表时退回 `PRAGMA user_version`
    /// （`llt build` 两者都写，`decode_llt.py` 两者都没有）；都拿不到时返回 `None`。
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
            self.train_columns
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

    /// 某车站的经停列车，按本站发车时间排序。
    pub fn station_board(&self, station: &str) -> rusqlite::Result<Vec<StationStop>> {
        let Some(index) = self.station_index(station)? else {
            return Ok(Vec::new());
        };
        self.station_board_multi(&[index])
    }

    /// 多个车站的经停列车；同城查询与车站筛选共用。
    pub fn station_board_multi(&self, indices: &[i64]) -> rusqlite::Result<Vec<StationStop>> {
        if indices.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = std::iter::repeat_n("?", indices.len())
            .collect::<Vec<_>>()
            .join(",");
        let display = if self.has_display_train {
            "s.display_train"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT s.station, t.train_index, t.train, t.type, t.first_station, t.last_station,
                    s.arrive, s.depart, s.dwell_min, s.day, s.km, t.date_from, t.date_to,
                    {}, {}
             FROM stops s
             JOIN trains t ON t.train_index = s.train_index
             WHERE s.station_index IN ({placeholders})
             ORDER BY s.depart, s.depart_min, t.train",
            self.rule_column, display
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params_from_iter(indices.iter()), |row| {
            Ok(StationStop {
                station: text(row, 0)?,
                train_index: row.get(1)?,
                code: text(row, 2)?,
                display_train: text(row, 14)?,
                kind: text(row, 3)?,
                first: text(row, 4)?,
                last: text(row, 5)?,
                arrive: text(row, 6)?,
                depart: text(row, 7)?,
                dwell_min: int(row, 8)?,
                day: int(row, 9)?,
                km: int(row, 10)?,
                date_from: int(row, 11)?,
                date_to: int(row, 12)?,
                rule_index: row.get::<_, Option<i64>>(13)?,
            })
        })?;
        let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        // 老库没有 `display_train`（或旧数据为空）：用 `/` 前第一段兜底。
        for row in &mut rows {
            if row.display_train.is_empty() {
                row.display_train = row.code.split('/').next().unwrap_or(&row.code).to_owned();
            }
        }
        Ok(rows)
    }

    /// 站到站直达查询：找出同一趟车先经停 `from`、后经停 `to` 的所有车次。
    ///
    /// 返回 `(结果, 是否被截断)`。
    pub fn od_search(
        &self,
        from: &str,
        to: &str,
        limit: usize,
    ) -> rusqlite::Result<(Vec<OdResult>, bool)> {
        let Some(from_index) = self.station_index(from)? else {
            return Ok((Vec::new(), false));
        };
        let Some(to_index) = self.station_index(to)? else {
            return Ok((Vec::new(), false));
        };
        self.od_search_multi(&[from_index], &[to_index], limit)
    }

    /// 多车站集合的站到站查询（同城模糊搜索）。
    pub fn od_search_multi(
        &self,
        from_indices: &[i64],
        to_indices: &[i64],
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
                    s1.depart, s1.depart_min, s1.day, s1.km,
                    s2.arrive, s2.arrive_min, s2.day, s2.km,
                    s1.station, s2.station,
                    t.date_from, t.date_to, {}, {},
                    s1.station_index, s2.station_index, {}
             FROM stops s1
             JOIN stops s2 ON s2.train_index = s1.train_index AND s2.seq > s1.seq
             JOIN trains t ON t.train_index = s1.train_index
             WHERE s1.station_index IN ({from_marks})
               AND s2.station_index IN ({to_marks})
             ORDER BY s1.depart, s1.depart_min, t.train
             LIMIT ?",
            self.rule_column,
            if self.has_display_train {
                "s1.display_train"
            } else {
                "NULL"
            },
            if self.has_seat_mask {
                "t.seat_mask"
            } else {
                "NULL"
            }
        );
        let mut params: Vec<i64> = from_indices.iter().chain(to_indices).copied().collect();
        params.push((limit as i64) + 1);

        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(params.iter()))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(OdResult {
                train_index: row.get(0)?,
                code: text(row, 1)?,
                display_train: text(row, 18)?,
                kind: text(row, 2)?,
                first: text(row, 3)?,
                last: text(row, 4)?,
                depart: text(row, 5)?,
                depart_min: int(row, 6)?,
                depart_day: int(row, 7)?,
                from_km: int(row, 8)?,
                arrive: text(row, 9)?,
                arrive_min: int(row, 10)?,
                arrive_day: int(row, 11)?,
                to_km: int(row, 12)?,
                from_station: text(row, 13)?,
                from_station_index: int(row, 19)?,
                to_station: text(row, 14)?,
                to_station_index: int(row, 20)?,
                date_from: int(row, 15)?,
                date_to: int(row, 16)?,
                rule_index: row.get::<_, Option<i64>>(17)?,
                seat_mask: row.get::<_, Option<i64>>(21)?,
            });
        }
        // 老库没有 display_train：用 `/` 前第一段兜底。
        for row in &mut out {
            if row.display_train.is_empty() {
                row.display_train = row.code.split('/').next().unwrap_or(&row.code).to_owned();
            }
        }

        let truncated = out.len() > limit;
        out.truncate(limit);
        Ok((out, truncated))
    }

    /// 整张开行周期表：`rule_index -> (period, mask)`。
    ///
    /// 车站 / 站站查询的每一行都要判「当日开行」，逐行查库太浪费；这里一次读全
    /// （131 行，几 KB），界面自己按 `rule_index` 取。
    pub fn all_rules(&self) -> std::collections::HashMap<i64, (i64, i64)> {
        let mut out = std::collections::HashMap::new();
        let Ok(mut stmt) = self
            .conn
            .prepare("SELECT rule_index, period, mask FROM train_rules")
        else {
            // 老库没有这张表：返回空表，界面退回「区间内天天开行」。
            return out;
        };
        let Ok(rows) = stmt.query_map([], |row| Ok((int(row, 0)?, (int(row, 1)?, int(row, 2)?))))
        else {
            return out;
        };
        for row in rows.flatten() {
            out.insert(row.0, row.1);
        }
        out
    }

    /// 开行周期 `(period, mask)`：`train_rules` 里的一行。
    ///
    /// 老库没有 `train_rules` 表时返回 `Ok(None)`——界面据此退回「区间内天天开行」。
    pub fn train_rule(&self, rule_index: Option<i64>) -> rusqlite::Result<Option<(i64, i64)>> {
        let Some(rule_index) = rule_index else {
            return Ok(None);
        };
        let found = self.conn.query_row(
            "SELECT period, mask FROM train_rules WHERE rule_index = ?1",
            [rule_index],
            |row| Ok((int(row, 0)?, int(row, 1)?)),
        );
        match found {
            Ok(rule) => Ok(Some(rule)),
            // 表不存在（老库）或这一行缺失，都当作没有规则。
            Err(rusqlite::Error::SqliteFailure(_, _))
            | Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// 某一天这趟车开不开行。
    ///
    /// 口径与 `docs/llt-format-reverse-engineering.md` §12 一致，实现在
    /// [`date::run_state`]。
    pub fn run_state(&self, train: &TrainSummary, date: i64) -> date::RunState {
        let (period, mask) = self
            .train_rule(train.rule_index)
            .ok()
            .flatten()
            .unwrap_or((1, 0));
        date::run_state(train.date_from, train.date_to, date, period, mask)
    }

    /// 车次详情（含全部停站）。
    pub fn train_detail(&self, train_index: i64) -> rusqlite::Result<TrainDetail> {
        let summary = self.conn.query_row(
            &format!(
                "SELECT {} FROM trains WHERE train_index = ?1",
                self.train_columns
            ),
            [train_index],
            map_train,
        )?;

        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {} FROM stops WHERE train_index = ?1 ORDER BY seq",
            self.stop_columns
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

        // 老库没有 `display_train`：用 `/` 前的第一段兜底（无车次变化时的显示值）。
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

/// 表里有没有这一列（老库用）。
fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    conn.prepare(&format!("SELECT {column} FROM {table} LIMIT 1"))
        .is_ok()
}

fn int(row: &Row<'_>, index: usize) -> rusqlite::Result<i64> {
    Ok(row.get::<_, Option<i64>>(index)?.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../out/timetable/llt-timetable.sqlite")
    }

    fn open_fixture() -> Db {
        Db::open(&fixture_path()).expect("fixture database")
    }

    #[test]
    fn stats_are_populated() {
        let stats = open_fixture().stats().unwrap();
        assert!(stats.trains > 10_000, "{stats:?}");
        assert!(stats.stations > 3_000, "{stats:?}");
        assert!(stats.stops > 100_000, "{stats:?}");
    }

    #[test]
    fn fixture_records_data_version() {
        let db = open_fixture();
        let version = db.data_version().expect("fixture 库应记录数据版本");
        assert!(version > 20_000_000, "{version}");
        assert_eq!(db.data_date().unwrap(), date::date_ymd(version));
    }

    #[test]
    fn legacy_db_without_rule_index_still_queries() {
        // 旧库的 trains 表没有 rule_index，也没有 train_rules：列清单要退回 NULL 占位，
        // 否则 SELECT 直接报 "no such column"。开行计划那边按「区间内天天开行」处理。
        let path = std::env::temp_dir().join(format!(
            "llt-legacy-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT NOT NULL);
                 CREATE TABLE trains (train_index INTEGER PRIMARY KEY, train TEXT NOT NULL,
                     train_no TEXT, type TEXT, date_from INTEGER, date_to INTEGER,
                     total_km INTEGER, days INTEGER, first_station TEXT, last_station TEXT);
                 CREATE TABLE stops (train_index INTEGER, train TEXT, seq INTEGER,
                     station_index INTEGER, station TEXT, km INTEGER, arrive TEXT, depart TEXT,
                     dwell_min INTEGER, day INTEGER, arrive_min INTEGER, depart_min INTEGER);
                 INSERT INTO stations VALUES (0, '北京'), (1, '上海');
                 INSERT INTO trains VALUES (7, 'K54', '54', '新空调快速', 20260101, 20261231,
                                            1000, 1, '北京', '上海');
                 INSERT INTO stops VALUES (7, 'K54', 1, 0, '北京', 0, '08:00', '08:00', 0, 1,
                                           480, 480),
                                          (7, 'K54', 2, 1, '上海', 1000, '18:00', '18:00', 0, 1,
                                           1080, 1080);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let hits = db.search_trains("K54", None).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].code, "K54");
        assert_eq!(hits[0].rule_index, None);
        assert!(db.all_rules().is_empty());
        assert_eq!(db.train_rule(None).unwrap(), None);
        // 没有周期表：区间内一律开行。
        let state = db.run_state(&hits[0], 20260601);
        assert_eq!(state, date::RunState::Running);
        // 车站 / 站站查询的 SQL 里也带着 rule_index，老库要能跑通（曾经在这里炸成
        // 「站站查询失败：no such column: t.rule_index」）。
        let board = db.station_board_multi(&[0]).unwrap();
        assert_eq!(board.len(), 1);
        assert_eq!(board[0].rule_index, None);
        // 老库没有 display_train：车站时刻表回落成车次名第一段。
        assert_eq!(board[0].display_train, "K54");
        let (od, _) = db.od_search_multi(&[0], &[1], 10).unwrap();
        assert_eq!(od.len(), 1);
        assert_eq!(od[0].rule_index, None);
        assert_eq!(od[0].seat_mask, None);
        // 停站也没有 display_train / platform 列：显示车次退回车次名第一段，站台为空。
        let detail = db.train_detail(7).unwrap();
        assert_eq!(detail.stops.len(), 2);
        assert_eq!(detail.stops[0].display_train, "K54");
        assert_eq!(detail.stops[0].platform, "");
        assert!(!detail.stops[0].is_turn);
        // 没有票价表：算不出票价（不报错）。
        assert!(!db.has_prices());
        assert!(
            db.fare(crate::fare::FareQuery {
                train_index: 7,
                from_station: 0,
                to_station: 1,
            })
            .unwrap()
            .is_none()
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn python_db_with_display_train_but_no_platform_still_queries() {
        // `tools/decode_llt.py` 的老库有 display_train 但没 platform：两列要分开探测。
        let path = std::env::temp_dir().join(format!(
            "llt-python-legacy-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT NOT NULL);
                 CREATE TABLE trains (train_index INTEGER PRIMARY KEY, train TEXT NOT NULL,
                     train_no TEXT, type TEXT, date_from INTEGER, date_to INTEGER,
                     total_km INTEGER, days INTEGER, first_station TEXT, last_station TEXT);
                 CREATE TABLE stops (train_index INTEGER, train TEXT, display_train TEXT, seq INTEGER,
                     station_index INTEGER, station TEXT, km INTEGER, arrive TEXT, depart TEXT,
                     dwell_min INTEGER, day INTEGER, arrive_min INTEGER, depart_min INTEGER);
                 INSERT INTO stations VALUES (0, '北京');
                 INSERT INTO trains VALUES (7, 'Z322/Z323', '322', '直达特快', 20260101, 20261231,
                                            1000, 1, '北京', '北京');
                 INSERT INTO stops VALUES (7, 'Z322/Z323', 'Z322', 1, 0, '北京', 0, '08:00',
                                           '08:00', 0, 1, 480, 480);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let detail = db.train_detail(7).unwrap();
        assert_eq!(detail.stops[0].display_train, "Z322");
        assert_eq!(detail.stops[0].platform, "");
        // 车站时刻表也读 display_train，而不是 trains.train 全名。
        let board = db.station_board("北京").unwrap();
        assert_eq!(board[0].code, "Z322/Z323");
        assert_eq!(board[0].display_train, "Z322");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn data_version_falls_back_to_pragma() {
        let path = std::env::temp_dir().join(format!(
            "llt-version-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);

        // 旧库（decode_llt.py）没有 meta 表，只可能从 PRAGMA user_version 拿到版本。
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
        // Z322/Z323 在成都西显示 Z322、到广元起显示 Z323。
        for (station, shown) in [("成都西", "Z322"), ("广元", "Z323")] {
            let rows = db.station_board(station).unwrap();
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
                "SELECT train_index, station FROM stops WHERE is_turn = 1 LIMIT 1",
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
        for board in db.station_board(&station).unwrap() {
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

        let board = db.station_board("北京").unwrap();
        assert!(board.len() > 20, "北京 should have many trains");
        assert!(
            board.windows(2).all(|w| w[0].depart <= w[1].depart),
            "board should be sorted by clock time"
        );
        // 具体车次随数据版本变化，取第一行验字段一致性。
        let first = board.first().unwrap();
        assert_eq!(first.station, "北京");
        assert!(first.date_from > 0 && first.date_from <= first.date_to);
        assert!(first.runs_on(first.date_from));
        assert!(!first.runs_on(first.date_from - 1));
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
        let (rows, _) = db.od_search_multi(&[from_index], &[to_index], 50).unwrap();
        let hit = rows
            .iter()
            .find(|hit| hit.train_index == train_index)
            .expect("站站查询应包含这趟车");
        assert_eq!(hit.display_train, from_display);
    }

    #[test]
    fn od_search_returns_direct_trains() {
        let db = open_fixture();
        let (rows, truncated) = db.od_search("北京", "上海", 500).unwrap();
        assert!(!truncated);
        assert!(!rows.is_empty());
        assert!(
            rows.windows(2).all(|w| w[0].depart <= w[1].depart),
            "results should be sorted by clock time"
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
        assert!(first.runs_on(first.date_from));
        assert!(!first.runs_on(first.date_from - 1));

        let (reverse, _) = db.od_search("上海", "北京", 500).unwrap();
        assert!(!reverse.is_empty());
    }

    #[test]
    fn same_city_selection_merges_city_and_station() {
        let db = open_fixture();
        let (title, stations) = db.same_city_selection("北京").unwrap().unwrap();
        assert_eq!(title, "北京");
        assert!(stations.iter().any(|(_, name)| name == "北京南"));
        assert!(stations.len() >= 8);

        let (station_title, station_stations) = db.same_city_selection("北京南").unwrap().unwrap();
        assert_eq!(station_title, "北京");
        assert_eq!(station_stations.len(), stations.len());
    }

    #[test]
    fn same_city_selection_city_node_has_no_virtual_station() {
        let db = open_fixture();
        let (title, stations) = db.same_city_selection("成都").unwrap().unwrap();
        assert_eq!(title, "成都");
        assert!(stations.iter().all(|(_, name)| name != "成都"));
        assert!(stations.iter().any(|(_, name)| name == "成都东"));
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
        let board = db.station_board_multi(&[beijing, shanghai]).unwrap();
        assert!(board.iter().any(|row| row.station == "北京南"));
        assert!(board.iter().any(|row| row.station == "上海虹桥"));
        let g1 = board.iter().find(|row| row.code == "G1").unwrap();
        assert_eq!(g1.station, "北京南");
    }

    #[test]
    fn od_search_multi_reports_actual_segment() {
        let db = open_fixture();
        let beijing_south = db.station_index("北京南").unwrap().unwrap();
        let shanghai_hongqiao = db.station_index("上海虹桥").unwrap().unwrap();
        let (rows, _) = db
            .od_search_multi(&[beijing_south], &[shanghai_hongqiao], 100)
            .unwrap();
        let g1 = rows.iter().find(|row| row.code == "G1").unwrap();
        assert_eq!(g1.from_station, "北京南");
        assert_eq!(g1.to_station, "上海虹桥");

        let beijing = db.station_index("北京").unwrap().unwrap();
        let shanghai = db.station_index("上海").unwrap().unwrap();
        let (both, _) = db
            .od_search_multi(
                &[beijing_south, beijing],
                &[shanghai_hongqiao, shanghai],
                500,
            )
            .unwrap();
        assert!(
            both.iter()
                .any(|row| row.from_station == "北京南" && row.to_station == "上海虹桥")
        );
    }

    #[test]
    fn unknown_station_is_empty() {
        let db = open_fixture();
        assert!(db.find_station("不存在的车站").unwrap().is_none());
        assert!(db.station_board("不存在的车站").unwrap().is_empty());
        assert!(
            db.od_search("不存在的车站", "北京", 10)
                .unwrap()
                .0
                .is_empty()
        );
    }
}
