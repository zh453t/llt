//! HTTP 细节：组装 `ureq` Agent、公共请求头、GET 文本响应。

use crate::Config;
use crate::error::{Error, Result};

/// 按配置组装 Agent（超时、UA、HTTP 状态码不自动当错误）。
pub(crate) fn agent(config: &Config) -> ureq::Agent {
    let agent_config = ureq::Agent::config_builder()
        .timeout_global(Some(config.timeout))
        .http_status_as_error(false)
        .user_agent(config.user_agent.clone())
        .build();
    ureq::Agent::new_with_config(agent_config)
}

/// 发一个 GET，返回 `(HTTP 状态码, UTF-8 响应体)`。
pub(crate) fn get(
    agent: &ureq::Agent,
    url: &str,
    params: &[(&str, &str)],
    referer: &str,
) -> Result<(u16, String)> {
    let mut request = agent
        .get(url)
        .header("Accept", "*/*")
        .header("Referer", referer)
        .header("Origin", "https://kyfw.12306.cn")
        .header("X-Requested-With", "XMLHttpRequest")
        .header(
            "Content-Type",
            "application/x-www-form-urlencoded; charset=UTF-8",
        )
        .header("Cache-Control", "no-cache")
        .header("Pragma", "no-cache");
    for (key, value) in params {
        request = request.query(*key, *value);
    }
    let mut response = request
        .call()
        .map_err(|error| Error::Http(error.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|error| Error::Http(error.to_string()))?;
    Ok((status, body))
}
