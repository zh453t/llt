# llt — LLT offline timetable CLI

[中文](README.md) · [English](README.en.md) · [日本語](README.ja.md)

`llt` decodes LLT's (`com.lltskb.lltskb`) offline data package `an.db` into `llt-timetable.sqlite` or CSV,
and provides read-only queries (trains / stops / stations / station-to-station / fares). Queries share `crates/lltdb` semantics with the GUI.

`an.db` is actually a ZIP container holding custom binary chunks such as `s.i`, `t.i`, `T0..T19.dat`, `S0..S9.dat`;
see [`../docs/llt-format-reverse-engineering.md`](../docs/llt-format-reverse-engineering.md) for the format and semantics,
the table schema is defined by the DDL in `crates/lltdata/src/export.rs`, and module/API docs are in
`crates/lltdata`, `crates/lltdb`, `crates/lltnet`.

## Usage

```bash
# Check whether an update is needed (read-only; exit codes: 0 up to date / 3 update available / 4 local database unavailable / 5 endpoint unreachable)
llt check

# Check database content coverage against data/i18n tables (offline; exit code 6 if translations are missing)
llt check --i18n --db out/timetable/llt-timetable.sqlite

# Generate the database or CSV
llt build                                    # Skip if already up to date; otherwise download latest data and build sqlite
llt build --csv -o out                       # Export CSV only
llt build -i an.db -o out                    # Use a local an.db (zip)
llt build -i out/data/an -o out              # Already unpacked directory (case-insensitive)

# Queries (trains running today by default)
llt query train G1                           # Exact train first: G1 only
llt query train G1 --prefix --limit 0        # Prefix match: G1/G10/G101…
llt query train 54 --all                     # All prefixes of number 54: G54/K54/Z54
llt query stops G1                           # Full stop list
llt query stops --index 5884                 # Select by train_index
llt query station 北京 --limit 0             # Trains calling at 北京 today
llt query od 北京 上海                       # Direct station-to-station
llt query od 北京 上海 --json                # JSON output
llt query price T109                         # Local fares (hard seat / soft seat / hard sleeper / soft sleeper)
llt query price Z132/Z133 北京丰台 广州白云   # Specify a segment
llt query price G1 --online                  # Live 12306 fares (by seat class, with availability)
llt query pair 佳木斯 宝林                   # Raw station-pair record from the fare tables
```

### `build` options

| Option | Description |
|---|---|
| `-i`, `--input <FILE>` | Input `an.db` (zip) or unpacked directory; downloads when omitted |
| `-o`, `--output <DIR>` | Output directory; defaults to the directory of the executable, created if missing |
| `--csv` | Output CSV only, do not write sqlite |
| `--url <URL>` | Data package URL; when omitted, mirrors from the version endpoint are tried in order |
| `--ver-url <URL>` | Version endpoint, default `http://down.lltskb.com/android.ver` |
| `--force` | Ignore "already up to date" and force a fresh download and build |
| `--no-version-check` | Build without checking the online version |
| `--keep-temp` | Keep the temporary directory and print its path (for troubleshooting) |
| `-q`, `--quiet` | Suppress progress and informational output |

### `check` and "already up to date"

A single 2 KB request to the `android.ver` version endpoint returns the data version, APK version, `minSdk` and mirror list;
the data version is the newest valid value among the main field and each channel's `market[].version.data`. Responses are occasionally not strict JSON,
so the parser repairs them first; **a parse failure is always treated as "unknown", never as "up to date"**.

Without `-i`, `llt build` first decides based on:

| Local state | Behavior |
|---|---|
| No database / no `meta` / `schema_version` mismatch | Rebuild |
| Missing tables or row counts disagreeing with `meta.*_count` | Rebuild (previous build was locked or interrupted) |
| Up-to-date schema, same version, complete database | Skip, print version and build time |
| Newer online data | Try `dataUrl` mirrors in order → download → rebuild |
| Local data newer than online | Do not overwrite; hint to add `--force` |
| Endpoint unreachable / parse failure | Warn, then download and rebuild anyway; do not skip |

After unpacking, the actual `ver.txt` is checked against the version declared by the endpoint; `--csv` mode has no `meta` table, so
`meta.json` (version / schema / build time / source / row counts) is written to the output directory instead.

### `query` subcommands

| Subcommand | Description |
|---|---|
| `train <CODE>` | Exact train `G1`, train number `54`, slash train `G97`; `--prefix` switches to prefix matching |
| `stops <CODE>` | Full stop list; `--index <N>` selects by `train_index` |
| `station <NAME>` | Trains calling at a station, sorted by departure time at that station |
| `od <FROM> <TO>` | Direct trains between two stations (including duration, distance, day offsets) |
| `price <CODE> [FROM TO]` | Fares; full journey when stations are omitted; `--online` queries 12306 live fares |
| `pair <A> <B>` | Raw records for a station pair in `p*` / `pk*` / `rwp` / `dwp` |

Common options:

| Option | Description |
|---|---|
| `--db <FILE>` | Database path; searched in the order below when omitted |
| `--strict` | Only honor `--db` and `$LLT_DB`, no implicit search (for scripts) |
| `--date <DATE>` | Query date, `YYYY-MM-DD` or `YYYYMMDD`, defaults to today |
| `--all` | Ignore the date and show all running periods (mutually exclusive with `--date`) |
| `--limit <N>` | Maximum number of rows, default 50, `0` means unlimited |
| `--json` | JSON output (`query station` also includes `same_city`) |
| `--color <WHEN>` | `auto` (default, color only when writing to a terminal) / `always` / `never`; global option |

Live fares: `--online` uses `lltnet` to query 12306's availability endpoint for real-time fares (station name → telegraph code lookup prefers
`line_stations`, falling back to `tele_aliases`); failures do not fall back to the local fare table.
For local debugging, `LLT_ONLINE_BASE` can point at a mock service.

### Database lookup (`query` / `check` / GUI share `lltdb::path`)

| Order | Location | Description |
|---|---|---|
| 1 | `--db <path>` | Must exist when given, otherwise an error is reported |
| 2 | `$LLT_DB` | Same as above |
| 3 | Next to the executable | Default output location of `llt build` |
| 4 | Current directory | `./llt-timetable.sqlite`, `./out/timetable/llt-timetable.sqlite` |
| 5 | Walk up to repository `out/timetable` | Dev environment only (exe path contains `target` or an ancestor has `[workspace]` in `Cargo.toml`), up to 6 levels |

`query` prints the database actually used and its source to stderr (disabled by `-q`).

### Date semantics

- Train: checks whether the query date falls in `trains.date_from` ~ `date_to`;
- Station / station-to-station: works backwards from the stop's day index to the origin departure date, then checks running rules; night and cross-day trains are classified as "running at this station / boardable on that day";
- `--all` disables date filtering.

### Output and JSON

- Tables go to stdout, headings and notices to stderr; units are written in column headers, purely numeric columns are right-aligned and the first column left-aligned;
  colors are enabled only when the corresponding stream is a terminal (overridable with `--color` / `NO_COLOR` / `CLICOLOR_FORCE`).
- The train column (`车次` in the Chinese UI) shows the train at that station / departure station (`stops.display_train`); JSON's `train` is still
  the full `trains.train` name, with an extra `display_train` field.
- `--json` top level: `train` / `station` / `od` are
  `{query, date, total, shown, truncated, items: [...]}`; `stops` is
  `{query, train, train_index, count, stops: [...]}`. Item fields share names with the table columns (`arrive_min`,
  `duration_min`, etc.), `od` / `station` also include `state` (`running` / `not_yet` / `expired` / `stopped`),
  `station`'s `day` is the day index of the journey on arrival; `stops` items additionally have `display_train`, `platform`, `is_turn`.
- `query train` / `stops` items also include three groups of extra fields: `duties` (duty, operator, formation, split segments),
  `via` (`seq`, `station`, `line`, `km`, `is_station`, `station_index`), `dining_cars`;
  plus a journey-level `fare` (fare items, source `Normal` / `Pk` / `Official` and `pairs`, `null` when it cannot be computed).
- `is_station` and `station_index` are equivalent conditions (given in pairs when decoding `train_routes.points`).
- `query station` JSON also includes `same_city`: merged `stations` (the queried station first) and `groups` retaining the original grouping information.

### Outputs

- SQLite: `llt-timetable.sqlite` (main tables `stations` / `trains` / `stops`, additional tables
  `lines`, `line_stations`, `route_lines`, `route_nodes`, `train_routes`, `duties`,
  `duty_segments`, `duty_trains`, `dining_cars`, `city_nodes`, `same_city_groups`,
  `same_city_members`, `tele_aliases`, `price_rates`, `price_pairs`, `price_items`,
  `public_fares` and `meta`; see [`../crates/lltdata/src/export.rs`](../crates/lltdata/src/export.rs) for the schema version).
- CSV (`--csv`): the corresponding CSVs for the tables above, plus `meta.json`; column sets match the Python version's CSVs.
- SQLite is first written to a temporary file in the same directory, then atomically renamed on success; if the target is locked, a notice is printed.

## Exit codes

- `0` success / already up to date / local newer than online (not overwritten)
- `1` runtime error (argument path, download, decode, write failure, train not found, etc.)
- `2` CLI usage error (such as `--date` and `--all` together)
- `3` `check`: newer data online (or schema too old and needs rebuilding)
- `4` `check`: local database missing, schema too old or incomplete
- `5` `check`: version endpoint unreachable
- `6` `check --i18n`: missing translations or unparseable dining car notation
