//! 路路通在线查询：12306 公开票价接口（余票 / 详细票价后续再扩）。
//!
//! 这一层只负责网络与 DTO，不碰 GUI，也不写数据库；`lltdb` 保持只读离线。
//! GUI / CLI 拿到 [`PriceBoard`] 后自行决定是否覆盖本地票价表。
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

use std::time::Duration;

use jiff::civil::Date;

pub use cache::TtlCache;
pub use error::{Error, Result};
pub use fare::{OnlineTrain, PriceBoard, format_tenths, parse_public_prices, parse_tenths};
pub use seat::{FareSlot, SeatClass};
pub use station::{StationCodes, parse_station_js};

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_points_at_12306() {
        let config = Config::default();
        assert_eq!(config.base_url, "https://kyfw.12306.cn");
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
}
