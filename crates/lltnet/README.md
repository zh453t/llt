# lltnet — 在线余票 / 细分票价 / 时刻表 / 列车状态

独立于 GUI 与数据管线的在线查询层，供 `llt-gui` 与 `llt`（CLI）共用。
只碰 `12306.cn` 官方接口，全部匿名只读，不需要登录态。

## 接口与入口

| 接口 | 用途 | 入口 |
|---|---|---|
| `otn/leftTicket/init` | 取余票查询路径（`CLeftTicketUrl`）与匿名 Cookie | `Client::tickets` / `tickets_by_telecode` |
| `otn/leftTicket/query*` | 各车次、各席别的实时余票 + 参考价 | 同上 |
| `otn/leftTicket/queryTicketPrice` | 单车次分段细分票价（带折扣） | `Client::train_prices` / `train_prices_by` |
| `otn/queryTrainInfo/query` | 在线时刻表（经停站、跨天、历时） | `Client::timetable` / `timetable_by_train_no` |
| `search/v1/train/search` | 车次号 → 内部 `train_no` | `Client::search_train` |
| `index12306/queryTrainStatus` | 「列车正常开行」/「本日不开行」/「未查到该车次」 | `Client::train_status` / `train_status_by_telecode` |

每组接口一对入口：按站名 / 车次号的那个自己查车站电报码，带 `*_by_*` 后缀的那个把
解析交给调用方。响应解析成 `TicketBoard` / `OnlineTicket`（余票）、`TrainPrices`
（细分票价）、`TrainTimetable` / `OnlineStop`（时刻表）、`TrainStatus`（列车状态）。

## 暂未实现

- 中转换乘 `lcquery/queryG`（路径在 `leftTicket/init` 的 `lc_search_url` 里）。
- 登录态、候补 / 下单流程。
- 车站表在线拉取、持久化缓存、请求去重。

## 用法

```rust
use jiff::civil::Date;
use lltnet::{Client, Config, SeatClass, StationCodes};

let mut stations = StationCodes::default();
stations.insert("北京南", "VNP");
stations.insert("上海虹桥", "AOH");

let client = Client::new(Config::default(), stations);
let date = Date::new(2026, 12, 3).unwrap();

let board = client.tickets("北京南", "上海虹桥", date).unwrap();
for train in &board.trains {
    println!(
        "{} {}→{} 二等座 {:?} {:?}",
        train.code,
        train.start_time,
        train.arrive_time,
        train.availability(SeatClass::Ze),
        train.price_yuan(SeatClass::Ze),
    );
}

// `yp_info_new` 没给价的车次，再取一次细分票价（只补缺、不覆盖）。
if let Some(train) = board.find("G1") {
    let mut train = train.clone();
    let prices = client.train_prices(&train, date).unwrap();
    train.merge_prices(&prices);
    println!("二等座 {:?}", train.price_yuan(SeatClass::Ze));
}
```

## 设计约定

- 不依赖 GUI；不写 `llt-timetable.sqlite`；不缓存查询结果（要不要缓存由调用方定）。
- 纯解析函数（`parse_left_tickets` / `parse_yp_info_new` / `parse_train_prices` /
  `parse_train_timetable` / `parse_train_search` / `parse_train_status`）不联网，便于单测。
- 网络失败、超时、非 200、接口说明、拒绝页由 `Error` 区分；`Error::deterministic`
  标出「同样的条件重发也没用」的那几种（配置错、站名没电报码、12306 拒绝查询）。
- 价格统一用「角」传递（`parse_tenths` / `format_tenths`）：余票接口的 `yp_info_new`
  与细分票价接口口径一致，直接跟本地票价表对得上。
- 车次号对齐（本地 `G532B` / `G1015C` / `Z132/Z133` ↔ 12306 `G532` / `G1015` / `Z133`）在
  `train::base_code` / `train::code_matches`，给接口单个车次号时用 `train::query_code`，
  不要在调用方各写一份。
- 时刻与历时口径也在本 crate：`train::parse_clock` / `train::parse_duration`，
  `OnlineTicket::depart_minutes` / `duration_minutes` / `arrive_day`，
  `OnlineStop::arrive_minutes` / `depart_minutes`（累计分钟 = `(day - 1) * 1440 + 钟点`，
  与本地数据同口径）。界面只负责搬运，不要自己拆 `HH:MM` 或猜跨天。
- 余票一次查询两个请求（init 拿路径 / Cookie + 正式查询），路径轮换时按响应的 `c_url`
  再跟一次，不在 `Client` 里缓存登录态。
- 新增接口时把 DTO 与解析放本 crate，界面只消费结果。
