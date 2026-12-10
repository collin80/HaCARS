//! The AI driver of the car the player is tapping.
//!
//! It drives through ordinary [`DriverInput`]s (pedals, steering wheel,
//! stalk), so everything it does shows up on the CAN bus through the car's
//! ECUs, exactly as a human driver's actions would.

use vehicle_sim::{DriverInput, GearSelector, TurnStalk};

use super::track::Track;

/// Comfortable deceleration used for speed planning, in m/s².
const PLAN_DECEL: f64 = 1.8;
/// How far ahead the driver looks for slower segments, in metres.
const LOOKAHEAD_M: f64 = 250.0;
/// Seconds spent waiting at the red light.
const RED_LIGHT_SECS: f64 = 5.0;
/// Seconds of indicating before a turn or lane change.
const SIGNAL_LEAD_SECS: f64 = 3.0;
/// Steering wheel turns per road-wheel turn.
pub const STEERING_RATIO: f64 = 15.0;
pub const WHEELBASE_M: f64 = 2.6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    /// Engine idling in Park, then foot on brake and shift to Drive.
    Starting,
    Driving,
    /// Stopped at the light since this time.
    WaitingAtLight {
        since: f64,
    },
    /// Pulling away from the light. The stop line is ignored until it's behind us.
    LeavingLight,
}

#[derive(Clone, Debug)]
pub struct Autopilot {
    phase: Phase,
}

impl Default for Autopilot {
    fn default() -> Self {
        Self { phase: Phase::Starting }
    }
}

impl Autopilot {
    /// Red while waiting at the light, and while approaching it.
    pub fn light_is_red(&self, track: &Track, s: f64) -> bool {
        match self.phase {
            Phase::WaitingAtLight { .. } => true,
            Phase::LeavingLight => false,
            _ => track.ahead(s, track.stop_line_s) < 120.0,
        }
    }

    /// The controls for this instant. `t` is sim time in seconds, `s` is the
    /// car's position along the track, and `v` its speed in m/s.
    pub fn input(&mut self, t: f64, s: f64, v: f64, track: &Track) -> DriverInput {
        let mut input = DriverInput {
            headlight_switch: true,
            selector: GearSelector::Drive,
            steering_deg: steering_wheel_deg(track.path_curvature(s)),
            ..DriverInput::default()
        };

        let to_stop = signed_distance_to_stop(track, s);
        self.phase = match self.phase {
            Phase::Starting if t >= 3.0 => Phase::Driving,
            Phase::Driving if to_stop.abs() < 3.0 && v < 0.2 => Phase::WaitingAtLight { since: t },
            Phase::WaitingAtLight { since } if t - since >= RED_LIGHT_SECS => Phase::LeavingLight,
            Phase::LeavingLight if to_stop > 200.0 => Phase::Driving,
            other => other,
        };

        match self.phase {
            Phase::Starting => {
                if t < 2.0 {
                    input.selector = GearSelector::Park;
                } else {
                    input.brake = 0.4;
                }
                return input;
            }
            Phase::WaitingAtLight { .. } => {
                input.brake = 0.4;
            }
            Phase::Driving | Phase::LeavingLight => {
                let stop_for_light = self.phase == Phase::Driving && to_stop < LOOKAHEAD_M;
                let plan = plan_speed(track, s, v, stop_for_light.then_some(to_stop));
                let (throttle, brake) = speed_control(v, plan);
                input.throttle = throttle;
                input.brake = brake;
            }
        }

        input.turn_stalk = indicator(track, s, v);
        input
    }
}

fn steering_wheel_deg(path_curvature: f64) -> f64 {
    (WHEELBASE_M * path_curvature).atan().to_degrees() * STEERING_RATIO
}

/// Distance to the stop line, negative once slightly past it (so a small
/// overshoot still counts as "at the line" instead of "a lap away").
fn signed_distance_to_stop(track: &Track, s: f64) -> f64 {
    let d = track.ahead(s, track.stop_line_s);
    if d > track.length() - 10.0 { d - track.length() } else { d }
}

/// Fastest speed (m/s) from which we can still slow to `v_end` within `d` metres.
fn allowable(v_end: f64, d: f64) -> f64 {
    (v_end * v_end + 2.0 * PLAN_DECEL * d.max(0.0)).sqrt()
}

/// What the speed planner wants right now.
#[derive(Clone, Copy, Debug, PartialEq)]
struct SpeedPlan {
    /// Speed to aim for (m/s).
    target: f64,
    /// Deceleration (m/s²) needed to meet the tightest upcoming constraint.
    /// Used as feedforward so braking follows the plan instead of lagging it.
    needed_decel: f64,
}

/// Plans for the current limit, upcoming slower segments, and an optional
/// stop `stop_in` metres ahead.
fn plan_speed(track: &Track, s: f64, v: f64, stop_in: Option<f64>) -> SpeedPlan {
    let mut plan = SpeedPlan { target: track.speed_limit_kph(s) / 3.6, needed_decel: 0.0 };
    let mut constrain = |v_end: f64, d: f64| {
        plan.target = plan.target.min(allowable(v_end, d));
        if v > v_end {
            plan.needed_decel = plan.needed_decel.max((v * v - v_end * v_end) / (2.0 * d.max(0.1)));
        }
    };
    let n = track.segments().len();
    let here = track.segment_index(s);
    for k in 1..n {
        let seg = &track.segments()[(here + k) % n];
        let d = track.ahead(s, seg.start_s);
        if d > LOOKAHEAD_M {
            break;
        }
        constrain(seg.speed_limit_kph / 3.6, d);
    }
    if let Some(d) = stop_in {
        constrain(0.0, d - 1.5); // stop 1.5 m before the line
    }
    plan
}

/// Full brake pedal decelerates the car at about this rate (m/s²).
const FULL_BRAKE_DECEL: f64 = 8.1;

/// Acceleration-based speed controller: (throttle, brake).
fn speed_control(v: f64, plan: SpeedPlan) -> (f64, f64) {
    if plan.target < 0.3 && v < 0.5 {
        return (0.0, 0.4); // hold the car still
    }
    let mut accel = 2.0 * (plan.target - v);
    if plan.needed_decel > 0.8 * PLAN_DECEL {
        accel = accel.min(-plan.needed_decel);
    }
    if accel >= 0.0 {
        ((0.05 + 0.004 * v + 0.25 * accel).clamp(0.0, 0.8), 0.0)
    } else if accel < -0.15 {
        (0.0, (-accel / FULL_BRAKE_DECEL * 1.1).clamp(0.0, 1.0))
    } else {
        (0.0, 0.0) // coast
    }
}

/// Which way to indicate: before and during corners, and around lane changes.
fn indicator(track: &Track, s: f64, v: f64) -> TurnStalk {
    let lead = (v * SIGNAL_LEAD_SECS).max(30.0);
    let dir = |angle: f64| if angle > 0.0 { TurnStalk::Left } else { TurnStalk::Right };

    // In a corner: keep indicating until halfway round, when the stalk would self-cancel.
    let seg = track.segment_at(s);
    if let super::track::Shape::Arc { angle, .. } = seg.shape {
        let progress = (track.wrap(s) - seg.start_s) / seg.length;
        return if progress < 0.5 { dir(angle) } else { TurnStalk::Off };
    }
    if let Some((d, angle)) = track.next_arc(s)
        && d < lead
    {
        return dir(angle);
    }
    for lc in &track.lane_changes {
        let d = track.ahead(s, lc.start_s);
        let during = track.ahead(lc.start_s, s) < lc.length * 0.6;
        if d < v * SIGNAL_LEAD_SECS || during {
            return dir(lc.to - lc.from);
        }
    }
    TurnStalk::Off
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_for_corners() {
        let t = Track::demo_loop();
        // Far from the corner: expressway limit.
        assert!((plan_speed(&t, 50.0, 25.0, None).target - 25.0).abs() < 0.01);
        // Just before the corner: already slow, and braking is needed if still fast.
        let plan = plan_speed(&t, 398.0, 20.0, None);
        assert!(plan.target < 12.0);
        assert!(plan.needed_decel > PLAN_DECEL);
    }

    #[test]
    fn stops_for_the_light() {
        let t = Track::demo_loop();
        let near = t.stop_line_s - 1.0;
        assert_eq!(plan_speed(&t, near, 0.0, Some(1.0)).target, 0.0);
        // Half a metre past the line still counts as at the line.
        assert!((signed_distance_to_stop(&t, t.stop_line_s + 0.5) + 0.5).abs() < 1e-9);
        assert!(signed_distance_to_stop(&t, t.stop_line_s + 50.0) > 1000.0);
    }

    #[test]
    fn indicates() {
        let t = Track::demo_loop();
        assert_eq!(indicator(&t, 390.0, 10.0), TurnStalk::Left, "before the corner");
        assert_eq!(indicator(&t, 50.0, 20.0), TurnStalk::Off);
        // Back into the right lane at 270 m: indicate right just before.
        assert_eq!(indicator(&t, 260.0, 20.0), TurnStalk::Right);
        assert_eq!(indicator(&t, 120.0, 20.0), TurnStalk::Left, "pulling out to overtake");
    }

    #[test]
    fn steering_follows_curvature() {
        let t = Track::demo_loop();
        let corner = steering_wheel_deg(t.path_curvature(t.segments()[1].start_s + 5.0));
        assert!((50.0..80.0).contains(&corner), "{corner}");
        assert_eq!(steering_wheel_deg(t.path_curvature(50.0)), 0.0);
    }
}
