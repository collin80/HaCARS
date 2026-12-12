//! The gateway's intrusion detection: what it catches and what slips past.

use std::time::Duration;

use can_core::{BusId, CanFrame, CanId};
use vehicle_sim::ids::AlertKind;
use vehicle_sim::reference::{BODY, INFOTAINMENT, POWERTRAIN, kestrel_merlin, kestrel_sparrow};
use vehicle_sim::{DemoDriver, DriverInput, Gear, GearSelector, Semantic, Vehicle, VehicleConfig};

fn merlin(seed: u64) -> Vehicle {
    Vehicle::new(kestrel_merlin(), VehicleConfig { seed, ..Default::default() }).unwrap()
}

fn run(v: &mut Vehicle, ms: u64, input: &DriverInput) {
    v.advance(Duration::from_millis(ms), input, &mut Vec::new());
}

fn frame(id: u16, data: &[u8]) -> CanFrame {
    CanFrame::classic(CanId::Standard(id), data).unwrap()
}

/// Sends `n` frames, one every `gap_ms`, and lists the alerts as (bus, ID, kind).
fn send(v: &mut Vehicle, bus: BusId, n: u16, gap_ms: u64, f: impl Fn(u16) -> CanFrame) -> Vec<(BusId, u32, AlertKind)> {
    for i in 0..n {
        v.inject(bus, f(i));
        run(v, gap_ms, &DriverInput::default());
    }
    v.ids().unwrap().alerts().map(|a| (a.bus, a.id.raw(), a.kind)).collect()
}

const STALK: [u8; 8] = [0, 0, 1, 0, 0, 0, 0, 0];

#[test]
fn ordinary_driving_raises_nothing() {
    for seed in 0..8 {
        let mut v = merlin(seed);
        while v.now().as_secs_f64() < 120.0 {
            let input = DemoDriver.input_at(v.now());
            run(&mut v, 10, &input);
        }
        assert_eq!(v.ids().unwrap().total(), 0, "seed {seed}: {:?}", v.ids().unwrap().alerts().collect::<Vec<_>>());
    }
}

#[test]
fn a_flood_is_caught_within_a_second_and_reported_once() {
    let mut v = merlin(1);
    run(&mut v, 1500, &DriverInput::default());
    let start = v.now();
    let alerts = send(&mut v, BODY, 800, 5, |_| frame(0x25F, &STALK));
    assert_eq!(alerts, [(BODY, 0x25F, AlertKind::TooFast)], "four seconds of flood, one alert");
    assert!(v.ids().unwrap().alerts().next().unwrap().at - start < Duration::from_secs(1));
    // After a pause it counts as new.
    run(&mut v, 6000, &DriverInput::default());
    assert_eq!(send(&mut v, BODY, 100, 5, |_| frame(0x25F, &STALK)).len(), 2);
}

/// Even matching the real sender's pace doubles the rate.
#[test]
fn merely_keeping_up_with_the_sender_is_caught() {
    let mut v = merlin(2);
    run(&mut v, 1500, &DriverInput::default());
    assert_eq!(send(&mut v, BODY, 100, 20, |_| frame(0x25F, &STALK)).len(), 1);
}

#[test]
fn forwarded_messages_have_only_one_rightful_source() {
    let mut v = merlin(3);
    run(&mut v, 1500, &DriverInput::default());
    let alerts = send(&mut v, BODY, 3, 10, |_| frame(0x1A4, &[0; 8]));
    assert_eq!(alerts, [(BODY, 0x1A4, AlertKind::Impostor)]);
}

#[test]
fn an_id_sweep_is_caught_although_no_id_repeats() {
    let mut v = merlin(4);
    let alerts = send(&mut v, INFOTAINMENT, 100, 5, |i| frame(0x300 + i, &[0]));
    assert_eq!(alerts, [(INFOTAINMENT, 0x302, AlertKind::UnknownId)]);
}

#[test]
fn a_workshop_is_fine_but_a_data_id_scan_is_not() {
    let read = |i: u16| frame(0x7E0, &[3, 0x22, (i >> 8) as u8, i as u8]);
    let mut v = merlin(5);
    assert_eq!(send(&mut v, INFOTAINMENT, 60, 100, read), [], "ten questions a second");
    let alerts = send(&mut v, INFOTAINMENT, 200, 10, read);
    assert!(alerts.contains(&(INFOTAINMENT, 0x7E0, AlertKind::Diagnostics)), "{alerts:?}");
}

/// The quiet way: at a standstill the doors unlock on a single "Park", so one
/// good frame does it. (On the move, the next speed message locks them again.)
#[test]
fn one_well_made_frame_goes_unnoticed() {
    let mut v = merlin(6);
    let input = DriverInput { selector: GearSelector::Drive, throttle: 0.4, ..Default::default() };
    run(&mut v, 8000, &input);
    let input = DriverInput { selector: GearSelector::Drive, brake: 1.0, ..Default::default() };
    run(&mut v, 8000, &input);
    assert!(v.state().speed_kph() < 0.5 && v.outputs().doors_locked, "waiting at a light, doors locked");

    let layout = kestrel_merlin();
    let spec = layout.find(Semantic::GearPosition).unwrap().0;
    let mut events = Vec::new();
    v.advance(Duration::from_millis(50), &input, &mut events);
    let last = events.iter().rev().find(|e| e.bus == POWERTRAIN && e.frame.id() == spec.def.id).unwrap();
    let mut forged = last.frame;
    let counter = spec.counter_signal().unwrap();
    let n = counter.extract_raw(forged.data()).unwrap();
    let data = forged.data_mut();
    counter.insert_raw(data, (n + 2) % 16).unwrap();
    let gear = spec.find(Semantic::GearPosition).unwrap();
    gear.insert_raw(data, u64::from(Gear::Park.code())).unwrap();
    spec.checksum.unwrap().apply(data);
    v.inject(POWERTRAIN, forged);
    run(&mut v, 2000, &input);
    assert!(!v.outputs().doors_locked, "the body module believed it, and they stay unlocked");
    assert_eq!(v.ids().unwrap().total(), 0);
}

#[test]
fn a_sparrow_has_no_gateway_and_no_ids() {
    assert!(Vehicle::new(kestrel_sparrow(), VehicleConfig::default()).unwrap().ids().is_none());
}
