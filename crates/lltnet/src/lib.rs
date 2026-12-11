//! 12306 公开接口查询：站站票价、余票、车次搜索与在线时刻表。
//!
//! 本层只负责网络与 DTO，`lltdb` 保持只读离线。
//! GUI / CLI 拿到 [`PriceBoard`] 后自行决定是否覆盖本地票价表；[`TicketBoard`]
//! 是实时余票（每次查询先访问 `leftTicket/init` 拿查询路径与 Cookie）；车次搜索与
//! 在线时刻表（[`Client::timetable`]）只在离线库里没有这趟车时才用，拿到后也不写库。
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
//! | [`ticket`] | 余票接口的响应模型、`yp_info_new` 价格解析 |
//! | [`status`] | 列车状态（正常开行 / 本日不开行）的响应模型 |
//! | [`train`] | 车次搜索 / 在线时刻表的响应模型、纯解析函数 |
//! | [`seat`] | 席别代码 → 站站表四列的映射 |
//! | [`station`] | 站名 → 电报码（内存表 / `station_name.js`） |
//! | [`cache`] | 带 TTL 的内存缓存 |
//!)
//! 暂未包含：详细票价 `leftTicket/queryTicketPrice`、登录态 / 下单。

#![warn(missing_docs)]

pub mod cache;
pub mod error;
pub mod fare;
mod http;
pub mod seat;
pub mod station;
pub mod status;
pub mod ticket;
pub mod train;

use std::time::Duration;

use jiff::civil::Date;

pub use cache::TtlCache;
pub use error::{Error, Result};
pub use fare::{OnlineTrain, PriceBoard, format_tenths, parse_public_prices, parse_tenths};
pub use seat::{FareSlot, SeatClass};
pub use station::{StationCodes, parse_station_js};
pub use status::{TrainStatus, parse_train_status};
pub use ticket::{
    OnlineTicket, TicketAvailability, TicketBoard, parse_left_ticket_path, parse_left_tickets,
    parse_yp_info_new,
};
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
    /// 列车状态接口的完整 URL（在 `www.12306.cn` 上，和 `base_url` 不同域）。
    pub train_status_url: String,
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
            train_status_url: "https://www.12306.cn/index/otn/index12306/queryTrainStatus"
                .to_owned(),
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

    /// 查询两个站名之间的实时余票。
    pub fn left_tickets(&self, from: &str, to: &str, date: Date) -> Result<TicketBoard> {
        let from_code = self.stations.resolve(from)?;
        let to_code = self.stations.resolve(to)?;
        self.left_tickets_by_telecode(from_code, to_code, date)
    }

    /// 查询两个电报码之间的实时余票（站名解析交给调用方）。
    ///
    /// 余票接口的 URL 后缀（`queryG` / `queryZ` / …）会变，所以先访问
    /// `leftTicket/init`：从页面里取 [`parse_left_ticket_path`]，顺手把响应里的
    /// Cookie 带给查询接口。一次查询固定两个请求，不缓存登录态。
    pub fn left_tickets_by_telecode(
        &self,
        from_telecode: &str,
        to_telecode: &str,
        date: Date,
    ) -> Result<TicketBoard> {
        if from_telecode.is_empty() || to_telecode.is_empty() {
            return Err(Error::Config("车站电报码不能为空".to_owned()));
        }
        let base = self.config.base_url.trim_end_matches('/');
        let init_url = format!("{base}/otn/leftTicket/init");
        let init = self.fetch(&init_url, &[], &init_url, &[])?;
        let path = parse_left_ticket_path(&init.body)?;
        let url = format!("{base}/otn/{path}");
        let cookie = cookie_header(&init.set_cookies);
        let date = date.to_string();
        let params = [
            ("leftTicketDTO.train_date", date.as_str()),
            ("leftTicketDTO.from_station", from_telecode),
            ("leftTicketDTO.to_station", to_telecode),
            ("purpose_codes", self.config.purpose_codes.as_str()),
        ];
        let headers: &[(&str, &str)] = if cookie.is_empty() {
            &[]
        } else {
            &[("Cookie", cookie.as_str())]
        };
        let response = self.fetch(&url, &params, &init_url, headers)?;
        if let Some(error) = html_error(&response) {
            return Err(error);
        }
        parse_left_tickets(&response.body)
    }

    /// 查列车状态（`index12306/queryTrainStatus`）：正常开行 / 本日不开行。
    ///
    /// 车次时刻表接口只给停站，不判断当天开不开；这个接口才返回
    /// 「列车运输组织调整，本日不开行」和「未查到该车次」这类状态。
    pub fn train_status(
        &self,
        code: &str,
        from: &str,
        to: &str,
        date: Date,
    ) -> Result<TrainStatus> {
        let from_code = self.stations.resolve(from)?;
        let to_code = self.stations.resolve(to)?;
        self.train_status_by_telecode(code, from_code, to_code, date)
    }

    /// 用发到站电报码查列车状态（站名解析交给调用方）。
    pub fn train_status_by_telecode(
        &self,
        code: &str,
        from_telecode: &str,
        to_telecode: &str,
        date: Date,
    ) -> Result<TrainStatus> {
        let code = code.trim();
        if code.is_empty() {
            return Err(Error::Config("车次号不能为空".to_owned()));
        }
        if from_telecode.is_empty() || to_telecode.is_empty() {
            return Err(Error::Config("车站电报码不能为空".to_owned()));
        }
        let day = format!(
            "{:04}{:02}{:02}",
            date.year(),
            u8::try_from(date.month()).unwrap_or(1),
            u8::try_from(date.day()).unwrap_or(1)
        );
        let url = self.config.train_status_url.clone();
        let referer = "https://www.12306.cn/index/view/infos/train-query-status.html";
        let body = self.post_text(
            &url,
            &[
                ("trainDate", day.as_str()),
                ("from", from_telecode),
                ("to", to_telecode),
                ("station_train_code", code),
            ],
            referer,
            "https://www.12306.cn",
        )?;
        parse_train_status(&body)
    }

    /// 按车次号 + 日期查在线时刻表（搜索 + `queryTrainInfo` 两步）。    ///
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

    /// 带重试的 GET：`2xx` 才算成功。
    fn get_text(&self, url: &str, params: &[(&str, &str)], referer: &str) -> Result<String> {
        let fetched = self.fetch(url, params, referer, &[])?;
        if let Some(error) = html_error(&fetched) {
            return Err(error);
        }
        Ok(fetched.body)
    }

    /// 带重试的 GET：返回状态码、响应体与 `Set-Cookie`。
    fn fetch(
        &self,
        url: &str,
        params: &[(&str, &str)],
        referer: &str,
        headers: &[(&str, &str)],
    ) -> Result<http::Fetched> {
        let mut last_error = None;
        for _ in 0..=self.config.retries {
            match http::get_with(&self.agent, url, params, referer, headers) {
                Ok(fetched) if (200..300).contains(&fetched.status) => return Ok(fetched),
                Ok(fetched) => last_error = Some(Error::Status(fetched.status)),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::Http("请求未执行".to_owned())))
    }

    /// 带重试的表单 POST，响应体原样返回。
    fn post_text(
        &self,
        url: &str,
        params: &[(&str, &str)],
        referer: &str,
        origin: &str,
    ) -> Result<String> {
        let mut last_error = None;
        for _ in 0..=self.config.retries {
            match http::post_form(&self.agent, url, params, referer, origin) {
                Ok(fetched) if (200..300).contains(&fetched.status) => {
                    if let Some(error) = html_error(&fetched) {
                        return Err(error);
                    }
                    return Ok(fetched.body);
                }
                Ok(fetched) => last_error = Some(Error::Status(fetched.status)),
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::Http("请求未执行".to_owned())))
    }
}

/// 12306 在「不卖这一天」时跳到的页面。
///
/// 余票、时刻表这些接口碰到查询日期超出预售期（也可能只是请求被拦）不是返回空结果，
/// 而是 302 到这个页面，正文是「网络可能存在问题，请您重试一下！」。
const REJECTION_PAGE: &str = "mormhweb/logFiles/error.html";

/// 响应体是网页时转换成错误：确实是 12306 那个拒绝页就报 [`Error::Rejected`]
/// （重发也没用），其它网页仍按「查询路径可能已变化」报 [`Error::Api`]。
///
/// 先看**最终地址**：拒绝页带 UTF-8 BOM（`\u{feff}<!DOCTYPE html>`），只凭「首字符是不是
/// `<`」会漏判，然后掉进 JSON parser 报一个莫名其妙的解析错。单看「是 HTML」也不够：
/// 页面改了、被风控拦下也是 HTML，那两种得让用户看到「接口可能变了」而不是「这个日期不卖」。
fn html_error(fetched: &http::Fetched) -> Option<Error> {
    if fetched.uri.contains(REJECTION_PAGE) {
        return Some(Error::Rejected(
            "查询日期可能超出预售期，或请求被 12306 拦下".to_owned(),
        ));
    }
    let body = fetched.body.trim_start_matches('\u{feff}').trim_start();
    if !body.starts_with('<') {
        return None;
    }
    Some(Error::Api(
        "12306 返回了网页而不是余票数据，查询路径可能已变化".to_owned(),
    ))
}

/// 把响应里的若干条 `Set-Cookie` 拼成一个 `Cookie` 请求头。
///
/// 只取每条的第一个 `name=value`，丢掉 `Path` / `Expires` 等属性；同名后写覆盖前写。
fn cookie_header(set_cookies: &[String]) -> String {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for raw in set_cookies {
        let Some(pair) = raw.split(';').next() else {
            continue;
        };
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        pairs.retain(|(existing, _)| existing != name);
        pairs.push((name.to_owned(), value.trim().to_owned()));
    }
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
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
        assert_eq!(
            config.train_status_url,
            "https://www.12306.cn/index/otn/index12306/queryTrainStatus"
        );
        assert_eq!(config.purpose_codes, "ADULT");
        assert_eq!(config.retries, 1);
    }

    /// 12306 的拒绝页要单独报「重发也没用」，不能当成「接口变了」。
    #[test]
    fn rejection_page_is_reported_as_deterministic() {
        let fetched = |uri: &str, body: &str| http::Fetched {
            status: 200,
            body: body.to_owned(),
            set_cookies: Vec::new(),
            uri: uri.to_owned(),
        };
        // 超出预售期：302 跟完重定向后落在这个页面上。它的正文带 UTF-8 BOM，
        // 旧代码先看「首字符是不是 `<`」会漏判，然后掉进 JSON parser。
        let error = html_error(&fetched(
            "https://www.12306.cn/mormhweb/logFiles/error.html",
            "\u{feff}<!DOCTYPE html><html>网络可能存在问题，请您重试一下！</html>",
        ))
        .expect("拒绝页就该给错误");
        assert!(matches!(error, Error::Rejected(_)), "{error:?}");
        assert!(error.deterministic(), "拒绝页重发也没用，不该自动重试");

        // 别的网页（接口改了 / 被风控拦下）保留原来的说法，仍然可以重试。
        let error = html_error(&fetched(
            "https://kyfw.12306.cn/otn/leftTicket/queryG",
            "<html>waf</html>",
        ))
        .expect("是网页就该给错误");
        assert!(matches!(error, Error::Api(_)), "{error:?}");
        assert!(!error.deterministic());

        // JSON 不是网页：交给 parser，不算这一档错误。
        assert!(
            html_error(&fetched(
                "https://kyfw.12306.cn/otn/queryG",
                "{\"data\":{}}"
            ))
            .is_none()
        );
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
    fn left_tickets_requires_station_codes() {
        let client = Client::with_config(Config::default());
        let error = client
            .left_tickets("北京南", "上海虹桥", Date::new(2026, 12, 3).unwrap())
            .unwrap_err();
        assert!(matches!(error, Error::NoTelecode(_)));
    }

    #[test]
    fn joins_set_cookie_headers() {
        let cookies = vec![
            "SF_cookie_2=abc; Path=/; HttpOnly".to_owned(),
            "BIGipServerotn=2880570378.3.0000; path=/".to_owned(),
            "SF_cookie_2=def; Path=/".to_owned(),
        ];
        assert_eq!(
            cookie_header(&cookies),
            "BIGipServerotn=2880570378.3.0000; SF_cookie_2=def"
        );
        assert_eq!(cookie_header(&[]), "");
    }

    #[test]
    #[ignore = "需要访问 12306，手动运行 cargo test -p lltnet -- --ignored"]
    fn fetches_live_left_tickets() {
        let client = Client::with_config(Config::default());
        let board = client
            .left_tickets_by_telecode("VNP", "AOH", Date::new(2026, 12, 12).unwrap())
            .unwrap();
        assert!(!board.trains.is_empty(), "北京南 → 上海虹桥 应该有车");
        let train = board.find("G1").expect("样本里应有 G1");
        assert_eq!(train.from_station_name, "北京南");
        assert_eq!(train.to_station_name, "上海虹桥");
        assert!(
            matches!(
                train.availability(SeatClass::Ze),
                TicketAvailability::Available | TicketAvailability::Count(_)
            ),
            "二等座应该有票：{:?}",
            train.count(SeatClass::Ze)
        );
        assert!(train.price_tenths(SeatClass::Ze).is_some());
    }

    #[test]
    #[ignore = "需要访问 12306，手动运行 cargo test -p lltnet -- --ignored"]
    fn fetches_live_train_status() {
        let mut stations = StationCodes::default();
        stations.insert("广州南", "IZQ");
        stations.insert("深圳北", "IOQ");
        stations.insert("北京南", "VNP");
        stations.insert("上海虹桥", "AOH");
        let client = Client::new(Config::default(), stations);
        let date = Date::new(2026, 12, 12).unwrap();
        assert_eq!(
            client
                .train_status("G6255", "广州南", "深圳北", date)
                .unwrap(),
            TrainStatus::NotRunning
        );
        assert_eq!(
            client
                .train_status("G1", "北京南", "上海虹桥", date)
                .unwrap(),
            TrainStatus::Running
        );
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
