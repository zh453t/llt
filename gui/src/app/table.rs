//! 结果表骨架：表头、`result_table`、键盘光标与滚动（三张结果表共用）。

use super::*;

pub(super) fn table_head(ui: &mut Ui, text: &str) {
    let color = theme::meta_color(ui);
    ui.label(bold(text).size(theme::FONT_META).color(color));
}

pub(super) fn table_head_right(ui: &mut Ui, text: &str) {
    let color = theme::meta_color(ui);
    right_label(ui, bold(text).size(theme::FONT_META).color(color));
}

/// 详情标题栏。`previous` 是上一个看过的车次（索引、车次号），
/// 有值时在「关闭」左边给一条「← G105」的回头路。
/// 详情标题栏的入参与回执。
///
/// 摞成结构体是为了不把参数写成八股：`open` 是在线时刻表的抬头说明（本地车次为
/// `None`，开行区间画在开行计划下方），`close_label` 决定按钮写「关闭」还是「返回」
/// （面板 / 整页），`close` 与 `back` 是这一帧的回执。
pub(super) struct HeaderState<'a> {
    pub(super) open: Option<String>,
    pub(super) close_label: &'a str,
    pub(super) close: bool,
    pub(super) back: Option<DetailLink>,
    /// 停站表列清单里能勾的列：在线时刻表没有里程 / 均速（累计、区间）。
    pub(super) stop_all: &'static [columns::StopColumn],
}

/// 一张表的列配置（清单要的那几样打包，省得调用点排一长串参数）。
///
/// `salt` 用表格自己的 salt：弹窗 id、清单里的拖动/顺序状态、以及表头右键写下的
/// 「请打开」都按它分，三处才对得上。
pub(super) struct ColumnTable<'a, C> {
    pub(super) salt: &'static str,
    /// 弹窗标题里的表名（「停站表」「站站」…）。
    pub(super) title: &'static str,
    /// 用户选的列；`None` = 按窗口宽度自动挑。
    pub(super) picked: &'a mut Option<Vec<C>>,
    /// 当前宽度下自动挑的列（「自动」行的勾选状态、按钮上的列数都看它）。
    pub(super) auto: Vec<C>,
}

/// 触摸两行详情标题里「起终点」相对车次号行盒的间距。
///
/// 24 点粗体车次号的行盒下缘自带一段留白；沿用全局 `item_spacing.y`（表格行距
/// 7 / 8 点）会在 Android 高 DPI 下显得像空了一行。收紧到小间距后既不空一行、
/// 也不贴到字形上（之前 -3 太窄）。
const DETAIL_TITLE_ROUTE_OFFSET: f32 = 2.0;

/// 桌面非紧凑详情标题里车次号与起终点两行之间的视觉间距。
const DETAIL_TITLE_ROUTE_GAP: f32 = 6.0;

/// 字符是否属于需要 CJK 字体的文种（汉字、假名、谚文、全角形式）。
///
/// 只看文种字符，不含 `→`（U+2192）：英文线路里的箭头也会落到 CJK 字体，
/// 但整行仍是拉丁字形，行高不该被它抬高。
fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x2E80..=0x9FFF          // CJK 部首 / 标点 / 假名 / 统一表意文字
            | 0xAC00..=0xD7AF    // 谚文音节
            | 0xF900..=0xFAFF    // CJK 兼容表意文字
            | 0xFE30..=0xFE4F    // CJK 兼容形式
            | 0xFF00..=0xFFEF    // 全角 ASCII / 标点
            | 0x20000..=0x2FA1F  // CJK 扩展 B–F
    )
}

/// 含 CJK 字符的线路文本该用的显式行高（实际字形字体行盒），否则 `None`。
///
/// egui 的行高取字族**主字体**的度量：Proportional 链首是随包的 Ubuntu-Light，
/// 15 点行盒约 17.2 点。汉字来自回退的思源黑体 / Noto CJK / 雅黑，15 点行盒
/// 约 19–21.7 点、字形又几乎占满 em 盒：按 17.2 点的行距折行时，两行汉字的墨迹
/// 只剩 2–3 点，贴在一起；英文是拉丁字形，留在自己的行盒里，行距正合适。
/// 这里取该文本实际字形字体的最大行盒（且不小于主字体行高），只在更高时显式写进
/// `TextFormat::line_height`，让中文折行拿到字体本来的行距。
fn cjk_line_height(
    text: &str,
    primary: f32,
    face_heights: impl Iterator<Item = f32>,
) -> Option<f32> {
    if !text.chars().any(is_cjk_char) {
        return None;
    }
    let face = face_heights.fold(0.0_f32, f32::max);
    (face > primary).then_some(face)
}

/// 按实际排版结果取线路文本的行高：纯拉丁文本返回 `None`（沿用 egui 默认）。
fn route_line_height(ui: &Ui, text: &str, font: &egui::FontId) -> Option<f32> {
    if !text.chars().any(is_cjk_char) {
        return None;
    }
    ui.ctx().fonts_mut(|fonts| {
        let primary = fonts.row_height(font);
        let galley =
            fonts.layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER);
        let faces = galley
            .rows
            .iter()
            .flat_map(|row| row.glyphs.iter())
            .map(|glyph| glyph.font_face_height);
        cjk_line_height(text, primary, faces)
    })
}

/// 详情标题区：车次号（粗体）+ 线路 + 关闭按钮。
///
/// 不随宽度改变结构：车次号一行、线路一行，窄侧栏与底部面板一致。
/// 在线时刻表在抬头补一行「在线时刻表 · 日期 开行（12306）」；本地车次的
/// 开行区间改画在开行计划下方（见 `run_plan_ui`）。
pub(super) fn header_ui(
    ui: &mut Ui,
    detail: &TrainDetail,
    compact: bool,
    previous: Option<(i64, &str)>,
    state: &mut HeaderState<'_>,
    stop_columns: ColumnTable<'_, columns::StopColumn>,
    screen: egui::Vec2,
) {
    let route = localized_route_text(ui, &detail.summary.first, &detail.summary.last);
    // 标题块的高度：单行取车次那一行，双行取两行之和；再按行高（= 右侧按钮高）
    // 上下各留一半，让文字与按钮在垂直方向对齐。
    let line_height = |id: egui::FontId| ui.ctx().fonts_mut(|fonts| fonts.row_height(&id));
    let code_h = line_height(egui::FontId::new(theme::FONT_CODE, fonts::bold_family()));
    let route_font = egui::FontId::proportional(theme::FONT_BODY);
    let route_lh = route_line_height(ui, &route, &route_font);
    let route_h = route_lh.unwrap_or_else(|| line_height(route_font));
    let content_h = code_h + route_h + DETAIL_TITLE_ROUTE_OFFSET;
    let route_text = || {
        let text = RichText::new(&route).size(theme::FONT_BODY);
        match route_lh {
            Some(height) => text.line_height(Some(height)),
            None => text,
        }
    };
    let single_line_h = code_h.max(route_h);
    // 桌面非紧凑标题只在这行放车次号，起终点在 Sides 外面另起一行；
    // 若这里也按两行高度占位，会白留出整整一行再叠 add_space，桌面两行间距又被撑大。
    let title_h = if compact { content_h } else { single_line_h };
    let row_height = theme::control_height().max(title_h);
    egui::Sides::new().height(row_height).shrink_left().show(
        ui,
        |ui| {
            // 右侧按钮区由 Sides 按实际宽度让位，左侧标题拿到剩余宽度再决定单行还是双行。
            let title_width = ui.available_width();
            ui.allocate_ui_with_layout(
                egui::vec2(title_width, row_height),
                Layout::top_down(Align::Min),
                |ui| {
                    // 一行放不下就整体换行（车次一行、始发 → 终到一行），
                    // 而不是把「哈尔滨西」从中间掰开或被返回按钮压住。
                    let route_width = ui.ctx().fonts_mut(|fonts| {
                        fonts
                            .layout_no_wrap(
                                route.clone(),
                                egui::FontId::proportional(theme::FONT_BODY),
                                egui::Color32::PLACEHOLDER,
                            )
                            .size()
                            .x
                    });
                    let code_width = ui.ctx().fonts_mut(|fonts| {
                        fonts
                            .layout_no_wrap(
                                detail.summary.code.clone(),
                                egui::FontId::new(theme::FONT_CODE, fonts::bold_family()),
                                egui::Color32::PLACEHOLDER,
                            )
                            .size()
                            .x
                    });
                    let fits = code_width + theme::GAP_S + route_width <= title_width;
                    let two_lines = compact && !fits;
                    let content = if two_lines { content_h } else { single_line_h };
                    // 单行时按「行盒」居中，字形（等宽数字 + 汉字）看上去仍比右侧按钮低
                    // 约 6 点：24 点字的下缘比 13 点按钮文字更低。往上抬一档补偿掉。
                    let bias = if two_lines { 0.0 } else { 9.0 };
                    ui.add_space(((row_height - content) / 2.0 - bias).max(0.0));
                    if two_lines {
                        // 两行：车次在上、始发 → 终到在下，靠左对齐。
                        // 不继承全局表格行距，否则 24 点车次号的留白再叠 8 点会显得空一行。
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(bold(&detail.summary.code).size(theme::FONT_CODE));
                        ui.add_space(DETAIL_TITLE_ROUTE_OFFSET);
                        ui.add(egui::Label::new(route_text())).on_hover_text(&route);
                    } else if compact {
                        ui.horizontal(|ui| {
                            ui.label(bold(&detail.summary.code).size(theme::FONT_CODE));
                            ui.add_space(theme::GAP_S);
                            ui.add(egui::Label::new(route_text())).on_hover_text(&route);
                        });
                    } else {
                        ui.label(bold(&detail.summary.code).size(theme::FONT_CODE));
                    }
                },
            );
        },
        |ui| {
            if ui.add(egui::Button::new(meta(state.close_label))).clicked() {
                state.close = true;
            }
            column_picker(
                ui,
                stop_columns,
                state.stop_all,
                columns::StopColumn::spec,
                screen,
            );
            if let Some((index, code)) = previous {
                // `override_text_color` 会盖掉 `Link` 的回退色，这里显式指定。
                let text = RichText::new(format!("← {code}"))
                    .size(theme::FONT_META)
                    .color(ui.visuals().hyperlink_color);
                if ui
                    .add(egui::Link::new(text))
                    .on_hover_text(
                        i18n::tr(ui.ctx(), TrKey::AppBackToPreviousTrain).replace("{code}", code),
                    )
                    .clicked()
                {
                    state.back = Some(DetailLink::PreviousTrain(index));
                }
            }
        },
    );
    if !compact {
        // 桌面起终点紧随车次号；父 Ui 的全局 item_spacing.y（表格行距 7 / 8 点）
        // 会在下一个 Label 前自动加上，所以这里只补足到视觉 6 点的差值。
        ui.add_space(DETAIL_TITLE_ROUTE_GAP - ui.spacing().item_spacing.y);
        ui.label(route_text());
    }
    if let Some(open) = &state.open {
        ui.add_space(2.0);
        ui.label(meta(open.clone()).weak());
    }
}

/// 让一块区域的拖动只滚页面的纵向，横向丢掉。
///
/// 详情页整页是一个两向 `ScrollArea`：纵向滚整页，横向滚停站表溢出的列。表格下面那块
/// 杂项（交路、车型、餐车、开行计划……）是按视口宽度钉住的，自己并没有横向内容；可手指
/// 在那儿横着划，滚动区照样横移，上方的停站表就跟着左右跑。egui 没给「这块区域不许横向
/// 滚」的开关：`hscroll(false)` 是整块区域一起关，而滚动区只在自己那块区域上注册一个拖动
/// 命中区、没有按区域分轴的余地。
///
/// 所以这里自己注册一个只感知拖动的命中区：后注册的胜出
/// （`ScrollArea::begin` 特意在加内容之前注册背景拖动，就是为了让内容里的控件能抢过它），
/// 拖动落到这里，滚动区的背景拖动就收不到，表格不动；纵向位移再用 [`Ui::scroll_with_delta`]
/// 交回去，翻页照旧。动画显式传 `none()`：默认走 `style.scroll_animation` 补间，逐帧
/// 调用会一直追不上手指。
///
/// **必须在该区域的内容之前调用**（它是同一帧里更早注册的，排在内容下面）：命中测试里
/// 只感知拖动的控件压在点击目标上时，点击会被整个丢掉（`hit_test.rs` 的
/// `(Some(hit_click), Some(hit_drag))` 分支），放在内容后面会让这块区域的按钮、链接全点不动。
/// 反过来，内容在手势上方的写法正是想要的：点击各归各的控件，拖动仍然落在滚动区背景之上。
/// 滚动条也不受影响——它在滚动区的 `end` 里注册，比这些都晚。
///
/// **惯性**自己做：滚动区那条拖动路径被抢走了，它的 `state.vel` 就不会被设，
/// `AxisPhysics` 的指数衰减对这一段失效——松手就硬停，跟整页其它地方手感不一致。
/// 这里照同一份公式补上（`v(t) = v₀·e^(-t/decay_time)`，一帧位移取积分
/// `decay_time·(v − v_new)`，总滑行距离 `v₀ × decay_time`），参数读
/// `style.scroll.kinetic`，主题改参数这里跟着变。到边不回弹：`rubber_band` 在主题里是关的。
pub(super) fn drag_scrolls_page_vertically(ui: &mut Ui, top: f32, id: egui::Id) {
    // 这条是「从 `top` 到视口下沿」，每帧按当前可见范围重算：内容滚走之后这块
    // 自然落空（`interact` 会把它裁进 clip，负矩形直接不参与命中）。
    let clip = ui.clip_rect();
    let band = egui::Rect::from_min_max(
        egui::pos2(clip.left(), top),
        egui::pos2(clip.right(), clip.bottom()),
    );
    let response = ui.interact(band, id, Sense::drag());

    // 与滚动区自己的拖动开关（默认 `DragScroll::OnTouch`）保持一致：
    // 鼠标拖动本来就不滚，桌面上别凭空多出一种手势。
    if !egui::scroll_area::DragScroll::OnTouch.enabled(ui.ctx()) {
        return;
    }

    let fling_id = id.with("fling");
    let scroll = |dy: f32| {
        ui.scroll_with_delta_animation(egui::vec2(0.0, dy), egui::style::ScrollAnimation::none());
    };
    let store = |velocity: f32| ui.data_mut(|data| data.insert_temp(fling_id, velocity));

    if response.dragged() {
        // 拖动 1:1 跟手（跟滚动区里的 `AxisPhysics::drag` 一致）。
        scroll(response.drag_delta().y);
        store(0.0);
        return;
    }

    if response.drag_stopped() {
        // 记的是「手指」速度（同 `drag_delta` 一套符号：正 = 内容往下走），
        // 这样后面每一帧的位移可以直接喂给 `scroll_with_delta`。
        store(ui.input(|i| i.pointer.velocity().y));
        ui.ctx().request_repaint();
        return;
    }

    let velocity = ui
        .data(|data| data.get_temp::<f32>(fling_id))
        .unwrap_or(0.0);
    if velocity == 0.0 {
        return;
    }
    // 手指又按下了（不管按在哪）：立刻停。
    if ui.input(|i| i.pointer.any_down()) {
        store(0.0);
        return;
    }
    let kinetic = ui.style().spacing.scroll.kinetic;
    let Some((delta, decayed)) = coast_step(velocity, ui.input(|i| i.stable_dt), kinetic) else {
        store(0.0);
        return;
    };
    scroll(delta);
    store(decayed);
    ui.ctx().request_repaint();
}

/// 惯性滑行一步：返回这一帧该滚的位移与衰减后的速度；该停了返回 `None`。
///
/// 与 `egui` 的 `AxisPhysics::step` 滑行分支同一份公式：`v(t) = v₀·e^(-t/decay_time)`，
/// 一帧的位移取速度在这一帧上的积分 `∫v dt = decay_time·(v − v_new)`（与帧率无关，
/// 总计 `v₀ × decay_time`），剩下的距离不到 `stop_distance` 就收尾——指数衰减自己到不了零。
///
/// 符号跟 [`Ui::scroll_with_delta`] 一致：正 = 内容往下走、手指往下划。
pub(super) fn coast_step(
    velocity: f32,
    dt: f32,
    kinetic: egui::style::KineticScrollStyle,
) -> Option<(f32, f32)> {
    if kinetic.decay_time <= 0.0 || velocity == 0.0 {
        return None;
    }
    if velocity.abs() * kinetic.decay_time < kinetic.stop_distance {
        return None;
    }
    // 掉帧时别一步跳出去太远（正常一帧十几毫秒）。
    let dt = dt.clamp(0.0, 0.1);
    let decayed = velocity * (-dt / kinetic.decay_time).exp();
    Some((kinetic.decay_time * (velocity - decayed), decayed))
}

/// 一张「横竖都能滚」的列表表格：外层负责滚动，表格只负责铺行列。
///
/// `TableBuilder` 自带的滚动区只有纵向：列宽超出视口时右边直接被裁掉，手势也拖不出
/// 横向滚动；而「外层管横向 + 内层管纵向」两个 `ScrollArea` 也不行——内层会把手指拖动
/// 整段吃掉。所以四张表统一成：外层一个两向 `ScrollArea` 负责滚动，表格自己
/// `drag_to_scroll(Never)`，列宽由 [`resizable_columns`] 铺（初始宽度按可用宽度算，
/// 用户可以拖分隔线改）。
///
/// `height` 是内容高度（表头 + 全部行）；`build` 拿到的是**内容可用宽度**——已经扣掉
/// 滚动条，按它算列宽才不会因为多算 8 点而凭空多出一条横向滚动条。
pub(super) fn scrollable_table<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    height: f32,
    header_height: f32,
    build: impl FnOnce(&mut Ui) -> R,
) -> R {
    scrollable_table_with_max_height(ui, salt, height, header_height, None, build)
}

/// 同 [`scrollable_table`]，但可以把滚动区外框高度封顶在 `max_height`，
/// 下面还能继续叠控件（例如详情右栏的经由入口）。
pub(super) fn scrollable_table_with_max_height<R>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    height: f32,
    header_height: f32,
    max_height: Option<f32>,
    build: impl FnOnce(&mut Ui) -> R,
) -> R {
    // 滚动条做成「浮动 + 细」：平时不占位、几乎看不见，拖动时才浮出来一点。
    // 注意必须**继承**当前 style 再改宽度：新建一份 `ScrollStyle::floating()`
    // 会把 `kinetic.rubber_band` 一并拉回默认的「开」，边界橡皮筋就又回来了。
    let mut scroll_style = ui.spacing().scroll;
    scroll_style.bar_width = TABLE_SCROLL_BAR;
    scroll_style.floating_width = 4.0;
    // `scope` 让样式改动只活在这个滚动区里，不污染同一页后面的控件。
    ui.scope(|ui| {
        ui.style_mut().spacing.scroll = scroll_style;
        let mut scroll = egui::ScrollArea::both()
            .id_salt((salt, "scroll"))
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded);
        if let Some(max_height) = max_height {
            scroll = scroll.max_height(max_height);
        }
        scroll
            .show(ui, |ui| {
                let width = ui.available_width();
                ui.allocate_ui_with_layout(
                    egui::vec2(width, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        let header_top = ui.cursor().top();
                        let value = build(ui);
                        paint_header_line(ui, header_top, header_height);
                        value
                    },
                )
                .inner
            })
            .inner
    })
    .inner
}

/// 算每列宽度与内容总宽。
///
/// 自然宽度之和小于可用宽度时，多出来的空间按 `grow` 分给文本列（站名、区段）；
/// 一个可长宽的列都没有时全给最后一列。放不下则保持自然宽度，交给外层横向滚动——
/// 时刻和站名宁可横着滑，也不挤成省略号。
pub(super) fn column_widths<C>(
    specs: &[columns::Spec<C>],
    available: f32,
    spacing: f32,
) -> (Vec<f32>, f32) {
    let gaps = spacing * specs.len().saturating_sub(1) as f32;
    let natural: f32 = specs.iter().map(|spec| spec.width).sum::<f32>() + gaps;
    let mut widths: Vec<f32> = specs.iter().map(|spec| spec.width).collect();
    let slack = available - natural;
    if slack > 0.0 && !widths.is_empty() {
        let growers: u32 = specs.iter().map(|spec| u32::from(spec.grow)).sum();
        if growers == 0 {
            if let Some(last) = widths.last_mut() {
                *last += slack;
            }
        } else {
            for (width, spec) in widths.iter_mut().zip(specs) {
                if spec.grow > 0 {
                    *width += slack * f32::from(spec.grow) / growers as f32;
                }
            }
        }
    }
    let total = widths.iter().sum::<f32>() + gaps;
    (widths, total.max(available))
}

/// 按列宽铺列。宽度由 [`table_widths`] 统一管，拖动改的是那份宽度。
pub(super) fn exact_columns<'a>(mut table: TableBuilder<'a>, widths: &[f32]) -> TableBuilder<'a> {
    for width in widths {
        table = table.column(Column::exact(*width));
    }
    table
}

/// 列集合：设置里挑过就按挑的来，否则按布局宽度自动挑（见 [`table_layout_width`]）。
///
/// 自然宽度里已经含了单元格的左右内边距（见 `columns::spec`），所以 [`cell_pad`]
/// 缩进的那份空白不会挤掉文字。
pub(super) fn table_specs<C: Copy>(
    custom: Option<&[C]>,
    auto: impl FnOnce(f32) -> Vec<C>,
    spec: fn(C) -> columns::Spec<C>,
    width: f32,
) -> Vec<columns::Spec<C>> {
    let picked = match custom {
        Some(picked) => picked.to_vec(),
        None => auto(width),
    };
    picked.iter().map(|column| spec(*column)).collect()
}

/// Esc 一次只关最上面的一层。
pub(super) enum EscapeTarget {
    ViaPage,
    ViaSide,
    Detail,
}

/// 结果表的键盘光标。
#[derive(Default)]
pub(super) struct TableCursor {
    /// 指向结果表里的**第几行**（不是车次下标）：同一趟车可能因为同城 / 多站
    /// 在站站结果里出现多次，用 train_index 当光标会在重复行之间来回跳。
    pub(super) row: Option<usize>,
    /// 是否已经用方向键 / 点行「接管」了键盘：接管之后 `Enter` 才打开详情。
    /// 搜索框里按 Enter 只到失焦（或跳到下一个输入框），不会顺手打开第一条。
    /// 方向键本身就会切详情，所以这里只影响 `Enter`。
    pub(super) armed: bool,
    /// 下一次渲染把光标行滚到可视区（排序后保持选中行可见）。
    pub(super) reveal: bool,
    /// 排序 chip 改过排序，等结果表按新顺序重排后决定光标落点。
    pub(super) reorder: bool,
}

impl TableCursor {
    /// 新结果默认落在第一行（没有结果时为空）。
    pub(super) fn at(count: usize) -> Self {
        Self {
            row: (count > 0).then_some(0),
            armed: false,
            reveal: false,
            reorder: false,
        }
    }

    /// 排序变化后的光标收尾。
    ///
    /// 用户还没接管光标（默认停在新结果的第一行）时，换排序应该从新顺序的第一行看起——
    /// 不能把「排序第一」当成用户选中的车次拖着滚到列表末尾。已经接管过光标（点过行 /
    /// 方向键选过，详情也开着）则保留原来那一趟，滚到它在新区里的位置。
    pub(super) fn settle_after_sort(&mut self, count: usize, previous: Option<usize>) {
        self.reorder = false;
        self.row = if count == 0 {
            None
        } else if self.armed {
            Some(previous.unwrap_or(0).min(count - 1))
        } else {
            Some(0)
        };
        self.reveal = true;
    }
}

pub(super) struct ResultRows<'a> {
    /// 数据行数。
    pub(super) count: usize,
    /// 「当日开行」的行数：它之后的行算不开行（上面加一条横线）。
    pub(super) running: usize,
    /// 第 `index` 行对应的车次下标：打开详情时交给调用方。
    pub(super) id: &'a dyn Fn(usize) -> i64,
}

/// 一张结果表：列宽（含拖动 / 记忆）、表头换序与分隔线、行高与点击。
///
/// 三张结果表本来各抄了一遍这段骨架，差别只在「列集合」和「每格画什么」——
/// 这里只留一份：`cell` 画一格，返回被点中的车次下标。
///
/// 「当日不开行」的行整行画成灰字（状态列默认不显示，颜色就是两组的区分）。
///
/// 自适应列宽按 [`table_layout_width`]（不含右侧临时面板）算：打开、关闭详情时
/// 表格只会多出横向滚动，列与列宽都不动。
#[allow(clippy::too_many_arguments)]
pub(super) fn result_table<C: Copy>(
    ui: &mut Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    key: fn(C) -> &'static str,
    resizable: fn(C) -> bool,
    rows: ResultRows<'_>,
    cursor: &mut TableCursor,
    through_modal: bool,
    mut cell: impl FnMut(&mut Ui, C, usize),
) -> Option<i64> {
    let layout = table_layout_width(ui);
    let locale = i18n::locale(ui.ctx());
    // 列表头与常见单元格在英文 / 日文下更长：按当前界面语言放宽自然宽度（中文不变）。
    let localized: Vec<columns::Spec<C>> = specs
        .iter()
        .map(|spec| columns::localized_spec(*spec, locale))
        .collect();
    let specs = localized.as_slice();
    let spacing = theme::CELL_GAP_X;
    let dim_color = theme::meta_color(ui);
    let pitch = theme::list_row_height() + theme::table_row_gap();
    let height = theme::list_header_total() + rows.count as f32 * pitch + theme::GAP_S;
    // 键盘光标：上下 / Home / End / PageUp / PageDown 先算好，滚动到它，
    // `Enter` 当成点行（打开详情）。被文本输入、弹窗或模态吃掉时不抢键。
    // 结果变少（筛选 / 日期）时把光标夹回最后一行。
    if cursor.row.is_some_and(|row| row >= rows.count) {
        cursor.row = rows.count.checked_sub(1);
    }
    let page = ((ui.available_height() / pitch).floor() as isize).max(1) - 1;
    let intent = table_keys(
        ui,
        rows.count,
        cursor.row,
        cursor.armed,
        page.max(1),
        through_modal,
    );
    let mut scroll_to = cursor.reveal.then_some(cursor.row).flatten();
    cursor.reveal = false;
    let mut opened = None;
    if let Some(intent) = intent {
        if intent.moved {
            scroll_to = Some(intent.index);
        }
        cursor.row = Some(intent.index);
        cursor.armed = true;
        // 方向键 / Home / End / 翻页都直接切到这一趟（不按 Enter）：
        // 和点行一样交给调用方 `select_train`，已打开的经由窗口保持不动。
        opened = Some((rows.id)(intent.index));
    }
    let mut clicked = None;
    let mut clicked_index = None;
    scrollable_table(ui, salt, height, theme::list_header_total(), |ui| {
        let (computed, _) = column_widths(specs, layout, spacing);
        let mut widths = table_widths(
            ui,
            salt,
            specs,
            computed,
            key,
            column_viewport_of_localized(layout, locale),
        );
        apply_resize_drag(ui, salt, specs, &mut widths, resizable);
        let active = table_active_column(ui, salt);
        // 表格自己不再套滚动区（外面 `scrollable_table` 已经是一层），
        // 所以把目标行折算成 rect 交给外层滚动区，`scroll_to_row` 在这里不起作用。
        if let Some(index) = scroll_to {
            let top = ui.cursor().top() + theme::list_header_total();
            let rect = egui::Rect::from_min_size(
                egui::pos2(ui.max_rect().left(), top + index as f32 * pitch),
                egui::vec2(1.0, pitch),
            );
            // 已经看得到的行不要为了「居中」再滚一下：排序/方向键时列表少动一次，
            // 也避免滚动动画把行从鼠标底下扫过去。
            if !ui.clip_rect().contains_rect(rect) {
                ui.scroll_to_rect(rect, Some(egui::Align::Center));
            }
        }
        let table = exact_columns(
            TableBuilder::new(ui)
                .id_salt(salt)
                .striped(true)
                // 行只要点击、不要键盘焦点：焦点会被 Tab 逐个停住，且和「光标」两套高亮打架；
                // 键盘上下键统一走 `table_keys`，`Enter` 也由它转成点行。
                .sense(Sense::CLICK)
                .drag_to_scroll(egui::scroll_area::DragScroll::Never)
                .auto_shrink([false, false])
                .cell_layout(cell_layout()),
            &widths,
        );
        // 单元格右边界直接取自表头实际画出来的位置：滚动、内边距都由它兜底，
        // 不用自己拿宽度累加（累加对不上只会在滚动时偏几十点）。
        let mut edges: Vec<f32> = Vec::with_capacity(specs.len());
        let mut cells: Vec<egui::Rect> = Vec::with_capacity(specs.len());
        let mut first_row: Option<egui::Rect> = None;
        table
            .header(theme::list_header_height(), |mut header| {
                for (index, spec) in specs.iter().enumerate() {
                    header.col(|ui| {
                        edges.push(ui.max_rect().right());
                        cells.push(ui.max_rect());
                        cell_pad(ui, |ui| column_head(ui, spec, active == Some(index)));
                    });
                }
            })
            .body(|body| {
                body.rows(theme::list_row_height(), rows.count, |mut row| {
                    let index = row.index();
                    let id = (rows.id)(index);
                    // 只高亮光标所在的那一行：同一趟车的重复行不会一起被选中。
                    row.set_selected(cursor.row == Some(index));
                    if rows.running > 0 && index == rows.running {
                        row.set_overline(true);
                    }
                    for spec in specs {
                        row.col(|ui| {
                            cell_pad(ui, |ui| {
                                if index >= rows.running {
                                    // 不开行的行统一灰字：状态列只是可选信息，颜色才是分界。
                                    ui.visuals_mut().override_text_color = Some(dim_color);
                                }
                                cell(ui, spec.column, index);
                            });
                        });
                    }
                    // 记第一个画出来的行（滚动后不一定是第 1 行）给分隔线做基准：
                    // 只写 `index == 0` 的话，滚下去就没有可拖的分隔线了。
                    if first_row.is_none() {
                        first_row = Some(row.response().rect);
                    }
                    if row.response().clicked() {
                        clicked = Some(id);
                        clicked_index = Some(index);
                    }
                });
            });
        table_header_drag(ui, salt, specs, &cells, key, resizable);
        table_resize_handles(
            ui,
            salt,
            specs,
            &mut widths,
            TableGeometry {
                edges: &edges,
                first_row,
                header_height: theme::list_header_total(),
            },
            resizable,
        );
    });
    if let Some(id) = clicked {
        cursor.row = clicked_index;
        cursor.armed = true;
        opened = opened.or(Some(id));
    }
    opened
}

/// 键盘把光标移到哪一行：`delta` 是上下 / 翻页的偏移，`jump` 是 Home / End。
///
/// 单独拎出来便于测试：没有光标时向下从第一行开始、向上从最后一行开始；
/// 越界一律夹到 `0..count`。
pub(crate) fn keyboard_index(
    count: usize,
    current: Option<usize>,
    delta: isize,
    jump: Option<usize>,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    if let Some(index) = jump {
        return Some(index.min(count - 1));
    }
    let base = current.map_or(if delta >= 0 { -1 } else { count as isize }, |index| {
        index as isize
    });
    Some((base + delta).clamp(0, count as isize - 1) as usize)
}

pub(crate) struct TableKey {
    pub(crate) index: usize,
    pub(crate) moved: bool,
    /// 这一下是 Enter（在光标已接管后按的），调用方据此决定是否打开详情；
    /// 只是方向键挪到同一行（到头了）时 `moved` 为假、`enter` 也为假。
    pub(crate) enter: bool,
}

/// 读一次键盘：返回要移动到的行与是否要打开它。
///
/// 只在没有文本输入、没有弹窗 / 模态时接管，避免和搜索框、日期选择、列设置抢键。
pub(crate) fn table_keys(
    ui: &Ui,
    count: usize,
    cursor: Option<usize>,
    armed: bool,
    page: isize,
    through_modal: bool,
) -> Option<TableKey> {
    if count == 0 {
        return None;
    }
    let ctx = ui.ctx();
    // 经由这类「详情自己的窗口」打开时仍然允许切车次（内容跟着换）；
    // 列设置、日期弹窗等其它模态照旧挡住方向键。
    if ctx.any_popup_open()
        || (!through_modal && ctx.memory(|memory| memory.top_modal_layer().is_some()))
    {
        return None;
    }
    let current = cursor.filter(|row| *row < count);

    // 单行搜索框里按 ↑↓：把键盘直接交给结果表（←/→/Home/End 仍归输入框）。
    // 桌面常见操作——查完直接上下挑车次，不用先 Tab 或点一下表格。
    if ctx.text_edit_focused() {
        let mut delta = 0;
        ctx.input_mut(|input| {
            if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                delta += 1;
            }
            if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                delta -= 1;
            }
        });
        if delta == 0 {
            return None;
        }
        ctx.memory_mut(|memory| memory.stop_text_input());
        let index = keyboard_index(count, current, delta, None)?;
        return Some(TableKey {
            index,
            moved: true,
            enter: false,
        });
    }

    let mut delta = 0;
    let mut jump = None;
    let mut enter = false;
    ctx.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
            delta += 1;
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
            delta -= 1;
        }
        if input.consume_key(Modifiers::NONE, Key::PageDown) {
            delta += page;
        }
        if input.consume_key(Modifiers::NONE, Key::PageUp) {
            delta -= page;
        }
        if input.consume_key(Modifiers::NONE, Key::Home) {
            jump = Some(0);
        }
        if input.consume_key(Modifiers::NONE, Key::End) {
            jump = Some(count - 1);
        }
        // 方向键已经会切详情；Enter 只当成「再选一次当前行」，顺手吃掉，
        // 免得被别的按钮捡走。空表 / 没接管过键盘时不碰。
        if armed && current.is_some() && input.consume_key(Modifiers::NONE, Key::Enter) {
            enter = true;
        }
    });
    if delta == 0 && jump.is_none() && !enter {
        return None;
    }
    // 用方向键接管之后，把键盘焦点从按钮 / 链接上收回来：
    // 否则下一帧的 Enter 会先被那个按钮吃掉（比如 Tab 到「清空」后按 Enter 会清掉查询）。
    if let Some(focused) = ctx.memory(|memory| memory.focused()) {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    let index = keyboard_index(count, current, delta, jump)?;
    Some(TableKey {
        index,
        moved: current != Some(index),
        enter,
    })
}

#[cfg(test)]
pub(super) mod max_height_tests {
    use super::*;

    /// 跟在一张滚动表格下面的控件（详情底部面板里的「经由」入口）不能掉出栏外。
    ///
    /// `scrollable_table` 里的滚动区是 `auto_shrink([false, false])`：不框高度的话它会
    /// 把整栏剩余高度全占完，后面的控件于是画到了栏（以及窗口）底边外面，鼠标点不到。
    #[test]
    fn content_below_the_table_stays_inside() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let column = egui::vec2(400.0, 400.0);
        let mut trigger = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(column, Layout::top_down(Align::Min), |ui| {
                    scrollable_table_with_max_height(
                        ui,
                        "max_height_test",
                        320.0,
                        30.0,
                        Some(320.0),
                        |_| {},
                    );
                    ui.add_space(theme::GAP_S);
                    trigger = ui.label("经由").rect;
                });
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        assert!(
            trigger.bottom() <= column.y + 0.5,
            "入口画到了栏外：{trigger:?}，栏高 {}。滚动区吃满了剩余高度，`max_height` 没起作用？",
            column.y
        );
    }
}

#[cfg(test)]
pub(super) mod coast_tests {
    use super::*;

    /// 每帧走一遍，返回累计位移与帧数。
    fn coast(velocity: f32, dt: f32, kinetic: egui::style::KineticScrollStyle) -> (f32, u32) {
        let (mut velocity, mut total, mut frames) = (velocity, 0.0, 0);
        while let Some((delta, decayed)) = coast_step(velocity, dt, kinetic) {
            total += delta;
            velocity = decayed;
            frames += 1;
            assert!(frames < 100_000, "滑行没能停下来");
        }
        (total, frames)
    }

    /// 总滑行距离就是「松手速度 × 衰减时间」，且换帧率不该变——这条对着
    /// egui 的 `AxisPhysics::step` 的注释（`coast distance = v₀ × decay_time`）。
    #[test]
    fn coast_distance_matches_velocity_times_decay() {
        let kinetic = egui::style::KineticScrollStyle::default();
        for velocity in [200.0, 1_000.0, 4_000.0] {
            let (slow, _) = coast(velocity, 1.0 / 30.0, kinetic);
            let (normal, _) = coast(velocity, 1.0 / 60.0, kinetic);
            let (fast, _) = coast(velocity, 1.0 / 144.0, kinetic);
            let expected = velocity * kinetic.decay_time;
            for (label, actual) in [("30fps", slow), ("60fps", normal), ("144fps", fast)] {
                let err = (actual - expected).abs() / expected;
                assert!(
                    err < 0.01,
                    "{label} 下 {velocity} 点/秒滑了 {actual}，期望约 {expected}"
                );
            }
        }
    }

    /// 符号跟着手指：往下划（正速度）内容往下走，往上划反过来；两者对称。
    #[test]
    fn coast_keeps_drag_direction() {
        let kinetic = egui::style::KineticScrollStyle::default();
        let (down, _) = coast(800.0, 1.0 / 60.0, kinetic);
        let (up, _) = coast(-800.0, 1.0 / 60.0, kinetic);
        assert!(down > 0.0, "往下划的滑行位移应为正，实际 {down}");
        assert!(up < 0.0, "往上划的滑行位移应为负，实际 {up}");
        assert!((down + up).abs() < 0.01, "两个方向应对称：{down} / {up}");
    }

    /// 关掉惯性（`decay_time = 0`）、速度小到滑不出 `stop_distance`、松手时速度为 0，
    /// 都不该再滚。
    #[test]
    fn coast_stops_when_disabled_or_negligible() {
        let default = egui::style::KineticScrollStyle::default();
        let off = egui::style::KineticScrollStyle {
            decay_time: 0.0,
            ..default
        };
        assert!(
            coast_step(1_000.0, 1.0 / 60.0, off).is_none(),
            "关掉惯性不该滑"
        );
        assert!(
            coast_step(0.0, 1.0 / 60.0, default).is_none(),
            "速度为 0 不该滑"
        );
        // 滑行距离 = v × decay_time，默认 stop_distance 0.5 → 速度低于 1 点/秒就停。
        let slow = default.stop_distance / default.decay_time;
        assert!(
            coast_step(slow * 0.99, 1.0 / 60.0, default).is_none(),
            "滑不出 stop_distance 就该停"
        );
        assert!(
            coast_step(slow * 1.01, 1.0 / 60.0, default).is_some(),
            "刚超过阈值还该继续滑"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    /// 含 CJK 的线路文本取实际字形字体的行盒；纯拉丁（哪怕箭头落到 CJK 字体）不抬高。
    #[test]
    fn cjk_line_height_only_lifts_cjk_text() {
        let primary = 17.22;
        // 空格走 Ubuntu、汉字走思源：取最大值。
        let faces = [17.22_f32, 21.72, 21.72];
        assert_eq!(
            cjk_line_height("深圳机场 → 白云机场北", primary, faces.into_iter()),
            Some(21.72),
            "中文线路应取 CJK 字体的行盒"
        );
        assert_eq!(
            cjk_line_height(
                "Beijing South → Shanghai Hongqiao",
                primary,
                faces.into_iter()
            ),
            None,
            "英文线路里的箭头不该把行高抬成 CJK 字体的"
        );
        assert_eq!(
            cjk_line_height("東京 → 新大阪", primary, [15.0_f32, 19.95].into_iter()),
            Some(19.95),
            "日文线路同样按实际字形字体的行盒"
        );
        assert_eq!(
            cjk_line_height("北京南 → 上海虹桥", primary, [15.0_f32].into_iter()),
            None,
            "字形字体行盒不比主字体高时保持默认"
        );
    }

    /// 在 `width` 宽的详情栏里画一帧标题栏，返回其中线路文本各行的（y、行高）。
    fn header_route_rows(ctx: &egui::Context, detail: &TrainDetail, width: f32) -> Vec<(f32, f32)> {
        let mut rows = Vec::new();
        let mut picked = None;
        let mut header = HeaderState {
            open: None,
            close_label: "关闭",
            close: false,
            back: None,
            stop_all: columns::StopColumn::ALL,
        };
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(width, 120.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        header_ui(
                            ui,
                            detail,
                            true,
                            None,
                            &mut header,
                            ColumnTable {
                                salt: "header_route_test",
                                title: "停站表",
                                picked: &mut picked,
                                auto: Vec::new(),
                            },
                            egui::vec2(width, 120.0),
                        );
                    },
                );
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();
        fn collect(shape: &egui::Shape, out: &mut Vec<(f32, f32)>) {
            match shape {
                egui::Shape::Text(text) if text.galley.text().contains('→') => {
                    out.extend(text.galley.rows.iter().map(|row| (row.pos.y, row.size.y)));
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut rows);
        }
        rows
    }

    /// 中文起终点在窄栏里折成两行时，行距要按实际 CJK 字体的行盒来，不能沿用
    /// Ubuntu 主字体的 17 点行距（汉字几乎占满 em 盒，两行会贴在一起）；纯英文保持默认。
    #[test]
    fn wrapped_cjk_route_uses_cjk_font_row_height() {
        let ctx = egui::Context::default();
        fonts::install(&ctx, &[], Locale::ZhCn);
        i18n::install(&ctx, Locale::ZhCn, Locale::ZhCn);
        theme::install(&ctx, theme::Pointer::Mouse);

        let mut train = summary(20261228, 20991231);
        train.code = "C7202".to_owned();
        train.first = "深圳机场".to_owned();
        train.last = "白云机场北".to_owned();
        let detail = TrainDetail {
            summary: train,
            stops: Vec::new(),
        };

        // 测试机没装中文字体时汉字会退化成豆腐块，走不到这条路径
        // （与 fonts.rs 依赖系统字体的用例同口径）。
        let mut cjk_face = false;
        let mut primary = 0.0_f32;
        let mut probe = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let font = egui::FontId::proportional(theme::FONT_BODY);
                primary = ui.ctx().fonts_mut(|fonts| fonts.row_height(&font));
                cjk_face = route_line_height(ui, "深圳机场", &font).is_some();
            });
        });
        probe.textures_delta.clear();
        if !cjk_face {
            return;
        }

        let zh = header_route_rows(&ctx, &detail, 240.0);
        assert!(zh.len() >= 2, "中文起终点在 240 点栏里应折成两行：{zh:?}");
        let zh_pitch = zh[1].0 - zh[0].0;
        assert!(
            zh_pitch > primary + 1.0,
            "中文折行行距 {zh_pitch:.2} 应取 CJK 字体的行盒（主字体 Ubuntu 只有 {primary:.2}）：{zh:?}"
        );

        // 英文界面 / 数据：同样的站名换成拉丁译名，行高保持默认。
        i18n::install(&ctx, Locale::En, Locale::En);
        let en = header_route_rows(&ctx, &detail, 240.0);
        assert!(en.len() >= 2, "英文起终点在同一栏宽下也应折行：{en:?}");
        let en_pitch = en[1].0 - en[0].0;
        assert!(
            (en_pitch - primary).abs() < 1.0,
            "纯拉丁线路应保持默认行距 {primary:.2}，实际 {en_pitch:.2}：{en:?}"
        );
    }

    /// 排序切换后的光标：被动默认第一行回到新顺序的开头；用户已接管则保持原行。
    #[test]
    fn settle_after_sort_resets_passive_cursor_and_keeps_armed_selection() {
        let mut passive = TableCursor::at(20);
        passive.row = Some(0);
        // 模拟第一行在倒序后跑到最后一行，用行身份定位回来的是最后一行。
        passive.settle_after_sort(20, Some(19));
        assert_eq!(passive.row, Some(0), "默认被动选择应回到新排序开头");
        assert!(passive.reveal, "回到开头后应滚到可视区");
        assert!(!passive.reorder, "收尾后不应留下待处理标记");

        let mut armed = TableCursor::at(20);
        armed.armed = true;
        armed.row = Some(0);
        armed.reorder = true;
        armed.settle_after_sort(20, Some(19));
        assert_eq!(armed.row, Some(19), "用户选过的车次应保持选中");
        assert!(armed.reveal);
        assert!(!armed.reorder);

        // 原来那一趟被筛掉 / 没找到时退回开头，空表没有光标。
        armed.settle_after_sort(20, None);
        assert_eq!(armed.row, Some(0));
        armed.settle_after_sort(0, Some(3));
        assert_eq!(armed.row, None);
    }

    #[test]
    fn keyboard_index_moves_and_clamps() {
        // 没有光标：向下从第一行开始，向上从最后一行开始。
        assert_eq!(keyboard_index(5, None, 1, None), Some(0));
        assert_eq!(keyboard_index(5, None, -1, None), Some(4));
        // 普通移动与翻页。
        assert_eq!(keyboard_index(5, Some(2), 1, None), Some(3));
        assert_eq!(keyboard_index(5, Some(2), -1, None), Some(1));
        assert_eq!(keyboard_index(50, Some(10), 9, None), Some(19));
        // 越界夹住，不绕回。
        assert_eq!(keyboard_index(5, Some(4), 1, None), Some(4));
        assert_eq!(keyboard_index(5, Some(0), -1, None), Some(0));
        assert_eq!(keyboard_index(5, Some(1), 99, None), Some(4));
        // Home / End。
        assert_eq!(keyboard_index(5, Some(3), 0, Some(0)), Some(0));
        assert_eq!(keyboard_index(5, Some(1), 0, Some(4)), Some(4));
        assert_eq!(keyboard_index(5, Some(1), 0, Some(99)), Some(4));
        // 空表。
        assert_eq!(keyboard_index(0, None, 1, None), None);
    }
}
