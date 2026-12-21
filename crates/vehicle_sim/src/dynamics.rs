//! A simple, deterministic longitudinal driving model.
//!
//! Not a physics engine. The goal is plausible numbers on the bus: speed
//! rises with throttle and falls with brake and drag, the automatic gearbox
//! shifts, RPM follows the gear, the engine warms up, and the odometer counts.
//! Steering is passed through. Lateral motion belongs to the game world.
//!
//! The brakes can ask for more than the tyres can give. Then the wheels lock and the
//! car slides, which stops it more slowly than braking just short of that, unless
//! the car has ABS: that lets the brakes off whenever the wheels begin to stop.

use crate::state::{DriverInput, Gear, GearSelector, VehicleState};

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleParams {
    pub mass_kg: f64,
    /// Largest tractive force, the limit at low speed.
    pub max_drive_force_n: f64,
    /// Engine power, the limit at high speed.
    pub max_power_w: f64,
    /// What the brakes ask of the tyres with the pedal down.
    pub max_brake_force_n: f64,
    /// Tyre grip as a share of the car's weight: the most before the wheels lock...
    pub peak_grip: f64,
    /// ...and what's left while they slide.
    pub sliding_grip: f64,
    /// The brakes have ABS. The make decides: see `VehicleLayout::abs`.
    pub abs: bool,
    /// Aerodynamic drag force = drag_coeff * v².
    pub drag_coeff: f64,
    pub rolling_resistance_n: f64,
    /// What the car stands on.
    pub ground: Ground,
    pub wheel_radius_m: f64,
    pub final_drive: f64,
    pub gear_ratios: [f64; 5],
    pub reverse_ratio: f64,
    pub idle_rpm: f64,
    pub redline_rpm: f64,
    /// Most steering-wheel travel either way, in degrees.
    pub max_steering_deg: f64,
    /// Steering-wheel turns per road-wheel turn.
    pub steering_ratio: f64,
    pub wheelbase_m: f64,
}

/// What the wheels roll on. Off the road they sink in, so the car bogs down, and the tyres
/// have less to hold on to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ground {
    #[default]
    Road,
    Grass,
    /// Ploughed earth, or crops.
    Field,
}

impl Ground {
    /// What holds the car back (N), at `v` m/s. Not so much at walking pace, or it could hardly
    /// back away from a wall.
    pub fn drag(self, v: f64) -> f64 {
        match self {
            Self::Road => 0.0,
            Self::Grass => 700.0 + 330.0 * v.abs(),
            Self::Field => 1_000.0 + 480.0 * v.abs(),
        }
    }

    /// How much grip there is, as a share of that on a road.
    pub fn grip(self) -> f64 {
        match self {
            Self::Road => 1.0,
            Self::Grass => 0.65,
            Self::Field => 0.6,
        }
    }
}

impl Default for VehicleParams {
    /// A small petrol hatchback.
    fn default() -> Self {
        Self {
            mass_kg: 1350.0,
            max_drive_force_n: 5200.0,
            max_power_w: 90_000.0,
            max_brake_force_n: 16_000.0,
            peak_grip: 1.1,
            sliding_grip: 0.92,
            abs: false,
            drag_coeff: 0.42,
            rolling_resistance_n: 180.0,
            ground: Ground::Road,
            wheel_radius_m: 0.31,
            final_drive: 3.9,
            gear_ratios: [3.6, 2.1, 1.4, 1.0, 0.78],
            reverse_ratio: 3.3,
            idle_rpm: 750.0,
            redline_rpm: 6500.0,
            max_steering_deg: 540.0,
            steering_ratio: 15.0,
            wheelbase_m: 2.6,
        }
    }
}

impl VehicleParams {
    /// The firmest the brake pedal can be pressed (0 to 1) without locking the wheels on the
    /// ground the car is on, with a little to spare. This is what a driver does who brakes as
    /// hard as they can without skidding.
    pub fn firmest_brake(&self) -> f64 {
        let grip = self.peak_grip * self.mass_kg * G * self.ground.grip();
        (FIRM_SHARE * grip / self.max_brake_force_n).min(1.0)
    }

    /// Engine RPM when the wheels turn at `speed_mps` through `ratio`.
    pub fn engine_rpm_at(&self, speed_mps: f64, ratio: f64) -> f64 {
        let wheel_rpm = speed_mps.abs() / (2.0 * std::f64::consts::PI * self.wheel_radius_m) * 60.0;
        wheel_rpm * ratio * self.final_drive
    }
}

const G: f64 = 9.81;
/// What holds a car in Park.
const PARK_HOLD_N: f64 = 11_000.0;
/// How close to locking the wheels [`VehicleParams::firmest_brake`] goes.
const FIRM_SHARE: f64 = 0.95;
/// Below this speed (m/s) wheels don't lock: the car stops.
const ROLLING_MPS: f64 = 0.3;
/// How often the ABS lets the brakes off and on again.
const ABS_HZ: f64 = 12.0;
/// How far the wheels fall behind the car before the ABS lets go, as a share of its speed.
const ABS_MOST_SLIP: f64 = 0.25;
/// How long the accelerometer takes to follow (s). A knock that changes the speed by Δv
/// then reads as a pulse of about Δv / ACCEL_SECS.
const ACCEL_SECS: f64 = 0.05;

/// The force (N) the brakes slow the car with, and how much its wheels slip: the share
/// of its speed they fall behind by, 1 when they are locked. Updates the lock and the ABS.
fn brakes(state: &mut VehicleState, params: &VehicleParams, dt: f64) -> (f64, f64) {
    let v = state.speed_mps;
    let demand = state.brake * params.max_brake_force_n;
    // As much as the ground lets them have.
    let weight = params.mass_kg * G * params.ground.grip();
    let (peak, sliding) = (params.peak_grip * weight, params.sliding_grip * weight);
    if v.abs() < ROLLING_MPS {
        (state.wheels_locked, state.abs_active) = (false, false);
        return (demand, 0.0);
    }
    if params.abs && demand > peak {
        // Pressure builds until the wheels begin to slip, then it's let off and they catch up.
        state.wheels_locked = false;
        if !state.abs_active {
            (state.abs_active, state.abs_phase) = (true, 0.0);
        }
        state.abs_phase = (state.abs_phase + dt * ABS_HZ).fract();
        let force = peak * (0.8 + 0.2 * state.abs_phase);
        return (force, ABS_MOST_SLIP * state.abs_phase);
    }
    state.abs_active = false;
    // Once locked, a wheel only turns again when the brake lets it: when it holds
    // less than the road pulls the wheel round with.
    if demand > peak {
        state.wheels_locked = true;
    } else if demand < sliding {
        state.wheels_locked = false;
    }
    if state.wheels_locked { (sliding, 1.0) } else { (demand, 0.0) }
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
        if state.engine_on { dir * state.throttle * limit } else { 0.0 }
    };
    let drive_force = match state.gear {
        Gear::Drive(_) => traction(1.0, 1.0),
        Gear::Reverse => traction(-1.0, 0.5),
        Gear::Park | Gear::Neutral => 0.0,
    };
    let park_lock = if state.gear == Gear::Park { PARK_HOLD_N } else { 0.0 };
    let (braking, slip) = brakes(state, params, dt);
    let opposing = braking
        + park_lock
        + params.drag_coeff * v * v
        + if v.abs() > 1e-3 { params.rolling_resistance_n + params.ground.drag(v) } else { 0.0 };

    // Drive force first. Then the opposing forces pull toward zero but never
    // past it, since brakes and drag can't reverse the car.
    let mut new_v = v + drive_force / params.mass_kg * dt;
    let slow = opposing / params.mass_kg * dt;
    new_v = if new_v > 0.0 { (new_v - slow).max(0.0) } else { (new_v + slow).min(0.0) };
    state.speed_mps = new_v;
    state.wheel_mps = new_v * (1.0 - slip);

    // What the accelerometer feels: the change of speed, and turning, as the steering
    // and the tyres allow. Locked wheels don't steer.
    let road_wheel = (state.steering_deg / params.steering_ratio).to_radians();
    let most = params.peak_grip * G * params.ground.grip();
    let turning =
        if state.wheels_locked { 0.0 } else { (v * v * road_wheel.tan() / params.wheelbase_m).clamp(-most, most) };
    let felt = [(new_v - v + state.jolt[0]) / dt, turning + state.jolt[1] / dt];
    state.jolt = [0.0; 2];
    for (sensed, felt) in state.accel.iter_mut().zip(felt) {
        *sensed += (felt - *sensed) * (dt / ACCEL_SECS).min(1.0);
    }
    state.odometer_km += new_v.abs() * dt / 1000.0;

    // Automatic gearbox. It turns with the wheels: while they are locked, the engine idles.
    if let Gear::Drive(n) = state.gear {
        let rpm = params.engine_rpm_at(state.wheel_mps, params.gear_ratios[n as usize - 1]);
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
            .engine_rpm_at(state.wheel_mps, params.gear_ratios[n as usize - 1])
            .max(throttle_rev) // torque converter slip at low speed
            .max(params.idle_rpm),
        Gear::Reverse => params.engine_rpm_at(state.wheel_mps, params.reverse_ratio).max(throttle_rev),
        Gear::Park | Gear::Neutral => params.idle_rpm + state.throttle * (params.redline_rpm - params.idle_rpm) * 0.9,
    }
    .min(params.redline_rpm);
    // Without the engine, nothing turns: the converter lets the wheels roll on without it.
    let target_rpm = if state.engine_on { target_rpm } else { 0.0 };
    state.engine_rpm += (target_rpm - state.engine_rpm) * (dt * 8.0).min(1.0);

    let rpm_frac = state.engine_rpm / params.redline_rpm;
    state.engine_load_pct = (12.0 + state.throttle * 75.0 + rpm_frac * 13.0).min(100.0);
    if !state.engine_on {
        state.engine_load_pct = 0.0;
        return;
    }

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

    /// Brakes from 100 km/h with the pedal at `pedal`: how far the car goes before it stops,
    /// and whether its wheels locked or its ABS worked on the way.
    fn stop_from_100(pedal: f64, abs: bool) -> (f64, bool, bool) {
        let p = VehicleParams { abs, ..VehicleParams::default() };
        let mut s = VehicleState::parked(0.0);
        s.gear = Gear::Drive(4);
        s.speed_mps = 100.0 / 3.6;
        let input = DriverInput { selector: GearSelector::Drive, brake: pedal, ..Default::default() };
        let (mut metres, mut locked, mut abs_worked) = (0.0, false, false);
        for _ in 0..20_000 {
            step(&mut s, &input, &p, 0.001);
            metres += s.speed_mps * 0.001;
            locked |= s.wheels_locked;
            abs_worked |= s.abs_active;
        }
        assert_eq!(s.speed_mps, 0.0);
        (metres, locked, abs_worked)
    }

    #[test]
    fn the_hardest_stop_is_just_short_of_locking() {
        let (firm, locked, _) = stop_from_100(0.9, false);
        assert!(!locked);
        // Almost 1.1 g: 36 m.
        assert!((34.0..38.0).contains(&firm), "{firm}");
        let (skid, locked, abs_worked) = stop_from_100(1.0, false);
        assert!(locked && !abs_worked);
        // About 0.92 g: 42 m.
        assert!((39.0..43.0).contains(&skid), "{skid}");
        let (abs, locked, abs_worked) = stop_from_100(1.0, true);
        assert!(!locked && abs_worked);
        assert!(firm < abs && abs < skid, "{firm} {abs} {skid}");
        // A gentle stop is what it was.
        let (gentle, locked, abs_worked) = stop_from_100(0.3, true);
        assert!(!locked && !abs_worked && gentle > 80.0, "{gentle}");
    }

    #[test]
    fn the_firmest_brake_never_locks_and_stops_almost_as_soon_as_can_be() {
        for ground in [Ground::Road, Ground::Grass, Ground::Field] {
            let params = VehicleParams { ground, ..VehicleParams::default() };
            let firm = params.firmest_brake();
            assert!(firm > 0.5 && firm < 1.0, "{ground:?}: {firm}");
            let mut s =
                VehicleState { speed_mps: 20.0, wheel_mps: 20.0, gear: Gear::Drive(3), ..VehicleState::parked(0.0) };
            let input = DriverInput { brake: firm, selector: GearSelector::Drive, ..Default::default() };
            let (mut metres, mut t) = (0.0, 0.0);
            while s.speed_mps > 0.0 && t < 30.0 {
                metres += s.speed_mps * 0.001;
                step(&mut s, &input, &params, 0.001);
                assert!(!s.wheels_locked, "{ground:?} locks");
                t += 0.001;
            }
            // Within a tenth of the shortest stop the tyres allow: v² / 2a.
            let shortest = 20.0 * 20.0 / (2.0 * params.peak_grip * G * ground.grip());
            assert!(metres < shortest * 1.1, "{ground:?}: {metres:.1} m, at best {shortest:.1}");
        }
    }

    #[test]
    fn locked_wheels_stand_still_until_the_pedal_eases() {
        let p = VehicleParams::default();
        let mut s = VehicleState::parked(0.0);
        s.gear = Gear::Drive(4);
        s.speed_mps = 25.0;
        let mut input = DriverInput { selector: GearSelector::Drive, brake: 1.0, ..Default::default() };
        for _ in 0..500 {
            step(&mut s, &input, &p, 0.001);
        }
        assert!(s.wheels_locked && s.speed_mps > 15.0 && s.wheel_mps == 0.0);
        assert!(s.engine_rpm < p.idle_rpm + 100.0, "the engine idles: {}", s.engine_rpm);
        // Less, but still more than the sliding tyres can take: it stays locked.
        input.brake = 0.85;
        step(&mut s, &input, &p, 0.001);
        assert!(s.wheels_locked);
        input.brake = 0.6;
        step(&mut s, &input, &p, 0.001);
        assert!(!s.wheels_locked && s.wheel_mps == s.speed_mps);
    }

    #[test]
    fn abs_wheels_keep_turning_but_slip() {
        let p = VehicleParams { abs: true, ..VehicleParams::default() };
        let mut s = VehicleState::parked(0.0);
        s.gear = Gear::Drive(4);
        s.speed_mps = 25.0;
        let input = DriverInput { selector: GearSelector::Drive, brake: 1.0, ..Default::default() };
        let mut slips = Vec::new();
        for _ in 0..1000 {
            step(&mut s, &input, &p, 0.001);
            slips.push(1.0 - s.wheel_mps / s.speed_mps);
        }
        assert!(s.abs_active && !s.wheels_locked);
        assert!(slips.iter().all(|&x| (0.0..=ABS_MOST_SLIP).contains(&x)));
        // It lets go about 12 times a second.
        let releases = slips.windows(2).filter(|w| w[1] < w[0] - 0.1).count();
        assert!((10..=13).contains(&releases), "{releases}");
    }

    #[test]
    fn without_its_engine_a_car_only_rolls() {
        let mut s = VehicleState { engine_on: false, ..VehicleState::parked(0.0) };
        let input = DriverInput { selector: GearSelector::Drive, throttle: 1.0, ..Default::default() };
        run(&mut s, &input, 2.0);
        assert!(s.speed_mps == 0.0 && s.engine_rpm < 1.0 && s.fuel_pct == 72.5, "{s:?}");
        (s.speed_mps, s.wheel_mps) = (20.0, 20.0);
        run(&mut s, &input, 2.0);
        assert!(s.speed_mps > 15.0 && s.speed_mps < 20.0 && s.engine_rpm < 1.0, "{s:?}");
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
