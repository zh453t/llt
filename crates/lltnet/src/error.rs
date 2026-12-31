//! 在线查询的错误类型。

use std::fmt;

use llt_i18n::{Key, Locale, text};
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
        f.write_str(&self.message(Locale::ZhCn))
    }
}

impl Error {
    /// 按语言给出用户可见的错误文案。
    ///
    /// 内层的 `message` / `reason` 来自 12306 原文或规范中文兜底，外层前缀走 `LibError*` 模板。
    pub fn message(&self, locale: Locale) -> String {
        match self {
            Self::Config(message) => {
                text(Key::LibErrorConfig, locale).replace("{message}", message)
            }
            Self::Http(message) => text(Key::LibErrorHttp, locale).replace("{message}", message),
            Self::Status(status) => {
                text(Key::LibErrorStatus, locale).replace("{status}", &status.to_string())
            }
            Self::Api(message) => text(Key::LibErrorApi, locale).replace("{message}", message),
            Self::Parse(message) => text(Key::LibErrorParse, locale).replace("{message}", message),
            Self::NoTelecode(station) => text(Key::LibErrorNoTelecode, locale)
                .replace("{station}", llt_i18n::data::place(locale, station)),
            Self::Rejected(reason) => {
                text(Key::LibErrorRejected, locale).replace("{reason}", reason)
            }
        }
    }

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
