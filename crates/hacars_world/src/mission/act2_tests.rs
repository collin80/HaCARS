//! *Honk* must be solvable the way its hints say.

use can_core::{BusId, CanFrame, CanId, NodeId};
use vehicle_sim::{DriverInput, Semantic};

use super::act3_tests::Play;
use super::data::{Check, Goal, semantic};
use super::grade::{Verdict, grade_signal};
use super::progress::{KESTREL, PlayerSignal};
use crate::sim::traffic::{Diff, DiffHit};
use crate::sim::world::Body;

#[test]
fn honk() {
    for seed in 0..10 {
        let mut p = Play::start("a2-horn", seed);
        let snap = p.world.active_snapshot();
        assert!(snap.player_driving && snap.make == KESTREL && snap.buses.len() == 1, "{}", snap.model);
        let van = p.world.active().unwrap();
        let view = |p: &Play| p.world.views().into_iter().find(|v| v.id == van).unwrap();
        assert_eq!(view(&p).look.body, Body::Van);

        // Listen: one bit of 25F, and nothing else, follows the button.
        p.run(1000);
        let mut diff = Diff::default();
        diff.start_baseline();
        p.log.clear();
        p.run(3000);
        p.log.drain(..).for_each(|e| diff.push(&e));
        diff.start_watching();
        p.world.set_player_input(DriverInput { horn: true, ..Default::default() });
        p.run(1500);
        p.log.drain(..).for_each(|e| diff.push(&e));
        let hits = diff.hits();
        let [DiffHit::Bit { id, pos, value: true }] = hits[..] else { panic!("seed {seed}: {hits:?}") };
        let mine = PlayerSignal { id: id.to_string(), start_bit: pos, length: 1, ..Default::default() };
        let Check::FindSignal(names) = p.check(0) else { panic!() };
        let accepted: Vec<Semantic> = names.iter().filter_map(|n| semantic(n)).collect();
        let layout = p.world.active_full().unwrap().vehicle.layout();
        assert_eq!(grade_signal(layout, &accepted, &mine), Verdict::Correct);
        assert_eq!((id, pos), (CanId::Standard(0x25F), 20), "as the last hint says");

        // The button sounds it, but that's no hack.
        let snap = p.world.active_snapshot();
        assert!(Goal::Horn.met(&snap.outputs) && Goal::Horn.genuine(&snap.state.unwrap()));
        p.world.set_player_input(DriverInput::default());
        p.run(100);
        let quiet = view(&p).horn;
        assert!(!quiet.sounding && quiet.honks == 1);

        // Speak: what the builder makes of it, every 10 ms.
        let mut frame = CanFrame::classic(id, &[0; 8]).unwrap();
        mine.to_def().unwrap().encode(frame.data_mut(), 1.0).unwrap();
        let mut held = 0;
        for _ in 0..350 {
            p.world.inject_active(BusId(0), frame, NodeId::ATTACKER);
            p.run(10);
            let s = p.world.active_snapshot();
            held += u32::from(Goal::Horn.met(&s.outputs) && !Goal::Horn.genuine(&s.state.unwrap()));
        }
        assert!(held > 340, "seed {seed}: sounding for {held} of 350 steps");
        assert_eq!(view(&p).horn.honks, 2, "one long honk");
        p.run(100);
        assert!(!view(&p).horn.sounding, "it stops with the frames");
    }
}
