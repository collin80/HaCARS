//! Generated makes must be real puzzles: valid, different, drivable, and
//! solvable with the player's tools.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use can_core::dbc::{parse_dbc, to_dbc};
use can_core::isotp::{IsoTpConfig, IsoTpLink};
use can_core::{BusEvent, BusId, CanFrame, CanId, find_checksums, find_counters};
use vehicle_sim::{
    DemoDriver, DriverInput, EcuKind, GearSelector, Make, Semantic, SignalRole, TurnStalk, Vehicle, VehicleConfig,
    VehicleLayout,
};

fn layouts(seeds: std::ops::Range<u64>) -> impl Iterator<Item = (String, VehicleLayout)> {
    seeds.flat_map(|s| {
        let m = Make::generate(s);
        [(format!("seed {s} small"), m.small), (format!("seed {s} large"), m.large)]
    })
}

fn car(layout: VehicleLayout) -> Vehicle {
    Vehicle::new(layout, VehicleConfig { seed: 5, ..Default::default() }).unwrap()
}

const EVERYTHING: [Semantic; 23] = [
    Semantic::EngineRpm,
    Semantic::ThrottlePosition,
    Semantic::EngineLoad,
    Semantic::CoolantTemp,
    Semantic::IntakeAirTemp,
    Semantic::GearPosition,
    Semantic::VehicleSpeed,
    Semantic::BrakePedal,
    Semantic::SteeringAngle,
    Semantic::TurnStalk,
    Semantic::HazardSwitch,
    Semantic::HeadlightSwitch,
    Semantic::HornSwitch,
    Semantic::LeftIndicatorLamp,
    Semantic::RightIndicatorLamp,
    Semantic::HeadlightsOn,
    Semantic::DoorsLocked,
    Semantic::DoorOpen(0),
    Semantic::DoorOpen(1),
    Semantic::DoorOpen(2),
    Semantic::DoorOpen(3),
    Semantic::Odometer,
    Semantic::FuelLevel,
];

#[test]
fn every_make_is_valid_and_complete() {
    for (name, l) in layouts(0..500) {
        l.validate().unwrap_or_else(|e| panic!("{name}: {e}"));
        for s in EVERYTHING {
            let homes = l.messages.iter().filter(|m| m.carries(s)).count();
            assert_eq!(homes, 1, "{name}: {s:?}");
        }
        for m in &l.messages {
            assert!(m.def.id.raw() < 0x700, "{name}: {} could get in the way of diagnostics", m.def.id);
            let mut used = BTreeSet::new();
            for p in m.def.signals.iter().flat_map(|s| s.bit_positions()) {
                assert!(used.insert(p), "{name}: {} overlaps itself at bit {p}", m.def.name);
            }
        }
        let db = l.signal_db();
        assert_eq!(parse_dbc(&to_dbc(&db)).unwrap().messages.len(), db.messages.len(), "{name}");
    }
}

#[test]
fn same_seed_same_make_and_the_rest_differ() {
    assert_eq!(Make::generate(7), Make::generate(7));
    let speed = |m: &Make| {
        let (message, s) = m.small.find(Semantic::VehicleSpeed).unwrap();
        (message.def.id, s.start_bit, s.length, s.byte_order == can_core::ByteOrder::BigEndian)
    };
    let places: BTreeSet<_> = (0..50).map(|s| speed(&Make::generate(s))).collect();
    assert!(places.len() >= 45, "speed sits in only {} different places", places.len());

    let city = Make::several(3, 4);
    assert_eq!(city, Make::several(3, 4));
    assert_eq!(city.iter().map(|m| &m.name).collect::<BTreeSet<_>>().len(), 4, "names are unique in a city");
    for m in city {
        assert_ne!(m.small.model, m.large.model);
        assert_eq!(m.small.messages, m.large.messages, "one make, one language");
    }
}

/// Every ECU acts on what it hears, through the gateway if need be, and the
/// values on the bus are the true ones.
#[test]
fn every_make_drives_like_a_car() {
    for (name, l) in layouts(0..40) {
        let mut v = car(l.clone());
        let mut events = Vec::new();
        let (mut left, mut right, mut locked) = (false, false, false);
        while v.now().as_secs_f64() < 60.0 {
            let input = DemoDriver.input_at(v.now());
            v.advance(Duration::from_millis(250), &input, &mut events);
            let (out, state) = (v.outputs(), v.state());
            assert!((out.cluster_speed_kph - state.speed_kph()).abs() < 2.5, "{name}: the cluster's speed is off");
            left |= out.left_blinking && !out.right_blinking;
            right |= out.right_blinking && !out.left_blinking;
            locked |= out.doors_locked;
            for semantic in [Semantic::EngineRpm, Semantic::SteeringAngle, Semantic::CoolantTemp] {
                let (m, s) = l.find(semantic).unwrap();
                if v.now().as_secs_f64() > 1.0 {
                    let f = events.iter().rev().find(|e| e.frame.id() == m.def.id).unwrap();
                    let (bus, truth) = (s.decode(f.frame.data()).unwrap(), semantic.sensor_value(state));
                    let slack = if semantic == Semantic::CoolantTemp { 2.0 } else { 600.0 };
                    assert!((bus - truth).abs() <= slack, "{name}: {semantic:?} {bus} vs {truth}");
                }
            }
        }
        assert!(left && right && locked, "{name}: left {left}, right {right}, locked {locked}");
        assert_eq!(v.stats().frames_rejected, 0, "{name}");
        assert_eq!(v.ids().map_or(0, |i| i.total()), 0, "{name}: false alarm");
        for (i, _) in l.buses.iter().enumerate() {
            let load = v.bus(BusId(i as u8)).unwrap().stats().busy.as_secs_f64() / 60.0;
            assert!(load < 0.5, "{name}: bus {i} is {:.0} % full", load * 100.0);
        }
    }
}

/// The player's solver must get every protected message: what it finds has to
/// hold for frames it hasn't seen.
#[test]
fn every_make_can_be_cracked() {
    for s in 0..60 {
        let l = Make::generate(s).small;
        let mut v = car(l.clone());
        let mut events: Vec<BusEvent> = Vec::new();
        let drive = DriverInput { selector: GearSelector::Drive, throttle: 0.4, ..Default::default() };
        v.advance(Duration::from_secs(6), &drive, &mut events);
        let mut by_id: HashMap<CanId, Vec<&[u8]>> = HashMap::new();
        for e in &events {
            by_id.entry(e.frame.id()).or_default().push(e.frame.data());
        }
        for m in l.messages.iter().filter(|m| m.receiver_checks) {
            let frames = &by_id[&m.def.id];
            let (seen, unseen) = frames.split_at(frames.len() / 2);
            let truth = m.checksum.unwrap();
            let guesses = find_checksums(seen);
            // The Crack tab shows the first four.
            let found = guesses.iter().take(4).find(|g| g.spec.byte_index == truth.byte_index);
            let found = found.unwrap_or_else(|| panic!("seed {s} {}: {truth:?} not in {guesses:?}", m.def.name));
            assert!(unseen.iter().all(|f| found.spec.verify(f)), "seed {s} {}: {found:?}", m.def.name);

            let counter = m.counter_signal().unwrap();
            // While nothing else changes, a checksum can count along with it. The tab shows three.
            let top = find_counters(seen).into_iter().take(3).map(|c| (c.start_bit, c.length));
            let truth = (counter.start_bit, counter.length);
            assert!(top.clone().any(|c| c == truth), "seed {s} {}: {truth:?} not in {top:?}", m.def.name);
        }
    }
}

/// Act 2's first trick works on every make, once you know where the stalk is.
#[test]
fn out_pacing_the_stalk_works_on_every_make() {
    for (name, l) in layouts(0..40) {
        let mut v = car(l.clone());
        let (m, stalk) = l.find(Semantic::TurnStalk).unwrap();
        let bus = l.bus_of(EcuKind::SteeringColumn).unwrap();
        let mut counter = 0;
        let mut blinking = 0;
        for step in 0..300 {
            let mut frame = CanFrame::classic(m.def.id, &vec![0; m.def.len]).unwrap();
            stalk.encode(frame.data_mut(), f64::from(TurnStalk::Left.code())).unwrap();
            if let Some(c) = m.counter_signal() {
                c.insert_raw(frame.data_mut(), counter).unwrap();
                counter = counter.wrapping_add(1);
            }
            if let Some(c) = &m.checksum {
                c.apply(frame.data_mut());
            }
            v.inject(bus, frame);
            v.advance(Duration::from_millis(5), &DriverInput::default(), &mut Vec::new());
            blinking += u32::from(step >= 100 && v.outputs().left_blinking);
        }
        assert!(blinking > 160, "{name}: blinking only {blinking} of 200 times");
    }
}

/// Like the indicators: a forged frame honks any car, and the horn stops afterwards.
#[test]
fn every_make_can_be_made_to_honk() {
    for (name, l) in layouts(0..40) {
        let mut v = car(l.clone());
        let (m, horn) = l.find(Semantic::HornSwitch).unwrap();
        assert!(m.carries(Semantic::TurnStalk), "{name}");
        let bus = l.bus_of(EcuKind::SteeringColumn).unwrap();
        let none = DriverInput::default();
        v.advance(Duration::from_secs(1), &none, &mut Vec::new());
        assert!(!v.outputs().horn && v.outputs().honks == 0, "{name}");
        let mut sounding = 0;
        for n in 0..300 {
            let mut frame = CanFrame::classic(m.def.id, &vec![0; m.def.len]).unwrap();
            horn.encode(frame.data_mut(), 1.0).unwrap();
            if let Some(c) = m.counter_signal() {
                c.insert_raw(frame.data_mut(), n).unwrap();
            }
            if let Some(c) = &m.checksum {
                c.apply(frame.data_mut());
            }
            v.inject(bus, frame);
            v.advance(Duration::from_millis(5), &none, &mut Vec::new());
            // It takes a while for our counter to overtake the real one.
            sounding += u32::from(n >= 100 && v.outputs().horn);
        }
        assert!(sounding > 160, "{name}: the horn sounds only {sounding} of 200 times");
        v.advance(Duration::from_secs(1), &none, &mut Vec::new());
        assert!(!v.outputs().horn, "{name}: it doesn't stop");

        let mut v = car(l.clone());
        v.advance(Duration::from_millis(300), &DriverInput { horn: true, ..none }, &mut Vec::new());
        assert!(v.outputs().horn && v.outputs().honks == 1, "{name}: the driver can honk too");
    }
}

/// Players have notes about the makes from before there were horns and accelerometers.
/// They must stay true.
#[test]
fn the_horn_and_the_accelerometer_changed_nothing_else() {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64; // FNV-1a
    for (_, l) in layouts(0..200) {
        let mut db = l.signal_db();
        db.messages.retain(|m| !m.signals.iter().any(|s| s.name == "LongitudinalAccel"));
        for m in &mut db.messages {
            m.signals.retain(|s| s.name != "HornSwitch");
        }
        for byte in to_dbc(&db).bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
    }
    assert_eq!(hash, 0xF2C9_E50D_7072_3579, "{hash:#X}");
}

#[test]
fn every_make_answers_diagnostics_from_every_bus() {
    for (name, l) in layouts(0..20) {
        for bus in (0..l.buses.len() as u8).map(BusId) {
            let mut v = car(l.clone());
            for d in l.diag.iter().filter(|d| matches!(d.ecu, EcuKind::Engine | EcuKind::Cluster)) {
                let mut link = IsoTpLink::new(IsoTpConfig::new(d.request, d.response));
                link.send(&[0x22, 0xF1, 0x90], v.now()).unwrap();
                let mut answer = None;
                for _ in 0..300 {
                    let (mut frames, mut events) = (Vec::new(), Vec::new());
                    link.poll(v.now(), &mut frames).unwrap();
                    frames.into_iter().for_each(|f| v.inject(bus, f));
                    v.advance(Duration::from_millis(1), &DriverInput::default(), &mut events);
                    for e in events.iter().filter(|e| e.bus == bus) {
                        answer = answer.or(link.on_frame(&e.frame, e.timestamp).map(Result::unwrap));
                    }
                }
                let answer = answer.unwrap_or_else(|| panic!("{name}: no answer on bus {}", bus.0));
                assert_eq!(&answer[3..], v.vin().as_bytes(), "{name}");
                assert!(v.vin().len() == 17 && !v.vin().contains(['I', 'O', 'Q']), "{name}: {}", v.vin());
            }
        }
    }
}

#[test]
fn constants_never_look_like_values() {
    for (name, l) in layouts(0..50) {
        for (m, role) in l.messages.iter().flat_map(|m| m.roles.iter().map(move |r| (m, r))) {
            assert_ne!(*role, SignalRole::Constant(0), "{name}: {}", m.def.name);
        }
    }
}
