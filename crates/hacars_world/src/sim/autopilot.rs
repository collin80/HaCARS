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
/// Full brake pedal would decelerate the car at about this rate (m/s²)...
const FULL_BRAKE_DECEL: f64 = 11.85;
/// ...if the tyres held. Drivers in traffic never press so hard that the wheels lock.
const MOST_BRAKE: f64 = 0.8;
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

/// A driver's right foot: on the brake or off it. What traffic asks for
/// changes from one moment to the next, but a foot doesn't. It goes to the
/// brake when braking is clearly needed, eases off rather than letting go, and
/// leaves it only to speed up again.
#[derive(Clone, Copy, Debug, Default)]
pub struct Foot {
    braking: bool,
    /// When it last moved.
    since: f64,
}

impl Foot {
    /// A lighter wish to slow down (m/s²) is left to the engine.
    const PRESS: f64 = -0.5;
    /// It comes off when traffic wants at least this much.
    const RELEASE: f64 = 0.1;
    /// It stays where it is for this long, in seconds...
    const SETTLE_SECS: f64 = 0.5;
    /// ...unless braking this hard is needed.
    const URGENT: f64 = -4.0;
    /// A foot that only rests on the pedal. Enough for the brake lights.
    const LIGHT: f64 = 0.03;

    pub fn braking(self) -> bool {
        self.braking
    }

    pub fn update(&mut self, t: f64, v: f64, accel: f64) {
        let settled = t - self.since >= Self::SETTLE_SECS;
        // At walking pace, the last metre to a stop line always looks urgent.
        let urgent = v > 2.0 && accel < Self::URGENT;
        let holding_still = v < 0.3 && accel <= 0.0;
        let wanted =
            if self.braking { holding_still || accel < Self::RELEASE } else { holding_still || accel < Self::PRESS };
        if wanted != self.braking && (settled || urgent) {
            *self = Self { braking: wanted, since: t };
        }
    }
}

#[derive(Clone, Debug)]
pub struct Autopilot {
    phase: Phase,
    foot: Foot,
}

impl Autopilot {
    /// A driver who has just got into a parked car at time `t`.
    pub fn starting(t: f64) -> Self {
        Self { phase: Phase::Starting { since: t }, foot: Foot::default() }
    }

    /// A driver already on the move (a car tapped mid-drive).
    pub fn driving() -> Self {
        Self { phase: Phase::Driving, foot: Foot::default() }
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
                    input.brake = 0.28;
                }
                input.turn_stalk = TurnStalk::Off;
                return input;
            }
        }
        self.foot.update(t, v, accel);
        let (throttle, brake) = pedals(v, accel, self.foot);
        input.throttle = throttle;
        input.brake = brake;
        input
    }
}

pub fn steering_wheel_deg(path_curvature: f64) -> f64 {
    (WHEELBASE_M * path_curvature).atan().to_degrees() * STEERING_RATIO
}

/// Acceleration (m/s²) → (throttle, brake), tuned to the reference car.
pub fn pedals(v: f64, accel: f64, foot: Foot) -> (f64, f64) {
    if foot.braking() {
        let hold = if v < 0.3 && accel <= 0.0 { 0.28 } else { Foot::LIGHT };
        (0.0, (-accel / FULL_BRAKE_DECEL * 1.1).clamp(hold, MOST_BRAKE))
    } else if accel >= 0.0 {
        ((0.05 + 0.004 * v + 0.25 * accel).clamp(0.0, 0.8), 0.0)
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
        let pedals = |v, accel| {
            let mut foot = Foot::default();
            foot.update(10.0, v, accel);
            pedals(v, accel, foot)
        };
        assert_eq!(pedals(0.0, -1.0), (0.0, 0.28), "holds still");
        assert!(pedals(10.0, -4.0).1 > 0.3);
        assert!(pedals(10.0, 1.0).0 > 0.25);
        assert_eq!(pedals(10.0, -0.1), (0.0, 0.0));
    }

    #[test]
    fn the_foot_stays_on_the_brake_until_its_time_to_go() {
        let mut foot = Foot::default();
        // Traffic keeps changing its mind, 100 times a second.
        for i in 0..300 {
            foot.update(1.0 + f64::from(i) * 0.01, 10.0, if i % 2 == 0 { -1.5 } else { -0.05 });
            assert!(foot.braking());
        }
        assert!(pedals(10.0, -0.05, foot).1 > 0.02, "eased off, lights still on");
        foot.update(4.1, 10.0, 0.5);
        assert!(!foot.braking());
        foot.update(4.2, 10.0, -1.0);
        assert!(!foot.braking(), "not so soon");
        foot.update(4.2, 10.0, -5.0);
        assert!(foot.braking(), "unless it's urgent");
    }

    #[test]
    fn steering_follows_curvature() {
        let corner = steering_wheel_deg(1.0 / 10.25);
        assert!((200.0..260.0).contains(&corner), "{corner}");
        assert_eq!(steering_wheel_deg(0.0), 0.0);
    }
}
