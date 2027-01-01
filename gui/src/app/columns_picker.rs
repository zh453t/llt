//! 列设置：桌面弹窗 / 触屏整页共用的列清单（显隐与拖拽排序）。

use super::*;

/// 列清单的弹窗 id（每张表一个：弹窗开关、表头右键都认它）。
pub(super) fn columns_picker_id(salt: &str) -> egui::Id {
    egui::Id::unique((salt, "picker"))
}

/// 有列清单的四张表（`salt` 就是表格自己的 salt）。
pub(super) const COLUMNS_SALTS: [&str; 4] = [
    "od_results",
    "train_results",
    "station_board",
    "train_stops",
];

/// 触摸端整页列清单的开关（桌面那份走 egui 的 popup memory）。
pub(super) fn columns_page_id(salt: &str) -> egui::Id {
    egui::Id::unique((salt, "page"))
}

/// 有没有哪张表的列清单开着（桌面弹窗或触屏整页）。
pub(super) fn columns_ui_open(ctx: &egui::Context) -> bool {
    COLUMNS_SALTS.iter().any(|salt| {
        egui::Popup::is_id_open(ctx, columns_picker_id(salt))
            || ctx
                .data(|data| data.get_temp::<bool>(columns_page_id(salt)))
                .unwrap_or(false)
    })
}

/// 收掉开着的列清单，返回是否真的收过（返回键 / Esc 用）。
pub(super) fn close_columns_ui(ctx: &egui::Context) -> bool {
    let mut closed = false;
    for salt in COLUMNS_SALTS {
        let popup = columns_picker_id(salt);
        if egui::Popup::is_id_open(ctx, popup) {
            egui::Popup::close_id(ctx, popup);
            closed = true;
        }
        let page = columns_page_id(salt);
        if ctx
            .data(|data| data.get_temp::<bool>(page))
            .unwrap_or(false)
        {
            ctx.data_mut(|data| data.insert_temp(page, false));
            closed = true;
        }
    }
    closed
}

/// 「列设置」按钮：点开一张表的列清单，「显示哪些列」和「什么顺序」在这里一次改完。
///
/// 桌面弹在按钮下面，触屏整页弹（手指在小弹层里拖排序容易拖飞）；两种形态共用
/// [`column_list`]，勾选与拖动都直接改调用方传进来的 `picked`，下一帧就生效。
///
/// 按钮要放在比表格活得久的地方（查询行 / 详情抬头）：三张结果表在没有结果时都会
/// 提前 return，那时表头根本不存在，而"先把列配好再查"恰恰是常见顺序。
///
/// `salt` 用表格自己的 salt：弹窗 id、清单里的拖动/顺序状态都按它分，
/// 且表头右键（`table_header_drag`）写下的「请打开」也按这个 key 对上。
pub(super) fn column_picker<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
) {
    column_picker_inner(ui, table, all, spec, screen, None);
}

/// 指定最小尺寸的「列设置」按钮：桌面左栏操作行里与「历史」「清空」三等分用。
/// 弹窗 / 触屏整页的行为与 [`column_picker`] 完全一致。
pub(super) fn column_picker_sized<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
    min_size: egui::Vec2,
) {
    column_picker_inner(ui, table, all, spec, screen, Some(min_size));
}

fn column_picker_inner<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
    min_size: Option<egui::Vec2>,
) {
    let ColumnTable {
        salt,
        title,
        picked,
        auto,
    } = table;
    let id = columns_picker_id(salt);
    let touch = theme::pointer() == theme::Pointer::Touch;
    let tip = match picked.as_ref() {
        Some(cols) => {
            i18n::tr(ui.ctx(), TrKey::PickerTipPicked).replace("{count}", &cols.len().to_string())
        }
        None => i18n::tr(ui.ctx(), TrKey::PickerTipAuto).to_owned(),
    };
    let mut button = egui::Button::new(meta(i18n::tr(ui.ctx(), TrKey::PickerButton)));
    if let Some(size) = min_size {
        button = button.min_size(size);
    }
    let response = ui.add(button).on_hover_ui(|ui| {
        // 提示文案在英文里接近一百个字符；窄屏 / 触摸端不约束宽度会整行伸出屏幕。
        let max_width = (ui.ctx().content_rect().width() - theme::PANEL_MARGIN_X as f32 * 2.0)
            .clamp(180.0, 420.0);
        ui.set_max_width(max_width);
        ui.label(tip);
    });
    // 表头右键写下的「请打开」：表头比按钮后画，所以要到下一帧才被读到。
    let requested = ui
        .data_mut(|data| data.remove_temp::<bool>(egui::Id::unique((salt, "open_request"))))
        .unwrap_or(false);
    if touch {
        // 触屏不用 egui 的 popup（整页弹窗是自己画的，没人替它 keep alive）：
        // 开关存在 data 里，`column_page` 自己认它。
        let page = columns_page_id(salt);
        let mut open = ui.data(|data| data.get_temp::<bool>(page)).unwrap_or(false);
        if response.clicked() {
            open = !open;
        }
        if requested {
            open = true;
        }
        ui.data_mut(|data| data.insert_temp(page, open));
    } else {
        if response.clicked() {
            egui::Popup::toggle_id(ui.ctx(), id);
        }
        if requested {
            egui::Popup::open_id(ui.ctx(), id);
        }
    }
    if touch {
        column_page(
            ui.ctx(),
            ColumnTable {
                salt,
                title,
                picked,
                auto,
            },
            all,
            spec,
            screen,
        );
    } else {
        egui::Popup::from_response(&response)
            .id(id)
            .open_memory(None)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(260.0)
            .show(|ui| column_list(ui, salt, picked, auto, all, spec, true));
    }
}

/// 触摸端的列清单：整页弹窗（表格上方那点空间放不下 13 行 + 拖动手柄）。
pub(super) fn column_page<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ctx: &egui::Context,
    table: ColumnTable<'_, C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    screen: egui::Vec2,
) {
    let open = ctx
        .data(|data| data.get_temp::<bool>(columns_page_id(table.salt)))
        .unwrap_or(false);
    if !open {
        return;
    }
    let ColumnTable {
        salt,
        title,
        picked,
        auto,
    } = table;
    // 一屏放得下整张清单：折叠分组只占一行，弹窗高度按实际行数算。
    let mut groups: Vec<TrKey> = Vec::new();
    for column in all {
        if let Some(name) = column.group()
            && !groups.contains(&name)
        {
            groups.push(name);
        }
    }
    let plain = all.iter().filter(|column| column.group().is_none()).count();
    let rows = plain + groups.len() + 1; // 「自动」行
    let list_needed = rows as f32 * (theme::popup_column_row_height() + 2.0);
    let page = egui::vec2(
        (screen.x - 24.0).max(240.0),
        (theme::control_height() + theme::GAP_XS + list_needed + 24.0)
            .min(screen.y - 24.0)
            .max(240.0),
    );
    let inner = page - egui::vec2(24.0, 24.0);
    let visual = ctx.style_of(ctx.theme()).visuals.clone();
    let frame = egui::Frame::new()
        .fill(visual.panel_fill)
        .stroke(visual.widgets.noninteractive.bg_stroke)
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(12);
    // 与经由页同一个坑：`Area` 按 id 记住上一帧的尺寸，横屏开过再转回竖屏会沿用
    // 横屏那份宽度（比屏还宽，控件直接看不见），而且关掉重开还是同一个 id，一直错下去。
    // 所以把算出来的页面尺寸编进 id，并顺手把内容宽度钉死在 `inner.x`，
    // 让每份状态报回去的尺寸就是这一屏算出来的尺寸。
    let size_key = (page.x.round() as i32, page.y.round() as i32);
    let mut close = false;
    let response = egui::Modal::new(egui::Id::unique(("llt-columns-page", salt, size_key)))
        .frame(frame)
        .backdrop_color(egui::Color32::from_black_alpha(140))
        .show(ctx, |ui| {
            ui.set_width(inner.x);
            ui.set_min_height(inner.y);
            let heading = i18n::tr(ui.ctx(), TrKey::PickerTitle).replace("{title}", title);
            egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| {
                    ui.add(
                        egui::Label::new(bold(heading.clone()).size(theme::FONT_SECTION))
                            .truncate(),
                    )
                    .on_hover_text(heading);
                },
                |ui| {
                    if ui
                        .add(egui::Button::new(setting_label(i18n::tr(
                            ui.ctx(),
                            TrKey::AppDone,
                        ))))
                        .clicked()
                    {
                        close = true;
                    }
                },
            );
            ui.add_space(theme::GAP_XS);
            let list_height = (inner.y - theme::control_height() - theme::GAP_XS - 8.0).max(120.0);
            egui::ScrollArea::vertical()
                .id_salt(("columns_page_scroll", salt))
                .max_height(list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    column_list(ui, salt, picked, auto, all, spec, true)
                });
        });
    // 点「完成」、点遮罩或 Esc（顶部模态）都走同一条收起路径；
    // 返回键由 `handle_back` 收。
    if close || response.should_close() {
        ctx.data_mut(|data| data.insert_temp(columns_page_id(salt), false));
    }
}

/// 一张表的列清单：上半是已显示的列（按用户顺序），下半是没显示的列。
///
/// `picked = None`（自动）时清单显示当前宽度下自动挑的列；任何勾选/拖动都会切成
/// 自定义，并照眼前这份加减。勾选把列排到已显示块的末尾；取消勾选把它送到清单最后；
/// 拖动只在已显示的行之间换顺序（没显示的行没有拖动把手）。
pub(super) fn column_list<C: Copy + PartialEq + Send + Sync + 'static + ColumnGroup>(
    ui: &mut Ui,
    salt: &'static str,
    picked: &mut Option<Vec<C>>,
    auto: Vec<C>,
    all: &[C],
    spec: fn(C) -> columns::Spec<C>,
    compact: bool,
) {
    if compact {
        // 弹窗里行距再紧一档：普通列 + 折叠分组一屏能放下，少滚一次。
        ui.spacing_mut().item_spacing.y = 2.0;
    }
    // 这张表画不出来的列（在线时刻表没有里程 / 均速）不进清单：它们在 `all` 之外，
    // 既不能勾也不能拖，但用户为本地车次存下的那份要留着（写回时原样带回去）。
    let unavailable: Vec<C> = picked
        .iter()
        .flatten()
        .copied()
        .filter(|column| !all.contains(column))
        .collect();
    let visible: Vec<C> = picked
        .clone()
        .unwrap_or(auto)
        .into_iter()
        .filter(|column| all.contains(column))
        .collect();
    // 写回时把「这张表没有的列」接在后面，换个车次（本地 ↔ 在线）列不会丢。
    let keep = |shown: Vec<C>| {
        let mut columns = shown;
        columns.extend(unavailable.iter().copied());
        Some(columns)
    };

    // 顺序：显示中的列先按用户顺序排；没显示的按声明顺序兜底。之后整份顺序都会
    // 被拖动改写并存起来，所以「没显示」的列也可以先拖到想要的位置再勾上。
    let order_id = egui::Id::unique((salt, "order"));
    let mut order: Vec<C> = ui.data(|data| data.get_temp(order_id)).unwrap_or_default();
    order.retain(|column| all.contains(column));
    for (index, column) in visible.iter().enumerate() {
        if order.contains(column) {
            continue;
        }
        // 新出现的列（比如窗口变宽后自动加进来的）接在上一个可见列后面。
        let at = if index == 0 {
            0
        } else {
            order
                .iter()
                .position(|other| other == &visible[index - 1])
                .map_or(order.len(), |position| position + 1)
        };
        order.insert(at.min(order.len()), *column);
    }
    for column in all {
        if !order.contains(column) {
            order.push(*column);
        }
    }
    // 折叠分组的列固定排到末尾：清单里它们收在分组里，拖动时的行号才和界面一致。
    order.sort_by_key(|column| column.group().is_some());

    // 「自动」行：勾着表示按窗口宽度挑列；点它清掉自定义。已经是自动时点它不做事，
    // 想改成自定义直接勾选/拖动任意一列即可。
    let auto_on = picked.is_none();
    if column_row(
        ui,
        i18n::tr(ui.ctx(), TrKey::Auto),
        auto_on,
        false,
        false,
        compact,
    )
    .response
    .clicked()
        && !auto_on
    {
        *picked = None;
    }

    let drag_id = egui::Id::unique((salt, "drag"));
    // 存的是 `Option<usize>`，取出来也是 `Option<Option<usize>>`，要再摊平一次。
    let mut drag_from: Option<usize> = ui
        .data(|data| data.get_temp::<Option<usize>>(drag_id))
        .flatten();
    let mut drag_started = None;
    // (order 下标, 行矩形)：折叠组没展开时不画行，不能用 row_rects 的下标当 order 下标。
    let mut row_rects: Vec<(usize, egui::Rect)> = Vec::new();
    let mut toggled: Option<C> = None;

    for (index, column) in order.iter().enumerate() {
        if column.group().is_some() {
            continue;
        }
        let checked = visible.contains(column);
        let cell = column_row(
            ui,
            ui_text(spec(*column).head, i18n::locale(ui.ctx())),
            checked,
            checked,
            drag_from == Some(index),
            compact,
        );
        row_rects.push((index, cell.rect));
        if cell.response.drag_started() {
            drag_started = Some(index);
        }
        if cell.response.clicked() {
            toggled = Some(*column);
        }
    }

    // 折叠分组：主清单只占一行，展开后才逐列显示；勾选/拖动仍走 column_row 那一套。
    let mut groups: Vec<TrKey> = Vec::new();
    for column in &order {
        if let Some(name) = column.group()
            && !groups.contains(&name)
        {
            groups.push(name);
        }
    }
    for name in groups {
        let total = order
            .iter()
            .filter(|column| column.group() == Some(name))
            .count();
        let shown = visible
            .iter()
            .filter(|column| column.group() == Some(name))
            .count();
        let locale = i18n::locale(ui.ctx());
        let group_label = i18n::tr(ui.ctx(), TrKey::PickerGroupCount)
            .replace("{name}", ui_text(name, locale))
            .replace("{shown}", &shown.to_string())
            .replace("{total}", &total.to_string());
        egui::CollapsingHeader::new(group_label)
            .id_salt((salt, "column_group", name))
            .show(ui, |ui| {
                for (index, column) in order.iter().enumerate() {
                    if column.group() != Some(name) {
                        continue;
                    }
                    let checked = visible.contains(column);
                    let cell = column_row(
                        ui,
                        ui_text(spec(*column).head, i18n::locale(ui.ctx())),
                        checked,
                        checked,
                        drag_from == Some(index),
                        compact,
                    );
                    row_rects.push((index, cell.rect));
                    if cell.response.drag_started() {
                        drag_started = Some(index);
                    }
                    if cell.response.clicked() {
                        toggled = Some(*column);
                    }
                }
            });
    }

    if let Some(column) = toggled {
        if visible.contains(&column) {
            // 取消勾选：至少留一列，最后一列点了就当没点。取消的列排到清单最后，
            // 想再勾回来也能一眼找到；显示中的列顺序保持不变。
            if visible.len() > 1 {
                order.retain(|other| other != &column);
                order.push(column);
                *picked = keep(
                    order
                        .iter()
                        .copied()
                        .filter(|other| visible.contains(other) && other != &column)
                        .collect(),
                );
            }
        } else {
            // 勾选：排到已显示块的末尾（即清单里第一个没显示的项之前）。
            order.retain(|other| other != &column);
            let at = visible.len().min(order.len());
            order.insert(at, column);
            *picked = keep(
                order
                    .iter()
                    .copied()
                    .filter(|other| visible.contains(other) || other == &column)
                    .collect(),
            );
        }
    } else {
        if drag_from.is_none() {
            drag_from = drag_started;
        }
        if let Some(from) = drag_from {
            if ui.input(|input| input.pointer.any_down()) {
                if let Some(pointer) = ui.ctx().pointer_latest_pos() {
                    // 只有指针越过相邻行的中线才换位：拖着自己那行的下半边不会误触发。
                    let mut to = from;
                    for (index, rect) in &row_rects {
                        let center = rect.center().y;
                        if *index > from && pointer.y > center {
                            to = *index;
                        } else if *index < from && pointer.y < center {
                            to = *index;
                            break;
                        }
                    }
                    if to != from && from < order.len() {
                        let column = order.remove(from);
                        // 只在已显示块内换位：拖出这块就贴到已显示列的末尾。
                        let to = to.min(visible.len().saturating_sub(1)).min(order.len());
                        order.insert(to, column);
                        *picked = keep(
                            order
                                .iter()
                                .copied()
                                .filter(|other| visible.contains(other))
                                .collect(),
                        );
                        drag_from = Some(to);
                    }
                }
            } else {
                drag_from = None;
            }
        }
    }

    ui.data_mut(|data| data.insert_temp(order_id, order));
    ui.data_mut(|data| data.insert_temp(drag_id, drag_from));
}

/// 列清单的一行：左边拖动把手 + 复选框 + 名称。
///
/// 整行一个 `click_and_drag` 命中区：触摸时点一下切换显示、按住拖动换顺序，
/// 不用瞄着那个小复选框点。隐藏的列不可拖（顺序只对显示中的列有意义）。
pub(super) fn column_row(
    ui: &mut Ui,
    label: &str,
    checked: bool,
    draggable: bool,
    dragging: bool,
    compact: bool,
) -> ColumnRow {
    let height = if compact {
        theme::popup_column_row_height()
    } else {
        theme::column_row_height()
    };
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), sense);

    let fill = if dragging {
        Some(ui.visuals().selection.bg_fill)
    } else if response.hovered() {
        Some(ui.visuals().widgets.hovered.weak_bg_fill)
    } else {
        None
    };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect, 6.0, fill);
    }

    let check = if compact {
        theme::popup_checkbox_size()
    } else {
        theme::checkbox_size()
    };
    let pad = 6.0;
    let grip = if draggable { check } else { 0.0 };
    let box_rect = egui::Rect::from_center_size(
        egui::pos2(
            rect.left() + pad + grip + check * 0.5 + if draggable { 6.0 } else { 0.0 },
            rect.center().y,
        ),
        egui::vec2(check, check),
    );

    // 拖动把手：六个小点，比一条横线更像「可抓」，触摸时也看得清。
    if draggable {
        let color = if dragging {
            theme::accent(ui)
        } else {
            theme::meta_color(ui)
        };
        let dot = if dragging { 2.0 } else { 1.6 };
        let center_x = rect.left() + pad + grip * 0.5;
        for row in 0..3 {
            for col in 0..2 {
                let offset = egui::vec2(
                    (col as f32 - 0.5) * dot * 4.0,
                    (row as f32 - 1.0) * dot * 4.0,
                );
                ui.painter().circle_filled(
                    egui::pos2(center_x, rect.center().y) + offset,
                    dot,
                    color,
                );
            }
        }
    }

    if checked {
        ui.painter().rect_filled(box_rect, 4.0, theme::accent(ui));
        let stroke = egui::Stroke::new((check * 0.11).max(1.5), theme::on_accent_text(ui));
        let point =
            |x: f32, y: f32| egui::pos2(box_rect.left() + check * x, box_rect.top() + check * y);
        ui.painter()
            .line_segment([point(0.22, 0.52), point(0.42, 0.72)], stroke);
        ui.painter()
            .line_segment([point(0.42, 0.72), point(0.78, 0.30)], stroke);
    } else {
        ui.painter().rect_stroke(
            box_rect,
            4.0,
            egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
            egui::StrokeKind::Inside,
        );
    }

    let color = if checked {
        ui.visuals().strong_text_color()
    } else {
        theme::meta_color(ui)
    };
    ui.painter().text(
        egui::pos2(box_rect.right() + theme::GAP_S, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(theme::FONT_BODY),
        color,
    );

    ColumnRow { response, rect }
}

pub(super) struct ColumnRow {
    pub(super) response: egui::Response,
    pub(super) rect: egui::Rect,
}
