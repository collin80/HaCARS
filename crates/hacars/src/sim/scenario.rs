//! The situations a mission can put the car in.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DriverInput, Vehicle, VehicleConfig};

use super::car::{CarSim, Driver};
use super::track::Track;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scenario {
    /// Parked on Market Avenue, engine idling. The player has the controls.
    #[default]
    Parked,
    /// The autopilot drives laps of the city loop.
    Driving,
}

impl Scenario {
    pub fn label(self) -> &'static str {
        match self {
            Self::Parked => "Parked, you're in the driver's seat",
            Self::Driving => "Driving around the city",
        }
    }

    /// A fresh car for this scenario.
    pub fn build(self, track: &Arc<Track>, seed: u64, odometer_km: Option<f64>) -> CarSim {
        let mut config = VehicleConfig { seed, ..Default::default() };
        if let Some(km) = odometer_km {
            config.odometer_km = km;
        }
        let vehicle = Vehicle::new(kestrel_sparrow(), config).expect("reference layout is valid");
        match self {
            Self::Driving => CarSim::new(vehicle, Arc::clone(track)),
            Self::Parked => {
                let market = track.segments().iter().find(|s| s.name == "Market Avenue").map_or(0.0, |s| s.start_s);
                CarSim::with_driver(vehicle, Arc::clone(track), market + 180.0, Driver::Player(DriverInput::default()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    //! The parked missions must be solvable the way their hints say.

    use std::time::Duration;

    use can_core::CanId;
    use vehicle_sim::GearSelector;

    use super::*;
    use crate::sim::traffic::{Diff, DiffHit};

    fn run(car: &mut CarSim, secs: f64, diff: &mut Diff) {
        let mut events = Vec::new();
        for _ in 0..(secs * 1000.0) as u32 {
            car.step(Duration::from_millis(1), &mut events);
        }
        for e in &events {
            diff.push(e);
        }
    }

    /// Baseline with the controls at rest, then watch while `act` holds.
    fn diff_for(act: impl Fn(&mut DriverInput)) -> Vec<DiffHit> {
        let track = Arc::new(Track::demo_loop());
        let mut car = Scenario::Parked.build(&track, 7, None);
        let mut diff = Diff::default();
        run(&mut car, 1.0, &mut diff); // let things settle
        diff.start_baseline();
        run(&mut car, 3.0, &mut diff);
        diff.start_watching();
        let mut input = DriverInput::default();
        act(&mut input);
        car.set_player_input(input);
        run(&mut car, 1.5, &mut diff);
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
        let track = Arc::new(Track::demo_loop());
        let mut car = Scenario::Parked.build(&track, 7, None);
        let mut input = DriverInput { throttle: 1.0, ..Default::default() };
        car.set_player_input(input.clone());
        run(&mut car, 2.0, &mut Diff::default());
        let snap = car.snapshot();
        assert!(snap.speed_kph < 0.01, "in Park the car mustn't move");
        assert!(car.vehicle.state().engine_rpm > 1500.0, "revs rise: {}", car.vehicle.state().engine_rpm);
        input.steering_deg = -90.0;
        car.set_player_input(input);
        run(&mut car, 0.1, &mut Diff::default());
        assert!(snap.player_driving && car.snapshot().road_wheel_angle < 0.0, "wheels turn right");
    }
}
