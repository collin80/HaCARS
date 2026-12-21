//! The ignition lockouts keep a car from starting, and give way to the right answers only.

use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, CanId, SimTime};
use vehicle_sim::assistant::Order;
use vehicle_sim::lockout::{CODE_GAP, CODES, KNOWN_RULE, LOCK, tangle};
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DriverInput, GearSelector, LockoutKind, Make, Vehicle, VehicleConfig, VehicleLayout};

const KINDS: [LockoutKind; 5] =
    [LockoutKind::Code, LockoutKind::Question, LockoutKind::Batch, LockoutKind::Serial, LockoutKind::Relay];

fn car(kind: LockoutKind, layout: VehicleLayout, seed: u64) -> Vehicle {
    let mut car = Vehicle::new(layout, VehicleConfig { seed, ..Default::default() }).unwrap();
    car.fit_lockout(kind, seed);
    car
}

fn go() -> DriverInput {
    DriverInput { start: true, selector: GearSelector::Drive, throttle: 1.0, ..Default::default() }
}

/// Runs for `ms`, answering every frame with what `answer` makes of it.
fn run(car: &mut Vehicle, ms: u32, input: &DriverInput, mut answer: impl FnMut(&BusEvent) -> Option<(u16, Vec<u8>)>) {
    let mut out = Vec::new();
    for _ in 0..ms {
        car.advance(Duration::from_millis(1), input, &mut out);
        for event in out.drain(..) {
            if let Some((id, data)) = answer(&event) {
                car.inject(BusId(0), CanFrame::classic(CanId::Standard(id), &data).unwrap());
            }
        }
    }
}

fn number(data: &[u8]) -> u16 {
    u16::from_be_bytes([data[0], data[1]])
}

#[test]
fn nothing_starts_without_the_key() {
    for kind in KINDS {
        let mut car = car(kind, kestrel_sparrow(), 1);
        run(&mut car, 3000, &go(), |_| None);
        // Whatever it's told.
        run(&mut car, 3000, &go(), |e| (e.frame.id() == CanId::Standard(0x2E0)).then(|| (0x2E1, vec![0xFF, 0xFF])));
        let s = car.state();
        assert!(!s.engine_on && s.speed_mps == 0.0 && s.engine_rpm == 0.0, "{kind:?}");
        assert!(!car.outputs().engine_running);
    }
    // And a car without a box is as it always was.
    let mut plain = Vehicle::new(kestrel_sparrow(), VehicleConfig::default()).unwrap();
    run(&mut plain, 100, &DriverInput::default(), |_| None);
    assert!(plain.outputs().engine_running && plain.state().engine_rpm > 700.0);
}

/// Tries all codes, one every `gap` ms. Whether one of them opened it.
fn sweep(car: &mut Vehicle, gap: u32) -> bool {
    (0..CODES).any(|code| {
        car.inject(BusId(0), CanFrame::classic(CanId::Standard(0x2E1), &code.to_be_bytes()).unwrap());
        run(car, gap, &DriverInput::default(), |_| None);
        car.lockout().unwrap().released()
    })
}

#[test]
fn every_code_can_be_tried_but_not_all_at_once() {
    let mut lucky = 0;
    for seed in 0..12 {
        let mut patient = car(LockoutKind::Code, kestrel_sparrow(), seed);
        assert!(sweep(&mut patient, CODE_GAP.as_millis() as u32 + 1), "seed {seed}");
        run(&mut patient, 5000, &go(), |_| None);
        assert!(patient.state().speed_kph() > 30.0, "seed {seed}");
        // Too fast, and most codes are never looked at.
        lucky += u32::from(sweep(&mut car(LockoutKind::Code, kestrel_sparrow(), seed), 1));
    }
    assert!(lucky <= 6, "{lucky} of 12");
}

#[test]
fn a_known_rule_opens_it_for_good() {
    let mut car = car(LockoutKind::Question, kestrel_sparrow(), 3);
    run(&mut car, 1000, &go(), |e| {
        let key = |q: u16| q.wrapping_mul(KNOWN_RULE.0).wrapping_add(KNOWN_RULE.1).to_be_bytes().to_vec();
        (e.frame.id() == CanId::Standard(0x2E0)).then(|| (0x2E1, key(number(&e.frame.data()[2..]))))
    });
    run(&mut car, 5000, &go(), |_| None);
    assert!(car.state().speed_kph() > 30.0);
}

/// What the bench says: questions and their answers.
fn overheard(car: &mut Vehicle, secs: u32) -> Vec<(u16, u16)> {
    let (mut asked, mut pairs) = (None, Vec::new());
    run(car, secs * 1000, &DriverInput::default(), |e| {
        match e.frame.id().raw() {
            0x2F0 => asked = Some(number(&e.frame.data()[2..])),
            0x2F1 => pairs.extend(asked.take().map(|q| (q, number(e.frame.data())))),
            _ => {}
        }
        None
    });
    pairs
}

#[test]
fn overheard_answers_give_the_rule_away() {
    for seed in 0..12 {
        let mut car = car(LockoutKind::Batch, kestrel_sparrow(), seed);
        let pairs = overheard(&mut car, 3);
        assert_eq!(pairs.len(), 3, "seed {seed}");
        let rules: Vec<(u16, u16)> = (0..=u16::MAX)
            .map(|times| (times, pairs[0].1.wrapping_sub(pairs[0].0.wrapping_mul(times))))
            .filter(|&(times, plus)| pairs.iter().all(|&(q, a)| q.wrapping_mul(times).wrapping_add(plus) == a))
            .collect();
        assert_eq!(rules.len(), 1, "seed {seed}: {rules:X?}");
        let (times, plus) = rules[0];
        run(&mut car, 1000, &go(), |e| {
            let key = |q: u16| q.wrapping_mul(times).wrapping_add(plus).to_be_bytes().to_vec();
            (e.frame.id() == CanId::Standard(0x2E0)).then(|| (0x2E1, key(number(&e.frame.data()[2..]))))
        });
        assert!(car.state().engine_on, "seed {seed}");
    }
}

#[test]
fn a_short_secret_can_be_searched_for_and_is_needed_all_the_way() {
    for seed in 0..12 {
        let mut car = car(LockoutKind::Serial, kestrel_sparrow(), seed);
        let pairs = overheard(&mut car, 3);
        let fits: Vec<u16> = (0..=u16::MAX).filter(|&s| pairs.iter().all(|&(q, a)| tangle(q, s) == a)).collect();
        assert_eq!(fits.len(), 1, "seed {seed}: {fits:X?}");
        let answer = |e: &BusEvent| {
            let key = |q| tangle(q, fits[0]).to_be_bytes().to_vec();
            (e.frame.id() == CanId::Standard(0x2E0)).then(|| (0x2E1, key(number(&e.frame.data()[2..]))))
        };
        run(&mut car, 9000, &go(), answer);
        assert!(car.state().speed_kph() > 50.0, "seed {seed}: {}", car.state().speed_kph());
        // The answers stop, and so does the engine.
        run(&mut car, 3000, &go(), |_| None);
        assert!(!car.state().engine_on && car.state().speed_kph() > 10.0, "it rolls on");
    }
}

#[test]
fn a_key_that_answers_anybody_can_be_borrowed() {
    let mut car = car(LockoutKind::Relay, kestrel_sparrow(), 2);
    // Passed on after 60 ms each way, as by a game that draws few frames.
    let mut later: Vec<(SimTime, u16, Vec<u8>)> = Vec::new();
    for _ in 0..9000 {
        let mut heard = Vec::new();
        run(&mut car, 1, &go(), |e| {
            let to = match e.frame.id().raw() {
                0x2E0 => 0x2F0,
                0x2F1 => 0x2E1,
                _ => return None,
            };
            heard.push((e.timestamp + Duration::from_millis(60), to, e.frame.data().to_vec()));
            None
        });
        later.extend(heard);
        while later.first().is_some_and(|(at, ..)| *at <= car.now()) {
            let (_, id, data) = later.remove(0);
            car.inject(BusId(0), CanFrame::classic(CanId::Standard(id), &data).unwrap());
        }
    }
    assert!(car.state().speed_kph() > 50.0, "{}", car.state().speed_kph());
}

/// In every make, on IDs of their own.
#[test]
fn it_fits_any_make() {
    for seed in 0..60 {
        let layout = Make::generate(seed).small;
        let car = car(LockoutKind::Serial, layout.clone(), seed);
        let id = car.lockout().unwrap().id().raw() as u16;
        for ours in [id, id + 1, id + 0x10, id + 0x11] {
            assert!(layout.message_index(CanId::Standard(ours)).is_none() && ours < 0x400, "seed {seed}: {ours:X}");
        }
    }
}

/// Opens it with the right answers, as its key would.
fn unlock(car: &mut Vehicle, input: &DriverInput) {
    for _ in 0..1500 {
        let id = car.lockout().unwrap().ids()[1];
        if let Some(answer) = car.lockout().unwrap().answer() {
            car.inject(BusId(0), CanFrame::classic(id, &answer).unwrap());
        }
        run(car, 4, input, |_| None);
        if car.state().engine_on {
            return;
        }
    }
    panic!("the right answer has to start it");
}

#[test]
fn anybody_can_lock_it_again_but_not_at_once() {
    for kind in [LockoutKind::Code, LockoutKind::Question, LockoutKind::Batch] {
        let mut car = car(kind, Make::generate(5).small, 3);
        unlock(&mut car, &go());
        let id = car.lockout().unwrap().ids()[1];
        let lock = CanFrame::classic(id, &LOCK).unwrap();
        car.inject(BusId(0), lock);
        run(&mut car, 100, &go(), |_| None);
        assert!(car.state().engine_on, "{kind:?}: too soon");
        run(&mut car, 21_000, &go(), |_| None);
        car.inject(BusId(0), lock);
        run(&mut car, 100, &go(), |_| None);
        assert!(!car.state().engine_on && !car.lockout().unwrap().released(), "{kind:?}");
        // The key still works, and on the move too.
        assert!(car.state().speed_mps > 5.0);
        unlock(&mut car, &go());
    }
}

#[test]
fn the_assistant_obeys_anybody_for_a_moment() {
    for seed in 0..20 {
        let make = Make::generate(seed);
        let layout = if seed % 2 == 0 { make.small } else { make.large };
        let mut car = car(LockoutKind::Relay, layout, seed);
        car.fit_assistant(seed);
        let ids = car.lockout().unwrap().ids();
        let assistant = car.assistant().unwrap().clone();
        assert!(!ids.contains(&assistant.id()));
        let order = Order { steering_deg: 30.0, throttle: 0.5, brake: 0.0 };
        let bus = car.lockout_bus();
        run(&mut car, 60, &DriverInput::default(), |_| None);
        assert_eq!(car.ordered(0.0), None);
        car.inject(bus, assistant.order(&order));
        run(&mut car, 10, &DriverInput::default(), |_| None);
        assert_eq!(car.ordered(0.0), Some(order));
        assert_eq!(car.ordered(0.5).unwrap().throttle, 0.0, "the driver's brake is stronger");
        run(&mut car, 250, &DriverInput::default(), |_| None);
        assert_eq!(car.ordered(0.0), None);
    }
}
