# lltnet — 在线票价 / 余票查询

独立于 GUI 与数据管线的在线查询层，供 `llt-gui` 与 `llt`（CLI）共用。

## 已实现

- `leftTicketPrice/queryAllPublicPrice`：按车站电报码 + 日期查询各车次、
  各席别的价格。公开票价接口通常只返回价格，余票字段以实际响应为准
  （余票走另一支接口）。
- 响应解析为 `PriceBoard` / `OnlineTrain`，价格单位「角」按 App 的口径
  （偶数整元、奇数补 `.5`）格式化。
- 席别代码 / 价格字段名 / 站站四列映射（`SeatClass`）。
- 站名 → 电报码的内存表，以及 12306 `station_name.js` 解析。
- TTL 内存缓存。

## 暂未实现

- 详细票价 `leftTicket/queryTicketPrice`。
- 余票查询 `leftTicket/query`（带 Cookie 会话）。
- 车站表在线拉取、持久化缓存、请求去重。
- GUI / CLI 接线（下一步）。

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
```

## 设计约定

- 不依赖 GUI；不写 `llt-timetable.sqlite`。
- 纯解析函数（`parse_public_prices` / `parse_tenths`）不联网，便于单测。
- 网络失败、超时、非 200 由 `Error` 区分；调用方决定是否回落本地票价表。
- 新增接口时把 DTO 与解析放本 crate，界面只消费结果。
