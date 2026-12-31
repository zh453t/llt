//! 站名 / 同城组的本地化搜索索引。
//!
//! 所有匹配键仍是 canonical 中文原名；索引额外收录译名与别名（拼音 / 英文 / 日文 /
//! 电报码），让用户在任意数据语言下都能按本地化显示名、别名或电报码检索。
//! 返回结果始终是 canonical 站名 / 组名，界面只负责渲染时翻译。

use std::collections::HashMap;

use llt_i18n::Locale;
use llt_i18n::data::{normalize_search, place, place_search_terms};

use crate::{Db, text};

#[derive(Default)]
pub(crate) struct PlaceIndex {
    entries: Vec<PlaceEntry>,
}

struct PlaceEntry {
    name: String,
    is_station: bool,
    is_group: bool,
    variants: Vec<String>,
}

impl PlaceIndex {
    fn load(conn: &rusqlite::Connection) -> rusqlite::Result<Self> {
        let mut entries: HashMap<String, (bool, bool)> = HashMap::new();
        let mut stmt = conn.prepare("SELECT station FROM stations")?;
        for row in stmt.query_map([], |row| row.get::<_, String>(0))? {
            let station = row?;
            if !station.trim().is_empty() {
                entries.entry(station).or_insert((false, false)).0 = true;
            }
        }
        for sql in [
            "SELECT DISTINCT group_name FROM same_city_groups",
            "SELECT city FROM city_nodes",
        ] {
            let mut stmt = conn.prepare(sql)?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let name = text(row, 0)?;
                if !name.trim().is_empty() {
                    entries.entry(name).or_insert((false, false)).1 = true;
                }
            }
        }

        let mut telecodes: HashMap<String, String> = HashMap::new();
        for sql in [
            "SELECT station, tele_code FROM line_stations
             WHERE tele_code IS NOT NULL AND tele_code <> ''
             ORDER BY station, tele_code",
            "SELECT station, tele_code FROM tele_aliases
             WHERE tele_code IS NOT NULL AND tele_code <> ''
             ORDER BY station, tele_code",
        ] {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([], |row| Ok((text(row, 0)?, text(row, 1)?)))?;
            for row in rows {
                let (station, code) = row?;
                telecodes.entry(station).or_insert(code);
            }
        }

        let mut list: Vec<PlaceEntry> = entries
            .into_iter()
            .map(|(name, (is_station, is_group))| {
                let mut variants = place_search_terms(&name);
                if let Some(code) = telecodes.get(&name) {
                    let normalized = normalize_search(code);
                    if !normalized.is_empty() && !variants.contains(&normalized) {
                        variants.push(normalized);
                    }
                }
                PlaceEntry {
                    name,
                    is_station,
                    is_group,
                    variants,
                }
            })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { entries: list })
    }

    fn exact<'a>(
        &'a self,
        query: &str,
        locale: Locale,
        require_station: bool,
    ) -> Option<&'a PlaceEntry> {
        let needle = normalize_search(query);
        if needle.is_empty() {
            return None;
        }
        let mut hits: Vec<&PlaceEntry> = self
            .entries
            .iter()
            .filter(|entry| !require_station || entry.is_station)
            .filter(|entry| entry.variants.iter().any(|variant| variant == &needle))
            .collect();
        if hits.is_empty() {
            return None;
        }
        hits.sort_by_key(|entry| {
            let display_exact = normalize_search(place(locale, &entry.name)) == needle;
            (
                u8::from(!display_exact),
                u8::from(!entry.is_station),
                entry.name.chars().count(),
                entry.name.clone(),
            )
        });
        Some(hits[0])
    }

    fn suggest(
        &self,
        query: &str,
        locale: Locale,
        limit: usize,
        require_station: bool,
    ) -> Vec<String> {
        let needle = normalize_search(query);
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut hits: Vec<((u8, u8, usize), &str)> = Vec::new();
        for entry in &self.entries {
            if require_station && !entry.is_station {
                continue;
            }
            if !require_station && !entry.is_group {
                continue;
            }
            let Some(tier) = entry.variants.iter().find_map(|variant| {
                if variant == &needle {
                    Some(0)
                } else if variant.starts_with(&needle) {
                    Some(1)
                } else if variant.contains(&needle) {
                    Some(2)
                } else {
                    None
                }
            }) else {
                continue;
            };
            let display_exact = tier == 0 && normalize_search(place(locale, &entry.name)) == needle;
            let key = (tier, u8::from(!display_exact), entry.name.chars().count());
            hits.push((key, entry.name.as_str()));
        }
        hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));
        hits.into_iter()
            .take(limit)
            .map(|(_, name)| name.to_owned())
            .collect()
    }
}

impl Db {
    fn place_index(&self) -> &PlaceIndex {
        self.place_index
            .get_or_init(|| PlaceIndex::load(&self.conn).unwrap_or_default())
    }

    /// 按站名 / 别名 / 电报码精确解析成 canonical 站名；找不到或命中城市节点时返回 `None`。
    pub fn find_station_in(&self, query: &str) -> rusqlite::Result<Option<String>> {
        Ok(self
            .place_index()
            .exact(query, Locale::ZhCn, true)
            .map(|entry| entry.name.clone()))
    }

    /// 本地化站名候选（返回 canonical 站名）：匹配中文原名、当前 / 其他语言译名、别名与电报码。
    ///
    /// 排序沿用原 `station_suggestions` 的口径：精确 > 前缀 > 包含，再按字数与名字稳定排序；
    /// `locale` 只用于当前语言显示名精确命中的优先级。
    pub fn station_suggestions_in(
        &self,
        query: &str,
        locale: Locale,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        Ok(self.place_index().suggest(query, locale, limit, true))
    }

    /// 本地化同城组名候选（返回 canonical 组名 / 城市名）。
    pub fn city_suggestions_in(
        &self,
        query: &str,
        locale: Locale,
        limit: usize,
    ) -> rusqlite::Result<Vec<String>> {
        Ok(self.place_index().suggest(query, locale, limit, false))
    }

    /// 按站名 / 别名 / 城市名解析同城选择；返回的标题与成员仍是 canonical 中文原名。
    ///
    /// 输入支持中文原名、译名（如 `Beijing` / `Chengdu`）、别名与电报码；解析不到时按
    /// 现有 `same_city_selection` 精确匹配口径处理。
    pub fn same_city_selection_in(
        &self,
        query: &str,
        locale: Locale,
    ) -> rusqlite::Result<Option<crate::extras::StationSelection>> {
        let canonical = self
            .place_index()
            .exact(query, locale, false)
            .map(|entry| entry.name.clone());
        let query = canonical.as_deref().unwrap_or(query.trim());
        self.same_city_selection(query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Option<Db> {
        let path = crate::test_db_path();
        path.is_file().then(|| Db::open(&path).unwrap())
    }

    #[test]
    fn resolves_aliases_display_names_and_telecodes() {
        let Some(db) = fixture() else {
            return;
        };
        assert_eq!(
            db.find_station_in("Beijing South").unwrap().as_deref(),
            Some("北京南")
        );
        assert_eq!(
            db.find_station_in("beijingnan").unwrap().as_deref(),
            Some("北京南")
        );
        assert_eq!(
            db.find_station_in("VNP").unwrap().as_deref(),
            Some("北京南")
        );
        assert_eq!(
            db.find_station_in("北京南").unwrap().as_deref(),
            Some("北京南")
        );
        assert_eq!(db.find_station_in("不存在").unwrap(), None);
        // 城市节点（「成都」）不是实体车站，`find_station_in` 不应返回它。
        assert_eq!(db.find_station_in("Chengdu").unwrap(), None);
    }

    #[test]
    fn localized_suggestions_return_canonical_names() {
        let Some(db) = fixture() else {
            return;
        };
        let hits = db
            .station_suggestions_in("Beijing South", Locale::En, 8)
            .unwrap();
        assert_eq!(hits.first().map(String::as_str), Some("北京南"));
        let hits = db.station_suggestions_in("bei", Locale::En, 20).unwrap();
        assert!(hits.iter().any(|name| name == "北京"), "{hits:?}");
        assert!(hits.iter().any(|name| name == "北京南"), "{hits:?}");
        assert!(hits.iter().all(|name| !name.contains("Beijing")));

        let cities = db.city_suggestions_in("Beijing", Locale::En, 8).unwrap();
        assert_eq!(cities.first().map(String::as_str), Some("北京"));
        let cities = db.city_suggestions_in("Chengdu", Locale::En, 8).unwrap();
        assert_eq!(cities.first().map(String::as_str), Some("成都"));
    }

    #[test]
    fn localized_same_city_keeps_canonical_title_and_members() {
        let Some(db) = fixture() else {
            return;
        };
        let selection = db
            .same_city_selection_in("Beijing", Locale::En)
            .unwrap()
            .expect("应解析到北京同城组");
        assert_eq!(selection.title, "北京");
        assert!(
            selection
                .stations
                .iter()
                .any(|choice| choice.name == "北京南")
        );
        assert!(
            selection
                .stations
                .iter()
                .all(|choice| !choice.name.contains(' '))
        );

        // 单站同样走别名解析，标题保持 canonical。
        let selection = db
            .same_city_selection_in("Shanghai Hongqiao", Locale::En)
            .unwrap()
            .expect("应解析到上海虹桥");
        assert_eq!(selection.title, "上海");
        assert!(
            selection
                .stations
                .iter()
                .any(|choice| choice.name == "上海虹桥")
        );

        let selection = db
            .same_city_selection_in("Chengdu", Locale::En)
            .unwrap()
            .expect("应解析到成都城市节点");
        assert_eq!(selection.title, "成都");
        assert!(
            selection
                .stations
                .iter()
                .any(|choice| choice.name == "成都东")
        );
    }
}
