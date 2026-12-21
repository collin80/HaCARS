//! Challenges must be solvable the way their hints say, whatever makes a round has.

use std::collections::BTreeSet;
use std::time::Duration;

use can_core::{BusId, NodeId};
use vehicle_sim::{DriverInput, EcuKind, MessageSpec, Semantic, TurnStalk, VehicleLayout};

use super::act3_tests::Play;
use super::data::{Campaign, Check, Goal};
use super::progress::KESTREL;
use crate::sim::scenario::MissionCar;
use crate::sim::tester::Target;
use crate::sim::traffic::{Diff, DiffHit};

const ROUNDS: std::ops::Range<u64> = 1..25;

fn layout(p: &Play) -> VehicleLayout {
    p.world.active_full().unwrap().vehicle.layout().clone()
}

/// The messages that change when the driver does `act`.
fn moved_by(p: &mut Play, act: impl Fn(&mut DriverInput)) -> BTreeSet<u32> {
    moved_by_with(Diff::default(), p, act)
}

fn moved_by_with(mut diff: Diff, p: &mut Play, act: impl Fn(&mut DriverInput)) -> BTreeSet<u32> {
    p.run(1000);
    diff.start_baseline();
    for watching in [false, true] {
        if watching {
            diff.start_watching();
            let mut input = DriverInput::default();
            act(&mut input);
            p.world.set_player_input(input);
        }
        p.log.clear();
        p.run(3000);
        p.log.iter().for_each(|e| diff.push(e));
    }
    let id = |h: DiffHit| match h {
        DiffHit::NewId(id) | DiffHit::Bit { id, .. } => id.raw(),
    };
    diff.hits().into_iter().map(id).collect()
}

/// Forges `value` in a message every 4 ms, with the counter and checksum it may have, and
/// returns for how many of 1000 frames the car did what was asked.
fn forge(p: &mut Play, m: &MessageSpec, semantic: Semantic, value: f64, goal: Goal) -> u32 {
    p.run(1500);
    let bus = layout(p).bus_of(m.sender).unwrap();
    let mut frame = p.log.iter().rev().find(|e| e.frame.id() == m.def.id).unwrap().frame;
    m.find(semantic).unwrap().encode(frame.data_mut(), value).unwrap();
    let mut held = 0;
    for _ in 0..1000 {
        if let Some(counter) = m.counter_signal() {
            let n = counter.extract_raw(frame.data()).unwrap();
            counter.insert_raw(frame.data_mut(), (n + 1) % (1 << counter.length)).unwrap();
        }
        if let Some(checksum) = m.checksum {
            checksum.apply(frame.data_mut());
        }
        p.world.inject_active(bus, frame, NodeId::ATTACKER);
        p.run(4);
        let s = p.world.active_snapshot();
        held += u32::from(goal.met(&s.outputs) && !goal.genuine(&s.state.unwrap()));
    }
    held
}

/// Anybody can read the file, and knows the Kestrels.
#[test]
fn no_answer_can_be_looked_up() {
    for c in Campaign::load().unwrap().challenges {
        assert!(matches!(c.car, MissionCar::Stranger | MissionCar::BigStranger) && c.fleet.is_none(), "{}", c.id);
        for o in &c.objectives {
            let from_the_car = matches!(
                o.check,
                Check::FindMessage(_)
                    | Check::FindSignal(_)
                    | Check::ReadValue { .. }
                    | Check::Vin
                    | Check::Cause { .. }
                    | Check::Drive(_)
            );
            assert!(from_the_car, "{}: {:?} is the same in every round", c.id, o.check);
        }
        for makes in ROUNDS {
            let p = Play::start_with(&c.id, 1, makes);
            let buses = layout(&p).buses.len();
            assert_ne!(layout(&p).make, KESTREL);
            assert_eq!(buses > 1, c.car == MissionCar::BigStranger, "{}: {buses} buses", c.id);
        }
    }
}

#[test]
fn first_contact() {
    for makes in ROUNDS {
        let mut p = Play::start_with("c-brake", 1, makes);
        let l = layout(&p);
        let (m, _) = l.find(Semantic::BrakePedal).unwrap();
        let moved = moved_by(&mut p, |i| i.brake = 1.0);
        let fast: Vec<u32> = moved.iter().copied().filter(|&id| id < 0x280).collect();
        assert_eq!(fast, [m.def.id.raw()], "makes {makes}: {moved:X?} moved");
        assert!([10, 20].map(Duration::from_millis).contains(&m.period));
    }
}

#[test]
fn papers_please() {
    for makes in ROUNDS {
        let mut p = Play::start_with("c-papers", 1, makes);
        p.run(500);
        let vin = p.ask(Target::Ecu(0), &[0x22, 0xF1, 0x90]).remove(0);
        assert_eq!(std::str::from_utf8(&vin[3..]).unwrap(), p.world.active_full().unwrap().vehicle.vin());
    }
}

#[test]
fn speed_reading() {
    for makes in ROUNDS {
        let p = Play::start_with("c-speed", 1, makes);
        let l = layout(&p);
        let (_, s) = l.find(Semantic::VehicleSpeed).unwrap();
        assert!([0.01, 0.05, 0.1, 0.0625].contains(&s.scale) && (12..=16).contains(&s.length), "as the hints promise");
        assert_eq!(s.offset, 0.0);
    }
}

#[test]
fn make_some_noise() {
    for makes in ROUNDS {
        let mut p = Play::start_with("c-horn", 1, makes);
        let l = layout(&p);
        let (m, _) = l.find(Semantic::HornSwitch).unwrap();
        assert!(m.carries(Semantic::TurnStalk) && m.carries(Semantic::HeadlightSwitch));
        // In some makes these bits are right above a counter, where the tool doesn't look by itself.
        let everything = || {
            let mut diff = Diff::default();
            diff.ignore_counters = false;
            diff
        };
        let pressed = moved_by_with(everything(), &mut p, |i| i.turn_stalk = TurnStalk::Left);
        assert!(pressed.contains(&m.def.id.raw()), "makes {makes}");
        let mut p = Play::start_with("c-horn", 1, makes);
        assert!(moved_by_with(everything(), &mut p, |i| i.horn = true).contains(&m.def.id.raw()), "makes {makes}");
        let mut p = Play::start_with("c-horn", 1, makes);
        let shown = moved_by(&mut p, |i| i.horn = true);
        assert!(shown.is_empty() || shown == [m.def.id.raw()].into(), "makes {makes}: {shown:X?}");
        p.world.set_player_input(DriverInput::default());
        let held = forge(&mut p, m, Semantic::HornSwitch, 1.0, Goal::Horn);
        assert!(held > 900, "makes {makes}: sounding for {held} of 1000");
    }
}

#[test]
fn tall_tale() {
    for makes in ROUNDS {
        let mut p = Play::start_with("c-cluster", 1, makes);
        let l = layout(&p);
        let (m, _) = l.find(Semantic::VehicleSpeed).unwrap();
        assert!(m.checksum.is_some() && m.counter_signal().is_some(), "as the hints promise");
        let held = forge(&mut p, m, Semantic::VehicleSpeed, 220.0, Goal::ClusterSpeedAtLeast(200.0));
        assert!(held > 800, "makes {makes}: 200 km/h for {held} of 1000");
    }
}

#[test]
fn trade_secret() {
    for makes in ROUNDS {
        let mut p = Play::start_with("c-locks", 1, makes);
        let l = layout(&p);
        let radio = l.bus_of(EcuKind::Infotainment).unwrap();
        if radio != BusId(0) {
            assert!(p.world.view_bus(radio));
        }
        p.run(36_000);
        // What goes by on the radio's bus: seeds, keys, and the setting that's read.
        let heard: Vec<(u32, Vec<u8>)> = p
            .log
            .iter()
            .filter(|e| e.bus == radio && (0x7E1..0x7F0).contains(&e.frame.id().raw()))
            .map(|e| (e.frame.id().raw(), e.frame.data().to_vec()))
            .collect();
        let said = |prefix: &[u8]| -> Vec<(u32, u16)> {
            let fits = heard.iter().filter(|(_, d)| d.starts_with(prefix));
            fits.map(|(id, d)| (*id, u16::from_be_bytes([d[prefix.len()], d[prefix.len() + 1]]))).collect()
        };
        let (seeds, keys, reads) = (said(&[4, 0x67, 1]), said(&[4, 0x27, 2]), said(&[3, 0x22]));
        assert!(seeds.len() >= 2 && seeds.len() == keys.len() && !reads.is_empty(), "makes {makes}: {heard:X?}");
        assert!(heard.iter().all(|(_, d)| d[1] != 0x7F), "makes {makes}: the car refused its own workshop");
        assert_eq!(seeds[0].0, keys[0].0 + 8);

        let turn = (0..16).find(|&n| (seeds[0].1 ^ seeds[1].1).rotate_left(n) == keys[0].1 ^ keys[1].1).unwrap();
        let constant = seeds[0].1.rotate_left(turn) ^ keys[0].1;
        let ecu = Target::Ecu((keys[0].0 - 0x7E0) as u8);
        let now = p.world.now();
        assert_eq!(p.ask(ecu, &[0x10, 3]).len(), 1);
        p.tester().set_keepalive(Some(ecu), now);
        let seed = p.ask(ecu, &[0x27, 1]).remove(0);
        let [hi, lo] = (u16::from_be_bytes([seed[2], seed[3]]).rotate_left(turn) ^ constant).to_be_bytes();
        assert_eq!(p.ask(ecu, &[0x27, 2, hi, lo]), [[0x67, 2]], "makes {makes}");
        assert!(!Goal::AutoLockAtLeast(100).met(&p.world.active_snapshot().outputs));
        let [a, b] = reads[0].1.to_be_bytes();
        p.ask(ecu, &[0x2E, a, b, 0x64]);
        assert!(Goal::AutoLockAtLeast(100).met(&p.world.active_snapshot().outputs), "makes {makes}");
    }
}
