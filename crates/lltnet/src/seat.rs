//! 席别：12306 的席别代码、价格字段名，以及映射到站站表四列的口径。

/// 12306 的席别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SeatClass {
    /// 硬座（`yz`，代码 `1` / `A1`）。
    Yz,
    /// 软座（`rz`，代码 `2` / `A2`）。
    Rz,
    /// 硬卧（`yw`，代码 `3` / `A3`）。
    Yw,
    /// 软卧（`rw`，代码 `4` / `A4`）。
    Rw,
    /// 高级软卧（`gr`，代码 `6` / `A6`）。
    Gr,
    /// 一等座（`zy`，代码 `M`）。
    Zy,
    /// 二等座（`ze`，代码 `O` / `ZE`）。
    Ze,
    /// 特等座（`tz`，代码 `P` / `TZ`）。
    Tz,
    /// 优选一等座（`gg`，代码 `D`）。
    Gg,
    /// 优一等（`yb`；公开接口只给价格字段，席别代码未知）。
    Yb,
    /// 商务座（`swz`，代码 `9` / `A9`）。
    Swz,
    /// 动卧（`srrb`，代码 `F` / `SRRB`）。
    Srrb,
    /// 无座（`wz`）。
    Wz,
}

/// 站站结果表里的四个票价列。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FareSlot {
    /// 硬座 / 二等座。
    Hard,
    /// 软座 / 一等座。
    Soft,
    /// 硬卧（上中下）。
    HardSleeper,
    /// 软卧（上下）。
    SoftSleeper,
}

impl FareSlot {
    /// 该列依次尝试的席别；第一个有价的就是这一列的在线价。
    pub fn seats(self) -> &'static [SeatClass] {
        match self {
            Self::Hard => &[SeatClass::Yz, SeatClass::Ze],
            Self::Soft => &[SeatClass::Rz, SeatClass::Zy],
            Self::HardSleeper => &[SeatClass::Yw],
            Self::SoftSleeper => &[SeatClass::Rw, SeatClass::Gr, SeatClass::Srrb],
        }
    }
}

impl SeatClass {
    /// 全部席别，顺序与展示时的习惯一致。
    pub const ALL: &'static [Self] = &[
        Self::Yz,
        Self::Rz,
        Self::Yw,
        Self::Rw,
        Self::Gr,
        Self::Ze,
        Self::Zy,
        Self::Tz,
        Self::Gg,
        Self::Yb,
        Self::Swz,
        Self::Srrb,
        Self::Wz,
    ];

    /// 12306 的席别代码（与 `SeatPrice` / `TicketPriceQueryDTO` 一致）。
    pub fn code(self) -> &'static str {
        match self {
            Self::Yz => "1",
            Self::Rz => "2",
            Self::Yw => "3",
            Self::Rw => "4",
            Self::Gr => "6",
            Self::Zy => "M",
            Self::Ze => "O",
            Self::Tz => "P",
            Self::Gg => "D",
            Self::Yb => "",
            Self::Swz => "9",
            Self::Srrb => "F",
            Self::Wz => "WZ",
        }
    }

    /// 中文席别名。
    pub fn label(self) -> &'static str {
        match self {
            Self::Yz => "硬座",
            Self::Rz => "软座",
            Self::Yw => "硬卧",
            Self::Rw => "软卧",
            Self::Gr => "高级软卧",
            Self::Zy => "一等座",
            Self::Ze => "二等座",
            Self::Tz => "特等座",
            Self::Gg => "优选一等座",
            Self::Yb => "优一等",
            Self::Swz => "商务座",
            Self::Srrb => "动卧",
            Self::Wz => "无座",
        }
    }

    /// 余票摘要用的短席别名（「二等」「高软」等），比 [`Self::label`] 少一个「座 / 卧」。
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Yz => "硬座",
            Self::Rz => "软座",
            Self::Yw => "硬卧",
            Self::Rw => "软卧",
            Self::Gr => "高软",
            Self::Zy => "一等",
            Self::Ze => "二等",
            Self::Tz => "特等",
            Self::Gg => "优一",
            Self::Yb => "优一",
            Self::Swz => "商务",
            Self::Srrb => "动卧",
            Self::Wz => "无座",
        }
    }

    /// 公开票价接口里的价格字段名；无座没有价格。
    pub fn price_key(self) -> Option<&'static str> {
        Some(match self {
            Self::Yz => "yz_price",
            Self::Rz => "rz_price",
            Self::Yw => "yw_price",
            Self::Rw => "rw_price",
            Self::Gr => "gr_price",
            Self::Zy => "zy_price",
            Self::Ze => "ze_price",
            Self::Tz => "tz_price",
            Self::Gg => "gg_price",
            Self::Yb => "yb_price",
            Self::Swz => "swz_price",
            Self::Srrb => "srrb_price",
            Self::Wz => return None,
        })
    }

    /// 公开票价接口里的余票字段名。
    pub fn count_key(self) -> &'static str {
        match self {
            Self::Yz => "yz_num",
            Self::Rz => "rz_num",
            Self::Yw => "yw_num",
            Self::Rw => "rw_num",
            Self::Gr => "gr_num",
            Self::Zy => "zy_num",
            Self::Ze => "ze_num",
            Self::Tz => "tz_num",
            Self::Gg => "gg_num",
            Self::Yb => "yb_num",
            Self::Swz => "swz_num",
            Self::Srrb => "srrb_num",
            Self::Wz => "wz_num",
        }
    }

    /// 映射到站站表的四列。商务座 / 特等座这类没有对应列，返回 `None`。
    pub fn slot(self) -> Option<FareSlot> {
        Some(match self {
            Self::Yz | Self::Ze => FareSlot::Hard,
            Self::Rz | Self::Zy => FareSlot::Soft,
            Self::Yw => FareSlot::HardSleeper,
            Self::Rw | Self::Gr | Self::Srrb => FareSlot::SoftSleeper,
            Self::Tz | Self::Gg | Self::Yb | Self::Swz | Self::Wz => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_keys_are_consistent() {
        assert_eq!(SeatClass::Ze.code(), "O");
        assert_eq!(SeatClass::Ze.label(), "二等座");
        assert_eq!(SeatClass::Ze.short_label(), "二等");
        assert_eq!(SeatClass::Gr.short_label(), "高软");
        assert_eq!(SeatClass::Yz.price_key(), Some("yz_price"));
        assert_eq!(SeatClass::Wz.price_key(), None);
        assert_eq!(SeatClass::Wz.count_key(), "wz_num");
        assert_eq!(SeatClass::Yw.slot(), Some(FareSlot::HardSleeper));
        assert_eq!(SeatClass::Swz.slot(), None);
    }
}
