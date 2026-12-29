//! Web Storage areas (`localStorage`, `sessionStorage`): string pairs per
//! origin, in insertion order, with the 5 MiB per-origin quota browsers use.

use std::collections::HashMap;
use std::sync::Mutex;

/// Bytes an origin may store, counting UTF-16 code units of keys and values twice.
const QUOTA: usize = 5 * 1024 * 1024;

/// One kind of storage for every origin.
#[derive(Default)]
pub struct StorageArea {
    origins: Mutex<HashMap<String, Vec<(String, String)>>>,
}

/// Setting an item would exceed the origin's quota.
#[derive(Debug, PartialEq, Eq)]
pub struct QuotaExceeded;

fn size(key: &str, value: &str) -> usize {
    (key.encode_utf16().count() + value.encode_utf16().count()) * 2
}

impl StorageArea {
    fn with<R>(&self, origin: &str, work: impl FnOnce(&mut Vec<(String, String)>) -> R) -> R {
        let mut origins = self.origins.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let items = origins.entry(origin.to_string()).or_default();
        let result = work(items);
        if items.is_empty() {
            origins.remove(origin);
        }
        result
    }

    pub fn get(&self, origin: &str, key: &str) -> Option<String> {
        self.with(origin, |items| items.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()))
    }

    pub fn set(&self, origin: &str, key: &str, value: &str) -> Result<(), QuotaExceeded> {
        self.with(origin, |items| {
            let used: usize = items.iter().filter(|(k, _)| k != key).map(|(k, v)| size(k, v)).sum();
            if used + size(key, value) > QUOTA {
                return Err(QuotaExceeded);
            }
            match items.iter_mut().find(|(k, _)| k == key) {
                Some(item) => item.1 = value.to_string(),
                None => items.push((key.to_string(), value.to_string())),
            }
            Ok(())
        })
    }

    pub fn remove(&self, origin: &str, key: &str) {
        self.with(origin, |items| items.retain(|(k, _)| k != key));
    }

    pub fn clear(&self, origin: &str) {
        self.with(origin, Vec::clear);
    }

    pub fn key(&self, origin: &str, index: usize) -> Option<String> {
        self.with(origin, |items| items.get(index).map(|(k, _)| k.clone()))
    }

    pub fn items(&self, origin: &str) -> Vec<(String, String)> {
        self.with(origin, |items| items.clone())
    }

    pub fn len(&self, origin: &str) -> usize {
        self.with(origin, |items| items.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_kept_apart_and_ordered() {
        let area = StorageArea::default();
        area.set("https://a.test", "x", "1").expect("fits");
        area.set("https://a.test", "y", "2").expect("fits");
        area.set("https://b.test", "x", "other").expect("fits");
        area.set("https://a.test", "x", "3").expect("fits");
        assert_eq!(area.get("https://a.test", "x").as_deref(), Some("3"));
        assert_eq!(area.key("https://a.test", 1).as_deref(), Some("y"));
        assert_eq!(area.len("https://b.test"), 1);
        area.clear("https://a.test");
        assert_eq!(area.len("https://a.test"), 0);
        assert_eq!(area.get("https://b.test", "x").as_deref(), Some("other"));
    }

    #[test]
    fn the_quota_holds() {
        let area = StorageArea::default();
        let big = "a".repeat(QUOTA / 2 - 1);
        assert_eq!(area.set("o", "k", &big), Ok(()));
        assert_eq!(area.set("o", "k2", "more than fits"), Err(QuotaExceeded));
        assert_eq!(area.set("o", "k", "small"), Ok(()));
    }
}
