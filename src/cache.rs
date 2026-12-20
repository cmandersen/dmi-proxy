//! What DMI answered, kept in memory for a while so that it is not asked again.
//!
//! PHP kept this in Redis. Here it lives in the program, so a restart empties it.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;

struct Entry<V> {
    value: V,
    /// The second from which the value is too old.
    until: i64,
    weight: usize,
}

struct Kept<K, V> {
    entries: HashMap<K, Entry<V>>,
    weight: usize,
}

/// Values by key, each kept for a number of seconds.
///
/// Anyone can ask for any place and period, so the cache has a limit. When it is full, the values that
/// become too old first are dropped.
pub struct Cache<K, V> {
    kept: Mutex<Kept<K, V>>,
    /// The most the values may weigh together.
    limit: usize,
}

impl<K: Eq + Hash + Clone, V: Clone> Cache<K, V> {
    pub fn new(limit: usize) -> Cache<K, V> {
        Cache {
            kept: Mutex::new(Kept {
                entries: HashMap::new(),
                weight: 0,
            }),
            limit,
        }
    }

    /// The value for a key, unless it is too old at `now`.
    pub fn get(&self, key: &K, now: i64) -> Option<V> {
        let kept = self.kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        kept.entries
            .get(key)
            .filter(|entry| now < entry.until)
            .map(|entry| entry.value.clone())
    }

    /// Keep a value for `seconds` from `now`. A value that weighs more than the limit is not kept.
    pub fn put(&self, key: K, value: V, weight: usize, now: i64, seconds: i64) {
        let mut kept = self.kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(replaced) = kept.entries.remove(&key) {
            kept.weight -= replaced.weight;
        }
        if seconds <= 0 || weight > self.limit {
            return;
        }

        if kept.weight + weight > self.limit {
            kept.make_room(self.limit - weight, now);
        }

        kept.weight += weight;
        kept.entries.insert(
            key,
            Entry {
                value,
                until: now.saturating_add(seconds),
                weight,
            },
        );
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.kept.lock().unwrap().entries.len()
    }
}

impl<K: Eq + Hash + Clone, V> Kept<K, V> {
    /// Drop values until the rest weighs `room` at most, and a little less so that this is not needed for
    /// every new value: first those that are too old, then those that become too old first.
    fn make_room(&mut self, room: usize, now: i64) {
        let before = self.weight;
        self.entries.retain(|_, entry| now < entry.until);
        self.weight = self.entries.values().map(|entry| entry.weight).sum();

        if self.weight > room {
            let mut oldest: Vec<(i64, usize, K)> = self
                .entries
                .iter()
                .map(|(key, entry)| (entry.until, entry.weight, key.clone()))
                .collect();
            oldest.sort_unstable_by_key(|(until, _, _)| *until);

            let target = room - room / 10;
            for (_, weight, key) in oldest {
                if self.weight <= target {
                    break;
                }
                self.entries.remove(&key);
                self.weight -= weight;
            }
        }

        tracing::debug!(before, after = self.weight, "made room in a cache");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_kept_until_its_seconds_are_over() {
        let cache = Cache::new(10);
        cache.put("a", 1, 1, 100, 60);

        assert_eq!(cache.get(&"a", 100), Some(1));
        assert_eq!(cache.get(&"a", 159), Some(1));
        assert_eq!(cache.get(&"a", 160), None);
        assert_eq!(cache.get(&"b", 100), None);
    }

    #[test]
    fn a_new_value_replaces_the_old_one() {
        let cache = Cache::new(10);
        cache.put("a", 1, 4, 100, 60);
        cache.put("a", 2, 4, 130, 60);
        cache.put("b", 3, 4, 130, 60);

        assert_eq!(cache.get(&"a", 170), Some(2));
        assert_eq!(cache.get(&"b", 170), Some(3));
    }

    #[test]
    fn nothing_is_kept_for_no_time() {
        let cache = Cache::new(10);
        cache.put("a", 1, 1, 100, 60);
        cache.put("a", 2, 1, 100, 0);

        assert_eq!(cache.get(&"a", 100), None);
    }

    #[test]
    fn a_full_cache_drops_what_is_too_old_first() {
        let cache = Cache::new(3);
        cache.put("old", 1, 1, 100, 10);
        cache.put("a", 2, 1, 100, 500);
        cache.put("b", 3, 1, 100, 400);
        cache.put("c", 4, 1, 120, 300);

        assert_eq!(cache.get(&"old", 120), None);
        assert_eq!(cache.get(&"a", 120), Some(2));
        assert_eq!(cache.get(&"b", 120), Some(3));
        assert_eq!(cache.get(&"c", 120), Some(4));
        assert_eq!(cache.len(), 3);
    }

    #[test]
    fn a_full_cache_then_drops_what_becomes_too_old_first() {
        let cache = Cache::new(30);
        for number in 0..30 {
            cache.put(number, number, 1, 100, 1000 + i64::from(number));
        }
        cache.put(99, 99, 1, 100, 5000);

        // Room is made for the new value and a tenth more.
        assert_eq!(cache.len(), 28);
        assert_eq!(cache.get(&0, 100), None);
        assert_eq!(cache.get(&1, 100), None);
        assert_eq!(cache.get(&2, 100), None);
        assert_eq!(cache.get(&3, 100), Some(3));
        assert_eq!(cache.get(&29, 100), Some(29));
        assert_eq!(cache.get(&99, 100), Some(99));
    }

    #[test]
    fn heavy_values_take_the_room_of_many_light_ones() {
        let cache = Cache::new(100);
        for number in 0..10 {
            cache.put(number, number, 10, 100, 1000 + i64::from(number));
        }
        cache.put(50, 50, 55, 100, 5000);

        assert_eq!(cache.len(), 5);
        assert_eq!(cache.get(&5, 100), None);
        assert_eq!(cache.get(&6, 100), Some(6));
        assert_eq!(cache.get(&50, 100), Some(50));
    }

    #[test]
    fn a_value_heavier_than_the_whole_cache_is_not_kept() {
        let cache = Cache::new(5);
        cache.put("a", 1, 1, 100, 60);
        cache.put("big", 2, 6, 100, 60);

        assert_eq!(cache.get(&"big", 100), None);
        assert_eq!(cache.get(&"a", 100), Some(1));
    }
}
