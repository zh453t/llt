//! 搜索历史记录（按查询页分组，最近优先，落盘在 `llt-gui.json` 的 `history` 段）。
//!
//! 只记「用户确认过的有效查询」，不记逐键输入：车次记规范化后的大写车次号，
//! 车站记解析成功的站名 / 城市名，站站记一对已解析的 `(出发, 到达)`。
//! 每页最多 [`HISTORY_LIMIT`] 条，重复查询提到最前面，避免列表无限膨胀。

use llt_i18n::Locale;
use serde::{Deserialize, Serialize};

/// 每个查询页保留的历史条数。
pub const HISTORY_LIMIT: usize = 10;
/// 单条历史的最大字符数（与配置里的查询词上限一致，防止手改配置把界面撑坏）。
pub const MAX_HISTORY_CHARS: usize = 32;

/// 站站历史里的一对出发 / 到达站。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct OdQuery {
    pub from: String,
    pub to: String,
}

impl OdQuery {
    /// 列表里怎么显示这一条：`北京南 → 上海虹桥`（`locale` 是数据语言）。
    ///
    /// 分隔符 `→` 三语通用；内部存的始终是 canonical 中文站名，只在这里替换显示。
    pub fn label(&self, locale: Locale) -> String {
        format!(
            "{} → {}",
            llt_i18n::data::place(locale, &self.from),
            llt_i18n::data::place(locale, &self.to)
        )
    }
}

/// 三个查询页各自的最近查询，下标 0 是最新的一条。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct History {
    pub train: Vec<String>,
    pub station: Vec<String>,
    pub od: Vec<OdQuery>,
}

impl History {
    /// 当前一共有几条历史（设置页里显示用）。
    pub fn len(&self) -> usize {
        self.train.len() + self.station.len() + self.od.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 记一条车次查询；返回历史是否发生变化。
    pub fn push_train(&mut self, code: &str) -> bool {
        let code = clean(code, true);
        if code.is_empty() {
            return false;
        }
        push_unique(&mut self.train, code)
    }

    /// 记一条车站查询；返回历史是否发生变化。
    pub fn push_station(&mut self, name: &str) -> bool {
        let name = clean(name, false);
        if name.is_empty() {
            return false;
        }
        push_unique(&mut self.station, name)
    }

    /// 记一条站站查询；返回历史是否发生变化。
    pub fn push_od(&mut self, from: &str, to: &str) -> bool {
        let from = clean(from, false);
        let to = clean(to, false);
        if from.is_empty() || to.is_empty() || from == to {
            return false;
        }
        push_unique(&mut self.od, OdQuery { from, to })
    }

    /// 清空全部历史。
    pub fn clear(&mut self) {
        self.train.clear();
        self.station.clear();
        self.od.clear();
    }

    /// 读配置后的清洗：去空白、截断、去重、限长，保持最新优先的顺序。
    ///
    /// 手改过配置或旧版本写进了重复项都不该让下拉列表变得又长又乱。
    pub fn sanitize(&mut self) {
        sanitize_list(&mut self.train, true);
        sanitize_list(&mut self.station, false);
        self.od.retain_mut(|entry| {
            entry.from = clean(&entry.from, false);
            entry.to = clean(&entry.to, false);
            !entry.from.is_empty() && !entry.to.is_empty() && entry.from != entry.to
        });
        let mut seen = Vec::new();
        self.od.retain(|entry| {
            if seen.contains(entry) {
                false
            } else {
                seen.push(entry.clone());
                true
            }
        });
        self.od.truncate(HISTORY_LIMIT);
    }
}

/// 文本归一化：全角空格去首尾，车次号转大写并去内部空白；超出上限截断。
fn clean(text: &str, code: bool) -> String {
    let text = text.trim();
    let text = if code {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect::<String>()
    } else {
        text.to_owned()
    };
    text.chars().take(MAX_HISTORY_CHARS).collect()
}

/// 去重并把已有项提到最前，再按 [`HISTORY_LIMIT`] 截断。
fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) -> bool {
    if let Some(pos) = list.iter().position(|old| *old == item) {
        if pos == 0 {
            return false;
        }
        let existing = list.remove(pos);
        list.insert(0, existing);
        return true;
    }
    list.insert(0, item);
    list.truncate(HISTORY_LIMIT);
    true
}

fn sanitize_list(list: &mut Vec<String>, code: bool) {
    let mut seen = Vec::new();
    list.retain(|raw| {
        let cleaned = clean(raw, code);
        if cleaned.is_empty() || seen.contains(&cleaned) {
            false
        } else {
            seen.push(cleaned);
            true
        }
    });
    for (slot, cleaned) in list.iter_mut().zip(seen) {
        *slot = cleaned;
    }
    list.truncate(HISTORY_LIMIT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn most_recent_first_and_deduplicated() {
        let mut history = History::default();
        assert!(history.push_train("g1"));
        assert!(history.push_train("G53"));
        assert!(history.push_train("g1"));
        assert_eq!(history.train, ["G1", "G53"]);
        // 最新那条重复查询不再产生变化。
        assert!(!history.push_train("G1"));
    }

    #[test]
    fn history_is_bounded_and_drops_empty() {
        let mut history = History::default();
        assert!(!history.push_train("   "));
        assert!(!history.push_station(" "));
        assert!(!history.push_od("北京", "  "));
        assert!(!history.push_od("北京", "北京"));
        for i in 0..HISTORY_LIMIT + 5 {
            assert!(history.push_station(&format!("站{i}")));
        }
        assert_eq!(history.station.len(), HISTORY_LIMIT);
        assert_eq!(history.station[0], format!("站{}", HISTORY_LIMIT + 4));
        assert_eq!(history.station[HISTORY_LIMIT - 1], "站5", "最旧的应被挤掉");
    }

    #[test]
    fn od_pairs_keep_direction_and_numeric_prefix() {
        let mut history = History::default();
        assert!(history.push_od(" 北京南 ", "上海虹桥"));
        assert!(history.push_od("上海虹桥", "北京南"));
        // 再查一次反向：不是新项，但顺序变了，要提到最前。
        assert!(history.push_od("北京南", "上海虹桥"));
        assert!(!history.push_od("北京南", "上海虹桥"));
        assert_eq!(history.od.len(), 2);
        assert_eq!(history.od[0].label(Locale::ZhCn), "北京南 → 上海虹桥");
        assert_eq!(history.od[1].label(Locale::ZhCn), "上海虹桥 → 北京南");
        // 切数据语言只改显示，不改变历史里存的 canonical 站名。
        assert_eq!(
            history.od[0].label(Locale::En),
            "Beijing South → Shanghai Hongqiao"
        );
        assert_eq!(history.od[0].from, "北京南");
        assert_eq!(history.od[0].to, "上海虹桥");
    }

    #[test]
    fn sanitize_cleans_hand_edited_config() {
        let mut history = History {
            train: vec![" g 1 ".to_owned(), "G1".to_owned(), "".to_owned()],
            station: vec![
                "北京".to_owned(),
                " 北京 ".to_owned(),
                "x".repeat(MAX_HISTORY_CHARS + 9),
            ],
            od: vec![
                OdQuery {
                    from: "北京".to_owned(),
                    to: "上海".to_owned(),
                },
                OdQuery {
                    from: " 北京 ".to_owned(),
                    to: "上海".to_owned(),
                },
                OdQuery {
                    from: "重复".to_owned(),
                    to: "重复".to_owned(),
                },
            ],
        };
        history.sanitize();
        assert_eq!(history.train, ["G1"]);
        assert_eq!(history.station.len(), 2);
        assert_eq!(history.station[1].chars().count(), MAX_HISTORY_CHARS);
        assert_eq!(history.od.len(), 1);
        assert_eq!(history.len(), 4);

        history.clear();
        assert!(history.is_empty());
    }
}
