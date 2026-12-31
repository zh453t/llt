//! 票价与余票：本地 / 在线票价单元格、座位掩码、余票摘要与详情明细。

use super::*;

/// 结果行的席别掩码，和票价列 / 余票列共用同一套口径。
pub(super) fn od_seat_mask(hit: &OdResult) -> SeatMask {
    SeatMask::for_train(od_display_code(hit), hit.seat_mask)
}

/// 在线结果里的最低价（有票席别里最便宜的；与票价 / 余票列同一套口径）。
pub(super) fn online_lowest_fare(
    online: &OnlineQueries,
    date: Date,
    hit: &OdResult,
) -> Option<i64> {
    let row = online.row(date, hit)?;
    online_offer(row, od_seat_mask(hit)).and_then(|offer| offer.price)
}

/// 站站结果里一段行程的最低价（懒加载 + 缓存，算不出时缓存 `None`）。
pub(super) fn od_fare(db: &Db, cache: &mut FareCache, hit: &OdResult) -> Option<Fare> {
    let key = (
        hit.train_index,
        hit.from_station_index,
        hit.to_station_index,
    );
    cache
        .entry(key)
        .or_insert_with(|| {
            db.fare(FareQuery {
                train_index: hit.train_index,
                from_station: hit.from_station_index,
                to_station: hit.to_station_index,
            })
            .ok()
            .flatten()
        })
        .clone()
}

/// 本地「最低价」：硬座 / 软座里便宜的，且这一趟真有那个席别。
///
/// 离线时的结果表「票价」列（`FareView::lowest`）就是这个口径，值后面要标 `(估)`：
/// 本地票价表是按里程分档的普速表，不等于 12306 真实价（尤其动车组）。路线卡片逐帧画、
/// 那一层不能查库，所以在查询时先算成数字缓存起来——两处必须用同一个函数，
/// 否则同一趟车会在表格和卡片上显示两个价。
pub(super) fn lowest_local_fare(fare: Option<&Fare>, code: &str, seat_mask: i64) -> Option<i64> {
    FareView::from_parts(fare, None, None, SeatMask::for_train(code, seat_mask))
        .and_then(|view| view.lowest())
}

/// 一段的在线余票摘要：路线卡片用，与结果表「余票」列同一套口径。
pub(crate) fn leg_ticket_summary(
    row: Option<&OnlineRow>,
    code: &str,
    seat_mask: i64,
) -> TicketSummary {
    let mask = SeatMask::for_train(code, seat_mask);
    ticket_summary(row, mask)
}

/// 卡片徽标上的短文案：`二等 12` / `无票`；没数据时 `None`（卡片按状态写
/// 「查余票 / 查询中 / 12306 未返回」）。
pub(crate) fn ticket_badge(summary: &TicketSummary, locale: Locale) -> Option<String> {
    match summary {
        TicketSummary::Available(seat, av) => Some(format!(
            "{} {}",
            // P1-LIB: SeatClass::short_label 迁移后改用 LibSeatShort* Key
            seat.short_label(locale),
            ticket_text(*av, locale)
        )),
        TicketSummary::SoldOut => Some(ui_text(TrKey::FareSoldOutBadge, locale).to_owned()),
        TicketSummary::Unknown => None,
    }
}

/// 一段的在线最低价（角）：卡片明细用，与结果表票价列同一套口径。
pub(crate) fn online_lowest_price(row: &OnlineRow, code: &str, seat_mask: i64) -> Option<i64> {
    online_offer(row, SeatMask::for_train(code, seat_mask)).and_then(|offer| offer.price)
}

/// 一趟车的席别掩码（`xw.dat` 的 `seatMask`，即 App 里的 `i14`）。
#[derive(Clone, Copy)]
pub(super) struct SeatMask {
    pub(super) bits: u16,
    pub(super) high_speed: bool,
}

impl SeatMask {
    pub(super) fn for_train(code: &str, mask: i64) -> Self {
        Self {
            bits: mask as u16,
            // 2026-12-28 车次改革：高速 / 动车组为 X/G/T/K/D/C/S，普速只剩 Z/N/V。
            // K/T 旧时是普速，现在按动车组的席别位（32/16/64/8）过滤，否则票价列全丢。
            high_speed: matches!(
                code.chars().next(),
                Some('X' | 'G' | 'T' | 'K' | 'D' | 'C' | 'S')
            ),
        }
    }

    pub(super) fn shows(self, slot: FareSlot) -> bool {
        let bit = match (self.high_speed, slot) {
            (true, FareSlot::Hard) => 32,
            (true, FareSlot::Soft) => 16,
            // D 字头 CR200J 的硬卧沿用普速位 4（实测 D14 的掩码 44 = 32 + 8 + 4），
            // 不能只认动车组的 64；64 保留给旧口径。
            (true, FareSlot::HardSleeper) => 4 | 64,
            (true, FareSlot::SoftSleeper) => 8,
            (false, FareSlot::Hard) => 1,
            (false, FareSlot::Soft) => 2,
            (false, FareSlot::HardSleeper) => 4,
            (false, FareSlot::SoftSleeper) => 8,
        };
        self.bits & bit != 0
    }
}

/// 票价列的数据来源：在线优先，单行内不混用两种来源。
#[derive(Clone, Copy)]
pub(super) enum FareView<'a> {
    Local(&'a Fare, SeatMask),
    /// `Option<i64>` 是「盘上旧价」的查到时间：数是真的，但不是这一轮查的。
    Online(&'a OnlineFare, SeatMask, Option<i64>),
}

impl<'a> FareView<'a> {
    pub(super) fn from_parts(
        fare: Option<&'a Fare>,
        online: Option<&'a OnlineFare>,
        stale_at: Option<i64>,
        mask: SeatMask,
    ) -> Option<Self> {
        online
            .filter(|online| online.has_price())
            .map(|online| Self::Online(online, mask, stale_at))
            .or_else(|| fare.map(|fare| Self::Local(fare, mask)))
    }

    pub(super) fn lowest(self) -> Option<i64> {
        self.hard().into_iter().chain(self.soft()).min()
    }

    pub(super) fn hard(self) -> Option<i64> {
        let (value, mask) = match self {
            Self::Local(fare, mask) => (fare.hard, mask),
            Self::Online(online, mask, _) => (online.hard_price(), mask),
        };
        value.filter(|_| mask.shows(FareSlot::Hard))
    }

    pub(super) fn soft(self) -> Option<i64> {
        let (value, mask) = match self {
            Self::Local(fare, mask) => (fare.soft, mask),
            Self::Online(online, mask, _) => (online.soft_price(), mask),
        };
        value.filter(|_| mask.shows(FareSlot::Soft))
    }

    pub(super) fn hard_sleeper_text(self) -> Option<String> {
        let (values, mask) = match self {
            Self::Local(fare, mask) => (local_sleeper_values(&fare.hard_sleepers), mask),
            Self::Online(online, mask, _) => (online.hard_sleeper_price().map(yuan), mask),
        };
        values.filter(|_| mask.shows(FareSlot::HardSleeper))
    }

    pub(super) fn soft_sleeper_text(self) -> Option<String> {
        let (values, mask) = match self {
            Self::Local(fare, mask) => (local_sleeper_values(&fare.soft_sleepers), mask),
            Self::Online(online, mask, _) => (online.soft_sleeper_price().map(yuan), mask),
        };
        values.filter(|_| mask.shows(FareSlot::SoftSleeper))
    }

    pub(super) fn tip(self, locale: Locale) -> String {
        match self {
            Self::Local(fare, mask) => local_fare_tip(fare, mask, locale),
            // 旧价：价本身没问题，只是不是这一轮查的，得说清楚。
            Self::Online(online, mask, stale) => {
                let mut tip = online_fare_tip(online, mask, locale);
                if let Some(at) = stale {
                    tip.push('\n');
                    tip.push_str(
                        &ui_text(TrKey::FareStalePriceTip, locale)
                            .replace("{time}", &crate::fares::stale_label(at)),
                    );
                }
                tip
            }
        }
    }
}

/// 结果一行在线数据的「主推席别」：票价列与余票列共用同一份口径。
///
/// 有票的席别里取最便宜的（二等有票就推二等，二等无票才推到一等）；都没票时
/// 退回最便宜的那一档并显示「无票」——两列永远指同一个席别，不会出现
/// 「￥598 / 一等 12」这种对不上的组合。盘上旧缓存只有价、没有余票，
/// `availability` 自然是 `Unknown`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OnlineOffer {
    pub(super) seat: SeatClass,
    pub(super) price: Option<i64>,
    pub(super) availability: TicketAvailability,
}

pub(super) fn online_offer(row: &OnlineRow, mask: SeatMask) -> Option<OnlineOffer> {
    let fare = &row.fare;
    let slot_fare = |slot: FareSlot| match slot {
        FareSlot::Hard => fare.hard.as_ref(),
        FareSlot::Soft => fare.soft.as_ref(),
        FareSlot::HardSleeper => fare.hard_sleeper.as_ref(),
        FareSlot::SoftSleeper => fare.soft_sleeper.as_ref(),
    };
    let mut offers: Vec<OnlineOffer> = Vec::new();
    for slot in [
        FareSlot::Hard,
        FareSlot::Soft,
        FareSlot::HardSleeper,
        FareSlot::SoftSleeper,
    ] {
        if !mask.shows(slot) {
            continue;
        }
        let priced = slot_fare(slot);
        for seat in slot.seats() {
            // 旧缓存只把价存在 `OnlineFare` 里、`ticket.prices` 是空的，所以先看它。
            let price = priced
                .filter(|fare| fare.seat == *seat)
                .map(|fare| fare.price)
                .or_else(|| row.ticket.price_tenths(*seat));
            let availability = row.ticket.availability(*seat);
            if price.is_some() || availability != TicketAvailability::Unknown {
                offers.push(OnlineOffer {
                    seat: *seat,
                    price,
                    availability,
                });
            }
        }
    }
    let rank = |offer: &OnlineOffer| (offer.price.is_none(), offer.price.unwrap_or(i64::MAX));
    // 1) 有票的里最便宜的（同价按席别顺序）。
    if let Some(offer) = offers
        .iter()
        .filter(|offer| offer.availability.has_seat())
        .min_by_key(|offer| rank(offer))
    {
        return Some(*offer);
    }
    // 2) 都没票时取最便宜的一档，票价列仍有个参考价。
    if let Some(offer) = offers
        .iter()
        .filter(|offer| offer.price.is_some())
        .min_by_key(|offer| rank(offer))
    {
        return Some(*offer);
    }
    // 3) 连价都没有，只剩一个「无」可显示。
    offers
        .iter()
        .find(|offer| matches!(offer.availability, TicketAvailability::SoldOut))
        .copied()
}

/// 结果一行的在线状态：把「没开关 / 正在查 / 板子上没这趟 / 查询失败」分开，
/// 这样缺数据时格子能写清是 `…` 还是 `—`，悬停也说得准。
#[derive(Clone, Copy)]
pub(super) struct OdOnline<'a> {
    pub(super) enabled: bool,
    /// 这一行在结果表里是否属于「当日开行」组（灰着的行不显示在线票价 / 余票）。
    pub(super) running: bool,
    pub(super) row: Option<&'a OnlineRow>,
    pub(super) stale_at: Option<i64>,
    pub(super) pending: bool,
    /// 这个站对这一轮是否已经有 12306 的一板结果（有结果却没这趟车 = 没返回）。
    pub(super) returned: bool,
}

impl OdOnline<'_> {
    pub(super) fn off() -> Self {
        Self {
            enabled: false,
            running: true,
            row: None,
            stale_at: None,
            pending: false,
            returned: false,
        }
    }

    /// 在线开着、行上却还没有数据时：这一格写什么、悬停解释什么。
    /// 盘上旧价 / 新鲜结果都算有数据，返回 `None` 交给正常渲染。
    pub(super) fn waiting(&self, locale: Locale) -> Option<(&'static str, String)> {
        if !self.enabled {
            return None;
        }
        if !self.running {
            return Some(("—", ui_text(TrKey::FareNotRunningTip, locale).to_owned()));
        }
        if self.row.is_some() {
            return None;
        }
        let key = if self.pending {
            TrKey::FareLoadingTip
        } else if self.returned {
            TrKey::FareNotReturnedTip
        } else {
            TrKey::FareFailedTip
        };
        Some((
            if self.pending { "…" } else { "—" },
            ui_text(key, locale).to_owned(),
        ))
    }
}

/// 「票价」摘要列：在线时是主推席别 + 实时价（盘上旧价标 `(旧)`），离线时是
/// 本地估算的最低价并标 `(估)`；与「余票」列共用同一个 [`OnlineOffer`]。
pub(super) fn fare_cell(
    ui: &mut Ui,
    online: OdOnline<'_>,
    view: Option<FareView<'_>>,
    offer: Option<OnlineOffer>,
) {
    let locale = i18n::locale(ui.ctx());
    if let Some((text, tip)) = online.waiting(locale) {
        right_value_cell(ui, text, Some(tip));
        return;
    }
    if online.enabled {
        let Some(offer) = offer else {
            right_value_cell(
                ui,
                "—",
                Some(ui_text(TrKey::FareNoPriceForPairTip, locale).to_owned()),
            );
            return;
        };
        let Some(price) = offer.price else {
            right_value_cell(
                ui,
                "—",
                Some(ui_text(TrKey::FareNoPriceForPairTip, locale).to_owned()),
            );
            return;
        };
        // P1-LIB: SeatClass::short_label 迁移后改用 LibSeatShort* Key
        let mut text = format!("{} ￥{}", offer.seat.short_label(locale), yuan(price));
        if online.stale_at.is_some() {
            text.push_str(ui_text(TrKey::FareStaleSuffix, locale));
        }
        right_value_cell(ui, text, view.map(|view| view.tip(locale)));
        return;
    }
    let Some(view) = view else {
        right_value_cell(
            ui,
            "—",
            Some(ui_text(TrKey::FareNoLocalPairTip, locale).to_owned()),
        );
        return;
    };
    let Some(lowest) = view.lowest() else {
        right_value_cell(
            ui,
            "—",
            Some(ui_text(TrKey::FareNoLocalPairTip, locale).to_owned()),
        );
        return;
    };
    let estimate = match view {
        FareView::Local(fare, _) if fare.is_official() => "",
        _ => ui_text(TrKey::FareEstimateSuffix, locale),
    };
    right_value_cell(
        ui,
        format!("￥{}{estimate}", yuan(lowest)),
        Some(view.tip(locale)),
    );
}

/// 明细票价列缺一格时的悬停：区分「本地没有」和「12306 没返回 / 旧缓存没有」。
pub(super) fn missing_fare_tip(online: OdOnline<'_>, locale: Locale) -> String {
    let key = if !online.enabled {
        TrKey::FareMissingLocalTip
    } else if online.stale_at.is_some() {
        TrKey::FareMissingStaleTip
    } else {
        TrKey::FareMissingOnlineTip
    };
    ui_text(key, locale).to_owned()
}

/// 硬座 / 软座列：一格一档，右对齐；悬停看全部分档。
pub(super) fn fare_value_cell(
    ui: &mut Ui,
    online: OdOnline<'_>,
    view: Option<FareView<'_>>,
    value: Option<i64>,
) {
    let locale = i18n::locale(ui.ctx());
    if let Some((text, tip)) = online.waiting(locale) {
        right_value_cell(ui, text, Some(tip));
        return;
    }
    let Some(value) = value else {
        right_value_cell(ui, "—", Some(missing_fare_tip(online, locale)));
        return;
    };
    fare_text_cell(ui, yuan(value), view, locale);
}

/// 硬卧 / 软卧列：本地并排三档 / 两档，在线只有一个价；超宽省略号收尾。
pub(super) fn fare_sleeper_cell(
    ui: &mut Ui,
    online: OdOnline<'_>,
    view: Option<FareView<'_>>,
    hard: bool,
) {
    let locale = i18n::locale(ui.ctx());
    if let Some((text, tip)) = online.waiting(locale) {
        right_value_cell(ui, text, Some(tip));
        return;
    }
    let text = view.and_then(|view| {
        if hard {
            view.hard_sleeper_text()
        } else {
            view.soft_sleeper_text()
        }
    });
    let Some(text) = text else {
        right_value_cell(ui, "—", Some(missing_fare_tip(online, locale)));
        return;
    };
    fare_text_cell(ui, text, view, locale);
}

/// 票价数字格：等宽、右对齐，窄列省略号收尾。
pub(super) fn fare_text_cell(
    ui: &mut Ui,
    text: String,
    view: Option<FareView<'_>>,
    locale: Locale,
) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let response = ui.add(
            egui::Label::new(RichText::new(text).monospace())
                .truncate()
                .show_tooltip_when_elided(view.is_none()),
        );
        if let Some(view) = view {
            response.on_hover_text(view.tip(locale));
        }
    });
}

/// 本地卧铺价的展示文本（只有数值，位次放在悬停里）。
pub(super) fn local_sleeper_values(values: &[i64]) -> Option<String> {
    (!values.is_empty()).then(|| {
        values
            .iter()
            .map(|value| yuan(*value))
            .collect::<Vec<_>>()
            .join("/")
    })
}

/// 本地卧铺价的位次：普通表是「上/中/下」，`pk*` 是「下/中/上」。
pub(super) fn local_sleeper_order(
    source: &lltdb::fare::FareSource,
    hard: bool,
    locale: Locale,
) -> &'static str {
    let key = match (source, hard) {
        (lltdb::fare::FareSource::Normal { .. } | lltdb::fare::FareSource::Official, true) => {
            TrKey::FareSleeperOrderNormalHard
        }
        (lltdb::fare::FareSource::Pk { .. }, true) => TrKey::FareSleeperOrderPkHard,
        (lltdb::fare::FareSource::Normal { .. } | lltdb::fare::FareSource::Official, false) => {
            TrKey::FareSleeperOrderNormalSoft
        }
        (lltdb::fare::FareSource::Pk { .. }, false) => TrKey::FareSleeperOrderPkSoft,
    };
    ui_text(key, locale)
}

/// 本地票价悬停：硬座 / 软座 / 硬卧 / 软卧逐档列出，再附上 `p*` / `rwp` / `dwp` 的两价记录。
pub(super) fn local_fare_tip(fare: &Fare, mask: SeatMask, locale: Locale) -> String {
    let mut tip = Vec::new();
    let (hard_label, soft_label) = local_seat_labels(fare, mask, locale);
    if mask.shows(FareSlot::Hard)
        && let Some(value) = fare.hard
    {
        tip.push(format!("{hard_label} {}", yuan(value)));
    }
    if mask.shows(FareSlot::Soft)
        && let Some(value) = fare.soft
    {
        tip.push(format!("{soft_label} {}", yuan(value)));
    }
    if mask.shows(FareSlot::HardSleeper)
        && let Some(values) = local_sleeper_values(&fare.hard_sleepers)
    {
        tip.push(
            ui_text(TrKey::FareLocalHardSleeperTip, locale)
                .replace("{order}", local_sleeper_order(&fare.source, true, locale))
                .replace("{prices}", &values),
        );
    }
    if mask.shows(FareSlot::SoftSleeper)
        && let Some(values) = local_sleeper_values(&fare.soft_sleepers)
    {
        tip.push(
            ui_text(TrKey::FareLocalSoftSleeperTip, locale)
                .replace("{order}", local_sleeper_order(&fare.source, false, locale))
                .replace("{prices}", &values),
        );
    }
    for entry in &fare.pairs {
        let mut detail = Vec::new();
        if let Some(prices) = pair_prices(entry.price_a, entry.price_b) {
            detail.push(ui_text(TrKey::FarePairDefault, locale).replace("{prices}", &prices));
        }
        for (type_id, v2, v1) in &entry.overrides {
            if let Some(prices) = pair_prices(*v2, *v1) {
                detail.push(
                    ui_text(TrKey::FarePairType, locale)
                        .replace("{type_id}", &type_id.to_string())
                        .replace("{prices}", &prices),
                );
            }
        }
        if !detail.is_empty() {
            tip.push(format!("{}：{}", entry.file, detail.join("；")));
        }
    }
    if fare.is_official() {
        tip.push(ui_text(TrKey::FareOfficialTip, locale).to_owned());
    } else {
        tip.push(ui_text(TrKey::FareLocalEstimateTip, locale).to_owned());
    }
    tip.join("\n")
}

/// 在线票价悬停：四列对应的席别、价格与余票；卧铺注明未分上下铺；价格直接写数字。
pub(super) fn online_fare_tip(online: &OnlineFare, mask: SeatMask, locale: Locale) -> String {
    let mut tip = Vec::new();
    let mut push = |seat: Option<&crate::online::SeatFare>, note: &str| {
        if let Some(seat) = seat {
            let count = seat
                .count
                .as_ref()
                .map(|count| ui_text(TrKey::FareOnlineSeatCount, locale).replace("{count}", count))
                .unwrap_or_default();
            // P1-LIB: SeatClass::label 迁移后改用 LibSeat* Key
            tip.push(format!(
                "{} {}{count}{note}",
                seat.seat.label(locale),
                yuan(seat.price)
            ));
        }
    };
    if mask.shows(FareSlot::Hard) {
        push(online.hard.as_ref(), "");
    }
    if mask.shows(FareSlot::Soft) {
        push(online.soft.as_ref(), "");
    }
    if mask.shows(FareSlot::HardSleeper) {
        push(
            online.hard_sleeper.as_ref(),
            ui_text(TrKey::FareHardSleeperUnsplit, locale),
        );
    }
    if mask.shows(FareSlot::SoftSleeper) {
        push(
            online.soft_sleeper.as_ref(),
            ui_text(TrKey::FareSoftSleeperUnsplit, locale),
        );
    }
    for seat in &online.extra {
        push(Some(seat), "");
    }
    tip.push(ui_text(TrKey::FareOnlineFareTip, locale).to_owned());
    tip.join("\n")
}

/// 路线卡片展开后「各席别票价与余票」的一行。
///
/// 在线行 `ticket` 是「有票 / 12 张 / 无票 / —」；离线本地估算只有 `price`，
/// `ticket` 为 `None`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SeatDetail {
    pub label: String,
    pub price: Option<String>,
    pub ticket: Option<String>,
}

/// 展开明细里的余票文案：写明单位和「有票」，与表格格子的短文案（[`ticket_text`]）分开。
pub(crate) fn ticket_detail_text(av: TicketAvailability, locale: Locale) -> String {
    match av {
        TicketAvailability::Available => ui_text(TrKey::FareTicketAvailable, locale).to_owned(),
        TicketAvailability::Count(count) => {
            ui_text(TrKey::FareTicketCount, locale).replace("{count}", &count.to_string())
        }
        TicketAvailability::SoldOut => ui_text(TrKey::FareTicketSoldOut, locale).to_owned(),
        TicketAvailability::Unknown => "—".to_owned(),
    }
}

/// 某席别的在线价：先看是否命中四列里已选定的那一档（与票价摘要同源），
/// 再看附加席别，最后看余票接口原始价表——旧缓存的 `ticket` 是空壳，前两者兜住。
pub(super) fn online_seat_price(
    fare: &OnlineFare,
    ticket: &OnlineTicket,
    seat: SeatClass,
) -> Option<i64> {
    if let Some(slot) = seat.slot() {
        let slot_fare = match slot {
            FareSlot::Hard => fare.hard.as_ref(),
            FareSlot::Soft => fare.soft.as_ref(),
            FareSlot::HardSleeper => fare.hard_sleeper.as_ref(),
            FareSlot::SoftSleeper => fare.soft_sleeper.as_ref(),
        };
        if let Some(entry) = slot_fare.filter(|entry| entry.seat == seat) {
            return Some(entry.price);
        }
    } else if let Some(entry) = fare.extra.iter().find(|entry| entry.seat == seat) {
        return Some(entry.price);
    }
    ticket.price_tenths(seat)
}

/// 12306 返回的各席别票价与余票：列出四列覆盖的席别（受这趟车的席别掩码限制），
/// 再追加商务座 / 特等座等附加席别；只要接口给了价或给了余票就列出来。
///
/// 顺序固定：二等/硬座 → 一等/软座 → 硬卧 → 软卧 → 附加席别，界面直接照着画。
pub(crate) fn online_seat_details(
    row: &OnlineRow,
    code: &str,
    seat_mask: i64,
    locale: Locale,
) -> Vec<SeatDetail> {
    let mask = SeatMask::for_train(code, seat_mask);
    let mut details = Vec::new();
    let mut push = |seat: SeatClass| {
        let price = online_seat_price(&row.fare, &row.ticket, seat);
        let has_count = row.ticket.count(seat).is_some();
        if price.is_none() && !has_count {
            return;
        }
        details.push(SeatDetail {
            // P1-LIB: SeatClass::label 迁移后改用 LibSeat* Key
            label: seat.label(locale).to_owned(),
            price: price.map(|value| format!("￥{}", yuan(value))),
            ticket: Some(ticket_detail_text(row.ticket.availability(seat), locale)),
        });
    };
    for slot in [
        FareSlot::Hard,
        FareSlot::Soft,
        FareSlot::HardSleeper,
        FareSlot::SoftSleeper,
    ] {
        if !mask.shows(slot) {
            continue;
        }
        for seat in slot.seats() {
            push(*seat);
        }
    }
    for seat in SeatClass::ALL.iter().copied() {
        if seat.slot().is_none() {
            push(seat);
        }
    }
    details
}

/// 本地票价表的各席别参考价：硬座 / 软座 / 硬卧（上中下或下中上）/ 软卧（上下或下上）。
///
/// 这是按里程分档的普速表估算，不是 12306 实价；没有余票，`ticket` 一律 `None`。
/// 本地票价里硬座 / 软座两格的名字：12306 公布票价的动车组叫二等座 / 一等座。
pub(super) fn local_seat_labels(
    fare: &Fare,
    mask: SeatMask,
    locale: Locale,
) -> (&'static str, &'static str) {
    if fare.is_official() && mask.high_speed {
        (
            ui_text(TrKey::FareSeatOfficialHard, locale),
            ui_text(TrKey::FareSeatOfficialSoft, locale),
        )
    } else {
        (
            ui_text(TrKey::FareSeatLocalHard, locale),
            ui_text(TrKey::FareSeatLocalSoft, locale),
        )
    }
}

pub(crate) fn local_seat_details(
    fare: &Fare,
    code: &str,
    seat_mask: i64,
    locale: Locale,
) -> Vec<SeatDetail> {
    let mask = SeatMask::for_train(code, seat_mask);
    let (hard_label, soft_label) = local_seat_labels(fare, mask, locale);
    let mut details = Vec::new();
    let mut push = |label: String, value: Option<String>| {
        if let Some(price) = value {
            details.push(SeatDetail {
                label,
                price: Some(price),
                ticket: None,
            });
        }
    };
    if mask.shows(FareSlot::Hard) {
        push(
            hard_label.to_owned(),
            fare.hard.map(|value| format!("￥{}", yuan(value))),
        );
    }
    if mask.shows(FareSlot::Soft) {
        push(
            soft_label.to_owned(),
            fare.soft.map(|value| format!("￥{}", yuan(value))),
        );
    }
    if mask.shows(FareSlot::HardSleeper) && !fare.hard_sleepers.is_empty() {
        let price = fare
            .hard_sleepers
            .iter()
            .map(|value| format!("￥{}", yuan(*value)))
            .collect::<Vec<_>>()
            .join("/");
        push(
            ui_text(TrKey::FareHardSleeperLabel, locale)
                .replace("{order}", local_sleeper_order(&fare.source, true, locale)),
            Some(price),
        );
    }
    if mask.shows(FareSlot::SoftSleeper) && !fare.soft_sleepers.is_empty() {
        let price = fare
            .soft_sleepers
            .iter()
            .map(|value| format!("￥{}", yuan(*value)))
            .collect::<Vec<_>>()
            .join("/");
        push(
            ui_text(TrKey::FareSoftSleeperLabel, locale)
                .replace("{order}", local_sleeper_order(&fare.source, false, locale)),
            Some(price),
        );
    }
    details
}

/// 两价记录的一对价格：0 表示无价（与 App 的 `OooO0o0` 一致），两边都 0 就不显示。
pub(super) fn pair_prices(v1: i64, v2: i64) -> Option<String> {
    if v1 == 0 && v2 == 0 {
        return None;
    }
    let text = |value: i64| {
        if value == 0 {
            "－".to_owned()
        } else {
            yuan(value)
        }
    };
    Some(format!("{} / {}", text(v1), text(v2)))
}

/// 站站结果表的一格。
///
/// 车次的悬停里带上「区段 · 历时 · 全程」，这样用户只留几列时也不至于丢信息。
pub(super) fn od_cell(
    ui: &mut Ui,
    column: columns::OdColumn,
    hit: &OdResult,
    running: bool,
    fare: Option<&Fare>,
    online: OdOnline<'_>,
) {
    use columns::OdColumn as Col;
    let locale = i18n::locale(ui.ctx());
    let data_locale = i18n::data_locale(ui.ctx());
    let mask = od_seat_mask(hit);
    let fare_view =
        FareView::from_parts(fare, online.row.map(|row| &row.fare), online.stale_at, mask);
    let offer = online.row.and_then(|row| online_offer(row, mask));
    match column {
        Col::Status => status_cell(ui, running),
        Col::Code => {
            // 车次列显示**出发站**的车次（多车次号时如 Z322/Z323 会随上车站变），
            // 全程全名放进悬停提示。
            let from_station = llt_i18n::data::place(data_locale, &hit.from_station);
            let to_station = llt_i18n::data::place(data_locale, &hit.to_station);
            let first = llt_i18n::data::place(data_locale, &hit.first);
            let last = llt_i18n::data::place(data_locale, &hit.last);
            let mut tip = format!(
                "{}\n{}",
                ui_text(TrKey::FareCodeTipFirst, locale)
                    .replace("{from}", from_station)
                    .replace("{to}", to_station)
                    .replace(
                        "{duration}",
                        &llt_i18n::ui::duration(locale, hit.duration_min())
                    ),
                ui_text(TrKey::FareCodeTipWhole, locale)
                    .replace("{first}", first)
                    .replace("{last}", last),
            );
            if hit.display_train != hit.code {
                tip.push('\n');
                tip.push_str(
                    &ui_text(TrKey::FareCodeTipTrain, locale).replace("{code}", &hit.code),
                );
            }
            if hit.train_index == ONLINE_TRAIN_INDEX {
                tip.push('\n');
                tip.push_str(ui_text(TrKey::FareCodeTipOnline, locale));
            }
            train_code_cell(ui, &hit.display_train, Some(tip.as_str()));
        }
        Col::From => station_name_cell(ui, &hit.from_station),
        // 出发日期就是查询日期，标「+N 天」只会让人以为上车不是当天。
        Col::Depart => time_cell(ui, &hit.depart, 0),
        Col::To => station_name_cell(ui, &hit.to_station),
        Col::Arrive => time_cell(ui, &hit.arrive, hit.arrive_day_diff()),
        Col::Duration => {
            let text = llt_i18n::ui::duration(locale, hit.duration_min());
            ui.add(
                egui::Label::new(text.as_str())
                    .truncate()
                    .show_tooltip_when_elided(false),
            )
            .on_hover_text(text);
        }
        Col::Fare => fare_cell(ui, online, fare_view, offer),
        Col::FareHard => fare_value_cell(
            ui,
            online,
            fare_view,
            fare_view.and_then(|view| view.hard()),
        ),
        Col::FareSoft => fare_value_cell(
            ui,
            online,
            fare_view,
            fare_view.and_then(|view| view.soft()),
        ),
        Col::FareHardSleeper => fare_sleeper_cell(ui, online, fare_view, true),
        Col::FareSoftSleeper => fare_sleeper_cell(ui, online, fare_view, false),
        Col::Tickets => ticket_summary_cell(ui, online, offer),
        Col::TicketHard => ticket_slot_cell(ui, online, FareSlot::Hard, mask),
        Col::TicketSoft => ticket_slot_cell(ui, online, FareSlot::Soft, mask),
        Col::TicketHardSleeper => ticket_slot_cell(ui, online, FareSlot::HardSleeper, mask),
        Col::TicketSoftSleeper => ticket_slot_cell(ui, online, FareSlot::SoftSleeper, mask),
        Col::Km => {
            if hit.train_index == ONLINE_TRAIN_INDEX {
                right_label(ui, meta("—"));
            } else {
                right_label(ui, format!("{} km", hit.km()));
            }
        }
        Col::Kind => kind_cell(ui, &hit.kind),
        Col::Segment => {
            let text = localized_route_text(ui, &hit.from_station, &hit.to_station);
            let first = llt_i18n::data::place(data_locale, &hit.first);
            let last = llt_i18n::data::place(data_locale, &hit.last);
            ui.add(
                egui::Label::new(text.as_str())
                    .truncate()
                    .show_tooltip_when_elided(false),
            )
            .on_hover_text(format!(
                "{text}\n{}",
                ui_text(TrKey::FareCodeTipWhole, locale)
                    .replace("{first}", first)
                    .replace("{last}", last),
            ));
        }
        Col::Date => {
            // P1-LIB: lltdb::date::date_window 的「起」后缀在库层迁移后需按 locale 输出
            ui.label(meta(date_window(locale, hit.date_from, hit.date_to)));
        }
    }
}

/// 余票摘要的三种结果：有具体席别、全无票、接口没给。
pub(crate) enum TicketSummary {
    Available(SeatClass, TicketAvailability),
    SoldOut,
    Unknown,
}

/// 摘要选席：与票价列共用 [`OnlineOffer`]（有票里最便宜的席别）；
/// 全都没票才算「无票」，接口没给就留 `—`。
pub(super) fn ticket_summary(row: Option<&OnlineRow>, mask: SeatMask) -> TicketSummary {
    let Some(offer) = row.and_then(|row| online_offer(row, mask)) else {
        return TicketSummary::Unknown;
    };
    if offer.availability.has_seat() {
        TicketSummary::Available(offer.seat, offer.availability)
    } else if matches!(offer.availability, TicketAvailability::SoldOut) {
        TicketSummary::SoldOut
    } else {
        TicketSummary::Unknown
    }
}

/// 余票原文 → 一格短文案。
pub(crate) fn ticket_text(av: TicketAvailability, locale: Locale) -> String {
    match av {
        TicketAvailability::Available => {
            ui_text(TrKey::FareTicketAvailableShort, locale).to_owned()
        }
        TicketAvailability::Count(count) => count.to_string(),
        TicketAvailability::SoldOut => ui_text(TrKey::FareTicketSoldOutShort, locale).to_owned(),
        TicketAvailability::Unknown => "—".to_owned(),
    }
}

/// 一列对应的席别：先看有没有票，再看接口有没有给这个席别。
pub(super) fn ticket_for_slot(
    ticket: &OnlineTicket,
    slot: FareSlot,
    mask: SeatMask,
) -> Option<(SeatClass, TicketAvailability)> {
    if !mask.shows(slot) {
        return None;
    }
    let mut fallback = None;
    for seat in slot.seats() {
        let av = ticket.availability(*seat);
        if matches!(
            av,
            TicketAvailability::Available | TicketAvailability::Count(_)
        ) {
            return Some((*seat, av));
        }
        if fallback.is_none() && !matches!(av, TicketAvailability::Unknown) {
            fallback = Some((*seat, av));
        }
    }
    fallback
}

/// 余票列的悬停：全部席别一次列清，价格直接写数字（不再标「实时价」）。
pub(super) fn ticket_tip(ticket: &OnlineTicket, locale: Locale) -> String {
    let mut lines = Vec::new();
    for seat in SeatClass::ALL {
        if ticket.count(*seat).is_none() {
            continue;
        }
        let price = ticket
            .price_yuan(*seat)
            .map(|price| {
                ui_text(TrKey::FareTicketPriceSuffix, locale).replace("{price}", &price.to_string())
            })
            .unwrap_or_default();
        lines.push(format!(
            "{} {}{}",
            // P1-LIB: SeatClass::label 迁移后改用 LibSeat* Key
            seat.label(locale),
            ticket_text(ticket.availability(*seat), locale),
            price
        ));
    }
    if lines.is_empty() {
        lines.push(ui_text(TrKey::FareNoAvailTip, locale).to_owned());
    }
    if !ticket.is_running() {
        lines.push(ticket.action().label(locale).to_owned());
    } else if !ticket.can_buy() {
        lines.push(ui_text(TrKey::FareUnavailable, locale).to_owned());
    }
    lines.push(ui_text(TrKey::FareOnlineAvailTip, locale).to_owned());
    lines.join("\n")
}

/// 在线行旧缓存（只有价、没有余票）的悬停：别让用户以为是「12306 没给余票」。
pub(super) fn stale_ticket_tip(stale_at: i64, locale: Locale) -> String {
    ui_text(TrKey::FareStaleTicketTip, locale)
        .replace("{time}", &crate::fares::stale_label(stale_at))
}

/// 「余票」摘要列：与票价同一主推席别（席别短名 + 有 / 数字），悬停看全部席别。
pub(super) fn ticket_summary_cell(ui: &mut Ui, online: OdOnline<'_>, offer: Option<OnlineOffer>) {
    let locale = i18n::locale(ui.ctx());
    if !online.enabled {
        right_value_cell(
            ui,
            "—",
            Some(ui_text(TrKey::FareOnlineOffTip, locale).to_owned()),
        );
        return;
    }
    if let Some((text, tip)) = online.waiting(locale) {
        right_value_cell(ui, text, Some(tip));
        return;
    }
    let Some(row) = online.row else { return };
    if let Some(stale_at) = online.stale_at {
        right_value_cell(ui, "—", Some(stale_ticket_tip(stale_at, locale)));
        return;
    }
    let tip = ticket_tip(&row.ticket, locale);
    let Some(offer) = offer else {
        right_value_cell(ui, "—", Some(tip));
        return;
    };
    match offer.availability {
        TicketAvailability::Available | TicketAvailability::Count(_) => {
            right_value_cell(
                ui,
                format!(
                    "{} {}",
                    // P1-LIB: SeatClass::short_label 迁移后改用 LibSeatShort* Key
                    offer.seat.short_label(locale),
                    ticket_text(offer.availability, locale)
                ),
                Some(tip),
            );
        }
        TicketAvailability::SoldOut => {
            right_value_cell(ui, ui_text(TrKey::FareTicketSoldOut, locale), Some(tip))
        }
        TicketAvailability::Unknown => right_value_cell(ui, "—", Some(tip)),
    }
}

/// 「余票明细」四列：每格一个席别，只有短文案，悬停给全名与价格。
pub(super) fn ticket_slot_cell(ui: &mut Ui, online: OdOnline<'_>, slot: FareSlot, mask: SeatMask) {
    let locale = i18n::locale(ui.ctx());
    if !online.enabled {
        right_value_cell(
            ui,
            "—",
            Some(ui_text(TrKey::FareOnlineOffTip, locale).to_owned()),
        );
        return;
    }
    if let Some((text, tip)) = online.waiting(locale) {
        right_value_cell(ui, text, Some(tip));
        return;
    }
    let Some(row) = online.row else { return };
    if let Some(stale_at) = online.stale_at {
        right_value_cell(ui, "—", Some(stale_ticket_tip(stale_at, locale)));
        return;
    }
    let ticket = &row.ticket;
    let Some((seat, av)) = ticket_for_slot(ticket, slot, mask) else {
        right_value_cell(ui, "—", Some(ticket_tip(ticket, locale)));
        return;
    };
    // P1-LIB: SeatClass::label 迁移后改用 LibSeat* Key
    let mut tip = ui_text(TrKey::FareSeatTip, locale)
        .replace("{seat}", seat.label(locale))
        .replace("{ticket}", &ticket_text(av, locale));
    if let Some(price) = ticket.price_yuan(seat) {
        tip.push_str(
            &ui_text(TrKey::FareTicketPriceSuffix, locale).replace("{price}", &price.to_string()),
        );
    }
    right_value_cell(ui, ticket_text(av, locale), Some(tip));
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn pair_prices_hides_empty_and_keeps_half_steps() {
        assert_eq!(pair_prices(0, 0), None);
        assert_eq!(pair_prices(0, 385).as_deref(), Some("－ / 38.5"));
        assert_eq!(pair_prices(615, 0).as_deref(), Some("61.5 / －"));
        assert_eq!(pair_prices(1365, 1305).as_deref(), Some("136.5 / 130.5"));
    }

    /// 票价列与余票列必须指向同一个席别：二等无票、一等有票时不能再显示
    /// 「二等 ￥598 / 一等 12」这种对不上的组合。
    #[test]
    fn online_offer_keeps_fare_and_ticket_on_the_same_seat() {
        let mask = SeatMask::for_train("G1", 48); // 高铁：二等 / 一等
        let row = offer_row(
            "G1",
            &[(SeatClass::Ze, 5980), (SeatClass::Zy, 10050)],
            &[(SeatClass::Ze, "无"), (SeatClass::Zy, "12")],
        );
        let offer = online_offer(&row, mask).expect("有价有票就该选出主推席别");
        assert_eq!(offer.seat, SeatClass::Zy, "二等无票时要推到有票的一等");
        assert_eq!(offer.price, Some(10050));
        assert_eq!(offer.availability, TicketAvailability::Count(12));
        match ticket_summary(Some(&row), mask) {
            TicketSummary::Available(seat, av) => {
                assert_eq!(seat, SeatClass::Zy);
                assert_eq!(av, TicketAvailability::Count(12));
            }
            _ => panic!("余票摘要也应该是有一等 12 张"),
        }
        assert_eq!(
            online_lowest_price(&row, "G1", 48),
            Some(10050),
            "路线卡片的最低价也要跟着有票的席别走"
        );

        // 两档都无票：退回最便宜的二等并显示无票。
        let row = offer_row(
            "G1",
            &[(SeatClass::Ze, 5980), (SeatClass::Zy, 10050)],
            &[(SeatClass::Ze, "无"), (SeatClass::Zy, "无")],
        );
        let offer = online_offer(&row, mask).unwrap();
        assert_eq!(offer.seat, SeatClass::Ze);
        assert_eq!(offer.price, Some(5980));
        assert_eq!(offer.availability, TicketAvailability::SoldOut);
        assert!(matches!(
            ticket_summary(Some(&row), mask),
            TicketSummary::SoldOut
        ));

        // 有票但没给价：余票仍显示，票价留空。
        let row = offer_row("G1", &[], &[(SeatClass::Ze, "有")]);
        let offer = online_offer(&row, mask).unwrap();
        assert_eq!(offer.seat, SeatClass::Ze);
        assert_eq!(offer.price, None);
        assert_eq!(offer.availability, TicketAvailability::Available);
    }

    /// 盘上旧缓存只有 `OnlineFare` 里的价、`ticket` 是空壳；卧铺车也不能只看硬座 / 软座。
    #[test]
    fn online_offer_reads_stale_fare_and_sleeper_slots() {
        let row = OnlineRow {
            fare: OnlineFare {
                hard: Some(crate::online::SeatFare {
                    seat: SeatClass::Ze,
                    price: 5980,
                    count: None,
                }),
                ..Default::default()
            },
            ticket: OnlineTicket {
                code: "G1".to_owned(),
                ..Default::default()
            },
        };
        let offer = online_offer(&row, SeatMask::for_train("G1", 48)).unwrap();
        assert_eq!(offer.seat, SeatClass::Ze);
        assert_eq!(offer.price, Some(5980));
        assert_eq!(
            offer.availability,
            TicketAvailability::Unknown,
            "旧缓存不含余票，只能显示票价"
        );
        assert_eq!(
            ticket_text(TicketAvailability::Unknown, Locale::ZhCn),
            "—",
            "未知余票写破折号"
        );

        // 普速车（掩码 15，Z 开头不在高速名单里）只有硬卧有票：票价与余票都要落在硬卧。
        let mask = SeatMask::for_train("Z54", 15);
        let row = offer_row("Z54", &[(SeatClass::Yw, 3045)], &[(SeatClass::Yw, "5")]);
        let offer = online_offer(&row, mask).unwrap();
        assert_eq!(offer.seat, SeatClass::Yw);
        assert_eq!(offer.price, Some(3045));
        assert_eq!(offer.availability, TicketAvailability::Count(5));
    }

    /// 展开明细：每个席别一行「席名 / 价 / 余票」，含商务座等附加席别，不列没数据的。
    #[test]
    fn online_seat_details_list_every_bookable_seat() {
        let row = offer_row(
            "G1",
            &[
                (SeatClass::Ze, 5980),
                (SeatClass::Zy, 10050),
                (SeatClass::Swz, 19950),
            ],
            &[
                (SeatClass::Ze, "有"),
                (SeatClass::Zy, "12"),
                (SeatClass::Swz, "无"),
            ],
        );
        assert_eq!(
            online_seat_details(&row, "G1", 48, Locale::ZhCn),
            vec![
                SeatDetail {
                    label: "二等座".to_owned(),
                    price: Some("￥598".to_owned()),
                    ticket: Some("有票".to_owned()),
                },
                SeatDetail {
                    label: "一等座".to_owned(),
                    price: Some("￥1005".to_owned()),
                    ticket: Some("12 张".to_owned()),
                },
                SeatDetail {
                    label: "商务座".to_owned(),
                    price: Some("￥1995".to_owned()),
                    ticket: Some("无票".to_owned()),
                },
            ]
        );

        // 旧缓存只有价、没有余票：仍列出价，余票写 —。
        let row = OnlineRow {
            fare: OnlineFare {
                hard: Some(crate::online::SeatFare {
                    seat: SeatClass::Ze,
                    price: 5980,
                    count: None,
                }),
                ..Default::default()
            },
            ticket: OnlineTicket {
                code: "G1".to_owned(),
                ..Default::default()
            },
        };
        assert_eq!(
            online_seat_details(&row, "G1", 48, Locale::ZhCn),
            vec![SeatDetail {
                label: "二等座".to_owned(),
                price: Some("￥598".to_owned()),
                ticket: Some("—".to_owned()),
            }]
        );

        // 普速车的硬卧也要列出来（只给余票没给价时价写 —）。
        let row = offer_row("Z54", &[], &[(SeatClass::Yw, "5")]);
        assert_eq!(
            online_seat_details(&row, "Z54", 15, Locale::ZhCn),
            vec![SeatDetail {
                label: "硬卧".to_owned(),
                price: None,
                ticket: Some("5 张".to_owned()),
            }]
        );
    }

    /// 离线展开明细：硬座 / 软座 / 硬卧（带位次顺序）/ 软卧，都标成本地估算。
    #[test]
    fn local_seat_details_list_reference_prices_by_slot() {
        let fare = Fare {
            source: lltdb::fare::FareSource::Normal {
                row: 0,
                km_from: 0,
                km_to: 1000,
            },
            hard: Some(1235),
            soft: Some(2185),
            hard_sleepers: vec![1000, 1100, 1200],
            soft_sleepers: vec![2500, 3000],
            pairs: Vec::new(),
        };
        assert_eq!(
            local_seat_details(&fare, "Z54", 15, Locale::ZhCn),
            vec![
                SeatDetail {
                    label: "硬座".to_owned(),
                    price: Some("￥123.5".to_owned()),
                    ticket: None,
                },
                SeatDetail {
                    label: "软座".to_owned(),
                    price: Some("￥218.5".to_owned()),
                    ticket: None,
                },
                SeatDetail {
                    label: "硬卧上/中/下".to_owned(),
                    price: Some("￥100/￥110/￥120".to_owned()),
                    ticket: None,
                },
                SeatDetail {
                    label: "软卧上/下".to_owned(),
                    price: Some("￥250/￥300".to_owned()),
                    ticket: None,
                },
            ]
        );
        // 动车组掩码里没有卧铺位：只列硬座 / 软座。
        let labels: Vec<_> = local_seat_details(&fare, "G1", 48, Locale::ZhCn)
            .into_iter()
            .map(|detail| detail.label)
            .collect();
        assert_eq!(labels, vec!["硬座", "软座"]);
    }

    /// 2026-12-28 车次改革：K/T 晋身动车组，席别掩码要按 32/16/64/8 读。
    #[test]
    fn seat_mask_follows_train_code_reform() {
        let emu = 0x0030; // 二等座 + 一等座
        assert!(SeatMask::for_train("K1234", emu).shows(FareSlot::Hard));
        assert!(SeatMask::for_train("T1234", emu).shows(FareSlot::Soft));
        assert!(SeatMask::for_train("X1", emu).shows(FareSlot::Hard));
        // 旧判定会把 K/T 当普速，拿 0x0001 去查硬座位——动车掩码里不该有这一位。
        assert!(!SeatMask::for_train("K1234", 0x0001).shows(FareSlot::Hard));
        // 普速新字头 V/N 仍按旧位读。
        assert!(SeatMask::for_train("V1234", 0x0001).shows(FareSlot::Hard));
        assert!(SeatMask::for_train("N1234", 0x0002).shows(FareSlot::Soft));
    }

    /// D 字头 CR200J（如 D14）：掩码 44 混用动车座席位 32 与普速卧铺位 4 / 8，
    /// 硬卧不能被当成只有 64 而隐藏。
    #[test]
    fn d_prefix_hard_sleeper_accepts_legacy_mask_bit() {
        let mask = SeatMask::for_train("D14", 44);
        assert!(mask.shows(FareSlot::Hard));
        assert!(!mask.shows(FareSlot::Soft));
        assert!(mask.shows(FareSlot::HardSleeper));
        assert!(mask.shows(FareSlot::SoftSleeper));

        // 普通动车组（二等 + 一等）仍没有卧铺列。
        let emu = SeatMask::for_train("D3041", 48);
        assert!(!emu.shows(FareSlot::HardSleeper));
        assert!(!emu.shows(FareSlot::SoftSleeper));

        // 实际在线数据：D14 的二等座 / 硬卧 / 软卧都要列出来。
        let row = offer_row(
            "D14",
            &[
                (SeatClass::Yw, 4120),
                (SeatClass::Rw, 5220),
                (SeatClass::Ze, 2750),
            ],
            &[
                (SeatClass::Yw, "有"),
                (SeatClass::Rw, "16"),
                (SeatClass::Ze, "有"),
            ],
        );
        let details = online_seat_details(&row, "D14", 44, Locale::ZhCn);
        assert_eq!(
            details
                .iter()
                .map(|detail| detail.label.as_str())
                .collect::<Vec<_>>(),
            vec!["二等座", "硬卧", "软卧"]
        );
        assert_eq!(details[1].price.as_deref(), Some("￥412"));
        assert_eq!(details[1].ticket.as_deref(), Some("有票"));
    }
}
