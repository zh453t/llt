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
//! 其它 / 未知字头不属于以上任何等级；未选任何等级时不做限制，选了等级后这类车次不匹配。

use std::collections::BTreeSet;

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

    /// 中文展示名。
    pub fn label(self) -> &'static str {
        match self {
            Self::HighSpeed => "高速",
            Self::Regular => "普速",
            Self::Suburban => "市郊",
        }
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

/// 单车次（单字头）筛选：只看车次号首个字母，`None` 表示不限。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TrainLetterFilter {
    letter: Option<char>,
}

impl TrainLetterFilter {
    /// 不限制（默认）。
    pub const fn new() -> Self {
        Self { letter: None }
    }

    /// 当前选中的字头。
    pub const fn letter(self) -> Option<char> {
        self.letter
    }

    /// 选中一个字头（大小写不敏感）；`None` 取消限制。
    pub fn select(&mut self, letter: Option<char>) {
        self.letter = letter.map(|letter| letter.to_ascii_uppercase());
    }

    /// 取消字头限制。
    pub fn clear(&mut self) {
        self.letter = None;
    }

    /// 是否有字头限制。
    pub const fn is_active(self) -> bool {
        self.letter.is_some()
    }

    /// 车次号是否通过字头筛选；未选字头时恒通过。
    pub fn matches_code(self, code: &str) -> bool {
        self.letter
            .is_none_or(|letter| train_letter(code) == Some(letter))
    }

    /// 结果行是否通过字头筛选。
    pub fn matches_row<R: TrainCodeRow + ?Sized>(self, row: &R) -> bool {
        self.matches_code(row.display_code())
    }
}

impl<R: TrainCodeRow + ?Sized> Condition<R> for TrainLetterFilter {
    fn matches(&self, row: &R) -> bool {
        self.matches_code(row.display_code())
    }
}

/// 车次等级筛选状态：可多选；未选中任何等级表示不限制。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TrainClassFilter {
    mask: u8,
}

impl TrainClassFilter {
    /// 不限制（默认）。
    pub const fn new() -> Self {
        Self { mask: 0 }
    }

    /// 选中全部三个等级；未知前缀仍然不匹配。
    pub const fn all() -> Self {
        Self { mask: 0b111 }
    }

    /// 某个等级在未选中状态下的位。
    const fn bit(class: TrainClass) -> u8 {
        match class {
            TrainClass::HighSpeed => 1 << 0,
            TrainClass::Regular => 1 << 1,
            TrainClass::Suburban => 1 << 2,
        }
    }

    /// 选中 / 取消一个等级。
    pub fn select(&mut self, class: TrainClass, selected: bool) {
        let bit = Self::bit(class);
        if selected {
            self.mask |= bit;
        } else {
            self.mask &= !bit;
        }
    }

    /// 切换一个等级。
    pub fn toggle(&mut self, class: TrainClass) {
        self.select(class, !self.contains(class));
    }

    /// 某个等级是否被选中。
    pub fn contains(self, class: TrainClass) -> bool {
        self.mask & Self::bit(class) != 0
    }

    /// 是否启用了等级限制。
    pub fn is_active(self) -> bool {
        self.mask != 0
    }

    /// 清空等级限制（回到「不限制」）。
    pub fn clear(&mut self) {
        self.mask = 0;
    }

    /// 已选中的等级，按 [`TrainClass::ALL`] 的顺序。
    pub fn classes(self) -> impl Iterator<Item = TrainClass> {
        TrainClass::ALL
            .into_iter()
            .filter(move |class| self.contains(*class))
    }

    /// 车次号是否通过等级筛选。
    ///
    /// 未选任何等级时恒通过；选了等级后，只保留对应等级的车次，
    /// 未知前缀不匹配。
    pub fn matches_code(self, code: &str) -> bool {
        !self.is_active() || TrainClass::from_code(code).is_some_and(|class| self.contains(class))
    }

    /// 结果行是否通过等级筛选。
    pub fn matches_row<R: TrainCodeRow + ?Sized>(self, row: &R) -> bool {
        self.matches_code(row.display_code())
    }
}

impl<R: TrainCodeRow + ?Sized> Condition<R> for TrainClassFilter {
    fn matches(&self, row: &R) -> bool {
        self.matches_code(row.display_code())
    }
}

/// 车次条件组合：等级（可多选）+ 单字头。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct TrainCodeFilter {
    /// 车次等级条件。
    pub classes: TrainClassFilter,
    /// 单字头条件。
    pub letter: TrainLetterFilter,
}

impl TrainCodeFilter {
    /// 不限制（默认）。
    pub const fn new() -> Self {
        Self {
            classes: TrainClassFilter::new(),
            letter: TrainLetterFilter::new(),
        }
    }

    /// 是否启用了任一车次条件。
    pub fn is_active(self) -> bool {
        self.classes.is_active() || self.letter.is_active()
    }

    /// 清掉全部车次条件。
    pub fn clear(&mut self) {
        self.classes.clear();
        self.letter.clear();
    }

    /// 车次号是否通过全部车次条件。
    pub fn matches_code(self, code: &str) -> bool {
        self.classes.matches_code(code) && self.letter.matches_code(code)
    }

    /// 结果行是否通过全部车次条件。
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
        assert_eq!(TrainClass::label(TrainClass::HighSpeed), "高速");
        assert_eq!(TrainClass::label(TrainClass::Regular), "普速");
        assert_eq!(TrainClass::label(TrainClass::Suburban), "市郊");
    }

    #[test]
    fn class_filter_selects_exact_categories() {
        // 默认不限制：连未知前缀也保留。
        let filter = TrainClassFilter::default();
        assert!(!filter.is_active());
        assert!(filter.matches_code("G1"));
        assert!(filter.matches_code("D1"));
        assert!(filter.matches_code("Q1"));

        let mut high = TrainClassFilter::new();
        high.select(TrainClass::HighSpeed, true);
        for code in ["X1", "G1", "T1", "K1", "C1"] {
            assert!(high.matches_code(code), "{code}");
        }
        for code in ["D1", "Z1", "N1", "V1", "Y1", "S1", "Q1"] {
            assert!(!high.matches_code(code), "{code}");
        }

        let mut regular = TrainClassFilter::new();
        regular.select(TrainClass::Regular, true);
        for code in ["D1", "Z1", "N1", "V1", "Y1"] {
            assert!(regular.matches_code(code), "{code}");
        }
        for code in ["X1", "G1", "T1", "K1", "C1", "S1", "Q1"] {
            assert!(!regular.matches_code(code), "{code}");
        }

        let mut suburban = TrainClassFilter::new();
        suburban.select(TrainClass::Suburban, true);
        assert!(suburban.matches_code("S1"));
        assert!(suburban.matches_code("s5225"));
        assert!(!suburban.matches_code("C1"));
        assert!(!suburban.matches_code("G1"));
        assert!(!suburban.matches_code("D1"));

        // 多选取并集；未知前缀仍不匹配；清空回到不限制。
        high.select(TrainClass::Regular, true);
        assert!(high.matches_code("G1"));
        assert!(high.matches_code("D1"));
        assert!(!high.matches_code("S1"));
        assert!(!high.matches_code("Q1"));
        high.toggle(TrainClass::HighSpeed);
        assert!(!high.contains(TrainClass::HighSpeed));
        assert!(high.contains(TrainClass::Regular));
        high.clear();
        assert!(high.matches_code("S1"));
        assert!(high.matches_code("Q1"));
        assert_eq!(
            TrainClassFilter::all().classes().collect::<Vec<_>>(),
            TrainClass::ALL
        );
    }

    #[test]
    fn letter_filter_selects_single_prefix() {
        assert_eq!(train_letter("Z322/Z323"), Some('Z'));
        assert_eq!(train_letter(" g532b"), Some('G'));
        assert_eq!(train_letter("1461"), None);
        assert_eq!(train_letter(""), None);

        let mut filter = TrainLetterFilter::default();
        assert!(!filter.is_active());
        assert!(filter.matches_code("G1"));
        assert!(filter.matches_code("Q1"));

        // 小写输入归一化；选中后只看对应字头。
        filter.select(Some('d'));
        assert_eq!(filter.letter(), Some('D'));
        assert!(filter.matches_code("D307"));
        assert!(!filter.matches_code("G1"));
        assert!(!filter.matches_code("Q1"));
        filter.clear();
        assert!(filter.matches_code("G1"));

        // TrainCodeFilter = 等级 + 字头，两者按「且」组合。
        let mut code = TrainCodeFilter::new();
        code.classes.select(TrainClass::HighSpeed, true);
        code.letter.select(Some('g'));
        assert!(code.matches_code("G1"));
        assert!(!code.matches_code("C1"));
        assert!(!code.matches_code("D1"));
        code.classes.clear();
        code.letter.clear();
        assert!(!code.is_active());
        assert!(code.matches_code("D1"));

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
            let mut filter = TrainClassFilter::new();
            filter.select(TrainClass::HighSpeed, true);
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
        filter.code.classes.select(TrainClass::HighSpeed, true);
        let kept: Vec<&str> = filter
            .filter(&hits)
            .into_iter()
            .map(OdResult::display_code)
            .collect();
        assert_eq!(kept, ["G1"]);
        assert!(Condition::matches(
            &OdFilter {
                stations: OdStationFilter {
                    from: Some("北京南".to_owned()),
                    to: Some("上海虹桥".to_owned()),
                },
                code: TrainCodeFilter {
                    classes: {
                        let mut classes = TrainClassFilter::new();
                        classes.select(TrainClass::Regular, true);
                        classes
                    },
                    letter: TrainLetterFilter::new(),
                },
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
