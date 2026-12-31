//! 结果筛选：车次等级分类与可组合的筛选条件。
//!
//! 这里只放纯逻辑，不依赖数据库与 GUI，供站站、车站、车次、路线结果共用同一套口径。
//! 新增筛选条件时实现 [`Condition`] 并通过 [`Filter`] 叠加即可，不必改动已有条件。
//!
//! 车次等级按车次号首字母划分（2026 年车次改革后的口径）：
//!
//! | 等级 | 字头 |
//! |---|---|
//! | 高速 | `X` `G` `T` `K` `C` |
//! | 普速 | `D` `Z` `N` `V` `Y` |
//! | 市郊 | `S` |
//!
//! 筛选按**字头集合**匹配：默认所有字头都选中（不限制）；取消某个字头 = 排除它，
//! 取消多个取并集。车次等级只是字头的分组快捷方式：取消某个等级 = 一次取消它下面的
//! 全部前缀字头，之后再单独取消 / 补选某个字头即可。不属于三大类的其它字母字头
//! 默认同样选中（界面收在「其他」行）；纯数字车次没有字母字头，不受字头筛选影响。

use std::collections::BTreeSet;

use llt_i18n::{Key, Locale, text};

use crate::transfer::TransferLeg;
use crate::{OdResult, StationStop, TrainSummary};

/// 车次等级（筛选分类）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrainClass {
    /// 高速：`X` / `G` / `T` / `K` / `C`。
    HighSpeed,
    /// 普速：`D` / `Z` / `N` / `V` / `Y`。
    Regular,
    /// 市郊：`S`。
    Suburban,
}

impl TrainClass {
    /// 全部等级，顺序与界面筛选条一致（高速 → 普速 → 市郊）。
    pub const ALL: [Self; 3] = [Self::HighSpeed, Self::Regular, Self::Suburban];

    /// 按语言给出展示名。
    pub fn label(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::HighSpeed => Key::LibTrainClassHighSpeed,
            Self::Regular => Key::LibTrainClassRegular,
            Self::Suburban => Key::LibTrainClassSuburban,
        };
        text(key, locale)
    }

    /// 这一等级包含的车次号首字母。
    pub const fn prefixes(self) -> &'static [char] {
        match self {
            Self::HighSpeed => &['X', 'G', 'T', 'K', 'C'],
            Self::Regular => &['D', 'Z', 'N', 'V', 'Y'],
            Self::Suburban => &['S'],
        }
    }

    /// 按车次号首字母分类；未知字头或空车次返回 `None`。
    ///
    /// 大小写不敏感，只看首字母，因此 `Z322/Z323`、`G532B` 这类写法也能判定。
    pub fn from_prefix(prefix: char) -> Option<Self> {
        match prefix.to_ascii_uppercase() {
            'X' | 'G' | 'T' | 'K' | 'C' => Some(Self::HighSpeed),
            'D' | 'Z' | 'N' | 'V' | 'Y' => Some(Self::Regular),
            'S' => Some(Self::Suburban),
            _ => None,
        }
    }

    /// 从车次号判断等级；忽略前导空白，大小写不敏感。
    pub fn from_code(code: &str) -> Option<Self> {
        let first = code.trim_start().chars().next()?;
        Self::from_prefix(first)
    }
}

/// 能提供筛选用车次号的结果行。
///
/// 站站 / 车站 / 车次 / 中转结果都实现了它，通用的等级条件可以直接作用于这些行。
pub trait TrainCodeRow {
    /// 展示 / 判定用车次号：优先显示车次，为空时退回全程车次。
    fn display_code(&self) -> &str;

    /// 按 [`TrainClass`] 分类；未知前缀为 `None`。
    fn train_class(&self) -> Option<TrainClass> {
        TrainClass::from_code(self.display_code())
    }
}

impl TrainSummary {
    /// 筛选 / 展示用车次号（车次页没有中间站车次变化，直接用全名）。
    pub fn display_code(&self) -> &str {
        &self.code
    }

    /// 按 [`TrainClass`] 分类；未知前缀为 `None`。
    pub fn train_class(&self) -> Option<TrainClass> {
        TrainClass::from_code(self.display_code())
    }
}

impl StationStop {
    /// 筛选 / 展示用车次号：优先本站显示车次，为空时退回全名。
    pub fn display_code(&self) -> &str {
        if self.display_train.is_empty() {
            &self.code
        } else {
            &self.display_train
        }
    }

    /// 按 [`TrainClass`] 分类；未知前缀为 `None`。
    pub fn train_class(&self) -> Option<TrainClass> {
        TrainClass::from_code(self.display_code())
    }
}

impl OdResult {
    /// 筛选 / 展示用车次号：优先出发站显示车次，为空时退回全名。
    pub fn display_code(&self) -> &str {
        if self.display_train.is_empty() {
            &self.code
        } else {
            &self.display_train
        }
    }

    /// 按 [`TrainClass`] 分类；未知前缀为 `None`。
    pub fn train_class(&self) -> Option<TrainClass> {
        TrainClass::from_code(self.display_code())
    }
}

impl TransferLeg {
    /// 筛选 / 展示用车次号：优先上车站显示车次，为空时退回全名。
    pub fn display_code(&self) -> &str {
        if self.display_train.is_empty() {
            &self.code
        } else {
            &self.display_train
        }
    }

    /// 按 [`TrainClass`] 分类；未知前缀为 `None`。
    pub fn train_class(&self) -> Option<TrainClass> {
        TrainClass::from_code(self.display_code())
    }
}

impl TrainCodeRow for TrainSummary {
    fn display_code(&self) -> &str {
        TrainSummary::display_code(self)
    }
}

impl TrainCodeRow for StationStop {
    fn display_code(&self) -> &str {
        StationStop::display_code(self)
    }
}

impl TrainCodeRow for OdResult {
    fn display_code(&self) -> &str {
        OdResult::display_code(self)
    }
}

impl TrainCodeRow for TransferLeg {
    fn display_code(&self) -> &str {
        TransferLeg::display_code(self)
    }
}

/// 车次号首字母（单车次 / 字头筛选用的那一个字母）；空车次或非字母开头返回 `None`。
pub fn train_letter(code: &str) -> Option<char> {
    let first = code.trim_start().chars().next()?;
    first
        .is_ascii_alphabetic()
        .then(|| first.to_ascii_uppercase())
}

/// 车次字头筛选：默认可选字头全部选中（不限制），取消某个字头即排除它。
///
/// 车次等级（高速 / 普速 / 市郊）只是字头的分组快捷方式：取消 / 选中某个等级 =
/// 一次取消 / 选中它下面的全部前缀（[`TrainClass::prefixes`]），之后还可以单独
/// 补选或取消某个字头；最终匹配的是「仍处于选中状态」的字头集合。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TrainCodeFilter {
    /// 选中字头的位图：`A` = bit 0 … `Z` = bit 25；默认 26 个字母全选中。
    selected: u32,
}

impl Default for TrainCodeFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl TrainCodeFilter {
    /// `A`–`Z` 全选中的位图（默认状态）。
    const ALL_LETTERS: u32 = (1 << 26) - 1;

    /// 默认不限制：所有字头都选中。
    pub const fn new() -> Self {
        Self {
            selected: Self::ALL_LETTERS,
        }
    }

    /// 字母对应的位；非 ASCII 字母返回 `None`。
    fn bit(letter: char) -> Option<u32> {
        letter
            .is_ascii_alphabetic()
            .then(|| 1u32 << (letter.to_ascii_uppercase() as u8 - b'A'))
    }

    /// 某个字头是否处于选中状态（大小写不敏感；默认全部选中）。
    pub fn contains_letter(self, letter: char) -> bool {
        Self::bit(letter).is_some_and(|bit| self.selected & bit != 0)
    }

    /// 选中 / 取消一个字头（忽略非 ASCII 字母）。
    pub fn select_letter(&mut self, letter: char, selected: bool) {
        if let Some(bit) = Self::bit(letter) {
            if selected {
                self.selected |= bit;
            } else {
                self.selected &= !bit;
            }
        }
    }

    /// 切换一个字头（多选取消 / 补选）。
    pub fn toggle_letter(&mut self, letter: char) {
        let selected = self.contains_letter(letter);
        self.select_letter(letter, !selected);
    }

    /// 批量选中 / 取消一组字头（类型开关用）。
    pub fn select_letters(&mut self, letters: &[char], selected: bool) {
        for &letter in letters {
            self.select_letter(letter, selected);
        }
    }

    /// 选中 / 取消一个车次等级下的全部前缀字头。
    pub fn select_class(&mut self, class: TrainClass, selected: bool) {
        self.select_letters(class.prefixes(), selected);
    }

    /// 某个车次等级的全部前缀是否都还选中（类型芯片的选中态）。
    pub fn contains_class(self, class: TrainClass) -> bool {
        class
            .prefixes()
            .iter()
            .all(|&letter| self.contains_letter(letter))
    }

    /// 已选中的字头，按 A–Z 顺序。
    pub fn letters(self) -> impl Iterator<Item = char> {
        (b'A'..=b'Z')
            .map(char::from)
            .filter(move |letter| self.contains_letter(*letter))
    }

    /// 是否有字头被取消（筛选是否生效）。
    pub fn is_active(self) -> bool {
        self.selected != Self::ALL_LETTERS
    }

    /// 恢复默认：所有字头全部选中（不限制）。
    pub fn clear(&mut self) {
        self.selected = Self::ALL_LETTERS;
    }

    /// 车次号是否通过字头筛选：选中的字头保留；纯数字车次没有字母字头，始终保留。
    pub fn matches_code(self, code: &str) -> bool {
        train_letter(code).is_none_or(|letter| self.contains_letter(letter))
    }

    /// 结果行是否通过字头筛选。
    pub fn matches_row<R: TrainCodeRow + ?Sized>(self, row: &R) -> bool {
        self.matches_code(row.display_code())
    }
}

impl<R: TrainCodeRow + ?Sized> Condition<R> for TrainCodeFilter {
    fn matches(&self, row: &R) -> bool {
        self.matches_code(row.display_code())
    }
}

/// 一条筛选条件：返回 `true` 表示这一行保留。
pub trait Condition<T: ?Sized> {
    /// 判断一行是否满足条件。
    fn matches(&self, row: &T) -> bool;
}

impl<T: ?Sized, F> Condition<T> for F
where
    F: Fn(&T) -> bool,
{
    fn matches(&self, row: &T) -> bool {
        self(row)
    }
}

/// 多条筛选条件的组合：所有条件都满足才保留。
///
/// 新增筛选条件只要实现 [`Condition`]（或直接用闭包），再用 [`Filter::with`] /
/// [`Filter::push`] 加进来；与已有条件按「且」组合，不需要改动其它条件。
pub struct Filter<T> {
    conditions: Vec<Box<dyn Condition<T> + Send + Sync>>,
}

impl<T> Default for Filter<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Filter<T> {
    /// 空筛选器：所有行都通过。
    pub fn new() -> Self {
        Self {
            conditions: Vec::new(),
        }
    }

    /// 追加一条条件，便于链式构造。
    pub fn with(mut self, condition: impl Condition<T> + Send + Sync + 'static) -> Self {
        self.push(condition);
        self
    }

    /// 追加一条条件。
    pub fn push(&mut self, condition: impl Condition<T> + Send + Sync + 'static) {
        self.conditions.push(Box::new(condition));
    }

    /// 是否还没有任何条件。
    pub fn is_empty(&self) -> bool {
        self.conditions.is_empty()
    }

    /// 一行是否通过全部条件。
    pub fn matches(&self, row: &T) -> bool {
        self.conditions
            .iter()
            .all(|condition| condition.matches(row))
    }

    /// 按条件过滤，返回保留行的引用。
    pub fn filter<'a>(&self, rows: &'a [T]) -> Vec<&'a T> {
        rows.iter().filter(|row| self.matches(row)).collect()
    }

    /// 按条件原地保留行。
    pub fn retain(&self, rows: &mut Vec<T>) {
        rows.retain(|row| self.matches(row));
    }
}

/// 站站结果的出发 / 到达车站筛选（两侧互为约束）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OdStationFilter {
    /// 实际出发站；`None` 表示全部。
    pub from: Option<String>,
    /// 实际到达站；`None` 表示全部。
    pub to: Option<String>,
}

impl OdStationFilter {
    /// 与 [`OdResult`] 的实际上下车站比对（未选的一侧直接通过）。
    pub fn matches(&self, hit: &OdResult) -> bool {
        self.from
            .as_deref()
            .is_none_or(|name| hit.from_station == name)
            && self.to.as_deref().is_none_or(|name| hit.to_station == name)
    }

    /// 当前出发筛选下，结果里还可能出现哪些到达站。
    pub fn to_available(&self, hits: &[OdResult]) -> BTreeSet<String> {
        hits.iter()
            .filter(|hit| {
                self.from
                    .as_deref()
                    .is_none_or(|name| hit.from_station == name)
            })
            .map(|hit| hit.to_station.clone())
            .collect()
    }

    /// 当前到达筛选下，结果里还可能出现哪些出发站。
    pub fn from_available(&self, hits: &[OdResult]) -> BTreeSet<String> {
        hits.iter()
            .filter(|hit| self.to.as_deref().is_none_or(|name| hit.to_station == name))
            .map(|hit| hit.from_station.clone())
            .collect()
    }

    /// 清掉与另一侧不兼容的选择，避免筛出空列表；返回是否改动过。
    pub fn prune(&mut self, hits: &[OdResult]) -> bool {
        let mut changed = false;
        if self
            .to
            .as_ref()
            .is_some_and(|name| !self.to_available(hits).contains(name))
        {
            self.to = None;
            changed = true;
        }
        if self
            .from
            .as_ref()
            .is_some_and(|name| !self.from_available(hits).contains(name))
        {
            self.from = None;
            changed = true;
        }
        changed
    }
}

impl Condition<OdResult> for OdStationFilter {
    fn matches(&self, row: &OdResult) -> bool {
        OdStationFilter::matches(self, row)
    }
}

/// 站站结果的一组筛选条件：出发 / 到达站 + 车次等级 / 单字头。
///
/// 以后要加更多条件，可以继续往这里加字段，或用 [`Filter`] 与其它
/// [`Condition`] 组合。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OdFilter {
    /// 实际出发站 / 到达站条件。
    pub stations: OdStationFilter,
    /// 车次等级 / 单字头条件。
    pub code: TrainCodeFilter,
}

impl OdFilter {
    /// 一行是否通过全部站站筛选条件。
    pub fn matches(&self, hit: &OdResult) -> bool {
        self.stations.matches(hit) && self.code.matches_row(hit)
    }

    /// 筛出通过条件的行引用。
    pub fn filter<'a>(&self, hits: &'a [OdResult]) -> Vec<&'a OdResult> {
        hits.iter().filter(|hit| self.matches(hit)).collect()
    }

    /// 清掉与其它筛选条件不兼容的车站选择；返回是否改动过。
    pub fn prune(&mut self, hits: &[OdResult]) -> bool {
        self.stations.prune(hits)
    }
}

impl Condition<OdResult> for OdFilter {
    fn matches(&self, row: &OdResult) -> bool {
        OdFilter::matches(self, row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::date::RunState;

    fn od(code: &str, display_train: &str, from: &str, to: &str) -> OdResult {
        OdResult {
            train_index: 1,
            code: code.to_owned(),
            display_train: display_train.to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            depart: "08:00".to_owned(),
            depart_min: 480,
            from_km: 0,
            arrive: "09:00".to_owned(),
            arrive_min: 540,
            to_km: 100,
            from_station: from.to_owned(),
            from_station_index: 1,
            to_station: to.to_owned(),
            to_station_index: 2,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            seat_mask: 0,
            state: RunState::Running,
        }
    }

    fn station_stop(code: &str, display_train: &str) -> StationStop {
        StationStop {
            station: "北京".to_owned(),
            train_index: 1,
            code: code.to_owned(),
            display_train: display_train.to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            arrive: "08:00".to_owned(),
            depart: "08:05".to_owned(),
            dwell_min: 5,
            arrive_min: 480,
            depart_min: 485,
            km: 0,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            state: RunState::Running,
        }
    }

    fn train_summary(code: &str) -> TrainSummary {
        TrainSummary {
            index: 1,
            code: code.to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            total_km: 0,
            days: 1,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            type_id: None,
        }
    }

    #[test]
    fn train_class_maps_every_prefix() {
        for (prefix, expected) in [
            ('X', TrainClass::HighSpeed),
            ('G', TrainClass::HighSpeed),
            ('T', TrainClass::HighSpeed),
            ('K', TrainClass::HighSpeed),
            ('C', TrainClass::HighSpeed),
            ('D', TrainClass::Regular),
            ('Z', TrainClass::Regular),
            ('N', TrainClass::Regular),
            ('V', TrainClass::Regular),
            ('Y', TrainClass::Regular),
            ('S', TrainClass::Suburban),
        ] {
            assert_eq!(TrainClass::from_prefix(prefix), Some(expected), "{prefix}");
            let lower = prefix.to_ascii_lowercase();
            assert_eq!(
                TrainClass::from_code(&format!("{lower}123")),
                Some(expected),
                "小写 {lower}123"
            );
        }
        // 斜杠车次、带 B 后缀、前导空白按首字母判定；未知前缀 / 空车次不归任何一类。
        assert_eq!(
            TrainClass::from_code("Z322/Z323"),
            Some(TrainClass::Regular)
        );
        assert_eq!(TrainClass::from_code(" G532B"), Some(TrainClass::HighSpeed));
        assert_eq!(TrainClass::from_code("Q1"), None);
        assert_eq!(TrainClass::from_code("1461"), None);
        assert_eq!(TrainClass::from_code(""), None);
        assert_eq!(
            TrainClass::label(TrainClass::HighSpeed, Locale::ZhCn),
            "高速"
        );
        assert_eq!(TrainClass::label(TrainClass::Regular, Locale::ZhCn), "普速");
        assert_eq!(
            TrainClass::label(TrainClass::Suburban, Locale::ZhCn),
            "市郊"
        );
        assert_eq!(
            TrainClass::label(TrainClass::HighSpeed, Locale::En),
            "High-speed"
        );
    }

    #[test]
    fn class_selection_checks_all_prefixes_and_combines_as_union() {
        // 默认全选：所有字头都在选中状态，不限制。
        let mut filter = TrainCodeFilter::default();
        assert!(!filter.is_active());
        for class in TrainClass::ALL {
            assert!(filter.contains_class(class), "{class:?} 默认应全选");
        }
        for code in ["G1", "D1", "S1", "Q1", "1461"] {
            assert!(filter.matches_code(code), "{code}");
        }

        // 取消一个类型 = 取消它下面的全部前缀字头。
        filter.select_class(TrainClass::HighSpeed, false);
        assert!(filter.is_active());
        assert!(!filter.contains_class(TrainClass::HighSpeed));
        assert_eq!(filter.letters().count(), 26 - 5);
        for code in ["X1", "G1", "T1", "K1", "C1"] {
            assert!(!filter.matches_code(code), "{code}");
        }
        for code in ["D1", "Z1", "S1", "Q1", "1461"] {
            assert!(filter.matches_code(code), "{code}");
        }

        // 再取消普速：两类的字头都排除（多选取消取并集）。
        filter.select_class(TrainClass::Regular, false);
        assert!(!filter.matches_code("G1"));
        assert!(!filter.matches_code("D1"));
        assert!(filter.matches_code("S1"));
        assert!(filter.matches_code("Q1"));

        // 重新选中高速：只恢复高速的前缀，普速仍然排除。
        filter.select_class(TrainClass::HighSpeed, true);
        assert!(filter.contains_class(TrainClass::HighSpeed));
        assert!(filter.matches_code("G1"));
        assert!(!filter.matches_code("D1"));
        assert!(filter.matches_code("S1"));

        // clear 恢复默认全选（不限制）。
        filter.clear();
        assert!(!filter.is_active());
        assert!(filter.contains_class(TrainClass::HighSpeed));
        for code in ["G1", "D1", "S1", "Q1"] {
            assert!(filter.matches_code(code), "{code}");
        }
    }

    #[test]
    fn letter_filter_supports_multiselect() {
        assert_eq!(train_letter("Z322/Z323"), Some('Z'));
        assert_eq!(train_letter(" g532b"), Some('G'));
        assert_eq!(train_letter("1461"), None);
        assert_eq!(train_letter(""), None);

        let mut filter = TrainCodeFilter::new();
        assert!(!filter.is_active());
        assert!(filter.contains_letter('G') && filter.contains_letter('D'));

        // 取消一个字头：只排除它自己（大小写不敏感）。
        filter.toggle_letter('g');
        assert!(filter.is_active());
        assert!(!filter.contains_letter('G'));
        assert!(!filter.matches_code("G1"));
        assert!(filter.matches_code("D1"));
        assert!(filter.matches_code("C1"));
        assert!(filter.matches_code("Q1"));
        // 纯数字车次没有字母字头，不受影响。
        assert!(filter.matches_code("1461"));

        // 再取消 D：多选取消取并集，G 和 D 都不匹配。
        filter.toggle_letter('d');
        assert!(!filter.matches_code("D307"));
        assert!(!filter.matches_code("G1"));
        assert!(filter.matches_code("C1"));

        // 补选 G：只恢复 G，D 仍然排除。
        filter.toggle_letter('G');
        assert!(filter.contains_letter('G'));
        assert!(filter.matches_code("G1"));
        assert!(!filter.matches_code("D307"));

        // 类内补选：先取消整个高速，再只补回 T。
        filter.clear();
        filter.select_class(TrainClass::HighSpeed, false);
        filter.select_letter('T', true);
        assert!(filter.matches_code("T1"));
        assert!(!filter.matches_code("G1"));
        assert!(!filter.matches_code("C1"));
        assert!(!filter.contains_class(TrainClass::HighSpeed));

        // 批量取消字头。
        filter.clear();
        filter.select_letters(&['g', 'c'], false);
        assert!(!filter.matches_code("G1"));
        assert!(!filter.matches_code("C521"));
        assert!(filter.matches_code("D1"));
        assert!(filter.matches_code("Q1"));

        // 全部字母都取消：字母字头都不匹配（含未知 Q），纯数字仍保留。
        filter.clear();
        let all_letters: Vec<char> = ('A'..='Z').collect();
        filter.select_letters(&all_letters, false);
        assert!(filter.is_active());
        assert!(!filter.matches_code("G1"));
        assert!(!filter.matches_code("Q1"));
        assert!(filter.matches_code("1461"));

        // 三个等级的 prefixes 合起来覆盖全部字头。
        let all: Vec<char> = TrainClass::ALL
            .into_iter()
            .flat_map(|class| class.prefixes().iter().copied())
            .collect();
        assert_eq!(all.len(), 11);
        for prefix in ['X', 'G', 'T', 'K', 'C', 'D', 'Z', 'N', 'V', 'Y', 'S'] {
            assert!(all.contains(&prefix), "{prefix}");
        }
    }

    #[test]
    fn rows_expose_display_code_and_class() {
        let hit = od("Z132/Z133", "Z133", "北京", "上海");
        assert_eq!(OdResult::display_code(&hit), "Z133");
        assert_eq!(hit.train_class(), Some(TrainClass::Regular));
        let fallback = od("G1/G2", "", "北京", "上海");
        assert_eq!(fallback.display_code(), "G1/G2");
        assert_eq!(fallback.train_class(), Some(TrainClass::HighSpeed));

        let stop = station_stop("C5225/C5228B", "C5225");
        assert_eq!(StationStop::display_code(&stop), "C5225");
        assert_eq!(
            TrainCodeRow::train_class(&stop),
            Some(TrainClass::HighSpeed)
        );
        let stop_fallback = station_stop("S1", "");
        assert_eq!(stop_fallback.display_code(), "S1");
        assert_eq!(stop_fallback.train_class(), Some(TrainClass::Suburban));

        let train = train_summary("K54");
        assert_eq!(train.display_code(), "K54");
        assert_eq!(train.train_class(), Some(TrainClass::HighSpeed));

        let leg = TransferLeg {
            train_index: 1,
            code: "D1/D2".to_owned(),
            display_train: "D1".to_owned(),
            kind: String::new(),
            first: String::new(),
            last: String::new(),
            from_station: "北京".to_owned(),
            from_station_index: 1,
            to_station: "上海".to_owned(),
            to_station_index: 2,
            depart: "08:00".to_owned(),
            arrive: "09:00".to_owned(),
            depart_min: 480,
            arrive_min: 540,
            depart_date: jiff::civil::Date::new(2026, 12, 12).unwrap(),
            arrive_date: jiff::civil::Date::new(2026, 12, 12).unwrap(),
            depart_abs: 480,
            arrive_abs: 540,
            km: 100,
            date_from: 0,
            date_to: 0,
            rule_index: None,
            seat_mask: 0,
        };
        assert_eq!(leg.display_code(), "D1");
        assert_eq!(leg.train_class(), Some(TrainClass::Regular));

        let filter = {
            let mut filter = TrainCodeFilter::new();
            filter.select_class(TrainClass::Regular, false);
            filter.select_class(TrainClass::Suburban, false);
            filter
        };
        let rows = [hit, fallback, od("D1", "", "北京", "上海")];
        let kept: Vec<&str> = filter
            .matches_row(&rows[0])
            .then_some(rows[0].display_code())
            .into_iter()
            .chain(
                rows[1..]
                    .iter()
                    .filter(|row| filter.matches_row(*row))
                    .map(OdResult::display_code),
            )
            .collect();
        assert_eq!(kept, ["G1/G2"]);
    }

    #[test]
    fn od_station_filter_constrains_both_sides() {
        let hits = [
            od("G1", "G1", "北京南", "上海虹桥"),
            od("G2", "G2", "北京南", "上海"),
            od("G3", "G3", "北京", "上海"),
        ];
        let mut filter = OdStationFilter {
            from: Some("北京南".to_owned()),
            to: Some("上海".to_owned()),
        };
        assert!(filter.matches(&hits[1]));
        assert!(!filter.matches(&hits[0]));
        assert_eq!(
            filter.to_available(&hits).into_iter().collect::<Vec<_>>(),
            ["上海", "上海虹桥"]
        );
        assert_eq!(
            filter.from_available(&hits).into_iter().collect::<Vec<_>>(),
            ["北京", "北京南"]
        );

        // 与另一侧不兼容的到达站选择会被清掉，而不是筛出空列表。
        filter.to = Some("不存在".to_owned());
        assert!(filter.prune(&hits));
        assert_eq!(filter.to, None);
        assert_eq!(filter.from.as_deref(), Some("北京南"));

        // 兼容的选择保持不动。
        filter.from = Some("北京".to_owned());
        filter.to = Some("上海".to_owned());
        assert!(!filter.prune(&hits));
        assert_eq!(filter.from.as_deref(), Some("北京"));
        assert_eq!(filter.to.as_deref(), Some("上海"));
    }

    #[test]
    fn od_filter_combines_station_and_class() {
        let hits = [
            od("G1", "G1", "北京南", "上海虹桥"),
            od("D1", "D1", "北京南", "上海虹桥"),
            od("G2", "G2", "北京", "上海虹桥"),
        ];
        let mut filter = OdFilter {
            stations: OdStationFilter {
                from: Some("北京南".to_owned()),
                ..Default::default()
            },
            code: TrainCodeFilter::new(),
        };
        assert_eq!(filter.filter(&hits).len(), 2);
        filter.code.select_class(TrainClass::Regular, false);
        let kept: Vec<&str> = filter
            .filter(&hits)
            .into_iter()
            .map(OdResult::display_code)
            .collect();
        assert_eq!(kept, ["G1"]);
        let mut regular = TrainCodeFilter::new();
        regular.select_class(TrainClass::HighSpeed, false);
        regular.select_class(TrainClass::Suburban, false);
        assert!(Condition::matches(
            &OdFilter {
                stations: OdStationFilter {
                    from: Some("北京南".to_owned()),
                    to: Some("上海虹桥".to_owned()),
                },
                code: regular,
            },
            &hits[1]
        ));
    }

    #[test]
    fn filter_chain_accepts_future_conditions() {
        struct HasNumberOne;
        impl Condition<OdResult> for HasNumberOne {
            fn matches(&self, row: &OdResult) -> bool {
                row.code.ends_with('1')
            }
        }

        let filter = Filter::new()
            .with(OdStationFilter {
                from: Some("北京南".to_owned()),
                to: None,
            })
            .with(HasNumberOne);
        let hits = [
            od("G1", "G1", "北京南", "上海虹桥"),
            od("G2", "G2", "北京南", "上海虹桥"),
            od("G3", "G3", "北京", "上海虹桥"),
        ];
        let kept: Vec<&str> = filter
            .filter(&hits)
            .into_iter()
            .map(OdResult::display_code)
            .collect();
        assert_eq!(kept, ["G1"]);

        // 闭包也能当条件；空筛选器保留全部。
        let closure = Filter::new().with(|row: &OdResult| row.to_station == "上海虹桥");
        assert_eq!(closure.filter(&hits).len(), 3);
        let empty: Filter<OdResult> = Filter::default();
        assert!(empty.is_empty());
        assert_eq!(empty.filter(&hits).len(), 3);

        let mut rows = hits.to_vec();
        closure.retain(&mut rows);
        assert_eq!(rows.len(), 3);
    }
}
