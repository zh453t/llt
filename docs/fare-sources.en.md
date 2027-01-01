# Fare sources and syncing 12306 published fares

[中文](fare-sources.md) · [English](fare-sources.en.md) · [日本語](fare-sources.ja.md)

## Problem and sources

The LLT offline package comes with only two fare sources: `price_rates` (113 standard fare brackets with formulas for conventional trains) and
`p*` / `pk*` / `rwp` / `dwp` (338 special-pricing station pairs). Most multiple-unit trains (G / D / C / S / X and
newer `T` / `K` prefixes) are absent from the special-pair tables, so estimating from the conventional distance table alone deviates noticeably from real fares;
the new-air-conditioning branch of `get_price_normal` also missed the express surcharge, which has been fixed.

We use the **published fares** (undiscounted full fares) from 12306's `otn/leftTicketPrice/queryAllPublicPrice`:

```
GET https://kyfw.12306.cn/otn/leftTicketPrice/queryAllPublicPrice
    ?leftTicketDTO.train_date=YYYY-MM-DD
    &leftTicketDTO.from_station=<电报码>
    &leftTicketDTO.to_station=<电报码>
    &purpose_codes=ADULT
```

- Anonymous read-only endpoint queried by **same-city group pair** (groups from `same_city_groups` / `same_city_members`); one request returns
  every train between the pair. Only station-pair queries are available—there is no per-train or bulk export endpoint.
- Each train lists published fares per seat class in `queryLeftNewDTO.infoAll_list` (unit: 0.1 yuan; 10 characters per segment:
  seat code + 5-digit price + 4-digit berth number), parsed into 7 slots: hard seat / soft seat / hard sleeper upper, middle, lower / soft sleeper upper, lower.
- We skip `query*`'s `yp_info_new`, `queryTicketPrice` (real-time discounted execution fares, already used by live lookup) and
  `queryTicketPriceFL` (empty in tests), and do not use third-party sources. 12306's passenger fare rules only define published/execution fares
  and rounding; multiple-unit fares are market-regulated and cannot be recomputed from a formula.

## Sync and query

1. `scripts/data/sync_fares.py` enumerates group pairs with direct trains via union-find over same-city groups, requests
   `queryAllPublicPrice` for each pair, caches to `llt-fares.sqlite` (progress keyed by date + group pair, resumable),
   then writes results back to the database keyed by `(车次, 上车站, 下车站)`.
2. Results go into `public_fares(train_index, stops, fares)`: `fares` holds a mask + LEB128 price for every `(i, j)` segment
   enumerated in stop order (encoding and decoding in `crates/lltdb/src/fare.rs`).
3. `Db::fare` prefers hits in `public_fares` (`FareSource::Official`); trains or segments not synced, or with a mismatched
   stop count, fall back to local fare estimation.

```powershell
# Regular: pull into the cache and write to the database (uses the data date by default; adds a day automatically across a timetable change)
py scripts/data/sync_fares.py --emu-only --jobs 2 --delay 0.4

# Cache only, no network (reuse after rebuilding the database)
py scripts/data/sync_fares.py --import-only

# Verify a single station pair first
py scripts/data/sync_fares.py --only 北京南,上海虹桥 --force
```

- 1 concurrent request by default, with a 0.35 s delay after each request; `--jobs` above 2 is not recommended.
- `--emu-only` skips conventional-only group pairs (those use the corrected distance-table formula); without it, conventional pairs are also overwritten with official fares.
- Station pairs within the same city group (such as 北京南→北京) are not returned by the endpoint and still fall back to local estimation.
- The cache records progress by "date + same-city group pair", so a new data date requires a fresh pull; importing a new database version rematches `fares` using the current trains and stops.
