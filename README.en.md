# LLT (NG)

[中文](README.md) · [English](README.en.md) · [日本語](README.ja.md)

The next-generation LLT: a cleaner, faster, ad-free local train timetable app.

What this repository contains:

| Entry | Form | Description |
|---|---|---|
| **Android** | APK (`org.llt.timetable`) | Touch interface (Android 8.0 +) |
| **Desktop** | `llt-gui.exe` | Desktop app |
| **CLI** | `llt` | Update data, query, export CSV / JSON, see [`cli/README.md`](cli/README.md) |

## Three ways to search

| Tab | Input | Result |
|---|---|---|
| **Journey** | Departure station + arrival station | Table view: direct trains<br>Route view (experimental): direct and transfer options, similar to [Yahoo!路線情報](https://transit.yahoo.co.jp) |
| **Train** | Train number | Look up a specific train, with fuzzy matching (`1` -> `D1`, `G1`, `C19`, etc.); queries 12306 automatically once if the local database has no result |
| **Station** | Station or city name | All trains calling at that station on the given day |

- In the result list, `●` means the train runs that day and `○` means it does not
- **Fares and availability**: local fares are estimated from timetable data by default (inaccurate for multiple-unit trains); run
  `scripts/data/sync_fares.py` to sync 12306 published fares into the `public_fares` table.
  `Db::fare` prefers officially published fares and falls back to local estimates for the rest. See
  [`docs/fare-sources.md`](docs/fare-sources.md) for sources and usage.

## Installation and usage

### Android

1. Download the APK from the Releases page (Android 8.0 +)
2. **The APK does not ship with a database**, so on first launch (or after an upgrade changes the database schema) the app opens to the recovery page. Tap "Download data" / "Download & rebuild" to download and decode the database, or "Import backup" to import an external data file.
3. After that, updating only takes "Check for updates" → "Download & rebuild"; the app also checks silently once at startup.

### Desktop (Windows)

1. Download the installer from the Releases page, or build it yourself (see "Build from source").
2. When there is no database (or its schema is too old), the app opens to the recovery page; tap the main button to download or rebuild, or import a backup.
3. Optional: to use a local database, place `llt-timetable.sqlite` next to the executable,
   or specify a path with `--db <path>` or the `LLT_DB` environment variable.
4. Configuration is written to `llt-gui.json` next to the executable (active tab, search terms, search history, theme, column settings and widths, sidebar width, rendering backend). `--config <path>` or `LLT_CONFIG` overrides the config file location. By default only the `wgpu` rendering backend is enabled (probing DX12 → Vulkan → GL); see [`docs/gui-config.md`](docs/gui-config.md).

### CLI

```bash
llt check                      # Compare local database with online version (0 up to date / 3 update available / 4 local database unavailable)
llt build                      # Download data package, decode, generate llt-timetable.sqlite (skipped if already up to date)
llt build --csv -o out         # Export only stations / trains / stops.csv
llt query train G1             # Query a train (running today by default, with duties and route via)
llt query od 北京 上海 --json   # Direct station-to-station trains, JSON output
llt query price G1 --online    # Live 12306 fares (by seat class; failures do not fall back to the local table)
```

For full usage see [`cli/README.md`](cli/README.md).

## FAQ

- **The recovery page says "No timetable data yet"**: the database file is missing next to the executable, or the path is wrong. Point to it with `--db`, or download / import one in the app.
- **Configuration is not saved**: the program directory is not writable (such as `Program Files` or a read-only shared drive). Use `--config` or `LLT_CONFIG` to point to a writable location.

## Data

- Derived from LLT's offline data package (`an.db`, essentially a zip container) and decoded into SQLite; times, distances and running rules all come from the database, and this project only converts and displays them
- Mainly reads the `trains` / `stops` / `stations` tables; duties, dining cars, route via, same-city groups and fares come from additional tables written by `llt build`. A schema mismatch triggers a rebuild of the existing database. See [`docs/llt-format-reverse-engineering.md`](docs/llt-format-reverse-engineering.md) for the data format.

## Build from source

```bash
cargo build --workspace --release   # -> target/release/llt.exe, target/release/llt-gui.exe
cargo test --workspace              # Uses the committed fixtures mini database by default, no local data needed
```

The Android APK is built separately (requires `NDK`; `Gradle` is provided by the `wrapper` bundled in the repository, see [`docs/android.md`](docs/android.md)):

```powershell
pwsh -File android/build.ps1 -Release   # -> android/app/build/outputs/apk/release/app-arm64-v8a-release.apk (for release)
```

Build the Windows installer with Inno Setup (7.2+, scripts in `scripts/installer/`):

```powershell
pwsh -File scripts/installer/build.ps1 -Build   # -> out/installer/llt-gui-setup-<version>.exe
```

PowerShell scripts for GUI debugging live in `scripts/debug/` (see that directory's `README.md` for the list and parameters).

For contributing see [`CONTRIBUTING.md`](CONTRIBUTING.md) (commit conventions) and
[`AGENTS.md`](AGENTS.md) (project structure, commands and verification flow);
for interface behavior and implementation details see [`gui/README.md`](gui/README.md), and for the data format
see [`docs/llt-format-reverse-engineering.md`](docs/llt-format-reverse-engineering.md).

## Disclaimer

All rights to the data belong to the original provider. This project only decodes the offline data package it publishes for personal query use. Please observe the provider's terms of service.
