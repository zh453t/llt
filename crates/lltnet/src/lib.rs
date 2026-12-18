//! 12306 公开接口查询：站站余票、单车次细分票价、车次搜索与在线时刻表。
//!
//! 本层只负责网络与 DTO，`lltdb` 保持只读离线；调用方拿到结果后自行决定怎么展示、
//! 要不要覆盖本地数据，这里既不写库也不缓存查询结果。
//!
//! 用到的接口（全部匿名只读，不需要登录态）：
//!
//! | 接口 | 用途 | 入口 |
//! |---|---|---|
//! | `otn/leftTicket/init` | 取余票查询路径（`CLeftTicketUrl`）与匿名 Cookie | [`Client::tickets_by_telecode`] |
//! | `otn/leftTicket/query*` | 余票 + 各席别参考价（`yp_info_new`） | [`Client::tickets_by_telecode`] |
//! | `otn/leftTicket/queryTicketPrice` | 单车次分段细分票价（带折扣） | [`Client::train_prices`] |
//! | `otn/queryTrainInfo/query` | 在线时刻表（经停站） | [`Client::timetable_by_train_no`] |
//! | `search/v1/train/search` | 车次号 → 内部 `train_no` | [`Client::search_train`] |
//! | `index12306/queryTrainStatus` | 当天是否开行 | [`Client::train_status`] |
//!
//! 每组接口都有一对入口：按站名 / 车次号的那个自己查车站电报码，带 `*_by_*` 后缀的
//! 那个把解析交给调用方。
//!
//! ```no_run
//! use jiff::civil::Date;
//! use lltnet::{Client, Config, SeatClass, StationCodes};
//!
//! let mut stations = StationCodes::default();
//! stations.insert("北京南", "VNP");
//! stations.insert("上海虹桥", "AOH");
//! let client = Client::new(Config::default(), stations);
//! let date = Date::new(2026, 12, 3).unwrap();
//!
//! let board = client.tickets("北京南", "上海虹桥", date).unwrap();
//! for train in &board.trains {
//!     println!(
//!         "{} 二等座 {:?} {:?}",
//!         train.code,
//!         train.availability(SeatClass::Ze),
//!         train.price_yuan(SeatClass::Ze),
//!     );
//! }
//!
//! // `yp_info_new` 没给价时，按车次再取一次细分票价（带折扣）。
//! if let Some(train) = board.find("G1") {
//!     if train.price_tenths(SeatClass::Ze).is_none() {
//!         let prices = client.train_prices(train, date).unwrap();
//!         println!("细分票价：{:?}", prices.price_yuan(SeatClass::Ze));
//!     }
//! }
//! ```
//!
//! 模块：
//!
//! | 模块 | 作用 |
//! |---|---|
//! | [`ticket`] | 余票接口的响应模型、字段下标、`yp_info_new` 价格解析 |
//! | [`price`] | 单车次细分票价、价格单位换算（角 ↔ 元） |
//! | [`train`] | 车次搜索 / 在线时刻表，本地车次号与 12306 的对齐 |
//! | [`status`] | 列车状态（正常开行 / 本日不开行）的响应模型 |
//! | [`seat`] | 席别、席别代码、站站表四列的映射 |
//! | [`station`] | 站名 → 电报码（内存表 / `station_name.js`） |
//! | [`error`] | 错误分类（哪些重发也没用） |
//! | [`cache`] | 带 TTL 的内存缓存 |
//!
//! 暂未包含：中转换乘（`lcquery/queryG`）、登录态 / 候补 / 下单。

#![warn(missing_docs)]

pub mod cache;
pub mod error;
mod http;
pub mod price;
pub mod seat;
pub mod station;
pub mod status;
pub mod ticket;
pub mod train;

use std::time::Duration;

use jiff::civil::Date;

pub use cache::TtlCache;
pub use error::{Error, Result};
pub use price::{TrainPrices, format_tenths, parse_tenths, parse_train_prices};
pub use seat::{FareSlot, SeatClass};
pub use station::{StationCodes, parse_station_js};
pub use status::{TrainStatus, parse_train_status};
pub use ticket::{
    OnlineTicket, TicketAvailability, TicketBoard, parse_left_ticket_path, parse_left_tickets,
    parse_rotated_ticket_path, parse_yp_info_new,
};
pub use train::{
    OnlineStop, TrainMatch, TrainTimetable, parse_clock, parse_duration, parse_train_search,
    parse_train_timetable, query_code,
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

    /// 查询两个站名之间的实时余票。
    pub fn tickets(&self, from: &str, to: &str, date: Date) -> Result<TicketBoard> {
        let from_code = self.stations.resolve(from)?;
        let to_code = self.stations.resolve(to)?;
        self.tickets_by_telecode(from_code, to_code, date)
    }

    /// 查询两个电报码之间的实时余票（站名解析交给调用方）。
    ///
    /// 余票接口的 URL 后缀（`queryG` / `queryZ` / …）会变，所以先访问
    /// `leftTicket/init`：从页面里取 [`parse_left_ticket_path`]，顺手把响应里的
    /// Cookie 带给查询接口。常规一次查询两个请求，不缓存登录态。
    ///
    /// 页面和接口不同步时（页面还是旧后缀、接口已经切到新的），响应里只有一条
    /// `c_url` 提示；这种情况下按 [`parse_rotated_ticket_path`] 再跟一次，只跟一次。
    pub fn tickets_by_telecode(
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
        let first = parse_left_tickets(&response.body);
        let Err(error) = first else {
            return first;
        };
        // 只在「原路径解析不了 + 12306 指明了新路径」时跟一次，别白白多打一个请求。
        let Some(rotated) = rotated_follow_up(&path, &response.body) else {
            return Err(error);
        };
        let url = format!("{base}/otn/{rotated}");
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
        let day = compact_date(date);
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

    /// 按车次号 + 日期查在线时刻表（搜索 + `queryTrainInfo` 两步）。
    ///
    /// 车次号写错、当日不开行、网络失败都会返回错误——界面据此回落成「没有这趟车」。
    pub fn timetable(&self, code: &str, date: Date) -> Result<TrainTimetable> {
        let hit = self.search_train(code, date)?;
        self.timetable_by_train_no(&hit.train_no, date)
    }

    /// 单车次的分段细分票价（`leftTicket/queryTicketPrice`，带折扣）。
    ///
    /// 直接用余票结果里的一行当参数（`train_no` / 上下列车序号 / `seat_types` 都在
    /// [`OnlineTicket`] 里）。它和 `yp_info_new` 是两份数据：这里按**查询区间**给价，
    /// 也能拿到 `yp_info_new` 空着的车次；用 [`OnlineTicket::merge_prices`] 补缺不覆盖。
    /// 当天不开行 / 区间不存在时接口回空表（[`TrainPrices::is_empty`]），不算错误。
    pub fn train_prices(&self, ticket: &OnlineTicket, date: Date) -> Result<TrainPrices> {
        self.train_prices_by(
            &ticket.train_no,
            &ticket.from_station_no,
            &ticket.to_station_no,
            &ticket.seat_types,
            date,
        )
    }

    /// 已经拿到内部车次号与上下车序号时的原始入口（参数取自余票接口的一行）。
    pub fn train_prices_by(
        &self,
        train_no: &str,
        from_station_no: &str,
        to_station_no: &str,
        seat_types: &str,
        date: Date,
    ) -> Result<TrainPrices> {
        let train_no = train_no.trim();
        if train_no.is_empty() {
            return Err(Error::Config("内部车次号不能为空".to_owned()));
        }
        let from_station_no = from_station_no.trim();
        let to_station_no = to_station_no.trim();
        if from_station_no.is_empty() || to_station_no.is_empty() {
            return Err(Error::Config("上 / 下车站序号不能为空".to_owned()));
        }
        // `seat_types` 是接口侧的「哪些席别需要报价」，缺了它就只回空表。
        let seat_types = seat_types.trim();
        if seat_types.is_empty() {
            return Err(Error::Config("可售席别代码不能为空".to_owned()));
        }
        let base = self.config.base_url.trim_end_matches('/');
        let url = format!("{base}/otn/leftTicket/queryTicketPrice");
        let referer = format!("{base}/otn/leftTicket/init");
        let day = date.to_string();
        let body = self.get_text(
            &url,
            &[
                ("train_no", train_no),
                ("from_station_no", from_station_no),
                ("to_station_no", to_station_no),
                ("seat_types", seat_types),
                ("train_date", day.as_str()),
            ],
            &referer,
        )?;
        let mut prices = parse_train_prices(&body)?;
        if prices.train_no.is_empty() {
            prices.train_no = train_no.to_owned();
        }
        Ok(prices)
    }

    /// 车次号 → 12306 内部车次号。
    pub fn search_train(&self, code: &str, date: Date) -> Result<TrainMatch> {
        let url = self.config.train_search_url.clone();
        let referer = format!(
            "{}/otn/leftTicket/init",
            self.config.base_url.trim_end_matches('/')
        );
        let day = compact_date(date);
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

/// 余票响应里的 `c_url` 与当前用的路径不同，才算「接口换路径了」。
///
/// 只跟一次：换完之后不管有没有数据都交给调用方，避免新旧路径回环地把请求一直发下去。
fn rotated_follow_up(current_path: &str, body: &str) -> Option<String> {
    let rotated = parse_rotated_ticket_path(body)?;
    (rotated != current_path).then_some(rotated)
}

/// 接口用的紧凑日期 `yyyymmdd`（车次搜索 / 列车状态这两个接口要这个形状）。
fn compact_date(date: Date) -> String {
    format!(
        "{:04}{:02}{:02}",
        date.year(),
        u8::try_from(date.month()).unwrap_or(1),
        u8::try_from(date.day()).unwrap_or(1)
    )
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
        "12306 返回了网页而不是接口数据，查询路径可能已变化".to_owned(),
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

    /// 用回环 mock 服务走完 `tickets_by_telecode` 的 init → query 两次请求，
    /// 证明整条 HTTP / 解析链路不联网也能测（真实 12306 只在 ignored 用例里连）。
    #[test]
    fn tickets_use_local_mock_server() {
        use std::io::Read as _;
        use std::net::TcpListener;
        use std::thread;

        let listener = TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
        let addr = listener.local_addr().expect("取 mock 地址");

        let mut fields = vec![""; 59];
        fields[0] = "secret";
        fields[1] = "预订";
        fields[2] = "24000000G10L";
        fields[3] = "G1";
        fields[4] = "VNP";
        fields[5] = "AOH";
        fields[6] = "VNP";
        fields[7] = "AOH";
        fields[8] = "06:30";
        fields[9] = "11:24";
        fields[10] = "04:54";
        fields[11] = "Y";
        fields[12] = "yp";
        fields[13] = "20261212";
        fields[16] = "01";
        fields[17] = "07";
        fields[30] = "有";
        fields[39] = "9199500000M100500021O059800021O059803000";
        let row = fields.join("|");
        let query_body = format!(
            r#"{{"httpstatus":200,"status":true,"data":{{"result":["{row}"],"map":{{"VNP":"北京南","AOH":"上海虹桥"}}}}}}"#
        );
        let init_body = "var CLeftTicketUrl = 'leftTicket/queryG';";

        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("接受 mock 连接");
                let mut request = Vec::new();
                let mut chunk = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut chunk).expect("读 mock 请求");
                    if count == 0 {
                        break;
                    }
                    request.extend_from_slice(&chunk[..count]);
                }
                let request = String::from_utf8_lossy(&request);
                let is_init = request.starts_with("GET /otn/leftTicket/init");
                respond_mock(
                    &mut stream,
                    if is_init {
                        init_body
                    } else {
                        query_body.as_str()
                    },
                    is_init,
                );
            }
        });

        let client = Client::with_config(Config {
            base_url: format!("http://{addr}"),
            timeout: Duration::from_secs(5),
            retries: 0,
            ..Config::default()
        });
        let board = client
            .tickets_by_telecode("VNP", "AOH", Date::new(2026, 12, 12).unwrap())
            .expect("mock 响应应能解析");
        let train = board.find("G1").expect("mock 里应有 G1");
        assert_eq!(train.from_station_name, "北京南");
        assert_eq!(train.to_station_name, "上海虹桥");
        assert_eq!(
            train.availability(SeatClass::Ze),
            TicketAvailability::Available
        );
        assert_eq!(train.price_tenths(SeatClass::Ze), Some(5980));
        server.join().expect("mock 服务线程应正常结束");
    }

    /// 给回环 mock 写一条最小的 HTTP/1.1 响应（`Connection: close`，每请求一条连接）。
    fn respond_mock(stream: &mut std::net::TcpStream, body: &str, set_cookie: bool) {
        use std::io::Write as _;

        let cookie = if set_cookie {
            "Set-Cookie: mock=1; Path=/; HttpOnly\r\n"
        } else {
            ""
        };
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
            body.len(),
            cookie,
            body
        );
        stream.write_all(response.as_bytes()).expect("写 mock 响应");
    }

    #[test]
    fn dates_are_iso_strings() {
        assert_eq!(Date::new(2026, 12, 3).unwrap().to_string(), "2026-12-03");
        // 车次搜索 / 列车状态要 `yyyymmdd`，月份天数要补零。
        assert_eq!(compact_date(Date::new(2026, 1, 5).unwrap()), "20260105");
        assert_eq!(compact_date(Date::new(2026, 12, 3).unwrap()), "20261203");
    }

    #[test]
    fn tickets_requires_station_codes() {
        let client = Client::with_config(Config::default());
        let error = client
            .tickets("北京南", "上海虹桥", Date::new(2026, 12, 3).unwrap())
            .unwrap_err();
        assert!(matches!(error, Error::NoTelecode(_)));
    }

    /// 细分票价的四个参数缺一个都不发请求（缺 `seat_types` 时接口只回空表，白打一次）。
    #[test]
    fn train_prices_requires_query_parameters() {
        let client = Client::with_config(Config::default());
        let date = Date::new(2026, 12, 3).unwrap();
        for (train_no, from_no, to_no, seat_types) in [
            ("", "01", "07", "OM9"),
            ("24000000G10L", "", "07", "OM9"),
            ("24000000G10L", "01", "", "OM9"),
            ("24000000G10L", "01", "07", ""),
        ] {
            let error = client
                .train_prices_by(train_no, from_no, to_no, seat_types, date)
                .unwrap_err();
            assert!(matches!(error, Error::Config(_)), "{error}");
        }
    }

    /// 换路径只跟一次：`c_url` 跟当前路径一样时不要重发，避免两条旧路径来回打。
    #[test]
    fn rotated_path_only_follows_a_different_route() {
        let body = r#"{"c_url":"leftTicket/queryZ","status":false,"messages":[]}"#;
        assert_eq!(
            rotated_follow_up("leftTicket/queryG", body).as_deref(),
            Some("leftTicket/queryZ")
        );
        assert_eq!(rotated_follow_up("leftTicket/queryZ", body), None);
        // 正常响应里没 c_url，不该多打一个请求。
        assert_eq!(
            rotated_follow_up(
                "leftTicket/queryG",
                r#"{"httpstatus":200,"status":true,"data":{"result":[]}}"#
            ),
            None
        );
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
    fn fetches_live_tickets() {
        let client = Client::with_config(Config::default());
        let board = client
            .tickets_by_telecode("VNP", "AOH", Date::new(2026, 12, 12).unwrap())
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

    /// 细分票价要能直接从余票的一行拿到参数（`train_no` / 序号 / `seat_types`）。
    #[test]
    #[ignore = "需要访问 12306，手动运行 cargo test -p lltnet -- --ignored"]
    fn fetches_live_train_prices() {
        let client = Client::with_config(Config::default());
        let date = Date::new(2026, 12, 12).unwrap();
        let board = client.tickets_by_telecode("VNP", "AOH", date).unwrap();
        let train = board.find("G1").expect("样本里应有 G1");
        let prices = client.train_prices(train, date).unwrap();
        assert_eq!(prices.train_no, train.train_no);
        assert!(!prices.is_empty(), "G1 应该能拿到二等座价");
        let tenths = prices.price_tenths(SeatClass::Ze).expect("二等座应该有价");
        // 区间相同，两份数据只差折扣口径，不应该差出量级。
        if let Some(from_ticket) = train.price_tenths(SeatClass::Ze) {
            assert!((tenths - from_ticket).abs() <= from_ticket / 5);
        }
        // 往余票行里补价：已经有的席别不覆盖。
        let mut merged = train.clone();
        let before = merged.price_tenths(SeatClass::Ze);
        merged.merge_prices(&prices);
        assert_eq!(merged.price_tenths(SeatClass::Ze), before);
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
