# lltnet — 在线票价 / 余票 / 列车状态查询

独立于 GUI 与数据管线的在线查询层，供 `llt-gui` 与 `llt`（CLI）共用。

## 已实现

- `leftTicketPrice/queryAllPublicPrice`：按车站电报码 + 日期查询各车次、
  各席别的价格。公开票价接口通常只返回价格，余票字段以实际响应为准
  （实时余票走另一支接口）。
- `leftTicket/query*`：按车站电报码 + 日期查询各车次、各席别的实时余票。
  查询路径（`queryG` / `queryZ` / …）每次从 `leftTicket/init` 页面现取，
  并带上 init 响应里的 Cookie；`data.map` 顺带补全上 / 下车站名。
- `yp_info_new` 的参考价解析（单位「角」，与本地票价表口径一致）。
- `index12306/queryTrainStatus`：按日期 + 发到站 + 车次查列车状态，区分
  「列车正常开行」「列车运输组织调整，本日不开行」「未查到该车次」。
- 响应解析为 `PriceBoard` / `OnlineTrain` 与 `TicketBoard` / `OnlineTicket`。
- 席别代码 / 价格字段名 / 站站四列映射（`SeatClass`）。
- 站名 → 电报码的内存表，以及 12306 `station_name.js` 解析。
- TTL 内存缓存。

## 暂未实现

- 详细票价 `leftTicket/queryTicketPrice`。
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
let board = client
    .prices("北京南", "上海虹桥", Date::new(2026, 12, 3).unwrap())
    .unwrap();

for train in &board.trains {
    println!(
        "{} 二等座 {:?} 一等座 {:?}",
        train.code,
        train.price_yuan(SeatClass::Ze),
        train.price_yuan(SeatClass::Zy),
    );
}

let tickets = client
    .left_tickets("北京南", "上海虹桥", Date::new(2026, 12, 3).unwrap())
    .unwrap();
for train in &tickets.trains {
    println!(
        "{} {}→{} 二等座 {:?}",
        train.code,
        train.start_time,
        train.arrive_time,
        train.availability(SeatClass::Ze),
    );
}
```

## 设计约定

- 不依赖 GUI；不写 `llt-timetable.sqlite`。
- 纯解析函数（`parse_public_prices` / `parse_left_tickets` / `parse_yp_info_new`）
  不联网，便于单测。
- 网络失败、超时、非 200 由 `Error` 区分；调用方决定是否回落本地票价表。
- 余票是实时数据，不写库也不覆盖本地票价表；一次查询固定两次请求
  （init 拿路径 / Cookie + 正式查询），不在 `Client` 里缓存登录态。
- 新增接口时把 DTO 与解析放本 crate，界面只消费结果。
