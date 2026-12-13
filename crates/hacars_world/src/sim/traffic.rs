//! What the player's tap has captured: a raw frame log (like `candump`),
//! per-ID statistics with byte- and bit-change tracking (like `cansniffer`
//! and SavvyCAN's bit view), recent history for plotting, and the
//! capture-and-compare recorder.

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
}

/// Statistics for one CAN ID.
#[derive(Clone, Debug)]
pub struct IdStats {
    pub last: CanFrame,
    pub count: u64,
    pub last_seen: SimTime,
    /// The [mean period](Self::mean_period) as last [refreshed](IdTable::refresh_rates).
    shown_period: Option<f64>,
    /// When each byte last changed value.
    pub changed_at: [Option<SimTime>; 64],
    /// How many times each bit (DBC numbering) has flipped.
    pub bit_flips: Vec<u32>,
    /// When each bit last flipped.
    pub bit_changed_at: Vec<Option<SimTime>>,
    /// Recent frames, oldest first, covering about [`HISTORY`].
    pub history: VecDeque<(SimTime, CanFrame)>,
}

/// How far back per-ID history goes (for the plotter).
pub const HISTORY: Duration = Duration::from_secs(60);

/// Rates and bus load are averages over this long, or they'd be a blur.
pub const RATE_WINDOW: Duration = Duration::from_secs(2);
/// But a message's rate is taken over at least this many gaps between frames.
const RATE_MIN_GAPS: usize = 4;

/// Averages a bus's load and frame rate over the last [`RATE_WINDOW`].
#[derive(Clone, Debug, Default)]
pub struct BusMeter {
    /// Time, total time busy, and total frames, oldest first.
    samples: VecDeque<(SimTime, Duration, u64)>,
}

impl BusMeter {
    /// `busy` is the bus's running total; `frames` is how many are new.
    pub fn push(&mut self, now: SimTime, busy: Duration, frames: usize) {
        let total = self.samples.back().map_or(0, |s| s.2) + frames as u64;
        self.samples.push_back((now, busy, total));
        // Keep one sample from before the window, so it's always covered.
        while self.samples.get(1).is_some_and(|s| now - s.0 >= RATE_WINDOW) {
            self.samples.pop_front();
        }
    }

    /// The fraction of time the bus was busy, and frames per second.
    pub fn read(&self) -> Option<(f64, f64)> {
        let (first, last) = (self.samples.front()?, self.samples.back()?);
        let secs = (last.0 - first.0).as_secs_f64();
        (secs > 0.0).then(|| (last.1.saturating_sub(first.1).as_secs_f64() / secs, (last.2 - first.2) as f64 / secs))
    }
}

impl IdStats {
    fn new(event: &BusEvent) -> Self {
        let bits = event.frame.len() * 8;
        Self {
            last: event.frame,
            count: 1,
            last_seen: event.timestamp,
            shown_period: None,
            changed_at: [None; 64],
            bit_flips: vec![0; bits],
            bit_changed_at: vec![None; bits],
            history: VecDeque::from([(event.timestamp, event.frame)]),
        }
    }

    fn update(&mut self, event: &BusEvent) {
        let old = self.last.data();
        let new = event.frame.data();
        let bits = new.len() * 8;
        if self.bit_flips.len() < bits {
            self.bit_flips.resize(bits, 0);
            self.bit_changed_at.resize(bits, None);
        }
        for i in 0..new.len() {
            let before = old.get(i).copied().unwrap_or(0);
            let flipped = before ^ new[i];
            if flipped != 0 || i >= old.len() {
                self.changed_at[i] = Some(event.timestamp);
            }
            for bit in 0..8 {
                if flipped & (1 << bit) != 0 {
                    self.bit_flips[i * 8 + bit] += 1;
                    self.bit_changed_at[i * 8 + bit] = Some(event.timestamp);
                }
            }
        }
        self.history.push_back((event.timestamp, event.frame));
        while self.history.front().is_some_and(|(t, _)| event.timestamp - *t > HISTORY) {
            self.history.pop_front();
        }
        self.last = event.frame;
        self.last_seen = event.timestamp;
        self.count += 1;
    }

    /// The average time between frames over the last [`RATE_WINDOW`], in
    /// seconds. Slow messages are averaged over a few frames instead.
    fn mean_period(&self) -> Option<f64> {
        let (newest, _) = self.history.back()?;
        let in_window = self.history.partition_point(|(t, _)| *newest - *t > RATE_WINDOW);
        let first = in_window.min(self.history.len().saturating_sub(1 + RATE_MIN_GAPS));
        let gaps = self.history.len() - 1 - first;
        (gaps > 0).then(|| (*newest - self.history[first].0).as_secs_f64() / gaps as f64)
    }

    /// Seconds between frames, steady enough to read.
    pub fn period(&self) -> Option<f64> {
        self.shown_period.or_else(|| self.mean_period())
    }

    /// Frames per second, steady enough to read.
    pub fn rate_hz(&self) -> Option<f64> {
        self.period().filter(|p| *p > 0.0).map(|p| 1.0 / p)
    }

    /// How long ago bit `pos` (DBC numbering) flipped, or `None` if it never has.
    pub fn bit_age(&self, pos: usize, now: SimTime) -> Option<Duration> {
        self.bit_changed_at.get(pos).copied().flatten().map(|t| now - t)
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

    /// Brings the rates on show up to date. Call it now and then, not every
    /// frame: digits that never stand still can't be read.
    pub fn refresh_rates(&mut self) {
        for s in self.rows.values_mut() {
            s.shown_period = s.mean_period();
        }
    }

    pub fn rows(&self) -> impl Iterator<Item = (&CanId, &IdStats)> {
        self.rows.iter()
    }

    pub fn get(&self, id: CanId) -> Option<&IdStats> {
        self.rows.get(&id)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }
}

/// Which values each bit of one ID has taken, as per-byte masks.
#[derive(Clone, Debug, Default)]
struct BitsSeen {
    zero: Vec<u8>,
    one: Vec<u8>,
}

impl BitsSeen {
    fn record(&mut self, data: &[u8]) {
        if self.zero.len() < data.len() {
            self.zero.resize(data.len(), 0);
            self.one.resize(data.len(), 0);
        }
        for (i, &b) in data.iter().enumerate() {
            self.one[i] |= b;
            self.zero[i] |= !b;
        }
    }

    fn saw(&self, pos: usize, value: bool) -> bool {
        let mask = if value { &self.one } else { &self.zero };
        mask.get(pos / 8).is_some_and(|b| b & (1 << (pos % 8)) != 0)
    }

    fn bits(&self) -> usize {
        self.zero.len() * 8
    }

    /// Bit `pos` changed: it has been both 0 and 1.
    fn toggled(&self, pos: usize) -> bool {
        self.saw(pos, false) && self.saw(pos, true)
    }

    /// Bit `pos` sits above a bit of the same byte that toggled, as the
    /// upper bits of a counter do: they move, just too slowly to have done
    /// so yet.
    fn above_a_toggle(&self, pos: usize) -> bool {
        (pos - pos % 8..pos).any(|lower| self.toggled(lower))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffPhase {
    Idle,
    /// Recording normal behaviour: keep still.
    Baseline,
    /// Recording while the player does something.
    Watching,
}

/// Something seen while watching that never happened in the baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffHit {
    /// An ID that never appeared during the baseline.
    NewId(CanId),
    /// A bit (DBC numbering) took a value it never had during the baseline.
    Bit { id: CanId, pos: u16, value: bool },
}

/// Capture and compare (SavvyCAN's "notch filter"): record a baseline, do
/// one thing, and see only the bits that behaved differently. Bits that
/// were already changing during the baseline (counters, noise) never show,
/// and with `ignore_counters`, neither do the bits above them in the same
/// byte (a slow counter's upper bits, which hadn't had time to move).
#[derive(Clone, Debug)]
pub struct Diff {
    pub phase: DiffPhase,
    pub ignore_counters: bool,
    baseline: BTreeMap<CanId, BitsSeen>,
    watch: BTreeMap<CanId, BitsSeen>,
    pub baseline_frames: u64,
    pub watch_frames: u64,
}

impl Default for Diff {
    fn default() -> Self {
        Self {
            phase: DiffPhase::Idle,
            ignore_counters: true,
            baseline: BTreeMap::new(),
            watch: BTreeMap::new(),
            baseline_frames: 0,
            watch_frames: 0,
        }
    }
}

impl Diff {
    pub fn start_baseline(&mut self) {
        *self = Self { phase: DiffPhase::Baseline, ignore_counters: self.ignore_counters, ..Self::default() };
    }

    /// Ends the baseline and starts watching for differences.
    pub fn start_watching(&mut self) {
        self.watch.clear();
        self.watch_frames = 0;
        self.phase = DiffPhase::Watching;
    }

    /// Stops recording. Results stay until the next baseline.
    pub fn stop(&mut self) {
        self.phase = DiffPhase::Idle;
    }

    pub fn has_baseline(&self) -> bool {
        self.baseline_frames > 0
    }

    pub fn push(&mut self, event: &BusEvent) {
        let (map, count) = match self.phase {
            DiffPhase::Idle => return,
            DiffPhase::Baseline => (&mut self.baseline, &mut self.baseline_frames),
            DiffPhase::Watching => (&mut self.watch, &mut self.watch_frames),
        };
        map.entry(event.frame.id()).or_default().record(event.frame.data());
        *count += 1;
    }

    /// Everything seen while watching that the baseline never showed.
    pub fn hits(&self) -> Vec<DiffHit> {
        let mut hits = Vec::new();
        for (id, seen) in &self.watch {
            let Some(base) = self.baseline.get(id) else {
                hits.push(DiffHit::NewId(*id));
                continue;
            };
            for pos in 0..seen.bits() {
                if self.ignore_counters && base.above_a_toggle(pos) {
                    continue;
                }
                for value in [false, true] {
                    if seen.saw(pos, value) && !base.saw(pos, value) {
                        hits.push(DiffHit::Bit { id: *id, pos: pos as u16, value });
                    }
                }
            }
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use can_core::{BusId, NodeId};

    fn ev(ms: u64, id: u16, data: &[u8]) -> BusEvent {
        BusEvent {
            timestamp: SimTime::from_millis(ms),
            frame: CanFrame::classic(CanId::Standard(id), data).unwrap(),
            origin: NodeId(0),
            bus: BusId(0),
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
        // Byte 1 counts 0..49: bit 8 (its LSB) flips every frame.
        assert_eq!(s.bit_flips[8], 49);
        assert_eq!(s.bit_flips[0], 0);
        assert_eq!(s.bit_age(8, now), Some(Duration::from_millis(20)));
    }

    #[test]
    fn rates_hold_still_between_refreshes_and_follow_changes() {
        let mut t = IdTable::default();
        let id = CanId::Standard(0x1A4);
        let rate = |t: &IdTable| t.get(id).unwrap().rate_hz().unwrap();
        // Every 20 ms, give or take 3.
        for i in 0..200u64 {
            t.push(&ev(i * 20 + (i * 7) % 4, 0x1A4, &[0]));
            if i > 20 {
                assert!((rate(&t) - 50.0).abs() < 0.5, "{} at {i}", rate(&t));
            }
        }
        t.refresh_rates();
        let shown = rate(&t);
        // Somebody floods it at four times the rate.
        for i in 0..500u64 {
            t.push(&ev(4000 + i * 5, 0x1A4, &[0]));
            assert_eq!(rate(&t), shown);
        }
        t.refresh_rates();
        assert!((rate(&t) - 200.0).abs() < 1.0, "{}", rate(&t));
        // A message slower than the window still has a rate.
        for i in 0..4u64 {
            t.push(&ev(i * 5000, 0x4F0, &[0]));
        }
        assert_eq!(t.get(CanId::Standard(0x4F0)).unwrap().rate_hz(), Some(0.2));
    }

    #[test]
    fn the_bus_meter_averages_over_its_window() {
        let mut m = BusMeter::default();
        assert_eq!(m.read(), None);
        // 16 ms steps, with 10 or 12 frames in turn and 4 ms busy in each.
        for i in 0..500u64 {
            m.push(SimTime::from_millis(i * 16), Duration::from_millis(i * 4), 10 + (i % 2) as usize * 2);
            if i > 10 {
                let (load, rate) = m.read().unwrap();
                assert!((load - 0.25).abs() < 1e-9 && (rate - 687.5).abs() < 10.0, "{load} {rate}");
            }
        }
        assert!(m.samples.len() < 130);
    }

    #[test]
    fn history_is_bounded_by_time() {
        let mut t = IdTable::default();
        for i in 0..200 {
            t.push(&ev(i * 1000, 0x100, &[i as u8]));
        }
        let h = &t.get(CanId::Standard(0x100)).unwrap().history;
        let span = h.back().unwrap().0 - h.front().unwrap().0;
        assert!(span <= HISTORY && span >= HISTORY - Duration::from_secs(1));
    }

    #[test]
    fn diff_ignores_noise_and_finds_the_action() {
        let mut d = Diff::default();
        d.start_baseline();
        for i in 0..14u8 {
            // Byte 0 is a noisy counter; byte 1 bit 3 is the brake switch, off.
            d.push(&ev(u64::from(i) * 10, 0x1A4, &[i, 0x00]));
            d.push(&ev(u64::from(i) * 10, 0x0C4, &[0x55]));
        }
        d.start_watching();
        for i in 20..30u8 {
            d.push(&ev(u64::from(i) * 10, 0x1A4, &[i, 0x08]));
            d.push(&ev(u64::from(i) * 10, 0x0C4, &[0x55]));
            d.push(&ev(u64::from(i) * 10, 0x7DF, &[0x02]));
        }
        let expected = vec![
            DiffHit::Bit { id: CanId::Standard(0x1A4), pos: 11, value: true },
            DiffHit::NewId(CanId::Standard(0x7DF)),
        ];
        assert_eq!(d.hits(), expected);
        d.ignore_counters = false;
        assert!(d.hits().contains(&DiffHit::Bit { id: CanId::Standard(0x1A4), pos: 4, value: true }));
    }
}
