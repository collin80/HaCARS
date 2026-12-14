//! Act 4 must be solvable the way its hints say, whatever the seed.

use std::collections::BTreeMap;

use can_core::{BusId, CanFrame, CanId, NodeId};
use vehicle_sim::reference::kestrel_merlin;
use vehicle_sim::{EcuKind, Semantic};

use super::act3_tests::Play;
use super::data::{Campaign, Check, Goal, TimeOfDay};
use super::grade::{Verdict, grade_signal};
use super::progress::{KESTREL, PlayerSignal};
use crate::sim::cities::{City, CityType};
use crate::sim::scenario::{GETAWAY_SECS, Scenario};
use crate::sim::world::CarId;

/// Cities of the other types, `n` of each, with a seed.
fn elsewhere(n: u64) -> impl Iterator<Item = (City, u64)> {
    let kinds = CityType::ALL.into_iter().filter(|&kind| kind != CityType::Harbor);
    kinds.flat_map(move |kind| (0..n).map(move |k| (City::new(kind, k), k)))
}

/// The speed on each tap agrees with the radar gun on the blue sedan's only.
#[test]
fn whos_who() {
    let layout = kestrel_merlin();
    let (message, speed) = layout.find(Semantic::VehicleSpeed).unwrap();
    for (city, seed) in (0..12).map(|seed| (City::from(1), seed)).chain(elsewhere(4)) {
        let mut p = Play::start_in(city, "a4-whos-who", seed, 1);
        let target = p.world.target().unwrap();
        let views = p.world.views();
        let blue: Vec<_> = views.iter().filter(|v| v.look.describe() == "blue sedan").map(|v| v.id).collect();
        assert_eq!(blue, [target], "the description fits one car");
        assert!(views.iter().all(|v| !v.tapped), "the pins would give it away");
        assert_eq!((p.world.taps().len(), p.world.watched_from(p.world.active())), (5, Some(target)));
        assert!(p.world.untap(target).is_err());

        // The largest difference seen in a minute.
        let mut off: BTreeMap<CarId, f64> = BTreeMap::new();
        for _ in 0..120 {
            let mut out = Vec::new();
            for _ in 0..500 {
                p.world.step(std::time::Duration::from_millis(1), &mut out);
            }
            let radar = p.world.active_snapshot().speed_kph;
            for id in p.world.taps() {
                let last = out.iter().rev().find(|(c, e)| *c == id && e.frame.id() == message.def.id).unwrap();
                let off = off.entry(id).or_default();
                *off = off.max((speed.decode(last.1.frame.data()).unwrap() - radar).abs());
            }
        }
        for (id, off) in off {
            let matches = if id == target { off < 1.0 } else { off > 8.0 };
            assert!(matches, "{city:?}, seed {seed}: tap {id} (target {target}) was up to {off:.1} km/h off");
        }
    }
}

#[test]
fn odometer_hunt() {
    for seed in 0..4 {
        let mut p = Play::start("a4-odometer", seed);
        assert_eq!(*p.check(0), Check::PickCar);
        assert!(p.world.taps().is_empty() && !p.world.active_snapshot().dashboard);
        let fleet = p.world.roster().to_vec();
        assert_eq!(fleet.len(), 8);
        let mut over = Vec::new();
        for id in fleet {
            p.world.tap(id).unwrap();
            if p.world.active_snapshot().buses.len() > 1 {
                assert!(p.world.view_bus(BusId(1)));
            }
            let (_, bus) = p.world.viewed().unwrap();
            p.log.clear();
            p.run(1500);
            let f = p.log.iter().find(|e| e.bus == bus && e.frame.id() == CanId::Standard(0x4F0)).unwrap().frame;
            if f.data()[..3] > [0x16, 0xE3, 0x60][..] {
                over.push(id);
            }
            p.world.untap(id).unwrap();
        }
        assert_eq!(over, [p.world.target().unwrap()], "seed {seed}");
    }
}

/// The getaway car gives itself away by its speed, stays in town for the
/// promised time, and really does end up on the expressway.
#[test]
fn getaway_car_behaves_as_described() {
    for (city, seed) in (0..40).map(|seed| (City::from(1), seed)).chain(elsewhere(15)) {
        let mut p = Play::start_in(city, "a4-getaway", seed, 1);
        let target = p.world.target().unwrap();
        let roster = p.world.roster().to_vec();
        assert_eq!(roster.len(), 4);
        assert_eq!(p.world.flees_at().unwrap().as_secs_f64().round(), GETAWAY_SECS as f64);
        let (mut speeding, mut escaped) = (0, None);
        while escaped.is_none() {
            // Nothing is tapped, so coarse steps will do.
            p.world.step(std::time::Duration::from_millis(10), &mut Vec::new());
            let t = p.world.now().as_secs_f64();
            for v in p.world.views().iter().filter(|v| roster.contains(&v.id)) {
                let in_town = !v.place.contains("Expressway") && !v.place.contains("Ramp");
                if v.speed_kph > 60.0 && in_town {
                    assert_eq!(v.id, target, "{city:?}, seed {seed}: an innocent car speeds");
                    speeding += u32::from(t < GETAWAY_SECS as f64);
                }
            }
            escaped = p.world.target_escaped().then_some(t);
            assert!(t < 900.0, "{city:?}, seed {seed}: never left town");
        }
        assert!(speeding > 100, "{city:?}, seed {seed}: over 60 km/h for only {speeding} of 24000 steps");
        assert!(escaped.unwrap() > GETAWAY_SECS as f64, "{city:?}, seed {seed}: left early, at {escaped:?}");
    }
}

#[test]
fn getaway_car_can_be_marked() {
    let mut p = Play::start("a4-getaway", 2);
    let target = p.world.target().unwrap();
    p.run(5000);
    p.world.tap(target).unwrap();
    assert!(p.world.view_bus(BusId(1)));
    let hazards = CanFrame::classic(CanId::Standard(0x25F), &[0, 0, 4, 0, 0, 0, 0, 0]).unwrap();
    let mut held = 0;
    for _ in 0..350 {
        p.world.inject_active(BusId(1), hazards, NodeId::ATTACKER);
        p.run(10);
        let s = p.world.active_snapshot();
        held += u32::from(Goal::Hazards.met(&s.outputs) && !Goal::Hazards.genuine(&s.state.unwrap()));
    }
    assert!(held > 320, "flashing for {held} of 350 steps");
}

/// Whichever makes a player has, the unknown car's speed can be defined and forged.
#[test]
fn mixed_fleet() {
    for makes in 1..25 {
        let mut p = Play::start_with("a4-mixed", 1, makes);
        let snap = p.world.active_snapshot();
        assert!(snap.player_driving && snap.make != KESTREL && snap.buses.len() == 1, "{}", snap.model);
        assert_eq!((p.world.active(), p.world.taps().len()), (p.world.target(), 2));
        let layout = p.world.active_full().unwrap().vehicle.layout().clone();

        let (m, s) = layout.find(Semantic::VehicleSpeed).unwrap();
        let mine = PlayerSignal {
            id: m.def.id.to_string(),
            start_bit: s.start_bit,
            length: s.length,
            big_endian: s.byte_order == can_core::ByteOrder::BigEndian,
            scale: s.scale,
            ..Default::default()
        };
        assert_eq!(grade_signal(&layout, &[Semantic::VehicleSpeed], &mine), Verdict::Correct);
        assert!((0.01..=0.1).contains(&s.scale) && (12..=16).contains(&s.length), "as the hints promise");

        p.run(1000);
        let bus = layout.bus_of(EcuKind::Abs).unwrap();
        let counter = m.counter_signal().unwrap();
        let last = p.log.iter().rev().find(|e| e.frame.id() == m.def.id).unwrap().frame;
        let mut n = counter.extract_raw(last.data()).unwrap();
        let mut held = 0;
        for _ in 0..1000 {
            let mut f = CanFrame::classic(m.def.id, &[0; 8]).unwrap();
            s.encode(f.data_mut(), 220.0).unwrap();
            n = n.wrapping_add(1);
            counter.insert_raw(f.data_mut(), n).unwrap();
            m.checksum.unwrap().apply(f.data_mut());
            p.world.inject_active(bus, f, NodeId::ATTACKER);
            p.run(4);
            held += u32::from(Goal::ClusterSpeedAtLeast(200.0).met(&p.world.active_snapshot().outputs));
        }
        assert!(held > 800, "makes {makes}: {} shows 200 km/h only {held} of 1000 times", layout.model);
    }
}

/// After dark the renderer lights every simple car's headlights. A tapped one
/// that drove without would stand out, and point at the car to find.
#[test]
fn nobody_drives_unlit_in_the_dark() {
    let campaign = Campaign::load().unwrap();
    let dark = campaign.missions().filter(|(_, m)| m.time != TimeOfDay::Day && m.scenario == Scenario::Driving);
    let mut seen = 0;
    for (_, m) in dark {
        for seed in 0..4 {
            let mut p = Play::start(&m.id, seed);
            p.run(1000);
            for v in p.world.views().iter().filter(|v| v.real_lamps) {
                assert!(v.lamps.head, "{}, seed {seed}: the {} has no lights on", m.id, v.look.describe());
                seen += 1;
            }
        }
    }
    assert!(seen > 0);
}
