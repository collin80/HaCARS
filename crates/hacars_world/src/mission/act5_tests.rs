//! Act 5 must be solvable the way its hints say, on the CAN FD Lanner.

use can_core::{BusId, ByteOrder, MacKey, NodeId};
use vehicle_sim::Semantic;
use vehicle_sim::lanner::{CLUSTER_FIRMWARE, cluster_update, kestrel_lanner};

use std::time::Duration;

use super::act3_tests::Play;
use super::data::{Check, Goal};
use super::grade::{Verdict, grade_key, grade_signal};
use super::progress::PlayerSignal;
use crate::sim::tester::{Entry, Target};
use crate::sim::transmit::{AutoAuth, AutoCounter, TxJob};

/// The cluster answers UDS on 7E3.
const CLUSTER: Target = Target::Ecu(3);

/// Drive, the FD bus that carries the engine's and the ABS's frames.
const DRIVE: BusId = BusId(0);

/// The engine speed can be defined off the 64-byte FD frame, as in Act 1.
#[test]
fn first_fd() {
    let layout = kestrel_lanner();
    let (msg, def) = layout.find(Semantic::EngineRpm).unwrap();
    for seed in 0..4 {
        let mut p = Play::start("a5-first-fd", seed);
        let snap = p.world.active_snapshot();
        assert!(snap.player_driving && snap.make == "Kestrel Next", "{} {}", snap.make, snap.model);

        let mine = PlayerSignal {
            id: msg.def.id.to_string(),
            start_bit: def.start_bit,
            length: def.length,
            big_endian: def.byte_order == ByteOrder::BigEndian,
            scale: def.scale,
            ..Default::default()
        };
        assert_eq!(grade_signal(&layout, &[Semantic::EngineRpm], &mine), Verdict::Correct);
        // The hints promise a big frame, with the revs well inside it.
        assert_eq!((def.start_bit, def.length, def.scale), (64, 16, 0.25));

        assert!(p.world.view_bus(DRIVE));
        p.run(500);
        let frame = p.log.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == msg.def.id).unwrap().frame;
        assert!(frame.is_fd() && frame.len() == 64, "the engine rides in one 64-byte CAN FD frame");
    }
}

/// The engine's frame has only end-to-end protection, so cracking the CRC and
/// counter is enough to forge the revs, exactly as in Act 2.
#[test]
fn forge_rpm_with_crc_and_counter() {
    let layout = kestrel_lanner();
    let (msg, _) = layout.find(Semantic::EngineRpm).unwrap();
    let rpm = msg.find(Semantic::EngineRpm).unwrap();
    let counter = msg.counter_signal().unwrap();
    let checksum = msg.checksum.unwrap();

    let mut p = Play::start("a5-e2e", 1);
    assert!(p.world.view_bus(DRIVE));
    p.run(1000);
    let last = p.log.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == msg.def.id).unwrap().frame;
    let mut n = counter.extract_raw(last.data()).unwrap();

    let mut held = 0;
    for _ in 0..1000 {
        let mut f = msg.def.empty_frame().unwrap();
        rpm.encode(f.data_mut(), 5000.0).unwrap();
        n = n.wrapping_add(1);
        counter.insert_raw(f.data_mut(), n).unwrap();
        checksum.apply(f.data_mut());
        p.world.inject_active(DRIVE, f, NodeId::ATTACKER);
        p.run(5);
        held += u32::from(Goal::ClusterRpmAtLeast(4000.0).met(&p.world.active_snapshot().outputs));
    }
    assert!(held > 800, "cluster showed 4000+ rpm only {held} of 1000 times");
}

/// The speed frame's tail is a four-byte MAC, and the cluster hands the key out.
#[test]
fn the_key_is_there_for_the_reading() {
    for seed in [3u64, 8] {
        let mut p = Play::start("a5-signed", seed);
        assert!(p.world.view_bus(DRIVE));
        // Objective 0 counts the MAC bytes; objective 1 reads the key.
        assert_eq!(*p.check(0), Check::Number { answer: 4.0, tolerance: 0.0 });
        assert_eq!(*p.check(1), Check::ReadKey);

        let key = p.world.active_full().unwrap().vehicle.network_key();
        // Read data identifier 0410 from the cluster, as the hint says.
        let answers = p.ask(CLUSTER, &[0x22, 0x04, 0x10]);
        let reply = answers.iter().find(|r| r.starts_with(&[0x62, 0x04, 0x10])).expect("the cluster answers 0410");
        assert_eq!(&reply[3..], &key[..], "seed {seed}: the readout is the key");

        // Typing those 16 bytes, however spaced, is accepted.
        let hex: String = key.iter().map(|b| format!("{b:02X} ")).collect();
        assert_eq!(grade_key(&key, &hex), Verdict::Correct);
    }
}

/// With the key, the authenticated speed frame can be forged: the capstone.
#[test]
fn forge_speed_with_the_key() {
    let layout = kestrel_lanner();
    let (msg, _) = layout.find(Semantic::VehicleSpeed).unwrap();
    let speed = msg.find(Semantic::VehicleSpeed).unwrap();
    let counter = msg.counter_signal().unwrap();
    let auth = msg.auth.unwrap();
    let checksum = msg.checksum.unwrap();

    for seed in [1u64, 7] {
        let mut p = Play::start("a5-forge-auth", seed);
        assert!(p.world.view_bus(DRIVE));
        let key = MacKey::new(p.world.active_full().unwrap().vehicle.network_key());
        p.run(1000);
        // The key and one captured frame give the full freshness value.
        let last = p.log.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == msg.def.id).unwrap().frame;
        let mut n = u64::from(auth.find_freshness(&key, msg.def.id, last.data(), counter).unwrap());

        let mut held = 0;
        for _ in 0..1000 {
            let mut f = msg.def.empty_frame().unwrap();
            speed.encode(f.data_mut(), 220.0).unwrap();
            n += 1;
            counter.insert_raw(f.data_mut(), n % 256).unwrap();
            assert!(auth.apply(&key, msg.def.id, f.data_mut(), n as u32));
            checksum.apply(f.data_mut());
            p.world.inject_active(DRIVE, f, NodeId::ATTACKER);
            p.run(4);
            held += u32::from(Goal::ClusterSpeedAtLeast(200.0).met(&p.world.active_snapshot().outputs));
        }
        assert!(held > 800, "seed {seed}: cluster showed 200+ km/h only {held} of 1000 times");
    }
}

/// The seed-to-key rule the way the briefing puts it.
fn briefed_key(seed: [u8; 2]) -> [u8; 2] {
    let digits = format!("{:02X}{:02X}", seed[0], seed[1]);
    let moved = format!("{}{}", &digits[3..], &digits[..3]);
    (u16::from_str_radix(&moved, 16).unwrap() ^ 0x1414).to_be_bytes()
}

/// Forge with the leaked key, change the key underneath, and watch it fail.
#[test]
fn new_locks() {
    assert_eq!(briefed_key([0x12, 0xAB]), [0xA5, 0x3E], "the briefing's example");
    let layout = kestrel_lanner();
    let (msg, speed) = layout.find(Semantic::VehicleSpeed).unwrap();
    let counter = msg.counter_signal().unwrap();
    let auth = msg.auth.unwrap();

    for seed in 0..4 {
        let mut p = Play::start("a5-new-locks", seed);
        let Check::Cause { goal, .. } = *p.check(0) else { panic!() };
        let Check::Resist { goal: resisted, .. } = *p.check(1) else { panic!() };
        assert_eq!(goal, resisted, "the same attack before and after");
        assert!(p.world.view_bus(DRIVE));
        p.run(1000);

        let answer = p.ask(CLUSTER, &[0x22, 0x04, 0x10]).remove(0);
        let key = MacKey::new(answer[3..].try_into().unwrap());
        let last = p.log.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == msg.def.id).unwrap().frame;
        let found = auth.find_freshness(&key, msg.def.id, last.data(), counter).unwrap();
        let mut frame = last;
        speed.encode(frame.data_mut(), 220.0).unwrap();
        assert_eq!(frame.data()[14..16], [0x55, 0xF0], "as the hint says");
        let now = p.world.now();
        let job = TxJob {
            frame,
            period: Duration::from_millis(4),
            next_due: now,
            counter: Some(AutoCounter { def: counter.clone(), value: u64::from(found) + 1, step: 1 }),
            checksum: msg.checksum,
            auth: Some(AutoAuth { spec: auth, key }),
            sent: 0,
            serial: 0,
        };
        p.world.active_full_mut().unwrap().viewed_tx_mut().start(job.clone(), now);

        // How many of `ms` milliseconds the car was fooled, and how many it refused the old key.
        let watch = |p: &mut Play, ms: u32| {
            let (mut fooled, mut refused) = (0, 0);
            for _ in 0..ms {
                p.run(1);
                let car = p.world.active_snapshot();
                fooled += u32::from(goal.met(&car.outputs));
                let recent = |t| car.now - t < Duration::from_millis(250);
                refused += u32::from(car.stats.last_outdated.is_some_and(recent));
            }
            (fooled, refused)
        };
        let (fooled, refused) = watch(&mut p, 3000);
        assert!(fooled > 2400 && refused == 0, "seed {seed}: {fooled}, {refused}");

        // Unlock and re-key, with the forgery still running.
        assert_eq!(p.ask(CLUSTER, &[0x10, 3]).len(), 1);
        let answer = p.ask(CLUSTER, &[0x27, 1]).remove(0);
        let [hi, lo] = briefed_key([answer[2], answer[3]]);
        assert_eq!(p.ask(CLUSTER, &[0x27, 2, hi, lo]), [[0x67, 2]]);
        assert_eq!(p.ask(CLUSTER, &[0x31, 1, 0x04, 0x11]), [[0x71, 1, 0x04, 0x11]]);
        assert_eq!(watch(&mut p, 6000), (0, 6000), "seed {seed}");

        // Stopping and starting again with the old key does as well.
        p.world.active_full_mut().unwrap().viewed_tx_mut().jobs.clear();
        assert!(watch(&mut p, 1000).1 < 300, "no attack, no proof");
        let now = p.world.now();
        p.world.active_full_mut().unwrap().viewed_tx_mut().start(job, now);
        let (fooled, refused) = watch(&mut p, 2000);
        assert!(fooled == 0 && refused > 1900, "seed {seed}: {fooled}, {refused}");
    }
}

/// Close the leak, stop being the mechanic, and find both ways to the key shut.
#[test]
fn shut_the_hatch() {
    let by_address = can_core::uds::read_memory_request(0x2000_0410, 16);
    for seed in 0..4 {
        let mut p = Play::start("a5-shut-the-hatch", seed);
        assert_eq!((p.check(0), p.check(1)), (&Check::ReadKey, &Check::KeyReadRefused));
        assert!(p.world.view_bus(DRIVE));
        p.run(500);
        let refused = |p: &Play| {
            let r = p.world.active_snapshot().stats.key_refusals;
            (r.by_data_id, r.by_address)
        };
        let key = p.world.active_full().unwrap().vehicle.network_key();
        assert_eq!(p.ask(CLUSTER, &[0x22, 0x04, 0x10])[0][3..], key);

        p.ask(CLUSTER, &[0x10, 3]);
        let answer = p.ask(CLUSTER, &[0x27, 1]).remove(0);
        let [hi, lo] = briefed_key([answer[2], answer[3]]);
        assert_eq!(p.ask(CLUSTER, &[0x27, 2, hi, lo]), [[0x67, 2]]);
        assert_eq!(p.ask(CLUSTER, &[0x2E, 0x04, 0x12, 0]), [[0x6E, 0x04, 0x12]]);
        assert_eq!(p.ask(CLUSTER, &[0x22, 0x04, 0x10])[0][3..], key, "still unlocked");
        assert_eq!(refused(&p), (false, false));

        p.ask(CLUSTER, &[0x10, 1]);
        assert_eq!(p.ask(CLUSTER, &[0x22, 0x04, 0x10]), [[0x7F, 0x22, 0x33]]);
        assert_eq!(refused(&p), (true, false), "one way isn't both");
        assert_eq!(p.ask(CLUSTER, &by_address), [[0x7F, 0x23, 0x33]]);
        assert_eq!(refused(&p), (true, true), "seed {seed}");
    }
}

/// Take the key, flash the cluster, find the key gone, re-key, and fail to forge.
#[test]
fn signed_off() {
    let layout = kestrel_lanner();
    let (msg, speed) = layout.find(Semantic::VehicleSpeed).unwrap();
    let (counter, auth) = (msg.counter_signal().unwrap(), msg.auth.unwrap());
    let unlock = |p: &mut Play| {
        p.ask(CLUSTER, &[0x10, 3]);
        let answer = p.ask(CLUSTER, &[0x27, 1]).remove(0);
        let [hi, lo] = briefed_key([answer[2], answer[3]]);
        assert_eq!(p.ask(CLUSTER, &[0x27, 2, hi, lo]), [[0x67, 2]]);
    };
    let flash = |p: &mut Play, image: Vec<u8>| -> Vec<Entry> {
        let now = p.world.now();
        p.tester().clear_log();
        p.tester().flash(3, CLUSTER_FIRMWARE.address, image, now);
        p.run(2000);
        p.tester().log().map(|e| e.entry.clone()).collect()
    };
    for seed in 0..3 {
        let mut p = Play::start("a5-signed-off", seed);
        let wanted = [p.check(0), p.check(1), p.check(2)];
        assert_eq!(wanted, [&Check::ReadKey, &Check::InstallUpdate, &Check::KeyReadRefused]);
        let Check::Resist { goal, .. } = *p.check(3) else { panic!() };
        assert!(p.world.view_bus(DRIVE));
        p.run(500);
        let key = MacKey::new(p.ask(CLUSTER, &[0x22, 0x04, 0x10])[0][3..].try_into().unwrap());

        // Locked, it takes nothing. Unlocked, it takes only what Kestrel signed.
        let refused = |log: &[Entry], answer: &[u8]| log.contains(&Entry::Response(answer.to_vec()));
        assert!(refused(&flash(&mut p, cluster_update()), &[0x7F, 0x34, 0x7F]));
        unlock(&mut p);
        let mut tampered = cluster_update();
        tampered[700] ^= 1;
        assert!(refused(&flash(&mut p, tampered), &[0x7F, 0x37, 0x72]));
        assert_eq!(p.world.active_snapshot().stats.updates_installed, 0);

        let now = p.world.now();
        p.tester().set_keepalive(Some(CLUSTER), now);
        p.run(4500);
        let log = flash(&mut p, cluster_update());
        assert!(matches!(log.last(), Some(Entry::Note(n)) if n.contains("installed")), "seed {seed}: {log:?}");
        assert!(log.len() < 8, "the blocks aren't logged: {log:?}");
        assert_eq!(p.world.active_snapshot().stats.updates_installed, 1);
        assert_eq!(p.ask(CLUSTER, &[0x22, 0xF1, 0x89])[0][3..], *b"IC 1.20");

        p.ask(CLUSTER, &[0x22, 0x04, 0x10]);
        p.ask(CLUSTER, &can_core::uds::read_memory_request(0x2000_0410, 16));
        let refusals = p.world.active_snapshot().stats.key_refusals;
        assert!(refusals.by_data_id && refusals.by_address);

        // The stolen copy works until the lock is changed.
        let last = p.log.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == msg.def.id).unwrap().frame;
        let found = auth.find_freshness(&key, msg.def.id, last.data(), counter).unwrap();
        let mut frame = last;
        speed.encode(frame.data_mut(), 220.0).unwrap();
        let now = p.world.now();
        let job = TxJob {
            frame,
            period: Duration::from_millis(4),
            next_due: now,
            counter: Some(AutoCounter { def: counter.clone(), value: u64::from(found) + 1, step: 1 }),
            checksum: msg.checksum,
            auth: Some(AutoAuth { spec: auth, key }),
            sent: 0,
            serial: 0,
        };
        p.world.active_full_mut().unwrap().viewed_tx_mut().start(job, now);
        p.run(500);
        assert!(goal.met(&p.world.active_snapshot().outputs));
        unlock(&mut p);
        assert_eq!(p.ask(CLUSTER, &[0x31, 1, 0x04, 0x11]), [[0x71, 1, 0x04, 0x11]]);
        for _ in 0..5000 {
            p.run(1);
            let car = p.world.active_snapshot();
            assert!(!goal.met(&car.outputs));
            assert!(car.now - car.stats.last_outdated.unwrap() < Duration::from_millis(250));
        }
    }
}
