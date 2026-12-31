//! 从 `data/i18n/ui.tsv` 生成 `Key` 枚举与每语言的穷尽 match。
//!
//! 只依赖 std。TSV 是唯一文案源：缺列、空文案、重复键都直接让构建失败，
//! 相当于把「新增文案必须同时有三种语言」变成编译期约束。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let tsv_path = manifest.join("../../data/i18n/ui.tsv");
    println!("cargo:rerun-if-changed={}", tsv_path.display());

    let text = fs::read_to_string(&tsv_path)
        .unwrap_or_else(|err| panic!("读不到 {}：{err}", tsv_path.display()));
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);

    let mut rows: Vec<Row> = Vec::new();
    let mut seen_header = false;
    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if !seen_header {
            let header_ok = cols.len() >= 4
                && cols[0] == "key"
                && cols[1] == "zh-CN"
                && cols[2] == "en"
                && cols[3] == "ja";
            assert!(
                header_ok,
                "{}:{}: 表头必须是 key\\tzh-CN\\ten\\tja\\tnote，实际为 {line:?}",
                tsv_path.display(),
                line_no + 1
            );
            seen_header = true;
            continue;
        }
        assert!(
            cols.len() >= 4,
            "{}:{}: 至少需要 4 列（key, zh-CN, en, ja）",
            tsv_path.display(),
            line_no + 1
        );
        let key = cols[0].trim();
        assert!(
            valid_key(key),
            "{}:{}: 键名必须是 UpperCamelCase 标识符：{key:?}",
            tsv_path.display(),
            line_no + 1
        );
        let zh = cols[1].trim();
        let en = cols[2].trim();
        let ja = cols[3].trim();
        for (name, value) in [("zh-CN", zh), ("en", en), ("ja", ja)] {
            assert!(
                !value.is_empty(),
                "{}:{}: 键 {key} 缺少 {name} 文案",
                tsv_path.display(),
                line_no + 1
            );
        }
        assert!(
            !rows.iter().any(|row| row.key == key),
            "{}:{}: 重复的键 {key}",
            tsv_path.display(),
            line_no + 1
        );
        rows.push(Row {
            key: key.to_owned(),
            zh: zh.to_owned(),
            en: en.to_owned(),
            ja: ja.to_owned(),
        });
    }
    assert!(seen_header, "{}: 缺少表头", tsv_path.display());
    assert!(!rows.is_empty(), "{}: 没有任何文案", tsv_path.display());

    let mut out = String::new();
    out.push_str("/// 一条界面文案的键。\n");
    out.push_str("#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]\n");
    out.push_str("pub enum Key {\n");
    for row in &rows {
        out.push_str(&format!("    /// {}\n", escape_doc(&row.zh)));
        out.push_str(&format!("    {},\n", row.key));
    }
    out.push_str("}\n\n");
    out.push_str("impl Key {\n");
    out.push_str("    /// 全部键，供覆盖测试与导出脚本遍历。\n");
    out.push_str("    pub const ALL: &'static [Self] = &[\n");
    for row in &rows {
        out.push_str(&format!("        Self::{},\n", row.key));
    }
    out.push_str("    ];\n");
    out.push_str("}\n\n");
    out.push_str("/// 取某语言下的界面文案。\n");
    out.push_str("pub fn text(key: Key, locale: Locale) -> &'static str {\n");
    out.push_str("    match locale {\n");
    for (arm, field) in [("ZhCn", "zh"), ("En", "en"), ("Ja", "ja")] {
        out.push_str(&format!("        Locale::{arm} => match key {{\n"));
        for row in &rows {
            out.push_str(&format!(
                "            Key::{} => {},\n",
                row.key,
                rust_str(row_value(row, field))
            ));
        }
        out.push_str("        },\n");
    }
    out.push_str("    }\n");
    out.push_str("}\n");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let generated = out_dir.join("ui.rs");
    fs::write(&generated, out).expect("写生成的 ui.rs 失败");

    validate_data_catalogs(&manifest);
}

/// 数据译表（`places` / `lines` / `train_types` / `companies` / `formations`）的结构校验：
/// 表头、列数、唯一且非空 `ref`。允许译文为空（运行期回退中文原名），但结构错误直接编译失败。
fn validate_data_catalogs(manifest: &Path) {
    let dir = manifest.join("../../data/i18n");
    let files: &[(&str, &[&str])] = &[
        ("places.tsv", &["ref", "en", "ja", "aliases", "source"]),
        ("lines.tsv", &["ref", "en", "ja", "aliases", "source"]),
        ("train_types.tsv", &["ref", "en", "ja"]),
        ("companies.tsv", &["ref", "en", "ja"]),
        ("formations.tsv", &["ref", "en", "ja"]),
    ];
    for &(file, expected) in files {
        let path = dir.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("读不到 {}：{err}", path.display()));
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut seen_header = false;
        let mut refs = std::collections::HashSet::new();
        for (line_no, raw) in text.lines().enumerate() {
            let line = raw.trim_end_matches('\r');
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = line.split('\t').map(str::trim).collect();
            if !seen_header {
                assert!(
                    cols.len() >= expected.len()
                        && expected
                            .iter()
                            .zip(cols.iter())
                            .all(|(want, got)| want.eq_ignore_ascii_case(got)),
                    "{}:{}: 表头应为 {:?}，实际为 {line:?}",
                    path.display(),
                    line_no + 1,
                    expected
                );
                seen_header = true;
                continue;
            }
            assert!(
                cols.len() >= expected.len(),
                "{}:{}: 至少需要 {} 列",
                path.display(),
                line_no + 1,
                expected.len()
            );
            let key = cols[0];
            assert!(
                !key.is_empty(),
                "{}:{}: ref 不能为空",
                path.display(),
                line_no + 1
            );
            assert!(
                refs.insert(key.to_owned()),
                "{}:{}: 重复的 ref {key:?}",
                path.display(),
                line_no + 1
            );
        }
        assert!(seen_header, "{}: 缺少表头", path.display());
    }
}

struct Row {
    key: String,
    zh: String,
    en: String,
    ja: String,
}

fn row_value<'a>(row: &'a Row, field: &str) -> &'a str {
    match field {
        "zh" => &row.zh,
        "en" => &row.en,
        "ja" => &row.ja,
        _ => unreachable!(),
    }
}

fn valid_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.all(|ch| ch.is_ascii_alphanumeric()) && !key.contains("__")
}

fn escape_doc(text: &str) -> String {
    text.replace(['\r', '\n', '\t'], " ")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn rust_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
