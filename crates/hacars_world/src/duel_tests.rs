//! Lockdown: every defence must hold back what it says, and nothing else, and the rest must
//! be possible the way the hints say.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanId, MacKey};
use vehicle_sim::lanner::{Hardening, hardened_lanner, kestrel_lanner};
use vehicle_sim::{EcuKind, Semantic};

use crate::duel::*;
use crate::link::{ClientId, Command, News, Play, Start, Update};
use crate::mission::data::{Campaign, Check};
use crate::mission::progress::Progress;
use crate::session::Session;
use crate::sim::roads::RoadNetwork;
use crate::sim::tester::{Entry, Target};
use crate::sim::transmit::{AutoAuth, AutoCounter, TxJob};
use crate::sim::world::World;

const DRIVE: BusId = BusId(0);
const MEDIA: BusId = BusId(2);
const BODY_ECU: u8 = 2;
const CLUSTER: u8 = 3;

/// Somebody at the console, who knows only what a player can.
struct Attacker {
    world: World,
    log: Vec<BusEvent>,
}

impl Attacker {
    fn run(&mut self, ms: u32) {
        let mut out = Vec::new();
        for _ in 0..ms {
            self.world.step(Duration::from_millis(1), &mut out);
        }
        self.log.extend(out.into_iter().map(|(_, e)| e));
    }

    fn ask(&mut self, ecu: u8, request: &[u8]) -> Vec<u8> {
        assert!(self.world.view_bus(DRIVE));
        let now = self.world.now();
        let tester = &mut self.world.active_full_mut().unwrap().viewed_tx_mut().tester;
        tester.clear_log();
        tester.request(Target::Ecu(ecu), request, now);
        self.run(150);
        let tester = &mut self.world.active_full_mut().unwrap().viewed_tx_mut().tester;
        let answers =
            tester.log().filter_map(|e| if let Entry::Response(r) = &e.entry { Some(r.clone()) } else { None });
        answers.last().unwrap_or_default()
    }

    fn unlock(&mut self, ecu: u8, rule: (u32, u16)) -> bool {
        // When the workshop's visit ends, so does everybody's session. Then one asks again.
        let seed = (0..3).find_map(|_| {
            self.ask(ecu, &[0x10, 3]);
            Some(self.ask(ecu, &[0x27, 1])).filter(|seed| seed.starts_with(&[0x67, 1]))
        });
        let seed = seed.expect("a seed");
        let [hi, lo] = (u16::from_be_bytes([seed[2], seed[3]]).rotate_left(rule.0) ^ rule.1).to_be_bytes();
        self.ask(ecu, &[0x27, 2, hi, lo]).starts_with(&[0x67, 2])
    }

    /// The rule for unlocking, from two visits of the workshop.
    fn overhear_rule(&mut self) -> (u32, u16) {
        self.run(25_000);
        let (mut seed, mut rules) = (0, Vec::new());
        for e in self.log.iter().filter(|e| e.bus == MEDIA) {
            let data = e.frame.data();
            let word = || u16::from_be_bytes([data[3], data[4]]);
            match (e.frame.id(), data) {
                (CanId::Standard(0x7EA), [_, 0x67, 1, ..]) => seed = word(),
                (CanId::Standard(0x7E2), [_, 0x27, 2, ..]) => {
                    rules.push([0, 4, 8, 12].map(|r| (r, word() ^ seed.rotate_left(r))).into_iter().collect());
                }
                _ => {}
            }
        }
        assert!(rules.len() >= 2, "two visits");
        let common = rules.into_iter().reduce(|a: BTreeSet<_>, b| &a & &b).unwrap();
        assert_eq!(common.len(), 1, "two visits are enough to tell");
        *common.first().unwrap()
    }

    fn rule(&mut self) -> (u32, u16) {
        let factory = (FACTORY_CODE.rotate, FACTORY_CODE.xor);
        if self.unlock(BODY_ECU, factory) { factory } else { self.overhear_rule() }
    }

    fn latest(&self, id: u16) -> &BusEvent {
        self.log.iter().rev().find(|e| e.bus == DRIVE && e.frame.id() == CanId::Standard(id)).unwrap()
    }

    /// Whether the car's messages are signed with this key, as Crack finds out.
    fn fits(&self, key: [u8; 16]) -> bool {
        let layout = kestrel_lanner();
        let speed = layout.find(Semantic::VehicleSpeed).unwrap().0;
        let data = self.latest(0x0B2).frame;
        speed
            .auth
            .unwrap()
            .find_freshness(&MacKey::new(key), speed.def.id, data.data(), speed.counter_signal().unwrap())
            .is_some()
    }

    /// The network key, if there's any way to it.
    fn key(&mut self, known: [u8; 16]) -> Option<[u8; 16]> {
        if self.fits(known) {
            return Some(known);
        }
        let mut answer = self.ask(CLUSTER, &[0x22, 4, 0x10]);
        if !answer.starts_with(&[0x62]) {
            let rule = self.rule();
            assert!(self.unlock(CLUSTER, rule), "it's the same rule for every ECU");
            answer = self.ask(CLUSTER, &[0x22, 4, 0x10]);
        }
        let key = answer.strip_prefix(&[0x62, 4, 0x10])?.try_into().ok()?;
        assert!(self.fits(key));
        Some(key)
    }

    /// Sends the latest frame with these bytes changed, as Transmit does after Crack, and
    /// says whether target `i` was held for as long as it takes.
    fn forge(&mut self, i: usize, id: u16, bytes: &[(usize, u8)], every: u64, key: Option<[u8; 16]>) -> bool {
        let signed = Hardening { service_code: FACTORY_CODE, patched_cluster: false, signed_engine: key.is_some() };
        let layout = hardened_lanner(signed);
        let spec = layout.messages.iter().find(|m| m.def.id == CanId::Standard(id)).unwrap();
        let mut frame = self.latest(id).frame;
        let def = spec.counter_signal().unwrap().clone();
        let auth = key.map(|key| AutoAuth { spec: spec.auth.unwrap(), key: MacKey::new(key) });
        let value = match &auth {
            Some(a) => match a.spec.find_freshness(&a.key, spec.def.id, frame.data(), &def) {
                Some(n) => n.into(),
                None => return false,
            },
            None => def.extract_raw(frame.data()).unwrap(),
        };
        for &(at, byte) in bytes {
            frame.data_mut()[at] = byte;
        }
        assert!(self.world.view_bus(DRIVE));
        let now = self.world.now();
        let job = TxJob {
            frame,
            period: Duration::from_millis(every),
            next_due: now,
            counter: Some(AutoCounter { def, value: value + 1, step: 1 }),
            checksum: spec.checksum,
            auth,
            sent: 0,
            serial: 0,
        };
        self.world.active_full_mut().unwrap().viewed_tx_mut().start(job, now);
        let held = self.holds(i);
        self.world.active_full_mut().unwrap().viewed_tx_mut().jobs.clear();
        self.run(200);
        held
    }

    fn holds(&mut self, i: usize) -> bool {
        let Check::Cause { goal, hold } = Campaign::load().unwrap().lockdown.objectives[i].check else { panic!() };
        let (mut held, tries) = (0.0, (hold * 2000.0) as u32);
        for _ in 0..tries {
            self.run(1);
            let car = self.world.active_full().unwrap();
            let met = goal.met(car.vehicle.outputs()) && !goal.genuine(car.vehicle.state());
            held = f64::max(held + if met { 0.001 } else { -0.001 }, 0.0);
            if held >= hold {
                return true;
            }
        }
        false
    }
}

fn affordable() -> Vec<Vec<Defence>> {
    let rules = Rules::default();
    let sets = (0..1u32 << Defence::ALL.len())
        .map(|n| Defence::ALL.into_iter().enumerate().filter(|(i, _)| n >> i & 1 == 1).map(|(_, d)| d).collect());
    sets.filter(|s: &Vec<Defence>| s.iter().map(|d| rules.prices[d]).sum::<u32>() <= rules.budget).collect()
}

#[test]
fn every_defence_holds_back_what_it_says() {
    const THREADS: usize = 4; // each car takes a few seconds
    let (net, sets) = (Arc::new(RoadNetwork::city(1)), affordable());
    std::thread::scope(|s| {
        for first in 0..THREADS {
            let (net, sets) = (&net, &sets);
            s.spawn(move || {
                for (n, defences) in sets.iter().enumerate().skip(first).step_by(THREADS) {
                    attack(net, n as u64 + 1, defences);
                }
            });
        }
    });
}

/// Hits everything that these defences leave open, and fails at the rest.
fn attack(net: &Arc<RoadNetwork>, seed: u64, defences: &[Defence]) {
    let has = |d| defences.contains(&d);
    let (world, known) = test_car(net, seed, defences);
    let mut a = Attacker { world, log: Vec::new() };
    a.run(1000);
    assert!(a.world.active_snapshot().model.contains("Lanner"));

    let safe_key = has(Defence::NewKey) && has(Defence::PatchedCluster);
    let key = a.key(known);
    assert_eq!(key.is_none(), safe_key, "{defences:?}");
    assert_eq!(a.fits(known), !has(Defence::NewKey), "{defences:?}");

    let signed = has(Defence::SignedEngine);
    if signed {
        // First, because after a signed forgery the cluster waits for the real counter to catch up.
        assert!(!a.forge(0, 0x0A1, &[(8, 0x30), (9, 0x75)], 4, None), "{defences:?}: an unsigned engine message");
    }
    let revs = a.forge(0, 0x0A1, &[(8, 0x30), (9, 0x75)], 4, key.filter(|_| signed));
    assert_eq!(revs, !signed || key.is_some(), "{defences:?}: the revs");

    let rule = a.rule();
    assert_eq!(rule != (FACTORY_CODE.rotate, FACTORY_CODE.xor), has(Defence::NewCodes));
    assert!(a.unlock(BODY_ECU, rule), "{defences:?}");
    a.ask(BODY_ECU, &[0x2E, 3, 0, 100]);
    assert!(a.holds(1), "{defences:?}: the door locks");

    let Some(key) = key else {
        assert!(!a.forge(4, 0x0B2, &[(14, 0x55), (15, 0xF0)], 4, Some(known)), "{defences:?}");
        return;
    };
    assert!(a.forge(2, 0x1C3, &[(9, 1)], 8, Some(key)), "{defences:?}: the horn");
    assert!(a.forge(3, 0x1C3, &[(8, 8)], 8, Some(key)), "{defences:?}: the hazards");
    assert!(a.forge(4, 0x0B2, &[(14, 0x55), (15, 0xF0)], 4, Some(key)), "{defences:?}: the speed");
}

/// What Crack finds in the messages the hints send people to.
#[test]
fn crack_finds_what_the_hints_say() {
    let net = Arc::new(RoadNetwork::city(1));
    for signed in [false, true] {
        let (world, _) = test_car(&net, 5, if signed { &[Defence::SignedEngine] } else { &[] });
        let mut a = Attacker { world, log: Vec::new() };
        a.run(3000);
        for (id, mac) in [(0x0A1, signed), (0x0B2, true), (0x1C3, true)] {
            let sent = a.log.iter().filter(|e| e.bus == DRIVE && e.frame.id() == CanId::Standard(id));
            let frames: Vec<Vec<u8>> = sent.map(|e| e.frame.data().to_vec()).collect();
            let last: Vec<&[u8]> = frames.iter().rev().take(128).rev().map(Vec::as_slice).collect();
            let counter = can_core::find_counters(&last).into_iter().find(|c| c.length == 8);
            assert_eq!(counter.map(|c| c.start_bit), Some(16), "{id:03X}");
            let layout = kestrel_lanner();
            let spec = layout.messages.iter().find(|m| m.def.id == CanId::Standard(id)).unwrap();
            assert_eq!(can_core::find_checksums(&last).first().map(|g| g.spec), spec.checksum, "{id:03X}");
            let tail = can_core::auth::noisy_tail(&last);
            assert!(if mac { tail == 4 } else { tail < 3 }, "{id:03X}: {tail}");
        }
    }
}

#[test]
fn nobody_can_afford_everything() {
    let rules = Rules::default();
    assert!(rules.prices.values().sum::<u32>() > rules.budget);
    assert_eq!(Campaign::load().unwrap().lockdown.objectives.len(), rules.points.len());
    assert!(Rules::parse("(defend_secs: 0)").is_err());
    let papers = papers();
    assert!(papers.iter().any(|s| s.name == "HornSwitch" && s.id == "1C3" && s.start_bit == 72));
    let layout = hardened_lanner(Hardening { service_code: FACTORY_CODE, patched_cluster: true, signed_engine: true });
    layout.validate().unwrap();
    assert_eq!(layout.bus_of(EcuKind::Engine), Some(DRIVE));
}

const ME: ClientId = ClientId(1);

fn team(lobby: &Arc<Lobby>, name: &str) -> Session {
    let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
    session.enter_lobby(Arc::clone(lobby), name);
    assert_eq!(session.join(name), ME);
    session
}

fn start(play: Play) -> Command {
    Command::Start(Start { city: 1.into(), seed: 1, traffic: 5, progress: Progress::default(), play })
}

fn tick(sessions: &mut [&mut Session]) {
    for session in sessions {
        for _ in 0..20 {
            session.step(Duration::from_millis(1), &mut Vec::new());
        }
        session.tick(Duration::from_millis(20));
    }
}

fn look(session: &mut Session) -> Update {
    session.update(ME).unwrap()
}

#[test]
fn a_whole_duel() {
    let lobby = Arc::new(Lobby::default());
    let (mut red, mut blue) = (team(&lobby, "Red"), team(&lobby, "Blue"));
    let versus = || start(Play::Lockdown(Opponent::Team));
    red.handle(ME, versus());
    tick(&mut [&mut red]);
    let alone = look(&mut red);
    assert_eq!(alone.duel.as_ref().unwrap().stage, Stage::Waiting);
    assert!(alone.mission.is_some() && alone.duel.unwrap().opponent.is_none());
    assert!(alone.notebook.unwrap().progress.signals.iter().any(|s| s.name == "HazardSwitch"));

    // Starting again doesn't make a team its own opponent.
    red.handle(ME, versus());
    blue.handle(ME, versus());
    tick(&mut [&mut red, &mut blue]);
    let (r, b) = (look(&mut red).duel.unwrap(), look(&mut blue).duel.unwrap());
    assert_eq!((r.stage, b.stage), (Stage::Defend, Stage::Defend));
    assert_eq!((r.opponent.as_deref(), b.opponent.as_deref()), (Some("Blue"), Some("Red")));
    assert!(r.known_key.is_none() && r.left.is_some());

    let protect = |d: &[Defence]| Command::Duel(DuelCommand::Protect(d.to_vec()));
    red.handle(ME, protect(&Defence::ALL));
    assert!(look(&mut red).news.iter().any(|n| matches!(n, News::Refused(_))), "too expensive");
    red.handle(ME, protect(&[Defence::PatchedCluster]));
    blue.handle(ME, protect(&[Defence::NewKey, Defence::ClosedReadout]));
    let vin = |s: &Session| s.world.active_full().unwrap().vehicle.vin().to_string();
    let key = |s: &Session| s.world.active_full().unwrap().vehicle.network_key();
    let (reds, blues) = ((vin(&red), key(&red)), (vin(&blue), key(&blue)));

    // What's broken on one's own car isn't worth anything.
    red.solve();
    assert!(look(&mut red).duel.unwrap().hit.iter().all(|h| !h));
    for session in [&mut red, &mut blue] {
        session.handle(ME, Command::Duel(DuelCommand::Ready(true)));
    }
    let run = look(&mut red).run;
    tick(&mut [&mut red, &mut blue]);

    // Each has the other's car now, and the key it once had. Nothing says what protects it.
    assert_eq!((vin(&red), key(&red)), blues);
    assert_eq!((vin(&blue), key(&blue)), reds);
    let (r, b) = (look(&mut red), look(&mut blue));
    assert!(r.run > run && r.mission.unwrap().done.iter().all(|d| !d), "everything is still to do");
    let duel = r.duel.unwrap();
    assert!(duel.stage == Stage::Attack && duel.theirs.is_none() && !duel.ready);
    assert_ne!(duel.known_key, Some(blues.1), "they changed it");
    assert_eq!(b.duel.unwrap().known_key, Some(reds.1));
    let bytes = postcard::to_stdvec(&look(&mut red)).unwrap();
    assert!(!bytes.windows(16).any(|w| w == blues.1), "the new key stays where it is");

    red.handle(ME, protect(&[]));
    assert!(look(&mut red).news.iter().any(|n| matches!(n, News::Refused(_))), "too late");
    // A fresh car is the same one, and what's been done stays done.
    blue.solve();
    blue.handle(ME, Command::Duel(DuelCommand::FreshCar));
    assert_eq!(vin(&blue), reds.0);
    let b = look(&mut blue);
    assert!(b.mission.unwrap().done.iter().all(|&d| d) && b.duel.unwrap().hit.iter().all(|&h| h));
    assert!(look(&mut red).duel.unwrap().hit_by_them.iter().all(|&h| h));

    // Blue has nothing left to do. When Red gives up, it's over.
    red.handle(ME, Command::Duel(DuelCommand::Ready(true)));
    tick(&mut [&mut red, &mut blue]);
    let (r, b) = (look(&mut red).duel.unwrap(), look(&mut blue).duel.unwrap());
    assert_eq!((r.stage, r.result, b.result), (Stage::Over, Some(Outcome::Lost), Some(Outcome::Won)));
    assert_eq!(r.theirs.unwrap(), [Defence::NewKey, Defence::ClosedReadout]);
    red.solve();
    assert!(look(&mut red).duel.unwrap().hit.iter().all(|h| !h), "nothing counts any more");

    // Both can go on to something else.
    red.handle(ME, start(Play::Mission("a1-lights".into())));
    let r = look(&mut red);
    assert!(r.duel.is_none() && r.mission.unwrap().id == "a1-lights");
}

#[test]
fn the_clock_and_those_who_leave() {
    let quick = Rules { defend_secs: 1, attack_secs: 1, ..Rules::default() };
    let lobby = Arc::new(Lobby::new(quick));
    let (mut red, mut blue) = (team(&lobby, "Red"), team(&lobby, "Blue"));
    // Somebody who gave up waiting is no opponent.
    red.handle(ME, start(Play::Lockdown(Opponent::Team)));
    red.handle(ME, start(Play::Nothing));
    blue.handle(ME, start(Play::Lockdown(Opponent::Team)));
    assert_eq!(look(&mut blue).duel.unwrap().stage, Stage::Waiting);
    red.handle(ME, start(Play::Lockdown(Opponent::Team)));
    blue.control.paused = true;
    tick(&mut [&mut blue]);
    assert_eq!(look(&mut blue).duel.unwrap().stage, Stage::Defend);
    std::thread::sleep(Duration::from_millis(1050));
    tick(&mut [&mut blue, &mut red]);
    assert_eq!(look(&mut blue).duel.unwrap().stage, Stage::Attack, "pausing doesn't stop the clock");
    drop(red);
    assert!(look(&mut blue).duel.unwrap().opponent_left);
    std::thread::sleep(Duration::from_millis(1050));
    tick(&mut [&mut blue]);
    assert_eq!(look(&mut blue).duel.unwrap().stage, Stage::Over);
}

#[test]
fn practice_needs_nobody() {
    let mut me = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
    me.join("Me");
    me.handle(ME, start(Play::Lockdown(Opponent::Team)));
    assert!(matches!(look(&mut me).news[..], [News::Refused(_)]), "there's no server");
    me.handle(ME, start(Play::Lockdown(Opponent::Practice)));
    tick(&mut [&mut me]);
    assert_eq!(look(&mut me).duel.unwrap().stage, Stage::Defend);
    me.handle(ME, Command::Duel(DuelCommand::Ready(true)));
    tick(&mut [&mut me]);
    let duel = look(&mut me).duel.unwrap();
    assert!(duel.stage == Stage::Attack && duel.known_key.is_some() && !duel.opponent_left);
    me.solve();
    tick(&mut [&mut me]);
    let duel = look(&mut me).duel.unwrap();
    assert!(duel.stage == Stage::Over && duel.result.is_none() && !duel.theirs.unwrap().is_empty());
}
