//! The situations a mission can put its car in. Either way the car is tapped
//! from the start, in a city full of traffic.

use std::sync::Arc;
use std::time::Duration;

use can_core::BusId;
use serde::{Deserialize, Serialize};
use vehicle_sim::LockoutKind;

use super::roads::RoadNetwork;
use super::world::{CarLook, KESTREL_NEXT, KESTREL_VAN, NewCar, Personality, TapDriver, World};

/// Kinematic cars around the mission car.
pub const TRAFFIC: usize = 40;
/// The most that can be asked for.
pub const MAX_TRAFFIC: usize = 100;
const DEFAULT_ODOMETER_KM: f64 = 48_213.7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scenario {
    /// Parked on Market Avenue, engine idling. The player has the controls.
    #[default]
    Parked,
    /// The AI drives the car around the city.
    Driving,
}

/// Which car a mission uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MissionCar {
    /// The red hatchback: one bus.
    #[default]
    Sparrow,
    /// The blue sedan: three buses and a gateway.
    Merlin,
    /// The silver sedan: CAN FD.
    Lanner,
    /// The old white van, with the Sparrow's one bus.
    SparrowVan,
    /// The teal wagon, of a make that's different in every game: one bus.
    Stranger,
    /// The green sedan, of yet another make: two or three buses and a gateway.
    BigStranger,
}

impl MissionCar {
    fn look(self) -> CarLook {
        match self {
            Self::Sparrow => CarLook::red_hatchback(),
            Self::Merlin => CarLook::blue_sedan(),
            Self::Lanner => CarLook::silver_sedan(),
            Self::SparrowVan => CarLook::white_van(),
            Self::Stranger => CarLook::teal_wagon(),
            Self::BigStranger => CarLook::green_sedan(),
        }
    }

    /// Its place in the world's makes, if it isn't a usual Kestrel.
    fn make(self) -> Option<usize> {
        match self {
            Self::Sparrow | Self::Merlin => None,
            Self::Lanner => Some(KESTREL_NEXT),
            Self::SparrowVan => Some(KESTREL_VAN),
            // The first is Kestrel.
            Self::Stranger => Some(1),
            Self::BigStranger => Some(2),
        }
    }

    /// By the name used on the command line.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "sparrow" => Some(Self::Sparrow),
            "merlin" => Some(Self::Merlin),
            "lanner" => Some(Self::Lanner),
            _ => None,
        }
    }
}

/// A mission about more than one car.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FleetScene {
    /// Five taps, and nobody knows which car each is on. Find the blue sedan's.
    WhosWho,
    /// Eight fleet cars to tap. One has over 150,000 km.
    Odometers,
    /// Find the black sedan that drives like a getaway car, and stop it in time.
    Getaway,
    /// The player sits in a small car of another make. A Kestrel drives about for comparison.
    MixedFleet,
}

impl FleetScene {
    /// Whether the player chooses which cars to tap.
    pub fn free_taps(self) -> bool {
        matches!(self, Self::Odometers | Self::Getaway)
    }
}

/// How long the getaway car stays in town.
pub const GETAWAY_SECS: u64 = 240;
/// Fleet missions need a city with people in it, whatever the command line says.
const FLEET_TRAFFIC: usize = 30;
const GETAWAY_TRAFFIC: usize = 16;

/// Everything that decides the world a mission starts in.
#[derive(Clone, Copy, Debug, Default)]
pub struct Setup {
    pub scenario: Scenario,
    pub car: MissionCar,
    pub odometer_km: Option<f64>,
    /// Limit the tap to this bus.
    pub only_bus: Option<u8>,
    /// Connect a workshop's diagnostic tester.
    pub workshop: bool,
    /// Fit an ignition lockout.
    pub lockout: Option<LockoutKind>,
    /// Other cars around.
    pub traffic: usize,
    /// Decides the makes besides Kestrel.
    pub makes_seed: u64,
    /// A mission about several cars, which replaces the single mission car.
    pub fleet: Option<FleetScene>,
}

impl Setup {
    /// A fresh world with the mission car, tapped and in view.
    pub fn build(self, net: &Arc<RoadNetwork>, seed: u64) -> World {
        let mut world = World::new(Arc::clone(net), seed, 0);
        world.use_makes(self.makes_seed);
        let more = (self.traffic * net.kind.crowd()).min(MAX_TRAFFIC.max(self.traffic));
        let this = Self { traffic: more, ..self };
        if let Some(scene) = self.fleet {
            this.stage(scene, &mut world);
            return world;
        }
        let (spot, driver) = match self.scenario {
            Scenario::Parked => (net.parking, TapDriver::Player),
            Scenario::Driving => (net.drive_start, TapDriver::Ai),
        };
        world.add(NewCar {
            spot,
            look: self.car.look(),
            personality: Personality::steady(),
            odometer_km: self.odometer_km.unwrap_or(DEFAULT_ODOMETER_KM),
            tapped: Some(driver),
            parked: self.scenario == Scenario::Parked,
            make: self.car.make(),
        });
        if let Some(bus) = self.only_bus {
            world.restrict_tap(BusId(bus));
        }
        if self.workshop {
            world.connect_workshop();
        }
        if let Some(kind) = self.lockout {
            world.fit_lockout(kind, self.makes_seed);
        }
        world.spawn_traffic(this.traffic);
        world
    }

    fn stage(self, scene: FleetScene, world: &mut World) {
        let traffic = match scene {
            // Room to speed.
            FleetScene::Getaway => GETAWAY_TRAFFIC,
            _ => self.traffic.max(FLEET_TRAFFIC),
        };
        if scene != FleetScene::MixedFleet {
            world.spawn_traffic(traffic);
        }
        match scene {
            FleetScene::WhosWho => world.stage_whos_who(),
            FleetScene::Odometers => world.stage_odometers(),
            FleetScene::Getaway => world.stage_getaway(Duration::from_secs(GETAWAY_SECS)),
            FleetScene::MixedFleet => {
                let (parking, start) = (world.net.parking, world.net.drive_start);
                let car = |spot, look, driver, parked, make| NewCar {
                    spot,
                    look,
                    personality: Personality::steady(),
                    odometer_km: self.odometer_km.unwrap_or(DEFAULT_ODOMETER_KM),
                    tapped: Some(driver),
                    parked,
                    make: Some(make),
                };
                world.add(car(start, CarLook::red_hatchback(), TapDriver::Ai, false, 0));
                let theirs = world.add(car(parking, CarLook::teal_wagon(), TapDriver::Player, true, 1));
                world.set_active(theirs);
                world.target_active();
                world.spawn_traffic(traffic);
            }
        }
    }
}

impl Scenario {
    pub fn label(self) -> &'static str {
        match self {
            Self::Parked => "Parked, you're in the driver's seat",
            Self::Driving => "Driving around the city",
        }
    }

    /// A fresh world for this scenario with the red hatchback.
    #[cfg(test)]
    pub fn build(self, net: &Arc<RoadNetwork>, seed: u64, odometer_km: Option<f64>, traffic: usize) -> World {
        Setup { scenario: self, odometer_km, traffic, ..Default::default() }.build(net, seed)
    }
}

#[cfg(test)]
mod tests {
    //! The parked missions must be solvable the way their hints say.

    use std::time::Duration;

    use can_core::CanId;
    use vehicle_sim::{DriverInput, GearSelector};

    use super::*;
    use crate::sim::traffic::{Diff, DiffHit};

    fn run(world: &mut World, secs: f64, diff: &mut Diff) {
        let mut events = Vec::new();
        for _ in 0..(secs * 1000.0) as u32 {
            world.step(Duration::from_millis(1), &mut events);
        }
        for (_, e) in &events {
            diff.push(e);
        }
    }

    fn parked() -> World {
        Scenario::Parked.build(&Arc::new(RoadNetwork::city(1)), 7, None, 20)
    }

    /// Baseline with the controls at rest, then watch while `act` holds.
    fn diff_for(act: impl Fn(&mut DriverInput)) -> Vec<DiffHit> {
        let mut world = parked();
        let mut diff = Diff::default();
        run(&mut world, 1.0, &mut diff); // let things settle
        diff.start_baseline();
        run(&mut world, 3.0, &mut diff);
        diff.start_watching();
        let mut input = DriverInput::default();
        act(&mut input);
        world.set_player_input(input);
        run(&mut world, 1.5, &mut diff);
        diff.hits()
    }

    fn ids(hits: &[DiffHit]) -> Vec<u16> {
        let mut ids: Vec<u16> = hits
            .iter()
            .map(|h| match h {
                DiffHit::NewId(id) | DiffHit::Bit { id, .. } => id.raw() as u16,
            })
            .collect();
        ids.dedup();
        ids
    }

    fn bit(id: u16, pos: u16, value: bool) -> DiffHit {
        DiffHit::Bit { id: CanId::Standard(id), pos, value }
    }

    #[test]
    fn braking_shows_up_in_1a4_byte_2() {
        let hits = diff_for(|i| i.brake = 1.0);
        assert_eq!(ids(&hits), vec![0x1A4], "{hits:?}");
        assert!(hits.iter().any(|h| matches!(h, DiffHit::Bit { pos: 16..=23, .. })));
    }

    #[test]
    fn headlights_show_up_in_25f_and_3d1() {
        let hits = diff_for(|i| i.headlight_switch = true);
        assert!(hits.contains(&bit(0x25F, 19, true)), "{hits:?}");
        assert!(hits.contains(&bit(0x3D1, 2, true)), "{hits:?}");
    }

    #[test]
    fn gear_selector_moves_bits_36_to_38() {
        let hits = diff_for(|i| i.selector = GearSelector::Neutral); // code 2: bit 37
        assert!(hits.contains(&bit(0x0C4, 37, true)), "{hits:?}");
    }

    #[test]
    fn parked_car_stays_put_and_revs() {
        let mut world = parked();
        let mut input = DriverInput { throttle: 1.0, ..Default::default() };
        world.set_player_input(input.clone());
        run(&mut world, 2.0, &mut Diff::default());
        let snap = world.active_snapshot();
        assert!(snap.speed_kph < 0.01, "in Park the car mustn't move");
        assert_eq!(snap.place, "Market Ave");
        let rpm = snap.state.as_ref().unwrap().engine_rpm;
        assert!(rpm > 1500.0, "revs rise: {rpm}");
        input.steering_deg = -90.0;
        world.set_player_input(input);
        run(&mut world, 0.1, &mut Diff::default());
        let snap = world.active_snapshot();
        assert!(snap.player_driving && snap.road_wheel_angle < 0.0, "wheels turn right");
    }

    #[test]
    fn the_lanner_can_be_the_mission_car() {
        let setup = Setup { car: MissionCar::Lanner, makes_seed: 9, ..Default::default() };
        let world = setup.build(&Arc::new(RoadNetwork::city(1)), 3);
        let snap = world.active_snapshot();
        assert_eq!(snap.model, "Kestrel Next Lanner");
        assert_eq!(snap.buses.iter().filter(|b| b.fd_bitrate.is_some()).count(), 2);
    }

    #[test]
    fn only_the_mission_car_is_on_the_bus() {
        let mut world = parked();
        let mut events = Vec::new();
        for _ in 0..200 {
            world.step(Duration::from_millis(1), &mut events);
        }
        let mission = world.active().unwrap();
        assert!(!events.is_empty() && events.iter().all(|(id, _)| *id == mission));
        assert_eq!(world.cars().len(), 21);
    }
}
