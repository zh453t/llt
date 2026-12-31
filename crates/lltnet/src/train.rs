//! 12306 车次搜索（`search/v1/train/search`）与在线时刻表（`otn/queryTrainInfo`）。
//!
//! 只在「离线库里没有这趟车」时用它兜底：先按车次号搜出 `train_no`，再拉整趟停站。
//! 这一层只做「JSON → 结构体」，不发请求；HTTP 在 [`crate::Client`]。
//!
//! 接口给的东西有限：站名、到点、开点、跨天天数、车型名。里程 / 站台 / 餐车 / 票价
//! 都没有，所以调用方不要拿这份数据去顶替本地表——它只够画一张「停站 + 时刻」。

use llt_i18n::{Key, Locale, text as i18n_text};
use serde_json::Value;

use crate::error::{Error, Result, api_message_opt};

/// `search/v1/train/search` 里与车次号完全一致的那一条。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrainMatch {
    /// 车次号（如 `V3472`）。
    pub code: String,
    /// 12306 内部车次号（如 `56000V347200`），查时刻表要用它。
    pub train_no: String,
    /// 始发站名。
    pub from: String,
    /// 终到站名。
    pub to: String,
    /// 接口回显的日期（`yyyymmdd`）。
    pub date: String,
}

/// 在线时刻表的一个停站。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OnlineStop {
    /// 站名。
    pub station: String,
    /// 该站显示的车次号（途中改号时和查询词不同）。
    pub code: String,
    /// 到达时刻 `HH:MM`；始发站没有（接口原文是 `----`）。
    pub arrive: Option<String>,
    /// 发车时刻 `HH:MM`；终到站没有。
    pub depart: Option<String>,
    /// 停留分钟数；首末站或时刻缺失时为 `None`。跨零点的停留按「加一天」算。
    pub dwell_min: Option<i64>,
    /// 始发后第几天（1 起，来自 `arrive_day_diff` + 1）。
    pub day: i64,
    /// 接口的「当日到达 / 次日到达」原文，给悬停用。
    pub day_text: String,
}

impl OnlineStop {
    /// 到达时刻换算成「始发当天 0 点起」的分钟数（跨天已累加）；缺时刻时 `None`。
    ///
    /// 按本地数据的口径：累计分钟 = `(day - 1) * 1440 + 钟点`。
    pub fn arrive_minutes(&self) -> Option<i64> {
        cumulative_minutes(self.arrive.as_deref()?, self.day)
    }

    /// 发车时刻的累计分钟数（同上）。
    pub fn depart_minutes(&self) -> Option<i64> {
        cumulative_minutes(self.depart.as_deref()?, self.day)
    }
}

/// 一趟车的在线时刻表。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrainTimetable {
    /// 12306 内部车次号。
    pub train_no: String,
    /// 车型名（如「快速」）；接口每行都带、可能为空。
    pub class_name: String,
    /// 停站，按站序排列。
    pub stops: Vec<OnlineStop>,
}

impl TrainTimetable {
    /// 始发站。
    pub fn first(&self) -> Option<&OnlineStop> {
        self.stops.first()
    }

    /// 终到站。
    pub fn last(&self) -> Option<&OnlineStop> {
        self.stops.last()
    }

    /// 全程跨几天（末站的 `arrive_day_diff` + 1）；空表返回 0。
    pub fn days(&self) -> i64 {
        self.stops.last().map_or(0, |stop| stop.day)
    }
}

/// 解析车次搜索的响应：只认与 `code` 完全一致的那条（接口是模糊的，
/// `G1` 会把 `G10 / G11 …` 一起返回）。
pub fn parse_train_search(body: &str, code: &str) -> Result<TrainMatch> {
    let wanted = code.trim();
    if wanted.is_empty() {
        return Err(Error::Config(
            i18n_text(Key::LibErrorConfigMissingTrainCode, Locale::ZhCn).to_owned(),
        ));
    }
    let root: Value = serde_json::from_str(body)?;
    let items = root.get("data").and_then(Value::as_array);
    for item in items.into_iter().flatten() {
        let found = text(item, "station_train_code");
        if found.eq_ignore_ascii_case(wanted) {
            return Ok(TrainMatch {
                code: found,
                train_no: text(item, "train_no"),
                from: text(item, "from_station"),
                to: text(item, "to_station"),
                date: text(item, "date"),
            });
        }
    }
    Err(Error::Api(
        i18n_text(Key::LibErrorTrainNotFound, Locale::ZhCn).replace("{code}", wanted),
    ))
}

/// 解析在线时刻表的响应。
///
/// 当日不开行时接口返回 `data.data: null`，这里当成「没有时刻表」报出去——
/// 空表和失败对界面是同一件事，都会回落成「没有这趟车」。
pub fn parse_train_timetable(body: &str) -> Result<TrainTimetable> {
    let root: Value = serde_json::from_str(body)?;
    if let Some(message) = api_message_opt(&root) {
        return Err(Error::Api(message));
    }
    let rows = root
        .get("data")
        .and_then(|data| data.get("data"))
        .and_then(Value::as_array);
    let Some(rows) = rows.filter(|rows| !rows.is_empty()) else {
        return Err(Error::Api(
            i18n_text(Key::LibErrorNoTimetable, Locale::ZhCn).to_owned(),
        ));
    };
    let mut timetable = TrainTimetable::default();
    for row in rows {
        let stop = OnlineStop {
            station: text(row, "station_name"),
            code: text(row, "station_train_code"),
            arrive: clock(row, "arrive_time"),
            depart: clock(row, "start_time"),
            dwell_min: None,
            day: text(row, "arrive_day_diff").parse::<i64>().unwrap_or(0) + 1,
            day_text: text(row, "arrive_day_str"),
        };
        if timetable.class_name.is_empty() {
            timetable.class_name = text(row, "train_class_name");
        }
        timetable.stops.push(OnlineStop {
            dwell_min: dwell_minutes(&stop),
            ..stop
        });
    }
    Ok(timetable)
}

/// 本地车次号末尾的方案后缀（`B` / `C` / `D` / `E`）是本地数据的标记，12306 只认基础号。
///
/// 后缀只在车次号主体（含数字）后面出现：`G532B` / `G1015C` / `Y8125D` 都去掉末尾字母，
/// `G1` / `1461` 这类本来没有后缀的原样保留。
pub fn base_code(code: &str) -> &str {
    let code = code.trim();
    let bytes = code.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1].is_ascii_alphabetic() {
        end -= 1;
    }
    if end < bytes.len() && bytes[..end].iter().any(u8::is_ascii_digit) {
        &code[..end]
    } else {
        code
    }
}

/// 本地车次号与 12306 返回的车次号是不是同一趟。
///
/// 本地库有几种与 12306 不同的写法：
/// - 方案后缀：`G532B` / `G1015C` 对应 12306 的 `G532` / `G1015`；
/// - 方向写法：`Z132/Z133` 是同一趟车两个方向，12306 只返回其中一条；
/// - 大小写：统一按不敏感比较。
///
/// `local` 与 `online` 两侧的末尾后缀都会去掉（本地同时写了 `C5225/C5228B` 这种）。
pub fn code_matches(local: &str, online: &str) -> bool {
    let online = base_code(online);
    if online.is_empty() {
        return false;
    }
    local
        .split('/')
        .map(base_code)
        .any(|part| !part.is_empty() && part.eq_ignore_ascii_case(online))
}

/// 本地记录 → 12306 接口能认的**单个**车次号。
///
/// 本地可能写 `Z132/Z133`（方向）或 `G532B` / `G1015C`（带方案后缀），这两种 12306 都不认：
/// 取 `/` 前第一段、去掉末尾方案后缀。列车状态这类只能问一个车次号的接口用它。
pub fn query_code(code: &str) -> &str {
    base_code(code.split('/').next().unwrap_or_default())
}

/// 停留分钟数：两个时刻都有、且发车不早于到达（早于就是跨零点，加一天）。
fn dwell_minutes(stop: &OnlineStop) -> Option<i64> {
    let arrive = parse_clock(stop.arrive.as_deref()?)?;
    let depart = parse_clock(stop.depart.as_deref()?)?;
    let span = if depart >= arrive {
        depart - arrive
    } else {
        depart + 24 * 60 - arrive
    };
    // 首末站的两个时刻相同（接口给的是同一份数据），没有停留可言。
    (span > 0).then_some(span)
}

/// `HH:MM` → 当天分钟数；`----` / `--` / 空串与越界的钟点都算「没有」。
///
/// 12306 的时刻字段有两种空值写法，余票行与时刻表都会碰到，所以放在这里共用。
pub fn parse_clock(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() || text.starts_with("--") {
        return None;
    }
    let (hour, minute) = text.split_once(':')?;
    let hour: i64 = hour.trim().parse().ok()?;
    let minute: i64 = minute.trim().parse().ok()?;
    (0..24).contains(&hour).then(|| hour * 60 + minute)
}

/// 历时原文 → 分钟。
///
/// 接口里是 `HH:MM` 形状，但**小时可以 ≥ 24**（长交路会出现 `26:10`），所以不能只收
/// 两位数小时；空值 / 非数字返回 `None`。
pub fn parse_duration(text: &str) -> Option<i64> {
    let text = text.trim();
    let (hour, minute) = text.split_once(':')?;
    let hour: i64 = hour.trim().parse().ok()?;
    let minute: i64 = minute.trim().parse().ok()?;
    (hour >= 0 && (0..60).contains(&minute)).then_some(hour * 60 + minute)
}

/// `(day - 1) * 1440 + 钟点`：本地数据与界面都用这个累计口径。
fn cumulative_minutes(clock: &str, day: i64) -> Option<i64> {
    let minute = parse_clock(clock)?;
    Some((day.max(1) - 1) * 24 * 60 + minute)
}

/// 时刻字段：`----` / 空串都算「没有」。
fn clock(row: &Value, key: &str) -> Option<String> {
    let value = text(row, key);
    let value = value.trim();
    (!value.is_empty() && value != "----" && value != "--").then(|| value.to_owned())
}

fn text(row: &Value, key: &str) -> String {
    row.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实际响应裁过：`keyword=G1&date=20261210` 是模糊搜索，`G1` 混在里面。
    const SEARCH: &str = r#"{
        "data": [
            {"date":"20261210","from_station":"北京南","station_train_code":"G10","to_station":"上海虹桥","total_num":"7","train_no":"5l00000G1010"},
            {"date":"20261210","from_station":"北京南","station_train_code":"G1","to_station":"上海虹桥","total_num":"7","train_no":"24000000G10L"}
        ],
        "status": true,
        "errorMsg": ""
    }"#;

    /// 实际响应裁到 3 站：始发站的 `arrive_time`、终到站的 `start_time` 都是 `----`。
    const TIMETABLE: &str = r#"{
        "status": true,
        "httpstatus": 200,
        "data": {"data": [
            {"station_name":"杭州","station_train_code":"V3472","arrive_time":"----","start_time":"19:09","arrive_day_diff":"0","arrive_day_str":"当日到达","train_class_name":"快速","is_start":"Y","station_no":"01"},
            {"station_name":"海宁","station_train_code":"V3472","arrive_time":"19:50","start_time":"19:53","arrive_day_diff":"0","arrive_day_str":"当日到达","train_class_name":null,"station_no":"02"},
            {"station_name":"连云港东","station_train_code":"V3472","arrive_time":"23:40","start_time":"----","arrive_day_diff":"0","arrive_day_str":"当日到达","station_no":"03"}
        ]}
    }"#;

    #[test]
    fn search_picks_the_exact_code() {
        let hit = parse_train_search(SEARCH, "g1").unwrap();
        assert_eq!(hit.code, "G1");
        assert_eq!(hit.train_no, "24000000G10L");
        assert_eq!(hit.from, "北京南");
        assert_eq!(hit.to, "上海虹桥");
        assert_eq!(hit.date, "20261210");
    }

    #[test]
    fn search_without_exact_code_is_an_error() {
        let error = parse_train_search(SEARCH, "G100").unwrap_err();
        let text = error.to_string();
        assert!(text.contains("G100"), "报错要带上车次号：{text}");
        assert!(parse_train_search(r#"{"data":[],"status":true}"#, "V1").is_err());
        assert!(parse_train_search("不是 JSON", "V1").is_err());
    }

    #[test]
    fn parses_timetable_stops() {
        let timetable = parse_train_timetable(TIMETABLE).unwrap();
        assert_eq!(timetable.class_name, "快速");
        assert_eq!(timetable.stops.len(), 3);
        assert_eq!(timetable.first().unwrap().station, "杭州");
        assert_eq!(timetable.last().unwrap().station, "连云港东");
        // 始发站只有开点，终到站只有到点。
        let first = timetable.first().unwrap();
        assert_eq!(first.arrive, None);
        assert_eq!(first.depart.as_deref(), Some("19:09"));
        assert_eq!(first.dwell_min, None);
        let middle = &timetable.stops[1];
        assert_eq!(middle.arrive.as_deref(), Some("19:50"));
        assert_eq!(middle.depart.as_deref(), Some("19:53"));
        assert_eq!(middle.dwell_min, Some(3));
        assert_eq!(middle.day, 1);
        assert!(timetable.last().unwrap().depart.is_none());
        assert_eq!(timetable.days(), 1);
    }

    #[test]
    fn cross_midnight_dwell_adds_a_day() {
        let stop = OnlineStop {
            arrive: Some("23:58".to_owned()),
            depart: Some("00:06".to_owned()),
            ..Default::default()
        };
        assert_eq!(dwell_minutes(&stop), Some(8));
    }

    #[test]
    fn days_follow_day_diff() {
        let body = r#"{"status":true,"data":{"data":[
            {"station_name":"A","arrive_time":"----","start_time":"08:00","arrive_day_diff":"0"},
            {"station_name":"B","arrive_time":"09:30","start_time":"----","arrive_day_diff":"1"}
        ]}}"#;
        let timetable = parse_train_timetable(body).unwrap();
        assert_eq!(timetable.stops[1].day, 2);
        assert_eq!(timetable.days(), 2);
        // 没给车型时留空，界面不画那一块。
        assert!(timetable.class_name.is_empty());
    }

    #[test]
    fn empty_data_is_reported_as_no_timetable() {
        let body = r#"{"status":true,"httpstatus":200,"data":{"data":null}}"#;
        let error = parse_train_timetable(body).unwrap_err();
        assert!(error.to_string().contains("时刻表"));
        let error = parse_train_timetable(r#"{"status":false,"messages":["系统忙"]}"#).unwrap_err();
        assert!(error.to_string().contains("系统忙"));
    }

    /// 本地车次号的三种写法（`B` 后缀 / 方向 / 大小写）都要能对上 12306 的车次号，
    /// 反过来要给接口只留一个车次号时用 [`query_code`]。
    #[test]
    fn code_matching_handles_local_conventions() {
        assert!(code_matches("Z132/Z133", "Z133"));
        assert!(code_matches("Z132/Z133", "z132"));
        assert!(code_matches("G532B", "G532"));
        assert!(code_matches("C5225/C5228B", "C5228"));
        // 方案后缀不只 B：C / D / E 也要能对上。
        assert!(code_matches("G1015C", "G1015"));
        assert!(code_matches("G511C", "G511"));
        assert!(code_matches("Y8125D", "Y8125"));
        assert!(code_matches("Y8126E", "Y8126"));
        // 在线号带后缀时同样去掉再比。
        assert!(code_matches("G532", "G532B"));
        assert!(!code_matches("G1", "G2"));
        assert!(!code_matches("", "G1"));
        assert!(!code_matches("G1", ""));
        assert_eq!(base_code(" G532B "), "G532");
        assert_eq!(base_code("G1015C"), "G1015");
        assert_eq!(base_code("Y8125D"), "Y8125");
        assert_eq!(base_code("G1"), "G1");
        assert_eq!(base_code("1461"), "1461");
        assert_eq!(base_code("G"), "G");
        // 给接口只留一个号：先取方向写法的一段，再去后缀。
        assert_eq!(query_code("Z132/Z133"), "Z132");
        assert_eq!(query_code(" C5225/C5228B "), "C5225");
        assert_eq!(query_code("G532B"), "G532");
        assert_eq!(query_code("G1015C"), "G1015");
        assert_eq!(query_code(""), "");
    }

    /// 时刻 / 历时的两种空值与「小时可以 ≥ 24」都要认。
    #[test]
    fn clock_and_duration_parsing() {
        assert_eq!(parse_clock("06:30"), Some(390));
        assert_eq!(parse_clock(" 23:59 "), Some(1439));
        assert_eq!(parse_clock("----"), None);
        assert_eq!(parse_clock("--"), None);
        assert_eq!(parse_clock(""), None);
        assert_eq!(parse_clock("24:00"), None);
        assert_eq!(parse_duration("04:54"), Some(294));
        // 长交路的历时会超过一天，别按钟点卡 24 小时。
        assert_eq!(parse_duration("26:10"), Some(1570));
        assert_eq!(parse_duration("04:60"), None);
        assert_eq!(parse_duration(""), None);
    }

    /// 累计分钟 = `(day - 1) * 1440 + 钟点`，跟本地数据同一口径。
    #[test]
    fn stop_minutes_accumulate_across_days() {
        let stops = parse_train_timetable(
            r#"{"status":true,"data":{"data":[
            {"station_name":"A","arrive_time":"----","start_time":"20:00","arrive_day_diff":"0"},
            {"station_name":"B","arrive_time":"02:30","start_time":"02:40","arrive_day_diff":"1"}
        ]}}"#,
        )
        .unwrap();
        assert_eq!(stops.stops[0].depart_minutes(), Some(1200));
        assert_eq!(stops.stops[0].arrive_minutes(), None);
        assert_eq!(stops.stops[1].arrive_minutes(), Some(1440 + 150));
        assert_eq!(stops.stops[1].depart_minutes(), Some(1440 + 160));
    }
}
