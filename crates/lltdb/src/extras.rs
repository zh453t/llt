//! 附加数据（经由 / 交路 / 餐车）的只读查询。
//!
//! 数据由 `cli/` 的 `llt build` 写入下列表（见 `cli/src/export.rs`）：
//!
//! ```sql
//! lines        (line_code, line_name)
//! line_stations(line_code, seq, station, tele_code, flag, km)
//! route_lines  (line_id, name)                          经由线路名（含跨线合并名）
//! route_nodes  (node_id, name)                          非车站经由点名（线路所等）
//! train_routes (train_index, points BLOB)               经由（按车次压缩的点序列）
//! duties       (duty_id, start_date, end_date, company, formation, chain)
//! duty_segments(duty_id, seq, label, code)
//! duty_trains  (train_index, duty_id, seq)      交路段 -> 车次（构建时解析）
//! dining_cars  (train_index, start_date, end_date, coach)
//! city_nodes      (node_id, city)
//! same_city_groups(group_id, group_name, head_station_index, is_city_node)
//! same_city_members(group_id, station_index, station, seq)
//! tele_aliases (station, tele_code)
//! ```
//!
//! `train_routes.points` 的点按站序连续排列，每点三个 LEB128 数：`km` 增量
//! （zigzag，首点从 0 起）、站点码（车站 `station_index << 1`，非车站
//! `node_id << 1 | 1`）、线路 `line_id`；`seq` 由读取顺序生成。
//!
//! 这些表由 `llt build` 一次写全；查询按完整 schema 直接读取，不再做缺表回退。

use std::collections::HashMap;

use llt_i18n::data::{DiningCoach, DiningKind, dining_coach};
use llt_i18n::{Key, Locale, text as i18n_text};
use rusqlite::OptionalExtension;

use crate::{Db, int, text};

/// 经由上的一个点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViaPoint {
    /// 站序（1 起）。
    pub seq: i64,
    /// 站名。
    pub station: String,
    /// 所在线路名；跨线时用 `/` 合并（如 `京哈线/皇姑屯线`）。
    pub line: String,
    /// 从始发站算起的累计里程。
    pub km: i64,
    /// 站名是否在 `stations` 表里，也就是能否用 `query station` 查到。
    /// `false` 的多半是线路所 / 信号所（名字常以「所」结尾）或未收录的货运站。
    pub is_station: bool,
    /// 对应 `stations.station_index`；`is_station` 为 `false` 时是 `None`。
    pub station_index: Option<i64>,
}

/// 同城组里的一个节点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SameCityStation {
    /// 车站下标；城市名节点的 head 为 `None`。
    pub station_index: Option<i64>,
    /// 站名。
    pub station: String,
    /// 是否是组的 gid 本身（App 查询时会被插到首位）。
    pub is_group_head: bool,
}

/// 同城选择里的一个站点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StationChoice {
    /// 车站下标（`stations.station_index`）。
    pub index: i64,
    /// 站名。
    pub name: String,
}

/// 同城选择结果：标题（城市 / 组名）与候选车站（去重后按组内顺序）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StationSelection {
    /// 标题（组名 / 站名）。
    pub title: String,
    /// 候选车站。
    pub stations: Vec<StationChoice>,
}

impl StationSelection {
    /// 单站选择（非模糊查询，或没有同城组时的退化结果）。
    pub fn single(index: i64, name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            title: name.clone(),
            stations: vec![StationChoice { index, name }],
        }
    }
}

/// 一个同城组（`sn.dat` S2）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SameCityGroup {
    /// `sn.dat` 里的组 id（车站下标或城市名虚拟 id）。
    pub group_id: i64,
    /// 组名：车站名，或城市名（`is_city_node` 为真时）。
    pub group_name: String,
    /// gid 是城市名虚拟节点（`>= 10000`）。
    pub is_city_node: bool,
    /// 组成员，head 排第一，其余保持数据里的顺序。
    pub members: Vec<SameCityStation>,
}

/// 交路（车底周转交路）里的一段车次。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DutySegment {
    /// 段的序号（1 起，与 `duty_segments.seq` 一致）。
    pub seq: i64,
    /// 原始写法，如 `G1806/7`。
    pub label: String,
    /// 段首车次号，用于匹配。
    pub code: String,
    /// 是否为当前查询的车次。
    pub current: bool,
}

/// 一条交路记录：同一组车次在某个日期区间内由同一个车底担当。
#[derive(Clone, Debug)]
pub struct Duty {
    /// 交路 id（`duties.duty_id`）。
    pub id: i64,
    /// 交路有效期首日（`YYYYMMDD`）。
    pub start_date: i64,
    /// 交路有效期末日（`YYYYMMDD`）。
    pub end_date: i64,
    /// 担当企业（如 `上局上海段`）。
    pub company: String,
    /// 编组 / 车型（如 `CR400BF-S型重联`）。
    pub formation: String,
    /// 原始交路串（如 `G1806/7#G82/79#G32#G1`）。
    pub chain: String,
    /// 拆好的各段，`current` 标出本车次在哪一段。
    pub segments: Vec<DutySegment>,
}

impl Duty {
    /// 该交路在 `date`（YYYYMMDD）是否有效。
    pub fn runs_on(&self, date: i64) -> bool {
        self.start_date <= date && date <= self.end_date
    }
}

/// 餐车记录。
#[derive(Clone, Debug)]
pub struct DiningCar {
    /// 有效期首日（`YYYYMMDD`）。
    pub start_date: i64,
    /// 有效期末日（`YYYYMMDD`）。
    pub end_date: i64,
    /// 餐车车厢位（如 `10`、`餐车`）。
    pub coach: String,
}

impl DiningCar {
    /// 该餐车记录在 `date`（YYYYMMDD）是否有效。
    pub fn runs_on(&self, date: i64) -> bool {
        self.start_date <= date && date <= self.end_date
    }

    /// 把 `coach` 解析成结构化餐车信息；未知写法返回 `None`（调用方回退原文）。
    pub fn parsed(&self) -> Option<DiningCoach> {
        parse_dining_coach(&self.coach)
    }

    /// 按语言显示这一条餐车记录；中文保留原文，英 / 日结构化输出，未知写法回退原文。
    pub fn display(&self, locale: Locale) -> String {
        if locale == Locale::ZhCn {
            return self.coach.trim().to_owned();
        }
        match self.parsed() {
            Some(parsed) => dining_coach(locale, &parsed),
            None => self.coach.trim().to_owned(),
        }
    }
}

/// 把 `dining_cars.coach` 的写法解析成 [`DiningCoach`]。
///
/// 文法覆盖实测 53 种写法：`无餐车` / `车号[(备选车号)]车` + 可选状态
/// `[餐]` / `有餐座` / `有餐座(餐座已售票)` / `无餐座`。数字保留前导零（如 `04`），
/// 解析失败返回 `None`，由显示层回退原始字符串。纯逻辑，不查库。
pub fn parse_dining_coach(raw: &str) -> Option<DiningCoach> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw == "无餐车" {
        return Some(DiningCoach {
            coach: String::new(),
            alt: None,
            kind: DiningKind::NoDiningCar,
        });
    }
    let (rest, kind) = if let Some(rest) = raw.strip_suffix("[餐]") {
        (rest, DiningKind::DiningCar)
    } else if let Some(rest) = raw.strip_suffix("(餐座已售票)") {
        (rest.strip_suffix("有餐座")?, DiningKind::DiningSeatsSoldOut)
    } else if let Some(rest) = raw.strip_suffix("有餐座") {
        (rest, DiningKind::DiningSeats)
    } else if let Some(rest) = raw.strip_suffix("无餐座") {
        (rest, DiningKind::NoDiningSeats)
    } else {
        let rest = raw.strip_suffix('车')?;
        (rest, DiningKind::CoachOnly)
    };
    let rest = rest.strip_suffix('车').unwrap_or(rest);
    let (coach, alt) = parse_coach_number(rest)?;
    Some(DiningCoach { coach, alt, kind })
}

fn parse_coach_number(text: &str) -> Option<(String, Option<String>)> {
    let bytes = text.as_bytes();
    let mut cursor = 0;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        cursor += 1;
    }
    if cursor == 0 || cursor > 2 {
        return None;
    }
    let coach = text[..cursor].to_owned();
    let mut alt = None;
    if cursor < bytes.len() {
        if bytes[cursor] != b'(' {
            return None;
        }
        cursor += 1;
        let start = cursor;
        while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            cursor += 1;
        }
        if cursor == start || cursor - start > 2 || bytes.get(cursor) != Some(&b')') {
            return None;
        }
        alt = Some(text[start..cursor].to_owned());
        cursor += 1;
    }
    (cursor == bytes.len()).then_some((coach, alt))
}

/// 解码经由用的名称表；第一次 `via_points` 时装载，之后跟着 [`Db`] 复用。
pub(crate) struct RouteNames {
    stations: HashMap<i64, String>,
    lines: Vec<String>,
    nodes: Vec<String>,
}

impl RouteNames {
    fn load(conn: &rusqlite::Connection) -> rusqlite::Result<Self> {
        let mut stations = HashMap::new();
        let mut stmt = conn.prepare("SELECT station_index, station FROM stations")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            stations.insert(int(row, 0)?, text(row, 1)?);
        }
        let mut lines = Vec::new();
        let mut stmt = conn.prepare("SELECT name FROM route_lines ORDER BY line_id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            lines.push(text(row, 0)?);
        }
        let mut nodes = Vec::new();
        let mut stmt = conn.prepare("SELECT name FROM route_nodes ORDER BY node_id")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            nodes.push(text(row, 0)?);
        }
        Ok(Self {
            stations,
            lines,
            nodes,
        })
    }
}

impl Db {
    /// 某趟车的经由（按站序）。
    pub fn via_points(&self, train_index: i64) -> rusqlite::Result<Vec<ViaPoint>> {
        let blob: Option<Vec<u8>> = self
            .conn
            .prepare_cached("SELECT points FROM train_routes WHERE train_index = ?1")?
            .query_row([train_index], |row| row.get(0))
            .optional()?;
        let Some(blob) = blob else {
            return Ok(Vec::new());
        };
        let names = self.route_names()?;
        let mut points = Vec::new();
        let mut cursor = 0usize;
        let mut km = 0i64;
        while cursor < blob.len() {
            let delta = unzigzag(
                read_varint(&blob, &mut cursor)
                    .ok_or_else(|| corrupt(Key::LibCorruptViaKmTruncated, Locale::ZhCn))?,
            );
            km = km
                .checked_add(delta)
                .ok_or_else(|| corrupt(Key::LibCorruptViaKmOverflow, Locale::ZhCn))?;
            let code = read_varint(&blob, &mut cursor)
                .ok_or_else(|| corrupt(Key::LibCorruptViaStationCodeTruncated, Locale::ZhCn))?;
            let is_station = code & 1 == 0;
            let raw = code >> 1;
            let (station, station_index) = if is_station {
                let index = i64::try_from(raw)
                    .map_err(|_| corrupt(Key::LibCorruptViaStationIndexOverflow, Locale::ZhCn))?;
                let name = names
                    .stations
                    .get(&index)
                    .cloned()
                    .ok_or_else(|| corrupt(Key::LibCorruptViaStationMissing, Locale::ZhCn))?;
                (name, Some(index))
            } else {
                let name = usize::try_from(raw)
                    .ok()
                    .and_then(|id| id.checked_sub(1))
                    .and_then(|id| names.nodes.get(id))
                    .cloned()
                    .ok_or_else(|| corrupt(Key::LibCorruptViaNodeMissing, Locale::ZhCn))?;
                (name, None)
            };
            let line_raw = read_varint(&blob, &mut cursor)
                .ok_or_else(|| corrupt(Key::LibCorruptViaLineCodeTruncated, Locale::ZhCn))?;
            let line = usize::try_from(line_raw)
                .ok()
                .and_then(|id| id.checked_sub(1))
                .and_then(|id| names.lines.get(id))
                .cloned()
                .ok_or_else(|| corrupt(Key::LibCorruptViaLineMissing, Locale::ZhCn))?;
            points.push(ViaPoint {
                seq: points.len() as i64 + 1,
                station,
                line,
                km,
                is_station,
                station_index,
            });
        }
        Ok(points)
    }

    fn route_names(&self) -> rusqlite::Result<&RouteNames> {
        if self.route_names.get().is_none() {
            let names = RouteNames::load(&self.conn)?;
            let _ = self.route_names.set(names);
        }
        Ok(self.route_names.get().expect("刚写入的经由名称表"))
    }

    /// 某趟车所属的交路。同一车次可能有多个日期区间，按起始日排序。
    ///
    /// 段与车次的对应关系在 `llt build` 时已经解析好（`duty_trains` 表），
    /// 因此 `Z158/5` 与 `Z155/Z158` 这类不同写法也能命中同一条交路。
    pub fn duties_for(&self, train_index: i64) -> rusqlite::Result<Vec<Duty>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT d.duty_id, d.start_date, d.end_date, d.company, d.formation, d.chain
             FROM duties d
             WHERE d.duty_id IN (SELECT duty_id FROM duty_trains WHERE train_index = ?1)
             ORDER BY d.start_date, d.duty_id",
        )?;
        let duties = stmt
            .query_map([train_index], |row| {
                Ok(Duty {
                    id: int(row, 0)?,
                    start_date: int(row, 1)?,
                    end_date: int(row, 2)?,
                    company: text(row, 3)?,
                    formation: text(row, 4)?,
                    chain: text(row, 5)?,
                    segments: Vec::new(),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if duties.is_empty() {
            return Ok(Vec::new());
        }

        // 本车次在交路里的位置：duty_id -> 段号集合。
        let mut current: std::collections::HashMap<i64, Vec<i64>> =
            std::collections::HashMap::new();
        let mut stmt = self
            .conn
            .prepare_cached("SELECT duty_id, seq FROM duty_trains WHERE train_index = ?1")?;
        for row in stmt.query_map([train_index], |row| Ok((int(row, 0)?, int(row, 1)?)))? {
            let (duty_id, seq) = row?;
            current.entry(duty_id).or_default().push(seq);
        }

        let mut segments = self.conn.prepare_cached(
            "SELECT seq, label, code FROM duty_segments WHERE duty_id = ?1 ORDER BY seq",
        )?;
        let mut out = Vec::with_capacity(duties.len());
        for mut duty in duties {
            let positions = current.get(&duty.id).cloned().unwrap_or_default();
            duty.segments = segments
                .query_map([duty.id], |row| {
                    let seq: i64 = int(row, 0)?;
                    Ok(DutySegment {
                        seq,
                        label: text(row, 1)?,
                        code: text(row, 2)?,
                        current: positions.contains(&seq),
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            out.push(duty);
        }
        Ok(out)
    }

    /// 某站所属的同城组（「模糊站名」）。
    ///
    /// 数据里有互为镜像的组（如天津的 `192(滨海)` 与 `2310(天津)`，成员仅差自身），
    /// 因此一个车站可能返回多个组；把它们的 `members` 取并集才是完整同城列表。
    pub fn same_city(&self, station_index: i64) -> rusqlite::Result<Vec<SameCityGroup>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT group_id FROM same_city_groups WHERE group_id = ?1
             UNION
             SELECT group_id FROM same_city_members WHERE station_index = ?1",
        )?;
        let ids = stmt
            .query_map([station_index], |row| int(row, 0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.load_groups(&ids)
    }

    /// 按城市名节点查同城组（`s.i` 里没有「成都」，但城市名节点有）。
    pub fn city_groups(&self, city: &str) -> rusqlite::Result<Vec<SameCityGroup>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT group_id FROM same_city_groups
             WHERE is_city_node = 1 AND group_name = ?1 ORDER BY group_id",
        )?;
        let ids = stmt
            .query_map([city], |row| int(row, 0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.load_groups(&ids)
    }

    /// 同名同城组（组名就是城市名或车站名）。
    ///
    /// `is_city_node = 1` 的城市名组（如成都）优先，其次才是以车站为头的组（如北京）。
    fn same_city_named(&self, name: &str) -> rusqlite::Result<Vec<SameCityGroup>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT group_id FROM same_city_groups
             WHERE group_name = ?1
             ORDER BY is_city_node DESC, group_id",
        )?;
        let ids = stmt
            .query_map([name], |row| int(row, 0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        self.load_groups(&ids)
    }

    /// 把一个站名/城市名解析成「同城车站集合」。
    ///
    /// 先按组名精确匹配，再按车站精确匹配并并入其所有同城组（镜像组取并集）；
    /// 没有同城数据时退化为该车站自身；站名也不存在时返回 `None`。
    pub fn same_city_selection(&self, query: &str) -> rusqlite::Result<Option<StationSelection>> {
        let mut groups = self.same_city_named(query)?;
        if let Some(index) = self.station_index(query)? {
            groups.extend(self.same_city(index)?);
        }
        if groups.is_empty() {
            let Some(index) = self.station_index(query)? else {
                return Ok(None);
            };
            return Ok(Some(StationSelection::single(index, query)));
        }

        // 镜像组里取成员最多的那个作为标题（天津 vs 滨海），顺序也以它为准。
        let title_group = groups
            .iter()
            .max_by_key(|group| group.members.len())
            .expect("groups is not empty");
        let title = title_group.group_name.clone();
        let title_id = title_group.group_id;

        let mut seen = std::collections::HashSet::new();
        let mut stations = Vec::new();
        for group in groups
            .iter()
            .filter(|group| group.group_id == title_id)
            .chain(groups.iter().filter(|group| group.group_id != title_id))
        {
            for member in &group.members {
                let Some(index) = member.station_index else {
                    continue;
                };
                if seen.insert(index) {
                    stations.push(StationChoice {
                        index,
                        name: member.station.clone(),
                    });
                }
            }
        }
        if stations.is_empty() {
            return Ok(None);
        }
        Ok(Some(StationSelection { title, stations }))
    }

    /// 同城组名的候选（输入「北」时给出「北京」等）。
    pub fn city_suggestions(&self, query: &str, limit: usize) -> rusqlite::Result<Vec<String>> {
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let contains = format!("%{query}%");
        let prefix = format!("{query}%");
        let mut stmt = self.conn.prepare_cached(
            "SELECT group_name FROM same_city_groups
             WHERE group_name LIKE ?1
             GROUP BY group_name
             ORDER BY (group_name = ?2) DESC,
                      (group_name LIKE ?3) DESC,
                      length(group_name), group_name
             LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![contains, query, prefix, limit as i64],
            |row| row.get::<_, String>(0),
        )?;
        rows.collect()
    }

    /// 站名 -> 电报码：优先 `line_stations`（线路表覆盖全），缺失时用 `tele_aliases`。
    pub fn tele_code(&self, station: &str) -> rusqlite::Result<Option<String>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT tele_code FROM line_stations
             WHERE station = ?1 AND tele_code IS NOT NULL AND tele_code <> ''
             ORDER BY tele_code LIMIT 1",
        )?;
        let mut rows = stmt.query([station])?;
        if let Some(row) = rows.next()? {
            return Ok(Some(text(row, 0)?));
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT tele_code FROM tele_aliases WHERE station = ?1 ORDER BY tele_code",
        )?;
        let mut rows = stmt.query([station])?;
        Ok(match rows.next()? {
            Some(row) => Some(text(row, 0)?),
            None => None,
        })
    }

    /// 全部站名的电报码：`line_stations` 为主，`tele_aliases` 补齐。
    pub fn station_tele_codes(&self) -> rusqlite::Result<HashMap<String, String>> {
        let mut codes = HashMap::new();
        let mut stmt = self.conn.prepare_cached(
            "SELECT station, tele_code FROM line_stations
             WHERE tele_code IS NOT NULL AND tele_code <> ''
             ORDER BY station, tele_code",
        )?;
        let rows = stmt.query_map([], |row| Ok((text(row, 0)?, text(row, 1)?)))?;
        for row in rows {
            let (station, code) = row?;
            codes.entry(station).or_insert(code);
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT station, tele_code FROM tele_aliases ORDER BY station, tele_code",
        )?;
        let rows = stmt.query_map([], |row| Ok((text(row, 0)?, text(row, 1)?)))?;
        for row in rows {
            let (station, code) = row?;
            codes.entry(station).or_insert(code);
        }
        Ok(codes)
    }

    /// 按 group_id 装载完整组（head 插到首位）。
    fn load_groups(&self, ids: &[i64]) -> rusqlite::Result<Vec<SameCityGroup>> {
        let mut group_stmt = self.conn.prepare_cached(
            "SELECT group_name, head_station_index, is_city_node
             FROM same_city_groups WHERE group_id = ?1",
        )?;
        let mut member_stmt = self.conn.prepare_cached(
            "SELECT station_index, station FROM same_city_members
             WHERE group_id = ?1 ORDER BY seq",
        )?;

        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            let mut rows = group_stmt.query([id])?;
            let Some(row) = rows.next()? else {
                continue;
            };
            let group_name = text(row, 0)?;
            let head_index: Option<i64> = row.get(1)?;
            let is_city_node = int(row, 2)? != 0;
            drop(rows);

            let mut members = vec![SameCityStation {
                station_index: head_index,
                station: group_name.clone(),
                is_group_head: true,
            }];
            for row in member_stmt.query_map([id], |row| {
                Ok(SameCityStation {
                    station_index: Some(int(row, 0)?),
                    station: text(row, 1)?,
                    is_group_head: false,
                })
            })? {
                let member = row?;
                if member.station_index != head_index {
                    members.push(member);
                }
            }
            out.push(SameCityGroup {
                group_id: id,
                group_name,
                is_city_node,
                members,
            });
        }
        Ok(out)
    }

    /// 某趟车的餐车信息。
    pub fn dining_cars(&self, train_index: i64) -> rusqlite::Result<Vec<DiningCar>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT start_date, end_date, coach FROM dining_cars
             WHERE train_index = ?1 ORDER BY start_date",
        )?;
        let cars = stmt
            .query_map([train_index], |row| {
                Ok(DiningCar {
                    start_date: int(row, 0)?,
                    end_date: int(row, 1)?,
                    coach: text(row, 2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(cars)
    }
}

/// 解码无符号 LEB128（与 `lltdata::export` 的写入端成对）。
fn read_varint(blob: &[u8], cursor: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *blob.get(*cursor)?;
        *cursor += 1;
        value |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

/// 有符号 zigzag 解码。
fn unzigzag(value: u64) -> i64 {
    ((value >> 1) as i64) ^ (-((value & 1) as i64))
}

/// 经由 BLOB 损坏时的错误（不静默丢点）。
///
/// `via_points` 返回 `rusqlite::Result`，没有界面语言参数，因此这里把 `Lib*` 模板
/// 按规范中文写入底层诊断；界面若要按语言展示，可用相同的 `Key` 调 [`llt_i18n::text`]。
fn corrupt(key: Key, locale: Locale) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Blob,
        Box::new(std::io::Error::other(i18n_text(key, locale).to_owned())),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Option<Db> {
        let path = crate::test_db_path();
        path.is_file().then(|| Db::open(&path).unwrap())
    }

    #[test]
    fn via_points_are_ordered() {
        let Some(db) = fixture() else {
            return;
        };
        let Some(train) = db
            .search_trains("G1", None)
            .unwrap()
            .into_iter()
            .find(|train| train.code == "G1")
        else {
            return;
        };
        let points = db.via_points(train.index).unwrap();
        if points.is_empty() {
            return; // 这趟车没有经由数据
        }
        assert!(points.len() > 10);
        assert_eq!(points[0].seq, 1);
        assert!(points.windows(2).all(|pair| pair[0].seq < pair[1].seq));
        assert!(points.windows(2).all(|pair| pair[0].km <= pair[1].km));
        assert_eq!(points.last().unwrap().station, "上海虹桥");
    }

    /// 站名 -> `station_index`（用 `query station` 同款的站名精确匹配）。
    fn index_of(db: &Db, station: &str) -> Option<i64> {
        db.station_index(station).unwrap()
    }

    fn train_index(db: &Db, code: &str) -> Option<i64> {
        db.search_trains(code, None)
            .unwrap()
            .into_iter()
            .find(|train| train.code == code)
            .map(|train| train.index)
    }

    #[test]
    fn duties_resolve_segments() {
        let Some(db) = fixture() else {
            return;
        };
        let (Some(g1), Some(variant)) = (train_index(&db, "G1"), train_index(&db, "G1956/7"))
        else {
            return;
        };
        let duties = db.duties_for(g1).unwrap();
        if duties.is_empty() {
            return; // 这趟车没有交路数据
        }
        let duty = &duties[0];
        assert!(!duty.company.is_empty());
        assert!(duty.segments.iter().any(|segment| segment.current));
        assert_eq!(duty.segments.first().unwrap().seq, 1);

        // 同一条交路里的另一段（G1956/7）也能查到它。
        let sibling = db.duties_for(variant).unwrap();
        assert!(sibling.iter().any(|duty| duty.id == duties[0].id));
    }

    #[test]
    fn duties_match_direction_variants() {
        let Some(db) = fixture() else {
            return;
        };
        // t.i 写作 Z155/Z158，交路串写作 Z158/5。
        let Some(index) = train_index(&db, "Z155/Z158") else {
            return;
        };
        let duties = db.duties_for(index).unwrap();
        if duties.is_empty() {
            return;
        }
        let duty = &duties[0];
        assert!(
            duty.segments
                .iter()
                .any(|segment| segment.label == "Z158/5"),
            "{:?}",
            duty.segments
        );
        assert!(duty.segments.iter().any(|segment| segment.current));
    }

    #[test]
    fn same_city_groups_include_head_first() {
        let Some(db) = fixture() else {
            return;
        };
        let Some(index) = index_of(&db, "北京") else {
            return;
        };
        let groups = db.same_city(index).unwrap();
        if groups.is_empty() {
            return; // 没有同城组
        }
        let group = &groups[0];
        assert_eq!(group.group_name, "北京");
        assert!(!group.is_city_node);
        assert!(group.members[0].is_group_head);
        assert_eq!(group.members.len(), 11);
        assert_eq!(group.members[0].station, "北京");
        let names: Vec<&str> = group.members.iter().map(|m| m.station.as_str()).collect();
        assert!(
            names.contains(&"北京南") && names.contains(&"亦庄"),
            "{names:?}"
        );
    }

    #[test]
    fn same_city_merges_mirror_groups() {
        let Some(db) = fixture() else {
            return;
        };
        let Some(index) = index_of(&db, "天津") else {
            return;
        };
        let groups = db.same_city(index).unwrap();
        if groups.is_empty() {
            return;
        }
        // 天津 同时在镜像组 192(滨海) 与自己所在的组里，并集是 12 个不同车站。
        let mut names: Vec<String> = groups
            .iter()
            .flat_map(|group| group.members.iter().map(|m| m.station.clone()))
            .collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 12, "{names:?}");
    }

    #[test]
    fn city_node_lists_its_stations() {
        let Some(db) = fixture() else {
            return;
        };
        // s.i 里没有「成都」，但 sn.dat 有城市名节点。
        let groups = db.city_groups("成都").unwrap();
        if groups.is_empty() {
            return;
        }
        let group = &groups[0];
        assert!(group.is_city_node);
        assert_eq!(group.members[0].station, "成都");
        assert_eq!(group.members[0].station_index, None);
        assert_eq!(group.members.len(), 5); // head + 成都东/南/西/犀浦
    }

    #[test]
    fn tele_codes_come_from_line_stations() {
        let Some(db) = fixture() else {
            return;
        };
        assert_eq!(db.tele_code("北京").unwrap().as_deref(), Some("BJP"));
        let codes = db.station_tele_codes().unwrap();
        assert_eq!(codes.get("北京南").map(String::as_str), Some("VNP"));
        assert!(db.tele_code("一步滩").unwrap().is_some());
    }

    #[test]
    fn dining_parser_covers_all_observed_coach_forms() {
        let samples = [
            "5车有餐座",
            "5车无餐座",
            "无餐车",
            "4车无餐座",
            "5车",
            "5(13)车无餐座",
            "6车无餐座",
            "9车有餐座",
            "4车有餐座(餐座已售票)",
            "05(13)车",
            "05车",
            "04车",
            "08车",
            "5(13)车",
            "9车无餐座",
            "09车",
            "4(13)车无餐座",
            "04(13)车",
            "8车无餐座",
            "8车有餐座",
            "5(13)车有餐座",
            "04(12)车",
            "08车有餐座",
            "09车有餐座",
            "8(9)车有餐座",
            "6(14)车无餐座",
            "10车[餐]",
            "6车[餐]",
            "7车[餐]",
            "12车[餐]",
            "9车[餐]",
            "5车[餐]",
            "14车[餐]",
            "07车有餐座",
            "13车[餐]",
            "11车[餐]",
            "8车[餐]",
            "4(12)车有餐座",
            "4(12)车有餐座(餐座已售票)",
            "4车有餐座",
            "3车[餐]",
            "16车[餐]",
            "15车[餐]",
            "12车有餐座",
            "06车有餐座",
            "04车有餐座",
            "05车有餐座",
            "10车有餐座",
            "03车有餐座",
            "11车有餐座",
            "13车有餐座",
            "15车有餐座",
            "4车[餐]",
        ];
        for raw in samples {
            let parsed = parse_dining_coach(raw).unwrap_or_else(|| panic!("应能解析：{raw}"));
            let car = DiningCar {
                start_date: 0,
                end_date: 0,
                coach: raw.to_owned(),
            };
            assert_eq!(car.parsed(), Some(parsed.clone()));
            assert_eq!(car.display(Locale::ZhCn), raw, "中文保留原文");
            assert!(!car.display(Locale::En).is_empty());
            assert!(!car.display(Locale::Ja).is_empty());
        }
        // 未知写法与坏格式回退原文。
        assert!(parse_dining_coach("未知").is_none());
        assert!(parse_dining_coach("5车无餐座(餐座已售票)").is_none());
        assert!(parse_dining_coach("").is_none());
        let unknown = DiningCar {
            start_date: 0,
            end_date: 0,
            coach: "新写法".to_owned(),
        };
        assert_eq!(unknown.display(Locale::En), "新写法");
        let car = DiningCar {
            start_date: 0,
            end_date: 0,
            coach: "05(13)车无餐座".to_owned(),
        };
        assert_eq!(car.display(Locale::En), "Car 5 (or 13) · no dining seats");
        assert_eq!(
            car.display(Locale::Ja),
            "5号車（または13号車）・食堂座席なし"
        );
    }

    #[test]
    fn unknown_train_gives_empty_results() {
        let Some(db) = fixture() else {
            return;
        };
        assert!(db.via_points(-1).unwrap().is_empty());
        assert!(db.duties_for(-1).unwrap().is_empty());
        assert!(db.dining_cars(-1).unwrap().is_empty());
    }
}
