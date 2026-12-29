//! 结果排序与筛选的纯逻辑：排序键、排序选项、在线补录行与筛选匹配。

use super::*;

/// 结果表的行参数：车次 / 车站 / 站站三张表的行状态是同一套，只有列与每格内容不同。
/// 站站 / 车站的排序键（chips 与底栏共用）。
///
/// 「票价」只在在线查询打开时出现；基础四个键固定在前，在线键追加在末尾，
/// 这样两套选项共用同一份数组，不会出现两处各改一半。
pub(super) const OD_SORT_OPTIONS_ALL: [(SortKey, &str); 5] = [
    (SortKey::Depart, "出发"),
    (SortKey::Arrive, "到达"),
    (SortKey::Duration, "历时"),
    (SortKey::Km, "里程"),
    (SortKey::Fare, "票价"),
];
pub(super) const STATION_SORT_OPTIONS: [(SortKey, &str); 3] = [
    (SortKey::Depart, "发车"),
    (SortKey::Arrive, "到达"),
    (SortKey::Km, "里程"),
];

/// 站站表「票价」chip 的说明：这里排的是 12306 实时价（一板查询覆盖全部行）。
pub(super) const OD_FARE_SORT_TIP: &str =
    "按 12306 实时价排；缺价的行（没查到、站点缺电报码）固定排在最后";

/// 站站排序 chips：在线查询关着时不提供「票价」。
pub(super) fn od_sort_options(online: bool) -> &'static [(SortKey, &'static str)] {
    if online {
        &OD_SORT_OPTIONS_ALL
    } else {
        &OD_SORT_OPTIONS_ALL[..4]
    }
}

/// 结果表可用的排序键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortKey {
    Depart,
    Arrive,
    Duration,
    Km,
    /// 站站在线实时票价；只有在线查询打开时可选。
    Fare,
}

/// 排序键 + 升/降序。
#[derive(Clone, Copy)]
pub(crate) struct SortState {
    pub(crate) key: SortKey,
    pub(crate) desc: bool,
}

impl Default for SortState {
    fn default() -> Self {
        Self {
            key: SortKey::Depart,
            desc: false,
        }
    }
}

/// 站站结果排序：开行 / 不开行两组各自排，组间顺序不变。
///
/// 票价排序只看在线实时价；缺价的行排在最后（升序 / 降序都一样），这样切换方向时
/// 不会让「没有价」的车次在表头跳来跳去。
pub(super) fn sort_od(
    rows: &mut [&OdResult],
    sort: SortState,
    mut fare_of: impl FnMut(&OdResult) -> Option<i64>,
) {
    rows.sort_by_cached_key(|hit| {
        let fare = (sort.key == SortKey::Fare).then(|| fare_of(hit)).flatten();
        od_sort_key(hit, sort, fare)
    });
}

/// 站站两个分组一起排：开行 / 不开行各自排，组间顺序不变。
pub(super) fn sort_od_groups(
    running: &mut [&OdResult],
    not_running: &mut [&OdResult],
    sort: SortState,
    online: &OnlineQueries,
    date: Date,
) {
    sort_od(running, sort, |hit| online_lowest_fare(online, date, hit));
    sort_od(not_running, sort, |hit| {
        online_lowest_fare(online, date, hit)
    });
}

/// 单行的排序键：`(没有在线价, 方向修正后的值)`。
///
/// 第一个分量让缺价行稳稳排在最后；第二个分量在 `desc` 时取负。
pub(super) fn od_sort_key(hit: &OdResult, sort: SortState, fare: Option<i64>) -> (bool, i64) {
    let (missing, value) = match sort.key {
        SortKey::Fare => match fare {
            Some(price) => (false, price),
            None => (true, 0),
        },
        // 站站页按「离站日」对齐（`OdResult::minutes_on_departure_date`）：
        // 累计分钟是始发日锚点，直接比会把跨天车排到当晚 23:00 后面。
        SortKey::Depart => (false, hit.minutes_on_departure_date().0),
        SortKey::Arrive => (false, hit.minutes_on_departure_date().1),
        // 历时、里程与始发日无关，直接用累计值相减。
        SortKey::Duration => (false, hit.duration_min()),
        SortKey::Km => (false, hit.km()),
    };
    (missing, if sort.desc { -value } else { value })
}

/// 站站结果行是否符合「出发 / 到达」车站筛选（两侧未选时都通过）。
pub(super) fn od_station_filter_matches(
    hit: &OdResult,
    from: Option<&str>,
    to: Option<&str>,
) -> bool {
    from.is_none_or(|name| hit.from_station == name) && to.is_none_or(|name| hit.to_station == name)
}

/// 结果行的车次号：优先「出发站的车次」，为空时退回全程车次。
pub(crate) fn od_display_code(hit: &OdResult) -> &str {
    if hit.display_train.is_empty() {
        &hit.code
    } else {
        &hit.display_train
    }
}

/// 本地车次是否就是 12306 返回的这个车次号（兼容 `Z132/Z133` 这种方向写法与 `B` 后缀）。
///
/// 本地数据会给部分车次加 `B` 后缀（`G532B`、`C5225/C5228B`），12306 用
/// 基础号（`G532` / `C5228`）；口径在 `lltnet::code_matches`，这里只是逐个候选试一遍。
pub(super) fn od_matches_code(hit: &OdResult, online_code: &str) -> bool {
    lltnet::code_matches(&hit.display_train, online_code)
        || lltnet::code_matches(&hit.code, online_code)
}

/// 在线行是否落在查询的同城组内。
///
/// 余票板按城市返回，行里的 `from_station_name` / `to_station_name` 才是这趟车
/// 实际的上 / 下车站；不能拿查询时输入的站对去套。
pub(super) fn online_row_in_groups(
    ticket: &OnlineTicket,
    from_group: &[String],
    to_group: &[String],
) -> bool {
    let from = ticket.from_station_name.trim();
    let to = ticket.to_station_name.trim();
    !from.is_empty()
        && !to.is_empty()
        && from_group.iter().any(|name| name == from)
        && to_group.iter().any(|name| name == to)
}

/// 把 12306 的一趟车补成站站结果行。
///
/// 上下车站取余票行的 `from_station_name` / `to_station_name`（这趟车实际的
/// 上下车站），不能用查询时输入的站对：12306 按城市返回，同一板里既有
/// 北京南→上海虹桥，也有北京→上海、北京丰台→上海松江。
/// 在线结果只有查询区间的发到站 / 时刻 / 历时，没有全程里程、站序和本地
/// `train_index`；这些字段用 0 / `-1` 占位，点击时用行自己的车次号开在线详情
/// （见 [`od_pick`]）。
pub(super) fn online_od_result(ticket: &OnlineTicket, date: Date) -> Option<OdResult> {
    let code = ticket.code.trim();
    let from = ticket.from_station_name.trim();
    let to = ticket.to_station_name.trim();
    if code.is_empty() || from.is_empty() || to.is_empty() {
        return None;
    }
    let depart = ticket.start_time.trim().to_owned();
    let arrive = ticket.arrive_time.trim().to_owned();
    // 分钟与跨天口径都在 `lltnet`（`OnlineTicket`）里，这里只做字段搬运。
    let depart_min = ticket.depart_minutes().unwrap_or(0);
    let arrive_min = depart_min + ticket.duration_minutes().unwrap_or(0);
    // 在线结果已经是按查询日期筛过的；跨天车也按查询日算开行，不能拿
    // `start_train_date`（可能是前一天）去和查询日比。
    let travel_date = ymd(date);
    let first = if ticket.start_station_name.is_empty() {
        from.to_owned()
    } else {
        ticket.start_station_name.clone()
    };
    let last = if ticket.end_station_name.is_empty() {
        to.to_owned()
    } else {
        ticket.end_station_name.clone()
    };
    Some(OdResult {
        train_index: ONLINE_TRAIN_INDEX,
        code: code.to_owned(),
        display_train: code.to_owned(),
        kind: "在线".to_owned(),
        first,
        last,
        depart,
        depart_min,
        from_km: 0,
        arrive,
        arrive_min,
        to_km: 0,
        from_station: from.to_owned(),
        from_station_index: -1,
        to_station: to.to_owned(),
        to_station_index: -1,
        date_from: travel_date,
        date_to: travel_date,
        rule_index: None,
        seat_mask: 0xFFFF,
        // 12306 的板子已经按查询日期筛过：板上有的就是开行。
        state: lltdb::date::RunState::Running,
    })
}

/// 站站结果表点中（或键盘选中）一行之后该开哪一趟。
pub(super) enum OdPick {
    /// 本地车次：拿 `train_index` 开本地详情。
    Local(i64),
    /// 在线补录行：本地库没这趟车，只能拿车次号去开在线详情。
    Online(String),
}

/// 结果表回执（车次下标）+ 光标行 → 用户点的是哪一趟。
///
/// 在线补录行的下标全是 `ONLINE_TRAIN_INDEX`（`-1`），光看下标分不出是哪趟车，
/// 只能回到光标所在行取车次号：`result_table` 点行和方向键都会把光标落到那一行。
pub(super) fn od_pick(
    clicked: Option<i64>,
    cursor_row: Option<usize>,
    rows: &[&OdResult],
) -> Option<OdPick> {
    let clicked = clicked?;
    if clicked != ONLINE_TRAIN_INDEX {
        return Some(OdPick::Local(clicked));
    }
    let hit = rows.get(cursor_row?)?;
    // 光标没落在补录行上（理论上不会）就当没点，别去问一趟不相干的车。
    (hit.train_index == ONLINE_TRAIN_INDEX).then(|| OdPick::Online(od_display_code(hit).to_owned()))
}

/// 车站结果排序：到达 / 发车 / 里程。
///
/// 车站页的查询日期是**到站日期**（开行判定按 `origin_ymd(date, stop.day)`），
/// 所以到达取钟点、发车再加跨零点的天数：23:57 到、00:08 发的停站，发车其实
/// 已经是第二天，不能与当天早上 06:00 的发车并列按钟点比。
pub(super) fn sort_station(rows: &mut [&StationStop], sort: SortState) {
    rows.sort_by_key(|stop| {
        // 车站页按「到站日」对齐（`StationStop::minutes_on_arrival_date`），
        // 锚点算术在 lltdb，这里只挑用哪一头。
        let (arrive, depart) = stop.minutes_on_arrival_date();
        let value = match sort.key {
            SortKey::Arrive => arrive,
            SortKey::Depart | SortKey::Duration | SortKey::Fare => depart,
            SortKey::Km => stop.km,
        };
        if sort.desc { -value } else { value }
    });
}

/// 现在是一天里的第几分钟（本地时区）。
///
/// 路线视图的「出发晚于」默认值用它：只有「今天」才按时钟卡，别的日期整天都算。
pub(crate) fn now_minute() -> i64 {
    clock::minute_of_day()
}

/// 排序 chips：点当前键切换升降序，点别的键切过去（升序）。
pub(crate) fn sort_chips(
    ui: &mut Ui,
    state: &mut SortState,
    options: &[(SortKey, &str)],
    tips: &[(SortKey, &str)],
) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = theme::chip_height();
        ui.spacing_mut().button_padding = theme::chip_padding();
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.horizontal_wrapped(|ui| {
            ui.label(meta("排序").weak());
            for (key, label) in options {
                let active = state.key == *key;
                let text = if active {
                    format!("{label} {}", if state.desc { "↓" } else { "↑" })
                } else {
                    (*label).to_owned()
                };
                let response = ui.add(egui::Button::selectable(
                    active,
                    RichText::new(text).size(theme::FONT_META),
                ));
                if response.clicked() {
                    if active {
                        state.desc = !state.desc;
                    } else {
                        state.key = *key;
                        state.desc = false;
                    }
                    changed = true;
                }
                let tip = tips
                    .iter()
                    .find(|(tip_key, _)| tip_key == key)
                    .map(|(_, text)| *text);
                match (active, tip) {
                    (true, Some(tip)) => {
                        response.on_hover_text(format!("{tip}\n再点一次切换升序 / 降序"));
                    }
                    (true, None) => {
                        response.on_hover_text("再点一次切换升序 / 降序");
                    }
                    (false, Some(tip)) => {
                        response.on_hover_text(tip);
                    }
                    (false, None) => {}
                }
            }
        });
    });
    changed
}
