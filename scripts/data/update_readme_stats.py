#!/usr/bin/env python3
"""把 `out/timetable/README.md` 顶部的统计块刷新成本机库的实际数字。

`out/` 被 Git 忽略，统计块只在本地有意义的；脚本从 `llt-timetable.sqlite`
与 `meta.json` 读数据，替换 README 里 `<!-- stats:begin -->` 与
`<!-- stats:end -->` 之间的内容。

用法（仓库根目录）：

    py scripts/data/update_readme_stats.py
    py scripts/data/update_readme_stats.py --check   # 只检查，不写文件

`--check` 在 README 统计块与库不一致时返回 1，便于本地发版前跑一遍。
"""

from __future__ import annotations

import argparse
import json
import re
import sqlite3
import sys
from pathlib import Path

BEGIN = "<!-- stats:begin"
END = "<!-- stats:end -->"
DEFAULT_README = Path("out/timetable/README.md")
DEFAULT_DB = Path("out/timetable/llt-timetable.sqlite")


def row_counts(conn: sqlite3.Connection) -> dict[str, int]:
    tables = [
        "stations",
        "trains",
        "stops",
        "lines",
        "line_stations",
        "route_lines",
        "route_nodes",
        "train_routes",
        "duties",
        "duty_segments",
        "duty_trains",
        "dining_cars",
        "city_nodes",
        "same_city_groups",
        "same_city_members",
        "tele_aliases",
        "price_rates",
        "price_pairs",
        "price_items",
    ]
    return {
        table: conn.execute(f"select count(*) from {table}").fetchone()[0]
        for table in tables
    }


def scalar(conn: sqlite3.Connection, sql: str):
    return conn.execute(sql).fetchone()[0]


def render_block(db: Path) -> str:
    meta_path = db.with_name("meta.json")
    meta = json.loads(meta_path.read_text(encoding="utf-8")) if meta_path.exists() else {}
    conn = sqlite3.connect(db)
    try:
        counts = row_counts(conn)
        max_stops = scalar(
            conn,
            "select max(n) from (select count(*) n from stops group by train_index)",
        )
        max_days = scalar(conn, "select max(days) from trains")
        cross_day = scalar(conn, "select count(*) from trains where days > 1")
        longest = conn.execute(
            """
            select train, first_station, last_station, total_km
              from trains
             order by total_km desc
             limit 1
            """
        ).fetchone()
        prefix_rows = conn.execute(
            """
            select substr(train, 1, 1) as prefix, count(*)
              from trains
             group by prefix
             order by count(*) desc
            """
        ).fetchall()
        meta_values = dict(conn.execute("select key, value from meta"))
    finally:
        conn.close()

    version = meta_values.get("data_version") or meta.get("data_version") or "未知"
    date = meta_values.get("data_date") or meta.get("data_date") or "未知"
    schema = meta_values.get("schema_version") or meta.get("schema_version") or "未知"
    built = meta_values.get("built_at") or meta.get("built_at") or "未知"
    platform = meta_values.get("platform_record_count") or "0"
    changes = meta_values.get("train_change_count") or "0"
    turn_trains = meta_values.get("turn_train_count") or "0"
    turn_stations = meta_values.get("turn_station_count") or "0"
    route_points = int(meta_values.get("route_point_count") or 0)
    route_station_points = int(meta_values.get("route_point_station_count") or 0)

    prefix_text = " / ".join(f"{prefix} {count:,}" for prefix, count in prefix_rows)
    longest_text = (
        f"{longest[3]:,} km（{longest[0]} {longest[1]}→{longest[2]}）"
        if longest
        else "未知"
    )
    lines = [
        f"{BEGIN}（由 scripts/data/update_readme_stats.py 生成，勿手改） -->",
        f"* 数据版本：**{version}**（`out/data/an/ver.txt`，来源 `http://down.lltskb.com/an.db`）",
        f"* 数据日期：{date}；schema：**{schema}**；构建于 `{built}`",
        f"* 规模：{counts['trains']:,} 趟车 / {counts['stations']:,} 站 / {counts['stops']:,} 条停站",
        (
            f"* 附加表：{counts['lines']:,} 条线路 / {counts['line_stations']:,} 个线路节点；"
            f"{counts['train_routes']:,} 趟车经由（共 {route_points:,} 个经由点，"
            f"其中 {route_station_points:,} 个车站）；"
            f"{counts['duties']:,} 条交路 / {counts['duty_segments']:,} 个交路段 / "
            f"{counts['duty_trains']:,} 个交路车次；{counts['dining_cars']:,} 条餐车"
        ),
        (
            f"* 同城：{counts['city_nodes']:,} 个城市节点 / "
            f"{counts['same_city_groups']:,} 个同城组 / "
            f"{counts['same_city_members']:,} 个成员；{counts['tele_aliases']:,} 条电报码别名"
        ),
        (
            f"* 票价：{counts['price_rates']:,} 档普通票价 / "
            f"{counts['price_pairs']:,} 个特殊计价站对 / "
            f"{counts['price_items']:,} 条价目"
        ),
        (
            f"* 其他：{int(platform):,} 条站台记录 / {int(changes):,} 个改车次记录 / "
            f"{int(turn_trains):,} 个调向车次 / {int(turn_stations):,} 个调向站"
        ),
        (
            f"* 边界：单趟最多 {max_stops} 站 / 最多 {max_days} 天；"
            f"跨天 {cross_day:,} 趟；最长 {longest_text}"
        ),
        f"* 前缀：{prefix_text}",
        END,
    ]
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--readme", type=Path, default=DEFAULT_README)
    parser.add_argument("--db", type=Path, default=DEFAULT_DB)
    parser.add_argument("--check", action="store_true", help="只检查，不写文件")
    args = parser.parse_args()

    root = Path(__file__).resolve().parents[2]
    readme = (root / args.readme).resolve()
    db = (root / args.db).resolve()
    if not readme.exists():
        print(f"找不到 README：{readme}", file=sys.stderr)
        return 2
    if not db.exists():
        print(f"找不到数据库：{db}", file=sys.stderr)
        return 2

    text = readme.read_text(encoding="utf-8")
    pattern = re.compile(
        rf"{re.escape(BEGIN)}.*?{re.escape(END)}",
        re.DOTALL,
    )
    if not pattern.search(text):
        print(f"README 里没有 {BEGIN} … {END} 标记：{readme}", file=sys.stderr)
        return 2
    block = render_block(db)
    updated = pattern.sub(block, text, count=1)
    if args.check:
        if updated == text:
            print(f"统计块已是最新：{readme}")
            return 0
        print(f"统计块与数据库不一致：{readme}", file=sys.stderr)
        return 1
    readme.write_text(updated, encoding="utf-8")
    print(f"已更新统计块：{readme}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
