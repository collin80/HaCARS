//! The situations a mission can put its car in. Either way the car is the
//! red hatchback, tapped from the start, in a city full of traffic.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::roads::RoadNetwork;
use super::world::{CarLook, NewCar, Personality, TapDriver, World};

/// Kinematic cars around the mission car.
pub const TRAFFIC: usize = 40;
const DEFAULT_ODOMETER_KM: f64 = 48_213.7;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scenario {
    /// Parked on Market Avenue, engine idling. The player has the controls.
    #[default]
    Parked,
    /// The AI drives the car around the city.
    Driving,
}

impl Scenario {
    pub fn label(self) -> &'static str {
        match self {
            Self::Parked => "Parked, you're in the driver's seat",
            Self::Driving => "Driving around the city",
        }
    }

    /// A fresh world for this scenario: the mission car, tapped and in view,
    /// with `traffic` other cars around it.
    pub fn build(self, net: &Arc<RoadNetwork>, seed: u64, odometer_km: Option<f64>, traffic: usize) -> World {
        let mut world = World::new(Arc::clone(net), seed, 0);
        let (spot, driver) = match self {
            Self::Parked => (net.parking, TapDriver::Player),
            Self::Driving => (net.drive_start, TapDriver::Ai),
        };
        world.add(NewCar {
            spot,
            look: CarLook::red_hatchback(),
            personality: Personality::steady(),
            odometer_km: odometer_km.unwrap_or(DEFAULT_ODOMETER_KM),
            tapped: Some(driver),
            parked: self == Self::Parked,
        });
        world.spawn_traffic(traffic);
        world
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
