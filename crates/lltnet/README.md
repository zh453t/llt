# lltnet — 12306 在线查询

独立于 GUI 与数据管线的在线查询层，供 `llt-gui` 与 `llt` 共用。只访问 `12306.cn`
公开匿名接口：不读不写 SQLite、不依赖 GUI、不缓存查询结果（缓存策略由调用方决定）。
接口异常分类见 `Error`，其中 `Error::deterministic()` 标出「同样条件重发也没用」的情况。

## 公开 API

全部从 crate 根导出（子模块不对外暴露）：

| 入口 | 用途 |
|---|---|
| `Client::tickets` | 站到站实时余票 + `yp_info_new` 参考价 |
| `Client::train_prices` | 单车次、查询区间的细分票价（带折扣，只补缺不覆盖） |
| `Client::train_status` | 当天是否开行（正常开行 / 本日不开行） |
| `Client::timetable` | 按车次号查在线时刻表（内部自动两步：车次搜索 → 停站） |
| `Client::new` / `with_config` | 构造客户端（`Config` 可覆盖根地址、超时、重试与接口 URL） |
| `parse_*` / `parse_station_js` / `base_code` / `code_matches` / `query_code` / `parse_clock` / `parse_duration` | 纯解析函数与车次号 / 时刻对齐口径 |
| `TicketBoard` / `OnlineTicket` / `TicketAvailability` / `TrainPrices` / `TrainTimetable` / `OnlineStop` / `TrainMatch` / `TrainStatus` / `SeatClass` / `FareSlot` / `StationCodes` | DTO |

用法示例见 `crates/lltnet/src/lib.rs` 的 crate 文档（`cargo doc -p lltnet --open`）。

## 约定

- 余票一次查询两个请求（`leftTicket/init` 取路径与匿名 Cookie + 正式查询），路径轮换时按
  响应 `c_url` 再跟一次，不缓存登录态。
- 价格统一用「角」（`parse_tenths` / `format_tenths`），与本地票价表同口径；错峰 / 执行价
  不是公布票价。
- 车次号对齐统一用 `base_code` / `code_matches` / `query_code`（方案后缀与 `/` 方向写法）。
- 时刻与历时口径在本 crate：`OnlineTicket::*_minutes` / `duration_minutes` / `arrive_day`、
  `OnlineStop::*_minutes`、`parse_clock` / `parse_duration`。
- 暂未包含：中转换乘、登录态 / 候补 / 下单、在线车站表拉取。
