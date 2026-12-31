#!/usr/bin/env python3
"""生成 Android 随包粗体子集（目前用于日文 `llt-bold-jp.otf`）。

源字体：Noto Sans CJK JP Bold（OFL-1.1）。
收录范围：
- 日文假名（平假名 / 片假名 / 半角片假名）与 JIS X 0208 全部字符；
- `data/i18n/*.tsv` 里的全部字符（三语界面文案 + 当前内容译表）；
- 仓库源码里出现的字符（UI 符号、代码内固定文案）；
- 夹具库与（存在时的）本机完整库里的站名 / 线路 / 车种 / 担当 / 编组 / 餐车字符，
  这样日文数据语言缺译回退中文原名时也有同字重字形；
- ASCII、CJK 标点、全角字符与常用箭头 / 符号。

只做子集化，不引入运行时依赖。重新生成：
    py scripts/data/make_bold_font.py --lang ja --source out/NotoSansCJKjp-Bold.otf
"""

from __future__ import annotations

import argparse
import sqlite3
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]


def collect_tsv_chars(chars: set[str]) -> None:
    for path in (REPO_ROOT / "data" / "i18n").glob("*.tsv"):
        chars.update(path.read_text(encoding="utf-8"))


def collect_source_chars(chars: set[str]) -> None:
    roots = [REPO_ROOT / "gui" / "src", REPO_ROOT / "crates", REPO_ROOT / "cli" / "src"]
    for root in roots:
        if not root.exists():
            continue
        for path in root.rglob("*.rs"):
            try:
                chars.update(path.read_text(encoding="utf-8"))
            except UnicodeDecodeError:
                pass


def collect_db_chars(chars: set[str], db_path: Path) -> None:
    if not db_path.is_file():
        return
    try:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
    except sqlite3.Error:
        return
    queries = [
        "SELECT station FROM stations",
        "SELECT name FROM route_nodes",
        "SELECT city FROM city_nodes",
        "SELECT DISTINCT line_name FROM lines",
        "SELECT DISTINCT type FROM trains",
        "SELECT DISTINCT company FROM duties",
        "SELECT DISTINCT formation FROM duties",
        "SELECT DISTINCT coach FROM dining_cars",
    ]
    try:
        for sql in queries:
            try:
                rows = conn.execute(sql).fetchall()
            except sqlite3.Error:
                continue
            for (value,) in rows:
                if isinstance(value, str):
                    chars.update(value)
    finally:
        conn.close()


def jis_x_0208_chars() -> set[str]:
    chars: set[str] = set()
    # Shift_JIS 双字节区：前导 0x81..0x9F / 0xE0..0xEF，尾字节 0x40..0xFC。
    for lead in [*range(0x81, 0xA0), *range(0xE0, 0xF0)]:
        for trail in range(0x40, 0xFD):
            try:
                text = bytes([lead, trail]).decode("shift_jis")
            except UnicodeDecodeError:
                continue
            if len(text) == 1:
                chars.add(text)
    return chars


def charset(lang: str) -> set[str]:
    chars: set[str] = {chr(code) for code in range(0x20, 0x7F)}
    # CJK 标点、全角、平片假名、半角片假名、箭头、常用符号。
    for start, end in [
        (0x2000, 0x206F),
        (0x2190, 0x21FF),
        (0x2460, 0x24FF),
        (0x25A0, 0x25FF),
        (0x3000, 0x30FF),
        (0x31F0, 0x31FF),
        (0xFF00, 0xFFEF),
    ]:
        chars.update(chr(code) for code in range(start, end + 1))
    if lang == "ja":
        chars.update(jis_x_0208_chars())
    elif lang == "zh":
        # GB2312 可解码的两字节字符集（一级 + 二级）。
        for lead in range(0xA1, 0xF8):
            for trail in range(0xA1, 0xFF):
                try:
                    text = bytes([lead, trail]).decode("gb2312")
                except UnicodeDecodeError:
                    continue
                if len(text) == 1:
                    chars.add(text)
    collect_tsv_chars(chars)
    collect_source_chars(chars)
    collect_db_chars(chars, REPO_ROOT / "fixtures" / "llt-timetable.sqlite")
    collect_db_chars(chars, REPO_ROOT / "out" / "timetable" / "llt-timetable.sqlite")
    return chars


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lang", choices=["ja", "zh"], default="ja")
    parser.add_argument("--source", type=Path, required=True, help="源 OTF/TTF 字体")
    parser.add_argument(
        "--output",
        type=Path,
        default=None,
        help="输出路径（默认 android/app/src/main/assets/fonts/llt-bold-jp.otf / llt-bold.otf）",
    )
    args = parser.parse_args()
    output = args.output
    if output is None:
        name = "llt-bold-jp.otf" if args.lang == "ja" else "llt-bold.otf"
        output = REPO_ROOT / "android" / "app" / "src" / "main" / "assets" / "fonts" / name
    if not args.source.is_file():
        print(f"找不到源字体：{args.source}", file=sys.stderr)
        return 2

    from fontTools import subset
    from fontTools.ttLib import TTFont

    wanted = {ch for ch in charset(args.lang) if ch >= " " and ch != "\x7f"}
    font = TTFont(str(args.source))
    cmap = font.getBestCmap() or {}
    missing = sorted(ch for ch in wanted if ord(ch) not in cmap)
    options = subset.Options()
    options.name_IDs = ["*"]
    options.name_languages = ["*"]
    options.notdef_outline = True
    options.recommended_glyphs = True
    options.drop_tables += ["DSIG"]
    subsetter = subset.Subsetter(options=options)
    subsetter.populate(unicodes=[ord(ch) for ch in wanted if ord(ch) in cmap])
    subsetter.subset(font)
    output.parent.mkdir(parents=True, exist_ok=True)
    font.save(str(output))
    out_font = TTFont(str(output))
    out_cmap = out_font.getBestCmap() or {}
    print(
        f"{args.source.name} -> {output.name}: {len(out_cmap)} 字符映射，"
        f"{output.stat().st_size / 1024:.0f} KB（源字库缺 {len(missing)} 个字符）"
    )
    if missing:
        sample = "".join(missing[:30])
        print(f"源字库未覆盖示例：{sample}")
    check = "日本語駅間設定データ路線検索直骨今広車漢あいうえおカタカナ"
    absent = [ch for ch in check if ord(ch) not in out_cmap]
    if absent:
        print(f"缺少检查字符：{''.join(absent)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
