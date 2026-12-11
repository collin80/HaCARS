//! The AI driver of a tapped car.
//!
//! Traffic decides how hard to accelerate or brake (car following, lights,
//! turns; see `world.rs`). For a car whose bus is being simulated, that
//! decision has to reach the road through ordinary [`DriverInput`]s (pedals,
//! steering wheel, stalk), so everything it does shows up on the CAN bus
//! through the car's ECUs, exactly as a human driver's actions would.

use vehicle_sim::{DriverInput, GearSelector, TurnStalk};

/// Steering wheel turns per road-wheel turn.
pub const STEERING_RATIO: f64 = 15.0;
pub const WHEELBASE_M: f64 = 2.6;
/// Full brake pedal decelerates the car at about this rate (m/s²).
const FULL_BRAKE_DECEL: f64 = 8.1;
/// Seconds parked with the engine idling before the drive starts.
const START_SECS: f64 = 3.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Engine idling in Park, then foot on brake and shift to Drive.
    Starting {
        since: f64,
    },
    Driving,
}

#[derive(Clone, Debug)]
pub struct Autopilot {
    phase: Phase,
}

impl Autopilot {
    /// A driver who has just got into a parked car at time `t`.
    pub fn starting(t: f64) -> Self {
        Self { phase: Phase::Starting { since: t } }
    }

    /// A driver already on the move (a car tapped mid-drive).
    pub fn driving() -> Self {
        Self { phase: Phase::Driving }
    }

    /// The controls for this instant. `t` is sim time in seconds, `v` the
    /// car's speed (m/s), `accel` what traffic wants (m/s²), `curvature` the
    /// lane's curvature here, and `stalk` the indicator traffic wants.
    pub fn input(&mut self, t: f64, v: f64, accel: f64, curvature: f64, stalk: TurnStalk) -> DriverInput {
        let mut input = DriverInput {
            headlight_switch: true,
            selector: GearSelector::Drive,
            steering_deg: steering_wheel_deg(curvature),
            turn_stalk: stalk,
            ..DriverInput::default()
        };
        if let Phase::Starting { since } = self.phase {
            let elapsed = t - since;
            if elapsed >= START_SECS {
                self.phase = Phase::Driving;
            } else {
                if elapsed < START_SECS - 1.0 {
                    input.selector = GearSelector::Park;
                } else {
                    input.brake = 0.4;
                }
                input.turn_stalk = TurnStalk::Off;
                return input;
            }
        }
        let (throttle, brake) = pedals(v, accel);
        input.throttle = throttle;
        input.brake = brake;
        input
    }
}

pub fn steering_wheel_deg(path_curvature: f64) -> f64 {
    (WHEELBASE_M * path_curvature).atan().to_degrees() * STEERING_RATIO
}

/// Acceleration (m/s²) → (throttle, brake), tuned to the reference car.
pub fn pedals(v: f64, accel: f64) -> (f64, f64) {
    if accel <= 0.0 && v < 0.3 {
        return (0.0, 0.4); // hold the car still
    }
    if accel >= 0.0 {
        ((0.05 + 0.004 * v + 0.25 * accel).clamp(0.0, 0.8), 0.0)
    } else if accel < -0.15 {
        (0.0, (-accel / FULL_BRAKE_DECEL * 1.1).clamp(0.0, 1.0))
    } else {
        (0.0, 0.0) // coast
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_in_park_then_drives() {
        let mut a = Autopilot::starting(10.0);
        assert_eq!(a.input(10.5, 0.0, 1.0, 0.0, TurnStalk::Left).selector, GearSelector::Park);
        let shifting = a.input(12.5, 0.0, 1.0, 0.0, TurnStalk::Left);
        assert!(shifting.selector == GearSelector::Drive && shifting.brake > 0.0);
        assert_eq!(shifting.turn_stalk, TurnStalk::Off);
        let go = a.input(13.1, 0.0, 1.0, 0.0, TurnStalk::Left);
        assert!(go.throttle > 0.2 && go.turn_stalk == TurnStalk::Left);
    }

    #[test]
    fn pedals_follow_the_request() {
        assert_eq!(pedals(0.0, -1.0), (0.0, 0.4), "holds still");
        assert!(pedals(10.0, -4.0).1 > 0.5);
        assert!(pedals(10.0, 1.0).0 > 0.25);
        assert_eq!(pedals(10.0, -0.1), (0.0, 0.0));
    }

    #[test]
    fn steering_follows_curvature() {
        let corner = steering_wheel_deg(1.0 / 10.25);
        assert!((200.0..260.0).contains(&corner), "{corner}");
        assert_eq!(steering_wheel_deg(0.0), 0.0);
    }
}
