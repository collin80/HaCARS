//! The CAN FD car: long frames, end-to-end protection, and a classic bus next to it.

use std::collections::BTreeMap;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, CanId, find_checksums, find_counters};
use vehicle_sim::lanner::{BODY, DRIVE, MEDIA, kestrel_lanner};
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DemoDriver, DriverInput, LayoutError, RejectReason, Semantic, TurnStalk, Vehicle, VehicleConfig};

const MS: Duration = Duration::from_millis(1);

fn lanner(seed: u64) -> Vehicle {
    Vehicle::new(kestrel_lanner(), VehicleConfig { seed, ..Default::default() }).unwrap()
}

fn drive(v: &mut Vehicle, secs: u64) -> Vec<BusEvent> {
    let mut events = Vec::new();
    for _ in 0..secs * 1000 {
        v.advance(MS, &DemoDriver.input_at(v.now()), &mut events);
    }
    events
}

/// A valid frame carrying `values` in the message of the first one.
fn forge(values: &[(Semantic, f64)], counter: u64) -> CanFrame {
    let layout = kestrel_lanner();
    let spec = layout.find(values[0].0).unwrap().0;
    let mut f = spec.def.empty_frame().unwrap();
    for &(semantic, value) in values {
        spec.find(semantic).unwrap().encode(f.data_mut(), value).unwrap();
    }
    spec.counter_signal().unwrap().insert_raw(f.data_mut(), counter % 256).unwrap();
    spec.checksum.unwrap().apply(f.data_mut());
    f
}

#[test]
fn the_layout_is_valid_and_fd_stays_off_classic_buses() {
    kestrel_lanner().validate().unwrap();
    let mut l = kestrel_lanner();
    l.routes.push(vehicle_sim::Route { id: CanId::Standard(0x0B2), from: DRIVE, to: MEDIA });
    assert_eq!(l.validate(), Err(LayoutError::FdOnClassicBus { message: "ABS_Motion".into() }));
    let mut l = kestrel_lanner();
    l.buses[0].fd = false;
    assert!(matches!(l.validate(), Err(LayoutError::FdOnClassicBus { .. })));
}

/// It drives, and every ECU understands the others across the gateway.
#[test]
fn it_works_as_a_car() {
    let mut v = lanner(1);
    let events = drive(&mut v, 30);
    assert_eq!(v.stats().frames_rejected, 0);
    assert!(v.ids().unwrap().alerts().next().is_none(), "{:?}", v.ids().unwrap().alerts().next());
    let (shown, real) = (v.outputs().cluster_speed_kph, v.state().speed_kph());
    assert!(real > 5.0 && (shown - real).abs() < 1.0, "cluster {shown}, really {real}");
    assert!(v.outputs().doors_locked);

    for (bus, spec) in kestrel_lanner().buses.iter().enumerate() {
        let on_bus: Vec<_> = events.iter().filter(|e| e.bus == BusId(bus as u8)).collect();
        assert_eq!(on_bus.iter().any(|e| e.frame.is_fd()), spec.fd, "{}", spec.name);
        let load = v.bus(BusId(bus as u8)).unwrap().stats().busy.as_secs_f64() / 30.0;
        assert!(load < 0.25, "{}: {load}", spec.name);
    }
    let longest = events.iter().map(|e| e.frame.len()).max();
    assert_eq!(longest, Some(64));
}

/// The player's own solver recovers the CRC, the data ID and the counter.
#[test]
fn the_protection_can_be_cracked() {
    let layout = kestrel_lanner();
    for seed in 0..3 {
        // A parked car is the hard case: little changes but the counter.
        for moving in [false, true] {
            let mut v = lanner(seed);
            let mut events = Vec::new();
            if moving {
                drive(&mut v, 12);
                events = drive(&mut v, 3);
            } else {
                v.advance(Duration::from_secs(3), &DriverInput::default(), &mut events);
            }
            let mut seen: BTreeMap<CanId, Vec<&[u8]>> = BTreeMap::new();
            for e in events.iter().filter(|e| e.bus == DRIVE) {
                seen.entry(e.frame.id()).or_default().push(e.frame.data());
            }
            for m in layout.messages.iter().filter(|m| m.checksum.is_some()) {
                let frames = &seen[&m.def.id];
                let frames = &frames[frames.len().saturating_sub(128)..];
                let truth = m.checksum.unwrap();
                let found = find_checksums(frames);
                assert_eq!(found.first().map(|g| g.spec), Some(truth), "{}, moving {moving}: {found:?}", m.def.name);
                let counters = find_counters(frames);
                let real = m.counter_signal().unwrap();
                assert!(
                    counters.iter().take(3).any(|c| (c.start_bit, c.length) == (real.start_bit, real.length)),
                    "{}, moving {moving}: {counters:?}",
                    m.def.name
                );
            }
        }
    }
}

#[test]
fn a_forged_frame_needs_crc_counter_and_length() {
    let mut v = lanner(2);
    let mut out = Vec::new();
    v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
    let counter = kestrel_lanner().find(Semantic::VehicleSpeed).unwrap().0.counter_signal().unwrap().clone();
    let last = |out: &[BusEvent]| {
        let e = out.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == CanId::Standard(0x0B2)).unwrap();
        counter.extract_raw(e.frame.data()).unwrap()
    };
    let mut send = |v: &mut Vehicle, f: CanFrame| {
        let before = v.stats().frames_rejected;
        v.inject(DRIVE, f);
        v.advance(2 * MS, &DriverInput::default(), &mut out);
        (v.stats().frames_rejected > before).then(|| v.stats().last_rejection.unwrap().reason)
    };
    let mut bad = forge(&[(Semantic::VehicleSpeed, 120.0)], 0);
    bad.data_mut()[30] ^= 1;
    assert_eq!(send(&mut v, bad), Some(RejectReason::BadChecksum));
    let short = CanFrame::classic(CanId::Standard(0x0B2), &[0; 8]).unwrap();
    assert_eq!(send(&mut v, short), Some(RejectReason::WrongLength));
    let stale = last(&out);
    let mut send = |v: &mut Vehicle, f: CanFrame| {
        let before = v.stats().frames_rejected;
        v.inject(DRIVE, f);
        v.advance(MS, &DriverInput::default(), &mut out);
        v.stats().frames_rejected > before
    };
    assert!(send(&mut v, forge(&[(Semantic::VehicleSpeed, 120.0)], stale + 100)), "a counter from nowhere");
}

/// The old trick still works, once the forger knows the new protection.
#[test]
fn a_protected_flood_fools_the_cluster_and_the_indicators() {
    let layout = kestrel_lanner();
    for (values, id) in [
        ([(Semantic::VehicleSpeed, 180.0)], 0x0B2),
        ([(Semantic::TurnStalk, f64::from(TurnStalk::Left.code()))], 0x1C3),
    ] {
        let mut v = lanner(5);
        let mut out = Vec::new();
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        let counter = layout.find(values[0].0).unwrap().0.counter_signal().unwrap();
        let last = out.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == CanId::Standard(id)).unwrap();
        let mut n = counter.extract_raw(last.frame.data()).unwrap();
        let mut fooled = 0;
        for ms in 0..2000 {
            if ms % 3 == 0 {
                n += 1;
                v.inject(DRIVE, forge(&values, n));
            }
            v.advance(MS, &DriverInput::default(), &mut out);
            fooled += u32::from(v.outputs().cluster_speed_kph > 170.0 || v.outputs().left_blinking);
        }
        assert!(fooled > 1600, "{id:03X}: fooled for {fooled} of 2000 ms");
        assert!(v.ids().unwrap().alerts().next().is_some(), "and it's noticed");
    }
}

#[test]
fn a_classic_bus_takes_no_fd_frames() {
    let f = forge(&[(Semantic::VehicleSpeed, 100.0)], 0);
    let mut v = lanner(1);
    let mut out = Vec::new();
    v.inject(MEDIA, f);
    v.inject(BODY, f);
    v.advance(5 * MS, &DriverInput::default(), &mut out);
    assert_eq!((v.stats().frames_refused, v.stats().frames_injected), (1, 1));
    assert!(out.iter().all(|e| e.bus != MEDIA || !e.frame.is_fd()));

    // Eight bytes or not: a Sparrow's stalk message as CAN FD does nothing.
    let mut v = Vehicle::new(kestrel_sparrow(), VehicleConfig::default()).unwrap();
    let stalk = CanFrame::fd(CanId::Standard(0x25F), &[0, 0, 1, 0, 0, 0, 0, 0], true).unwrap();
    for _ in 0..50 {
        v.inject(BusId(0), stalk);
        v.advance(MS, &DriverInput::default(), &mut out);
        assert!(!v.outputs().left_blinking);
    }
    assert_eq!(v.stats().frames_refused, 50);
}

#[test]
fn wheels_on_the_outside_of_a_bend_turn_faster() {
    let state =
        vehicle_sim::VehicleState { speed_mps: 10.0, steering_deg: 90.0, ..vehicle_sim::VehicleState::parked(0.0) };
    let wheel = |i| Semantic::WheelSpeed(i).sensor_value(&state);
    assert!(wheel(0) < 36.0 && wheel(1) > 36.0 && wheel(2) < 36.0 && wheel(3) > 36.0);
}
