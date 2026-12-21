//! A server and its clients on this computer, over real connections.

use std::collections::BTreeSet;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use can_core::{BusId, CanFrame, CanId, MacKey, NodeId, SignalDef, SimTime};
use vehicle_sim::DriverInput;
use vehicle_sim::rng::SimRng;

use super::check::check;
use super::client::{Login, NetLink, with_port};
use super::server::{Config, Server};
use super::*;
use crate::event::{Event, Phase, Plan, test_plan};
use crate::link::{Answer, DiagCommand, Link, LinkStatus, News, Play, Start, TapNote, TimeCommand, TxCommand};
use crate::mission::data::Campaign;
use crate::mission::progress::{PlayerSignal, Progress};
use crate::session::Session;
use crate::sim::cities::{City, CityType};
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::MissionCar;
use crate::sim::tester::Target;
use crate::sim::transmit::{AutoAuth, AutoCounter, TxJob};

fn server(config: Config) -> Server {
    Server::start(TcpListener::bind("127.0.0.1:0").unwrap(), config).unwrap()
}

fn try_join(server: &Server, name: &str, team: &str) -> Result<NetLink, String> {
    let login = Login { server: server.addr().to_string(), name: name.into(), team: team.into(), code: String::new() };
    NetLink::connect(login, Vec::new())
}

fn join(server: &Server, name: &str, team: &str) -> NetLink {
    try_join(server, name, team).unwrap()
}

/// Takes updates until one is `right`.
fn wait(link: &NetLink, what: &str, mut right: impl FnMut(&Update) -> bool) -> Update {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(15) {
        let update = link.update();
        if right(&update) {
            return update;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("never happened: {what}");
}

fn start(play: Play) -> Command {
    let progress = Progress { makes_seed: 1, ..Default::default() };
    Command::Start(Start { city: 1.into(), seed: 3, traffic: 5, progress, play })
}

fn heard(update: &Update, text: &str) -> bool {
    update.news.contains(&News::Teammate(text.into()))
}

/// A mission from start to finish, by two people on two connections.
#[test]
fn a_team_plays_over_the_network() {
    let server = server(Config::default());
    let (ann, ben) = (join(&server, "Ann", "Red"), join(&server, "Ben", "Red"));
    assert_eq!(ann.update().play, Play::Nothing);
    ann.send(start(Play::Mission("a1-first-tap".into())));
    let mine = wait(&ann, "the mission", |u| u.mission.is_some());
    assert_eq!((mine.started_by, mine.city), (Some(mine.you), 1.into()));
    let mut said = false;
    let his = wait(&ben, "the same mission", |u| {
        said |= u.news.iter().any(|n| matches!(n, News::Teammate(t) if t.starts_with("Ann started")));
        u.mission.is_some() && said
    });
    assert!(his.started_by == Some(mine.you) && his.you != mine.you && his.clients.len() == 2);

    ben.send(Command::Hint(0));
    wait(&ann, "his hint, in the save", |u| {
        u.notebook.as_ref().is_some_and(|n| n.progress.hints_used.contains_key("a1-first-tap"))
    });
    ben.send(Command::Answer { objective: 0, answer: Answer::Text("nonsense".into()) });
    let mut wrong = false;
    let after = wait(&ann, "his answer", |u| {
        wrong |= u.news.contains(&News::Wrong);
        wrong && u.mission.as_ref().is_some_and(|m| m.feedback[0].is_some())
    });
    assert!(!after.mission.unwrap().done[0]);
    ben.send(Command::Time(TimeCommand::Pause(true)));
    wait(&ann, "the pause", |u| u.control.paused);
}

#[test]
fn teams_are_apart() {
    let server = server(Config { max_teams: 2, ..Config::default() });
    let (red, blue) = (join(&server, "Ann", "Red"), join(&server, "Ann", "Blue"));
    red.send(start(Play::Sandbox(MissionCar::Merlin)));
    wait(&red, "the sandbox", |u| u.active.is_some());
    let theirs = blue.update();
    assert!(theirs.play == Play::Nothing && theirs.clients.len() == 1);
    assert!(try_join(&server, "Cas", "Green").err().unwrap().contains("another team"));
    let twin = join(&server, "Ann", "Red");
    let names: BTreeSet<String> = twin.update().clients.into_iter().map(|c| c.name).collect();
    assert_eq!(names, BTreeSet::from(["Ann".into(), "Ann 2".into()]));
}

/// Not a frame may be missing, or the tools would show gaps that weren't there.
#[test]
fn every_frame_arrives_in_order() {
    let server = server(Config::default());
    let link = join(&server, "Ann", "Red");
    link.send(start(Play::Sandbox(MissionCar::Sparrow)));
    let mut events = Vec::new();
    // Even a connection that breaks now and then loses nothing.
    let mut cuts = [700, 2500].into_iter().peekable();
    let end = wait(&link, "four seconds of traffic", |u| {
        events.extend(u.events.iter().map(|(_, e)| *e));
        if cuts.next_if(|&at| u.active.is_some() && u.car.now > SimTime::from_millis(at)).is_some() {
            server.cut();
        }
        u.active.is_some() && u.car.now > SimTime::from_millis(4000)
    });
    assert!(cuts.next().is_none());
    assert_eq!(end.events_dropped, 0);
    assert!(events.windows(2).all(|w| w[0].timestamp < w[1].timestamp), "in order, and none twice");
    // Engine speed goes out every 10 ms, so a lost bunch would show.
    let engine: Vec<_> = events.iter().filter(|e| e.frame.id() == CanId::Standard(0x0C4)).collect();
    assert!(engine.len() > 350, "{}", engine.len());
    let gap = engine.windows(2).map(|w| w[1].timestamp - w[0].timestamp).max().unwrap();
    assert!(gap < Duration::from_millis(15), "{gap:?}");
}

/// What was on its way when the connection broke is sent again, once.
#[test]
fn frames_lost_on_the_way_are_sent_again() {
    let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
    let me = session.join("Me");
    session.handle(me, start(Play::Sandbox(MissionCar::Sparrow)));
    let run = |session: &mut Session| {
        for _ in 0..100 {
            session.step(Duration::from_millis(1), &mut Vec::new());
        }
    };
    let first = session.resume(me, None);
    run(&mut session);
    let arrived = session.update_over(me, first).unwrap();
    run(&mut session);
    let lost = session.update_over(me, first).unwrap();
    assert!(!arrived.events.is_empty() && !lost.events.is_empty());
    run(&mut session);

    let second = session.resume(me, Some(arrived.seen));
    assert!(session.update_over(me, first).is_none(), "the old connection takes nothing more");
    let again = session.update_over(me, second).unwrap();
    assert_eq!(again.events[..lost.events.len()], lost.events);
    assert!(again.events.len() > lost.events.len() && again.events_dropped == 0);

    // Confirmed frames aren't kept, whatever a client claims to have seen.
    session.confirm(me, u64::MAX);
    let third = session.resume(me, Some(0));
    let rest = session.update_over(me, third).unwrap();
    assert_eq!((rest.events.len() as u64, rest.events_dropped), (0, again.seen));

    // In the next game, nothing of the last one comes back or is missed.
    session.handle(me, start(Play::Sandbox(MissionCar::Merlin)));
    run(&mut session);
    let fourth = session.resume(me, Some(arrived.seen));
    let next = session.update_over(me, fourth).unwrap();
    assert!(!next.events.is_empty());
    assert_eq!(next.events_dropped, rest.events_dropped);
}

#[test]
fn a_lost_connection_comes_back() {
    let server = server(Config::default());
    let (ann, ben) = (join(&server, "Ann", "Red"), join(&server, "Ben", "Red"));
    ann.send(start(Play::Mission("a1-lights".into())));
    wait(&ann, "the mission", |u| u.mission.is_some());
    ann.send(Command::Drive(DriverInput { brake: 1.0, ..Default::default() }));
    let before = wait(&ann, "her in the seat", |u| u.seat.as_ref().is_some_and(|s| s.driver == Some(u.you)));

    server.cut();
    let began = Instant::now();
    while matches!(ann.status(), LinkStatus::Online { .. }) && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(matches!(ann.status(), LinkStatus::Lost { .. }));
    ann.send(Command::Hint(0)); // it isn't done later, when nobody expects it
    while !matches!(ann.status(), LinkStatus::Online { .. }) && began.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let after = wait(&ann, "the save again", |u| u.notebook.is_some());
    assert_eq!((after.you, after.run), (before.you, before.run), "the same client in the same game");
    assert!(after.mission.unwrap().hints[0].is_empty());
    let seat = after.seat.unwrap();
    assert!(seat.driver.is_none() && seat.input.brake == 0.0, "nobody holds the pedals");
    wait(&ben, "everybody", |u| u.clients.len() == 2 && u.clients.iter().all(|c| !c.away));
}

#[test]
fn leaving_says_so_and_the_game_waits() {
    let server = server(Config::default());
    let (ann, ben) = (join(&server, "Ann", "Red"), join(&server, "Ben", "Red"));
    ann.send(start(Play::Sandbox(MissionCar::Sparrow)));
    wait(&ben, "the sandbox", |u| u.active.is_some());
    drop(ann);
    wait(&ben, "her goodbye", |u| heard(u, "Ann left") && u.clients.len() == 1);
    let then = ben.update().car.now;
    drop(ben);
    let began = Instant::now();
    while server.connections() > 0 && began.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(1500));
    let cas = join(&server, "Cas", "Red");
    let now = cas.update();
    assert!(now.active.is_some(), "the game is still there");
    assert!(now.car.now - then < Duration::from_millis(1000), "and stood still meanwhile");
}

#[test]
fn places_and_teams_expire() {
    let soon = Duration::from_millis(300);
    let server = server(Config { keep_client: soon, keep_team: soon, ..Config::default() });
    let ann = join(&server, "Ann", "Red");
    ann.send(start(Play::Sandbox(MissionCar::Sparrow)));
    wait(&ann, "the sandbox", |u| u.active.is_some());
    drop(ann);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(join(&server, "Ann", "Red").update().play, Play::Nothing);
}

fn event_server(plan: Plan) -> (Server, Arc<Event>) {
    let event = Arc::new(Event::unsaved(plan));
    (server(Config { event: Some(Arc::clone(&event)), ..Config::default() }), event)
}

fn enter_with(server: &Server, name: &str, team: &str, code: &str) -> Result<NetLink, String> {
    let login = Login { server: server.addr().to_string(), name: name.into(), team: team.into(), code: code.into() };
    NetLink::connect(login, Vec::new())
}

/// From the event's code to the points, and back in from another computer.
#[test]
fn an_event_over_the_network() {
    let (server, event) = event_server(test_plan());
    assert!(enter_with(&server, "Ann", "Red", "").err().unwrap().contains("Test cup"));
    assert!(enter_with(&server, "Ann", "Red", "open sesame").err().unwrap().contains("complete"));
    let invitation = event.invitation();
    let wrong = invitation.replace("OPENSESAME", "WRONG");
    assert!(enter_with(&server, "Ann", "Red", &wrong).is_err());
    assert_eq!(event.players(), 0);

    let ann = enter_with(&server, "Ann", "Red", &invitation).unwrap();
    let info = ann.update().event.unwrap();
    assert_eq!((info.player.as_str(), info.phase, info.challenges.len()), ("Red", Phase::Open(None), 8));
    assert!(enter_with(&server, "Eve", "red", &invitation).err().unwrap().contains("already"));
    let ben = enter_with(&server, "Ben", "", &info.team_code).unwrap();
    assert!(matches!(ben.status(), LinkStatus::Online { team, .. } if team == "Red"));
    assert_eq!(event.players(), 1);

    // What a client would like doesn't matter.
    let mut progress = Progress { makes_seed: 5, ..Default::default() };
    progress.sheet.entry("c-papers".into()).or_default().solved = Some(1000);
    let play = Play::Mission("c-brake".into());
    ben.send(Command::Start(Start { city: 9.into(), seed: 3, traffic: 0, progress, play }));
    let playing = wait(&ann, "the challenge", |u| u.mission.is_some());
    assert_eq!(playing.city, City::default());
    ann.send(Command::Hint(0));
    ann.send(Command::Answer { objective: 0, answer: Answer::Text("7FF".into()) });
    wait(&ben, "the wait", |u| u.mission.as_ref().is_some_and(|m| m.wait > 0.0 && m.hints[0].len() == 1));
    let (_, ranking) = event.ranking();
    assert_eq!((ranking.len(), ranking[0].points), (1, 0));

    // Everybody leaves, and the server forgets the team's session, but not what it cost.
    drop((ann, ben));
    let again = Server::start(
        TcpListener::bind("127.0.0.1:0").unwrap(),
        Config { event: Some(Arc::clone(&event)), ..Config::default() },
    )
    .unwrap();
    let cas = enter_with(&again, "Cas", "", &info.team_code).unwrap();
    let kept = wait(&cas, "the save, with nothing started", |u| u.notebook.is_some()).notebook.unwrap().progress;
    assert_eq!((kept.sheet["c-brake"].wrong, kept.sheet["c-brake"].hints.clone()), (1, vec![1]));
    assert_eq!((kept.makes_seed, kept.sheet.len()), (0, 1));
    cas.send(start(Play::Mission("c-brake".into())));
    wait(&cas, "the wait again", |u| u.mission.as_ref().is_some_and(|m| m.wait > 0.0));
}

/// Somebody else answers at the server's address, with a key of their own.
#[test]
fn an_impostor_never_hears_the_code() {
    let (_server, event) = event_server(test_plan());
    let impostor = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = impostor.local_addr().unwrap();
    let heard = std::thread::spawn(move || {
        let (mut s, _) = impostor.accept().unwrap();
        greet(&mut s).unwrap();
        greeted(&mut s).unwrap();
        let (_, mut incoming) = secure::accept(&s, &secure::Keys::generate()).unwrap();
        let mut heard = Vec::new();
        let _ = incoming.read_to_end(&mut heard);
        heard
    });
    let login = Login { server: address.to_string(), name: "Ann".into(), team: "Red".into(), code: event.invitation() };
    assert!(NetLink::connect(login, Vec::new()).err().unwrap().contains("pretending"));
    assert!(heard.join().unwrap().is_empty());
}

#[test]
fn a_team_has_only_so_many_computers() {
    let (server, event) = event_server(Plan { computers: Some(1), ..test_plan() });
    let ann = enter_with(&server, "Ann", "Red", &event.invitation()).unwrap();
    let code = ann.login().code;
    assert!(enter_with(&server, "Ben", "", &code).err().unwrap().contains("(1)"));
    assert!(enter_with(&server, "Cas", "Blue", &event.invitation()).is_ok());
    drop(ann);
    let began = Instant::now();
    while enter_with(&server, "Ben", "", &code).is_err() {
        assert!(began.elapsed() < Duration::from_secs(5), "her place is free");
    }
}

#[test]
fn strangers_are_turned_away() {
    let server = server(Config { max_clients: 1, ..Config::default() });
    assert!(try_join(&server, " \n", "Red").err().unwrap().contains("name"));
    let _ann = join(&server, "Ann", "Red");
    assert!(try_join(&server, "Ben", "Red").err().unwrap().contains("full"));

    // Another version, other missions, a web browser.
    let hello = |version: u16, missions: u64| {
        let mut s = TcpStream::connect(server.addr()).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        assert_eq!(greeted(&mut s).unwrap(), Some(VERSION), "it says its version first");
        s.write_all(&MAGIC).unwrap();
        s.write_all(&version.to_le_bytes()).unwrap();
        let (mut out, mut incoming, _) = secure::connect(&s)?;
        let _ = write_message(
            &mut out,
            &Hello { missions, name: "Cas".into(), team: "Red".into(), code: String::new(), ticket: None, seen: 0 },
        );
        read_message::<ToClient>(&mut incoming, MAX_HELLO)
    };
    assert!(hello(VERSION + 1, Campaign::fingerprint()).is_err());
    assert!(matches!(hello(VERSION, 1), Ok(ToClient::Refused(why)) if why.contains("missions")));
    let mut browser = TcpStream::connect(server.addr()).unwrap();
    browser.write_all(b"GET / HTTP/1.1\r\nHost: pi\r\n\r\n").unwrap();
    let mut answer = Vec::new();
    let _ = browser.read_to_end(&mut answer);
    assert!(answer.len() <= 8);

    // And the other way round: something that isn't a server of ours.
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = other.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = other.accept().unwrap();
        let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
    });
    let login = Login { server: addr.to_string(), name: "Ann".into(), team: "Red".into(), code: String::new() };
    assert!(NetLink::connect(login, Vec::new()).err().unwrap().contains("isn't a HaCARs server"));
}

#[test]
fn addresses_get_the_usual_port() {
    for (typed, used) in [
        ("pi.local", "pi.local:7228"),
        (" 10.0.0.2:99 ", "10.0.0.2:99"),
        ("::1", "[::1]:7228"),
        ("[::1]", "[::1]:7228"),
        ("[::1]:99", "[::1]:99"),
    ] {
        assert_eq!(with_port(typed), used);
    }
}

fn job(rng: &mut SimRng) -> TxJob {
    let odd = |rng: &mut SimRng| [0, 1, 7, 64, 65, 511, 512, 65_535][rng.below(8) as usize];
    let mut def = SignalDef::big_endian("counter", odd(rng), 8);
    def.length = odd(rng) as u8;
    TxJob {
        frame: CanFrame::classic(CanId::Standard(rng.below(0x800) as u16), &[0xFF; 8]).unwrap(),
        period: [Duration::ZERO, Duration::from_nanos(1), Duration::MAX][rng.below(3) as usize],
        next_due: SimTime::from_nanos(u64::MAX),
        counter: (rng.below(2) == 0).then_some(AutoCounter { def, value: u64::MAX, step: u64::MAX }),
        checksum: (rng.below(2) == 0).then(|| can_core::ChecksumSpec {
            algorithm: can_core::ChecksumAlgorithm::CRC16_CCITT_FALSE,
            byte_index: [0, 7, 63, 64, usize::MAX][rng.below(5) as usize],
            data_id: Some(0xFFFF),
        }),
        auth: (rng.below(2) == 0).then(|| AutoAuth {
            spec: can_core::AuthSpec {
                first: [0, 8, 64, usize::MAX][rng.below(4) as usize],
                mac_len: [0, 4, 16, 17, usize::MAX][rng.below(5) as usize],
            },
            key: MacKey::new([7; 16]),
        }),
        sent: u64::MAX,
        serial: u32::MAX,
    }
}

/// Something that no window of the game would send.
fn nonsense(rng: &mut SimRng) -> Command {
    let odd_f = |rng: &mut SimRng| [0.0, -1.0, f64::NAN, f64::INFINITY, f64::MIN, 1e300][rng.below(6) as usize];
    let big = |rng: &mut SimRng| [0, 1, 2, 5, u32::MAX][rng.below(5) as usize];
    let signal = |rng: &mut SimRng| PlayerSignal {
        id: ["25F", "", "FFFFFFFFFF", "-1", "\u{1F697}"][rng.below(5) as usize].into(),
        start_bit: [0, 19, 511, 512, 65_535][rng.below(5) as usize],
        length: [0, 1, 64, 65, 255][rng.below(5) as usize],
        big_endian: rng.below(2) == 0,
        signed: rng.below(2) == 0,
        scale: odd_f(rng),
        offset: odd_f(rng),
        ..Default::default()
    };
    let (car, bus) = (big(rng), BusId([0, 1, 9, 255][rng.below(4) as usize]));
    let diag = |rng: &mut SimRng| {
        let ecu = [0, 1, 7, 8, 255][rng.below(5) as usize];
        match rng.below(6) {
            0 => DiagCommand::Request(Target::Ecu(ecu), vec![0x22; big(rng).min(5000) as usize]),
            1 => DiagCommand::Request(Target::Everyone, vec![0x10; big(rng).min(5000) as usize]),
            2 => DiagCommand::Scan(ecu, 255),
            3 => DiagCommand::UpdateCluster(ecu),
            4 => DiagCommand::KeepAlive(Some(Target::Ecu(ecu))),
            _ => DiagCommand::ClearLog,
        }
    };
    match rng.below(22) {
        0 => {
            let progress = Progress {
                signals: vec![signal(rng)],
                hints_used: [("a1-lights".to_string(), u32::MAX)].into(),
                makes_seed: u64::MAX,
                ..Default::default()
            };
            let play = match rng.below(5) {
                0 => Play::Nothing,
                1 => Play::Mission("no-such-mission".into()),
                2 => Play::Sandbox(MissionCar::Merlin),
                3 => Play::Mission("a1-lights".into()),
                _ => Play::Mission("a4-getaway".into()),
            };
            let number = [0, 1, u64::MAX][rng.below(3) as usize];
            let city = City::new(CityType::ALL[rng.below(CityType::ALL.len() as u64) as usize], number);
            Command::Start(Start { city, seed: u64::MAX, traffic: usize::MAX, progress, play })
        }
        1 => Command::Time(TimeCommand::SetSpeed(odd_f(rng))),
        2 => Command::Time([TimeCommand::Step, TimeCommand::Pause(false), TimeCommand::Faster][rng.below(3) as usize]),
        3 => Command::Drive(DriverInput {
            throttle: odd_f(rng),
            brake: odd_f(rng),
            steering_deg: odd_f(rng),
            selector: vehicle_sim::GearSelector::Drive,
            ..Default::default()
        }),
        4 => Command::Tap(big(rng)),
        5 => Command::Untap(big(rng)),
        6 => Command::View(big(rng)),
        7 => Command::ViewBus(bus),
        8 => Command::Transmit { car, bus, command: TxCommand::SendOnce(Box::new(job(rng))) },
        9 => Command::Transmit { car, bus, command: TxCommand::Start(Box::new(job(rng))) },
        10 => {
            let at = [Duration::ZERO, Duration::from_secs(1), Duration::MAX][rng.below(3) as usize];
            Command::Transmit { car, bus, command: TxCommand::Replay(vec![(at, job(rng).frame); 50]) }
        }
        11 | 12 => Command::Transmit { car, bus, command: TxCommand::Diag(diag(rng)) },
        13 => Command::Inject { car, bus, frames: vec![job(rng).frame; 5000] },
        14 => Command::Answer { objective: big(rng) as usize, answer: Answer::Signal(signal(rng)) },
        15 => Command::Answer { objective: big(rng) as usize, answer: Answer::Text("9".repeat(400)) },
        16 => Command::Hint(big(rng) as usize),
        17 => Command::KeepSignal(signal(rng)),
        18 => Command::TakeWheel(rng.below(4) as u32),
        19 => Command::LeaveSeat,
        20 => {
            let at = |rng: &mut SimRng| SimTime::from_nanos([0, 1, u64::MAX][rng.below(3) as usize]);
            let frames = (0..50).map(|_| (at(rng), job(rng).frame)).collect();
            Command::Transmit { car, bus, command: TxCommand::Script(frames) }
        }
        _ => Command::NoteTap(car, TapNote { name: "x".repeat(big(rng).min(300) as usize), note: String::new() }),
    }
}

/// Whatever is asked for, nothing panics and nothing grows without end. Every update
/// must also survive the way to the client and back.
#[test]
fn nonsense_does_no_harm() {
    for seed in 0..6 {
        let mut rng = SimRng::new(seed);
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), seed, 5);
        let me = session.join("Me");
        let mut out = Vec::new();
        for _ in 0..1500 {
            let mut bytes = postcard::to_stdvec(&nonsense(&mut rng)).unwrap();
            if rng.below(3) == 0 && !bytes.is_empty() {
                let i = rng.below(bytes.len() as u64) as usize;
                bytes[i] = rng.below(256) as u8;
            }
            let Ok(mut command) = postcard::from_bytes::<Command>(&bytes) else { continue };
            if check(&mut command).is_err() {
                continue;
            }
            session.handle(me, command);
            for _ in 0..3 {
                session.step(Duration::from_millis(1), &mut out);
            }
            session.tick(Duration::from_millis(10));
            out.clear();
            let update = session.update(me).unwrap();
            let bytes = postcard::to_stdvec(&update).unwrap();
            assert!(bytes.len() < 4 << 20, "{} bytes", bytes.len());
            let back: Update = postcard::from_bytes(&bytes).unwrap();
            assert_eq!(postcard::to_stdvec(&back).unwrap(), bytes);
        }
    }
}

/// Random bytes get an answer of "no", and the server goes on.
#[test]
fn noise_does_no_harm() {
    let server = server(Config::default());
    let mut rng = SimRng::new(1);
    for round in 0..40 {
        let mut s = TcpStream::connect(server.addr()).unwrap();
        greet(&mut s).unwrap();
        // Some of the noise is encrypted properly.
        let mut sealed = None;
        if round % 2 == 0 {
            let hello = Hello {
                missions: Campaign::fingerprint(),
                name: "Eve".into(),
                team: "Eve".into(),
                code: String::new(),
                ticket: None,
                seen: 0,
            };
            assert_eq!(greeted(&mut s).unwrap(), Some(VERSION));
            let (mut out, incoming, _) = secure::connect(&s).unwrap();
            write_message(&mut out, &hello).unwrap();
            sealed = (round % 4 == 0).then_some((out, incoming));
        }
        let mut write = |bytes: &[u8]| match &mut sealed {
            Some((out, _)) => out.write_all(bytes),
            None => s.write_all(bytes),
        };
        let noise: Vec<u8> = (0..rng.below(400)).map(|_| rng.below(256) as u8).collect();
        let _ = write(&noise);
        if round % 5 == 0 {
            let _ = write(&u32::MAX.to_le_bytes());
        }
    }
    let ann = join(&server, "Ann", "Red");
    ann.send(start(Play::Sandbox(MissionCar::Sparrow)));
    wait(&ann, "a game", |u| u.active.is_some());
    let began = Instant::now();
    while server.connections() > 1 && began.elapsed() < Duration::from_secs(8) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(server.connections(), 1, "nobody lingers");
}

#[test]
fn frames_from_real_tools_get_in() {
    let server = server(Config::default());
    let link = join(&server, "Ann", "Red");
    link.send(start(Play::Sandbox(MissionCar::Sparrow)));
    let first = wait(&link, "the car", |u| u.active.is_some());
    let frame = CanFrame::classic(CanId::Standard(0x123), &[1, 2, 3]).unwrap();
    link.send(Command::Inject { car: first.active.unwrap(), bus: BusId(0), frames: vec![frame; 3] });
    let mut seen = 0;
    wait(&link, "the frames", |u| {
        seen += u.events.iter().filter(|(_, e)| e.frame == frame && e.origin == NodeId::EXTERNAL).count();
        seen == 3
    });
}

/// How much a client is sent: `cargo test -p hacars_world bandwidth -- --ignored --nocapture`.
#[test]
#[ignore]
fn bandwidth() {
    let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 40);
    let me = session.join("Me");
    let Command::Start(begin) = start(Play::Sandbox(MissionCar::Merlin)) else { unreachable!() };
    session.handle(me, Command::Start(Start { traffic: 40, ..begin }));
    let mut out = Vec::new();
    // As the server sends it, with the cars apart.
    let mut known = super::cars::Known::default();
    for taps in 1..=6 {
        let ids: Vec<_> = session.world.cars().iter().filter(|c| !c.tapped()).map(|c| c.id).collect();
        if taps > 1 {
            session.handle(me, Command::Tap(ids[0]));
        }
        let (mut bytes, mut frames) = (0, 0);
        let began = Instant::now();
        for _ in 0..30 {
            for _ in 0..33 {
                session.step(Duration::from_millis(1), &mut out);
            }
            out.clear();
            let update = session.update(me).unwrap();
            frames += update.events.len();
            bytes += postcard::to_stdvec(&known.pack(update)).unwrap().len();
        }
        println!("{taps} taps: {} kB/s, {frames} frames/s, {:?} of work", bytes / 1000, began.elapsed());
    }
}

/// Real tools on the client's computer, with the world on a server. Needs vcan0 and
/// can-utils: `cargo test -p hacars_world client_vcan -- --ignored --nocapture`.
#[test]
#[ignore]
fn client_vcan() {
    let server = server(Config::default());
    let login =
        Login { server: server.addr().to_string(), name: "Ann".into(), team: "Red".into(), code: String::new() };
    let link = NetLink::connect(login, vec!["vcan0".into()]).unwrap();
    link.send(start(Play::Mission("a1-lights".into())));
    wait(&link, "the car", |u| u.active.is_some());
    let mut tool = can_bridge::SocketCanBridge::open("vcan0").expect("vcan0 is up");
    let mut cangen = std::process::Command::new("cangen")
        .args(["vcan0", "-I", "25F", "-L", "8", "-D", "0000010000000000", "-g", "2", "-n", "1000"])
        .spawn()
        .expect("cangen (can-utils) is installed");
    let (mut engine, mut injected) = (Vec::new(), 0);
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(4) {
        while let Some(frame) = tool.try_recv().unwrap() {
            if frame.id() == CanId::Standard(0x0C4) {
                engine.push(Instant::now());
            }
        }
        injected += link.update().events.iter().filter(|(_, e)| e.origin == NodeId::EXTERNAL).count();
        std::thread::sleep(Duration::from_micros(200));
    }
    cangen.wait().unwrap();
    let mut gaps: Vec<f64> = engine.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect();
    gaps.sort_by(f64::total_cmp);
    let at = |part: f64| gaps[(gaps.len() as f64 * part) as usize];
    println!(
        "{injected} injected; {} engine frames, gaps 5% {:.1} / median {:.1} / 95% {:.1} ms",
        engine.len(),
        at(0.05),
        at(0.5),
        at(0.95)
    );
    assert_eq!(injected, 1000);
    assert!(engine.len() > 380 && at(0.05) > 6.0 && at(0.95) < 14.0, "10 ms apart, as on the bus");
}

/// Two teams on one server find each other, and are in the same city.
#[test]
fn two_teams_play_a_heist() {
    use crate::heist::{Opponent, Stage, Status};
    let server = server(Config::default());
    let (ann, ben) = (join(&server, "Ann", "Red"), join(&server, "Ben", "Blue"));
    let at = |link: &NetLink, stage: Stage| {
        wait(link, "the next stage", |u| u.heist.as_ref().is_some_and(|h| h.stage == stage) && u.active.is_some())
    };
    ann.send(start(Play::Heist(Opponent::Team)));
    let waiting = at(&ann, Stage::Waiting);
    let van = waiting.heist.unwrap().us.van;
    assert!(waiting.seat.is_some_and(|s| s.car == van) && waiting.city.lots);
    ben.send(start(Play::Heist(Opponent::Team)));
    let (a, b) = (at(&ann, Stage::Running), at(&ben, Stage::Running));
    let (h, g) = (a.heist.unwrap(), b.heist.clone().unwrap());
    assert_eq!((h.them.unwrap().name.as_str(), g.them.unwrap().name.as_str()), ("Blue", "Red"));
    assert_eq!((a.city, h.targets.len()), (b.city, g.targets.len()));
    assert!(h.us.van != g.us.van && g.targets.iter().all(|t| t.status == Status::Parked));
    // One drives, and the other sees it.
    let place = |u: &Update| u.cars.iter().find(|c| c.id == van).map(|c| (c.x, c.y)).unwrap();
    let from = place(&b);
    let go =
        DriverInput { throttle: 0.5, selector: vehicle_sim::GearSelector::Drive, steers: true, ..Default::default() };
    ann.send(Command::Drive(go));
    wait(&ben, "their van to move", |u| {
        let at = place(u);
        (at.0 - from.0).hypot(at.1 - from.1) > 3.0
    });
    // Nobody stops the clock.
    ann.send(Command::Time(TimeCommand::Pause(true)));
    let refused = wait(&ann, "a refusal", |u| u.news.iter().any(|n| matches!(n, News::Refused(_))));
    assert!(!refused.control.paused);
    // Whoever leaves gives up.
    ann.send(start(Play::Nothing));
    wait(&ben, "them to go", |u| u.heist.as_ref().is_some_and(|h| h.them.as_ref().is_some_and(|t| t.gone)));
    assert!(!wait(&ann, "the title", |u| u.play == Play::Nothing).city.lots);
}
