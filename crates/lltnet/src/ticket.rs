//! 12306 余票查询（`otn/leftTicket/query*`）的响应模型与解析。
//!
//! 这一层只做「JSON / 竖线串 → 结构体」和余票、价格换算，不发请求；HTTP 在
//! [`crate::Client`]。余票接口把每趟车压成一条 `|` 分隔的字符串，字段顺序由
//! 12306 前端决定，这里按字段名取值，不依赖硬编码下标；`yp_info_new` 里还带
//! 各席别的参考价（单位「角」，与本地票价表一致）。
//!
//! 接口的 `data.map` 是电报码 → 站名，解析时顺手补进 `from_station_name` 等字段；
//! `map` 里没有的站就原样保留电报码。字段顺序与 `yp_info_new` 的口径参考公开实现
//! （`Joooook/12306-mcp`、`php737/train-12306`），并用 2026-12 的实际响应核对过。

use std::collections::BTreeMap;

use llt_i18n::{Key, Locale, text};
use serde_json::Value;

use crate::error::{Error, Result, api_message, api_message_opt};
use crate::price::{TrainPrices, format_tenths, parse_tenths};
use crate::seat::{FareSlot, SeatClass};
use crate::train::{parse_clock, parse_duration};

/// 余票接口 `result` 数组的字段顺序（位置敏感，但只按名字取）。
///
/// 末尾还有几个 12306 新加的字段，这里不关心，遇到更长的行直接忽略。
const FIELD_NAMES: &[&str] = &[
    "secret_Sstr",
    "button_text_info",
    "train_no",
    "station_train_code",
    "start_station_telecode",
    "end_station_telecode",
    "from_station_telecode",
    "to_station_telecode",
    "start_time",
    "arrive_time",
    "lishi",
    "canWebBuy",
    "yp_info",
    "start_train_date",
    "train_seat_feature",
    "location_code",
    "from_station_no",
    "to_station_no",
    "is_support_card",
    "controlled_train_flag",
    "gg_num",
    "gr_num",
    "qt_num",
    "rw_num",
    "rz_num",
    "tz_num",
    "wz_num",
    "yb_num",
    "yw_num",
    "yz_num",
    "ze_num",
    "zy_num",
    "swz_num",
    "srrb_num",
    "yp_ex",
    "seat_types",
    "exchange_train_flag",
    "houbu_train_flag",
    "houbu_seat_limit",
    "yp_info_new",
    "40",
    "41",
    "42",
    "43",
    "44",
    "45",
    "dw_flag",
    "47",
    "stopcheckTime",
    "country_flag",
    "local_arrive_time",
    "local_start_time",
    "52",
    "bed_level_info",
    "seat_discount_info",
    "sale_time",
    "56",
];

/// 编译期查出字段名在 [`FIELD_NAMES`] 里的下标；名字写错会直接编译不过。
const fn field_index(key: &str) -> usize {
    let key = key.as_bytes();
    let mut index = 0;
    while index < FIELD_NAMES.len() {
        let name = FIELD_NAMES[index].as_bytes();
        if name.len() == key.len() {
            let mut offset = 0;
            while offset < key.len() && name[offset] == key[offset] {
                offset += 1;
            }
            if offset == key.len() {
                return index;
            }
        }
        index += 1;
    }
    panic!("FIELD_NAMES 里没有这个字段");
}

const F_SECRET_STR: usize = field_index("secret_Sstr");
const F_BUTTON_TEXT: usize = field_index("button_text_info");
const F_TRAIN_NO: usize = field_index("train_no");
const F_TRAIN_CODE: usize = field_index("station_train_code");
const F_START_TELECODE: usize = field_index("start_station_telecode");
const F_END_TELECODE: usize = field_index("end_station_telecode");
const F_FROM_TELECODE: usize = field_index("from_station_telecode");
const F_TO_TELECODE: usize = field_index("to_station_telecode");
const F_START_TIME: usize = field_index("start_time");
const F_ARRIVE_TIME: usize = field_index("arrive_time");
const F_LISHI: usize = field_index("lishi");
const F_CAN_WEB_BUY: usize = field_index("canWebBuy");
const F_START_TRAIN_DATE: usize = field_index("start_train_date");
const F_FROM_STATION_NO: usize = field_index("from_station_no");
const F_TO_STATION_NO: usize = field_index("to_station_no");
const F_SEAT_TYPES: usize = field_index("seat_types");
const F_YP_INFO: usize = field_index("yp_info");
const F_YP_EX: usize = field_index("yp_ex");
const F_YP_INFO_NEW: usize = field_index("yp_info_new");
const F_DW_FLAG: usize = field_index("dw_flag");
const F_SEAT_DISCOUNT_INFO: usize = field_index("seat_discount_info");

/// 与 [`SeatClass::ALL`] 同序的余票字段下标。
const COUNT_INDICES: [usize; 13] = [
    field_index("yz_num"),
    field_index("rz_num"),
    field_index("yw_num"),
    field_index("rw_num"),
    field_index("gr_num"),
    field_index("ze_num"),
    field_index("zy_num"),
    field_index("tz_num"),
    field_index("gg_num"),
    field_index("yb_num"),
    field_index("swz_num"),
    field_index("srrb_num"),
    field_index("wz_num"),
];

/// 一次余票查询的结果。
#[derive(Debug, Clone, Default)]
pub struct TicketBoard {
    /// 接口里的 `httpstatus`（通常 200）。
    pub http_status: i32,
    /// 接口里的 `data.map`：电报码 → 站名。
    pub station_names: BTreeMap<String, String>,
    /// 每趟车的余票与参考价。
    pub trains: Vec<OnlineTicket>,
}

impl TicketBoard {
    /// 按车次号（含字母前缀，如 `G1`）找一条，大小写不敏感。
    pub fn find(&self, code: &str) -> Option<&OnlineTicket> {
        self.trains
            .iter()
            .find(|train| train.code.eq_ignore_ascii_case(code))
    }

    /// 按**本地**车次号找一条：兼容本地数据的 `B` 后缀（`G532B`）与方向写法
    /// （`Z132/Z133`），见 [`crate::train::code_matches`]。
    pub fn find_matching(&self, local_code: &str) -> Option<&OnlineTicket> {
        self.trains
            .iter()
            .find(|train| crate::train::code_matches(local_code, &train.code))
    }
}

/// 一个席别的余票状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketAvailability {
    /// 有票，但接口只写「有」、不显示张数。
    Available,
    /// 具体剩余张数。
    Count(u32),
    /// 无票（接口写「无」）。
    SoldOut,
    /// 接口没给，或原文无法识别（`--`、`*`、候补等）。
    Unknown,
}

impl TicketAvailability {
    /// 是否有座（「有」或还有具体张数）。
    pub fn has_seat(self) -> bool {
        matches!(self, Self::Available | Self::Count(_))
    }

    /// 具体张数；「有」和无票都没有数字。
    pub fn count(self) -> Option<u32> {
        match self {
            Self::Count(count) => Some(count),
            Self::Available | Self::SoldOut | Self::Unknown => None,
        }
    }

    /// 按语言给出余票状态文案；具体张数原样给出数字。
    pub fn label(self, locale: Locale) -> String {
        match self {
            Self::Available => text(Key::LibAvailabilityAvailable, locale).to_owned(),
            Self::Count(count) => count.to_string(),
            Self::SoldOut => text(Key::LibAvailabilitySoldOut, locale).to_owned(),
            Self::Unknown => text(Key::LibAvailabilityUnknown, locale).to_owned(),
        }
    }
}

/// 12306 购票按钮对应的可售状态（从 `button_text_info` 解析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TicketAction {
    /// 可预订。
    Bookable,
    /// 暂停发售。
    Paused,
    /// 列车停运。
    Stopped,
    /// 当前不可购票。
    Unavailable,
}

impl TicketAction {
    /// 按语言给出按钮文案。
    pub fn label(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::Bookable => Key::LibTicketBookable,
            Self::Paused => Key::LibTicketPaused,
            Self::Stopped => Key::LibTicketStopped,
            Self::Unavailable => Key::LibTicketUnavailable,
        };
        text(key, locale)
    }
}

/// 余票接口里的一趟车。
#[derive(Debug, Clone, Default)]
pub struct OnlineTicket {
    /// 下单用的加密串（12306 的 `secretStr`）。
    pub secret_str: String,
    /// 按钮文案，例如「预订」「列车停运」。
    pub button_text: String,
    /// 12306 内部车次号（如 `24000000G1`）。
    pub train_no: String,
    /// 车次号（如 `G1`）。
    pub code: String,
    /// 始发站电报码。
    pub start_station_telecode: String,
    /// 始发站名（由 `data.map` 补全）。
    pub start_station_name: String,
    /// 终到站电报码。
    pub end_station_telecode: String,
    /// 终到站名（由 `data.map` 补全）。
    pub end_station_name: String,
    /// 查询区间的上车站电报码。
    pub from_station_telecode: String,
    /// 查询区间的上车站名（由 `data.map` 补全）。
    pub from_station_name: String,
    /// 查询区间的下车站电报码。
    pub to_station_telecode: String,
    /// 查询区间的下车站名（由 `data.map` 补全）。
    pub to_station_name: String,
    /// 发车时刻 `HH:MM`。
    pub start_time: String,
    /// 到达时刻 `HH:MM`（可能是 `24:xx`，表示次日）。
    pub arrive_time: String,
    /// 历时 `HH:MM`。
    pub lishi: String,
    /// 是否可购票（`Y` / `N` / `IS_TIME_NOT_BUY`）。
    pub can_web_buy: String,
    /// 发车日期 `yyyymmdd`。
    pub start_train_date: String,
    /// 上车站序号。
    pub from_station_no: String,
    /// 下车站序号。
    pub to_station_no: String,
    /// 可售席别代码串。
    pub seat_types: String,
    /// 原始 `yp_info`（压包余票串，保留给后续兼容用）。
    pub yp_info: String,
    /// 原始 `yp_ex`。
    pub yp_ex: String,
    /// 原始 `yp_info_new`（各席别的参考价 + 张数）。
    pub yp_info_new: String,
    /// 原始特色标签串（`dw_flag`，`#` 分隔）。
    pub dw_flag: String,
    /// 原始 `seat_discount_info`。
    pub seat_discount_info: String,
    /// 各席别的参考价，单位「角」（来自 `yp_info_new`）。
    pub prices: BTreeMap<SeatClass, i64>,
    /// 各席别的余票原文，键是席别。
    pub counts: BTreeMap<SeatClass, String>,
}

impl OnlineTicket {
    fn from_fields(fields: &[&str], names: &BTreeMap<String, String>) -> Self {
        let text = |index: usize| field_at(fields, index).to_owned();
        let station = |index: usize| {
            let code = field_at(fields, index);
            names.get(code).cloned().unwrap_or_else(|| code.to_owned())
        };
        let yp_info_new = text(F_YP_INFO_NEW);
        Self {
            secret_str: text(F_SECRET_STR),
            button_text: text(F_BUTTON_TEXT),
            train_no: text(F_TRAIN_NO),
            code: text(F_TRAIN_CODE),
            start_station_name: station(F_START_TELECODE),
            start_station_telecode: text(F_START_TELECODE),
            end_station_name: station(F_END_TELECODE),
            end_station_telecode: text(F_END_TELECODE),
            from_station_name: station(F_FROM_TELECODE),
            from_station_telecode: text(F_FROM_TELECODE),
            to_station_name: station(F_TO_TELECODE),
            to_station_telecode: text(F_TO_TELECODE),
            start_time: text(F_START_TIME),
            arrive_time: text(F_ARRIVE_TIME),
            lishi: text(F_LISHI),
            can_web_buy: text(F_CAN_WEB_BUY),
            start_train_date: text(F_START_TRAIN_DATE),
            from_station_no: text(F_FROM_STATION_NO),
            to_station_no: text(F_TO_STATION_NO),
            seat_types: text(F_SEAT_TYPES),
            yp_info: text(F_YP_INFO),
            yp_ex: text(F_YP_EX),
            prices: parse_yp_info_new(&yp_info_new),
            yp_info_new,
            dw_flag: text(F_DW_FLAG),
            seat_discount_info: text(F_SEAT_DISCOUNT_INFO),
            counts: counts_from(fields),
        }
    }

    /// 某席别的余票原文（空串 / `--` 视为无）。
    pub fn count(&self, seat: SeatClass) -> Option<&str> {
        self.counts
            .get(&seat)
            .map(String::as_str)
            .filter(|value| !value.is_empty() && *value != "--")
    }

    /// 某席别的余票状态。
    pub fn availability(&self, seat: SeatClass) -> TicketAvailability {
        let Some(raw) = self.count(seat) else {
            return TicketAvailability::Unknown;
        };
        match raw {
            "有" => TicketAvailability::Available,
            "无" => TicketAvailability::SoldOut,
            _ => raw
                .parse::<u32>()
                .map(TicketAvailability::Count)
                .unwrap_or(TicketAvailability::Unknown),
        }
    }

    /// 某席别的参考价，单位「角」（来自 `yp_info_new`；没有这个席别就没有价）。
    pub fn price_tenths(&self, seat: SeatClass) -> Option<i64> {
        self.prices.get(&seat).copied()
    }

    /// 某席别的参考价，格式化为元（如 `177.5`）。
    pub fn price_yuan(&self, seat: SeatClass) -> Option<String> {
        self.price_tenths(seat).map(format_tenths)
    }

    /// 发车钟点（当天分钟数），接口原文没法解析时 `None`。
    pub fn depart_minutes(&self) -> Option<i64> {
        parse_clock(&self.start_time)
    }

    /// 到达钟点（当天分钟数）；跨了几天看 [`OnlineTicket::arrive_day`]。
    pub fn arrive_minutes(&self) -> Option<i64> {
        parse_clock(&self.arrive_time)
    }

    /// 查询区间的历时（分钟）。
    ///
    /// 优先用接口给的 `lishi`（长交路可能超过 24 小时）；它缺了才用发 / 到钟点推，
    /// 到达早于发车就是跨零点、补一天。
    pub fn duration_minutes(&self) -> Option<i64> {
        if let Some(minutes) = parse_duration(&self.lishi) {
            return Some(minutes);
        }
        let depart = self.depart_minutes()?;
        let arrive = self.arrive_minutes()?;
        Some(if arrive >= depart {
            arrive - depart
        } else {
            arrive + 24 * 60 - depart
        })
    }

    /// 到达是发车后第几天（1 起，与本地数据的 `arrive_day` 同口径）。
    ///
    /// 历时推不出来时算 1：毫不犹豫地把一趟车标成「次日到达」比不标更糟。
    pub fn arrive_day(&self) -> i64 {
        let depart = self.depart_minutes().unwrap_or(0);
        let Some(duration) = self.duration_minutes() else {
            return 1;
        };
        1 + (depart + duration).div_euclid(24 * 60)
    }

    /// 用细分票价接口的结果补上 `yp_info_new` 里缺的席别价，返回补了几个。
    ///
    /// 只补缺、不覆盖：`yp_info_new` 是同一份查询里的实时价，两边不一致时以它为准。
    /// 该车次当天不开行 / 区间不对时细分票价接口会回空表，这时什么也不改。
    pub fn merge_prices(&mut self, prices: &TrainPrices) -> usize {
        let mut added = 0;
        for (seat, tenths) in &prices.prices {
            if self.prices.contains_key(seat) {
                continue;
            }
            self.prices.insert(*seat, *tenths);
            added += 1;
        }
        added
    }

    /// 按站站四列取一个席别的余票原文。
    pub fn count_for_slot(&self, slot: FareSlot) -> Option<&str> {
        slot.seats().iter().find_map(|seat| self.count(*seat))
    }

    /// 按站站四列取一个席别的参考价，返回命中的席别与「角」价。
    pub fn price_for_slot(&self, slot: FareSlot) -> Option<(SeatClass, i64)> {
        slot.seats()
            .iter()
            .find_map(|seat| self.price_tenths(*seat).map(|price| (*seat, price)))
    }

    /// 从 12306 的按钮文案解析可售状态。
    ///
    /// 中文 `contains` 只用于**内部识别接口原文**，展示一律走 [`TicketAction::label`]。
    pub fn action(&self) -> TicketAction {
        if self.button_text.contains("停运") {
            return TicketAction::Stopped;
        }
        if self.button_text.contains("暂停") || self.button_text.contains("运行图调整") {
            return TicketAction::Paused;
        }
        if self.button_text.contains("预订") || self.can_buy() {
            return TicketAction::Bookable;
        }
        TicketAction::Unavailable
    }

    /// 这趟车是否正常开行 / 在售（暂停发售与停运的不算）。
    pub fn is_running(&self) -> bool {
        !matches!(self.action(), TicketAction::Paused | TicketAction::Stopped)
    }

    /// 当前是否可以购票。
    pub fn can_buy(&self) -> bool {
        self.can_web_buy.eq_ignore_ascii_case("Y")
    }
}

/// 解析余票接口的响应体。
///
/// 接受 `data` 为对象（正常）和字符串（接口用文字说明错误）两种形态；
/// 字段不足、车次号为空的占位行会被跳过，整份响应仍然算成功。
pub fn parse_left_tickets(body: &str) -> Result<TicketBoard> {
    let root: Value = serde_json::from_str(body)?;
    let http_status = root
        .get("httpstatus")
        .and_then(Value::as_i64)
        .unwrap_or_default() as i32;
    if http_status != 0 && http_status != 200 {
        return Err(Error::Api(api_message(&root, no_tickets())));
    }
    if root.get("status").and_then(Value::as_bool) == Some(false) {
        return Err(Error::Api(api_message(&root, no_tickets())));
    }
    let Some(data_value) = root.get("data") else {
        return Err(Error::Api(api_message(&root, no_tickets())));
    };
    let Some(data) = data_value.as_object() else {
        let text = data_value
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        return Err(match text {
            Some(text) => Error::Api(text.to_owned()),
            None => Error::Api(api_message(&root, no_tickets())),
        });
    };
    let mut station_names = BTreeMap::new();
    if let Some(map) = data.get("map").and_then(Value::as_object) {
        for (code, name) in map {
            if let Some(name) = name.as_str() {
                station_names.insert(code.clone(), name.to_owned());
            }
        }
    }
    let Some(rows) = data.get("result").and_then(Value::as_array) else {
        // 说明有时挂在 `data` 上（`data` 是对象但没 `result`），两处都看一眼。
        let message =
            api_message_opt(data_value).unwrap_or_else(|| api_message(&root, no_tickets()));
        return Err(Error::Api(message));
    };
    let mut trains = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(row) = row.as_str() else { continue };
        let fields: Vec<&str> = row.split('|').collect();
        // 余票字段排到第 33 位（下标）；更短的行连席别都取不全，直接跳过。
        if fields.len() < 34 || field_at(&fields, F_TRAIN_CODE).is_empty() {
            continue;
        }
        trains.push(OnlineTicket::from_fields(&fields, &station_names));
    }
    Ok(TicketBoard {
        http_status,
        station_names,
        trains,
    })
}

/// 从 `otn/leftTicket/init` 页面里取余票查询路径。
///
/// 页面里有 `var CLeftTicketUrl = 'leftTicket/queryG';`，12306 会不定期换后缀
/// （`queryG` / `queryZ` / …），所以每次查询前都从 init 页现取。返回值统一成
/// 不带 `/otn/` 前缀的形式，拼 URL 时再接回 `{base}/otn/`。
pub fn parse_left_ticket_path(html: &str) -> Result<String> {
    let marker = "CLeftTicketUrl";
    let start = html
        .find(marker)
        .ok_or_else(|| Error::Parse("CLeftTicketUrl marker not found in init page".to_owned()))?;
    let rest = &html[start + marker.len()..];
    let equals = rest
        .find('=')
        .ok_or_else(|| Error::Parse("CLeftTicketUrl has no '='".to_owned()))?;
    let rest = &rest[equals + 1..];
    let quote_at = rest
        .find(['\'', '"'])
        .ok_or_else(|| Error::Parse("CLeftTicketUrl value is not quoted".to_owned()))?;
    let quote = rest[quote_at..].chars().next().unwrap_or('\'');
    let rest = &rest[quote_at + quote.len_utf8()..];
    let end = rest
        .find(quote)
        .ok_or_else(|| Error::Parse("CLeftTicketUrl quote is not closed".to_owned()))?;
    let path = rest[..end].trim().trim_start_matches('/');
    let path = path.strip_prefix("otn/").unwrap_or(path);
    if path.is_empty() {
        return Err(Error::Parse("CLeftTicketUrl is empty".to_owned()));
    }
    Ok(path.to_owned())
}

/// 从余票响应里取 12306 的「换路径」提示（`c_url`）。
///
/// 12306 换查询后缀时，`leftTicket/query*` 不返回余票，而是先回
/// `{"c_url":"leftTicket/queryZ","status":false}`；同一时刻 init 页面上的
/// `CLeftTicketUrl` 往往还是旧的，所以光靠 [`parse_left_ticket_path`] 兜不住，
/// 得按这条提示再发一次。
///
/// 只认 `leftTicket/query` + 至多 3 个大写字母后缀。这个值要拿去拼 URL，不能顺着
/// 响应把请求发到任意路径上：换域、`..`、带查询串、带 `/otn/` 之外前缀的一律丢弃，
/// 返回 `None` 让调用方按原来的解析错误上报。
pub fn parse_rotated_ticket_path(body: &str) -> Option<String> {
    let root: Value = serde_json::from_str(body).ok()?;
    let raw = root.get("c_url")?.as_str()?.trim();
    let path = raw.trim_start_matches('/');
    let path = path.strip_prefix("otn/").unwrap_or(path);
    let suffix = path.strip_prefix("leftTicket/query")?;
    if suffix.len() > 3 || !suffix.chars().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    Some(path.to_owned())
}

/// 解析 `yp_info_new`：每 10 个字符一段，格式是「席别码 + 5 位价格 + 4 位张数」。
///
/// 价格单位「角」，与 [`crate::parse_tenths`] 一致；张数 ≥ 3000 是 12306 前端的
/// 魔数，表示这一段其实是「无座」。同一个席别出现多次时保留第一次的价格。
pub fn parse_yp_info_new(raw: &str) -> BTreeMap<SeatClass, i64> {
    let mut prices = BTreeMap::new();
    let (chunks, _) = raw.as_bytes().as_chunks::<10>();
    for chunk in chunks {
        let Ok(chunk) = std::str::from_utf8(chunk) else {
            continue;
        };
        let (Some(code), Some(price), Some(count)) =
            (chunk.get(..1), chunk.get(1..6), chunk.get(6..10))
        else {
            continue;
        };
        let Ok(count) = count.parse::<u32>() else {
            continue;
        };
        // 3000 及以上是 12306 用「无座」占位的老魔数，此时席别一律算无座。
        let seat = if count >= 3000 {
            SeatClass::Wz
        } else {
            let Some(seat) = SeatClass::from_code(code) else {
                continue;
            };
            seat
        };
        let Some(price) = parse_tenths(price) else {
            continue;
        };
        prices.entry(seat).or_insert(price);
    }
    prices
}

/// 按字段下标取值；行比字段表短时返回空串。
fn field_at<'a>(fields: &[&'a str], index: usize) -> &'a str {
    fields.get(index).copied().unwrap_or_default()
}

/// 从一条车次行里取各席别余票原文。
fn counts_from(fields: &[&str]) -> BTreeMap<SeatClass, String> {
    let mut counts = BTreeMap::new();
    for (&seat, &index) in SeatClass::ALL.iter().zip(COUNT_INDICES.iter()) {
        let raw = field_at(fields, index).trim();
        if !raw.is_empty() {
            counts.insert(seat, raw.to_owned());
        }
    }
    counts
}

/// 余票接口什么也没说时的兜底文案（规范中文取自 `Lib*` 模板）。
fn no_tickets() -> &'static str {
    text(Key::LibErrorNoTickets, Locale::ZhCn)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用 59 个字段拼一条车次行；只填测试要看的格子，其余留空。
    fn sample_row() -> String {
        let mut fields = vec![""; 59];
        fields[0] = "secret";
        fields[1] = "预订";
        fields[2] = "24000000G10L";
        fields[3] = "G1";
        fields[4] = "VNP";
        fields[5] = "AOH";
        fields[6] = "VNP";
        fields[7] = "AOH";
        fields[8] = "06:30";
        fields[9] = "11:24";
        fields[10] = "04:54";
        fields[11] = "Y";
        fields[12] = "yp";
        fields[13] = "20261212";
        fields[16] = "01";
        fields[17] = "07";
        fields[26] = "无";
        fields[30] = "有";
        fields[31] = "有";
        fields[32] = "无";
        fields[34] = "90M0O0W0";
        fields[35] = "9MOO";
        fields[39] = "9199500000M100500021O059800021O059803000";
        fields[46] = "0#1#Q03#0#z#0#z#z#102";
        fields[54] = "90072M0079O0076W0076";
        fields.join("|")
    }

    fn sample_body() -> String {
        let row = sample_row();
        format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"],"map":{{"VNP":"北京南","AOH":"上海虹桥"}}}}}}"#
        )
    }

    /// 编译期字段下标必须与字段名表逐项对上，否则读到的都是错位字段。
    #[test]
    fn field_indices_match_field_names() {
        for (index, name) in FIELD_NAMES.iter().enumerate() {
            assert_eq!(field_index(name), index, "{name}");
        }
        for (&seat, &index) in SeatClass::ALL.iter().zip(COUNT_INDICES.iter()) {
            assert_eq!(
                FIELD_NAMES[index],
                seat.count_key(),
                "{}",
                seat.label(Locale::ZhCn)
            );
        }
    }

    #[test]
    fn parses_left_tickets() {
        let board = parse_left_tickets(&sample_body()).unwrap();
        assert_eq!(board.http_status, 200);
        assert_eq!(
            board.station_names.get("VNP").map(String::as_str),
            Some("北京南")
        );
        let train = board.find("g1").unwrap();
        assert_eq!(train.train_no, "24000000G10L");
        assert_eq!(train.code, "G1");
        assert_eq!(train.from_station_name, "北京南");
        assert_eq!(train.to_station_name, "上海虹桥");
        assert_eq!(train.start_station_name, "北京南");
        assert_eq!(train.end_station_name, "上海虹桥");
        assert_eq!(train.start_time, "06:30");
        assert_eq!(train.arrive_time, "11:24");
        assert_eq!(train.start_train_date, "20261212");
        assert!(train.is_running());
        assert!(train.can_buy());

        assert_eq!(train.count(SeatClass::Ze), Some("有"));
        assert_eq!(train.count(SeatClass::Swz), Some("无"));
        assert_eq!(train.count(SeatClass::Yw), None);
        assert_eq!(
            train.availability(SeatClass::Ze),
            TicketAvailability::Available
        );
        assert_eq!(
            train.availability(SeatClass::Swz),
            TicketAvailability::SoldOut
        );
        assert_eq!(
            train.availability(SeatClass::Yw),
            TicketAvailability::Unknown
        );

        assert_eq!(train.price_tenths(SeatClass::Swz), Some(19950));
        assert_eq!(train.price_tenths(SeatClass::Zy), Some(10050));
        assert_eq!(train.price_tenths(SeatClass::Ze), Some(5980));
        assert_eq!(train.price_yuan(SeatClass::Swz).as_deref(), Some("1995"));
        assert_eq!(train.price_yuan(SeatClass::Ze).as_deref(), Some("598"));
        assert_eq!(
            train.price_for_slot(FareSlot::Hard),
            Some((SeatClass::Ze, 5980))
        );
        assert_eq!(
            train.price_for_slot(FareSlot::Soft),
            Some((SeatClass::Zy, 10050))
        );
        assert_eq!(train.price_for_slot(FareSlot::HardSleeper), None);
        assert_eq!(train.count_for_slot(FareSlot::Hard), Some("有"));
    }

    #[test]
    fn numeric_and_missing_counts_are_distinguished() {
        let mut fields = vec![""; 59];
        fields[3] = "K1";
        fields[6] = "VNP";
        fields[30] = "12";
        fields[31] = "--";
        let row = fields.join("|");
        let board = parse_left_tickets(&format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"]}}}}"#
        ))
        .unwrap();
        let train = &board.trains[0];
        // `map` 缺失时站名回落到电报码。
        assert_eq!(train.from_station_name, "VNP");
        assert_eq!(
            train.availability(SeatClass::Ze),
            TicketAvailability::Count(12)
        );
        assert!(train.availability(SeatClass::Ze).has_seat());
        assert_eq!(
            train.availability(SeatClass::Zy),
            TicketAvailability::Unknown
        );
        assert_eq!(
            train.availability(SeatClass::Yz),
            TicketAvailability::Unknown
        );
    }

    /// 历时与跨天：接口给了 `lishi` 就用它；只给钟点时按「到达早于发车 = 跨零点」推。
    ///
    /// 这两个口径以前在界面里各写一份，跨天算错过一次，所以钉在这里。
    #[test]
    fn duration_and_arrive_day_follow_lishi_then_clock() {
        let train = |start: &str, arrive: &str, lishi: &str| {
            let mut fields = vec![""; 59];
            fields[3] = "T1";
            fields[6] = "VNP";
            fields[8] = start;
            fields[9] = arrive;
            fields[10] = lishi;
            let row = fields.join("|");
            parse_left_tickets(&format!(
                r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"]}}}}"#
            ))
            .unwrap()
            .trains
            .remove(0)
        };

        // 同日：06:30 → 11:24。
        let day = train("06:30", "11:24", "04:54");
        assert_eq!(day.depart_minutes(), Some(390));
        assert_eq!(day.arrive_minutes(), Some(684));
        assert_eq!(day.duration_minutes(), Some(294));
        assert_eq!(day.arrive_day(), 1);

        // 跨零点：20:00 → 次日 02:30，`lishi` 是 06:30。
        let night = train("20:00", "02:30", "06:30");
        assert_eq!(night.duration_minutes(), Some(390));
        assert_eq!(night.arrive_day(), 2);

        // 没有 `lishi`：用钟点推，到达早于发车就是跨天。
        let inferred = train("20:00", "02:30", "");
        assert_eq!(inferred.duration_minutes(), Some(390));
        assert_eq!(inferred.arrive_day(), 2);

        // 历时超过一天（长交路）按 `lishi` 走，不从钟点硬推。
        let long = train("10:00", "12:10", "26:10");
        assert_eq!(long.duration_minutes(), Some(1570));
        assert_eq!(long.arrive_day(), 2);

        // 时刻全都解析不了：不猜，算当天到达。
        let blank = train("", "", "");
        assert_eq!(blank.duration_minutes(), None);
        assert_eq!(blank.arrive_day(), 1);
    }

    #[test]
    fn parses_yp_info_new_and_no_seat_magic() {
        let prices = parse_yp_info_new("9199500000M100500021O059800021O059803000");
        assert_eq!(prices.get(&SeatClass::Swz), Some(&19950));
        assert_eq!(prices.get(&SeatClass::Zy), Some(&10050));
        assert_eq!(prices.get(&SeatClass::Ze), Some(&5980));
        // 张数 3000 的那一段是无座，价格沿用二等座。
        assert_eq!(prices.get(&SeatClass::Wz), Some(&5980));
        assert_eq!(prices.len(), 4);

        // 未知席别、截断的段、零价都不收。
        assert!(parse_yp_info_new("H123450001").is_empty());
        assert!(parse_yp_info_new("M10050002").is_empty());
        assert!(!parse_yp_info_new("M000000021").contains_key(&SeatClass::Zy));
    }

    /// 12/28 后 K/T 属于动车组：12306 只给 M/O/9 席别码，四列要落在二等/一等座上。
    /// 两种席别同时在时动车席别优先（普速数据仍拿得到硬座 / 软座）。
    #[test]
    fn emu_seat_codes_win_over_legacy_seats() {
        let prices = parse_yp_info_new("M011300021O007100021O007103000");
        let ticket = OnlineTicket {
            prices,
            ..Default::default()
        };
        assert_eq!(
            ticket.price_for_slot(FareSlot::Hard),
            Some((SeatClass::Ze, 710))
        );
        assert_eq!(
            ticket.price_for_slot(FareSlot::Soft),
            Some((SeatClass::Zy, 1130))
        );
        assert_eq!(ticket.price_for_slot(FareSlot::HardSleeper), None);

        let mut prices = BTreeMap::new();
        prices.insert(SeatClass::Ze, 710);
        prices.insert(SeatClass::Yz, 505);
        let ticket = OnlineTicket {
            prices,
            ..Default::default()
        };
        assert_eq!(
            ticket.price_for_slot(FareSlot::Hard),
            Some((SeatClass::Ze, 710))
        );
    }

    #[test]
    fn reports_api_errors() {
        let error =
            parse_left_tickets(r#"{"status":false,"messages":["系统忙","请稍后"]}"#).unwrap_err();
        assert!(format!("{error}").contains("系统忙请稍后"));
        let error = parse_left_tickets(r#"{"httpstatus":500,"status":true}"#).unwrap_err();
        assert!(format!("{error}").contains("接口未返回余票数据"));
        let error = parse_left_tickets(r#"{"status":true,"data":"无票"}"#).unwrap_err();
        assert!(format!("{error}").contains("无票"));
    }

    #[test]
    fn skips_short_and_nameless_rows() {
        let body = r#"{"httpstatus":200,"status":true,"data":{"result":[
            "too|short",
            "a|b|c||VNP|AOH",
            "secret|预订|24000000K1|K1|VNP|AOH|VNP|AOH|06:30|11:24|04:54|Y|yp|20261212"
        ]}}"#;
        let board = parse_left_tickets(body).unwrap();
        assert!(board.trains.is_empty());

        let body = r#"{"httpstatus":200,"status":true,"data":{"result":[]}}"#;
        let board = parse_left_tickets(body).unwrap();
        assert!(board.trains.is_empty());
        assert_eq!(board.http_status, 200);
    }

    #[test]
    fn parses_query_path_from_init_page() {
        let html = "var CLeftTicketUrl = 'leftTicket/queryG';";
        assert_eq!(parse_left_ticket_path(html).unwrap(), "leftTicket/queryG");
        assert_eq!(
            parse_left_ticket_path(r#"var CLeftTicketUrl='/otn/leftTicket/queryZ';"#).unwrap(),
            "leftTicket/queryZ"
        );
        assert_eq!(
            parse_left_ticket_path("var CLeftTicketUrl = \"leftTicket/queryA\"").unwrap(),
            "leftTicket/queryA"
        );
        assert!(parse_left_ticket_path("<html>没有路径</html>").is_err());
    }

    #[test]
    fn parses_rotated_path() {
        // 换后缀时的真实形状：没有 data，只有 c_url 和 status=false。
        let body = r#"{"c_url":"leftTicket/queryZ","status":false,"messages":[]}"#;
        assert_eq!(
            parse_rotated_ticket_path(body).as_deref(),
            Some("leftTicket/queryZ")
        );
        assert_eq!(
            parse_rotated_ticket_path(r#"{"c_url":"/otn/leftTicket/queryX"}"#).as_deref(),
            Some("leftTicket/queryX")
        );

        // c_url 会拿去拼 URL：只认 leftTicket/query + 大写后缀，别的一律不要。
        for hostile in [
            r#"{"c_url":"https://example.com/leftTicket/queryZ"}"#,
            r#"{"c_url":"leftTicket/query/../../cdm/query"}"#,
            r#"{"c_url":"leftTicket/queryZ?x=1"}"#,
            r#"{"c_url":"leftTicket/queryZZZZ"}"#,
            r#"{"c_url":"leftTicket/queryz"}"#,
            r#"{"c_url":"lcquery/queryG"}"#,
            r#"{"c_url":""}"#,
            r#"{"c_url":42}"#,
        ] {
            assert_eq!(parse_rotated_ticket_path(hostile), None, "{hostile}");
        }

        // 正常余票响应、非 JSON 都不算换路径。
        assert_eq!(parse_rotated_ticket_path(&sample_body()), None);
        assert_eq!(parse_rotated_ticket_path("<html></html>"), None);
    }

    /// 12306 用按钮文案表示停运 / 暂停发售；这些车次不该算正常开行。
    #[test]
    fn paused_and_suspended_trains_are_not_running() {
        let ticket = |button: &str| OnlineTicket {
            code: "G1057".to_owned(),
            button_text: button.to_owned(),
            ..Default::default()
        };
        assert!(ticket("预订").is_running());
        assert_eq!(ticket("预订").action(), TicketAction::Bookable);
        assert!(!ticket("列车停运").is_running());
        assert_eq!(ticket("列车停运").action(), TicketAction::Stopped);
        assert!(!ticket("列车运行图调整,暂停发售").is_running());
        assert_eq!(
            ticket("列车运行图调整,暂停发售").action(),
            TicketAction::Paused
        );
        assert_eq!(ticket("").action(), TicketAction::Unavailable);
        assert_eq!(TicketAction::Paused.label(Locale::ZhCn), "暂停发售");
        assert_eq!(TicketAction::Paused.label(Locale::En), "Sales paused");
        assert_eq!(TicketAvailability::Available.label(Locale::En), "Available");
        assert_eq!(TicketAvailability::Count(12).label(Locale::En), "12");
    }
}
