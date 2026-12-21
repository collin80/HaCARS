//! *Start bits* must be solvable the way its hints say.

use can_core::CanId;

use super::act3_tests::Play;
use super::data::Check;
use super::grade::{Verdict, grade_number, grade_placement};
use super::progress::PlayerSignal;

#[test]
fn start_bits() {
    for seed in 0..5 {
        let mut p = Play::start("a1-start-bits", seed);
        p.run(3000);
        // As the last hints say, and with the values the prompts promise.
        for (i, (id, start_bit, big_endian, value)) in
            [(0x12E, 16, false, 8000.0), (0x6B0, 23, true, 11793.0)].into_iter().enumerate()
        {
            let Check::PlaceSignal(name) = p.check(i) else { panic!() };
            let layout = p.world.active_full().unwrap().vehicle.layout();

            let mine = PlayerSignal { id: format!("{id:X}"), start_bit, big_endian, length: 16, ..Default::default() };
            assert_eq!(grade_placement(layout, name, &mine), Verdict::Correct);
            let def = mine.to_def().unwrap();
            let seen = p.log.iter().filter(|e| e.frame.id() == CanId::Standard(id));
            let values: Vec<f64> = seen.filter_map(|e| def.decode(e.frame.data())).collect();
            assert!(values.len() > 3 && values.iter().all(|&v| v == value), "{name}: {values:?}");
            // The other way round it has to look wrong, or nobody learns anything.
            let other = PlayerSignal { big_endian: !big_endian, ..mine };
            let frame = p.log.iter().find(|e| e.frame.id() == CanId::Standard(id)).unwrap().frame;
            assert_ne!(other.to_def().unwrap().decode(frame.data()), Some(value));
        }
        let Check::Number { answer, tolerance } = *p.check(2) else { panic!() };
        assert_eq!(grade_number(answer, tolerance, &(4 * 8 + 7).to_string()), Verdict::Correct);
    }
}

/// *Locked up*: drive, stand on the brake, and the car's own speed drops to zero while
/// the radar gun says otherwise.
#[test]
fn locked_up() {
    use vehicle_sim::{DriverInput, GearSelector, Semantic};

    use super::data::Feat;

    for seed in 0..6 {
        let mut p = Play::start("a1-skid", seed);
        let Check::Drive(feat) = *p.check(0) else { panic!() };
        let Feat::LockWheels { from_kph } = feat else { panic!() };
        p.run(500);
        // As the hints say: D, then Up until the radar says 50 or so.
        let drive = DriverInput { selector: GearSelector::Drive, throttle: 1.0, ..Default::default() };
        p.world.set_player_input(drive.clone());
        let mut waited = 0;
        while p.world.active_snapshot().speed_kph < 52.0 {
            p.run(100);
            waited += 1;
            assert!(waited < 200, "seed {seed}: it never gets to 50 km/h");
        }
        p.world.set_player_input(DriverInput { throttle: 0.0, brake: 1.0, ..drive });
        let (m, speed) = {
            let layout = p.world.active_full().unwrap().vehicle.layout();
            let (m, s) = layout.find(Semantic::VehicleSpeed).unwrap();
            (m.def.id, s.clone())
        };
        let (mut done, mut told) = (false, Vec::new());
        p.log.clear();
        for _ in 0..40 {
            p.run(10);
            let state = p.world.active_full().unwrap().vehicle.state().clone();
            done |= feat.done(&state);
            let last = p.log.iter().rev().find(|e| e.frame.id() == m);
            if let Some(last) = last.filter(|_| state.wheels_locked) {
                told.push((speed.decode(last.frame.data()).unwrap(), state.speed_kph()));
            }
        }
        assert!(done, "seed {seed}: the wheels lock from {from_kph} km/h or more");
        // A frame or two from before the skid may still be the latest at first.
        let skid: Vec<_> = told.iter().skip(3).collect();
        assert!(skid.len() > 5 && skid.iter().all(|&&(bus, real)| bus == 0.0 && real > 10.0), "seed {seed}: {told:?}");
        let Check::Number { answer, tolerance } = *p.check(1) else { panic!() };
        assert_eq!(grade_number(answer, tolerance, "0"), Verdict::Correct);
    }
}
