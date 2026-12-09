//! 12306 公开接口查询：站站票价、车次搜索与在线时刻表。
//!（余票 / 详细票价待完成）
//!
//! 本层只负责网络与 DTO，`lltdb` 保持只读离线。
//! GUI / CLI 拿到 [`PriceBoard`] 后自行决定是否覆盖本地票价表；车次搜索与在线时刻表
//! （[`Client::timetable`]）只在离线库里没有这趟车时才用，拿到后也不写库。
//!
//! ```no_run
//! use jiff::civil::Date;
//! use lltnet::{Client, Config, StationCodes};
//!
//! let mut stations = StationCodes::default();
//! stations.insert("北京南", "VNP");
//! stations.insert("上海虹桥", "AOH");
//! let client = Client::new(Config::default(), stations);
//! let board = client
//!     .prices("北京南", "上海虹桥", Date::new(2026, 12, 3).unwrap())
//!     .unwrap();
//! for train in board.trains {
//!     println!("{} {:?}", train.code, train.price_yuan(lltnet::SeatClass::Ze));
//! }
//! ```
//!
//! 模块：
//!
//! | 模块 | 作用 |
//! |---|---|
//! | [`fare`] | 公开票价接口的响应模型、纯解析函数 |
//! | [`train`] | 车次搜索 / 在线时刻表的响应模型、纯解析函数 |
//! | [`seat`] | 席别代码 → 站站表四列的映射 |
//! | [`station`] | 站名 → 电报码（内存表 / `station_name.js`） |
//! | [`cache`] | 带 TTL 的内存缓存 |
//!)
//! 暂未包含：详细票价 `leftTicket/queryTicketPrice`、余票查询、Cookie 会话。

#![warn(missing_docs)]

pub mod cache;
pub mod error;
pub mod fare;
mod http;
pub mod seat;
pub mod station;
pub mod train;

use std::time::Duration;

use jiff::civil::Date;

pub use cache::TtlCache;
pub use error::{Error, Result};
pub use fare::{OnlineTrain, PriceBoard, format_tenths, parse_public_prices, parse_tenths};
pub use seat::{FareSlot, SeatClass};
pub use station::{StationCodes, parse_station_js};
pub use train::{
    OnlineStop, TrainMatch, TrainTimetable, parse_train_search, parse_train_timetable,
};

/// 在线查询配置。
#[derive(Clone, Debug)]
pub struct Config {
    /// 12306 根地址（不含 `/otn`）。
    pub base_url: String,
    /// 请求的 `User-Agent`。
    pub user_agent: String,
    /// 单次请求的总超时。
    pub timeout: Duration,
    /// `purpose_codes`，成人票为 `ADULT`。
    pub purpose_codes: String,
    /// 车次搜索接口的完整 URL（在 `search.12306.cn` 上，和 `base_url` 不同域）。
    pub train_search_url: String,
    /// 网络失败 / 非 200 时的额外重试次数。
    pub retries: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            base_url: "https://kyfw.12306.cn".to_owned(),
            user_agent: concat!("llt/", env!("CARGO_PKG_VERSION")).to_owned(),
            timeout: Duration::from_secs(15),
            purpose_codes: "ADULT".to_owned(),
            train_search_url: "https://search.12306.cn/search/v1/train/search".to_owned(),
            retries: 1,
        }
    }
}

/// 在线查询客户端。
pub struct Client {
    agent: ureq::Agent,
    config: Config,
    stations: StationCodes,
}

impl Client {
    /// 用给定配置和车站表创建客户端。
    pub fn new(config: Config, stations: StationCodes) -> Self {
        let agent = http::agent(&config);
        Self {
            agent,
            config,
            stations,
        }
    }

    /// 用默认配置创建（车站表为空，需要之后再填）。
    pub fn with_config(config: Config) -> Self {
        Self::new(config, StationCodes::default())
    }

    /// 当前配置。
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// 当前车站表。
    pub fn stations(&self) -> &StationCodes {
        &self.stations
    }

    /// 替换车站表。
    pub fn set_stations(&mut self, stations: StationCodes) {
        self.stations = stations;
    }

    /// 查询两个站名之间的公开票价。
    pub fn prices(&self, from: &str, to: &str, date: Date) -> Result<PriceBoard> {
        let from_code = self.stations.resolve(from)?;
        let to_code = self.stations.resolve(to)?;
        self.public_prices(from_code, to_code, date)
    }

    /// 查询两个电报码之间的公开票价（站名解析交给调用方）。
    pub fn public_prices(
        &self,
        from_telecode: &str,
        to_telecode: &str,
        date: Date,
    ) -> Result<PriceBoard> {
        if from_telecode.is_empty() || to_telecode.is_empty() {
            return Err(Error::Config("车站电报码不能为空".to_owned()));
        }
        let date = date.to_string();
        let base = self.config.base_url.trim_end_matches('/');
        let url = format!("{base}/otn/leftTicketPrice/queryAllPublicPrice");
        let referer = format!("{base}/otn/leftTicket/init");
        let params = [
            ("leftTicketDTO.train_date", date.as_str()),
            ("leftTicketDTO.from_station", from_telecode),
            ("leftTicketDTO.to_station", to_telecode),
            ("purpose_codes", self.config.purpose_codes.as_str()),
        ];

        let mut last_error = None;
        for _ in 0..=self.config.retries {
            match http::get(&self.agent, &url, &params, &referer) {
                Ok((200, body)) => return parse_public_prices(&body),
                Ok((status, _)) => last_error = Some(Error::Status(status)),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::Http("请求未执行".to_owned())))
    }

    /// 按车次号 + 日期查在线时刻表（搜索 + `queryTrainInfo` 两步）。
    ///
    /// 车次号写错、当日不开行、网络失败都会返回错误——界面据此回落成「没有这趟车」。
    pub fn timetable(&self, code: &str, date: Date) -> Result<TrainTimetable> {
        let hit = self.search_train(code, date)?;
        self.timetable_by_train_no(&hit.train_no, date)
    }

    /// 车次号 → 12306 内部车次号。
    pub fn search_train(&self, code: &str, date: Date) -> Result<TrainMatch> {
        let url = self.config.train_search_url.clone();
        let referer = format!(
            "{}/otn/leftTicket/init",
            self.config.base_url.trim_end_matches('/')
        );
        let day = format!(
            "{:04}{:02}{:02}",
            date.year(),
            u8::try_from(date.month()).unwrap_or(1),
            u8::try_from(date.day()).unwrap_or(1)
        );
        let body = self.get_text(&url, &[("keyword", code.trim()), ("date", &day)], &referer)?;
        parse_train_search(&body, code)
    }

    /// 用 12306 内部车次号拉整趟停站。
    pub fn timetable_by_train_no(&self, train_no: &str, date: Date) -> Result<TrainTimetable> {
        if train_no.trim().is_empty() {
            return Err(Error::Config("车次号不能为空".to_owned()));
        }
        let base = self.config.base_url.trim_end_matches('/');
        let url = format!("{base}/otn/queryTrainInfo/query");
        let referer = format!("{base}/otn/leftTicket/init");
        let day = date.to_string();
        let body = self.get_text(
            &url,
            &[
                ("leftTicketDTO.train_no", train_no.trim()),
                ("leftTicketDTO.train_date", &day),
                ("rand_code", ""),
            ],
            &referer,
        )?;
        let mut timetable = parse_train_timetable(&body)?;
        timetable.train_no = train_no.to_owned();
        Ok(timetable)
    }

    /// 带重试的 GET：`2xx` 才算成功，响应体原样返回。
    fn get_text(&self, url: &str, params: &[(&str, &str)], referer: &str) -> Result<String> {
        let mut last_error = None;
        for _ in 0..=self.config.retries {
            match http::get(&self.agent, url, params, referer) {
                Ok((status, body)) if (200..300).contains(&status) => return Ok(body),
                Ok((status, _)) => last_error = Some(Error::Status(status)),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::Http("请求未执行".to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_points_at_12306() {
        let config = Config::default();
        assert_eq!(config.base_url, "https://kyfw.12306.cn");
        assert_eq!(
            config.train_search_url,
            "https://search.12306.cn/search/v1/train/search"
        );
        assert_eq!(config.purpose_codes, "ADULT");
        assert_eq!(config.retries, 1);
    }

    #[test]
    fn prices_requires_station_codes() {
        let client = Client::with_config(Config::default());
        let error = client
            .prices("北京南", "上海虹桥", Date::new(2026, 12, 3).unwrap())
            .unwrap_err();
        assert!(matches!(error, Error::NoTelecode(_)));
    }

    #[test]
    fn dates_are_iso_strings() {
        assert_eq!(Date::new(2026, 12, 3).unwrap().to_string(), "2026-12-03");
    }

    #[test]
    #[ignore = "需要访问 12306，手动运行 cargo test -p lltnet -- --ignored"]
    fn fetches_live_public_prices() {
        let client = Client::with_config(Config::default());
        let board = client
            .public_prices("VNP", "AOH", Date::new(2026, 12, 5).unwrap())
            .unwrap();
        assert!(!board.trains.is_empty(), "北京南 → 上海虹桥 应该有车");
        let train = board.find("G1").expect("样本里应有 G1");
        // 公开票价接口只保证价格；余票字段可能为空（余票走另一支接口）。
        assert!(train.price_tenths(SeatClass::Ze).is_some());
    }

    #[test]
    fn timetable_requires_a_train_number() {
        let client = Client::with_config(Config::default());
        let error = client
            .timetable_by_train_no("  ", Date::new(2026, 12, 10).unwrap())
            .unwrap_err();
        assert!(matches!(error, Error::Config(_)));
    }

    #[test]
    #[ignore = "需要访问 12306，手动运行 cargo test -p lltnet -- --ignored"]
    fn fetches_live_timetable() {
        // V3472 只在 12-10 起开行，12-09 当天接口返回空（正是「当日不开行」那条分支）。
        let client = Client::with_config(Config::default());
        let timetable = client
            .timetable("V3472", Date::new(2026, 12, 10).unwrap())
            .unwrap();
        assert_eq!(
            timetable.first().map(|stop| stop.station.as_str()),
            Some("杭州")
        );
        assert_eq!(
            timetable.last().map(|stop| stop.station.as_str()),
            Some("连云港东")
        );
        assert!(timetable.stops.len() > 10, "V3472 有 14 站");
        let error = client
            .timetable("V3472", Date::new(2026, 12, 9).unwrap())
            .unwrap_err();
        assert!(
            matches!(error, Error::Api(_)),
            "当天不开行要报无时刻表：{error}"
        );
    }
}
