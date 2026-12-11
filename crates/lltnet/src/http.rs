//! HTTP 细节：组装 `ureq` Agent、公共请求头、GET / POST 文本响应。

use ureq::ResponseExt;

use crate::Config;
use crate::error::{Error, Result};

/// 一次请求的结果：状态码、响应体、`Set-Cookie` 原始值。
pub(crate) struct Fetched {
    pub(crate) status: u16,
    pub(crate) body: String,
    pub(crate) set_cookies: Vec<String>,
    /// 跟完重定向后的最终地址。
    ///
    /// 12306 不卖某一天时会 302 到 `mormhweb/logFiles/error.html`，得靠它认出来
    /// （见 `Client` 里的 `html_error`）。
    pub(crate) uri: String,
}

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
    let fetched = get_with(agent, url, params, referer, &[])?;
    Ok((fetched.status, fetched.body))
}

/// 发一个 GET，额外带 `headers`，并保留响应里的 `Set-Cookie`。
pub(crate) fn get_with(
    agent: &ureq::Agent,
    url: &str,
    params: &[(&str, &str)],
    referer: &str,
    headers: &[(&str, &str)],
) -> Result<Fetched> {
    let mut request = agent
        .get(url)
        .header("Accept", "*/*")
        .header("Referer", referer)
        .header("Origin", "https://kyfw.12306.cn")
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Cache-Control", "no-cache")
        .header("Pragma", "no-cache");
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    for (key, value) in params {
        request = request.query(*key, *value);
    }
    finish(request.call())
}

/// 发一个 `application/x-www-form-urlencoded` POST，并保留 `Set-Cookie`。
pub(crate) fn post_form(
    agent: &ureq::Agent,
    url: &str,
    params: &[(&str, &str)],
    referer: &str,
    origin: &str,
) -> Result<Fetched> {
    let request = agent
        .post(url)
        .header("Accept", "*/*")
        .header("Referer", referer)
        .header("Origin", origin)
        .header("X-Requested-With", "XMLHttpRequest")
        .header("Cache-Control", "no-cache")
        .header("Pragma", "no-cache");
    finish(request.send_form(params.iter().copied()))
}

fn finish(
    response: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<Fetched> {
    let mut response = response.map_err(|error| Error::Http(error.to_string()))?;
    let status = response.status().as_u16();
    let uri = response.get_uri().to_string();
    let set_cookies = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_owned)
        .collect();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|error| Error::Http(error.to_string()))?;
    Ok(Fetched {
        status,
        body,
        set_cookies,
        uri,
    })
}
