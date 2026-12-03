//! 12306 公开票价接口（`leftTicketPrice/queryAllPublicPrice`）的响应模型与解析。
//!
//! 这一层只做「JSON → 结构体」和价格换算，不发请求；HTTP 在 [`crate::Client`]。
//! 接口返回的价格单位是「角」，与本地票价表一致：偶数即整元，奇数补 `.5`。

use std::collections::BTreeMap;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::seat::SeatClass;

/// 一次公开票价查询的结果。
#[derive(Debug, Clone, Default)]
pub struct PriceBoard {
    /// 接口里的 `httpstatus`（通常 200）。
    pub http_status: i32,
    /// 每趟车的席别价格与余票。
    pub trains: Vec<OnlineTrain>,
}

impl PriceBoard {
    /// 按车次号（含字母前缀，如 `G1`）找一条。
    pub fn find(&self, code: &str) -> Option<&OnlineTrain> {
        self.trains
            .iter()
            .find(|train| train.code.eq_ignore_ascii_case(code))
    }
}

/// 公开票价接口里 `queryLeftNewDTO` 的一趟车。
#[derive(Debug, Clone, Default)]
pub struct OnlineTrain {
    /// 12306 内部车次号（如 `24000000G1`）。
    pub train_no: String,
    /// 车次号（如 `G1`）。
    pub code: String,
    /// 始发站电报码。
    pub start_station_telecode: String,
    /// 始发站名。
    pub start_station_name: String,
    /// 终到站电报码。
    pub end_station_telecode: String,
    /// 终到站名。
    pub end_station_name: String,
    /// 查询区间的上车站电报码。
    pub from_station_telecode: String,
    /// 查询区间的上车站名。
    pub from_station_name: String,
    /// 查询区间的下车站电报码。
    pub to_station_telecode: String,
    /// 查询区间的下车站名。
    pub to_station_name: String,
    /// 发车时刻。
    pub start_time: String,
    /// 到达时刻。
    pub arrive_time: String,
    /// 跨天天数。
    pub day_difference: String,
    /// 车型名（如「高速动车」）。
    pub train_class_name: String,
    /// 历时。
    pub lishi: String,
    /// 开行日期。
    pub start_train_date: String,
    /// 可售席别代码串。
    pub seat_types: String,
    /// 上车站序号。
    pub from_station_no: String,
    /// 下车站序号。
    pub to_station_no: String,
    /// 备注。
    pub note: String,
    /// 原始 `yp_info`（压包余票串，保留给后续兼容用）。
    pub yp_info: String,
    /// 原始 `yp_ex`。
    pub yp_ex: String,
    /// 价格字段原文，键是席别。
    pub prices: BTreeMap<SeatClass, String>,
    /// 余票字段原文，键是席别。
    pub counts: BTreeMap<SeatClass, String>,
}

impl OnlineTrain {
    fn from_dto(dto: &Value) -> Self {
        let text = |key: &str| {
            dto.get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let mut prices = BTreeMap::new();
        let mut counts = BTreeMap::new();
        for seat in SeatClass::ALL {
            if let Some(key) = seat.price_key() {
                let value = text(key);
                if !value.is_empty() {
                    prices.insert(*seat, value);
                }
            }
            let value = text(seat.count_key());
            if !value.is_empty() {
                counts.insert(*seat, value);
            }
        }
        Self {
            train_no: text("train_no"),
            code: text("station_train_code"),
            start_station_telecode: text("start_station_telecode"),
            start_station_name: text("start_station_name"),
            end_station_telecode: text("end_station_telecode"),
            end_station_name: text("end_station_name"),
            from_station_telecode: text("from_station_telecode"),
            from_station_name: text("from_station_name"),
            to_station_telecode: text("to_station_telecode"),
            to_station_name: text("to_station_name"),
            start_time: text("start_time"),
            arrive_time: text("arrive_time"),
            day_difference: text("day_difference"),
            train_class_name: text("train_class_name"),
            lishi: text("lishi"),
            start_train_date: text("start_train_date"),
            seat_types: text("seat_types"),
            from_station_no: text("from_station_no"),
            to_station_no: text("to_station_no"),
            note: text("note"),
            yp_info: text("yp_info"),
            yp_ex: text("yp_ex"),
            prices,
            counts,
        }
    }

    /// 某席别的价格原文（`--` / 空字符串视为无价）。
    pub fn price(&self, seat: SeatClass) -> Option<&str> {
        self.prices
            .get(&seat)
            .map(String::as_str)
            .filter(|value| !value.is_empty() && *value != "--")
    }

    /// 某席别的价格，单位「角」；0 和 `--` 都视为无价。
    pub fn price_tenths(&self, seat: SeatClass) -> Option<i64> {
        self.price(seat).and_then(parse_tenths)
    }

    /// 某席别的价格，格式化为元（如 `177.5`）。
    pub fn price_yuan(&self, seat: SeatClass) -> Option<String> {
        self.price_tenths(seat).map(format_tenths)
    }

    /// 某席别的余票原文（`--` 视为无）。
    pub fn count(&self, seat: SeatClass) -> Option<&str> {
        self.counts
            .get(&seat)
            .map(String::as_str)
            .filter(|value| !value.is_empty() && *value != "--")
    }

    /// 按站站四列取一个席别的价格，返回命中的席别与「角」价。
    pub fn price_for_slot(&self, slot: crate::seat::FareSlot) -> Option<(SeatClass, i64)> {
        slot.seats()
            .iter()
            .find_map(|seat| self.price_tenths(*seat).map(|price| (*seat, price)))
    }

    /// 按站站四列取一个席别的余票。
    pub fn count_for_slot(&self, slot: crate::seat::FareSlot) -> Option<&str> {
        slot.seats().iter().find_map(|seat| self.count(*seat))
    }
}

/// 解析公开票价接口的响应体。
///
/// 同时接受 `data` 为数组（正常）和对象（接口用 `message` 说明错误）两种形态。
pub fn parse_public_prices(body: &str) -> Result<PriceBoard> {
    let root: Value = serde_json::from_str(body)?;
    let http_status = root
        .get("httpstatus")
        .and_then(Value::as_i64)
        .unwrap_or_default() as i32;
    if http_status != 200 {
        return Err(Error::Api(api_message(&root)));
    }
    let Some(data) = root.get("data") else {
        return Err(Error::Api(api_message(&root)));
    };
    let Some(items) = data.as_array() else {
        return Err(Error::Api(api_message(data)));
    };
    let mut trains = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let dto = item
            .get("queryLeftNewDTO")
            .ok_or_else(|| Error::Parse(format!("第 {} 条缺少 queryLeftNewDTO", index + 1)))?;
        trains.push(OnlineTrain::from_dto(dto));
    }
    Ok(PriceBoard {
        http_status,
        trains,
    })
}

/// 接口的 `message` / `messages` / `data.message` 统一取成一句话。
fn api_message(value: &Value) -> String {
    for key in ["message", "messages"] {
        if let Some(message) = value.get(key) {
            match message {
                Value::String(text) => return text.clone(),
                Value::Array(items) => {
                    return items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("");
                }
                _ => {}
            }
        }
    }
    value
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("接口未返回数据")
        .to_owned()
}

/// 价格原文（角）→ 整数角；`--`、空串、0 都返回 `None`。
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
    use crate::seat::SeatClass;

    const SAMPLE: &str = r#"{
        "httpstatus": 200,
        "data": [
            {
                "queryLeftNewDTO": {
                    "train_no": "24000000G1",
                    "station_train_code": "G1",
                    "start_station_telecode": "VNP",
                    "start_station_name": "北京南",
                    "end_station_telecode": "AOH",
                    "end_station_name": "上海虹桥",
                    "from_station_telecode": "VNP",
                    "from_station_name": "北京南",
                    "to_station_telecode": "AOH",
                    "to_station_name": "上海虹桥",
                    "start_time": "06:30",
                    "arrive_time": "11:24",
                    "day_difference": "0",
                    "train_class_name": "高速动车",
                    "lishi": "04:54",
                    "start_train_date": "2026-12-03",
                    "seat_types": "O9M",
                    "from_station_no": "01",
                    "to_station_no": "09",
                    "note": "",
                    "yp_info": "abc",
                    "yp_ex": "def",
                    "ze_price": "55300",
                    "zy_price": "93300",
                    "swz_price": "174800",
                    "ze_num": "有",
                    "zy_num": "12",
                    "swz_num": "--"
                }
            }
        ]
    }"#;

    #[test]
    fn parses_public_prices() {
        let board = parse_public_prices(SAMPLE).unwrap();
        assert_eq!(board.http_status, 200);
        assert_eq!(board.trains.len(), 1);
        let train = board.find("g1").unwrap();
        assert_eq!(train.train_no, "24000000G1");
        assert_eq!(train.from_station_name, "北京南");
        assert_eq!(train.price_tenths(SeatClass::Ze), Some(55300));
        assert_eq!(train.price_yuan(SeatClass::Ze).as_deref(), Some("5530"));
        assert_eq!(train.price_yuan(SeatClass::Zy).as_deref(), Some("9330"));
        assert_eq!(train.price_yuan(SeatClass::Swz).as_deref(), Some("17480"));
        assert_eq!(train.count(SeatClass::Ze), Some("有"));
        assert_eq!(train.count(SeatClass::Swz), None);
        assert_eq!(
            train.price_for_slot(crate::seat::FareSlot::Hard),
            Some((SeatClass::Ze, 55300))
        );
        assert_eq!(
            train.price_for_slot(crate::seat::FareSlot::Soft),
            Some((SeatClass::Zy, 93300))
        );
        assert_eq!(
            train.count_for_slot(crate::seat::FareSlot::Hard),
            Some("有")
        );
        assert_eq!(
            train.price_for_slot(crate::seat::FareSlot::HardSleeper),
            None
        );
    }

    #[test]
    fn parses_half_yuan_prices() {
        assert_eq!(parse_tenths("17750"), Some(17750));
        assert_eq!(format_tenths(17750), "1775");
        assert_eq!(format_tenths(1775), "177.5");
        assert_eq!(format_tenths(385), "38.5");
        assert_eq!(parse_tenths("--"), None);
        assert_eq!(parse_tenths("0"), None);
    }

    #[test]
    fn reports_api_errors() {
        let error = parse_public_prices(r#"{"httpstatus":500,"messages":["系统忙","请稍后"]}"#)
            .unwrap_err();
        assert!(format!("{error}").contains("系统忙请稍后"));
        let error =
            parse_public_prices(r#"{"httpstatus":200,"data":{"message":"无车次"}}"#).unwrap_err();
        assert!(format!("{error}").contains("无车次"));
    }
}
