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
//! itself (see [`can_core::solve`] for working those out). With the car's key it
//! can also carry a MAC (see [`can_core::auth`]).

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use can_core::{AuthSpec, BusId, CanFrame, CanId, ChecksumSpec, MacKey, NodeId, SignalDef, SimTime};
use vehicle_sim::Vehicle;

use super::tester::Tester;

/// The longest that a program's frame waits for the one before it.
const LONGEST_GAP: Duration = Duration::from_secs(1);
/// When this many frames wait for the bus, a program's stay behind.
const ADAPTER_ROOM: usize = 32;
/// Gaps up to this long are kept exactly.
const SHORT_GAP: Duration = Duration::from_millis(50);

/// A field that counts up on every send, to satisfy a rolling-counter check.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutoCounter {
    pub def: SignalDef,
    /// The next value to write. Seed it from the counter seen on the bus so the
    /// first frame looks fresh to the receiver. The frame gets as many of its
    /// low bits as fit; with a MAC, the rest is the freshness value.
    pub value: u64,
    pub step: u64,
}

impl AutoCounter {
    /// Writes the next value and returns it.
    fn stamp(&mut self, data: &mut [u8]) -> u64 {
        let value = self.value;
        let _ = self.def.insert_raw(data, value);
        self.value = value.wrapping_add(self.step);
        value
    }
}

/// Writes a MAC on every send.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct AutoAuth {
    pub spec: AuthSpec,
    pub key: MacKey,
}

/// A frame sent repeatedly at a fixed period.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TxJob {
    /// The base payload. The counter, MAC and checksum are stamped onto a copy.
    pub frame: CanFrame,
    pub period: Duration,
    pub next_due: SimTime,
    pub counter: Option<AutoCounter>,
    pub checksum: Option<ChecksumSpec>,
    /// Needs a counter.
    pub auth: Option<AutoAuth>,
    pub sent: u64,
    /// Tells it from the others on its bus. [`Transmitter::start`] chooses it.
    pub serial: u32,
}

impl TxJob {
    /// The freshness value it would send next, if it sends a MAC.
    fn next_freshness(&self) -> Option<(CanId, u64)> {
        self.auth?;
        Some((self.frame.id(), self.counter.as_ref()?.value))
    }

    fn finalize(&mut self) -> CanFrame {
        let mut frame = self.frame;
        let id = frame.id();
        let data = frame.data_mut();
        let value = self.counter.as_mut().map(|c| c.stamp(data));
        if let (Some(auth), Some(freshness)) = (&self.auth, value) {
            auth.spec.apply(&auth.key, id, data, freshness as u32);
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
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct TxJobView {
    pub serial: u32,
    pub id: can_core::CanId,
    pub period: Duration,
    pub sent: u64,
    pub has_counter: bool,
    pub has_checksum: bool,
    pub has_mac: bool,
}

/// How much may be sent on a bus, where two teams share it.
#[derive(Clone, Copy, Debug)]
pub struct Limit {
    per_sec: f64,
    at_once: f64,
    left: f64,
    counted: SimTime,
}

impl Limit {
    pub fn new(per_sec: f64, at_once: f64) -> Self {
        Self { per_sec, at_once, left: at_once, counted: SimTime::ZERO }
    }
}

/// Lets frames through to the bus, as somebody's.
struct Gate {
    limit: Option<Limit>,
    rival: bool,
}

impl Gate {
    fn open(&self) -> bool {
        self.limit.is_none_or(|l| l.left >= 1.0)
    }

    /// Sends a frame, unless there have been too many. That one is lost.
    fn send(&mut self, vehicle: &mut Vehicle, bus: BusId, frame: CanFrame, external: bool) {
        if !self.open() {
            return;
        }
        if let Some(limit) = &mut self.limit {
            limit.left -= 1.0;
        }
        let origin = match (external, self.rival) {
            (false, false) => NodeId::ATTACKER,
            (true, false) => NodeId::EXTERNAL,
            (false, true) => NodeId::RIVAL,
            (true, true) => NodeId::RIVAL_EXTERNAL,
        };
        vehicle.inject_from(bus, frame, origin);
    }
}

/// Everything the player is sending on one bus. Owned by the sim thread.
#[derive(Default)]
pub struct Transmitter {
    /// Frames to inject on the next step and then forget (one-shot sends).
    pub once: Vec<CanFrame>,
    pub jobs: Vec<TxJob>,
    pub replay: Option<Replay>,
    /// What a program of the player's is sending, and when it's due.
    pub scripted: VecDeque<(SimTime, CanFrame)>,
    /// When the last of those was sent, by the program's clock, and when it's due.
    script_last: Option<(SimTime, SimTime)>,
    /// The next freshness value of each ID sent with a MAC. The receivers have
    /// moved on that far, even if the real sender hasn't.
    freshness: HashMap<CanId, u64>,
    /// The number of the last job started.
    last_serial: u32,
    /// Diagnostic requests and their answers.
    pub tester: Tester,
    /// Frames from real tools, where they can't go straight to the bus.
    pub external: Vec<CanFrame>,
    pub limit: Option<Limit>,
    /// It's the second team's.
    pub rival: bool,
}

impl Transmitter {
    /// A transmitter for one bus. `fd` makes its diagnostic tester use CAN FD.
    pub fn new(fd: bool) -> Self {
        Self { tester: Tester::new(fd), ..Self::default() }
    }

    /// Whether there's nothing to send, now or later.
    pub fn idle(&self) -> bool {
        self.once.is_empty()
            && self.jobs.is_empty()
            && self.replay.is_none()
            && self.scripted.is_empty()
            && self.tester.idle()
    }

    /// Injects everything due at or before the car's current time onto `bus`.
    pub fn pump(&mut self, vehicle: &mut Vehicle, bus: BusId) {
        let now = vehicle.now();
        if let Some(limit) = &mut self.limit {
            let since = now.saturating_duration_since(limit.counted).as_secs_f64();
            (limit.left, limit.counted) = ((limit.left + since * limit.per_sec).min(limit.at_once), now);
        }
        let mut gate = Gate { limit: self.limit, rival: self.rival };
        self.tester.poll(now, &mut self.once);
        for frame in self.external.drain(..) {
            gate.send(vehicle, bus, frame, true);
        }
        for frame in self.once.drain(..) {
            gate.send(vehicle, bus, frame, false);
        }
        // A real adapter has room for a few frames too, and then the program has to wait.
        while let Some(&(_, frame)) = self.scripted.front().filter(|(due, _)| *due <= now) {
            if vehicle.waiting(bus) >= ADAPTER_ROOM || !gate.open() {
                break;
            }
            gate.send(vehicle, bus, frame, false);
            self.scripted.pop_front();
        }
        for job in &mut self.jobs {
            let due = job.next_due <= now;
            // Guard against a zero period (treat it as a single send).
            if job.period.is_zero() {
                gate.send(vehicle, bus, job.finalize(), false);
                job.next_due = now + Duration::from_secs(3600);
                self.freshness.extend(job.next_freshness());
                continue;
            }
            while job.next_due <= now {
                let frame = job.finalize();
                gate.send(vehicle, bus, frame, false);
                job.next_due += job.period;
            }
            if due {
                self.freshness.extend(job.next_freshness());
            }
        }
        if let Some(replay) = &mut self.replay {
            while let Some((offset, frame)) = replay.frames.get(replay.index).copied() {
                if replay.start + offset > now {
                    break;
                }
                gate.send(vehicle, bus, frame, false);
                replay.index += 1;
            }
            if replay.index >= replay.frames.len() {
                self.replay = None;
            }
        }
        self.limit = gate.limit;
    }

    /// Carries on after the last frame we sent with a MAC, if that's further
    /// than the bus has shown.
    fn catch_up(&self, job: &mut TxJob) {
        let sent = self.freshness.get(&job.frame.id()).copied();
        if let (Some(next), true, Some(counter)) = (sent, job.auth.is_some(), &mut job.counter) {
            counter.value = counter.value.max(next);
        }
    }

    /// Sends a job's frame a single time.
    pub fn send_once(&mut self, mut job: TxJob) {
        self.catch_up(&mut job);
        self.once.push(job.finalize());
        self.freshness.extend(job.next_freshness());
    }

    /// Schedules a periodic job to begin now.
    pub fn start(&mut self, mut job: TxJob, now: SimTime) {
        self.catch_up(&mut job);
        job.next_due = now;
        job.sent = 0;
        self.last_serial += 1;
        job.serial = self.last_serial;
        self.jobs.push(job);
    }

    /// Ends a periodic job, if it's still running.
    pub fn stop(&mut self, serial: u32) {
        self.jobs.retain(|j| j.serial != serial);
    }

    /// Begins replaying `frames` (offsets relative to the first) now.
    pub fn replay(&mut self, frames: Vec<(Duration, CanFrame)>, now: SimTime) {
        if !frames.is_empty() {
            self.replay = Some(Replay { frames, start: now, index: 0 });
        }
    }

    /// Sends what a program has sent, with the gaps it left. `frames` have the times of its own
    /// clock, which is behind this one by as long as news takes to get there and back.
    pub fn follow_script(&mut self, frames: &[(SimTime, CanFrame)], now: SimTime) {
        for &(at, frame) in frames {
            let due = match self.script_last {
                None => now,
                Some((last_at, last_due)) => {
                    let gap = at.saturating_duration_since(last_at).min(LONGEST_GAP);
                    let gap = match last_due.saturating_duration_since(now) {
                        // Nothing's waiting. If it left a longer gap than this it won't mind
                        // that it's a little shorter, but it may want an answer in time.
                        Duration::ZERO => gap.min(SHORT_GAP),
                        // After a hitch, catch up.
                        late if late > SHORT_GAP * 2 => gap * 9 / 10,
                        _ => gap,
                    };
                    now.max(last_due + gap)
                }
            };
            self.script_last = Some((at, due));
            self.scripted.push_back((due, frame));
        }
    }

    pub fn views(&self) -> Vec<TxJobView> {
        self.jobs
            .iter()
            .map(|j| TxJobView {
                serial: j.serial,
                id: j.frame.id(),
                period: j.period,
                sent: j.sent,
                has_counter: j.counter.is_some(),
                has_checksum: j.checksum.is_some(),
                has_mac: j.auth.is_some(),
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

    /// A program sends every 5 ms, and what it sends arrives in batches, some of them late.
    #[test]
    fn a_program_keeps_its_rhythm() {
        let mut tx = Transmitter::new(false);
        let ms = SimTime::from_millis;
        let mut sent: Vec<SimTime> = Vec::new();
        let mut program = 0;
        for now in 0..2000 {
            // 60 pictures a second, and a hitch in the middle.
            if now % 16 == 0 && !(700..1000).contains(&now) {
                let batch: Vec<_> =
                    (program..).map(|n| ms(n * 5)).take_while(|&t| t + Duration::from_millis(16) <= ms(now)).collect();
                program += batch.len() as u64;
                tx.follow_script(&batch.iter().map(|&t| (t, frame(0x100, &[]))).collect::<Vec<_>>(), ms(now));
            }
            while tx.scripted.front().is_some_and(|(due, _)| *due <= ms(now)) {
                tx.scripted.pop_front();
                sent.push(ms(now));
            }
        }
        // (400, less what the hitch cost, of which it has made up a third.)
        assert!(sent.len() > 340, "{}", sent.len());
        let gaps: Vec<u128> = sent.windows(2).map(|w| (w[1].saturating_duration_since(w[0])).as_millis()).collect();
        assert!(gaps.iter().all(|&g| g >= 4), "{gaps:?}");
        assert!(gaps.iter().filter(|&&g| g > 8).count() < 5, "{gaps:?}");
        // An answer after a pause goes out at once.
        tx.scripted.clear();
        tx.follow_script(&[(ms(9000), frame(0x100, &[]))], ms(9050));
        assert_eq!(tx.scripted.pop_front().unwrap().0, ms(9050));
    }

    #[test]
    fn a_flood_doesnt_pile_up_on_the_bus() {
        let mut world = world(Scenario::Parked, 1);
        let mut out = Vec::new();
        for ms in 0..3000u64 {
            let now = world.now();
            let batch: Vec<_> =
                (0..20).map(|n| (SimTime::from_micros(ms * 1000 + n * 50), frame(0x7FF, &[]))).collect();
            let full = world.active_full_mut().unwrap();
            if full.viewed_tx().scripted.len() < 1000 {
                full.viewed_tx_mut().follow_script(&batch, now);
            }
            world.step(Duration::from_millis(1), &mut out);
            assert!(world.active_full().unwrap().vehicle.waiting(BusId(0)) < ADAPTER_ROOM + 20);
        }
        assert!(out.iter().filter(|(_, e)| e.frame.id().raw() == 0x7FF).count() > 15_000);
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
            auth: None,
            sent: 0,
            serial: 0,
        };
        let f0 = job.finalize();
        let f1 = job.finalize();
        assert_eq!(f0.data()[6] & 0x0F, 3);
        assert_eq!(f1.data()[6] & 0x0F, 4);
        assert!(spec.verify(f0.data()) && spec.verify(f1.data()));
        assert_eq!(job.sent, 2);
    }

    /// The Lanner's speed, the whole way: scan the cluster for its secrets, read
    /// the key, find the freshness value, and forge.
    #[test]
    fn scan_then_forge_the_authenticated_speed() {
        use crate::sim::scenario::{MissionCar, Setup};
        use crate::sim::tester::{Entry, Target};

        let setup = Setup { scenario: Scenario::Parked, car: MissionCar::Lanner, traffic: 0, ..Default::default() };
        let mut world = setup.build(&Arc::new(RoadNetwork::city(1)), 7);
        let id = CanId::standard(0x0B2).unwrap();
        let mut seen = Vec::new();
        let mut run = |world: &mut World, ms: u32| {
            let mut shown = 0;
            for _ in 0..ms {
                let mut events = Vec::new();
                world.step(Duration::from_millis(1), &mut events);
                seen.extend(events.iter().filter(|(_, e)| e.frame.id() == id).map(|(_, e)| e.frame));
                shown += u32::from(world.active_snapshot().outputs.cluster_speed_kph > 100.0);
            }
            (shown, seen.last().copied())
        };
        let now = world.now();
        world.active_full_mut().unwrap().viewed_tx_mut().tester.scan(3, 0x0400..=0x04FF, now);
        run(&mut world, 6000);
        let full = world.active_full().unwrap();
        assert!(full.viewed_tx().tester.idle(), "the scan is over");
        let answers: Vec<Vec<u8>> = full
            .viewed_tx()
            .tester
            .log()
            .filter_map(|e| if let Entry::Response(r) = &e.entry { Some(r.clone()) } else { None })
            .collect();
        assert_eq!(answers.iter().map(|a| a[2]).collect::<Vec<_>>(), [0x00, 0x10, 0x12], "{answers:?}");
        let key = MacKey::new(answers[1][3..].try_into().unwrap());
        assert_eq!(full.vehicle.network_key(), key.bytes());
        assert_eq!(Target::Ecu(3).id(), CanId::Standard(0x7E3));

        let spec = AuthSpec { first: 2, mac_len: 4 };
        let def = SignalDef::little_endian("counter", 16, 8);
        let checksum =
            ChecksumSpec { algorithm: ChecksumAlgorithm::CRC16_CCITT_FALSE, byte_index: 0, data_id: Some(0x5C1E) };
        let mut last = run(&mut world, 100).1.unwrap();
        // The second time round, the receivers are far ahead of the real sender.
        for round in 0..2 {
            let found = spec.find_freshness(&key, id, last.data(), &def).unwrap();
            let mut base = last;
            SignalDef::big_endian("speed", 14 * 8 + 7, 16)
                .scale_offset(0.01, 0.0)
                .encode(base.data_mut(), 150.0)
                .unwrap();
            let job = TxJob {
                frame: base,
                period: Duration::from_millis(3),
                next_due: SimTime::ZERO,
                counter: Some(AutoCounter { def: def.clone(), value: u64::from(found) + 1, step: 1 }),
                checksum: Some(checksum),
                auth: Some(AutoAuth { spec, key }),
                sent: 0,
                serial: 0,
            };
            let now = world.now();
            world.active_full_mut().unwrap().viewed_tx_mut().start(job, now);
            let (shown, _) = run(&mut world, 1000);
            assert!(shown > 900, "round {round}: shown for {shown} of 1000 ms");
            world.active_full_mut().unwrap().viewed_tx_mut().jobs.clear();
            last = run(&mut world, 200).1.unwrap();
        }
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
                auth: None,
                sent: 0,
                serial: 0,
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
                auth: None,
                sent: 0,
                serial: 0,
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
