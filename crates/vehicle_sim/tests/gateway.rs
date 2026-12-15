//! A car with three buses: what the gateway lets through, and what it doesn't.

use std::collections::BTreeSet;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, CanId, NodeId, SimTime};
use vehicle_sim::reference::{BODY, INFOTAINMENT, POWERTRAIN, kestrel_merlin};
use vehicle_sim::vehicle::GATEWAY_DELAY;
use vehicle_sim::{DriverInput, GATEWAY_NODE, GearSelector, RejectReason, Semantic, Vehicle, VehicleConfig};

const MS: Duration = Duration::from_millis(1);

fn merlin(seed: u64) -> Vehicle {
    Vehicle::new(kestrel_merlin(), VehicleConfig { seed, ..Default::default() }).unwrap()
}

fn id(raw: u16) -> CanId {
    CanId::Standard(raw)
}

fn run(v: &mut Vehicle, secs: u64) -> Vec<BusEvent> {
    let mut events = Vec::new();
    v.advance(Duration::from_secs(secs), &DriverInput::default(), &mut events);
    events
}

fn ids_on(events: &[BusEvent], bus: BusId) -> BTreeSet<u32> {
    events.iter().filter(|e| e.bus == bus).map(|e| e.frame.id().raw()).collect()
}

/// A valid 1A4 saying `kph`, with the given rolling counter.
fn speed_frame(kph: f64, counter: u64) -> CanFrame {
    let layout = kestrel_merlin();
    let (spec, speed) = layout.find(Semantic::VehicleSpeed).unwrap();
    let mut f = spec.def.empty_frame().unwrap();
    speed.encode(f.data_mut(), kph).unwrap();
    spec.counter_signal().unwrap().insert_raw(f.data_mut(), counter % 16).unwrap();
    spec.checksum.unwrap().apply(f.data_mut());
    f
}

/// Floods one bus with "80 km/h" for a second, continuing the counter last seen there.
/// Returns the share of the time the cluster believed it.
fn flood_speed(v: &mut Vehicle, bus: BusId) -> f64 {
    let layout = kestrel_merlin();
    let counter = layout.find(Semantic::VehicleSpeed).unwrap().0.counter_signal().unwrap();
    let events = run(v, 1);
    let last = events.iter().rev().find(|e| e.bus == bus && e.frame.id() == id(0x1A4)).unwrap();
    let mut n = counter.extract_raw(last.frame.data()).unwrap();
    let (mut fooled, mut out) = (0, Vec::new());
    for ms in 0..1000 {
        if ms % 4 == 0 {
            n += 1;
            v.inject(bus, speed_frame(80.0, n));
        }
        v.advance(MS, &DriverInput::default(), &mut out);
        fooled += u32::from(v.outputs().cluster_speed_kph > 70.0);
    }
    f64::from(fooled) / 1000.0
}

#[test]
fn each_bus_carries_its_own_ecus_and_what_is_routed() {
    let mut v = merlin(1);
    let events = run(&mut v, 5);
    assert_eq!(ids_on(&events, POWERTRAIN), [0x0C4, 0x12E, 0x1A4, 0x1B0, 0x25F].into());
    assert_eq!(ids_on(&events, BODY), [0x0C4, 0x1A4, 0x25F, 0x3D1, 0x4F0, 0x6B0].into());
    assert_eq!(ids_on(&events, INFOTAINMENT), [0x1A4, 0x3D1, 0x4F0, 0x6B0].into());
    assert!(events.windows(2).all(|w| w[0].timestamp <= w[1].timestamp), "in time order");
    assert_eq!(v.stats().frames_rejected, 0, "forwarded frames stay valid");
    // Slower buses, but none of them crowded.
    for b in [POWERTRAIN, BODY, INFOTAINMENT] {
        let load = v.bus(b).unwrap().stats().busy.as_secs_f64() / 5.0;
        assert!((0.01..0.5).contains(&load), "bus {}: load {load:.2}", b.0);
    }
}

#[test]
fn forwarded_copies_follow_the_original_by_the_gateway_delay() {
    let mut v = merlin(2);
    let events = run(&mut v, 5);
    let on = |bus, origin: fn(NodeId) -> bool| -> Vec<&BusEvent> {
        events.iter().filter(|e| e.bus == bus && e.frame.id() == id(0x1A4) && origin(e.origin)).collect()
    };
    let sent = on(POWERTRAIN, |o| o != GATEWAY_NODE);
    let copied = on(INFOTAINMENT, |o| o == GATEWAY_NODE);
    assert!(copied.len() >= 248 && sent.len() - copied.len() <= 1, "{} of {}", copied.len(), sent.len());
    let bus = v.bus(INFOTAINMENT).unwrap();
    let mut soonest = Duration::MAX;
    for (s, c) in sent.iter().zip(&copied) {
        assert_eq!(s.frame, c.frame);
        let lag = c.timestamp - s.timestamp;
        let least = GATEWAY_DELAY + bus.frame_duration(&s.frame);
        assert!(lag >= least && lag < least + 2 * MS, "{lag:?}");
        soonest = soonest.min(lag - least);
    }
    assert_eq!(soonest, Duration::ZERO, "on an idle bus, nothing else adds to the delay");
}

#[test]
fn the_car_still_works_through_the_gateway() {
    let mut v = merlin(3);
    let input = DriverInput { selector: GearSelector::Drive, throttle: 0.4, ..Default::default() };
    v.advance(Duration::from_secs(8), &input, &mut Vec::new());
    let (o, kph) = (v.outputs(), v.state().speed_kph());
    assert!(kph > 20.0 && (o.cluster_speed_kph - kph).abs() < 2.0, "{} vs {kph}", o.cluster_speed_kph);
    assert!(o.doors_locked, "the body module hears the speed");
    assert!((o.cluster_rpm - v.state().engine_rpm).abs() < 200.0);
}

#[test]
fn a_spoof_works_where_a_route_leads_to_the_receiver() {
    let direct = flood_speed(&mut merlin(4), BODY);
    assert!(direct > 0.7, "on the cluster's own bus: {direct}");
    let through = flood_speed(&mut merlin(4), POWERTRAIN);
    assert!(through > 0.7, "forwarded by the gateway: {through}");
    let blocked = flood_speed(&mut merlin(4), INFOTAINMENT);
    assert_eq!(blocked, 0.0, "nothing routes 1A4 out of the infotainment bus");
}

#[test]
fn an_injected_stalk_frame_only_matters_on_the_body_bus() {
    for (bus, works) in [(BODY, true), (POWERTRAIN, false), (INFOTAINMENT, false)] {
        let mut v = merlin(5);
        run(&mut v, 1);
        for _ in 0..100 {
            v.inject(bus, CanFrame::classic(id(0x25F), &[0, 0, 1, 0, 0, 0, 0, 0]).unwrap());
            v.advance(5 * MS, &DriverInput::default(), &mut Vec::new());
        }
        assert_eq!(v.outputs().left_blinking, works, "bus {}", bus.0);
    }
}

#[test]
fn bad_frames_are_forwarded_and_rejected_on_the_far_side() {
    let mut v = merlin(6);
    run(&mut v, 1);
    let mut bad = speed_frame(80.0, 0);
    bad.data_mut()[7] ^= 0xFF;
    v.inject(POWERTRAIN, bad);
    let mut events = Vec::new();
    v.advance(10 * MS, &DriverInput::default(), &mut events);
    let copies: Vec<_> = events.iter().filter(|e| e.frame == bad).map(|e| (e.bus, e.origin)).collect();
    assert_eq!(copies[0], (POWERTRAIN, NodeId::ATTACKER));
    assert_eq!(copies.len(), 3);
    assert!(copies[1..].iter().all(|c| c.1 == GATEWAY_NODE), "the copies hide where the frame came from");
    assert_eq!(v.stats().frames_rejected, 3, "once on each bus");
    assert_eq!(v.stats().last_rejection.unwrap().reason, RejectReason::BadChecksum);
    assert!(v.outputs().cluster_speed_kph < 1.0);
}

#[test]
fn step_size_does_not_change_the_traffic() {
    let (mut a, mut b) = (merlin(7), merlin(7));
    let (mut ea, mut eb) = (Vec::new(), Vec::new());
    a.advance(Duration::from_secs(2), &DriverInput::default(), &mut ea);
    for _ in 0..2000 {
        b.advance(MS, &DriverInput::default(), &mut eb);
    }
    assert_eq!(a.now(), SimTime::from_millis(2000));
    assert_eq!(ea, eb);
}

#[test]
fn injecting_on_a_bus_the_car_lacks_does_nothing() {
    let mut v = merlin(8);
    v.inject(BusId(3), speed_frame(80.0, 0));
    assert_eq!(v.stats().frames_injected, 0);
}
