//! 带 TTL 的内存缓存：在线票价按查询键缓存一小段时间，避免输入框每次改动都打接口。

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 线程安全的 TTL 缓存。
#[derive(Debug)]
pub struct TtlCache<K, V> {
    ttl: Duration,
    entries: Mutex<HashMap<K, (Instant, V)>>,
}

impl<K, V> TtlCache<K, V>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    /// 新建缓存；`ttl` 为每条记录的存活时间。
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// 取一条未过期的值；过期项顺手删掉。
    pub fn get(&self, key: &K) -> Option<V> {
        let mut entries = self.entries.lock().ok()?;
        let (inserted, value) = entries.get(key)?;
        if inserted.elapsed() >= self.ttl {
            entries.remove(key);
            None
        } else {
            Some(value.clone())
        }
    }

    /// 写入一条值，计时从现在开始。
    pub fn insert(&self, key: K, value: V) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.insert(key, (Instant::now(), value));
        }
    }

    /// 清空全部缓存。
    pub fn clear(&self) {
        if let Ok(mut entries) = self.entries.lock() {
            entries.clear();
        }
    }

    /// 当前缓存条数（含可能已过期、尚未被读到的项）。
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .map(|entries| entries.len())
            .unwrap_or(0)
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_and_expires_values() {
        let cache = TtlCache::new(Duration::from_secs(60));
        cache.insert("a", 1);
        assert_eq!(cache.get(&"a"), Some(1));
        assert_eq!(cache.get(&"b"), None);
        cache.clear();
        assert!(cache.is_empty());

        let expired = TtlCache::new(Duration::ZERO);
        expired.insert("a", 1);
        assert_eq!(expired.get(&"a"), None);
    }
}
