//! 详情面板的组件：在线时刻表补齐、交路、餐车 / 附加信息、经由入口栏、开行计划日历。

use super::*;

/// 在线结果的摘要行：日期 · 站数 · 车型，后面跟一个「在线」标记。
pub(super) fn online_query_line(ui: &mut Ui, code: &str, date: Date, timetable: &TrainTimetable) {
    let mut summary = i18n::tr(ui.ctx(), TrKey::DetailOnlineSummary)
        .replace("{code}", code)
        .replace("{date}", &date_ymd(ymd(date)))
        .replace("{count}", &timetable.stops.len().to_string());
    if !timetable.class_name.is_empty() {
        summary.push_str(" · ");
        summary.push_str(llt_i18n::data::train_type(
            i18n::data_locale(ui.ctx()),
            &timetable.class_name,
        ));
    }
    // 和计数行同高：它占的就是原来 `● N ○ M` 那一行。
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal_wrapped(|ui| {
            ui.label(meta(summary));
            ui.label(meta(i18n::tr(ui.ctx(), TrKey::DetailOnlineBadge)).color(theme::accent(ui)))
                .on_hover_text(i18n::tr(ui.ctx(), TrKey::DetailOnlineBadgeTip));
        });
    });
    ui.add_space(theme::GAP_XS);
}

/// 在线没查到时：保留原来的空状态 + 一行原因 + 重试。
pub(super) fn online_train_failed_ui(ui: &mut Ui, error: &str, retry: impl FnOnce()) {
    empty_state(
        ui,
        i18n::tr(ui.ctx(), TrKey::DetailNoMatchingTrain),
        i18n::tr(ui.ctx(), TrKey::DetailNoMatchingTrainTip),
    );
    ui.add_space(theme::GAP_S);
    ui.vertical_centered(|ui| {
        ui.label(meta(
            i18n::tr(ui.ctx(), TrKey::DetailOnlineError).replace("{error}", error),
        ));
        ui.add_space(theme::GAP_XS);
        if ui
            .add(egui::Button::new(meta(i18n::tr(
                ui.ctx(),
                TrKey::DetailRetryOnline,
            ))))
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::DetailRetryOnlineTip))
            .clicked()
        {
            retry();
        }
    });
}

/// 手上有没有这趟车、这一天的在线时刻表（详情用的那份）。
///
/// 三个来源按新旧排序：本次会话为在线详情查过的（`detail_lookup`）、车次页兜底刚查过的
/// （`train_online`）、上一次看过的详情（`cache`：12306 的结果在本地命中时就被
/// `cancel` 掉了，得靠这份现成的）。
///
/// 日期也要对上：12306 的时刻表是按日期查的，拿前一天的停站去画今天的车是错的。
pub(super) fn cached_online_detail(
    detail_lookup: &TrainLookup,
    train_lookup: &TrainLookup,
    cache: Option<&TrainDetail>,
    code: &str,
    date: Date,
) -> Option<TrainDetail> {
    for lookup in [detail_lookup, train_lookup] {
        if let OnlineTrainState::Ready(timetable) = lookup.state(code, date) {
            return Some(online_detail(code, date, timetable));
        }
    }
    cache
        .filter(|detail| {
            detail.summary.code.eq_ignore_ascii_case(code) && detail.summary.date_from == ymd(date)
        })
        .cloned()
}

/// 在线详情没拿到时刻表：原因 + 重试。
///
/// 和车次页的 `online_train_failed_ui` 分开写：那边是「本地库没收录、12306 也没有」，
/// 这边点的是站站表里真实在跑的车次，差的只是**那一天**的时刻表（12306 按日期给）。
pub(super) fn online_detail_failed_ui(ui: &mut Ui, code: &str, error: &str, retry: impl FnOnce()) {
    empty_state(
        ui,
        i18n::tr(ui.ctx(), TrKey::DetailOnlineTimetableMissing),
        i18n::tr(ui.ctx(), TrKey::DetailOnlineTimetableMissingTip),
    );
    ui.add_space(theme::GAP_S);
    ui.vertical_centered(|ui| {
        ui.label(meta(
            i18n::tr(ui.ctx(), TrKey::DetailOnlineCodeError)
                .replace("{code}", code)
                .replace("{error}", error),
        ));
        ui.add_space(theme::GAP_XS);
        if ui
            .add(egui::Button::new(meta(i18n::tr(
                ui.ctx(),
                TrKey::DetailRetryOnline,
            ))))
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::DetailRetryOnlineTip))
            .clicked()
        {
            retry();
        }
    });
}

/// 在线时刻表 → 详情页用的 [`TrainDetail`]。
///
/// 12306 只给站名 / 到点 / 开点 / 跨天，所以里程与站台留空（`km = 0`、`platform` 空），
/// 停站表也因此不画「里程 / 均速」几列（见 [`ONLINE_STOP_COLUMNS`]）。
/// 首站与终到站缺的那一头时刻按本地数据的口径补齐（首站到达 = 发车、终到发车 = 到达），
/// 「用时」这类按 `arrive_min - depart_min` 算的地方才对得上；开行区间只写查询那一天
/// ——12306 只告诉我们那一天的时刻表。
pub(super) fn online_detail(code: &str, date: Date, timetable: &TrainTimetable) -> TrainDetail {
    let day = ymd(date);
    let first = timetable
        .first()
        .map(|stop| stop.station.clone())
        .unwrap_or_default();
    let last = timetable
        .last()
        .map(|stop| stop.station.clone())
        .unwrap_or_default();
    let stops = timetable
        .stops
        .iter()
        .enumerate()
        .map(|(index, stop)| {
            let day = stop.day.max(1);
            // 首站没有到达、终到站没有发车：缺的那一头按「到达 = 发车 / 发车 = 到达」补
            // （本地数据的口径），「用时」那类按 `depart_min - arrive_min` 算才对得上。
            let arrive_min = stop
                .arrive_minutes()
                .or_else(|| stop.depart_minutes())
                .unwrap_or(0);
            let depart_min = stop.depart_minutes().unwrap_or(arrive_min);
            let arrive = stop
                .arrive
                .clone()
                .or_else(|| stop.depart.clone())
                .unwrap_or_default();
            let depart = stop
                .depart
                .clone()
                .or_else(|| stop.arrive.clone())
                .unwrap_or_default();
            Stop {
                seq: index as i64 + 1,
                station: stop.station.clone(),
                // 在线数据没有车站下标（票价 / 跳转都用站名）。
                station_index: 0,
                display_train: if stop.code.is_empty() {
                    code.to_owned()
                } else {
                    stop.code.clone()
                },
                platform: String::new(),
                is_turn: false,
                arrive,
                depart,
                dwell_min: stop.dwell_min.unwrap_or(0),
                km: 0,
                day,
                arrive_min,
                depart_min,
            }
        })
        .collect();
    TrainDetail {
        summary: TrainSummary {
            index: ONLINE_TRAIN_INDEX,
            code: code.to_owned(),
            kind: timetable.class_name.clone(),
            first,
            last,
            total_km: 0,
            days: timetable.days(),
            date_from: day,
            date_to: day,
            rule_index: None,
            type_id: None,
        },
        stops,
    }
}

/// 恢复停站列配置：老配置只勾了 `speed` 时，把新增的 `interval_speed` 接在它后面。
///
/// 新列在旧版本里不存在，旧配置不可能明确表示“不要它”；已经有区间均速的保持原顺序。
pub(super) fn restore_stop_columns(keys: &[String]) -> Vec<columns::StopColumn> {
    let mut picked = columns::parse(keys, columns::StopColumn::from_key);
    if let Some(at) = picked
        .iter()
        .position(|column| *column == columns::StopColumn::Speed)
        && !picked.contains(&columns::StopColumn::IntervalSpeed)
    {
        picked.insert(at + 1, columns::StopColumn::IntervalSpeed);
    }
    picked
}

/// 停站表要画的列：本地车次按用户勾的（`None` = 按宽度自动），在线车次先把里程 / 均速滤掉。
///
/// 别把本地车次也走 [`online_stop_columns`]：那样用户勾的列就白勾了（传 `None` 等于回到自动）。
pub(super) fn stop_table_columns(
    online: bool,
    picked: Option<&[columns::StopColumn]>,
) -> Option<Vec<columns::StopColumn>> {
    if online {
        Some(online_stop_columns(picked))
    } else {
        picked.map(<[columns::StopColumn]>::to_vec)
    }
}

/// 在线详情能显示的停站列：用户勾的列里去掉里程 / 累计均速 / 区间均速（在线没有这些）。
///
/// 一列都不剩（只勾了里程 / 均速）时回到在线默认的那五列，而不是画一张空表。
pub(super) fn online_stop_columns(
    picked: Option<&[columns::StopColumn]>,
) -> Vec<columns::StopColumn> {
    let mut columns: Vec<_> = picked
        .map(|picked| {
            picked
                .iter()
                .copied()
                .filter(|column| ONLINE_STOP_COLUMNS.contains(column))
                .collect()
        })
        .unwrap_or_default();
    if columns.is_empty() {
        columns = ONLINE_STOP_COLUMNS.to_vec();
    }
    columns
}

/// 详情里的「标签 + 值」行：标签固定窄列、弱化，值可以换行。
pub(super) fn detail_row(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_S;
        ui.allocate_ui_with_layout(
            egui::vec2(theme::detail_label_width(i18n::locale(ui.ctx())), 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.add_space(1.0);
                ui.label(meta(label).weak());
            },
        );
        ui.vertical(|ui| add(ui));
    });
}

/// 交路串里的一个车次号：当前车次加粗高亮、查得到的画成链接、其余弱化。
///
/// 交路串和展开后的明细框共用这一个画法，「点击→跳转」由调用方处理。
pub(super) fn duty_segment_ui(ui: &mut Ui, segment: &DutySegment) -> Option<String> {
    let text = RichText::new(&segment.label).size(theme::FONT_BODY);
    if segment.current {
        ui.label(
            text.family(fonts::bold_family())
                .background_color(ui.visuals().selection.bg_fill),
        )
        .on_hover_text(i18n::tr(ui.ctx(), TrKey::DetailCurrentTrain));
        None
    } else if jumpable_train_code(&segment.code) {
        // `override_text_color` 会盖掉 `Link` 的回退色，这里显式指定，
        // 保证和停站表里的车站链接是同一支深蓝；悬停时 Link 自己加下划线。
        let text = text.color(ui.visuals().hyperlink_color);
        let clicked = ui
            .add(egui::Link::new(text))
            .on_hover_text(
                i18n::tr(ui.ctx(), TrKey::DetailViewTimetable).replace("{train}", &segment.label),
            )
            .clicked();
        clicked.then(|| segment.code.clone())
    } else {
        ui.label(text.weak())
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::DetailNonStoppingTrain));
        None
    }
}

/// 交路串：`G1806/7 → G82/79 → [G1]`，当前车次高亮
///（有效区间不写在这里了：展开后写在明细框的尾部）。
///
/// 除当前车次外，其它车次都可以点过去（`0` 开头的回送车与 `DJ` 检测车除外），
/// 返回被点中的段首车次号。
pub(super) fn duty_chain_ui(
    ui: &mut Ui,
    duty: &Duty,
    extra_duties: bool,
    index: usize,
) -> Option<String> {
    let mut clicked = None;
    // 交路只有一行文字，不需要按钮级别的行高。
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_XS;
            if extra_duties {
                ui.label(meta(format!("{}.", index + 1)).weak());
            }
            for (position, segment) in duty.segments.iter().enumerate() {
                if position > 0 {
                    ui.label(RichText::new("→").size(theme::FONT_BODY).weak());
                }
                if let Some(code) = duty_segment_ui(ui, segment) {
                    clicked = Some(code);
                }
            }
        });
    });
    clicked
}

/// 「交路明细」展开状态按车次保存：换车次就回到收起，不留上次的展开。
pub(super) fn duty_fold_id(train_index: i64) -> egui::Id {
    egui::Id::unique(("llt-duty-fold", train_index))
}

/// 交路明细框：圆角描边的一段长方形，一行一段车次，尾部写交路有效期。
///
/// 每行是「车次号 +（出发站 出发时刻 → 到达站 到达时刻）」；车次号的可点性、
/// 当前车次高亮都与交路串一致，查不到那趟车时只写车次号。框撑满内容列宽宽，
/// 四周内边距一样。
pub(super) fn duty_box_ui(
    ui: &mut Ui,
    duties: &[&Duty],
    runs: &HashMap<(i64, i64), DutyRun>,
    multiple: bool,
    link: &mut Option<DetailLink>,
) {
    let frame = egui::Frame::new()
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(theme::GAP_S as i8));
    frame.show(ui, |ui| {
        // 框要撑满父容器，而 `Frame` 默认按内容收缩。
        ui.set_min_width(ui.available_width());
        // 一行一段车次，就一行字的高度——不然每一行都会被抬到控件高度（触摸屏 44 点）。
        ui.spacing_mut().interact_size.y = 20.0;
        for (index, duty) in duties.iter().enumerate() {
            if index > 0 {
                ui.add_space(theme::GAP_S);
            }
            for (position, segment) in duty.segments.iter().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                    // 同号多区间时标出序号，与交路串上的序号对得上。
                    if multiple && position == 0 {
                        ui.label(meta(format!("{}.", index + 1)).weak());
                    }
                    if let Some(code) = duty_segment_ui(ui, segment) {
                        *link = Some(DetailLink::Train(code));
                    }
                    if let Some(run) = runs.get(&(duty.id, segment.seq)) {
                        let data_locale = i18n::data_locale(ui.ctx());
                        let from = llt_i18n::data::place(data_locale, &run.from);
                        let to = llt_i18n::data::place(data_locale, &run.to);
                        ui.label(
                            meta(format!(
                                "({} {} → {} {})",
                                from, run.from_time, to, run.to_time
                            ))
                            .weak(),
                        )
                        .on_hover_text(
                            i18n::tr(ui.ctx(), TrKey::DetailDutyRunHover)
                                .replace("{from}", from)
                                .replace("{from_time}", &run.from_time)
                                .replace("{to}", to)
                                .replace("{to_time}", &run.to_time),
                        );
                    }
                });
            }
            ui.label(
                meta(i18n::tr(ui.ctx(), TrKey::DetailDutyValidity).replace(
                    "{range}",
                    &date_window(i18n::locale(ui.ctx()), duty.start_date, duty.end_date),
                ))
                .weak(),
            )
            .on_hover_text(
                i18n::tr(ui.ctx(), TrKey::DetailDutyRangeHover)
                    .replace("{from}", &date_ymd(duty.start_date))
                    .replace("{to}", &date_ymd(duty.end_date)),
            );
        }
    });
}

/// 交路行的折叠三角按钮：18×18 的点击区，悬停有底色。
pub(super) fn duty_fold_button_ui(ui: &mut Ui, open: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let color = if hovered {
        ui.visuals().strong_text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    paint_collapse_arrow(ui, rect, open, color);
    response
        .on_hover_text(i18n::tr(
            ui.ctx(),
            if open {
                TrKey::DetailFoldDuty
            } else {
                TrKey::DetailExpandDuty
            },
        ))
        .clicked()
}

/// 明细页入口条里的一格：折叠三角 + 标题 + 弱化摘要 + 尾部「查看 ▸」。
///
/// 经由（窄屏、宽屏、宽屏分栏）走这一个格子：行高、细线、箭头只有一套，
/// 不会再叠成「双线 + 错位」。
pub(super) struct Entry<'a> {
    /// 悬停/点击用的 id，同时也是点中后的回传值。
    pub(super) id: &'a str,
    /// 粗体标题。
    pub(super) title: &'a str,
    /// 标题后面的弱化摘要，空串表示不画。
    pub(super) summary: &'a str,
    /// 右端的弱化提示（「查看」），空串表示不画（连箭头一起）。
    pub(super) hint: &'a str,
    /// 左端的折叠三角：`Some(展开状态)`；`None` 表示这一格不折叠。
    pub(super) arrow: Option<bool>,
    /// 整格的悬停提示，空串表示没有。
    pub(super) hover: &'a str,
}

/// 入口条：一条上细线 + 一行入口 + 一条下细线，返回被点中那一格的 `id`。
///
/// 细线由这里统一画，调用方前后**只留空白**，不要再补 `ui.separator()`。
pub(super) fn entry_bar_ui<'a>(ui: &mut Ui, entries: &'a [Entry<'a>]) -> Option<&'a str> {
    if entries.is_empty() {
        return None;
    }
    let height = theme::control_height();
    let total = ui.available_width();
    let gap = theme::GAP_M;
    let gaps = gap * (entries.len() - 1) as f32;
    let width = ((total - gaps) / entries.len() as f32).max(48.0);

    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, height), Sense::hover());
    let hairline = egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
    ui.painter().hline(rect.x_range(), rect.top(), hairline);
    ui.painter().hline(rect.x_range(), rect.bottom(), hairline);

    let mut clicked = None;
    let mut left = rect.left();
    for entry in entries {
        let cell =
            egui::Rect::from_min_size(egui::pos2(left, rect.top()), egui::vec2(width, height));
        if entry_cell_ui(ui, cell, entry) {
            clicked = Some(entry.id);
        }
        left += width + gap;
    }
    clicked
}

/// 入口条里的一格；返回是否被点中。
///
/// 文字用子 UI 画，点击区域在这之后用 `interact` 叠在整个格子上——点到文字也能中；
/// 悬停底色在画内容之前按指针位置判断。
pub(super) fn entry_cell_ui(ui: &mut Ui, cell: egui::Rect, entry: &Entry<'_>) -> bool {
    let hovered = ui.rect_contains_pointer(cell);
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(
            cell,
            egui::CornerRadius::same(4),
            ui.visuals().widgets.hovered.weak_bg_fill,
        );
    }
    let weak = ui.visuals().weak_text_color();
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(cell)
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 0.0;
    // 摘要按右侧实际宽度截断，长摘要不会压到箭头底下。
    egui::Sides::new()
        .height(cell.height())
        .spacing(0.0)
        .shrink_left()
        .truncate()
        .show(
            &mut row,
            |ui| {
                ui.add_space(theme::GAP_S);
                if let Some(open) = entry.arrow {
                    collapse_arrow(ui, open, weak);
                    ui.add_space(theme::GAP_XS);
                }
                ui.label(bold(entry.title).size(theme::FONT_BODY));
                if !entry.summary.is_empty() {
                    ui.add_space(theme::GAP_S);
                    ui.add(
                        egui::Label::new(meta(entry.summary).weak())
                            .truncate()
                            .show_tooltip_when_elided(entry.hover.is_empty()),
                    );
                }
            },
            |ui| {
                if !entry.hint.is_empty() {
                    ui.add_space(theme::GAP_S);
                    collapse_arrow(ui, false, weak);
                    ui.add_space(theme::GAP_XS);
                    ui.label(meta(entry.hint).weak());
                }
            },
        );
    drop(row);

    let response = ui.interact(
        cell,
        ui.make_persistent_id(("llt-entry", entry.id)),
        Sense::click(),
    );
    let clicked = response.clicked();
    if !entry.hover.is_empty() {
        response.on_hover_text(entry.hover);
    }
    clicked
}

/// 交路 / 车型 / 餐车等信息行；经由由调用方在下方单独绘制。
/// 开行计划日历要用的两样东西：周期表与正在看的月份。
///
/// 拆成结构体是因为 `extras_ui` 的参数已经到极限，而这两项又必须可变
/// （翻月要写回界面状态）。
pub(super) struct RunPlan<'a> {
    pub(super) rules: &'a std::collections::HashMap<i64, TrainRule>,
    /// `yyyymm`。
    pub(super) month: &'a mut i64,
    /// 能不能画开行计划：它靠「开行区间 + 周期掩码」算，在线时刻表只有一个日期。
    pub(super) available: bool,
}

pub(super) fn extras_ui(
    ui: &mut Ui,
    train: &TrainSummary,
    extras: &TrainExtras,
    stops: &[Stop],
    date: i64,
    link: &mut Option<DetailLink>,
    plan: &mut RunPlan<'_>,
) {
    let (duties, dining, matched) = extras.for_date(date);
    ui.spacing_mut().item_spacing.y = 6.0;

    // 用时：首末站之间的运行时间。跨天时补一个 (n 天) 说明，
    // 避免「25小时38分」这类读数看不出实际跨了几天。
    let run_min = stops.last().map(|stop| stop.arrive_min).unwrap_or(0)
        - stops.first().map(|stop| stop.depart_min).unwrap_or(0);
    let span_days = train.days.max(run_min / 1440 + 1);
    // 统一按小时计（可超过 24），跨天时再补 (n 天)，避免「2天11小时」与
    // 「59小时」两种口径混用。
    let duration = llt_i18n::ui::duration(i18n::locale(ui.ctx()), run_min);
    let duration = if span_days > 1 {
        i18n::tr(ui.ctx(), TrKey::DetailDurationSpanDays)
            .replace("{duration}", &duration)
            .replace("{days}", &span_days.to_string())
    } else {
        duration
    };
    detail_row(ui, i18n::tr(ui.ctx(), TrKey::DetailDurationLabel), |ui| {
        ui.label(RichText::new(&duration).size(theme::FONT_BODY))
            .on_hover_text(i18n::tr(ui.ctx(), TrKey::DetailDurationTip));
    });

    if !duties.is_empty() {
        let multiple = duties.len() > 1;
        let fold_id = duty_fold_id(train.index);
        let mut open = ui.data(|data| data.get_temp::<bool>(fold_id).unwrap_or(false));
        detail_row(ui, i18n::tr(ui.ctx(), TrKey::DetailDutyLabel), |ui| {
            // 串占左边、折叠三角贴右：串换行时三角不动，不会被挤到下一行。
            ui.horizontal_top(|ui| {
                let chain_width = (ui.available_width() - 18.0 - theme::GAP_XS).max(0.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(chain_width, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        for (index, duty) in duties.iter().enumerate() {
                            if index > 0 {
                                ui.add_space(theme::GAP_XS);
                            }
                            // 同号多区间时标出序号，避免两条交路看起来像一条。
                            if let Some(code) = duty_chain_ui(ui, duty, multiple, index) {
                                *link = Some(DetailLink::Train(code));
                            }
                        }
                    },
                );
                if duty_fold_button_ui(ui, open) {
                    open = !open;
                }
            });
            // 展开后在交路行与车型之间插一个明细框（每一行一段车次）。
            if open {
                ui.add_space(theme::GAP_S);
                duty_box_ui(ui, &duties, &extras.runs, multiple, link);
            }
        });
        ui.data_mut(|data| data.insert_temp(fold_id, open));
    }

    // 车型：优先用交路里的编组（如 CR400BF-S型重联），没有就用车次类别。
    let formation = duties
        .iter()
        .map(|duty| duty.formation.trim())
        .find(|formation| !formation.is_empty());
    let company = duties
        .iter()
        .map(|duty| duty.company.trim())
        .find(|company| !company.is_empty());

    let data_locale = i18n::data_locale(ui.ctx());
    detail_row(ui, i18n::tr(ui.ctx(), TrKey::DetailFormationLabel), |ui| {
        match formation {
            Some(formation) => {
                let shown = llt_i18n::data::formation(data_locale, formation);
                ui.add(egui::Label::new(RichText::new(shown).size(theme::FONT_BODY)).wrap())
                    .on_hover_text(shown);
            }
            // 没有编组信息时退回车次类别，保证这一行总有内容。
            None => {
                let kind = llt_i18n::data::train_type(data_locale, &train.kind);
                ui.label(RichText::new(kind).size(theme::FONT_BODY));
            }
        }
    });
    if let Some(company) = company {
        detail_row(ui, i18n::tr(ui.ctx(), TrKey::DetailOperatorLabel), |ui| {
            let shown = llt_i18n::data::company(data_locale, company);
            ui.label(RichText::new(shown).size(theme::FONT_BODY));
        });
    }

    if !dining.is_empty() {
        let cars: Vec<String> = dining.iter().map(|car| car.display(data_locale)).collect();
        let text = cars.join(llt_i18n::ui::list_separator(data_locale));
        detail_row(ui, i18n::tr(ui.ctx(), TrKey::DetailDiningLabel), |ui| {
            ui.add(egui::Label::new(RichText::new(&text).size(theme::FONT_BODY)).wrap())
                .on_hover_text(text);
        });
    }

    if !matched && (!duties.is_empty() || !dining.is_empty()) {
        detail_row(ui, "", |ui| {
            ui.label(
                meta(i18n::tr(ui.ctx(), TrKey::DetailDateOutsideRange))
                    .color(ui.visuals().warn_fg_color),
            );
        });
    }

    // 月历直接内嵌在杂项下方（手机整页与桌面详情一致，不再另开弹窗）：
    // 本来就是滚动的一页，再开一层弹窗反而绕。
    // 在线时刻表不画：「明天开不开」不能拿一天的时刻表去推。
    if !plan.available {
        return;
    }
    ui.add_space(theme::GAP_S);
    run_plan_ui(ui, train, plan, true, date);
}

/// 开行计划翻月按钮里的箭头三点（中心在 `rect` 正中，`next` 朝右否则朝左）。
pub(super) fn plan_arrow_points(rect: egui::Rect, next: bool) -> [egui::Pos2; 3] {
    let center = rect.center();
    let half_h = rect.height() * 0.16;
    let half_w = half_h * 0.62;
    if next {
        [
            egui::pos2(center.x - half_w, center.y - half_h),
            egui::pos2(center.x + half_w, center.y),
            egui::pos2(center.x - half_w, center.y + half_h),
        ]
    } else {
        [
            egui::pos2(center.x + half_w, center.y - half_h),
            egui::pos2(center.x - half_w, center.y),
            egui::pos2(center.x + half_w, center.y + half_h),
        ]
    }
}

/// 画一个翻月按钮：官方 `Button` 负责底色 / 边框 / hover，这里只补正中的矢量箭头。
pub(super) fn plan_nav_button(ui: &mut Ui, size: egui::Vec2, next: bool, label: &str) -> bool {
    let response = ui
        .add(egui::Button::new("").min_size(size))
        .on_hover_text(label);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let color = ui.style().interact(&response).fg_stroke.color;
    let stroke = egui::Stroke::new((size.y * 0.06).max(1.5), color);
    ui.painter().add(egui::Shape::line(
        plan_arrow_points(response.rect, next).to_vec(),
        stroke,
    ));
    response.clicked()
}

/// 开行计划日历：一天一格，可翻月。
///
/// 数据完全来自本地：`date_from`/`date_to` 两个日期 + `t.rule` 里的一行
/// 「周期 / 掩码」（见 `docs/llt-format-reverse-engineering.md` §12）。
/// 用 egui 自己的绘图与 jiff 的日期运算，不引第三方日历控件。
/// 开行计划月历。
///
/// 月历的「当下」是**查询日期**（不是今天）：详情是按查询日期算开不开行的，
/// 圈出的那一天、以及首次打开落在哪个月，都跟着查询日期走。
pub(super) fn run_plan_ui(
    ui: &mut Ui,
    train: &TrainSummary,
    plan: &mut RunPlan<'_>,
    with_title: bool,
    date: i64,
) {
    let rule = train
        .rule_index
        .and_then(|index| plan.rules.get(&index).copied())
        .unwrap_or(TrainRule::always());
    let (period, mask) = (rule.period, rule.mask);
    if *plan.month <= 0 {
        *plan.month = date / 100;
    }

    let cell = theme::plan_cell_size(ui.available_width());
    let cell_height = theme::plan_cell_height(cell);
    // 星期表头与日期格固定 7 列、格间距 2 点：月份选择器要和这块网格右对齐，
    // 不能按弹窗/侧栏的整个宽度右对齐（那样会跑到日历右边去）。
    let grid_width = cell * 7.0 + 2.0 * 6.0;
    ui.allocate_ui_with_layout(
        egui::vec2(grid_width, theme::control_height()),
        Layout::left_to_right(Align::Center),
        |ui| {
            // 弹窗自己有标题，这里只留区间与翻月。
            if with_title {
                ui.label(
                    bold(i18n::tr(ui.ctx(), TrKey::DetailRunPlanTitle)).size(theme::FONT_BODY),
                );
                ui.add_space(theme::GAP_S);
            }
            // 开行区间画在月历下方，不再塞进抬头；翻月按钮左边只留标题。
            // 区间文案与旧抬头一致（`开行 2026-11-25 ~ 2026-12-27`）。
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // 翻月：扁一些的矩形按钮，箭头用矢量画在按钮正中。
                // 之前用 `‹`/`›` 字形，字体自带的边距 / 上下不对你，视觉上总偏一边；
                // 改成从按钮中心算三点折线，hover 也走官方 Button 样式。
                let nav = theme::plan_nav_size();
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                ui.spacing_mut().interact_size = nav;
                ui.spacing_mut().button_padding = egui::vec2(0.0, 0.0);
                if plan_nav_button(ui, nav, true, i18n::tr(ui.ctx(), TrKey::DetailNextMonth)) {
                    *plan.month = shift_month(*plan.month, 1);
                }
                ui.label(
                    RichText::new(month_label(*plan.month, i18n::locale(ui.ctx())))
                        .size(theme::FONT_BODY)
                        .weak(),
                );
                if plan_nav_button(ui, nav, false, i18n::tr(ui.ctx(), TrKey::DetailPrevMonth)) {
                    *plan.month = shift_month(*plan.month, -1);
                }
            });
        },
    );

    let year = (*plan.month / 100) as i16;
    let month = (*plan.month % 100) as i8;
    let Ok(first) = jiff::civil::Date::new(year, month, 1) else {
        return;
    };
    let days = i64::from(first.days_in_month());
    // 周一为第一列，与「工作日/周末」的直觉一致。
    let lead = i64::from(first.weekday().to_monday_zero_offset());
    // 查询日期那格画一圈：这里是「查的哪天」，不是「今天」。
    let query_ymd = date;

    let visuals = ui.visuals().clone();
    let running_fg = visuals.hyperlink_color;
    let running_bg = visuals.selection.bg_fill;
    let weak_fg = visuals.weak_text_color();
    let dim_fg = weak_fg.gamma_multiply(0.55);
    let font = egui::FontId::proportional(theme::FONT_META);

    ui.add_space(theme::GAP_XS);
    ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
    // 星期表头：只写一个字，和格子同宽，对齐天然成立。
    let weekdays = [
        TrKey::DetailWeekdayMon,
        TrKey::DetailWeekdayTue,
        TrKey::DetailWeekdayWed,
        TrKey::DetailWeekdayThu,
        TrKey::DetailWeekdayFri,
        TrKey::DetailWeekdaySat,
        TrKey::DetailWeekdaySun,
    ];
    ui.horizontal(|ui| {
        for key in weekdays {
            let name = i18n::tr(ui.ctx(), key);
            let (rect, _) =
                ui.allocate_exact_size(egui::vec2(cell, cell_height * 0.7), Sense::hover());
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                name,
                font.clone(),
                weak_fg,
            );
        }
    });
    let weeks = (lead + days + 6) / 7;
    for week in 0..weeks {
        ui.horizontal(|ui| {
            for weekday in 0..7 {
                let index = week * 7 + weekday - lead;
                if !(0..days).contains(&index) {
                    // 月首、月末的空格：占位保持列对齐。
                    ui.allocate_exact_size(egui::vec2(cell, cell_height), Sense::hover());
                    continue;
                }
                let day = index + 1;
                let date = year as i64 * 10_000 + month as i64 * 100 + day;
                let state =
                    lltdb::date::run_state(train.date_from, train.date_to, date, period, mask);
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(cell, cell_height), Sense::hover());
                let painter = ui.painter();
                let running = state == lltdb::date::RunState::Running;
                if running {
                    painter.rect_filled(rect.shrink(1.0), 5.0, running_bg);
                }
                let color = if running {
                    running_fg
                } else if state == lltdb::date::RunState::Stopped {
                    // 规则停开：和「区间外」区分开，画一条斜杠。
                    painter.line_segment(
                        [
                            egui::pos2(rect.left() + 5.0, rect.bottom() - 5.0),
                            egui::pos2(rect.right() - 5.0, rect.top() + 5.0),
                        ],
                        egui::Stroke::new(1.0, dim_fg),
                    );
                    weak_fg
                } else {
                    dim_fg
                };
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    day.to_string(),
                    font.clone(),
                    color,
                );
                if date == query_ymd {
                    painter.rect_stroke(
                        rect.shrink(1.0),
                        5.0,
                        egui::Stroke::new(1.0, running_fg),
                        egui::StrokeKind::Inside,
                    );
                }
                let note = if date == query_ymd {
                    format!(" {}", i18n::tr(ui.ctx(), TrKey::DetailQueryDayNote))
                } else {
                    String::new()
                };
                // P1-LIB: lltdb::date::RunState::label 迁移后改用 LibRunState* Key
                response.on_hover_text(format!(
                    "{} · {}{note}",
                    date_ymd(date),
                    state.label(i18n::locale(ui.ctx()))
                ));
            }
        });
    }

    ui.add_space(theme::GAP_XS);
    // 图例四项在英文下有一百多点宽，窄屏（347/420）必须按项换行；每项是单独一个
    // 控件（色块 + 文字一起画），`horizontal_wrapped` 才能在项与项之间折行，
    // 不会把「Out of range / Expired」拆成两半，也不会让「Queried date」伸出右缘被裁。
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
        legend_swatch(
            ui,
            SwatchKind::Filled,
            running_bg,
            running_fg,
            i18n::tr(ui.ctx(), TrKey::DetailLegendRunning),
        );
        legend_swatch(
            ui,
            SwatchKind::Struck,
            weak_fg,
            weak_fg,
            i18n::tr(ui.ctx(), TrKey::DetailLegendStopped),
        );
        legend_swatch(
            ui,
            SwatchKind::Plain,
            dim_fg,
            dim_fg,
            i18n::tr(ui.ctx(), TrKey::DetailLegendOutOfRange),
        );
        legend_swatch(
            ui,
            SwatchKind::Plain,
            running_fg,
            running_fg,
            i18n::tr(ui.ctx(), TrKey::DetailLegendQueryDay),
        );
    });
    ui.add_space(theme::GAP_XS);
    // P1-LIB: lltdb::date::date_window 的「起」后缀在库层迁移后需按 locale 输出
    ui.label(
        meta(i18n::tr(ui.ctx(), TrKey::DetailRunningWindow).replace(
            "{range}",
            &date_window(i18n::locale(ui.ctx()), train.date_from, train.date_to),
        ))
        .weak(),
    );
}

/// 图例小方块的三种画法，与格子里的表现一一对应。
pub(super) enum SwatchKind {
    /// 开行：实心块。
    Filled,
    /// 规则停开：一条斜杠。
    Struck,
    /// 区间外 / 已过期：只描边。
    Plain,
}

/// 一个图例项：小方块 + 文字作为**单个控件**排版，外层 `horizontal_wrapped` 才能
/// 在项与项之间换行（两段独立控件会被拆开，甚至整项伸出右缘）。
pub(super) fn legend_swatch(
    ui: &mut Ui,
    kind: SwatchKind,
    fill: Color32,
    color: Color32,
    text: &str,
) {
    let font = theme::meta_font();
    let swatch = 11.0;
    let gap = theme::GAP_XS;
    let text_width = ui.ctx().fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
            .size()
            .x
    });
    let height = ui
        .ctx()
        .fonts_mut(|fonts| fonts.row_height(&font))
        .max(swatch);
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(swatch + gap + text_width, height),
        Sense::hover(),
    );
    let swatch_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + swatch * 0.5, rect.center().y),
        egui::vec2(swatch, swatch),
    );
    let painter = ui.painter();
    match kind {
        SwatchKind::Filled => {
            painter.rect_filled(swatch_rect, 3.0, fill);
        }
        SwatchKind::Struck => {
            painter.line_segment(
                [
                    egui::pos2(swatch_rect.left() + 1.0, swatch_rect.bottom() - 1.0),
                    egui::pos2(swatch_rect.right() - 1.0, swatch_rect.top() + 1.0),
                ],
                egui::Stroke::new(1.5, color),
            );
        }
        SwatchKind::Plain => {
            painter.rect_stroke(
                swatch_rect,
                3.0,
                egui::Stroke::new(1.0, color),
                egui::StrokeKind::Inside,
            );
        }
    }
    painter.text(
        egui::pos2(rect.left() + swatch + gap, rect.center().y),
        egui::Align2::LEFT_CENTER,
        text,
        font,
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
}

/// `yyyymm` 前后挪若干个月。
pub(super) fn shift_month(month: i64, delta: i64) -> i64 {
    let year = month / 100;
    let index = year * 12 + (month % 100) - 1 + delta;
    index.div_euclid(12) * 100 + index.rem_euclid(12) + 1
}

/// `yyyymm` -> `2026 年 11 月`。
pub(super) fn month_label(month: i64, locale: Locale) -> String {
    ui_text(TrKey::DetailMonthLabel, locale)
        .replace("{year}", &(month / 100).to_string())
        .replace("{month}", &(month % 100).to_string())
}

/// 在线时刻表 → 详情 / 列集合的换算（纯逻辑，不碰库与网络）。
#[cfg(test)]
pub(super) mod online_train_tests {
    use super::*;
    use lltnet::OnlineStop;

    fn stop(station: &str, arrive: Option<&str>, depart: Option<&str>, day: i64) -> OnlineStop {
        OnlineStop {
            station: station.to_owned(),
            code: "V3472".to_owned(),
            arrive: arrive.map(str::to_owned),
            depart: depart.map(str::to_owned),
            dwell_min: None,
            day,
            day_text: String::new(),
        }
    }

    fn timetable() -> TrainTimetable {
        let mut middle = stop("南京", Some("01:09"), Some("01:17"), 2);
        middle.dwell_min = Some(8);
        TrainTimetable {
            train_no: "56000V347200".to_owned(),
            class_name: "快速".to_owned(),
            stops: vec![
                // 始发站：12306 不给到达时刻。
                stop("杭州", None, Some("19:09"), 1),
                middle,
                // 终到站：12306 不给发车时刻。
                stop("连云港东", Some("08:17"), None, 2),
            ],
        }
    }

    #[test]
    fn detail_fills_missing_terminus_times() {
        let date = Date::new(2026, 12, 10).unwrap();
        let detail = online_detail("V3472", date, &timetable());
        assert_eq!(detail.summary.index, ONLINE_TRAIN_INDEX);
        assert_eq!(detail.summary.code, "V3472");
        assert_eq!(detail.summary.kind, "快速");
        assert_eq!(detail.summary.first, "杭州");
        assert_eq!(detail.summary.last, "连云港东");
        assert_eq!(detail.summary.days, 2);
        // 在线数据只有一个日期，开行区间就写查询那一天。
        assert_eq!(detail.summary.date_from, ymd(date));
        assert_eq!(detail.summary.date_to, ymd(date));
        assert_eq!(detail.stops.len(), 3);
        // 首站到达 = 发车、终到发车 = 到达（本地数据就是这个口径），
        // 否则「用时」按 `arrive_min - depart_min` 会算成负的。
        assert_eq!(detail.stops[0].arrive, "19:09");
        assert_eq!(detail.stops[0].depart, "19:09");
        assert_eq!(detail.stops[2].depart, "08:17");
        assert_eq!(detail.stops[0].arrive_min, 19 * 60 + 9);
        assert_eq!(detail.stops[2].arrive_min, 1440 + 8 * 60 + 17);
        // 在线没有里程与站台。
        assert!(
            detail
                .stops
                .iter()
                .all(|stop| stop.km == 0 && stop.platform.is_empty())
        );
        assert_eq!(detail.stops[1].dwell_min, 8);
        assert_eq!(detail.stops[2].seq, 3);
    }

    #[test]
    fn detail_falls_back_to_the_queried_code() {
        let mut timetable = timetable();
        timetable.stops[1].code.clear();
        let detail = online_detail("v3472", Date::new(2026, 12, 10).unwrap(), &timetable);
        // 站名旁的「车次变化」标记只比 `display_train`：缺了就退回查询用的车次号。
        assert_eq!(detail.stops[1].display_train, "v3472");
        assert_eq!(detail.stops[0].display_train, "V3472");
    }

    /// 手上那份在线详情只能给同一趟车、同一天：12306 的时刻表是按日期查的。
    #[test]
    fn cached_detail_must_match_both_train_and_date() {
        let date = Date::new(2026, 12, 10).unwrap();
        let detail = online_detail("V3472", date, &timetable());
        let fresh = TrainLookup::default();
        // 车次页查过、后来本地命中被 `cancel` 掉的那份：还能拿来直接开详情。
        assert!(
            cached_online_detail(&fresh, &fresh, Some(&detail), "v3472", date).is_some(),
            "同一趟车、同一天：应当用手上那份"
        );
        // 换一天要重查，不能拿这天的停站冒充那天（在线结果只覆盖查询那一天）。
        assert!(
            cached_online_detail(
                &fresh,
                &fresh,
                Some(&detail),
                "V3472",
                Date::new(2026, 12, 11).unwrap()
            )
            .is_none()
        );
        // 换车次同理。
        assert!(cached_online_detail(&fresh, &fresh, Some(&detail), "V3473", date).is_none());
        // 什么都没有（刚点开站站补录行）→ `None`，该去问 12306。
        assert!(cached_online_detail(&fresh, &fresh, None, "V3472", date).is_none());
    }

    /// 停站表的列选择契约：本地照用户勾的来，在线过滤掉接口没有的列。
    #[test]
    fn stop_columns_drop_what_the_api_does_not_have() {
        use columns::StopColumn as Col;
        // 回归：本地车次必须照用户勾的画（之前把本地也传成 `None`，列设置看着像失效）。
        assert_eq!(
            stop_table_columns(false, Some(&[Col::Station, Col::Dwell])),
            Some(vec![Col::Station, Col::Dwell])
        );
        // 没勾过 → `None`，交回 `Col::auto(宽度)` 自动挑。
        assert_eq!(stop_table_columns(false, None), None);
        // 在线：里程 / 均速滤掉，保留用户顺序。
        assert_eq!(
            stop_table_columns(
                true,
                Some(&[Col::Km, Col::Arrive, Col::Day, Col::IntervalSpeed])
            ),
            Some(vec![Col::Arrive, Col::Day])
        );
        // 默认（用户没挑过）：在线那五列。
        assert_eq!(online_stop_columns(None), ONLINE_STOP_COLUMNS.to_vec());
        assert_eq!(
            online_stop_columns(Some(&[
                Col::Day,
                Col::Km,
                Col::Station,
                Col::Speed,
                Col::IntervalSpeed,
            ])),
            vec![Col::Day, Col::Station]
        );
        // 只挑了在线没有的列：回到默认，而不是画一张空表。
        assert_eq!(
            online_stop_columns(Some(&[Col::Km, Col::Speed, Col::IntervalSpeed])),
            ONLINE_STOP_COLUMNS.to_vec()
        );
    }

    fn collect_text(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.clone()),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_text(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 在给定的 context 里跑一帧列清单，返回画出来的文字与文字图元。
    fn show_columns(
        ctx: &egui::Context,
        picked: &mut Option<Vec<columns::StopColumn>>,
        all: &[columns::StopColumn],
        input: egui::RawInput,
    ) -> (Vec<String>, Vec<egui::epaint::TextShape>) {
        let mut output = ctx.run_ui(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(240.0, 600.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        column_list(
                            ui,
                            "test_columns",
                            picked,
                            Vec::new(),
                            all,
                            columns::StopColumn::spec,
                            true,
                        );
                    },
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 `TexturesDelta` 在 drop 时 panic。
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let labels = texts
            .iter()
            .map(|text| text.galley.text().to_owned())
            .collect();
        (labels, texts)
    }

    fn fresh_context() -> egui::Context {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        ctx
    }

    /// 点清单里某一列（位置取自上一帧的文字图元）。
    fn click_column(
        picked: &mut Option<Vec<columns::StopColumn>>,
        all: &[columns::StopColumn],
        label: &str,
    ) {
        let ctx = fresh_context();
        let (labels, texts) = show_columns(&ctx, picked, all, egui::RawInput::default());
        let row = texts
            .iter()
            .find(|text| text.galley.text() == label)
            .unwrap_or_else(|| panic!("列清单里没有「{label}」：{labels:?}"));
        let pos = row.visual_bounding_rect().center();
        let press = |pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let input = egui::RawInput {
            events: vec![egui::Event::PointerMoved(pos), press(true), press(false)],
            ..Default::default()
        };
        show_columns(&ctx, picked, all, input);
    }

    /// 回归：在线时刻表的列清单里不出现里程 / 累计均速 / 区间均速，本地那份也不被改。
    #[test]
    fn online_column_list_hides_columns_without_data() {
        use columns::StopColumn as Col;
        let mut picked = Some(vec![Col::Station, Col::Arrive, Col::Km, Col::Day]);
        let ctx = fresh_context();
        let (labels, _) = show_columns(
            &ctx,
            &mut picked,
            ONLINE_STOP_COLUMNS,
            egui::RawInput::default(),
        );
        assert!(
            labels.iter().any(|label| label == "车站"),
            "清单里应有车站：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "里程"),
            "在线没有里程，不该列出来：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "累计均速"),
            "在线没有累计均速，不该列出来：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "区间均速"),
            "在线没有区间均速，不该列出来：{labels:?}"
        );
        // 只是不列出来，用户为本地车次存的那份不能被改。
        assert_eq!(
            picked,
            Some(vec![Col::Station, Col::Arrive, Col::Km, Col::Day])
        );
    }

    /// 在线详情里改列：改的是能画的那几列，里程（本地才有）留在配置里。
    #[test]
    fn online_column_toggle_keeps_unavailable_columns() {
        use columns::StopColumn as Col;
        let mut picked = Some(vec![
            Col::Station,
            Col::Arrive,
            Col::Km,
            Col::Day,
            Col::Dwell,
        ]);
        click_column(&mut picked, ONLINE_STOP_COLUMNS, "停留");
        assert_eq!(
            picked,
            Some(vec![Col::Station, Col::Arrive, Col::Day, Col::Km])
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn month_shifts_across_year() {
        assert_eq!(shift_month(202612, 1), 202701);
        assert_eq!(shift_month(202601, -1), 202512);
        assert_eq!(shift_month(202611, 0), 202611);
        assert_eq!(shift_month(202601, 12), 202701);
    }

    #[test]
    fn plan_arrow_points_are_centered() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(30.0, 24.0));
        for next in [true, false] {
            let pts = plan_arrow_points(rect, next);
            let xs = pts.map(|p| p.x);
            let ys = pts.map(|p| p.y);
            let min_x = xs.into_iter().fold(f32::INFINITY, f32::min);
            let max_x = xs.into_iter().fold(f32::NEG_INFINITY, f32::max);
            let min_y = ys.into_iter().fold(f32::INFINITY, f32::min);
            let max_y = ys.into_iter().fold(f32::NEG_INFINITY, f32::max);
            assert!((min_x + max_x) * 0.5 - rect.center().x < 1e-4);
            assert!((min_y + max_y) * 0.5 - rect.center().y < 1e-4);
            let tip_x = if next { max_x } else { min_x };
            assert!(
                if next {
                    tip_x > rect.center().x
                } else {
                    tip_x < rect.center().x
                },
                "箭头尖端方向应随按钮朝向变化"
            );
        }
    }

    /// 桌面端与手机端一致：开行计划月历直接内嵌在杂项下方，不再只画一行入口等弹窗。
    #[test]
    fn desktop_extras_embeds_run_plan_calendar() {
        fn collect_text(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let render = |available: bool, width: f32| -> (Vec<String>, i64, f32) {
            let ctx = egui::Context::default();
            theme::install(&ctx, theme::Pointer::Mouse);
            let mut train = summary(20261101, 20261130);
            train.rule_index = Some(1);
            let rules = std::collections::HashMap::from([(
                1,
                TrainRule {
                    period: 7,
                    mask: 15,
                },
            )]);
            let mut month = 0;
            let mut link = None;
            let used_width = std::cell::Cell::new(0.0_f32);
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 520.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            let mut plan = RunPlan {
                                rules: &rules,
                                month: &mut month,
                                available,
                            };
                            extras_ui(
                                ui,
                                &train,
                                &TrainExtras::default(),
                                &[],
                                20261110,
                                &mut link,
                                &mut plan,
                            );
                            used_width.set(ui.min_rect().width());
                        },
                    );
                });
            });
            // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();
            let mut labels = Vec::new();
            for clipped in &output.shapes {
                collect_text(&clipped.shape, &mut labels);
            }
            (labels, month, used_width.get())
        };

        let (labels, month, used_width) = render(true, 520.0);
        assert_eq!(month, 202611, "月历应按查询日期落在 2026 年 11 月");
        assert!(
            used_width >= 520.0 - 0.5,
            "月历应铺满详情栏宽度：{used_width}"
        );
        assert!(
            labels.iter().any(|label| label == "开行计划"),
            "桌面杂项下方应直接画出开行计划月历：{labels:?}"
        );
        assert!(
            labels.iter().any(|label| label == "2026 年 11 月"),
            "月历抬头应直接显示月份：{labels:?}"
        );
        let plan_index = labels
            .iter()
            .position(|label| label == "开行计划")
            .expect("应画出开行计划标题");
        let window_index = labels
            .iter()
            .position(|label| label == "开行 2026-11-01 ~ 2026-11-30")
            .expect("开行区间应画在开行计划下方");
        assert!(
            window_index > plan_index,
            "开行区间应位于开行计划下方：{labels:?}"
        );
        assert!(
            !labels.iter().any(|label| label == "查看"),
            "桌面不该再保留「开行计划 查看」入口：{labels:?}"
        );

        let (labels, _, _) = render(false, 320.0);
        assert!(
            !labels.iter().any(|label| label == "开行计划"),
            "在线时刻表没有开行计划，不该画月历：{labels:?}"
        );
        assert!(
            !labels
                .iter()
                .any(|label| label == "开行 2026-11-01 ~ 2026-11-30"),
            "在线时刻表不画开行计划，也不画开行区间：{labels:?}"
        );
    }

    /// 英文开行计划图例在 347 点触摸宽度下必须按项换行，不能把「Queried date」裁到右缘外。
    #[test]
    fn run_plan_legend_wraps_inside_narrow_english_width() {
        fn collect_text(shape: &egui::Shape, out: &mut Vec<egui::epaint::TextShape>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.clone()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect_text(shape, out);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        i18n::install(&ctx, Locale::En, Locale::En);
        let mut train = summary(20261101, 20261130);
        train.rule_index = Some(1);
        let rules = std::collections::HashMap::from([(
            1,
            TrainRule {
                period: 7,
                mask: 15,
            },
        )]);
        let mut month = 0;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(347.0, 520.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        let mut plan = RunPlan {
                            rules: &rules,
                            month: &mut month,
                            available: true,
                        };
                        run_plan_ui(ui, &train, &mut plan, true, 20261110);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let find = |label: &str| {
            texts
                .iter()
                .find(|text| text.galley.text() == label)
                .unwrap_or_else(|| panic!("图例里没有「{label}」"))
        };
        let running = find("Running");
        let queried = find("Queried date");
        let right = queried.pos.x + queried.galley.size().x;
        assert!(
            right <= 347.0 + 0.5,
            "Queried date 右缘 {right:.1} 超出 347 点宽度"
        );
        assert!(
            queried.pos.y > running.pos.y + 4.0,
            "窄屏图例应换到下一行（Running y={}，Queried date y={}）",
            running.pos.y,
            queried.pos.y
        );
    }
}
