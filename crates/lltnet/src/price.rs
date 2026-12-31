//! 票价口径：单位换算，以及单车次细分票价（`otn/leftTicket/queryTicketPrice`）。
//!
//! 两个来源共用「角」这一单位：余票接口的 `yp_info_new`（紧凑串，见 [`crate::ticket`]）
//! 和这里的细分票价接口（一行 JSON）。后者按上 / 下车站序号给**该区间**的票价，带折扣；
//! 它要的四个值和日期，都能从余票接口的一行里拿到（[`crate::OnlineTicket`] 保留了下标
//! `from_station_no` / `to_station_no` / `seat_types` 与内部 `train_no`）。
//!
//! 没有数据时接口不报错，只回一句 `{"data":{"OT":[],"train_no":…}}` —— 空价表就是
//! 「这天不开行 / 这个区间没有价」，用 [`TrainPrices::is_empty`] 判断即可。
//!
//! 这一层只做「JSON → 结构体」与换算，不发请求；HTTP 在 [`crate::Client`]。

use std::collections::BTreeMap;

use llt_i18n::{Key, Locale, text};
use serde_json::Value;

use crate::error::{Error, Result, api_message};
use crate::seat::SeatClass;

/// 细分票价接口什么也没说时的兜底文案（规范中文取自 `Lib*` 模板）。
fn no_prices() -> &'static str {
    text(Key::LibErrorNoPrices, Locale::ZhCn)
}

/// 单车次细分票价的响应。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrainPrices {
    /// 12306 内部车次号（接口回显）。
    pub train_no: String,
    /// 席别 → 票价（角）。同一席别在响应里出现两种键时取信息更全的那个。
    pub prices: BTreeMap<SeatClass, i64>,
    /// 接口 `OT` 里的附加说明（通常是空的；这里只收字符串，原样保留）。
    pub notes: Vec<String>,
}

impl TrainPrices {
    /// 一个席别价都没拿到（车次当天不开行、或这个区间没有票价时接口就这样回）。
    pub fn is_empty(&self) -> bool {
        self.prices.is_empty()
    }

    /// 某席别的票价，单位「角」。
    pub fn price_tenths(&self, seat: SeatClass) -> Option<i64> {
        self.prices.get(&seat).copied()
    }

    /// 某席别的票价，格式化为元（如 `177.5`）。
    pub fn price_yuan(&self, seat: SeatClass) -> Option<String> {
        self.price_tenths(seat).map(format_tenths)
    }
}

/// 解析细分票价的响应体。
///
/// 响应的 `data` 是一张「席别码 → 价格」的表，同一个席别可能出现两个键：裸码（`"9"`，
/// 单位「角」）与 `A` 前缀码（`"A9"`，单位元、带 `¥`）。两者取先到的裸码，缺了才用
/// `A` 前缀的兜底；`WZ` 只有元字符串一种形态。`train_no` 与 `OT` 单独取出。
pub fn parse_train_prices(body: &str) -> Result<TrainPrices> {
    let root: Value = serde_json::from_str(body)?;
    let http_status = root
        .get("httpstatus")
        .and_then(Value::as_i64)
        .unwrap_or_default() as i32;
    if http_status != 0 && http_status != 200 {
        return Err(Error::Api(api_message(&root, no_prices())));
    }
    if root.get("status").and_then(Value::as_bool) == Some(false) {
        return Err(Error::Api(api_message(&root, no_prices())));
    }
    let Some(data) = root.get("data") else {
        return Err(Error::Api(api_message(&root, no_prices())));
    };
    let Some(data) = data.as_object() else {
        // `data` 是字符串时接口在用文字说明原因（与余票接口同款）。
        let text = data.as_str().map(str::trim).filter(|text| !text.is_empty());
        return Err(Error::Api(text.unwrap_or(no_prices()).to_owned()));
    };

    let mut prices = BTreeMap::new();
    let mut notes = Vec::new();
    for (key, value) in data {
        match key.as_str() {
            "OT" => notes.extend(
                value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|note| !note.is_empty())
                    .map(str::to_owned),
            ),
            "train_no" => {}
            _ => {
                let Some(seat) = SeatClass::from_code(key) else {
                    continue;
                };
                if let Some(tenths) = price_value(value) {
                    prices.insert(seat, tenths);
                }
            }
        }
    }
    // 裸码没有、只有 `A` 前缀键的席别（`A9` 这种），用元字符串补齐。
    for (key, value) in data {
        let Some(code) = key.strip_prefix('A') else {
            continue;
        };
        let Some(seat) = SeatClass::from_code(code) else {
            continue;
        };
        if let Some(tenths) = price_value(value) {
            prices.entry(seat).or_insert(tenths);
        }
    }

    let train_no = data
        .get("train_no")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    Ok(TrainPrices {
        train_no,
        prices,
        notes,
    })
}

/// 一个价格值 → 角。数字是角，字符串可能是角（`"1775"`）也可能是元（`"¥177.5"`）。
fn price_value(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64().filter(|tenths| *tenths > 0),
        Value::String(text) => {
            let text = text.trim();
            match text.strip_prefix('¥') {
                Some(yuan) => parse_yuan_tenths(yuan),
                None => parse_tenths(text),
            }
        }
        _ => None,
    }
}

/// 元字符串（`177.5`）→ 角。接口只给一位小数，两位时末位必须是 `0`。
fn parse_yuan_tenths(value: &str) -> Option<i64> {
    let value = value.trim();
    let (yuan, fraction) = value.split_once('.').unwrap_or((value, ""));
    let yuan: i64 = yuan.trim().parse().ok()?;
    let tenths = match fraction.trim().as_bytes() {
        [] => 0,
        [digit] if digit.is_ascii_digit() => i64::from(digit - b'0'),
        [digit, b'0'] if digit.is_ascii_digit() => i64::from(digit - b'0'),
        _ => return None,
    };
    let total = yuan.checked_mul(10)?.checked_add(tenths)?;
    (total > 0).then_some(total)
}

/// 价格原文（角）→ 整数角；`--`、`无`、空串、0 都返回 `None`。
pub fn parse_tenths(value: &str) -> Option<i64> {
    let value = value.trim();
    if value.is_empty() || value == "--" || value == "无" {
        return None;
    }
    let tenths: i64 = value.parse().ok()?;
    (tenths > 0).then_some(tenths)
}

/// 角 → 元：偶数即整元，奇数补 `.5`（与 `lltdb::fare::yuan` 一致）。
pub fn format_tenths(tenths: i64) -> String {
    if tenths % 2 == 0 {
        (tenths / 10).to_string()
    } else {
        format!("{}.5", tenths / 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实际响应：北京南 → 上海虹桥 的 G1（`01`/`07`），商务座只有 `A9` + `9` 两个键。
    const G1: &str = r#"{"httpstatus":200,"data":{"WZ":"¥598.0","OT":[],"train_no":"24000000G10L","A9":"¥1995.0","9":"19950","M":"¥1005.0","O":"¥598.0"},"messages":"","status":true}"#;

    /// 实际响应：Z281 北京 → 上海 的硬座 / 硬卧 / 软卧（`11`/`20`）。
    const Z281: &str = r#"{"httpstatus":200,"data":{"A1":"¥177.5","1":"1775","A3":"¥304.5","3":"3045","A4":"¥476.5","WZ":"¥177.5","4":"4765","OT":[],"train_no":"330000Z28413"},"messages":"","status":true}"#;

    #[test]
    fn parses_seat_prices() {
        let prices = parse_train_prices(G1).unwrap();
        assert_eq!(prices.train_no, "24000000G10L");
        assert!(!prices.is_empty());
        // 裸码（角）与 `A` 前缀（元）两种键都要认得，且不能重复算两次。
        assert_eq!(prices.price_tenths(SeatClass::Swz), Some(19950));
        assert_eq!(prices.price_tenths(SeatClass::Zy), Some(10050));
        assert_eq!(prices.price_tenths(SeatClass::Ze), Some(5980));
        assert_eq!(prices.price_tenths(SeatClass::Wz), Some(5980));
        assert_eq!(prices.price_yuan(SeatClass::Swz).as_deref(), Some("1995"));
        assert_eq!(prices.prices.len(), 4);

        let prices = parse_train_prices(Z281).unwrap();
        assert_eq!(prices.price_tenths(SeatClass::Yz), Some(1775));
        assert_eq!(prices.price_tenths(SeatClass::Yw), Some(3045));
        assert_eq!(prices.price_tenths(SeatClass::Rw), Some(4765));
        assert_eq!(prices.price_yuan(SeatClass::Yw).as_deref(), Some("304.5"));
        assert_eq!(prices.prices.len(), 4);
    }

    #[test]
    fn empty_data_is_no_price_not_an_error() {
        // 车次当天不开行 / 区间不存在：200 + status true，data 里只剩 OT 与 train_no。
        let prices =
            parse_train_prices(r#"{"httpstatus":200,"data":{"OT":[],"train_no":"99999999X9999"},"messages":"","status":true}"#)
                .unwrap();
        assert!(prices.is_empty());
        assert_eq!(prices.train_no, "99999999X9999");
        assert_eq!(prices.notes.len(), 0);
    }

    #[test]
    fn reports_api_errors() {
        let error = parse_train_prices(r#"{"status":false,"messages":["系统忙"]}"#).unwrap_err();
        assert!(format!("{error}").contains("系统忙"));
        let error = parse_train_prices(r#"{"httpstatus":500,"data":{}}"#).unwrap_err();
        assert!(format!("{error}").contains(no_prices()));
        let error = parse_train_prices(r#"{"status":true,"data":"车次不存在"}"#).unwrap_err();
        assert!(format!("{error}").contains("车次不存在"));
    }

    #[test]
    fn keeps_other_notes_and_ignores_junk() {
        let prices = parse_train_prices(
            r#"{"httpstatus":200,"data":{"1":"1775","OT":["8.5折",42,""],"note":"x","train_no":"1"},"status":true}"#,
        )
        .unwrap();
        assert_eq!(prices.notes, vec!["8.5折".to_owned()]);
        assert_eq!(prices.price_tenths(SeatClass::Yz), Some(1775));
        assert_eq!(prices.prices.len(), 1);
    }

    #[test]
    fn price_values_accepts_tenths_yuan_and_numbers() {
        assert_eq!(price_value(&Value::from("1775")), Some(1775));
        assert_eq!(price_value(&Value::from("¥177.5")), Some(1775));
        assert_eq!(price_value(&Value::from("¥1995.0")), Some(19950));
        assert_eq!(price_value(&Value::from("¥177.50")), Some(1775));
        assert_eq!(price_value(&Value::from(1775)), Some(1775));
        // 0 元、空、`--`、畸形小数都不算有价。
        assert_eq!(price_value(&Value::from("¥0.0")), None);
        assert_eq!(price_value(&Value::from("0")), None);
        assert_eq!(price_value(&Value::from("--")), None);
        assert_eq!(price_value(&Value::from("¥177.55")), None);
        assert_eq!(price_value(&Value::Null), None);
    }
}
