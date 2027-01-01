# llt — 路路通离线时刻表 CLI

[中文](README.md) · [English](README.en.md) · [日本語](README.ja.md)

`llt` 把路路通（`com.lltskb.lltskb`）的离线数据包 `an.db` 解码为 `llt-timetable.sqlite` 或 CSV，
并提供只读查询（车次 / 停站 / 车站 / 站到站 / 票价）。查询与 GUI 共用 `crates/lltdb` 的语义。

`an.db` 实际是 ZIP 容器，内含 `s.i`、`t.i`、`T0..T19.dat`、`S0..S9.dat` 等自定义二进制分片；
格式与语义说明见 [`../docs/llt-format-reverse-engineering.md`](../docs/llt-format-reverse-engineering.md)，
表结构由 `crates/lltdata/src/export.rs` 的 DDL 定义，模块/接口说明见
`crates/lltdata`、`crates/lltdb`、`crates/lltnet` 的 crate 文档。

## 用法

```bash
# 先看是否需要更新（只读，退出码：0 最新 / 3 有更新 / 4 本地库不可用 / 5 接口不可达）
llt check

# 只检查数据库内容对 data/i18n 译表的覆盖率（不联网；缺译退出码 6）
llt check --i18n --db out/timetable/llt-timetable.sqlite

# 生成数据库或 CSV
llt build                                    # 已是最新则跳过；否则下载最新数据并生成 sqlite
llt build --csv -o out                       # 只导出 CSV
llt build -i an.db -o out                    # 用本地 an.db（zip）
llt build -i out/data/an -o out              # 已解包的目录（大小写不敏感）

# 查询（默认“今天开行”）
llt query train G1                           # 精确车次优先：只有 G1
llt query train G1 --prefix --limit 0        # 前缀匹配：G1/G10/G101…
llt query train 54 --all                     # 车次号 54 的全部前缀：G54/K54/Z54
llt query stops G1                           # 完整停站表
llt query stops --index 5884                 # 按 train_index 指定
llt query station 北京 --limit 0             # 北京当天经停列车
llt query od 北京 上海                       # 站到站直达
llt query od 北京 上海 --json                # JSON 输出
llt query price T109                         # 本地票价（硬座/软座/硬卧/软卧）
llt query price Z132/Z133 北京丰台 广州白云   # 指定区间
llt query price G1 --online                  # 12306 实时票价（按席别，含余票）
llt query pair 佳木斯 宝林                   # 票价表里某站对的原始记录
```

### `build` 参数

| 参数 | 说明 |
|---|---|
| `-i`, `--input <FILE>` | 输入 `an.db`（zip）或已解包目录；省略时从网络下载 |
| `-o`, `--output <DIR>` | 输出目录；默认是可执行文件所在目录，不存在会自动创建 |
| `--csv` | 只输出 CSV，不写 sqlite |
| `--url <URL>` | 数据包地址；省略时用版本接口给的镜像逐个尝试 |
| `--ver-url <URL>` | 版本接口，默认 `http://down.lltskb.com/android.ver` |
| `--force` | 忽略“已是最新”，强制重新下载构建 |
| `--no-version-check` | 不做线上版本检查，直接构建 |
| `--keep-temp` | 保留临时目录并打印路径（排查用） |
| `-q`, `--quiet` | 不输出进度与提示 |

### `check` 与“已是最新”

版本接口 `android.ver` 一次 2 KB 请求即可拿到数据版本、APK 版本、`minSdk` 与镜像列表；
数据版本取主字段与各渠道 `market[].version.data` 中最新的合法值。响应偶有非严格 JSON，
解析器先修补再解析；**解析失败一律当作“未知”，不当作“最新”**。

`llt build` 未给 `-i` 时先按下面判断：

| 本地状态 | 行为 |
|---|---|
| 没有库 / 没有 `meta` / `schema_version` 不一致 | 重建 |
| 缺表、行数与 `meta.*_count` 不符 | 重建（上次构建被占用或中断） |
| 结构最新、版本相同、库完整 | 跳过，打印版本与构建时间 |
| 线上数据较新 | 按 `dataUrl` 镜像顺序尝试下载 → 重建 |
| 本地比线上新 | 不覆盖，提示加 `--force` |
| 接口不可达 / 解析失败 | 提示后照常下载重建，不跳过 |

解包后会用实际 `ver.txt` 与接口声明对照；`--csv` 模式无 `meta` 表，改在输出目录写
`meta.json`（版本 / schema / 构建时间 / 来源 / 行数）。

### `query` 子命令

| 子命令 | 说明 |
|---|---|
| `train <CODE>` | 完整车次 `G1`、车次号 `54`、斜杠车次 `G97`；`--prefix` 改为前缀匹配 |
| `stops <CODE>` | 完整停站表；`--index <N>` 按 `train_index` 指定 |
| `station <NAME>` | 某站经停列车，按本站发车时间排序 |
| `od <FROM> <TO>` | 站到站直达车次（含历时、里程、跨天） |
| `price <CODE> [FROM TO]` | 票价；不给站点算全程；`--online` 改查 12306 实时票价 |
| `pair <A> <B>` | 某站对在 `p*` / `pk*` / `rwp` / `dwp` 里的原始记录 |

公共参数：

| 参数 | 说明 |
|---|---|
| `--db <FILE>` | 数据库路径；省略时按下面的顺序查找 |
| `--strict` | 只认 `--db` 与 `$LLT_DB`，不做隐式搜索（脚本用） |
| `--date <DATE>` | 查询日期，`YYYY-MM-DD` 或 `YYYYMMDD`，默认今天 |
| `--all` | 忽略日期，显示全部开行区间（与 `--date` 互斥） |
| `--limit <N>` | 最多显示多少条，默认 50，`0` 表示不限制 |
| `--json` | 输出 JSON（`query station` 额外含 `same_city`） |
| `--color <WHEN>` | `auto`（默认，输出到终端才上色）/ `always` / `never`；全局参数 |

在线票价：`--online` 通过 `lltnet` 查 12306 余票接口实时价（站名→电报码优先取
`line_stations`，缺失退回 `tele_aliases`）；失败不回落本地表。本地调试可用
`LLT_ONLINE_BASE` 指向 mock 服务。

### 数据库定位（`query` / `check` / GUI 共用 `lltdb::path`）

| 顺序 | 位置 | 说明 |
|---|---|---|
| 1 | `--db <path>` | 给了就必须存在，不存在直接报错 |
| 2 | `$LLT_DB` | 同上 |
| 3 | 可执行文件旁 | `llt build` 的默认输出位置 |
| 4 | 当前目录 | `./llt-timetable.sqlite`、`./out/timetable/llt-timetable.sqlite` |
| 5 | 向上找仓库 `out/timetable` | 仅开发环境（exe 路径含 `target` 或祖先有 `[workspace]` 的 `Cargo.toml`），最多 6 层 |

`query` 会在 stderr 打印实际使用的库和来源（`-q` 关闭）。

### 日期语义

- 车次：按 `trains.date_from` ~ `date_to` 判断查询日是否开行；
- 车站 / 站到站：按停站「第几天」倒推始发日期再判断，夜间车与跨天车按“当日在本站有车/能乘车”归类；
- `--all` 不做日期过滤。

### 输出与 JSON

- 表格走 stdout，标题与提示走 stderr；单位写进表头，纯数字列右对齐，第一列左对齐；
  颜色只在对应流接终端时启用（可用 `--color` / `NO_COLOR` / `CLICOLOR_FORCE` 覆盖）。
- `车次` 列显示该站／出发站的车次（`stops.display_train`）；JSON 的 `train` 仍是
  `trains.train` 全名，另带 `display_train`。
- `--json` 顶层：`train` / `station` / `od` 为
  `{query, date, total, shown, truncated, items: [...]}`；`stops` 为
  `{query, train, train_index, count, stops: [...]}`。条目字段与表结构同名（`arrive_min`、
  `duration_min` 等），`od` / `station` 另带 `state`（`running` / `not_yet` / `expired` / `stopped`），
  `station` 的 `day` 是到站行程第几天；`stops` 条目另有 `display_train`、`platform`、`is_turn`。
- `query train` / `stops` 的条目还带三组附加字段：`duties`（交路、担当、编组、拆段）、
  `via`（`seq`、`station`、`line`、`km`、`is_station`、`station_index`）、`dining_cars`；
  另有全程 `fare`（各项票价、来源 `Normal` / `Pk` / `Official` 与 `pairs`，算不出时为 `null`）。
- `is_station` 与 `station_index` 互为充要条件（`train_routes.points` 解码时成对给出）。
- `query station` JSON 额外带 `same_city`：合并镜像组后的 `stations`（自身排第一）与保留原始
  分组信息的 `groups`。

### 产物

- SQLite：`llt-timetable.sqlite`（主表 `stations` / `trains` / `stops`，附加表
  `lines`、`line_stations`、`route_lines`、`route_nodes`、`train_routes`、`duties`、
  `duty_segments`、`duty_trains`、`dining_cars`、`city_nodes`、`same_city_groups`、
  `same_city_members`、`tele_aliases`、`price_rates`、`price_pairs`、`price_items`、
  `public_fares` 与 `meta`；schema 版本见 [`../crates/lltdata/src/export.rs`](../crates/lltdata/src/export.rs)）。
- CSV（`--csv`）：上表对应的 CSV，另有 `meta.json`；列集合与 Python 版同名 CSV 一致。
- SQLite 先写同目录临时文件，成功后再原子改名；目标被占用时会给出提示。

## 退出码

- `0` 成功 / 已是最新 / 本地比线上新（不覆盖）
- `1` 运行错误（参数路径、下载、解码、写盘、查不到车次等）
- `2` 命令行用法错误（如 `--date` 与 `--all` 同时使用）
- `3` `check`：线上有更新（或库结构过旧需要重建）
- `4` `check`：本地库缺失、结构过旧或不完整
- `5` `check`：无法访问版本接口
- `6` `check --i18n`：译表有缺口或餐车写法无法解析
