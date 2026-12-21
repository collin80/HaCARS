//! The cars of a heist: parked ones, and those that people of either team drive.
//!
//! Other cars belong to the traffic, and an autopilot drives them whenever nobody else does.
//! These have a [`Car::crew`], and stay where they're left. Any number of them can have a
//! driver, and both teams can have a tap on one, with a transmitter each.

use vehicle_sim::{DriverInput, GearSelector, LockoutKind, Make};

use super::*;
use crate::sim::transmit::Limit;

/// What decides everything about a car that its thieves have to find out.
#[derive(Clone, Copy, Debug)]
pub struct Fitted {
    pub kind: LockoutKind,
    /// The seeds of its lockout and its parking assistant.
    pub lockout: u64,
    pub assistant: u64,
}

/// What a team may send on one bus.
pub const FRAMES_PER_SEC: f64 = 500.0;
const FRAMES_AT_ONCE: f64 = 100.0;

fn limited(mut tx: Transmitter, rival: bool) -> Transmitter {
    tx.rival = rival;
    tx.limit = Some(Limit::new(FRAMES_PER_SEC, FRAMES_AT_ONCE));
    tx
}

impl World {
    /// Adds a car that stands at a place on the map, with nobody in it.
    pub fn park(&mut self, at: Pose2, look: CarLook, make: Make, odometer_km: f64, seed: u64) -> CarId {
        self.makes.push(make);
        let id = self.add(NewCar {
            spot: self.net.parking,
            look,
            personality: Personality { lights_on: false, ..Personality::steady() },
            odometer_km,
            tapped: None,
            parked: false,
            make: Some(self.makes.len() - 1),
        });
        if let Some(car) = self.car_mut(id) {
            (car.seed, car.crew) = (seed, Some(false));
        }
        self.put(id, at);
        id
    }

    /// Stands a car somewhere else, with nobody in it.
    pub fn put(&mut self, id: CarId, at: Pose2) {
        let net = Arc::clone(&self.net);
        let Some(car) = self.car_mut(id) else { return };
        (car.v, car.curb, car.crew) = (0.0, 0.0, Some(false));
        car.loose = Some(Loose { free: Some(at), stranded: true, ..Loose::default() });
        car.route.clear();
        // Its lane first: how high it stands follows from that.
        let near = net.lanes_near(at.x, at.y, FIND_LANE_M).filter(|(id, _)| net.elevation(*id, 0.0).0 < 0.1);
        let nearest = near.map(|(id, lane)| (lane.path.nearest(at.x, at.y), id));
        let nearest = nearest.min_by(|a, b| a.0.1.hypot(a.0.2).total_cmp(&b.0.1.hypot(b.0.2)));
        if let Some(((s, ..), lane)) = nearest {
            (car.lane, car.s) = (lane, s);
        }
        car.extend_route(&net);
        car.find_lane(&net, 2.0);
        if let Some(full) = car.full.as_deref_mut() {
            full.vehicle.knock(0.0, 0.0);
            full.driver = Driver::Player(idle(0.0));
        }
        self.last_plan = None;
    }

    /// Takes a car out of the world.
    pub fn remove(&mut self, id: CarId) {
        self.cars.retain(|c| c.id != id);
        // These count the cars.
        self.near.clear();
        self.astray.clear();
        self.last_plan = None;
    }

    /// Begins to simulate a car's buses, for whichever team. Does nothing if they are already.
    pub fn open(&mut self, id: CarId, fitted: Option<Fitted>) {
        let Some(i) = self.cars.iter().position(|c| c.id == id && !c.tapped()) else { return };
        let mut vehicle = self.vehicle_for(&self.cars[i]);
        if let Some(fitted) = fitted {
            vehicle.fit_lockout(fitted.kind, fitted.lockout);
            vehicle.fit_assistant(fitted.assistant);
        }
        let mut full = FullCar::new(vehicle, Driver::Player(idle(self.cars[i].v)));
        full.tx = full.tx.into_iter().map(|tx| limited(tx, false)).collect();
        full.rival_tx = full.vehicle.layout().buses.iter().map(|b| limited(Transmitter::new(b.fd), true)).collect();
        // The box and the engine are where one begins.
        full.bus = full.vehicle.lockout_bus();
        self.cars[i].full = Some(full);
    }

    /// Stops simulating them, once no team has a tap there.
    pub fn close(&mut self, id: CarId) {
        let Some(car) = self.car_mut(id) else { return };
        if let Some(full) = car.full.take() {
            car.odometer_km = full.vehicle.state().odometer_km;
        }
    }

    /// Lets somebody into a car, or out of it.
    pub fn man(&mut self, id: CarId, manned: bool) {
        let net = Arc::clone(&self.net);
        let Some(car) = self.car_mut(id).filter(|c| c.crew.is_some() && c.crew != Some(manned)) else { return };
        car.crew = Some(manned);
        if manned {
            // Beside the road the car can't find its own way.
            let steers = car.off_road();
            if let Some(loose) = &mut car.loose {
                loose.stranded = false;
            }
            if let Some(full) = car.full.as_deref_mut() {
                full.driver = Driver::Player(DriverInput { steers, ..DriverInput::default() });
            }
            return;
        }
        if car.loose.is_none_or(|l| l.free.is_none()) {
            car.cut_loose(&net);
        }
        let v = car.v;
        if let Some(loose) = &mut car.loose {
            loose.stranded = true;
        }
        if let Some(full) = car.full.as_deref_mut() {
            full.driver = Driver::Player(idle(v));
        }
    }

    /// Where a car's controls are, if somebody sits in it.
    pub fn input_of(&self, id: CarId) -> Option<&DriverInput> {
        let car = self.car(id).filter(|c| c.crew == Some(true))?;
        match &car.full()?.driver {
            Driver::Player(input) => Some(input),
            Driver::Ai(_) => None,
        }
    }

    pub fn set_input_of(&mut self, id: CarId, input: DriverInput) {
        let car = self.car_mut(id).filter(|c| c.crew == Some(true));
        if let Some(FullCar { driver: Driver::Player(current), .. }) = car.and_then(|c| c.full.as_deref_mut()) {
            *current = input;
        }
    }

    /// A team's transmitter on one bus of an open car.
    pub fn transmitter_of(&mut self, id: CarId, bus: BusId, rival: bool) -> Option<&mut Transmitter> {
        let full = self.car_mut(id)?.full.as_deref_mut()?;
        let tx = if rival { &mut full.rival_tx } else { &mut full.tx };
        tx.get_mut(bus.index())
    }

    /// Forgets everything a team is sending to a car, because its tap is gone.
    pub fn silence(&mut self, id: CarId, rival: bool) {
        let Some(full) = self.car_mut(id).and_then(|c| c.full.as_deref_mut()) else { return };
        let fresh = full.vehicle.layout().buses.iter().map(|b| limited(Transmitter::new(b.fd), rival)).collect();
        *(if rival { &mut full.rival_tx } else { &mut full.tx }) = fresh;
    }

    /// [`Self::snapshot`] for a team, one of whom sits in `seat`.
    pub fn snapshot_of(&self, view: Option<(CarId, BusId)>, rival: bool, seat: Option<CarId>) -> CarSnapshot {
        let mut snap = self.snapshot(view);
        snap.player_driving = seat.is_some() && seat == view.map(|(car, _)| car);
        // What came of the other's frames isn't for this one to know.
        let ours = if rival { [NodeId::RIVAL, NodeId::RIVAL_EXTERNAL] } else { [NodeId::ATTACKER, NodeId::EXTERNAL] };
        snap.stats.last_rejection = snap.stats.last_rejection.filter(|r| ours.contains(&r.origin));
        if let Some(r) = &mut snap.stats.last_rejection {
            r.origin = NodeId::ATTACKER;
        }
        let full = view.and_then(|(car, _)| self.car(car)?.full());
        if let Some(full) = full.filter(|_| rival) {
            for (bus, tx) in snap.buses.iter_mut().zip(&full.rival_tx) {
                bus.sending = !tx.idle();
            }
        }
        snap
    }

    pub fn pose_of(&self, id: CarId) -> Option<Pose2> {
        Some(self.car(id)?.pose(&self.net))
    }

    /// How fast it goes (m/s), either way.
    pub fn speed_of(&self, id: CarId) -> f64 {
        self.car(id).map_or(0.0, |c| c.v.abs())
    }

    /// Whether the engine runs. That of a car nobody has opened doesn't.
    pub fn running(&self, id: CarId) -> bool {
        self.car(id).and_then(Car::full).is_some_and(|f| f.vehicle.state().engine_on)
    }

    /// Whether a car would fit here, with nothing else and nothing solid in its way.
    pub fn room_at(&self, at: Pose2, body: Body) -> bool {
        let car = Solid::new(body, at, 0.0, 0.0, 0.0);
        self.net.land().solids.touching(&car, 0.0).is_empty()
            && self.cars.iter().all(|c| {
                let other = c.solid(&self.net);
                c.height(&self.net).0 > 3.0 || bump::contact(&car, &other).is_none()
            })
    }
}

/// The controls of a car that nobody is in.
fn idle(v: f64) -> DriverInput {
    let selector = if v.abs() < 0.3 { GearSelector::Park } else { GearSelector::Neutral };
    DriverInput { selector, ..DriverInput::default() }
}
