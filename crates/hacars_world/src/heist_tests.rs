//! Heists, played without anybody watching. Cars are carried to where they should be, but what's
//! done to them goes over their buses.

use can_core::CanId;
use vehicle_sim::GearSelector;
use vehicle_sim::assistant::Order;
use vehicle_sim::lockout::{LOCK, UNMOVED};

use super::*;
use crate::sim::cities::CityType;

const MS: Duration = Duration::from_millis(1);
const ANN: ClientId = ClientId(1);
const BEN: ClientId = ClientId(1);

fn rules() -> Rules {
    Rules { secs: 600, sweep_secs: 2, ..Rules::default() }
}

/// Two teams, in the middle of it.
fn game(seed: u64) -> (Seat, Seat) {
    let game = Match::new(rules(), Opponent::Team, "Red", City::from(1), seed);
    let game = Arc::new(Mutex::new(game));
    let (red, blue) = (Seat { game: Arc::clone(&game), us: 0 }, Seat { game, us: 1 });
    red.board(ANN);
    {
        let mut g = lock(&red.game);
        g.add_side("Blue");
        g.begin();
    }
    blue.board(BEN);
    (red, blue)
}

/// Both sessions go on for `ms`. Returns what each of them heard.
fn run(red: &Seat, blue: &Seat, ms: u32) -> [Vec<(CarId, BusEvent)>; 2] {
    let mut heard = [Vec::new(), Vec::new()];
    for _ in 0..ms {
        red.step(MS, &mut heard[0]);
        blue.step(MS, &mut heard[1]);
    }
    heard
}

/// Carries a vehicle next to another.
fn carry(seat: &Seat, car: CarId, to: CarId) {
    let mut g = lock(&seat.game);
    let at = g.world.pose_of(to).unwrap();
    let f = at.forward();
    let manned = g.occupied(car);
    g.world.put(car, Pose2::new(at.x + 9.0 * f.0, at.y + 9.0 * f.1, at.heading));
    g.world.man(car, manned);
}

fn target(seat: &Seat, kind: LockoutKind) -> CarId {
    lock(&seat.game).targets.iter().find(|t| t.kind == kind && t.holder.is_none()).unwrap().car
}

fn status(seat: &Seat, car: CarId) -> TargetInfo {
    let info = lock(&seat.game).info(seat.us, ANN);
    *info.targets.iter().find(|t| t.car == car).unwrap()
}

/// Sends a frame on the bus the boxes are on, as a team's tools would.
fn send(seat: &Seat, car: CarId, frame: CanFrame) {
    let bus = lock(&seat.game).world.car(car).unwrap().full().unwrap().vehicle.lockout_bus();
    seat.inject(car, bus, [frame]);
}

/// The frame that would release the lockout now, and the one that locks it.
fn keys(seat: &Seat, car: CarId) -> (Option<CanFrame>, CanFrame) {
    let g = lock(&seat.game);
    let lockout = g.world.car(car).unwrap().full().unwrap().vehicle.lockout().unwrap();
    let id = lockout.ids()[1];
    let frame = |data: &[u8]| CanFrame::classic(id, data).unwrap();
    (lockout.answer().map(|a| frame(&a)), frame(&LOCK))
}

/// Goes on for `ms` while a team answers whatever the lockout asks.
fn run_with_key(red: &Seat, blue: &Seat, by: &Seat, car: CarId, ms: u32) {
    for _ in 0..ms / 20 {
        if let (Some(answer), _) = keys(by, car) {
            send(by, car, answer);
        }
        run(red, blue, 20);
    }
}

fn go() -> DriverInput {
    DriverInput { start: true, selector: GearSelector::Drive, throttle: 0.6, steers: true, ..DriverInput::default() }
}

/// Red gets into a car and starts it.
fn steal(red: &Seat, blue: &Seat, car: CarId) {
    carry(red, red.van(), car);
    red.tap(car).unwrap();
    run_with_key(red, blue, red, car, 1500);
    red.get_in(ANN, car).unwrap();
    red.drive(ANN, DriverInput { start: true, ..DriverInput::default() });
    run_with_key(red, blue, red, car, 100);
    assert!(lock(&red.game).world.running(car));
}

fn speed(seat: &Seat, car: CarId) -> f64 {
    lock(&seat.game).world.speed_of(car)
}

#[test]
fn the_rules_make_sense() {
    let rules = Rules::default();
    assert!(rules.locks.windows(2).all(|l| l[0].points < l[1].points), "harder is worth more");
    assert!(Rules::parse(&RULES.replace("taps: 3", "taps: 9")).is_err());
    assert!(Rules::parse(&RULES.replace("reach: 15.0", "reach: 1.0")).is_err());
}

#[test]
fn every_city_has_room_for_all_the_cars() {
    for kind in CityType::ALL {
        let game = Match::new(Rules::default(), Opponent::Team, "Red", City::new(kind, 3), 7);
        let wanted: usize = game.rules.locks.iter().map(|l| l.cars).sum();
        assert_eq!(game.targets.len(), wanted, "{kind:?}");
        let mut names = std::collections::BTreeSet::new();
        for t in &game.targets {
            assert!(!game.world.car(t.car).unwrap().tapped());
            let base = |i: usize| {
                let at = game.world.pose_of(t.car).unwrap();
                game.world.net.lots[i].holds(at.x, at.y, 5.0)
            };
            assert!(!base(0) && !base(1));
            names.insert(t.fitted.lockout);
        }
        assert_eq!(names.len(), wanted, "every one has secrets of its own");
    }
}

/// The parked cars stay where they are, and don't hold up the traffic.
#[test]
fn traffic_goes_past_the_parked_cars() {
    let (red, blue) = game(3);
    let places = |g: &Match| g.targets.iter().map(|t| g.world.pose_of(t.car).unwrap()).collect::<Vec<_>>();
    let before = places(&lock(&red.game));
    let ours: Vec<CarId> = {
        let g = lock(&red.game);
        g.targets.iter().map(|t| t.car).chain(g.vans.clone()).collect()
    };
    let (mut all, mut moving) = (0, 0);
    for _ in 0..120 {
        run(&red, &blue, 500);
        let views = lock(&red.game).world.views();
        for car in views.iter().filter(|c| !ours.contains(&c.id)) {
            all += 1;
            moving += u32::from(car.speed_kph > 10.0);
        }
    }
    for (a, b) in before.iter().zip(places(&lock(&red.game))) {
        assert!(a.distance(&b) < 0.01, "somebody ran into it");
    }
    // Without them it's 57 %. The others wait at lights.
    let share = f64::from(moving) / f64::from(all);
    assert!(share > 0.4, "{share:.2} are moving");
}

#[test]
fn a_car_is_tapped_opened_and_brought_home() {
    for kind in [LockoutKind::Code, LockoutKind::Question, LockoutKind::Batch, LockoutKind::Serial, LockoutKind::Relay]
    {
        let (red, blue) = game(11);
        let car = target(&red, kind);
        assert!(red.tap(car).unwrap_err().contains("closer"));
        carry(&red, red.van(), car);
        red.tap(car).unwrap();
        assert!(red.get_in(ANN, car).unwrap_err().contains("lockout"));
        let [heard, others] = run(&red, &blue, 200);
        assert!(heard.iter().any(|(id, _)| *id == car) && !others.iter().any(|(id, _)| *id == car));
        // It's theirs until they give it up.
        carry(&blue, blue.van(), car);
        assert!(blue.tap(car).unwrap_err().contains("already"));
        red.untap(car).unwrap();
        run(&red, &blue, 50);
        assert!(!lock(&red.game).world.car(car).unwrap().tapped());
        steal(&red, &blue, car);
        assert_eq!(status(&blue, car).status, Status::Taken { ours: false });
        // Home.
        let base = lock(&red.game).world.net.lots[0].at;
        lock(&red.game).world.put(car, base);
        lock(&red.game).world.man(car, true);
        red.drive(ANN, DriverInput::default());
        run(&red, &blue, 100);
        assert_eq!(status(&red, car).status, Status::Home { ours: true });
        let points = status(&red, car).points;
        let info = lock(&red.game).info(0, ANN);
        assert_eq!((info.us.score, info.taps), (points, 0));
        let (van, seat) = (red.van(), lock(&red.game).seat_of(0, ANN));
        assert_eq!(seat, Some(van), "back to the van");
        assert!(red.take_news().contains(&News::Solved));
        assert!(blue.tap(car).is_err() && red.tap(car).is_err());
    }
}

/// From a stall, over the street and along the lane, without anybody carrying anything.
#[test]
fn the_van_can_be_driven_out_of_its_base() {
    for seed in 1..6 {
        let (red, blue) = game(seed);
        let van = red.van();
        let from = lock(&red.game).world.pose_of(van).unwrap();
        red.drive(ANN, DriverInput { throttle: 0.3, start: false, ..go() });
        while lock(&red.game).world.pose_of(van).unwrap().distance(&from) < 11.0 {
            run(&red, &blue, 20);
            assert!(lock(&red.game).world.now() < SimTime::from_millis(20_000), "seed {seed}: it's stuck");
        }
        red.drive(ANN, DriverInput { throttle: 0.3, steers: false, start: false, ..go() });
        run(&red, &blue, 6000);
        assert!(speed(&red, van) > 2.0, "seed {seed}");
    }
}

#[test]
fn a_thief_can_be_locked_out() {
    let (red, blue) = game(5);
    let car = target(&red, LockoutKind::Question);
    steal(&red, &blue, car);
    carry(&blue, blue.van(), car);
    blue.tap(car).unwrap();
    red.drive(ANN, go());
    run(&red, &blue, UNMOVED.as_millis() as u32 / 10);
    let (_, lock_it) = keys(&blue, car);
    send(&blue, car, lock_it);
    run(&red, &blue, 50);
    assert!(lock(&red.game).world.running(car), "not right after it was opened");
    // A crash into something doesn't matter here: only the engine does.
    run(&red, &blue, UNMOVED.as_millis() as u32);
    send(&blue, car, lock_it);
    let [heard, _] = run(&red, &blue, 50);
    assert!(!lock(&red.game).world.running(car));
    // They can see the frame, but not that it's a player's.
    let seen = heard.iter().find(|(id, e)| *id == car && e.frame == lock_it).unwrap();
    assert_eq!(seen.1.origin, NodeId(0));
    // And open it again.
    run_with_key(&red, &blue, &red, car, 1000);
    assert!(lock(&red.game).world.running(car));
}

#[test]
fn a_thief_can_be_steered_until_they_search_the_car() {
    let (red, blue) = game(6);
    let car = target(&red, LockoutKind::Code);
    steal(&red, &blue, car);
    // Somewhere with room.
    let lane = longest_lane(&red);
    let open = lock(&red.game).world.net.lane(lane).path.pose_at(20.0);
    lock(&red.game).world.put(car, open);
    lock(&red.game).world.man(car, true);
    carry(&blue, blue.van(), car);
    blue.tap(car).unwrap();
    let order = |what: Order| {
        let g = lock(&blue.game);
        let assistant = g.world.car(car).unwrap().full().unwrap().vehicle.assistant().unwrap();
        (assistant.id(), assistant.order(&what))
    };
    let state = || lock(&red.game).world.car(car).unwrap().full().unwrap().vehicle.state().clone();
    let obey = |frame: CanFrame, ms: u32| {
        for _ in 0..ms / 50 {
            send(&blue, car, frame);
            run(&red, &blue, 50);
        }
    };
    red.drive(ANN, DriverInput { selector: GearSelector::Drive, steers: true, ..DriverInput::default() });
    run(&red, &blue, 100);
    let (_, frame) = order(Order { throttle: 0.5, steering_deg: 40.0, brake: 0.0 });
    obey(frame, 600);
    assert!(state().throttle > 0.4 && state().steering_deg > 20.0, "{:?}", state());
    // The driver's foot is stronger.
    red.drive(ANN, DriverInput { selector: GearSelector::Drive, steers: true, brake: 0.9, ..DriverInput::default() });
    obey(frame, 3000);
    assert!(state().throttle < 0.1 && speed(&red, car) < STANDS);
    // Then they look for the tap.
    red.command(ANN, HeistCommand::Sweep).unwrap();
    run(&red, &blue, 1000);
    assert!(lock(&red.game).info(0, ANN).sweep.is_some_and(|left| left < 1.5));
    run(&red, &blue, 1200);
    assert!(!lock(&blue.game).hears(1, car));
    let told = |n: &[News], what: &str| n.iter().any(|n| matches!(n, News::Teammate(t) if t.contains(what)));
    assert!(told(&red.take_news(), "threw it out") && told(&blue.take_news(), "found your tap"));
    red.drive(ANN, DriverInput { selector: GearSelector::Drive, steers: true, ..DriverInput::default() });
    blue.inject(car, BusId(0), [frame]);
    run(&red, &blue, 200);
    assert!(state().throttle < 0.1);
}

/// The longest lane at street level.
fn longest_lane(seat: &Seat) -> usize {
    let g = lock(&seat.game);
    let net = &g.world.net;
    let streets = net.lanes.iter().enumerate().filter(|(_, l)| net.roads[l.road].kind == RoadKind::Street);
    streets.max_by(|a, b| a.1.path.length().total_cmp(&b.1.path.length())).unwrap().0
}

/// What the assistant does shows on the bus in the format it takes orders in, so it can be found.
#[test]
fn the_assistant_can_be_overheard() {
    let (red, blue) = game(8);
    let car = target(&red, LockoutKind::Code);
    steal(&red, &blue, car);
    let says = lock(&red.game).world.car(car).unwrap().full().unwrap().vehicle.assistant().unwrap().id();
    let [heard, _] = run(&red, &blue, 1000);
    let n = heard.iter().filter(|(id, e)| *id == car && e.frame.id() == says).count();
    assert!((18..=22).contains(&n), "{n}");
    assert!(matches!(says, CanId::Standard(_)));
}

#[test]
fn an_abandoned_car_is_anybodys_again() {
    let (red, blue) = game(9);
    let car = target(&red, LockoutKind::Question);
    steal(&red, &blue, car);
    red.get_in(ANN, red.van()).unwrap();
    assert!(!lock(&red.game).occupied(car));
    // It's still open, and whoever has a tap on it can take it.
    carry(&blue, blue.van(), car);
    blue.tap(car).unwrap();
    blue.get_in(BEN, car).unwrap();
    assert_eq!(status(&red, car).status, Status::Taken { ours: false });
    assert!(red.get_in(ANN, car).unwrap_err().contains("Somebody"));
    // When nobody listens any more it locks itself.
    blue.get_out(BEN);
    blue.untap(car).unwrap();
    red.untap(car).unwrap();
    run(&red, &blue, 50);
    assert_eq!(status(&red, car).status, Status::Parked);
    assert!(!lock(&red.game).world.running(car));
}

#[test]
fn nobody_gets_what_isnt_theirs() {
    let (red, blue) = game(12);
    assert!(red.tap(blue.van()).is_err() && red.get_in(ANN, blue.van()).is_err());
    let theirs = |g: &Match| g.targets.iter().map(|t| t.car).chain(g.vans.clone()).collect::<Vec<_>>();
    let known = theirs(&lock(&red.game));
    let other = lock(&red.game).world.cars().iter().map(|c| c.id).find(|c| !known.contains(c)).unwrap();
    assert!(red.tap(other).is_err());
    // Taps are limited.
    let cars: Vec<CarId> = lock(&red.game).targets.iter().map(|t| t.car).collect();
    for (i, &car) in cars.iter().take(4).enumerate() {
        carry(&red, red.van(), car);
        assert_eq!(red.tap(car).is_ok(), i < 3);
    }
    // No bus of a car without a tap.
    assert!(blue.transmit(cars[0], BusId(0), |_, _| ()).is_none());
    assert_eq!(blue.view_of(Some(cars[0]), &HashMap::new()).map(|v| v.0), Some(blue.van()));
}

/// Nothing tells one team what the other is up to, nor what opens a car.
#[test]
fn updates_keep_the_secrets() {
    let (red, blue) = game(13);
    let car = target(&red, LockoutKind::Batch);
    let seen = |seat: &Seat| {
        let view = seat.view_of(None, &HashMap::new());
        let v = seat.view(BEN, view);
        // (Their van and its place are different after a while, but that's to be seen.)
        let one = v.cars.into_iter().find(|c| c.id == car).unwrap();
        let info = v.info.targets.iter().find(|t| t.car == car).copied();
        (format!("{one:?}"), info.unwrap())
    };
    let before = seen(&blue);
    carry(&red, red.van(), car);
    red.tap(car).unwrap();
    run(&red, &blue, 500);
    assert_eq!(seen(&blue), before);
    assert!(status(&red, car).tapped && !status(&blue, car).tapped);
    let g = lock(&red.game);
    let text = format!("{:?}", g.info(1, BEN));
    for t in &g.targets {
        for secret in [t.fitted.lockout, t.fitted.assistant] {
            assert!(!text.contains(&secret.to_string()));
        }
    }
}

/// The world goes as fast as the clock of one, not of both together.
#[test]
fn two_sessions_make_one_time() {
    let (red, blue) = game(14);
    let now = || lock(&red.game).world.now();
    let began = now();
    run(&red, &blue, 500);
    assert_eq!(now() - began, Duration::from_millis(500));
    // One that was away doesn't make it wait, nor hurry.
    let mut out = Vec::new();
    (0..1000).for_each(|_| red.step(MS, &mut out));
    assert_eq!(now() - began, Duration::from_millis(1500));
    run(&red, &blue, 500);
    let took = (now() - began).as_millis();
    assert!((2000..=2020).contains(&took), "{took}");
}

#[test]
fn it_ends_with_the_time() {
    let mut short = rules();
    short.secs = 10;
    let lobby = Lobby::new(short);
    let red = lobby.enter("Red", City::from(1));
    red.board(ANN);
    let blue = lobby.enter("Blue", City::from(2));
    assert_eq!((red.city(), red.us, blue.us), (blue.city(), 0, 1));
    lock(&red.game).sides[1].score = 5;
    run(&red, &blue, 10_100);
    assert_eq!(lock(&red.game).info(0, ANN).result, Some(Outcome::Lost));
    assert_eq!(lock(&red.game).info(1, BEN).result, Some(Outcome::Won));
    // The next one doesn't meet somebody who has gone.
    let third = lobby.enter("Green", City::from(1));
    drop(third);
    let fourth = lobby.enter("White", City::from(1));
    assert_eq!(lock(&fourth.game).stage, Stage::Waiting);
    // And whoever practises has only the clock.
    let alone = lobby.practice("Grey", City::from(1));
    let info = lock(&alone.game).info(0, ANN);
    assert!(info.stage == Stage::Running && info.them.is_none() && info.left == Some(10));
}
