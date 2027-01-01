//! 结果表的列宽：记忆、按窗口宽度分配、表头拖动 / 触摸长按调整列宽。

use super::*;

/// 有「列宽记忆」的四张表：配置里按 od / train / station / stops 分开存，
/// 界面状态里按绘制用的 `salt` 分开存，两边靠这张表对应。
#[derive(Debug, Clone, Copy)]
pub(super) enum WidthTable {
    Od,
    Train,
    Station,
    Stops,
}

impl WidthTable {
    pub(super) const ALL: [Self; 4] = [Self::Od, Self::Train, Self::Station, Self::Stops];

    /// 绘制这些表时用的 `salt`（与 `table_widths` 的入参一致）。
    pub(super) fn salt(self) -> &'static str {
        match self {
            Self::Od => "od_results",
            Self::Train => "train_results",
            Self::Station => "station_board",
            Self::Stops => "train_stops",
        }
    }

    pub(super) fn get(self, widths: &config::ColumnWidths) -> Option<&config::ColumnWidth> {
        match self {
            Self::Od => widths.od.as_ref(),
            Self::Train => widths.train.as_ref(),
            Self::Station => widths.station.as_ref(),
            Self::Stops => widths.stops.as_ref(),
        }
    }

    pub(super) fn set(self, widths: &mut config::ColumnWidths, value: Option<config::ColumnWidth>) {
        match self {
            Self::Od => widths.od = value,
            Self::Train => widths.train = value,
            Self::Station => widths.station = value,
            Self::Stops => widths.stops = value,
        }
    }
}

/// 启动时窗口还在收敛（`fit_window` 异步改尺寸）最多允许几帧不匹配。
///
/// 配置里的 `viewport` 是上一次**最终**窗口宽度量的，而启动首帧可能还是建议尺寸；
/// 先按保存宽度画，等窗口收敛到保存宽度；宽限用完仍对不上（用户真的换了窗口尺寸）
/// 才按新宽度重排。
pub(super) const SEED_SETTLE_DRAWS: u8 = 6;

/// 把配置里记住的列宽塞回界面状态，并记下「是按哪套布局量的」。
pub(super) fn seed_column_widths(ctx: &egui::Context, widths: &config::ColumnWidths) {
    for table in WidthTable::ALL {
        let Some(saved) = table.get(widths) else {
            continue;
        };
        if saved.widths.is_empty() {
            continue;
        }
        let values: Vec<f32> = saved.widths.iter().map(|width| f32::from(*width)).collect();
        let viewport = saved.viewport;
        let salt = table.salt();
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::unique((salt, "widths")), values);
            data.insert_temp(egui::Id::unique((salt, "widths_seeded")), viewport);
            data.insert_temp(
                egui::Id::unique((salt, "widths_seed_grace")),
                SEED_SETTLE_DRAWS,
            );
        });
    }
}

/// 每张表的列宽。
///
/// 首次、可视宽度变化、列集合变化时按内容重算；其余时候保留用户拖出来的宽度
/// （存在 egui 界面状态里，按 `salt` 区分；也会写进配置，下次启动照旧）。
/// `computed` 是这一帧算出的自适应宽度；`viewport` 是这帧按哪份宽度量的
/// （结果表用 [`table_layout_width`]，见那里的说明）。
pub(super) fn table_widths<C: Copy>(
    ui: &Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    computed: Vec<f32>,
    key: fn(C) -> &'static str,
    viewport: i32,
) -> Vec<f32> {
    let id = egui::Id::unique((salt, "widths"));
    let keys_id = egui::Id::unique((salt, "widths_keys"));
    let seeded_id = egui::Id::unique((salt, "widths_seeded"));
    let grace_id = egui::Id::unique((salt, "widths_seed_grace"));
    let keys: Vec<&'static str> = specs.iter().map(|spec| key(spec.column)).collect();
    let previous: Option<Vec<&'static str>> = ui.data(|data| data.get_temp(keys_id));
    ui.data_mut(|data| data.insert_temp(keys_id, keys.clone()));
    // 启动时从配置恢复的那一份：窗口尺寸对得上就认领；首帧窗口还没来得及被
    // `fit_window` 收敛时，宽限几个绘制帧先照保存宽度画，别把用户拖好的宽度洗掉。
    let (saved_viewport, widths_ok) = ui.data(|data| {
        (
            data.get_temp::<i32>(seeded_id),
            data.get_temp::<Vec<f32>>(id)
                .is_some_and(|widths| widths.len() == specs.len()),
        )
    });
    let mut seeded = false;
    let mut drop_seed = true;
    if let Some(saved_viewport) = saved_viewport {
        if (saved_viewport - viewport).abs() <= VIEWPORT_SLACK {
            seeded = widths_ok;
        } else {
            let grace = ui
                .data(|data| data.get_temp::<u8>(grace_id))
                .unwrap_or(SEED_SETTLE_DRAWS);
            if grace > 0 {
                // 窗口还在收敛：当前临时宽度可能连自动列集合都与保存时不同
                // （阀值边缘多/少一列），这一帧用 computed 画，但保存的宽度先留着，
                // 等窗口收敛到保存宽度再认领。
                seeded = widths_ok;
                drop_seed = false;
                ui.data_mut(|data| data.insert_temp(grace_id, grace - 1));
            }
        }
    }
    if drop_seed {
        ui.data_mut(|data| {
            data.remove::<i32>(seeded_id);
            data.remove::<u8>(grace_id);
            if saved_viewport.is_some() && !seeded {
                // 真的换了窗口尺寸（或列数已变）：旧布局量出来的宽度作废重算。
                data.remove::<Vec<f32>>(id);
            }
        });
    }
    let keep_saved_widths = !drop_seed;
    let changed = column_layout_changed(ui, salt, viewport);
    let stored: Option<Vec<f32>> = ui.data(|data| data.get_temp(id));
    let stored = stored.filter(|widths| widths.len() == specs.len());
    let stored = stored.and_then(|widths| {
        // 启动时从配置恢复的那份已经按保存时的列集合/顺序量好，不再拿首帧临时的
        // 不同列集合去重排它。
        if seeded {
            return Some(widths);
        }
        // 列序变了但列还是那几列（表头拖动、设置页拖清单）：宽度跟着自己那一列走，
        // 不能整份丢掉——用户刚调好的宽度不能因为换个位置就回到默认。
        // 真换了列（取消一个又勾上一个）就对不上号了，交给下面重算。
        if let Some(previous) = previous.filter(|previous| *previous != keys) {
            let same_set =
                previous.len() == keys.len() && keys.iter().all(|key| previous.contains(key));
            if !same_set {
                return None;
            }
            let moved: Vec<f32> = keys
                .iter()
                .map(|key| {
                    let index = previous.iter().position(|old| old == key).unwrap_or(0);
                    widths.get(index).copied().unwrap_or_default()
                })
                .collect();
            ui.data_mut(|data| data.insert_temp(id, moved.clone()));
            return Some(moved);
        }
        Some(widths)
    });
    match stored {
        Some(widths) if !changed || seeded => widths,
        _ => {
            // 宽限期内当前临时列集合与保存宽度对不上：只这一帧用 computed，
            // 不要盖掉留着等窗口收敛的保存宽度。
            if !keep_saved_widths {
                ui.data_mut(|data| data.insert_temp(id, computed.clone()));
            }
            computed
        }
    }
}

/// 指针按下到现在多久（秒）。调宽与表头换序共用一份计时。
pub(super) fn pointer_held(ui: &Ui) -> f64 {
    ui.input(|input| {
        input
            .pointer
            .press_start_time()
            .map_or(0.0, |start| input.time - start)
    })
}

/// 表头文字水平拖动换列序：指针越过相邻列的中线就把这两列换位。
///
/// 换序结果只写进界面状态（`("column_order", salt)`），由 `LltApp` 下一帧落回列设置——
/// 表格这边只认「这一帧的列序」，不直接改配置。触摸屏和调宽一样要先按住
/// [`RESIZE_LONG_PRESS`] 秒，否则从表头起手的横拖本来是滚动。
pub(super) fn table_header_drag<C: Copy>(
    ui: &mut Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    cells: &[egui::Rect],
    key: fn(C) -> &'static str,
    movable: fn(C) -> bool,
) {
    let touch = theme::pointer() == theme::Pointer::Touch;
    let armed = !touch || pointer_held(ui) >= RESIZE_LONG_PRESS;
    let drag_id = egui::Id::unique((salt, "head_drag"));
    // 存的是 `Option<usize>`，取出来也是 `Option<Option<usize>>`，要再摊平一次。
    let mut dragged: Option<usize> = ui.data(|data| data.get_temp(drag_id)).flatten();
    if !ui.input(|input| input.pointer.any_down()) {
        dragged = None;
    }
    for (index, spec) in specs.iter().enumerate() {
        if !movable(spec.column) {
            continue;
        }
        let Some(cell) = cells.get(index).copied() else {
            continue;
        };
        // id 用列名而不是下标：换完序这列会挪到别的格子，拖动不能断。
        let response = ui.interact(
            cell,
            ui.make_persistent_id((salt, "head", key(spec.column))),
            Sense::click_and_drag(),
        );
        if response.dragged() && armed {
            ui.set_cursor_icon(egui::CursorIcon::Grabbing);
            dragged = Some(index);
        } else if response.hovered() && armed {
            ui.set_cursor_icon(egui::CursorIcon::Grab);
        }
        // 桌面：右键表头直接调出这张表的列清单（触屏没有右键，用查询行那个「列设置」）。
        // 表和按钮不在同一处画，借 `ui.data` 传一下，下一帧由 `column_picker` 消费。
        if response.secondary_clicked() {
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::unique((salt, "open_request")), true);
            });
        }
    }
    let pointer = ui.input(|input| input.pointer.interact_pos());
    if let (Some(index), Some(pointer)) = (dragged, pointer) {
        // 只跟紧挨着的那一列换：越过它的中线才动手，原地小幅抖动不会误触发。
        let movable_at = |target: usize| specs.get(target).is_some_and(|spec| movable(spec.column));
        let mut target = None;
        if let Some(next) = cells.get(index + 1)
            && pointer.x > next.center().x
            && movable_at(index + 1)
        {
            target = Some(index + 1);
        }
        if target.is_none()
            && let Some(previous) = index.checked_sub(1)
            && pointer.x < cells[previous].center().x
            && movable_at(previous)
        {
            target = Some(previous);
        }
        if let Some(target) = target {
            let mut order: Vec<String> = specs
                .iter()
                .map(|spec| key(spec.column).to_owned())
                .collect();
            order.swap(index, target);
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::unique((salt, "column_order")), order);
            });
            dragged = Some(target);
        }
    }
    ui.data_mut(|data| data.insert_temp(drag_id, dragged));
}

/// 正在拖动的那一列（表头加粗、分隔线加粗用）。读的是上一帧记下的结果。
pub(super) fn table_active_column(ui: &Ui, salt: &str) -> Option<usize> {
    let read = |key: &str| {
        ui.data(|data| data.get_temp::<Option<usize>>(egui::Id::unique((salt, key))))
            .flatten()
    };
    // 调宽、换序都算「正在动这一列」：表头加粗变强调色，分隔线也加粗——
    // 手指按住不放时得看得出在改哪一列。都是上一帧记下的结果（绘制在写入之前）。
    read("resize_active").or_else(|| read("head_drag"))
}

/// 拖列宽时，在**画表之前**把这一帧的指针位移落进列宽。
///
/// 拖动的判定本来在表画完之后（要表的实际几何），可那样列宽永远晚一帧生效：
/// 手指快速滑动时，分隔线（下一帧才挪过去）会明显跟不上手指。这里先按锚点算一遍，
/// 表就按新宽度画；`table_resize_handles` 里再算一次只是补上「松手那一帧」
/// （那时表已经按旧宽度画完了），同一个绝对公式，重复应用无副作用。
pub(super) fn apply_resize_drag<C: Copy>(
    ui: &Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    widths: &mut [f32],
    resizable: fn(C) -> bool,
) {
    let anchor: Option<ResizeAnchor> = ui
        .data(|data| data.get_temp(egui::Id::unique((salt, "resize_anchor"))))
        .flatten();
    let Some(anchor) = anchor else {
        return;
    };
    if !specs
        .get(anchor.index)
        .is_some_and(|spec| resizable(spec.column))
    {
        return;
    }
    let touch = theme::pointer() == theme::Pointer::Touch;
    if touch && pointer_held(ui) < RESIZE_LONG_PRESS {
        return;
    }
    let (pointer, down, released) = ui.input(|input| {
        (
            input.pointer.interact_pos(),
            input.pointer.any_down(),
            input.pointer.any_released(),
        )
    });
    let Some(pointer) = pointer else {
        return;
    };
    if !down && !released {
        return;
    }
    if let Some(width) = widths.get_mut(anchor.index) {
        let wanted = dragged_width(anchor.width, pointer.x - anchor.pointer_x);
        if (*width - wanted).abs() > 0.01 {
            *width = wanted;
            ui.data_mut(|data| {
                data.insert_temp(egui::Id::unique((salt, "widths")), widths.to_vec());
            });
        }
    }
}

/// 拖动列宽后的宽度：所有可拖列共用 [`columns::MIN_COLUMN_WIDTH`] 这个下限，
/// 不再按列各设一个最小值。
fn dragged_width(anchor_width: f32, delta: f32) -> f32 {
    (anchor_width + delta).max(columns::MIN_COLUMN_WIDTH)
}

/// 拖列宽时的锚点：按下那一刻在哪一列、当时多宽、指针在哪。
#[derive(Debug, Clone, Copy)]
pub(super) struct ResizeAnchor {
    pub(super) index: usize,
    pub(super) width: f32,
    pub(super) pointer_x: f32,
}

/// 列分隔线的拖动调整。
///
/// 拖列宽要用到的表格几何：表头各列右边界、首行矩形、表头高度。
///
/// 打包成一个结构体只是为了让 `table_resize_handles` 的参数别太长（clippy 的
/// `too_many_arguments`），三者本来就是一整套、总是一起传。
pub(super) struct TableGeometry<'a> {
    /// 表头里每一列右边界（含分隔线位置）。
    pub(super) edges: &'a [f32],
    /// 第一个画出来的数据行的位置（滚动后不一定是第 1 行）；还没有行时是 `None`
    /// （那就无处可拖）。行高逐行不同也不影响：只拿它的上沿反推表头顶。
    pub(super) first_row: Option<egui::Rect>,
    pub(super) header_height: f32,
}

/// 触摸屏上只在**表头**那一条横带里认分隔线，而且要先按住约 [`RESIZE_LONG_PRESS`]
/// 秒才进入调整：手指从行上开始拖动是滚动，不能因为擦到列边就把列宽改了。
/// 鼠标没有长按限制，整根分隔线都能拖。
///
/// 拖动中的那一列表头加粗、分隔线加粗成强调色。
pub(super) fn table_resize_handles<C: Copy>(
    ui: &mut Ui,
    salt: &str,
    specs: &[columns::Spec<C>],
    widths: &mut [f32],
    geometry: TableGeometry<'_>,
    resizable: fn(C) -> bool,
) {
    let Some(first_row) = geometry.first_row else {
        return;
    };
    let (edges, header_height) = (geometry.edges, geometry.header_height);
    let touch = theme::pointer() == theme::Pointer::Touch;
    let line_bottom = ui.min_rect().bottom();
    let spacing = theme::CELL_GAP_X;
    let grab = theme::resize_grab_radius();
    // 只有表头那一条横带能调宽：行上的拖动（哪怕贴着分隔线）全部留给外层
    // 滚动区，表格该横滚/竖滚照常。触摸时还要先按住约 0.4 秒。
    // 表头顶从第一行上沿反推——第一行的命中坐标是准的（点行是好的）。
    let top = first_row.top() - header_height;
    let band_bottom = first_row.top();

    let armed = !touch || pointer_held(ui) >= RESIZE_LONG_PRESS;

    let idle = ui.visuals().widgets.noninteractive.bg_stroke;
    let hot = ui.visuals().widgets.active.bg_stroke;
    let widths_id = egui::Id::unique((salt, "widths"));
    let anchor_id = egui::Id::unique((salt, "resize_anchor"));
    // 按下那一刻记住「哪一列、多宽、指针在哪」，之后按**绝对位移**算宽度：
    // 只累加 `pointer.delta()` 有两个毛病——触摸屏上按住的那 0.4 秒里移动的部分
    // 会被整段丢掉（列宽比手指走过的距离少一截），松手那一帧的位移也来不及算。
    let pointer = ui.input(|input| input.pointer.interact_pos());
    let mut anchor: Option<ResizeAnchor> = ui.data(|data| data.get_temp(anchor_id)).flatten();
    let mut active = None;
    for (index, spec) in specs.iter().enumerate() {
        let center = edges.get(index).copied().unwrap_or_default() + spacing * 0.5;
        if !resizable(spec.column) {
            continue;
        }
        let rect = egui::Rect::from_min_max(
            egui::pos2(center - grab, top),
            egui::pos2(center + grab, band_bottom),
        );
        let response = ui.interact(
            rect,
            ui.make_persistent_id((salt, "resize", index)),
            Sense::click_and_drag(),
        );
        if response.hovered() {
            ui.set_cursor_icon(egui::CursorIcon::ResizeColumn);
        }
        if response.is_pointer_button_down_on() && anchor.is_none() {
            anchor = Some(ResizeAnchor {
                index,
                width: widths[index],
                pointer_x: pointer.map_or(0.0, |pointer| pointer.x),
            });
        }
        // 松手那一帧也算：`dragged()` 已经为假，但最后一段位移还没落进宽度里。
        let dragging = (response.dragged() || response.drag_stopped())
            && armed
            && anchor.is_some_and(|anchor| anchor.index == index);
        if dragging {
            active = Some(index);
            let anchor = anchor.expect("dragging 蕴含 anchor");
            if let Some(pointer) = pointer {
                // 松手那一帧也补一次：那时表已经按旧宽度画完了，这条记录留给下一帧。
                widths[index] = dragged_width(anchor.width, pointer.x - anchor.pointer_x);
                ui.data_mut(|data| data.insert_temp(widths_id, widths.to_vec()));
            }
        }
        if response.is_pointer_button_down_on() && armed {
            active = Some(index);
        }
        if response.double_clicked() {
            ui.data_mut(|data| data.remove::<Vec<f32>>(widths_id));
        }
        let stroke = if dragging {
            egui::Stroke::new(hot.width.max(2.0), theme::accent(ui))
        } else if response.hovered() || response.is_pointer_button_down_on() {
            hot
        } else {
            idle
        };
        // 平时分隔线只画在表头这一段（就是拖动的把手）；拖动中的那一列才恢复
        // 贯穿整个表格的强调色竖线，方便看清自己正在调哪一列的宽度。
        let line_end = if dragging { line_bottom } else { band_bottom };
        ui.painter().line_segment(
            [egui::pos2(center, top), egui::pos2(center, line_end)],
            stroke,
        );
    }
    if !ui.input(|input| input.pointer.any_down()) {
        anchor = None;
    }
    ui.data_mut(|data| data.insert_temp(anchor_id, anchor));
    ui.data_mut(|data| {
        data.insert_temp(egui::Id::unique((salt, "resize_active")), active);
    });
}

/// 表格的可视宽度。只在窗口 / 面板尺寸变化时变，滚动条、列宽拖动的变化不算。
pub(super) fn column_viewport(ui: &Ui) -> i32 {
    column_viewport_of_localized(ui.clip_rect().width(), i18n::locale(ui.ctx()))
}

/// 把一份宽度换成列宽记忆里用的整数口径（逻辑点 ×2，避免亚像素抖动）。
pub(super) fn column_viewport_of(width: f32) -> i32 {
    (width * 2.0).round() as i32
}

/// 列宽记忆里再带一个「布局 + 界面语言」的标记。
///
/// `viewport` 存进配置后下次启动会照旧套用旧列宽；本地化列宽（说明见
/// `columns::localized_width`）按界面语言不同，换语言或从没有标记的旧配置升级上来时
/// 旧宽度可能装不下新文案。标记的步长大于 [`VIEWPORT_SLACK`]，这样换语言会被当成
/// 「布局变了」重新自适应；同语言、同窗口下仍按原口径判断窗口是否真的变了。
const VIEWPORT_TAG_BASE: i32 = 128;
const VIEWPORT_LOCALE_STEP: i32 = 64;

fn viewport_tag(locale: Locale) -> i32 {
    VIEWPORT_TAG_BASE
        + match locale {
            Locale::ZhCn => 0,
            Locale::En => VIEWPORT_LOCALE_STEP,
            Locale::Ja => VIEWPORT_LOCALE_STEP * 2,
        }
}

/// 把布局宽度与界面语言一起换成列宽记忆用的整数口径。
pub(super) fn column_viewport_of_localized(width: f32, locale: Locale) -> i32 {
    column_viewport_of(width) + viewport_tag(locale)
}

/// 结果表的「布局宽度」：当前可用宽度加上右侧临时面板（详情栏 / 经由分栏）占掉的那段。
///
/// 打开、关闭详情时结果表只是多出横向滚动条；列集合与列宽都不该跟着重排——
/// 否则同一块地方三张表各变各的（站站表列多、常常本来就要横滚，看上去反而没变）。
/// `body` 铺完这两块分栏后把它们的宽度记下来，这里加回去。
pub(super) fn table_layout_width(ui: &Ui) -> f32 {
    let side: f32 = ui
        .data(|data| data.get_temp(egui::Id::unique("side_panels_width")))
        .unwrap_or(0.0);
    // `scrollable_table` 的浮动滚动条会预留 `floating_allocated_width`（鼠标 7 / 触摸 8 点）；
    // 表格内容按可用宽度铺满时，最后这一条会被滚动条盖掉，英文 `￥123.5(est.)` 的右括号
    // 就是这样被裁掉的。这里先把预留宽度扣掉，列宽算出来的总宽才等于真正的可视内容宽。
    let scroll_reserved = ui.spacing().scroll.floating_allocated_width;
    (ui.available_width() - scroll_reserved).max(0.0) + side
}

pub(super) fn set_side_panels_width(ui: &Ui, width: f32) {
    // 每帧都写：`body` 里先清零，铺完右侧分栏再加；不写会读到上一帧的旧值。
    let id = egui::Id::unique("side_panels_width");
    ui.data_mut(|data| {
        data.insert_temp(id, width);
    });
}

/// 可视宽度变了多少才算「换了布局」（逻辑点 ×2）。
///
/// 浮动滚动条出现/消失只会让可视宽度差 6 点左右，窗口或面板真的变了才会超出这个量；
/// 差得少的时候不该把用户拖好的列宽丢掉。
pub(super) const VIEWPORT_SLACK: i32 = 32;

/// 列宽由 `TableBuilder` 按 `id_salt` 记着，窗口变宽变窄时不会自己重新分配；
/// 这里按「可视宽度」记一笔，变化超过 [`VIEWPORT_SLACK`] 就返回 `true`，
/// 让调用方 `reset()` 重新自适应。
///
/// 判据不用内容宽度：拖动列宽或出现滚动条都会改变内容宽度，那会把用户刚拖好的
/// 列宽又重置掉。
pub(super) fn column_layout_changed(ui: &Ui, salt: &str, viewport: i32) -> bool {
    let id = egui::Id::unique(("table_viewport", salt));
    let changed = ui
        .data(|data| data.get_temp::<i32>(id))
        .is_none_or(|previous| (previous - viewport).abs() > VIEWPORT_SLACK);
    // 记最新的值（差得少也算更新），下次比较才不会一直拿旧值。
    ui.data_mut(|data| data.insert_temp(id, viewport));
    changed
}

/// 只查询「这一帧会不会重置列宽」，不写回。
///
/// 窄屏整页要先知道结果，再决定内容宽度：重置帧要用按视口算出的自然宽度，
/// 不然会把上一轮拖宽的表宽又带进新窗口。
pub(super) fn column_layout_stale(ui: &Ui, salt: &str) -> bool {
    let id = egui::Id::unique(("table_viewport", salt));
    ui.data(|data| data.get_temp::<i32>(id))
        .is_none_or(|previous| (previous - column_viewport(ui)).abs() > VIEWPORT_SLACK)
}

/// 记下停站表实际铺开的宽度。
///
/// 窄屏整页只有一个两向滚动区，内容宽度由表宽决定；不跟着记的话，把列拖宽后
/// 表格右边会被页面裁掉。
pub(super) fn remember_table_width(ui: &Ui, salt: &str, width: f32) {
    ui.data_mut(|data| data.insert_temp(egui::Id::unique(("table_width", salt)), width));
}

pub(super) fn remembered_table_width(ui: &Ui, salt: &str) -> Option<f32> {
    ui.data(|data| data.get_temp::<f32>(egui::Id::unique(("table_width", salt))))
}

/// 表头格：`spec.right` 决定右对齐（数字列表头也跟着靠右）。
pub(super) fn column_head<C>(ui: &mut Ui, spec: &columns::Spec<C>, hot: bool) {
    let head = i18n::tr(ui.ctx(), spec.head);
    if hot {
        // 正在调宽的那一列：表头加粗 + 强调色，告诉手指改的是哪一列。
        let text = bold(head).size(theme::FONT_META).color(theme::accent(ui));
        if spec.right {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(text);
            });
        } else {
            ui.label(text);
        }
    } else if spec.right {
        table_head_right(ui, head);
    } else {
        table_head(ui, head);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type OdSpec = columns::Spec<columns::OdColumn>;

    fn od_specs(cols: &[columns::OdColumn]) -> Vec<OdSpec> {
        cols.iter().map(|column| column.spec()).collect()
    }

    fn seeded_context(widths: &[f32]) -> egui::Context {
        let ctx = egui::Context::default();
        let saved = config::ColumnWidths {
            od: Some(config::ColumnWidth {
                viewport: 2120,
                widths: widths.iter().map(|width| *width as u16).collect(),
            }),
            ..Default::default()
        };
        seed_column_widths(&ctx, &saved);
        ctx
    }

    /// 在「od_results」表上跑一帧，返回 `table_widths` 给出的列宽。
    fn draw(ctx: &egui::Context, specs: &[OdSpec], viewport: i32) -> Vec<f32> {
        let computed = vec![84.0; specs.len()];
        let mut got = Vec::new();
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                got = table_widths(
                    ui,
                    "od_results",
                    specs,
                    computed.clone(),
                    columns::OdColumn::key,
                    viewport,
                );
            });
        });
        output.textures_delta.clear();
        got
    }

    /// 启动首帧窗口还没被 `fit_window` 收敛到上次的宽度，也不能把保存的列宽洗掉；
    /// 就算首帧自动列集合多一列（宽度跨阀值），收敛后仍按保存宽度画。
    #[test]
    fn seeded_column_widths_survive_startup_fit_resize() {
        let saved = vec![200.0, 150.0, 68.0];
        let ctx = seeded_context(&saved);
        let saved_specs = od_specs(&[
            columns::OdColumn::Code,
            columns::OdColumn::From,
            columns::OdColumn::Depart,
        ]);
        // 首帧临时宽度比保存时宽，自动多选了一列（区段）。
        let wider_specs = od_specs(&[
            columns::OdColumn::Code,
            columns::OdColumn::From,
            columns::OdColumn::Depart,
            columns::OdColumn::Segment,
        ]);
        assert_eq!(
            draw(&ctx, &wider_specs, 2360),
            vec![84.0; 4],
            "首帧列集合对不上时先用临时自适应宽度"
        );
        assert_eq!(
            draw(&ctx, &saved_specs, 2120),
            saved,
            "窗口收敛到保存宽度后要用保存列宽"
        );
        assert_eq!(
            draw(&ctx, &saved_specs, 2120),
            saved,
            "收敛后继续保留，不因标记被清而重置"
        );
    }

    /// 窗口尺寸真的变了（不是启动首帧的暂时尺寸），宽限用完还是按新宽度重排。
    #[test]
    fn seeded_column_widths_reset_when_window_really_changed() {
        let ctx = seeded_context(&[200.0, 150.0, 68.0]);
        let specs = od_specs(&[
            columns::OdColumn::Code,
            columns::OdColumn::From,
            columns::OdColumn::Depart,
        ]);
        let mut got = Vec::new();
        for _ in 0..=usize::from(SEED_SETTLE_DRAWS) {
            got = draw(&ctx, &specs, 2600);
        }
        assert_eq!(
            got,
            vec![84.0; 3],
            "最终宽度对不上保存宽度时，宽限完要重算列宽"
        );
    }

    /// 拖动列宽的下限统一：不管哪一列、拖多狠，都停在同一个 `MIN_COLUMN_WIDTH`。
    #[test]
    fn drag_resize_uses_one_uniform_minimum() {
        for (start, delta) in [(200.0, -500.0), (60.0, -10.0), (80.0, -70.0)] {
            assert_eq!(
                dragged_width(start, delta),
                columns::MIN_COLUMN_WIDTH,
                "拖动不能低于统一最小列宽"
            );
        }
        assert_eq!(dragged_width(100.0, 20.0), 120.0, "拉宽不受下限影响");
    }
    /// 结果表的布局宽度要先扣掉浮动滚动条预留的那一条，否则内容按可用宽铺满时
    /// 最后一列会被滚动条盖掉（英文票价 `(est.)` 的右括号就是这么丢的）。
    #[test]
    fn table_layout_width_reserves_floating_scroll_bar() {
        let ctx = egui::Context::default();
        theme::install(&ctx, theme::Pointer::Mouse);
        let mut measured = None;
        let mut output = ctx.run_ui(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui(egui::vec2(400.0, 200.0), |ui| {
                    let available = ui.available_width();
                    let layout = table_layout_width(ui);
                    let reserved = ui.spacing().scroll.floating_allocated_width;
                    set_side_panels_width(ui, 120.0);
                    let with_side = table_layout_width(ui);
                    set_side_panels_width(ui, 0.0);
                    measured = Some((available, layout, reserved, with_side));
                });
            });
        });
        output.textures_delta.clear();
        let (available, layout, reserved, with_side) = measured.expect("没画出界面");
        assert!(reserved > 0.0);
        assert!(
            (available - layout - reserved).abs() < 0.01,
            "布局宽度应扣掉滚动条预留 {reserved}：可用 {available}，算得 {layout}"
        );
        assert!(
            (with_side - layout - 120.0).abs() < 0.01,
            "右侧临时面板占宽要加回结果表的布局宽度"
        );
    }

    /// 列宽记忆的视口编码必须带语言标记：换语言 / 旧配置升级后旧列宽自动重排，
    /// 同语言同窗口下保持稳定。
    #[test]
    fn column_viewport_encoding_tracks_locale() {
        let zh = column_viewport_of_localized(800.0, Locale::ZhCn);
        let en = column_viewport_of_localized(800.0, Locale::En);
        let ja = column_viewport_of_localized(800.0, Locale::Ja);
        assert_eq!(zh, column_viewport_of_localized(800.0, Locale::ZhCn));
        assert_ne!(zh, en);
        assert_ne!(en, ja);
        for pair in [(zh, en), (en, ja), (zh, ja)] {
            assert!(
                (pair.0 - pair.1).abs() > VIEWPORT_SLACK,
                "语言切换应超过布局重排阈值：{} vs {}",
                pair.0,
                pair.1
            );
        }
        // 旧配置里的 viewport 没有标记，升级后要触发一次重排。
        assert!(
            (column_viewport_of_localized(800.0, Locale::En) - column_viewport_of(800.0)).abs()
                > VIEWPORT_SLACK
        );
    }
}
