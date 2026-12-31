//! 车次页在输入停下来后，向 12306 自动查这趟车的在线时刻表。
//!
//! 联网前先校验输入格式：0 或 1 个字母加至少一位数字（如 `G1` / `54`），不合规不查。
//! 不再等「本地一条都没搜到」才查；本地有结果时照样在后台查，界面仍优先展示本地结果，
//! 在线结果在本地未命中时整表展示，也留给在线详情直接使用。一次只查一个车次，
//! 换车次 / 换日期即作废在途结果；输入还要打字时先按 [`DEBOUNCE`] 等一手，
//! 不然每敲一个字母都会发一次请求。
//!
//! 拿到的是 12306 的时刻表：站名、到点、开点、跨天、车型。没有里程 / 站台 / 票价，
//! 所以这份结果只画一张停站表，不写库、也不顶替本地数据。

use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use eframe::egui;
use jiff::civil::Date;
use lltnet::TrainTimetable;

/// 输入停下来多久才发请求（车次号是一边打字一边查的）。
const DEBOUNCE: Duration = Duration::from_millis(450);

/// 输入是不是合规的车次号：0 或 1 个字母加至少一位数字。
///
/// 传入的应是去掉空白、全角转半角并转大写后的车次号（见 `normalize_code`）。
pub fn is_valid_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    let digits = match bytes.split_first() {
        Some((first, rest)) if first.is_ascii_alphabetic() => rest,
        Some(_) => bytes,
        None => return false,
    };
    !digits.is_empty() && digits.iter().all(u8::is_ascii_digit)
}

/// 一次查询的条件：车次号 + 查询日期。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// 车次号（已转大写，见 [`Key::new`]）。
    pub code: String,
    /// 车次页选的日期。
    pub date: Date,
}

impl Key {
    /// 车次号统一大写再去比：界面上存的就是大写，这里再兜一次手指打的小写。
    pub fn new(code: &str, date: Date) -> Self {
        Self {
            code: code.trim().to_ascii_uppercase(),
            date,
        }
    }

    fn matches(&self, code: &str, date: Date) -> bool {
        self.date == date && self.code.eq_ignore_ascii_case(code.trim())
    }
}

/// 在线车次查询失败：网络层错误保留分类，本地故障已经按当时语言给出文案。
pub enum LookupError {
    /// `lltnet` 返回的可本地化错误。
    Net(lltnet::Error),
    /// 本地故障（worker 退出等）。
    Local(String),
}

impl LookupError {
    /// 按当前界面语言给出文案。
    pub fn message(&self, locale: llt_i18n::Locale) -> String {
        match self {
            Self::Net(error) => error.message(locale),
            Self::Local(message) => message.clone(),
        }
    }
}

/// 某个查询条件当前的在线状态。
pub enum State<'a> {
    /// 没在查这个条件（本地已命中，或还没轮到它）。
    Idle,
    /// 防抖等待中或请求在途。
    Loading,
    /// 拿到了在线时刻表。
    Ready(&'a TrainTimetable),
    /// 查询失败（网络错误、12306 没有这趟车、当日不开行都是这一档）。
    Failed(&'a LookupError),
}

struct Pending {
    key: Key,
    /// 什么时候开始等防抖；`None` = 立刻发（「重试」用）。
    since: Option<Instant>,
}

struct Job {
    generation: u64,
    key: Key,
}

struct Msg {
    generation: u64,
    key: Key,
    result: Result<TrainTimetable, LookupError>,
}

/// 车次在线兜底：单 worker + 单结果。
#[derive(Default)]
pub struct TrainLookup {
    tx: Option<Sender<Job>>,
    rx: Option<Receiver<Msg>>,
    generation: u64,
    /// 已经发出去的那个条件（`None` = 没在查）。
    asked: Option<Key>,
    /// 等防抖的条件。
    pending: Option<Pending>,
    /// `asked` 的结果；条件一换就清掉，避免把上一趟车的时刻表挂在新车次上。
    result: Option<Result<TrainTimetable, LookupError>>,
}

impl TrainLookup {
    /// 换库 / 关库：停掉 worker，清空全部状态。
    pub fn reset(&mut self) {
        self.tx = None;
        self.rx = None;
        self.asked = None;
        self.pending = None;
        self.result = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// 本地命中了 / 输入清空了：放弃在途查询，下一次 `sync` 重新开始。
    pub fn cancel(&mut self) {
        if self.asked.is_none() && self.pending.is_none() && self.result.is_none() {
            return;
        }
        self.asked = None;
        self.pending = None;
        self.result = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// 失败后重试：同一条件立刻再发一次。
    pub fn retry(&mut self) {
        let Some(key) = self.asked.take() else { return };
        self.result = None;
        self.pending = Some(Pending { key, since: None });
    }

    /// 每帧调一次（只在本地没命中时）：条件变了就重新排队，防抖到了就发出去。
    pub fn sync(&mut self, ctx: &egui::Context, code: &str, date: Date) {
        self.sync_inner(ctx, code, date, true);
    }

    /// 立刻查这个条件，不等输入防抖。
    ///
    /// 给「点开在线详情」用：车次号是一边打字一边查的，才需要等一手；点行 / 回车
    /// 打开一趟车是明确意图，再等 450 ms 只是让详情页多白一帧。
    pub fn sync_now(&mut self, ctx: &egui::Context, code: &str, date: Date) {
        self.sync_inner(ctx, code, date, false);
    }

    fn sync_inner(&mut self, ctx: &egui::Context, code: &str, date: Date, debounce: bool) {
        let key = Key::new(code, date);
        if !is_valid_code(&key.code) {
            self.cancel();
            return;
        }
        // 已经在查 / 已经查过这个条件：不用再排队。
        if self.asked.as_ref() == Some(&key) {
            self.pending = None;
            return;
        }
        // 换了条件：在途结果作废（`generation` 变了就丢掉），防抖从头开始。
        if !self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.key == key)
        {
            self.generation = self.generation.wrapping_add(1);
            self.asked = None;
            self.result = None;
            self.pending = Some(Pending {
                key: key.clone(),
                since: Some(Instant::now()),
            });
        }
        // `sync_now` 顺带把已经在排队的这一条也提到队首：先按防抖排的队，
        // 用户接着点了行，不该还等剩下的那几百毫秒。
        if !debounce && let Some(pending) = &mut self.pending {
            pending.since = None;
        }
        let due = match self.pending.as_ref().and_then(|pending| pending.since) {
            Some(since) => since.elapsed() >= DEBOUNCE,
            None => true,
        };
        if !due {
            // 本地有结果时界面不画「正在查询」，必须自己约下一次重绘，
            // 否则停下输入后没有事件，防抖到点也不会发请求。
            if let Some(since) = self.pending.as_ref().and_then(|pending| pending.since) {
                ctx.request_repaint_after(DEBOUNCE.saturating_sub(since.elapsed()));
            }
            return;
        }

        self.pending = None;
        if self.tx.is_none() {
            self.start_worker(ctx);
        }
        let generation = self.generation;
        let sent = self.tx.as_ref().is_some_and(|tx| {
            tx.send(Job {
                generation,
                key: key.clone(),
            })
            .is_ok()
        });
        if sent {
            self.asked = Some(key);
        } else {
            self.tx = None;
            self.rx = None;
            self.asked = Some(key);
            self.result = Some(Err(LookupError::Local(
                crate::i18n::tr(ctx, llt_i18n::Key::TrainOnlineWorkerExited).to_owned(),
            )));
        }
    }

    /// 每帧收 worker 的结果。
    pub fn poll(&mut self) {
        // 先把接收端取出来：`accept` 要 `&mut self`，借住 `self.rx` 不放就改不动。
        let Some(rx) = self.rx.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(msg) => self.accept(msg.generation, msg.key, msg.result),
                Err(TryRecvError::Empty) => {
                    self.rx = Some(rx);
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.tx = None;
                    break;
                }
            }
        }
    }

    /// 收一条结果：世代或条件对不上就丢掉（用户在等的已经不是它了）。
    fn accept(&mut self, generation: u64, key: Key, result: Result<TrainTimetable, LookupError>) {
        if generation != self.generation {
            return;
        }
        if self.asked.as_ref() != Some(&key) {
            return;
        }
        self.result = Some(result);
    }

    /// 某个查询条件当前的在线状态。
    pub fn state(&self, code: &str, date: Date) -> State<'_> {
        if self
            .pending
            .as_ref()
            .is_some_and(|p| p.key.matches(code, date))
            || self
                .asked
                .as_ref()
                .is_some_and(|key| key.matches(code, date))
        {
            return match &self.result {
                Some(Ok(timetable)) => State::Ready(timetable),
                Some(Err(error)) => State::Failed(error),
                None => State::Loading,
            };
        }
        State::Idle
    }

    fn start_worker(&mut self, ctx: &egui::Context) {
        let (job_tx, job_rx) = channel::<Job>();
        let (msg_tx, msg_rx) = channel::<Msg>();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut config = lltnet::Config::default();
            // 本地调试 / 镜像：与在线查询共用同一个环境变量（搜索接口在另一个域上，
            // 一并指向镜像，mock 只要多提供一条 `/search/v1/train/search`）。
            if let Ok(base) = std::env::var("LLT_ONLINE_BASE") {
                let base = base.trim_end_matches('/').to_owned();
                config.train_search_url = format!("{base}/search/v1/train/search");
                config.base_url = base;
            }
            let client = lltnet::Client::with_config(config);
            while let Ok(job) = job_rx.recv() {
                let result = client
                    .timetable(&job.key.code, job.key.date)
                    .map_err(LookupError::Net);
                if msg_tx
                    .send(Msg {
                        generation: job.generation,
                        key: job.key,
                        result,
                    })
                    .is_err()
                {
                    break;
                }
                ctx.request_repaint();
            }
        });
        self.tx = Some(job_tx);
        self.rx = Some(msg_rx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lltnet::OnlineStop;

    fn key() -> Key {
        Key::new("v3472", Date::new(2026, 12, 10).unwrap())
    }

    fn timetable() -> TrainTimetable {
        TrainTimetable {
            train_no: "56000V347200".to_owned(),
            class_name: "快速".to_owned(),
            stops: vec![OnlineStop {
                station: "杭州".to_owned(),
                code: "V3472".to_owned(),
                depart: Some("19:09".to_owned()),
                day: 1,
                ..Default::default()
            }],
        }
    }

    #[test]
    fn key_uppercases_the_train_number() {
        assert_eq!(key().code, "V3472");
        assert!(key().matches("V3472", Date::new(2026, 12, 10).unwrap()));
        assert!(!key().matches("V3472", Date::new(2026, 12, 11).unwrap()));
    }

    #[test]
    fn valid_code_is_optional_letter_plus_digits() {
        for code in ["G1", "D1234", "54", "K54", "T902"] {
            assert!(is_valid_code(code), "{code} 应当是合规车次号");
        }
        for code in ["", "G", "G1A", "1G", "AB12", "G1/2", "G-1", "车1"] {
            assert!(!is_valid_code(code), "{code} 不应当通过校验");
        }
    }

    #[test]
    fn invalid_code_never_reaches_the_worker() {
        let ctx = egui::Context::default();
        let mut lookup = TrainLookup::default();
        let (job_tx, job_rx) = channel::<Job>();
        let (_msg_tx, msg_rx) = channel::<Msg>();
        lookup.tx = Some(job_tx);
        lookup.rx = Some(msg_rx);

        for code in ["G", "G1A", "AB12"] {
            lookup.sync_now(&ctx, code, key().date);
            assert!(
                job_rx.try_recv().is_err(),
                "不合规的 {code} 不应发出在线查询"
            );
            assert!(matches!(lookup.state(code, key().date), State::Idle));
        }
    }

    #[test]
    fn idle_before_asking() {
        let lookup = TrainLookup::default();
        assert!(matches!(
            lookup.state("V3472", Date::new(2026, 12, 10).unwrap()),
            State::Idle
        ));
    }

    #[test]
    fn result_only_shows_for_the_asked_key() {
        let mut lookup = TrainLookup::default();
        let asked = key();
        lookup.asked = Some(asked.clone());
        lookup.accept(0, asked, Ok(timetable()));
        match lookup.state("V3472", Date::new(2026, 12, 10).unwrap()) {
            State::Ready(timetable) => assert_eq!(timetable.stops[0].station, "杭州"),
            _ => panic!("当前条件应该拿到在线时刻表"),
        }
        // 换一天就是另一个条件：上一趟车的结果不能挂上来。
        assert!(matches!(
            lookup.state("V3472", Date::new(2026, 12, 11).unwrap()),
            State::Idle
        ));
        // 换车次同理。
        assert!(matches!(
            lookup.state("V3473", Date::new(2026, 12, 10).unwrap()),
            State::Idle
        ));
    }

    #[test]
    fn stale_generation_is_dropped() {
        let mut lookup = TrainLookup::default();
        let asked = key();
        lookup.asked = Some(asked.clone());
        lookup.accept(7, asked, Ok(timetable()));
        assert!(matches!(
            lookup.state("V3472", Date::new(2026, 12, 10).unwrap()),
            State::Loading
        ));
    }

    #[test]
    fn failed_lookup_keeps_the_reason() {
        let mut lookup = TrainLookup::default();
        let asked = key();
        lookup.asked = Some(asked.clone());
        lookup.accept(
            0,
            asked,
            Err(LookupError::Net(lltnet::Error::Api(
                "12306 昨日没有".to_owned(),
            ))),
        );
        match lookup.state("V3472", Date::new(2026, 12, 10).unwrap()) {
            State::Failed(error) => {
                assert!(error.message(llt_i18n::Locale::ZhCn).contains("12306"));
            }
            _ => panic!("失败要留在界面上（下面给重试）"),
        }
        // 「重试」把条件挪回队列，结果清空，下一次 `sync` 立刻发。
        lookup.retry();
        assert!(matches!(
            lookup.state("V3472", Date::new(2026, 12, 10).unwrap()),
            State::Loading
        ));
        assert!(lookup.pending.as_ref().is_some_and(|p| p.since.is_none()));
    }

    #[test]
    fn cancel_drops_everything() {
        let mut lookup = TrainLookup::default();
        let asked = key();
        lookup.asked = Some(asked.clone());
        lookup.accept(0, asked, Ok(timetable()));
        lookup.cancel();
        assert!(matches!(
            lookup.state("V3472", Date::new(2026, 12, 10).unwrap()),
            State::Idle
        ));
        // 清空后再来一次同样的条件不能直接显示旧结果。
        assert!(lookup.result.is_none());
    }

    /// 点开在线详情不能等车次页那 450 ms 输入防抖。
    ///
    /// 换成测试自己的通道：能看见「发出去了没有」，也不会真起线程联网。
    /// 先按 `sync`（还在防抖）排上，再 `sync_now`，同一条应当当场发出去。
    #[test]
    fn opening_a_detail_does_not_wait_for_debounce() {
        let ctx = egui::Context::default();
        let mut lookup = TrainLookup::default();
        let (job_tx, job_rx) = channel::<Job>();
        let (_msg_tx, msg_rx) = channel::<Msg>();
        lookup.tx = Some(job_tx);
        lookup.rx = Some(msg_rx);

        lookup.sync(&ctx, "v3472", key().date);
        assert!(job_rx.try_recv().is_err(), "防抖没到就发出去了");
        assert!(matches!(lookup.state("V3472", key().date), State::Loading));

        lookup.sync_now(&ctx, "v3472", key().date);
        let job = job_rx.try_recv().expect("`sync_now` 应当当场发出");
        assert_eq!(job.key, key());
        // 已经发出去的不再重复发（详情页每帧都会 sync 一次）。
        lookup.sync_now(&ctx, "v3472", key().date);
        assert!(job_rx.try_recv().is_err(), "同一个条件发了两遍");
    }
}
