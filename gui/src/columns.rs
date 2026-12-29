//! 表格自定义列：四种表各自「能显示哪些列」。
//!
//! 声明顺序就是显示顺序——只让用户挑显示哪些，不做拖动排序（手机上也拖不动）。
//! 配置里存的是列名（`status` / `code` / `from` …，见各表的 `key()`），这里负责
//! 字符串 ↔ 枚举、表头文案，以及这一列的自然宽度；渲染在 `app/mod.rs` 与 `app/` 子模块。
//!
//! 宽度是「窄屏用的自然宽度」：表格按它排初始列宽，窗口更宽时 `grow > 0` 的列
//! （站名、区段这类文本）分掉多余空间，时刻/数字列保持不变，这样上下两行的时刻
//! 才能对齐着比。用户还可以拖动列分隔线微调；除状态列外都可以拖。
//!
//! 这份宽度含单元格的左右内边距（`theme::CELL_PAD_X` × 2）：渲染时
//! `app::cell_pad` 会把内容再缩进同样多，所以调宽时要连内边距一起算。
//!
//! # 宽度怎么算
//!
//! 宽度以**字号为单位**（CSS 里的 `em`）：[`em`]`(size, k)` = `k × size + 2 × CELL_PAD_X`，
//! `size` 取这一格真正用的字号（[`FONT_MONO`] / [`FONT_BODY`] / [`FONT_META`]）。
//! 字号一改列宽跟着缩放，不会再出现「字号调到 15 点、宽度还按 14 点写死」。
//!
//! 表里的系数来自字体度量（`epaint_default_fonts` 的 `Hack-Regular.ttf` /
//! `Ubuntu-Light.ttf`，与 `Context::fonts_mut` 实测一致）：
//!
//! | 字形 | `Hack`（等宽，走 `FONT_MONO`） | `Ubuntu-Light`（正文，走 `FONT_BODY`） |
//! |---|---|---|
//! | 数字 `0`-`9` | 0.602 em（8.43 点） | 0.564 em（8.47 点，十个数字同宽） |
//! | `:` `.` | 0.602 em | 0.246 em |
//! | `/` | 0.602 em | 0.359 em |
//! | `-` | 0.602 em | 0.282 em |
//! | 汉字、`：`、`￥` | 缺字，落 CJK 字体，1 em | 1 em（CJK 字体都是全角） |
//!
//! 于是「5 个字的时刻」= 5 × 0.602 = 3.01 em，「304.5/315.5/325.5」= 10.2 em，
//! 「1天10小时05分」= 4 个汉字 + 5 个数字 = 6.82 em。系数按「最长内容 + 一点余量」取，
//! `widths_fit_typical_content` 用真实字体量一遍守住：改字号、换字体、加长文案，测试先叫。

use crate::theme::{CELL_PAD_X, FONT_BODY, FONT_META, FONT_MONO};

/// 站站结果表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OdColumn {
    Status,
    Code,
    From,
    Depart,
    To,
    Arrive,
    Duration,
    /// 最低票价：离线是本地票价表估算（硬座 / 软座取低，标 `(估)`）；在线是
    /// 有票席别里最便宜那档的实时价，与「余票」列同席别（盘上旧价标 `(旧)`）。
    Fare,
    /// 硬座（动车组的二等座看悬停里的「两价」记录）。
    FareHard,
    /// 软座（动车组的一等座看悬停里的「两价」记录）。
    FareSoft,
    /// 硬卧三档：普通表「上/中/下」，`pk*` 为「下/中/上」。
    FareHardSleeper,
    /// 软卧两档：普通表「上/下」，`pk*` 为「下/上」。
    FareSoftSleeper,
    /// 实时余票摘要：一格显示一个最有代表性的席别与张数。
    Tickets,
    /// 硬座 / 二等座的实时余票。
    TicketHard,
    /// 软座 / 一等座的实时余票。
    TicketSoft,
    /// 硬卧的实时余票。
    TicketHardSleeper,
    /// 软卧 / 动卧的实时余票。
    TicketSoftSleeper,
    Km,
    Kind,
    Segment,
    Date,
}

/// 车次结果表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrainColumn {
    Status,
    Code,
    Kind,
    Route,
    Km,
    Days,
    Date,
}

/// 车站结果表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StationColumn {
    Status,
    Code,
    Station,
    Arrive,
    Depart,
    Dwell,
    Day,
    Km,
    Kind,
    Route,
}

/// 车次详情里的停站表。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopColumn {
    Station,
    Arrive,
    Depart,
    Dwell,
    Km,
    Day,
    /// 累计均速：本站里程 ÷ 从始发开车到本站到达的时间；首站没有意义，显示 `---`。
    Speed,
    /// 区间均速：本站与上一站之间的里程 ÷ 上一站开车到本站到达的时间；首站显示 `---`。
    IntervalSpeed,
}

/// 列清单里的折叠分组：返回组名表示这一列收进该组，不再单独占主清单的一行。
pub trait ColumnGroup {
    /// 所属分组名；`None` 表示普通列。
    fn group(self) -> Option<&'static str>;
}

/// 一列的静态描述：所有表共用这一份结构，渲染时按它排宽度、定对齐。
#[derive(Debug, Clone, Copy)]
pub struct Spec<C> {
    pub column: C,
    /// 表头文案。
    pub head: &'static str,
    /// 右对齐（时刻、里程、天数这类数字）。
    pub right: bool,
    /// 自然宽度。
    pub width: f32,
    /// 压缩下限：窗口变窄时不低于它，再窄就靠外层横向滚动。
    pub min: f32,
    /// `1` = 参与「多余宽度」分配。没有可长宽的列时，多余宽度全给最后一列。
    pub grow: u8,
}

const fn spec<C>(
    column: C,
    head: &'static str,
    right: bool,
    width: f32,
    min: f32,
    grow: u8,
) -> Spec<C> {
    Spec {
        column,
        head,
        right,
        width,
        min,
        grow,
    }
}

/// 以字号为单位的宽度：`k` em + 单元格左右内边距（度量见模块文档）。
///
/// `size` 传这一格真正用的字号，宽度就会跟着字号缩放；`k` 按最长内容取。
const fn em(size: f32, k: f32) -> f32 {
    k * size + 2.0 * CELL_PAD_X
}

impl OdColumn {
    pub const ALL: &'static [Self] = &[
        Self::Status,
        Self::Code,
        Self::From,
        Self::Depart,
        Self::To,
        Self::Arrive,
        Self::Duration,
        Self::Fare,
        Self::FareHard,
        Self::FareSoft,
        Self::FareHardSleeper,
        Self::FareSoftSleeper,
        Self::Tickets,
        Self::TicketHard,
        Self::TicketSoft,
        Self::TicketHardSleeper,
        Self::TicketSoftSleeper,
        Self::Km,
        Self::Kind,
        Self::Segment,
        Self::Date,
    ];

    pub fn spec(self) -> Spec<Self> {
        match self {
            // 「状态」两个汉字（表头 `FONT_META`）= 2 em，再小表头就被截成「…」。
            Self::Status => spec(
                self,
                "状态",
                false,
                em(FONT_META, 2.0),
                em(FONT_META, 2.0),
                0,
            ),
            // 最长见「Z322/Z323」9 个字宽（81.4 点），84 留 2.6 点余量。
            Self::Code => spec(
                self,
                "车次",
                false,
                em(FONT_BODY, 5.07),
                em(FONT_BODY, 4.67),
                0,
            ),
            // 五个汉字的站名（「乌鲁木齐南」）= 5 em + 内边距 83 点。
            Self::From => spec(
                self,
                "出发站",
                false,
                em(FONT_BODY, 5.07),
                em(FONT_BODY, 4.41),
                1,
            ),
            // 「06:18」3.01 em（42.2 点）+ 间隔 2 点 + 跨天「+1」（13 点 1.13 em）= 58.8 点。
            Self::Depart => spec(
                self,
                "出发时间",
                false,
                em(FONT_MONO, 4.29),
                em(FONT_MONO, 4.0),
                0,
            ),
            Self::To => spec(
                self,
                "到达站",
                false,
                em(FONT_BODY, 5.07),
                em(FONT_BODY, 4.41),
                1,
            ),
            Self::Arrive => spec(
                self,
                "到达时间",
                false,
                em(FONT_MONO, 4.29),
                em(FONT_MONO, 4.0),
                0,
            ),
            // 「1天10小时05分」= 4 汉字 + 5 数字 = 6.82 em（102.3 点），加内边距 110.3。
            Self::Duration => spec(
                self,
                "历时",
                false,
                em(FONT_BODY, 6.94),
                em(FONT_BODY, 6.4),
                0,
            ),
            // 「二等 ￥476.5」≈ 6.6 em（92.6 点）；四位数价格 + `(旧)` ≈ 8.2 em。
            // 自然宽 8.3 em，窄了省略号收尾（悬停里仍是完整明细）。
            Self::Fare => spec(
                self,
                "票价",
                true,
                em(FONT_MONO, 8.3),
                em(FONT_MONO, 6.8),
                0,
            ),
            Self::FareHard => spec(
                self,
                "硬座",
                true,
                em(FONT_MONO, 5.15),
                em(FONT_MONO, 4.58),
                0,
            ),
            Self::FareSoft => spec(
                self,
                "软座",
                true,
                em(FONT_MONO, 5.15),
                em(FONT_MONO, 4.58),
                0,
            ),
            // 「304.5/315.5/325.5」= 10.2 em（143.3 点），加内边距 151.3；窄了省略号收尾。
            Self::FareHardSleeper => spec(
                self,
                "硬卧",
                true,
                em(FONT_MONO, 11.43),
                em(FONT_MONO, 10.0),
                0,
            ),
            // 「476.5/497.5」= 6.6 em（92.7 点），加内边距 100.7。
            Self::FareSoftSleeper => spec(
                self,
                "软卧",
                true,
                em(FONT_MONO, 8.0),
                em(FONT_MONO, 6.86),
                0,
            ),
            // 「高软 12」= 2 汉字 + 空格 + 2 数字 ≈ 4.2 em，留一点余量。
            Self::Tickets => spec(
                self,
                "余票",
                true,
                em(FONT_BODY, 5.2),
                em(FONT_BODY, 4.4),
                0,
            ),
            Self::TicketHard => spec(
                self,
                "硬座余票",
                true,
                em(FONT_BODY, 4.0),
                em(FONT_BODY, 3.4),
                0,
            ),
            Self::TicketSoft => spec(
                self,
                "软座余票",
                true,
                em(FONT_BODY, 4.0),
                em(FONT_BODY, 3.4),
                0,
            ),
            Self::TicketHardSleeper => spec(
                self,
                "硬卧余票",
                true,
                em(FONT_BODY, 4.0),
                em(FONT_BODY, 3.4),
                0,
            ),
            Self::TicketSoftSleeper => spec(
                self,
                "软卧余票",
                true,
                em(FONT_BODY, 4.0),
                em(FONT_BODY, 3.4),
                0,
            ),
            // 「1142 km」= 4 数字 + 空格 + 2 字母 ≈ 54 点（正文族）。
            Self::Km => spec(
                self,
                "里程",
                true,
                em(FONT_BODY, 4.94),
                em(FONT_BODY, 4.41),
                0,
            ),
            Self::Kind => spec(
                self,
                "类型",
                false,
                em(FONT_BODY, 5.34),
                em(FONT_BODY, 4.8),
                0,
            ),
            // 「北京南 → 上海虹桥」= 8 汉字 + `→` + 空格 ≈ 9.3 em。
            Self::Segment => spec(
                self,
                "区段",
                false,
                em(FONT_BODY, 9.47),
                em(FONT_BODY, 6.14),
                1,
            ),
            // 「2025-01-01 ~ 2025-03-31」21 字 × 13 点 ≈ 144 点（辅助字号）。
            Self::Date => spec(
                self,
                "开行日期",
                false,
                em(FONT_META, 12.31),
                em(FONT_META, 10.93),
                0,
            ),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Code => "code",
            Self::From => "from",
            Self::Depart => "depart",
            Self::To => "to",
            Self::Arrive => "arrive",
            Self::Duration => "duration",
            Self::Fare => "fare",
            Self::FareHard => "fare_hard",
            Self::FareSoft => "fare_soft",
            Self::FareHardSleeper => "fare_hard_sleeper",
            Self::FareSoftSleeper => "fare_soft_sleeper",
            Self::Tickets => "tickets",
            Self::TicketHard => "ticket_hard",
            Self::TicketSoft => "ticket_soft",
            Self::TicketHardSleeper => "ticket_hard_sleeper",
            Self::TicketSoftSleeper => "ticket_soft_sleeper",
            Self::Km => "km",
            Self::Kind => "kind",
            Self::Segment => "segment",
            Self::Date => "date",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.key() == key)
    }

    /// 状态列只有状态点，拖宽只会留白；其余列都可以拖动分隔线调整。
    pub fn resizable(self) -> bool {
        !matches!(self, Self::Status)
    }

    /// 票价相关的列共用一个 `Fare`（按行懒加载 + 缓存），渲染时才查。
    pub fn is_fare(self) -> bool {
        matches!(
            self,
            Self::Fare
                | Self::FareHard
                | Self::FareSoft
                | Self::FareHardSleeper
                | Self::FareSoftSleeper
        )
    }

    /// 余票相关的列：在线开关关着时自动列里不摆它们。
    pub fn is_ticket(self) -> bool {
        matches!(
            self,
            Self::Tickets
                | Self::TicketHard
                | Self::TicketSoft
                | Self::TicketHardSleeper
                | Self::TicketSoftSleeper
        )
    }

    /// 按宽度自动挑列（用户没自定义时用）：状态列默认不显示——不开行的行直接整行灰字，
    /// 窄屏先保住车次与两端时刻，宽了再加详情。
    pub fn auto(width: f32) -> Vec<Self> {
        let mut columns = vec![Self::Code, Self::From, Self::Depart, Self::To, Self::Arrive];
        // 宽屏才加这几列：手机上加进来就得横向滑两屏才能看全时刻。
        if width >= 560.0 {
            columns.push(Self::Duration);
        }
        if width >= 760.0 {
            columns.push(Self::Fare);
            columns.push(Self::Tickets);
        }
        // 分档票价列默认不展开：列设置里收进「票价明细」分组，用户按需勾。
        if width >= 900.0 {
            columns.extend([Self::Km, Self::Kind]);
        }
        // 「区段」和出发/到达站基本重复，放到很宽才默认显示。
        if width >= 1150.0 {
            columns.push(Self::Segment);
        }
        columns
    }
}

impl OdColumn {
    /// 列设置里收进「票价明细」分组的四列；主清单只显示一行分组标题。
    pub const FARE_DETAIL: &'static [Self] = &[
        Self::FareHard,
        Self::FareSoft,
        Self::FareHardSleeper,
        Self::FareSoftSleeper,
    ];

    /// 列设置里收进「余票明细」分组的四列；摘要列仍在主清单。
    pub const TICKET_DETAIL: &'static [Self] = &[
        Self::TicketHard,
        Self::TicketSoft,
        Self::TicketHardSleeper,
        Self::TicketSoftSleeper,
    ];
}

impl ColumnGroup for OdColumn {
    fn group(self) -> Option<&'static str> {
        if Self::FARE_DETAIL.contains(&self) {
            Some("票价明细")
        } else if Self::TICKET_DETAIL.contains(&self) {
            Some("余票明细")
        } else {
            None
        }
    }
}

impl TrainColumn {
    pub const ALL: &'static [Self] = &[
        Self::Status,
        Self::Code,
        Self::Kind,
        Self::Route,
        Self::Km,
        Self::Days,
        Self::Date,
    ];

    pub fn spec(self) -> Spec<Self> {
        match self {
            Self::Status => spec(
                self,
                "状态",
                false,
                em(FONT_META, 2.0),
                em(FONT_META, 2.0),
                0,
            ),
            Self::Code => spec(
                self,
                "车次",
                false,
                em(FONT_BODY, 5.74),
                em(FONT_BODY, 4.67),
                0,
            ),
            Self::Kind => spec(
                self,
                "类型",
                false,
                em(FONT_BODY, 5.6),
                em(FONT_BODY, 4.8),
                0,
            ),
            Self::Route => spec(
                self,
                "始发 → 终到",
                false,
                em(FONT_BODY, 9.47),
                em(FONT_BODY, 7.47),
                1,
            ),
            Self::Km => spec(
                self,
                "里程",
                true,
                em(FONT_BODY, 5.07),
                em(FONT_BODY, 4.54),
                0,
            ),
            // 「123 天」= 3 数字 + 空格 + 1 汉字 = 2.98 em（44.6 点），加内边距 52.6。
            Self::Days => spec(
                self,
                "天数",
                true,
                em(FONT_BODY, 3.34),
                em(FONT_BODY, 2.94),
                0,
            ),
            Self::Date => spec(
                self,
                "开行日期",
                false,
                em(FONT_META, 12.31),
                em(FONT_META, 10.93),
                0,
            ),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Code => "code",
            Self::Kind => "kind",
            Self::Route => "route",
            Self::Km => "km",
            Self::Days => "days",
            Self::Date => "date",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.key() == key)
    }

    /// 状态列只有状态点，拖宽只会留白；其余列都可以拖动分隔线调整。
    pub fn resizable(self) -> bool {
        !matches!(self, Self::Status)
    }

    pub fn auto(width: f32) -> Vec<Self> {
        let mut columns = vec![Self::Code, Self::Route];
        if width >= 760.0 {
            columns.extend([Self::Kind, Self::Km, Self::Days]);
        }
        // 很窄时开行日期只放在车次的悬停提示里，避免硬裁掉。
        if width >= 560.0 {
            columns.push(Self::Date);
        }
        columns
    }
}

impl StationColumn {
    pub const ALL: &'static [Self] = &[
        Self::Status,
        Self::Code,
        Self::Station,
        Self::Arrive,
        Self::Depart,
        Self::Dwell,
        Self::Day,
        Self::Km,
        Self::Kind,
        Self::Route,
    ];

    pub fn spec(self) -> Spec<Self> {
        match self {
            Self::Status => spec(
                self,
                "状态",
                false,
                em(FONT_META, 2.0),
                em(FONT_META, 2.0),
                0,
            ),
            Self::Code => spec(
                self,
                "车次",
                false,
                em(FONT_BODY, 5.87),
                em(FONT_BODY, 4.8),
                0,
            ),
            Self::Station => spec(
                self,
                "车站",
                false,
                em(FONT_BODY, 5.2),
                em(FONT_BODY, 4.27),
                1,
            ),
            Self::Arrive => spec(
                self,
                "到达",
                false,
                em(FONT_MONO, 4.86),
                em(FONT_MONO, 4.58),
                0,
            ),
            Self::Depart => spec(
                self,
                "发车",
                false,
                em(FONT_MONO, 4.86),
                em(FONT_MONO, 4.58),
                0,
            ),
            // 「12 分」= 2 数字 + 空格 + 1 汉字 = 2.4 em（35.8 点）。
            Self::Dwell => spec(
                self,
                "停留",
                true,
                em(FONT_BODY, 3.74),
                em(FONT_BODY, 3.2),
                0,
            ),
            // 「第 12 天」= 3 汉字 + 2 数字 + 空格 = 4.13 em（62 点）。
            Self::Day => spec(
                self,
                "第几天",
                true,
                em(FONT_BODY, 3.6),
                em(FONT_BODY, 2.94),
                0,
            ),
            // 「1142 km」≈ 54 点。
            Self::Km => spec(
                self,
                "本站里程",
                true,
                em(FONT_BODY, 4.94),
                em(FONT_BODY, 4.41),
                0,
            ),
            Self::Kind => spec(
                self,
                "类型",
                false,
                em(FONT_BODY, 5.6),
                em(FONT_BODY, 4.8),
                0,
            ),
            Self::Route => spec(
                self,
                "始发 → 终到",
                false,
                em(FONT_BODY, 6.8),
                em(FONT_BODY, 6.14),
                1,
            ),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Code => "code",
            Self::Station => "station",
            Self::Arrive => "arrive",
            Self::Depart => "depart",
            Self::Dwell => "dwell",
            Self::Day => "day",
            Self::Km => "km",
            Self::Kind => "kind",
            Self::Route => "route",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.key() == key)
    }

    /// 状态列只有状态点，拖宽只会留白；其余列都可以拖动分隔线调整。
    pub fn resizable(self) -> bool {
        !matches!(self, Self::Status)
    }

    /// 自动列：`show_station` = 一屏里可能有多个车站（同城多选），这时才要「车站」列。
    /// 「状态」默认不显示（不开行的行整行灰字）。
    pub fn auto(width: f32, show_station: bool) -> Vec<Self> {
        let mut columns = vec![Self::Code];
        if show_station {
            columns.push(Self::Station);
        }
        columns.extend([Self::Arrive, Self::Depart]);
        if width >= 880.0 {
            columns.extend([Self::Dwell, Self::Day]);
        }
        if width >= 560.0 {
            columns.push(Self::Km);
        }
        if width >= 880.0 {
            columns.push(Self::Kind);
        }
        // 区段是「始发 → 终到」，窄屏上挤不下；有没有车站列影响阈值。
        if width >= if show_station { 620.0 } else { 430.0 } {
            columns.push(Self::Route);
        }
        columns
    }
}

impl StopColumn {
    pub const ALL: &'static [Self] = &[
        Self::Station,
        Self::Arrive,
        Self::Depart,
        Self::Dwell,
        Self::Km,
        Self::Day,
        Self::Speed,
        Self::IntervalSpeed,
    ];

    pub fn spec(self) -> Spec<Self> {
        match self {
            Self::Station => spec(
                self,
                "车站",
                false,
                em(FONT_BODY, 5.34),
                em(FONT_BODY, 4.54),
                1,
            ),
            Self::Arrive => spec(
                self,
                "到达",
                false,
                em(FONT_MONO, 4.15),
                em(FONT_MONO, 3.72),
                0,
            ),
            Self::Depart => spec(
                self,
                "发车",
                false,
                em(FONT_MONO, 4.15),
                em(FONT_MONO, 3.72),
                0,
            ),
            // 「12 分」= 2.4 em（35.8 点）。
            Self::Dwell => spec(
                self,
                "停留",
                true,
                em(FONT_BODY, 3.34),
                em(FONT_BODY, 2.94),
                0,
            ),
            // 「1142 km」= 4.0 em（54 点）。
            Self::Km => spec(
                self,
                "里程",
                true,
                em(FONT_BODY, 4.0),
                em(FONT_BODY, 3.47),
                0,
            ),
            // 「第 12 天」= 4.13 em（62 点）；右对齐、不省略。
            Self::Day => spec(self, "天", true, em(FONT_BODY, 3.6), em(FONT_BODY, 2.94), 0),
            // 「298 km/h」= 4.41 em（58.9 点），加内边距 66.9；表头四个汉字
            // 在 FONT_META 下约 52 点，也不超过这个宽度。
            Self::Speed => spec(
                self,
                "累计均速",
                true,
                em(FONT_BODY, 4.41),
                em(FONT_BODY, 3.74),
                0,
            ),
            Self::IntervalSpeed => spec(
                self,
                "区间均速",
                true,
                em(FONT_BODY, 4.41),
                em(FONT_BODY, 3.74),
                0,
            ),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Station => "station",
            Self::Arrive => "arrive",
            Self::Depart => "depart",
            Self::Dwell => "dwell",
            Self::Km => "km",
            Self::Day => "day",
            Self::Speed => "speed",
            Self::IntervalSpeed => "interval_speed",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.key() == key)
    }

    /// 停站表没有状态列：所有列都可以拖动分隔线调整。
    pub fn resizable(self) -> bool {
        matches!(
            self,
            Self::Station
                | Self::Arrive
                | Self::Depart
                | Self::Dwell
                | Self::Km
                | Self::Day
                | Self::Speed
                | Self::IntervalSpeed
        )
    }

    pub fn auto(width: f32) -> Vec<Self> {
        let mut columns = vec![Self::Station, Self::Arrive, Self::Depart];
        if width >= 380.0 {
            columns.push(Self::Km);
        }
        columns.push(Self::Day);
        columns
    }
}

impl ColumnGroup for TrainColumn {
    fn group(self) -> Option<&'static str> {
        None
    }
}

impl ColumnGroup for StationColumn {
    fn group(self) -> Option<&'static str> {
        None
    }
}

impl ColumnGroup for StopColumn {
    fn group(self) -> Option<&'static str> {
        None
    }
}

/// 把配置里的字符串列表解析成列：认不出的键直接丢掉（手改配置写错一个词，
/// 不该让整份配置回退默认），按配置里的顺序保留、重复的只留第一次出现的。
///
/// 顺序就是显示顺序：设置页里拖动调整列序后写回配置，下次启动照这个顺序排。
/// `ALL` 只用来给「自动」和候选列表兜底，不再强制排序。
pub fn parse<C: Copy + PartialEq>(keys: &[String], from_key: fn(&str) -> Option<C>) -> Vec<C> {
    let mut picked: Vec<C> = Vec::new();
    for key in keys {
        if let Some(column) = from_key(key)
            && !picked.contains(&column)
        {
            picked.push(column);
        }
    }
    picked
}

/// 把列写回配置用的字符串列表。
pub fn keys<C>(columns: &[C], key: fn(C) -> &'static str) -> Vec<String>
where
    C: Copy,
{
    columns
        .iter()
        .copied()
        .map(key)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // 量列宽要字体：`lib.rs` 把 `eframe::egui` 再导出了一份，测试里照它取。
    use crate::egui;

    #[test]
    fn keys_round_trip() {
        for column in OdColumn::ALL {
            assert_eq!(OdColumn::from_key(column.key()), Some(*column));
        }
        for column in TrainColumn::ALL {
            assert_eq!(TrainColumn::from_key(column.key()), Some(*column));
        }
        for column in StationColumn::ALL {
            assert_eq!(StationColumn::from_key(column.key()), Some(*column));
        }
        for column in StopColumn::ALL {
            assert_eq!(StopColumn::from_key(column.key()), Some(*column));
        }
    }

    #[test]
    fn parse_drops_unknown_and_keeps_config_order() {
        let keys = vec!["arrive".to_owned(), "nope".to_owned(), "status".to_owned()];
        let parsed = parse(&keys, OdColumn::from_key);
        assert_eq!(parsed, vec![OdColumn::Arrive, OdColumn::Status]);

        // 重复的只留第一次出现的位置。
        let keys = vec!["status".to_owned(), "code".to_owned(), "status".to_owned()];
        assert_eq!(
            parse(&keys, OdColumn::from_key),
            vec![OdColumn::Status, OdColumn::Code]
        );
    }

    #[test]
    fn auto_sets_grow_with_width() {
        assert_eq!(OdColumn::auto(340.0).len(), 5);
        assert!(OdColumn::auto(900.0).len() > 5);
        // 分档票价列默认不展开，列设置里统一收进「票价明细」。
        for width in [900.0, 1100.0, 1600.0] {
            assert!(
                OdColumn::auto(width)
                    .iter()
                    .all(|column| !OdColumn::FARE_DETAIL.contains(column))
            );
        }
        assert_eq!(OdColumn::FareHard.group(), Some("票价明细"));
        assert_eq!(OdColumn::TicketHard.group(), Some("余票明细"));
        assert_eq!(OdColumn::Km.group(), None);
        assert!(OdColumn::FareHardSleeper.is_fare());
        assert!(!OdColumn::Km.is_fare());
        assert!(OdColumn::Tickets.is_ticket());
        assert!(!OdColumn::Fare.is_ticket());
        for width in [900.0, 1100.0, 1600.0] {
            assert!(
                OdColumn::auto(width)
                    .iter()
                    .all(|column| !OdColumn::TICKET_DETAIL.contains(column))
            );
        }
        assert!(OdColumn::auto(900.0).contains(&OdColumn::Tickets));
        assert!(TrainColumn::auto(720.0).contains(&TrainColumn::Date));
        assert!(!StopColumn::auto(320.0).contains(&StopColumn::Km));
        assert!(StopColumn::auto(420.0).contains(&StopColumn::Km));
    }

    #[test]
    fn status_column_is_opt_in() {
        // 三张结果表的「状态」默认不显示，但仍可以在设置里勾回来。
        assert!(!OdColumn::auto(1600.0).contains(&OdColumn::Status));
        assert!(!TrainColumn::auto(1600.0).contains(&TrainColumn::Status));
        assert!(!StationColumn::auto(1600.0, true).contains(&StationColumn::Status));
        assert!(OdColumn::ALL.contains(&OdColumn::Status));
        assert!(TrainColumn::ALL.contains(&TrainColumn::Status));
        assert!(StationColumn::ALL.contains(&StationColumn::Status));
    }

    // ---------------------------------------------------------------- 列宽够不够

    /// 量宽度用的上下文：只有 egui 自带的 `Hack` / `Ubuntu-Light`，不装中文字体。
    fn measure_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        ctx.set_fonts(egui::FontDefinitions::default());
        ctx
    }

    /// 串里走 CJK 字体、按 1 em 算的字符：汉字、全角标点、`￥`（U+FFE5），
    /// 以及 `→`：`Ubuntu-Light` 里没有箭头，实际渲染落 CJK 字体，也是全角。
    fn is_full_width(c: char) -> bool {
        matches!(
            c as u32,
            0x2190..=0x21FF | 0x2E80..=0x9FFF | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFFEF
        )
    }

    /// 一段 ASCII 文字在给定字体下的实测宽度（逻辑点）。
    fn glyphs(ctx: &egui::Context, text: &str, font: &egui::FontId) -> f32 {
        ctx.fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(text.to_owned(), font.clone(), egui::Color32::PLACEHOLDER)
                .size()
                .x
        })
    }

    /// 一格文本的实测宽度；汉字量不到（测试机上不一定有 CJK 字体），按 1 em 加。
    /// CJK 字体全是全角，这条折算跨平台成立。
    fn text_width(ctx: &egui::Context, text: &str, size: f32, family: egui::FontFamily) -> f32 {
        let font = egui::FontId::new(size, family);
        let mut width = 0.0;
        let mut run = String::new();
        for c in text.chars() {
            if is_full_width(c) {
                width += glyphs(ctx, &run, &font) + size;
                run.clear();
            } else {
                run.push(c);
            }
        }
        width + glyphs(ctx, &run, &font)
    }

    /// 模块文档里那张度量表：字号一变、字体一换，表里的系数就过期了，这里先叫。
    #[test]
    fn advance_ratios_match_docs() {
        let ctx = measure_ctx();
        let mono = egui::FontId::monospace(FONT_MONO);
        let body = egui::FontId::proportional(FONT_BODY);
        let ratio = |text: &str, font: &egui::FontId| glyphs(&ctx, text, font) / font.size;
        // Hack：每个字 0.602 em（等宽）。
        assert!((ratio("0", &mono) - 0.602).abs() < 0.002);
        assert!((ratio(":", &mono) - 0.602).abs() < 0.002);
        // Ubuntu-Light：数字 0.564 em（十个同宽）、`:` `.` 0.246、`/` 0.359、`-` 0.282。
        for digit in "0123456789".chars() {
            assert!((ratio(&digit.to_string(), &body) - 0.564).abs() < 0.002);
        }
        assert!((ratio(":", &body) - 0.246).abs() < 0.002);
        assert!((ratio("/", &body) - 0.359).abs() < 0.002);
        assert!((ratio("-", &body) - 0.282).abs() < 0.002);
    }

    /// 自然宽度要装下「最长的一格」：数字、时刻、票价这些不许靠省略号。
    ///
    /// 站名 / 区段 / 类型是刻意用省略号 + 悬停的，取一个「正常长度」的样本即可。
    #[test]
    fn widths_fit_typical_content() {
        let ctx = measure_ctx();
        let mono = egui::FontFamily::Monospace;
        let body = egui::FontFamily::Proportional;
        let (f_mono, f_body, f_meta) = (FONT_MONO, FONT_BODY, FONT_META);
        // 时刻与「+N」之间是固定 2 点（`app::time_cell` 里的 `item_spacing`）。
        let gap = 2.0;
        let time = |text: &str| text_width(&ctx, text, f_mono, mono.clone());
        let meta = |text: &str| text_width(&ctx, text, f_meta, body.clone());
        let bodyw = |text: &str| text_width(&ctx, text, f_body, body.clone());

        let mut cases: Vec<(&str, &str, f32, f32)> = Vec::new();
        macro_rules! case {
            ($table:expr, $column:expr, $need:expr) => {{
                let spec = $column.spec();
                cases.push(($table, spec.head, spec.width, $need));
            }};
        }

        // 站站结果表
        case!("站站", OdColumn::Status, meta("状态"));
        case!("站站", OdColumn::Code, bodyw("Z322/Z323"));
        case!("站站", OdColumn::From, bodyw("乌鲁木齐南"));
        case!("站站", OdColumn::Depart, time("06:18") + gap + meta("+1"));
        case!("站站", OdColumn::To, bodyw("乌鲁木齐南"));
        case!("站站", OdColumn::Arrive, time("23:58") + gap + meta("+2"));
        case!("站站", OdColumn::Duration, bodyw("1天10小时05分"));
        case!("站站", OdColumn::Fare, time("二等 ￥476.5"));
        case!("站站", OdColumn::FareHard, time("￥1234.5"));
        case!("站站", OdColumn::FareSoft, time("￥1234.5"));
        case!("站站", OdColumn::FareHardSleeper, time("304.5/315.5/325.5"));
        case!("站站", OdColumn::FareSoftSleeper, time("476.5/497.5"));
        case!("站站", OdColumn::Tickets, bodyw("高软 12"));
        case!("站站", OdColumn::TicketHard, bodyw("123"));
        case!("站站", OdColumn::TicketSoft, bodyw("123"));
        case!("站站", OdColumn::TicketHardSleeper, bodyw("123"));
        case!("站站", OdColumn::TicketSoftSleeper, bodyw("123"));
        case!("站站", OdColumn::Km, bodyw("1142 km"));
        case!("站站", OdColumn::Kind, bodyw("动车组"));
        case!("站站", OdColumn::Segment, bodyw("北京南 → 上海虹桥"));
        case!("站站", OdColumn::Date, meta("2025-01-01 ~ 2025-03-31"));

        // 车次结果表
        case!("车次", TrainColumn::Status, meta("状态"));
        case!("车次", TrainColumn::Code, bodyw("Z322/Z323"));
        case!("车次", TrainColumn::Kind, bodyw("动车组"));
        case!("车次", TrainColumn::Route, bodyw("北京南 → 上海虹桥"));
        case!("车次", TrainColumn::Km, bodyw("1142 km"));
        case!("车次", TrainColumn::Days, bodyw("123 天"));
        case!("车次", TrainColumn::Date, meta("2025-01-01 ~ 2025-03-31"));

        // 车站结果表
        case!("车站", StationColumn::Status, meta("状态"));
        case!("车站", StationColumn::Code, bodyw("Z322/Z323"));
        case!("车站", StationColumn::Station, bodyw("乌鲁木齐南"));
        case!(
            "车站",
            StationColumn::Arrive,
            time("23:58") + gap + meta("+2")
        );
        case!("车站", StationColumn::Depart, time("06:18"));
        case!("车站", StationColumn::Dwell, bodyw("12 分"));
        case!("车站", StationColumn::Day, bodyw("第 12 天"));
        case!("车站", StationColumn::Km, bodyw("1142 km"));
        case!("车站", StationColumn::Kind, bodyw("动车组"));
        case!("车站", StationColumn::Route, bodyw("北京南 → 上海"));

        // 停站表
        case!("停站", StopColumn::Station, bodyw("乌鲁木齐南"));
        // 停站表的时间格不带「+N」后缀：跨天由「天」列表达（`app/stops.rs` 里只画时刻）。
        case!("停站", StopColumn::Arrive, time("23:58"));
        case!("停站", StopColumn::Depart, time("23:58"));
        case!("停站", StopColumn::Dwell, bodyw("12 分"));
        case!("停站", StopColumn::Km, bodyw("1142 km"));
        case!("停站", StopColumn::Day, bodyw("第 12 天"));
        case!(
            "停站",
            StopColumn::Speed,
            bodyw("298 km/h").max(meta("累计均速"))
        );
        case!(
            "停站",
            StopColumn::IntervalSpeed,
            bodyw("298 km/h").max(meta("区间均速"))
        );

        for (table, head, width, need) in cases {
            let total = need + 2.0 * CELL_PAD_X;
            assert!(
                width + 0.5 >= total,
                "{table}「{head}」列宽 {width:.1} 点，内容要 {total:.1} 点（em 系数该调了）"
            );
        }

        // 盘上旧价会带 `(旧)`：四位数价格 + 标记也要装得下，别在常见长价上省略号。
        let stale = time("一等 ￥1005(旧)");
        let fare = OdColumn::Fare.spec().width;
        let total = stale + 2.0 * CELL_PAD_X;
        assert!(
            fare + 0.5 >= total,
            "票价列宽 {fare:.1} 点，四位数旧价要 {total:.1} 点"
        );
    }
}
