//! A heist: two teams in the same city, after the same parked cars.
//!
//! Every parked car has an ignition lockout and is of a make of its own, so what one of them
//! taught doesn't open the next. A team drives up to one in its van, taps it, defeats the
//! lockout, gets in, and drives it to its own base. There it's worth the more, the harder its
//! lockout was.
//!
//! Whoever drives a car home can be stopped. The other team may tap it too, once they've got
//! close: then they can tell the lockout to lock again
//! ([`LOCK`](vehicle_sim::lockout::LOCK)), or give orders to its parking
//! [`assistant`](vehicle_sim::assistant). Against that it helps to stop for a moment and
//! search the car ([`HeistCommand::Sweep`]).
//!
//! Unlike everything else in the game, a heist has one [`World`] for two sessions: a [`Match`].
//! Each session has a [`Seat`] in it. Both their threads ask it for time, and the world goes as
//! far as the one that's ahead. A session gets only the traffic of its own team's taps, and
//! never learns what the other has tapped, or what it sends. Its lock is always taken after
//! that of a session.

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, NodeId, SimTime};
use serde::{Deserialize, Serialize};
use vehicle_sim::rng::SimRng;
use vehicle_sim::{DriverInput, LockoutKind, Make};

use crate::event::random;
use crate::link::{ClientId, News, TapInfo};
use crate::sim::cities::City;
use crate::sim::geom::Pose2;
use crate::sim::lots::STALLS;
use crate::sim::roads::{CURB_OFFSET, RoadKind, RoadNetwork};
use crate::sim::transmit::Transmitter;
use crate::sim::world::crew::Fitted;
use crate::sim::world::{Body, CarId, CarLook, CarSnapshot, CarView, World};

const RULES: &str = include_str!("../missions/heist-rules.ron");
/// Cars in the traffic.
const TRAFFIC: usize = 35;
/// A session that's further behind than this doesn't catch up.
const SLACK: Duration = Duration::from_millis(20);
/// How often to look at who has arrived where.
const LOOK_EVERY: Duration = Duration::from_millis(20);
/// Frames kept for a team whose session doesn't fetch them.
const MAX_QUEUE: usize = 100_000;
/// Frames from real tools that may wait for their turn.
const MAX_EXTERNAL: usize = 1000;
/// Up to this speed (m/s) a car counts as standing, and can be got out of.
const STANDS: f64 = 0.3;
const SLOW: f64 = 1.5;
/// How far apart parked cars are at least, and how far from a base.
const APART: f64 = 14.0;
const FROM_BASE: f64 = 70.0;
/// The van's place at the base.
const VAN_STALL: usize = 0;

/// How many cars have a kind of lockout, and what one is worth.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct LockRule {
    pub kind: LockoutKind,
    pub cars: usize,
    pub points: u32,
}

/// The numbers, which an organizer can change.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Rules {
    pub secs: u64,
    pub reach: f64,
    pub taps: usize,
    pub sweep_secs: u64,
    pub locks: Vec<LockRule>,
}

impl Default for Rules {
    fn default() -> Self {
        Self::parse(RULES).unwrap_or_else(|e| panic!("the built-in rules are broken: {e}"))
    }
}

impl Rules {
    pub fn parse(text: &str) -> Result<Self, String> {
        let rules: Self = ron::from_str(text).map_err(|e| e.to_string())?;
        let cars = rules.locks.iter().map(|l| l.cars).fold(0, usize::saturating_add);
        let within = |what: &str, ok: bool, least: u64, most: u64| {
            if ok { Ok(()) } else { Err(format!("{what} has to be between {least} and {most}")) }
        };
        within("secs", (10..=24 * 3600).contains(&rules.secs), 10, 24 * 3600)?;
        within("reach", (5.0..=100.0).contains(&rules.reach), 5, 100)?;
        within("taps", (1..=5).contains(&rules.taps), 1, 5)?;
        within("sweep_secs", (1..=60).contains(&rules.sweep_secs), 1, 60)?;
        within("the number of cars", (1..=30).contains(&cars), 1, 30)?;
        Ok(rules)
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The rules for practising in a game without a server: the file named in `HACARS_HEIST`, or
/// the usual ones.
pub fn practice_rules() -> Result<Rules, String> {
    std::env::var_os("HACARS_HEIST").map_or_else(|| Ok(Rules::default()), |file| Rules::open(file.as_ref()))
}

/// Who to play against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Opponent {
    /// Nobody, only the clock.
    Practice,
    /// The next team on this server that wants to.
    Team,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// There's no other team yet. One can drive about already.
    Waiting,
    Running,
    Over,
}

/// What a client can ask for in a heist, besides taps and wheels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HeistCommand {
    /// Search the car one sits in for the other team's tap.
    Sweep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Won,
    Lost,
    Draw,
}

/// Where one of the cars to steal has got to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    /// Nobody has got into it, or whoever did has given it up.
    Parked,
    /// The team that drove it last. `ours` is from the view of whoever is told.
    Taken {
        ours: bool,
    },
    Home {
        ours: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TargetInfo {
    pub car: CarId,
    pub kind: LockoutKind,
    pub points: u32,
    pub status: Status,
    /// One of our vehicles is close enough.
    pub near: bool,
    /// We have a tap on it, and then whether its lockout lets the engine start.
    pub tapped: bool,
    pub released: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamInfo {
    pub name: String,
    pub score: u32,
    /// Which of the city's car parks is its base.
    pub base: usize,
    pub van: CarId,
    /// It has given up, or lost its connection for good.
    pub gone: bool,
}

/// Everything a team gets to know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HeistInfo {
    pub stage: Stage,
    pub against: Opponent,
    /// Seconds left.
    pub left: Option<u32>,
    pub us: TeamInfo,
    pub them: Option<TeamInfo>,
    pub targets: Vec<TargetInfo>,
    pub taps: usize,
    pub max_taps: usize,
    pub reach: f64,
    /// How much longer the search of the car this client sits in takes, in seconds.
    pub sweep: Option<f32>,
    pub result: Option<Outcome>,
}

struct Side {
    team: String,
    gone: bool,
    /// Who sits in which car.
    seats: Vec<(ClientId, CarId)>,
    /// The cars it has tapped, without its van.
    taps: Vec<CarId>,
    score: u32,
    /// When it last scored. With the same points, the earlier one wins.
    scored_at: Option<SimTime>,
    /// How far its session wants the world to be.
    asked: SimTime,
    queue: VecDeque<(CarId, BusEvent)>,
    news: Vec<News>,
}

struct Target {
    car: CarId,
    name: String,
    kind: LockoutKind,
    points: u32,
    fitted: Fitted,
    /// The team that drove it last.
    holder: Option<usize>,
    /// The team that brought it home.
    home: Option<usize>,
}

/// One game of two teams, or of one that practises.
struct Match {
    rules: Rules,
    against: Opponent,
    city: City,
    world: World,
    stage: Stage,
    ends: Option<SimTime>,
    sides: Vec<Side>,
    vans: Vec<CarId>,
    targets: Vec<Target>,
    /// The cars being searched, by which team, and since when.
    sweeps: Vec<(CarId, usize, SimTime)>,
    looked: SimTime,
    scratch: Vec<(CarId, BusEvent)>,
}

/// Hashed, so that somebody who knows one of these can't work out the others.
fn random_from(secret: u64, what: u64) -> u64 {
    let mut hash = DefaultHasher::new();
    (secret, what).hash(&mut hash);
    hash.finish()
}

impl Match {
    fn new(rules: Rules, against: Opponent, team: &str, city: City, secret: u64) -> Self {
        let city = city.with_lots();
        let net = Arc::new(RoadNetwork::new(city));
        let mut world = World::new(Arc::clone(&net), random_from(secret, 0), TRAFFIC);
        world.use_makes(random_from(secret, 1));
        let teams = if against == Opponent::Practice { 1 } else { 2 };
        let vans: Vec<CarId> = (0..teams)
            .map(|side| {
                let look = CarLook::new(Body::Van, ["orange", "blue"][side]);
                let van = world.park(net.lots[side].stall(VAN_STALL), look, Make::kestrel_van(), 84_000.0, 1);
                world.open(van, None);
                van
            })
            .collect();
        let mut this = Self {
            rules,
            against,
            city,
            world,
            stage: if against == Opponent::Practice { Stage::Running } else { Stage::Waiting },
            ends: None,
            sides: Vec::new(),
            vans,
            targets: Vec::new(),
            sweeps: Vec::new(),
            looked: SimTime::ZERO,
            scratch: Vec::new(),
        };
        this.park_targets(&net, secret);
        this.add_side(team);
        if this.stage == Stage::Running {
            this.ends = Some(this.world.now() + Duration::from_secs(this.rules.secs));
        }
        this
    }

    /// Spreads the cars over the car parks and the kerbs.
    fn park_targets(&mut self, net: &RoadNetwork, secret: u64) {
        let mut dice = SimRng::new(random_from(secret, 2));
        let locks = self.rules.locks.clone();
        let mut wanted: Vec<LockRule> = locks.iter().flat_map(|l| std::iter::repeat_n(*l, l.cars)).collect();
        for i in (1..wanted.len()).rev() {
            wanted.swap(i, dice.below(i as u64 + 1) as usize);
        }
        let bases = [net.lots[0], net.lots[1]];
        let kerbs: Vec<_> = net
            .lanes
            .iter()
            .filter(|l| {
                let road = &net.roads[l.road];
                let town = matches!(road.kind, RoadKind::Street | RoadKind::Avenue);
                town && road.deck.is_none() && !l.is_connector() && l.path.length() > 50.0
            })
            .collect();
        let mut stalls: Vec<Pose2> =
            net.lots[2..].iter().flat_map(|lot| (0..STALLS).step_by(2).map(|i| lot.stall(i))).collect();
        for (n, lock) in wanted.into_iter().enumerate() {
            let body = [Body::Sedan, Body::Hatchback, Body::Wagon, Body::Van][dice.below(4) as usize];
            let look = CarLook::any(body, dice.next_u64());
            // In turns, and wherever there's room when one of the two is full.
            let at = (0..400).find_map(|attempt| {
                let at = if (n + attempt / 200) % 2 == 0 && !stalls.is_empty() {
                    stalls.swap_remove(dice.below(stalls.len() as u64) as usize)
                } else {
                    let lane = kerbs.get(dice.below(kerbs.len().max(1) as u64) as usize)?;
                    let s = 16.0 + dice.next_f64() * (lane.path.length() - 32.0);
                    let at = lane.path.pose_at(s).shifted(-CURB_OFFSET);
                    let near = |id| self.world.pose_of(id).is_some_and(|p| p.distance(&at) < APART);
                    let off = bases.iter().all(|b| b.at.distance(&at) > FROM_BASE);
                    if !off
                        || net.lots.iter().any(|l| l.holds(at.x, at.y, 6.0))
                        || self.targets.iter().any(|t| near(t.car))
                    {
                        return None;
                    }
                    at
                };
                self.world.room_at(at, body).then_some(at)
            });
            let Some(at) = at else { continue };
            let from = |what: u64| random_from(secret, 1000 + 10 * n as u64 + what);
            // A name of its own, because saved signals go by that.
            let mut make = Make::generate(from(0));
            make.name = format!("{} {}{}", make.name, (b'A' + (n % 26) as u8) as char, 10 + from(1) % 90);
            make.small.make.clone_from(&make.name);
            make.large.make.clone_from(&make.name);
            let name = look.describe();
            let car = self.world.park(at, look, make, 5_000.0 + (from(2) % 180_000) as f64, from(3));
            let fitted = Fitted { kind: lock.kind, lockout: from(4), assistant: from(5) };
            self.targets.push(Target {
                car,
                name,
                kind: lock.kind,
                points: lock.points,
                fitted,
                holder: None,
                home: None,
            });
        }
    }

    fn add_side(&mut self, team: &str) {
        self.sides.push(Side {
            team: team.into(),
            gone: false,
            seats: Vec::new(),
            taps: Vec::new(),
            score: 0,
            scored_at: None,
            asked: self.world.now(),
            queue: VecDeque::new(),
            news: Vec::new(),
        });
    }

    /// The second team is there.
    fn begin(&mut self) {
        let net = Arc::clone(&self.world.net);
        for (side, &van) in self.vans.iter().enumerate() {
            // Whoever came first may have driven about.
            self.world.put(van, net.lots[side].stall(VAN_STALL));
            let manned = self.sides[side].seats.iter().any(|(_, car)| *car == van);
            self.world.man(van, manned);
        }
        self.stage = Stage::Running;
        self.ends = Some(self.world.now() + Duration::from_secs(self.rules.secs));
        self.tell_everybody(&News::Heist(Stage::Running));
    }

    fn tell_everybody(&mut self, news: &News) {
        for side in &mut self.sides {
            side.news.push(news.clone());
        }
    }

    fn tell(&mut self, side: usize, what: String) {
        if let Some(side) = self.sides.get_mut(side) {
            side.news.push(News::Teammate(what));
        }
    }

    fn target(&self, car: CarId) -> Option<usize> {
        self.targets.iter().position(|t| t.car == car)
    }

    /// Whether a team can see a car's buses and send on them.
    fn hears(&self, side: usize, car: CarId) -> bool {
        self.vans.get(side) == Some(&car) || self.sides[side].taps.contains(&car)
    }

    fn seat_of(&self, side: usize, who: ClientId) -> Option<CarId> {
        self.sides[side].seats.iter().find(|(c, _)| *c == who).map(|(_, car)| *car)
    }

    fn occupied(&self, car: CarId) -> bool {
        self.sides.iter().any(|s| s.seats.iter().any(|(_, c)| *c == car))
    }

    fn distance(&self, a: CarId, b: CarId) -> f64 {
        match (self.world.pose_of(a), self.world.pose_of(b)) {
            (Some(a), Some(b)) => a.distance(&b),
            _ => f64::INFINITY,
        }
    }

    /// Whether one of a team's vehicles is close to a car: its van, or one it sits in.
    fn near(&self, side: usize, car: CarId) -> bool {
        let seats = self.sides[side].seats.iter().map(|(_, c)| *c);
        seats.chain([self.vans[side]]).any(|c| c != car && self.distance(c, car) <= self.rules.reach)
    }

    fn released(&self, car: CarId) -> bool {
        let full = self.world.car(car).and_then(|c| c.full());
        full.and_then(|f| f.vehicle.lockout()).is_some_and(|l| l.released())
    }

    fn tap(&mut self, side: usize, car: CarId) -> Result<(), String> {
        if self.hears(side, car) {
            return Ok(());
        }
        if self.vans.contains(&car) {
            return Err("That's the other team's van. They'd notice.".into());
        }
        let Some(i) = self.target(car) else {
            return Err("Its owner is in it. Only the parked cars can be stolen.".into());
        };
        match self.stage {
            Stage::Waiting => return Err("Wait for the other team.".into()),
            Stage::Over => return Err("It's over.".into()),
            Stage::Running => {}
        }
        if self.targets[i].home.is_some() {
            return Err("That one is home already.".into());
        }
        if !self.near(side, car) {
            return Err(format!("Get closer: to within {:.0} m of it.", self.rules.reach));
        }
        if self.sides[side].taps.len() >= self.rules.taps {
            return Err(format!("All {} of your taps are in use. Remove one first.", self.rules.taps));
        }
        let other = 1 - side;
        let theirs = self.sides.get(other).is_some_and(|s| s.taps.contains(&car));
        // Until they've got into it, it's their find.
        if theirs && self.targets[i].holder != Some(other) {
            return Err("The other team has a tap on that one already.".into());
        }
        self.world.open(car, Some(self.targets[i].fitted));
        self.world.silence(car, side == 1);
        self.sides[side].taps.push(car);
        Ok(())
    }

    fn untap(&mut self, side: usize, car: CarId) -> Result<(), String> {
        if self.vans[side] == car {
            return Err("You need your own van.".into());
        }
        if self.sides[side].seats.iter().any(|(_, c)| *c == car) {
            return Err("One of you sits in it. Get out first.".into());
        }
        self.drop_tap(side, car);
        Ok(())
    }

    fn drop_tap(&mut self, side: usize, car: CarId) {
        if let Some(s) = self.sides.get_mut(side) {
            s.taps.retain(|c| *c != car);
            self.world.silence(car, side == 1);
        }
    }

    fn get_in(&mut self, side: usize, who: ClientId, car: CarId) -> Result<(), String> {
        let from = self.seat_of(side, who);
        if from == Some(car) {
            return Ok(());
        }
        let van = self.vans[side];
        if car != van {
            if self.vans.contains(&car) {
                return Err("That's the other team's van, and it's locked.".into());
            }
            let Some(i) = self.target(car) else {
                return Err("Its owner is in it. Only the parked cars can be stolen.".into());
            };
            if self.targets[i].home.is_some() {
                return Err("That one is home already.".into());
            }
            if self.stage != Stage::Running {
                return Err("Not now.".into());
            }
            if !self.sides[side].taps.contains(&car) {
                return Err("Tap it first, and defeat its lockout.".into());
            }
        }
        if self.occupied(car) {
            return Err("Somebody sits in it.".into());
        }
        if car != van {
            if self.distance(from.unwrap_or(van), car) > self.rules.reach {
                return Err(format!("Get closer: to within {:.0} m of it.", self.rules.reach));
            }
            if self.world.speed_of(car) > SLOW {
                return Err("It's rolling away.".into());
            }
            if !self.released(car) {
                return Err("Its lockout still holds, so it wouldn't start.".into());
            }
        }
        if let Some(from) = from {
            if self.world.speed_of(from) > SLOW {
                return Err("Stop first.".into());
            }
            self.get_out(side, who);
        }
        self.world.man(car, true);
        self.sides[side].seats.push((who, car));
        if let Some(i) = self.target(car) {
            if self.targets[i].holder.replace(side) == Some(1 - side) {
                let what = format!("{} took the {} from you!", self.sides[side].team, self.targets[i].name);
                self.tell(1 - side, what);
            }
        }
        Ok(())
    }

    /// Whoever isn't in a car is with the van. The car stays where it is.
    fn get_out(&mut self, side: usize, who: ClientId) {
        if let Some(car) = self.seat_of(side, who) {
            self.sides[side].seats.retain(|(c, _)| *c != who);
            self.sweeps.retain(|(c, ..)| *c != car);
            self.world.man(car, false);
        }
    }

    fn sweep(&mut self, side: usize, who: ClientId) -> Result<(), String> {
        let car = self.seat_of(side, who).filter(|c| self.target(*c).is_some());
        let Some(car) = car else { return Err("There's nothing to search unless you sit in a stolen car.".into()) };
        if self.world.speed_of(car) > STANDS {
            return Err("Stop first. Nobody can search a car that's moving.".into());
        }
        if !self.sweeps.iter().any(|(c, ..)| *c == car) {
            self.sweeps.push((car, side, self.world.now()));
        }
        Ok(())
    }

    /// Lets the world go on for one team, as far as it isn't there yet.
    fn step(&mut self, side: usize, dt: Duration) {
        let now = self.world.now();
        self.sides[side].asked = (self.sides[side].asked + dt).max(before(now, SLACK));
        while self.world.now() + dt <= self.sides[side].asked {
            let mut events = std::mem::take(&mut self.scratch);
            self.world.step(dt, &mut events);
            for (car, event) in events.drain(..) {
                for i in 0..self.sides.len() {
                    if !self.sides[i].gone && self.hears(i, car) {
                        let queue = &mut self.sides[i].queue;
                        if queue.len() >= MAX_QUEUE {
                            queue.pop_front();
                        }
                        queue.push_back((car, BusEvent { origin: seen_by(i, event.origin), ..event }));
                    }
                }
            }
            self.scratch = events;
            if self.world.now().saturating_duration_since(self.looked) >= LOOK_EVERY {
                self.looked = self.world.now();
                self.look();
            }
        }
    }

    /// Sees what has come of it all.
    fn look(&mut self) {
        let now = self.world.now();
        if self.stage == Stage::Running {
            for (car, side, since) in std::mem::take(&mut self.sweeps) {
                if self.world.speed_of(car) > STANDS {
                    self.tell(side, "You moved, so the search came to nothing.".into());
                } else if now.saturating_duration_since(since) < Duration::from_secs(self.rules.sweep_secs) {
                    self.sweeps.push((car, side, since));
                } else {
                    self.swept(car, side);
                }
            }
            let net = Arc::clone(&self.world.net);
            for side in 0..self.sides.len() {
                let base = net.lots[side];
                let arrived = self.sides[side].seats.iter().map(|(_, c)| *c).find(|&car| {
                    self.target(car).is_some()
                        && self.world.speed_of(car) < STANDS
                        && self.world.pose_of(car).is_some_and(|p| base.holds(p.x, p.y, 0.0))
                });
                if let Some(car) = arrived {
                    self.bring_home(side, car);
                }
            }
            let late = self.ends.is_some_and(|t| now >= t);
            if late || self.targets.iter().all(|t| t.home.is_some()) {
                (self.stage, self.ends) = (Stage::Over, None);
                self.sweeps.clear();
                self.tell_everybody(&News::Heist(Stage::Over));
            }
        }
        // A car that nobody listens to any more is as it was before.
        for i in 0..self.targets.len() {
            let car = self.targets[i].car;
            let open = self.world.car(car).is_some_and(|c| c.tapped());
            let heard = self.sides.iter().any(|s| s.taps.contains(&car));
            if open && !heard && !self.occupied(car) && self.world.speed_of(car) == 0.0 {
                self.world.close(car);
                self.targets[i].holder = None;
            }
        }
    }

    fn swept(&mut self, car: CarId, side: usize) {
        let other = 1 - side;
        if !self.sides.get(other).is_some_and(|s| s.taps.contains(&car)) {
            return self.tell(side, "You searched the car, and there's no other tap in it.".into());
        }
        self.drop_tap(other, car);
        self.tell(side, "You found the other team's tap, and threw it out.".into());
        let name = self.target(car).map_or_else(String::new, |i| self.targets[i].name.clone());
        self.tell(other, format!("They found your tap in the {name}."));
    }

    fn bring_home(&mut self, side: usize, car: CarId) {
        let Some(i) = self.target(car) else { return };
        let now = self.world.now();
        let (points, name) = (self.targets[i].points, self.targets[i].name.clone());
        self.targets[i].home = Some(side);
        self.targets[i].holder = None;
        self.sides[side].score += points;
        self.sides[side].scored_at = Some(now);
        for side in 0..self.sides.len() {
            self.drop_tap(side, car);
        }
        let driver = self.sides[side].seats.iter().find(|(_, c)| *c == car).map(|(who, _)| *who);
        if let Some(who) = driver {
            self.get_out(side, who);
        }
        self.world.close(car);
        // Out of the way first, or it would be in its own.
        let (body, at) = (self.world.car(car).map(|c| c.look.body), self.world.pose_of(car));
        let lot = self.world.net.lots[side];
        if let (Some(body), Some(at)) = (body, at) {
            self.world.put(car, Pose2::new(at.x, at.y + 1e6, at.heading));
            let free =
                (0..STALLS).filter(|&s| s != VAN_STALL).map(|s| lot.stall(s)).find(|p| self.world.room_at(*p, body));
            match free {
                Some(stall) => self.world.put(car, stall),
                None => self.world.remove(car),
            }
        }
        let van = self.vans[side];
        if let Some(who) = driver.filter(|_| !self.occupied(van)) {
            self.world.man(van, true);
            self.sides[side].seats.push((who, van));
        }
        self.sides[side].news.push(News::Solved);
        self.tell(side, format!("The {name} is home: {points} points!"));
        let team = self.sides[side].team.clone();
        self.tell(1 - side, format!("{team} brought the {name} home, for {points} points."));
    }

    fn leave(&mut self, side: usize) {
        for (who, _) in self.sides[side].seats.clone() {
            self.get_out(side, who);
        }
        for car in self.sides[side].taps.clone() {
            self.drop_tap(side, car);
        }
        let leaver = &mut self.sides[side];
        (leaver.gone, leaver.queue) = (true, VecDeque::new());
        let team = leaver.team.clone();
        self.tell(1 - side, format!("{team} has gone. The cars are all yours."));
    }

    fn info(&self, side: usize, who: ClientId) -> HeistInfo {
        let team = |i: usize| {
            let s = self.sides.get(i)?;
            Some(TeamInfo { name: s.team.clone(), score: s.score, base: i, van: self.vans[i], gone: s.gone })
        };
        let now = self.world.now();
        let targets = self.targets.iter().map(|t| {
            let tapped = self.sides[side].taps.contains(&t.car);
            TargetInfo {
                car: t.car,
                kind: t.kind,
                points: t.points,
                status: match (t.home, t.holder) {
                    (Some(home), _) => Status::Home { ours: home == side },
                    (None, Some(holder)) => Status::Taken { ours: holder == side },
                    (None, None) => Status::Parked,
                },
                near: t.home.is_none() && self.near(side, t.car),
                tapped,
                released: tapped && self.released(t.car),
            }
        });
        let seat = self.seat_of(side, who);
        let sweep = self.sweeps.iter().find(|(car, ..)| Some(*car) == seat);
        let result = self.sides.get(1 - side).filter(|_| self.stage == Stage::Over).map(|them| {
            let rank = |s: &Side| (s.score, s.scored_at.map(std::cmp::Reverse));
            match rank(&self.sides[side]).cmp(&rank(them)) {
                std::cmp::Ordering::Greater => Outcome::Won,
                std::cmp::Ordering::Less => Outcome::Lost,
                std::cmp::Ordering::Equal => Outcome::Draw,
            }
        });
        HeistInfo {
            stage: self.stage,
            against: self.against,
            left: self.ends.map(|t| t.saturating_duration_since(now).as_secs_f32().ceil() as u32),
            us: team(side).expect("whoever asks is there"),
            them: team(1 - side),
            targets: targets.collect(),
            taps: self.sides[side].taps.len(),
            max_taps: self.rules.taps,
            reach: self.rules.reach,
            sweep: sweep.map(|(_, _, since)| {
                (self.rules.sweep_secs as f32 - now.saturating_duration_since(*since).as_secs_f32()).max(0.0)
            }),
            result,
        }
    }
}

fn before(now: SimTime, by: Duration) -> SimTime {
    SimTime::from_nanos(now.as_nanos().saturating_sub(by.as_nanos() as u64))
}

/// Who a frame seems to be from. Of their own a team knows it. Everything else is just there,
/// or the other's frames would stand out.
fn seen_by(side: usize, origin: NodeId) -> NodeId {
    match (side, origin) {
        (0, NodeId::ATTACKER) | (1, NodeId::RIVAL) => NodeId::ATTACKER,
        (0, NodeId::EXTERNAL) | (1, NodeId::RIVAL_EXTERNAL) => NodeId::EXTERNAL,
        _ => NodeId(0),
    }
}

type Shared = Arc<Mutex<Match>>;

fn lock(game: &Shared) -> MutexGuard<'_, Match> {
    game.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where teams find each other.
#[derive(Default)]
pub struct Lobby {
    pub rules: Rules,
    waiting: Mutex<Option<Shared>>,
}

impl Lobby {
    pub fn new(rules: Rules) -> Self {
        Self { rules, waiting: Mutex::default() }
    }

    /// Puts a team against the one that's waiting, in its city, or has it wait in `city`.
    pub fn enter(&self, team: &str, city: City) -> Seat {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(game) = waiting.take() {
            let mut g = lock(&game);
            if !g.sides[0].gone {
                g.add_side(team);
                g.begin();
                drop(g);
                return Seat { game, us: 1 };
            }
        }
        let game = Match::new(self.rules.clone(), Opponent::Team, team, city, random());
        let game = Arc::new(Mutex::new(game));
        *waiting = Some(Arc::clone(&game));
        Seat { game, us: 0 }
    }

    /// Has a team play against the clock.
    pub fn practice(&self, team: &str, city: City) -> Seat {
        let game = Match::new(self.rules.clone(), Opponent::Practice, team, city, random());
        Seat { game: Arc::new(Mutex::new(game)), us: 0 }
    }
}

/// A team's place in a heist. Dropping it gives up.
pub struct Seat {
    game: Shared,
    us: usize,
}

impl Drop for Seat {
    fn drop(&mut self) {
        lock(&self.game).leave(self.us);
    }
}

/// What a client's update has from the heist.
pub struct View {
    pub info: HeistInfo,
    pub car: CarSnapshot,
    pub cars: Vec<CarView>,
    /// The car the client sits in, and its controls.
    pub seat: Option<(CarId, DriverInput)>,
}

impl Seat {
    pub fn city(&self) -> City {
        lock(&self.game).city
    }

    pub fn net(&self) -> Arc<RoadNetwork> {
        Arc::clone(&lock(&self.game).world.net)
    }

    /// Goes on by `dt`, and appends the traffic of the team's taps since the last time.
    pub fn step(&self, dt: Duration, out: &mut Vec<(CarId, BusEvent)>) {
        let mut game = lock(&self.game);
        game.step(self.us, dt);
        out.extend(game.sides[self.us].queue.drain(..));
    }

    pub fn take_news(&self) -> Vec<News> {
        std::mem::take(&mut lock(&self.game).sides[self.us].news)
    }

    pub fn tap(&self, car: CarId) -> Result<(), String> {
        lock(&self.game).tap(self.us, car)
    }

    pub fn untap(&self, car: CarId) -> Result<(), String> {
        lock(&self.game).untap(self.us, car)
    }

    pub fn get_in(&self, who: ClientId, car: CarId) -> Result<(), String> {
        lock(&self.game).get_in(self.us, who, car)
    }

    /// Puts somebody into the van, if nobody is there yet.
    pub fn board(&self, who: ClientId) {
        let mut game = lock(&self.game);
        let van = game.vans[self.us];
        let _ = game.get_in(self.us, who, van);
    }

    /// Whether they sat in anything.
    pub fn get_out(&self, who: ClientId) -> bool {
        let mut game = lock(&self.game);
        let sat = game.seat_of(self.us, who).is_some();
        game.get_out(self.us, who);
        sat
    }

    pub fn drive(&self, who: ClientId, input: DriverInput) {
        let mut game = lock(&self.game);
        if let Some(car) = game.seat_of(self.us, who) {
            game.world.set_input_of(car, input);
        }
    }

    pub fn command(&self, who: ClientId, command: HeistCommand) -> Result<(), String> {
        match command {
            HeistCommand::Sweep => lock(&self.game).sweep(self.us, who),
        }
    }

    /// Does something with the team's transmitter on a bus, if it has a tap there.
    pub fn transmit<T>(&self, car: CarId, bus: BusId, then: impl FnOnce(&mut Transmitter, SimTime) -> T) -> Option<T> {
        let mut game = lock(&self.game);
        if !game.hears(self.us, car) {
            return None;
        }
        let now = game.world.now();
        Some(then(game.world.transmitter_of(car, bus, self.us == 1)?, now))
    }

    /// Takes frames from real tools.
    pub fn inject(&self, car: CarId, bus: BusId, frames: impl IntoIterator<Item = CanFrame>) {
        self.transmit(car, bus, |tx, _| {
            let room = MAX_EXTERNAL.saturating_sub(tx.external.len());
            tx.external.extend(frames.into_iter().take(room));
        });
    }

    /// The team's van, and then the cars it has tapped.
    pub fn taps(&self) -> Vec<TapInfo> {
        let game = lock(&self.game);
        let van = game.vans[self.us];
        let taps = std::iter::once(van).chain(game.sides[self.us].taps.iter().copied());
        taps.map(|id| TapInfo { id, locked: id == van, anonymous: false }).collect()
    }

    pub fn van(&self) -> CarId {
        lock(&self.game).vans[self.us]
    }

    /// What somebody sees who wants to look at `car`, and at one of these buses.
    pub fn view_of(&self, car: Option<CarId>, buses: &HashMap<CarId, BusId>) -> Option<(CarId, BusId)> {
        let game = lock(&self.game);
        let car = car.filter(|&c| game.hears(self.us, c)).unwrap_or(game.vans[self.us]);
        let full = game.world.car(car)?.full()?;
        let bus = buses.get(&car).copied().filter(|&bus| full.reaches(bus));
        Some((car, bus.unwrap_or(full.bus)))
    }

    pub fn reaches(&self, car: CarId, bus: BusId) -> bool {
        let game = lock(&self.game);
        game.hears(self.us, car) && game.world.car(car).and_then(|c| c.full()).is_some_and(|f| f.reaches(bus))
    }

    pub fn view(&self, who: ClientId, view: Option<(CarId, BusId)>) -> View {
        let game = lock(&self.game);
        let seat = game.seat_of(self.us, who);
        let mut cars = game.world.views();
        for car in &mut cars {
            car.tapped = game.hears(self.us, car.id);
        }
        View {
            info: game.info(self.us, who),
            car: game.world.snapshot_of(view, self.us == 1, seat),
            cars,
            seat: seat.and_then(|car| Some((car, game.world.input_of(car)?.clone()))),
        }
    }
}

#[cfg(test)]
#[path = "heist_tests.rs"]
mod tests;
