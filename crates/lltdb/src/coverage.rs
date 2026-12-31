//! 数据库内容对运行期译表的覆盖率报告（`llt check --i18n` 与脚本共用）。
//!
//! 只报告缺口，不改库、不要求全量完整；具体缺口可由发版前在完整库上运行查看。

use llt_i18n::Locale;
use llt_i18n::data;

use crate::Db;

/// 一个域的双语覆盖率。
#[derive(Debug, Clone, Default)]
pub struct DomainCoverage {
    /// 该域在库里的唯一值数量。
    pub total: usize,
    /// 已翻成英文的数量。
    pub en: usize,
    /// 已翻成日文的数量。
    pub ja: usize,
    /// 缺英文译文的原名。
    pub en_missing: Vec<String>,
    /// 缺日文译文的原名。
    pub ja_missing: Vec<String>,
}

impl DomainCoverage {
    /// 该域中英 / 日是否都已齐全。
    pub fn is_complete(&self) -> bool {
        self.en_missing.is_empty() && self.ja_missing.is_empty()
    }
}

/// 完整覆盖率报告。
#[derive(Debug, Clone, Default)]
pub struct CoverageReport {
    /// 地名：`stations ∪ route_nodes ∪ city_nodes`。
    pub places: DomainCoverage,
    /// 原子线路名：`lines.line_name`。
    pub lines: DomainCoverage,
    /// 车种类别：`trains.type`。
    pub train_types: DomainCoverage,
    /// 担当企业：`duties.company`。
    pub companies: DomainCoverage,
    /// 含中文的编组 / 车型备注：`duties.formation`。
    pub formations: DomainCoverage,
    /// 餐车写法（`dining_cars.coach` 的唯一值）总数。
    pub dining_total: usize,
    /// 能解析成结构化餐车的写法数量。
    pub dining_parsed: usize,
    /// 未能解析的餐车写法。
    pub dining_unparsed: Vec<String>,
}

impl CoverageReport {
    /// 所有核心域是否都齐全（含餐车全部可解析）。
    pub fn is_complete(&self) -> bool {
        self.places.is_complete()
            && self.lines.is_complete()
            && self.train_types.is_complete()
            && self.companies.is_complete()
            && self.formations.is_complete()
            && self.dining_unparsed.is_empty()
    }
}

/// 统计当前数据库相对 `llt-i18n` 内嵌译表的覆盖率。
pub fn coverage(db: &Db) -> rusqlite::Result<CoverageReport> {
    let places = distinct(
        db,
        "SELECT name FROM (
             SELECT station AS name FROM stations
             UNION SELECT name FROM route_nodes
             UNION SELECT city FROM city_nodes
         ) ORDER BY name",
    )?;
    let lines = distinct(
        db,
        "SELECT DISTINCT line_name FROM lines
         WHERE line_name IS NOT NULL AND line_name <> '' ORDER BY line_name",
    )?;
    let train_types = distinct(
        db,
        "SELECT DISTINCT type FROM trains
         WHERE type IS NOT NULL AND type <> '' ORDER BY type",
    )?;
    let companies = distinct(
        db,
        "SELECT DISTINCT company FROM duties
         WHERE company IS NOT NULL AND company <> '' ORDER BY company",
    )?;
    let formations = distinct(
        db,
        "SELECT DISTINCT formation FROM duties
         WHERE formation IS NOT NULL AND formation <> '' ORDER BY formation",
    )?
    .into_iter()
    .filter(|value| !value.is_ascii())
    .collect::<Vec<_>>();

    let dining_coaches = distinct(
        db,
        "SELECT DISTINCT coach FROM dining_cars
         WHERE coach IS NOT NULL AND coach <> '' ORDER BY coach",
    )?;
    let mut dining_unparsed = Vec::new();
    for coach in &dining_coaches {
        if crate::extras::parse_dining_coach(coach).is_none() {
            dining_unparsed.push(coach.clone());
        }
    }

    Ok(CoverageReport {
        places: domain(&places, data::place_display),
        lines: domain(&lines, data::line_display),
        train_types: domain(&train_types, |locale, value| {
            data::train_type_display(locale, value)
        }),
        companies: domain(&companies, |locale, value| {
            data::company_display(locale, value)
        }),
        formations: domain(&formations, |locale, value| {
            data::formation_display(locale, value)
        }),
        dining_total: dining_coaches.len(),
        dining_parsed: dining_coaches.len() - dining_unparsed.len(),
        dining_unparsed,
    })
}

fn distinct(db: &Db, sql: &str) -> rusqlite::Result<Vec<String>> {
    let mut stmt = db.conn.prepare(sql)?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    rows.collect()
}

fn domain(
    names: &[String],
    lookup: impl Fn(Locale, &str) -> Option<&'static str>,
) -> DomainCoverage {
    let mut coverage = DomainCoverage {
        total: names.len(),
        ..DomainCoverage::default()
    };
    for name in names {
        if lookup(Locale::En, name).is_some() {
            coverage.en += 1;
        } else {
            coverage.en_missing.push(name.clone());
        }
        if lookup(Locale::Ja, name).is_some() {
            coverage.ja += 1;
        } else {
            coverage.ja_missing.push(name.clone());
        }
    }
    coverage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_core_domains_are_complete() {
        let path = crate::test_db_path();
        if !path.is_file() {
            return;
        }
        let db = Db::open(&path).unwrap();
        let report = coverage(&db).unwrap();
        assert!(report.places.total >= 36, "{:?}", report.places);
        assert!(
            report.places.is_complete(),
            "fixture 地名应全部覆盖：{:?}",
            report.places.en_missing
        );
        assert!(report.lines.is_complete(), "{:?}", report.lines.en_missing);
        assert!(
            report.train_types.is_complete(),
            "{:?}",
            report.train_types.en_missing
        );
        assert!(report.companies.is_complete());
        assert!(report.formations.is_complete());
        assert_eq!(report.dining_total, report.dining_parsed);
        assert!(report.is_complete());
    }
}
