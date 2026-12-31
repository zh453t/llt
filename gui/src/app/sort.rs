//! 结果排序与筛选的纯逻辑：排序键、排序选项、在线补录行与筛选匹配。

use super::*;

/// 结果表的行参数：车次 / 车站 / 站站三张表的行状态是同一套，只有列与每格内容不同。
/// 站站 / 车站的排序键（chips 与底栏共用）。
///
/// 「票价」只在在线查询打开时出现；基础四个键固定在前，在线键追加在末尾，
/// 这样两套选项共用同一份数组，不会出现两处各改一半。
pub(super) const OD_SORT_OPTIONS_ALL: [(SortKey, &str); 5] = [
    (SortKey::Depart, "depart"),
    (SortKey::Arrive, "arrive"),
    (SortKey::Duration, "duration"),
    (SortKey::Km, "km"),
    (SortKey::Fare, "fare"),
];
pub(super) const STATION_SORT_OPTIONS: [(SortKey, &str); 3] = [
    (SortKey::Depart, "depart_short"),
    (SortKey::Arrive, "arrive"),
    (SortKey::Km, "km"),
];

/// 站站表「票价」chip 的说明：这里排的是 12306 实时价（一板查询覆盖全部行）。
pub(super) const OD_FARE_SORT_TIP: &str = "fare_sort";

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

/// 站站结果行的稳定身份：同一趟车可能因同城 / 多站在结果里出现多次，车次 + 站对才唯一。
pub(super) type OdRowKey = (i64, String, String, String);

/// 取站站结果行的身份（排序换顺序后按它把用户选中的那一行找回来）。
pub(super) fn od_row_key(hit: &OdResult) -> OdRowKey {
    (
        hit.train_index,
        hit.from_station.clone(),
        hit.to_station.clone(),
        od_display_code(hit).to_owned(),
    )
}

/// 车站结果行的稳定身份：同一趟车经停多站时按「车次 + 站名」区分。
pub(super) type StationRowKey = (i64, String);

/// 取车站结果行的身份。
pub(super) fn station_row_key(stop: &StationStop) -> StationRowKey {
    (stop.train_index, stop.station.clone())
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
        kind: ui_text(TrKey::DetailOnlineBadge, Locale::ZhCn).to_owned(),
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
    sort_chips_labeled(ui, state, options, tips, None)
}

/// 同 [`sort_chips`]，但可把「排序」标签放进固定宽度的标签格（桌面左栏与其它表单行对齐）。
pub(crate) fn sort_chips_labeled(
    ui: &mut Ui,
    state: &mut SortState,
    options: &[(SortKey, &str)],
    tips: &[(SortKey, &str)],
    label_width: Option<f32>,
) -> bool {
    let mut changed = false;
    let locale = i18n::locale(ui.ctx());
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = theme::chip_height();
        ui.spacing_mut().button_padding = theme::chip_padding();
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        ui.horizontal_wrapped(|ui| {
            match label_width {
                Some(width) => super::form_label_cell(ui, ui_text(TrKey::SortLabel, locale), width),
                None => {
                    ui.label(meta(ui_text(TrKey::SortLabel, locale)).weak());
                }
            }
            for (key, label) in options {
                let active = state.key == *key;
                let label = match *key {
                    SortKey::Depart if *label == "depart_short" => {
                        ui_text(TrKey::SortDepartShort, locale)
                    }
                    SortKey::Depart => ui_text(TrKey::SortDepart, locale),
                    SortKey::Arrive => ui_text(TrKey::SortArrive, locale),
                    SortKey::Duration => ui_text(TrKey::SortDuration, locale),
                    SortKey::Km => ui_text(TrKey::SortKm, locale),
                    SortKey::Fare => ui_text(TrKey::SortFare, locale),
                };
                let text = if active {
                    format!("{label} {}", if state.desc { "↓" } else { "↑" })
                } else {
                    label.to_owned()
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
                    .map(|(_, text)| {
                        if *text == OD_FARE_SORT_TIP {
                            ui_text(TrKey::SortFareTip, locale)
                        } else {
                            *text
                        }
                    });
                match (active, tip) {
                    (true, Some(tip)) => {
                        response.on_hover_text(
                            ui_text(TrKey::SortToggleWithTip, locale).replace("{tip}", tip),
                        );
                    }
                    (true, None) => {
                        response.on_hover_text(ui_text(TrKey::SortToggleTip, locale));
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

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    /// 结果行身份：同一趟车在同城 / 多站结果里出现多次时，站对和显示车次都要算进去。
    #[test]
    fn row_keys_distinguish_duplicate_rows() {
        let first = od_row("G1", "08:00", 480, "09:00", 540);
        let mut second = first.clone();
        second.from_station = "北京站".to_owned();
        assert_ne!(od_row_key(&first), od_row_key(&second), "不同上车站应区分");

        let stop = station_stop("G1", 480, 540);
        let mut stop2 = stop.clone();
        stop2.station = format!("{}东", stop.station);
        assert_ne!(station_row_key(&stop), station_row_key(&stop2));
    }

    /// 站站按出发时间排：跨天车只能比**钟点**，不能比「自始发日起的累计分钟」。
    ///
    /// 报告里的顺序是 G1939 22:21 → D61 00:49 → D111 13:13 → Z175 00:08：
    /// 全天第 1 天的车（1341）后面才轮到第 2 / 3 天出发的 00:49（1489）、13:13（2233）、
    /// 00:08（2888）。查询日是离站日，正确顺序是 00:08 → 00:49 → 13:13 → 22:21。
    #[test]
    fn od_sort_by_departure_uses_the_clock_not_the_journey_day() {
        let rows = [
            od_row("G1939", "22:21", 1341, "23:57", 1437),
            od_row("D61", "00:49", 1489, "04:21", 1701),
            od_row("D111", "13:13", 2233, "16:29", 2429),
            od_row("Z175", "00:08", 2888, "04:08", 3128),
        ];
        let mut sorted: Vec<&OdResult> = rows.iter().collect();
        sort_od(&mut sorted, SortState::default(), |_| None);
        assert_eq!(
            codes(&sorted),
            vec!["Z175", "D61", "D111", "G1939"],
            "跨天车要按钟点排"
        );

        // 到达同理：23:58 发、次日 00:30 到的那趟，到达要排在当晚的车之后。
        let rows = [
            od_row("K1", "23:58", 1438, "00:30", 1750),
            od_row("K2", "06:00", 360, "07:00", 420),
        ];
        let mut sorted: Vec<&OdResult> = rows.iter().collect();
        sort_od(
            &mut sorted,
            SortState {
                key: SortKey::Arrive,
                desc: false,
            },
            |_| None,
        );
        assert_eq!(
            codes(&sorted),
            vec!["K2", "K1"],
            "次日凌晨到达不能排到当天早上前面"
        );
    }

    /// 车站页的发车排序同理：查询日是到站日，23:57 到、00:08 发的发车其实在第二天。
    #[test]
    fn station_sort_counts_a_departure_past_midnight_as_next_day() {
        let rows = [
            station_stop("Z175", 23 * 60 + 57, 2888), // 第 2 天 23:57 到，次日 00:08 发
            station_stop("G1939", 6 * 60, 6 * 60 + 5), // 当天 06:00 到，06:05 发
        ];
        let mut sorted: Vec<&StationStop> = rows.iter().collect();
        sort_station(
            &mut sorted,
            SortState {
                key: SortKey::Depart,
                desc: false,
            },
        );
        let order: Vec<&str> = sorted.iter().map(|stop| stop.code.as_str()).collect();
        assert_eq!(
            order,
            vec!["G1939", "Z175"],
            "跨零点的发车不能与当天早上比钟点"
        );
    }

    /// 站站表里点在线补录行：认得出是哪一趟，且不会误开本地详情。
    ///
    /// 补录行的 `train_index` 全是 `-1`，只能靠光标行取车次号——取错行就会去查
    /// 另一趟车的时刻表，而那个错误只有联网才看得出来。
    #[test]
    fn od_pick_reads_the_clicked_online_row() {
        let local = online_test_hit();
        let mut first = online_test_hit();
        first.train_index = ONLINE_TRAIN_INDEX;
        first.code = "G105".to_owned();
        first.display_train = "G105".to_owned();
        let mut second = first.clone();
        second.code = "G532B".to_owned();
        second.display_train = "G532B".to_owned();
        let rows = [&local, &first, &second];

        assert!(matches!(
            od_pick(Some(7), Some(0), &rows),
            Some(OdPick::Local(7))
        ));
        match od_pick(Some(ONLINE_TRAIN_INDEX), Some(2), &rows) {
            Some(OdPick::Online(code)) => {
                assert_eq!(code, "G532B", "要拿光标那一行的车次号");
            }
            _ => panic!("在线补录行应当开在线详情"),
        }
        // 光标不在补录行上 / 根本没有光标：宁可不做事，也别去查一趟不相干的车。
        assert!(od_pick(Some(ONLINE_TRAIN_INDEX), Some(0), &rows).is_none());
        assert!(od_pick(Some(ONLINE_TRAIN_INDEX), None, &rows).is_none());
        assert!(od_pick(None, Some(1), &rows).is_none());
    }

    /// 拼一张 59 列的 12306 余票板：`setup` 填非空列，`map` 是站名映射。
    fn board(setup: impl FnOnce(&mut [&str; 59]), map: &str) -> lltnet::TicketBoard {
        let mut fields = [""; 59];
        setup(&mut fields);
        let row = fields.join("|");
        let body = format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"],"map":{{{map}}}}}}}"#
        );
        lltnet::parse_left_tickets(&body).unwrap()
    }

    #[test]
    fn online_row_uses_online_times_without_local_index() {
        let board = board(
            |fields| {
                fields[1] = "预订";
                fields[2] = "24000000G999";
                fields[3] = "G999";
                fields[4] = "VNP";
                fields[5] = "AOH";
                fields[6] = "VNP";
                fields[7] = "AOH";
                fields[8] = "23:30";
                fields[9] = "01:30";
                fields[10] = "02:00";
                fields[13] = "20261212";
            },
            r#""VNP":"北京南","AOH":"上海虹桥""#,
        );
        let hit = online_od_result(&board.trains[0], Date::new(2026, 12, 12).unwrap()).unwrap();
        assert_eq!(hit.train_index, ONLINE_TRAIN_INDEX);
        assert_eq!(hit.kind, "在线");
        assert_eq!(hit.from_station, "北京南");
        assert_eq!(hit.to_station, "上海虹桥");
        assert_eq!(hit.depart_min, 23 * 60 + 30);
        assert_eq!(hit.duration_min(), 120);
        assert_eq!(hit.arrive_day(), 2);
        assert_eq!(hit.date_from, 20261212);
        assert_eq!(hit.from_station_index, -1);
        assert_eq!(hit.km(), 0);
    }

    #[test]
    fn online_row_keeps_ticket_stations_outside_query_pair() {
        // 12306 按城市返回：查北京丰台→上海松江，板里也有北京南→上海虹桥的车。
        // 这一行不能补成「北京丰台→上海松江」，否则同城查询会出现大量错误重复行。
        let board = board(
            |fields| {
                fields[1] = "预订";
                fields[2] = "24000000G531";
                fields[3] = "G531";
                fields[4] = "VNP";
                fields[5] = "AOH";
                fields[6] = "VNP";
                fields[7] = "AOH";
                fields[8] = "06:08";
                fields[9] = "12:04";
                fields[10] = "05:56";
            },
            r#""VNP":"北京南","AOH":"上海虹桥","FTP":"北京丰台","IMH":"上海松江""#,
        );
        let ticket = &board.trains[0];
        let from_group = vec!["北京丰台".to_owned()];
        let to_group = vec!["上海松江".to_owned()];
        assert!(!online_row_in_groups(ticket, &from_group, &to_group));
        let hit = online_od_result(ticket, Date::new(2026, 12, 12).unwrap()).unwrap();
        assert_eq!(hit.from_station, "北京南");
        assert_eq!(hit.to_station, "上海虹桥");
    }

    #[test]
    fn online_code_matches_direction_variants() {
        let hit = OdResult {
            code: "Z132/Z133".to_owned(),
            display_train: "Z133".to_owned(),
            ..online_test_hit()
        };
        // 方向后缀的匹配口径在 `lltnet::code_matches`；这里只确认两个字段都被认。
        assert!(od_matches_code(&hit, "Z133"));
        assert!(od_matches_code(&hit, "Z132"));
        assert!(!od_matches_code(&hit, "Z134"));
    }

    #[test]
    fn fare_sort_keeps_missing_prices_last() {
        let hit = OdResult {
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
        };
        let asc = SortState {
            key: SortKey::Fare,
            desc: false,
        };
        let desc = SortState {
            key: SortKey::Fare,
            desc: true,
        };
        let priced = od_sort_key(&hit, asc, Some(5530));
        let missing = od_sort_key(&hit, asc, None);
        assert_eq!(priced, (false, 5530));
        assert_eq!(missing, (true, 0));
        // 降序只翻转价格，缺价行仍然排在最后。
        assert_eq!(od_sort_key(&hit, desc, Some(5530)), (false, -5530));
        assert_eq!(od_sort_key(&hit, desc, None), (true, 0));
        assert!(missing > priced);
        assert!(od_sort_key(&hit, desc, None) > od_sort_key(&hit, desc, Some(5530)));
        // 「票价」只在在线查询打开时出现在 chips 里。
        assert!(
            !od_sort_options(false)
                .iter()
                .any(|(key, _)| *key == SortKey::Fare)
        );
        assert!(
            od_sort_options(true)
                .iter()
                .any(|(key, _)| *key == SortKey::Fare)
        );
    }
}
