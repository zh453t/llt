//! 表格与状态区的通用单元格渲染：文本格、状态圆点、计数行、在线开关与空态。

use super::*;

/// 两级空状态：标题 + 支持说明，纵向放在内容区偏上位置，避免大面积空白。
pub(crate) fn empty_state(ui: &mut Ui, title: &str, hint: &str) {
    let top = ((ui.available_height() - 80.0) * 0.34).clamp(32.0, 180.0);
    ui.add_space(top);
    ui.vertical_centered(|ui| {
        ui.label(bold(title).size(theme::FONT_SECTION));
        ui.add_space(theme::GAP_S);
        ui.label(RichText::new(hint).size(theme::FONT_HINT).weak());
    });
}

/// 表格单元格统一布局：水平靠左、垂直居中。
///
/// `egui_extras::TableBuilder` 的单元格默认继承外层 `ui.layout()`，在
/// 垂直面板里就是 `top_down(Align::Min)`，会让表头和内容都贴在 cell 左上角；
/// 显式指定这个布局后，单行的 `ui.label` 也会垂直居中。
/// 表格里的可跳转文字：常态用链接色，悬停补一条下划线 + 手型光标。
///
/// 用 `Label` 而不是 `egui::Link`，是为了保留 `.truncate()`——
/// 窄列里的长站名要截断，链接不能把列撑破。
pub(crate) fn link_cell(ui: &mut Ui, text: RichText, tip: impl Into<egui::WidgetText>) -> bool {
    link_cell_impl(ui, text, tip, false)
}

/// 同 [`link_cell`]，但文字放不下时在列宽内折行（停站表英文长站名用，行高由调用方加高）。
pub(crate) fn link_cell_wrapped(
    ui: &mut Ui,
    text: RichText,
    tip: impl Into<egui::WidgetText>,
) -> bool {
    link_cell_impl(ui, text, tip, true)
}

fn link_cell_impl(
    ui: &mut Ui,
    text: RichText,
    tip: impl Into<egui::WidgetText>,
    wrap: bool,
) -> bool {
    let color = ui.visuals().hyperlink_color;
    let text = text.color(color);
    let widget = if wrap {
        egui::Label::new(text).wrap().selectable(false)
    } else {
        egui::Label::new(text)
            .truncate()
            .selectable(false)
            // 悬停全文由下面的命中区统一给，别让 Label 再叠一层自动提示。
            .show_tooltip_when_elided(false)
    };
    let label = ui.add(widget);
    // 只有字形本身是入口；命中区向外放宽一点（鼠标 2/4，触摸 6/8），
    // 免得「缩小热区」变成「点不中」。放宽量仍小于行高的一半，不会串到相邻行。
    let pad = theme::link_hot_pad();
    let hit = label.rect.expand2(pad);
    let response = ui
        .interact(hit, ui.next_auto_id(), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tip);
    if response.hovered() || response.has_focus() {
        let rect = label.rect;
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 1.0,
            egui::Stroke::new(1.0, color),
        );
    }
    response.clicked()
}

pub(super) fn cell_layout() -> Layout {
    Layout::left_to_right(Align::Center)
}

/// 按钮里的文字居中：两侧各挂一颗可伸展的空 atom。
///
/// egui 0.38 的 `Button` 用 `Atoms` 排版，`min_size` 撑开后的对齐沿用所在 `Ui` 的布局
/// （竖排默认 `Align::Min`），只给 `min_size` 的文字会贴在左上。两边各放一颗
/// `Atom::grow()`，多出来的宽度平均分到两侧，文字在任意父布局里都保持水平居中。
pub(crate) fn centered_text_atoms(text: impl Into<egui::WidgetText>) -> egui::Atoms<'static> {
    egui::Atoms::new((egui::Atom::grow(), text.into(), egui::Atom::grow()))
}

/// 整宽 / 等宽的操作按钮（弹窗底部「清除筛选」「清除条件」「完成」这类）。
///
/// 用 `add_sized` 把按钮放进 `centered_and_justified` 的子布局里：egui 0.38 的
/// `Button` 在该布局下把文字对齐到正中间，不会因外层竖排 `Align::Min` 贴左上。
/// `primary` 用强调色底 + 反色文字标出主操作；`enabled=false` 保持普通禁用态。
pub(crate) fn action_button_ui(
    ui: &mut Ui,
    text: impl Into<String>,
    size: egui::Vec2,
    enabled: bool,
    primary: bool,
) -> egui::Response {
    let mut label = RichText::new(text.into()).size(theme::FONT_BODY);
    let mut fill = None;
    if primary {
        label = label.color(theme::primary_text());
        fill = Some(theme::primary_fill(ui));
    }
    let mut button = egui::Button::new(label).min_size(size);
    if let Some(fill) = fill {
        button = button.fill(fill);
    }
    ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, button))
        .inner
}

/// 可多选的筛选 chip：文字水平居中，并用 `min_width` 保证窄字（G / T / K）的热区。
///
/// 高度沿用 `interact_size.y`（调用方按触摸 / 鼠标设 `theme::control_height()` 或
/// `theme::chip_height()`）；宽度至少 `min_width`，由两侧 grow atom 把文字压在中间。
pub(crate) fn chip_button_ui(
    ui: &mut Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    min_width: f32,
) -> egui::Response {
    ui.add(
        egui::Button::selectable(selected, centered_text_atoms(text))
            .min_size(egui::vec2(min_width, 0.0))
            // gap 归零：两侧 grow atom 不额外撑宽 chip，尺寸只由文字与最小热区决定。
            .gap(0.0)
            // 未选中的筛选 chip 也要像按钮（默认 selectable 会隐藏边框，只剩一行字）。
            .frame_when_inactive(true),
    )
}

/// 单元格内容左右各留 `theme::CELL_PAD_X` 的内边距。
///
/// 各列的自然宽度（`columns::spec`）已经按「文字 + 两份内边距」量过，所以缩进的
/// 只是内容的可用矩形，文字不会被挤掉；右对齐的列（`right_label`）跟着缩进右侧，
/// 表格左右两沿、以及相邻两列的中间才会留出同样的空白。
pub(super) fn cell_pad(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    cell_pad_band(ui, None, add);
}

/// 同上，但内容只对齐到格子顶部高 `band` 的一条里（`None` = 整个格子）。
///
/// 停站表的换行行比普通行多出一条「标记行」：站名与时刻要留在上面那条里
/// （和上下行的水平线对齐），标记才挂在多出来的那条里，所以其余列不能整格居中。
pub(super) fn cell_pad_band(ui: &mut Ui, band: Option<f32>, add: impl FnOnce(&mut Ui)) {
    let rect = ui.max_rect();
    let pad = theme::CELL_PAD_X;
    let bottom = match band {
        Some(band) => (rect.top() + band).clamp(rect.top(), rect.bottom()),
        None => rect.bottom(),
    };
    let inner = egui::Rect::from_min_max(
        egui::pos2(rect.left() + pad, rect.top()),
        egui::pos2((rect.right() - pad).max(rect.left() + pad), bottom),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner), add);
}

/// 右对齐的一格，带悬停；票价 / 余票数字与「有 / 无」都走这里。
pub(super) fn right_value_cell(ui: &mut Ui, text: impl Into<String>, tip: Option<String>) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let response = ui.add(
            egui::Label::new(text.into())
                .truncate()
                .show_tooltip_when_elided(tip.is_none()),
        );
        if let Some(tip) = tip {
            response.on_hover_text(tip);
        }
    });
}

/// 按当前数据语言显示一个站名；返回借用原文 / 静态译文的字符串，调用方仍用原名做逻辑。
pub(super) fn localized_station<'a>(ui: &Ui, name: &'a str) -> &'a str {
    llt_i18n::data::place(i18n::data_locale(ui.ctx()), name)
}

/// 按当前数据语言显示「出发 → 到达」。
pub(super) fn localized_route_text(ui: &Ui, first: &str, last: &str) -> String {
    let locale = i18n::data_locale(ui.ctx());
    format!(
        "{} → {}",
        llt_i18n::data::place(locale, first),
        llt_i18n::data::place(locale, last)
    )
}

/// 车种类别一格：按数据语言显示，未收录回退原文。
pub(super) fn kind_cell(ui: &mut Ui, kind: &str) {
    let locale = i18n::data_locale(ui.ctx());
    let text = llt_i18n::data::train_type(locale, kind);
    ui.add(egui::Label::new(text).truncate());
}

/// 站名一格：窄列用省略号收尾，悬停看全名（按当前数据语言显示）。
pub(super) fn station_name_cell(ui: &mut Ui, name: &str) {
    let display = localized_station(ui, name).to_owned();
    ui.add(
        egui::Label::new(display.as_str())
            .truncate()
            .show_tooltip_when_elided(false),
    )
    .on_hover_text(display);
}

/// 列表表头下方的细线：给表头一个明确的下边界，避免表头“浮”在数据行上。
pub(super) fn paint_header_line(ui: &Ui, header_top: f32, height: f32) {
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter()
        .hline(ui.max_rect().x_range(), header_top + height, stroke);
}

/// 表格里的数值列右对齐，便于纵向比较。
pub(super) fn right_label(ui: &mut Ui, text: impl Into<egui::WidgetText>) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.label(text);
    });
}

pub(super) fn train_code_cell(ui: &mut Ui, code: &str, extra: Option<&str>) {
    let response = ui.add(
        egui::Label::new(bold(code).size(theme::FONT_BODY))
            .truncate()
            .show_tooltip_when_elided(false),
    );
    match extra {
        Some(extra) => response.on_hover_text(format!("{code} · {extra}")),
        None => response.on_hover_text(code),
    };
}

/// 始发 / 终到合并显示（站名按数据语言显示）；窄列用省略号，悬停看全文。
pub(super) fn route_cell(ui: &mut Ui, first: &str, last: &str) {
    let text = localized_route_text(ui, first, last);
    ui.add(
        egui::Label::new(text.as_str())
            .truncate()
            .show_tooltip_when_elided(false),
    )
    .on_hover_text(&text);
}

/// 在合并后的列表上方显示两组数量；列表本身按“开行在前、不开行在后”排序。
pub(super) fn show_counts(ui: &mut Ui, prefix: Option<String>, running: usize, not_running: usize) {
    // 计数只有一行文字，用比控件更矮的行高，避免结果列表上方出现多余留白。
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = 22.0;
        ui.horizontal(|ui| counts_line(ui, prefix, running, not_running));
    });
    ui.add_space(theme::GAP_XS);
}

/// 计数与后面那句 note 之间的分隔（`● 22 ○ 0   ·   19:56 更新`）。
pub(super) const NOTE_SEPARATOR: &str = "   ·   ";

/// 计数：`● 291 ○ 32`（当日开行 / 当日不开行），宽屏列表上方与触摸端底栏共用这一份。
///
/// 两者之和就是总数，所以不再另写一遍「N 趟直达」「N 条匹配」——窄屏那套一直是这么
/// 做的，宽屏现在统一过来。`note` 只放「加不出来」的信息：结果被截断、筛选前的总数、
/// 选中了几个站。没有结果时什么都不画。
///
/// 拼成**一段富文本**而不是一串 `ui.label`：只有「一个控件」才能在
/// `horizontal_wrapped` 里正确换行——一串 label 的宽度要在画完才知道，外层判定
/// 放不下时它已经画出界，右边会被裁掉（窄窗里实测就是「○ 当日不…」缺一截）。
/// 圆点占的是字形的位置，但画的是图元（见 [`paint_count_dots`]）：字形大小听回退
/// 字体的，同一行里 `●` 与 `○` 差一圈，换台机器又得重调字号。
pub(super) fn counts_line(ui: &mut Ui, note: Option<String>, running: usize, not_running: usize) {
    let Some(job) = counts_job(ui, note.as_deref(), running, not_running) else {
        return;
    };
    let accent = theme::accent(ui);
    let weak = theme::meta_color(ui);
    // 整行放得下就「不许内部折行」，让外层 `horizontal_wrapped` 把它整体挪到下一行
    // （和排序 chip 挤一行时，窄窗才不会折成半截）；连一整行都放不下时才退回自动折行。
    let text_width = ui
        .ctx()
        .fonts_mut(|fonts| fonts.layout_job(job.clone()))
        .size()
        .x;
    let wrap = if text_width <= ui.max_rect().width() {
        egui::TextWrapMode::Extend
    } else {
        egui::TextWrapMode::Wrap
    };
    // 用 `layout_in_ui` 而不是 `ui.add`：要把 Label 自己排版得到的 galley 拿回来，
    // 圆点才知道该落在哪一行、哪个位置（右对齐那一栏的起始 x 也由它算）。
    let (pos, galley, response) = egui::Label::new(job)
        .selectable(false)
        .wrap_mode(wrap)
        .layout_in_ui(ui);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), galley.text())
    });
    if ui.is_rect_visible(response.rect) {
        ui.painter()
            .galley(pos, galley.clone(), ui.visuals().text_color());
        paint_count_dots(ui.painter(), pos, &galley, accent, weak);
    }
}

/// 计数的富文本：[`counts_line`] 画它；要量宽度（决定放不放得下别的东西）也用它，
/// 两边不能各写一份。
pub(super) fn counts_job(
    ui: &Ui,
    note: Option<&str>,
    running: usize,
    not_running: usize,
) -> Option<egui::text::LayoutJob> {
    if running + not_running == 0 {
        return None;
    }
    let weak = theme::meta_color(ui);
    let text = theme::meta_color(ui);
    let meta_size = theme::FONT_META;
    let mut job = egui::text::LayoutJob::default();
    let push = |job: &mut egui::text::LayoutJob, text: &str, color: egui::Color32, size: f32| {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(size),
                color,
                ..Default::default()
            },
        );
    };
    // 圆点留字形占位但画成透明：位置（第几行、贴哪个数字）还是文字排版算出来的，
    // 真正画下去的是一对同外径的正圆，见 `paint_count_dots`。
    push(&mut job, "●", egui::Color32::TRANSPARENT, 9.0);
    push(&mut job, &format!(" {running}"), text, meta_size);
    push(&mut job, "  ", text, meta_size);
    push(&mut job, "○", egui::Color32::TRANSPARENT, 9.0);
    push(&mut job, &format!(" {not_running}"), weak, meta_size);
    if let Some(note) = note {
        push(&mut job, NOTE_SEPARATOR, weak, meta_size);
        push(&mut job, note, weak, meta_size);
    }
    Some(job)
}

/// 计数那一行占多宽：要不要把一句话当 note 挂在后面，先按这个量一下。
pub(super) fn counts_width(ui: &Ui, running: usize, not_running: usize) -> f32 {
    counts_job(ui, None, running, not_running)
        .map(|job| ui.ctx().fonts_mut(|fonts| fonts.layout_job(job)).size().x)
        .unwrap_or(0.0)
}

/// 在线查询的开关：一次打开实时票价、余票（线路校正待实现）。
pub(super) fn online_toggle(ui: &mut Ui, enabled: &mut bool, online: &mut OnlineQueries) {
    let before = *enabled;
    ui.checkbox(enabled, meta(i18n::tr(ui.ctx(), TrKey::CellsOnlineToggle)))
        .on_hover_text(i18n::tr(ui.ctx(), TrKey::CellsOnlineTip));
    if before && !*enabled {
        online.cancel();
    }
}

/// 在线查询的状态文字 + 「重试」，给桌面的排序行用（触摸屏底栏另有一套：
/// 状态并进计数当 note，见 [`LltApp::od_bar`]）。
///
/// 这里按「截断」画：外层是 `horizontal_wrapped`，整块放不下时它会自己挪到下一行，
/// 文字自己再折一次只会把一行拆成两半。
pub(super) fn online_status(ui: &mut Ui, online: &mut OnlineQueries) {
    if let Some(status) = online.status(i18n::locale(ui.ctx())) {
        // 失败原因可能是一整句英文 / 日文，不能截断：超出一行时在可用宽内折行，
        // 悬停仍可看完整原文（外层 `horizontal_wrapped` 放不下时也会整块挪到下一行）。
        let hover = status.clone();
        ui.add(
            egui::Label::new(meta(&status).weak())
                .wrap()
                .selectable(false),
        )
        .on_hover_text(hover);
    }
    if online.has_error()
        && ui
            .small_button(i18n::tr(ui.ctx(), TrKey::CellsRetry))
            .clicked()
    {
        online.retry();
    }
}

/// 画一个开行状态圆点：实心 = 当日开行，空心 = 当日不开行。
///
/// 用图元画而不是写 `●` / `○`：字形大小由回退字体决定，`○` 往往比 `●` 小一圈
/// （本机是六成），一条计数里两个点看起来像两个层级。空心取同一个外径
/// （`radius` 减掉半个描边），两个圆外沿正好一样大。
pub(super) fn paint_status_dot(
    painter: &egui::Painter,
    center: egui::Pos2,
    diameter: f32,
    filled: bool,
    color: Color32,
) {
    let radius = diameter * 0.5;
    if filled {
        painter.circle_filled(center, radius, color);
    } else {
        let stroke = (diameter * 0.2).max(1.0);
        painter.circle_stroke(
            center,
            radius - stroke * 0.5,
            egui::Stroke::new(stroke, color),
        );
    }
}

/// 按 `galley` 里 `●` / `○` 的位置补画圆点（那两个字形本身是透明的）。
///
/// 圆点落在字形的**进给格**中间、基线以上 `0.35 em` 处（数字的上下中线），
/// 所以折行、右对齐、和数字的间距都还是文字排版说了算，换字体也不会跑位。
pub(super) fn paint_count_dots(
    painter: &egui::Painter,
    origin: egui::Pos2,
    galley: &egui::Galley,
    accent: Color32,
    weak: Color32,
) {
    let diameter = theme::dot_diameter(theme::FONT_META);
    let above_baseline = theme::FONT_META * 0.35;
    for row in &galley.rows {
        for glyph in &row.glyphs {
            let (filled, color) = match glyph.chr {
                '●' => (true, accent),
                '○' => (false, weak),
                _ => continue,
            };
            let center = egui::pos2(
                origin.x + row.pos.x + glyph.pos.x + glyph.advance_width * 0.5,
                origin.y + row.pos.y + glyph.pos.y - above_baseline,
            );
            paint_status_dot(painter, center, diameter, filled, color);
        }
    }
}

/// 合并列表中的状态圆点：● 当日开行，○ 当日不开行。
pub(super) fn status_cell(ui: &mut Ui, running: bool) {
    let (color, tip) = if running {
        (
            ui.visuals().hyperlink_color,
            i18n::tr(ui.ctx(), TrKey::CellsRunning),
        )
    } else {
        (
            ui.visuals().weak_text_color(),
            i18n::tr(ui.ctx(), TrKey::CellsNotRunning),
        )
    };
    let diameter = theme::dot_diameter(theme::FONT_META);
    // 先把整格占下来，再画在格子中心：只要圆点那么大的一块时，justified 布局
    // 会把它顶到列尾（实测状态列的点贴在右边框上）。
    ui.centered_and_justified(|ui| {
        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        paint_status_dot(ui.painter(), rect.center(), diameter, running, color);
        response.on_hover_text(tip)
    });
}

#[cfg(test)]
pub(super) mod status_dot_tests {
    use super::*;

    /// 计数那一行画的是两个**图元圆点**，外径一样大（实心 = 空心半径 + 半个描边）。
    ///
    /// 以前用的是 `●` / `○` 字形：`○` 在回退字体里只有 `●` 的六成，一条计数里
    /// 两个点看着像两个层级。这个用例守住「两个圆 + 外径相等、而且真的画了圆」。
    #[test]
    fn counts_draw_two_even_dots() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| counts_line(ui, None, 7, 3));
            });
        });
        // 字体纹理增量必须被消费掉，否则 epaint 的 TexturesDelta 在 drop 时 panic。
        output.textures_delta.clear();

        let mut circles = Vec::new();
        for clipped in &output.shapes {
            collect_circles(&clipped.shape, &mut circles);
        }
        assert_eq!(circles.len(), 2, "应当正好画两个圆点（● 与 ○）");

        let diameter = theme::dot_diameter(theme::FONT_META);
        let filled = circles
            .iter()
            .find(|circle| circle.fill != egui::Color32::TRANSPARENT)
            .expect("少一个实心圆点");
        let hollow = circles
            .iter()
            .find(|circle| circle.fill == egui::Color32::TRANSPARENT)
            .expect("少一个空心圆点");
        assert!((filled.radius - diameter * 0.5).abs() < 0.01);
        // 空心圆的外沿（半径 + 半个描边）要和实心圆一样大。
        assert!(
            (hollow.radius + hollow.stroke.width * 0.5 - filled.radius).abs() < 0.01,
            "空心圈外径 {}，实心圆 {}，两者应当一样大",
            hollow.radius + hollow.stroke.width * 0.5,
            filled.radius
        );
    }

    /// 英文失败原因是一整句长文案：在线状态应折行并保留全文，不再被截断。
    #[test]
    fn online_failure_status_wraps_instead_of_truncating() {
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
        let mut online = OnlineQueries::default();
        let date = jiff::civil::Date::new(2027, 1, 3).unwrap();
        online.sync(
            &ctx,
            None,
            true,
            crate::online::QueryId {
                from: "北京南".to_owned(),
                to: "上海虹桥".to_owned(),
                date,
            },
            &[crate::online::Key {
                from: "北京南".to_owned(),
                to: "上海虹桥".to_owned(),
                date,
            }],
            &HashMap::new(),
        );
        online.seed_error_for_test("connection timed out while contacting the timetable service");
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(220.0, 120.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.horizontal_wrapped(|ui| online_status(ui, &mut online));
                    },
                );
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let status = texts
            .iter()
            .find(|text| text.galley.text().contains("online data unavailable"))
            .expect("应画出失败状态");
        assert!(
            status.galley.rows.len() > 1,
            "220 点宽下长失败句应折行：rows={} text={:?}",
            status.galley.rows.len(),
            status.galley.text()
        );
        assert!(
            status.galley.text().contains("timetable service"),
            "状态文字不能被截掉末尾：{:?}",
            status.galley.text()
        );
    }

    fn collect_circles(shape: &egui::Shape, out: &mut Vec<egui::epaint::CircleShape>) {
        match shape {
            egui::Shape::Circle(circle) => out.push(*circle),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_circles(shape, out);
                }
            }
            _ => {}
        }
    }

    /// 弹窗底部的整宽按钮在竖排 `Align::Min` 父布局里文字必须水平垂直居中；
    /// 窄字 chip（G / T / K）按最小宽度撑开后文字也居中，热区达到触摸宽度。
    #[test]
    fn action_and_chip_buttons_center_their_text() {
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
        // 全局 POINTER 只写一次：这里用 Mouse，别把同进程后面的桌面树视图测试带成 Touch。
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut action_rect = egui::Rect::NOTHING;
        let mut chip_rect = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(364.0);
                let size = egui::vec2(364.0, theme::control_height());
                action_rect = action_button_ui(ui, "清除筛选", size, true, false).rect;
                ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
                    ui.spacing_mut().button_padding = theme::chip_padding();
                    chip_rect = chip_button_ui(
                        ui,
                        true,
                        RichText::new("G").size(theme::FONT_META),
                        theme::chip_min_width(),
                    )
                    .rect;
                });
            });
        });
        output.textures_delta.clear();
        let mut texts = Vec::new();
        for clipped in &output.shapes {
            collect_text(&clipped.shape, &mut texts);
        }
        let action = texts
            .iter()
            .find(|text| text.galley.text() == "清除筛选")
            .expect("应画出「清除筛选」按钮文字");
        let action_center = action.visual_bounding_rect().center();
        assert!(
            (action_center.x - action_rect.center().x).abs() < 2.0
                && (action_center.y - action_rect.center().y).abs() < 2.0,
            "整宽按钮文字应在按钮正中：文字中心 {action_center:?}，按钮中心 {:?}",
            action_rect.center()
        );
        let chip = texts
            .iter()
            .find(|text| text.galley.text() == "G")
            .expect("应画出「G」字头 chip");
        assert!(
            (chip_rect.width() - theme::chip_min_width()).abs() < 0.6,
            "单字母 chip 应正好按最小宽度撑开（不因 grow atom 额外变宽）：{chip_rect:?}"
        );
        let chip_center = chip.visual_bounding_rect().center();
        assert!(
            (chip_center.x - chip_rect.center().x).abs() < 2.0,
            "放宽后的 chip 文字应水平居中：文字中心 {chip_center:?}，chip 中心 {:?}",
            chip_rect.center()
        );
    }

    /// 放不下、折成两行时，两个圆点要各跟着自己那一行走（位置取自 galley 的字形）。
    #[test]
    fn dots_follow_wrapped_rows() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // 够窄，一行肯定放不下：计数那一行会自己折成两行。
                ui.allocate_ui_with_layout(
                    egui::vec2(70.0, 80.0),
                    Layout::left_to_right(Align::Min),
                    |ui| counts_line(ui, None, 1_234_567, 7_654_321),
                );
            });
        });
        output.textures_delta.clear();

        let mut circles = Vec::new();
        for clipped in &output.shapes {
            collect_circles(&clipped.shape, &mut circles);
        }
        assert_eq!(circles.len(), 2, "应当正好画两个圆点（● 与 ○）");
        let ys: Vec<f32> = circles.iter().map(|circle| circle.center.y).collect();
        assert!(
            (ys[0] - ys[1]).abs() > 5.0,
            "两个圆点应当分在两行，实测 y = {ys:?}"
        );
    }
}
