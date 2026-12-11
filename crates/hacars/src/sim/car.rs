//! One simulated car in the world: its vehicle model and CAN bus, its
//! position on the track, and its driver.

use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, SimTime};
use vehicle_sim::{DriverInput, Vehicle, VehicleOutputs, VehicleState, VehicleStats};

use super::autopilot::{Autopilot, STEERING_RATIO};
use super::track::Track;

/// Tyre radius used for wheel spin, in metres.
pub const WHEEL_RADIUS_M: f64 = 0.33;

/// Everything the renderer and HUD need about the car at one instant.
#[derive(Clone, Debug, Default)]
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
    /// Total wheel rotation in radians.
    pub wheel_spin: f64,
    pub brake: f64,
    pub outputs: VehicleOutputs,
    pub segment: &'static str,
    pub light_red: bool,
    pub lap: u32,
    /// Total time the bus has been busy, for computing load.
    pub bus_busy: Duration,
    /// The car's true physical state (for the HUD and plot overlays).
    pub state: Option<VehicleState>,
    pub player_driving: bool,
    /// Injection and rejection tallies, for the Transmit tool's feedback.
    pub stats: VehicleStats,
}

/// Who is at the wheel.
pub enum Driver {
    /// Drives laps on its own.
    Autopilot(Autopilot),
    /// The player, through the driver's-seat controls.
    Player(DriverInput),
}

pub struct CarSim {
    pub vehicle: Vehicle,
    pub track: Arc<Track>,
    driver: Driver,
    /// Distance along the track centerline.
    s: f64,
    lap: u32,
    wheel_spin: f64,
}

impl CarSim {
    /// A car at the start of the loop, driven by the autopilot.
    pub fn new(vehicle: Vehicle, track: Arc<Track>) -> Self {
        Self::with_driver(vehicle, track, 0.0, Driver::Autopilot(Autopilot::default()))
    }

    /// A car at `s` along the track with the given driver.
    pub fn with_driver(vehicle: Vehicle, track: Arc<Track>, s: f64, driver: Driver) -> Self {
        Self { vehicle, track, driver, s, lap: 0, wheel_spin: 0.0 }
    }

    /// Sets the player's controls. Ignored while the autopilot drives.
    pub fn set_player_input(&mut self, input: DriverInput) {
        if let Driver::Player(current) = &mut self.driver {
            *current = input;
        }
    }

    /// Advances the car by `dt` (keep it at about 1 ms), appending bus traffic to `out`.
    pub fn step(&mut self, dt: Duration, out: &mut Vec<BusEvent>) {
        let t = self.vehicle.now().as_secs_f64();
        let v = self.vehicle.state().speed_mps;
        let input = match &mut self.driver {
            Driver::Autopilot(a) => a.input(t, self.s, v, &self.track),
            Driver::Player(input) => input.clone(),
        };
        self.vehicle.advance(dt, &input, out);

        let v = self.vehicle.state().speed_mps;
        let travelled = v * dt.as_secs_f64();
        let next = self.s + travelled / self.track.lane_stretch(self.s);
        if next >= self.track.length() {
            self.lap += 1;
        }
        self.s = self.track.wrap(next);
        self.wheel_spin = (self.wheel_spin + travelled / WHEEL_RADIUS_M) % std::f64::consts::TAU;
    }

    pub fn snapshot(&self) -> CarSnapshot {
        let pose = self.track.lane_pose(self.s);
        let state = self.vehicle.state();
        CarSnapshot {
            now: self.vehicle.now(),
            x: pose.x,
            y: pose.y,
            heading: pose.heading,
            speed_kph: state.speed_kph(),
            road_wheel_angle: state.steering_deg.to_radians() / STEERING_RATIO,
            wheel_spin: self.wheel_spin,
            brake: state.brake,
            outputs: self.vehicle.outputs().clone(),
            segment: self.track.segment_at(self.s).name,
            light_red: match &self.driver {
                Driver::Autopilot(a) => a.light_is_red(&self.track, self.s),
                // Nobody obeys it, so a plain cycle will do.
                Driver::Player(_) => self.vehicle.now().as_secs_f64() % 40.0 < 20.0,
            },
            lap: self.lap,
            bus_busy: self.vehicle.bus().stats().busy,
            state: Some(state.clone()),
            player_driving: matches!(self.driver, Driver::Player(_)),
            stats: *self.vehicle.stats(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vehicle_sim::VehicleConfig;
    use vehicle_sim::reference::kestrel_sparrow;

    fn car() -> CarSim {
        let vehicle = Vehicle::new(kestrel_sparrow(), VehicleConfig::default()).unwrap();
        CarSim::new(vehicle, Arc::new(Track::demo_loop()))
    }

    /// Drive a full lap headlessly. Checks speed limits, the light and the indicators.
    #[test]
    fn drives_a_lap_sensibly() {
        let mut car = car();
        let mut events = Vec::new();
        let mut max_on_corner: f64 = 0.0;
        let mut max_on_expressway: f64 = 0.0;
        let mut stopped_on_east_street = false;
        let mut left_blinks = false;
        let mut right_blinks = false;
        let step = Duration::from_millis(1);
        while car.lap == 0 {
            car.step(step, &mut events);
            events.clear();
            let snap = car.snapshot();
            assert!(snap.now.as_secs_f64() < 300.0, "lap took too long");
            match snap.segment {
                "Harbor Ramp" | "Fifth Corner" | "Market Corner" | "Dock Corner" => {
                    max_on_corner = max_on_corner.max(snap.speed_kph)
                }
                "Harbor Expressway" => max_on_expressway = max_on_expressway.max(snap.speed_kph),
                "East Street" if snap.now.as_secs_f64() > 5.0 && snap.speed_kph < 0.1 => stopped_on_east_street = true,
                _ => {}
            }
            left_blinks |= snap.outputs.left_indicator && !snap.outputs.right_indicator;
            right_blinks |= snap.outputs.right_indicator && !snap.outputs.left_indicator;
        }
        assert!(max_on_corner < 45.0, "corners at {max_on_corner} km/h");
        assert!(max_on_expressway > 75.0, "expressway at {max_on_expressway} km/h");
        assert!(stopped_on_east_street, "should stop at the light");
        assert!(left_blinks && right_blinks);
    }
}
