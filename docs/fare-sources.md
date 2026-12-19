# 票价来源调研与 12306 公布票价同步

## 问题

路路通离线包 `an.db` 里只有两套票价数据：

- `price_rates`：113 档普通票价表（按里程分档，配 `get_price_normal` 公式），只适合普速车；
- `p*` / `pk*` / `rwp` / `dwp`：338 个「特殊计价站对」的覆盖价目。

动车组（G / D / C / S / X，以及 2026-12-28 起改字头的 T / K）绝大多数站对不在特殊站对表里，
会落到普速票价表上估算——G1 北京南→上海虹桥此前算出来硬座 123.5 元，真实公布票价是
二等座 795 元。另外 `get_price_normal` 的新空调分支漏了「普快」的加快票价（`row[13]`），
普快车（如 V6061 北京→上海）硬座、卧铺每档少 21 元，已一并修正。

## 评估过的来源

| 来源 | 是否公布票价 | 更新 | 结论 |
|---|---|---|---|
| 12306 `otn/leftTicketPrice/queryAllPublicPrice` | **是**（无折扣全价） | 持续更新（按日期查，跟随调图/调价） | **采用** |
| 12306 `otn/leftTicket/query*` 的 `yp_info_new` | 否，是实时执行价（含折扣） | 持续 | 在线查询已用，不能替代公布票价 |
| 12306 `otn/leftTicket/queryTicketPrice` | 否，单车次区间执行价（带折扣） | 持续 | 在线兜底已用 |
| 12306 旧「公布票价」页 `leftTicketPrice/initPublicPrice` | 是 | 持续 | 页面本身也调 `queryAllPublicPrice`，无额外接口 |
| 12306 `otn/leftTicket/queryTicketPriceFL` | — | — | 2026-12 实测返回空响应，不采用 |
| 12306 客运价格规则 `otn/gonggao/deliveryPrice.html` | 规则文件 | 2026-12-28 起施行 | 只定义公布/执行票价、尾数、起码里程；动车组是市场调节价，没有公开的统一基价表，不能靠公式复算 |
| MTR 高速铁路票价表 | 是（仅香港西九龙线路） | 有 | 覆盖范围太小 |
| RailGo / 万花筒 / apizero / apihz 等第三方 | 转售 12306 或只做车次/时刻 | — | 前者没有票价数据，后者只是 12306 代理/缓存，不如直连官方 |
| GitHub 上的时刻表/票价数据集 | 多为 2024 前快照或只含部分线路 | 不持续 | 无法保证与当前调图一致 |

`queryAllPublicPrice` 的用法（匿名、只读）：

```
GET https://kyfw.12306.cn/otn/leftTicketPrice/queryAllPublicPrice
    ?leftTicketDTO.train_date=YYYY-MM-DD
    &leftTicketDTO.from_station=<电报码>
    &leftTicketDTO.to_station=<电报码>
    &purpose_codes=ADULT
```

- 接口会按**同城组**展开：用北京（BJP）或北京南（VNP）查上海，都会返回北京同城组到上海
  同城组的全部车次（G1 北京南→上海虹桥、Z281 北京丰台→上海松江、……）。同城组来自
  `sn.dat`（即库里的 `same_city_groups` / `same_city_members`），不是行政区划。
- 每趟车在 `queryLeftNewDTO.infoAll_list` 里给出各席别公布票价：每段 10 个字符
  「1 位席别码 + 5 位价格（单位角）+ 4 位铺位号（1=下、2=中、3=上，非卧铺为 0000）」。
  席别码与站站四列的对应：`O`/`S`/`1` → 二等座/硬座，`M`/`2` → 一等座/软座，
  `3`/`J` → 硬卧/二等卧，`4`/`I`/`6`/`A`/`F` → 软卧/高软/动卧。
- 只按**站对**查，没有按车次/全量导出的接口；要覆盖整个库需要按「有向同城组对」逐对拉取。

## 落地

1. `scripts/data/sync_fares.py`
   - 用库里的 `same_city_groups`（并查集合并重叠的镜像组）列出所有有直达车次的同城组对；
   - 按日期请求 `queryAllPublicPrice`，把 `infoAll_list` 解析成 7 个槽位（硬座 / 软座 /
     硬卧上中下 / 软卧上下）写进缓存库 `llt-fares.sqlite`（按日期 + 组对记进度，可中断续跑）；
   - 把缓存按 `(车次, 上车站, 下车站)` 对回目标库，压缩写入 `public_fares` 表：
     `public_fares(train_index, stops, fares)`，`fares` 是按停站顺序枚举的所有
     `(i, j)` 区间的掩码 + LEB128 价格（格式见 `crates/lltdb/src/fare.rs`）。
2. `lltdb::Db::fare` 先查 `public_fares`，命中返回 `FareSource::Official`（12306 公布票价）；
   没同步到的车次/区间、旧库没有该表、或停站数对不上时回落到本地估算。
3. `llt build` 的新库 schema 升至 9，默认建一张空的 `public_fares`；之后跑一次
   `sync_fares.py` 或 `--import-only` 即可补齐。

## 规模与用法

库当前约有 18.6 万个有向同城组对（其中 11.6 万个与动车组有关），逐对拉取是小时级任务：

```powershell
# 常规：拉取缓存并写入库（可中断续跑；默认按数据日期，跨换图日自动补一天）
py scripts/data/sync_fares.py --emu-only --jobs 2 --delay 0.4

# 只写缓存不联网（重建库后复用已有缓存）
py scripts/data/sync_fares.py --import-only

# 先拿一个站对验证
py scripts/data/sync_fares.py --only 北京南,上海虹桥 --force
```

- 默认 1 个并发、每次请求后 0.35s；`--jobs` 不建议超过 2，别把 12306 打疼。
- `--emu-only` 会跳过纯普速组对（普速走修正后的里程表公式）；不加则连普速也用官方价覆盖。
- 同一同城组内的站对（如 北京南→北京）接口查不到，仍回落本地估算。
- 缓存按「日期 + 同城组对」记进度，换日期（如调图后）会重新拉取；`fares` 表按
  `(车次, 上车站, 下车站)` 覆盖保存，导入到新版本库时会用当前车次/停站重新匹配。
