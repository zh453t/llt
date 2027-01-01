# 票价来源与 12306 公布票价同步

[中文](fare-sources.md) · [English](fare-sources.en.md) · [日本語](fare-sources.ja.md)

## 问题与来源

路路通离线包只有两套票价：`price_rates`（113 档普通票价表，配普速公式）和
`p*` / `pk*` / `rwp` / `dwp`（338 个特殊计价站对）。动车组（G / D / C / S / X 及
`T`/`K` 等新字头）大多不在特殊站对表里，只用普速里程表估算会明显偏离真实票价；
`get_price_normal` 新空调分支还漏了普快加快票价，已修正。

采用 12306 `otn/leftTicketPrice/queryAllPublicPrice` 的**公布票价**（无折扣全价）：

```
GET https://kyfw.12306.cn/otn/leftTicketPrice/queryAllPublicPrice
    ?leftTicketDTO.train_date=YYYY-MM-DD
    &leftTicketDTO.from_station=<电报码>
    &leftTicketDTO.to_station=<电报码>
    &purpose_codes=ADULT
```

- 匿名只读，按**同城组对**展开（组来源 `same_city_groups` / `same_city_members`），会一次返回
  该组对之间所有车次；只按站对查，没有按车次 / 全量导出接口。
- 每趟车在 `queryLeftNewDTO.infoAll_list` 里列出各席别公布票价（单位「角」，每段 10 字符：
  席别码 + 5 位价格 + 4 位铺位号），解析成硬座 / 软座 / 硬卧上中下 / 软卧上下 7 个槽位。
- 不采用 `query*` 的 `yp_info_new`、`queryTicketPrice`（实时执行价含折扣，在线查询已用）、
  `queryTicketPriceFL`（实测空响应）与第三方数据源；12306 客运价格规则只定义公布/执行价与
  尾数规则，动车组是市场调节价，不能靠公式复算。

## 同步与查询

1. `scripts/data/sync_fares.py`：用库里的同城组并查集合列出有直达车次的组对，逐对请求
   `queryAllPublicPrice`，缓存到 `llt-fares.sqlite`（按日期 + 组对记进度，可中断续跑），
   再把结果按 `(车次, 上车站, 下车站)` 对回库。
2. 写入 `public_fares(train_index, stops, fares)`：`fares` 是按停站顺序枚举的所有 `(i, j)`
   区间的掩码 + LEB128 价格（编解码见 `crates/lltdb/src/fare.rs`）。
3. `Db::fare` 优先取 `public_fares` 命中项（`FareSource::Official`）；没有同步到的车次/区间
   或停站数对不上时回落到本地票价表估算。

```powershell
# 常规：拉取缓存并写入库（默认按数据日期，跨调图日自动补一天）
py scripts/data/sync_fares.py --emu-only --jobs 2 --delay 0.4

# 只写缓存不联网（重建库后复用）
py scripts/data/sync_fares.py --import-only

# 先验证一个站对
py scripts/data/sync_fares.py --only 北京南,上海虹桥 --force
```

- 默认 1 个并发、每次请求后 0.35 s；`--jobs` 不建议超过 2。
- `--emu-only` 跳过纯普速组对（普速走修正后的里程表公式）；不加则普速也用官方价覆盖。
- 同一同城组内的站对（如 北京南→北京）接口查不到，仍回落本地估算。
- 缓存按「日期 + 同城组对」记进度，换数据日期后需重新拉取；导入新版本库时会用当前
  车次 / 停站重新匹配 `fares`。
