//! 日期换算。
//!
//! 数据里的日期都是 `YYYYMMDD` 整数（如 `20261108`），界面与 CLI 用
//! [`jiff::civil::Date`] 做日历运算；两者的“开行日期”语义必须完全一致，
//! 因此这些函数放在共用的 `lltdb` 里。

use std::fmt;

use jiff::civil::Date;
use llt_i18n::{Key, Locale, text};

/// `Date` -> `YYYYMMDD`。
pub fn ymd(date: Date) -> i64 {
    i64::from(date.year()) * 10_000 + i64::from(date.month()) * 100 + i64::from(date.day())
}

/// `YYYYMMDD` -> `Date`；位数或月日不合法时返回 `None`。
///
/// [`ymd`] 的反向。在线结果（`TrainSummary.date_from`、列车状态查询日）里只剩
/// 整数，要换回 [`Date`] 才能做日历运算与比较。
#[must_use]
pub fn from_ymd(value: i64) -> Option<Date> {
    let year = i16::try_from(value / 10_000).ok()?;
    let month = i8::try_from((value / 100) % 100).ok()?;
    let day = i8::try_from(value % 100).ok()?;
    Date::new(year, month, day).ok()
}

/// 累计分钟落在列车始发后的第几天（1 起）。
///
/// 站站 / 车站结果里的 `depart_min` / `arrive_min` 都是从**始发日 0 点**起算的
/// 累计值（`(第几天 - 1) * 1440 + 钟点`，跨天已进位）。要拿「列车始发后的第几天」
/// 时就往这里取，别抄 `stops.day`：那一列记的是**到站**日，停站跨零点
/// （23:57 到、00:08 发）时发车已经进了下一天。
pub fn day_index(minutes: i64) -> i64 {
    minutes.div_euclid(24 * 60) + 1
}

/// 累计分钟所在那一天的 0 点（同一个累计口径：`(第几天 - 1) * 1440`）。
///
/// 拿来把始发日锚点的累计分钟换成「相对某一页查询日」的分钟，见
/// [`crate::OdResult::minutes_on_departure_date`]。
pub fn day_start(minutes: i64) -> i64 {
    minutes.div_euclid(24 * 60) * 24 * 60
}

/// 把查询日期按停站的「第几天」倒推该车次的始发日期（`YYYYMMDD`）。
///
/// 夜间车在次日到达本站时，`day = 2`，始发日期应是查询日的前一天。
pub fn origin_ymd(date: Date, day: i64) -> i64 {
    let offset = (day - 1).max(0);
    if offset == 0 {
        return ymd(date);
    }
    shifted(date, -offset).map(ymd).unwrap_or_else(|| ymd(date))
}

/// 日期平移 `days` 天（负数往前）；超出 `Date` 能表示的范围时返回 `None`。
///
/// 开行判定、中转的日期表都只做整数天加减，这里不再走 `jiff::Span` 的日历算术。
pub(crate) fn shifted(date: Date, days: i64) -> Option<Date> {
    let day_number = days_from_civil(
        i64::from(date.year()),
        i64::from(date.month()),
        i64::from(date.day()),
    ) + days;
    let (year, month, day) = civil_from_days(day_number);
    Date::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
    )
    .ok()
}

/// 某一天对这趟车意味着什么（详情页日历的配色就靠它）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunState {
    /// 开行。
    Running,
    /// 开行区间还没开始。
    NotYet,
    /// 开行区间已经结束。
    Expired,
    /// 区间内，但按开行周期这天停开（例如隔日开行的另一天）。
    Stopped,
}

impl RunState {
    /// 按语言给出短标签，界面与 CLI 共用。
    pub fn label(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::Running => Key::LibRunStateRunning,
            Self::NotYet => Key::LibRunStateNotYet,
            Self::Expired => Key::LibRunStateExpired,
            Self::Stopped => Key::LibRunStateStopped,
        };
        text(key, locale)
    }

    /// 稳定的英文键（CLI 的 JSON 用；中文标签是给人看的，别拿去当字段值）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::NotYet => "not_yet",
            Self::Expired => "expired",
            Self::Stopped => "stopped",
        }
    }
}

/// 一天开不开行。
///
/// `period` 天一轮、`mask` 的第 `k` 位为 1 表示第 `k` 天开行；`period <= 1` 或
/// `mask` 为 0（老数据没有 `t.rule`）时按「区间内天天开行」算。判定顺序与
/// `docs/llt-format-reverse-engineering.md` §12 一致：先看区间，再看周期。
pub fn run_state(date_from: i64, date_to: i64, date: i64, period: i64, mask: i64) -> RunState {
    if date < date_from {
        return RunState::NotYet;
    }
    if date > date_to {
        return RunState::Expired;
    }
    let period = period.max(1);
    if period > 1 && mask != 0 {
        let offset = days_between(date_from, date) % period;
        if mask & (1 << offset) == 0 {
            return RunState::Stopped;
        }
    }
    RunState::Running
}

/// 8 位数据版本号（`20261108`）→ 整数；位数或月/日不合法时 `None`。
///
/// 数据包里的 `ver.txt`、库里的 `meta.data_version` / `PRAGMA user_version`、
/// 线上 `android.ver` 的 `data` 字段都是这个写法：解析口径只这一份，
/// 否则「是否需要更新」在 CLI 与界面之间会不一致。
pub fn parse_version(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.len() != 8 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let value: i64 = text.parse().ok()?;
    days_from_ymd(value).map(|_| value)
}

/// 两个 `YYYYMMDD` 之间的天数差（`to - from`）。
///
/// 逐行判周期时只做整数运算：先算公历日序再相减，不构造 `Date`。
/// 任一端不是合法日期时返回 0（与旧的 `Date::new` 失败分支一致）。
fn days_between(from: i64, to: i64) -> i64 {
    match (days_from_ymd(from), days_from_ymd(to)) {
        (Some(from), Some(to)) => to - from,
        _ => 0,
    }
}

/// `YYYYMMDD` -> 从 1970-01-01 起的天数；非法月日返回 `None`。
fn days_from_ymd(value: i64) -> Option<i64> {
    if !(10_000_000..=99_999_999).contains(&value) {
        return None;
    }
    let year = value / 10_000;
    let month = (value / 100) % 100;
    let day = value % 100;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// 公历日期 -> 从 1970-01-01 起的天数（Howard Hinnant 的 `days_from_civil`）。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * month_prime + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// 从 1970-01-01 起的天数 -> `(年, 月, 日)`（`civil_from_days`）。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month, day)
}

/// `YYYYMMDD` -> `2026-11-08`；无效时返回空串。
pub fn date_ymd(value: i64) -> String {
    if value < 10_000_000 {
        return String::new();
    }
    format!(
        "{:04}-{:02}-{:02}",
        value / 10_000,
        (value / 100) % 100,
        value % 100
    )
}

/// 开行区间展示：`2026-01-01 ~ 2026-12-31`、单日、或 `2026-01-01 起`。
pub fn date_window(locale: Locale, from: i64, to: i64) -> String {
    if to >= 2099_0101 {
        format!(
            "{} {}",
            date_ymd(from),
            text(Key::LibDateWindowFrom, locale)
        )
    } else if from == to {
        date_ymd(from)
    } else {
        format!(
            "{} {} {}",
            date_ymd(from),
            text(Key::LibDateWindowRange, locale),
            date_ymd(to)
        )
    }
}

/// 按语言给出星期短标签（`周一` … `周日`）。
pub fn weekday(locale: Locale, date: Date) -> &'static str {
    use jiff::civil::Weekday;
    let key = match date.weekday() {
        Weekday::Monday => Key::LibWeekdayMon,
        Weekday::Tuesday => Key::LibWeekdayTue,
        Weekday::Wednesday => Key::LibWeekdayWed,
        Weekday::Thursday => Key::LibWeekdayThu,
        Weekday::Friday => Key::LibWeekdayFri,
        Weekday::Saturday => Key::LibWeekdaySat,
        Weekday::Sunday => Key::LibWeekdaySun,
    };
    text(key, locale)
}

/// 中文星期短标签（CLI 用的薄封装）。
pub fn weekday_cn(date: Date) -> &'static str {
    weekday(Locale::ZhCn, date)
}

/// 今天（本地时区）。
pub fn today() -> Date {
    jiff::ZonedDateTime::now().date()
}

/// 解析日期失败的原因（不带界面语言，由 [`DateParseError::message`] 本地化）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DateParseError {
    /// 8 位数字段解析失败。
    Invalid(String),
    /// 日期不存在，或写法既不是 ISO 也不是 8 位数字。
    InvalidExample(String),
}

impl DateParseError {
    /// 按语言给出错误说明。
    pub fn message(&self, locale: Locale) -> String {
        match self {
            Self::Invalid(input) => {
                text(Key::LibDateParseInvalid, locale).replace("{input}", input)
            }
            Self::InvalidExample(input) => {
                text(Key::LibDateParseInvalidExample, locale).replace("{input}", input)
            }
        }
    }
}

impl fmt::Display for DateParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message(Locale::ZhCn))
    }
}

impl std::error::Error for DateParseError {}

/// 解析用户输入的日期：`2026-11-08`（ISO）或 `20261108`（数据里的写法）。
pub fn parse_date(input: &str) -> Result<Date, DateParseError> {
    let text = input.trim();
    if text.len() == 8 && text.bytes().all(|byte| byte.is_ascii_digit()) {
        let year: i16 = text[0..4]
            .parse()
            .map_err(|_| DateParseError::Invalid(input.to_owned()))?;
        let month: i8 = text[4..6]
            .parse()
            .map_err(|_| DateParseError::Invalid(input.to_owned()))?;
        let day: i8 = text[6..8]
            .parse()
            .map_err(|_| DateParseError::Invalid(input.to_owned()))?;
        return Date::new(year, month, day)
            .map_err(|_| DateParseError::InvalidExample(input.to_owned()));
    }
    text.parse::<Date>()
        .map_err(|_| DateParseError::InvalidExample(input.to_owned()))
}

/// 把分钟数格式化成 `1小时46分` / `2天3小时05分`（按语言）。
pub fn duration(minutes: i64, locale: Locale) -> String {
    llt_i18n::ui::duration(locale, minutes)
}

/// 中文历时（CLI 用的薄封装）。
pub fn duration_cn(minutes: i64) -> String {
    duration(minutes, Locale::ZhCn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ymd_and_back() {
        let date = Date::new(2026, 10, 28).unwrap();
        assert_eq!(ymd(date), 20261028);
        assert_eq!(date_ymd(20261028), "2026-10-28");
        assert_eq!(date_ymd(0), "");
        assert_eq!(weekday_cn(date), "周三");
    }

    #[test]
    fn from_ymd_is_the_inverse_of_ymd() {
        let date = Date::new(2026, 10, 28).unwrap();
        assert_eq!(from_ymd(ymd(date)), Some(date));
        // 老数据 / 占位值不能变成「某年某月某日」。
        assert_eq!(from_ymd(0), None);
        assert_eq!(from_ymd(20261301), None);
        assert_eq!(from_ymd(-1), None);
    }

    #[test]
    fn day_index_and_day_start_follow_the_accumulated_minutes() {
        // 停站跨零点：23:57 到是第 2 天，00:08 发已经是第 3 天（累计值跨了午夜）。
        assert_eq!(day_index(0), 1);
        assert_eq!(day_start(0), 0);
        assert_eq!(day_index(2877), 2);
        assert_eq!(day_index(2888), 3);
        assert_eq!(day_start(2888), 2880);
        // 站站页按离站日对齐：减掉出发日之前的整天后，00:08 就是 8 分。
        assert_eq!(2888 - day_start(2888), 8);
    }

    #[test]
    fn origin_date_handles_month_boundary() {
        let date = Date::new(2026, 3, 1).unwrap();
        assert_eq!(origin_ymd(date, 1), 20260301);
        assert_eq!(origin_ymd(date, 2), 20260228);
        assert_eq!(origin_ymd(date, 3), 20260227);
    }

    #[test]
    fn date_window_formats_ranges() {
        assert_eq!(date_window(Locale::ZhCn, 20261105, 20261105), "2026-11-05");
        assert_eq!(
            date_window(Locale::ZhCn, 20261105, 20261120),
            "2026-11-05 ~ 2026-11-20"
        );
        assert_eq!(
            date_window(Locale::ZhCn, 20261105, 20991231),
            "2026-11-05 起"
        );
        assert_eq!(
            date_window(Locale::En, 20261105, 20991231),
            "2026-11-05 from"
        );
        assert_eq!(
            date_window(Locale::Ja, 20261105, 20261120),
            "2026-11-05 ～ 2026-11-20"
        );
    }

    #[test]
    fn parse_date_accepts_both_forms() {
        let expected = Date::new(2026, 11, 8).unwrap();
        assert_eq!(parse_date("2026-11-08").unwrap(), expected);
        assert_eq!(parse_date("20261108").unwrap(), expected);
        assert_eq!(parse_date(" 20261108 ").unwrap(), expected);
        assert!(parse_date("2026-13-01").is_err());
        assert!(parse_date("2026/11/08").is_err());
        assert!(parse_date("").is_err());
        let err = parse_date("2026-13-01").unwrap_err();
        assert_eq!(
            err.to_string(),
            "无效日期 2026-13-01（例：2026-11-08 或 20261108）"
        );
        assert_eq!(
            err.message(Locale::En),
            "Invalid date 2026-13-01 (e.g. 2026-11-08 or 20261108)"
        );
    }

    #[test]
    fn run_state_follows_period_and_range() {
        // G531：ruleIndex=89 -> t.rule=(7, 0b1111)，隔日之外的「周一周二」停开。
        let from = 20261001;
        let to = 20261124;
        // 区间外。
        assert_eq!(run_state(from, to, 20260930, 7, 0b1111), RunState::NotYet);
        assert_eq!(run_state(from, to, 20261125, 7, 0b1111), RunState::Expired);
        // 区间内按 period 取模：第 0/1/2/3 天开行，第 4/5/6 天停开。
        for (offset, expected) in [
            (0, RunState::Running),
            (1, RunState::Running),
            (2, RunState::Running),
            (3, RunState::Running),
            (4, RunState::Stopped),
            (5, RunState::Stopped),
            (6, RunState::Stopped),
            (7, RunState::Running),
        ] {
            let date = add_days(from, offset);
            assert_eq!(
                run_state(from, to, date, 7, 0b1111),
                expected,
                "offset={offset}"
            );
        }
        // period=1 或没有规则表时，区间内天天开行。
        assert_eq!(run_state(from, to, from + 1, 1, 0), RunState::Running);
        assert_eq!(run_state(from, to, from + 1, 7, 0), RunState::Running);
    }

    fn add_days(from: i64, days: i64) -> i64 {
        let date = from_ymd(from).unwrap();
        let shifted = date.checked_add(jiff::Span::new().days(days)).unwrap();
        ymd(shifted)
    }

    /// 整数公历日序要和 jiff 的日历加减逐日对上（含闰年与跨年）。
    #[test]
    fn day_number_math_matches_calendar() {
        for (from, to, expected) in [
            (20260228, 20260301, 1),
            (20240228, 20240301, 2),
            (20261231, 20270101, 1),
            (20270228, 20270301, 1),
            (20260101, 20261231, 364),
            (20240229, 20250228, 365),
        ] {
            assert_eq!(days_between(from, to), expected, "{from} -> {to}");
        }
        // 非法日期保持旧口径（0）。
        assert_eq!(days_between(20261301, 20270101), 0);
        assert_eq!(days_between(0, 20260101), 0);
        // `shifted` 与 jiff 的 `checked_add` 一致。
        let date = Date::new(2026, 3, 1).unwrap();
        assert_eq!(shifted(date, -1).map(ymd), Some(20260228));
        for days in [-400, -31, -1, 0, 1, 30, 365, 10_000] {
            let expected = ymd(date.checked_add(jiff::Span::new().days(days)).unwrap());
            assert_eq!(shifted(date, days).map(ymd), Some(expected), "days={days}");
        }
    }

    #[test]
    fn duration_formats() {
        assert_eq!(duration_cn(106), "1小时46分");
        assert_eq!(duration_cn(45), "45分");
        assert_eq!(duration_cn(1440 + 125), "1天2小时05分");
        assert_eq!(duration_cn(-5), "0分");
        assert_eq!(duration(106, Locale::En), "1h 46m");
        assert_eq!(duration(106, Locale::Ja), "1時間46分");
        assert_eq!(RunState::Running.label(Locale::En), "Running");
        assert_eq!(weekday(Locale::En, Date::new(2026, 10, 28).unwrap()), "Wed");
    }
}
