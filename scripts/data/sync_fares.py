#!/usr/bin/env python3
"""用 12306 公布票价（`leftTicketPrice/queryAllPublicPrice`）刷新库里的 `public_fares` 表。

背景：路路通 `an.db` 里的 `p*/pk*` 只覆盖少量特殊站对，动车组其余站对会落到普速
票价表上估算，和真实公布票价差得很远。12306 的「公布票价」查询接口按**站对**
返回当天全部车次的各席别公布票价（无折扣全价），是持续更新且口径唯一权威的来源。

流程分两步：

1. **拉取**：按库里所有有直达车次的「城市对」（`queryAllPublicPrice` 会按同城组展开）
   逐个请求 12306，解析每趟车的 `info_all_list`，把结果写进旁边的缓存库
   `llt-fares.sqlite`（幂等、可中断续跑；按 `(日期, 出发城市, 到达城市)` 记进度）。
2. **写库**：把缓存按 `(车次, 上车站, 下车站)` 对回目标库的每趟车每个停站区间，
   压缩成 `public_fares(train_index, stops, fares)`（格式见 `crates/lltdb/src/fare.rs`）。
   `lltdb::Db::fare` 会优先读它；没同步到的区间仍回落到本地估算。

用法（仓库根目录，Windows 用 `python` 或 `py`）：

    python scripts/data/sync_fares.py                    # 拉取并写库（可反复跑，断点续跑）
    python scripts/data/sync_fares.py --import-only      # 只把已有缓存写进库（重建库后用）
    python scripts/data/sync_fares.py --limit 20         # 只跑下一批 20 个城市对，试水
    python scripts/data/sync_fares.py --only 北京南,上海虹桥  # 只跑一个城市对
    python scripts/data/sync_fares.py --jobs 2 --delay 0.4

默认面向 `out/timetable/llt-timetable.sqlite`；可 `--db` 指定别的库。完整同步约 4.9 万
个有向城市对（动车组 3.2 万），单线程默认 0.35s 间隔约需数小时；建议后台跑、中断后
接着跑。请保持低频，别把 12306 打疼。
"""

from __future__ import annotations

import argparse
import json
import sqlite3
import sys
import time
import urllib.error
import urllib.request
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from datetime import date, datetime, timedelta, timezone
from pathlib import Path

STATION_JS_URL = "https://kyfw.12306.cn/otn/resources/js/framework/station_name.js"
PUBLIC_PRICE_URL = "https://kyfw.12306.cn/otn/leftTicketPrice/queryAllPublicPrice"
REFERER = "https://kyfw.12306.cn/otn/leftTicket/init"
USER_AGENT = (
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 "
    "(KHTML, like Gecko) Chrome/123.0.0.0 Safari/537.36"
)
# 7 个槽位：硬座 / 软座 / 硬卧上中下 / 软卧上下
SLOT_COUNT = 7
HARD_SEAT_CODES = ("O", "S", "1")  # 二等座优先，其次无座码 S / 硬座
SOFT_SEAT_CODES = ("M", "2")  # 一等座 / 软座
HARD_SLEEPER_CODES = ("3", "J")  # 硬卧 / 二等卧
SOFT_SLEEPER_GROUPS = (("4", "I"), ("6", "A"), ("F",))  # 软卧/一等卧、高软、动卧


def station_meta(js_text: str) -> tuple[dict[str, tuple[str, str]], dict[str, str]]:
    """解析 `station_name.js`：站名 → (电报码, 同城城市名)，电报码 → 城市名。"""
    by_name: dict[str, tuple[str, str]] = {}
    by_tele: dict[str, str] = {}
    for record in js_text.split("@")[1:]:
        fields = record.split("|")
        if len(fields) < 3:
            continue
        name = fields[1].strip()
        tele = fields[2].strip()
        city = fields[7].strip() if len(fields) > 7 and fields[7].strip() else name
        if name and tele:
            by_name[name] = (tele.upper(), city)
            by_tele[tele.upper()] = city
    return by_name, by_tele


def fetch_station_js(timeout: float) -> str:
    request = urllib.request.Request(STATION_JS_URL, headers={"User-Agent": USER_AGENT})
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return response.read().decode("utf-8", "replace")


def load_station_map(conn: sqlite3.Connection, timeout: float):
    """库里每个车站的 (同城组键, 电报码)，以及每个同城组用于查询的代表电报码。

    分组用库里的 `same_city_groups` / `same_city_members`（来自 sn.dat，与 12306
    `queryAllPublicPrice` 的同城展开口径一致）；没有进任何组的车站自成一组。
    重叠的同城组（如 天津 / 滨海 镜像组）按并查集合并。
    """
    js = fetch_station_js(timeout)
    by_name, _ = station_meta(js)
    tele_by_name = {name: tele for name, (tele, _) in by_name.items()}

    db_tele: dict[str, str] = {}
    for station, code in conn.execute(
        "SELECT station, tele_code FROM line_stations "
        "WHERE tele_code IS NOT NULL AND tele_code <> '' ORDER BY line_code, seq"
    ):
        db_tele.setdefault(station, code.strip().upper())
    for station, code in conn.execute(
        "SELECT station, tele_code FROM tele_aliases ORDER BY station, tele_code"
    ):
        db_tele.setdefault(station, code.strip().upper())

    names = dict(conn.execute("SELECT station_index, station FROM stations"))
    tele_of: dict[int, str] = {}
    for index, name in names.items():
        tele = tele_by_name.get(name) or db_tele.get(name)
        if tele:
            tele_of[index] = tele

    parent: dict[int, int] = {index: index for index in names}

    def find(x: int) -> int:
        while parent[x] != x:
            parent[x] = parent[parent[x]]
            x = parent[x]
        return x

    def union(a: int, b: int) -> None:
        ra, rb = find(a), find(b)
        if ra != rb:
            parent[rb] = ra

    group_info = {
        gid: (name.strip(), head, bool(city_node))
        for gid, name, head, city_node in conn.execute(
            "SELECT group_id, group_name, head_station_index, is_city_node "
            "FROM same_city_groups ORDER BY group_id"
        )
        if gid in names or gid in {r[0] for r in conn.execute("SELECT group_id FROM same_city_members")}
    }
    group_members: dict[int, list[int]] = {}
    for gid in group_info:
        group_members[gid] = []
    for gid, si in conn.execute("SELECT group_id, station_index FROM same_city_members"):
        if gid in group_info and si in names:
            group_members[gid].append(si)
    for gid, (_, head, _) in group_info.items():
        if head is not None and head in names and head not in group_members[gid]:
            group_members[gid].append(head)
        members = group_members[gid]
        for member in members[1:]:
            union(members[0], member)

    # 每个连通分量取组号最小的组名；组里优先用组头站的电报码做代表。
    root_group: dict[int, str] = {}
    root_head: dict[int, int | None] = {}
    for gid in sorted(group_info):
        members = group_members[gid]
        if not members:
            continue
        root = find(members[0])
        name, head, _ = group_info[gid]
        if root not in root_group:
            root_group[root] = name
            root_head[root] = head if head in names else None

    stations: dict[int, tuple[str, str]] = {}
    for index, name in names.items():
        root = find(index)
        if root in root_group:
            key = ("g", root_group[root])
        else:
            key = ("s", name)
        tele = tele_of.get(index)
        if tele:
            stations[index] = (key, tele)

    # 每个同城组选一个代表电报码：优先组头，其次组内任意有电报码的车站。
    reps: dict[tuple[str, str], str] = {}
    for root, group_name in root_group.items():
        key = ("g", group_name)
        head = root_head.get(root)
        candidates = []
        if head is not None and head in tele_of:
            candidates.append(head)
        candidates.extend(sorted(i for i in names if find(i) == root and i in tele_of))
        for index in candidates:
            reps.setdefault(key, tele_of[index])
            break
    for index, (key, tele) in stations.items():
        if key[0] == "s":
            reps[key] = tele
    return stations, reps


def choose_dates(conn: sqlite3.Connection, explicit: list[str] | None) -> list[str]:
    if explicit:
        for value in explicit:
            date.fromisoformat(value)
        return explicit
    today = date.today()
    stored = None
    row = conn.execute("SELECT value FROM meta WHERE key = 'data_date'").fetchone()
    if row:
        stored = row[0]
    if not stored:
        row = conn.execute("SELECT value FROM meta WHERE key = 'data_version'").fetchone()
        if row and len(row[0]) == 8 and row[0].isdigit():
            stored = f"{row[0][:4]}-{row[0][4:6]}-{row[0][6:]}"
    chosen: list[date] = []
    if stored:
        try:
            candidate = date.fromisoformat(stored)
        except ValueError:
            candidate = None
        if candidate and today <= candidate <= today + timedelta(days=13):
            chosen.append(candidate)
    if not chosen:
        chosen.append(today)
    # 库里跨换图日（如 12/28）时，旧图与新图的车次号/停站不同，再补一个换图日。
    first = chosen[0]
    row = conn.execute(
        "SELECT min(date_from) FROM trains WHERE date_from > ?", (int(first.strftime("%Y%m%d")),)
    ).fetchone()
    if row and row[0]:
        try:
            change = date(
                int(str(row[0])[:4]), int(str(row[0])[4:6]), int(str(row[0])[6:])
            )
            if today <= change <= today + timedelta(days=13) and change != first:
                chosen.append(change)
        except ValueError:
            pass
    return [value.isoformat() for value in sorted(chosen)]


def parse_slots(dto: dict) -> list[int | None] | None:
    """把 `info_all_list` 解析成 7 个槽位（单位角；缺失为 None）。"""
    slots: list[int | None] = [None] * SLOT_COUNT
    info = (dto.get("infoAll_list") or dto.get("info_all_list") or "").strip()
    entries: list[tuple[str, int, int]] = []
    for part in info.split("#"):
        part = part.strip()
        if len(part) != 10:
            continue
        code = part[0].upper()
        price_text = part[1:6]
        if not price_text.isdigit():
            continue
        price = int(price_text)
        if price <= 0:
            continue
        tail = part[6:10]
        berth = int(tail[-1]) if tail.isdigit() else 0
        entries.append((code, berth, price))

    def first_price(codes: tuple[str, ...]) -> int | None:
        for code in codes:
            for entry_code, berth, price in entries:
                if entry_code == code and berth == 0:
                    return price
        return None

    def berth_map(codes: tuple[str, ...]) -> dict[int, int]:
        result: dict[int, int] = {}
        for code in codes:
            for entry_code, berth, price in entries:
                if entry_code == code and berth in (1, 2, 3) and berth not in result:
                    result[berth] = price
        return result

    slots[0] = first_price(HARD_SEAT_CODES)
    slots[1] = first_price(SOFT_SEAT_CODES)
    hard = berth_map(HARD_SLEEPER_CODES)
    if {1, 2, 3} <= hard.keys():
        slots[2] = hard[3]  # 上
        slots[3] = hard[2]  # 中
        slots[4] = hard[1]  # 下
    for group in SOFT_SLEEPER_GROUPS:
        soft = berth_map(group)
        if {1, 3} <= soft.keys():
            slots[5] = soft[3]  # 上
            slots[6] = soft[1]  # 下
            break

    # 少数响应没有 info_all_list，退回 DTO 的整数字段（只有座席，没有铺位）。
    if all(value is None for value in slots):
        def field_price(key: str) -> int | None:
            raw = (dto.get(key) or "").strip()
            if raw.isdigit() and int(raw) > 0:
                return int(raw)
            return None

        slots[0] = field_price("ze_price") or field_price("yz_price")
        slots[1] = field_price("zy_price") or field_price("rz_price")
    return slots if any(value is not None for value in slots) else None


def fetch_pair(pair: tuple[str, str], tele: tuple[str, str], day: str, timeout: float, delay: float):
    """请求一个城市对的公布票价，返回 (pair, rows, error)。"""
    from_city, to_city = pair
    from_tele, to_tele = tele
    url = (
        f"{PUBLIC_PRICE_URL}?leftTicketDTO.train_date={day}"
        f"&leftTicketDTO.from_station={from_tele}"
        f"&leftTicketDTO.to_station={to_tele}&purpose_codes=ADULT"
    )
    headers = {
        "User-Agent": USER_AGENT,
        "Referer": REFERER,
        "X-Requested-With": "XMLHttpRequest",
        "Accept": "*/*",
    }
    try:
        request = urllib.request.Request(url, headers=headers)
        with urllib.request.urlopen(request, timeout=timeout) as response:
            body = response.read().decode("utf-8", "replace")
        data = json.loads(body)
        if not data.get("status", False):
            message = data.get("messages") or data.get("message") or "接口 status=false"
            if isinstance(message, list):
                message = " ".join(str(part) for part in message)
            return pair, [], str(message)
        items = data.get("data")
        if not isinstance(items, list):
            return pair, [], "响应 data 不是数组"
        rows = []
        for item in items:
            dto = item.get("queryLeftNewDTO") or {}
            code = (dto.get("station_train_code") or "").strip().upper()
            from_station = (dto.get("from_station_name") or "").strip()
            to_station = (dto.get("to_station_name") or "").strip()
            if not code or not from_station or not to_station:
                continue
            slots = parse_slots(dto)
            if slots is None:
                continue
            rows.append((code, from_station, to_station, *slots))
        return pair, rows, None
    except (OSError, TimeoutError, urllib.error.HTTPError, json.JSONDecodeError) as error:
        return pair, [], str(error)
    finally:
        if delay > 0:
            time.sleep(delay)


def open_cache(path: Path) -> sqlite3.Connection:
    path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(path)
    conn.executescript(
        """
        PRAGMA journal_mode = WAL;
        CREATE TABLE IF NOT EXISTS pairs (
            date TEXT NOT NULL,
            from_city TEXT NOT NULL,
            to_city TEXT NOT NULL,
            fetched_at INTEGER NOT NULL,
            count INTEGER NOT NULL,
            PRIMARY KEY (date, from_city, to_city)
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS fares (
            train TEXT NOT NULL,
            from_station TEXT NOT NULL,
            to_station TEXT NOT NULL,
            hard INTEGER,
            soft INTEGER,
            h_up INTEGER,
            h_mid INTEGER,
            h_down INTEGER,
            s_up INTEGER,
            s_down INTEGER,
            PRIMARY KEY (train, from_station, to_station)
        ) WITHOUT ROWID;
        """
    )
    return conn


def is_emu_train(code: str, date_from: int) -> bool:
    """是不是按动车组票价算的车次（12/28 起 K/T 字头也算动车组）。"""
    first = code[:1].upper()
    if first in "GDCSX":
        return True
    return first in "TK" and date_from >= 20261228


def needed_pairs(
    conn: sqlite3.Connection,
    stations: dict[int, tuple[tuple[str, str], str]],
    emu_only: bool,
):
    """库里所有直达区间对应的有向同城组对；值表示该组对里有没有动车组。"""
    pairs: dict[tuple[tuple[str, str], tuple[str, str]], bool] = {}
    train_emu: dict[int, bool] = {
        index: is_emu_train(code, date_from or 0)
        for index, code, date_from in conn.execute(
            "SELECT train_index, train, date_from FROM trains"
        )
    }
    current = None
    current_emu = False
    stops: list[int] = []

    def flush():
        for i in range(len(stops) - 1):
            left = stations.get(stops[i])
            if not left:
                continue
            for j in range(i + 1, len(stops)):
                right = stations.get(stops[j])
                if not right:
                    continue
                if left[0] != right[0]:
                    key = (left[0], right[0])
                    pairs[key] = pairs.get(key, False) or current_emu

    for train, station_index in conn.execute(
        "SELECT train_index, station_index FROM stops ORDER BY train_index, seq"
    ):
        if train != current:
            if current is not None:
                flush()
            current = train
            current_emu = train_emu.get(train, False)
            stops = []
        stops.append(station_index)
    if current is not None:
        flush()
    if emu_only:
        return {key: True for key, emu in pairs.items() if emu}
    return pairs


def cache_key(group: tuple[str, str]) -> str:
    return f"{group[0]}:{group[1]}"


def fetch_all(
    conn: sqlite3.Connection,
    cache: sqlite3.Connection,
    stations: dict[int, tuple[tuple[str, str], str]],
    reps: dict[tuple[str, str], str],
    dates: list[str],
    args,
):
    pairs = needed_pairs(conn, stations, args.emu_only)
    only = None
    if args.only:
        parts = [part.strip() for part in args.only.split(",")]
        if len(parts) != 2:
            raise SystemExit("--only 需要「出发站,到达站」两个站名")
        groups = []
        for name in parts:
            row = conn.execute(
                "SELECT station_index FROM stations WHERE station = ?", (name,)
            ).fetchone()
            if not row or row[0] not in stations:
                raise SystemExit(f"站名不在库里或没有电报码：{name}")
            groups.append(stations[row[0]][0])
        only = (groups[0], groups[1])

    done: set[tuple[str, str, str]] = set()
    for day, from_city, to_city in cache.execute(
        "SELECT date, from_city, to_city FROM pairs"
    ):
        done.add((day, from_city, to_city))
    tasks: list[tuple[tuple[tuple[str, str], tuple[str, str]], str]] = []
    for group_pair in sorted(pairs):
        if only is not None and group_pair != only:
            continue
        if group_pair[0] not in reps or group_pair[1] not in reps:
            continue
        for day in dates:
            key = (day, cache_key(group_pair[0]), cache_key(group_pair[1]))
            if key in done and not args.force:
                continue
            tasks.append((group_pair, day))
    if args.limit:
        tasks = tasks[: args.limit]

    print(
        f"同城组对：库里 {len(pairs):,} 个；日期 {', '.join(dates)}；"
        f"本轮待拉取 {len(tasks):,} 个（缓存 {cache_path_note(cache)}）",
        flush=True,
    )
    if not tasks:
        return 0, 0

    fetched = 0
    inserted = 0
    errors = 0
    consecutive_errors = 0
    started = time.time()
    last_commit = time.time()
    last_log = time.time()

    def commit():
        nonlocal last_commit
        cache.commit()
        last_commit = time.time()

    def save(group_pair, day, rows):
        nonlocal fetched, inserted, consecutive_errors
        cache.executemany(
            "INSERT OR REPLACE INTO fares VALUES (?,?,?,?,?,?,?,?,?,?)", rows
        )
        cache.execute(
            "INSERT OR REPLACE INTO pairs (date, from_city, to_city, fetched_at, count) "
            "VALUES (?,?,?,?,?)",
            (
                day,
                cache_key(group_pair[0]),
                cache_key(group_pair[1]),
                int(time.time()),
                len(rows),
            ),
        )
        fetched += len(rows)
        inserted += 1
        consecutive_errors = 0
        if inserted % 10 == 0 or time.time() - last_commit > 10:
            commit()

    def log_progress():
        nonlocal last_log
        if time.time() - last_log < 10 and inserted < len(tasks):
            return
        elapsed = max(time.time() - started, 0.001)
        rate = inserted / elapsed
        eta = (len(tasks) - inserted) / rate if rate > 0 else 0
        print(
            f"  {inserted}/{len(tasks)} 次请求 · {fetched:,} 条票价 · "
            f"{rate:.2f} 次/秒 · 预计还要 {eta / 60:.0f} 分",
            flush=True,
        )
        last_log = time.time()

    def run_task(group_pair, day):
        tele = (reps[group_pair[0]], reps[group_pair[1]])
        return fetch_pair(group_pair, tele, day, args.timeout, args.delay)

    jobs = max(args.jobs, 1)
    if jobs == 1:
        for index, (group_pair, day) in enumerate(tasks):
            _, rows, error = run_task(group_pair, day)
            if error:
                errors += 1
                consecutive_errors += 1
                print(
                    f"  ! {group_pair[0][1]}→{group_pair[1][1]} {day}：{error}",
                    file=sys.stderr,
                    flush=True,
                )
                if consecutive_errors >= args.max_errors:
                    print(f"连续 {consecutive_errors} 次失败，停止（进度已保存）", file=sys.stderr)
                    break
            else:
                save(group_pair, day, rows)
            log_progress()
            if index % 20 == 0:
                commit()
    else:
        pending = {}
        iterator = iter(tasks)
        exhausted = False
        with ThreadPoolExecutor(max_workers=jobs) as pool:
            while True:
                while not exhausted and len(pending) < jobs * 2:
                    try:
                        group_pair, day = next(iterator)
                    except StopIteration:
                        exhausted = True
                        break
                    future = pool.submit(run_task, group_pair, day)
                    pending[future] = (group_pair, day)
                if not pending:
                    break
                done_futures, _ = wait(pending, return_when=FIRST_COMPLETED)
                for future in done_futures:
                    group_pair, day = pending.pop(future)
                    _, rows, error = future.result()
                    if error:
                        errors += 1
                        consecutive_errors += 1
                        print(
                            f"  ! {group_pair[0][1]}→{group_pair[1][1]} {day}：{error}",
                            file=sys.stderr,
                            flush=True,
                        )
                        if consecutive_errors >= args.max_errors:
                            exhausted = True
                            break
                    else:
                        save(group_pair, day, rows)
                log_progress()
                if consecutive_errors >= args.max_errors:
                    print(f"连续 {consecutive_errors} 次失败，停止（进度已保存）", file=sys.stderr)
                    for future in pending:
                        future.cancel()
                    break
    commit()
    print(
        f"拉取结束：请求 {inserted} 次 / {fetched:,} 条票价 / 失败 {errors} 次",
        flush=True,
    )
    return inserted, fetched


def cache_path_note(cache: sqlite3.Connection) -> str:
    row = cache.execute("PRAGMA database_list").fetchone()
    return row[2] if row else "?"


def code_variants(code: str) -> set[str]:
    variants: set[str] = set()
    for part in code.split("/"):
        part = part.strip()
        if not part:
            continue
        variants.add(part.upper())
        base = part[:-1] if part.endswith("B") else part
        if base:
            variants.add(base.upper())
    return variants


def varint(value: int) -> bytes:
    out = bytearray()
    while True:
        byte = value & 0x7F
        value >>= 7
        if value:
            byte |= 0x80
        out.append(byte)
        if not value:
            return bytes(out)


def import_fares(target: sqlite3.Connection, cache: sqlite3.Connection, day: str | None):
    fares: dict[tuple[str, str, str], tuple[int | None, ...]] = {}
    for row in cache.execute(
        "SELECT train, from_station, to_station, hard, soft, h_up, h_mid, h_down, "
        "s_up, s_down FROM fares"
    ):
        fares[(row[0].upper(), row[1], row[2])] = tuple(row[3:])
    print(f"缓存票价 {len(fares):,} 条，开始写入 public_fares…", flush=True)

    stops_by_train: dict[int, list[str]] = {}
    for train_index, station in target.execute(
        "SELECT s.train_index, st.station FROM stops s "
        "JOIN stations st ON st.station_index = s.station_index "
        "ORDER BY s.train_index, s.seq"
    ):
        stops_by_train.setdefault(train_index, []).append(station)

    rows: list[tuple[int, int, bytes]] = []
    matched_segments = 0
    skipped_seq = 0
    for train_index, code in target.execute("SELECT train_index, train FROM trains"):
        names = stops_by_train.get(train_index)
        if not names or len(names) < 2:
            continue
        variants = code_variants(code)
        if not variants:
            continue
        n = len(names)
        blob = bytearray()
        matched = False
        for i in range(n - 1):
            for j in range(i + 1, n):
                slots = None
                for variant in variants:
                    slots = fares.get((variant, names[i], names[j]))
                    if slots is not None:
                        break
                mask = 0
                values: list[int] = []
                if slots is not None:
                    for bit, value in enumerate(slots):
                        if value is not None and value > 0:
                            mask |= 1 << bit
                            values.append(int(value))
                if mask:
                    matched = True
                    matched_segments += 1
                blob.append(mask)
                for value in values:
                    blob.extend(varint(value))
        if matched:
            rows.append((train_index, n, bytes(blob)))

    target.execute("BEGIN")
    target.execute("DROP TABLE IF EXISTS public_fares")
    target.execute(
        "CREATE TABLE public_fares (train_index INTEGER PRIMARY KEY, "
        "stops INTEGER NOT NULL, fares BLOB NOT NULL)"
    )
    target.executemany("INSERT INTO public_fares VALUES (?,?,?)", rows)
    meta = {
        "public_fare_train_count": str(len(rows)),
        "public_fare_segment_count": str(matched_segments),
        "public_fares_source": "12306 leftTicketPrice/queryAllPublicPrice",
        "public_fares_updated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    if day:
        meta["public_fares_date"] = day
    target.executemany("INSERT OR REPLACE INTO meta VALUES (?, ?)", meta.items())
    target.commit()
    print(
        f"public_fares：{len(rows):,} 趟车 / {matched_segments:,} 个区间（"
        f"{skipped_seq} 趟停站序不连续被跳过）",
        flush=True,
    )
    return len(rows), matched_segments


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--db", type=Path, default=Path("out/timetable/llt-timetable.sqlite"))
    parser.add_argument(
        "--cache", type=Path, default=None, help="缓存库，默认与 --db 同目录的 llt-fares.sqlite"
    )
    parser.add_argument(
        "--date",
        action="append",
        default=None,
        help="查询日期 YYYY-MM-DD，可重复；默认用数据日期（不在预售期内用今天，跨换图日补一天）",
    )
    parser.add_argument("--import-only", action="store_true", help="只把缓存写进库，不联网")
    parser.add_argument("--limit", type=int, default=0, help="本轮最多请求多少个（城市对×日期）")
    parser.add_argument("--only", default=None, help="只拉取一个同城组对，写「出发站,到达站」两个站名")
    parser.add_argument("--force", action="store_true", help="忽略已同步进度，强制重拉")
    parser.add_argument(
        "--emu-only",
        action="store_true",
        help="只拉有动车组的同城组对（普速继续走本地里程表公式；组对数量会少很多）",
    )
    parser.add_argument("--jobs", type=int, default=1, help="并发请求数（默认 1，建议不超过 2）")
    parser.add_argument("--delay", type=float, default=0.35, help="每个请求后的等待秒数")
    parser.add_argument("--timeout", type=float, default=20.0)
    parser.add_argument("--max-errors", type=int, default=10, help="连续失败多少次后停手")
    args = parser.parse_args()

    if not args.db.is_file():
        print(f"数据库不存在：{args.db}", file=sys.stderr)
        return 1
    cache_path = args.cache or args.db.with_name("llt-fares.sqlite")
    target = sqlite3.connect(args.db)
    cache = open_cache(cache_path)
    day = None
    try:
        if not args.import_only:
            stations, reps = load_station_map(target, args.timeout)
            dates = choose_dates(target, args.date)
            print(f"日期 {', '.join(dates)}，车站映射 {len(stations)} 个，缓存 {cache_path}", flush=True)
            fetch_all(target, cache, stations, reps, dates, args)
            day = ",".join(dates)
        import_fares(target, cache, day)
    finally:
        cache.close()
        target.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
