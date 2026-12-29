//! `app` 各子模块测试共用的夹具：造一行结果 / 停站 / 在线票。

use super::*;

/// 一条本地站站结果：字段填成「北京南 → 上海虹桥 G1」。
pub(super) fn online_test_hit() -> OdResult {
    OdResult {
        train_index: 1,
        code: "G1".to_owned(),
        display_train: "G1".to_owned(),
        kind: String::new(),
        first: String::new(),
        last: String::new(),
        depart: "06:30".to_owned(),
        depart_min: 390,
        from_km: 0,
        arrive: "11:24".to_owned(),
        arrive_min: 684,
        to_km: 1318,
        from_station: "北京南".to_owned(),
        from_station_index: 1,
        to_station: "上海虹桥".to_owned(),
        to_station_index: 2,
        date_from: 0,
        date_to: 0,
        rule_index: None,
        seat_mask: 0xFFFF,
        state: lltdb::date::RunState::Running,
    }
}

/// 造一行站站结果：分钟值按本地库的口径（自始发日午夜起的累计分钟）。
pub(super) fn od_row(
    code: &str,
    depart: &str,
    depart_min: i64,
    arrive: &str,
    arrive_min: i64,
) -> OdResult {
    OdResult {
        code: code.to_owned(),
        display_train: code.to_owned(),
        depart: depart.to_owned(),
        depart_min,
        arrive: arrive.to_owned(),
        arrive_min,
        ..online_test_hit()
    }
}

pub(super) fn codes<'a>(rows: &'a [&'a OdResult]) -> Vec<&'a str> {
    rows.iter().map(|hit| hit.code.as_str()).collect()
}

pub(super) fn station_stop(code: &str, arrive_min: i64, depart_min: i64) -> StationStop {
    StationStop {
        station: "南京".to_owned(),
        train_index: 1,
        code: code.to_owned(),
        display_train: code.to_owned(),
        kind: String::new(),
        first: String::new(),
        last: String::new(),
        arrive: String::new(),
        depart: String::new(),
        dwell_min: 0,
        arrive_min,
        depart_min,
        km: 0,
        date_from: 0,
        date_to: 0,
        rule_index: None,
        state: lltdb::date::RunState::Running,
    }
}

/// 造一条停站，只把测试关心的字段填上真值。
pub(super) fn stop(seq: i64, station: &str, display_train: &str, is_turn: bool) -> Stop {
    Stop {
        seq,
        station: station.to_owned(),
        station_index: seq,
        display_train: display_train.to_owned(),
        platform: String::new(),
        is_turn,
        arrive: "08:00".to_owned(),
        depart: "08:05".to_owned(),
        dwell_min: 5,
        km: 10 * seq,
        day: 1,
        arrive_min: 480,
        depart_min: 485,
    }
}

/// 造一条在线行：`prices` / `counts` 按席别给（不传价为 `None`）。
pub(super) fn offer_row(
    code: &str,
    prices: &[(SeatClass, i64)],
    counts: &[(SeatClass, &str)],
) -> OnlineRow {
    let mut ticket = OnlineTicket {
        code: code.to_owned(),
        ..Default::default()
    };
    for (seat, price) in prices {
        ticket.prices.insert(*seat, *price);
    }
    for (seat, count) in counts {
        ticket.counts.insert(*seat, (*count).to_owned());
    }
    let fare = OnlineFare::from_ticket(&ticket);
    OnlineRow { fare, ticket }
}

/// 一条最简单的在线票行（有站名与时刻，具体票价/余票按需再补）。
pub(super) fn online_ticket(code: &str, from: &str, to: &str) -> OnlineRow {
    OnlineRow {
        fare: OnlineFare::default(),
        ticket: OnlineTicket {
            code: code.to_owned(),
            from_station_name: from.to_owned(),
            to_station_name: to.to_owned(),
            start_time: "08:00".to_owned(),
            arrive_time: "08:40".to_owned(),
            button_text: "预订".to_owned(),
            ..Default::default()
        },
    }
}

pub(super) fn summary(date_from: i64, date_to: i64) -> TrainSummary {
    TrainSummary {
        index: 1,
        code: "X1".to_owned(),
        kind: String::new(),
        first: String::new(),
        last: String::new(),
        total_km: 0,
        days: 1,
        date_from,
        date_to,
        rule_index: None,
        type_id: None,
    }
}
