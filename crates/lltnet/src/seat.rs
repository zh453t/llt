//! 席别：12306 的席别代码、价格字段名，以及映射到站站表四列的口径。

use llt_i18n::{Key, Locale, text};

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
    ///
    /// 动车席别排在前面：2026-12-28 起 K/T 也是动车组，12306 只给 `M`/`O`/`P`/`D`/`9`
    /// 这类席别码，不再给 `1`/`2`；普速（Z/N/V）反过来只有 `1`/`3`/`4`，两种顺序都能命中。
    pub fn seats(self) -> &'static [SeatClass] {
        match self {
            Self::Hard => &[SeatClass::Ze, SeatClass::Yz],
            Self::Soft => &[SeatClass::Zy, SeatClass::Rz],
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

    /// 12306 的席别代码（`yp_info_new` 的分段与细分票价接口的裸键都用它）。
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

    /// 按语言给出席别全称。
    pub fn label(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::Yz => Key::LibSeatYz,
            Self::Rz => Key::LibSeatRz,
            Self::Yw => Key::LibSeatYw,
            Self::Rw => Key::LibSeatRw,
            Self::Gr => Key::LibSeatGr,
            Self::Zy => Key::LibSeatZy,
            Self::Ze => Key::LibSeatZe,
            Self::Tz => Key::LibSeatTz,
            Self::Gg => Key::LibSeatGg,
            Self::Yb => Key::LibSeatYb,
            Self::Swz => Key::LibSeatSwz,
            Self::Srrb => Key::LibSeatSrrb,
            Self::Wz => Key::LibSeatWz,
        };
        text(key, locale)
    }

    /// 余票摘要用的短席别名（「二等」「高软」等），比 [`Self::label`] 少一个「座 / 卧」。
    pub fn short_label(self, locale: Locale) -> &'static str {
        let key = match self {
            Self::Yz => Key::LibSeatShortYz,
            Self::Rz => Key::LibSeatShortRz,
            Self::Yw => Key::LibSeatShortYw,
            Self::Rw => Key::LibSeatShortRw,
            Self::Gr => Key::LibSeatShortGr,
            Self::Zy => Key::LibSeatShortZy,
            Self::Ze => Key::LibSeatShortZe,
            Self::Tz => Key::LibSeatShortTz,
            Self::Gg => Key::LibSeatShortGg,
            Self::Yb => Key::LibSeatShortYb,
            Self::Swz => Key::LibSeatShortSwz,
            Self::Srrb => Key::LibSeatShortSrrb,
            Self::Wz => Key::LibSeatShortWz,
        };
        text(key, locale)
    }

    /// 12306 的席别代码 → 席别；未收录的码（其他 / 包厢等）返回 `None`。
    ///
    /// 细分票价接口会把同一个席别写成两个键：裸码（`9`）和带 `A` 前缀的整元键（`A9`）。
    /// 后者的前缀由调用方先去掉再查这里（见 [`crate::price::parse_train_prices`]）。
    pub fn from_code(code: &str) -> Option<Self> {
        Some(match code {
            "1" => Self::Yz,
            "2" => Self::Rz,
            "3" | "J" => Self::Yw,
            "4" | "I" => Self::Rw,
            "6" | "A" => Self::Gr,
            "9" => Self::Swz,
            "P" => Self::Tz,
            "M" => Self::Zy,
            "O" | "S" => Self::Ze,
            "D" => Self::Gg,
            "F" => Self::Srrb,
            "W" | "WZ" => Self::Wz,
            _ => return None,
        })
    }

    /// 余票接口里的余票字段名。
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
        assert_eq!(SeatClass::Ze.label(Locale::ZhCn), "二等座");
        assert_eq!(SeatClass::Ze.label(Locale::En), "Second-class seat");
        assert_eq!(SeatClass::Ze.short_label(Locale::ZhCn), "二等");
        assert_eq!(SeatClass::Gr.short_label(Locale::ZhCn), "高软");
        assert_eq!(SeatClass::Gr.short_label(Locale::En), "Deluxe sleeper");
        assert_eq!(SeatClass::Wz.count_key(), "wz_num");
        assert_eq!(SeatClass::Yw.slot(), Some(FareSlot::HardSleeper));
        assert_eq!(SeatClass::Swz.slot(), None);
    }

    /// `yp_info_new`、细分票价接口、候补单都靠这把「代码 ↔ 席别」的映射，必须双向一致。
    #[test]
    fn seat_codes_round_trip() {
        for seat in SeatClass::ALL {
            let code = seat.code();
            if code.is_empty() {
                // 包座（优一等）没有可以往返的代码。
                assert_eq!(SeatClass::from_code(code), None);
                continue;
            }
            assert_eq!(
                SeatClass::from_code(code),
                Some(*seat),
                "{} 的代码 {code} 应能反查回来",
                seat.label(Locale::ZhCn)
            );
        }
        // 细分票价接口的 `A` 前缀键要先剥前缀，这里不该认得。
        assert_eq!(SeatClass::from_code("A9"), None);
        assert_eq!(SeatClass::from_code("X"), None);
    }

    /// 代码与席别要能互相推出来：解析侧（`from_code`）和拼接口参数侧（`code`）
    /// 一旦不一致，价格 / 余票会静默落到错误的席别上。
    #[test]
    fn code_round_trips() {
        for seat in SeatClass::ALL {
            let code = seat.code();
            if code.is_empty() {
                continue;
            }
            assert_eq!(SeatClass::from_code(code), Some(*seat), "{code}");
        }
        // 别名与未收录的码。
        assert_eq!(SeatClass::from_code("J"), Some(SeatClass::Yw));
        assert_eq!(SeatClass::from_code("WZ"), Some(SeatClass::Wz));
        assert_eq!(SeatClass::from_code("A"), Some(SeatClass::Gr));
        assert_eq!(SeatClass::from_code("A9"), None);
        assert_eq!(SeatClass::from_code("H"), None);
        assert_eq!(SeatClass::from_code(""), None);
    }
}
