//! 详情里的停站表：行高估算（`StopRowPlan`）、换车 / 调向标记、速度列与表格本体。

use super::*;

/// 停站表的列描述：在 `columns::spec` 的自然宽度上再兜住当前语言表头的宽度。
///
/// 英文表头 `Section speed` / `Distance` 比中文 / 日文长，按正文数字宽度取的列宽
/// 会让表头被裁；这里按实际排出来的表头宽度补足（含左右内边距）。列多时整表
/// 变宽由外层两向滚动区承接，表头至少能读全。
fn stop_specs(
    ui: &Ui,
    custom: Option<&[columns::StopColumn]>,
    content_width: f32,
) -> Vec<columns::Spec<columns::StopColumn>> {
    let mut specs = table_specs(
        custom,
        columns::StopColumn::auto,
        columns::StopColumn::spec,
        content_width,
    );
    let head_font = egui::FontId::new(theme::FONT_META, fonts::bold_family());
    for spec in &mut specs {
        let head = i18n::tr(ui.ctx(), spec.head);
        let needed = text_width(ui, head, head_font.clone()) + theme::CELL_PAD_X * 2.0 + 1.0;
        spec.width = spec.width.max(needed);
    }
    specs
}

/// 停站表要占多宽：列比可用宽度窄时就是可用宽度（铺满），否则是各列自然宽度之和。
pub(super) fn stops_table_width(
    ui: &Ui,
    custom: Option<&[columns::StopColumn]>,
    content_width: f32,
) -> f32 {
    let specs = stop_specs(ui, custom, content_width);
    let (_, total) = column_widths(&specs, content_width, theme::CELL_GAP_X);
    total
}

/// 停站行上的两个小标记：从本站起换了车次、本站调向。
///
/// 桌面宽窗里并排画在站名后面（橙色 `→Z323`、绿色 `调向`，与深蓝站名区分）；站名旁边
/// 放不下时改成站名一行、标记一行（见 [`StopRowPlan`]）。两种排法都不新增列，
/// 表格宽度与列配置都不动。判断只比相邻停站的 `display_train`。
pub(super) struct StopBadges {
    /// 从本站起显示的车次；`None` = 本站没换车次。
    pub(super) switched: Option<String>,
    /// 本站是否调向。
    pub(super) turn: bool,
}

/// 每站的标记，和 `stops` 一一对应；没标记的那些行是 `None`（绝大多数）。
pub(super) fn stop_badges(stops: &[Stop]) -> Vec<Option<StopBadges>> {
    stops
        .iter()
        .enumerate()
        .map(|(index, stop)| {
            let switched = (index > 0 && stops[index - 1].display_train != stop.display_train)
                .then(|| stop.display_train.clone());
            (switched.is_some() || stop.is_turn).then_some(StopBadges {
                switched,
                turn: stop.is_turn,
            })
        })
        .collect()
}

impl StopBadges {
    /// 画出来要用的（文字, 悬停说明, 颜色）。
    pub(super) fn items(&self, ui: &Ui) -> Vec<(String, String, egui::Color32)> {
        let mut items = Vec::new();
        if let Some(train) = &self.switched {
            // 橙色：和站名的深蓝链接分开，语义同经由页的「换线」。
            items.push((
                format!("→{train}"),
                i18n::tr(ui.ctx(), TrKey::StopsSwitchedTrainTip).replace("{train}", train),
                ui.visuals().warn_fg_color,
            ));
        }
        if self.turn {
            items.push((
                i18n::tr(ui.ctx(), TrKey::StopsTurnBadge).to_owned(),
                i18n::tr(ui.ctx(), TrKey::StopsTurnTip).to_owned(),
                theme::turn_color(ui.visuals().dark_mode),
            ));
        }
        items
    }

    /// 并排时占的宽度（含每项后面的 `GAP_XS`）。
    pub(super) fn width(&self, ui: &Ui) -> f32 {
        let font = egui::FontId::proportional(theme::FONT_META);
        let mut width = 0.0;
        if let Some(train) = &self.switched {
            width += text_width(ui, &format!("→{train}"), font.clone()) + theme::GAP_XS;
        }
        if self.turn {
            width +=
                text_width(ui, i18n::tr(ui.ctx(), TrKey::StopsTurnBadge), font) + theme::GAP_XS;
        }
        width
    }
}

/// 站名列的可用文字宽度（列宽减掉左右单元格内边距）；没显示站名列时是 `None`。
pub(super) fn station_width(
    specs: &[columns::Spec<columns::StopColumn>],
    widths: &[f32],
) -> Option<f32> {
    let index = specs
        .iter()
        .position(|spec| spec.column == columns::StopColumn::Station)?;
    let width = widths.get(index).copied().unwrap_or(0.0);
    Some((width - 2.0 * theme::CELL_PAD_X).max(0.0))
}

/// 停站表每行的行高，以及标记跟站名并排还是换行。
///
/// 「并排放不下就换行」：站名的自然宽度加上标记之后还塞得进站名列，就照桌面宽窗的
/// 样子并排；塞不进（触摸屏 / 窄窗里站名列只有 76–88 点）就把标记挪到站名下面的
/// 一行里，那一行长出一条标记行的高度。否则站名会被标记挤成「齐齐…」。
///
/// 换行行里**只有站名和标记分两条**，其余列（时刻 / 里程 / 天数）照旧居中在上面
/// 那一条（`band`）里：站名与时刻仍然在同一条水平线上，只是这一行比別的行矮不了——
/// 标记占的是加高的那一条，不是把站名顶上去。
pub(super) struct StopRowPlan {
    /// 每行高度，和 `stops` 一一对应。
    pub(super) heights: Vec<f32>,
    /// 标记是否并排；`false` 时换行。
    pub(super) inline: Vec<bool>,
    /// 站名格的高度：普通行等于 `band`，长英文站名折行时更高，其余列仍居中在站名这一条里。
    pub(super) station_bands: Vec<f32>,
    /// 站名实际排了几行（1 = 不折行，沿用截断路径）。
    pub(super) station_lines: Vec<usize>,
}

impl StopRowPlan {
    pub(super) fn new(
        ui: &Ui,
        stops: &[Stop],
        badges: &[Option<StopBadges>],
        last_seq: Option<i64>,
        station_width: Option<f32>,
    ) -> Self {
        let band = theme::detail_row_height();
        let mut heights = vec![band; stops.len()];
        let mut inline = vec![true; stops.len()];
        let mut station_bands = vec![band; stops.len()];
        let mut station_lines = vec![1usize; stops.len()];
        // 没显示站名列就没有标记，也不用量宽度。
        let Some(station_width) = station_width else {
            return Self {
                heights,
                inline,
                station_bands,
                station_lines,
            };
        };
        // 标记行高：按字体量一行 `FONT_META` 文字，外加一点上下余量（主题给的下限兜底）。
        let meta_row = ui
            .ctx()
            .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_META)));
        let marker_line = (meta_row + theme::GAP_XS * 0.5).max(theme::detail_marker_line_height());
        let body_line = ui
            .ctx()
            .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_BODY)));
        let wrap_width = station_width.max(1.0);
        for (index, stop) in stops.iter().enumerate() {
            // 始发 / 终到站名是粗体，量宽度要用粗体字体，否则差出一点就误判换行。
            let terminal = stop.seq == 1 || Some(stop.seq) == last_seq;
            let name_family = if terminal {
                fonts::bold_family()
            } else {
                egui::FontFamily::Proportional
            };
            let name_font = egui::FontId::new(theme::FONT_BODY, name_family);
            let station = localized_station(ui, &stop.station);
            // 英文长站名按列宽折行（行高跟着加高），不再被省略号截成 `Shanghai Ho…`。
            let rows = ui
                .ctx()
                .fonts_mut(|fonts| {
                    fonts
                        .layout(
                            station.to_owned(),
                            name_font.clone(),
                            egui::Color32::PLACEHOLDER,
                            wrap_width,
                        )
                        .rows
                        .len()
                })
                .max(1);
            station_lines[index] = rows;
            station_bands[index] = band + (rows as f32 - 1.0) * body_line;
            heights[index] = station_bands[index];
            let Some(badge) = &badges[index] else {
                continue;
            };
            let needed = text_width(ui, station, name_font) + badge.width(ui);
            if needed > station_width {
                inline[index] = false;
                heights[index] = station_bands[index] + marker_line;
            }
        }
        Self {
            heights,
            inline,
            station_bands,
            station_lines,
        }
    }

    /// 表格内容高度（不含表头）：各行高度加行间距。
    pub(super) fn total(&self, spacing_y: f32) -> f32 {
        self.heights.iter().sum::<f32>() + self.heights.len() as f32 * spacing_y
    }
}

/// 停站表。
///
/// 列由「设置 → 表格列」决定（`custom = None` 时按宽度自动挑：窄屏先收起里程）。
/// 这里**只画表**、不自己建滚动区：窄屏整页由外层的两向滚动块管，宽屏右栏和桌面侧栏
/// 由调用方包一层 [`scrollable_table`]。`content_width` 是外层给的内容宽度，
/// 列比它宽时表格就按内容宽度画，横着滑。
/// 返回被点中的车站名（只有站名字形是入口，其余单元格不响应点击）。
pub(super) fn stops_table_ui(
    ui: &mut Ui,
    stops: &[Stop],
    custom: Option<&[columns::StopColumn]>,
    content_width: f32,
) -> Option<String> {
    use columns::StopColumn as Col;
    let specs: Vec<columns::Spec<Col>> = stop_specs(ui, custom, content_width);
    let spacing = theme::CELL_GAP_X;
    let (widths, _) = column_widths(&specs, content_width, spacing);
    let width = content_width;
    // 首站开车时刻：累计均速的起点（首站本身没有均速可言，显示 ---）。
    let origin_depart = stops.first().map(|stop| stop.depart_min).unwrap_or(0);
    let last_seq = stops.last().map(|stop| stop.seq);
    // 行高不再一律：标记挤不下时那一行要多出一条标记行（见 [`StopRowPlan`]）。
    // 先按自然列宽估一份给 `allocate_ui`，真正画之前再按拖动后的实际列宽算一次。
    let badges = stop_badges(stops);
    let estimate = StopRowPlan::new(ui, stops, &badges, last_seq, station_width(&specs, &widths));
    // 表头、每一行都比「内容高度」多一份行距（见 `theme::table_row_gap`）。
    let height =
        theme::detail_header_total() + estimate.total(theme::table_row_gap()) + theme::GAP_S;
    let mut clicked = None;
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        Layout::top_down(Align::Min),
        |ui| {
            let header_top = ui.cursor().top();
            let mut widths = table_widths(
                ui,
                "train_stops",
                &specs,
                widths,
                Col::key,
                column_viewport(ui),
            );
            apply_resize_drag(ui, "train_stops", &specs, &mut widths, Col::resizable);
            // 列宽拖过之后站名列能放下多少字会变，标记的排法跟着重算。
            let plan =
                StopRowPlan::new(ui, stops, &badges, last_seq, station_width(&specs, &widths));
            let active = table_active_column(ui, "train_stops");
            let table = exact_columns(
                TableBuilder::new(ui)
                    .id_salt("train_stops")
                    .striped(true)
                    .drag_to_scroll(egui::scroll_area::DragScroll::Never)
                    .auto_shrink([false, false])
                    .cell_layout(cell_layout()),
                &widths,
            );
            let mut edges: Vec<f32> = Vec::with_capacity(specs.len());
            let mut cells: Vec<egui::Rect> = Vec::with_capacity(specs.len());
            let mut first_row: Option<egui::Rect> = None;
            table
                .header(theme::detail_header_height(), |mut header| {
                    for (index, spec) in specs.iter().enumerate() {
                        header.col(|ui| {
                            edges.push(ui.max_rect().right());
                            cells.push(ui.max_rect());
                            cell_pad(ui, |ui| column_head(ui, spec, active == Some(index)));
                        });
                    }
                })
                .body(|mut body| {
                    // 整页内容宽度要跟着实际列宽走（用户可能把列拖宽），
                    // 否则窄屏整页的横向滚动区会把表格右边裁掉。
                    let drawn = body.widths();
                    let total =
                        drawn.iter().sum::<f32>() + spacing * drawn.len().saturating_sub(1) as f32;
                    remember_table_width(body.ui_mut(), "train_stops", total);
                    // 行高跟着列宽走（标记并排还是换行），用 `heterogeneous_rows` 交给
                    // 表格：逐行 `body.row` 会把不可见的行也画一遍（见 egui_extras
                    // `TableBody::row` 上的 ⚠️），这里只画可见行。
                    body.heterogeneous_rows(plan.heights.iter().copied(), |mut row| {
                        let index = row.index();
                        let stop = &stops[index];
                        // 始发站没有到达时刻（数据里是发车时刻的拷贝）、终到站没有出发时刻：
                        // 详情停站表把这两格留空，不再把同一个钟点重复写两遍。
                        let is_first = index == 0;
                        let is_last = index + 1 == stops.len();
                        // 换行行：站名与其余列留在上面那一条（`station_bands`）里，标记挂在多出来的
                        // 那条里，所以非站名列要把内容矩形收窄到上面那一条，否则会整格居中。
                        let station_band = plan.station_bands[index];
                        let wrap_station = plan.station_lines[index] > 1;
                        let band = (!plan.inline[index]).then_some(station_band);
                        // 不再按「第 N 天」画跨日分隔线：「天」列本身已经写明第几天，
                        // 那条横线在密集表格里只会和斑马纹、行分隔线抢注意力。
                        for spec in &specs {
                            row.col(|ui| {
                                let cell_band = match spec.column {
                                    Col::Station => None,
                                    _ => band,
                                };
                                cell_pad_band(ui, cell_band, |ui| match spec.column {
                                    Col::Station => {
                                        let is_terminal =
                                            stop.seq == 1 || Some(stop.seq) == last_seq;
                                        let station = localized_station(ui, &stop.station);
                                        let text = if is_terminal {
                                            bold(station)
                                        } else {
                                            RichText::new(station)
                                        };
                                        let tip = i18n::tr(ui.ctx(), TrKey::StopsDwellTip)
                                            .replace("{station}", station)
                                            .replace("{dwell}", &stop.dwell_min.to_string());
                                        // 车次切换 / 调向都只做车站名旁的小标记：
                                        // 不新增列，表格宽度与列配置都不变。
                                        let marks = badges[index]
                                            .as_ref()
                                            .map(|badge| badge.items(ui))
                                            .unwrap_or_default();
                                        let link = |ui: &mut Ui, clicked: &mut Option<String>| {
                                            let hit = if wrap_station {
                                                link_cell_wrapped(ui, text, tip)
                                            } else {
                                                link_cell(ui, text, tip)
                                            };
                                            if hit {
                                                *clicked = Some(stop.station.clone());
                                            }
                                        };
                                        if plan.inline[index] {
                                            // 并排：站名占掉标记之外的宽度（放得下才走这里）。
                                            // 不用 `ui.horizontal`：它按 `interact_size.y`（触摸 37 点）
                                            // 定高，比停站表行高（28 点）高；多出来的部分被 egui 往下推，
                                            // 站名就沉到格子下缘（见 gui/AGENTS.md）。这里和换行分支
                                            // 一样按 `station_band` 显式定高，站名与时刻才在同一条水平线上。
                                            if marks.is_empty() {
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(
                                                        ui.available_width().max(24.0),
                                                        station_band,
                                                    ),
                                                    cell_layout(),
                                                    |ui| link(ui, &mut clicked),
                                                );
                                            } else {
                                                egui::Sides::new()
                                                    .height(station_band)
                                                    .spacing(theme::GAP_XS)
                                                    .shrink_left()
                                                    .truncate()
                                                    .show(
                                                        ui,
                                                        |ui| link(ui, &mut clicked),
                                                        |ui| {
                                                            ui.spacing_mut().item_spacing.x =
                                                                theme::GAP_XS;
                                                            for (text, tip, color) in
                                                                marks.into_iter().rev()
                                                            {
                                                                ui.label(
                                                                    RichText::new(text)
                                                                        .color(color)
                                                                        .size(theme::FONT_META),
                                                                )
                                                                .on_hover_text(tip);
                                                            }
                                                        },
                                                    );
                                            }
                                        } else {
                                            // 换行：站名占上面那一条（与时刻同一水平线），
                                            // 标记占下面多出来的那一条。
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                                                let width = ui.available_width();
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(width, station_band),
                                                    cell_layout(),
                                                    |ui| link(ui, &mut clicked),
                                                );
                                                // 标记那条的高度 = 这一行比普通行多出来的部分。
                                                let rest = ui.available_height().max(0.0);
                                                ui.allocate_ui_with_layout(
                                                    egui::vec2(width, rest),
                                                    Layout::left_to_right(Align::Center),
                                                    |ui| {
                                                        ui.spacing_mut().item_spacing.x =
                                                            theme::GAP_XS;
                                                        for (text, tip, color) in marks {
                                                            ui.label(
                                                                RichText::new(text)
                                                                    .color(color)
                                                                    .size(theme::FONT_META),
                                                            )
                                                            .on_hover_text(tip);
                                                        }
                                                    },
                                                );
                                            });
                                        }
                                    }
                                    Col::Arrive => {
                                        if !is_first {
                                            ui.label(RichText::new(&stop.arrive).monospace());
                                        }
                                    }
                                    Col::Depart => {
                                        if !is_last {
                                            ui.label(RichText::new(&stop.depart).monospace());
                                        }
                                    }
                                    // 始发/终到没有停留：`---` 比「0 分」少一点误会。
                                    Col::Dwell => right_label(
                                        ui,
                                        dwell_text(stop.dwell_min, i18n::locale(ui.ctx())),
                                    ),
                                    Col::Km => right_label(ui, format!("{} km", stop.km)),
                                    Col::Day => right_label(
                                        ui,
                                        i18n::tr(ui.ctx(), TrKey::StopsDayText)
                                            .replace("{day}", &stop.day.to_string()),
                                    ),
                                    Col::Speed => right_label(
                                        ui,
                                        cumulative_speed_text(index, stop, origin_depart),
                                    ),
                                    Col::IntervalSpeed => {
                                        right_label(ui, interval_speed_text(index, stops))
                                    }
                                })
                            });
                        }
                        // 记第一行画出来的位置给分隔线用：只画可见行之后，滚下去时
                        // 第 1 行并不在眼前，任何一行都能当基准（行高逐行不同，
                        // 但表头顶是从第一行上沿反推的，位置照样准）。
                        if first_row.is_none() {
                            first_row = Some(row.response().rect);
                        }
                    });
                });
            table_header_drag(ui, "train_stops", &specs, &cells, Col::key, Col::resizable);
            table_resize_handles(
                ui,
                "train_stops",
                &specs,
                &mut widths,
                TableGeometry {
                    edges: &edges,
                    first_row,
                    header_height: theme::detail_header_total(),
                },
                Col::resizable,
            );
            paint_header_line(ui, header_top, theme::detail_header_total());
        },
    );
    clicked
}

/// 停留时长：始发/终到站没有意义，显示 `---`。
pub(super) fn dwell_text(dwell_min: i64, locale: Locale) -> String {
    if dwell_min > 0 {
        ui_text(TrKey::StopsDwellMinutes, locale).replace("{minutes}", &dwell_min.to_string())
    } else {
        "---".to_owned()
    }
}

/// 累计均速：本站里程 ÷ 从始发开车到本站到达的时间。
///
/// 首站（`index == 0`）没有区间可言，按约定显示 `---`；里程或时间算不出正数时同样。
pub(super) fn cumulative_speed_text(index: usize, stop: &Stop, origin_depart: i64) -> String {
    if index == 0 || stop.km <= 0 {
        return "---".to_owned();
    }
    let minutes = stop.arrive_min - origin_depart;
    if minutes <= 0 {
        return "---".to_owned();
    }
    let speed = stop.km as f64 * 60.0 / minutes as f64;
    format!("{speed:.0} km/h")
}

/// 区间均速：与上一站之间的里程 ÷（上一站开车 → 本站到达）。
///
/// 与累计均速统一四舍五入（常州 39 km / 27 min 显示 87，原版截断显示 86）。
/// 首站没有上一站，显示 `---`；里程或时间算不出正数时同样。
pub(super) fn interval_speed_text(index: usize, stops: &[Stop]) -> String {
    if index == 0 {
        return "---".to_owned();
    }
    let (Some(previous), Some(stop)) = (
        index.checked_sub(1).and_then(|i| stops.get(i)),
        stops.get(index),
    ) else {
        return "---".to_owned();
    };
    let km = stop.km - previous.km;
    let minutes = stop.arrive_min - previous.depart_min;
    if km <= 0 || minutes <= 0 {
        return "---".to_owned();
    }
    let speed = km as f64 * 60.0 / minutes as f64;
    format!("{speed:.0} km/h")
}

#[cfg(test)]
pub(super) mod stops_table_tests {
    use super::*;

    fn stop(seq: i64, station: &str, time: &str) -> Stop {
        Stop {
            seq,
            station: station.to_owned(),
            station_index: seq,
            display_train: "G1".to_owned(),
            platform: String::new(),
            is_turn: false,
            arrive: time.to_owned(),
            depart: time.to_owned(),
            dwell_min: 2,
            km: seq * 100,
            day: 1,
            arrive_min: 300 + seq * 60,
            depart_min: 300 + seq * 60,
        }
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

    /// 详情停站表：首站到达、末站出发留空，其余时刻照常画。
    #[test]
    fn origin_arrival_and_terminus_departure_are_hidden() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut stops = vec![
            stop(1, "北京南", "05:50"),
            stop(2, "天津南", "06:10"),
            stop(3, "上海虹桥", "06:35"),
        ];
        stops[0].depart = "05:56".to_owned();
        stops[1].arrive = "06:10".to_owned();
        stops[1].depart = "06:12".to_owned();
        stops[2].arrive = "06:30".to_owned();
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 200.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stops_table_ui(ui, &stops, None, 520.0);
                    },
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let has = |value: &str| texts.iter().any(|text| text.galley.text() == value);
        assert!(!has("05:50"), "首站到达时刻应隐去");
        assert!(has("05:56"), "首站出发时刻仍应显示");
        assert!(has("06:30"), "末站到达时刻仍应显示");
        assert!(!has("06:35"), "末站出发时刻应隐去");
    }

    /// 停站表按数据语言显示站名，但点击回传的仍是 canonical 站名。
    #[test]
    fn station_names_follow_data_locale() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        i18n::install(&ctx, Locale::En, Locale::En);
        let stops = vec![stop(1, "北京南", "05:50"), stop(2, "上海虹桥", "06:30")];
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 200.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stops_table_ui(ui, &stops, None, 520.0);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let has = |value: &str| texts.iter().any(|text| text.galley.text() == value);
        assert!(has("Beijing South"), "英文数据语言应显示 Beijing South");
        assert!(
            has("Shanghai Hongqiao"),
            "英文数据语言应显示 Shanghai Hongqiao"
        );
        assert!(!has("北京南"), "显示层不应再出现中文原名");
    }

    /// 站名与时刻必须落在同一条水平线上。并排分支以前套 `ui.horizontal`，它按
    /// `interact_size.y`（触摸 37 点）定高、比停站表行高（28 点）高，多出来的
    /// 部分被 egui 往下推，站名就沉到格子下缘。两种指针各量一次，防再犯。
    #[test]
    fn station_and_time_centers_align() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let stops = vec![stop(1, "乔庄东", "05:56"), stop(2, "齐齐哈尔", "06:30")];
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(520.0, 200.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            stops_table_ui(ui, &stops, None, 520.0);
                        },
                    );
                });
            });
            // 字体纹理增量必须被消费掉，否则 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();

            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_text(&clipped.shape, &mut texts);
            }
            let center = |name: &str| -> f32 {
                let text = texts
                    .iter()
                    .find(|text| text.galley.text() == name)
                    .unwrap_or_else(|| panic!("{pointer:?}: 没画出 {name}"));
                text.pos.y + text.galley.rect.height() * 0.5
            };
            let station = center("乔庄东");
            let time = center("05:56");
            assert!(
                (station - time).abs() < 0.5,
                "{pointer:?}: 站名中心 {station}、时刻中心 {time}，应当在同一条水平线上"
            );
        }
    }

    fn timed_stop(seq: i64, station: &str, km: i64, arrive_min: i64, depart_min: i64) -> Stop {
        Stop {
            seq,
            station: station.to_owned(),
            station_index: seq,
            display_train: "V1332".to_owned(),
            platform: String::new(),
            is_turn: false,
            arrive: format!("{:02}:{:02}", arrive_min / 60 % 24, arrive_min % 60),
            depart: format!("{:02}:{:02}", depart_min / 60 % 24, depart_min % 60),
            dwell_min: depart_min - arrive_min,
            km,
            day: 1,
            arrive_min,
            depart_min,
        }
    }

    /// V1332/V1333 昆山 → 苏州 → 无锡 → 常州：累计均速走始发，区间均速走上一站开车。
    fn v1332_stops() -> Vec<Stop> {
        vec![
            timed_stop(1, "昆山", 0, 1160, 1160),
            timed_stop(2, "苏州", 35, 1184, 1199),
            timed_stop(3, "无锡", 77, 1227, 1230),
            timed_stop(4, "常州", 116, 1257, 1260),
        ]
    }

    #[test]
    fn old_stop_config_gets_interval_speed_after_speed() {
        let keys = |items: &[&str]| -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        };
        assert_eq!(
            restore_stop_columns(&keys(&["station", "speed", "arrive"])),
            vec![
                columns::StopColumn::Station,
                columns::StopColumn::Speed,
                columns::StopColumn::IntervalSpeed,
                columns::StopColumn::Arrive,
            ]
        );
        // 没勾均速的配置不动。
        assert_eq!(
            restore_stop_columns(&keys(&["station", "arrive"])),
            vec![columns::StopColumn::Station, columns::StopColumn::Arrive]
        );
        // 已经有区间均速的保持原顺序。
        assert_eq!(
            restore_stop_columns(&keys(&["interval_speed", "speed"])),
            vec![
                columns::StopColumn::IntervalSpeed,
                columns::StopColumn::Speed,
            ]
        );
    }

    #[test]
    fn cumulative_and_interval_speed_use_their_own_definitions() {
        let stops = v1332_stops();
        let origin_depart = stops[0].depart_min;
        // 累计：始发开车 → 本站到达，含中间停站。
        assert_eq!(cumulative_speed_text(0, &stops[0], origin_depart), "---");
        assert_eq!(
            cumulative_speed_text(2, &stops[2], origin_depart),
            "69 km/h"
        );
        // 区间：上一站开车 → 本站到达，四舍五入与累计均速一致。
        assert_eq!(interval_speed_text(0, &stops), "---");
        assert_eq!(interval_speed_text(1, &stops), "88 km/h");
        assert_eq!(interval_speed_text(2, &stops), "90 km/h");
        assert_eq!(interval_speed_text(3, &stops), "87 km/h");
    }

    #[test]
    fn speed_columns_render_both_headers_and_values() {
        use columns::StopColumn as Col;
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let stops = v1332_stops();
        let picked = [Col::Station, Col::Speed, Col::IntervalSpeed];
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 200.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stops_table_ui(ui, &stops, Some(&picked), 520.0);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let has = |value: &str| texts.iter().any(|text| text.galley.text() == value);
        // 各速度数值已在纯函数用例里验过，这里只确认两列分别接到了自己的公式。
        assert!(has("累计均速"), "应画出累计均速表头");
        assert!(has("区间均速"), "应画出区间均速表头");
        assert!(has("69 km/h"), "无锡行应显示累计均速 69 km/h");
        assert!(has("88 km/h"), "苏州行应显示区间均速 88 km/h");
    }

    /// 英文停站表：长站名在列宽内折行（不再省略号截断），行高由 `StopRowPlan` 加高。
    #[test]
    fn english_station_name_wraps_instead_of_ellipsis() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        i18n::install(&ctx, Locale::En, Locale::En);
        let stops = vec![stop(1, "北京南", "05:50"), stop(2, "上海虹桥", "06:30")];
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(300.0, 240.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        stops_table_ui(ui, &stops, None, 300.0);
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let station = texts
            .iter()
            .find(|text| text.galley.text().starts_with("Shanghai Hongqiao"))
            .expect("应画出英文站名");
        assert!(
            station.galley.rows.len() > 1,
            "300 点宽下 Shanghai Hongqiao 应折成两行：rows={} text={:?}",
            station.galley.rows.len(),
            station.galley.text()
        );
        assert!(
            !station.galley.text().contains('…'),
            "折行路径不该再被截成省略号：{:?}",
            station.galley.text()
        );
    }

    /// 英文表头（Section speed / Distance）要按表头实际宽度把列补足，不被裁切。
    #[test]
    fn english_stop_headers_fit_their_columns() {
        use columns::StopColumn as Col;
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        i18n::install(&ctx, Locale::En, Locale::En);
        let picked = [Col::Station, Col::Km, Col::Speed, Col::IntervalSpeed];
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let specs = stop_specs(ui, Some(&picked), 320.0);
                for spec in &specs {
                    let head = i18n::tr(ui.ctx(), spec.head);
                    let font = egui::FontId::new(theme::FONT_META, fonts::bold_family());
                    let needed = text_width(ui, head, font) + theme::CELL_PAD_X * 2.0;
                    assert!(
                        spec.width + 0.5 >= needed,
                        "表头「{head}」需要 {needed:.1} 点，列宽只有 {:.1}",
                        spec.width
                    );
                }
            });
        });
        output.textures_delta.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn badges_mark_train_switch_and_turn_only() {
        let stops = vec![
            stop(1, "北京", "Z322", false),
            stop(2, "天津", "Z322", true),
            stop(3, "济南", "Z323", false),
            stop(4, "南京", "Z323", false),
        ];
        let badges = stop_badges(&stops);
        // 首站不可能是「换车次」；调向是独立标记。
        assert!(badges[0].is_none());
        let turn = badges[1].as_ref().expect("调向站要有标记");
        assert!(turn.turn && turn.switched.is_none());
        // 车次变化标在新车次的第一个站，只比相邻停站。
        let switched = badges[2].as_ref().expect("换车次的站要有标记");
        assert_eq!(switched.switched.as_deref(), Some("Z323"));
        assert!(!switched.turn);
        assert!(badges[3].is_none());
    }
}
