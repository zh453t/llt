# scripts/data

本机数据目录（`out/`，被 Git 忽略）里 README 的统计块由脚本生成，避免每次更新数据后手抄行数。

## `update_readme_stats.py`

读取 `out/timetable/llt-timetable.sqlite` 与 `meta.json`，刷新
`out/timetable/README.md` 中 `<!-- stats:begin -->` 到 `<!-- stats:end -->`
之间的统计块。

```powershell
py scripts/data/update_readme_stats.py          # 写回统计块
py scripts/data/update_readme_stats.py --check  # 只检查，不一致时退出 1
```

默认路径：

- `out/timetable/README.md`
- `out/timetable/llt-timetable.sqlite`（旁边的 `meta.json` 用来补 `meta` 里的计数）

可用 `--readme` / `--db` 指向别的库或 README。仓库内的用户文档（`cli/README.md`、
`gui/README.md`）不再写具体行数，只描述表结构与口径；需要数字时看统计块或
`llt build` 的输出。

## `make_fixture.py`

生成仓库提交的测试夹具 `fixtures/llt-timetable.sqlite`（结构同 `llt build` 产物，
数据是固定的小样例，覆盖 `lltdb` / CLI query / `lltdata::LocalState` 的测试断言）。

```powershell
py scripts/data/make_fixture.py                       # 写 fixtures/llt-timetable.sqlite
py scripts/data/make_fixture.py --out out/tmp.sqlite  # 写到别处看看
```

只改脚本生成、不要手改 `.sqlite`；`LLT_TEST_DB=<完整库>` 可让测试临时改用本机真实库。

## `sync_fares.py`

从 12306「公布票价」接口（`otn/leftTicketPrice/queryAllPublicPrice`）同步官方公布票价到
`llt-timetable.sqlite` 的 `public_fares` 表；`lltdb::Db::fare` 优先返回它（来源标
`12306 公布票价`），没同步到的区间仍回落到 LLT 估算。来源调研见
[`docs/fare-sources.md`](../../docs/fare-sources.md)。

```powershell
py scripts/data/sync_fares.py --emu-only --jobs 2 --delay 0.4  # 拉取并写库（可断点续跑）
py scripts/data/sync_fares.py --import-only                    # 只把缓存写进库
py scripts/data/sync_fares.py --only 北京南,上海虹桥 --force    # 只验证一个同城组对
```

缓存库默认是 `--db` 同目录的 `llt-fares.sqlite`（`--cache` 可改）；`--limit` / `--date`
/ `--force` 分别限制本轮请求数、指定查询日期、忽略已同步进度。
