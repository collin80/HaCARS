//! Act 3 must be solvable the way its hints say.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, CanId, ChecksumAlgorithm, ChecksumSpec, NodeId, SignalDef};

use super::data::{Campaign, Check, Goal, Mission};
use super::grade::{Verdict, grade_id_set, grade_text};
use crate::sim::cities::City;
use crate::sim::roads::RoadNetwork;
use crate::sim::tester::{Entry, Target, Tester};
use crate::sim::world::World;

pub(super) struct Play {
    pub mission: Mission,
    pub world: World,
    pub log: Vec<BusEvent>,
}

impl Play {
    pub fn start(id: &str, seed: u64) -> Self {
        Self::start_with(id, seed, 1)
    }

    pub fn start_with(id: &str, seed: u64, makes: u64) -> Self {
        Self::start_in(1.into(), id, seed, makes)
    }

    pub fn start_in(city: City, id: &str, seed: u64, makes: u64) -> Self {
        let mission = Campaign::load().unwrap().mission(id).unwrap().1.clone();
        let world = mission.setup(15, makes).build(&Arc::new(RoadNetwork::new(city)), seed);
        Self { mission, world, log: Vec::new() }
    }

    pub fn run(&mut self, ms: u32) {
        let mut out = Vec::new();
        for _ in 0..ms {
            self.world.step(Duration::from_millis(1), &mut out);
        }
        self.log.extend(out.into_iter().map(|(_, e)| e));
    }

    pub(super) fn tester(&mut self) -> &mut Tester {
        &mut self.world.active_full_mut().unwrap().viewed_tx_mut().tester
    }

    /// Asks with the UDS tool and returns the answers.
    pub(super) fn ask(&mut self, target: Target, request: &[u8]) -> Vec<Vec<u8>> {
        let now = self.world.now();
        self.tester().clear_log();
        self.tester().request(target, request, now);
        self.run(100);
        let answer = |e: &Entry| if let Entry::Response(r) = e { Some(r.clone()) } else { None };
        self.tester().log().filter_map(|e| answer(&e.entry)).collect()
    }

    pub fn check(&self, i: usize) -> &Check {
        &self.mission.objectives[i].check
    }

    fn accepts(&self, i: usize, text: &str) -> bool {
        let verdict = match self.check(i) {
            Check::Text(answers) => grade_text(answers, text),
            Check::IdSet(ids) => grade_id_set(ids, text),
            Check::Vin => grade_text(&[self.world.active_full().unwrap().vehicle.vin()], text),
            other => panic!("{other:?}"),
        };
        verdict == Verdict::Correct
    }

    fn goal(&self, i: usize) -> bool {
        let Check::Cause { goal, .. } = self.check(i) else { panic!() };
        goal.met(&self.world.active_snapshot().outputs)
    }

    fn alerts(&self) -> usize {
        self.world.active_snapshot().alerts.unwrap().len()
    }
}

#[test]
fn segmented() {
    let mut p = Play::start("a3-segmented", 1);
    assert!(!p.world.view_bus(BusId(0)), "the other buses are out of reach");
    p.world.inject_active(BusId(1), CanFrame::classic(CanId::Standard(0x25F), &[0]).unwrap(), NodeId::EXTERNAL);
    assert_eq!(p.world.active_snapshot().stats.frames_injected, 0, "for real tools too");
    p.run(5000);
    assert!(p.log.iter().all(|e| e.bus == BusId(2)));
    let ids: BTreeSet<String> = p.log.iter().map(|e| e.frame.id().to_string()).collect();
    assert!(p.accepts(0, &ids.into_iter().collect::<Vec<_>>().join(" ")));
}

#[test]
fn ask_nicely() {
    let mut p = Play::start("a3-diagnostics", 2);
    p.run(500);
    let present = p.ask(Target::Everyone, &[0x3E, 0]).len();
    assert_eq!(*p.check(0), Check::Number { answer: present as f64, tolerance: 0.0 });
    let text = |r: &[Vec<u8>]| String::from_utf8(r[0][3..].to_vec()).unwrap();
    let vin = text(&p.ask(Target::Ecu(0), &[0x22, 0xF1, 0x90]));
    assert!(p.accepts(1, &vin) && !p.accepts(1, "0KM"));
    let version = text(&p.ask(Target::Ecu(1), &[0x22, 0xF1, 0x89]));
    assert!(p.accepts(2, &version));
}

#[test]
fn shared_secret() {
    let mut p = Play::start("a3-security", 3);
    p.run(36_000);
    // Two or more visits, each with its seed and key in plain sight.
    let seen = |id: u16, prefix: [u8; 3]| -> Vec<u16> {
        let on = p.log.iter().filter(|e| e.frame.id() == CanId::Standard(id));
        let data = on.map(|e| e.frame.data()).filter(|d| d.starts_with(&prefix));
        data.map(|d| u16::from_be_bytes([d[3], d[4]])).collect()
    };
    let (seeds, keys) = (seen(0x7EA, [4, 0x67, 1]), seen(0x7E2, [4, 0x27, 2]));
    assert!(seeds.len() >= 2 && seeds.len() == keys.len(), "{seeds:X?} {keys:X?}");
    let constants: BTreeSet<u16> = seeds.iter().zip(&keys).map(|(s, k)| s ^ k).collect();
    assert_eq!(constants.len(), 1);
    let constant = constants.into_iter().next().unwrap();
    assert!(p.accepts(0, &format!("{constant:04X}")));
    let read = [3, 0x22, 0x03, 0x00];
    assert!(p.log.iter().any(|e| e.frame.data().starts_with(&read)), "the data ID is there to be seen");
    assert!(!p.goal(1), "the workshop changes nothing");

    // The player's turn, slowly, straight through the workshop's next visits.
    let bcm = Target::Ecu(2);
    let now = p.world.now();
    assert_eq!(p.ask(bcm, &[0x10, 3]).len(), 1);
    p.tester().set_keepalive(Some(bcm), now);
    p.run(20_000);
    let seed = p.ask(bcm, &[0x27, 1]).remove(0);
    p.run(20_000);
    let [hi, lo] = (u16::from_be_bytes([seed[2], seed[3]]) ^ constant).to_be_bytes();
    assert_eq!(p.ask(bcm, &[0x27, 2, hi, lo]), [[0x67, 2]]);
    assert_eq!(p.ask(bcm, &[0x2E, 3, 0, 0x64]), [[0x6E, 3, 0]]);
    assert!(p.goal(1));
    assert_eq!(p.alerts(), 0);
}

/// Two tools make the workshop's visits, and only their filler bytes differ.
#[test]
fn a_second_tester_visits() {
    let mut p = Play::start("a3-security", 3);
    p.run(80_000); // six visits
    let on = |id: u16| p.log.iter().filter(move |e| e.frame.id() == CanId::Standard(id)).map(|e| e.frame.data());
    let last_byte = |prefix: &[u8]| -> Vec<u8> { on(0x7E2).filter(|d| d.starts_with(prefix)).map(|d| d[7]).collect() };
    let visits = [0x00, 0x5A, 0x00, 0x00, 0x5A, 0x00];
    for request in [&[2, 0x10, 3][..], &[2, 0x27, 1], &[4, 0x27, 2], &[3, 0x22, 3, 0], &[2, 0x10, 1]] {
        assert_eq!(last_byte(request), visits, "{request:X?}");
    }
    let unlocked = on(0x7EA).filter(|d| d.starts_with(&[2, 0x67, 2])).count();
    assert_eq!(unlocked, visits.len(), "both know the key");
    assert!(on(0x7EA).all(|d| d[7] == 0xAA), "the ECU has a filler of its own");
}

/// The hinted way: wait for a stop, pause, send one frame, run.
#[test]
fn quiet_please() {
    for seed in 0..4 {
        let mut p = Play::start("a3-quiet", seed);
        assert!(p.mission.quiet);
        assert_eq!(*p.check(1), Check::Cause { goal: Goal::DoorsUnlocked, hold: 2.0 });
        let waiting = |w: &World| {
            let s = w.active_snapshot();
            s.outputs.doors_locked && s.speed_kph < 0.1
        };
        while !waiting(&p.world) {
            p.log.clear();
            p.run(50);
            assert!(p.world.now().as_secs_f64() < 300.0, "seed {seed}: never stopped at a light");
        }
        let counter = SignalDef::little_endian("c", 48, 4);
        let last = p.log.iter().rev().find(|e| e.bus == BusId(0) && e.frame.id() == CanId::Standard(0x0C4)).unwrap();
        let next = (counter.extract_raw(last.frame.data()).unwrap() + 1) % 16;
        let mut frame = CanFrame::classic(CanId::Standard(0x0C4), &[0; 8]).unwrap();
        counter.insert_raw(frame.data_mut(), next).unwrap();
        ChecksumSpec { algorithm: ChecksumAlgorithm::Xor8, byte_index: 7, data_id: None }.apply(frame.data_mut());
        p.world.active_full_mut().unwrap().viewed_tx_mut().once.push(frame);
        p.run(20);
        let mut held = 0;
        while p.goal(1) && held < 30_000 {
            p.run(10);
            held += 10;
        }
        assert!(held >= 2000, "seed {seed}: unlocked for {held} ms");
        assert_eq!(p.alerts(), 0);
    }
}

#[test]
fn flooding_is_not_quiet() {
    let mut p = Play::start("a3-quiet", 1);
    p.run(1500);
    for _ in 0..200 {
        let frame = CanFrame::classic(CanId::Standard(0x0C4), &[0; 8]).unwrap();
        p.world.active_full_mut().unwrap().viewed_tx_mut().once.push(frame);
        p.run(5);
    }
    assert_eq!(p.alerts(), 1);
}
