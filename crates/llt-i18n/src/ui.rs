//! 带参数的格式化文案：复数、语序、时长与日期口径按语言集中在这里。

use super::Locale;

/// 并列多项（站名、餐车等）的显示分隔符：英文用逗号，中日文用顿号。
pub fn list_separator(locale: Locale) -> &'static str {
    match locale {
        Locale::ZhCn | Locale::Ja => "、",
        Locale::En => ", ",
    }
}

/// 「共 N 趟车」这类带数量的文案；英文区分单复数。
pub fn count_trains(locale: Locale, n: usize) -> String {
    match locale {
        Locale::ZhCn => format!("共 {n} 趟"),
        Locale::En if n == 1 => "1 train".to_owned(),
        Locale::En => format!("{n} trains"),
        Locale::Ja => format!("計 {n} 本"),
    }
}

/// 分钟数 → 运行时长；中文保持 `lltdb::date::duration_cn` 的原口径。
pub fn duration(locale: Locale, minutes: i64) -> String {
    let minutes = minutes.max(0);
    let days = minutes / 1440;
    let hours = (minutes % 1440) / 60;
    let mins = minutes % 60;
    match locale {
        Locale::ZhCn => {
            if days > 0 {
                format!("{days}天{hours}小时{mins:02}分")
            } else if hours > 0 {
                format!("{hours}小时{mins:02}分")
            } else {
                format!("{mins}分")
            }
        }
        Locale::En => {
            if days > 0 {
                format!("{days}d {hours}h {mins:02}m")
            } else if hours > 0 {
                format!("{hours}h {mins:02}m")
            } else {
                format!("{mins}m")
            }
        }
        Locale::Ja => {
            if days > 0 {
                format!("{days}日{hours}時間{mins:02}分")
            } else if hours > 0 {
                format!("{hours}時間{mins:02}分")
            } else {
                format!("{mins}分")
            }
        }
    }
}
