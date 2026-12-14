//! Per-device pomodoro counters (AGENTS.md §8, conflicts).
//!
//! Each device only ever increments its own entry. Merging takes the maximum
//! per device, then the total is the sum across devices, so no device loses
//! counts.

use std::collections::BTreeMap;

/// Device id used for a bare total with no per-device breakdown.
pub const UNKNOWN_DEVICE: &str = "_";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PomoCount(BTreeMap<String, u32>);

impl PomoCount {
    pub fn total(&self) -> u32 {
        self.0.values().sum()
    }

    pub fn get(&self, device: &str) -> u32 {
        self.0.get(device).copied().unwrap_or(0)
    }

    pub fn increment(&mut self, device: &str) {
        *self.0.entry(device.to_owned()).or_default() += 1;
    }

    /// Merges `other` into `self`. Returns true when `self` changed.
    pub fn merge(&mut self, other: &PomoCount) -> bool {
        let mut changed = false;
        for (dev, &n) in &other.0 {
            let e = self.0.entry(dev.clone()).or_default();
            if n > *e {
                *e = n;
                changed = true;
            }
        }
        changed
    }

    /// Encodes the breakdown as `dev:n,dev:n` (sorted by device id).
    pub fn encode(&self) -> String {
        self.0
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(d, n)| format!("{d}:{n}"))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Decodes a breakdown and reconciles it with a stored `total`. When the
    /// total is higher than the breakdown (edited by hand, or written by a
    /// client that only knows totals) the difference goes to
    /// [`UNKNOWN_DEVICE`]. Malformed entries are ignored.
    pub fn decode(breakdown: Option<&str>, total: Option<u32>) -> Self {
        let mut map = BTreeMap::new();
        for part in breakdown.unwrap_or("").split(',') {
            if let Some((dev, n)) = part.trim().rsplit_once(':')
                && let Ok(n) = n.trim().parse::<u32>()
                && !dev.trim().is_empty()
            {
                let e: &mut u32 = map.entry(dev.trim().to_owned()).or_default();
                *e = (*e).max(n);
            }
        }
        let mut count = Self(map);
        if let Some(total) = total {
            let sum = count.total();
            if total > sum {
                *count.0.entry(UNKNOWN_DEVICE.to_owned()).or_default() += total - sum;
            }
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_max_per_device_then_sum() {
        let mut a = PomoCount::decode(Some("phone:2,laptop:1"), None);
        let b = PomoCount::decode(Some("phone:1,laptop:3,tablet:1"), None);
        assert!(a.merge(&b));
        assert_eq!(a.total(), 6);
        assert_eq!(a.encode(), "laptop:3,phone:2,tablet:1");
        assert!(!a.merge(&b));
    }

    #[test]
    fn decode_reconciles_total() {
        let c = PomoCount::decode(None, Some(3));
        assert_eq!(c.get(UNKNOWN_DEVICE), 3);
        let c = PomoCount::decode(Some("a:2"), Some(5));
        assert_eq!(c.total(), 5);
        let c = PomoCount::decode(Some("a:2, junk ,b:x"), Some(1));
        assert_eq!(c.total(), 2);
    }

    #[test]
    fn increment() {
        let mut c = PomoCount::default();
        c.increment("me");
        c.increment("me");
        assert_eq!(c.get("me"), 2);
        assert_eq!(c.encode(), "me:2");
    }
}
