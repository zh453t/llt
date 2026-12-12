//! `llt query`：查询已生成的 `llt-timetable.sqlite`。
//!
//! 语义与 GUI 一致（都走 `lltdb`）：日期默认今天，只显示当日开行的车次；
//! 车站/站到站按停站「第几天」倒推始发日期；`--all` 忽略日期。

use std::path::Path;

use anyhow::{Result, anyhow, bail};
use jiff::civil::Date;
use serde_json::{Value, json};

use lltdb::date::{
    date_window, date_ymd, duration_cn, origin_ymd, parse_date, today, weekday_cn, ymd,
};
use lltdb::extras::{DiningCar, Duty, SameCityGroup, ViaPoint};
use lltdb::fare::{Fare, FareQuery, FareSource, PricePair, yuan};
use lltdb::{Db, OdResult, StationStop, Stop, TrainSummary};

use crate::cli::{
    OdArgs, PairArgs, PriceArgs, QueryArgs, QueryCommand, QueryOpts, StationArgs, StopsArgs,
    TrainArgs,
};
use crate::style::{self, ACCENT, LABEL, MARK, TITLE, WARN};
use crate::table::{Align, Cell, Fields, Table};
use lltdata::format::train_no;

/// 站到站查询取候选的上限：先取够，再按日期过滤并自行截断。
const OD_FETCH_LIMIT: usize = 100_000;

/// `query train` 最多为多少趟车展开附件信息（前缀匹配时可能上百趟）。
const MAX_DETAIL_TRAINS: usize = 20;

/// 表格里表示「是」的实心点（经由表的停站 / 调向）。
const BULLET: &str = "●";

/// 一行标题：`主标题 · 说明 · 说明`，主标题加粗高亮，其余用灰色。
fn banner(main: &str, notes: &[String]) -> String {
    let mut out = style::err(main, TITLE);
    for note in notes.iter().filter(|note| !note.is_empty()) {
        out.push_str(&style::err(" · ", LABEL));
        out.push_str(&style::err(note, LABEL));
    }
    out
}

/// 灰色的说明行（单独一行时用，不加标题）。
fn note(text: impl AsRef<str>) -> String {
    style::err(text, LABEL)
}

/// 行内强调：参数 / 车次这类要一眼看到的词。
fn accent(text: impl AsRef<str>) -> String {
    style::err(text, ACCENT)
}

pub fn run(args: &QueryArgs) -> Result<()> {
    match &args.command {
        QueryCommand::Train(args) => train(args),
        QueryCommand::Stops(args) => stops(args),
        QueryCommand::Station(args) => station(args),
        QueryCommand::Od(args) => od(args),
        QueryCommand::Price(args) => price(args),
        QueryCommand::Pair(args) => pair(args),
    }
}

/// 一次查询的公共上下文。
struct Ctx {
    db: Db,
    date: Date,
    ymd: i64,
    filter_by_date: bool,
    limit: Option<usize>,
    json: bool,
    /// 开行周期表：`rule_index -> (period, mask)`，与界面同一份判定。
    rules: std::collections::HashMap<i64, (i64, i64)>,
}

impl Ctx {
    fn new(opts: &QueryOpts) -> Result<Self> {
        let date = match &opts.date {
            Some(text) => parse_date(text).map_err(anyhow::Error::msg)?,
            None => today(),
        };
        let db = open_db(opts.base.db.as_deref(), opts.base.strict, opts.base.quiet)?;
        let rules = db.all_rules();
        Ok(Self {
            db,
            rules,
            date,
            ymd: ymd(date),
            filter_by_date: !opts.all,
            limit: (opts.limit > 0).then_some(opts.limit),
            json: opts.base.json,
        })
    }

    /// 某一天这趟车开不开行：区间内还要过开行周期那一关（与界面一致）。
    fn running(&self, date: i64, from: i64, to: i64, rule_index: Option<i64>) -> bool {
        let (period, mask) = rule_index
            .and_then(|index| self.rules.get(&index).copied())
            .unwrap_or((1, 0));
        lltdb::date::run_state(from, to, date, period, mask) == lltdb::date::RunState::Running
    }

    fn date_label(&self) -> String {
        format!("{} {}", date_ymd(self.ymd), weekday_cn(self.date))
    }

    /// 表头/提示里的范围说明。
    fn scope(&self) -> String {
        if self.filter_by_date {
            format!("{} 开行", self.date_label())
        } else {
            "全部开行区间".to_owned()
        }
    }

    fn json_date(&self) -> Value {
        if self.filter_by_date {
            json!(date_ymd(self.ymd))
        } else {
            Value::Null
        }
    }
}

// ---------------------------------------------------------------- 车次

fn train(args: &TrainArgs) -> Result<()> {
    let ctx = Ctx::new(&args.opts)?;
    let code = args.code.trim();
    let mut rows = select_trains(&ctx.db, code, args.prefix)?;
    if ctx.filter_by_date {
        rows.retain(|train| ctx.running(ctx.ymd, train.date_from, train.date_to, train.rule_index));
    }
    let total = rows.len();
    let shown = truncate(&mut rows, ctx.limit);

    if ctx.json {
        let items: Vec<Value> = rows
            .iter()
            .map(|train| {
                let mut value = train_json(train);
                attach_details(&mut value, &ctx, train);
                value
            })
            .collect();
        return print_json(&json!({
            "query": "train",
            "code": code,
            "date": ctx.json_date(),
            "total": total,
            "shown": shown,
            "truncated": shown < total,
            "items": items,
        }));
    }

    if total == 0 {
        // 车次存在但当天没排上，多半是开行周期（隔日开行等）的停开日，说清楚点。
        let reason = if ctx.filter_by_date && !select_trains(&ctx.db, code, args.prefix)?.is_empty()
        {
            format!("{} 停开（按开行计划这天不开行）", ctx.date_label())
        } else {
            ctx.scope()
        };
        eprintln!(
            "{}",
            style::err(format!("车次「{code}」：{reason}，没有匹配结果"), WARN)
        );
        return Ok(());
    }

    // 不再打印车次标题行：一趟车时表格 / 交路 / 经由已经把信息说完了。
    let mut table = Table::new(&["车次", "车型", "起 → 终", "里程(km)", "天数", "开行区间"]);
    for train in &rows {
        table.push(vec![
            train.code.clone(),
            train.kind.clone(),
            format!("{} → {}", train.first, train.last),
            train.total_km.to_string(),
            train.days.to_string(),
            date_window(train.date_from, train.date_to),
        ]);
    }
    table.print();
    print_truncated(total, shown);

    // 只有一趟车时展开完整交路 / 经由；多趟时每趟只给一行摘要。
    for train in rows.iter().take(MAX_DETAIL_TRAINS) {
        print_details(&ctx, train, shown == 1);
    }
    if shown > MAX_DETAIL_TRAINS {
        flush_stdout();
        eprintln!(
            "{}{}{}",
            note(format!("只展开了前 {MAX_DETAIL_TRAINS} 趟，用 ")),
            accent("--limit"),
            note(" 收窄结果")
        );
    }
    Ok(())
}

// ---------------------------------------------------------------- 停站

fn stops(args: &StopsArgs) -> Result<()> {
    let db = open_db(args.base.db.as_deref(), args.base.strict, args.base.quiet)?;
    let index = resolve_train_index(&db, args.code.as_deref(), args.index)?;
    let detail = db.train_detail(index).map_err(anyhow::Error::msg)?;
    let summary = &detail.summary;

    if args.base.json {
        let items: Vec<Value> = detail.stops.iter().map(stop_json).collect();
        return print_json(&json!({
            "query": "stops",
            "train": summary.code,
            "train_index": summary.index,
            "type": summary.kind,
            "first_station": summary.first,
            "last_station": summary.last,
            "total_km": summary.total_km,
            "days": summary.days,
            "date_from": summary.date_from,
            "date_to": summary.date_to,
            "count": detail.stops.len(),
            "stops": items,
            "duties": duties_json(&db, summary)?,
            "via": via_json(&db, summary.index)?,
            "dining_cars": dining_json(&db, summary.index)?,
            "fare": full_route_fare(&db, summary, &detail.stops).map(|fare| fare_json(&fare)),
        }));
    }

    eprintln!(
        "{}",
        banner(
            &summary.code,
            &[
                format!("{} → {}", summary.first, summary.last),
                format!("{} 站", detail.stops.len()),
                format!("{} km", summary.total_km),
                date_window(summary.date_from, summary.date_to),
            ]
        )
    );
    // 有车次变化 / 站台数据时才加列，避免没有意义的空列。
    let show_display = detail
        .stops
        .iter()
        .any(|stop| stop.display_train != summary.code);
    let show_platform = detail.stops.iter().any(|stop| !stop.platform.is_empty());
    let show_turn = detail.stops.iter().any(|stop| stop.is_turn);
    let mut table = Table::new(&stop_header(show_display, show_platform, show_turn));
    for (position, stop) in detail.stops.iter().enumerate() {
        let mut row = vec![(position + 1).to_string()];
        if show_display {
            row.push(stop.display_train.clone());
        }
        row.extend([
            stop.station.clone(),
            stop.arrive.clone(),
            stop.depart.clone(),
            stop.dwell_min.to_string(),
            stop.km.to_string(),
            stop.day.to_string(),
        ]);
        if show_platform {
            row.push(stop.platform.clone());
        }
        if show_turn {
            row.push(if stop.is_turn { "调向" } else { "" }.to_owned());
        }
        table.push(row);
    }
    table.print();
    if let Some(fare) = full_route_fare(&db, summary, &detail.stops) {
        flush_stdout();
        let mut fields = Fields::new(0);
        fields.push("全程票价", fare_line(&fare));
        fields.print();
    }
    print_details_for(&db, summary, None, true, Some(&detail.stops));
    Ok(())
}

// ---------------------------------------------------------------- 票价

fn price(args: &PriceArgs) -> Result<()> {
    let db = open_db(args.base.db.as_deref(), args.base.strict, args.base.quiet)?;
    let index = resolve_train_index(&db, args.code.as_deref(), args.index)?;
    let detail = db.train_detail(index).map_err(anyhow::Error::msg)?;
    let summary = &detail.summary;
    if detail.stops.len() < 2 {
        bail!("{} 没有完整停站，算不出票价", summary.code);
    }

    let (from, to) = match (&args.from, &args.to) {
        (Some(from), Some(to)) => (
            find_stop(&detail.stops, from, &summary.code)?,
            find_stop(&detail.stops, to, &summary.code)?,
        ),
        (None, None) => (
            detail.stops.first().expect("至少两站"),
            detail.stops.last().expect("至少两站"),
        ),
        _ => bail!("出发站与到达站要一起给（只给一个算不出区间）"),
    };
    let km = (to.km - from.km).abs();
    let label = if args.from.is_some() {
        format!("{} → {}", from.station, to.station)
    } else {
        format!("{} → {}（全程）", from.station, to.station)
    };

    if args.online {
        let date = match args.date.as_deref() {
            Some(text) => parse_date(text).map_err(|err| anyhow!("{err}"))?,
            None => today(),
        };
        return online_price(&db, summary, from, to, km, &label, date, args.base.json);
    }

    let fare = db
        .fare(FareQuery {
            train_index: index,
            from_station: from.station_index,
            to_station: to.station_index,
        })
        .map_err(anyhow::Error::msg)?;

    if args.base.json {
        let fare_json = match &fare {
            Some(fare) => fare_json(fare),
            None => Value::Null,
        };
        return print_json(&json!({
            "query": "price",
            "train": summary.code,
            "train_index": summary.index,
            "type": summary.kind,
            "type_id": summary.type_id,
            "from": from.station,
            "to": to.station,
            "km": km,
            "fare": fare_json,
        }));
    }

    let Some(fare) = fare else {
        eprintln!(
            "{}",
            style::err(
                format!(
                    "{}：算不出票价（车型信息缺失或站点不在这趟车的停站里）",
                    summary.code
                ),
                WARN
            )
        );
        return Ok(());
    };

    let mut notes = vec![summary.kind.clone(), label, format!("{km} km")];
    if let Some(type_id) = summary.type_id {
        notes.push(format!(
            "车型 0x{type_id:02X}（高半字节 {} / 低半字节 {}）",
            type_id >> 4,
            type_id & 0x0F
        ));
    }
    eprintln!("{}", banner(&summary.code, &notes));
    print_fare(&fare);
    Ok(())
}

/// 在线票价：查 12306 余票接口里的实时价，按席别逐项列出。
#[allow(clippy::too_many_arguments)]
fn online_price(
    db: &Db,
    summary: &TrainSummary,
    from: &Stop,
    to: &Stop,
    km: i64,
    label: &str,
    date: Date,
    json: bool,
) -> Result<()> {
    let codes = db.station_tele_codes().map_err(anyhow::Error::msg)?;
    let stations = lltnet::StationCodes::from_iter(codes);
    let mut config = lltnet::Config::default();
    // 本地调试 / 镜像：允许用环境变量指向另一个根地址。
    if let Ok(base) = std::env::var("LLT_ONLINE_BASE") {
        config.base_url = base;
    }
    let client = lltnet::Client::new(config, stations);
    let board = client
        .tickets(&from.station, &to.station, date)
        .map_err(|err| anyhow!("在线票价查询失败：{err}"))?;
    let Some(mut train) = board.find_matching(&summary.code).cloned() else {
        bail!(
            "在线接口没有找到 {}（{} → {}）",
            summary.code,
            from.station,
            to.station
        );
    };
    // `yp_info_new` 没给价（部分管内 / 折扣车次）时，再取一次单车次细分票价。
    let mut detail = false;
    if train.prices.is_empty() {
        match client.train_prices(&train, date) {
            Ok(prices) => detail = train.merge_prices(&prices) > 0,
            Err(error) => eprintln!("（细分票价查询失败，忽略：{error}）"),
        }
    }
    let train = &train;
    let seats: Vec<lltnet::SeatClass> = lltnet::SeatClass::ALL
        .iter()
        .copied()
        .filter(|seat| train.price_tenths(*seat).is_some())
        .collect();
    if seats.is_empty() {
        bail!("在线接口没有返回 {} 的票价", summary.code);
    }

    if json {
        let prices: Vec<Value> = seats
            .iter()
            .map(|seat| {
                json!({
                    "seat": seat.label(),
                    "code": seat.code(),
                    "price": train.price_yuan(*seat),
                    "count": train.count(*seat),
                })
            })
            .collect();
        return print_json(&json!({
            "query": "price",
            "source": "online",
            "train": summary.code,
            "train_index": summary.index,
            "type": summary.kind,
            "type_id": summary.type_id,
            "from": from.station,
            "to": to.station,
            "km": km,
            "date": date.to_string(),
            "online": {
                "train_no": train.train_no,
                "code": train.code,
                "start_time": train.start_time,
                "arrive_time": train.arrive_time,
                "lishi": train.lishi,
                "price_source": if detail { "detail" } else { "ticket" },
                "prices": prices,
            },
        }));
    }

    let notes = vec![
        summary.kind.clone(),
        label.to_owned(),
        format!("{km} km"),
        format!("在线 {date}"),
    ];
    eprintln!("{}", banner(&summary.code, &notes));
    let mut fields = Fields::new(0);
    fields.push(
        "来源",
        format!(
            "12306 实时票价（{}）",
            if detail {
                "细分票价接口"
            } else {
                "余票接口"
            }
        ),
    );
    fields.push("车次", format!("{} · {}", train.code, train.train_no));
    fields.push(
        "时刻",
        format!("{} → {}", train.start_time, train.arrive_time),
    );
    for seat in seats {
        let price = train.price_yuan(seat).unwrap_or_else(|| "－".to_owned());
        let text = match train.count(seat) {
            Some(count) => format!("{price}（余票 {count}）"),
            None => price,
        };
        fields.push(seat.label(), text);
    }
    fields.print();
    Ok(())
}

/// 某站对在各票价表里的原始记录（对应 `tools/decode_price.py --pair`）。
fn pair(args: &PairArgs) -> Result<()> {
    let db = open_db(args.base.db.as_deref(), args.base.strict, args.base.quiet)?;
    let name_a = resolve_station(&db, &args.station_a)?;
    let name_b = resolve_station(&db, &args.station_b)?;
    let (Some(a), Some(b)) = (
        db.station_index(&name_a).map_err(anyhow::Error::msg)?,
        db.station_index(&name_b).map_err(anyhow::Error::msg)?,
    ) else {
        bail!("「{name_a}」或「{name_b}」不在车站表里");
    };
    let pair = db.price_pair(a, b).map_err(anyhow::Error::msg)?;

    if args.base.json {
        return print_json(&json!({
            "query": "pair",
            "station_a": name_a,
            "station_b": name_b,
            "station_a_index": a,
            "station_b_index": b,
            "prices": pair_json(&pair),
        }));
    }

    eprintln!(
        "{}",
        banner(&format!("{name_a}（{a}） ↔ {name_b}（{b}）"), &[])
    );
    if pair.pairs.is_empty() && pair.pk.is_empty() {
        eprintln!("{}", note("没有特殊计价记录，按普通票价表计算"));
        return Ok(());
    }
    for entry in &pair.pairs {
        eprintln!(
            "{}  {}  {} / {}",
            note(format!("{:<4}", entry.file)),
            note("默认两价"),
            yuan(entry.price_a),
            yuan(entry.price_b)
        );
        for &(type_id, v2, v1) in &entry.overrides {
            eprintln!(
                "{}  {}  {} / {}",
                " ".repeat(6),
                note(format!("车型 {type_id}")),
                yuan(v2),
                yuan(v1)
            );
        }
    }
    for group in &pair.pk {
        for item in &group.items {
            let values: Vec<String> = item.values.iter().map(|value| yuan(*value)).collect();
            eprintln!(
                "{}  {}  {}  →  {}",
                note(format!("{:<4}", group.file)),
                note(format!("车型 {:<2}", item.type_id)),
                note(format!("flag=0x{:02X}", item.flag)),
                values.join(" / ")
            );
        }
    }
    Ok(())
}

/// 找停站里的某一站（站名要与数据一致）。
fn find_stop<'a>(stops: &'a [Stop], name: &str, train: &str) -> Result<&'a Stop> {
    stops
        .iter()
        .find(|stop| stop.station == name)
        .ok_or_else(|| anyhow!("{train} 不含「{name}」"))
}

/// 全程票价（首站 → 末站）；车型信息缺失或站不在停站里时为 `None`。
fn full_route_fare(db: &Db, summary: &TrainSummary, stops: &[Stop]) -> Option<Fare> {
    let (first, last) = (stops.first()?, stops.last()?);
    db.fare(FareQuery {
        train_index: summary.index,
        from_station: first.station_index,
        to_station: last.station_index,
    })
    .ok()
    .flatten()
}

/// 一行摘要：`硬座 177.5 · 软座 281.5 · 硬卧上/中/下 …`。
fn fare_line(fare: &Fare) -> String {
    let (hard_order, soft_order) = match fare.source {
        FareSource::Pk { .. } => ("下/中/上", "下/上"),
        FareSource::Normal { .. } => ("上/中/下", "上/下"),
    };
    let mut parts = Vec::new();
    if let Some(value) = fare.hard {
        parts.push(format!("硬座 {}", yuan(value)));
    }
    if let Some(value) = fare.soft {
        parts.push(format!("软座 {}", yuan(value)));
    }
    if !fare.hard_sleepers.is_empty() {
        let values: Vec<String> = fare
            .hard_sleepers
            .iter()
            .map(|value| yuan(*value))
            .collect();
        parts.push(format!("硬卧{hard_order} {}", values.join(" / ")));
    }
    if !fare.soft_sleepers.is_empty() {
        let values: Vec<String> = fare
            .soft_sleepers
            .iter()
            .map(|value| yuan(*value))
            .collect();
        parts.push(format!("软卧{soft_order} {}", values.join(" / ")));
    }
    parts.join(" · ")
}

fn print_fare(fare: &Fare) {
    let mut fields = Fields::new(0);
    match &fare.source {
        FareSource::Normal {
            row,
            km_from,
            km_to,
        } => {
            fields.push(
                "来源",
                format!("普通票价表第 {row} 行（{km_from}–{km_to} km）"),
            );
        }
        FareSource::Pk { file } => {
            fields.push("来源", format!("{file}.dat（特殊站对覆盖）"));
        }
    }
    let (hard_order, soft_order) = match fare.source {
        FareSource::Pk { .. } => ("下/中/上", "下/上"),
        FareSource::Normal { .. } => ("上/中/下", "上/下"),
    };
    let hard = fare.hard.map_or_else(|| "－".to_owned(), yuan);
    let soft = fare.soft.map_or_else(|| "－".to_owned(), yuan);
    fields.push("硬座", hard);
    fields.push("软座", soft);
    if !fare.hard_sleepers.is_empty() {
        let values: Vec<String> = fare
            .hard_sleepers
            .iter()
            .map(|value| yuan(*value))
            .collect();
        fields.push(&format!("硬卧{hard_order}"), values.join(" / "));
    }
    if !fare.soft_sleepers.is_empty() {
        let values: Vec<String> = fare
            .soft_sleepers
            .iter()
            .map(|value| yuan(*value))
            .collect();
        fields.push(&format!("软卧{soft_order}"), values.join(" / "));
    }
    for entry in &fare.pairs {
        fields.push(
            &format!("{}.dat", entry.file),
            format!(
                "命中：默认 {} / {}",
                yuan(entry.price_a),
                yuan(entry.price_b)
            ),
        );
    }
    fields.print();
}

fn fare_json(fare: &Fare) -> Value {
    let sleepers =
        |values: &[i64]| -> Vec<Value> { values.iter().map(|value| json!(yuan(*value))).collect() };
    let source = match &fare.source {
        FareSource::Normal {
            row,
            km_from,
            km_to,
        } => json!({
            "source": "normal",
            "row": row,
            "km_from": km_from,
            "km_to": km_to,
        }),
        FareSource::Pk { file } => json!({"source": "pk", "file": file}),
    };
    let pairs: Vec<Value> = fare
        .pairs
        .iter()
        .map(|entry| {
            json!({
                "file": entry.file,
                "price_a": yuan(entry.price_a),
                "price_b": yuan(entry.price_b),
            })
        })
        .collect();
    let mut value = source;
    if let Some(object) = value.as_object_mut() {
        object.insert("hard".to_owned(), json!(fare.hard.map(yuan)));
        object.insert("soft".to_owned(), json!(fare.soft.map(yuan)));
        object.insert(
            "hard_sleepers".to_owned(),
            json!(sleepers(&fare.hard_sleepers)),
        );
        object.insert(
            "soft_sleepers".to_owned(),
            json!(sleepers(&fare.soft_sleepers)),
        );
        object.insert("pairs".to_owned(), json!(pairs));
    }
    value
}

fn pair_json(pair: &PricePair) -> Value {
    let prices: Vec<Value> = pair
        .pairs
        .iter()
        .map(|entry| {
            let overrides: Vec<Value> = entry
                .overrides
                .iter()
                .map(|&(type_id, v2, v1)| {
                    json!({"type_id": type_id, "price_a": yuan(v2), "price_b": yuan(v1)})
                })
                .collect();
            json!({
                "file": entry.file,
                "price_a": yuan(entry.price_a),
                "price_b": yuan(entry.price_b),
                "overrides": overrides,
            })
        })
        .collect();
    let pk: Vec<Value> = pair
        .pk
        .iter()
        .map(|group| {
            let items: Vec<Value> = group
                .items
                .iter()
                .map(|item| {
                    json!({
                        "type_id": item.type_id,
                        "flag": item.flag,
                        "values": item.values.iter().map(|value| yuan(*value)).collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({"file": group.file, "items": items})
        })
        .collect();
    json!({"pairs": prices, "pk": pk})
}

// ---------------------------------------------------------------- 车站

/// 停站表的列：有车次变化 / 站台 / 调向数据时才加列，避免多余空列。
/// 单位写进表头，单元格只留数字，里程 / 停留 / 天数才对齐得起来。
fn stop_header(display: bool, platform: bool, turn: bool) -> Vec<&'static str> {
    let mut header = vec!["序"];
    if display {
        header.push("车次");
    }
    header.extend(["车站", "到达", "发车", "停留(分)", "里程(km)", "第几天"]);
    if platform {
        header.push("站台");
    }
    if turn {
        header.push("调向");
    }
    header
}

fn station(args: &StationArgs) -> Result<()> {
    let ctx = Ctx::new(&args.opts)?;
    let name = resolve_station(&ctx.db, &args.name)?;
    let mut rows = ctx.db.station_board(&name).map_err(anyhow::Error::msg)?;
    if ctx.filter_by_date {
        rows.retain(|stop| {
            ctx.running(
                origin_ymd(ctx.date, stop.day),
                stop.date_from,
                stop.date_to,
                stop.rule_index,
            )
        });
    }
    let total = rows.len();
    let shown = truncate(&mut rows, ctx.limit);

    let same_city = same_city_json(&ctx.db, &name);

    if ctx.json {
        let items: Vec<Value> = rows.iter().map(station_json).collect();
        let mut value = json!({
            "query": "station",
            "station": name,
            "date": ctx.json_date(),
            "total": total,
            "shown": shown,
            "truncated": shown < total,
            "items": items,
        });
        if let (Some(object), Some(city)) = (value.as_object_mut(), same_city) {
            object.insert("same_city".to_owned(), city);
        }
        return print_json(&value);
    }

    if total == 0 {
        eprintln!(
            "{}",
            style::err(
                format!("车站「{name}」：{}，没有经停列车", ctx.scope()),
                WARN
            )
        );
        return Ok(());
    }

    eprintln!(
        "{}",
        banner(
            &format!("车站「{name}」"),
            &[ctx.scope(), format!("{total} 趟")]
        )
    );
    let mut table = Table::new(&[
        "车次",
        "车型",
        "到达",
        "发车",
        "停留(分)",
        "第几天",
        "起 → 终",
        "里程(km)",
    ]);
    for stop in &rows {
        table.push(vec![
            stop.display_train.clone(),
            stop.kind.clone(),
            stop.arrive.clone(),
            stop.depart.clone(),
            stop.dwell_min.to_string(),
            stop.day.to_string(),
            format!("{} → {}", stop.first, stop.last),
            stop.km.to_string(),
        ]);
    }
    table.print();
    print_truncated(total, shown);
    print_same_city(&ctx.db, &name);
    Ok(())
}

// ---------------------------------------------------------------- 站到站

fn od(args: &OdArgs) -> Result<()> {
    let ctx = Ctx::new(&args.opts)?;
    let from = resolve_station(&ctx.db, &args.from)?;
    let to = resolve_station(&ctx.db, &args.to)?;
    let (mut rows, candidate_overflow) = ctx
        .db
        .od_search(&from, &to, OD_FETCH_LIMIT)
        .map_err(anyhow::Error::msg)?;
    if candidate_overflow {
        eprintln!("注意：{from} → {to} 的候选超过 {OD_FETCH_LIMIT} 条，结果可能不完整");
    }
    if ctx.filter_by_date {
        rows.retain(|hit| {
            ctx.running(
                origin_ymd(ctx.date, hit.depart_day()),
                hit.date_from,
                hit.date_to,
                hit.rule_index,
            )
        });
    }
    let total = rows.len();
    let shown = truncate(&mut rows, ctx.limit);

    if ctx.json {
        let items: Vec<Value> = rows.iter().map(od_json).collect();
        return print_json(&json!({
            "query": "od",
            "from": from,
            "to": to,
            "date": ctx.json_date(),
            "total": total,
            "shown": shown,
            "truncated": shown < total,
            "items": items,
        }));
    }

    if total == 0 {
        eprintln!(
            "{}",
            style::err(
                format!("{from} → {to}：{}，没有直达车次", ctx.scope()),
                WARN
            )
        );
        return Ok(());
    }

    eprintln!(
        "{}",
        banner(
            &format!("{from} → {to}"),
            &[ctx.scope(), format!("{total} 趟直达")]
        )
    );
    let mut table = Table::new(&[
        "车次",
        "车型",
        "出发",
        "到达",
        "历时",
        "里程(km)",
        "起 → 终",
    ]);
    for hit in &rows {
        table.push(vec![
            hit.display_train.clone(),
            hit.kind.clone(),
            hit.depart.clone(),
            time_with_day(&hit.arrive, hit.arrive_day_diff()),
            duration_cn(hit.duration_min()),
            hit.km().to_string(),
            format!("{} → {}", hit.first, hit.last),
        ]);
    }
    table.print();
    print_truncated(total, shown);
    Ok(())
}

// ---------------------------------------------------------------- 同城车站

/// 同城组：「模糊站名」勾选后按站搜索给出的候选。
///
/// 数据里有互为镜像的组（天津的 `192(滨海)` 与 `2310(天津)`），
/// 所以要把所有相关组的成员并起来。
fn same_city_names(db: &Db, station: &str) -> Vec<String> {
    let Some(index) = db.station_index(station).ok().flatten() else {
        return Vec::new();
    };
    let groups = db.same_city(index).unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    for group in &groups {
        for member in &group.members {
            if member.station_index.is_some() && !names.contains(&member.station) {
                names.push(member.station.clone());
            }
        }
    }
    // 自身排最前
    if let Some(position) = names.iter().position(|name| name == station) {
        let own = names.remove(position);
        names.insert(0, own);
    }
    names
}

fn same_city_json(db: &Db, station: &str) -> Option<Value> {
    let index = db.station_index(station).ok().flatten()?;
    let groups = db.same_city(index).ok()?;
    if groups.is_empty() {
        return None;
    }
    let groups: Vec<Value> = groups.iter().map(group_json).collect();
    let names = same_city_names(db, station);
    Some(json!({
        "station_index": index,
        "stations": names,
        "groups": groups,
    }))
}

fn group_json(group: &SameCityGroup) -> Value {
    let members: Vec<Value> = group
        .members
        .iter()
        .map(|member| {
            json!({
                "station_index": member.station_index,
                "station": member.station,
                "is_group_head": member.is_group_head,
            })
        })
        .collect();
    json!({
        "group_id": group.group_id,
        "group_name": group.group_name,
        "is_city_node": group.is_city_node,
        "members": members,
    })
}

/// 打印同城车站与电报码（没有则静默跳过）。
fn print_same_city(db: &Db, station: &str) {
    let names = same_city_names(db, station);
    let tele = db.tele_code(station).ok().flatten();
    if names.len() <= 1 && tele.is_none() {
        return;
    }
    flush_stdout();
    let mut fields = Fields::new(0);
    if names.len() > 1 {
        fields.push(&format!("同城车站({})", names.len()), names.join("、"));
    }
    if let Some(code) = tele {
        fields.push("电报码", code);
    }
    fields.print();
}

// ---------------------------------------------------------------- 交路 / 经由

/// 一趟车的附加信息。
struct Details {
    duties: Vec<Duty>,
    via: Vec<ViaPoint>,
    dining: Vec<DiningCar>,
}

impl Details {
    fn is_empty(&self) -> bool {
        self.duties.is_empty() && self.via.is_empty() && self.dining.is_empty()
    }
}

/// 读取交路 / 经由 / 餐车；`date` 有值时优先只保留当日有效的记录。
fn details_for(db: &Db, train: &TrainSummary, date: Option<i64>) -> Details {
    let mut duties = db.duties_for(train.index).unwrap_or_default();
    let mut dining = db.dining_cars(train.index).unwrap_or_default();
    let via = db.via_points(train.index).unwrap_or_default();

    if let Some(date) = date {
        let valid: Vec<Duty> = duties
            .iter()
            .filter(|duty| duty.runs_on(date))
            .cloned()
            .collect();
        if !valid.is_empty() {
            duties = valid;
        }
        let valid: Vec<DiningCar> = dining
            .iter()
            .filter(|car| car.runs_on(date))
            .cloned()
            .collect();
        if !valid.is_empty() {
            dining = valid;
        }
    }
    Details {
        duties,
        via,
        dining,
    }
}

/// 交路串渲染：`G1806/7 → [G1] → G1956/7`，方括号表示当前车次，本车次黄色高亮。
fn chain_line(duty: &Duty) -> String {
    let arrow = style::err(" → ", LABEL);
    duty.segments
        .iter()
        .map(|segment| {
            if segment.current {
                style::err(format!("[{}]", segment.label), MARK)
            } else {
                segment.label.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(&arrow)
}

/// 交路串 + 生效区间：`N6 → [N5]（2026-11-25 起）`。
fn duty_summary(duty: &Duty) -> String {
    format!(
        "{}（{}）",
        chain_line(duty),
        style::err(date_window(duty.start_date, duty.end_date), LABEL)
    )
}

/// 交路板块的首行：`交路 N6 → [N5]（2026-11-25 起）`。
fn duty_line(duty: &Duty) -> String {
    format!("{} {}", style::err("交路", TITLE), duty_summary(duty))
}

/// 板块之间空一行（stdout 先刷掉，保证空行落在表格之后）。
fn section_gap() {
    flush_stdout();
    eprintln!();
}

fn print_details(ctx: &Ctx, train: &TrainSummary, full: bool) {
    let date = ctx.filter_by_date.then_some(ctx.ymd);
    print_details_for(&ctx.db, train, date, full, None);
}

/// 打印交路与经由（数据缺失时静默跳过）。
///
/// `full = false` 时只输出两行摘要，用于一次匹配到多趟车的场景。
/// `stops` 是已经查好的停站表（调用方手头有就传进来，省一次查询）。
fn print_details_for(
    db: &Db,
    train: &TrainSummary,
    date: Option<i64>,
    full: bool,
    stops: Option<&[Stop]>,
) {
    let details = details_for(db, train, date);
    if details.is_empty() {
        return;
    }
    // 表格已经写到 stdout，先把缓冲刷掉，保证提示和表格的顺序正确。
    flush_stdout();

    if !full {
        section_gap();
        if let Some(duty) = details.duties.first() {
            eprintln!(
                "  {}  {}  {}",
                accent(&train.code),
                note("交路"),
                duty_summary(duty)
            );
        }
        if let Some(last) = details.via.last() {
            let others = details.via.iter().filter(|point| !point.is_station).count();
            let extra = if others > 0 {
                format!("，其中 {others} 个不是车站")
            } else {
                String::new()
            };
            eprintln!(
                "  {}  {}  {} 点 · {} km{}（{}）",
                accent(&train.code),
                note("经由"),
                details.via.len(),
                last.km,
                note(extra),
                accent(format!("llt query stops {}", train.code))
            );
        }
        return;
    }

    if !details.duties.is_empty() {
        section_gap();
    }
    for (position, duty) in details.duties.iter().enumerate() {
        eprintln!("{}", duty_line(duty));
        let mut fields = Fields::new(2);
        if !duty.formation.is_empty() {
            fields.push("编组", duty.formation.clone());
        }
        if position == 0 && !details.dining.is_empty() {
            let cars: Vec<String> = details
                .dining
                .iter()
                .map(|car| {
                    if details.dining.len() > 1 {
                        format!(
                            "{}（{}）",
                            car.coach,
                            date_window(car.start_date, car.end_date)
                        )
                    } else {
                        car.coach.clone()
                    }
                })
                .collect();
            fields.push("餐车", cars.join("、"));
        }
        fields.print();
    }

    if !details.via.is_empty() {
        section_gap();
        eprintln!("{}", style::err("经由", TITLE));
        // 经由是线路上的全部点，停站表只有办客站；只有需要时才多查一次停站。
        let owned;
        let stops = match stops {
            Some(stops) => stops,
            None => {
                owned = db
                    .train_detail(train.index)
                    .map(|detail| detail.stops)
                    .unwrap_or_default();
                &owned
            }
        };
        print_via(&details.via, stops);
    }
}

/// 经由表：标出这一点是否停站、是否调向站以及站台。
///
/// 「停站」是从停站表反推的（经由点里既有办客站也有直接通过的站与线路所）；
/// 线路所这类搜不到的站名用灰色区分。
/// 没有调向站 / 没有站台数据时不加那两列，避免整列空白。
fn print_via(via: &[ViaPoint], stops: &[Stop]) {
    let matched = match_stops(via, stops);
    let (show_turn, show_platform) = via_columns(&matched);

    let mut headers = vec!["序", "车站", "停站"];
    if show_turn {
        headers.push("调向");
    }
    if show_platform {
        headers.push("站台");
    }
    headers.extend(["线路", "里程(km)"]);

    let mut table = Table::new(&headers);
    table.set_align(2, Align::Center);
    if show_turn {
        table.set_align(3, Align::Center);
    }

    for (point, stop) in via.iter().zip(&matched) {
        let mut row = vec![
            Cell::new(point.seq.to_string()),
            // 线路所 / 信号所不是车站，搜不到，灰掉一句好认。
            if point.is_station {
                Cell::new(point.station.clone())
            } else {
                Cell::tinted(point.station.clone(), LABEL)
            },
            Cell::new(if stop.is_some() { BULLET } else { "" }),
        ];
        if show_turn {
            row.push(if stop.is_some_and(|stop| stop.is_turn) {
                // 调向是这趟车最值得注意的一点，点也上色。
                Cell::tinted(BULLET, MARK)
            } else {
                Cell::new("")
            });
        }
        if show_platform {
            row.push(Cell::new(
                stop.map(|stop| stop.platform.clone()).unwrap_or_default(),
            ));
        }
        row.push(Cell::new(point.line.clone()));
        row.push(Cell::new(point.km.to_string()));
        table.push_row(row);
    }
    table.print();
}

/// 经由点 → 该车次在这一点是否真的停站。
///
/// 两侧都是按顺序排好的，所以顺序扫描就行（环线车次可能重复经过同名站）。
fn match_stops<'a>(via: &[ViaPoint], stops: &'a [Stop]) -> Vec<Option<&'a Stop>> {
    let mut matched = Vec::with_capacity(via.len());
    let mut cursor = 0;
    for point in via {
        match stops[cursor..]
            .iter()
            .position(|stop| same_station(point, stop))
        {
            Some(offset) => {
                let index = cursor + offset;
                matched.push(Some(&stops[index]));
                cursor = index + 1;
            }
            None => matched.push(None),
        }
    }
    matched
}

fn same_station(point: &ViaPoint, stop: &Stop) -> bool {
    match point.station_index {
        Some(index) => index == stop.station_index,
        None => point.station == stop.station,
    }
}

/// 经由表要不要加「调向」「站台」列：没有这类数据就不占宽度。
fn via_columns(matched: &[Option<&Stop>]) -> (bool, bool) {
    let turn = matched.iter().flatten().any(|stop| stop.is_turn);
    let platform = matched
        .iter()
        .flatten()
        .any(|stop| !stop.platform.is_empty());
    (turn, platform)
}

fn duties_json(db: &Db, train: &TrainSummary) -> Result<Value> {
    let duties = db.duties_for(train.index)?;
    Ok(Value::Array(duties.iter().map(duty_json).collect()))
}

fn duty_json(duty: &Duty) -> Value {
    let segments: Vec<Value> = duty
        .segments
        .iter()
        .map(|segment| {
            json!({
                "seq": segment.seq,
                "label": segment.label,
                "code": segment.code,
                "current": segment.current,
            })
        })
        .collect();
    json!({
        "duty_id": duty.id,
        "start_date": duty.start_date,
        "end_date": duty.end_date,
        "company": duty.company,
        "formation": duty.formation,
        "chain": duty.chain,
        "segments": segments,
    })
}

fn via_json(db: &Db, train_index: i64) -> Result<Value> {
    let points: Vec<Value> = db
        .via_points(train_index)?
        .into_iter()
        .map(|point| {
            json!({
                "seq": point.seq,
                "station": point.station,
                "line": point.line,
                "km": point.km,
                "is_station": point.is_station,
                "station_index": point.station_index,
            })
        })
        .collect();
    Ok(Value::Array(points))
}

fn dining_json(db: &Db, train_index: i64) -> Result<Value> {
    let cars: Vec<Value> = db
        .dining_cars(train_index)?
        .into_iter()
        .map(|car| {
            json!({
                "start_date": car.start_date,
                "end_date": car.end_date,
                "coach": car.coach,
            })
        })
        .collect();
    Ok(Value::Array(cars))
}

/// 把交路 / 经由 / 餐车挂到 `query train --json` 的条目上。
fn attach_details(value: &mut Value, ctx: &Ctx, train: &TrainSummary) {
    let date = ctx.filter_by_date.then_some(ctx.ymd);
    let details = details_for(&ctx.db, train, date);
    let duties: Vec<Value> = details.duties.iter().map(duty_json).collect();
    let Some(object) = value.as_object_mut() else {
        return;
    };
    object.insert("duties".to_owned(), Value::Array(duties));
    object.insert(
        "via".to_owned(),
        via_json(&ctx.db, train.index).unwrap_or(Value::Array(Vec::new())),
    );
    object.insert(
        "dining_cars".to_owned(),
        dining_json(&ctx.db, train.index).unwrap_or(Value::Array(Vec::new())),
    );
}

// ---------------------------------------------------------------- 共用

fn open_db(explicit: Option<&Path>, strict: bool, quiet: bool) -> Result<Db> {
    let located = lltdb::path::find(explicit, strict).map_err(|err| anyhow::anyhow!("{err}"))?;
    if !quiet {
        // 隐式搜索有可能换库，所以把命中的路径和来源打出来。
        eprintln!(
            "{}  {}（{}）",
            note("数据库"),
            located.path.display(),
            note(located.source.describe())
        );
    }
    Db::open(&located.path).map_err(anyhow::Error::msg)
}

fn resolve_station(db: &Db, input: &str) -> Result<String> {
    let name = input.trim();
    if name.is_empty() {
        bail!("站名不能为空");
    }
    if let Some(found) = db.find_station(name).map_err(anyhow::Error::msg)? {
        return Ok(found);
    }

    // `s.i` 里没有「成都」这类站（站改中），但 `sn.dat` 有城市名节点。
    if let Ok(groups) = db.city_groups(name)
        && let Some(group) = groups.first()
    {
        let stations: Vec<&str> = group
            .members
            .iter()
            .filter(|member| member.station_index.is_some())
            .map(|member| member.station.as_str())
            .collect();
        if !stations.is_empty() {
            bail!(
                "「{name}」是城市名，不是车站；可用：{}",
                stations.join("、")
            );
        }
    }

    let suggestions = db
        .station_suggestions(name, 8)
        .map_err(anyhow::Error::msg)?;
    if suggestions.is_empty() {
        bail!("未找到车站「{name}」");
    }
    bail!("未找到车站「{name}」，相近的有：{}", suggestions.join("、"))
}

/// `query train` 的匹配规则：优先精确车次，其次精确车次号，最后才是前缀。
///
/// 这样 `llt query train G1` 只查 G1（而不是 G1/G10/G100…），
/// `llt query train 54` 只查车次号为 54 的几趟；要看前缀请加 `--prefix`。
fn select_trains(db: &Db, code: &str, prefix: bool) -> Result<Vec<TrainSummary>> {
    let matches = db.search_trains(code, None).map_err(anyhow::Error::msg)?;
    if prefix || code.is_empty() {
        return Ok(matches);
    }

    let exact: Vec<TrainSummary> = matches
        .iter()
        .filter(|train| train.code.eq_ignore_ascii_case(code))
        .cloned()
        .collect();
    if !exact.is_empty() {
        return Ok(exact);
    }

    let by_number: Vec<TrainSummary> = matches
        .iter()
        .filter(|train| train_no(&train.code) == code)
        .cloned()
        .collect();
    if !by_number.is_empty() {
        return Ok(by_number);
    }
    Ok(matches)
}

/// 把车次（或车次号）解析成唯一的 `train_index`。
fn resolve_train_index(db: &Db, code: Option<&str>, index: Option<i64>) -> Result<i64> {
    if let Some(index) = index {
        return Ok(index);
    }
    let Some(code) = code.map(str::trim).filter(|code| !code.is_empty()) else {
        bail!("需要车次，或用 --index <N> 指定");
    };

    // 与 `query train` 相同的匹配规则：精确车次 > 精确车次号 > 前缀。
    let matches = select_trains(db, code, false)?;
    if matches.is_empty() {
        bail!("未找到车次「{code}」，试试去掉前缀的车次号（如 54）");
    }
    if matches.len() == 1 {
        return Ok(matches[0].index);
    }

    let mut candidates = String::new();
    for train in matches.iter().take(10) {
        candidates.push_str(&format!(
            "\n  {} {:<8} {} → {}  {}",
            accent(format!("[{}]", train.index)),
            train.code,
            train.first,
            train.last,
            note(date_window(train.date_from, train.date_to)),
        ));
    }
    if matches.len() > 10 {
        candidates.push_str("\n  …");
    }
    bail!(
        "车次「{code}」匹配到 {} 趟，请写完整车次或用 --index 指定：{candidates}",
        matches.len()
    )
}

fn truncate<T>(rows: &mut Vec<T>, limit: Option<usize>) -> usize {
    if let Some(limit) = limit {
        rows.truncate(limit);
    }
    rows.len()
}

fn print_truncated(total: usize, shown: usize) {
    // stdout 是块缓冲、stderr 不是；重定向到同一文件时先 flush 以免提示插进表格。
    flush_stdout();
    if shown < total {
        eprintln!(
            "{}{}{}",
            note(format!("共 {total} 条，只显示前 {shown} 条（")),
            accent("--limit 0"),
            note(" 显示全部）")
        );
    }
}

fn flush_stdout() {
    let _ = std::io::Write::flush(&mut std::io::stdout());
}

fn print_json(value: &Value) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

/// 到达时刻带上「比出发晚几天」：`00:08+1天`。
///
/// 站站页的查询日是离站日，出发不必标天（都一样）；到达跨零点才补一个后缀。
fn time_with_day(time: &str, days_after: i64) -> String {
    if days_after > 0 {
        format!("{time}+{days_after}天")
    } else {
        time.to_owned()
    }
}

// ---------------------------------------------------------------- JSON

fn train_json(train: &TrainSummary) -> Value {
    json!({
        "train_index": train.index,
        "train": train.code,
        "type": train.kind,
        "first_station": train.first,
        "last_station": train.last,
        "total_km": train.total_km,
        "days": train.days,
        "date_from": train.date_from,
        "date_to": train.date_to,
    })
}

fn stop_json(stop: &Stop) -> Value {
    json!({
        "seq": stop.seq,
        "station": stop.station,
        "display_train": stop.display_train,
        "platform": stop.platform,
        "is_turn": stop.is_turn,
        "arrive": stop.arrive,
        "depart": stop.depart,
        "dwell_min": stop.dwell_min,
        "km": stop.km,
        "day": stop.day,
        "arrive_min": stop.arrive_min,
        "depart_min": stop.depart_min,
    })
}

fn station_json(stop: &StationStop) -> Value {
    json!({
        "station": stop.station,
        "train_index": stop.train_index,
        "train": stop.code,
        "display_train": stop.display_train,
        "type": stop.kind,
        "first_station": stop.first,
        "last_station": stop.last,
        "arrive": stop.arrive,
        "depart": stop.depart,
        "dwell_min": stop.dwell_min,
        "day": stop.day,
        "km": stop.km,
        "date_from": stop.date_from,
        "date_to": stop.date_to,
    })
}

fn od_json(hit: &OdResult) -> Value {
    json!({
        "train_index": hit.train_index,
        "train": hit.code,
        "display_train": hit.display_train,
        "type": hit.kind,
        "first_station": hit.first,
        "last_station": hit.last,
        "from_station": hit.from_station,
        "to_station": hit.to_station,
        "depart": hit.depart,
        "depart_min": hit.depart_min,
        "depart_day": hit.depart_day(),
        "arrive": hit.arrive,
        "arrive_min": hit.arrive_min,
        "arrive_day": hit.arrive_day(),
        "arrive_day_diff": hit.arrive_day_diff(),
        "duration_min": hit.duration_min(),
        "from_km": hit.from_km,
        "to_km": hit.to_km,
        "km": hit.km(),
        "date_from": hit.date_from,
        "date_to": hit.date_to,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn fixture_db() -> Option<Db> {
        // 默认用仓库里的库；LLT_TEST_DB 可指向任意 `llt build` 产物。
        if let Some(db) = std::env::var_os("LLT_TEST_DB") {
            let path = PathBuf::from(db);
            return path.is_file().then(|| Db::open(&path).unwrap());
        }
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../out/timetable/llt-timetable.sqlite");
        path.exists().then(|| Db::open(&path).unwrap())
    }

    #[test]
    fn online_codes_match_direction_variants() {
        // 口径在 `lltnet::train`（那边有自己的完整用例），这里只确认 CLI 走的是同一套。
        assert!(lltnet::train::code_matches("Z132/Z133", "Z133"));
        assert!(lltnet::train::code_matches("G1", "g1"));
        assert!(!lltnet::train::code_matches("G1", "G2"));
    }

    #[test]
    fn resolves_exact_train_code() {
        let Some(db) = fixture_db() else {
            return;
        };
        let expected = db
            .search_trains("G1", None)
            .unwrap()
            .into_iter()
            .find(|train| train.code == "G1")
            .unwrap()
            .index;
        assert_eq!(
            resolve_train_index(&db, Some("G1"), None).unwrap(),
            expected
        );
        assert_eq!(resolve_train_index(&db, None, Some(42)).unwrap(), 42);
    }

    #[test]
    fn ambiguous_train_numbers_ask_for_index() {
        let Some(db) = fixture_db() else {
            return;
        };
        // 数据更新会改车次（K54 这类可能不再重号），所以从候选里挑一个
        // 当前确实匹配到多趟的数字，避免测试跟着数据版本碎。
        let number = ["54", "9785", "382", "125", "126", "101"]
            .into_iter()
            .find(|number| select_trains(&db, number, false).is_ok_and(|trains| trains.len() > 1));
        let Some(number) = number else {
            return;
        };
        let err = resolve_train_index(&db, Some(number), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--index"), "{err}");
        let first = select_trains(&db, number, false).unwrap();
        assert!(err.contains(&first[0].code), "{err}");
    }

    #[test]
    fn unknown_train_reports_hint() {
        let Some(db) = fixture_db() else {
            return;
        };
        let err = resolve_train_index(&db, Some("Q9999"), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("未找到车次"), "{err}");
    }

    #[test]
    fn station_resolution_uses_exact_match_then_suggestions() {
        let Some(db) = fixture_db() else {
            return;
        };
        assert_eq!(resolve_station(&db, "北京").unwrap(), "北京");
        // 模糊输入会给出相近站名
        let err = resolve_station(&db, "京南").unwrap_err().to_string();
        assert!(err.contains("相近") && err.contains("北京南"), "{err}");
        assert!(resolve_station(&db, "不存在的车站").is_err());
    }

    #[test]
    fn details_include_duty_and_via() {
        let Some(db) = fixture_db() else {
            return;
        };
        let Some(train) = db
            .search_trains("G1", None)
            .unwrap()
            .into_iter()
            .find(|train| train.code == "G1")
        else {
            return;
        };
        let details = details_for(&db, &train, None);
        if details.is_empty() {
            return; // 这趟车没有附加数据
        }
        // 交路里应能定位到本车次，并渲染成 [G1]。
        let duty = details.duties.first().expect("G1 的交路");
        let chain = chain_line(duty);
        assert!(chain.contains("[G1]"), "{chain}");
        // 经由首尾与里程应与停站表一致。
        assert!(!details.via.is_empty());
        assert_eq!(details.via[0].station, train.first);
        assert_eq!(details.via.last().unwrap().station, train.last);
        assert_eq!(details.via.last().unwrap().km, train.total_km);
    }

    #[test]
    fn same_city_candidates_are_merged() {
        let Some(db) = fixture_db() else {
            return;
        };
        let names = same_city_names(&db, "北京");
        if names.is_empty() {
            return; // 没有同城组
        }
        assert_eq!(names.len(), 11, "{names:?}");
        assert_eq!(names[0], "北京", "自身应排最前");

        // 天津 有镜像组，并集 12 站。
        let tianjin = same_city_names(&db, "天津");
        assert_eq!(tianjin.len(), 12, "{tianjin:?}");
        assert_eq!(tianjin[0], "天津");
    }

    #[test]
    fn city_name_suggests_its_stations() {
        let Some(db) = fixture_db() else {
            return;
        };
        if db.city_groups("成都").unwrap().is_empty() {
            return;
        }
        let err = resolve_station(&db, "成都").unwrap_err().to_string();
        assert!(err.contains("城市名"), "{err}");
        assert!(err.contains("成都东") && err.contains("犀浦"), "{err}");
    }

    #[test]
    fn via_points_are_matched_to_stops() {
        let Some(db) = fixture_db() else {
            return;
        };
        let Some(train) = db
            .search_trains("G1", None)
            .unwrap()
            .into_iter()
            .find(|train| train.code == "G1")
        else {
            return;
        };
        let detail = db.train_detail(train.index).unwrap();
        let via = db.via_points(train.index).unwrap();
        if via.is_empty() {
            return; // 这趟车没有经由数据
        }
        let matched = match_stops(&via, &detail.stops);
        assert_eq!(matched.len(), via.len(), "每个经由点都要有一对一结果");
        // 顺序扫描应把停站全部命中，且顺序与停站表一致。
        let marked: Vec<&str> = matched
            .iter()
            .flatten()
            .map(|stop| stop.station.as_str())
            .collect();
        let expected: Vec<&str> = detail
            .stops
            .iter()
            .map(|stop| stop.station.as_str())
            .collect();
        assert_eq!(marked, expected);
        // 经由里绝大多数是「通过」的点，所以标「停站」的只占一小部分。
        assert!(via.len() > detail.stops.len());
    }

    #[test]
    fn via_columns_drop_turn_and_platform_when_absent() {
        let stop = |is_turn: bool, platform: &str| Stop {
            seq: 1,
            station: "甘旗卡".to_owned(),
            station_index: 1,
            display_train: "4367".to_owned(),
            platform: platform.to_owned(),
            is_turn,
            arrive: "07:33".to_owned(),
            depart: "08:06".to_owned(),
            dwell_min: 33,
            km: 76,
            day: 1,
            arrive_min: 453,
            depart_min: 486,
        };
        let plain = [Some(&stop(false, "")), None];
        assert_eq!(via_columns(&plain), (false, false));
        let turn = [Some(&stop(true, "5")), None];
        assert_eq!(via_columns(&turn), (true, true));
    }

    #[test]
    fn explicit_db_path_must_exist() {
        let err = lltdb::path::find(Some(Path::new("no-such-file.sqlite")), false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("找不到"), "{err}");
        assert!(
            err.contains("no-such-file.sqlite"),
            "错误里应列出尝试过的路径：{err}"
        );
    }
}
