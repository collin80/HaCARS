//! A simple, deterministic longitudinal driving model.
//!
//! Not a physics engine. The goal is plausible numbers on the bus: speed
//! rises with throttle and falls with brake and drag, the automatic gearbox
//! shifts, RPM follows the gear, the engine warms up, and the odometer counts.
//! Steering is passed through. Lateral motion belongs to the game world.

use crate::state::{DriverInput, Gear, GearSelector, VehicleState};

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleParams {
    pub mass_kg: f64,
    /// Largest tractive force, the limit at low speed.
    pub max_drive_force_n: f64,
    /// Engine power, the limit at high speed.
    pub max_power_w: f64,
    pub max_brake_force_n: f64,
    /// Aerodynamic drag force = drag_coeff * v².
    pub drag_coeff: f64,
    pub rolling_resistance_n: f64,
    pub wheel_radius_m: f64,
    pub final_drive: f64,
    pub gear_ratios: [f64; 5],
    pub reverse_ratio: f64,
    pub idle_rpm: f64,
    pub redline_rpm: f64,
    /// Most steering-wheel travel either way, in degrees.
    pub max_steering_deg: f64,
}

impl Default for VehicleParams {
    /// A small petrol hatchback.
    fn default() -> Self {
        Self {
            mass_kg: 1350.0,
            max_drive_force_n: 5200.0,
            max_power_w: 90_000.0,
            max_brake_force_n: 11_000.0,
            drag_coeff: 0.42,
            rolling_resistance_n: 180.0,
            wheel_radius_m: 0.31,
            final_drive: 3.9,
            gear_ratios: [3.6, 2.1, 1.4, 1.0, 0.78],
            reverse_ratio: 3.3,
            idle_rpm: 750.0,
            redline_rpm: 6500.0,
            max_steering_deg: 540.0,
        }
    }
}

impl VehicleParams {
    /// Engine RPM when the wheels turn at `speed_mps` through `ratio`.
    pub fn engine_rpm_at(&self, speed_mps: f64, ratio: f64) -> f64 {
        let wheel_rpm = speed_mps.abs() / (2.0 * std::f64::consts::PI * self.wheel_radius_m) * 60.0;
        wheel_rpm * ratio * self.final_drive
    }
}

/// Advances the state by `dt` seconds.
pub fn step(state: &mut VehicleState, input: &DriverInput, params: &VehicleParams, dt: f64) {
    state.throttle = input.throttle.clamp(0.0, 1.0);
    state.brake = input.brake.clamp(0.0, 1.0);
    state.steering_deg = input.steering_deg.clamp(-params.max_steering_deg, params.max_steering_deg);
    state.turn_stalk = input.turn_stalk;
    state.hazard_switch = input.hazard_switch;
    state.headlight_switch = input.headlight_switch;
    state.horn_switch = input.horn;
    state.doors_open = input.doors_open;

    state.gear = match input.selector {
        GearSelector::Park => Gear::Park,
        GearSelector::Reverse => Gear::Reverse,
        GearSelector::Neutral => Gear::Neutral,
        GearSelector::Drive => match state.gear {
            Gear::Drive(n) => Gear::Drive(n),
            _ => Gear::Drive(1),
        },
    };

    // Longitudinal forces.
    let v = state.speed_mps;
    let traction = |dir: f64, ratio_scale: f64| {
        let limit = (params.max_power_w / v.abs().max(1.0)).min(params.max_drive_force_n * ratio_scale);
        dir * state.throttle * limit
    };
    let drive_force = match state.gear {
        Gear::Drive(_) => traction(1.0, 1.0),
        Gear::Reverse => traction(-1.0, 0.5),
        Gear::Park | Gear::Neutral => 0.0,
    };
    let park_lock = if state.gear == Gear::Park { params.max_brake_force_n } else { 0.0 };
    let opposing = state.brake * params.max_brake_force_n
        + park_lock
        + params.drag_coeff * v * v
        + if v.abs() > 1e-3 { params.rolling_resistance_n } else { 0.0 };

    // Drive force first. Then the opposing forces pull toward zero but never
    // past it, since brakes and drag can't reverse the car.
    let mut new_v = v + drive_force / params.mass_kg * dt;
    let slow = opposing / params.mass_kg * dt;
    new_v = if new_v > 0.0 { (new_v - slow).max(0.0) } else { (new_v + slow).min(0.0) };
    state.speed_mps = new_v;
    state.odometer_km += new_v.abs() * dt / 1000.0;

    // Automatic gearbox.
    if let Gear::Drive(n) = state.gear {
        let rpm = params.engine_rpm_at(new_v, params.gear_ratios[n as usize - 1]);
        let upshift_at = 2200.0 + state.throttle * 3500.0;
        state.gear = if rpm > upshift_at && n < 5 {
            Gear::Drive(n + 1)
        } else if rpm < 1300.0 && n > 1 {
            Gear::Drive(n - 1)
        } else {
            Gear::Drive(n)
        };
    }

    // Engine speed follows the gearbox, smoothed.
    let throttle_rev = params.idle_rpm + state.throttle * 1500.0;
    let target_rpm = match state.gear {
        Gear::Drive(n) => params
            .engine_rpm_at(new_v, params.gear_ratios[n as usize - 1])
            .max(throttle_rev) // torque converter slip at low speed
            .max(params.idle_rpm),
        Gear::Reverse => params.engine_rpm_at(new_v, params.reverse_ratio).max(throttle_rev),
        Gear::Park | Gear::Neutral => params.idle_rpm + state.throttle * (params.redline_rpm - params.idle_rpm) * 0.9,
    }
    .min(params.redline_rpm);
    state.engine_rpm += (target_rpm - state.engine_rpm) * (dt * 8.0).min(1.0);

    let rpm_frac = state.engine_rpm / params.redline_rpm;
    state.engine_load_pct = (12.0 + state.throttle * 75.0 + rpm_frac * 13.0).min(100.0);

    // Slow thermal and fuel behaviour.
    let warm_rate = 0.012 * (1.0 + state.engine_load_pct / 50.0);
    state.coolant_c += (90.0 - state.coolant_c) * (warm_rate * dt).min(1.0);
    state.fuel_pct = (state.fuel_pct - (0.0004 + state.throttle * 0.004) * dt).max(0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(state: &mut VehicleState, input: &DriverInput, secs: f64) {
        let p = VehicleParams::default();
        for _ in 0..(secs * 1000.0) as usize {
            step(state, input, &p, 0.001);
        }
    }

    #[test]
    fn accelerates_shifts_and_brakes() {
        let mut s = VehicleState::parked(1000.0);
        let mut input = DriverInput { selector: GearSelector::Drive, throttle: 0.6, ..Default::default() };
        run(&mut s, &input, 12.0);
        assert!(s.speed_kph() > 60.0, "speed {}", s.speed_kph());
        assert!(matches!(s.gear, Gear::Drive(n) if n >= 3), "{:?}", s.gear);
        assert!(s.engine_rpm > 1300.0 && s.engine_rpm < 6500.0);
        assert!(s.odometer_km > 1000.1);

        input.throttle = 0.0;
        input.brake = 1.0;
        run(&mut s, &input, 5.0);
        assert_eq!(s.speed_mps, 0.0);
        assert_eq!(s.gear, Gear::Drive(1));
    }

    #[test]
    fn park_holds_and_revs() {
        let mut s = VehicleState::parked(0.0);
        let input = DriverInput { throttle: 1.0, ..Default::default() };
        run(&mut s, &input, 2.0);
        assert_eq!(s.speed_mps, 0.0);
        assert!(s.engine_rpm > 5000.0);
    }

    #[test]
    fn reverse_goes_backwards() {
        let mut s = VehicleState::parked(0.0);
        let input = DriverInput { selector: GearSelector::Reverse, throttle: 0.3, ..Default::default() };
        run(&mut s, &input, 3.0);
        assert!(s.speed_mps < -1.0);
        assert!(s.odometer_km > 0.0);
    }

    #[test]
    fn top_speed_is_plausible() {
        let mut s = VehicleState::parked(0.0);
        let input = DriverInput { selector: GearSelector::Drive, throttle: 1.0, ..Default::default() };
        run(&mut s, &input, 120.0);
        assert!((170.0..240.0).contains(&s.speed_kph()), "{}", s.speed_kph());
    }
}
