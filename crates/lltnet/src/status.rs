//! 12306 列车状态（`index12306/queryTrainStatus`）的响应模型与解析。
//!
//! 车次时刻表接口只给停站，不判断当天开不开；列车状态接口才返回
//! 「列车正常开行」/「列车运输组织调整，本日不开行」这类文案。
//! 这一层只做「JSON → 枚举」，不发请求；HTTP 在 [`crate::Client`]。

use serde_json::Value;

use crate::error::{Error, Result};

/// 12306 返回的列车状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrainStatus {
    /// 列车正常开行。
    Running,
    /// 列车运输组织调整、停运，或接口明确说查不到这趟车。
    NotRunning,
    /// 接口给了别的文案，无法判断。
    Unknown(String),
}

impl TrainStatus {
    /// 是否正常开行。
    pub fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    /// 是否明确不开行。
    pub fn is_not_running(&self) -> bool {
        matches!(self, Self::NotRunning)
    }

    /// 接口原始文案（`Running` / `NotRunning` 也返回对应的标准文案）。
    pub fn message(&self) -> &str {
        match self {
            Self::Running => "列车正常开行。",
            Self::NotRunning => "列车运输组织调整，本日不开行。",
            Self::Unknown(message) => message,
        }
    }
}

/// 解析列车状态接口的响应体。
///
/// 正常响应形如 `{"status":true,"httpstatus":200,"data":{"result":"Y","data":"…"}}`。
/// `未查到该车次` 也归为 [`TrainStatus::NotRunning`]：在线查询模式下这表示
/// 12306 当日没有这趟车，界面应把它当不开行处理。
pub fn parse_train_status(body: &str) -> Result<TrainStatus> {
    let root: Value = serde_json::from_str(body)?;
    let http_status = root
        .get("httpstatus")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    if http_status != 0 && http_status != 200 {
        return Err(Error::Api(api_message(&root)));
    }
    if root.get("status").and_then(Value::as_bool) == Some(false) {
        return Err(Error::Api(api_message(&root)));
    }
    let message = root
        .get("data")
        .and_then(|data| data.get("data").or(Some(data)))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if message.is_empty() {
        return Ok(TrainStatus::Unknown("接口未返回列车状态".to_owned()));
    }
    if message.contains("正常开行") {
        return Ok(TrainStatus::Running);
    }
    if message.contains("不开行")
        || message.contains("停运")
        || message.contains("未查到该车次")
        || message.contains("未查询到该车次")
    {
        return Ok(TrainStatus::NotRunning);
    }
    Ok(TrainStatus::Unknown(message.to_owned()))
}

/// 接口的 `message` / `messages` 统一取成一句话。
fn api_message(value: &Value) -> String {
    for key in ["message", "messages"] {
        let Some(message) = value.get(key) else {
            continue;
        };
        match message {
            Value::String(text) if !text.trim().is_empty() => return text.clone(),
            Value::Array(items) => {
                let joined = items
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("");
                if !joined.trim().is_empty() {
                    return joined;
                }
            }
            _ => {}
        }
    }
    "接口未返回列车状态".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_running_and_not_running() {
        let body =
            r#"{"status":true,"httpstatus":200,"data":{"result":"Y","data":"列车正常开行。"}}"#;
        assert_eq!(parse_train_status(body).unwrap(), TrainStatus::Running);
        let body = r#"{"status":true,"httpstatus":200,"data":{"result":"Y","data":"列车运输组织调整，本日不开行。"}}"#;
        assert_eq!(parse_train_status(body).unwrap(), TrainStatus::NotRunning);
        let body =
            r#"{"status":true,"httpstatus":200,"data":{"result":"Y","data":"未查到该车次。"}}"#;
        assert_eq!(parse_train_status(body).unwrap(), TrainStatus::NotRunning);
        let body =
            r#"{"status":true,"httpstatus":200,"data":{"result":"Y","data":"未查询到该车次。"}}"#;
        assert_eq!(parse_train_status(body).unwrap(), TrainStatus::NotRunning);
    }

    #[test]
    fn keeps_unknown_messages_and_reports_errors() {
        let body = r#"{"status":true,"httpstatus":200,"data":{"result":"Y","data":"其他状态"}}"#;
        assert_eq!(
            parse_train_status(body).unwrap(),
            TrainStatus::Unknown("其他状态".to_owned())
        );
        let error =
            parse_train_status(r#"{"status":false,"messages":["系统忙","请稍后"]}"#).unwrap_err();
        assert!(format!("{error}").contains("系统忙请稍后"));
        let error = parse_train_status(r#"{"status":true,"httpstatus":500}"#).unwrap_err();
        assert!(format!("{error}").contains("接口未返回列车状态"));
    }
}
