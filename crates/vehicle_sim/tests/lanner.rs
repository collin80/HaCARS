//! The CAN FD car: long frames, end-to-end protection, and a classic bus next to it.

use std::collections::BTreeMap;
use std::time::Duration;

use can_core::auth::noisy_tail;
use can_core::isotp::{IsoTpConfig, IsoTpLink};
use can_core::{BusEvent, BusId, CanFrame, CanId, MacKey, find_checksums, find_counters};
use vehicle_sim::lanner::{
    BODY, CLUSTER_FIRMWARE, CLUSTER_UPDATE_VERSION, DRIVE, KEY_READOUT_DID, MEDIA, NETWORK_KEY_ADDRESS,
    NETWORK_KEY_DID, ROTATE_KEY_ROUTINE, cluster_update, kestrel_lanner,
};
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

/// A frame carrying `values` in the message of the first one, with the right
/// counter and CRC, and the right MAC too if there's a key.
fn forge(values: &[(Semantic, f64)], counter: u64, key: Option<&MacKey>) -> CanFrame {
    let layout = kestrel_lanner();
    let spec = layout.find(values[0].0).unwrap().0;
    let mut f = spec.def.empty_frame().unwrap();
    for &(semantic, value) in values {
        spec.find(semantic).unwrap().encode(f.data_mut(), value).unwrap();
    }
    spec.counter_signal().unwrap().insert_raw(f.data_mut(), counter % 256).unwrap();
    if let (Some(auth), Some(key)) = (spec.auth, key) {
        assert!(auth.apply(key, spec.def.id, f.data_mut(), counter as u32));
    }
    spec.checksum.unwrap().apply(f.data_mut());
    f
}

/// The last frame of the message carrying `semantic` on the Drive bus.
fn last_of(events: &[BusEvent], semantic: Semantic) -> CanFrame {
    let id = kestrel_lanner().find(semantic).unwrap().0.def.id;
    events.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == id).unwrap().frame
}

/// Sends forged frames every 3 ms for two seconds, `n` being the first one's
/// counter. Returns how many milliseconds the car believed them, and the next counter.
fn flood(v: &mut Vehicle, values: &[(Semantic, f64)], mut n: u64, key: Option<&MacKey>) -> (u32, u64) {
    let mut fooled = 0;
    for ms in 0..2000 {
        if ms % 3 == 0 {
            v.inject(DRIVE, forge(values, n, key));
            n += 1;
        }
        v.advance(MS, &DriverInput::default(), &mut Vec::new());
        let o = v.outputs();
        fooled += u32::from(o.cluster_speed_kph > 170.0 || o.left_blinking || o.horn || o.cluster_rpm > 5000.0);
    }
    (fooled, n)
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
    let mut bad = forge(&[(Semantic::VehicleSpeed, 120.0)], 0, None);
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
    assert!(send(&mut v, forge(&[(Semantic::VehicleSpeed, 120.0)], stale + 100, None)), "a counter from nowhere");
}

const SPEED: [(Semantic, f64); 1] = [(Semantic::VehicleSpeed, 180.0)];
const LEFT: [(Semantic, f64); 1] = [(Semantic::TurnStalk, 1.0)];
const HORN: [(Semantic, f64); 1] = [(Semantic::HornSwitch, 1.0)];
const REVS: [(Semantic, f64); 1] = [(Semantic::EngineRpm, 6000.0)];

/// The CRC, counter and data ID are enough for the engine's message only.
#[test]
fn without_the_key_only_the_engine_can_be_forged() {
    assert_eq!(TurnStalk::Left.code(), 1);
    for (values, works) in [(REVS, true), (SPEED, false), (LEFT, false), (HORN, false)] {
        let mut v = lanner(5);
        let mut out = Vec::new();
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        let counter = kestrel_lanner().find(values[0].0).unwrap().0.counter_signal().unwrap().clone();
        let n = counter.extract_raw(last_of(&out, values[0].0).data()).unwrap() + 1;
        let (fooled, _) = flood(&mut v, &values, n, None);
        if works {
            assert!(fooled > 1600, "{values:?}: fooled for {fooled} of 2000 ms");
        } else {
            assert_eq!(fooled, 0, "{values:?}");
            assert!(v.stats().frames_rejected > 100);
        }
        assert!(v.ids().unwrap().alerts().next().is_some(), "and it's noticed");
    }
}

#[test]
fn the_key_opens_every_message() {
    for (seed, values) in [(5, SPEED), (6, LEFT), (7, HORN)] {
        let mut v = lanner(seed);
        let mut out = Vec::new();
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        // The key and one frame are enough to find the rest of the freshness value.
        let key = MacKey::new(v.network_key());
        let layout = kestrel_lanner();
        let spec = layout.find(values[0].0).unwrap().0;
        let seen = last_of(&out, values[0].0);
        let find = |key: &MacKey| {
            spec.auth.unwrap().find_freshness(key, spec.def.id, seen.data(), spec.counter_signal().unwrap())
        };
        let other_car = MacKey::new(lanner(99).network_key());
        assert_eq!(find(&other_car), None, "each car has its own");
        let n = u64::from(find(&key).unwrap()) + 1;
        let (fooled, n) = flood(&mut v, &values, n, Some(&key));
        assert!(fooled > 1600, "{values:?}: fooled for {fooled} of 2000 ms");
        // The receivers are now ahead of the real sender, which has to catch up...
        let before = v.stats().frames_rejected;
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        assert!(v.stats().frames_rejected > before + 50);
        // ...and it does.
        v.advance(Duration::from_secs(30), &DriverInput::default(), &mut out);
        let before = v.stats().frames_rejected;
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        assert_eq!(v.stats().frames_rejected, before);
        assert!(v.outputs().cluster_speed_kph < 1.0 && !v.outputs().left_blinking && !v.outputs().horn);
        assert!(n > 600);
    }
}

/// A recording's counters come round again, but its freshness values never do.
#[test]
fn a_replay_is_only_good_without_freshness() {
    for (semantic, works) in [(Semantic::EngineRpm, true), (Semantic::VehicleSpeed, false)] {
        let mut v = lanner(4);
        let layout = kestrel_lanner();
        let spec = layout.find(semantic).unwrap().0;
        let counter = spec.counter_signal().unwrap();
        drive(&mut v, 8);
        let recording: Vec<CanFrame> = drive(&mut v, 3)
            .iter()
            .filter(|e| e.bus == DRIVE && e.frame.id() == spec.def.id)
            .map(|e| e.frame)
            .collect();
        // Wait until the counter is back where the recording starts, then play it, at triple speed.
        let start = counter.extract_raw(recording[0].data()).unwrap();
        let mut out = drive(&mut v, 1);
        while counter.extract_raw(last_of(&out, semantic).data()).unwrap() != (start + 255) % 256 {
            v.advance(MS, &DemoDriver.input_at(v.now()), &mut out);
        }
        let mut accepted = 0;
        for f in &recording[..200] {
            let before = v.stats().frames_rejected;
            v.inject(DRIVE, *f);
            v.advance(3 * MS, &DriverInput::default(), &mut Vec::new());
            accepted += u32::from(v.stats().frames_rejected == before);
        }
        // The real ECU's own late frames are rejected now and then, so not all 200 count.
        assert_eq!(accepted > 100, works, "{semantic:?}: {accepted} of 200");
        assert!(works || v.stats().last_rejection.is_some());
    }
}

/// Reading it takes no session and no unlocking, from any bus.
#[test]
fn the_cluster_gives_the_key_away() {
    for bus in [DRIVE, BODY, MEDIA] {
        let mut v = lanner(3);
        let (tx, rx) = (CanId::Standard(0x7E3), CanId::Standard(0x7EB));
        let mut link = IsoTpLink::new(IsoTpConfig::new(tx, rx));
        let [hi, lo] = NETWORK_KEY_DID.to_be_bytes();
        link.send(&[0x22, hi, lo], v.now()).unwrap();
        let mut answer = None;
        for _ in 0..200 {
            let (mut frames, mut out) = (Vec::new(), Vec::new());
            link.poll(v.now(), &mut frames).unwrap();
            for f in frames {
                v.inject(bus, f);
            }
            v.advance(MS, &DriverInput::default(), &mut out);
            for e in out.iter().filter(|e| e.bus == bus && e.frame.id() == rx) {
                answer = link.on_frame(&e.frame, e.timestamp).or(answer);
            }
        }
        assert_eq!(answer, Some(Ok([&[0x62, hi, lo], &v.network_key()[..]].concat())));
    }
    // The other ECUs don't know that ID.
    let has = |d: &&vehicle_sim::diag::DiagSpec| d.dids.iter().any(|(n, _)| *n == NETWORK_KEY_DID);
    assert_eq!(kestrel_lanner().diag.iter().filter(has).count(), 1);
}

/// The cluster answers in CAN FD on its own bus; the gateway reassembles that
/// and re-sends it as classic frames for a tester on the classic radio bus.
#[test]
fn the_gateway_re_segments_diagnostics_across_framing() {
    let mut v = lanner(3);
    let (tx, rx) = (CanId::Standard(0x7E3), CanId::Standard(0x7EB));
    let mut link = IsoTpLink::new(IsoTpConfig::new(tx, rx)); // a classic tester on the radio bus
    let [hi, lo] = NETWORK_KEY_DID.to_be_bytes();
    link.send(&[0x22, hi, lo], v.now()).unwrap();
    let (mut body_fd, mut media_classic, mut answer) = (false, false, None);
    for _ in 0..300 {
        let (mut frames, mut out) = (Vec::new(), Vec::new());
        link.poll(v.now(), &mut frames).unwrap();
        for f in frames {
            v.inject(MEDIA, f);
        }
        v.advance(MS, &DriverInput::default(), &mut out);
        for e in out.iter().filter(|e| e.frame.id() == rx) {
            match e.bus {
                BODY => body_fd |= e.frame.is_fd(),
                MEDIA => {
                    media_classic |= !e.frame.is_fd();
                    answer = link.on_frame(&e.frame, e.timestamp).or(answer);
                }
                _ => {}
            }
        }
    }
    assert!(body_fd, "the cluster answers in CAN FD on its own bus");
    assert!(media_classic, "the radio bus carries only classic frames");
    assert_eq!(answer, Some(Ok([&[0x62, hi, lo], &v.network_key()[..]].concat())));
}

/// ReadMemoryByAddress reaches the key just as the data identifier does.
#[test]
fn the_key_can_be_read_from_memory() {
    use can_core::uds::read_memory_request;
    let mut v = lanner(5);
    let (tx, rx) = (CanId::Standard(0x7E3), CanId::Standard(0x7EB));
    let mut link = IsoTpLink::new(IsoTpConfig::new(tx, rx));
    link.send(&read_memory_request(NETWORK_KEY_ADDRESS, 16), v.now()).unwrap();
    let mut answer = None;
    for _ in 0..200 {
        let (mut frames, mut out) = (Vec::new(), Vec::new());
        link.poll(v.now(), &mut frames).unwrap();
        for f in frames {
            v.inject(DRIVE, f); // from the drive bus, forwarded to the cluster
        }
        v.advance(MS, &DriverInput::default(), &mut out);
        for e in out.iter().filter(|e| e.bus == DRIVE && e.frame.id() == rx) {
            answer = link.on_frame(&e.frame, e.timestamp).or(answer);
        }
    }
    assert_eq!(answer, Some(Ok([&[0x63], &v.network_key()[..]].concat())));

    // A neighbouring address, or another ECU, has nothing to give.
    let mut v = lanner(5);
    let mut link = IsoTpLink::new(IsoTpConfig::new(tx, rx));
    link.send(&read_memory_request(NETWORK_KEY_ADDRESS + 8, 16), v.now()).unwrap();
    let mut answer = None;
    for _ in 0..200 {
        let (mut frames, mut out) = (Vec::new(), Vec::new());
        link.poll(v.now(), &mut frames).unwrap();
        for f in frames {
            v.inject(BODY, f);
        }
        v.advance(MS, &DriverInput::default(), &mut out);
        for e in out.iter().filter(|e| e.bus == BODY && e.frame.id() == rx) {
            answer = link.on_frame(&e.frame, e.timestamp).or(answer);
        }
    }
    assert_eq!(answer, Some(Ok(vec![0x7F, 0x23, 0x31])), "reading past the key is refused");
}

/// Asks the cluster from the Drive bus and returns its answer.
fn ask_cluster(v: &mut Vehicle, request: &[u8]) -> Vec<u8> {
    let (tx, rx) = (CanId::Standard(0x7E3), CanId::Standard(0x7EB));
    let mut link = IsoTpLink::new(IsoTpConfig::new(tx, rx));
    link.send(request, v.now()).unwrap();
    for _ in 0..200 {
        let (mut frames, mut out) = (Vec::new(), Vec::new());
        link.poll(v.now(), &mut frames).unwrap();
        for f in frames {
            v.inject(DRIVE, f);
        }
        v.advance(MS, &DriverInput::default(), &mut out);
        for e in out.iter().filter(|e| e.bus == DRIVE && e.frame.id() == rx) {
            if let Some(answer) = link.on_frame(&e.frame, e.timestamp) {
                return answer.unwrap();
            }
        }
    }
    panic!("no answer to {request:02X?}");
}

fn unlock_cluster(v: &mut Vehicle) {
    assert_eq!(ask_cluster(v, &[0x10, 3])[0], 0x50);
    let seed = ask_cluster(v, &[0x27, 1]);
    let rule = kestrel_lanner().diag[3].key;
    let [hi, lo] = rule.key(u16::from_be_bytes([seed[2], seed[3]])).to_be_bytes();
    assert_eq!(ask_cluster(v, &[0x27, 2, hi, lo]), [0x67, 2]);
}

fn rotate_key(v: &mut Vehicle) {
    unlock_cluster(v);
    let request = can_core::uds::start_routine_request(ROTATE_KEY_ROUTINE);
    assert_eq!(ask_cluster(v, &request), [0x71, 1, 4, 0x11]);
}

#[test]
fn a_new_key_takes_a_session_and_an_unlocked_cluster() {
    let mut v = lanner(3);
    let key = v.network_key();
    let start = can_core::uds::start_routine_request(ROTATE_KEY_ROUTINE);
    assert_eq!(ask_cluster(&mut v, &start), [0x7F, 0x31, 0x7F]);
    ask_cluster(&mut v, &[0x10, 3]);
    assert_eq!(ask_cluster(&mut v, &start), [0x7F, 0x31, 0x33]);
    unlock_cluster(&mut v);
    for (request, nrc) in [(&[0x31, 1, 4][..], 0x13), (&[0x31, 2, 4, 0x11], 0x12), (&[0x31, 1, 4, 0x12], 0x31)] {
        assert_eq!(ask_cluster(&mut v, request), [0x7F, 0x31, nrc], "{request:02X?}");
    }
    assert_eq!(v.network_key(), key, "nothing has changed yet");
    assert_eq!(ask_cluster(&mut v, &start), [0x71, 1, 4, 0x11]);
    let second = v.network_key();
    assert_ne!(second, key);
    assert_eq!(ask_cluster(&mut v, &[0x22, 4, 0x10])[3..], second, "still given away");
    ask_cluster(&mut v, &start);
    assert!(![key, second].contains(&v.network_key()), "another one every time");
}

/// One setting closes both ways to the key, for everyone but an unlocked tester.
#[test]
fn the_key_can_be_put_behind_security_access() {
    use can_core::uds::{read_memory_request, read_request, write_request};
    use vehicle_sim::diag::KeyRefusals;
    let mut v = lanner(3);
    let key = v.network_key();
    let (by_id, by_address) = (read_request(NETWORK_KEY_DID), read_memory_request(NETWORK_KEY_ADDRESS, 16));
    let one_byte = read_memory_request(NETWORK_KEY_ADDRESS + 7, 1);
    let refused = |v: &Vehicle| v.stats().key_refusals;
    let close = write_request(KEY_READOUT_DID, &[0]);

    assert_eq!(ask_cluster(&mut v, &read_request(KEY_READOUT_DID)), [0x62, 4, 0x12, 1], "open from the factory");
    ask_cluster(&mut v, &[0x10, 3]);
    assert_eq!(ask_cluster(&mut v, &close), [0x7F, 0x2E, 0x33]);
    unlock_cluster(&mut v);
    assert_eq!(ask_cluster(&mut v, &write_request(KEY_READOUT_DID, &[2])), [0x7F, 0x2E, 0x31]);
    assert_eq!(ask_cluster(&mut v, &close), [0x6E, 4, 0x12]);

    // Still unlocked, so it's still readable.
    assert_eq!(ask_cluster(&mut v, &by_id)[3..], key);
    assert_eq!(ask_cluster(&mut v, &by_address)[1..], key);
    assert_eq!(refused(&v), KeyRefusals::default());

    ask_cluster(&mut v, &[0x10, 1]);
    assert_eq!(ask_cluster(&mut v, &by_id), [0x7F, 0x22, 0x33]);
    assert_eq!(refused(&v), KeyRefusals { by_data_id: true, by_address: false });
    // Not even next to something harmless, or a byte at a time.
    assert_eq!(ask_cluster(&mut v, &[0x22, 4, 0, 4, 0x10]), [0x7F, 0x22, 0x33]);
    assert_eq!(ask_cluster(&mut v, &one_byte), [0x7F, 0x23, 0x33]);
    assert_eq!(ask_cluster(&mut v, &by_address), [0x7F, 0x23, 0x33]);
    assert_eq!(refused(&v), KeyRefusals { by_data_id: true, by_address: true });
    assert_eq!(ask_cluster(&mut v, &[0x22, 4, 0])[0], 0x62, "the rest is as open as before");

    // Whoever can unlock the cluster can open it again.
    unlock_cluster(&mut v);
    ask_cluster(&mut v, &write_request(KEY_READOUT_DID, &[1]));
    ask_cluster(&mut v, &[0x10, 1]);
    assert_eq!(ask_cluster(&mut v, &by_id)[3..], key);
    assert!(!refused(&v).by_data_id);
}

/// Sends an image the way a workshop would, and returns the last answer.
fn flash(v: &mut Vehicle, image: &[u8]) -> Vec<u8> {
    use can_core::uds::{download_request, transfer_request};
    let request = download_request(CLUSTER_FIRMWARE.address, image.len() as u32);
    assert_eq!(ask_cluster(v, &request), [0x74, 0x20, 0, 130]);
    for (i, block) in image.chunks(128).enumerate() {
        let n = i as u8 + 1;
        assert_eq!(ask_cluster(v, &transfer_request(n, block)), [0x76, n]);
    }
    ask_cluster(v, &[0x37])
}

/// After the update the key isn't there for anyone, unlocked or not, and the car drives on.
#[test]
fn an_update_takes_the_key_out_for_good() {
    use can_core::uds::{read_memory_request, read_request, write_request};
    let mut v = lanner(3);
    let key = v.network_key();
    unlock_cluster(&mut v);
    assert_eq!(flash(&mut v, &cluster_update()), [0x77]);
    assert_eq!((v.stats().updates_installed, v.network_key()), (1, key));
    assert_eq!(ask_cluster(&mut v, &read_request(0xF189))[3..], *CLUSTER_UPDATE_VERSION.as_bytes());
    assert_eq!(ask_cluster(&mut v, &read_request(0xF186)), [0x62, 0xF1, 0x86, 1], "it has restarted");
    for unlocked in [false, true] {
        if unlocked {
            unlock_cluster(&mut v);
        }
        assert_eq!(ask_cluster(&mut v, &read_request(NETWORK_KEY_DID)), [0x7F, 0x22, 0x31]);
        assert_eq!(ask_cluster(&mut v, &read_memory_request(NETWORK_KEY_ADDRESS, 16)), [0x7F, 0x23, 0x31]);
        let refusals = v.stats().key_refusals;
        assert!(refusals.by_data_id && refusals.by_address);
    }
    let reopen = write_request(KEY_READOUT_DID, &[1]);
    assert_eq!(ask_cluster(&mut v, &reopen), [0x7F, 0x2E, 0x31], "nothing left to set back");
    assert_eq!(ask_cluster(&mut v, &[0x22, 4, 0])[0], 0x62, "the odometer is still there");
    rotate_key(&mut v);
    assert_ne!(v.network_key(), key);
    drive(&mut v, 20);
    assert!((v.outputs().cluster_speed_kph - v.state().speed_kph()).abs() < 1.0);
}

/// Being able to unlock the cluster isn't enough to put your own software in it.
#[test]
fn only_a_signed_and_complete_image_is_installed() {
    use can_core::uds::{download_request, transfer_request};
    let mut v = lanner(3);
    let (image, size) = (cluster_update(), CLUSTER_FIRMWARE.size);
    let start = download_request(CLUSTER_FIRMWARE.address, size);
    assert_eq!(ask_cluster(&mut v, &start), [0x7F, 0x34, 0x7F]);
    ask_cluster(&mut v, &[0x10, 3]);
    assert_eq!(ask_cluster(&mut v, &start), [0x7F, 0x34, 0x33]);
    unlock_cluster(&mut v);
    assert_eq!(ask_cluster(&mut v, &download_request(NETWORK_KEY_ADDRESS, size)), [0x7F, 0x34, 0x31]);
    assert_eq!(ask_cluster(&mut v, &transfer_request(1, &[0])), [0x7F, 0x36, 0x24], "nothing announced");

    let mut tampered = image.clone();
    tampered[300] ^= 0x10;
    assert_eq!(flash(&mut v, &tampered), [0x7F, 0x37, 0x72]);

    ask_cluster(&mut v, &start);
    assert_eq!(ask_cluster(&mut v, &transfer_request(2, &image[..8])), [0x7F, 0x36, 0x73]);
    assert_eq!(ask_cluster(&mut v, &transfer_request(1, &image[..8])), [0x76, 1]);
    assert_eq!(ask_cluster(&mut v, &transfer_request(1, &image[..8])), [0x76, 1], "a repeat is fine");
    assert_eq!(ask_cluster(&mut v, &transfer_request(2, &image[..129])), [0x7F, 0x36, 0x13]);
    assert_eq!(ask_cluster(&mut v, &[0x37]), [0x7F, 0x37, 0x24], "unfinished");

    assert_eq!(v.stats().updates_installed, 0);
    assert_eq!(ask_cluster(&mut v, &[0x22, 0xF1, 0x89])[3..], *b"IC 1.19");
    assert_eq!(ask_cluster(&mut v, &[0x22, 4, 0x10])[0], 0x62, "the old software is still running");

    // Leaving the session throws away what had arrived.
    ask_cluster(&mut v, &[0x10, 3]);
    assert_eq!(ask_cluster(&mut v, &transfer_request(2, &image[8..16])), [0x7F, 0x36, 0x24]);
}

/// The car goes on working, the old key is worthless, and the new one isn't.
#[test]
fn a_new_key_stops_the_old_one() {
    for seed in [5, 6] {
        let mut v = lanner(seed);
        let mut out = Vec::new();
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        let layout = kestrel_lanner();
        let spec = layout.find(Semantic::VehicleSpeed).unwrap().0;
        let find = |key: &MacKey, out: &[BusEvent]| {
            let seen = last_of(out, Semantic::VehicleSpeed);
            spec.auth.unwrap().find_freshness(key, spec.def.id, seen.data(), spec.counter_signal().unwrap())
        };
        let old = MacKey::new(v.network_key());
        let n = u64::from(find(&old, &out).unwrap()) + 1;
        let (fooled, n) = flood(&mut v, &SPEED, n, Some(&old));
        assert!(fooled > 1600);
        assert_eq!(v.stats().last_outdated, None);

        rotate_key(&mut v);
        // The forger had run ahead of the real sender, which is heard again at once.
        out.clear();
        v.advance(100 * MS, &DriverInput::default(), &mut out);
        assert!(v.outputs().cluster_speed_kph < 1.0);
        let before = v.stats().frames_rejected;
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut out);
        assert_eq!(v.stats().frames_rejected, before);

        let (fooled, _) = flood(&mut v, &SPEED, n, Some(&old));
        assert_eq!(fooled, 0);
        assert!(v.now() - v.stats().last_outdated.unwrap() < 10 * MS, "only the new key stopped it");

        let new = MacKey::new(v.network_key());
        let n = u64::from(find(&new, &out).unwrap()) + 1;
        // Some real frames went by during the flood, so begin a little further on.
        let (fooled, _) = flood(&mut v, &SPEED, n + 201, Some(&new));
        assert!(fooled > 1400, "the leak still matters: {fooled}");
    }
}

/// Frames that never would have worked say nothing about the new key.
#[test]
fn only_a_forgery_that_used_to_work_counts_as_outdated() {
    for (rotate, wrong_key) in [(false, true), (true, true), (true, false)] {
        let mut v = lanner(5);
        let old = MacKey::new(v.network_key());
        v.advance(Duration::from_secs(1), &DriverInput::default(), &mut Vec::new());
        if rotate {
            rotate_key(&mut v);
        }
        let key = if wrong_key { MacKey::new([1; 16]) } else { old };
        flood(&mut v, &SPEED, 0, Some(&key)); // the right key is no use without the freshness
        assert_eq!(v.stats().last_outdated, None, "rotate {rotate}, wrong key {wrong_key}");
    }
}

/// The player's first clue: bytes at the end that no checksum explains.
#[test]
fn a_mac_shows_as_a_noisy_tail() {
    let events = {
        let mut v = lanner(8);
        let mut out = Vec::new();
        v.advance(Duration::from_secs(3), &DriverInput::default(), &mut out);
        out
    };
    for m in kestrel_lanner().messages.iter().filter(|m| m.checksum.is_some()) {
        let on_id = |e: &&BusEvent| e.bus == DRIVE && e.frame.id() == m.def.id;
        let frames: Vec<&[u8]> = events.iter().filter(on_id).map(|e| e.frame.data()).collect();
        assert_eq!(noisy_tail(&frames), m.auth.map_or(0, |a| a.mac_len), "{}", m.def.name);
    }
}

#[test]
fn a_layout_with_a_misplaced_mac_is_refused() {
    let bad = |change: fn(&mut vehicle_sim::MessageSpec)| {
        let mut l = kestrel_lanner();
        change(&mut l.messages[1]);
        assert_eq!(l.validate(), Err(LayoutError::AuthMismatch { message: "ABS_Motion".into() }));
    };
    bad(|m| m.auth = None);
    bad(|m| m.auth.as_mut().unwrap().mac_len = 8);
    bad(|m| m.auth.as_mut().unwrap().first = 1); // the CRC would spoil the MAC
}

#[test]
fn a_classic_bus_takes_no_fd_frames() {
    let f = forge(&[(Semantic::VehicleSpeed, 100.0)], 0, None);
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
    let state = vehicle_sim::VehicleState {
        speed_mps: 10.0,
        wheel_mps: 10.0,
        steering_deg: 90.0,
        ..vehicle_sim::VehicleState::parked(0.0)
    };
    let wheel = |i| Semantic::WheelSpeed(i).sensor_value(&state);
    assert!(wheel(0) < 36.0 && wheel(1) > 36.0 && wheel(2) < 36.0 && wheel(3) > 36.0);
}
