//! A scripted driver for demos and tests. It runs a 60-second loop that
//! exercises every signal in the reference layout.

use can_core::SimTime;

use crate::state::{DriverInput, GearSelector, TurnStalk};

#[derive(Clone, Copy, Debug, Default)]
pub struct DemoDriver;

impl DemoDriver {
    /// Length of one loop of the script, in seconds.
    pub const CYCLE_SECS: f64 = 60.0;

    /// The input at simulation time `t`.
    ///
    /// | time (s) | what happens |
    /// |---|---|
    /// | 0–3   | parked, engine idling, headlights on at 1 s |
    /// | 3–4   | foot on brake, shift to Drive |
    /// | 4–14  | pull away, moderate throttle |
    /// | 14–20 | city cruise |
    /// | 20–23 | indicate left and turn |
    /// | 23–30 | hard acceleration onto the expressway |
    /// | 30–38 | expressway cruise |
    /// | 38–41 | indicate right, change lanes |
    /// | 41–50 | brake to a stop |
    /// | 50–55 | stopped, hazards on |
    /// | 55–60 | park, front-left door opens |
    pub fn input_at(&self, t: SimTime) -> DriverInput {
        let t = t.as_secs_f64() % Self::CYCLE_SECS;
        let between = |a: f64, b: f64| t >= a && t < b;
        let mut input = DriverInput {
            headlight_switch: between(1.0, 58.0),
            selector: if between(3.0, 55.0) { GearSelector::Drive } else { GearSelector::Park },
            ..DriverInput::default()
        };

        if between(3.0, 4.0) || between(50.0, 55.0) {
            input.brake = 0.3;
        } else if between(41.0, 50.0) {
            input.brake = 0.35;
        }

        input.throttle = if between(4.0, 14.0) {
            0.45
        } else if between(14.0, 20.0) {
            0.2
        } else if between(20.0, 23.0) {
            0.12
        } else if between(23.0, 30.0) {
            0.65
        } else if between(30.0, 41.0) {
            0.3
        } else {
            0.0
        };

        if between(20.0, 23.0) {
            input.turn_stalk = TurnStalk::Left;
            // Smooth left turn: up to 90° of wheel angle and back.
            input.steering_deg = 90.0 * ((t - 20.0) / 3.0 * std::f64::consts::PI).sin();
        } else if between(38.0, 41.0) {
            input.turn_stalk = TurnStalk::Right;
            input.steering_deg = -8.0 * ((t - 38.0) / 3.0 * std::f64::consts::PI).sin();
        } else {
            // Small corrections, so the steering signal is never perfectly still.
            input.steering_deg = 1.5 * (t * 0.7).sin();
        }

        input.hazard_switch = between(50.0, 55.0);
        input.doors_open[0] = between(56.0, 58.0);
        input
    }
}
