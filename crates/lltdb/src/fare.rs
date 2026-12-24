//! 票价：普通票价表公式 + `p*` / `pk*` / `rwp` / `dwp` 特殊站对。
//!
//! 算法复刻 `engine.PriceQuery`：
//!
//! - 先查 `pk*`：站对 + 车型命中就用表里的四组价（硬座 / 软座 / 硬卧 / 软卧）；
//! - 否则按里程在普通票价表里选一档，按车型 id 分「新空调 / 非空调」与
//!   「普快 / 快速 / 其他」算硬座、软座、硬卧上中下、软卧上下；
//! - `p*` / `rwp` / `dwp` 是「两价」表（动车组 / 卧铺），只作为附加信息返回。
//!
//! 有 `public_fares` 表（由 12306 公布票价同步写入）时优先用官方公布票价，
//! 没有对应车次 / 区间时再回落到上面的本地估算。
//!
//! 表内金额单位是「角」，显示时用 [`yuan`]。

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};

use crate::{Db, int};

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

/// 票价来源：普通票价表第几档、命中的 `pk*` 分片，或 12306 公布票价。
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
    /// 12306 公布票价（`public_fares` 表，无折扣全价）。
    Official,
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

impl Fare {
    /// 是否来自 12306 公布票价（而不是本地估算）。
    pub fn is_official(&self) -> bool {
        matches!(self.source, FareSource::Official)
    }
}

/// `public_fares.fares` 里每个区间槽位的数量：
/// 硬座 / 软座 / 硬卧上中下 / 软卧上下。
const OFFICIAL_SLOTS: usize = 7;

/// 一条「两价」记录：默认两价 + 按车型的覆盖值。
#[derive(Clone, Debug)]
pub struct PairFare {
    /// 分片名（`p0`–`p4` / `rwp` / `dwp`）。
    pub file: String,
    /// 默认两价之一（`p*` 是动车组价）。
    pub price_a: i64,
    /// 默认两价之二。
    pub price_b: i64,
    /// `(车型, v2, v1)`：与 `llt query pair` 的打印顺序一致。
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
    /// 算该车次这两个站之间的票价。
    ///
    /// 优先返回 `public_fares` 里来自 12306 的公布票价；没有对应区间时回落到本地
    /// 票价表（`pk*` 覆盖 + 普通票价表公式）。返回 `None` 表示算不出来：库里缺车型
    /// id，或者这两站不在这趟车的停站里。
    pub fn fare(&self, query: FareQuery) -> rusqlite::Result<Option<Fare>> {
        let Some(positions) = self.stop_positions(query)? else {
            return Ok(None);
        };
        let km = (positions.to.1 - positions.from.1).abs();

        if self.has_public_fares {
            let stops = positions.count;
            let (i, j) = if positions.from.0 <= positions.to.0 {
                (positions.from.0 - 1, positions.to.0 - 1)
            } else {
                (positions.to.0 - 1, positions.from.0 - 1)
            };
            if stops > 0 && (0..stops).contains(&i) && (i < j) && j < stops {
                let segment = (i * (2 * stops - i - 1) / 2 + (j - i - 1)) as usize;
                if let Some(slots) = self.official_slots(query.train_index, stops, segment)? {
                    return Ok(Some(Fare {
                        source: FareSource::Official,
                        hard: slots[0],
                        soft: slots[1],
                        hard_sleepers: match (slots[2], slots[3], slots[4]) {
                            (Some(up), Some(mid), Some(down)) => vec![up, mid, down],
                            _ => Vec::new(),
                        },
                        soft_sleepers: match (slots[5], slots[6]) {
                            (Some(up), Some(down)) => vec![up, down],
                            _ => Vec::new(),
                        },
                        pairs: Vec::new(),
                    }));
                }
            }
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

        let rates = self.rates()?;
        let Some(rate) = normal_rate(rates, km) else {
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

    /// 一趟车里上 / 下车站的 `(seq, km)` 与总停站数；任一向量不全时返回 `None`。
    ///
    /// 一次按主键顺序扫完这趟车的停站，比分别查两次站序再数一次停站少两次回表。
    fn stop_positions(&self, query: FareQuery) -> rusqlite::Result<Option<StopPositions>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT station_index, seq, km FROM stops WHERE train_index = ?1 ORDER BY seq",
        )?;
        let mut rows = stmt.query([query.train_index])?;
        let mut from = None;
        let mut to = None;
        let mut from_seen = false;
        let mut to_seen = false;
        let mut count = 0i64;
        while let Some(row) = rows.next()? {
            count += 1;
            let station: i64 = row.get(0)?;
            let seq = int(row, 1)?;
            let km: Option<i64> = row.get(2)?;
            let position = km.map(|km| (seq, km));
            if station == query.from_station && !from_seen {
                from_seen = true;
                from = position;
            }
            if station == query.to_station && !to_seen {
                to_seen = true;
                to = position;
            }
        }
        let (Some(from), Some(to)) = (from, to) else {
            return Ok(None);
        };
        Ok(Some(StopPositions { from, to, count }))
    }

    /// 从 `public_fares` 取某个区间的 7 个槽位（单位「角」；缺失槽位为 `None`）。
    ///
    /// 表的 `stops` 与当前停站数对不上（数据版本变了）时当作没有。
    fn official_slots(
        &self,
        train_index: i64,
        stops: i64,
        segment: usize,
    ) -> rusqlite::Result<Option<[Option<i64>; OFFICIAL_SLOTS]>> {
        let row = self
            .conn
            .query_row(
                "SELECT stops, fares FROM public_fares WHERE train_index = ?1",
                [train_index],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let Some((stored_stops, blob)) = row else {
            return Ok(None);
        };
        if stored_stops != stops {
            return Ok(None);
        }
        Ok(decode_segment(&blob, segment).filter(|slots| slots.iter().any(Option::is_some)))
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

    /// 普通票价表（第一次用到时从库里读入，之后跟着 [`Db`] 复用）。
    fn rates(&self) -> rusqlite::Result<&[[i64; 20]]> {
        if let Some(rates) = self.price_rates.get() {
            return Ok(rates);
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT km_from, km_to, hard, soft, express_add, hw_up, hw_mid, hw_down,
                    sw_up, sw_down, unused, ac_hard, ac_soft, ac_express, ac_hw_up,
                    ac_hw_mid, ac_hw_down, ac_sw_up, ac_sw_down, ac_fee
             FROM price_rates ORDER BY km_from",
        )?;
        let rates = stmt
            .query_map([], |row| {
                let mut values = [0i64; 20];
                for (index, slot) in values.iter_mut().enumerate() {
                    *slot = row.get::<_, Option<i64>>(index)?.unwrap_or_default();
                }
                Ok(values)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let _ = self.price_rates.set(rates);
        Ok(self.price_rates.get().expect("刚写入的普通票价表"))
    }
}

/// 解码 `public_fares.fares` 的第 `target` 个区间。
///
/// 一个车次的 blob 按停站顺序列出所有 `(i, j)`（0 ≤ i < j < stops）区间；
/// 每个区间是 1 字节掩码（bit0 硬座、bit1 软座、bit2–4 硬卧上中下、bit5–6 软卧上下）
/// 加上按位序排列的 LEB128 变长价格（单位「角」）。
fn decode_segment(blob: &[u8], target: usize) -> Option<[Option<i64>; OFFICIAL_SLOTS]> {
    let mut cursor = 0usize;
    for segment in 0..=target {
        let mask = *blob.get(cursor)?;
        cursor += 1;
        let mut slots = [None; OFFICIAL_SLOTS];
        for (bit, slot) in slots.iter_mut().enumerate() {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let value = read_varint(blob, &mut cursor)?;
            *slot = i64::try_from(value).ok().filter(|value| *value > 0);
        }
        if segment == target {
            return Some(slots);
        }
    }
    None
}

/// 无符号 LEB128 变长整数。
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

struct StopPositions {
    from: (i64, i64),
    to: (i64, i64),
    count: i64,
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
    pairs.sort_by(|left, right| {
        pair_rank(&left.file)
            .cmp(&pair_rank(&right.file))
            .then_with(|| left.file.cmp(&right.file))
    });
    pairs
}

struct Rate {
    index: usize,
    row: [i64; 20],
}

/// 按里程找档（`PriceQuery.OooO0OO`）：落在区间内就用该档。
///
/// 表按 `km_from` 升序且各档不重叠，二分找最后一个起点不超过 `km` 的档。
fn normal_rate(rates: &[[i64; 20]], km: i64) -> Option<Rate> {
    let index = rates.partition_point(|row| row[0] <= km).checked_sub(1)?;
    let row = rates[index];
    (km <= row[1]).then_some(Rate { index, row })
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
    } else if pu {
        ac += row[13];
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
    use rusqlite::Connection;

    use super::*;

    fn fixture() -> Option<Db> {
        let path = crate::test_db_path();
        path.is_file().then(|| Db::open(&path).unwrap())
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
        // Z132/Z133 北京丰台 → 广州白云：2280 km（与 `decode_price.py` 的输出对照）。
        // 车次与停站会随数据版本调整，缺了就直接跳过这段数值断言。
        let hits = db.search_trains("Z132/Z133", None).unwrap();
        let Some(train) = hits.first() else {
            return;
        };
        let detail = db.train_detail(train.index).unwrap();
        let (Some(from), Some(to)) = (
            detail
                .stops
                .iter()
                .position(|stop| stop.station == "北京丰台"),
            detail
                .stops
                .iter()
                .position(|stop| stop.station == "广州白云"),
        ) else {
            return;
        };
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
                 CREATE TABLE stops (train_index INTEGER, station_index INTEGER, seq INTEGER,
                     km INTEGER);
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
                 INSERT INTO stops VALUES (7, 0, 1, 0), (7, 1, 2, 100);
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
    /// `public_fares` 有数据时优先返回 12306 公布票价；`stops` 对不上就回落本地表。
    #[test]
    fn official_fares_override_and_fall_back() {
        fn push_varint(mut value: u64, out: &mut Vec<u8>) {
            loop {
                let mut byte = (value & 0x7F) as u8;
                value >>= 7;
                if value != 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if value == 0 {
                    break;
                }
            }
        }

        let path = std::env::temp_dir().join(format!(
            "llt-official-fare-test-{}-{:?}.sqlite",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_file(&path);
        let prices = [7950u64, 12720, 3045, 3155, 3255, 4765, 4975];
        let mut blob = vec![0u8];
        let mut mask = 0u8;
        for bit in 0..7 {
            mask |= 1 << bit;
        }
        blob.push(mask);
        for price in prices {
            push_varint(price, &mut blob);
        }
        blob.push(0);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT);
                 CREATE TABLE trains (train_index INTEGER PRIMARY KEY, train TEXT,
                     type_id INTEGER);
                 CREATE TABLE stops (train_index INTEGER, station_index INTEGER, seq INTEGER,
                     km INTEGER);
                 CREATE TABLE price_rates (km_from INTEGER PRIMARY KEY, km_to INTEGER,
                     hard INTEGER, soft INTEGER, express_add INTEGER, hw_up INTEGER,
                     hw_mid INTEGER, hw_down INTEGER, sw_up INTEGER, sw_down INTEGER,
                     unused INTEGER, ac_hard INTEGER, ac_soft INTEGER, ac_express INTEGER,
                     ac_hw_up INTEGER, ac_hw_mid INTEGER, ac_hw_down INTEGER,
                     ac_sw_up INTEGER, ac_sw_down INTEGER, ac_fee INTEGER);
                 CREATE TABLE public_fares (train_index INTEGER PRIMARY KEY,
                     stops INTEGER NOT NULL, fares BLOB NOT NULL);
                 CREATE TABLE price_pairs (pair_id INTEGER PRIMARY KEY, file TEXT,
                     station_a INTEGER, station_b INTEGER);
                 CREATE TABLE price_items (pair_id INTEGER, kind TEXT, type_id INTEGER,
                     flag INTEGER, item INTEGER, seq INTEGER, value INTEGER);
                 INSERT INTO trains VALUES (7, 'G1', 6);
                 INSERT INTO stops VALUES (7, 0, 1, 0), (7, 1, 2, 100), (7, 2, 3, 200);
                 INSERT INTO price_rates VALUES (1, 300, 1000, 2000, 100, 500, 600, 700,
                     800, 900, 0, 1100, 2100, 0, 1500, 1600, 1700, 1800, 1900, 0);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO public_fares VALUES (7, 3, ?1)",
                [blob.as_slice()],
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        let fare = db
            .fare(FareQuery {
                train_index: 7,
                from_station: 0,
                to_station: 2,
            })
            .unwrap()
            .unwrap();
        assert_eq!(fare.source, FareSource::Official);
        assert!(fare.is_official());
        assert_eq!(fare.hard, Some(7950));
        assert_eq!(fare.soft, Some(12720));
        assert_eq!(fare.hard_sleepers, vec![3045, 3155, 3255]);
        assert_eq!(fare.soft_sleepers, vec![4765, 4975]);
        // 反向查同一区间也命中同一个槽位。
        let reverse = db
            .fare(FareQuery {
                train_index: 7,
                from_station: 2,
                to_station: 0,
            })
            .unwrap()
            .unwrap();
        assert_eq!(reverse.source, FareSource::Official);
        assert_eq!(reverse.hard, Some(7950));
        // 没有数据的区间不误命中：同一个 blob 的第一个区间是空掩码。
        let empty = db
            .fare(FareQuery {
                train_index: 7,
                from_station: 0,
                to_station: 1,
            })
            .unwrap()
            .unwrap();
        assert!(matches!(empty.source, FareSource::Normal { .. }));

        // 库里停站数变了（数据升级）→ 旧 blob 不能再按位置读，回落本地表。
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE public_fares SET stops = 4 WHERE train_index = 7",
            [],
        )
        .unwrap();
        drop(conn);
        let db = Db::open(&path).unwrap();
        let fare = db
            .fare(FareQuery {
                train_index: 7,
                from_station: 0,
                to_station: 2,
            })
            .unwrap()
            .unwrap();
        assert!(matches!(fare.source, FareSource::Normal { .. }));
        let _ = std::fs::remove_file(&path);
    }

    /// 新空调普快也要加快票价（`row[13]`）；此前漏了 `普快` 分支只加了快速的两倍。
    #[test]
    fn new_ac_pu_adds_express_fare() {
        let mut row = [0i64; 20];
        row[11] = 1000; // 空调硬座
        row[12] = 2000; // 空调软座
        row[13] = 200; // 快速加价基数
        row[14] = 500;
        row[15] = 600;
        row[16] = 700;
        row[17] = 800;
        row[18] = 900;
        row[19] = 50; // 空调费

        let (hard, soft, hard_sleepers, soft_sleepers) = normal_prices(row, 0, 100);
        assert_eq!(hard, 1250, "普快：硬座 = 空调硬座 + 空调费 + 加快费");
        assert_eq!(soft, 2250, "普快：软座同样加快");
        assert_eq!(hard_sleepers, vec![1750, 1850, 1950]);
        assert_eq!(soft_sleepers, vec![3050, 3150]);

        let (hard_kuai, ..) = normal_prices(row, 1, 100);
        assert_eq!(hard_kuai, 1450, "快速仍然按两倍加快");
    }
}
