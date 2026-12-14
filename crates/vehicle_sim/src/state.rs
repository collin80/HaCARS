//! The physical state of a car and the driver's inputs.

use serde::{Deserialize, Serialize};

/// The position of the selector lever.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GearSelector {
    #[default]
    Park,
    Reverse,
    Neutral,
    Drive,
}

/// The gear the transmission is actually in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Gear {
    Park,
    Reverse,
    Neutral,
    /// Forward gear 1..=5.
    Drive(u8),
}

impl Gear {
    /// Code sent on the bus: P=0, R=1, N=2, D1..D5 = 3..7.
    pub fn code(self) -> u8 {
        match self {
            Self::Park => 0,
            Self::Reverse => 1,
            Self::Neutral => 2,
            Self::Drive(n) => 2 + n.clamp(1, 5),
        }
    }

    pub fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Park),
            1 => Some(Self::Reverse),
            2 => Some(Self::Neutral),
            3..=7 => Some(Self::Drive(code - 2)),
            _ => None,
        }
    }
}

/// Turn-signal stalk position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TurnStalk {
    #[default]
    Off,
    Left,
    Right,
}

impl TurnStalk {
    /// Code sent on the bus: off=0, left=1, right=2.
    pub fn code(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Left => 1,
            Self::Right => 2,
        }
    }

    /// Unknown codes read as `Off`, as a cautious receiver would treat them.
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Left,
            2 => Self::Right,
            _ => Self::Off,
        }
    }
}

/// What the driver (AI, script or player) is doing with the controls.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DriverInput {
    /// Accelerator pedal, 0..=1.
    pub throttle: f64,
    /// Brake pedal, 0..=1.
    pub brake: f64,
    /// Steering wheel angle in degrees. Positive is left.
    pub steering_deg: f64,
    /// The driver steers. Otherwise the car keeps to its lane by itself.
    pub steers: bool,
    pub selector: GearSelector,
    pub turn_stalk: TurnStalk,
    pub hazard_switch: bool,
    pub headlight_switch: bool,
    /// Pressed right now.
    pub horn: bool,
    /// Front left, front right, rear left, rear right.
    pub doors_open: [bool; 4],
}

/// The car's true physical state. Sensors read this directly. Everything
/// else learns about it only through the bus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VehicleState {
    /// Signed: negative when reversing.
    pub speed_mps: f64,
    pub engine_rpm: f64,
    /// 0..=1
    pub throttle: f64,
    /// 0..=1
    pub brake: f64,
    pub steering_deg: f64,
    pub gear: Gear,
    pub odometer_km: f64,
    pub fuel_pct: f64,
    pub coolant_c: f64,
    pub intake_air_c: f64,
    pub engine_load_pct: f64,
    pub turn_stalk: TurnStalk,
    pub hazard_switch: bool,
    pub headlight_switch: bool,
    /// Somebody is pressing the horn.
    pub horn_switch: bool,
    pub doors_open: [bool; 4],
}

impl VehicleState {
    /// A cold, parked car.
    pub fn parked(odometer_km: f64) -> Self {
        Self {
            speed_mps: 0.0,
            engine_rpm: 750.0,
            throttle: 0.0,
            brake: 0.0,
            steering_deg: 0.0,
            gear: Gear::Park,
            odometer_km,
            fuel_pct: 72.5,
            coolant_c: 24.0,
            intake_air_c: 22.0,
            engine_load_pct: 15.0,
            turn_stalk: TurnStalk::Off,
            hazard_switch: false,
            headlight_switch: false,
            horn_switch: false,
            doors_open: [false; 4],
        }
    }

    pub fn speed_kph(&self) -> f64 {
        self.speed_mps.abs() * 3.6
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gear_codes_round_trip() {
        for code in 0..=7 {
            assert_eq!(Gear::from_code(code).unwrap().code(), code);
        }
        assert_eq!(Gear::from_code(8), None);
    }

    #[test]
    fn stalk_codes() {
        for s in [TurnStalk::Off, TurnStalk::Left, TurnStalk::Right] {
            assert_eq!(TurnStalk::from_code(s.code()), s);
        }
        assert_eq!(TurnStalk::from_code(3), TurnStalk::Off);
    }
}
