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
