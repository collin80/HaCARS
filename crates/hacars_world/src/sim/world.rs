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
//!
//! **Contacts.** Cars are solid (see `bump.rs`). One that's touched leaves its rails until its
//! driver has steered back. Its place along the lane still counts for the traffic behind it.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, NodeId, SimTime};
use vehicle_sim::dynamics::Ground;
use vehicle_sim::ids::Alert;
use vehicle_sim::procgen::Make;
use vehicle_sim::rng::SimRng;
use vehicle_sim::{
    DriverInput, GearSelector, LockoutKind, TurnStalk, Vehicle, VehicleConfig, VehicleLayout, VehicleOutputs,
    VehicleState, VehicleStats,
};

use super::autopilot::{Autopilot, Foot, STEERING_RATIO, WHEELBASE_M, steering_wheel_deg};
use super::bump::{self, Loose, Solid};
use super::geom::{Pose2, heading_delta};
use super::roads::{
    Approach, CURB_OFFSET, LANE_WIDTH, Lane, LaneId, LaneKind, Light, ParkingSpot, RoadKind, RoadNetwork,
    SIDEWALK_WIDTH, STREET_HALF_WIDTH, Turn,
};
use super::solids::STEP;
use super::transmit::Transmitter;
use super::workshop::Workshop;

pub mod crew;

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
    /// One in a colour from the list, by its name.
    pub fn new(body: Body, color_name: &str) -> Self {
        let (color_name, color) = PAINTS.into_iter().find(|(name, _)| *name == color_name).unwrap_or(PAINTS[0]);
        Self { body, color, color_name }
    }

    /// One in any colour.
    pub fn any(body: Body, dice: u64) -> Self {
        let (color_name, color) = PAINTS[(dice % PAINTS.len() as u64) as usize];
        Self { body, color, color_name }
    }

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

    /// A small car of another make.
    pub fn teal_wagon() -> Self {
        Self { body: Body::Wagon, color: [0.10, 0.50, 0.52], color_name: "teal" }
    }

    /// A large one.
    pub fn green_sedan() -> Self {
        Self { body: Body::Sedan, color: [0.18, 0.45, 0.25], color_name: "green" }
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

/// What has hit a car.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct KnockView {
    /// How often something did.
    pub count: u32,
    /// How hard it was the last time: by how much it changed the car's speed (m/s).
    pub strength: f32,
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
    pub knocks: KnockView,
    /// How far its wheels fall behind the road under braking, as a share of its speed:
    /// 1 when they are locked, and in between while ABS works.
    pub tyre_slip: f32,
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
    /// How far the brake pedal can go, on the ground the car is on, before the wheels lock.
    /// The brake key stops there unless Shift is held. `None` before there's a car.
    pub firmest_brake: Option<f64>,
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
    /// The same for the other team, where there are two. Empty elsewhere.
    pub rival_tx: Vec<Transmitter>,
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
        Box::new(Self {
            vehicle,
            tx,
            rival_tx: Vec::new(),
            bus: BusId::default(),
            only_bus: None,
            workshop: None,
            driver,
        })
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
    /// Knocked off its rails, until it's back on them.
    loose: Option<Loose>,
    knocks: KnockView,
    last_knock: f64,
    /// Since when its driver has waited for a car that's in the way, and until when they
    /// creep on regardless and push it aside.
    waiting_since: Option<f64>,
    nudge_until: f64,
    /// The last thing they did was that. The next is to back off.
    nudged: bool,
    /// The lane it was on before this one.
    behind: Option<LaneId>,
    /// A car of a heist, and whether somebody sits in it: see [`crew`].
    crew: Option<bool>,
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
        if let Some(at) = self.loose.and_then(|l| l.free) {
            return at;
        }
        let rail = net.lane(self.lane).path.pose_at(self.s);
        match &self.loose {
            None => rail.shifted(-self.curb),
            Some(l) => {
                let at = rail.shifted(l.side - self.curb);
                Pose2::new(at.x, at.y, at.heading + l.yaw)
            }
        }
    }

    /// How high it is, and how steeply the road climbs there.
    fn height(&self, net: &RoadNetwork) -> (f64, f64) {
        let drop = self.loose.map_or(0.0, |l| l.drop);
        let (z, slope) = if self.off_road() { (0.0, 0.0) } else { net.elevation(self.lane, self.s) };
        (z + drop, slope)
    }

    /// Whether it's on the ground beside the road, where only a steered car can be.
    fn off_road(&self) -> bool {
        self.loose.is_some_and(|l| l.free.is_some() && l.open)
    }

    /// Where it is, in words.
    fn place(&self, net: &RoadNetwork) -> String {
        match self.loose {
            Some(l) if self.off_road() && l.away => "open ground".into(),
            Some(_) if self.off_road() => format!("the ground beside {}", net.describe(self.lane)),
            _ => net.describe(self.lane),
        }
    }

    /// It was left somewhere and doesn't move, so there's nothing to work out.
    fn rests(&self) -> bool {
        self.crew == Some(false)
            && self.v == 0.0
            && self.loose.is_none_or(|l| l.slip.abs() < 1e-3 && l.spin.abs() < 1e-3 && l.drop == 0.0)
    }

    /// The car as a solid body.
    fn solid(&self, net: &RoadNetwork) -> Solid {
        let (slip, spin) = match &self.loose {
            Some(l) => (l.slip, l.spin),
            None => (0.0, self.v * net.lane(self.lane).path.curvature_at(self.s)),
        };
        Solid::new(self.look.body, self.pose(net), self.v, slip, spin)
    }

    /// Takes on the speeds of its body after a contact, and moves by `(x, y)`.
    fn bumped(&mut self, net: &RoadNetwork, body: &Solid, (x, y): (f64, f64), t: f64) {
        let rail = net.lane(self.lane).path.pose_at(self.s);
        let (f, l) = (rail.forward(), rail.left());
        let (v, slip) = body.speeds();
        let loose = self.loose.get_or_insert_with(Loose::default);
        let hit = (v - self.v).hypot(slip - loose.slip);
        let sideways = slip - loose.slip;
        (loose.slip, loose.spin, loose.touched) = (slip, body.spin, t);
        loose.side += x * l.0 + y * l.1;
        if let Some(at) = &mut loose.free {
            (at.x, at.y) = (at.x + x, at.y + y);
        }
        // One crash is many small pushes. Only a new one counts, or one that gets worse.
        let since = t - self.last_knock;
        if hit > KNOCK_MPS {
            if since > 0.25 || hit as f32 > self.knocks.strength * 1.5 {
                self.knocks = KnockView { count: self.knocks.count + 1, strength: hit as f32 };
            }
            self.last_knock = t;
        }
        if hit > SHOCK_MPS {
            loose.shock_until = t + SHOCK_SECS;
        }
        self.v = v;
        if let Some(full) = self.full.as_deref_mut() {
            full.vehicle.knock(v, sideways);
        }
        if loose.free.is_none() {
            self.go_along(net, x * f.0 + y * f.1);
        }
    }

    /// How fast it gets on along its lane. Less than nothing if it comes the wrong way.
    fn pace(&self) -> f64 {
        self.loose.map_or(self.v, |l| self.v * l.yaw.cos() - l.slip * l.yaw.sin())
    }

    /// Whether it's in its lane, for those behind it. Whoever steers can be anywhere.
    fn in_lane(&self) -> bool {
        !self.ghost()
            && self.loose.is_none_or(|l| l.free.is_none() || (!l.away && l.side.abs() < 1.2 && l.yaw.abs() < 0.7))
    }

    /// Lets go of the rails, where it is.
    fn cut_loose(&mut self, net: &RoadNetwork) {
        let at = self.pose(net);
        let spin = self.v * net.lane(self.lane).path.curvature_at(self.s);
        let loose = self.loose.get_or_insert(Loose { spin, ..Loose::default() });
        loose.free = Some(at);
        loose.side -= std::mem::take(&mut self.curb);
    }

    /// Finds the lane for a car that's somewhere on the map: the nearest one, at its height.
    /// `turned` says how many metres further away one is that leads the opposite way. Also
    /// finds out what the car is on.
    fn find_lane(&mut self, net: &RoadNetwork, turned: f64) {
        let at = self.pose(net);
        let z = self.height(net).0;
        let mut paved = net.kind.by_the_sea() && at.y < net.expressway_y;
        let mut best: Option<(f64, LaneId, f64)> = None;
        for (id, lane) in net.lanes_near(at.x, at.y, FIND_LANE_M) {
            let (s, side, beyond) = lane.path.nearest(at.x, at.y);
            if side.hypot(beyond) > FIND_LANE_M || (net.elevation(id, s).0 - z).abs() > 1.5 {
                continue;
            }
            paved |= beyond < 1.0 && on_the_pavement(net, lane, side);
            let yaw = at.heading - lane.path.pose_at(s).heading;
            let stay = if id == self.lane { 0.3 } else { 0.0 };
            let score = side.abs() + 2.0 * beyond + turned * (1.0 - yaw.cos()) / 2.0 - stay;
            if best.is_none_or(|(least, ..)| score < least) {
                best = Some((score, id, s));
            }
        }
        if let Some((_, lane, s)) = best {
            if lane != self.lane {
                (self.lane, self.decision, self.behind) = (lane, None, None);
                self.route.clear();
            }
            self.s = s;
            self.measure(net);
            self.extend_route(net);
        }
        let lane = net.lane(self.lane);
        let (s, side, beyond) = lane.path.nearest(at.x, at.y);
        let height = net.elevation(self.lane, s).0;
        let before = z;
        let Some(loose) = &mut self.loose else { return };
        loose.away = best.is_none() || beyond > 1.0;
        // Decks and ramps carry a car only while it's on them.
        let (left, right) = room_beside(net, lane);
        let beside = side > left || side < -right || beyond > 1.0 || (height - z).abs() > 0.7;
        let structure = lane.rise.is_some() || height > 0.05;
        // Whoever is up there can't just leave it: there's a parapet.
        loose.open = if structure { beside && z <= STEP + 0.1 } else { !paved };
        loose.ground = if paved || !loose.open { Ground::Road } else { net.land().ground(at.x, at.y) };
        let now = if loose.open { 0.0 } else { height };
        loose.drop = (before - now).clamp(0.0, 1.0);
    }

    /// On a viaduct or a ramp, which has parapets and no ground beside it.
    fn raised(&self, net: &RoadNetwork) -> bool {
        !self.off_road() && (net.lane(self.lane).rise.is_some() || net.elevation(self.lane, self.s).0 > STEP)
    }

    /// Works out how a car that's free on the map is to its lane.
    fn measure(&mut self, net: &RoadNetwork) {
        let path = &net.lane(self.lane).path;
        let Some(loose) = &mut self.loose else { return };
        let Some(at) = loose.free else { return };
        let (s, side, _) = path.nearest(at.x, at.y);
        self.s = s;
        (loose.side, loose.yaw) = (side, heading_delta(path.pose_at(s).heading, at.heading));
    }

    /// Moves along its route, or backwards along where it came from.
    fn go_along(&mut self, net: &RoadNetwork, ds: f64) {
        self.s += ds;
        while self.s < 0.0 {
            let here = self.lane;
            let leads_here = |l: &LaneId| net.lane(*l).next.contains(&here);
            let Some(before) = self.behind.take().filter(leads_here).or_else(|| (0..net.lanes.len()).find(leads_here))
            else {
                self.s = 0.0;
                break;
            };
            self.route.push_front(here);
            self.route.truncate(ROUTE_LANES_MAX);
            self.lane = before;
            self.decision = None;
            self.s += net.lane(before).path.length();
        }
        let mut len = net.lane(self.lane).path.length();
        while self.s > len {
            self.s -= len;
            self.behind = Some(self.lane);
            self.lane = self.route.pop_front().unwrap_or_else(|| net.lane(self.lane).next[0]);
            self.decision = None;
            len = net.lane(self.lane).path.length();
        }
        self.extend_route(net);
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
        let weight = match net.lane(l).turn() {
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
        };
        weight * net.pull(l)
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

/// A hit that changes a car's speed by this much can be heard.
const KNOCK_MPS: f64 = 0.35;
/// How fast the edge of the road pushes a car back that's beyond it.
const EDGE_PUSH_MPS: f64 = 4.0;
/// How far a car that's steered can be from any lane.
const FIND_LANE_M: f64 = 30.0;
/// A hit that changes a car's speed by this much makes its driver stop first, for this long.
const SHOCK_MPS: f64 = 1.0;
const SHOCK_SECS: f64 = 2.0;
const SHOCK_DECEL: f64 = 5.0;
/// How hard the brakes hold a standing car that's pushed (m/s²), at least.
const HOLD_DECEL: f64 = 2.5;
/// How long and how fast a driver backs up who can't go on.
const BACK_SECS: f64 = 2.5;
const BACK_MPS: f64 = 1.5;
/// How long a driver waits for a car that stands in the way, and then how long and how fast
/// they push it aside.
const PATIENCE_SECS: f64 = 8.0;
const NUDGE_SECS: f64 = 5.0;
const NUDGE_MPS: f64 = 1.5;
const NUDGE_ACCEL: f64 = 4.0;
/// A driver who's off the lane doesn't go faster than this (m/s).
const ASTRAY_MPS: f64 = 6.0;
/// How far ahead drivers see a car standing in their way that isn't in its own lane.
const ASTRAY_SEEN_M: f64 = 70.0;
/// How fast a car comes down that has driven off the side of a low ramp.
const DROP_MPS: f64 = 2.5;
/// Beside an expressway's lanes, up to the parapet if there's one.
const SHOULDER: f64 = 1.5;
/// Cars whose middles are closer than this might touch before the next plan.
const NEAR_M: f64 = 6.5;
/// How many lanes a route can have, after reversing.
const ROUTE_LANES_MAX: usize = 40;

/// How far into a junction a car that turns is still in the way of those going straight on.
const TURNING_OFF_M: f64 = 9.5;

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
    /// Off its lane, with another car right in front of it.
    blocked: bool,
    /// Standing behind a car that's off its lane and doesn't move.
    waits: bool,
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
    /// Pairs of cars that could touch before the next plan.
    near: Vec<(usize, usize)>,
    /// Cars that aren't where others expect them.
    astray: Vec<usize>,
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
            near: Vec::new(),
            astray: Vec::new(),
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
        let share = |net: &RoadNetwork, l: LaneId| net.lane(l).path.length() * net.pull(l);
        let total: f64 = road_lanes.iter().map(|&l| share(&self.net, l)).sum();
        let mut placed: Vec<(LaneId, f64)> = self.cars.iter().map(|c| (c.lane, c.s)).collect();
        let target = placed.len() + n;
        let mut attempts = 0;
        while placed.len() < target && attempts < n * 50 {
            attempts += 1;
            let mut pick = self.rng.next_f64() * total;
            let lane = *road_lanes
                .iter()
                .find(|&&l| {
                    pick -= share(&self.net, l);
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
            loose: None,
            knocks: KnockView::default(),
            last_knock: 0.0,
            waiting_since: None,
            nudge_until: 0.0,
            nudged: false,
            behind: None,
            crew: None,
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
        self.vehicle_with(car, car.look.layout(&self.makes[car.make]).clone())
    }

    fn vehicle_with(&self, car: &Car, layout: VehicleLayout) -> Vehicle {
        let config =
            VehicleConfig { seed: car.seed, odometer_km: car.odometer_km, start: self.now, ..Default::default() };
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

    /// Fits an ignition lockout to the viewed car, whose secrets are others in every save.
    /// Only before the first step.
    pub fn fit_lockout(&mut self, kind: LockoutKind, makes_seed: u64) {
        let Some(seed) = self.active.and_then(|id| self.car(id)).map(|c| c.seed) else { return };
        if let Some(full) = self.active_full_mut() {
            let mut dice = SimRng::new(makes_seed);
            full.vehicle.fit_lockout(kind, seed ^ dice.next_u64());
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
                steers: false,
                // Even if the autopilot hasn't set off yet: in Park the pedals seem dead.
                selector: GearSelector::Drive,
                turn_stalk: s.turn_stalk,
                hazard_switch: s.hazard_switch,
                headlight_switch: s.headlight_switch,
                horn: false,
                start: false,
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
            let net = Arc::clone(&self.net);
            for car in self.cars.iter_mut().filter(|c| c.loose.is_some_and(|l| l.free.is_some())) {
                if car.rests() {
                    continue;
                }
                car.find_lane(&net, 2.0);
            }
            self.fetch_the_stranded();
            self.rebuild_occupancy();
            self.find_near();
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
        self.touch(t, dt);
        self.now += dt;
    }

    /// Finds the pairs of cars that are close, and the cars that are off their lanes.
    fn find_near(&mut self) {
        let net = &*self.net;
        let at = |c: &Car| {
            let p = c.pose(net);
            (p.x, p.y, c.height(net).0)
        };
        let places: Vec<_> = self.cars.iter().map(at).collect();
        self.near.clear();
        for (i, a) in places.iter().enumerate() {
            for (j, b) in places.iter().enumerate().skip(i + 1) {
                if (a.0 - b.0).abs() < NEAR_M && (a.1 - b.1).abs() < NEAR_M && (a.2 - b.2).abs() < 2.5 {
                    self.near.push((i, j));
                }
            }
        }
        self.astray.clear();
        let off = |c: &Car| c.loose.is_some_and(|l| l.off_line());
        self.astray.extend(self.cars.iter().enumerate().filter(|(_, c)| off(c)).map(|(i, _)| i));
    }

    /// Cars that overlap push each other, and so do walls.
    fn touch(&mut self, t: f64, dt: Duration) {
        let net = &*self.net;
        for &(i, j) in &self.near {
            let (mut a, mut b) = (self.cars[i].solid(net), self.cars[j].solid(net));
            let Some(contact) = bump::contact(&a, &b) else { continue };
            bump::collide(&mut a, &mut b, &contact);
            let [move_a, move_b] = bump::part(&a, &b, &contact);
            self.cars[i].bumped(net, &a, move_a, t);
            self.cars[j].bumped(net, &b, move_b, t);
        }
        for car in self.cars.iter_mut().filter(|c| c.loose.is_some() && !c.rests()) {
            let body = car.solid(net);
            if car.loose.is_some_and(|l| l.free.is_some()) && !car.raised(net) {
                // Whoever steers may go anywhere, but for what's solid.
                let contacts = net.land().solids.touching(&body, car.height(net).0);
                if let Some(l) = &mut car.loose {
                    l.at_wall = !contacts.is_empty();
                }
                for contact in contacts {
                    let mut body = car.solid(net);
                    push_back(car, net, &mut body, &contact, t, dt);
                }
                continue;
            }
            let (over_left, over_right, rail) = if car.loose.is_some_and(|l| l.free.is_some()) {
                // Up here, wherever there's any road.
                let z = car.height(net).0;
                let beside = |(id, lane): (LaneId, &Lane)| {
                    let (s, side, beyond) = lane.path.nearest(body.at.x, body.at.y);
                    let here = beyond < 1.0 && side.abs() < FIND_LANE_M && (net.elevation(id, s).0 - z).abs() < 1.5;
                    here.then(|| past_the_edge(net, lane, &body, s, side))
                };
                let edges = net.lanes_near(body.at.x, body.at.y, FIND_LANE_M).filter_map(beside);
                let least = edges.min_by(|a, b| a.0.max(a.1).total_cmp(&b.0.max(b.1)));
                let Some(least) = least else { continue };
                least
            } else {
                let side = car.loose.map_or(0.0, |l| l.side) - car.curb;
                past_the_edge(net, net.lane(car.lane), &body, car.s, side)
            };
            let over = over_left.max(over_right);
            if let Some(l) = &mut car.loose {
                l.at_wall = over > -0.05;
            }
            if over <= 0.0 {
                continue;
            }
            let sign = if over_left > over_right { 1.0 } else { -1.0 };
            let normal = (rail.left().0 * sign, rail.left().1 * sign);
            let out = |p: &(f64, f64)| (p.0 - rail.x) * normal.0 + (p.1 - rail.y) * normal.1;
            // Its furthest corner, or the middle of its side if that's flat against the wall.
            let mut corners = body.corners();
            corners.sort_by(|a, b| out(b).total_cmp(&out(a)));
            let flat = out(&corners[0]) - out(&corners[1]) < 0.02;
            let second = corners[usize::from(flat)];
            let point = ((corners[0].0 + second.0) / 2.0, (corners[0].1 + second.1) / 2.0);
            let contact = bump::Contact { point, normal, depth: over };
            let mut body = body;
            push_back(car, net, &mut body, &contact, t, dt);
        }
    }

    /// Puts cars back on the road that were left beside it, once they stand still and there's
    /// a gap in the traffic.
    fn fetch_the_stranded(&mut self) {
        let net = Arc::clone(&self.net);
        for i in 0..self.cars.len() {
            let car = &self.cars[i];
            let Some(at) = car.loose.filter(|l| l.stranded && l.slip.abs() < 0.05).and_then(|l| l.free) else {
                continue;
            };
            if car.v.abs() > 0.05 || car.crew == Some(false) {
                continue;
            }
            // Not into a junction, nor onto an expressway.
            let streets = net.lanes.iter().enumerate().filter(|(_, l)| {
                let kind = net.roads[l.road].kind;
                !l.is_connector()
                    && l.path.length() > 40.0
                    && matches!(kind, RoadKind::Street | RoadKind::Avenue | RoadKind::Country)
            });
            let spot = streets
                .map(|(id, lane)| {
                    let s = lane.path.nearest(at.x, at.y).0.clamp(12.0, lane.path.length() - 18.0);
                    (lane.path.pose_at(s).distance(&at), id, s)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((_, lane, s)) = spot else { continue };
            let to = net.lane(lane).path.pose_at(s);
            let clear = |c: &Car| {
                let p = c.pose(&net);
                let coming = (to.x - p.x) * p.forward().0 + (to.y - p.y) * p.forward().1 > 0.0;
                p.distance(&to) > if coming && c.v > 1.0 { 12.0 + 3.0 * c.v } else { 12.0 }
                    || (c.height(&net).0).abs() > 3.0
            };
            if !self.cars.iter().enumerate().all(|(j, c)| j == i || clear(c)) {
                continue;
            }
            let car = &mut self.cars[i];
            (car.loose, car.lane, car.s, car.v) = (None, lane, s, 0.0);
            (car.decision, car.behind) = (None, None);
            car.route.clear();
            if let Some(full) = car.full.as_deref_mut() {
                full.vehicle.knock(0.0, 0.0);
                full.vehicle.set_ground(Ground::Road);
            }
            car.extend_route(&net);
        }
    }

    /// Cars that aren't in their own lane but in the way on this car's: how far ahead, and how
    /// fast they go the same way.
    fn strays_ahead(&self, i: usize) -> Vec<(f64, f64)> {
        let net = &*self.net;
        let car = &self.cars[i];
        let (mine, half) = (car.pose(net), bump::size(car.look.body).0);
        let z = car.height(net).0;
        let mut found = Vec::new();
        for &j in self.astray.iter().filter(|&&j| j != i) {
            let other = self.cars[j].solid(net);
            if (other.at.x - mine.x).hypot(other.at.y - mine.y) > ASTRAY_SEEN_M
                || (self.cars[j].height(net).0 - z).abs() > 3.0
            {
                continue;
            }
            // Where it's closest to the way this car will go.
            let (mut lane, mut s, mut d) = (car.lane, car.s, 0.0);
            let mut route = car.route.iter();
            while d < ASTRAY_SEEN_M {
                let path = &net.lane(lane).path;
                let p = path.pose_at(s);
                let (dx, dy) = (other.at.x - p.x, other.at.y - p.y);
                let (f, l) = (p.forward(), p.left());
                let (ahead, aside) = (dx * f.0 + dy * f.1, dx * l.0 + dy * l.1);
                if ahead.abs() <= 1.0 && d > 0.5 {
                    if aside.abs() < other.reach(l) + half.1 + 0.2 {
                        let speed = other.velocity.0 * f.0 + other.velocity.1 * f.1;
                        found.push((d + ahead - other.reach(f) - half.0, speed.max(0.0)));
                    }
                    break;
                }
                (s, d) = (s + 2.0, d + 2.0);
                if s > path.length() {
                    s -= path.length();
                    let Some(&next) = route.next() else { break };
                    lane = next;
                }
            }
        }
        found
    }

    /// For a car off its lane: the nearest car in front of its bumper, wherever that's pointing.
    fn in_front(&self, i: usize) -> Option<(f64, f64)> {
        let net = &*self.net;
        let me = self.cars[i].solid(net);
        let (f, l) = (me.at.forward(), me.at.left());
        let pairs = self.near.iter().filter(|&&(a, b)| a == i || b == i);
        let others = pairs.map(|&(a, b)| if a == i { b } else { a });
        others
            .filter_map(|j| {
                let other = self.cars[j].solid(net);
                let (dx, dy) = (other.at.x - me.at.x, other.at.y - me.at.y);
                let (ahead, aside) = (dx * f.0 + dy * f.1, dx * l.0 + dy * l.1);
                let in_the_way = ahead > 0.0 && aside.abs() < other.reach(l) + me.half.1 - 0.1;
                let gap = ahead - other.reach(f) - me.half.0;
                // Beside it rather than in front, if they overlap by much.
                (in_the_way && gap > -0.5).then(|| (gap.max(0.0), other.velocity.0 * f.0 + other.velocity.1 * f.1))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }

    fn rebuild_occupancy(&mut self) {
        for lane in &mut self.occupancy {
            lane.clear();
        }
        for counts in &mut self.in_box {
            counts.iter_mut().for_each(|c| *c = 0);
        }
        for (i, car) in self.cars.iter().enumerate() {
            if !car.in_lane() {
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
        let off_line = car.loose.is_some_and(|l| l.off_line());
        if car.loose.is_some_and(|l| t < l.shock_until) {
            let accel = if v > 1.0 { -SHOCK_DECEL } else { -HOLD_DECEL };
            return Plan { accel, why: "hit", ..Plan::default() };
        }
        let limit = match off_line {
            _ if t < car.nudge_until => NUDGE_MPS,
            true => ASTRAY_MPS,
            false => f64::INFINITY,
        };
        let v0 = (lane.speed_limit_kph / 3.6 * p.speed).max(1.0).min(limit);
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
        // (Never itself: it may have rolled back a little since the lanes were looked at.)
        let leader = occ[me..].iter().find(|o| o.1 != i);
        if let Some(&(s2, j)) = leader {
            obstruct(s2 - car.s - CAR_LENGTH, self.cars[j].pace(), "leader");
        }
        for (gap, speed) in self.beside_the_lane(lane, car.s) {
            obstruct(gap, speed, "ramp");
        }

        let nudging = t < car.nudge_until;
        // In the way, and not about to go. (Backing up isn't getting anywhere either.)
        let stands = |gap: f64, speed: f64| gap < 5.0 && speed.abs() < 0.3 && v.abs() < BACK_MPS + 0.2;
        for (gap, speed) in self.strays_ahead(i) {
            plan.waits |= stands(gap, speed);
            if !nudging {
                obstruct(gap, speed, "stray");
            }
        }
        if let Some((gap, speed)) = self.in_front(i).filter(|_| off_line) {
            plan.waits |= stands(gap, speed);
            plan.blocked = !nudging && stands(gap, speed);
            if !nudging {
                obstruct(gap, speed, "in front");
            }
        }

        // Walk the route ahead.
        let mut lane_id = car.lane;
        let mut d_end = lane.path.length() - car.s; // distance to the end of `lane_id`
        let mut leader_found = leader.is_some();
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
                    // Crooked at the line, it may be what those in the junction wait for.
                    let in_the_way = off_line && why == "box" && d < 8.0;
                    plan.waits |= in_the_way && v.abs() < 0.3;
                    if !(in_the_way && nudging) {
                        stop_at(d, why);
                    }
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
            let first = self.occupancy[next].iter().find(|o| o.1 != i).filter(|_| !leader_found);
            if let Some(&(s2, j)) = first {
                leader_found = true;
                obstruct(d_end + s2 - CAR_LENGTH, self.cars[j].pace(), "leader ahead");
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
        if nudging && accel > 0.0 && v < NUDGE_MPS {
            // Against the other car's brakes.
            plan.accel = NUDGE_ACCEL;
        }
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
        // Past the line it's too late to wait, unless the car has hardly begun to move.
        if go && d_end < 50.0 && (d_end > 1.5 || v < 2.0) {
            // Wait for the box to clear of crossing traffic, and for whoever can't stop any more.
            let crossing =
                |a: usize| a != approach && (self.in_box[j][a] > 0 || self.about_to_enter(&jn.approaches[a]));
            if jn.signal.is_some() && (0..jn.approaches.len()).any(crossing) {
                go = false;
                why = "box";
            }
            // Don't enter unless there's room on the far side.
            let exit = net.lane(connector).next[0];
            let blocked =
                self.occupancy[exit].first().is_some_and(|&(s, k)| s < CAR_LENGTH + 4.0 && self.cars[k].pace() < 3.0);
            if blocked {
                go = false;
                why = "exit";
            }
        }
        (!go).then_some((d_end, why))
    }

    /// Whether the first car on an approach is too fast to stop at the line.
    fn about_to_enter(&self, from: &Approach) -> bool {
        let Some(&(s, k)) = self.occupancy[from.lane_in].last() else { return false };
        let (d, v) = (self.net.lane(from.lane_in).path.length() - s, self.cars[k].pace());
        v > 2.0 && v * v / (2.0 * d.max(0.1)) > AMBER_DECEL * 0.9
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
                see(s2, self.cars[k].pace());
            }
        }
        // From the same approach of a junction, turning another way.
        if let LaneKind::Connector { junction, approach, .. } = lane.kind {
            for &other in &net.junctions[junction].approaches[approach].connectors {
                if !std::ptr::eq(net.lane(other), lane) {
                    for &(s2, k) in self.occupancy[other].iter().filter(|o| o.0 < TURNING_OFF_M) {
                        see(s2, self.cars[k].pace());
                    }
                }
            }
        }
        // Whoever gives way sees to that in `merging_traffic`.
        for &other in lane.same_end.iter().filter(|_| lane.yield_to.is_empty()) {
            let length = net.lane(other).path.length();
            for &(s2, k) in self.occupancy[other].iter().filter(|o| length - o.0 < net.lane(other).shared) {
                see(lane.path.length() - (length - s2), self.cars[k].pace());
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
                let vk = self.cars[k].pace();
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
                let (z, slope) = car.height(&self.net);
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
                    None if car.crew.is_some() => (Lamps::default(), 0.0),
                    None => {
                        let flash = (t * 1.5).fract() < 0.5;
                        let lamps = Lamps {
                            head: car.personality.lights_on,
                            left: flash && car.stalk == TurnStalk::Left,
                            right: flash && car.stalk == TurnStalk::Right,
                            brake: car.foot.braking(),
                        };
                        let k = self.net.lane(car.lane).path.curvature_at(car.s);
                        let k = car.loose.as_ref().map_or(k, |l| l.steering(car.v, k));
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
                    real_lamps: car.full.is_some() || car.crew.is_some() || (car.curb > 0.0 && car.v == 0.0),
                    engine: match &car.full {
                        Some(full) => {
                            let s = full.vehicle.state();
                            EngineView::Real { rpm: s.engine_rpm, throttle: s.throttle }
                        }
                        // Whether it's tapped isn't for everybody to know.
                        None if car.crew.is_some() => EngineView::Real { rpm: 0.0, throttle: 0.0 },
                        None => EngineView::Pulling(car.accel),
                    },
                    // Nobody in the traffic honks, so there's nothing to guess for the others.
                    horn: car.full.as_ref().map_or(HornView::default(), |full| {
                        let o = full.vehicle.outputs();
                        HornView { sounding: o.horn, honks: o.honks }
                    }),
                    knocks: car.knocks,
                    tyre_slip: car.full.as_ref().map_or(0.0, |full| {
                        let st = full.vehicle.state();
                        if st.speed_mps.abs() < 0.3 {
                            0.0
                        } else {
                            (1.0 - st.wheel_mps / st.speed_mps).clamp(0.0, 1.0) as f32
                        }
                    }),
                    look: car.look.clone(),
                    plate: car.plate.clone(),
                    tapped: car.tapped() && !self.anonymous_taps,
                    speed_kph: car.v.abs() * 3.6,
                    place: car.place(&self.net),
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
            place: seen.place(&self.net),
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
            snap.firmest_brake = Some(full.vehicle.firmest_brake());
            snap.stats = *full.vehicle.stats();
        }
        snap
    }
}

/// Moves one car on by `dt`.
fn advance(car: &mut Car, net: &RoadNetwork, plan: Plan, t: f64, dt: Duration, events: &mut Vec<BusEvent>) {
    if car.full.is_none() && car.rests() {
        return;
    }
    let dts = dt.as_secs_f64();
    car.decision = plan.decision;
    car.stalk = plan.stalk;
    if !plan.waits || t < car.nudge_until {
        car.waiting_since = None;
    } else if t - *car.waiting_since.get_or_insert(t) > PATIENCE_SECS {
        car.waiting_since = None;
        car.nudged = !car.nudged && !car.player();
        if car.nudged {
            car.nudge_until = t + NUDGE_SECS;
        } else {
            // That didn't help: the other one may need room to turn.
            car.loose.get_or_insert_with(Loose::default).back_until = t + BACK_SECS;
        }
    }
    let player = car.player();
    let mut backing = false;
    if let Some(loose) = &mut car.loose {
        // Whoever can't get back to the lane going forwards backs up for a moment.
        if !(plan.blocked || loose.at_wall) || car.v.abs() > 0.5 || t < loose.back_until || player {
            loose.stuck_since = None;
        } else if t - *loose.stuck_since.get_or_insert(t) > 2.0 + f64::from(car.id % 4) * 0.5 {
            loose.back_until = t + BACK_SECS;
        }
        backing = t < loose.back_until && !player;
    }
    // Whoever steers isn't on rails, from the moment the car moves.
    let steers = match car.full.as_deref() {
        Some(FullCar { driver: Driver::Player(input), .. }) if input.steers => Some(input.steering_deg),
        _ => None,
    };
    // A parking assistant can do so too, on top of whoever drives.
    let ordered = match car.full.as_deref() {
        Some(FullCar { driver: Driver::Player(input), vehicle, .. }) if car.crew == Some(true) => {
            vehicle.ordered(input.brake)
        }
        _ => None,
    };
    let pushed = ordered.map_or(0.0, |o| o.steering_deg);
    let free = car.loose.is_some_and(|l| l.free.is_some());
    match steers.or((pushed != 0.0).then_some(pushed)) {
        Some(_) if !free && car.v.abs() > 0.05 => car.cut_loose(net),
        None if free && !car.loose.is_some_and(|l| l.stranded) => {
            // The car takes over: to the lane that leads its way.
            car.find_lane(net, 12.0);
            let over = {
                let (left, right, _) = past_the_edge(net, net.lane(car.lane), &car.solid(net), car.s, 0.0);
                let side = car.loose.map_or(0.0, |l| l.side);
                (left + side).max(right - side)
            };
            let far = !car.raised(net) && over > 1.0;
            if let Some(loose) = &mut car.loose {
                // From further off it couldn't find the way between the houses.
                loose.stranded = far || loose.away;
                if !loose.stranded {
                    *loose = Loose { free: None, open: false, away: false, drop: 0.0, ground: Ground::Road, ..*loose };
                }
            }
        }
        _ => {}
    }
    if let Some(loose) = &mut car.loose {
        loose.stranded &= steers.is_none();
        loose.drop = (loose.drop - DROP_MPS * dts).max(0.0);
        if let Some(full) = car.full.as_deref_mut() {
            full.vehicle.set_ground(loose.ground);
        }
    }
    let stranded = car.loose.is_some_and(|l| l.stranded);
    let k = net.lane(car.lane).path.curvature_at(car.s);
    // What the front wheels are turned for.
    let assisted = car.loose.as_ref().map_or(k, |l| l.steering(if backing { car.v.min(-0.01) } else { car.v }, k));
    let wheel = steers.map_or(assisted, |deg| (deg / STEERING_RATIO).to_radians().tan() / WHEELBASE_M);
    let wheel = if pushed == 0.0 {
        wheel
    } else {
        ((steering_wheel_deg(wheel) + pushed) / STEERING_RATIO).to_radians().tan() / WHEELBASE_M
    };
    let wheel = if stranded { 0.0 } else { wheel };
    match car.full.as_deref_mut() {
        None if stranded => {
            car.accel = 0.0;
            car.v -= car.v.clamp(-SHOCK_DECEL * dts, SHOCK_DECEL * dts);
        }
        None => {
            car.accel = plan.accel;
            car.v = if backing {
                car.v + (-BACK_MPS - car.v).clamp(-2.0 * dts, 2.0 * dts)
            } else if car.v < 0.0 {
                // Rolling backwards, pushed: the brakes work both ways.
                (car.v + plan.accel.abs().max(HOLD_DECEL) * dts).min(0.0)
            } else if car.loose.is_some() && plan.accel < 0.1 && car.v < 1.0 {
                // Standing with a foot on the brake, which whoever pushes has to overcome.
                (car.v + plan.accel.min(-HOLD_DECEL) * dts).max(0.0)
            } else {
                (car.v + plan.accel * dts).max(0.0)
            };
            car.foot.update(t, car.v, plan.accel);
        }
        Some(full) => {
            for tx in [&mut full.tx, &mut full.rival_tx] {
                for (i, tx) in tx.iter_mut().enumerate() {
                    tx.pump(&mut full.vehicle, BusId(i as u8));
                }
            }
            if let Some(workshop) = &mut full.workshop {
                let now = full.vehicle.now();
                workshop.poll(&mut full.vehicle, full.tx.iter().any(|tx| tx.tester.busy(now)));
            }
            let input = match &mut full.driver {
                Driver::Ai(autopilot) => {
                    let input = autopilot.input(t, car.v, plan.accel, wheel, plan.stalk);
                    if backing {
                        let (throttle, brake) = if car.v > -BACK_MPS { (0.2, 0.0) } else { (0.0, 0.0) };
                        DriverInput { selector: GearSelector::Reverse, throttle, brake, ..input }
                    } else {
                        input
                    }
                }
                // The wheel turns when the car steers itself, unless it stands.
                Driver::Player(input) if (!input.steers && car.v.abs() > 0.1) || pushed != 0.0 => {
                    DriverInput { steering_deg: steering_wheel_deg(wheel), ..input.clone() }
                }
                Driver::Player(input) => input.clone(),
            };
            let input = match ordered {
                Some(o) => {
                    DriverInput { throttle: input.throttle.max(o.throttle), brake: input.brake.max(o.brake), ..input }
                }
                // A car that was left standing is in Park.
                None if car.crew == Some(false) && car.v == 0.0 => input,
                None if stranded => DriverInput { throttle: 0.0, brake: 0.5, horn: false, ..input },
                None => input,
            };
            let first = events.len();
            full.vehicle.advance(dt, &input, events);
            for e in &events[first..] {
                full.tx[e.bus.index()].tester.listen(&e.frame, e.timestamp);
                if let Some(tx) = full.rival_tx.get_mut(e.bus.index()) {
                    tx.tester.listen(&e.frame, e.timestamp);
                }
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
    // Locked wheels neither turn nor steer: the car slides on the way it was going.
    let (rolled, wheel) = match car.full.as_deref() {
        Some(full) if full.vehicle.state().wheels_locked => (0.0, 0.0),
        Some(full) => (full.vehicle.state().wheel_mps * dts, wheel),
        None => (travelled, wheel),
    };
    car.wheel_spin = (car.wheel_spin + rolled / WHEEL_RADIUS_M).rem_euclid(std::f64::consts::TAU);
    if car.full.is_none() {
        car.odometer_km += travelled.abs() / 1000.0;
    }
    if let Some((loose, at)) = car.loose.as_mut().and_then(|l| l.free.map(|at| (l, at))) {
        let (at, v) = loose.drive(at, car.v, wheel, dts);
        loose.free = Some(at);
        car.v = v;
        if let Some(full) = car.full.as_deref_mut() {
            full.vehicle.knock(v, 0.0);
        }
        car.measure(net);
        return;
    }
    let along = match &mut car.loose {
        None => travelled,
        Some(loose) => {
            let k = net.lane(car.lane).path.curvature_at(car.s);
            let (ds, v) = loose.roll(car.v, wheel, k, dts);
            car.v = v;
            if let Some(full) = car.full.as_deref_mut() {
                full.vehicle.knock(v, 0.0);
            }
            ds
        }
    };
    car.go_along(net, along);
    if car.loose.is_some_and(|l| l.recovered(t)) {
        car.loose = None;
    }
}

/// Stops a car that has run into something that doesn't move.
fn push_back(car: &mut Car, net: &RoadNetwork, body: &mut Solid, contact: &bump::Contact, t: f64, dt: Duration) {
    let mut wall = Solid { velocity: (0.0, 0.0), spin: 0.0, inv_mass: 0.0, inv_inertia: 0.0, ..*body };
    bump::collide(body, &mut wall, contact);
    // A car can find itself well beyond an edge, which isn't the same everywhere. It's pushed
    // back, not put back.
    let [(x, y), _] = bump::part(body, &wall, contact);
    let slower = (EDGE_PUSH_MPS * dt.as_secs_f64() / x.hypot(y).max(1e-9)).min(1.0);
    car.bumped(net, body, (x * slower, y * slower), t);
}

/// Whether somewhere beside a lane is still asphalt, pavement or gravel.
fn on_the_pavement(net: &RoadNetwork, lane: &Lane, side: f64) -> bool {
    let half = LANE_WIDTH / 2.0;
    let right = match net.roads[lane.road].kind {
        _ if lane.is_connector() => return side.abs() < STREET_HALF_WIDTH,
        RoadKind::Street | RoadKind::Avenue => STREET_HALF_WIDTH + SIDEWALK_WIDTH - half,
        RoadKind::Country => STREET_HALF_WIDTH - half,
        RoadKind::Expressway | RoadKind::Ramp => half + SHOULDER,
    };
    side < half + 0.1 && side > -right
}

/// How far a body is beyond the edge on the left and on the right of a lane, and where that is.
fn past_the_edge(net: &RoadNetwork, lane: &Lane, body: &Solid, s: f64, side: f64) -> (f64, f64, Pose2) {
    let rail = lane.path.pose_at(s);
    let reach = body.reach(rail.left());
    let (left, right) = room_beside(net, lane);
    // Never less than it needs on its rails.
    (side + reach - left.max(1.0), -side + reach - right.max(1.0), rail)
}

/// How far a car's middle can be from its lane's, to the left and to the right, before it
/// meets a parapet, or on the ground what's beyond the pavement.
fn room_beside(net: &RoadNetwork, lane: &Lane) -> (f64, f64) {
    let road = &net.roads[lane.road];
    let raised = lane.rise.is_some() || road.deck.is_some();
    match road.kind {
        _ if lane.rise.is_some() => (LANE_WIDTH / 2.0 + 0.6, LANE_WIDTH / 2.0 + SHOULDER),
        _ if lane.is_connector() => (STREET_HALF_WIDTH * 2.0, STREET_HALF_WIDTH * 2.0),
        RoadKind::Expressway | RoadKind::Ramp => {
            let from_middle = LANE_WIDTH * if lane.right_lane || road.kind == RoadKind::Ramp { 1.5 } else { 0.5 };
            let edge = LANE_WIDTH * 2.0 + SHOULDER + if raised { 0.0 } else { 4.0 };
            (edge + from_middle, edge - from_middle)
        }
        _ => {
            let edge = STREET_HALF_WIDTH + SIDEWALK_WIDTH + 1.0;
            (edge + LANE_WIDTH / 2.0, edge - LANE_WIDTH / 2.0)
        }
    }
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
        // Seed 7's car is a Sparrow, which has no ABS. The others have it.
        for seed in (0..6).chain([7]) {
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
            let mut frames = Vec::new();
            for _ in 0..300 {
                world.step(Duration::from_millis(1), &mut frames);
            }
            let view = |world: &World| world.views().into_iter().find(|v| v.id == id).unwrap();
            let (before, abs) = (view(&world), world.car(id).unwrap().full.as_ref().unwrap().vehicle.layout().abs);
            world.step(Duration::from_millis(1), &mut frames);
            let after = view(&world);
            if abs {
                assert!(after.tyre_slip > 0.0 && after.tyre_slip <= 0.25, "seed {seed}: {}", after.tyre_slip);
                assert_ne!(before.wheel_spin, after.wheel_spin, "seed {seed}: with ABS they turn");
            } else {
                assert_eq!(after.tyre_slip, 1.0, "seed {seed}: locked");
                assert_eq!(before.wheel_spin, after.wheel_spin, "seed {seed}: locked wheels don't turn");
            }
            assert!(after.speed_kph > 10.0, "seed {seed}: it slides on");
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
        flows_safely(1.into(), 4, 45);
    }

    #[test]
    fn traffic_flows_safely_in_every_type_of_city() {
        for kind in CityType::ALL {
            for number in 1..9 {
                flows_safely(City::new(kind, number), number, 45);
            }
        }
        // The interchange is busy, so more of those.
        for number in 9..25 {
            flows_safely(City::new(CityType::Crossing, number), number, 45);
        }
        // And a metropolis has exits too, and more traffic.
        for number in 9..25 {
            flows_safely(City::new(CityType::Metro, number), number, 80);
        }
    }

    /// People do leave the expressway in mid-city, and get on it there.
    #[test]
    fn exits_are_used() {
        for number in 0..4 {
            let net = Arc::new(RoadNetwork::new(City::new(CityType::Metro, number)));
            let mut world = World::new(Arc::clone(&net), number, 80);
            let exit = |lane: LaneId| net.lane(lane).rise.is_some() && net.road_name(lane).ends_with("Exit Ramp");
            let (mut off, mut on) = (std::collections::BTreeSet::new(), std::collections::BTreeSet::new());
            for _ in 0..30_000 {
                world.step(Duration::from_millis(10), &mut Vec::new());
                for car in world.cars().iter().filter(|c| exit(c.lane)) {
                    if net.lane(car.lane).approach.is_some() {
                        off.insert(car.id)
                    } else {
                        on.insert(car.id)
                    };
                }
            }
            assert!(off.len() > 3 && on.len() > 3, "{number}: {} off and {} on", off.len(), on.len());
        }
    }

    /// Where lanes join, a queue builds up. Nobody runs into it, or into each other.
    #[test]
    fn expressways_cope_with_heavy_traffic() {
        for kind in CityType::ALL {
            for number in 20..25 {
                flows_safely(City::new(kind, number), number, 110);
            }
        }
    }

    /// Nobody touches anyone, obeys the lights, and gets somewhere.
    fn flows_safely(city: City, seed: u64, cars: usize) {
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
        for _ in 0..18_000 {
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
            if let Some(car) = world.cars().iter().find(|c| c.loose.is_some()) {
                panic!("{city:?} t={t:.2}: car {} was hit at {}", car.id, net.describe(car.lane));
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

    /// How deep the two worst overlapping cars are in each other.
    fn deepest_overlap(world: &World) -> f64 {
        let deck = |c: &Car| world.net.elevation(c.lane, c.s).0;
        let mut worst = 0.0f64;
        for (i, a) in world.cars.iter().enumerate() {
            for b in world.cars[i + 1..].iter().filter(|b| (deck(a) - deck(b)).abs() < 2.5) {
                let contact = bump::contact(&a.solid(&world.net), &b.solid(&world.net));
                worst = worst.max(contact.map_or(0.0, |c| c.depth));
            }
        }
        worst
    }

    /// The player drives into a car that waits: it's pushed on, and nobody passes through.
    #[test]
    fn a_car_that_is_rammed_is_pushed_along() {
        for (throttle, tapped) in [(1.0, false), (1.0, true), (0.25, false)] {
            let net = city();
            let mut world = World::new(Arc::clone(&net), 1, 0);
            let mut car = |s: f64, tapped| {
                world.add(NewCar {
                    spot: ParkingSpot { lane: net.drive_start.lane, s },
                    look: CarLook::red_hatchback(),
                    personality: Personality::steady(),
                    odometer_km: 1000.0,
                    tapped,
                    parked: false,
                    make: None,
                })
            };
            let me = car(20.0, Some(TapDriver::Player));
            let other = car(60.0, None);
            if tapped {
                world.tap(other).unwrap();
            }
            // It stands still with a foot on the brake, whatever is ahead.
            let held = |world: &mut World| {
                let loose = world.car_mut(other).unwrap().loose.get_or_insert_with(Loose::default);
                loose.shock_until = 1e9;
            };
            let place = |world: &World, id| world.car(id).unwrap().pose(&net);
            let from = place(&world, other);
            let (mut fastest, mut other_fastest, mut out) = (0.0f64, 0.0f64, Vec::new());
            for _ in 0..14_000 {
                let drive = DriverInput { throttle, selector: GearSelector::Drive, ..DriverInput::default() };
                if let Some(Driver::Player(input)) = world.car_mut(me).unwrap().full.as_mut().map(|f| &mut f.driver) {
                    *input = drive;
                }
                held(&mut world);
                world.step(Duration::from_millis(1), &mut out);
                out.clear();
                fastest = fastest.max(world.car(me).unwrap().v);
                other_fastest = other_fastest.max(world.car(other).unwrap().v);
                assert!(deepest_overlap(&world) < 0.15, "{}", deepest_overlap(&world));
            }
            let moved = from.distance(&place(&world, other));
            println!(
                "RAM throttle {throttle} tapped {tapped}: {fastest:.1} m/s, the other {other_fastest:.1}, moved {moved:.1} m"
            );
            assert!(moved > 1.0 && other_fastest > 0.3 * fastest.min(5.0), "{moved} m at {other_fastest} m/s");
        }
    }

    /// Cars are knocked about at random in busy cities. They stay solid and on the road, and
    /// everybody gets back to their lane and drives on.
    #[test]
    fn traffic_recovers_from_crashes() {
        for (n, kind) in CityType::ALL.into_iter().cycle().take(5).enumerate() {
            let net = Arc::new(RoadNetwork::new(City::new(kind, n as u64 + 1)));
            let mut world = World::new(Arc::clone(&net), n as u64, 60);
            let mut dice = SimRng::new(n as u64);
            let mut deep_for = 0;
            let mut since = vec![None::<f64>; world.cars.len()];
            for step in 0..60_000u32 {
                world.step(Duration::from_millis(10), &mut Vec::new());
                let t = world.now.as_secs_f64();
                if step < 30_000 && step % 400 == 0 {
                    let mut throw = |by: f64| (dice.next_f64() * 2.0 - 1.0) * by;
                    let (slip, spin, v) = (throw(9.0), throw(5.0), throw(8.0));
                    let i = dice.below(60) as usize;
                    let car = &mut world.cars[i];
                    car.v += v;
                    let loose = car.loose.get_or_insert_with(Loose::default);
                    (loose.slip, loose.spin, loose.touched, loose.shock_until) = (slip, spin, t, t + SHOCK_SECS);
                }
                if step % 10 == 0 {
                    deep_for = if deepest_overlap(&world) > 0.25 { deep_for + 1 } else { 0 };
                    assert!(deep_for < 5, "{kind:?} {n} t={t:.1}: two cars stay inside each other");
                }
                for (i, car) in world.cars.iter().enumerate() {
                    assert!(car.v.is_finite() && car.v.abs() < 45.0, "{} m/s", car.v);
                    let Some(loose) = car.loose else {
                        since[i] = None;
                        continue;
                    };
                    let (left, right) = room_beside(&net, net.lane(car.lane));
                    assert!(
                        loose.side < left + 1.0 && -loose.side < right + 1.0,
                        "{loose:?} at {}",
                        net.describe(car.lane)
                    );
                    let t0 = *since[i].get_or_insert(t);
                    assert!(
                        t - t0 < 280.0,
                        "{kind:?} {n} t={t:.1}: car {} never recovers: v={:.1} {} {loose:?} {}",
                        car.id,
                        car.v,
                        car.plan.why,
                        net.describe(car.lane)
                    );
                }
            }
            let loose = world.cars.iter().filter(|c| c.loose.is_some()).count();
            let from: Vec<f64> = world.cars.iter().map(|c| c.odometer_km).collect();
            for _ in 0..12_000 {
                world.step(Duration::from_millis(10), &mut Vec::new());
            }
            let least = world.cars.iter().zip(from).map(|(c, km)| c.odometer_km - km).fold(f64::MAX, f64::min) * 1000.0;
            println!("CRASH {kind:?} {n}: {loose} still loose, then everyone drove at least {least:.0} m");
            assert!(loose <= 2 && least > 20.0, "{kind:?} {n}: {loose} loose, {least} m");
        }
    }

    /// The player keeps a foot down through a busy city with other tapped cars in it.
    #[test]
    fn a_reckless_player_stays_solid() {
        let (mut hits, mut jolts) = (0, 0);
        for seed in 1..5 {
            let mut world = World::new(Arc::new(RoadNetwork::city(seed)), seed, 60);
            let ids: Vec<CarId> = world.cars().iter().map(|c| c.id).take(5).collect();
            for &id in &ids {
                world.tap(id).unwrap();
            }
            world.take_wheel(ids[0]).unwrap();
            let mut out = Vec::new();
            let (mut loose, mut heard, mut deep_for) = (false, 0.0, 0);
            for ms in 0..120_000u32 {
                // Forwards most of the time, and back now and then.
                let reverse = ms % 20_000 > 17_000;
                let selector = if reverse { GearSelector::Reverse } else { GearSelector::Drive };
                world.set_player_input(DriverInput { throttle: 0.6, selector, ..DriverInput::default() });
                world.step(Duration::from_millis(1), &mut out);
                out.clear();
                let me = world.car(ids[0]).unwrap();
                hits += u32::from(me.loose.is_some() && !loose);
                loose = me.loose.is_some();
                assert_eq!(me.v, me.full().unwrap().vehicle.state().speed_mps, "the car knows how fast it goes");
                if ms % 100 == 0 {
                    // What its own ABS says over the bus changes faster than any brakes could do it.
                    let kph = me.full().unwrap().vehicle.outputs().cluster_speed_kph;
                    jolts += u32::from((kph - heard).abs() > 8.0);
                    heard = kph;
                    deep_for = if deepest_overlap(&world) > 0.3 { deep_for + 1 } else { 0 };
                    assert!(deep_for < 5, "seed {seed}, {ms} ms: {}", deepest_overlap(&world));
                }
            }
        }
        println!("RECKLESS {hits} hits, {jolts} jolts");
        assert!(hits > 8 && jolts > 3, "{hits} hits, {jolts} jolts");
    }

    /// The player turns off where they like, and the car goes there in one smooth line.
    #[test]
    fn the_player_steers() {
        let net = city();
        for (wheel, expected) in [(0.0, 0.0), (90.0, 1.0), (-90.0, -1.0)] {
            let mut world = World::new(Arc::clone(&net), 1, 0);
            let id = world.add(NewCar {
                spot: net.parking,
                look: CarLook::red_hatchback(),
                personality: Personality::steady(),
                odometer_km: 1000.0,
                tapped: Some(TapDriver::Player),
                parked: true,
                make: None,
            });
            let from = world.car(id).unwrap().pose(&net);
            let mut input = DriverInput { steers: true, selector: GearSelector::Drive, ..DriverInput::default() };
            input.steering_deg = wheel;
            input.throttle = 0.3;
            world.set_player_input(input);
            for _ in 0..3_000 {
                world.step(Duration::from_millis(1), &mut Vec::new());
            }
            let car = world.car(id).unwrap();
            let turned = heading_delta(from.heading, car.pose(&net).heading);
            assert!(
                car.v > 2.0 && turned * expected >= 0.0 && (turned.abs() > 0.1) == (wheel != 0.0),
                "{wheel}: {turned}"
            );
            assert_eq!(car.full().unwrap().vehicle.state().steering_deg, wheel);
        }
    }

    /// How deep a steered car is in something solid, or beyond the parapet if it's on a viaduct.
    fn astray(net: &RoadNetwork, car: &Car) -> f64 {
        let body = car.solid(net);
        if !car.raised(net) {
            let contacts = net.land().solids.touching(&body, car.height(net).0);
            return contacts.iter().map(|c| c.depth).fold(0.0, f64::max);
        }
        let off = net.lanes_near(body.at.x, body.at.y, FIND_LANE_M).filter_map(|(_, lane)| {
            let (s, side, beyond) = lane.path.nearest(body.at.x, body.at.y);
            let (a, b, _) = past_the_edge(net, lane, &body, s, side);
            (beyond < 1.0).then_some(a.max(b))
        });
        off.fold(f64::MAX, f64::min)
    }

    /// Somebody's at the wheel of the only car, with a foot down, from a place on the map.
    fn set_off(net: &Arc<RoadNetwork>, at: Pose2, throttle: f64) -> (World, CarId) {
        let mut world = World::new(Arc::clone(net), 1, 0);
        let id = world.add(NewCar {
            spot: net.drive_start,
            look: CarLook::red_hatchback(),
            personality: Personality::steady(),
            odometer_km: 1000.0,
            tapped: Some(TapDriver::Player),
            parked: false,
            make: None,
        });
        world.set_player_input(DriverInput {
            steers: true,
            throttle,
            selector: GearSelector::Drive,
            ..DriverInput::default()
        });
        let car = world.car_mut(id).unwrap();
        car.v = 0.0;
        car.loose = Some(Loose { free: Some(at), open: true, away: true, ..Loose::default() });
        (world, id)
    }

    fn drive(world: &mut World, secs: f64) {
        for _ in 0..(secs * 1000.0) as u32 {
            world.step(Duration::from_millis(1), &mut Vec::new());
        }
    }

    /// Blindly over the land in every type of city, from all over the map: never through
    /// anything solid, and never over the edge.
    #[test]
    fn nobody_drives_through_anything_solid() {
        for kind in CityType::ALL {
            let net = Arc::new(RoadNetwork::new(City::new(kind, 3)));
            let solids = &net.land().solids;
            let (x0, y0, x1, y1) = solids.bounds;
            let mut dice = SimRng::new(11);
            let (mut hits, mut far, mut runs) = (0, 0.0, 0);
            while runs < 40 {
                let mut within = |a: f64, b: f64| a + dice.next_f64() * (b - a);
                let at = Pose2::new(within(x0, x1), within(y0, y1), within(0.0, std::f64::consts::TAU));
                if !solids.touching(&Solid::new(Body::Van, at, 0.0, 0.0, 0.0), 0.0).is_empty() {
                    continue;
                }
                runs += 1;
                let (mut world, id) = set_off(&net, at, 1.0);
                let (mut last, mut deep_for, mut hit) = (at, 0, false);
                for ms in 0..15_000 {
                    drive(&mut world, 0.001);
                    let car = world.car(id).unwrap();
                    let now = car.pose(&net);
                    assert!(last.distance(&now) < 0.06, "{kind:?} from {at:?}, {ms} ms: jumped to {now:?}");
                    far += last.distance(&now);
                    last = now;
                    let deep = astray(&net, car);
                    hit |= deep > 0.0;
                    deep_for = if deep > 0.25 { deep_for + 1 } else { 0 };
                    assert!(deep_for < 300 && deep < 1.0, "{kind:?} from {at:?}, {ms} ms: {deep} m deep at {now:?}");
                }
                hits += u32::from(hit);
            }
            println!("ANYWHERE {kind:?}: {far:.0} m in {runs} runs, {hits} hit something");
            assert!(hits > 3 && far > 1500.0, "{kind:?}: {far:.0} m, {hits} hits");
        }
    }

    /// Up and down every ramp, steering by hand along the middle of the lane: nothing is in the
    /// way, and the car is as high as the road all the time. Then up there at random, and it
    /// doesn't fall off.
    #[test]
    fn ramps_can_be_driven_by_hand() {
        for kind in [CityType::Crossing, CityType::Metro] {
            let net = Arc::new(RoadNetwork::new(City::new(kind, 2)));
            let up = |id: LaneId| net.lanes[id].rise.is_some() || net.roads[net.lanes[id].road].deck.is_some();
            let mut highest = 0.0f64;
            // From every junction onto every ramp, and on from there for a while.
            for first in (0..net.lanes.len()).filter(|&l| net.lanes[l].is_connector() && up(net.lanes[l].next[0])) {
                for way in 0..1 + usize::from(kind == CityType::Crossing) {
                    let mut route = vec![first];
                    while route.len() < 12 {
                        let next = &net.lanes[route[route.len() - 1]].next;
                        route.push(next[(way + route.len()) % next.len()]);
                    }
                    let mut line = Vec::new();
                    for &id in &route {
                        line.extend(
                            net.lanes[id]
                                .path
                                .sample(1.0)
                                .into_iter()
                                .skip(1)
                                .map(|(s, p)| (p, net.elevation(id, s).0)),
                        );
                        if line.len() > 1500 || !up(id) && line.len() > 400 {
                            break;
                        }
                    }
                    line.truncate(700);
                    let (mut world, id) = set_off(&net, line[0].0, 0.4);
                    let mut k = 0;
                    for ms in 0..240_000 {
                        let car = world.car(id).unwrap();
                        let (at, v, z) = (car.pose(&net), car.v, car.height(&net).0);
                        while k + 1 < line.len() && line[k + 1].0.distance(&at) <= line[k].0.distance(&at) {
                            k += 1;
                        }
                        if k + 12 > line.len() {
                            break;
                        }
                        assert!(ms < 239_000, "{kind:?}: stuck at {at:?}, {:?}", car.loose);
                        let here = net.describe(car.lane);
                        assert!((z - line[k].1).abs() < 0.35, "{kind:?} {here}: {z:.2} m up, not {:.2}", line[k].1);
                        assert!(line[k].0.distance(&at) < 2.0, "{kind:?} {here}: {at:?} isn't on the line");
                        assert_eq!(car.knocks.count, 0, "{kind:?} {here}: something's in the way at {at:?}");
                        highest = highest.max(z);
                        let aim = line[(k + 4 + (v * 0.4) as usize).min(line.len() - 1)].0;
                        let (dx, dy) = (aim.x - at.x, aim.y - at.y);
                        let aside = dx * at.left().0 + dy * at.left().1;
                        let curvature = 2.0 * aside / (dx * dx + dy * dy).max(4.0);
                        let bend = heading_delta(line[k].0.heading, line[(k + 15).min(line.len() - 1)].0.heading);
                        let most = if bend.abs() > 0.8 || curvature.abs() > 0.06 { 3.0 } else { 8.0 };
                        world.set_player_input(DriverInput {
                            steers: true,
                            steering_deg: steering_wheel_deg(curvature),
                            throttle: if v < most { 0.4 } else { 0.0 },
                            brake: if v > most + 1.0 { 0.3 } else { 0.0 },
                            selector: GearSelector::Drive,
                            ..DriverInput::default()
                        });
                        drive(&mut world, 0.001);
                    }
                }
            }
            assert!(highest > 6.0, "{highest}");
            // Full speed into the parapets.
            let mut dice = SimRng::new(5);
            for (id, lane) in net.lanes.iter().enumerate().filter(|(id, _)| up(*id)) {
                let s = lane.path.length() * 0.5;
                let z = net.elevation(id, s).0;
                if z < 4.0 {
                    continue;
                }
                let (mut world, me) = set_off(&net, lane.path.pose_at(s), 1.0);
                let car = world.car_mut(me).unwrap();
                (car.lane, car.s) = (id, s);
                car.loose.as_mut().unwrap().open = false;
                let mut before = z;
                'run: for _ in 0..12 {
                    let steering_deg = (dice.next_f64() - 0.5) * 500.0;
                    let selector = if dice.below(4) == 0 { GearSelector::Reverse } else { GearSelector::Drive };
                    let input =
                        DriverInput { steers: true, steering_deg, throttle: 1.0, selector, ..Default::default() };
                    world.set_player_input(input);
                    for _ in 0..10 {
                        drive(&mut world, 0.1);
                        let car = world.car(me).unwrap();
                        let (off, z) = (astray(&net, car), car.height(&net).0);
                        assert!(off < 1.0, "{kind:?}: {off} m over the edge of {}, {z:.1} m up", net.describe(id));
                        assert!(before - z < 0.7, "{kind:?}: fell off {}: {:?}", net.describe(id), car.pose(&net));
                        before = z;
                        if z < 0.7 {
                            break 'run; // at the foot of it
                        }
                    }
                }
            }
        }
    }

    /// Straight at a viaduct from the land beside it: under it where it's high, and against its
    /// side where it comes down.
    #[test]
    fn viaducts_stop_a_car_only_where_they_are_low() {
        let net = Arc::new(RoadNetwork::new(City::new(CityType::Metro, 2)));
        for deck in net.roads.iter().filter(|r| r.kind == RoadKind::Expressway).filter_map(|r| r.deck.as_ref()) {
            let (mut under, mut stopped) = (0, 0);
            for k in 5..(deck.length() / 10.0) as usize {
                let d = k as f64 * 10.0;
                let h = deck.height(d);
                let side = (deck.along.1, -deck.along.0);
                let place = |off: f64| {
                    let (x, y) = (deck.from.0 + deck.along.0 * d, deck.from.1 + deck.along.1 * d);
                    Pose2::new(x + side.0 * off, y + side.1 * off, (-side.1).atan2(-side.0))
                };
                let clear = |off: f64| {
                    let body = Solid::new(Body::Hatchback, place(off), 0.0, 0.0, 0.0);
                    net.land().solids.touching(&body, 0.0).is_empty()
                };
                if !(14..26).all(|off| clear(f64::from(off))) || (1.0..5.0).contains(&h) && h > 3.0 || h < 0.8 {
                    continue;
                }
                let low = h < 3.0;
                if !low && !(-14..14).all(|off| clear(f64::from(off))) {
                    continue; // a pillar
                }
                let (mut world, id) = set_off(&net, place(22.0), 1.0);
                drive(&mut world, 9.0);
                let car = world.car(id).unwrap();
                let at = car.pose(&net);
                let off = (at.x - deck.from.0) * side.0 + (at.y - deck.from.1) * side.1;
                assert!(car.height(&net).0 < 0.01, "at {h:.1} m it climbed to {:?}", car.height(&net));
                if low {
                    assert!(off > 8.0, "it went into a deck {h:.1} m up, to {off:.1}");
                    stopped += 1;
                } else {
                    assert!(off < -5.0, "it didn't get below a deck {h:.1} m up: {off:.1}");
                    under += 1;
                }
            }
            println!("VIADUCT: {under} times under, {stopped} times stopped");
            assert!(under > 3 && stopped > 2, "{under} {stopped}");
        }
    }

    /// `cargo test --release -p hacars_world free_car_cost -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn free_car_cost() {
        for kind in CityType::ALL {
            let net = Arc::new(RoadNetwork::new(City::new(kind, 2)));
            let t = std::time::Instant::now();
            let solid = net.land().solids.bounds;
            let land = t.elapsed();
            let (mut world, _) = set_off(&net, Pose2::new(solid.0 + 100.0, solid.3 - 100.0, 0.0), 0.5);
            let t = std::time::Instant::now();
            drive(&mut world, 10.0);
            println!("COST {kind:?}: the land takes {land:?}, a second of driving {:?}", t.elapsed() / 10);
        }
    }

    /// Straight at a house, and at a tree.
    #[test]
    fn houses_and_trees_stop_a_car() {
        let net = Arc::new(RoadNetwork::new(City::new(CityType::Suburbs, 1)));
        let land = net.land();
        let houses = land.houses.iter().map(|h| (h.at, f64::from(h.size.0) / 2.0));
        let trees = land.trees.iter().map(|t| (t.at, 0.25));
        for (what, places) in [("house", houses.collect::<Vec<_>>()), ("tree", trees.collect())] {
            // With a clear run from the west.
            let from = |((x, y), half): &((f64, f64), f64)| Pose2::new(x - half - 12.0, *y, 0.0);
            let free = |p: &&((f64, f64), f64)| {
                (0..9).all(|k| {
                    let at = Pose2 { x: from(p).x + f64::from(k), ..from(p) };
                    land.solids.touching(&Solid::new(Body::Van, at, 0.0, 0.0, 0.0), 0.0).is_empty()
                })
            };
            let &(at, half) = places.iter().find(free).unwrap();
            let (mut world, id) = set_off(&net, from(&(at, half)), 1.0);
            let (mut fastest, mut furthest) = (0.0f64, f64::MIN);
            for _ in 0..5000 {
                drive(&mut world, 0.001);
                let car = world.car(id).unwrap();
                fastest = fastest.max(car.v);
                if (car.pose(&net).y - at.1).abs() < 0.5 {
                    furthest = furthest.max(car.pose(&net).x);
                }
            }
            let car = world.car(id).unwrap();
            assert!(fastest > 3.0 && car.knocks.count > 0, "{what}: {fastest} m/s, {:?}", car.knocks);
            assert!(furthest < at.0 - half - 1.7, "{what}: got {:.1} m in", furthest - (at.0 - half - 2.0));
        }
    }

    /// On grass a car gets nowhere near as fast as on a road, and slows down by itself. The
    /// engine and the speed on the bus are part of that.
    #[test]
    fn cars_bog_down_off_the_road() {
        let net = Arc::new(RoadNetwork::new(City::new(CityType::Harbor, 1)));
        // North of the city there's only grass.
        let at = Pose2::new(net.grid.0 - 200.0, net.grid.3 + 200.0, 0.0);
        let (mut world, id) = set_off(&net, at, 1.0);
        drive(&mut world, 20.0);
        let car = world.car(id).unwrap();
        let (top, loose) = (car.v * 3.6, car.loose.unwrap());
        assert!(loose.open && loose.away && loose.ground == Ground::Grass, "{loose:?}");
        assert_eq!(car.place(&net), "open ground");
        assert!((35.0..50.0).contains(&top), "{top:.0} km/h on grass");
        let heard = car.full().unwrap().vehicle.outputs().cluster_speed_kph;
        assert!((heard - top).abs() < 3.0, "{heard} and {top}");
        world.set_player_input(DriverInput { steers: true, selector: GearSelector::Drive, ..DriverInput::default() });
        drive(&mut world, 3.0);
        let after = world.car(id).unwrap().v * 3.6;
        assert!(after < 0.5 * top, "it rolls on at {after:.0} km/h");
    }

    /// Whoever lets go of the wheel far from any road is put back on one, with room around it.
    #[test]
    fn a_car_left_in_a_field_is_fetched() {
        let net = Arc::new(RoadNetwork::new(City::new(CityType::Country, 1)));
        for leave in [true, false] {
            let mut world = World::new(Arc::clone(&net), 3, 40);
            let id = world.cars[0].id;
            world.tap(id).unwrap();
            world.take_wheel(id).unwrap();
            let input =
                DriverInput { steers: true, throttle: 0.6, selector: GearSelector::Drive, ..Default::default() };
            world.set_player_input(input.clone());
            let at = Pose2::new(net.grid.0 - 150.0, net.grid.3 + 120.0, 0.5);
            world.car_mut(id).unwrap().loose =
                Some(Loose { free: Some(at), open: true, away: true, ..Loose::default() });
            drive(&mut world, 5.0);
            assert!(world.car(id).unwrap().off_road());
            // By leaving the seat, or with K.
            if leave {
                world.release_wheel()
            } else {
                world.set_player_input(DriverInput { steers: false, ..input })
            }
            let mut secs = 0;
            while world.car(id).unwrap().loose.is_some() && secs < 60 {
                drive(&mut world, 1.0);
                secs += 1;
            }
            println!("FETCHED after {secs} s");
            assert!(secs < 60, "{:?}", world.car(id).unwrap().loose);
            assert!(deepest_overlap(&world) == 0.0);
            let from = world.car(id).unwrap().odometer_km();
            drive(&mut world, 20.0);
            assert!(world.cars.iter().all(|c| c.loose.is_none()), "nobody ran into it");
            assert!(world.car(id).unwrap().odometer_km() - from > 0.03, "it drives on");
        }
    }

    /// Somebody steers at random through traffic. The car never jumps, others stay solid, and
    /// when they let go it gets back to a lane.
    #[test]
    fn a_wild_driver_gets_home() {
        for (n, kind) in CityType::ALL.into_iter().cycle().take(5).enumerate() {
            let net = Arc::new(RoadNetwork::new(City::new(kind, n as u64 + 1)));
            let mut world = World::new(Arc::clone(&net), n as u64, 60);
            let mut dice = SimRng::new(n as u64 + 77);
            // Somebody on the expressway, which in some cities is a viaduct.
            let id = world.cars.iter().find(|c| net.on_expressway(c.lane)).unwrap().id;
            world.tap(id).unwrap();
            world.take_wheel(id).unwrap();
            let mut input = DriverInput { steers: true, selector: GearSelector::Drive, ..DriverInput::default() };
            let mut last = world.car(id).unwrap().pose(&net);
            let (mut lanes, mut deep_for, mut far) = (std::collections::BTreeSet::new(), 0, 0.0f64);
            let (mut height, mut off_for) = (0.0f64, 0);
            for ms in 0..150_000u32 {
                if ms % 700 == 0 {
                    input.steering_deg = (dice.next_f64() - 0.5) * if dice.below(3) == 0 { 700.0 } else { 60.0 };
                    input.throttle = 0.2 + dice.next_f64() * 0.5;
                    input.brake = if dice.below(6) == 0 { 0.5 } else { 0.0 };
                    let stuck = world.car(id).unwrap().v.abs() < 1.0 && dice.below(2) == 0;
                    input.selector =
                        if stuck || dice.below(10) == 0 { GearSelector::Reverse } else { GearSelector::Drive };
                    world.set_player_input(input.clone());
                }
                // Half of the time they do try to follow the road.
                if ms % 20 == 0 && ms % 14_000 > 7_000 {
                    let car = world.car(id).unwrap();
                    let k = net.lane(car.lane).path.curvature_at(car.s);
                    input.steering_deg = steering_wheel_deg(car.loose.map_or(0.0, |l| l.steering(car.v, k)));
                    world.set_player_input(input.clone());
                }
                world.step(Duration::from_millis(1), &mut Vec::new());
                let car = world.car(id).unwrap();
                let at = car.pose(&net);
                let jump = last.distance(&at);
                assert!(jump < 0.12 + car.v.abs() * 0.002, "{kind:?} {n}, {ms} ms: jumped {jump} m");
                far += jump;
                last = at;
                lanes.insert(car.lane);
                height = height.max(net.elevation(car.lane, car.s).0);
                let l = car.loose.unwrap();
                if ms % 100 == 0 {
                    let off = astray(&net, car);
                    off_for = if off > 0.7 { off_for + 1 } else { 0 };
                    assert!(off_for < 25 && off < 5.0, "{kind:?} {n}, {ms} ms: {off} m into something, {l:?}");
                    deep_for = if deepest_overlap(&world) > 0.3 { deep_for + 1 } else { 0 };
                    assert!(deep_for < 5, "{kind:?} {n}, {ms} ms: {}", deepest_overlap(&world));
                }
            }
            world.release_wheel();
            let mut secs = 0;
            while world.car(id).unwrap().loose.is_some() && secs < 240 {
                for _ in 0..1000 {
                    world.step(Duration::from_millis(1), &mut Vec::new());
                }
                secs += 1;
            }
            let car = world.car(id).unwrap();
            println!(
                "WILD {kind:?} {n}: {far:.0} m over {} lanes, up to {height:.1} m, home after {secs} s",
                lanes.len()
            );
            assert!(car.loose.is_none(), "{kind:?} {n}: {:?} {}", car.loose, car.plan.why);
            assert!(!lanes.is_empty() && far > 100.0, "{far} m over {} lanes", lanes.len());
        }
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
        for kind in [CityType::Suburbs, CityType::Country, CityType::Crossing, CityType::Metro] {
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

    /// Crash detection will watch the accelerometer: ordinary driving must never look like
    /// a crash. Tapped cars on their rails, through bends, lane changes and junctions.
    #[test]
    fn ordinary_driving_feels_like_no_crash() {
        let mut world = World::new(Arc::new(RoadNetwork::city(1)), 2, 40);
        let ids: Vec<CarId> = world.cars().iter().map(|c| c.id).take(6).collect();
        for &id in &ids {
            world.tap(id).unwrap();
        }
        let mut most = [0.0f64; 2];
        for _ in 0..12_000 {
            world.step(Duration::from_millis(10), &mut Vec::new());
            for car in world.cars().iter().filter(|c| c.knocks.count == 0) {
                if let Some(full) = &car.full {
                    let a = full.vehicle.state().accel;
                    most = [most[0].max(a[0].abs()), most[1].max(a[1].abs())];
                }
            }
        }
        println!("most forwards and sideways: {most:?} m/s²");
        assert!(most[0] < 9.0 && most[1] < 8.0, "{most:?}");
        assert!(most[1] > 1.0, "they do turn");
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
