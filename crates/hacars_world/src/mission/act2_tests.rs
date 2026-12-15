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

/// *Rescue mode*: find the accelerometer, then one forged crash unlocks a moving car.
#[test]
fn rescue_mode() {
    for seed in 0..6 {
        let mut p = Play::start("a2-rescue", seed);
        // Until the autopilot is moving and the doors have locked.
        let mut waited = 0;
        while !p.world.active_snapshot().outputs.doors_locked {
            p.run(500);
            waited += 1;
            assert!(waited < 120, "seed {seed}: the doors never lock");
        }
        // The last hint of the first objective.
        let mine = PlayerSignal {
            id: "1B0".into(),
            start_bit: 0,
            length: 16,
            signed: true,
            scale: 0.01,
            ..Default::default()
        };
        let Check::FindSignal(names) = p.check(0) else { panic!() };
        let accepted: Vec<Semantic> = names.iter().filter_map(|n| semantic(n)).collect();
        let layout = p.world.active_full().unwrap().vehicle.layout();
        assert_eq!(grade_signal(layout, &accepted, &mine), Verdict::Correct);
        // Ordinary driving is nothing like a crash.
        p.log.clear();
        p.run(20_000);
        let def = mine.to_def().unwrap();
        let felt: Vec<f64> = p
            .log
            .iter()
            .filter(|e| e.frame.id() == CanId::Standard(0x1B0))
            .map(|e| def.decode(e.frame.data()).unwrap())
            .collect();
        assert!(felt.len() > 900 && felt.iter().all(|a| a.abs() < 10.0), "seed {seed}");
        assert!(felt.iter().any(|&a| a < -1.0), "seed {seed}: it brakes now and then");
        assert!(!p.world.active_snapshot().outputs.crashed);

        // The second: -60, once.
        let Check::Cause { goal, hold } = *p.check(1) else { panic!() };
        let mut frame = CanFrame::classic(CanId::Standard(0x1B0), &[0; 4]).unwrap();
        def.encode(frame.data_mut(), -60.0).unwrap();
        p.world.inject_active(BusId(0), frame, NodeId::ATTACKER);
        let mut held = 0;
        for _ in 0..40 {
            p.run(100);
            let s = p.world.active_snapshot();
            held += u32::from(goal.met(&s.outputs) && !goal.genuine(&s.state.unwrap()));
        }
        assert!(f64::from(held) / 10.0 >= hold, "seed {seed}: unlocked for {held} of 40 looks");
        let o = p.world.active_snapshot().outputs;
        assert!(o.crashed && o.left_blinking && o.right_blinking, "seed {seed}: and the hazards are on");
    }
}
