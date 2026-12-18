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
数据是固定的小样例，覆盖 `lltdb` / CLI query / `lltdata::local` 的测试断言）。

```powershell
py scripts/data/make_fixture.py                       # 写 fixtures/llt-timetable.sqlite
py scripts/data/make_fixture.py --out out/tmp.sqlite  # 写到别处看看
```

只改脚本生成、不要手改 `.sqlite`；`LLT_TEST_DB=<完整库>` 可让测试临时改用本机真实库。
