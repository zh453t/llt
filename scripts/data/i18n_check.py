#!/usr/bin/env python3
"""检查数据库内容对 data/i18n/*.tsv 译表的覆盖率，并校验 TSV 结构。

用法：
    py scripts/data/i18n_check.py
    py scripts/data/i18n_check.py --db out/timetable/llt-timetable.sqlite --strict
    py scripts/data/i18n_check.py --json --list-missing 10

与 `llt check --i18n` 口径一致：地名（stations ∪ route_nodes ∪ city_nodes）、
线路（lines.line_name）、车种（trains.type）、担当（duties.company）、
含中文的编组（duties.formation）、餐车文法（dining_cars.coach）。
该项只报告缺口，不要求机器上有 Rust 构建产物；`--strict` 时有缺口返回 1。
"""

from __future__ import annotations

import argparse
import json
import re
import sqlite3
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DATA_DIR = REPO_ROOT / "data" / "i18n"
DEFAULT_DB = REPO_ROOT / "out" / "timetable" / "llt-timetable.sqlite"
FIXTURE_DB = REPO_ROOT / "fixtures" / "llt-timetable.sqlite"

CATALOGS = {
    "places": ("places.tsv", ["ref", "en", "ja", "aliases", "source"]),
    "lines": ("lines.tsv", ["ref", "en", "ja", "aliases", "source"]),
    "train_types": ("train_types.tsv", ["ref", "en", "ja"]),
    "companies": ("companies.tsv", ["ref", "en", "ja"]),
    "formations": ("formations.tsv", ["ref", "en", "ja"]),
}

COACH_RE = re.compile(
    r"^(?:"
    r"无餐车"
    r"|\d{1,2}(?:\(\d{1,2}\))?车(?:\[餐\]|有餐座(?:\(餐座已售票\))?|无餐座)?"
    r")$"
)


def load_catalog(name: str) -> tuple[dict[str, tuple[str, str]], list[str]]:
    filename, expected = CATALOGS[name]
    path = DATA_DIR / filename
    errors: list[str] = []
    entries: dict[str, tuple[str, str]] = {}
    text = path.read_text(encoding="utf-8")
    if text.startswith("\ufeff"):
        text = text[1:]
    seen_header = False
    for line_no, raw in enumerate(text.splitlines(), start=1):
        if not raw.strip() or raw.lstrip().startswith("#"):
            continue
        cols = [cell.strip() for cell in raw.split("\t")]
        if not seen_header:
            if cols[: len(expected)] != expected:
                errors.append(f"{filename}:{line_no}: 表头应为 {expected}，实际为 {cols}")
            seen_header = True
            continue
        if len(cols) < len(expected):
            errors.append(f"{filename}:{line_no}: 列数不足：{raw!r}")
            continue
        ref = cols[0]
        if not ref:
            errors.append(f"{filename}:{line_no}: ref 不能为空")
            continue
        if ref in entries:
            errors.append(f"{filename}:{line_no}: 重复的 ref {ref!r}")
            continue
        entries[ref] = (cols[1], cols[2])
    if not seen_header:
        errors.append(f"{filename}: 缺少表头")
    return entries, errors


def distinct(conn: sqlite3.Connection, sql: str) -> list[str]:
    return [row[0] for row in conn.execute(sql).fetchall() if row[0] is not None]


def domain_report(refs: list[str], entries: dict[str, tuple[str, str]]) -> dict:
    en_missing = []
    ja_missing = []
    en = ja = 0
    for ref in refs:
        value = entries.get(ref)
        if value and value[0]:
            en += 1
        else:
            en_missing.append(ref)
        if value and value[1]:
            ja += 1
        else:
            ja_missing.append(ref)
    return {
        "total": len(refs),
        "en": en,
        "ja": ja,
        "en_missing": en_missing,
        "ja_missing": ja_missing,
    }


def build_report(db_path: Path) -> tuple[dict, list[str]]:
    tsv_errors: list[str] = []
    catalogs: dict[str, dict[str, tuple[str, str]]] = {}
    for name in CATALOGS:
        entries, errors = load_catalog(name)
        catalogs[name] = entries
        tsv_errors.extend(errors)

    conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    try:
        places = distinct(
            conn,
            """SELECT name FROM (
                   SELECT station AS name FROM stations
                   UNION SELECT name FROM route_nodes
                   UNION SELECT city FROM city_nodes
               ) ORDER BY name""",
        )
        lines = distinct(
            conn,
            "SELECT DISTINCT line_name FROM lines WHERE line_name IS NOT NULL AND line_name <> \'\' ORDER BY line_name",
        )
        train_types = distinct(
            conn,
            "SELECT DISTINCT type FROM trains WHERE type IS NOT NULL AND type <> \'\' ORDER BY type",
        )
        companies = distinct(
            conn,
            "SELECT DISTINCT company FROM duties WHERE company IS NOT NULL AND company <> \'\' ORDER BY company",
        )
        formations_all = distinct(
            conn,
            "SELECT DISTINCT formation FROM duties WHERE formation IS NOT NULL AND formation <> \'\' ORDER BY formation",
        )
        formations = [value for value in formations_all if any(ord(ch) > 127 for ch in value)]
        coaches = distinct(
            conn,
            "SELECT DISTINCT coach FROM dining_cars WHERE coach IS NOT NULL AND coach <> \'\' ORDER BY coach",
        )
    finally:
        conn.close()

    unparsed = [coach for coach in coaches if not COACH_RE.match(coach)]
    report = {
        "places": domain_report(places, catalogs["places"]),
        "lines": domain_report(lines, catalogs["lines"]),
        "train_types": domain_report(train_types, catalogs["train_types"]),
        "companies": domain_report(companies, catalogs["companies"]),
        "formations": domain_report(formations, catalogs["formations"]),
        "dining": {
            "total": len(coaches),
            "parsed": len(coaches) - len(unparsed),
            "unparsed": unparsed,
        },
    }
    report["complete"] = (
        not tsv_errors
        and all(
            not report[key]["en_missing"] and not report[key]["ja_missing"]
            for key in ("places", "lines", "train_types", "companies", "formations")
        )
        and not unparsed
    )
    return report, tsv_errors


def print_human(report: dict, tsv_errors: list[str], list_missing: int) -> None:
    labels = [
        ("places", "地名"),
        ("lines", "线路"),
        ("train_types", "车种"),
        ("companies", "担当"),
        ("formations", "编组"),
    ]
    for key, label in labels:
        value = report[key]
        mark = "ok" if not value["en_missing"] and not value["ja_missing"] else "缺"
        print(
            f"{label:<4} en {value['en']}/{value['total']}  ja {value['ja']}/{value['total']}  [{mark}]"
        )
        if list_missing:
            missing = list(dict.fromkeys(value["en_missing"] + value["ja_missing"]))
            for item in missing[:list_missing]:
                print(f"       - {item}")
    dining = report["dining"]
    print(f"餐车 解析 {dining['parsed']}/{dining['total']}")
    for coach in dining["unparsed"][: list_missing or None]:
        print(f"       - {coach}")
    if tsv_errors:
        print("\nTSV 结构错误：")
        for error in tsv_errors:
            print(f"  ! {error}")
    print()
    if report["complete"]:
        print("结论: 译表覆盖完整。")
    else:
        print("结论: 译表有缺口（或 TSV 结构有误）。")


def check_fonts() -> list[str]:
    """检查随包粗体 cmap 覆盖：中文/英文走 llt-bold.otf，日文走 llt-bold-jp.otf。"""
    try:
        from fontTools.ttLib import TTFont
    except ImportError:
        return ["未安装 fontTools，跳过 --fonts 检查"]
    font_dir = REPO_ROOT / "android" / "app" / "src" / "main" / "assets" / "fonts"
    errors: list[str] = []
    fonts = {
        "zh": (font_dir / "llt-bold.otf", {"places", "lines", "train_types", "companies", "formations"}),
        "ja": (font_dir / "llt-bold-jp.otf", {"places", "lines", "train_types", "companies", "formations"}),
    }
    cmaps = {}
    for lang, (path, _) in fonts.items():
        if not path.is_file():
            errors.append(f"缺少随包字体：{path}")
            continue
        cmaps[lang] = set(TTFont(str(path)).getBestCmap())
    ui_rows = [row for row in _read_tsv(DATA_DIR / "ui.tsv")]
    ui_cols = {"zh": 1, "en": 2, "ja": 3}
    for lang, cmap in cmaps.items():
        needed: dict[str, set[str]] = {"ui": set()}
        col = ui_cols[lang]
        for row in ui_rows:
            if len(row) > col:
                needed["ui"].update(row[col])
        if lang == "ja":
            for name in ("places", "lines", "train_types", "companies", "formations"):
                needed[name] = set()
                for row in _read_tsv(DATA_DIR / CATALOGS[name][0]):
                    needed[name].update(row[0])
                    if len(row) > 2:
                        needed[name].update(row[2])
        else:
            for name in ("places", "lines", "train_types", "companies", "formations"):
                needed[name] = set()
                for row in _read_tsv(DATA_DIR / CATALOGS[name][0]):
                    needed[name].update(row[0])
                    if len(row) > 1:
                        needed[name].update(row[1])
        for category, chars in needed.items():
            missing = sorted(ch for ch in chars if ch.strip() and ord(ch) not in cmap)
            if missing:
                errors.append(f"{lang} 字体缺 {category} 字符：" + "".join(missing[:40]))
    return errors


def _read_tsv(path: Path) -> list[list[str]]:
    return [line.split("\t") for line in path.read_text(encoding="utf-8").splitlines()[1:]]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--db", type=Path, default=None, help="SQLite 数据库路径")
    parser.add_argument("--json", action="store_true", help="输出 JSON")
    parser.add_argument("--strict", action="store_true", help="有缺口时返回 1")
    parser.add_argument(
        "--list-missing",
        type=int,
        default=0,
        metavar="N",
        help="每个域最多列出 N 个缺口（0 只显示汇总）",
    )
    parser.add_argument(
        "--fonts",
        action="store_true",
        help="同时检查随包粗体字体 cmap 是否覆盖对应语言的译文（需要 fontTools）",
    )
    args = parser.parse_args()
    db_path = args.db or (DEFAULT_DB if DEFAULT_DB.is_file() else FIXTURE_DB)
    if not db_path.is_file():
        print(f"找不到数据库：{db_path}", file=sys.stderr)
        return 2
    report, tsv_errors = build_report(db_path)
    if args.fonts:
        font_errors = check_fonts()
        tsv_errors.extend(font_errors)
    if args.json:
        print(json.dumps({"tsv_errors": tsv_errors, **report}, ensure_ascii=False, indent=2))
    else:
        print_human(report, tsv_errors, args.list_missing)
    if args.strict and (tsv_errors or not report["complete"]):
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
