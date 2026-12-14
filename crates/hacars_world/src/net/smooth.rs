//! Smooth movement out of about 30 positions a second.

use std::collections::HashMap;
use std::f64::consts::{PI, TAU};
use std::time::{Duration, Instant};

use crate::link::Update;
use crate::sim::world::CarId;

/// A car that's further away than this in the next update didn't drive there.
const JUMP_M: f64 = 25.0;
/// The time between updates is never taken for longer than this.
const MAX_INTERVAL: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pose {
    x: f64,
    y: f64,
    z: f64,
    slope: f64,
    heading: f64,
    steering: f64,
    wheels: f64,
}

/// From `a` to `b` the short way round.
fn turn(a: f64, b: f64, t: f64) -> f64 {
    a + ((b - a + PI).rem_euclid(TAU) - PI) * t
}

impl Pose {
    fn towards(&self, to: &Pose, t: f64) -> Pose {
        let mix = |a: f64, b: f64| a + (b - a) * t;
        Pose {
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            z: mix(self.z, to.z),
            slope: mix(self.slope, to.slope),
            heading: turn(self.heading, to.heading, t),
            steering: mix(self.steering, to.steering),
            wheels: turn(self.wheels, to.wheels, t),
        }
    }
}

/// Moves every car from where it was shown to where the last update has it, in the time
/// that usually passes between updates.
pub struct Smoother {
    run: Option<u32>,
    cars: HashMap<CarId, (Pose, Pose)>,
    arrived: Instant,
    /// Seconds between updates, on average.
    interval: f64,
}

impl Smoother {
    pub fn new(now: Instant) -> Self {
        Self { run: None, cars: HashMap::new(), arrived: now, interval: super::UPDATE_EVERY.as_secs_f64() }
    }

    fn part(&self, now: Instant) -> f64 {
        (now.saturating_duration_since(self.arrived).as_secs_f64() / self.interval).min(1.0)
    }

    /// Takes the positions of an update that arrived `now`.
    pub fn take(&mut self, update: &Update, now: Instant) {
        let part = self.part(now);
        let same = self.run == Some(update.run);
        let cars = update.cars.iter().map(|car| {
            let to = Pose {
                x: car.x,
                y: car.y,
                z: car.z,
                slope: car.slope,
                heading: car.heading,
                steering: car.road_wheel_angle,
                wheels: car.wheel_spin,
            };
            let shown = self.cars.get(&car.id).filter(|_| same).map(|(a, b)| a.towards(b, part));
            let from = shown.filter(|s| (s.x - to.x).hypot(s.y - to.y) < JUMP_M).unwrap_or(to);
            (car.id, (from, to))
        });
        self.cars = cars.collect();
        let passed = now.saturating_duration_since(self.arrived).min(Duration::from_secs_f64(MAX_INTERVAL));
        self.interval = (self.interval * 0.9 + passed.as_secs_f64() * 0.1).max(0.001);
        (self.run, self.arrived) = (Some(update.run), now);
    }

    /// Puts the cars in `update` where they are `now`.
    pub fn apply(&self, update: &mut Update, now: Instant) {
        let part = self.part(now);
        for car in &mut update.cars {
            let Some((from, to)) = self.cars.get(&car.id) else { continue };
            let pose = from.towards(to, part);
            (car.x, car.y, car.heading) = (pose.x, pose.y, pose.heading);
            (car.z, car.slope) = (pose.z, pose.slope);
            (car.road_wheel_angle, car.wheel_spin) = (pose.steering, pose.wheels);
            if Some(car.id) == update.active {
                (update.car.x, update.car.y, update.car.heading) = (pose.x, pose.y, pose.heading);
                update.car.road_wheel_angle = pose.steering;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_take_the_short_way() {
        assert!((turn(3.0, -3.0, 0.5) - PI).abs() < 1e-9);
        assert!((turn(0.1, TAU - 0.1, 0.5)).abs() < 1e-9);
        assert_eq!(turn(1.0, 2.0, 1.0), 2.0);
    }
}
