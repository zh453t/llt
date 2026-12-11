//! 在线查询的错误类型。

use std::fmt;

use serde_json::Value;

/// 在线查询结果。
pub type Result<T> = std::result::Result<T, Error>;

/// 在线查询可能失败的原因。
#[derive(Debug)]
pub enum Error {
    /// 请求参数不完整，例如缺少车站电报码。
    Config(String),
    /// 网络层失败（连接、超时、TLS、读取响应体等）。
    Http(String),
    /// HTTP 状态码不是 2xx（接口本身仍可能用 JSON 说明原因）。
    Status(u16),
    /// 接口返回了 `httpstatus != 200` 或 `message` / `messages`。
    Api(String),
    /// JSON 结构不符合预期，或价格字段无法解析。
    Parse(String),
    /// 站名没有对应的电报码。
    NoTelecode(String),
    /// 12306 拒绝了这个查询，常见于查询日期超出预售期（也可能是请求被拦）。
    ///
    /// 这类失败重发同样的条件也不会有结果，见 [`Error::deterministic`]。
    Rejected(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(message) => write!(f, "在线查询配置错误：{message}"),
            Self::Http(message) => write!(f, "在线查询网络错误：{message}"),
            Self::Status(status) => write!(f, "在线查询返回 HTTP {status}"),
            Self::Api(message) => write!(f, "在线查询接口错误：{message}"),
            Self::Parse(message) => write!(f, "在线查询数据解析失败：{message}"),
            Self::NoTelecode(station) => write!(f, "找不到车站「{station}」的电报码"),
            Self::Rejected(reason) => write!(f, "在线查询被拒绝：{reason}"),
        }
    }
}

impl Error {
    /// 同样的条件再发一次也不会有结果（配置错、站名没电报码、12306 拒绝查询）。
    ///
    /// 界面据此不做自动重试，只留手动「重试」：对确定性失败反复请求只会白打 12306，
    /// 还会把「这个日期查不到」刷成「接口坏了」。
    pub fn deterministic(&self) -> bool {
        matches!(
            self,
            Self::Config(_) | Self::NoTelecode(_) | Self::Rejected(_)
        )
    }
}

impl std::error::Error for Error {}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Parse(error.to_string())
    }
}

/// 接口用 `message` / `messages` / `validateMessages` / `errorMsg` 说明原因时取成一句话，
/// 没有就返回 `fallback`。
///
/// 余票、时刻表、细分票价三个接口的说明字段名不一样（还有只出现在其中两个上的），
/// 取法统一在这里，几个解析模块只负责传自己的兜底文案。
pub(crate) fn api_message(value: &Value, fallback: &str) -> String {
    api_message_opt(value).unwrap_or_else(|| fallback.to_owned())
}

/// 同 [`api_message`]，但没有说明时返回 `None`，由调用方决定兜底文案。
pub(crate) fn api_message_opt(value: &Value) -> Option<String> {
    for key in ["message", "messages", "validateMessages", "errorMsg"] {
        let Some(message) = value.get(key) else {
            continue;
        };
        match message {
            Value::String(text) if !text.trim().is_empty() => {
                return Some(text.trim().to_owned());
            }
            Value::Array(items) => {
                let joined = items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .concat();
                if !joined.trim().is_empty() {
                    return Some(joined.trim().to_owned());
                }
            }
            _ => {}
        }
    }
    None
}
