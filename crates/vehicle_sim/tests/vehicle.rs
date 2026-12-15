use std::collections::HashMap;
use std::time::Duration;

use can_core::dbc::{parse_dbc, to_dbc};
use can_core::{BusEvent, BusId, CanFrame, CanId, NodeId};
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DemoDriver, DriverInput, GearSelector, RejectReason, Semantic, TurnStalk, Vehicle, VehicleConfig};

fn sparrow(seed: u64) -> Vehicle {
    Vehicle::new(kestrel_sparrow(), VehicleConfig { seed, ..Default::default() }).unwrap()
}

fn drive(throttle: f64) -> DriverInput {
    DriverInput { selector: GearSelector::Drive, throttle, ..Default::default() }
}

fn id(raw: u16) -> CanId {
    CanId::Standard(raw)
}

#[test]
fn message_rates_match_layout() {
    let mut v = sparrow(1);
    let mut events = Vec::new();
    v.advance(Duration::from_secs(10), &DriverInput::default(), &mut events);

    let mut counts: HashMap<CanId, usize> = HashMap::new();
    for e in &events {
        *counts.entry(e.frame.id()).or_default() += 1;
    }
    for spec in &v.layout().messages {
        let expected = 10_000 / spec.period.as_millis() as usize;
        let got = counts[&spec.def.id];
        assert!(got.abs_diff(expected) <= 1, "{}: expected ~{expected}, got {got}", spec.def.name);
    }
    // Timestamps are in order, and the bus is lightly loaded (< 40 %).
    assert!(events.windows(2).all(|w| w[0].timestamp <= w[1].timestamp));
    let load = v.bus(BusId(0)).unwrap().stats().busy.as_secs_f64() / 10.0;
    assert!(load > 0.05 && load < 0.4, "bus load {load}");
}

#[test]
fn bus_carries_true_speed_and_rpm() {
    let mut v = sparrow(2);
    let mut events = Vec::new();
    v.advance(Duration::from_secs(8), &drive(0.5), &mut events);

    let layout = kestrel_sparrow();
    let (abs, speed_sig) = layout.find(Semantic::VehicleSpeed).unwrap();
    let last_abs = events.iter().rev().find(|e| e.frame.id() == abs.def.id).unwrap();
    let bus_speed = speed_sig.decode(last_abs.frame.data()).unwrap();
    assert!(v.state().speed_kph() > 30.0);
    assert!((bus_speed - v.state().speed_kph()).abs() < 1.0, "bus {bus_speed} vs {}", v.state().speed_kph());
    assert!((v.outputs().cluster_speed_kph - bus_speed).abs() < 1.0);
    assert!(v.outputs().cluster_rpm > 1000.0);
    assert!(v.outputs().doors_locked, "auto-lock above 15 km/h");
}

/// What the accelerometer on the bus said, oldest first.
fn accelerometer(events: &[BusEvent], semantic: Semantic) -> Vec<f64> {
    let layout = kestrel_sparrow();
    let (m, sig) = layout.find(semantic).unwrap();
    events.iter().filter(|e| e.frame.id() == m.def.id).map(|e| sig.decode(e.frame.data()).unwrap()).collect()
}

#[test]
fn the_accelerometer_feels_braking_turning_and_crashes() {
    let mut v = sparrow(4);
    let mut events = Vec::new();
    v.advance(Duration::from_secs(2), &DriverInput::default(), &mut events);
    let still = accelerometer(&events, Semantic::LongitudinalAccel);
    assert!(still.len() > 90 && still.iter().all(|&a| a == 0.0), "parked: {still:?}");

    v.warm_start(20.0);
    events.clear();
    v.advance(Duration::from_secs(1), &DriverInput { brake: 0.5, ..drive(0.0) }, &mut events);
    let braking = *accelerometer(&events, Semantic::LongitudinalAccel).last().unwrap();
    assert!((-6.5..-5.0).contains(&braking), "half the pedal: {braking} m/s²");

    // A steady bend to the left, 30 m round: the road wheels turn by atan(2.6 m / 30 m).
    events.clear();
    let bend = DriverInput { steering_deg: 74.3, throttle: 0.25, ..drive(0.0) };
    v.advance(Duration::from_secs(1), &bend, &mut events);
    let speed = v.state().speed_mps;
    let sideways = *accelerometer(&events, Semantic::LateralAccel).last().unwrap();
    assert!((sideways - speed * speed / 30.0).abs() < 0.6, "{sideways} m/s² at {speed} m/s");

    // Hit from behind and from the right: 6 m/s faster, and 3 m/s to the left.
    events.clear();
    v.knock(v.state().speed_mps + 6.0, 3.0);
    v.advance(Duration::from_millis(200), &bend, &mut events);
    let ahead = accelerometer(&events, Semantic::LongitudinalAccel);
    let left = accelerometer(&events, Semantic::LateralAccel);
    let most = |a: &[f64]| a.iter().copied().fold(0.0, f64::max);
    assert!(most(&ahead) > 80.0 && most(&left) > 40.0, "a crash is a pulse of several g: {ahead:?} {left:?}");
    events.clear();
    v.advance(Duration::from_millis(500), &bend, &mut events);
    assert!(accelerometer(&events, Semantic::LongitudinalAccel).last().unwrap().abs() < 5.0, "and it passes");
}

#[test]
fn a_crash_unlocks_the_doors_until_the_car_is_parked() {
    let layout = kestrel_sparrow();
    let (m, sig) = layout.find(Semantic::LongitudinalAccel).unwrap();
    let mut frame = CanFrame::classic(m.def.id, &vec![0; m.def.len]).unwrap();
    sig.encode(frame.data_mut(), -60.0).unwrap();

    // A forged crash, three frames' worth.
    let mut v = sparrow(5);
    v.warm_start(15.0);
    let mut out = Vec::new();
    v.advance(Duration::from_secs(1), &drive(0.2), &mut out);
    assert!(v.outputs().doors_locked && !v.outputs().crashed);
    for _ in 0..3 {
        v.inject(BusId(0), frame);
        v.advance(Duration::from_millis(10), &drive(0.2), &mut out);
    }
    assert!(v.outputs().crashed && !v.outputs().doors_locked);
    v.advance(Duration::from_secs(5), &drive(0.2), &mut out);
    let o = v.outputs();
    assert!(!o.doors_locked && o.left_blinking && o.right_blinking, "it keeps going, open and with hazards on");
    v.advance(
        Duration::from_secs(4),
        &DriverInput { selector: GearSelector::Drive, brake: 0.6, ..Default::default() },
        &mut out,
    );
    v.advance(Duration::from_secs(1), &DriverInput { brake: 0.6, ..Default::default() }, &mut out);
    assert!(!v.outputs().crashed, "parked, it's over");

    // A real one.
    let mut v = sparrow(6);
    v.warm_start(15.0);
    v.advance(Duration::from_secs(1), &drive(0.2), &mut out);
    v.knock(2.0, 0.0);
    v.advance(Duration::from_millis(100), &drive(0.0), &mut out);
    assert!(v.outputs().crashed && !v.outputs().doors_locked, "a real crash");

    // Hard braking isn't one.
    let mut v = sparrow(7);
    v.warm_start(15.0);
    v.advance(Duration::from_secs(4), &DriverInput { brake: 1.0, ..drive(0.0) }, &mut out);
    assert!(!v.outputs().crashed);
}

#[test]
fn every_ecu_frame_has_valid_integrity() {
    let mut v = sparrow(3);
    let mut events = Vec::new();
    v.advance(Duration::from_secs(5), &drive(0.3), &mut events);
    let layout = kestrel_sparrow();
    for e in &events {
        let spec = &layout.messages[layout.message_index(e.frame.id()).unwrap()];
        if let Some(cs) = &spec.checksum {
            assert!(cs.verify(e.frame.data()), "bad checksum on {}", spec.def.name);
        }
    }
    assert_eq!(v.stats().frames_rejected, 0);
}

#[test]
fn stalk_makes_left_indicator_blink() {
    let mut v = sparrow(4);
    let mut events = Vec::new();
    let input = DriverInput { turn_stalk: TurnStalk::Left, ..Default::default() };
    let mut transitions = 0;
    let mut last = false;
    for _ in 0..2000 {
        v.advance(Duration::from_millis(1), &input, &mut events);
        let lamp = v.outputs().left_indicator;
        assert!(!v.outputs().right_indicator);
        if lamp != last {
            transitions += 1;
            last = lamp;
        }
    }
    // 2 s at ~1.5 Hz: about 6 on/off transitions.
    assert!((5..=7).contains(&transitions), "transitions {transitions}");

    // Stalk released: the lamp goes off.
    v.advance(Duration::from_millis(100), &DriverInput::default(), &mut events);
    assert!(!v.outputs().left_indicator);
}

/// The "Blink" mission: spoof the unprotected steering-column frame.
#[test]
fn injected_stalk_frame_turns_on_indicator() {
    let mut v = sparrow(5);
    let mut events = Vec::new();
    v.advance(Duration::from_millis(500), &DriverInput::default(), &mut events);
    assert!(!v.outputs().left_indicator);

    // TurnStalk = 1 (left) sits in bits 16..17, i.e. byte 2 = 0x01.
    let spoof = CanFrame::classic(id(0x25F), &[0, 0, 0x01, 0, 0, 0, 0, 0]).unwrap();
    let mut seen_on = false;
    for _ in 0..200 {
        v.inject(BusId(0), spoof);
        v.advance(Duration::from_millis(5), &DriverInput::default(), &mut events);
        seen_on |= v.outputs().left_indicator;
    }
    assert!(seen_on, "spoofed stalk should light the indicator");
    assert!(events.iter().any(|e| e.origin == NodeId::ATTACKER));
    assert_eq!(v.stats().frames_injected, 200);
}

#[test]
fn bad_checksum_is_rejected() {
    let mut v = sparrow(6);
    let mut events = Vec::new();
    v.advance(Duration::from_millis(200), &DriverInput::default(), &mut events);

    // 200 km/h with a wrong checksum byte.
    let raw = (200.0f64 / 0.01) as u16;
    let [hi, lo] = raw.to_be_bytes();
    v.inject(BusId(0), CanFrame::classic(id(0x1A4), &[hi, lo, 0, 0, 0, 0, 0, 0xFF]).unwrap());
    v.advance(Duration::from_millis(2), &DriverInput::default(), &mut events);

    assert!(v.outputs().cluster_speed_kph < 1.0);
    let rejection = v.stats().last_rejection.expect("rejected");
    assert_eq!(rejection.reason, RejectReason::BadChecksum);
    assert_eq!(rejection.origin, NodeId::ATTACKER);
}

/// The "Signed & sealed" mission: forge a correct counter and CRC.
#[test]
fn forged_counter_and_checksum_are_accepted() {
    let layout = kestrel_sparrow();
    let abs = &layout.messages[layout.message_index(id(0x1A4)).unwrap()];
    let counter_sig = abs.counter_signal().unwrap();
    let checksum = abs.checksum.unwrap();

    let mut v = sparrow(7);
    let mut events: Vec<BusEvent> = Vec::new();
    v.advance(Duration::from_millis(300), &DriverInput::default(), &mut events);
    // Wait until a real ABS frame goes by, then strike at once. The next
    // genuine frame is ~20 ms away (the technique players learn in Act 2).
    let last = loop {
        let before = events.len();
        v.advance(Duration::from_millis(1), &DriverInput::default(), &mut events);
        if let Some(e) = events[before..].iter().find(|e| e.frame.id() == id(0x1A4)) {
            break e.frame;
        }
    };
    let counter = counter_sig.extract_raw(last.data()).unwrap();

    let mut forged = last;
    abs.find(Semantic::VehicleSpeed).unwrap().encode(forged.data_mut(), 200.0).unwrap();
    counter_sig.insert_raw(forged.data_mut(), (counter + 1) % 16).unwrap();
    checksum.apply(forged.data_mut());
    v.inject(BusId(0), forged);
    v.advance(Duration::from_millis(1), &DriverInput::default(), &mut events);

    assert!((v.outputs().cluster_speed_kph - 200.0).abs() < 0.01);
    assert_eq!(v.stats().frames_rejected, 0);

    // A real ABS frame now arrives with the counter the attacker already
    // used, so the receiver rejects it as stale.
    v.advance(Duration::from_millis(25), &DriverInput::default(), &mut events);
    assert_eq!(v.stats().last_rejection.map(|r| r.reason), Some(RejectReason::StaleCounter));
}

#[test]
fn same_seed_same_traffic() {
    let run = |seed| {
        let mut v = sparrow(seed);
        let mut events = Vec::new();
        for i in 0..300 {
            let t = v.now();
            v.advance(Duration::from_millis(10), &DemoDriver.input_at(t), &mut events);
            if i == 100 {
                v.inject(BusId(0), CanFrame::classic(id(0x25F), &[0, 0, 2]).unwrap());
            }
        }
        events
    };
    assert_eq!(run(42), run(42));
    assert_ne!(run(42), run(43));
}

#[test]
fn cluster_odometer_tracks_distance() {
    let mut v = sparrow(8);
    let start = v.outputs().cluster_odometer_km;
    let mut events = Vec::new();
    v.advance(Duration::from_secs(1), &DriverInput::default(), &mut events);
    let start = if start == 0.0 { v.outputs().cluster_odometer_km } else { start };
    let physical_start = v.state().odometer_km;
    v.advance(Duration::from_secs(60), &drive(0.4), &mut events);
    let shown = v.outputs().cluster_odometer_km - start;
    let real = v.state().odometer_km - physical_start;
    assert!(real > 0.5, "drove {real} km");
    assert!((shown - real).abs() / real < 0.01, "shown {shown} vs real {real}");
}

#[test]
fn demo_driver_exercises_the_car() {
    let mut v = sparrow(9);
    let mut events = Vec::new();
    let mut max_speed: f64 = 0.0;
    let mut saw = (false, false, false); // left, right, hazard (both)
    while v.now().as_secs_f64() < DemoDriver::CYCLE_SECS {
        let t = v.now();
        v.advance(Duration::from_millis(10), &DemoDriver.input_at(t), &mut events);
        let o = v.outputs();
        max_speed = max_speed.max(v.state().speed_kph());
        saw.0 |= o.left_indicator && !o.right_indicator;
        saw.1 |= o.right_indicator && !o.left_indicator;
        saw.2 |= o.left_indicator && o.right_indicator;
    }
    assert!(max_speed > 80.0, "max speed {max_speed}");
    assert_eq!(saw, (true, true, true));
    assert!(v.state().speed_kph() < 0.1, "parked at the end of the loop");
}

#[test]
fn ground_truth_exports_as_dbc() {
    let db = kestrel_sparrow().signal_db();
    let text = to_dbc(&db);
    assert!(text.contains("BO_ 420 ABS_Status: 8 ABS"));
    assert!(text.contains(" SG_ VehicleSpeed : 7|16@0+ (0.01,0) [0|655.35] \"km/h\" Vector__XXX"));
    assert_eq!(parse_dbc(&text).unwrap(), db);
}

/// A car tapped mid-drive: its bus starts on the world's clock, already in
/// gear at speed, and the cluster agrees with the truth from the first frames.
#[test]
fn warm_start_joins_the_clock_at_speed() {
    let start = can_core::SimTime::from_millis(123_456);
    let config = VehicleConfig { seed: 3, start, ..Default::default() };
    let mut v = Vehicle::new(kestrel_sparrow(), config).unwrap();
    v.warm_start(20.0);
    assert_eq!(v.now(), start);
    assert!(matches!(v.state().gear, vehicle_sim::Gear::Drive(n) if n >= 3), "{:?}", v.state().gear);
    assert!(v.state().engine_rpm > 1000.0 && v.state().engine_rpm < 3000.0);

    let mut events = Vec::new();
    v.advance(Duration::from_millis(500), &drive(0.15), &mut events);
    assert!(events.iter().all(|e| e.timestamp >= start), "timestamps start at the world's clock");
    assert!(events.iter().any(|e| e.frame.id() == id(0x1A4)));
    let kph = v.outputs().cluster_speed_kph;
    assert!((kph - 72.0).abs() < 6.0, "cluster reads {kph}");
}

/// Out-pacing the column module holds a real blink, and the lamp status the
/// body module broadcasts (3D1) agrees with its lamps whatever the ECUs'
/// relative timing. An injector slower than the real module can't hold the
/// indicator unbroken: it drops out between its frames.
#[test]
fn flooded_stalk_blinks_steadily_and_3d1_tells_the_truth() {
    let spoof = CanFrame::classic(id(0x25F), &[0, 0, 0x01, 0, 0, 0, 0, 0]).unwrap();
    let run = |seed: u64, period_ms: u32| {
        let mut v = sparrow(seed);
        let mut events = Vec::new();
        v.advance(Duration::from_millis(500), &DriverInput::default(), &mut events);
        events.clear();
        let (mut requested, mut lamp_ms, mut run, mut longest) = (0, 0, 0, 0);
        for k in 0..4000 {
            if k % period_ms == 0 {
                v.inject(BusId(0), spoof);
            }
            v.advance(Duration::from_millis(1), &DriverInput::default(), &mut events);
            requested += v.outputs().left_blinking as u32;
            run = if v.outputs().left_blinking { run + 1 } else { 0 };
            longest = longest.max(run);
            lamp_ms += v.outputs().left_indicator as u32;
        }
        let status: Vec<bool> =
            events.iter().filter(|e| e.frame.id() == id(0x3D1)).map(|e| e.frame.data()[0] & 1 == 1).collect();
        let lit = status.iter().filter(|&&b| b).count() * 100 / status.len();
        (requested / 40, lamp_ms / 40, lit, longest)
    };
    for seed in 1..=12 {
        let (requested, lamp, lit, _) = run(seed, 2);
        assert!(requested > 98, "seed {seed}: request held {requested}%");
        assert!((40..=60).contains(&lamp), "seed {seed}: a real blink, lamp lit {lamp}%");
        assert!((30..=70).contains(&lit), "seed {seed}: 3D1 shows the blink, lit {lit}%");
        let (.., longest) = run(seed, 10);
        assert!(
            longest >= 3990,
            "seed {seed}: the mission's 10 ms period holds unbroken once the first frame lands ({longest} ms)"
        );
        let (.., longest) = run(seed, 30);
        assert!(longest < 60, "seed {seed}: a 30 ms injector drops out, longest hold {longest} ms");
    }
}

/// The horn follows the bus, not the button, and nobody has to hold it: one frame is a
/// short honk, and without the column module it falls silent.
#[test]
fn the_horn_listens_to_the_bus() {
    let mut v = sparrow(4);
    let mut events = Vec::new();
    let none = DriverInput::default();
    v.advance(Duration::from_millis(200), &none, &mut events);
    v.inject(BusId(0), CanFrame::classic(id(0x25F), &[0, 0, 0x10, 0, 0, 0, 0, 0]).unwrap());
    let mut sounding = 0;
    for _ in 0..100 {
        v.advance(Duration::from_millis(1), &none, &mut events);
        sounding += u32::from(v.outputs().horn);
    }
    assert!((15..=40).contains(&sounding), "a lone frame sounds it for {sounding} ms");
    assert!(v.outputs().honks == 1 && !v.outputs().horn && !v.state().horn_switch);

    v.advance(Duration::from_millis(500), &DriverInput { horn: true, ..none.clone() }, &mut events);
    assert!(v.outputs().horn && v.outputs().honks == 2 && v.state().horn_switch);
    v.advance(Duration::from_millis(100), &none, &mut events);
    assert!(!v.outputs().horn);
}
