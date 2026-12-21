//! A timed model of one CAN bus.
//!
//! Nodes submit frames that are ready from a given time. When the bus is
//! idle, the ready frame with the highest priority (lowest arbitration key)
//! wins and occupies the bus for the length of the frame at the configured
//! bitrate. Receivers get each frame when it finishes.
//!
//! Bit timing is an approximation: the nominal frame bits plus an estimate of
//! stuff bits. That's close enough for realistic bus load, message
//! collisions, and "flood the bus" effects.
//!
//! Not modelled yet: error frames, and two nodes sending the same ID at the
//! same instant (on a real bus that causes a bit error).

use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::frame::{CanFrame, FrameKind};
use crate::time::SimTime;

/// Identifies who put a frame on the bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub u16);

impl NodeId {
    /// The player's tap: frames injected by the in-game tools.
    pub const ATTACKER: NodeId = NodeId(u16::MAX);
    /// Frames from outside the game, such as real tools over the SocketCAN bridge.
    pub const EXTERNAL: NodeId = NodeId(u16::MAX - 1);
    /// The same two for the other team, where two of them share a world.
    pub const RIVAL: NodeId = NodeId(u16::MAX - 2);
    pub const RIVAL_EXTERNAL: NodeId = NodeId(u16::MAX - 3);

    /// Whether a player sent it, of either team.
    pub fn is_player(self) -> bool {
        self >= Self::RIVAL_EXTERNAL
    }
}

/// Which of a car's buses a frame was seen on, counted from 0. The same idea
/// as the interface name in a candump log, or SavvyCAN's "Bus" column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BusId(pub u8);

impl BusId {
    pub fn index(self) -> usize {
        usize::from(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BusConfig {
    /// Arbitration-phase bitrate in bit/s (500 kbit/s is typical).
    pub nominal_bitrate: u32,
    /// CAN FD data-phase bitrate when BRS is set.
    pub data_bitrate: u32,
}

impl Default for BusConfig {
    fn default() -> Self {
        Self { nominal_bitrate: 500_000, data_bitrate: 2_000_000 }
    }
}

/// A frame that finished transmitting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusEvent {
    /// When the last bit was sent, which is when receivers see the frame.
    pub timestamp: SimTime,
    pub frame: CanFrame,
    pub origin: NodeId,
    pub bus: BusId,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BusStats {
    /// Frames that have won arbitration.
    pub frames: u64,
    /// Total time the bus has been busy.
    pub busy: Duration,
}

#[derive(Clone, Debug)]
struct Pending {
    seq: u64,
    ready: SimTime,
    frame: CanFrame,
    origin: NodeId,
}

#[derive(Clone, Debug)]
pub struct Bus {
    id: BusId,
    config: BusConfig,
    pending: Vec<Pending>,
    next_seq: u64,
    /// When the frame now on the wire ends (or ended).
    free_at: SimTime,
    in_flight: Option<BusEvent>,
    stats: BusStats,
}

impl Bus {
    pub fn new(config: BusConfig) -> Self {
        Self::with_id(BusId::default(), config)
    }

    /// One of several buses. Its events carry `id`.
    pub fn with_id(id: BusId, config: BusConfig) -> Self {
        Self {
            id,
            config,
            pending: Vec::new(),
            next_seq: 0,
            free_at: SimTime::ZERO,
            in_flight: None,
            stats: BusStats::default(),
        }
    }

    pub fn config(&self) -> BusConfig {
        self.config
    }

    pub fn stats(&self) -> BusStats {
        self.stats
    }

    /// Frames waiting to win arbitration.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Queues a frame for transmission from `ready_at` onward.
    pub fn submit(&mut self, frame: CanFrame, ready_at: SimTime, origin: NodeId) {
        self.pending.push(Pending { seq: self.next_seq, ready: ready_at, frame, origin });
        self.next_seq += 1;
    }

    /// How long the frame occupies the bus, interframe space included.
    pub fn frame_duration(&self, frame: &CanFrame) -> Duration {
        let (nominal_bits, data_bits) = frame_bits(frame);
        let data_rate = match frame.kind() {
            FrameKind::Fd { brs: true, .. } => self.config.data_bitrate,
            _ => self.config.nominal_bitrate,
        };
        let ns = |bits: u64, rate: u32| bits * 1_000_000_000 / u64::from(rate.max(1));
        Duration::from_nanos(ns(nominal_bits, self.config.nominal_bitrate) + ns(data_bits, data_rate))
    }

    /// Runs the bus up to time `t`, appending finished frames to `out` in
    /// time order.
    pub fn advance_to(&mut self, t: SimTime, out: &mut Vec<BusEvent>) {
        loop {
            if let Some(event) = self.in_flight {
                if event.timestamp > t {
                    return;
                }
                out.push(event);
                self.in_flight = None;
            }

            let Some(earliest) = self.pending.iter().map(|p| p.ready).min() else {
                return;
            };
            let start = earliest.max(self.free_at);
            if start > t {
                return;
            }

            // Arbitration: every frame ready at `start` competes, lowest key
            // wins, and equal keys go first-come-first-served.
            let winner = self
                .pending
                .iter()
                .enumerate()
                .filter(|(_, p)| p.ready <= start)
                .min_by_key(|(_, p)| (p.frame.id().arbitration_key(), p.seq))
                .map(|(i, _)| i)
                .expect("at least one frame is ready at `start`");
            let p = self.pending.swap_remove(winner);

            let duration = self.frame_duration(&p.frame);
            self.free_at = start + duration;
            self.stats.frames += 1;
            self.stats.busy += duration;
            self.in_flight = Some(BusEvent { timestamp: self.free_at, frame: p.frame, origin: p.origin, bus: self.id });
        }
    }
}

/// Approximate bits on the wire: (bits at the nominal rate, bits in the FD data phase).
fn frame_bits(frame: &CanFrame) -> (u64, u64) {
    let data = 8 * frame.len() as u64;
    let ext = frame.id().is_extended();
    match frame.kind() {
        FrameKind::Classic => {
            // SOF, ID, control, data, CRC. Stuff bits are inserted in this range.
            let stuffable = if ext { 54 } else { 34 } + data;
            // Then CRC delimiter, ACK, EOF and interframe space.
            let tail = 13;
            (stuffable + stuffable / 10 + tail, 0)
        }
        FrameKind::Fd { .. } => {
            let arbitration = if ext { 36 } else { 17 };
            // ESI, DLC, data, stuff count, CRC (17 or 21 bits), CRC delimiter.
            let crc = if frame.len() <= 16 { 17 } else { 21 };
            let data_phase = 1 + 4 + data + 4 + crc + 1;
            let stuff = (arbitration + data_phase) / 10;
            // ACK, ACK delimiter, EOF and interframe space.
            let tail = 12;
            (arbitration + tail, data_phase + stuff)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::CanId;

    fn frame(id: u16, len: usize) -> CanFrame {
        CanFrame::classic(CanId::Standard(id), &[0x55; 8][..len]).unwrap()
    }

    #[test]
    fn classic_timing_is_realistic() {
        let bus = Bus::new(BusConfig::default());
        // An 8-byte standard frame at 500 kbit/s is roughly 220–270 µs.
        let d = bus.frame_duration(&frame(0x100, 8)).as_micros();
        assert!((220..=270).contains(&d), "{d} µs");
        let ext = CanFrame::classic(CanId::Extended(0x100), &[0; 8]).unwrap();
        assert!(bus.frame_duration(&ext) > bus.frame_duration(&frame(0x100, 8)));
    }

    #[test]
    fn fd_brs_is_faster_per_byte() {
        let bus = Bus::new(BusConfig::default());
        let id = CanId::Standard(0x100);
        let brs = CanFrame::fd(id, &[0; 64], true).unwrap();
        let slow = CanFrame::fd(id, &[0; 64], false).unwrap();
        assert!(bus.frame_duration(&brs) * 2 < bus.frame_duration(&slow));
    }

    #[test]
    fn arbitration_prefers_low_ids() {
        let mut bus = Bus::new(BusConfig::default());
        bus.submit(frame(0x300, 8), SimTime::ZERO, NodeId(1));
        bus.submit(frame(0x100, 8), SimTime::ZERO, NodeId(2));
        bus.submit(frame(0x200, 8), SimTime::ZERO, NodeId(3));
        let mut out = Vec::new();
        bus.advance_to(SimTime::from_millis(10), &mut out);
        let ids: Vec<u32> = out.iter().map(|e| e.frame.id().raw()).collect();
        assert_eq!(ids, vec![0x100, 0x200, 0x300]);
        // Back to back: each frame ends one frame-time after the one before.
        let d = bus.frame_duration(&frame(0x100, 8));
        assert_eq!(out[0].timestamp, SimTime::ZERO + d);
        assert_eq!(out[2].timestamp, SimTime::ZERO + d * 3);
        assert_eq!(bus.stats().frames, 3);
    }

    #[test]
    fn no_preemption_once_transmitting() {
        let mut bus = Bus::new(BusConfig::default());
        bus.submit(frame(0x700, 8), SimTime::ZERO, NodeId(1));
        // A higher-priority frame that arrives mid-transmission has to wait.
        bus.submit(frame(0x001, 8), SimTime::from_micros(10), NodeId(2));
        let mut out = Vec::new();
        bus.advance_to(SimTime::from_millis(1), &mut out);
        assert_eq!(out[0].frame.id().raw(), 0x700);
        assert_eq!(out[1].frame.id().raw(), 0x001);
    }

    #[test]
    fn frames_are_delivered_only_when_complete() {
        let mut bus = Bus::new(BusConfig::default());
        bus.submit(frame(0x100, 8), SimTime::from_millis(1), NodeId(1));
        let mut out = Vec::new();
        bus.advance_to(SimTime::from_micros(1_100), &mut out);
        assert!(out.is_empty(), "still on the wire");
        bus.advance_to(SimTime::from_millis(2), &mut out);
        assert_eq!(out.len(), 1);
        assert!(out[0].timestamp > SimTime::from_millis(1));
    }

    #[test]
    fn same_id_is_fifo() {
        let mut bus = Bus::new(BusConfig::default());
        bus.submit(frame(0x100, 1), SimTime::ZERO, NodeId(1));
        bus.submit(frame(0x100, 2), SimTime::ZERO, NodeId::ATTACKER);
        let mut out = Vec::new();
        bus.advance_to(SimTime::from_millis(1), &mut out);
        assert_eq!(out[0].origin, NodeId(1));
        assert_eq!(out[1].origin, NodeId::ATTACKER);
    }
}
