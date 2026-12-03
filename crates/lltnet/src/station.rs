//! 站名 → 电报码。当前提供内存表和 12306 `station_name.js` 的解析，
//! 数据来源（本地库 / 在线车站表）由调用方决定。

use std::collections::HashMap;

use crate::error::{Error, Result};

/// 站名到电报码的映射。
#[derive(Debug, Clone, Default)]
pub struct StationCodes {
    codes: HashMap<String, String>,
}

impl StationCodes {
    /// 插入一条映射；同名后写覆盖前写。
    pub fn insert(&mut self, name: impl Into<String>, code: impl Into<String>) {
        self.codes.insert(name.into(), code.into());
    }

    /// 按站名精确查电报码。
    pub fn get(&self, name: &str) -> Option<&str> {
        self.codes.get(name).map(String::as_str)
    }

    /// 按站名查电报码，查不到时返回 [`Error::NoTelecode`]。
    pub fn resolve(&self, name: &str) -> Result<&str> {
        self.get(name)
            .ok_or_else(|| Error::NoTelecode(name.to_owned()))
    }

    /// 已收录的站名数。
    pub fn len(&self) -> usize {
        self.codes.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.codes.is_empty()
    }
}

impl FromIterator<(String, String)> for StationCodes {
    fn from_iter<T: IntoIterator<Item = (String, String)>>(iter: T) -> Self {
        let mut stations = Self::default();
        for (name, code) in iter {
            stations.insert(name, code);
        }
        stations
    }
}

/// 解析 12306 的 `station_name.js`。
///
/// 每条记录的格式是 `@简拼|中文名|电报码|拼音|简拼|序号`，条与条之间用 `@` 分隔；
/// 只取中文名和电报码。
pub fn parse_station_js(text: &str) -> StationCodes {
    let mut stations = StationCodes::default();
    for record in text.split('@') {
        let mut fields = record.split('|');
        let _short = fields.next();
        let Some(name) = fields.next() else {
            continue;
        };
        let Some(code) = fields.next() else {
            continue;
        };
        if !name.is_empty() && !code.is_empty() {
            stations.insert(name, code);
        }
    }
    stations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_station_codes() {
        let mut stations = StationCodes::default();
        stations.insert("北京南", "VNP");
        assert_eq!(stations.resolve("北京南").unwrap(), "VNP");
        assert!(matches!(
            stations.resolve("不存在"),
            Err(Error::NoTelecode(_))
        ));
    }

    #[test]
    fn parses_station_js() {
        let js = "var station_names ='@bjb|北京北|VAP|beijingbei|bjb|0@vnp|北京南|VNP|beijingnan|vnp|1@shh|上海虹桥|AOH|shanghaihongqiao|shh|2';";
        let stations = parse_station_js(js);
        assert_eq!(stations.len(), 3);
        assert_eq!(stations.get("北京北"), Some("VAP"));
        assert_eq!(stations.get("北京南"), Some("VNP"));
        assert_eq!(stations.get("上海虹桥"), Some("AOH"));
    }
}
