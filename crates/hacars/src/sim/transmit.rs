//! The player's transmitter: frames injected onto one of a tapped car's buses from
//! the Transmit tool, the way `cansend`, a periodic `cangen` and `canplayer`
//! work against a real bus.
//!
//! It lives on the simulation thread next to the car, so periodic sends happen
//! on simulation time with realistic spacing. That is what lets a player
//! out-pace a real ECU: send the same ID faster than its 20 ms period and your
//! frame is usually the most recent one a receiver has seen.
//!
//! Each periodic [`TxJob`] can carry an auto-incrementing counter and an
//! auto-applied checksum, so a frame stays valid against a message that guards
//! itself (see [`can_core::solve`] for working those out).

use std::time::Duration;

use can_core::{BusId, CanFrame, ChecksumSpec, SignalDef, SimTime};
use vehicle_sim::Vehicle;

use super::tester::Tester;

/// A field that counts up on every send, to satisfy a rolling-counter check.
#[derive(Clone, Debug)]
pub struct AutoCounter {
    pub def: SignalDef,
    /// The next value to write. Seed it from the counter seen on the bus so the
    /// first frame looks fresh to the receiver.
    pub value: u64,
    pub step: u64,
}

impl AutoCounter {
    fn stamp(&mut self, data: &mut [u8]) {
        let _ = self.def.insert_raw(data, self.value);
        let modulus = 1u64 << self.def.length.min(63);
        self.value = (self.value.wrapping_add(self.step)) % modulus;
    }
}

/// A frame sent repeatedly at a fixed period.
#[derive(Clone, Debug)]
pub struct TxJob {
    /// The base payload. The counter and checksum are stamped onto a copy.
    pub frame: CanFrame,
    pub period: Duration,
    pub next_due: SimTime,
    pub counter: Option<AutoCounter>,
    pub checksum: Option<ChecksumSpec>,
    pub sent: u64,
}

impl TxJob {
    fn finalize(&mut self) -> CanFrame {
        let mut frame = self.frame;
        let data = frame.data_mut();
        if let Some(counter) = &mut self.counter {
            counter.stamp(data);
        }
        if let Some(checksum) = &self.checksum {
            checksum.apply(data);
        }
        self.sent += 1;
        frame
    }
}

/// Replays captured frames once, preserving their original spacing (`canplayer`).
#[derive(Clone, Debug)]
pub struct Replay {
    /// `(offset from the first frame, frame)`, in order.
    pub frames: Vec<(Duration, CanFrame)>,
    pub start: SimTime,
    pub index: usize,
}

/// A read-only view of a running job, for the UI.
#[derive(Clone, Copy, Debug)]
pub struct TxJobView {
    pub id: can_core::CanId,
    pub period: Duration,
    pub sent: u64,
    pub has_counter: bool,
    pub has_checksum: bool,
}

/// Everything the player is sending on one bus. Owned by the sim thread; the UI edits it
/// through the shared lock.
#[derive(Default)]
pub struct Transmitter {
    /// Frames to inject on the next step and then forget (one-shot sends).
    pub once: Vec<CanFrame>,
    pub jobs: Vec<TxJob>,
    pub replay: Option<Replay>,
    /// Diagnostic requests and their answers.
    pub tester: Tester,
}

impl Transmitter {
    /// Whether there's nothing to send, now or later.
    pub fn idle(&self) -> bool {
        self.once.is_empty() && self.jobs.is_empty() && self.replay.is_none() && self.tester.keeping_alive().is_none()
    }

    /// Injects everything due at or before the car's current time onto `bus`.
    pub fn pump(&mut self, vehicle: &mut Vehicle, bus: BusId) {
        let now = vehicle.now();
        self.tester.poll(now, &mut self.once);
        for frame in self.once.drain(..) {
            vehicle.inject(bus, frame);
        }
        for job in &mut self.jobs {
            // Guard against a zero period (treat it as a single send).
            if job.period.is_zero() {
                vehicle.inject(bus, job.finalize());
                job.next_due = now + Duration::from_secs(3600);
                continue;
            }
            while job.next_due <= now {
                let frame = job.finalize();
                vehicle.inject(bus, frame);
                job.next_due += job.period;
            }
        }
        if let Some(replay) = &mut self.replay {
            while let Some((offset, frame)) = replay.frames.get(replay.index).copied() {
                if replay.start + offset > now {
                    break;
                }
                vehicle.inject(bus, frame);
                replay.index += 1;
            }
            if replay.index >= replay.frames.len() {
                self.replay = None;
            }
        }
    }

    /// Schedules a periodic job to begin now.
    pub fn start(&mut self, mut job: TxJob, now: SimTime) {
        job.next_due = now;
        job.sent = 0;
        self.jobs.push(job);
    }

    /// Begins replaying `frames` (offsets relative to the first) now.
    pub fn replay(&mut self, frames: Vec<(Duration, CanFrame)>, now: SimTime) {
        if !frames.is_empty() {
            self.replay = Some(Replay { frames, start: now, index: 0 });
        }
    }

    pub fn views(&self) -> Vec<TxJobView> {
        self.jobs
            .iter()
            .map(|j| TxJobView {
                id: j.frame.id(),
                period: j.period,
                sent: j.sent,
                has_counter: j.counter.is_some(),
                has_checksum: j.checksum.is_some(),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use can_core::{CanId, ChecksumAlgorithm};

    use super::*;
    use crate::sim::roads::RoadNetwork;
    use crate::sim::scenario::Scenario;
    use crate::sim::world::World;

    fn world(scenario: Scenario, seed: u64) -> World {
        scenario.build(&Arc::new(RoadNetwork::city(1)), seed, None, 10)
    }

    fn frame(id: u16, data: &[u8]) -> CanFrame {
        CanFrame::classic(CanId::standard(id).unwrap(), data).unwrap()
    }

    #[test]
    fn counter_increments_and_checksum_applies() {
        let def = SignalDef::little_endian("c", 48, 4);
        let spec = ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 7, data_id: None };
        let mut job = TxJob {
            frame: frame(0x0C4, &[0; 8]),
            period: Duration::from_millis(5),
            next_due: SimTime::ZERO,
            counter: Some(AutoCounter { def, value: 3, step: 1 }),
            checksum: Some(spec),
            sent: 0,
        };
        let f0 = job.finalize();
        let f1 = job.finalize();
        assert_eq!(f0.data()[6] & 0x0F, 3);
        assert_eq!(f1.data()[6] & 0x0F, 4);
        assert!(spec.verify(f0.data()) && spec.verify(f1.data()));
        assert_eq!(job.sent, 2);
    }

    #[test]
    fn periodic_job_out_sends_the_real_ecu() {
        // The real steering column sends 25F every 20 ms; a 5 ms job should put
        // several of our frames between each of its.
        let mut world = world(Scenario::Driving, 0);
        let now = world.now();
        world.active_full_mut().unwrap().viewed_tx_mut().start(
            TxJob {
                frame: frame(0x25F, &[0, 0, 0x01, 0, 0, 0, 0, 0]),
                period: Duration::from_millis(5),
                next_due: SimTime::ZERO,
                counter: None,
                checksum: None,
                sent: 0,
            },
            now,
        );
        let mut events = Vec::new();
        for _ in 0..200 {
            world.step(Duration::from_millis(1), &mut events);
        }
        let full = world.active_full().unwrap();
        assert!(full.viewed_tx().jobs[0].sent >= 30, "sent {} frames in 200 ms", full.viewed_tx().jobs[0].sent);
        // The spoofed left-stalk request reaches the body module.
        assert!(full.vehicle.outputs().left_blinking, "left indicator should be commanded on");
    }

    /// The "Gauge lies" mission, end to end: capture 1A4, recover its counter
    /// and checksum with the solver, then spoof the speed past the real ECU.
    #[test]
    fn crack_then_spoof_makes_the_cluster_lie() {
        use crate::sim::scenario::Scenario;
        use can_core::{CanId, ChecksumAlgorithm, ChecksumSpec, SignalDef};

        let mut world = world(Scenario::Parked, 11);
        let id = CanId::standard(0x1A4).unwrap();
        let mut events = Vec::new();

        // Capture a few seconds of the ABS message.
        let mut samples: Vec<[u8; 8]> = Vec::new();
        for _ in 0..3000 {
            world.step(Duration::from_millis(1), &mut events);
            for (_, e) in events.drain(..) {
                if e.frame.id() == id && e.frame.len() == 8 {
                    samples.push(e.frame.data().try_into().unwrap());
                }
            }
        }
        assert!(samples.len() > 50, "captured {} frames", samples.len());

        // The solver recovers the real counter and checksum.
        let refs: Vec<&[u8]> = samples.iter().map(|f| f.as_slice()).collect();
        let counter = can_core::find_counters(&refs);
        assert_eq!(counter.first().map(|c| (c.start_bit, c.length, c.step)), Some((52, 4, 1)), "counter: {counter:?}");
        let real = ChecksumSpec { algorithm: ChecksumAlgorithm::CRC8_SAE_J1850, byte_index: 7, data_id: Some(0xA4) };
        let checksums = can_core::find_checksums(&refs);
        assert!(checksums.iter().any(|g| g.spec == real), "checksums: {checksums:?}");

        // Build the spoof the way the Transmit tool would: 80 km/h, with the
        // recovered counter (seeded from the last value on the bus) and checksum.
        let def = SignalDef::little_endian("counter", 52, 4);
        let seed = (def.extract_raw(samples.last().unwrap()).unwrap() + 1) % 16;
        let mut speed = [0u8; 8];
        SignalDef::big_endian("speed", 7, 16).scale_offset(0.01, 0.0).encode(&mut speed, 80.0).unwrap();
        let now = world.now();
        world.active_full_mut().unwrap().viewed_tx_mut().start(
            TxJob {
                frame: frame(0x1A4, &speed),
                period: Duration::from_millis(5),
                next_due: SimTime::ZERO,
                counter: Some(AutoCounter { def, value: seed, step: 1 }),
                checksum: Some(real),
                sent: 0,
            },
            now,
        );

        // Run two seconds and sample what the cluster believes.
        let mut high = 0;
        let mut total = 0;
        for _ in 0..2000 {
            world.step(Duration::from_millis(1), &mut events);
            events.clear();
            total += 1;
            if world.active_snapshot().outputs.cluster_speed_kph >= 60.0 {
                high += 1;
            }
        }
        assert!(world.active_snapshot().speed_kph < 0.1, "the car is really parked");
        // Out-pacing the 20 ms ECU, the cluster shows the lie most of the time.
        assert!(high * 100 / total >= 80, "cluster read >=60 km/h only {}% of the time", high * 100 / total);
    }
}
