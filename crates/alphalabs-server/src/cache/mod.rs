use std::{
    collections::HashMap,
    hash::Hash,
    time::{Duration, Instant},
};

use tokio::sync::RwLock;

// In-memory TTL cache. Only invalidation is wired into the sync path
// today (reads go through the SQLite api_cache); get/insert are kept
// and covered by the tests below for future in-memory use.
#[allow(dead_code)]
struct CacheEntry<V> {
    value: V,
    expires_at: Instant,
}

#[allow(dead_code)]
pub struct TtlCache<K, V> {
    ttl: Duration,
    entries: RwLock<HashMap<K, CacheEntry<V>>>,
}

#[allow(dead_code)]
impl<K, V> TtlCache<K, V>
where
    K: Eq + Hash + Clone,
    V: Clone,
{
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: RwLock::new(HashMap::new()),
        }
    }

    pub async fn get(&self, key: &K) -> Option<V> {
        let now = Instant::now();
        let guard = self.entries.read().await;
        guard
            .get(key)
            .filter(|e| e.expires_at > now)
            .map(|e| e.value.clone())
    }

    pub async fn insert(&self, key: K, value: V) {
        let expires_at = Instant::now() + self.ttl;
        self.entries
            .write()
            .await
            .insert(key, CacheEntry { value, expires_at });
    }

    pub async fn invalidate(&self, key: &K) {
        self.entries.write().await.remove(key);
    }

    pub async fn clear(&self) {
        self.entries.write().await.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cache_returns_valid_entry_and_invalidates() {
        let cache = TtlCache::new(Duration::from_secs(60));
        cache.insert("k1".to_string(), 42).await;
        assert_eq!(cache.get(&"k1".to_string()).await, Some(42));
        cache.invalidate(&"k1".to_string()).await;
        assert_eq!(cache.get(&"k1".to_string()).await, None);
    }

    #[tokio::test]
    async fn cache_expires_after_ttl() {
        let cache = TtlCache::new(Duration::from_millis(10));
        cache.insert("k1".to_string(), "v1".to_string()).await;
        tokio::time::sleep(Duration::from_millis(25)).await;
        assert_eq!(cache.get(&"k1".to_string()).await, None);
    }
}
