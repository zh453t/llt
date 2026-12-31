//! 三语（简体中文 / English / 日本語）界面文案与数据库内容译表的公共层。
//!
//! `Locale` 与由 `data/i18n/ui.tsv` 生成的 [`Key`] / [`text`] 负责界面文案；
//! [`data`] 负责站名 / 线路 / 车种 / 担当 / 编组 / 餐车等数据库内容的运行期译表与回退。
//! 只依赖 `std`，不碰 GUI、数据库和网络。

#![warn(missing_docs)]

include!(concat!(env!("OUT_DIR"), "/ui.rs"));

pub mod data;
pub mod ui;

/// 界面 / 数据文案可用的语言。
///
/// 源语言是简体中文；英文与日文是目标语言。新增语言时在这里加一臂，
/// `text` 的 match 与 `data/i18n/ui.tsv` 必须同时补齐，否则编译失败。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Locale {
    /// 简体中文（源语言）。
    ZhCn,
    /// English.
    En,
    /// 日本語.
    Ja,
}

impl Locale {
    /// 全部支持的语言，顺序固定为 中文 / English / 日本語。
    pub const ALL: [Self; 3] = [Self::ZhCn, Self::En, Self::Ja];

    /// 配置与调试用的稳定代码：`zh-cn` / `en` / `ja`。
    pub fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-cn",
            Self::En => "en",
            Self::Ja => "ja",
        }
    }

    /// 语言选择按钮上显示的自称：`中文` / `English` / `日本語`。
    ///
    /// 与当前界面语言无关，避免用户在看不懂的语言里找不回自己的语言。
    pub fn native_name(self) -> &'static str {
        match self {
            Self::ZhCn => "中文",
            Self::En => "English",
            Self::Ja => "日本語",
        }
    }

    /// 从系统语言标签（BCP-47、`LANG=zh_CN.UTF-8` 之类）解析受支持的语言。
    ///
    /// 只认主语言子标签：`zh-*` / `zh_*` → [`Locale::ZhCn`]（目前只有简体中文一套中文文案），
    /// `en-*` → [`Locale::En`]，`ja-*` → [`Locale::Ja`]；其它语言返回 `None`。
    pub fn from_language_tag(tag: &str) -> Option<Self> {
        let tag = tag.trim();
        if tag.is_empty() {
            return None;
        }
        // `LANG` 可能带编码 / 修饰符（zh_CN.UTF-8@euro）、多值（en_US:fr），只取第一段。
        let primary = tag
            .split(['.', '@', ':'])
            .next()
            .unwrap_or(tag)
            .split(['-', '_'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match primary.as_str() {
            "zh" => Some(Self::ZhCn),
            "en" => Some(Self::En),
            "ja" => Some(Self::Ja),
            _ => None,
        }
    }

    /// 把「系统语言探测结果」解析成实际界面语言。
    ///
    /// 规则：
    /// - 探测到受支持的语言（含地区变体）就用它；
    /// - 探测到明确存在但不在支持列表里的语言（如法语、德语）回落到 English——
    ///   对非中文用户，英文比简体中文更可读；已支持的用户不受影响；
    /// - 完全探测不到（`None` / 空串）或 Unix 的 `C` / `POSIX` 哨兵值沿用旧默认的简体中文，
    ///   避免环境缺变量 / 无 locale 时突然变英文。
    pub fn from_system_tag(tag: Option<&str>) -> Self {
        match tag {
            Some(raw) if !raw.trim().is_empty() => {
                let raw = raw.trim();
                if raw.eq_ignore_ascii_case("C") || raw.eq_ignore_ascii_case("POSIX") {
                    return Self::ZhCn;
                }
                Self::from_language_tag(raw).unwrap_or(Self::En)
            }
            _ => Self::ZhCn,
        }
    }
}

/// 顶栏等位置的「数据 + 版本号」短标签。
pub fn data_version(locale: Locale, version: &str) -> String {
    match locale {
        Locale::ZhCn => format!("数据 {version}"),
        Locale::En => format!("Data {version}"),
        Locale::Ja => format!("データ {version}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_three_nonempty_translations() {
        for &key in Key::ALL {
            let zh = text(key, Locale::ZhCn);
            let en = text(key, Locale::En);
            let ja = text(key, Locale::Ja);
            assert!(!zh.is_empty(), "{key:?} 缺中文");
            assert!(!en.is_empty(), "{key:?} 缺英文");
            assert!(!ja.is_empty(), "{key:?} 缺日文");
            assert!(
                en != zh || ja != zh,
                "{key:?} 的英文与日文都与中文相同，可能漏翻"
            );
        }
    }

    #[test]
    fn key_all_has_no_duplicates() {
        let mut keys: Vec<Key> = Key::ALL.to_vec();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), Key::ALL.len(), "Key::ALL 里不能有重复键");
    }

    #[test]
    fn language_tags_parse_by_primary_subtag() {
        assert_eq!(Locale::from_language_tag("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_language_tag("zh_TW"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_language_tag("zh_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_language_tag("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_language_tag("en_GB.UTF-8"), Some(Locale::En));
        assert_eq!(Locale::from_language_tag("ja-JP"), Some(Locale::Ja));
        assert_eq!(Locale::from_language_tag("ja"), Some(Locale::Ja));
        assert_eq!(Locale::from_language_tag("fr-FR"), None);
        assert_eq!(Locale::from_language_tag(""), None);
    }

    #[test]
    fn system_tag_falls_back_to_english_then_chinese() {
        assert_eq!(
            Locale::from_system_tag(Some("ja-JP")),
            Locale::Ja,
            "支持的语言直接命中"
        );
        assert_eq!(
            Locale::from_system_tag(Some("de-DE")),
            Locale::En,
            "不支持但存在的语言回落英文"
        );
        assert_eq!(
            Locale::from_system_tag(None),
            Locale::ZhCn,
            "探测不到系统语言时保持旧默认中文"
        );
        assert_eq!(
            Locale::from_system_tag(Some("   ")),
            Locale::ZhCn,
            "空白标签等同探测不到"
        );
        assert_eq!(
            Locale::from_system_tag(Some("C")),
            Locale::ZhCn,
            "Unix 的 C / POSIX 哨兵没有语言含义"
        );
        assert_eq!(Locale::from_system_tag(Some("POSIX")), Locale::ZhCn);
    }

    #[test]
    fn native_names_are_stable_across_locales() {
        assert_eq!(Locale::ZhCn.native_name(), "中文");
        assert_eq!(Locale::En.native_name(), "English");
        assert_eq!(Locale::Ja.native_name(), "日本語");
        assert_eq!(Locale::ALL.map(Locale::code), ["zh-cn", "en", "ja"]);
    }

    #[test]
    fn data_version_is_localized() {
        assert_eq!(data_version(Locale::ZhCn, "2027-01-03"), "数据 2027-01-03");
        assert_eq!(data_version(Locale::En, "2027-01-03"), "Data 2027-01-03");
        assert_eq!(data_version(Locale::Ja, "2027-01-03"), "データ 2027-01-03");
    }

    #[test]
    fn parameterized_formatting_covers_plurals_and_duration() {
        assert_eq!(ui::count_trains(Locale::ZhCn, 3), "共 3 趟");
        assert_eq!(ui::count_trains(Locale::En, 1), "1 train");
        assert_eq!(ui::count_trains(Locale::En, 3), "3 trains");
        assert_eq!(ui::count_trains(Locale::Ja, 3), "計 3 本");
        assert_eq!(ui::duration(Locale::ZhCn, 294), "4小时54分");
        assert_eq!(ui::duration(Locale::En, 294), "4h 54m");
        assert_eq!(ui::duration(Locale::Ja, 294), "4時間54分");
        assert_eq!(ui::duration(Locale::En, 1500), "1d 1h 00m");
    }
}
