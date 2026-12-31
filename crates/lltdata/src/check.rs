//! 版本比对：本地库与线上数据哪个新、要不要重建。
//!
//! `llt check`、`llt build`、界面的「检查更新」都用这里的同一套判断，
//! 免得命令行与界面给出互相矛盾的结论。

use llt_i18n::{Key, Locale, text};

use crate::export::SCHEMA_VERSION;
use crate::local::LocalState;
use crate::update::RemoteVersion;

/// 版本比对结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// 本地库已是最新，可以跳过构建。
    UpToDate,
    /// 需要（重新）构建，附规范中文原因（CLI 直接打印）。
    Rebuild(String),
    /// 本地比线上新，默认不覆盖。
    LocalNewer,
}

impl Decision {
    /// 按语言给出「需要重建」的原因；其它结论返回 `None`。
    ///
    /// `Rebuild` 里存的是规范中文（兼容 CLI 与旧测试），界面展示一律走这里。
    pub fn reason_message(&self, locale: Locale) -> Option<String> {
        match self {
            Self::Rebuild(reason) => Some(localize_reason(reason, locale)),
            Self::UpToDate | Self::LocalNewer => None,
        }
    }
}

/// 本地库本身出了什么问题（结构化，供界面按语言展示）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalProblem {
    /// 打不开数据库文件。
    Unreadable,
    /// 没有 `meta` 表。
    NoMeta,
    /// 缺少必需的数据表。
    MissingTables(Vec<String>),
    /// `--csv` 产物缺少必需文件。
    MissingCsv(Vec<String>),
    /// `meta` 记的行数与实际行数不符。
    RowCountMismatch {
        /// 表名。
        table: String,
        /// `meta` 里的行数。
        expected: i64,
        /// 实际行数。
        actual: i64,
    },
    /// 库结构版本与当前工具不一致。
    SchemaTooOld {
        /// 库里的结构版本，缺失为 `None`。
        found: Option<i64>,
        /// 当前工具期望的版本。
        expected: i64,
    },
    /// 其它未归类的原始说明。
    Other(String),
}

impl LocalProblem {
    /// 按语言给出用户可见的问题说明。
    pub fn message(&self, locale: Locale) -> String {
        match self {
            Self::Unreadable => text(Key::LibProblemUnreadable, locale).to_owned(),
            Self::NoMeta => text(Key::LibProblemNoMeta, locale).to_owned(),
            Self::MissingTables(items) => fill(
                Key::LibProblemMissingTables,
                locale,
                &[("items", &join_list(items, locale))],
            ),
            Self::MissingCsv(items) => fill(
                Key::LibProblemMissingCsv,
                locale,
                &[("items", &join_list(items, locale))],
            ),
            Self::RowCountMismatch {
                table,
                expected,
                actual,
            } => fill(
                Key::LibProblemRowCountMismatch,
                locale,
                &[
                    ("table", table),
                    ("expected", &expected.to_string()),
                    ("actual", &actual.to_string()),
                ],
            ),
            Self::SchemaTooOld { found, expected } => fill(
                Key::LibProblemSchemaTooOld,
                locale,
                &[
                    (
                        "found",
                        &describe_version_with_locale(
                            found.map(|value| value.to_string()).as_deref(),
                            locale,
                        ),
                    ),
                    ("expected", &expected.to_string()),
                ],
            ),
            Self::Other(note) => note.clone(),
        }
    }

    /// 把 `LocalState.problems` 里的规范中文逐条还原成结构化问题。
    ///
    /// 识别用的前缀取自同一批 `Lib*` 模板的中文原文，避免库里再散落一份中文。
    pub fn parse_all(problems: &[String]) -> Vec<Self> {
        problems.iter().map(|note| parse_problem(note)).collect()
    }
}

/// 判定逻辑。
///
/// `force` 直接把结论定成重建；本地库缺失 / 结构过旧 / 不完整一律重建；
/// 线上版本拿不到时**不当作最新**（宁可多下一次，也不要卡在坏库上）。
pub fn decide(local: Option<&LocalState>, remote: Option<&RemoteVersion>, force: bool) -> Decision {
    if force {
        return Decision::Rebuild(fill(Key::LibDecisionForced, Locale::ZhCn, &[]));
    }
    let Some(local) = local else {
        return Decision::Rebuild(fill(Key::LibDecisionNoLocalDb, Locale::ZhCn, &[]));
    };
    if let Some(problem) = local_problem(local) {
        return Decision::Rebuild(problem);
    }

    let Some(remote) = remote else {
        return Decision::Rebuild(fill(Key::LibDecisionNoRemote, Locale::ZhCn, &[]));
    };
    let Some(remote_version) = remote.data_version.as_deref() else {
        return Decision::Rebuild(fill(Key::LibDecisionNoRemoteData, Locale::ZhCn, &[]));
    };
    if local.data_version.is_none() {
        return Decision::Rebuild(fill(Key::LibDecisionNoLocalVersion, Locale::ZhCn, &[]));
    }

    match remote.data_is_newer_than(local.data_version.as_deref()) {
        Some(true) => Decision::Rebuild(fill(
            Key::LibDecisionNewData,
            Locale::ZhCn,
            &[
                ("from", local.data_version.as_deref().unwrap_or("?")),
                ("to", remote_version),
            ],
        )),
        Some(false) if local.data_version.as_deref() == Some(remote_version) => Decision::UpToDate,
        Some(false) => Decision::LocalNewer,
        // 版本号格式异常：当作“不确定”，宁可重建。
        None => Decision::Rebuild(fill(Key::LibDecisionVersionUncomparable, Locale::ZhCn, &[])),
    }
}

/// 本地库本身能不能用：缺表 / 行数不符 / 结构版本不符时返回规范中文原因，
/// 可用时返回 `None`。按语言取文案请用 [`local_problem_with_locale`]。
///
/// 与 [`decide`] 的前两步是同一套口径。界面靠它决定「能不能放用户进查询页」：
/// 结构过旧的库 `lltdb::Db::open` 也放得进来（它只看三张主表在不在），之后每条查询
/// 都甩一句 `no such column: …`，用户看不出这是「应用更新了、数据要重建」。
pub fn local_problem(local: &LocalState) -> Option<String> {
    local_problem_with_locale(local, Locale::ZhCn)
}

/// 与 [`local_problem`] 同口径，但按 `locale` 给出用户可见文案。
pub fn local_problem_with_locale(local: &LocalState, locale: Locale) -> Option<String> {
    if !local.usable() {
        let problems = LocalProblem::parse_all(&local.problems)
            .iter()
            .map(|problem| problem.message(locale))
            .collect::<Vec<_>>()
            .join(join_sep(locale));
        return Some(fill(
            Key::LibProblemUnusable,
            locale,
            &[("problems", &problems)],
        ));
    }
    if !local.schema_current(SCHEMA_VERSION) {
        return Some(
            LocalProblem::SchemaTooOld {
                found: local.schema_version,
                expected: SCHEMA_VERSION,
            }
            .message(locale),
        );
    }
    None
}

/// 版本号便于在提示文案里展示（中文，兼容 CLI）。
pub fn describe_version(version: Option<&str>) -> String {
    describe_version_with_locale(version, Locale::ZhCn)
}

/// 按语言展示版本号；缺失时用 `LibProblemVersionUnknown`。
pub fn describe_version_with_locale(version: Option<&str>, locale: Locale) -> String {
    version
        .map(str::to_owned)
        .unwrap_or_else(|| text(Key::LibProblemVersionUnknown, locale).to_owned())
}

/// 把 `key` 模板中的占位符依次替换掉。
fn fill(key: Key, locale: Locale, pairs: &[(&str, &str)]) -> String {
    let mut out = text(key, locale).to_owned();
    for (name, value) in pairs {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

fn join_list(items: &[String], locale: Locale) -> String {
    let sep = list_sep(locale);
    items.join(sep)
}

fn list_sep(locale: Locale) -> &'static str {
    let sep = text(Key::LibProblemListSep, locale);
    if sep == "," { ", " } else { sep }
}

fn join_sep(locale: Locale) -> &'static str {
    let sep = text(Key::LibProblemJoinSep, locale);
    if sep == ";" { "; " } else { sep }
}

fn parse_problem(note: &str) -> LocalProblem {
    let zh = |key| text(key, Locale::ZhCn);
    if note == zh(Key::LibProblemUnreadable) {
        return LocalProblem::Unreadable;
    }
    if note == zh(Key::LibProblemNoMeta) {
        return LocalProblem::NoMeta;
    }
    if let Some(rest) = note.strip_prefix(prefix_of(Key::LibProblemMissingTables)) {
        return LocalProblem::MissingTables(split_list(rest));
    }
    if let Some(rest) = note.strip_prefix(prefix_of(Key::LibProblemMissingCsv)) {
        return LocalProblem::MissingCsv(split_list(rest));
    }
    if let Some((table, expected, actual)) = parse_row_mismatch(note) {
        return LocalProblem::RowCountMismatch {
            table,
            expected,
            actual,
        };
    }
    LocalProblem::Other(note.to_owned())
}

fn prefix_of(key: Key) -> &'static str {
    let zh = text(key, Locale::ZhCn);
    zh.split_once('{').map_or(zh, |(prefix, _)| prefix)
}

fn split_list(rest: &str) -> Vec<String> {
    rest.split(", ").map(str::to_owned).collect()
}

/// 从规范中文「{table} 行数不符（meta 记 {expected}，实际 {actual}）」里反推字段。
fn parse_row_mismatch(note: &str) -> Option<(String, i64, i64)> {
    let zh = text(Key::LibProblemRowCountMismatch, Locale::ZhCn);
    let after_table = zh.strip_prefix("{table}")?;
    let (s0, after_expected) = after_table.split_once("{expected}")?;
    let (s1, s2) = after_expected.split_once("{actual}")?;
    let position = note.find(s0)?;
    let table = note[..position].to_owned();
    let numbers = note[position + s0.len()..].strip_suffix(s2)?;
    let (expected, actual) = numbers.split_once(s1)?;
    Some((table, expected.parse().ok()?, actual.parse().ok()?))
}

/// 把 `Decision::Rebuild` 里的规范中文原因翻成指定语言。
fn localize_reason(reason: &str, locale: Locale) -> String {
    let zh = |key| text(key, Locale::ZhCn).to_owned();
    for key in [
        Key::LibDecisionForced,
        Key::LibDecisionNoLocalDb,
        Key::LibDecisionNoRemote,
        Key::LibDecisionNoRemoteData,
        Key::LibDecisionNoLocalVersion,
        Key::LibDecisionVersionUncomparable,
    ] {
        if reason == zh(key) {
            return text(key, locale).to_owned();
        }
    }
    let unusable_prefix = prefix_of(Key::LibProblemUnusable);
    if let Some(rest) = reason.strip_prefix(unusable_prefix) {
        let sep = text(Key::LibProblemJoinSep, Locale::ZhCn);
        let problems = rest
            .split(sep)
            .map(|note| parse_problem(note).message(locale))
            .collect::<Vec<_>>()
            .join(join_sep(locale));
        return fill(Key::LibProblemUnusable, locale, &[("problems", &problems)]);
    }
    if let Some(schema) = parse_schema_too_old(reason) {
        return LocalProblem::SchemaTooOld {
            found: schema,
            expected: SCHEMA_VERSION,
        }
        .message(locale);
    }
    // 发现新数据 {from} → {to}
    let zh_new = text(Key::LibDecisionNewData, Locale::ZhCn);
    if let Some((head, tail)) = zh_new.split_once("{from}")
        && let Some((mid, _)) = tail.split_once("{to}")
        && let Some(rest) = reason.strip_prefix(head)
        && let Some((from, to)) = rest.split_once(mid)
    {
        return fill(
            Key::LibDecisionNewData,
            locale,
            &[("from", from), ("to", to)],
        );
    }
    reason.to_owned()
}

/// 从规范中文结构版本提示里取出 `found`；取不到返回 `None`（交由兜底原样显示）。
fn parse_schema_too_old(reason: &str) -> Option<Option<i64>> {
    let zh = text(Key::LibProblemSchemaTooOld, Locale::ZhCn);
    let (s0, rest) = zh.split_once("{found}")?;
    let (s1, s2) = rest.split_once("{expected}")?;
    let after = reason.strip_prefix(s0)?;
    let (found, rest) = after.split_once(s1)?;
    let expected = rest.strip_suffix(s2)?.parse::<i64>().ok()?;
    if expected != SCHEMA_VERSION {
        return None;
    }
    if found == text(Key::LibProblemVersionUnknown, Locale::ZhCn) {
        return Some(None);
    }
    Some(found.parse::<i64>().ok())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn state(version: &str, schema: i64) -> LocalState {
        LocalState {
            path: PathBuf::from("db.sqlite"),
            data_version: Some(version.to_owned()),
            schema_version: Some(schema),
            generator: Some("llt 0.1.0".to_owned()),
            built_at: Some("2026-11-05T06:20:00Z".to_owned()),
            remote_app_version: Some("5.3.7".to_owned()),
            problems: Vec::new(),
        }
    }

    fn remote(version: &str) -> RemoteVersion {
        RemoteVersion {
            data_version: Some(version.to_owned()),
            app_version: Some("5.3.7".to_owned()),
            ..Default::default()
        }
    }

    #[test]
    fn same_version_is_up_to_date() {
        let local = state("20261108", SCHEMA_VERSION);
        assert_eq!(
            decide(Some(&local), Some(&remote("20261108")), false),
            Decision::UpToDate
        );
    }

    #[test]
    fn newer_remote_triggers_rebuild() {
        let local = state("20261105", SCHEMA_VERSION);
        let decision = decide(Some(&local), Some(&remote("20261108")), false);
        assert!(matches!(decision, Decision::Rebuild(_)));
        assert_eq!(
            decision.reason_message(Locale::ZhCn).as_deref(),
            Some("发现新数据 20261105 → 20261108")
        );
        assert_eq!(
            decision.reason_message(Locale::En).as_deref(),
            Some("New data available: 20261105 → 20261108")
        );
    }

    #[test]
    fn newer_local_is_not_overwritten() {
        let local = state("20261201", SCHEMA_VERSION);
        assert_eq!(
            decide(Some(&local), Some(&remote("20261108")), false),
            Decision::LocalNewer
        );
    }

    #[test]
    fn force_always_rebuilds() {
        let local = state("20261108", SCHEMA_VERSION);
        let decision = decide(Some(&local), Some(&remote("20261108")), true);
        assert!(matches!(decision, Decision::Rebuild(_)));
        assert_eq!(
            decision.reason_message(Locale::En).as_deref(),
            Some("Forced rebuild")
        );
    }

    #[test]
    fn stale_schema_rebuilds_even_without_update() {
        let local = state("20261108", SCHEMA_VERSION - 1);
        let decision = decide(Some(&local), Some(&remote("20261108")), false);
        assert!(matches!(decision, Decision::Rebuild(_)));
        assert!(
            decision
                .reason_message(Locale::ZhCn)
                .unwrap()
                .contains("需要重建")
        );
    }

    #[test]
    fn broken_or_missing_local_rebuilds() {
        assert!(matches!(
            decide(None, Some(&remote("20261108")), false),
            Decision::Rebuild(_)
        ));

        let mut broken = state("20261108", SCHEMA_VERSION);
        broken.problems.push("缺少数据表：stops".to_owned());
        assert!(matches!(
            decide(Some(&broken), Some(&remote("20261108")), false),
            Decision::Rebuild(_)
        ));
    }

    /// 结构过旧 / 缺表要能单独问出来（界面据此把用户挡在查询页外）。
    #[test]
    fn local_problem_explains_stale_or_broken() {
        assert_eq!(local_problem(&state("20261108", SCHEMA_VERSION)), None);

        let stale = state("20261108", SCHEMA_VERSION - 1);
        let problem = local_problem(&stale).expect("结构过旧应报出来");
        assert!(problem.contains("需要重建"), "{problem}");
        assert!(
            local_problem_with_locale(&stale, Locale::En)
                .unwrap()
                .contains("needs to rebuild")
        );
        // 与 decide 给出的原因一致，界面上不会出现两套说法。
        assert_eq!(
            decide(Some(&stale), Some(&remote("20261108")), false),
            Decision::Rebuild(problem)
        );

        let mut broken = state("20261108", SCHEMA_VERSION);
        broken.problems.push("缺少数据表：stops".to_owned());
        assert!(
            local_problem(&broken)
                .expect("缺表应报出来")
                .contains("缺少数据表：stops")
        );
        assert_eq!(
            local_problem_with_locale(&broken, Locale::En).as_deref(),
            Some("Local database is unusable: Missing tables: stops")
        );
    }

    #[test]
    fn local_problem_parses_all_structured_variants() {
        let notes = vec![
            "无法打开数据库".to_owned(),
            "没有 meta 表（不是 llt build 生成的库）".to_owned(),
            "缺少数据表：stations, stops".to_owned(),
            "缺少 CSV 文件：a.csv, b.csv".to_owned(),
            "stations 行数不符（meta 记 100，实际 90）".to_owned(),
        ];
        assert_eq!(
            LocalProblem::parse_all(&notes),
            vec![
                LocalProblem::Unreadable,
                LocalProblem::NoMeta,
                LocalProblem::MissingTables(vec!["stations".to_owned(), "stops".to_owned()]),
                LocalProblem::MissingCsv(vec!["a.csv".to_owned(), "b.csv".to_owned()]),
                LocalProblem::RowCountMismatch {
                    table: "stations".to_owned(),
                    expected: 100,
                    actual: 90,
                },
            ]
        );
        assert_eq!(describe_version(None), "未知");
        assert_eq!(describe_version_with_locale(None, Locale::En), "unknown");
    }

    #[test]
    fn unknown_remote_never_skips() {
        let local = state("20261108", SCHEMA_VERSION);
        assert!(matches!(
            decide(Some(&local), None, false),
            Decision::Rebuild(_)
        ));
        let blank = RemoteVersion {
            data_version: None,
            ..Default::default()
        };
        assert!(matches!(
            decide(Some(&local), Some(&blank), false),
            Decision::Rebuild(_)
        ));
    }
}
