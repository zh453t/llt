//! 票价：普通票价表公式 + `p*` / `pk*` / `rwp` / `dwp` 特殊站对。
//!
//! 算法与 `engine.PriceQuery`、`tools/decode_price.py` 一致：
//!
//! - 先查 `pk*`：站对 + 车型命中就用表里的四组价（硬座 / 软座 / 硬卧 / 软卧）；
//! - 否则按里程在普通票价表里选一档，按车型 id 分「新空调 / 非空调」与
//!   「普快 / 快速 / 其他」算硬座、软座、硬卧上中下、软卧上下；
//! - `p*` / `rwp` / `dwp` 是「两价」表（动车组 / 卧铺），只作为附加信息返回。
//!
//! 表内金额单位是「角」，显示时用 [`yuan`]。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};

use crate::Db;

/// 一趟车某两个站之间的票价查询。
#[derive(Clone, Copy, Debug)]
pub struct FareQuery {
    /// 车次下标（`trains.train_index`），票价按车次车型 + 里程算。
    pub train_index: i64,
    /// 出发站的 `station_index`（`s.i` 下标）。
    pub from_station: i64,
    /// 到达站的 `station_index`。
    pub to_station: i64,
}

/// 票价来源：普通票价表第几档，或命中的 `pk*` 分片。
#[derive(Clone, Debug, PartialEq)]
pub enum FareSource {
    /// 普通票价表里的第 `row` 档（`km_from`–`km_to`）。
    Normal {
        /// 档次下标（0 起）。
        row: usize,
        /// 该档里程下限。
        km_from: i64,
        /// 该档里程上限。
        km_to: i64,
    },
    /// 命中的特殊站对分片名（如 `pk3`）。
    Pk {
        /// 分片名。
        file: String,
    },
}

/// 一段区间的票价（单位「角」）。
#[derive(Clone, Debug)]
pub struct Fare {
    /// 价从哪来（普通票价表还是 `pk*`）。
    pub source: FareSource,
    /// 硬座价；没有该席别时 `None`。
    pub hard: Option<i64>,
    /// 软座价。
    pub soft: Option<i64>,
    /// 硬卧：普通票价表是「上/中/下」，`pk*` 是「下/中/上」。
    pub hard_sleepers: Vec<i64>,
    /// 软卧：普通票价表是「上/下」，`pk*` 是「下/上」。
    pub soft_sleepers: Vec<i64>,
    /// 区间 `p*` / `rwp` / `dwp` 的命中（动车组 / 卧铺两价）。
    pub pairs: Vec<PairFare>,
}

/// 一条「两价」记录：默认两价 + 按车型的覆盖值。
#[derive(Clone, Debug)]
pub struct PairFare {
    /// 分片名（`p0`–`p4` / `rwp` / `dwp`）。
    pub file: String,
    /// 默认两价之一（`p*` 是动车组价）。
    pub price_a: i64,
    /// 默认两价之二。
    pub price_b: i64,
    /// `(车型, v2, v1)`：与 `tools/decode_price.py --pair` 的打印顺序一致。
    pub overrides: Vec<(i64, i64, i64)>,
}

/// 站对在各票价表里的原始记录（`llt query pair`）。
#[derive(Clone, Debug, Default)]
#[allow(clippy::struct_field_names)]
pub struct PricePair {
    /// `p0`–`p4` / `rwp` / `dwp`。
    pub pairs: Vec<PairFare>,
    /// `pk0`–`pk9`：每个文件一组车型价。
    pub pk: Vec<PkGroup>,
}

/// `pk*` 里一个分片的车型价。
#[derive(Clone, Debug)]
pub struct PkGroup {
    /// 分片名（`pk0`–`pk9`）。
    pub file: String,
    /// 该分片里各车型的一组价。
    pub items: Vec<PkPrice>,
}

/// 某车型在 `pk*` 里的一组价格。
#[derive(Clone, Debug)]
pub struct PkPrice {
    /// 车型 id（`t.i` 头里的第 1 字节）。
    pub type_id: i64,
    /// 位掩码：1=硬座 2=软座 4=硬卧 8=软卧。
    pub flag: i64,
    /// 价格（单位「角」，顺序与 `flag` 一致）。
    pub values: Vec<i64>,
}

/// 角 → 元（`PriceQuery.OooO0Oo`）：偶数即整元，奇数补 `.5`。
pub fn yuan(tenths: i64) -> String {
    let whole = tenths / 10;
    if tenths % 2 == 0 {
        whole.to_string()
    } else {
        format!("{whole}.5")
    }
}

impl Db {
    /// 库里有没有票价表（`llt build` 的 schema ≥ 6 才有）。
    pub fn has_prices(&self) -> bool {
        self.has_prices
    }

    /// 算该车次这两个站之间的票价。
    ///
    /// 返回 `None` 表示算不出来：没有票价表、库里缺车型 id（老库），
    /// 或者这两站不在这趟车的停站里。
    pub fn fare(&self, query: FareQuery) -> rusqlite::Result<Option<Fare>> {
        if !self.has_prices {
            return Ok(None);
        }
        let type_id = self
            .conn
            .query_row(
                "SELECT type_id FROM trains WHERE train_index = ?1",
                [query.train_index],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?
            .flatten();
        let Some(type_id) = type_id else {
            return Ok(None);
        };

        let (Some(from_km), Some(to_km)) = (
            self.station_km(query.train_index, query.from_station)?,
            self.station_km(query.train_index, query.to_station)?,
        ) else {
            return Ok(None);
        };
        let km = (to_km - from_km).abs();

        let mut pairs: BTreeMap<String, PairBuilder> = BTreeMap::new();
        let mut pk: BTreeMap<String, BTreeMap<i64, PkHit>> = BTreeMap::new();
        let items = self.pair_rows(query.from_station, query.to_station)?;

        for item in &items {
            if item.file.starts_with("pk") {
                if item.type_id != Some(type_id) {
                    continue;
                }
                // ORDER BY 已按 item / seq 升序，直接追加就是取值顺序。
                let hit = pk
                    .entry(item.file.clone())
                    .or_default()
                    .entry(item.item)
                    .or_insert_with(|| PkHit {
                        type_id: item.type_id.unwrap_or_default(),
                        flag: item.flag.unwrap_or(0),
                        values: Vec::new(),
                    });
                hit.values.push(item.value);
            } else {
                let pair = pairs.entry(item.file.clone()).or_default();
                if item.kind == "default" {
                    if item.seq == 0 {
                        pair.price_a = Some(item.value);
                    } else {
                        pair.price_b = Some(item.value);
                    }
                } else {
                    let slot = pair
                        .overrides
                        .entry(item.item)
                        .or_insert((item.type_id.unwrap_or_default(), [None, None]));
                    slot.1[usize::from(item.seq == 1)] = Some(item.value);
                }
            }
        }

        // 展示顺序：p0–p4 → rwp → dwp（与脚本一致）。
        let pairs = pair_fares(pairs);

        // 同一车型有多条时与 App 一致，取记录里的第一个。
        if let Some((file, mut groups)) = pk.into_iter().next()
            && let Some((_, hit)) = groups.pop_first()
        {
            let (hard, soft, hard_sleepers, soft_sleepers) = split_pk(hit.flag as u8, &hit.values);
            return Ok(Some(Fare {
                source: FareSource::Pk { file },
                hard,
                soft,
                hard_sleepers,
                soft_sleepers,
                pairs,
            }));
        }

        let rates = self.price_rates()?;
        let Some(rate) = normal_rate(&rates, km) else {
            return Ok(None);
        };
        let (hard, soft, hard_sleepers, soft_sleepers) = normal_prices(rate.row, type_id, km);
        Ok(Some(Fare {
            source: FareSource::Normal {
                row: rate.index,
                km_from: rate.row[0],
                km_to: rate.row[1],
            },
            hard: Some(hard),
            soft: Some(soft),
            hard_sleepers,
            soft_sleepers,
            pairs,
        }))
    }

    fn station_km(&self, train_index: i64, station: i64) -> rusqlite::Result<Option<i64>> {
        self.conn
            .query_row(
                "SELECT km FROM stops WHERE train_index = ?1 AND station_index = ?2",
                params![train_index, station],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()
            .map(Option::flatten)
    }

    /// 站对在各票价表里的原始记录（`llt query pair`）。
    pub fn price_pair(&self, station_a: i64, station_b: i64) -> rusqlite::Result<PricePair> {
        let items = self.pair_rows(station_a, station_b)?;
        let mut builders: BTreeMap<String, PairBuilder> = BTreeMap::new();
        let mut pk: BTreeMap<String, BTreeMap<i64, PkHit>> = BTreeMap::new();
        for item in &items {
            if item.file.starts_with("pk") {
                let hit = pk
                    .entry(item.file.clone())
                    .or_default()
                    .entry(item.item)
                    .or_insert_with(|| PkHit {
                        type_id: item.type_id.unwrap_or_default(),
                        flag: item.flag.unwrap_or(0),
                        values: Vec::new(),
                    });
                hit.values.push(item.value);
            } else {
                let pair = builders.entry(item.file.clone()).or_default();
                if item.kind == "default" {
                    if item.seq == 0 {
                        pair.price_a = Some(item.value);
                    } else {
                        pair.price_b = Some(item.value);
                    }
                } else {
                    let slot = pair
                        .overrides
                        .entry(item.item)
                        .or_insert((item.type_id.unwrap_or_default(), [None, None]));
                    slot.1[usize::from(item.seq == 1)] = Some(item.value);
                }
            }
        }
        let pk = pk
            .into_iter()
            .map(|(file, items)| PkGroup {
                file,
                items: items
                    .into_values()
                    .map(|hit| PkPrice {
                        type_id: hit.type_id,
                        flag: hit.flag,
                        values: hit.values,
                    })
                    .collect(),
            })
            .collect();
        Ok(PricePair {
            pairs: pair_fares(builders),
            pk,
        })
    }

    /// 站对在两个方向上的所有价目行。
    fn pair_rows(&self, station_a: i64, station_b: i64) -> rusqlite::Result<Vec<RawItem>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT p.file, i.kind, i.type_id, i.flag, i.item, i.seq, i.value
             FROM price_pairs p JOIN price_items i ON i.pair_id = p.pair_id
             WHERE (p.station_a = ?1 AND p.station_b = ?2)
                OR (p.station_a = ?2 AND p.station_b = ?1)
             ORDER BY p.file, i.item, i.seq",
        )?;
        let items = stmt
            .query_map(params![station_a, station_b], |row| {
                Ok(RawItem {
                    file: row.get(0)?,
                    kind: row.get(1)?,
                    type_id: row.get(2)?,
                    flag: row.get(3)?,
                    item: row.get(4)?,
                    seq: row.get(5)?,
                    value: row.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(items)
    }

    fn price_rates(&self) -> rusqlite::Result<Vec<[i64; 20]>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT km_from, km_to, hard, soft, express_add, hw_up, hw_mid, hw_down,
                    sw_up, sw_down, unused, ac_hard, ac_soft, ac_express, ac_hw_up,
                    ac_hw_mid, ac_hw_down, ac_sw_up, ac_sw_down, ac_fee
             FROM price_rates ORDER BY km_from",
        )?;
        let rows = stmt.query_map([], |row| {
            let mut values = [0i64; 20];
            for (index, slot) in values.iter_mut().enumerate() {
                *slot = row.get::<_, Option<i64>>(index)?.unwrap_or_default();
            }
            Ok(values)
        })?;
        rows.collect()
    }
}

struct RawItem {
    file: String,
    kind: String,
    type_id: Option<i64>,
    flag: Option<i64>,
    item: i64,
    seq: i64,
    value: i64,
}

struct PkHit {
    type_id: i64,
    flag: i64,
    values: Vec<i64>,
}

#[derive(Default)]
struct PairBuilder {
    price_a: Option<i64>,
    price_b: Option<i64>,
    /// `item` -> (车型, [v1, v2])，保持记录里的原始顺序。
    overrides: BTreeMap<i64, (i64, [Option<i64>; 2])>,
}

/// 把逐条「两价」记录折成展示用的结构，按 `p0`–`p4` → `rwp` → `dwp` 排序。
fn pair_fares(builders: BTreeMap<String, PairBuilder>) -> Vec<PairFare> {
    let mut pairs: Vec<PairFare> = builders
        .into_iter()
        .map(|(file, builder)| PairFare {
            file,
            price_a: builder.price_a.unwrap_or_default(),
            price_b: builder.price_b.unwrap_or_default(),
            overrides: builder
                .overrides
                .into_values()
                .map(|(type_id, [v1, v2])| {
                    (type_id, v2.unwrap_or_default(), v1.unwrap_or_default())
                })
                .collect(),
        })
        .collect();
    pairs.sort_by_key(|pair| (pair_rank(&pair.file), pair.file.clone()));
    pairs
}

struct Rate {
    index: usize,
    row: [i64; 20],
}

/// 按里程找档（`PriceQuery.OooO0OO`）：落在区间内就用该档。
fn normal_rate(rates: &[[i64; 20]], km: i64) -> Option<Rate> {
    let (index, row) = rates
        .iter()
        .enumerate()
        .find(|(_, row)| row[0] <= km && km <= row[1])?;
    Some(Rate { index, row: *row })
}

/// `PriceQuery.get_price_normal`：返回 (硬座, 软座, 硬卧上/中/下, 软卧上/下)，单位角。
fn normal_prices(row: [i64; 20], type_id: i64, _km: i64) -> (i64, i64, Vec<i64>, Vec<i64>) {
    let high = type_id & 0xF0;
    let low = type_id & 0x0F;
    let new_ac = high == 0 || high == 32;
    let kuai = low == 1;
    let pu = low == 0;

    if !new_ac {
        let add = if kuai {
            row[4] * 2
        } else if pu {
            row[4]
        } else {
            0
        };
        let hard = row[2] + add;
        let soft = row[3] + add;
        return (
            hard,
            soft,
            vec![hard + row[5], hard + row[6], hard + row[7]],
            vec![soft + row[8], soft + row[9]],
        );
    }

    let mut ac = row[19];
    if kuai {
        ac += row[13] * 2;
    }
    let hard = row[11] + ac;
    let soft = row[12] + ac;
    (
        hard,
        soft,
        vec![hard + row[14], hard + row[15], hard + row[16]],
        vec![soft + row[17], soft + row[18]],
    )
}

/// `PriceQuery.get_price_pk` 的取值部分：flag 位 1=硬座 2=软座 4=硬卧(3 值)
/// 8=软卧(2 值)，值按位序存放；硬卧输出「下/中/上」，软卧「下/上」。
fn split_pk(flag: u8, values: &[i64]) -> (Option<i64>, Option<i64>, Vec<i64>, Vec<i64>) {
    let mut index = 0usize;
    let mut take = |count: usize| {
        let end = (index + count).min(values.len());
        let slice = values[index..end].to_vec();
        index = end;
        slice
    };

    let hard = (flag & 1 != 0).then(|| take(1).first().copied()).flatten();
    let soft = (flag & 2 != 0).then(|| take(1).first().copied()).flatten();
    let hard_sleepers = if flag & 4 != 0 {
        match take(3)[..] {
            [up, middle, down] => vec![down, middle, up],
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let soft_sleepers = if flag & 8 != 0 {
        match take(2)[..] {
            [up, down] => vec![down, up],
            _ => Vec::new(),
        }
    } else {
        Vec::new()
    };
    (hard, soft, hard_sleepers, soft_sleepers)
}

/// 「两价」文件的展示顺序：`p0`–`p4` 在前，然后 `rwp`、`dwp`。
fn pair_rank(file: &str) -> u8 {
    match file {
        "dwp" => 2,
        "rwp" => 1,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rusqlite::Connection;

    use super::*;

    fn fixture() -> Option<Db> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../out/timetable/llt-timetable.sqlite");
        path.exists().then(|| Db::open(&path).unwrap())
    }

    #[test]
    fn yuan_formats_half_steps() {
        assert_eq!(yuan(1775), "177.5");
        assert_eq!(yuan(1770), "177");
        assert_eq!(yuan(0), "0");
    }

    #[test]
    fn normal_fare_matches_app() {
        let Some(db) = fixture() else {
            return;
        };
        if !db.has_prices() {
            return;
        }
        // 与 `python tools/decode_price.py T109` 对照：1463 km，硬座 177.5 元。
        let hits = db.search_trains("T109", None).unwrap();
        let train = hits.first().expect("T109 应在库里");
        let detail = db.train_detail(train.index).unwrap();
        let (first, last) = (detail.stops.first().unwrap(), detail.stops.last().unwrap());
        let fare = db
            .fare(FareQuery {
                train_index: train.index,
                from_station: first.station_index,
                to_station: last.station_index,
            })
            .unwrap()
            .expect("有票价表时应算得出");
        assert_eq!(fare.hard, Some(1775));
        assert_eq!(fare.soft, Some(2815));
        assert_eq!(fare.hard_sleepers, vec![3045, 3155, 3255]);
        assert_eq!(fare.soft_sleepers, vec![4765, 4975]);
        assert!(matches!(fare.source, FareSource::Normal { row: 56, .. }));

        // Z132/Z133 北京丰台 → 广州白云：2280 km。
        let hits = db.search_trains("Z132/Z133", None).unwrap();
        let train = hits.first().expect("Z132/Z133 应在库里");
        let detail = db.train_detail(train.index).unwrap();
        let from = detail
            .stops
            .iter()
            .position(|stop| stop.station == "北京丰台")
            .unwrap();
        let to = detail
            .stops
            .iter()
            .position(|stop| stop.station == "广州白云")
            .unwrap();
        let fare = db
            .fare(FareQuery {
                train_index: train.index,
                from_station: detail.stops[from].station_index,
                to_station: detail.stops[to].station_index,
            })
            .unwrap()
            .unwrap();
        assert_eq!(fare.hard, Some(2510));
        assert_eq!(fare.soft, Some(4000));
        assert_eq!(fare.hard_sleepers, vec![4260, 4410, 4560]);
        assert_eq!(fare.soft_sleepers, vec![6730, 7030]);
    }

    #[test]
    fn pk_prices_use_their_own_order() {
        let path = std::env::temp_dir().join(format!(
            "llt-fare-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT);
                 CREATE TABLE trains (train_index INTEGER PRIMARY KEY, train TEXT,
                     type_id INTEGER);
                 CREATE TABLE stops (train_index INTEGER, station_index INTEGER, km INTEGER);
                 CREATE TABLE price_rates (km_from INTEGER PRIMARY KEY, km_to INTEGER,
                     hard INTEGER, soft INTEGER, express_add INTEGER, hw_up INTEGER,
                     hw_mid INTEGER, hw_down INTEGER, sw_up INTEGER, sw_down INTEGER,
                     unused INTEGER, ac_hard INTEGER, ac_soft INTEGER, ac_express INTEGER,
                     ac_hw_up INTEGER, ac_hw_mid INTEGER, ac_hw_down INTEGER,
                     ac_sw_up INTEGER, ac_sw_down INTEGER, ac_fee INTEGER);
                 CREATE TABLE price_pairs (pair_id INTEGER PRIMARY KEY, file TEXT,
                     station_a INTEGER, station_b INTEGER);
                 CREATE TABLE price_items (pair_id INTEGER, kind TEXT, type_id INTEGER,
                     flag INTEGER, item INTEGER, seq INTEGER, value INTEGER);
                 INSERT INTO trains VALUES (7, '4171', 29);
                 INSERT INTO stops VALUES (7, 0, 0), (7, 1, 100);
                 INSERT INTO price_rates VALUES (1, 200, 1000, 2000, 100, 500, 600, 700,
                     800, 900, 0, 1100, 2100, 0, 1500, 1600, 1700, 1800, 1900, 0);
                 INSERT INTO price_pairs VALUES (1, 'pk8', 0, 1);
                 INSERT INTO price_items VALUES
                     (1, 'pk', 29, 15, 0, 0, 385),
                     (1, 'pk', 29, 15, 0, 1, 615),
                     (1, 'pk', 29, 15, 0, 2, 925),
                     (1, 'pk', 29, 15, 0, 3, 895),
                     (1, 'pk', 29, 15, 0, 4, 845),
                     (1, 'pk', 29, 15, 0, 5, 1365),
                     (1, 'pk', 29, 15, 0, 6, 1305);",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let fare = db
            .fare(FareQuery {
                train_index: 7,
                from_station: 0,
                to_station: 1,
            })
            .unwrap()
            .unwrap();
        assert_eq!(fare.source, FareSource::Pk { file: "pk8".into() });
        assert_eq!(fare.hard, Some(385));
        assert_eq!(fare.soft, Some(615));
        // pk 的硬卧是「下/中/上」、软卧「下/上」。
        assert_eq!(fare.hard_sleepers, vec![845, 895, 925]);
        assert_eq!(fare.soft_sleepers, vec![1305, 1365]);

        // 同一站对换成没有 pk 记录的车型 → 走普通票价表。
        let conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE trains SET type_id = 1 WHERE train_index = 7", [])
            .unwrap();
        drop(conn);
        let db = Db::open(&path).unwrap();
        let fare = db
            .fare(FareQuery {
                train_index: 7,
                from_station: 0,
                to_station: 1,
            })
            .unwrap()
            .unwrap();
        assert!(matches!(fare.source, FareSource::Normal { .. }));
        // 车型 1（新空调 + 快速）：硬座 = ac_hard + 空调费 = 1100 + 0 = 1100。
        assert_eq!(fare.hard, Some(1100));
        let _ = std::fs::remove_file(&path);
    }
}
