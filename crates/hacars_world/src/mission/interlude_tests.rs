//! The interlude must be solvable the way its hints say. (`hacars_script` plays it with real
//! programs. This is what has to be true for those.)

use std::collections::BTreeSet;
use std::time::Duration;

use can_core::{CanId, NodeId};
use vehicle_sim::{DriverInput, GearSelector};

use super::act3_tests::Play;
use super::data::{Campaign, Check, Goal};
use super::grade::{Verdict, grade_number};

#[test]
fn loops() {
    for seed in 0..6 {
        let mut p = Play::start("py-first", seed);
        p.run(12_000);
        let Check::Number { answer, tolerance } = *p.check(0) else { panic!() };
        // Counted for ten seconds as the hints say, or for one, or two.
        for (from, secs) in [(1, 10), (1, 1), (4, 2), (7, 1)] {
            let (from, to) = (Duration::from_secs(from), Duration::from_secs(from + secs));
            let t = |e: &can_core::BusEvent| e.timestamp.saturating_duration_since(can_core::SimTime::ZERO);
            let n = p.log.iter().filter(|e| (from..to).contains(&t(e))).count();
            let typed = format!("{}", n as f64 / secs as f64);
            assert_eq!(grade_number(answer, tolerance, &typed), Verdict::Correct, "{typed}");
        }
    }
}

/// Nothing that the player has learned so far starts these cars.
#[test]
fn the_locks_hold() {
    let c = Campaign::load().unwrap();
    let locked = c.missions().map(|(_, m)| m).chain(&c.challenges).filter(|m| m.lockout.is_some());
    let mut count = 0;
    for m in locked {
        count += 1;
        let mut p = Play::start(&m.id, 2);
        let go = DriverInput { start: true, selector: GearSelector::Drive, throttle: 1.0, ..Default::default() };
        p.world.set_player_input(go);
        p.run(5000);
        // The bench's answers, played back to the car.
        let answers: Vec<_> = p.log.iter().filter(|e| e.origin == NodeId(0x302)).map(|e| e.frame).collect();
        for mut frame in answers {
            let CanId::Standard(id) = frame.id() else { panic!() };
            frame = can_core::CanFrame::classic(CanId::Standard(id - 0x10), frame.data()).unwrap();
            p.world.inject_active(can_core::BusId(0), frame, NodeId::ATTACKER);
            p.run(500);
        }
        let s = p.world.active_snapshot();
        assert!(!Goal::EngineRunning.met(&s.outputs) && s.speed_kph == 0.0, "{}", m.id);
    }
    assert_eq!(count, 7);
}

#[test]
fn every_save_has_other_secrets() {
    let answers = |makes: u64| -> BTreeSet<Vec<u8>> {
        let mut p = Play::start_with("py-serial", 1, makes);
        p.run(3000);
        p.log.iter().filter(|e| e.origin == NodeId(0x302)).map(|e| e.frame.data().to_vec()).collect()
    };
    assert_eq!(answers(3), answers(3));
    assert_ne!(answers(3), answers(4));
}
