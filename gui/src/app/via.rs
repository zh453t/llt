//! 详情里的经由：并线表格（`via_table_ui`）、图例、桌面弹窗与触屏整页。

use super::*;

/// 把 `京包张包段/包西线` 拆成线路集合。
pub(super) fn line_set(line: &str) -> std::collections::HashSet<&str> {
    line.split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// 显示里程列时，线路列至少要留出的可用宽度。
///
/// 不再用固定屏宽阈值（360 会把 347 点手机直接挡掉里程列）：按当前语言的站名列宽
/// 实算，扣掉站名与里程列后线路列仍有 `96` 点就显示里程列；窄到放不下才收起它。
const VIA_LINE_MIN_WIDTH: f32 = 96.0;

/// 经由表里一行线路名的显示文本：跨线站（`A/B`）按 `/` 拆成多行，
/// 每条原子线路名按数据语言翻译。单条长线路名再由 [`egui::Label::wrap`] 在列宽内换行。
fn via_line_text(locale: Locale, raw: &str) -> String {
    if raw.contains('/') {
        let joined = raw
            .split('/')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .map(|segment| llt_i18n::data::line(locale, segment))
            .collect::<Vec<_>>()
            .join("\n");
        if !joined.is_empty() {
            return joined;
        }
    }
    llt_i18n::data::line_display_text(locale, raw)
}

/// 经由表：站点 / 线路 / 里程。
///
/// 三种标记互不干扰：
/// - 停站：本站是车次的办客停站，站名用强调色；
/// - 换线：与上一行不是同一条线路，线路名用警示色；
/// - 非办客点（线路所 / 信号所 / 未收录站点）：弱化斜体，勾上「只看车站」后隐藏。
pub(super) fn via_table_ui(
    ui: &mut Ui,
    via: &[ViaPoint],
    stations_only: bool,
    stops: &[Stop],
    id: i64,
    max_height: f32,
    salt: &'static str,
) {
    let stop_names: std::collections::HashSet<&str> =
        stops.iter().map(|stop| stop.station.as_str()).collect();
    let data_locale = i18n::data_locale(ui.ctx());

    // 过滤后仍然按原始顺序显示，换线判断基于「上一行显示的点」，
    // 这样隐藏线路所之后，新线路的首个可见站依然会被标出来。
    let shown: Vec<&ViaPoint> = via
        .iter()
        .filter(|point| !stations_only || point.is_station)
        .collect();

    let width = ui.available_width();
    let pad2 = theme::CELL_PAD_X * 2.0;
    // 英文站名比中日文长：多分一点给站名列，不够的长站名在格内折行而不是省略号截断。
    let station_width = match data_locale {
        Locale::En => (width * 0.40).clamp(120.0, 180.0),
        _ => (width * 0.32).clamp(96.0, 132.0),
    } + pad2;
    let km_width = 76.0 + pad2;
    let show_km = width - station_width - km_width >= VIA_LINE_MIN_WIDTH;
    let line_width =
        (width - station_width - if show_km { km_width } else { 0.0 }).max(VIA_LINE_MIN_WIDTH);
    let station_wrap = (station_width - pad2).max(1.0);
    let line_wrap = (line_width - pad2).max(1.0);
    let line_texts: Vec<String> = shown
        .iter()
        .map(|point| via_line_text(data_locale, &point.line))
        .collect();
    let header_top = ui.cursor().top();
    // max_height 是「表头 + 表体」的总高度；max_scroll_height 只约束表体。
    let pitch = theme::detail_row_height() + theme::table_row_gap();
    // 多出来的那一条到底多高由字体决定，别写死「字号 + 常数」。
    let line_height = ui
        .ctx()
        .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_BODY)));
    let row_height = theme::detail_row_height();
    let body_font = egui::FontId::proportional(theme::FONT_BODY);
    // 行高预先按列宽量好：跨线名按 `/` 分行、单条长线路名与英文长站名再按列宽折行，
    // 行高按最多的那格加高，交给 `heterogeneous_rows` 只画可见行。
    let heights: Vec<f32> = shown
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let station_text = llt_i18n::data::place(data_locale, &point.station);
            let (line_rows, station_rows) = ui.ctx().fonts_mut(|fonts| {
                let line_rows = fonts
                    .layout(
                        line_texts[index].clone(),
                        body_font.clone(),
                        egui::Color32::PLACEHOLDER,
                        line_wrap,
                    )
                    .rows
                    .len();
                let station_rows = fonts
                    .layout(
                        station_text.to_owned(),
                        body_font.clone(),
                        egui::Color32::PLACEHOLDER,
                        station_wrap,
                    )
                    .rows
                    .len();
                (line_rows, station_rows)
            });
            via_rows_height(line_rows.max(station_rows), row_height, line_height)
        })
        .collect();
    let body_max = (max_height - theme::detail_header_total()).max(pitch);
    let mut table = TableBuilder::new(ui)
        .id_salt(("via_table", id, salt, width.round() as i32))
        .striped(true)
        .auto_shrink([false, false])
        .min_scrolled_height(0.0)
        .max_scroll_height(body_max)
        .cell_layout(cell_layout())
        .column(Column::exact(station_width))
        .column(Column::exact(line_width));
    if show_km {
        table = table.column(Column::exact(km_width));
    }

    table
        .header(theme::detail_header_height(), |mut header| {
            header.col(|ui| {
                cell_pad(ui, |ui| {
                    table_head(ui, i18n::tr(ui.ctx(), TrKey::ViaHeaderStation))
                })
            });
            header.col(|ui| {
                cell_pad(ui, |ui| {
                    table_head(ui, i18n::tr(ui.ctx(), TrKey::ViaHeaderLine))
                })
            });
            if show_km {
                header.col(|ui| {
                    cell_pad(ui, |ui| {
                        table_head_right(ui, i18n::tr(ui.ctx(), TrKey::ViaHeaderKm))
                    })
                });
            }
        })
        .body(|body| {
            let draw = |mut row: egui_extras::TableRow<'_, '_>, index: usize| {
                let point = shown[index];
                let is_stop = stop_names.contains(point.station.as_str());
                // 跨线站的线路名会写成 `京包张包段/包西线`（两条线共用本站）。
                // 因此换线 = 当前线路集合里有上一行没有的线路；这样
                // 「A」→「A/B」会标在共用站，「A/B」→「B」则不会重复标。
                let current = line_set(&point.line);
                let new_lines: Vec<&str> = if index == 0 {
                    Vec::new()
                } else {
                    let previous = line_set(&shown[index - 1].line);
                    current
                        .iter()
                        .filter(|line| !previous.contains(*line))
                        .copied()
                        .collect()
                };
                let changed = !new_lines.is_empty();

                row.col(|ui| {
                    cell_pad(ui, |ui| {
                        let station = llt_i18n::data::place(data_locale, &point.station);
                        let text = RichText::new(station);
                        let text = if !point.is_station {
                            text.weak().italics()
                        } else if is_stop {
                            text.color(ui.visuals().hyperlink_color)
                        } else {
                            text
                        };
                        // 长站名在列宽内折行，不再截成 `Dujakan Blo…`；行高已按折行数加高。
                        ui.add(egui::Label::new(text).wrap())
                            .on_hover_text(if point.is_station {
                                if is_stop {
                                    i18n::tr(ui.ctx(), TrKey::ViaStopHere)
                                } else {
                                    i18n::tr(ui.ctx(), TrKey::ViaPassThrough)
                                }
                            } else {
                                i18n::tr(ui.ctx(), TrKey::ViaNonPassengerTip)
                            });
                    })
                });
                row.col(|ui| {
                    cell_pad(ui, |ui| {
                        let warn = ui.visuals().warn_fg_color;
                        let tip = if changed {
                            let lines = new_lines
                                .iter()
                                .map(|line| llt_i18n::data::line(data_locale, line))
                                .collect::<Vec<_>>()
                                .join(" / ");
                            i18n::tr(ui.ctx(), TrKey::ViaEnterLine).replace("{lines}", &lines)
                        } else {
                            llt_i18n::data::line_display_text(data_locale, &point.line)
                        };
                        // 跨线站用换行符拆成多行、单条长线路名按列宽折行；两种都
                        // 按同一条路径排版，行数已在上面的 `heights` 里量好。
                        let mut text = RichText::new(line_texts[index].as_str());
                        if changed {
                            text = text.color(warn);
                        }
                        ui.add(egui::Label::new(text).wrap()).on_hover_text(tip);
                    })
                });
                if show_km {
                    row.col(|ui| {
                        cell_pad(ui, |ui| {
                            right_label(ui, format!("{} km", point.km));
                        })
                    });
                }
            };
            // 行高已经按实际折行数算好，照样交给 `heterogeneous_rows`：
            // 它和 `rows` 一样只画可见行，逐个 `body.row` 才会把每一行都画一遍。
            body.heterogeneous_rows(heights.iter().copied(), |row| {
                let index = row.index();
                draw(row, index);
            });
        });
    paint_header_line(ui, header_top, theme::detail_header_total());
}

/// 经由表的行高：线路名按 `/` 拆成多行的那一行要高一点。
///
/// 多出来的每一条是一行正文的高度（`line_height`），由字体算、不写死。
#[cfg(test)]
pub(super) fn via_row_height(line: &str, row_height: f32, line_height: f32) -> f32 {
    let segments = line
        .split('/')
        .filter(|segment| !segment.trim().is_empty())
        .count();
    via_rows_height(segments, row_height, line_height)
}

/// 按实际排版行数算行高：每多一行加一条正文高度（至少按一行算）。
pub(super) fn via_rows_height(rows: usize, row_height: f32, line_height: f32) -> f32 {
    let rows = rows.max(1);
    row_height + (rows as f32 - 1.0) * line_height
}

/// 经由图例三项的文案与悬停说明，颜色按顺序取「停站（蓝）/ 换线（橙）/ 非办客（灰）」。
///
/// 不只线路所：数据里没有收录、或不办理客运的车站都会落到第三类，
/// 所以图例用「非办客」而不是具体的「线路所」。
///
/// 文案放这里而不是直接写在 [`via_legend_ui`] 里，是因为 [`via_legend_width`] 要按
/// 同一份文案量宽度——抬头把图例并进同一行时靠它定宽，两处写成两份就会对不上。
fn via_legend_items(ui: &Ui) -> [(&'static str, &'static str); 3] {
    let ctx = ui.ctx();
    [
        (
            i18n::tr(ctx, TrKey::ViaLegendStop),
            i18n::tr(ctx, TrKey::ViaLegendStopTip),
        ),
        (
            i18n::tr(ctx, TrKey::ViaLegendChange),
            i18n::tr(ctx, TrKey::ViaLegendChangeTip),
        ),
        (
            i18n::tr(ctx, TrKey::ViaLegendNonPassenger),
            i18n::tr(ctx, TrKey::ViaLegendNonPassengerTip),
        ),
    ]
}

/// 图例项里圆点与文字之间的间距（[`via_legend_width`] 要和它一致）。
pub(super) const LEGEND_DOT_GAP: f32 = 3.0;

/// 经由的图例：圆点颜色和表格一一对应，文字保持常规颜色。
pub(super) fn via_legend_ui(ui: &mut Ui) {
    let colors = [
        ui.visuals().hyperlink_color,
        ui.visuals().warn_fg_color,
        ui.visuals().weak_text_color(),
    ];
    for (color, (label, tip)) in colors.into_iter().zip(via_legend_items(ui)) {
        legend_item(ui, color, label, tip);
    }
}

/// 图例的自然宽度，给拿它并进抬头的布局定宽用。
///
/// 与 [`legend_item`] 一一对应：每项是「圆点 + 点后间距 + 文字」一个控件，
/// 项与项之间按 [`theme::GAP_XS`] 排；再多留一份 [`theme::GAP_XS`] 当取整余量
/// ——宽度只能多不能少，少了最后一项「非办客」会挤出定宽、压到旁边的「只看车站」。
/// `legend_width_matches_rendered_legend` 拿着实际排出来的宽度守这一点。
pub(super) fn via_legend_width(ui: &Ui) -> f32 {
    let dot = theme::dot_diameter(theme::FONT_META);
    let font = theme::meta_font();
    let legend = via_legend_items(ui);
    let items: f32 = legend
        .iter()
        .map(|(label, _)| dot + LEGEND_DOT_GAP + text_width(ui, label, font.clone()))
        .sum();
    items + theme::GAP_XS * legend.len().saturating_sub(1) as f32 + theme::GAP_XS
}

/// 经由页「只看车站」复选框的预留宽度（勾选框 + 文字 + 余量）。
pub(super) fn via_stations_only_reserve(ui: &Ui) -> f32 {
    let label = i18n::tr(ui.ctx(), TrKey::ViaStationsOnly);
    (text_width(ui, label, theme::meta_font()) + 48.0).max(104.0)
}

/// 经由抬头左块（「返回 / 关闭」按钮 + 经由 + 车次 + 路由）的自然宽度。
///
/// 左块的 `item_spacing.x` 被置 0、间距全由显式的 `add_space` 给，所以这里把同一串
/// 间距照抄一遍：它和 [`via_legend_width`] 相加，决定图例能不能并进抬头这一行。
pub(super) fn via_head_width(ui: &Ui, detail: &TrainDetail, compact: bool, touch: bool) -> f32 {
    let button = text_width(
        ui,
        if compact {
            i18n::tr(ui.ctx(), TrKey::ViaBack)
        } else {
            i18n::tr(ui.ctx(), TrKey::ViaClose)
        },
        egui::FontId::proportional(theme::FONT_BODY),
    ) + 2.0 * ui.spacing().button_padding.x;
    let code = egui::FontId::new(theme::FONT_BODY, fonts::bold_family());
    let mut width = button.max(56.0) + theme::GAP_S;
    if touch {
        width += text_width(ui, &detail.summary.code, code);
    } else {
        width += text_width(
            ui,
            i18n::tr(ui.ctx(), TrKey::ViaTitle),
            egui::FontId::new(theme::FONT_SECTION, fonts::bold_family()),
        ) + theme::GAP_S;
        width += text_width(ui, &detail.summary.code, code) + theme::GAP_XS;
        let route = localized_route_text(ui, &detail.summary.first, &detail.summary.last);
        width += text_width(ui, &route, theme::meta_font());
    }
    width
}

/// 一个图例项：圆点 + 文字作为**单个控件**排版。
///
/// 以前包一层 `ui.horizontal`，放进 `horizontal_wrapped` 时子 UI 仍按整行占位，
/// 英文长图例不会按项换行而是伸出右缘。单控件由 `horizontal_wrapped` 直接按项折行，
/// 也不会把「Non-passenger」拆开。
pub(super) fn legend_item(ui: &mut Ui, color: Color32, label: &str, tip: &str) {
    let dot = theme::dot_diameter(theme::FONT_META);
    let font = theme::meta_font();
    let width = dot + LEGEND_DOT_GAP + text_width(ui, label, font.clone());
    let height = ui.ctx().fonts_mut(|fonts| fonts.row_height(&font)).max(dot);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), Sense::hover());
    paint_status_dot(
        ui.painter(),
        egui::pos2(rect.left() + dot * 0.5, rect.center().y),
        dot,
        true,
        color,
    );
    ui.painter().text(
        egui::pos2(rect.left() + dot + LEGEND_DOT_GAP, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        ui.visuals().text_color(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), label));
    response.on_hover_text(tip);
}

/// 折叠标题的三角箭头（不依赖字体里的几何符号）。
pub(super) fn collapse_arrow(ui: &mut Ui, open: bool, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 18.0), Sense::hover());
    paint_collapse_arrow(ui, rect, open, color);
}

/// 在 `rect` 里画折叠三角（`open` 朝下、否则朝右），不分配空间。
pub(super) fn paint_collapse_arrow(ui: &Ui, rect: egui::Rect, open: bool, color: Color32) {
    let center = rect.center();
    let radius = 3.5;
    let points = if open {
        vec![
            egui::pos2(center.x - radius, center.y - radius * 0.55),
            egui::pos2(center.x + radius, center.y - radius * 0.55),
            egui::pos2(center.x, center.y + radius * 0.9),
        ]
    } else {
        vec![
            egui::pos2(center.x - radius * 0.55, center.y - radius),
            egui::pos2(center.x - radius * 0.55, center.y + radius),
            egui::pos2(center.x + radius * 0.9, center.y),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
}

/// 经由入口的一行摘要：`61 途经点 · 1463 km`。
///
/// 只写这两项：点数、里程在经由页里能数出来，但入口收起时它们是最有用的两个量；
/// 「车站 N」就省了——那要看「只看车站」勾上以后的条数，和入口无关。
pub(super) fn via_entry_summary(via: &[ViaPoint], locale: Locale) -> String {
    let total = via.last().map(|point| point.km).unwrap_or(0);
    ui_text(TrKey::ViaEntrySummary, locale)
        .replace("{count}", &via.len().to_string())
        .replace("{total}", &total.to_string())
}

/// 量一行文字的宽度（不换行、不截断），用来给固定宽的格子定宽。
pub(super) fn text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.ctx().fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
            .size()
            .x
    })
}

/// 窄屏时停站表上方的经由入口：整条可点，打开独立经由页。
///
/// 行高、悬停底色、上下两条细线都在 `entry_bar_ui` 里，和宽屏那条「经由」
/// 入口用的是同一个格子。调用方前后只要各留 `GAP_S`，**不要**再补 `ui.separator()`
/// ——那样会变成两条线，且入口看上去离上面的细线远、离下面的近。
pub(super) fn via_page_trigger(ui: &mut Ui, via: &[ViaPoint], open: &mut bool) {
    if via.is_empty() {
        return;
    }
    let summary = via_entry_summary(via, i18n::locale(ui.ctx()));
    let entries = [Entry {
        id: "via-page",
        title: i18n::tr(ui.ctx(), TrKey::ViaTitle),
        summary: &summary,
        hint: i18n::tr(ui.ctx(), TrKey::ViaView),
        arrow: None,
        hover: i18n::tr(ui.ctx(), TrKey::ViaOpenPage),
    }];
    if entry_bar_ui(ui, &entries).is_some() {
        *open = true;
    }
}

/// 经由页内容：抬头（返回 / 关闭 + 车次 + 路由 + 只看车站 + 图例）与经由表。
///
/// 触屏整页（[`LltApp::via_touch_page_ui`]）和桌面的居中弹窗共用这一份，
/// 调用方负责定尺寸 / 画容器；返回值表示点了返回 / 关闭。
///
/// 抬头只占一行：「返回 / 关闭 + 经由 + 车次 + 路由」在左，「图例 + 只看车站」在右
/// （`via_head_width` 量出左块、`via_legend_width` 量出图例，放不下才让图例另起一行）。
/// 图例以前固定单占一行，32 点的控件行高加行距白白吃掉表格将近一行的高度。
pub(super) fn via_page_content_ui(
    ui: &mut Ui,
    detail: &TrainDetail,
    via: &[ViaPoint],
    stations_only: &mut bool,
    compact: bool,
    touch: bool,
) -> bool {
    let mut close = false;
    // 抬头只有一行：左边 `返回 经由 车次 路由`，右边 `图例 + 只看车站`。
    // 图例三项加起来一百多点宽，抬头右半本来就空着，单独占一行只是把表格
    // 往下压一行（32 点行高 + 7 点行距）；宽度不够（手机竖屏）时它才另起一行，
    // 那一行也按「一行小字」取高，不再按控件高兜底。
    let route = localized_route_text(ui, &detail.summary.first, &detail.summary.last);
    let legend_width = via_legend_width(ui);
    // 「只看车站」固定在右端：先按它的预留宽度判断图例能否并进抬头这一行。
    // 复选框宽度 = 勾选框 + 文字；英文 / 日文比中文长，不能沿用中文的 104 点。
    let reserve = via_stations_only_reserve(ui);
    let available = ui.available_width();
    let inline_legend =
        via_head_width(ui, detail, compact, touch) + theme::GAP_S + legend_width + reserve
            <= available;
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = theme::header_height();
        egui::Sides::new()
            .height(theme::header_height())
            .spacing(0.0)
            .shrink_left()
            .truncate()
            .show(
                ui,
                |ui| {
                    // 间距全由下面的 `add_space` 给：标题块仍按 `via_head_width` 的口径量。
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(if compact {
                                    i18n::tr(ui.ctx(), TrKey::ViaBack)
                                } else {
                                    i18n::tr(ui.ctx(), TrKey::ViaClose)
                                })
                                .size(theme::FONT_BODY),
                            )
                            .min_size(egui::vec2(56.0, theme::header_height())),
                        )
                        .clicked()
                    {
                        close = true;
                    }
                    ui.add_space(theme::GAP_S);
                    // Android：抬头只留粗体车次（路由在表格里已经写全，不必重复）；
                    // 桌面保持「经由 + 车次 + 路由」的完整抬头。
                    if touch {
                        ui.label(bold(&detail.summary.code).size(theme::FONT_SECTION));
                    } else {
                        ui.label(
                            bold(i18n::tr(ui.ctx(), TrKey::ViaTitle)).size(theme::FONT_SECTION),
                        );
                        ui.add_space(theme::GAP_S);
                        ui.label(bold(&detail.summary.code).size(theme::FONT_BODY));
                        ui.add_space(theme::GAP_XS);
                        ui.add(
                            egui::Label::new(meta(&route))
                                .truncate()
                                .show_tooltip_when_elided(false),
                        )
                        .on_hover_text(&route);
                    }
                },
                |ui| {
                    ui.spacing_mut().interact_size.y = theme::chip_height();
                    ui.checkbox(
                        stations_only,
                        meta(i18n::tr(ui.ctx(), TrKey::ViaStationsOnly)),
                    );
                    if inline_legend {
                        ui.add_space(theme::GAP_S);
                        ui.allocate_ui_with_layout(
                            egui::vec2(legend_width, theme::chip_height()),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                                via_legend_ui(ui);
                            },
                        );
                    }
                },
            );
    });
    // 只留图例：第二行原来还写「61点 · 1463km · 车站 38」，可这三个数
    // 表里数得出来，抬头上也已经只有车次，留着只是把表格往下压一行。
    if !inline_legend {
        ui.add_space(theme::GAP_XS);
        let line = ui
            .ctx()
            .fonts_mut(|fonts| fonts.row_height(&theme::meta_font()));
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = line;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                via_legend_ui(ui);
            });
        });
    }
    ui.add_space(theme::GAP_XS);
    // 整页也按整行取整，避免首屏最下面出现半截行。
    let height = ui.available_height();
    let pitch = theme::detail_row_height() + theme::table_row_gap();
    let rows = ((height - theme::detail_header_total()) / pitch)
        .floor()
        .max(1.0);
    let max_height = theme::detail_header_total() + rows * pitch;
    via_table_ui(
        ui,
        via,
        *stations_only,
        &detail.stops,
        detail.summary.index,
        max_height,
        "page",
    );
    close
}

/// 桌面端的经由弹窗：窄窗接近整页、宽屏封顶 760×82% 居中，
/// 背景变暗并拦截下层输入，点返回/关闭、点遮罩或按 Esc 关闭。
/// 触屏不用它，直接走 [`LltApp::via_touch_page_ui`] 整页。
/// 窗口尺寸变化时由调用方关闭，避免模态停在旧位置。
pub(super) fn via_page_ui(
    ui: &mut Ui,
    detail: &TrainDetail,
    extras: &TrainExtras,
    stations_only: &mut bool,
    open: &mut bool,
    compact: bool,
    screen: egui::Vec2,
) {
    let ctx = ui.ctx().clone();
    let touch = theme::pointer() == theme::Pointer::Touch;
    // 窄屏留 12 点边距，基本就是整页；宽屏改成封顶 760×82% 的居中弹窗。
    let page = if compact {
        (screen - egui::vec2(24.0, 24.0)).max(egui::vec2(240.0, 240.0))
    } else {
        egui::vec2(
            (screen.x - 24.0).min(760.0),
            ((screen.y - 24.0) * 0.82).max(320.0),
        )
    };
    let frame = egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(12);
    // Area 会按 id 记住上一帧的尺寸（`AreaState::size`）。横屏开过经由再转回
    // 竖屏时，如果 id 不变就会沿用横屏那份 760 点的宽度，弹窗直接溢出屏幕——
    // 「转屏时先关掉」也挡不住，因为下次打开还是同一个 id。所以把屏幕尺寸编进 id：
    // 每种尺寸各算各的尺寸状态，横竖屏互不影响。
    let size_key = (page.x.round() as i32, page.y.round() as i32);
    let inner = page - egui::vec2(24.0, 24.0);
    let mut close = false;
    let response = egui::Modal::new(egui::Id::unique(("llt-via-page", compact, size_key)))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(120))
        .show(&ctx, |ui| {
            // 与列设置弹窗同一个坑：Area 会按 id 记忆尺寸，而经由表用 exact 列宽
            // 跟着 ui.available_width() 铺满；不把内容宽度钉死在 inner.x 上，每次
            // 测量都会把弹窗再撑宽一圈，几帧内就会长到超出窗口。
            ui.set_width(inner.x);
            ui.set_min_height(inner.y);
            close = via_page_content_ui(ui, detail, &extras.via, stations_only, compact, touch);
        });
    if close || response.should_close() {
        *open = false;
    }
}

#[cfg(test)]
pub(super) mod via_table_tests {
    use super::*;

    fn point(seq: i64, station: &str, line: &str, km: i64) -> ViaPoint {
        ViaPoint {
            seq,
            station: station.to_owned(),
            line: line.to_owned(),
            km,
            is_station: true,
            station_index: Some(seq),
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

    fn run(via: &[ViaPoint], pointer: theme::Pointer) -> Vec<egui::epaint::TextShape> {
        let ctx = egui::Context::default();
        theme::install(&ctx, pointer);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(520.0, 260.0),
                    Layout::top_down(Align::Min),
                    |ui| via_table_ui(ui, via, false, &[], 1, 260.0, "test"),
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        texts
    }

    /// 跨线站的线路名（`A/B`）在**两种指针**下都要拆成两行。
    ///
    /// 以前只有触摸屏拆，桌面把它截成「A/…」，同一份数据两种读法。
    #[test]
    fn cross_line_wraps_on_both_pointers() {
        let via = vec![
            point(1, "北京北", "京包张包段", 0),
            point(2, "沙河", "京包张包段/包西线", 20),
        ];
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let texts = run(&via, pointer);
            let wrapped = texts
                .iter()
                .find(|text| text.galley.text() == "京包张包段\n包西线")
                .unwrap_or_else(|| panic!("{pointer:?}: 跨线站没按 `/` 拆成两行"));
            assert_eq!(wrapped.galley.rows.len(), 2, "{pointer:?}: 行数不对");
        }
    }

    /// 拆成两行的行要高一条，否则第二条会被行高截掉。
    ///
    /// 以前固定行高只对触摸屏有效，桌面即便拆了也装不下——所以行高跟着段数走，
    /// 两种指针都必须一样。
    #[test]
    fn row_height_grows_with_segments() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let row = theme::detail_row_height();
            let line = ctx
                .fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_BODY)));
            assert!(line > 0.0, "{pointer:?}: 量不出一行正文的高度");
            assert_eq!(
                via_row_height("京包张包段", row, line),
                row,
                "{pointer:?}: 单条线路不该加高"
            );
            let wrapped = via_row_height("京包张包段/包西线", row, line);
            assert!(
                (wrapped - (row + line)).abs() < 0.01,
                "{pointer:?}: 拆成两行 {wrapped} 应当比单行 {row} 高一条 {line}"
            );
            // `/` 两边多余的空段不算行，否则会多留一条空白。
            assert_eq!(
                via_row_height("京包张包段/ /包西线", row, line),
                wrapped,
                "{pointer:?}: 空段被算成了一行"
            );
        }
    }

    /// 英文长线路名要在列宽内折行并加高行，不能横向溢出把里程列顶出屏幕；
    /// 长站名同样折行，不再被省略号截成 `Dujiakan Blo…`。
    #[test]
    fn english_long_line_and_station_wrap_within_column() {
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
        let via = vec![
            point(1, "北京西", "京沪高速线", 0),
            point(2, "杜家坎所", "京西联络线/京广高铁", 20),
        ];
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Touch);
        i18n::install(&ctx, Locale::En, Locale::En);
        let mut left = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(300.0, 260.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        left = ui.cursor().left();
                        via_table_ui(ui, &via, false, &[], 1, 260.0, "test");
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let line = texts
            .iter()
            .find(|text| {
                text.galley
                    .text()
                    .starts_with("Beijing West Connecting Line")
            })
            .expect("应画出英文线路名");
        assert!(
            line.galley.rows.len() > 2,
            "跨线英文名应在两条原子线与列宽折行之外再多占行：rows={}",
            line.galley.rows.len()
        );
        let station = texts
            .iter()
            .find(|text| text.galley.text().starts_with("Dujiakan Block Post"))
            .expect("应画出英文站名");
        assert!(
            station.galley.rows.len() > 1,
            "英文长站名应折行而不是截断：rows={}",
            station.galley.rows.len()
        );
        for text in &texts {
            let rect = text.visual_bounding_rect();
            assert!(
                rect.right() <= left + 300.0 + 0.5,
                "经由表文字「{}」右缘 {:.1} 超出可用宽 {:.1}",
                text.galley.text(),
                rect.right(),
                left + 300.0
            );
        }
        let row = theme::detail_row_height();
        let line_h =
            ctx.fonts_mut(|fonts| fonts.row_height(&egui::FontId::proportional(theme::FONT_BODY)));
        assert!(
            via_rows_height(2, row, line_h) > row,
            "折成多行的行高应大于单行"
        );
    }

    /// 图例的定宽（`via_legend_width`）不能比实际排出来的窄。
    ///
    /// 宽弹窗把图例并进抬头那一行，带宽就是按这个函数分配的：量窄了最后一项
    /// 「非办客」会挤出定宽、压到旁边的「只看车站」上，量宽了只是白留几个点。
    /// 手机竖屏（约 347 点）三语都保留里程列，线路列不越出可用宽度。
    ///
    /// 回归：曾经用固定 360 点阈值直接收起里程列，347 点真机整列消失。
    #[test]
    fn phone_width_keeps_km_column_in_all_locales() {
        for locale in [Locale::ZhCn, Locale::En, Locale::Ja] {
            let via = vec![
                point(1, "北京西", "京西联络线", 0),
                point(2, "杜家坎所", "京西联络线/京广高铁", 17),
            ];
            let ctx = egui::Context::default();
            theme::install(&ctx, theme::Pointer::Touch);
            i18n::install(&ctx, locale, locale);
            let mut left = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(347.0, 260.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            left = ui.cursor().left();
                            via_table_ui(ui, &via, false, &[], 1, 260.0, "test");
                        },
                    );
                });
            });
            output.textures_delta.clear();
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                collect_text(&clipped.shape, &mut texts);
            }
            let km_header = i18n::tr(&ctx, TrKey::ViaHeaderKm);
            assert!(
                texts.iter().any(|text| text.galley.text() == km_header),
                "{locale:?}: 347 点下应显示里程列标题 {km_header:?}"
            );
            assert!(
                texts.iter().any(|text| text.galley.text() == "0 km"),
                "{locale:?}: 347 点下应显示里程数值"
            );
            for text in &texts {
                let rect = text.visual_bounding_rect();
                assert!(
                    rect.right() <= left + 347.0 + 0.5,
                    "{locale:?}: 文字「{}」右缘 {:.1} 超出 347 点可用宽",
                    text.galley.text(),
                    rect.right()
                );
            }
        }
    }

    #[test]
    fn legend_width_matches_rendered_legend() {
        for pointer in [theme::Pointer::Mouse, theme::Pointer::Touch] {
            let ctx = egui::Context::default();
            theme::install(&ctx, pointer);
            let mut measured = 0.0;
            let mut rendered = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    measured = via_legend_width(ui);
                    let response = ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = theme::GAP_XS;
                        via_legend_ui(ui);
                    });
                    rendered = response.response.rect.width();
                });
            });
            // 字体纹理增量必须被消费掉，否则 TexturesDelta 在 drop 时 panic。
            output.textures_delta.clear();

            // 差一点点是字体取整（`text_width` 量的是排版宽度，实际摆放还带亚像素）
            // 所以留半点的容差，但不能再多。
            assert!(
                measured + 0.5 >= rendered,
                "{pointer:?}: 量出来 {measured} 比实际排出来的 {rendered} 窄"
            );
            assert!(
                measured - rendered <= theme::GAP_XS * 2.0,
                "{pointer:?}: 量出来 {measured} 比实际排出来的 {rendered} 多留了不止两格"
            );
        }
    }
}
