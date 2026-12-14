//! The city's traffic: every car in the world, and the taps on their buses.
//!
//! Each car follows the lane graph (see `roads.rs`) with a car-following
//! model (IDM): it keeps a safe gap to the car ahead, slows for turns, stops
//! at red lights, decides at amber whether it can stop in comfort, waits for
//! the junction box to clear and for room on its exit, and gives way where
//! its lane merges. A few drivers run fresh reds. Routes are random turns.
//!
//! **CAN level of detail.** Most cars are kinematic: a speed and a place on a
//! lane, nothing more, so 40 of them cost next to nothing. A *tapped* car gets
//! a full [`Vehicle`] (dynamics, ECUs and its CAN buses, stepped in 1 ms
//! sub-steps), driven through pedals by an [`Autopilot`] that follows what
//! traffic asks for. Its lamps then come from its body module, so a spoofed
//! frame lights the indicators of that car, and only that car. Tapping a car
//! mid-drive starts its buses on the world's clock, already in gear and at speed.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, NodeId, SimTime};
use vehicle_sim::ids::Alert;
use vehicle_sim::procgen::Make;
use vehicle_sim::rng::SimRng;
use vehicle_sim::{
    DriverInput, GearSelector, TurnStalk, Vehicle, VehicleConfig, VehicleLayout, VehicleOutputs, VehicleState,
    VehicleStats,
};

use super::autopilot::{Autopilot, Foot, STEERING_RATIO, WHEELBASE_M};
use super::geom::Pose2;
use super::roads::{CURB_OFFSET, Lane, LaneId, LaneKind, Light, ParkingSpot, RoadNetwork, Turn};
use super::transmit::Transmitter;
use super::workshop::Workshop;

pub type CarId = u32;

/// Bumper to bumper.
pub const CAR_LENGTH: f64 = 4.3;
pub const WHEEL_RADIUS_M: f64 = 0.33;
/// The most taps the player can have at once.
pub const MAX_TAPS: usize = 6;
/// How far ahead drivers look for cars, lights and slower lanes.
const LOOKAHEAD_M: f64 = 180.0;
/// IDM: standstill gap, comfortable braking, hardest braking.
const MIN_GAP: f64 = 2.0;
const COMFORT_DECEL: f64 = 2.2;
const MAX_DECEL: f64 = 9.0;
/// At amber, a driver stops if it needs no more than this deceleration.
const AMBER_DECEL: f64 = 3.5;
/// A red this young is "fresh": a red-light runner still goes.
const FRESH_RED_SECS: f64 = 2.0;
/// Untapped cars re-plan this often; tapped cars every step.
const REPLAN: Duration = Duration::from_millis(10);
/// Planned route length kept ahead of each car.
const ROUTE_AHEAD_M: f64 = 320.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Body {
    Hatchback,
    Sedan,
    Wagon,
    Van,
}

impl Body {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hatchback => "hatchback",
            Self::Sedan => "sedan",
            Self::Wagon => "wagon",
            Self::Van => "van",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CarLook {
    pub body: Body,
    /// Linear-ish sRGB paint colour.
    pub color: [f32; 3],
    pub color_name: &'static str,
}

/// A look as it arrives in a message.
#[derive(Deserialize)]
struct SentLook {
    body: Body,
    color: [f32; 3],
    color_name: String,
}

impl<'de> Deserialize<'de> for CarLook {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let SentLook { body, color, color_name } = SentLook::deserialize(d)?;
        let paint = PAINTS.iter().find(|(name, _)| *name == color_name);
        Ok(Self { body, color, color_name: paint.map_or("painted", |(name, _)| name) })
    }
}

impl CarLook {
    /// "blue sedan".
    pub fn describe(&self) -> String {
        format!("{} {}", self.color_name, self.body.label())
    }

    /// Which of its make's cars this is. Hatchbacks and wagons are small, with
    /// one bus; sedans and vans are large, with several behind a gateway.
    fn layout<'a>(&self, make: &'a Make) -> &'a VehicleLayout {
        match self.body {
            Body::Hatchback | Body::Wagon => &make.small,
            Body::Sedan | Body::Van => &make.large,
        }
    }

    /// The mission car: the red hatchback.
    pub fn red_hatchback() -> Self {
        Self { body: Body::Hatchback, color: [0.75, 0.16, 0.12], color_name: "red" }
    }

    /// The old van.
    pub fn white_van() -> Self {
        Self { body: Body::Van, color: [0.88, 0.88, 0.86], color_name: "white" }
    }

    /// The Lanner.
    pub fn silver_sedan() -> Self {
        Self { body: Body::Sedan, color: [0.62, 0.64, 0.66], color_name: "silver" }
    }

    /// Act 3's car, a Merlin.
    pub fn blue_sedan() -> Self {
        Self { body: Body::Sedan, color: [0.16, 0.30, 0.68], color_name: "blue" }
    }
}

/// Makes on the road besides Kestrel.
pub const OTHER_MAKES: usize = 3;
/// The Lanner's place in the list of makes. None are in traffic yet.
pub const KESTREL_NEXT: usize = 1 + OTHER_MAKES;
/// An old van with the Sparrow's one bus. It's only in a mission.
pub const KESTREL_VAN: usize = KESTREL_NEXT + 1;
/// How much of the traffic is a Kestrel, which the player knows from the missions.
const KESTRELS: f64 = 0.4;

fn all_makes(seed: u64) -> Vec<Make> {
    let on_the_road = std::iter::once(Make::kestrel()).chain(Make::several(seed, OTHER_MAKES));
    on_the_road.chain([Make::kestrel_next(), Make::kestrel_van()]).collect()
}

const PAINTS: [(&str, [f32; 3]); 11] = [
    ("blue", [0.16, 0.30, 0.68]),
    ("white", [0.88, 0.88, 0.86]),
    ("black", [0.07, 0.07, 0.08]),
    ("silver", [0.62, 0.64, 0.66]),
    ("green", [0.18, 0.45, 0.25]),
    ("yellow", [0.92, 0.74, 0.15]),
    ("orange", [0.90, 0.42, 0.10]),
    ("grey", [0.34, 0.35, 0.38]),
    ("teal", [0.10, 0.50, 0.52]),
    ("maroon", [0.40, 0.08, 0.12]),
    ("red", [0.78, 0.14, 0.12]),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lamps {
    pub head: bool,
    /// Lit right now (indicators flash).
    pub left: bool,
    pub right: bool,
    pub brake: bool,
}

/// What its engine is doing, as far as you'd hear.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum EngineView {
    Real {
        rpm: f64,
        throttle: f64,
    },
    /// It has no real engine, only an acceleration (m/s²).
    Pulling(f64),
}

/// The horn of a car.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HornView {
    pub sounding: bool,
    /// How often it has begun to, since the car was tapped. A short honk can come and go
    /// between two updates.
    pub honks: u32,
}

/// Everything the renderer and the world UI need about one car.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CarView {
    pub id: CarId,
    pub x: f64,
    pub y: f64,
    /// Its height above the ground, on an expressway's deck, and how steeply it climbs.
    pub z: f64,
    pub slope: f64,
    pub heading: f64,
    pub road_wheel_angle: f64,
    pub wheel_spin: f64,
    pub lamps: Lamps,
    /// The lamps are what its body module does (or it's parked), not a guess from its driving.
    /// (Only for drawing: it would tell which cars have a hidden tap.)
    pub real_lamps: bool,
    pub engine: EngineView,
    pub horn: HornView,
    pub look: CarLook,
    pub plate: String,
    pub tapped: bool,
    pub speed_kph: f64,
    /// Where it is: "5th St", "crossing 5th St & Market Ave".
    pub place: String,
}

/// One bus of the tapped car, as the bus switcher lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BusInfo {
    pub name: String,
    pub bitrate: u32,
    /// The bitrate for data if it's a CAN FD bus.
    pub fd_bitrate: Option<u32>,
    /// Whether the player is transmitting on it.
    pub sending: bool,
    /// Whether the player's tap reaches it.
    pub reachable: bool,
}

/// Everything the HUD and tools need about the tapped car being viewed.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CarSnapshot {
    pub now: SimTime,
    /// Map position (x east, y north) and heading.
    pub x: f64,
    pub y: f64,
    pub heading: f64,
    /// True speed, as a radar gun would read it.
    pub speed_kph: f64,
    /// Road-wheel steering angle in radians (positive is left).
    pub road_wheel_angle: f64,
    pub brake: f64,
    pub outputs: VehicleOutputs,
    pub place: String,
    /// "Kestrel Motors Merlin".
    pub model: String,
    /// "Kestrel Motors".
    pub make: String,
    /// The car's buses, and the one being viewed.
    pub buses: Vec<BusInfo>,
    pub bus: BusId,
    /// What the car's intrusion detection has noticed, oldest first. `None` if it has none.
    pub alerts: Option<Vec<Alert>>,
    /// Total time the viewed bus has been busy, for computing load.
    pub bus_busy: Duration,
    /// The car's true physical state (for the HUD and plot overlays).
    pub state: Option<VehicleState>,
    pub player_driving: bool,
    /// Whether the player can see what the car's dashboard shows.
    pub dashboard: bool,
    /// Injection and rejection tallies, for the Transmit tool's feedback.
    pub stats: VehicleStats,
}

/// How a driver drives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Personality {
    /// Multiplies the speed limit.
    pub speed: f64,
    /// Time gap kept to the car ahead (s).
    pub headway: f64,
    /// Comfortable acceleration (m/s²).
    pub accel: f64,
    /// Goes through a red that has only just turned.
    pub runs_reds: bool,
    pub lights_on: bool,
}

impl Personality {
    fn random(rng: &mut SimRng) -> Self {
        Self {
            speed: 0.88 + rng.next_f64() * 0.24,
            headway: 1.1 + rng.next_f64() * 0.7,
            accel: 1.2 + rng.next_f64() * 0.9,
            runs_reds: rng.below(10) == 0,
            lights_on: rng.below(3) == 0,
        }
    }

    /// The mission car's steady driver.
    pub fn steady() -> Self {
        Self { speed: 1.0, headway: 1.4, accel: 1.6, runs_reds: false, lights_on: true }
    }
}

/// Who is at the wheel of a tapped car.
pub enum Driver {
    Ai(Autopilot),
    /// The player, through the driver's-seat controls.
    Player(DriverInput),
}

/// A car whose buses are being simulated.
pub struct FullCar {
    pub vehicle: Vehicle,
    /// What the player is transmitting, per bus.
    pub tx: Vec<Transmitter>,
    /// The bus that whoever looks at this car sees first.
    pub bus: BusId,
    /// A mission's tap may reach only this one.
    only_bus: Option<BusId>,
    workshop: Option<Workshop>,
    pub driver: Driver,
}

impl FullCar {
    fn new(vehicle: Vehicle, driver: Driver) -> Box<Self> {
        let tx = vehicle.layout().buses.iter().map(|b| Transmitter::new(b.fd)).collect();
        Box::new(Self { vehicle, tx, bus: BusId::default(), only_bus: None, workshop: None, driver })
    }

    /// Whether the tap reaches this bus.
    pub fn reaches(&self, bus: BusId) -> bool {
        bus.index() < self.tx.len() && self.only_bus.is_none_or(|only| only == bus)
    }

    /// The viewed bus's transmitter.
    pub fn viewed_tx(&self) -> &Transmitter {
        &self.tx[self.bus.index()]
    }

    pub fn viewed_tx_mut(&mut self) -> &mut Transmitter {
        &mut self.tx[self.bus.index()]
    }
}

pub struct Car {
    pub id: CarId,
    pub look: CarLook,
    /// Index into the world's makes.
    make: usize,
    pub plate: String,
    pub personality: Personality,
    seed: u64,
    lane: LaneId,
    s: f64,
    v: f64,
    accel: f64,
    /// For the brake lights of an untapped car. A tapped one has real pedals.
    foot: Foot,
    route: VecDeque<LaneId>,
    rng: SimRng,
    /// At amber: whether this driver decided to go through (true) or stop.
    decision: Option<(LaneId, bool)>,
    odometer_km: f64,
    wheel_spin: f64,
    /// Metres right of the lane centre: a parked car sits at the kerb, and
    /// isn't in traffic (others drive past it).
    curb: f64,
    stalk: TurnStalk,
    plan: Plan,
    full: Option<Box<FullCar>>,
    /// A mission's car: its tap can't be removed.
    pub locked: bool,
    bound: Bound,
}

/// Where a car's driver is going.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Bound {
    /// Nowhere in particular.
    #[default]
    Anywhere,
    /// Keeps to the streets until this time, then makes for the expressway.
    TownUntil(SimTime),
    Expressway,
}

impl Car {
    pub fn tapped(&self) -> bool {
        self.full.is_some()
    }

    #[cfg(test)]
    pub fn odometer_km(&self) -> f64 {
        match &self.full {
            Some(f) => f.vehicle.state().odometer_km,
            None => self.odometer_km,
        }
    }

    pub fn full(&self) -> Option<&FullCar> {
        self.full.as_deref()
    }

    fn ghost(&self) -> bool {
        self.curb != 0.0
    }

    fn player(&self) -> bool {
        matches!(self.full.as_deref(), Some(FullCar { driver: Driver::Player(_), .. }))
    }

    fn pose(&self, net: &RoadNetwork) -> Pose2 {
        net.lane(self.lane).path.pose_at(self.s).shifted(-self.curb)
    }

    /// Keeps the planned route at least [`ROUTE_AHEAD_M`] long.
    fn extend_route(&mut self, net: &RoadNetwork) {
        let mut ahead = net.lane(self.lane).path.length() - self.s;
        for &l in &self.route {
            ahead += net.lane(l).path.length();
        }
        let player = self.player();
        while ahead < ROUTE_AHEAD_M || self.route.len() < 2 {
            let last = *self.route.back().unwrap_or(&self.lane);
            let next = match self.bound {
                Bound::Anywhere => choose_next(net, last, &mut self.rng, self.personality.speed, player),
                Bound::TownUntil(_) => {
                    let town = net.can_stay_in_town();
                    let streets: Vec<LaneId> = net.lane(last).next.iter().copied().filter(|&l| town[l]).collect();
                    // Straight on when there's a choice: that's where it can speed.
                    let ahead = streets.iter().copied().find(|&l| net.lane(l).turn() == Some(Turn::Straight));
                    match streets.len() {
                        _ if ahead.is_some() && self.rng.below(4) != 0 => ahead.unwrap_or_default(),
                        0 => net.lane(last).next[0],
                        n => streets[self.rng.below(n as u64) as usize],
                    }
                }
                Bound::Expressway => {
                    let steps = net.steps_to_expressway();
                    let next = net.lane(last).next.iter().copied().min_by_key(|&l| steps[l]);
                    next.expect("every lane leads somewhere")
                }
            };
            ahead += net.lane(next).path.length();
            self.route.push_back(next);
        }
    }
}

/// Picks where to go from the end of `lane`. At a junction: straight on half
/// the time, otherwise left or right. At the expressway's split: fast drivers
/// keep left. The player's car always goes straight on if it can.
fn choose_next(net: &RoadNetwork, lane: LaneId, rng: &mut SimRng, speed: f64, player: bool) -> LaneId {
    let next = &net.lane(lane).next;
    if next.len() == 1 {
        return next[0];
    }
    let turn_weight = |l: LaneId| -> f64 {
        match net.lane(l).turn() {
            Some(Turn::Straight) => 2.0,
            Some(_) => 1.0,
            // Most stay on the expressway where a ramp leaves it.
            None if net.lane(lane).right_lane => {
                if net.lane(l).right_lane {
                    2.0
                } else {
                    1.0
                }
            }
            // The expressway split: fast drivers favour the inner lane.
            None if !net.lane(l).right_lane && speed > 1.04 => 4.0,
            None => 1.0,
        }
    };
    if player {
        return next.iter().copied().max_by(|&a, &b| turn_weight(a).total_cmp(&turn_weight(b))).unwrap_or(next[0]);
    }
    let total: f64 = next.iter().map(|&l| turn_weight(l)).sum();
    let mut pick = rng.next_f64() * total;
    for &l in next {
        pick -= turn_weight(l);
        if pick <= 0.0 {
            return l;
        }
    }
    *next.last().unwrap()
}

/// How hard drivers are ready to brake when there's no gap for them where lanes join.
const MERGE_DECEL: f64 = 3.0;

/// A car this close to a stop sign's line, and this slow, has stopped there.
const STOP_LINE_M: f64 = 4.0;
const STOPPED_MPS: f64 = 0.6;
/// How long each approach goes first, when several wait.
const STOP_TURN_SECS: f64 = 3.0;

/// One car's decision for this step.
#[derive(Clone, Copy, Debug, Default)]
struct Plan {
    accel: f64,
    stalk: TurnStalk,
    decision: Option<(LaneId, bool)>,
    /// What limited the acceleration (for diagnostics).
    #[cfg_attr(not(test), allow(dead_code))]
    why: &'static str,
}

/// Where a new car goes and who drives it.
pub struct NewCar {
    pub spot: ParkingSpot,
    pub look: CarLook,
    pub personality: Personality,
    pub odometer_km: f64,
    /// `None`: kinematic traffic. Otherwise tapped from the start.
    pub tapped: Option<TapDriver>,
    /// Parked at the kerb, out of the traffic.
    pub parked: bool,
    /// Index into the world's makes. `None`: a Kestrel if tapped from the start, else any.
    pub make: Option<usize>,
}

#[derive(Clone, Debug)]
pub enum TapDriver {
    /// The AI, starting from Park.
    Ai,
    /// The player, in the driver's seat.
    Player,
}

pub struct World {
    pub net: Arc<RoadNetwork>,
    now: SimTime,
    cars: Vec<Car>,
    next_id: CarId,
    /// The tapped car the console shows and the bridge carries.
    active: Option<CarId>,
    /// Kestrel first, then [`OTHER_MAKES`] generated ones.
    makes: Vec<Make>,
    rng: SimRng,
    seed: u64,
    /// Cars per lane, sorted by distance along it: (s, index into `cars`).
    occupancy: Vec<Vec<(f64, usize)>>,
    /// Cars inside each junction box, per approach they came from.
    in_box: Vec<Vec<u16>>,
    last_plan: Option<SimTime>,
    scratch: Vec<BusEvent>,
    /// The car a fleet mission is about.
    target: Option<CarId>,
    /// The cars of the fleet the player works for, as their list has them.
    roster: Vec<CarId>,
    /// The player doesn't know which car each tap is on. The camera and the
    /// radar gun stay with the target.
    anonymous_taps: bool,
    /// Whether the player can see the tapped car's dashboard.
    dashboard: bool,
}

impl World {
    /// A city with `traffic` kinematic cars spread over its streets.
    pub fn new(net: Arc<RoadNetwork>, seed: u64, traffic: usize) -> Self {
        let lanes = net.lanes.len();
        let in_box = net.junctions.iter().map(|j| vec![0; j.approaches.len()]).collect();
        let mut world = Self {
            net,
            now: SimTime::ZERO,
            cars: Vec::new(),
            next_id: 1,
            active: None,
            makes: all_makes(0),
            rng: SimRng::new(seed ^ 0x007A_4F1C),
            seed,
            occupancy: vec![Vec::new(); lanes],
            in_box,
            last_plan: None,
            scratch: Vec::new(),
            target: None,
            roster: Vec::new(),
            anonymous_taps: false,
            dashboard: true,
        };
        world.spawn_traffic(traffic);
        world
    }

    /// Adds `n` kinematic cars, spread over the streets and the expressway
    /// and clear of the cars already there.
    pub fn spawn_traffic(&mut self, n: usize) {
        let road_lanes: Vec<LaneId> = self.net.road_lanes().collect();
        let total: f64 = road_lanes.iter().map(|&l| self.net.lane(l).path.length()).sum();
        let mut placed: Vec<(LaneId, f64)> = self.cars.iter().map(|c| (c.lane, c.s)).collect();
        let target = placed.len() + n;
        let mut attempts = 0;
        while placed.len() < target && attempts < n * 50 {
            attempts += 1;
            let mut pick = self.rng.next_f64() * total;
            let lane = *road_lanes
                .iter()
                .find(|&&l| {
                    pick -= self.net.lane(l).path.length();
                    pick <= 0.0
                })
                .unwrap_or(&road_lanes[0]);
            let len = self.net.lane(lane).path.length();
            if len < 30.0 {
                continue;
            }
            let s = 10.0 + self.rng.next_f64() * (len - 22.0);
            if placed.iter().any(|&(l, s2)| l == lane && (s2 - s).abs() < 14.0) {
                continue;
            }
            // Nor beside another where two lanes are still, or already, one.
            let l = self.net.lane(lane);
            let beside = placed.iter().any(|&(other, s2)| {
                let o = self.net.lane(other);
                let (to_end, to_end2) = (len - s, o.path.length() - s2);
                l.same_start.contains(&other) && s.min(s2) < l.shared && (s - s2).abs() < 14.0
                    || l.same_end.contains(&other) && to_end.min(to_end2) < l.shared && (to_end - to_end2).abs() < 14.0
            });
            if beside {
                continue;
            }
            placed.push((lane, s));
            let body = [Body::Sedan, Body::Hatchback, Body::Wagon, Body::Van, Body::Sedan][self.rng.below(5) as usize];
            let (color_name, color) = PAINTS[self.rng.below(PAINTS.len() as u64) as usize];
            let look = CarLook { body, color, color_name };
            let personality = Personality::random(&mut self.rng);
            let odometer_km = 2_000.0 + self.rng.next_f64().powi(2) * 210_000.0;
            let id = self.add(NewCar {
                spot: ParkingSpot { lane, s },
                look,
                personality,
                odometer_km,
                tapped: None,
                parked: false,
                make: None,
            });
            let v = self.net.lane(lane).speed_limit_kph / 3.6 * 0.6;
            if let Some(car) = self.car_mut(id) {
                car.v = v;
            }
        }
    }

    /// Adds a car, returning its id.
    pub fn add(&mut self, new: NewCar) -> CarId {
        let id = self.next_id;
        self.next_id += 1;
        let seed = self.seed.wrapping_mul(1_000).wrapping_add(id as u64);
        let mut rng = SimRng::new(seed ^ 0xCA75);
        let plate = format!(
            "{}{}{}-{:03}",
            (b'A' + rng.below(26) as u8) as char,
            (b'A' + rng.below(26) as u8) as char,
            (b'A' + rng.below(26) as u8) as char,
            rng.below(1000)
        );
        // Cars tapped from the start belong to missions, which are about Kestrels.
        // Its own dice, so the traffic drives the same whatever the makes.
        let mut dice = SimRng::new(seed ^ 0x4D41_4B45);
        let make = match new.tapped {
            _ if new.make.is_some() => new.make.unwrap_or_default(),
            None if dice.next_f64() >= KESTRELS => 1 + dice.below(OTHER_MAKES as u64) as usize,
            _ => 0,
        };
        let mut car = Car {
            id,
            look: new.look,
            make,
            plate,
            personality: new.personality,
            seed,
            lane: new.spot.lane,
            s: new.spot.s,
            v: 0.0,
            accel: 0.0,
            foot: Foot::default(),
            route: VecDeque::new(),
            rng,
            decision: None,
            odometer_km: new.odometer_km,
            wheel_spin: 0.0,
            curb: if new.parked { CURB_OFFSET } else { 0.0 },
            stalk: TurnStalk::Off,
            plan: Plan::default(),
            full: None,
            locked: false,
            bound: Bound::default(),
        };
        if let Some(driver) = new.tapped {
            let vehicle = self.vehicle_for(&car);
            let driver = match driver {
                TapDriver::Ai => Driver::Ai(Autopilot::starting(self.now.as_secs_f64())),
                TapDriver::Player => Driver::Player(DriverInput::default()),
            };
            car.full = Some(FullCar::new(vehicle, driver));
            car.locked = true;
            if self.active.is_none() {
                self.active = Some(id);
            }
        }
        car.extend_route(&self.net);
        self.cars.push(car);
        id
    }

    fn vehicle_for(&self, car: &Car) -> Vehicle {
        let config =
            VehicleConfig { seed: car.seed, odometer_km: car.odometer_km, start: self.now, ..Default::default() };
        let layout = car.look.layout(&self.makes[car.make]).clone();
        Vehicle::new(layout, config).expect("every make's layouts are valid")
    }

    /// Chooses the makes on the road besides Kestrel. Cars already tapped keep what they are.
    pub fn use_makes(&mut self, seed: u64) {
        self.makes = all_makes(seed);
    }

    pub fn now(&self) -> SimTime {
        self.now
    }

    pub fn cars(&self) -> &[Car] {
        &self.cars
    }

    pub fn car(&self, id: CarId) -> Option<&Car> {
        self.cars.iter().find(|c| c.id == id)
    }

    fn car_mut(&mut self, id: CarId) -> Option<&mut Car> {
        self.cars.iter_mut().find(|c| c.id == id)
    }

    pub fn active(&self) -> Option<CarId> {
        self.active
    }

    /// The ids of every tapped car, in the order they were added.
    pub fn taps(&self) -> Vec<CarId> {
        self.cars.iter().filter(|c| c.tapped()).map(|c| c.id).collect()
    }

    /// Starts simulating a car's bus. Fails if it's already tapped or there
    /// are [`MAX_TAPS`] taps.
    pub fn tap(&mut self, id: CarId) -> Result<(), String> {
        if self.taps().len() >= MAX_TAPS {
            return Err(format!("You have all {MAX_TAPS} taps in use. Remove one first."));
        }
        let Some(i) = self.cars.iter().position(|c| c.id == id) else { return Err("No such car.".into()) };
        if self.cars[i].tapped() {
            return Ok(());
        }
        let mut vehicle = self.vehicle_for(&self.cars[i]);
        let car = &mut self.cars[i];
        if car.v > 0.05 {
            vehicle.warm_start(car.v);
        }
        car.full = Some(FullCar::new(vehicle, Driver::Ai(Autopilot::driving())));
        if self.active.is_none() {
            self.active = Some(id);
        }
        Ok(())
    }

    /// Stops simulating a car's bus (it carries on driving).
    pub fn untap(&mut self, id: CarId) -> Result<(), String> {
        let Some(car) = self.car_mut(id) else { return Err("No such car.".into()) };
        if car.locked {
            return Err("This mission's tap stays on its car.".into());
        }
        if let Some(full) = car.full.take() {
            car.odometer_km = full.vehicle.state().odometer_km;
        }
        if self.active == Some(id) {
            self.active = self.taps().first().copied();
        }
        Ok(())
    }

    /// Lets every tap be removed (sandbox: the starting car is just a car).
    pub fn unlock_all(&mut self) {
        for car in &mut self.cars {
            car.locked = false;
        }
    }

    /// Makes a tapped car the active one: where players begin.
    pub fn set_active(&mut self, id: CarId) -> bool {
        let ok = self.car(id).is_some_and(Car::tapped);
        if ok {
            self.active = Some(id);
        }
        ok
    }

    /// Makes another bus of the active car the one where players begin.
    pub fn view_bus(&mut self, bus: BusId) -> bool {
        match self.active_full_mut() {
            Some(full) if full.reaches(bus) => {
                full.bus = bus;
                true
            }
            _ => false,
        }
    }

    pub fn target(&self) -> Option<CarId> {
        self.target
    }

    pub fn roster(&self) -> &[CarId] {
        &self.roster
    }

    pub fn anonymous_taps(&self) -> bool {
        self.anonymous_taps
    }

    /// The car that the camera and the radar gun of somebody viewing `car` follow:
    /// that one, unless they aren't supposed to know which it is.
    pub fn watched_from(&self, car: Option<CarId>) -> Option<CarId> {
        if self.anonymous_taps { self.target } else { car }
    }

    /// When the target makes for the expressway, if it's going to.
    pub fn flees_at(&self) -> Option<SimTime> {
        match self.car(self.target?)?.bound {
            Bound::TownUntil(t) => Some(t),
            _ => None,
        }
    }

    pub fn target_escaped(&self) -> bool {
        let target = self.target.and_then(|id| self.car(id));
        target.is_some_and(|c| c.bound != Bound::Anywhere && self.net.on_expressway(c.lane))
    }

    /// `n` different cars from the traffic, in random order.
    fn draw_cars(&mut self, n: usize, suits: impl Fn(&Car) -> bool) -> Vec<usize> {
        let mut pool: Vec<usize> = (0..self.cars.len()).filter(|&i| suits(&self.cars[i])).collect();
        for i in (1..pool.len()).rev() {
            pool.swap(i, self.rng.below(i as u64 + 1) as usize);
        }
        pool.truncate(n);
        pool
    }

    /// Makes `color` `body`s rare: repaints every one there is.
    fn repaint_all(&mut self, body: Body, color: &str) {
        for car in self.cars.iter_mut().filter(|c| c.look.body == body && c.look.color_name == color) {
            (car.look.color_name, car.look.color) = ("white", [0.88, 0.88, 0.86]);
        }
    }

    /// "Who's who": taps on five Kestrel sedans, one of them the only blue
    /// one in town. Which tap is on which car got lost.
    pub fn stage_whos_who(&mut self) {
        self.repaint_all(Body::Sedan, "blue");
        let picked = self.draw_cars(5, |_| true);
        let colors = [0, 1, 2, 4, 5].map(|i: usize| PAINTS[i]);
        for (&i, (color_name, color)) in picked.iter().zip(colors) {
            let car = &mut self.cars[i];
            (car.look, car.make) = (CarLook { body: Body::Sedan, color, color_name }, 0);
        }
        let ids: Vec<CarId> = picked.iter().map(|&i| self.cars[i].id).collect();
        for &id in &ids {
            self.tap(id).expect("five taps are allowed");
        }
        for car in self.cars.iter_mut().filter(|c| c.tapped()) {
            car.locked = true;
        }
        self.target = Some(ids[0]);
        self.active = self.taps().first().copied();
        self.anonymous_taps = true;
        self.dashboard = false;
    }

    /// "Odometer hunt": a fleet of eight Kestrels, one with over 150,000 km.
    pub fn stage_odometers(&mut self) {
        let picked = self.draw_cars(8, |_| true);
        for (n, &i) in picked.iter().enumerate() {
            let km = match n {
                0 => 152_000.0 + self.rng.next_f64() * 60_000.0,
                1 => 148_000.0 + self.rng.next_f64() * 1_000.0, // a near miss
                _ => 20_000.0 + self.rng.next_f64() * 110_000.0,
            };
            (self.cars[i].odometer_km, self.cars[i].make) = (km, 0);
        }
        self.target = Some(self.cars[picked[0]].id);
        self.roster = picked.iter().map(|&i| self.cars[i].id).collect();
        self.roster.sort_unstable();
        self.dashboard = false;
    }

    /// "The getaway": four black Kestrel sedans, one of them in a hurry. It
    /// keeps to the streets for a while and then makes for the expressway.
    pub fn stage_getaway(&mut self, stays: Duration) {
        self.repaint_all(Body::Sedan, "black");
        let town = self.net.can_stay_in_town();
        let picked = self.draw_cars(4, |c| town[c.lane]);
        let (color_name, color) = PAINTS[2];
        for &i in &picked {
            let car = &mut self.cars[i];
            (car.look, car.make) = (CarLook { body: Body::Sedan, color, color_name }, 0);
            car.personality = Personality { speed: 0.92, runs_reds: false, ..car.personality };
        }
        let net = Arc::clone(&self.net);
        let until = self.now + stays;
        let car = &mut self.cars[picked[0]];
        car.personality = Personality { speed: 1.7, accel: 4.0, headway: 0.7, runs_reds: true, ..car.personality };
        car.bound = Bound::TownUntil(until);
        car.route.clear();
        car.extend_route(&net);
        self.target = Some(car.id);
        self.roster = picked.iter().map(|&i| self.cars[i].id).collect();
        self.roster.sort_unstable();
    }

    /// "Mixed fleet": the viewed car is the one the mission is about.
    pub fn target_active(&mut self) {
        self.target = self.active;
    }

    /// Limits the viewed car's tap to one of its buses.
    pub fn restrict_tap(&mut self, bus: BusId) {
        if !self.view_bus(bus) {
            return;
        }
        if let Some(full) = self.active_full_mut() {
            full.only_bus = Some(bus);
        }
    }

    /// Connects a workshop's tester to the viewed car.
    pub fn connect_workshop(&mut self) {
        if let Some(full) = self.active_full_mut() {
            full.workshop = Workshop::new(&full.vehicle);
        }
    }

    /// The active car and its bus.
    pub fn viewed(&self) -> Option<(CarId, BusId)> {
        Some((self.active?, self.active_full()?.bus))
    }

    pub fn active_full_mut(&mut self) -> Option<&mut FullCar> {
        let id = self.active?;
        self.car_mut(id)?.full.as_deref_mut()
    }

    pub fn active_full(&self) -> Option<&FullCar> {
        self.car(self.active?)?.full()
    }

    /// The player's transmitter on one bus of a tapped car, if the tap reaches it.
    pub fn transmitter(&mut self, id: CarId, bus: BusId) -> Option<&mut Transmitter> {
        let full = self.car_mut(id)?.full.as_deref_mut()?;
        if full.reaches(bus) { full.tx.get_mut(bus.index()) } else { None }
    }

    /// Puts a frame on one of a tapped car's buses, as if from `origin`.
    pub fn inject(&mut self, id: CarId, bus: BusId, frame: CanFrame, origin: NodeId) {
        let full = self.car_mut(id).and_then(|c| c.full.as_deref_mut());
        if let Some(full) = full.filter(|f| f.reaches(bus)) {
            full.vehicle.inject_from(bus, frame, origin);
        }
    }

    /// The same for the active car.
    pub fn inject_active(&mut self, bus: BusId, frame: CanFrame, origin: NodeId) {
        if let Some(id) = self.active {
            self.inject(id, bus, frame, origin);
        }
    }

    /// The controls of the car the player is sitting in, if any.
    pub fn player_input(&self) -> Option<&DriverInput> {
        self.cars.iter().find_map(|car| match &car.full()?.driver {
            Driver::Player(input) => Some(input),
            Driver::Ai(_) => None,
        })
    }

    /// The car the player is sitting in, if any.
    pub fn player_car(&self) -> Option<CarId> {
        self.cars.iter().find(|c| c.player()).map(|c| c.id)
    }

    /// Puts the player at the wheel of a tapped car, with the controls as its driver had
    /// them. The autopilot gets back whichever one they were in.
    pub fn take_wheel(&mut self, id: CarId) -> Result<(), String> {
        if !self.car(id).is_some_and(Car::tapped) {
            return Err("Tap that car first.".into());
        }
        if self.player_car() == Some(id) {
            return Ok(());
        }
        self.release_wheel();
        if let Some(full) = self.car_mut(id).and_then(|c| c.full.as_deref_mut()) {
            let s = full.vehicle.state();
            full.driver = Driver::Player(DriverInput {
                throttle: s.throttle,
                brake: s.brake,
                steering_deg: s.steering_deg,
                // Even if the autopilot hasn't set off yet: in Park the pedals seem dead.
                selector: GearSelector::Drive,
                turn_stalk: s.turn_stalk,
                hazard_switch: s.hazard_switch,
                headlight_switch: s.headlight_switch,
                horn: false,
                doors_open: s.doors_open,
            });
        }
        Ok(())
    }

    /// Has the autopilot drive on.
    pub fn release_wheel(&mut self) {
        for full in self.cars.iter_mut().filter_map(|c| c.full.as_deref_mut()) {
            if matches!(full.driver, Driver::Player(_)) {
                full.driver = Driver::Ai(Autopilot::driving());
            }
        }
    }

    /// Sets the controls of the car the player is sitting in, if any.
    pub fn set_player_input(&mut self, input: DriverInput) {
        for car in &mut self.cars {
            if let Some(FullCar { driver: Driver::Player(current), .. }) = car.full.as_deref_mut() {
                *current = input.clone();
            }
        }
    }

    /// Advances every car by `dt` (keep it at 1 ms while anything is tapped),
    /// appending each tapped car's traffic to `out` with its car's id.
    pub fn step(&mut self, dt: Duration, out: &mut Vec<(CarId, BusEvent)>) {
        let replan = self.last_plan.is_none_or(|last| self.now - last >= REPLAN);
        if replan {
            self.rebuild_occupancy();
            self.last_plan = Some(self.now);
        }
        let t = self.now.as_secs_f64();
        for car in &mut self.cars {
            if matches!(car.bound, Bound::TownUntil(until) if self.now >= until) {
                car.bound = Bound::Expressway;
            }
        }
        for i in 0..self.cars.len() {
            if replan || self.cars[i].tapped() {
                let plan = self.plan(i, t);
                self.cars[i].plan = plan;
            }
        }
        let net = Arc::clone(&self.net);
        let mut scratch = std::mem::take(&mut self.scratch);
        for car in &mut self.cars {
            let plan = car.plan;
            advance(car, &net, plan, t, dt, &mut scratch);
            let full = car.full.as_deref();
            let seen = scratch.drain(..).filter(|e| full.is_some_and(|f| f.reaches(e.bus)));
            out.extend(seen.map(|e| (car.id, e)));
        }
        self.scratch = scratch;
        self.now += dt;
    }

    fn rebuild_occupancy(&mut self) {
        for lane in &mut self.occupancy {
            lane.clear();
        }
        for counts in &mut self.in_box {
            counts.iter_mut().for_each(|c| *c = 0);
        }
        for (i, car) in self.cars.iter().enumerate() {
            if car.ghost() {
                continue;
            }
            self.occupancy[car.lane].push((car.s, i));
            if let LaneKind::Connector { junction, approach, .. } = self.net.lane(car.lane).kind {
                self.in_box[junction][approach] += 1;
            }
        }
        for lane in &mut self.occupancy {
            if lane.len() > 1 {
                lane.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            }
        }
    }

    /// Decides one car's acceleration and indicator for this step.
    fn plan(&self, i: usize, t: f64) -> Plan {
        let car = &self.cars[i];
        if car.player() {
            return Plan::default();
        }
        let net = &*self.net;
        let p = car.personality;
        let v = car.v;
        let lane = net.lane(car.lane);
        let v0 = (lane.speed_limit_kph / 3.6 * p.speed).max(1.0);
        let mut plan = Plan { decision: car.decision, ..Plan::default() };

        // Cars ahead, in this lane or about to be, as how strongly they hold this driver back
        // (the Intelligent Driver Model's interaction). The strongest counts, which isn't
        // always the nearest: that one may be moving, and the next one standing.
        let a_max = p.accel;
        let (mut interaction, mut held_by) = (0.0, "");
        let mut obstruct = |gap: f64, speed: f64, why: &'static str| {
            let dv = v - speed;
            let s_star = MIN_GAP + (v * p.headway + v * dv / (2.0 * (a_max * COMFORT_DECEL).sqrt())).max(0.0);
            let strength = (s_star / gap.max(0.05)).powi(2);
            if strength > interaction {
                (interaction, held_by) = (strength, why);
            }
        };
        let mut v_target = v0;
        // The nearest point where this driver must stop.
        let mut stop: Option<(f64, &'static str)> = None;
        let mut stop_at = |d: f64, why: &'static str| {
            if stop.is_none_or(|(s, _)| d < s) {
                stop = Some((d, why));
            }
        };

        // The car ahead on this lane.
        let occ = &self.occupancy[car.lane];
        let me = occ.partition_point(|&(s, j)| (s, j) <= (car.s, i));
        if let Some(&(s2, j)) = occ.get(me) {
            obstruct(s2 - car.s - CAR_LENGTH, self.cars[j].v, "leader");
        }
        for (gap, speed) in self.beside_the_lane(lane, car.s) {
            obstruct(gap, speed, "ramp");
        }

        // Walk the route ahead.
        let mut lane_id = car.lane;
        let mut d_end = lane.path.length() - car.s; // distance to the end of `lane_id`
        let mut leader_found = occ.get(me).is_some();
        let mut junction_checked = false;
        for &next in &car.route {
            if d_end > LOOKAHEAD_M {
                break;
            }
            let here = net.lane(lane_id);
            // Lights and the junction box, at the first junction ahead.
            if !junction_checked && here.approach.is_some() && net.lane(next).is_connector() {
                junction_checked = true;
                if let Some((d, why)) = self.junction_stop(car, lane_id, next, d_end, v, t, &mut plan) {
                    stop_at(d, why);
                }
            }
            // Give way where this lane merges: slot in behind whoever is
            // alongside, follow whoever is ahead on the other lane.
            if !here.yield_to.is_empty() && d_end < 150.0 {
                for (d_other, v_other) in self.merging_traffic(here, d_end, v) {
                    match d_other {
                        Some(gap) => obstruct(gap, v_other, "merge"),
                        None => {
                            v_target = v_target.min((v_other - 3.0).max(0.0));
                            // Wait where there's still room beside the other lane.
                            let wait_at = d_end - here.shared;
                            if wait_at < v * v / (2.0 * MERGE_DECEL) + 10.0 {
                                stop_at(wait_at, "merge");
                            }
                        }
                    }
                }
            }
            // Slow down in time for a slower lane.
            let limit = net.lane(next).speed_limit_kph / 3.6 * p.speed.min(1.0);
            v_target = v_target.min((limit * limit + 2.0 * COMFORT_DECEL * d_end).sqrt());
            // The first car on the lanes ahead.
            let first = self.occupancy[next].first().filter(|_| !leader_found);
            if let Some(&(s2, j)) = first {
                leader_found = true;
                obstruct(d_end + s2 - CAR_LENGTH, self.cars[j].v, "leader ahead");
            }
            for (gap, speed) in self.beside_the_lane(net.lane(next), -d_end) {
                obstruct(gap, speed, "ramp");
            }
            lane_id = next;
            d_end += net.lane(next).path.length();
        }

        // Intelligent Driver Model.
        plan.why = held_by;
        let free = 1.0 - (v / v0).powi(4);
        let mut accel = a_max * (free - interaction);
        if v_target < v0 && 2.0 * (v_target - v) < accel {
            accel = 2.0 * (v_target - v);
            plan.why = "slower lane";
        }
        // Stop lines: follow a comfortable braking profile down to the line,
        // rather than IDM, which brakes far harder than needed for a fixed point.
        if let Some((d, why)) = stop {
            let gap = (d - 1.0).max(0.0);
            let profile = (2.0 * COMFORT_DECEL * gap).sqrt();
            let needed = v * v / (2.0 * gap.max(0.1));
            let mut a = 2.0 * (profile - v);
            if needed > 0.8 * COMFORT_DECEL {
                a = a.min(-needed);
            }
            if a < accel {
                accel = a;
                plan.why = why;
            }
        }
        plan.accel = accel.clamp(-MAX_DECEL, a_max);
        plan.stalk = self.indicator(car);
        plan
    }

    /// Where (if anywhere) a car must stop at the junction at the end of
    /// `lane`, `d_end` ahead, before taking `connector`. Updates its amber decision.
    #[allow(clippy::too_many_arguments)]
    fn junction_stop(
        &self,
        car: &Car,
        lane: LaneId,
        connector: LaneId,
        d_end: f64,
        v: f64,
        t: f64,
        plan: &mut Plan,
    ) -> Option<(f64, &'static str)> {
        let net = &*self.net;
        let (j, approach) = net.lane(lane).approach?;
        let jn = &net.junctions[j];
        if jn.all_way_stop {
            return self.stop_sign(car, lane, connector, d_end, v, t, plan);
        }
        let decided = plan.decision.filter(|(l, _)| *l == lane).map(|(_, go)| go);
        let mut why = "light";
        let mut go = match jn.signal.map(|_| jn.light(approach, t)) {
            None | Some(Light::Green) => {
                plan.decision = None;
                true
            }
            Some(Light::Amber) => match decided {
                Some(go) => go,
                None => {
                    // Too close to stop in comfort: carry on through.
                    let go = car.personality.runs_reds || v * v / (2.0 * AMBER_DECEL) > d_end - 1.0;
                    plan.decision = Some((lane, go));
                    go
                }
            },
            Some(Light::Red) => {
                decided == Some(true) || {
                    let fresh = jn.light(approach, t - FRESH_RED_SECS) != Light::Red;
                    let run = car.personality.runs_reds && fresh && d_end < 25.0 && v > 4.0;
                    if run {
                        plan.decision = Some((lane, true));
                    }
                    run
                }
            }
        };
        if go && d_end < 50.0 && d_end > 1.5 {
            // Wait for the box to clear of crossing traffic.
            if jn.signal.is_some() && self.in_box[j].iter().enumerate().any(|(a, &n)| a != approach && n > 0) {
                go = false;
                why = "box";
            }
            // Don't enter unless there's room on the far side.
            let exit = net.lane(connector).next[0];
            let blocked =
                self.occupancy[exit].first().is_some_and(|&(s, k)| s < CAR_LENGTH + 4.0 && self.cars[k].v < 3.0);
            if blocked {
                go = false;
                why = "exit";
            }
        }
        (!go).then_some((d_end, why))
    }

    /// The same, where everyone has to stop. Cars cross one at a time, and whoever is first
    /// in line goes when it's their approach's turn, or when nobody else is waiting.
    #[allow(clippy::too_many_arguments)]
    fn stop_sign(
        &self,
        car: &Car,
        lane: LaneId,
        connector: LaneId,
        d_end: f64,
        v: f64,
        t: f64,
        plan: &mut Plan,
    ) -> Option<(f64, &'static str)> {
        let net = &*self.net;
        let (j, approach) = net.lane(lane).approach?;
        let jn = &net.junctions[j];
        let at_line = |d: f64, v: f64| d < STOP_LINE_M && v < STOPPED_MPS;
        if car.lane != lane || d_end > STOP_LINE_M {
            plan.decision = None; // it may be left from the last time here
            return Some((d_end, "stop sign"));
        }
        if plan.decision == Some((lane, true)) {
            return None;
        }
        // The turn goes round, so that nobody waits for ever.
        let n = jn.approaches.len();
        let rank = |a: usize| (a + (t / STOP_TURN_SECS) as usize) % n;
        let others_wait = jn.approaches.iter().enumerate().all(|(a, other)| {
            let Some(&(s, k)) = self.occupancy[other.lane_in].last().filter(|_| a != approach) else { return true };
            let first = &self.cars[k];
            let going = first.decision == Some((other.lane_in, true));
            let waiting = at_line(net.lane(other.lane_in).path.length() - s, first.v) && !first.player();
            !going && (!waiting || rank(approach) < rank(a))
        });
        let exit = net.lane(connector).next[0];
        let room = self.occupancy[exit].first().is_none_or(|&(s, _)| s > CAR_LENGTH + 6.0);
        if at_line(d_end, v) && others_wait && room && self.in_box[j].iter().all(|&n| n == 0) {
            plan.decision = Some((lane, true));
            return None;
        }
        Some((d_end, "stop sign"))
    }

    /// Cars ahead on lanes that begin or end where `lane` does, for as long as they're still,
    /// or already, in the way on it: how far ahead of a car `s` metres along, and their speed.
    fn beside_the_lane(&self, lane: &Lane, s: f64) -> Vec<(f64, f64)> {
        let net = &*self.net;
        let mut found = Vec::new();
        let mut see = |s2: f64, v: f64| {
            if s2 > s + 0.5 {
                found.push(((s2 - s - CAR_LENGTH).max(0.1), v));
            }
        };
        for &other in &lane.same_start {
            for &(s2, k) in self.occupancy[other].iter().filter(|o| o.0 < net.lane(other).shared) {
                see(s2, self.cars[k].v);
            }
        }
        // Whoever gives way sees to that in `merging_traffic`.
        for &other in lane.same_end.iter().filter(|_| lane.yield_to.is_empty()) {
            let length = net.lane(other).path.length();
            for &(s2, k) in self.occupancy[other].iter().filter(|o| length - o.0 < net.lane(other).shared) {
                see(lane.path.length() - (length - s2), self.cars[k].v);
            }
        }
        found
    }

    /// Cars on the lanes this one merges into, as seen by a driver `d_end`
    /// from the merge. Each is `(Some(gap), speed)` for a car far enough ahead
    /// to follow, or `(None, speed)` for one alongside or just behind, which
    /// this driver must drop back from and let past.
    fn merging_traffic(&self, from: &Lane, d_end: f64, v: f64) -> Vec<(Option<f64>, f64)> {
        let mut found = Vec::new();
        // Whoever is slow minds how fast the others are.
        let reach = |other: f64| other * 1.4 + (other - v).max(0.0) * 2.0;
        // Once moving over, it has its place, and only follows who's ahead.
        let has_place = d_end <= from.shared;
        for &lane in &from.yield_to {
            let len = self.net.lane(lane).path.length();
            for &(s, k) in &self.occupancy[lane] {
                let d = len - s; // its distance to the merge
                let vk = self.cars[k].v;
                if d < d_end - CAR_LENGTH - 2.0 || (has_place && d < d_end) {
                    found.push((Some((d_end - d - CAR_LENGTH).max(0.1)), vk));
                } else if has_place {
                    continue;
                } else if d < d_end + CAR_LENGTH + 2.0 + reach(vk) && d < 150.0 {
                    found.push((None, vk));
                }
            }
        }
        found
    }

    /// Which way the driver is indicating: before and during a turn, and
    /// moving into and out of the expressway's right lane.
    fn indicator(&self, car: &Car) -> TurnStalk {
        let net = &*self.net;
        let lane = net.lane(car.lane);
        let len = lane.path.length();
        let dir = |turn: Turn| match turn {
            Turn::Left => TurnStalk::Left,
            Turn::Right => TurnStalk::Right,
            Turn::Straight => TurnStalk::Off,
        };
        if let Some(turn) = lane.turn() {
            // Self-cancels as the wheel straightens.
            return if car.s < len * 0.6 { dir(turn) } else { TurnStalk::Off };
        }
        if lane.begins_right && car.s < 45.0 {
            return TurnStalk::Right;
        }
        if lane.ends_left && len - car.s < 110.0 {
            return TurnStalk::Left;
        }
        let lead = (car.v * 3.0).max(30.0);
        let to_end = len - car.s;
        if let Some(&next) = car.route.front().filter(|_| to_end < lead) {
            let next_lane = net.lane(next);
            if let Some(turn) = next_lane.turn() {
                return dir(turn);
            }
            if next_lane.begins_right {
                return TurnStalk::Right;
            }
        }
        TurnStalk::Off
    }

    /// Every car, for drawing.
    pub fn views(&self) -> Vec<CarView> {
        let t = self.now.as_secs_f64();
        self.cars
            .iter()
            .map(|car| {
                let pose = car.pose(&self.net);
                let (z, slope) = self.net.elevation(car.lane, car.s);
                let (lamps, wheel) = match &car.full {
                    Some(full) => {
                        let o = full.vehicle.outputs();
                        let st = full.vehicle.state();
                        let lamps = Lamps {
                            head: o.headlights,
                            left: o.left_indicator,
                            right: o.right_indicator,
                            brake: st.brake > 0.02,
                        };
                        (lamps, st.steering_deg.to_radians() / STEERING_RATIO)
                    }
                    None => {
                        let flash = (t * 1.5).fract() < 0.5;
                        let lamps = Lamps {
                            head: car.personality.lights_on,
                            left: flash && car.stalk == TurnStalk::Left,
                            right: flash && car.stalk == TurnStalk::Right,
                            brake: car.foot.braking(),
                        };
                        let k = self.net.lane(car.lane).path.curvature_at(car.s);
                        (lamps, (WHEELBASE_M * k).atan())
                    }
                };
                CarView {
                    id: car.id,
                    x: pose.x,
                    y: pose.y,
                    z,
                    slope,
                    heading: pose.heading,
                    road_wheel_angle: wheel,
                    wheel_spin: car.wheel_spin,
                    lamps,
                    real_lamps: car.full.is_some() || (car.curb > 0.0 && car.v == 0.0),
                    engine: match &car.full {
                        Some(full) => {
                            let s = full.vehicle.state();
                            EngineView::Real { rpm: s.engine_rpm, throttle: s.throttle }
                        }
                        None => EngineView::Pulling(car.accel),
                    },
                    // Nobody in the traffic honks, so there's nothing to guess for the others.
                    horn: car.full.as_ref().map_or(HornView::default(), |full| {
                        let o = full.vehicle.outputs();
                        HornView { sounding: o.horn, honks: o.honks }
                    }),
                    look: car.look.clone(),
                    plate: car.plate.clone(),
                    tapped: car.tapped() && !self.anonymous_taps,
                    speed_kph: car.v.abs() * 3.6,
                    place: self.net.describe(car.lane),
                }
            })
            .collect()
    }

    /// The active car, in detail.
    pub fn active_snapshot(&self) -> CarSnapshot {
        self.snapshot(self.viewed())
    }

    /// A tapped car and one of its buses, in detail.
    pub fn snapshot(&self, view: Option<(CarId, BusId)>) -> CarSnapshot {
        let Some((car, bus)) = view.and_then(|(id, bus)| Some((self.car(id)?, bus))) else {
            return CarSnapshot { now: self.now, ..Default::default() };
        };
        // What can be seen from outside is the watched car's, what's on the bus the tapped one's.
        let seen = self.watched_from(Some(car.id)).and_then(|id| self.car(id)).unwrap_or(car);
        let pose = seen.pose(&self.net);
        let mut snap = CarSnapshot {
            now: self.now,
            x: pose.x,
            y: pose.y,
            heading: pose.heading,
            speed_kph: seen.v.abs() * 3.6,
            place: self.net.describe(seen.lane),
            dashboard: self.dashboard,
            ..Default::default()
        };
        if let Some(full) = &seen.full {
            let state = full.vehicle.state();
            snap.speed_kph = state.speed_kph();
            snap.road_wheel_angle = state.steering_deg.to_radians() / STEERING_RATIO;
            snap.brake = state.brake;
            snap.state = Some(state.clone());
        }
        if let Some(full) = &car.full {
            snap.outputs = full.vehicle.outputs().clone();
            let layout = full.vehicle.layout();
            snap.model = format!("{} {}", layout.make, layout.model);
            snap.make = layout.make.clone();
            snap.buses = layout
                .buses
                .iter()
                .zip(&full.tx)
                .enumerate()
                .map(|(i, (b, tx))| BusInfo {
                    name: b.name.clone(),
                    bitrate: b.config.nominal_bitrate,
                    fd_bitrate: b.fd.then_some(b.config.data_bitrate),
                    sending: !tx.idle(),
                    reachable: full.reaches(BusId(i as u8)),
                })
                .collect();
            snap.bus = bus;
            snap.alerts = full.vehicle.ids().map(|ids| ids.alerts().copied().collect());
            snap.bus_busy = full.vehicle.bus(bus).map_or(Duration::ZERO, |b| b.stats().busy);
            snap.player_driving = matches!(full.driver, Driver::Player(_));
            snap.stats = *full.vehicle.stats();
        }
        snap
    }
}

/// Moves one car on by `dt`.
fn advance(car: &mut Car, net: &RoadNetwork, plan: Plan, t: f64, dt: Duration, events: &mut Vec<BusEvent>) {
    let dts = dt.as_secs_f64();
    car.decision = plan.decision;
    car.stalk = plan.stalk;
    match car.full.as_deref_mut() {
        None => {
            car.accel = plan.accel;
            car.v = (car.v + plan.accel * dts).max(0.0);
            car.foot.update(t, car.v, plan.accel);
        }
        Some(full) => {
            for (i, tx) in full.tx.iter_mut().enumerate() {
                tx.pump(&mut full.vehicle, BusId(i as u8));
            }
            if let Some(workshop) = &mut full.workshop {
                let now = full.vehicle.now();
                workshop.poll(&mut full.vehicle, full.tx.iter().any(|tx| tx.tester.busy(now)));
            }
            let input = match &mut full.driver {
                Driver::Ai(autopilot) => {
                    let k = net.lane(car.lane).path.curvature_at(car.s);
                    autopilot.input(t, car.v, plan.accel, k, plan.stalk)
                }
                Driver::Player(input) => input.clone(),
            };
            let first = events.len();
            full.vehicle.advance(dt, &input, events);
            for e in &events[first..] {
                full.tx[e.bus.index()].tester.listen(&e.frame, e.timestamp);
                if let Some(workshop) = &mut full.workshop {
                    workshop.listen(e);
                }
            }
            let v = full.vehicle.state().speed_mps;
            car.accel = (v - car.v) / dts;
            car.v = v;
        }
    }

    let travelled = car.v * dts;
    car.wheel_spin = (car.wheel_spin + travelled / WHEEL_RADIUS_M).rem_euclid(std::f64::consts::TAU);
    if car.full.is_none() {
        car.odometer_km += travelled.abs() / 1000.0;
    }
    car.s = (car.s + travelled).max(0.0); // reversing stops at the start of the lane
    let mut len = net.lane(car.lane).path.length();
    while car.s > len {
        car.s -= len;
        car.lane = car.route.pop_front().unwrap_or_else(|| net.lane(car.lane).next[0]);
        car.decision = None;
        len = net.lane(car.lane).path.length();
    }
    car.extend_route(net);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::sim::cities::{City, CityType};

    fn city() -> Arc<RoadNetwork> {
        Arc::new(RoadNetwork::city(1))
    }

    /// The player can take over on the move, drive badly, and hand the car back.
    #[test]
    fn the_wheel_changes_hands() {
        for seed in 0..6 {
            let mut world = World::new(city(), seed, 30);
            let mut out = Vec::new();
            let mut run = |world: &mut World, secs: u32| {
                for _ in 0..secs * 1000 {
                    world.step(Duration::from_millis(1), &mut out);
                }
                out.clear();
            };
            let id = world.cars()[0].id;
            assert!(world.take_wheel(id).is_err(), "it isn't tapped");
            world.tap(id).unwrap();
            run(&mut world, 5);
            let before = world.snapshot(Some((id, BusId(0)))).state.unwrap();
            world.take_wheel(id).unwrap();
            let held = world.player_input().unwrap().clone();
            assert_eq!((held.throttle, held.brake, held.headlight_switch), (before.throttle, before.brake, true));
            world.set_player_input(DriverInput { throttle: 0.5, brake: 0.0, ..held.clone() });
            run(&mut world, 8);
            assert!(world.car(id).unwrap().v > 8.0, "seed {seed}: the pedals work");
            world.set_player_input(DriverInput { throttle: 0.0, brake: 1.0, ..held.clone() });
            run(&mut world, 8);
            assert_eq!(world.car(id).unwrap().v, 0.0);
            let gear = [GearSelector::Park, GearSelector::Reverse][seed as usize % 2];
            world.set_player_input(DriverInput { throttle: 0.2, brake: 0.0, selector: gear, ..held });
            run(&mut world, 2);
            world.release_wheel();
            assert!(world.player_car().is_none() && world.player_input().is_none());
            let from = world.car(id).unwrap().odometer_km();
            run(&mut world, 90);
            let drove = world.car(id).unwrap().odometer_km() - from;
            assert!(drove > 0.1, "seed {seed}: the autopilot drove only {drove} km");
        }
    }

    /// Three minutes of a busy city at 10 ms steps: nobody crashes, nobody
    /// gets stuck, lights are obeyed (bar the odd red-runner), and traffic
    /// uses the expressway.
    #[test]
    fn traffic_flows_safely() {
        flows_safely(1.into(), 4, 45, true);
    }

    #[test]
    fn traffic_flows_safely_in_every_type_of_city() {
        for kind in CityType::ALL {
            for number in 1..9 {
                flows_safely(City::new(kind, number), number, 45, false);
            }
        }
        // The interchange is busy, so more of those.
        for number in 9..25 {
            flows_safely(City::new(CityType::Crossing, number), number, 45, false);
        }
    }

    /// Where lanes join, a queue builds up. Nobody runs into it, or into each other.
    #[test]
    fn expressways_cope_with_heavy_traffic() {
        for kind in CityType::ALL {
            for number in 20..25 {
                flows_safely(City::new(kind, number), number, 110, false);
            }
        }
    }

    /// `strict`: nobody may touch anyone anywhere. Otherwise it's allowed while crossing at
    /// lights, where now and then somebody rolls over the line before the box is clear.
    fn flows_safely(city: City, seed: u64, cars: usize, strict: bool) {
        let net = Arc::new(RoadNetwork::new(city));
        let mut world = World::new(Arc::clone(&net), seed, cars);
        assert_eq!(world.cars().len(), cars);
        let start: Vec<f64> = world.cars().iter().map(|c| c.odometer_km).collect();
        let mut out = Vec::new();
        let mut lane_of: BTreeMap<CarId, LaneId> = world.cars().iter().map(|c| (c.id, c.lane)).collect();
        let mut red_entries = 0;
        let mut runner_entries = 0;
        let mut on_expressway = std::collections::BTreeSet::new();
        let dt = Duration::from_millis(10);
        for step in 0..18_000 {
            world.step(dt, &mut out);
            let t = world.now().as_secs_f64();
            for car in world.cars() {
                let prev = lane_of.insert(car.id, car.lane).unwrap();
                if prev != car.lane
                    && net.lane(car.lane).is_connector()
                    && net.light_at_end(prev, t) == Some(Light::Red)
                    && net.light_at_end(prev, t - 1.0) == Some(Light::Red)
                {
                    if car.personality.runs_reds {
                        runner_entries += 1;
                    } else {
                        red_entries += 1;
                    }
                }
                if net.on_expressway(car.lane) {
                    on_expressway.insert(car.id);
                }
            }
            if step % 10 == 0 {
                let views = world.views();
                for (a, va) in views.iter().enumerate() {
                    for vb in &views[a + 1..] {
                        let d = (va.x - vb.x).hypot(va.y - vb.y).hypot(va.z - vb.z);
                        let at_lights = [va.id, vb.id].iter().any(|&id| {
                            let lane = net.lane(world.car(id).unwrap().lane).kind;
                            matches!(lane, LaneKind::Connector { junction, .. } if net.junctions[junction].signal.is_some())
                        });
                        assert!(
                            d > 2.0 || (at_lights && !strict),
                            "{city:?} t={t:.2}: cars {} and {} collided at {} ({d:.2} m)",
                            va.id,
                            vb.id,
                            va.place
                        );
                    }
                }
            }
        }
        assert!(out.is_empty(), "no car is tapped, so no bus traffic");
        for (car, km0) in world.cars().iter().zip(start) {
            let moved = (car.odometer_km - km0) * 1000.0;
            assert!(
                moved > if cars > 50 { 200.0 } else { 400.0 },
                "{city:?}: car {} only moved {moved:.0} m (now {})",
                car.id,
                net.describe(car.lane)
            );
        }
        assert_eq!(red_entries, 0, "law-abiding drivers entered on red");
        let _ = runner_entries;
        assert!(on_expressway.len() >= 3, "only {} cars used the expressway", on_expressway.len());
    }

    #[test]
    fn tapping_a_moving_car_joins_the_clock_at_speed() {
        let mut world = World::new(city(), 2, 20);
        let mut out = Vec::new();
        for _ in 0..1000 {
            world.step(Duration::from_millis(10), &mut out);
        }
        let car = world.cars().iter().max_by(|a, b| a.v.total_cmp(&b.v)).unwrap();
        let (id, v, odo) = (car.id, car.v, car.odometer_km);
        assert!(v > 5.0);
        world.tap(id).unwrap();
        assert_eq!(world.active(), Some(id));
        let t0 = world.now();
        for _ in 0..500 {
            world.step(Duration::from_millis(1), &mut out);
        }
        assert!(!out.is_empty() && out.iter().all(|(c, e)| *c == id && e.timestamp >= t0));
        let snap = world.active_snapshot();
        assert!((snap.speed_kph - v * 3.6).abs() < 15.0, "{} vs {}", snap.speed_kph, v * 3.6);
        assert!(matches!(snap.state.as_ref().unwrap().gear, vehicle_sim::Gear::Drive(n) if n >= 2));
        // The cluster integrates distance from the speed it's told.
        assert!((world.car(id).unwrap().odometer_km() - odo).abs() < 0.1);

        world.untap(id).unwrap();
        assert_eq!(world.active(), None);
        out.clear();
        world.step(Duration::from_millis(1), &mut out);
        assert!(out.is_empty());
        assert!(world.car(id).unwrap().odometer_km() >= odo);
    }

    /// A Kestrel sedan has three buses. Each has its own transmitter, and the view
    /// stays on the bus last picked for that car.
    #[test]
    fn tapping_a_gatewayed_car_gives_three_buses() {
        let mut world = World::new(city(), 2, 20);
        world.cars.iter_mut().for_each(|c| c.make = 0);
        let by_body = |w: &World, body| w.cars().iter().find(|c| c.look.body == body).unwrap().id;
        let (sedan, hatch) = (by_body(&world, Body::Sedan), by_body(&world, Body::Hatchback));
        world.tap(sedan).unwrap();
        world.tap(hatch).unwrap();
        assert_eq!(world.active_snapshot().buses.len(), 3);
        assert!(world.view_bus(BusId(1)) && !world.view_bus(BusId(3)));
        assert_eq!(world.viewed(), Some((sedan, BusId(1))));

        let stalk = CanFrame::classic(can_core::CanId::Standard(0x25F), &[0, 0, 1, 0, 0, 0, 0, 0]).unwrap();
        world.active_full_mut().unwrap().viewed_tx_mut().once.push(stalk);
        let mut out = Vec::new();
        for _ in 0..50 {
            world.step(Duration::from_millis(1), &mut out);
        }
        let mine: Vec<_> = out.iter().filter(|(_, e)| e.origin == NodeId::ATTACKER).map(|(c, e)| (*c, e.bus)).collect();
        assert_eq!(mine, [(sedan, BusId(1))]);

        world.set_active(hatch);
        assert_eq!(world.viewed(), Some((hatch, BusId(0))));
        assert_eq!(world.active_snapshot().buses.len(), 1);
        assert!(!world.view_bus(BusId(1)), "a hatchback has one bus");
        world.set_active(sedan);
        assert_eq!(world.viewed(), Some((sedan, BusId(1))));
    }

    #[test]
    fn traffic_mixes_makes_without_changing_how_it_drives() {
        let drive = |makes: u64| {
            let mut world = World::new(city(), 2, 30);
            world.use_makes(makes);
            for _ in 0..500 {
                world.step(Duration::from_millis(10), &mut Vec::new());
            }
            world
        };
        let mut world = drive(1);
        let places = |w: &World| w.cars().iter().map(|c| (c.lane, c.s)).collect::<Vec<_>>();
        assert_eq!(places(&world), places(&drive(2)));

        let mut seen = std::collections::BTreeMap::<String, VehicleLayout>::new();
        let ids: Vec<CarId> = world.cars().iter().map(|c| c.id).collect();
        for id in ids {
            world.tap(id).unwrap();
            let (look, snap) = (world.car(id).unwrap().look.clone(), world.active_snapshot());
            let layout = world.active_full().unwrap().vehicle.layout().clone();
            assert_eq!(snap.make, layout.make);
            assert_eq!(layout.buses.len() > 1, matches!(look.body, Body::Sedan | Body::Van));
            // Every car of a model speaks the same language.
            assert_eq!(*seen.entry(snap.model).or_insert_with(|| layout.clone()), layout);
            world.untap(id).unwrap();
        }
        let makes: std::collections::HashSet<&str> = seen.values().map(|l| l.make.as_str()).collect();
        assert!(makes.len() == 1 + OTHER_MAKES && makes.contains("Kestrel Motors"), "{makes:?}");
    }

    #[test]
    fn taps_are_limited_and_missions_keep_theirs() {
        let net = city();
        let mut world = World::new(Arc::clone(&net), 3, 10);
        let mission = world.add(NewCar {
            spot: net.parking,
            look: CarLook::red_hatchback(),
            personality: Personality::steady(),
            odometer_km: 1000.0,
            tapped: Some(TapDriver::Player),
            parked: true,
            make: None,
        });
        assert_eq!(world.active(), Some(mission));
        assert!(world.untap(mission).is_err());
        let others: Vec<CarId> = world.cars().iter().map(|c| c.id).filter(|&id| id != mission).collect();
        for &id in &others[..MAX_TAPS - 1] {
            world.tap(id).unwrap();
        }
        assert!(world.tap(others[MAX_TAPS]).is_err());
        assert!(world.set_active(others[0]));
        assert!(!world.set_active(others[MAX_TAPS]));
        assert_eq!(world.taps().len(), MAX_TAPS);
    }

    /// The mission car, driven by the AI: starts in Park, drives off, stops
    /// for lights, indicates for turns.
    #[test]
    fn mission_car_drives_the_city() {
        mission_car_drives(1.into(), 120);
        for kind in [CityType::Suburbs, CityType::Country, CityType::Crossing] {
            for number in 1..4 {
                mission_car_drives(City::new(kind, number), 420);
            }
        }
    }

    fn mission_car_drives(city: City, secs: u32) {
        let net = Arc::new(RoadNetwork::new(city));
        let mut world = World::new(Arc::clone(&net), 5, 30);
        let id = world.add(NewCar {
            spot: net.drive_start,
            look: CarLook::red_hatchback(),
            personality: Personality::steady(),
            odometer_km: 48_000.0,
            tapped: Some(TapDriver::Ai),
            parked: false,
            make: None,
        });
        let mut out = Vec::new();
        let (mut max_kph, mut stopped_at_light, mut left, mut right) = (0.0f64, false, false, false);
        for _ in 0..secs * 1000 {
            world.step(Duration::from_millis(1), &mut out);
            out.clear();
            let snap = world.active_snapshot();
            assert_eq!(world.active(), Some(id));
            max_kph = max_kph.max(snap.speed_kph);
            let car = world.car(id).unwrap();
            let lane = net.lane(car.lane);
            if lane.approach.is_some()
                && snap.speed_kph < 0.5
                && lane.path.length() - car.s < 10.0
                && snap.now.as_secs_f64() > 5.0
            {
                stopped_at_light = true;
            }
            left |= snap.outputs.left_blinking;
            right |= snap.outputs.right_blinking;
        }
        assert!(max_kph > 40.0, "{city:?}: top speed {max_kph}");
        assert!(stopped_at_light && left && right, "{city:?}: light {stopped_at_light} left {left} right {right}");
    }
}

/// `cargo test -p hacars traffic_report -- --ignored --nocapture` prints how
/// the traffic behaves over ten simulated minutes, for tuning.
#[cfg(test)]
mod report {
    use super::*;

    /// Nobody's brake lights flicker: whatever they do lasts long enough to see.
    #[test]
    fn brake_lights_do_not_flicker() {
        let mut world = World::new(Arc::new(RoadNetwork::city(1)), 4, 40);
        let ids: Vec<CarId> = world.cars().iter().map(|c| c.id).take(5).collect();
        for id in ids {
            world.tap(id).unwrap();
        }
        let dt = Duration::from_millis(10);
        // Per car: the lamp, and since when.
        let mut lamps: Vec<(bool, f64)> = world.views().iter().map(|v| (v.lamps.brake, 0.0)).collect();
        // Changes, and those that came too soon after the last one: untapped cars, then tapped.
        let mut changes = [[0u32; 2]; 2];
        let mut example = None;
        for _ in 0..12_000 {
            world.step(dt, &mut Vec::new());
            let t = world.now().as_secs_f64();
            for (k, view) in world.views().iter().enumerate() {
                let (was, since) = lamps[k];
                if view.lamps.brake != was {
                    let tapped = usize::from(world.cars()[k].tapped());
                    changes[tapped][0] += 1;
                    if since > 0.0 && t - since < 0.4 {
                        changes[tapped][1] += 1;
                        example = Some((view.id, t, t - since, world.cars()[k].plan.why));
                    }
                    lamps[k] = (view.lamps.brake, t);
                }
            }
        }
        println!("[changes, too soon], untapped and tapped: {changes:?}");
        assert!(changes[0][0] > 100 && changes[1][0] > 10, "they do brake: {changes:?}");
        assert!(changes[0][1] + changes[1][1] == 0, "{changes:?}, such as {example:?}");
    }

    #[test]
    #[ignore]
    fn traffic_report() {
        let net = Arc::new(RoadNetwork::city(1));
        let mut world = World::new(Arc::clone(&net), 4, 40);
        let mut out = Vec::new();
        let dt = Duration::from_millis(10);
        let (mut stopped, mut samples, mut harsh, mut speed_sum) = (0u64, 0u64, 0u64, 0.0);
        let mut min_gap = f64::INFINITY;
        let mut harsh_where = std::collections::BTreeMap::<String, u32>::new();
        let mut red_runs = 0;
        let mut prev: Vec<LaneId> = world.cars().iter().map(|c| c.lane).collect();
        for _ in 0..60_000 {
            world.step(dt, &mut out);
            let t = world.now().as_secs_f64();
            for (k, car) in world.cars().iter().enumerate() {
                samples += 1;
                speed_sum += car.v;
                if car.v < 0.2 {
                    stopped += 1;
                }
                if car.accel < -5.0 {
                    harsh += 1;
                    *harsh_where.entry(car.plan.why.to_string()).or_default() += 1;
                }
                let entered = prev[k] != car.lane && net.lane(car.lane).is_connector();
                if entered && net.light_at_end(prev[k], t) == Some(Light::Red) {
                    red_runs += 1;
                }
                prev[k] = car.lane;
            }
            for lane in &world.occupancy {
                for w in lane.windows(2) {
                    min_gap = min_gap.min(w[1].0 - w[0].0);
                }
            }
        }
        let (mean, still) = (speed_sum / samples as f64 * 3.6, stopped as f64 / samples as f64 * 100.0);
        println!("10 min, 40 cars: mean speed {mean:.1} km/h, stopped {still:.0}% of the time");
        println!("harsh braking (< -5 m/s²), 10 ms samples, by cause: {harsh} {harsh_where:?}");
        println!("entered on red: {red_runs}; min same-lane spacing {min_gap:.2} m");
    }
}
