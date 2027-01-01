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
`12306 公布票价`），没同步到的区间仍回落到路路通估算。来源调研见
[`docs/fare-sources.md`](../../docs/fare-sources.md)。

```powershell
py scripts/data/sync_fares.py --emu-only --jobs 2 --delay 0.4  # 拉取并写库（可断点续跑）
py scripts/data/sync_fares.py --import-only                    # 只把缓存写进库
py scripts/data/sync_fares.py --only 北京南,上海虹桥 --force    # 只验证一个同城组对
```

缓存库默认是 `--db` 同目录的 `llt-fares.sqlite`（`--cache` 可改）；`--limit` / `--date`
/ `--force` 分别限制本轮请求数、指定查询日期、忽略已同步进度。


## `i18n_check.py`

检查数据库内容对 `data/i18n/*.tsv` 运行期译表的覆盖率，并校验 TSV 结构
（表头、列数、非空且唯一的 `ref`）。统计口径与 `llt check --i18n` 一致：
地名（`stations ∪ route_nodes ∪ city_nodes`）、线路原子名、车种、担当、含中文编组、
餐车文法；只报告缺口，不修改数据。

```powershell
py scripts/data/i18n_check.py                              # 默认 out/timetable（没有则 fixtures）
py scripts/data/i18n_check.py --db out/timetable/llt-timetable.sqlite --strict
py scripts/data/i18n_check.py --json --list-missing 20
```

`--strict` 在有缺口或 TSV 结构错误时返回 1；加 `--fonts` 同时检查随包粗体字体 cmap 是否覆盖对应语言文字（需要 fontTools）。发版前在完整库上跑一次，缺译项按
`ref` 补进对应 TSV 即可，不需要重建数据库。


## `i18n_docs_check.py`

检查面向用户的文档（`README.md`、`gui/README.md`、`cli/README.md`、`docs/fare-sources.md`）
的 `.en.md` / `.ja.md` 译文与中文源的结构一致性：语言条、围栏代码块（代码一致、
注释可译但位置对应）、标题层级、链接、行内技术 token、表格行列数。只做静态检查，不修改文件；`--strict` 有缺口返回 1，
已接入 `scripts/check.ps1`。

```powershell
py scripts/data/i18n_docs_check.py
py scripts/data/i18n_docs_check.py --strict
py scripts/data/i18n_docs_check.py --json
```

口径见 [`docs/i18n.md`](../../docs/i18n.md)「用户文档多语言」。


## `make_bold_font.py`

重新生成 Android 随包粗体子集（`llt-bold.otf` 中文 / `llt-bold-jp.otf` 日文）。源字体需自行下载
（OFL 1.1）：Noto Sans SC Bold 与 Noto Sans CJK JP Bold，例如
`https://cdn.jsdelivr.net/gh/notofonts/noto-cjk@main/Sans/OTF/Japanese/NotoSansCJKjp-Bold.otf`。

```powershell
py scripts/data/make_bold_font.py --lang zh --source out/NotoSansSC-Bold.otf
py scripts/data/make_bold_font.py --lang ja --source out/NotoSansCJKjp-Bold.otf
```

收录范围：假名/符号范围 + `data/i18n/*.tsv` + 源码字符 + 夹具 / 本机完整库字符；**不再收录整张
GB2312 / JIS X 0208**（APK 约省 3.7 MB）。输出到 `android/app/src/main/assets/fonts/`，并做
`直骨今広駅車漢` 等 cmap 自检。数据译表新增字符后必须重跑一次，再跑 `i18n_check.py --fonts`。


## `i18n_gen_data.py`

从本机完整库重新生成 `data/i18n/{places,lines,companies,formations}.tsv`（开发期工具，
需要 `pypinyin`、`jieba`、`opencc`；不引入运行时依赖）：

```powershell
py scripts/data/i18n_gen_data.py --db out/timetable/llt-timetable.sqlite
```

- 人工覆盖（大站英文、港澳台、少数民族片假名、多音字、编组结构词与自由备注）写在脚本顶部；
- 已有 `source=manual` 的地名/线路条目与夹具专用条目（测试线）保留；
- 生成后跑 `i18n_check.py --strict --fonts` 验证覆盖率与随包粗体 cmap；
- 输出变化后重新子集化 `llt-bold*.otf`（`make_bold_font.py`）。
