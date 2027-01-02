//! 统一的视觉规范：字号层级、控件尺寸、间距与配色。
//!
//! 界面代码只从这里取值，避免各区域各写一套字号/间距/颜色。
//! 两套主题（浅色 / 深色）共用同一套尺寸，只替换颜色。

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Theme, Vec2,
};
use llt_i18n::Locale;

// ---------------------------------------------------------------- 字号层级

/// 应用标题 / 区块大标题。
pub const FONT_TITLE: f32 = 20.0;
/// 空状态标题、详情里的车次号（`FONT_CODE`）。
pub const FONT_SECTION: f32 = 17.0;
/// 详情车次号。
pub const FONT_CODE: f32 = 24.0;
/// 正文、表格内容、按钮。
pub const FONT_BODY: f32 = 15.0;
/// 辅助信息：表头、日期区间、计数、字段名。
pub const FONT_META: f32 = 13.0;
/// 空状态说明、较长的一段辅助文字。
pub const FONT_HINT: f32 = 14.0;
/// 表格里的时刻列：等宽，保证数字纵向对齐。
pub const FONT_MONO: f32 = 14.0;

// ---------------------------------------------------------------- 尺寸与间距
//
// 尺寸随指针类型取值（见 [`Pointer`]）：鼠标用紧凑的一套，触摸屏用大一号的一套。
// 数值都留在下面这几个常量里，界面只调访问函数。

/// 鼠标下的输入框 / 按钮 / 日期选择器高度。
const CONTROL_HEIGHT_MOUSE: f32 = 32.0;
/// 触摸屏的控件高度：手指落点约 9 mm，30 点太紧。
const CONTROL_HEIGHT_TOUCH: f32 = 37.0;
/// 鼠标下的结果列表行高。
const LIST_ROW_HEIGHT_MOUSE: f32 = 30.0;
/// 触摸端的表格行列不再比鼠标高一档：手机屏幕矮，省下的高度让结果表多露一行。
///
/// 字号（[`FONT_BODY`] 15 点）、控件高度（[`CONTROL_HEIGHT_TOUCH`] 37 点）与
/// 点击热区都不跟着缩，留给手指的空间仍在。
const LIST_ROW_HEIGHT_TOUCH: f32 = 30.0;
/// 鼠标下的列表表头高度。
const LIST_HEADER_HEIGHT_MOUSE: f32 = 32.0;
const LIST_HEADER_HEIGHT_TOUCH: f32 = 32.0;
/// 鼠标下的详情（停站表 / 经由表）行高。
const DETAIL_ROW_HEIGHT_MOUSE: f32 = 28.0;
const DETAIL_ROW_HEIGHT_TOUCH: f32 = 28.0;
/// 详情表格表头高度。
const DETAIL_HEADER_HEIGHT_MOUSE: f32 = 28.0;
const DETAIL_HEADER_HEIGHT_TOUCH: f32 = 28.0;

// ---------------------------------------------------------------- 指针类型

/// 指针类型：决定控件尺寸、点击热区与滚动条宽度。
///
/// 触摸屏没有悬停，也没有滚轮；手指落点又比光标粗得多，所以同一套界面在两端的
/// 尺寸必须不同。一个进程只有一种输入设备，`install` 时写一次即可。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pointer {
    #[default]
    Mouse,
    Touch,
}

/// 当前进程的指针类型，由 [`install`] 写入。
static POINTER: std::sync::OnceLock<Pointer> = std::sync::OnceLock::new();

/// 当前进程的指针类型；没调用过 [`install`]（例如单元测试）时按鼠标算。
pub fn pointer() -> Pointer {
    POINTER.get().copied().unwrap_or_default()
}

/// 顶栏高度：手机上一行 `标题 + 日期 + 主题` 就够，不必跟控件一样高。
pub fn header_height() -> f32 {
    match pointer() {
        Pointer::Mouse => CONTROL_HEIGHT_MOUSE,
        Pointer::Touch => 36.0,
    }
}

/// 输入框、按钮、日期选择器的统一高度。
pub fn control_height() -> f32 {
    match pointer() {
        Pointer::Mouse => CONTROL_HEIGHT_MOUSE,
        Pointer::Touch => CONTROL_HEIGHT_TOUCH,
    }
}

/// 等宽字：数据版本、时间戳、文件大小、路径、文件名这类需要对整齐的内容用它。
///
/// 中文字符仍然落到 CJK 字体（Hack 没有汉字），但数字、日期、路径本身会对齐。
pub fn mono(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text.into())
        .size(FONT_MONO)
        .family(egui::FontFamily::Monospace)
}

/// 弱化小字（[`FONT_META`]）的字体：要在 `LayoutJob` 里和标题拼一段时用它。
pub fn meta_font() -> egui::FontId {
    egui::FontId::proportional(FONT_META)
}

/// 等宽小字（[`FONT_MONO`]）的字体，同上。
pub fn mono_font() -> egui::FontId {
    egui::FontId::new(FONT_MONO, egui::FontFamily::Monospace)
}

/// 底栏按钮高度：比普通控件再高一点，拇指更容易点中（桌面跟控件同高）。
pub fn bar_height() -> f32 {
    match pointer() {
        Pointer::Mouse => CONTROL_HEIGHT_MOUSE,
        Pointer::Touch => CONTROL_HEIGHT_TOUCH + 6.0,
    }
}

/// 查询结果列表行高。
pub fn list_row_height() -> f32 {
    let base = match pointer() {
        Pointer::Mouse => LIST_ROW_HEIGHT_MOUSE,
        Pointer::Touch => LIST_ROW_HEIGHT_TOUCH,
    };
    row_height(base, row_percent())
}

/// 列表表头高度。
///
/// 跟行高一起乘同一个百分比：表头不跟就会「表头比行还高」，
/// 而且 `table_resize_handles` 是拿 `第一行上沿 - 表头高度` 反推分隔线基准的。
pub fn list_header_height() -> f32 {
    let base = match pointer() {
        Pointer::Mouse => LIST_HEADER_HEIGHT_MOUSE,
        Pointer::Touch => LIST_HEADER_HEIGHT_TOUCH,
    };
    row_height(base, row_percent())
}

/// 设置页「表格列」清单的行高：触摸时按手指放宽。
pub fn column_row_height() -> f32 {
    match pointer() {
        Pointer::Mouse => 32.0,
        Pointer::Touch => 44.0,
    }
}

/// 设置页「表格列」清单里复选框的边长。
pub fn checkbox_size() -> f32 {
    match pointer() {
        Pointer::Mouse => 16.0,
        Pointer::Touch => 22.0,
    }
}

/// 触摸屏「表格列」弹窗里的紧凑行高：比设置页的 44 点稍矮，一屏能多放几行；
/// 手指仍然点得中（约 5.5 毫米）。
pub fn popup_column_row_height() -> f32 {
    match pointer() {
        Pointer::Mouse => 28.0,
        Pointer::Touch => 36.0,
    }
}

/// 触摸屏「表格列」弹窗里的复选框边长。
pub fn popup_checkbox_size() -> f32 {
    match pointer() {
        Pointer::Mouse => 15.0,
        Pointer::Touch => 20.0,
    }
}

/// 筛选 chip 的高度与内边距：比控件矮一档，一行能放更多个，也不至于点不中。
pub fn chip_height() -> f32 {
    match pointer() {
        Pointer::Mouse => 24.0,
        Pointer::Touch => 30.0,
    }
}

/// 调向标记色：浅色深绿 / 深色浅绿，和站名（蓝）、车次切换（橙）区分。
pub fn turn_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x8b, 0xc3, 0x8a)
    } else {
        Color32::from_rgb(0x2e, 0x7d, 0x32)
    }
}

/// 筛选 chip 的内边距（左右, 上下）。
///
/// 触摸下高度仍是 30 点热区，左右收到 5 点：347 点窄屏上「排序 + 5 个 chip」
/// （英文 / 日文带「票价 / 運賃」）才能保持一行，不再把最后一个 chip 挤到第二行。
pub fn chip_padding() -> Vec2 {
    match pointer() {
        Pointer::Mouse => Vec2::new(7.0, 2.0),
        Pointer::Touch => Vec2::new(5.0, 2.0),
    }
}

/// 单个 chip 的最小宽度（左右两字以内都按这个兜底）。
///
/// 字头筛选的 `G / T / K` 这种单字母 chip 只按文字加左右内边距算下来不到 20 点宽，
/// 触摸屏上手指很难点中；触摸下给到 40 点，接近方形热区。鼠标仍保持紧凑。
pub fn chip_min_width() -> f32 {
    match pointer() {
        Pointer::Mouse => 28.0,
        Pointer::Touch => 40.0,
    }
}

/// 正文一行在我们这套字体下的高度（15 点的字实测 21.59）。
///
/// 只用来给「表格行高」设下限：行可以更紧，但不能紧到把字压掉。
const BODY_LINE_HEIGHT: f32 = 21.6;
/// 表格行的最小上下留白：再紧字就贴边了（90% 时还有 2.7 点可用）。
const MIN_ROW_PAD: f32 = 2.0;

/// 用户设的表格行高百分比（90–180），由 [`set_row_percent`] 写入。
///
/// 跟 [`POINTER`] 一样是进程级状态：尺寸访问函数都是无参的自由函数，
/// 几十个调用点不可能逐个传配置。界面缩放（`set_zoom_factor`）是在这之上
/// 再乘一次，两者互不干涉。
static ROW_PERCENT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

/// 设置表格行高的百分比（90–180，越界按 100）。
pub fn set_row_percent(percent: u16) {
    use std::sync::atomic::Ordering;
    let percent = if (90..=180).contains(&percent) {
        percent
    } else {
        100
    };
    ROW_PERCENT.store(u32::from(percent), Ordering::Relaxed);
}

/// 当前表格行高百分比；没设置过（例如单元测试）时是 100。
pub fn row_percent() -> u16 {
    use std::sync::atomic::Ordering;
    ROW_PERCENT.load(Ordering::Relaxed).clamp(90, 180) as u16
}

/// 按用户百分比算表格行高，并保证不矮到压字。
///
/// `base` 是该表在鼠标 / 触摸下的默认行高，`percent` 见 [`row_percent`]。
/// 下限是「一行正文 + [`MIN_ROW_PAD`]」：低于这个就宁愿不降，也不让 15 点正文贴边。
pub fn row_height(base: f32, percent: u16) -> f32 {
    let scaled = base * f32::from(percent) / 100.0;
    scaled.max(BODY_LINE_HEIGHT + MIN_ROW_PAD)
}

/// 详情里的停站表 / 经由表行高。
pub fn detail_row_height() -> f32 {
    let base = match pointer() {
        Pointer::Mouse => DETAIL_ROW_HEIGHT_MOUSE,
        Pointer::Touch => DETAIL_ROW_HEIGHT_TOUCH,
    };
    row_height(base, row_percent())
}

/// 表格行距：相邻两行之间、以及表头与第一行之间的竖直留白。
///
/// egui 0.37 及以前，这份空白由 `egui_extras::Table` 自己按 `item_spacing.y` 留；
/// 0.38 起表格不再看 `item_spacing`，行距写进 `TableStyle::cell_margin`
/// （见 `install` 里的 `apply_table_style`，上下各一半）。宽度、行高仍是「内容尺寸」，
/// 量表格总高 / 定位表头时要把这一份加上（见 [`list_header_total`] / [`detail_header_total`]）。
pub fn table_row_gap() -> f32 {
    match pointer() {
        Pointer::Mouse => 7.0,
        Pointer::Touch => 8.0,
    }
}

/// 列表表头总占高（内容高度 + 行距）。
///
/// `TableBuilder::header` 收的仍是不含行距的内容高度（[`list_header_height`]）；
/// 算表格总高、画表头下的分隔线、反推行位置时用这一个。
pub fn list_header_total() -> f32 {
    list_header_height() + table_row_gap()
}

/// 详情表头总占高（内容高度 + 行距），用途同 [`list_header_total`]。
pub fn detail_header_total() -> f32 {
    detail_header_height() + table_row_gap()
}

/// 换行行里「标记那一行」的高度（下限）：一行 [`FONT_META`] 文字加一点上下余量。
///
/// 站名旁边放不下标记时（触摸屏 / 窄窗），标记会另起一行，那一行就用这个高度；
/// 实际取值还会按字体实际行高取大（字体不同行高也不同），见 `app::StopRowPlan`。
pub fn detail_marker_line_height() -> f32 {
    FONT_META * 1.5 + GAP_XS * 0.5
}

/// 详情表格表头高度（跟行高一起乘同一个百分比，理由同 [`list_header_height`]）。
pub fn detail_header_height() -> f32 {
    let base = match pointer() {
        Pointer::Mouse => DETAIL_HEADER_HEIGHT_MOUSE,
        Pointer::Touch => DETAIL_HEADER_HEIGHT_TOUCH,
    };
    row_height(base, row_percent())
}

/// 开行计划日历的格子边长（下限）。
pub fn plan_cell() -> f32 {
    match pointer() {
        Pointer::Mouse => 22.0,
        Pointer::Touch => 32.0,
    }
}

/// 一行七格的边长：按可用宽度摊开，最小取 [`plan_cell`]，不设上限——详情栏多宽就铺多宽。
///
/// 六道 2 点行间距合计 12 点；宽度不足时由 [`plan_cell`] 兜底，保证格子仍能读、能点。
pub fn plan_cell_size(available: f32) -> f32 {
    ((available - 12.0) / 7.0).max(plan_cell())
}

/// 开行计划日期格的高度：宽度铺满后格子会变宽，高度按格宽的八成压一下，
/// 避免月历在宽详情栏里被拉得过高。
pub fn plan_cell_height(cell_width: f32) -> f32 {
    cell_width * 0.8
}

/// 开行计划翻月按钮的尺寸：宽度沿用控件高度，高度压扁一些。
///
/// 按钮里用画出来的箭头而不是字体字符，避免字形偏移；高度略矮于同行控件。
pub fn plan_nav_size() -> egui::Vec2 {
    let width = control_height();
    egui::vec2(width, width * 0.8)
}

/// 开行状态圆点的外径：跟同一行文字的字号走，`●` 与 `○` **共用**这一个尺寸。
///
/// 圆点不再用字形画（见 `app::paint_status_dot`）：字形的墨迹大小由回退字体决定，
/// 本机（微软雅黑回退）的 `○` 只有 `●` 的六成，两个并排像两个层级的标记，
/// 换台机器 / 换到 Android 又得重新试字号。按字号算一个尺寸，三处（计数、图例、
/// 状态列）画出来就是同一个点。
///
/// 0.6 是量出来的：13 点的数字字高约 9 点，圆点取 7.8 点时和数字齐肩、又不会盖过它。
pub fn dot_diameter(font_size: f32) -> f32 {
    font_size * 0.6
}

/// 滚动条宽度：触摸时拉宽，不然拖不住。
pub fn scroll_bar_width() -> f32 {
    match pointer() {
        Pointer::Mouse => 5.0,
        Pointer::Touch => 6.0,
    }
}

/// 表格列分隔线的命中范围（向两侧各扩多少点）。
///
/// 用在自绘的列宽拖动热区上：5 点鼠标够用，手指根本按不住，触摸时放宽到 16 点。
/// 热区覆盖整根分隔线，但触摸端要长按一会儿才生效，滚动时轻扫不会改列宽。
pub fn resize_grab_radius() -> f32 {
    match pointer() {
        Pointer::Mouse => 5.0,
        Pointer::Touch => 16.0,
    }
}

/// 可点文字（站名、车次号）的命中区在字形外再扩多少。
///
/// 触摸时按手指放宽；表格行高收到与鼠标同档后上下留 7 点，命中区加行距仍小于
/// 一行间距（正文行高约 21.6 + 2×7 = 35.6 < 28 + 8），不会串到相邻行。
pub fn link_hot_pad() -> Vec2 {
    match pointer() {
        Pointer::Mouse => Vec2::new(2.0, 4.0),
        Pointer::Touch => Vec2::new(6.0, 7.0),
    }
}

// ---------------------------------------------------------------- 布局阈值
//
// 同一套界面按宽度换布局。阈值集中在这里，免得散成一堆魔法数、各表各写一套。

/// 详情从「底部面板」变成「右侧面板」的宽度；也是自动聚焦的门槛。
pub const WIDE_MIN_WIDTH: f32 = 820.0;
/// 桌面路线视图从「单列卡片」换成「首程 / 接续两栏树」的最小可用宽度。
///
/// 再窄时右栏会挤到接续车次的一行放不下，退回单列卡片更稳；触摸屏不走两栏树。
pub const ROUTE_TREE_MIN_WIDTH: f32 = 680.0;
/// 更窄时详情改为竖排：信息在上、停站表在下。
pub const STACKED_DETAIL_MAX_WIDTH: f32 = 580.0;
/// 查询日期与标签页同一行的宽度。
pub const INLINE_DATE_MIN_WIDTH: f32 = 640.0;
/// 车次表开始显示「数据 / 开行日期」列的宽度。
pub const TRAIN_COLUMNS_MIN_WIDTH: f32 = 760.0;
/// 车站表开始显示「本站里程 / 类型」列的宽度。
pub const STATION_COLUMNS_MIN_WIDTH: f32 = 880.0;
/// 站站查询开始显示「里程 / 区段」列的宽度。
pub const OD_COLUMNS_MIN_WIDTH: f32 = 840.0;

/// 触摸屏上「状态 车次 出发站 出发时间 到达站 到达时间」这套六列表的最小宽度：
/// 宽度不够时不再压缩列，而是允许横向溢出、用横向滚动看全。
pub const OD_TOUCH_SCROLL_WIDTH: f32 = 640.0;

/// 触摸屏上「横屏布局」的判定：高度比这矮、宽度比这宽，就左右分栏
/// （手机横屏 851×393 命中；平板 1024×768 不命中，保持竖排 + 底栏）。
pub const LANDSCAPE_MAX_HEIGHT: f32 = 520.0;
pub const LANDSCAPE_MIN_WIDTH: f32 = 640.0;

/// 桌面（鼠标）竖屏的左侧控件栏：占窗口宽度的比例与上下限。
///
/// 里面放查询条件、当前页筛选与在线开关。比横屏的控件列（312–400）窄一点：桌面顶栏
/// 已经有标签页与版本，左栏不用放入口，两个输入框靠 [`INLINE_DATE_MIN_WIDTH`] 那一档
/// 的宽度也够用。
///
/// 左栏（`query_rail`）可用 `egui::Panel::left(...).resizable(true)` 拖边界拉开到
/// [`RAIL_RESIZE_MAX_WIDTH`]；拖宽时给右侧结果区留至少 [`SPLIT_MIN_CONTENT_WIDTH`]，
/// 栏内输入框按可用宽度实时变化。
pub const RAIL_WIDTH_RATIO: f32 = 0.24;
pub const RAIL_MIN_WIDTH: f32 = 300.0;
pub const RAIL_MAX_WIDTH: f32 = 360.0;
/// 英文 / 日文界面下桌面左栏的默认宽度：路线视图的「排序」一行
/// （`Sort Depart Arrive Duration Fare` / `並び替え 出発 到着 所要時間 営業キロ`）
/// 加上 `ROUTE_LABEL_WIDTH_INTL` 的标签列在 300 点里放不下，会在标签下另起一行；
/// 380 点让整行保持在同一行，中文界面仍用 300–360。
pub const RAIL_MIN_WIDTH_INTL: f32 = 380.0;
pub const RAIL_MAX_WIDTH_INTL: f32 = 380.0;
pub const RAIL_RESIZE_MAX_WIDTH: f32 = 560.0;

/// 当前界面语言下桌面左栏的最小 / 默认宽度。
pub fn rail_min_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        RAIL_MIN_WIDTH
    } else {
        RAIL_MIN_WIDTH_INTL
    }
}

/// 当前界面语言下桌面左栏的默认最大宽度。
pub fn rail_max_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        RAIL_MAX_WIDTH
    } else {
        RAIL_MAX_WIDTH_INTL
    }
}
/// 左右分栏（左栏 / 右详情）拖动边界时给另一侧至少留的宽度。
pub const SPLIT_MIN_CONTENT_WIDTH: f32 = 360.0;

/// 宽屏右侧详情栏的宽度比例与上下限。
///
/// 默认占窗口约 36%，`min` 保证至少 320 点；拖动上限同时给左侧内容留至少
/// [`SPLIT_MIN_CONTENT_WIDTH`]（有左栏时再扣掉左栏宽度）。
pub const DETAIL_WIDTH_RATIO: f32 = 0.36;
pub const DETAIL_MIN_WIDTH: f32 = 320.0;
pub const DETAIL_DEFAULT_MIN_WIDTH: f32 = 380.0;
pub const DETAIL_MAX_WIDTH: f32 = 560.0;
pub const DETAIL_RESIZE_MAX_WIDTH: f32 = 640.0;
/// 左栏和右详情栏同时展开仍能留下可用结果区的最小窗口宽度。
///
/// 低于它时右栏弹出需要暂时让左栏收起（否则结果区不足 [`SPLIT_MIN_CONTENT_WIDTH`]）；
/// 够宽就不再自动收起左栏，避免结果表忽然左移、控件跳到表格上方。
pub const RAIL_WITH_DETAIL_MIN_WIDTH: f32 =
    RAIL_MIN_WIDTH + DETAIL_MIN_WIDTH + SPLIT_MIN_CONTENT_WIDTH;

/// 查询输入框的最大宽度：左栏拖宽或详情栏边界拖动时长度跟着可用宽度变，
/// 但窗口很宽时不再无限拉成一条（原来的固定上限 200 / 240 会提前卡住）。
pub const QUERY_INPUT_MAX_WIDTH: f32 = 460.0;

/// 桌面左栏短标签列宽度（「日期」「匹配」「视图」「票务」「当前」与筛选里的
/// 「类型」「字头」「出发」「到达」「车站」等，都是两个汉字）。
///
/// 取 32：`FONT_META` 两个汉字约 26 点，留一点余量；标签和右侧控件/复选框之间只隔
/// 一个 `GAP_S`，不再为了对齐长标签留出一大段空白。
pub const RAIL_LABEL_WIDTH: f32 = 32.0;
/// 英文 / 日文界面下左栏短标签列宽度：拉丁标签比两个汉字宽（如 `Tickets` / `一致条件`），
/// 沿用 32 点会被截成省略号；中文界面仍用 [`RAIL_LABEL_WIDTH`]。
pub const RAIL_LABEL_WIDTH_INTL: f32 = 72.0;

/// 桌面路线参数（以及同区的排序行）的标签列宽度：「出发晚于」「换乘等待」四个汉字
/// 约 52 点，取 56 留一点余量。与 [`RAIL_LABEL_WIDTH`] 分开，短标签不用跟着拉宽。
pub const ROUTE_LABEL_WIDTH: f32 = 56.0;
/// 英文 / 日文界面下路线参数与定制中转表单的标签列宽度：`Connecting depart` 等长标签
/// 需要约一百点，沿用 56 点会被截断。
pub const ROUTE_LABEL_WIDTH_INTL: f32 = 96.0;

/// 定制中转表单在英文 / 日文下的标签列宽：`Connecting depart` 等长标签需要更宽。
pub const CUSTOM_FORM_LABEL_WIDTH: f32 = 56.0;
/// 英文 / 日文界面下定制中转表单的标签列宽度。
pub const CUSTOM_FORM_LABEL_WIDTH_INTL: f32 = 112.0;

/// 当前界面语言下左栏短标签列宽。
pub fn rail_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        RAIL_LABEL_WIDTH
    } else {
        RAIL_LABEL_WIDTH_INTL
    }
}

/// 当前界面语言下路线参数标签列宽。
pub fn route_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        ROUTE_LABEL_WIDTH
    } else {
        ROUTE_LABEL_WIDTH_INTL
    }
}

/// 当前界面语言下定制中转表单的标签列宽。
pub fn custom_form_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        CUSTOM_FORM_LABEL_WIDTH
    } else {
        CUSTOM_FORM_LABEL_WIDTH_INTL
    }
}

/// 当前界面语言下设置页信息行标签列宽。
pub fn setting_meta_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        SETTING_META_LABEL_WIDTH
    } else {
        SETTING_META_LABEL_WIDTH_INTL
    }
}

/// 当前界面语言下数据页信息行标签列宽。
pub fn info_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        INFO_LABEL_WIDTH
    } else {
        INFO_LABEL_WIDTH_INTL
    }
}

/// 详情「标签 + 值」行的标签列宽（中文两个汉字）。
pub const DETAIL_LABEL_WIDTH: f32 = 38.0;
/// 英文 / 日文界面下详情「标签 + 值」行的标签列宽（`Train type` 等长标签）。
pub const DETAIL_LABEL_WIDTH_INTL: f32 = 84.0;

/// 当前界面语言下详情信息行的标签列宽。
pub fn detail_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        DETAIL_LABEL_WIDTH
    } else {
        DETAIL_LABEL_WIDTH_INTL
    }
}

/// 定制中转横向表单里小时 / 分钟 `DragValue` 的宽度。
///
/// 四格时间控件横排在 3 / 2 列里要放得下，默认 42 点会换行；两字数字留 36 点够看清。
pub const CLOCK_DRAG_WIDTH: f32 = 36.0;

/// 桌面左栏收起后，结果区上方筛选 / 排序 / 在线开关排成多栏的最小可用宽度。
///
/// 比 [`WIDE_MIN_WIDTH`] 低一档：详情栏弹出但左栏已收起时，结果区会被压到 700–800 点，
/// 这时仍应保持多栏，避免控件忽然竖着叠起来把表格推下去。
pub const CONTROLS_COLUMNS_MIN_WIDTH: f32 = 680.0;

/// 横屏（触摸）左侧控件列的宽度：默认占剩余宽度的 44%，夹在最小 / 最大之间，
/// 同时给右侧结果区至少留 [`LANDSCAPE_RESULT_MIN_WIDTH`]。
///
/// 中文界面沿用 312–400；英文 / 日文的排序 chips 与底栏按钮更长（日文
/// `並び替え 出発 到着 所要時間 営業キロ` + `列の設定 / 路線表示 / リアルタイム照会`），
/// 最小宽度抬到 360，让控件留在同一行而不是折成两行把结果区挤没。
pub const LANDSCAPE_SIDE_MIN_WIDTH: f32 = 312.0;
pub const LANDSCAPE_SIDE_MIN_WIDTH_INTL: f32 = 360.0;
pub const LANDSCAPE_SIDE_MAX_WIDTH: f32 = 400.0;
pub const LANDSCAPE_RESULT_MIN_WIDTH: f32 = 240.0;

/// 当前界面语言下横屏左侧控件列的最小宽度。
pub fn landscape_side_min_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        LANDSCAPE_SIDE_MIN_WIDTH
    } else {
        LANDSCAPE_SIDE_MIN_WIDTH_INTL
    }
}

/// 横屏最左边那条竖排入口窄栏的宽度（展开 / 折叠都在）。
///
/// 里面只有两个汉字的按钮（站站 / 车次 / 车站 / 设置 / 展开）：[`FONT_BODY`] 的汉字
/// 约 15×2 = 30 点宽，加上左右各 [`GAP_XS`] 的按钮内边距（窄栏里把 `button_padding.x`
/// 收到这个值）与两侧 [`PANEL_MARGIN_X`] 的面板内边距，72 点刚好把按钮撑到 48 点宽：
/// 手指仍然点得中，又只占 851×393 横屏的 8%。
///
/// 英文标签（`Journey` / `Settings` 等）比两个汉字宽，72 点会把词中间折行；
/// 英文界面用 [`LANDSCAPE_RAIL_WIDTH_INTL`] 留出整词宽度，中文 / 日文仍用 72 点。
pub const LANDSCAPE_RAIL_WIDTH: f32 = 72.0;
/// 英文界面下横屏竖排入口窄栏的宽度：`Journey` / `Settings` 在 `FONT_BODY` 下约 54 点，
/// 加左右 `GAP_XS` 内边距与两侧 `PANEL_MARGIN_X` 面板边距需要约 86 点，取 96 留余量。
pub const LANDSCAPE_RAIL_WIDTH_INTL: f32 = 96.0;

/// 当前界面语言下横屏竖排入口窄栏的宽度。
pub fn landscape_rail_width(locale: Locale) -> f32 {
    match locale {
        Locale::En => LANDSCAPE_RAIL_WIDTH_INTL,
        Locale::ZhCn | Locale::Ja => LANDSCAPE_RAIL_WIDTH,
    }
}

/// 路线树一级节点里单行摘要的高度。
pub fn route_tree_line_height() -> f32 {
    FONT_BODY * 1.4
}

/// 路线树一级节点（两行摘要 + 上下内边距）的行高。
pub fn route_tree_row_height() -> f32 {
    route_tree_line_height() * 2.0 + GAP_XS * 2.0
}

/// 常用间距，全部取 4 的倍数。
pub const GAP_XS: f32 = 4.0;
pub const GAP_S: f32 = 8.0;
pub const GAP_M: f32 = 12.0;

/// 表格单元格左右的缝隙（隔离列用的空白）。
///
/// egui 0.38 起 `egui_extras::Table` 不再用 `item_spacing` 把单元格隔开（源码里表头
/// 直接把 `item_spacing` 清零），列与列紧挨着排，缝隙改由 `TableStyle::cell_margin`
/// 给。这里钉住 0：列宽的分配（`app::column_widths` 的 `spacing` 参数）、
/// 整页内容宽度、列分隔线的拖动位置全按「没有缝」算。
///
/// 想要有缝就得同时改两处口径，否则表格要么右边多出一列空白，要么分线拖不准：
/// 非零时还要把 `cell_margin` 的左右份补上（见 `install` 里的 `apply_table_style`），
/// 而单元格左右内边距已经由 [`CELL_PAD_X`] 给了。
pub const CELL_GAP_X: f32 = 0.0;

/// 表格单元格的左右内边距：文字 / 数字两侧各留一点，不贴着列边界。
///
/// 各列的宽度（`columns::spec`）里已经把这两份算进去了，所以加内边距不会挤掉文字。
pub const CELL_PAD_X: f32 = 4.0;

/// 设置页下拉选择框的宽度上限（语言 / 数据语言）。
///
/// 窄屏 347 点下右侧控件列约 191 点，取 `min(可用宽度, 200)`：既能让日文
/// 「表示言語に合わせる」加下拉箭头在一行内放下，宽屏设置页也不会拉成整页长条。
pub const SETTING_CHOICE_WIDTH: f32 = 200.0;

/// 设置页「标签 + 控件」一行里标签列的宽度（短标签，最多四个汉字）。
pub const SETTING_LABEL_WIDTH: f32 = 88.0;

/// 英文 / 日文界面下设置页标签列的宽度：拉丁标签比两个汉字宽（如 `Data language`），
/// 沿用 88 点会把标签截成省略号；只在非中文界面使用，中文布局保持不变。
/// 日文 `描画バックエンド` 8 个汉字在 `FONT_BODY` 下约 120 点，取 124 留一点余量。
pub const SETTING_LABEL_WIDTH_INTL: f32 = 124.0;

/// 窄屏两栏排布（设置页「表格」）里的短标签列宽度：两栏各占一半，标签只放两个汉字。
/// 英文 `Journey` 在 `FONT_BODY` 下约 54 点，56 点贴边；取 60 留一点余量。
pub const SETTING_COMPACT_LABEL_WIDTH: f32 = 60.0;

/// 设置页信息行（应用版本 / 当前渲染 / 配置文件）的灰色小字标签列宽。
pub const SETTING_META_LABEL_WIDTH: f32 = 64.0;
/// 当前界面语言下设置页「标签 + 控件」行的标签列宽。
pub fn setting_label_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        SETTING_LABEL_WIDTH
    } else {
        SETTING_LABEL_WIDTH_INTL
    }
}

/// 英文 / 日文界面下设置页信息行的标签列宽：`App version` / `Config file` 比中文标签宽，
/// 日文 `アプリのバージョン`（9 个全角字）在 `FONT_META` 下约 117 点，取 124 留一点余量。
pub const SETTING_META_LABEL_WIDTH_INTL: f32 = 124.0;

/// 搜索历史下拉的宽度。中文条目短，260 够用；英文 `Beijing South → Shanghai Hongqiao`
/// 这类站对在 260 点里会折成两行，非中文界面加宽到 [`HISTORY_POPUP_WIDTH_INTL`]。
pub const HISTORY_POPUP_WIDTH: f32 = 260.0;
/// 英文 / 日文界面下搜索历史下拉的宽度：英文站对约 239 点，加按钮内边距与边距需要约 280 点。
pub const HISTORY_POPUP_WIDTH_INTL: f32 = 320.0;

/// 当前界面语言下搜索历史下拉的宽度。
pub fn history_popup_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        HISTORY_POPUP_WIDTH
    } else {
        HISTORY_POPUP_WIDTH_INTL
    }
}

/// 候选站下拉的最小宽度。中文站名两个汉字很短，200 点够用；非中文界面主名 +
/// 灰色中文原名（`Shanghai Hongqiao  上海虹桥`）约 197 点，加按钮内边距需要更宽。
pub const CANDIDATE_POPUP_WIDTH: f32 = 200.0;
/// 英文 / 日文界面下候选站下拉的最小宽度。
pub const CANDIDATE_POPUP_WIDTH_INTL: f32 = 280.0;

/// 当前界面语言下候选站下拉的最小宽度。
pub fn candidate_popup_width(locale: Locale) -> f32 {
    if locale == Locale::ZhCn {
        CANDIDATE_POPUP_WIDTH
    } else {
        CANDIDATE_POPUP_WIDTH_INTL
    }
}

/// 宽屏设置页左侧栏目导航的宽度。
pub const SETTINGS_NAV_WIDTH: f32 = 160.0;

/// 宽屏设置页右侧内容区的最大宽度：控件靠左排，窗口再宽也不把一行拉散。
pub const SETTINGS_CONTENT_MAX_WIDTH: f32 = 720.0;

/// 「数据」页里「标签 + 值」那一列的标签宽度（数据 / 结构 / 构建于 / 大小 / 位置）。
///
/// 按最长的「构建于」三个汉字（辅助字 14 点）量：宽了浪费，窄了标签会换行。
pub const INFO_LABEL_WIDTH: f32 = 56.0;
/// 英文 / 日文界面下数据页「标签 + 值」行的标签宽度。
/// 英文 `Schema version` / 日文 `構造バージョン` 约 97–98 点，取 108 才能让标签不撑宽标签格、
/// 把右侧的值对齐到同一条竖线上。
pub const INFO_LABEL_WIDTH_INTL: f32 = 108.0;

/// 面板内边距（左/右, 上/下）。触摸时上下收一点，把高度让给内容。
pub const PANEL_MARGIN_X: i8 = 12;
pub const PANEL_MARGIN_Y: i8 = 8;
const PANEL_MARGIN_TOUCH_Y: i8 = 5;
/// 详情面板内边距：触摸时再收一点，手机详情页的表格多露出内容。
pub const DETAIL_MARGIN_X: i8 = 12;
pub const DETAIL_MARGIN_Y: i8 = 10;
const DETAIL_MARGIN_TOUCH_Y: i8 = 8;

// ---------------------------------------------------------------- 颜色

/// 强调色：选中、开行状态、经由里的办客站共用。
pub fn accent(ui: &egui::Ui) -> Color32 {
    ui.visuals().hyperlink_color
}

/// 辅助文字颜色。
pub fn meta_color(ui: &egui::Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

/// 顶部 / 中央 / 侧边面板统一的内边距与底色。
pub fn panel_frame(ui: &egui::Ui) -> egui::Frame {
    let margin_y = match pointer() {
        Pointer::Mouse => PANEL_MARGIN_Y,
        Pointer::Touch => PANEL_MARGIN_TOUCH_Y,
    };
    egui::Frame::new()
        .inner_margin(Margin::symmetric(PANEL_MARGIN_X, margin_y))
        .fill(ui.visuals().panel_fill)
}

/// 底部栏的内边距与底色：比面板更薄，只留够放下一行控件的高度。
pub fn bar_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(PANEL_MARGIN_X, 4))
        .fill(ui.visuals().panel_fill)
}

/// 详情面板的内边距与底色。
pub fn detail_frame(ui: &egui::Ui) -> egui::Frame {
    let margin_y = match pointer() {
        Pointer::Mouse => DETAIL_MARGIN_Y,
        Pointer::Touch => DETAIL_MARGIN_TOUCH_Y,
    };
    egui::Frame::new()
        .inner_margin(Margin::symmetric(DETAIL_MARGIN_X, margin_y))
        .fill(ui.visuals().panel_fill)
}

/// 主按钮底色。
pub fn primary_fill(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(0x2b, 0x55, 0x9b)
    } else {
        Color32::from_rgb(0x1e, 0x5c, 0xc7)
    }
}

/// 主按钮文字色。
pub fn primary_text() -> Color32 {
    Color32::from_rgb(0xf7, 0xf9, 0xfc)
}

/// 强调色底上的前景色（勾选标记）：深色主题的强调色偏亮，配深色更清楚。
pub fn on_accent_text(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        ui.visuals().extreme_bg_color
    } else {
        primary_text()
    }
}

/// 浅色 / 深色两套配色，其余字段沿用 egui 默认值。
pub fn install(ctx: &egui::Context, pointer: Pointer) {
    let _ = POINTER.set(pointer);
    // 触摸屏上没有「拖选文字」这回事，而 selectable 的 Label 自带 click sense：
    // 它会盖在表格行上面，把「点行打开详情」的手势吃掉——手指点在车次号、站名、
    // 始发终到这些字上就没反应，只能点到字缝里。关掉它，整行都能点。
    let touch = pointer == Pointer::Touch;
    ctx.set_visuals_of(Theme::Light, light_visuals());
    ctx.set_visuals_of(Theme::Dark, dark_visuals());
    ctx.all_styles_mut(|style| {
        style.interaction.selectable_labels = !touch;
        apply_text_styles(style);
        apply_spacing(style);
        apply_transitions(style);
        apply_table_style(style);
    });
}

/// 表格的行距与斑马纹。
///
/// egui 0.38 起表格**忽略 `item_spacing`**（`egui_extras::Table` 的表头里直接把
/// `item_spacing` 清零，源码注释写的是「the only gap between the header and the body
/// is that of the header line」），行/列间距改由 `TableStyle::cell_margin` 给，默认
/// `Margin::symmetric(4, 2)`。直接用默认值会有两处走样：
///
/// * 每格内容左右各退 4 点，而各列宽度（`columns::spec`）是按「文字 + 2 ×
///   [`CELL_PAD_X`]」量的，再叠一层就会把文字挤成省略号，所以左右归零，内边距仍由
///   `app::cell_pad` 加；
/// * 行距白白少掉原来的 `item_spacing.y`（鼠标 7 点 / 触摸 8 点），行高 90% 时行距
///   从 34 点变 27 点，整张表明显变挤。竖直方向补回这个差距（上下各一半，与 egui 自己
///   拆 `item_spacing` 的口径一致），行距、斑马纹宽度、整表高度都与升级前一致。
fn apply_table_style(style: &mut egui::Style) {
    // 斑马纹只用来区分行，不做装饰；两套配色共用。
    style.visuals.grid.striped = true;
    style.visuals.table.striped = true;

    let gap = table_row_gap().round() as i8;
    style.visuals.table.cell_margin = egui::Margin {
        left: 0,
        right: 0,
        top: gap / 2,
        bottom: gap - gap / 2,
    };
}

/// egui 内建的过渡（弹窗淡入、滚动条淡入淡出、折叠箭头）统一时长。
///
/// 默认 0.2s 在密集表格里显得发滞；0.13s 仍能看出过渡，又不拖住眼睛。
fn apply_transitions(style: &mut egui::Style) {
    style.animation_time = 0.13;
}

fn apply_text_styles(style: &mut egui::Style) {
    let proportional = FontFamily::Proportional;
    // 等宽字体只用于时刻列；中文仍回退到正文字体链。
    let monospace = FontFamily::Monospace;
    for (text_style, font_id) in [
        (
            TextStyle::Heading,
            FontId::new(FONT_TITLE, proportional.clone()),
        ),
        (
            TextStyle::Body,
            FontId::new(FONT_BODY, proportional.clone()),
        ),
        (
            TextStyle::Button,
            FontId::new(FONT_BODY, proportional.clone()),
        ),
        (TextStyle::Small, FontId::new(FONT_META, proportional)),
        (TextStyle::Monospace, FontId::new(FONT_MONO, monospace)),
    ] {
        style.text_styles.insert(text_style, font_id);
    }
}

fn apply_spacing(style: &mut egui::Style) {
    let spacing = &mut style.spacing;
    // 行高在触摸屏上大一号，行距同比放大，免得表格看起来贴在一起。
    let gap_y = table_row_gap();
    spacing.item_spacing = Vec2::new(GAP_S, gap_y);
    spacing.button_padding = Vec2::new(11.0, 6.0);
    // 输入框、按钮、日期选择器都以此为最小高度，保证同一行高度一致。
    spacing.interact_size = Vec2::new(42.0, control_height());
    spacing.icon_width = 14.0;
    spacing.icon_width_inner = 8.0;
    spacing.indent = 16.0;
    spacing.window_margin = Margin::same(12);
    spacing.menu_margin = Margin::same(8);

    // 所有表格都用浮动细滚动条：平时不占位、几乎看不见，滚动/拖动时才浮出来。
    // 粗滚动条在手机上一次要吃掉十几点宽度，而表格本来就紧。
    spacing.scroll = egui::style::ScrollStyle::floating();
    let scroll = &mut spacing.scroll;
    scroll.bar_width = scroll_bar_width();
    scroll.floating_width = scroll_bar_width();
    scroll.floating_allocated_width = scroll_bar_width() + 2.0;
    // 拖到边界就停，别再往外拉出一截空白：egui 0.37 起默认开着
    // `KineticScrollStyle::rubber_band`（iOS 那种「越过边界有阻尼、松手弹回」）。
    // 表格上的表现是「往右/往下拖出一片空白、松手回弹」，看起来像系统 overscroll，
    // 实际是 `ScrollArea` 自己算的——关掉之后每帧末尾会把偏移夹回 `0..=max`，
    // 越过边界一格都不动。惯性滑行（`decay_time`）保留，甩一下照样能滑。
    scroll.kinetic.rubber_band = false;
}

struct WidgetPalette {
    text: Color32,
    bg: Color32,
    control: Color32,
    control_hover: Color32,
    control_active: Color32,
    line: Color32,
    line_strong: Color32,
}

fn base_widgets(p: WidgetPalette) -> egui::style::Widgets {
    let WidgetPalette {
        text,
        bg,
        control,
        control_hover,
        control_active,
        line,
        line_strong,
    } = p;
    let visual = |bg_fill, weak_bg_fill, line_color| egui::style::WidgetVisuals {
        bg_fill,
        weak_bg_fill,
        bg_stroke: Stroke::new(1.0, line_color),
        corner_radius: CornerRadius::same(6),
        fg_stroke: Stroke::new(1.0, text),
        expansion: 0.0,
    };
    let noninteractive = visual(bg, bg, line);
    let inactive = visual(bg, control, line);
    let hovered = visual(control_hover, control_hover, line_strong);
    let active = visual(control_active, control_active, line_strong);
    egui::style::Widgets {
        noninteractive,
        inactive,
        hovered,
        active,
        open: active,
    }
}

fn light_visuals() -> egui::Visuals {
    let text = Color32::from_rgb(0x20, 0x24, 0x2a);
    let weak = Color32::from_rgb(0x67, 0x70, 0x7e);
    let line = Color32::from_rgb(0xdf, 0xe3, 0xe9);
    let line_strong = Color32::from_rgb(0xc3, 0xca, 0xd5);

    let mut visuals = egui::Visuals::light();
    visuals.override_text_color = Some(text);
    visuals.weak_text_color = Some(weak);
    visuals.panel_fill = Color32::from_rgb(0xf6, 0xf7, 0xf9);
    visuals.window_fill = Color32::from_rgb(0xff, 0xff, 0xff);
    visuals.extreme_bg_color = Color32::from_rgb(0xff, 0xff, 0xff);
    visuals.text_edit_bg_color = Some(Color32::from_rgb(0xff, 0xff, 0xff));
    visuals.faint_bg_color = Color32::from_rgb(0xf1, 0xf3, 0xf6);
    visuals.code.bg_color = Color32::from_rgb(0xf1, 0xf3, 0xf6);
    visuals.window_stroke = Stroke::new(1.0, line);
    // 链接色与选中行文字/聚焦描边用同一支深蓝，同一界面不出现两种蓝。
    visuals.hyperlink_color = Color32::from_rgb(0x1b, 0x45, 0x7d);
    visuals.warn_fg_color = Color32::from_rgb(0xa8, 0x5a, 0x0a);
    visuals.error_fg_color = Color32::from_rgb(0xb4, 0x23, 0x18);
    visuals.selection.bg_fill = Color32::from_rgb(0xdd, 0xe8, 0xf9);
    // 选中行文字用深蓝而不是强调色本身，浅蓝底上仍然清晰；
    // 输入框聚焦描边也用这支颜色。
    visuals.selection.stroke = Stroke::new(1.5, Color32::from_rgb(0x1b, 0x45, 0x7d));
    visuals.widgets = base_widgets(WidgetPalette {
        text,
        bg: Color32::from_rgb(0xff, 0xff, 0xff),
        control: Color32::from_rgb(0xee, 0xf1, 0xf5),
        control_hover: Color32::from_rgb(0xe5, 0xea, 0xf1),
        control_active: Color32::from_rgb(0xdc, 0xe2, 0xea),
        line,
        line_strong,
    });
    visuals
}

fn dark_visuals() -> egui::Visuals {
    let text = Color32::from_rgb(0xe4, 0xe7, 0xec);
    let weak = Color32::from_rgb(0x9a, 0xa3, 0xb1);
    let line = Color32::from_rgb(0x33, 0x38, 0x40);
    let line_strong = Color32::from_rgb(0x47, 0x4e, 0x59);

    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(text);
    visuals.weak_text_color = Some(weak);
    visuals.panel_fill = Color32::from_rgb(0x1b, 0x1d, 0x21);
    visuals.window_fill = Color32::from_rgb(0x21, 0x24, 0x28);
    visuals.extreme_bg_color = Color32::from_rgb(0x16, 0x18, 0x1b);
    visuals.text_edit_bg_color = Some(Color32::from_rgb(0x16, 0x18, 0x1b));
    visuals.faint_bg_color = Color32::from_rgb(0x21, 0x24, 0x29);
    visuals.code.bg_color = Color32::from_rgb(0x21, 0x24, 0x29);
    visuals.window_stroke = Stroke::new(1.0, line);
    visuals.hyperlink_color = Color32::from_rgb(0x7d, 0xa7, 0xe8);
    visuals.warn_fg_color = Color32::from_rgb(0xe0, 0xa0, 0x5c);
    visuals.error_fg_color = Color32::from_rgb(0xef, 0x8b, 0x80);
    visuals.selection.bg_fill = Color32::from_rgb(0x28, 0x3d, 0x5c);
    visuals.selection.stroke = Stroke::new(1.5, Color32::from_rgb(0xdb, 0xe7, 0xf7));
    visuals.widgets = base_widgets(WidgetPalette {
        text,
        bg: Color32::from_rgb(0x21, 0x24, 0x28),
        control: Color32::from_rgb(0x25, 0x29, 0x2f),
        control_hover: Color32::from_rgb(0x2e, 0x34, 0x3b),
        control_active: Color32::from_rgb(0x37, 0x3e, 0x49),
        line,
        line_strong,
    });
    visuals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_row_gap_matches_cell_margin() {
        // egui 0.38 起行距只能从 `TableStyle::cell_margin` 给：写进去的竖直份、以及
        // 表头总高里多的那一份，都必须等于 `table_row_gap()`，否则行距会凭空少掉。
        for pointer in [Pointer::Mouse, Pointer::Touch] {
            let ctx = egui::Context::default();
            install(&ctx, pointer);
            let gap = table_row_gap();
            for theme in [Theme::Light, Theme::Dark] {
                let margin = ctx.style_of(theme).visuals.table.cell_margin;
                assert_eq!(margin.sum().y, gap);
                // 左右由 `CELL_PAD_X` 管，表格不再自己留列缝。
                assert_eq!(margin.sum().x, CELL_GAP_X);
            }
            assert_eq!(list_header_total() - list_header_height(), gap);
            assert_eq!(detail_header_total() - detail_header_height(), gap);
        }
    }

    #[test]
    fn touch_table_baseline_is_compact_without_shrinking_controls_or_text() {
        // 手机端的表格行列与鼠标同档（不再高一档），但字号、控件与行间距不缩。
        assert_eq!(LIST_ROW_HEIGHT_TOUCH, LIST_ROW_HEIGHT_MOUSE);
        assert_eq!(LIST_HEADER_HEIGHT_TOUCH, LIST_HEADER_HEIGHT_MOUSE);
        assert_eq!(DETAIL_ROW_HEIGHT_TOUCH, DETAIL_ROW_HEIGHT_MOUSE);
        assert_eq!(DETAIL_HEADER_HEIGHT_TOUCH, DETAIL_HEADER_HEIGHT_MOUSE);
        assert_eq!(FONT_BODY, 15.0);
        assert_eq!(CONTROL_HEIGHT_TOUCH, 37.0);
        // 最紧的触摸详情行在 90% 表格行高下仍高于「一行正文 + 最小留白」。
        assert!(
            row_height(DETAIL_ROW_HEIGHT_TOUCH, 90) >= BODY_LINE_HEIGHT + MIN_ROW_PAD,
            "触摸详情行高 90% 不应压到正文"
        );
    }

    #[test]
    fn row_height_scales_but_keeps_text_inside() {
        // 100% 就是基准值，不多不少。
        assert_eq!(row_height(28.0, 100), 28.0);
        assert_eq!(row_height(30.0, 100), 30.0);
        // 放大按比例。
        assert!((row_height(30.0, 150) - 45.0).abs() < 0.001);
        assert!((row_height(28.0, 180) - 50.4).abs() < 0.001);
        // 缩小仍按比例，只要不矮到贴字：90% 在三张表上都还裁得下。
        assert!((row_height(28.0, 90) - 25.2).abs() < 0.001);
        assert!((row_height(30.0, 90) - 27.0).abs() < 0.001);
        // 再往下就被抬到「一行正文 + 最小留白」。
        let tiny = row_height(28.0, 50);
        assert!(
            (tiny - (BODY_LINE_HEIGHT + MIN_ROW_PAD)).abs() < 0.001,
            "{tiny}"
        );
    }
}
