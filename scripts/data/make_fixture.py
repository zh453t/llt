#!/usr/bin/env python3
"""生成测试用的迷你时刻表库 fixtures/llt-timetable.sqlite。

只包含 lltdb / CLI / lltdata local 测试断言用到的车次、车站、同城组与电报码，
结构（表名、关键约束、meta 计数）与 `llt build` 产物一致，但数据量很小，
可以随仓库提交，让 `cargo test --workspace` 在没有本机 out/timetable/ 的情况下也能跑。

用法：
    py scripts/data/make_fixture.py
    py scripts/data/make_fixture.py --out fixtures/llt-timetable.sqlite

数据是手工构造的固定样例；改测试需要新样例时改这里再重新生成，不要手改 .sqlite。
测试也可以用 LLT_TEST_DB=<完整库> 覆盖，去验证真实数据。
"""

from __future__ import annotations

import argparse
import sqlite3
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_OUT = REPO_ROOT / "fixtures" / "llt-timetable.sqlite"

DATA_VERSION = 20261212
DATA_DATE = "2026-12-12"

SCHEMA = """
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE stations (station_index INTEGER PRIMARY KEY, station TEXT NOT NULL);
CREATE TABLE trains (
    train_index INTEGER PRIMARY KEY,
    train TEXT NOT NULL,
    train_no TEXT,
    type TEXT,
    date_from INTEGER,
    date_to INTEGER,
    total_km INTEGER,
    days INTEGER,
    first_station TEXT,
    last_station TEXT,
    rule_index INTEGER,
    type_id INTEGER,
    seat_mask INTEGER NOT NULL DEFAULT 65535
);
CREATE TABLE stops (
    train_index INTEGER,
    train TEXT,
    display_train TEXT,
    seq INTEGER,
    station_index INTEGER,
    station TEXT,
    km INTEGER,
    arrive TEXT,
    depart TEXT,
    dwell_min INTEGER,
    day INTEGER,
    arrive_min INTEGER,
    depart_min INTEGER,
    platform TEXT,
    is_turn INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (train_index, seq)
);
CREATE TABLE train_rules (
    rule_index INTEGER PRIMARY KEY,
    period INTEGER NOT NULL,
    mask INTEGER NOT NULL
);
CREATE TABLE lines (line_code INTEGER PRIMARY KEY, line_name TEXT NOT NULL);
CREATE TABLE line_stations (
    line_code INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    station TEXT NOT NULL,
    tele_code TEXT,
    flag INTEGER,
    km INTEGER,
    PRIMARY KEY (line_code, seq)
) WITHOUT ROWID;
CREATE TABLE train_routes (
    train_index INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    station TEXT NOT NULL,
    line TEXT NOT NULL,
    km INTEGER NOT NULL,
    is_station INTEGER NOT NULL CHECK (is_station IN (0, 1)),
    station_index INTEGER,
    CHECK ((is_station = 1) = (station_index IS NOT NULL)),
    PRIMARY KEY (train_index, seq)
) WITHOUT ROWID;
CREATE TABLE duties (
    duty_id INTEGER PRIMARY KEY,
    start_date INTEGER NOT NULL,
    end_date INTEGER NOT NULL,
    company TEXT NOT NULL,
    formation TEXT NOT NULL,
    chain TEXT NOT NULL
);
CREATE TABLE duty_segments (
    duty_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    label TEXT NOT NULL,
    code TEXT NOT NULL,
    PRIMARY KEY (duty_id, seq)
) WITHOUT ROWID;
CREATE TABLE duty_trains (
    train_index INTEGER NOT NULL,
    duty_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (train_index, duty_id, seq)
) WITHOUT ROWID;
CREATE TABLE dining_cars (
    train_index INTEGER NOT NULL,
    start_date INTEGER NOT NULL,
    end_date INTEGER NOT NULL,
    coach TEXT NOT NULL,
    PRIMARY KEY (train_index, start_date, coach)
) WITHOUT ROWID;
CREATE TABLE city_nodes (node_id INTEGER PRIMARY KEY, city TEXT NOT NULL);
CREATE TABLE same_city_groups (
    group_id INTEGER PRIMARY KEY,
    group_name TEXT NOT NULL,
    head_station_index INTEGER,
    is_city_node INTEGER NOT NULL CHECK (is_city_node IN (0, 1)),
    CHECK ((is_city_node = 1) = (head_station_index IS NULL))
);
CREATE TABLE same_city_members (
    group_id INTEGER NOT NULL,
    station_index INTEGER NOT NULL,
    station TEXT NOT NULL,
    seq INTEGER NOT NULL,
    PRIMARY KEY (group_id, station_index)
) WITHOUT ROWID;
CREATE TABLE tele_aliases (
    station TEXT NOT NULL,
    tele_code TEXT NOT NULL,
    PRIMARY KEY (station, tele_code)
) WITHOUT ROWID;
CREATE TABLE price_rates (
    km_from INTEGER PRIMARY KEY,
    km_to INTEGER NOT NULL,
    hard INTEGER,
    soft INTEGER,
    express_add INTEGER,
    hw_up INTEGER,
    hw_mid INTEGER,
    hw_down INTEGER,
    sw_up INTEGER,
    sw_down INTEGER,
    unused INTEGER,
    ac_hard INTEGER,
    ac_soft INTEGER,
    ac_express INTEGER,
    ac_hw_up INTEGER,
    ac_hw_mid INTEGER,
    ac_hw_down INTEGER,
    ac_sw_up INTEGER,
    ac_sw_down INTEGER,
    ac_fee INTEGER
);
CREATE TABLE price_pairs (
    pair_id INTEGER PRIMARY KEY,
    file TEXT NOT NULL,
    station_a INTEGER NOT NULL,
    station_b INTEGER NOT NULL
);
CREATE TABLE price_items (
    pair_id INTEGER NOT NULL,
    kind TEXT NOT NULL,
    type_id INTEGER,
    flag INTEGER,
    item INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    value INTEGER NOT NULL
);
CREATE TABLE public_fares (
    train_index INTEGER PRIMARY KEY,
    stops INTEGER NOT NULL,
    fares BLOB NOT NULL
);
CREATE INDEX stops_train ON stops(train_index, seq);
CREATE INDEX stops_station ON stops(station_index);
CREATE INDEX trains_code ON trains(train);
CREATE INDEX trains_no ON trains(train_no);
CREATE INDEX train_routes_station ON train_routes(station_index);
CREATE INDEX same_city_members_station ON same_city_members(station_index);
"""

STATION_NAMES = [
    # 1..11 北京同城组（11 站）
    "北京",
    "北京南",
    "北京西",
    "北京北",
    "北京东",
    "北京朝阳",
    "北京丰台",
    "清河",
    "亦庄",
    "昌平",
    "顺义",
    # 12..23 天津 + 滨海镜像组（并集 12 站）
    "天津",
    "天津西",
    "天津南",
    "天津北",
    "滨海",
    "滨海西",
    "滨海北",
    "塘沽",
    "军粮城北",
    "武清",
    "宝坻",
    "蓟州",
    # 24..28 上海同城组
    "上海",
    "上海虹桥",
    "上海南",
    "上海西",
    "上海松江",
    # 29..32 成都城市名节点下的车站（城市名「成都」不在 stations 里）
    "成都东",
    "成都南",
    "成都西",
    "犀浦",
    # 33.. 其他站
    "广元",
    "南京",
    "一步滩",
]


def time_text(minutes: int) -> str:
    return f"{(minutes // 60) % 24:02d}:{minutes % 60:02d}"


def train_no(code: str) -> str:
    return code.lstrip("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz")


def build() -> dict[str, list[tuple]]:
    station_index = {name: i + 1 for i, name in enumerate(STATION_NAMES)}

    stations = [(i, name) for i, name in enumerate(STATION_NAMES, start=1)]
    trains: list[tuple] = []
    stops: list[tuple] = []

    def add_train(
        code: str,
        specs: list[dict],
        kind: str = "高速动车",
        date_from: int = 20260101,
        date_to: int = 20261231,
        seat_mask: int = 48,
    ) -> int:
        index = len(trains) + 1
        first = specs[0]["station"]
        last = specs[-1]["station"]
        total_km = specs[-1]["km"]
        days = specs[-1].get("day", 1)
        trains.append(
            (
                index,
                code,
                train_no(code),
                kind,
                date_from,
                date_to,
                total_km,
                days,
                first,
                last,
                None,  # rule_index：区间内天天开行
                0,
                seat_mask,
            )
        )
        for seq, spec in enumerate(specs, start=1):
            station = spec["station"]
            arrive_min = spec["arrive_min"]
            depart_min = spec.get("depart_min", arrive_min)
            stops.append(
                (
                    index,
                    code,
                    spec.get("display_train", code),
                    seq,
                    station_index[station],
                    station,
                    spec["km"],
                    time_text(arrive_min),
                    time_text(depart_min),
                    spec.get("dwell_min", depart_min - arrive_min),
                    spec.get("day", 1),
                    arrive_min,
                    depart_min,
                    "",
                    spec.get("is_turn", 0),
                )
            )
        return index

    # G1：北京南 06:30 -> 上海虹桥 11:24，详情、站站、车站多选与列表排序的基准车。
    add_train(
        "G1",
        [
            {"station": "北京南", "arrive_min": 390, "depart_min": 390, "km": 0},
            {"station": "上海虹桥", "arrive_min": 684, "depart_min": 684, "km": 1318},
        ],
    )

    # G101..G135：35 趟北京 -> 上海，覆盖 search_trains 的 LIMIT、车站板 >20 行、
    # 站站查询与截断上限测试（同为 G1 前缀，便于测无 LIMIT）。
    for offset in range(1, 36):
        depart = 360 + offset * 5
        arrive = depart + 240
        add_train(
            f"G{100 + offset}",
            [
                {
                    "station": "北京",
                    "arrive_min": depart,
                    "depart_min": depart,
                    "km": 0,
                },
                {
                    "station": "上海",
                    "arrive_min": arrive,
                    "depart_min": arrive,
                    "km": 1200,
                },
            ],
            kind="高速动车",
        )

    # G54 / Z54：车次号 54 重号，给「按车次号查询需 --index」用。
    add_train(
        "G54",
        [
            {"station": "北京", "arrive_min": 540, "depart_min": 540, "km": 0},
            {"station": "上海", "arrive_min": 780, "depart_min": 780, "km": 1200},
        ],
    )
    # Z54 同时在广元停站（不调向），做「调向站只属于某车次」的对照。
    add_train(
        "Z54",
        [
            {"station": "广元", "arrive_min": 420, "depart_min": 420, "km": 0},
            {"station": "北京", "arrive_min": 780, "depart_min": 780, "km": 700},
        ],
        kind="直达",
    )

    # Z322/Z323：同一趟车显示车次号随站变化（成都西 Z322 -> 广元 Z323），
    # 广元是调向站，供 station_board / od_search 的 display_train 断言。
    add_train(
        "Z322/Z323",
        [
            {
                "station": "成都西",
                "arrive_min": 360,
                "depart_min": 360,
                "km": 0,
                "display_train": "Z322",
            },
            {
                "station": "广元",
                "arrive_min": 480,
                "depart_min": 490,
                "dwell_min": 10,
                "km": 300,
                "display_train": "Z323",
                "is_turn": 1,
            },
        ],
        kind="直达",
    )

    # Z175：北京 22:00 -> 南京 23:57 到 / 00:08 发（跨零点）-> 上海松江 次日 04:08。
    # 南京的 day 是到站日 1，但发车累计分钟 1448 已经进入第 2 天。
    add_train(
        "Z175",
        [
            {"station": "北京", "arrive_min": 1320, "depart_min": 1320, "km": 0, "day": 1},
            {
                "station": "南京",
                "arrive_min": 1437,
                "depart_min": 1448,
                "dwell_min": 11,
                "km": 400,
                "day": 1,
            },
            {"station": "上海松江", "arrive_min": 1688, "depart_min": 1688, "km": 800, "day": 2},
        ],
        kind="快速",
    )

    # G999：北京南 13:00 -> 上海虹桥 18:00，给固定「今天 12:00」的场景脚本
    # 在路线视图（默认出发晚于 12:01）里留一张可见卡片。
    add_train(
        "G999",
        [
            {"station": "北京南", "arrive_min": 780, "depart_min": 780, "km": 0},
            {"station": "上海虹桥", "arrive_min": 1080, "depart_min": 1080, "km": 1318},
        ],
    )

    # G200：上海 -> 北京，反向查询（上海 -> 北京）非空。
    add_train(
        "G200",
        [
            {"station": "上海", "arrive_min": 600, "depart_min": 600, "km": 0},
            {"station": "北京", "arrive_min": 870, "depart_min": 870, "km": 1200},
        ],
    )

    # 同城组：北京 11 站；天津 + 滨海镜像组合并 12 站；上海 5 站；
    # 成都城市名节点（head_station_index 为 NULL，members 4 站）。
    same_city_groups = [
        (1, "北京", station_index["北京"], 0),
        (12, "天津", station_index["天津"], 0),
        (16, "滨海", station_index["滨海"], 0),
        (24, "上海", station_index["上海"], 0),
        (900, "成都", None, 1),
    ]
    same_city_members: list[tuple[int, int, str, int]] = []

    def add_members(group_id: int, names: list[str]) -> None:
        for seq, name in enumerate(names, start=1):
            same_city_members.append(
                (group_id, station_index[name], name, seq)
            )

    add_members(1, STATION_NAMES[0:11])
    add_members(12, ["天津", "天津西", "天津南", "天津北", "塘沽", "军粮城北", "武清", "宝坻", "蓟州"])
    add_members(16, ["滨海", "滨海西", "滨海北", "天津", "塘沽", "军粮城北"])
    add_members(24, ["上海", "上海虹桥", "上海南", "上海西", "上海松江"])
    add_members(900, ["成都东", "成都南", "成都西", "犀浦"])

    line_stations = [
        (1, 1, "北京", "BJP", 0, 0),
        (1, 2, "北京南", "VNP", 0, 0),
        (1, 3, "一步滩", "YBT", 0, 0),
    ]

    meta = {
        "data_version": str(DATA_VERSION),
        "data_date": DATA_DATE,
        "schema_version": "9",
        "generator": "llt fixture",
        "built_at": "2026-12-10T00:00:00Z",
        "station_count": str(len(stations)),
        "train_count": str(len(trains)),
        "stop_count": str(len(stops)),
    }
    meta_rows = sorted(meta.items())

    city_nodes = [(1, "北京"), (2, "天津"), (3, "成都")]
    lines = [(1, "测试线")]

    return {
        "stations": stations,
        "trains": trains,
        "stops": stops,
        "meta": meta_rows,
        "same_city_groups": same_city_groups,
        "same_city_members": same_city_members,
        "line_stations": line_stations,
        "city_nodes": city_nodes,
        "lines": lines,
    }


def write_database(out: Path) -> None:
    out.parent.mkdir(parents=True, exist_ok=True)
    if out.exists():
        out.unlink()
    rows = build()
    conn = sqlite3.connect(out)
    try:
        conn.executescript(SCHEMA)
        conn.executemany(
            "INSERT INTO meta VALUES (?, ?)",
            rows["meta"],
        )
        conn.executemany("INSERT INTO stations VALUES (?, ?)", rows["stations"])
        conn.executemany(
            "INSERT INTO trains VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)",
            rows["trains"],
        )
        conn.executemany(
            "INSERT INTO stops VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            rows["stops"],
        )
        conn.executemany("INSERT INTO same_city_groups VALUES (?,?,?,?)", rows["same_city_groups"])
        conn.executemany(
            "INSERT INTO same_city_members VALUES (?,?,?,?)", rows["same_city_members"]
        )
        conn.executemany(
            "INSERT INTO line_stations VALUES (?,?,?,?,?,?)", rows["line_stations"]
        )
        conn.executemany("INSERT INTO city_nodes VALUES (?,?)", rows["city_nodes"])
        conn.executemany("INSERT INTO lines VALUES (?,?)", rows["lines"])
        conn.execute(f"PRAGMA user_version = {DATA_VERSION}")
        conn.commit()
        conn.execute("VACUUM")
    finally:
        conn.close()
    print(f"{out} ({out.stat().st_size} bytes)")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    args = parser.parse_args()
    write_database(args.out)


if __name__ == "__main__":
    main()
