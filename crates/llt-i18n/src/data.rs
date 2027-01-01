//! 运行期数据库内容译表（路线 A）：地名、线路、车种、担当、编组与餐车结构化显示。
//!
//! 目录源在仓库 `data/i18n/*.tsv`，编译时用 `include_str!` 嵌入可执行文件 / APK，
//! 首次查询时解析为静态目录；不依赖数据库 schema，也不写回配置或查询状态。
//!
//! 约定：
//! - `zh-CN` 永远返回原文（源语言不改写、不迁移）；
//! - `en` / `ja` 缺译或空译文一律回退中文原名，绝不返回空串；
//! - 所有输入 / 输出键都是 canonical 中文原名；这里只负责显示与别名索引词。

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::Locale;

/// 一条目录项：中文原名（键）+ 英/日译文 + 别名（`|` 分隔）。
struct Entry {
    zh: &'static str,
    en: &'static str,
    ja: &'static str,
    aliases: Vec<&'static str>,
}

impl Entry {
    fn translation(&self, locale: Locale) -> Option<&'static str> {
        match locale {
            Locale::ZhCn => Some(self.zh),
            Locale::En => (!self.en.is_empty()).then_some(self.en),
            Locale::Ja => (!self.ja.is_empty()).then_some(self.ja),
        }
    }
}

struct Catalog {
    entries: Vec<Entry>,
    index: HashMap<&'static str, usize>,
}

impl Catalog {
    fn parse(source: &'static str, name: &str, with_aliases: bool) -> Self {
        let mut entries = Vec::new();
        let mut index = HashMap::new();
        let mut header_seen = false;
        for (line_no, raw_line) in source.lines().enumerate() {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
            if !header_seen {
                let expected: &[&str] = if with_aliases {
                    &["ref", "en", "ja", "aliases", "source"]
                } else {
                    &["ref", "en", "ja"]
                };
                let ok = cols.len() >= expected.len()
                    && expected
                        .iter()
                        .zip(cols.iter())
                        .all(|(want, got)| want.eq_ignore_ascii_case(got));
                assert!(
                    ok,
                    "{name}:{}: 表头应为 {:?}，实际为 {line:?}",
                    line_no + 1,
                    expected
                );
                header_seen = true;
                continue;
            }
            assert!(
                cols.len() >= if with_aliases { 5 } else { 3 },
                "{name}:{}: 列数不足：{line:?}",
                line_no + 1
            );
            let zh = cols[0];
            assert!(!zh.is_empty(), "{name}:{}: ref 不能为空", line_no + 1);
            assert!(
                !index.contains_key(zh),
                "{name}:{}: 重复的 ref {zh:?}",
                line_no + 1
            );
            let aliases = if with_aliases {
                cols[3]
                    .split('|')
                    .map(str::trim)
                    .filter(|alias| !alias.is_empty())
                    .collect()
            } else {
                Vec::new()
            };
            index.insert(zh, entries.len());
            entries.push(Entry {
                zh,
                en: cols[1],
                ja: cols[2],
                aliases,
            });
        }
        assert!(header_seen, "{name}: 缺少表头");
        Self { entries, index }
    }

    fn get(&self, raw: &str) -> Option<&Entry> {
        self.index.get(raw).map(|&position| &self.entries[position])
    }

    fn trans<'a>(&self, locale: Locale, raw: &'a str) -> &'a str {
        if locale == Locale::ZhCn {
            return raw;
        }
        self.get(raw)
            .and_then(|entry| entry.translation(locale))
            .unwrap_or(raw)
    }

    fn display(&self, locale: Locale, raw: &str) -> Option<&'static str> {
        if locale == Locale::ZhCn {
            return None;
        }
        let entry = self.get(raw)?;
        let value = entry.translation(locale)?;
        Some(value)
    }
}

static PLACES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::parse(
        include_str!("../../../data/i18n/places.tsv"),
        "places.tsv",
        true,
    )
});
static LINES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::parse(
        include_str!("../../../data/i18n/lines.tsv"),
        "lines.tsv",
        true,
    )
});
static TRAIN_TYPES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::parse(
        include_str!("../../../data/i18n/train_types.tsv"),
        "train_types.tsv",
        false,
    )
});
static COMPANIES: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::parse(
        include_str!("../../../data/i18n/companies.tsv"),
        "companies.tsv",
        false,
    )
});
static FORMATIONS: LazyLock<Catalog> = LazyLock::new(|| {
    Catalog::parse(
        include_str!("../../../data/i18n/formations.tsv"),
        "formations.tsv",
        false,
    )
});

fn trans<'a>(catalog: &LazyLock<Catalog>, locale: Locale, raw: &'a str) -> &'a str {
    catalog.trans(locale, raw)
}

/// 站名 / 线路点 / 城市 / 同城组名的显示文本；中文或未收录时回退原文。
pub fn place(locale: Locale, raw: &str) -> &str {
    trans(&PLACES, locale, raw)
}

/// 地名的目标语言译文；`ZhCn`、未收录或当前语言为空译文时返回 `None`。
pub fn place_display(locale: Locale, raw: &str) -> Option<&'static str> {
    PLACES.display(locale, raw)
}

/// 候选站 / 历史下拉的「主名 + 中文原名」写法；中文界面或没有译文时只写原名。
///
/// 中间用两个空格分隔，不加点号（窄屏里也不容易丢）。
pub fn place_with_original(locale: Locale, raw: &str) -> String {
    match place_display(locale, raw) {
        Some(display) if display != raw => format!("{display}  {raw}"),
        _ => raw.to_owned(),
    }
}

/// 把地名字符串转成搜索归一形式：小写、去掉空白与撇号 / 连字符等分隔。
pub fn normalize_search(input: &str) -> String {
    input
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|ch| {
            !ch.is_whitespace() && !matches!(ch, '\'' | '\u{2019}' | '-' | '－' | '.' | '·' | '・')
        })
        .collect()
}

/// 地名在搜索索引里要参与匹配的全部归一化词：中文原名、英/日译文、别名。
///
/// 未收录的地名仍至少包含它自身的归一化原文，保证中文精确 / 模糊搜索不受影响。
pub fn place_search_terms(raw: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut push = |value: &str| {
        let normalized = normalize_search(value);
        if !normalized.is_empty() && !terms.contains(&normalized) {
            terms.push(normalized);
        }
    };
    push(raw);
    if let Some(entry) = PLACES.get(raw) {
        push(entry.en);
        push(entry.ja);
        for alias in &entry.aliases {
            push(alias);
        }
    }
    terms
}

/// 一条原子线路名（`/` 分隔后的单个线路）的显示文本；未收录时回退原文。
pub fn line(locale: Locale, raw: &str) -> &str {
    trans(&LINES, locale, raw)
}

/// 单条原子线路名的目标语言译文；`ZhCn` 或未收录时 `None`。
pub fn line_display(locale: Locale, raw: &str) -> Option<&'static str> {
    LINES.display(locale, raw)
}

/// 经由线路名显示：`route_lines.name` 里跨线名用 `/` 拼接，逐原子翻译后按 `/` 拼回。
///
/// 换线判断仍用 canonical 字符串（`via.rs::line_set`），这里只做显示。
pub fn line_display_text(locale: Locale, raw: &str) -> String {
    if locale == Locale::ZhCn {
        return raw.to_owned();
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() <= 1 {
        return line(locale, raw.trim()).to_owned();
    }
    parts
        .iter()
        .map(|part| {
            let atom = part.trim();
            line(locale, atom)
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// 车种类别显示（`trains.type` 与在线 `class_name` 共用）；未收录回退原文。
pub fn train_type(locale: Locale, raw: &str) -> &str {
    trans(&TRAIN_TYPES, locale, raw)
}

/// 车种类别的目标语言译文；`ZhCn` 或未收录时 `None`。
pub fn train_type_display(locale: Locale, raw: &str) -> Option<&'static str> {
    TRAIN_TYPES.display(locale, raw)
}

/// 担当企业 / 车务段显示（`duties.company`）；未收录回退原文。
pub fn company(locale: Locale, raw: &str) -> &str {
    trans(&COMPANIES, locale, raw)
}

/// 担当企业的目标语言译文；`ZhCn` 或未收录时 `None`。
pub fn company_display(locale: Locale, raw: &str) -> Option<&'static str> {
    COMPANIES.display(locale, raw)
}

/// 编组 / 车型备注显示（`duties.formation`）；未收录回退原文。
pub fn formation(locale: Locale, raw: &str) -> &str {
    trans(&FORMATIONS, locale, raw)
}

/// 编组备注的目标语言译文；`ZhCn` 或未收录时 `None`。
pub fn formation_display(locale: Locale, raw: &str) -> Option<&'static str> {
    FORMATIONS.display(locale, raw)
}

/// 餐车车厢位解析后的结构化类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiningKind {
    /// `5车[餐]`：标注餐车。
    DiningCar,
    /// `5车有餐座`：有餐座。
    DiningSeats,
    /// `4车有餐座(餐座已售票)`：有餐座但已售票。
    DiningSeatsSoldOut,
    /// `5车无餐座`：无餐座。
    NoDiningSeats,
    /// `5车`：只写车厢号。
    CoachOnly,
    /// `无餐车`。
    NoDiningCar,
}

/// 解析后的餐车结构（解析器在 `lltdb::extras::parse_dining_coach`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiningCoach {
    /// 车厢号原文（保留前导零，如 `04`）。
    pub coach: String,
    /// 备选车厢号（`5(13)车` 里的 `13`）。
    pub alt: Option<String>,
    /// 餐座状态。
    pub kind: DiningKind,
}

fn normalized_coach(value: &str) -> &str {
    let trimmed = value.trim();
    let without_zeros = trimmed.trim_start_matches('0');
    if without_zeros.is_empty() && !trimmed.is_empty() {
        "0"
    } else {
        without_zeros
    }
}

/// 把解析后的餐车结构按语言格式化成显示文本。
///
/// 中文按原文文法拼回（语义等价）；英文 / 日文用各自习惯，未知结构由调用方先回退原文。
pub fn dining_coach(locale: Locale, dining: &DiningCoach) -> String {
    if dining.kind == DiningKind::NoDiningCar {
        return match locale {
            Locale::ZhCn => "无餐车".to_owned(),
            Locale::En => "No dining car".to_owned(),
            Locale::Ja => "食堂車なし".to_owned(),
        };
    }
    let coach = normalized_coach(&dining.coach);
    let alt = dining.alt.as_deref().map(normalized_coach);
    match locale {
        Locale::ZhCn => {
            let car = match &dining.alt {
                Some(alt) => format!("{}({})车", dining.coach.trim(), alt.trim()),
                None => format!("{}车", dining.coach.trim()),
            };
            let suffix = match dining.kind {
                DiningKind::DiningCar => "[餐]",
                DiningKind::DiningSeats => "有餐座",
                DiningKind::DiningSeatsSoldOut => "有餐座(餐座已售票)",
                DiningKind::NoDiningSeats => "无餐座",
                DiningKind::CoachOnly => "",
                DiningKind::NoDiningCar => "",
            };
            format!("{car}{suffix}")
        }
        Locale::En => {
            let car = match alt {
                Some(alt) => format!("Car {coach} (or {alt})"),
                None => format!("Car {coach}"),
            };
            let suffix = match dining.kind {
                DiningKind::DiningCar => " · dining car",
                DiningKind::DiningSeats => " · dining seats",
                DiningKind::DiningSeatsSoldOut => " · dining seats (seats sold)",
                DiningKind::NoDiningSeats => " · no dining seats",
                DiningKind::CoachOnly => "",
                DiningKind::NoDiningCar => "",
            };
            format!("{car}{suffix}")
        }
        Locale::Ja => {
            let car = match alt {
                Some(alt) => format!("{coach}号車（または{alt}号車）"),
                None => format!("{coach}号車"),
            };
            let suffix = match dining.kind {
                DiningKind::DiningCar => "・食堂車",
                DiningKind::DiningSeats => "・食堂座席あり",
                DiningKind::DiningSeatsSoldOut => "・食堂座席あり（座席券売切）",
                DiningKind::NoDiningSeats => "・食堂座席なし",
                DiningKind::CoachOnly => "",
                DiningKind::NoDiningCar => "",
            };
            format!("{car}{suffix}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogs_load_and_zh_is_identity() {
        assert_eq!(place(Locale::ZhCn, "北京南"), "北京南");
        assert_eq!(place(Locale::En, "北京南"), "Beijing South");
        assert_eq!(place(Locale::Ja, "北京南"), "北京南");
        assert_eq!(place(Locale::En, "不存在的站"), "不存在的站");
        assert_eq!(place(Locale::Ja, "不存在的站"), "不存在的站");
        assert_eq!(
            place_with_original(Locale::En, "北京南"),
            "Beijing South  北京南"
        );
        assert_eq!(place_with_original(Locale::ZhCn, "北京南"), "北京南");
    }

    #[test]
    fn small_domains_translate_and_fall_back() {
        assert_eq!(train_type(Locale::En, "高速动车"), "High-speed EMU");
        assert_eq!(train_type(Locale::Ja, "快速"), "快速");
        assert_eq!(train_type(Locale::En, "未收录车型"), "未收录车型");
        assert_eq!(
            company(Locale::En, "上局上海段"),
            "Shanghai Bureau · Shanghai Depot"
        );
        assert_eq!(company(Locale::En, "未收录段"), "未收录段");
        assert_eq!(
            formation(Locale::Ja, "CR400BF-S型重联"),
            "CR400BF-S型・重連"
        );
        assert_eq!(formation(Locale::En, "未知编组"), "未知编组");
        assert_eq!(train_type_display(Locale::ZhCn, "快速"), None);
        assert_eq!(train_type_display(Locale::En, "快速"), Some("Express"));
    }

    #[test]
    fn line_display_composes_atoms_by_slash() {
        assert_eq!(line_display_text(Locale::En, "测试线"), "Test Line");
        assert_eq!(
            line_display_text(Locale::En, "京哈线/皇姑屯线"),
            "Beijing–Harbin Railway/Huanggutun Line"
        );
        assert_eq!(
            line_display_text(Locale::Ja, "京哈线/未知线"),
            "京哈線/未知线"
        );
        assert_eq!(
            line_display_text(Locale::ZhCn, "京哈线/皇姑屯线"),
            "京哈线/皇姑屯线"
        );
    }

    #[test]
    fn search_terms_include_canonical_display_and_aliases() {
        let terms = place_search_terms("北京南");
        assert!(terms.contains(&"北京南".to_owned()));
        assert!(terms.contains(&"beijingsouth".to_owned()));
        assert!(terms.contains(&"beijingnan".to_owned()));
        assert_eq!(normalize_search("Xi'an  South"), "xiansouth");
        assert_eq!(normalize_search("北京 南"), "北京南");
    }

    #[test]
    fn dining_coach_formats_all_kinds() {
        let make = |coach: &str, alt: Option<&str>, kind| DiningCoach {
            coach: coach.to_owned(),
            alt: alt.map(str::to_owned),
            kind,
        };
        assert_eq!(
            dining_coach(Locale::En, &make("5", None, DiningKind::DiningSeats)),
            "Car 5 · dining seats"
        );
        assert_eq!(
            dining_coach(
                Locale::En,
                &make("05", Some("13"), DiningKind::NoDiningSeats)
            ),
            "Car 5 (or 13) · no dining seats"
        );
        assert_eq!(
            dining_coach(Locale::Ja, &make("4", None, DiningKind::DiningSeatsSoldOut)),
            "4号車・食堂座席あり（座席券売切）"
        );
        assert_eq!(
            dining_coach(Locale::En, &make("", None, DiningKind::NoDiningCar)),
            "No dining car"
        );
        assert_eq!(
            dining_coach(Locale::Ja, &make("10", None, DiningKind::DiningCar)),
            "10号車・食堂車"
        );
        assert_eq!(
            dining_coach(
                Locale::ZhCn,
                &make("05", Some("13"), DiningKind::NoDiningSeats)
            ),
            "05(13)车无餐座"
        );
    }
}
