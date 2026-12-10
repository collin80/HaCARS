//! What the player's tap has captured: a raw frame log (like `candump`) and
//! per-ID statistics with byte-change tracking (like `cansniffer`).

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use can_core::{BusEvent, CanFrame, CanId, SimTime};

/// A bounded log of the most recent frames.
pub struct CanLog {
    entries: VecDeque<BusEvent>,
    capacity: usize,
    total: u64,
}

impl CanLog {
    pub fn new(capacity: usize) -> Self {
        Self { entries: VecDeque::with_capacity(capacity), capacity, total: 0 }
    }

    pub fn push(&mut self, event: BusEvent) {
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(event);
        self.total += 1;
    }

    /// Frames ever logged, evicted ones included.
    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &BusEvent> + ExactSizeIterator {
        self.entries.iter()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// Statistics for one CAN ID.
#[derive(Clone, Debug)]
pub struct IdStats {
    pub last: CanFrame,
    pub count: u64,
    pub last_seen: SimTime,
    /// Smoothed time between frames, in seconds.
    pub period: Option<f64>,
    /// When each byte last changed value.
    pub changed_at: [Option<SimTime>; 64],
}

impl IdStats {
    fn new(event: &BusEvent) -> Self {
        Self { last: event.frame, count: 1, last_seen: event.timestamp, period: None, changed_at: [None; 64] }
    }

    fn update(&mut self, event: &BusEvent) {
        let gap = (event.timestamp - self.last_seen).as_secs_f64();
        // Smooth enough to read, quick enough to follow rate changes.
        self.period = Some(match self.period {
            None => gap,
            Some(p) => p + (gap - p) * 0.1,
        });
        let old = self.last.data();
        let new = event.frame.data();
        for i in 0..new.len() {
            if old.get(i) != Some(&new[i]) {
                self.changed_at[i] = Some(event.timestamp);
            }
        }
        self.last = event.frame;
        self.last_seen = event.timestamp;
        self.count += 1;
    }

    /// Frames per second, from the smoothed period.
    pub fn rate_hz(&self) -> Option<f64> {
        self.period.filter(|p| *p > 0.0).map(|p| 1.0 / p)
    }

    /// How long ago byte `i` changed, or `None` if it never has.
    pub fn byte_age(&self, i: usize, now: SimTime) -> Option<Duration> {
        self.changed_at.get(i).copied().flatten().map(|t| now - t)
    }
}

/// One row per CAN ID, ordered by ID.
#[derive(Default)]
pub struct IdTable {
    rows: BTreeMap<CanId, IdStats>,
}

impl IdTable {
    pub fn push(&mut self, event: &BusEvent) {
        self.rows.entry(event.frame.id()).and_modify(|s| s.update(event)).or_insert_with(|| IdStats::new(event));
    }

    pub fn rows(&self) -> impl Iterator<Item = (&CanId, &IdStats)> {
        self.rows.iter()
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn clear(&mut self) {
        self.rows.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_core::NodeId;

    fn ev(ms: u64, id: u16, data: &[u8]) -> BusEvent {
        BusEvent {
            timestamp: SimTime::from_millis(ms),
            frame: CanFrame::classic(CanId::Standard(id), data).unwrap(),
            origin: NodeId(0),
        }
    }

    #[test]
    fn log_is_bounded() {
        let mut log = CanLog::new(3);
        for i in 0..5 {
            log.push(ev(i, 0x100, &[i as u8]));
        }
        assert_eq!(log.iter().count(), 3);
        assert_eq!(log.total(), 5);
        assert_eq!(log.iter().next().unwrap().frame.data(), &[2]);
    }

    #[test]
    fn id_table_tracks_rates_and_changes() {
        let mut t = IdTable::default();
        for i in 0..50 {
            t.push(&ev(i * 20, 0x1A4, &[0x00, i as u8, 0xAA]));
            t.push(&ev(i * 100, 0x0C4, &[1]));
        }
        let (first_id, _) = t.rows().next().unwrap();
        assert_eq!(*first_id, CanId::Standard(0x0C4), "ordered by ID");
        let (_, s) = t.rows().find(|(id, _)| **id == CanId::Standard(0x1A4)).unwrap();
        assert!((s.rate_hz().unwrap() - 50.0).abs() < 0.5);
        let now = SimTime::from_millis(1000);
        assert_eq!(s.byte_age(0, now), None, "constant byte never changed");
        assert_eq!(s.byte_age(1, now), Some(Duration::from_millis(20)));
        assert_eq!(s.byte_age(2, now), None);
    }
}
