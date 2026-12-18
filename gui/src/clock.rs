//! 本地时钟的唯一入口：调试与场景脚本可以用环境变量把它钉死。
//!
//! `LLT_TODAY=YYYY-MM-DD`（或 `YYYYMMDD`）锁住「今天」，`LLT_NOW=HH:MM` 锁住
//! 「现在是一天里的第几分钟」（以及它在盘上缓存里对应的 unix 秒）。没设就照常读
//! 系统时钟。只影响界面与缓存的时间戳，不改变 `lltdb` 的日期 / 开行判定语义。
//!
//! 场景验证（见 `scripts/debug/README.md`）靠它把「今天」与路线视图的默认
//! 「出发晚于」固定下来，否则同一份脚本在不同日期 / 钟点得到不同的界面。

use std::sync::OnceLock;

use jiff::civil::Date;

/// 一次进程启动读到的固定时钟值。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Fixed {
    /// 固定的「今天」。
    today: Option<Date>,
    /// 固定的「现在」：一天里的第几分钟。
    minute: Option<i64>,
}

/// 解析 `LLT_TODAY`；认 ISO（`2026-11-08`）与数据里的写法（`20261108`）。
fn parse_today(text: &str) -> Option<Date> {
    lltdb::date::parse_date(text).ok()
}

/// 解析 `LLT_NOW`（`HH:MM`），范围外或格式错当没设。
fn parse_hm(text: &str) -> Option<i64> {
    let (hour, minute) = text.trim().split_once(':')?;
    if hour.is_empty() || hour.len() > 2 || minute.is_empty() || minute.len() > 2 {
        return None;
    }
    let hour: i64 = hour.parse().ok()?;
    let minute: i64 = minute.parse().ok()?;
    (0..24)
        .contains(&hour)
        .then_some(())
        .and_then(|()| (0..60).contains(&minute).then_some(hour * 60 + minute))
}

fn from_env() -> Fixed {
    Fixed {
        today: std::env::var("LLT_TODAY")
            .ok()
            .and_then(|text| parse_today(&text)),
        minute: std::env::var("LLT_NOW")
            .ok()
            .and_then(|text| parse_hm(&text)),
    }
}

fn fixed() -> Fixed {
    static FIXED: OnceLock<Fixed> = OnceLock::new();
    *FIXED.get_or_init(from_env)
}

/// 今天（本地时区），可被 `LLT_TODAY` 固定。
pub(crate) fn today() -> Date {
    fixed().today.unwrap_or_else(lltdb::date::today)
}

/// 现在是一天里的第几分钟（本地时区），可被 `LLT_NOW` 固定。
pub(crate) fn minute_of_day() -> i64 {
    if let Some(minute) = fixed().minute {
        return minute;
    }
    let time = jiff::ZonedDateTime::now().time();
    i64::from(time.hour()) * 60 + i64::from(time.minute())
}

/// 现在的钟点（`HH:MM`），状态栏与时间戳共用这一份。
pub(crate) fn hm() -> String {
    let minute = minute_of_day();
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// 现在的本地时间压缩成 `YYYYMMDD-HHMM`（备份文件名用）。
pub(crate) fn stamp_minute() -> String {
    let date = today();
    let minute = minute_of_day();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}",
        date.year(),
        date.month(),
        date.day(),
        minute / 60,
        minute % 60
    )
}

/// 当前的 unix 秒（盘上票价的 `fetched_at`）。
///
/// 同时设了 `LLT_TODAY` 与 `LLT_NOW` 时按本地时区把那一刻换成秒，场景脚本的
/// 缓存时间戳才是可复现的；否则读系统时钟。
pub(crate) fn timestamp_secs() -> i64 {
    let fixed = fixed();
    if let (Some(date), Some(minute)) = (fixed.today, fixed.minute) {
        let hour = i8::try_from(minute / 60).unwrap_or(0);
        let minute = i8::try_from(minute % 60).unwrap_or(0);
        if let Ok(zoned) = date
            .at(hour, minute, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::system())
        {
            return zoned.timestamp().as_second();
        }
    }
    jiff::Timestamp::now().as_second()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixed_today_in_both_spellings() {
        let expected = Date::new(2026, 11, 8).unwrap();
        assert_eq!(parse_today("2026-11-08"), Some(expected));
        assert_eq!(parse_today("20261108"), Some(expected));
        assert_eq!(parse_today("2026-13-01"), None);
        assert_eq!(parse_today(""), None);
    }

    #[test]
    fn parses_fixed_minute_of_day() {
        assert_eq!(parse_hm("00:00"), Some(0));
        assert_eq!(parse_hm("9:05"), Some(9 * 60 + 5));
        assert_eq!(parse_hm("23:59"), Some(23 * 60 + 59));
        assert_eq!(parse_hm("24:00"), None);
        assert_eq!(parse_hm("12:60"), None);
        assert_eq!(parse_hm("12"), None);
        assert_eq!(parse_hm(":30"), None);
    }
}
