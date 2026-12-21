//! Electronic control units.
//!
//! Each ECU has three jobs:
//! 1. **Report** values for the signals it transmits (`signal_value`). The
//!    vehicle handles framing, timing, counters and checksums.
//! 2. **React** to frames it receives from the bus (`on_message`).
//! 3. **Update** its internal state over time (`update`), such as blink timers
//!    and the odometer.
//!
//! Receivers act on the latest *valid* frame they've seen, so spoofed frames
//! have real, visible effects.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use can_core::{CanFrame, SimTime};

use crate::diag::Setting;
use crate::layout::{EcuKind, MessageSpec, Semantic};
use crate::state::{Gear, TurnStalk, VehicleState};

/// Everything visible from outside: what the game world renders and what
/// mission objectives check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VehicleOutputs {
    /// The left indicator lamp as it is right now (blinks on and off).
    pub left_indicator: bool,
    pub right_indicator: bool,
    /// Whether the left indicator is *commanded* to blink, regardless of which
    /// half of the blink cycle it is in. Goals check this, so a steady request
    /// counts even while the lamp is briefly dark.
    pub left_blinking: bool,
    pub right_blinking: bool,
    pub headlights: bool,
    /// The horn is sounding.
    pub horn: bool,
    /// How often it has begun to. A short honk can come and go unseen between two looks.
    pub honks: u32,
    pub doors_locked: bool,
    /// The speed above which the body module locks the doors.
    pub auto_lock_kph: u8,
    /// The body module heard a crash: the doors stay unlocked and the hazards on until the
    /// car is in Park.
    pub crashed: bool,
    /// What the instrument cluster displays. These can differ from reality.
    pub cluster_speed_kph: f64,
    pub cluster_rpm: f64,
    pub cluster_gear: Option<Gear>,
    pub cluster_odometer_km: f64,
    pub engine_running: bool,
}

pub trait Ecu: Send {
    fn kind(&self) -> EcuKind;

    /// The value to transmit for `semantic`.
    fn signal_value(&self, semantic: Semantic, state: &VehicleState) -> f64 {
        semantic.sensor_value(state)
    }

    /// A valid frame of a known message arrived (never one of this ECU's own).
    fn on_message(&mut self, _now: SimTime, _spec: &MessageSpec, _frame: &CanFrame) {}

    /// Called once per simulation substep.
    fn update(&mut self, _now: SimTime, _dt: Duration, _state: &VehicleState) {}

    /// The value of a setting, if this ECU has it.
    fn setting(&self, _setting: Setting) -> Option<u8> {
        None
    }

    /// Changes a setting (diagnostics has already checked the value).
    fn set_setting(&mut self, _setting: Setting, _value: u8) {}

    /// Writes this ECU's contribution to the visible outputs.
    fn report(&self, _out: &mut VehicleOutputs) {}
}

/// An ECU that only reports sensor readings (engine, ABS, steering column,
/// infotainment).
#[derive(Clone, Debug)]
pub struct SensorEcu {
    kind: EcuKind,
}

impl SensorEcu {
    pub fn new(kind: EcuKind) -> Self {
        Self { kind }
    }
}

impl Ecu for SensorEcu {
    fn kind(&self) -> EcuKind {
        self.kind
    }
}

/// How long receivers trust their last message before falling back to a safe default.
pub const RX_TIMEOUT: Duration = Duration::from_millis(500);
/// Indicator on (and off) time, about 1.5 Hz.
pub const BLINK_HALF_PERIOD: Duration = Duration::from_millis(333);
/// How long the turn, hazard and horn requests must stay off before the body module
/// cancels the indicators or the horn. Shorter than the column module's 20 ms period, so a
/// lone "off" between two "on" frames doesn't cut the lamps for an instant
/// (which made the lamp status in 3D1 contradict the lamps), while an injector
/// slower than the real module still loses.
pub const BLINK_CANCEL_DELAY: Duration = Duration::from_millis(15);
/// The body controller locks the doors above this speed, unless reconfigured.
pub const AUTO_LOCK_KPH: u8 = 15;
/// An acceleration (m/s²) that only a crash makes: about 5 g. Ordinary driving stays
/// under 1 g, and the tyres can't give more.
pub const CRASH_MPS2: f64 = 49.0;

/// Body control module: lights, indicators and door locks, all driven by
/// what it *receives* on the bus.
#[derive(Clone, Debug)]
pub struct BodyControlModule {
    /// The stalk and hazard switch as last received.
    stalk: TurnStalk,
    hazard: bool,
    /// What the indicators are acting on: follows the received switches at
    /// once when they ask for blinking, and drops to off only after
    /// [`BLINK_CANCEL_DELAY`] of continuous "off".
    held_stalk: TurnStalk,
    held_hazard: bool,
    off_since: Option<SimTime>,
    headlight_switch: bool,
    /// The horn switch as last received, and since when it has been off.
    horn_switch: bool,
    horn_off_since: Option<SimTime>,
    /// The horn itself. It holds on like the indicators.
    horn: bool,
    honks: u32,
    last_switches: Option<SimTime>,
    /// True while a blink cycle is running.
    blink_active: bool,
    blink_on: bool,
    blink_timer: Duration,
    doors_locked: bool,
    auto_lock_kph: u8,
    /// It heard a crash, and hasn't been parked since.
    crashed: bool,
}

impl Default for BodyControlModule {
    fn default() -> Self {
        Self::new()
    }
}

impl BodyControlModule {
    pub fn new() -> Self {
        Self {
            stalk: TurnStalk::Off,
            hazard: false,
            held_stalk: TurnStalk::Off,
            held_hazard: false,
            off_since: None,
            headlight_switch: false,
            horn_switch: false,
            horn_off_since: None,
            horn: false,
            honks: 0,
            last_switches: None,
            blink_active: false,
            blink_on: false,
            blink_timer: Duration::ZERO,
            doors_locked: false,
            auto_lock_kph: AUTO_LOCK_KPH,
            crashed: false,
        }
    }

    /// Hazards from the switch, or because of a crash.
    fn hazards(&self) -> bool {
        self.hazard || self.crashed
    }

    fn blinking(&self) -> bool {
        self.held_hazard || self.held_stalk != TurnStalk::Off
    }

    /// Whether the left indicator is commanded on (ignoring the blink phase).
    pub fn left_requested(&self) -> bool {
        self.held_hazard || self.held_stalk == TurnStalk::Left
    }

    pub fn right_requested(&self) -> bool {
        self.held_hazard || self.held_stalk == TurnStalk::Right
    }

    pub fn left_lamp(&self) -> bool {
        self.blink_on && self.left_requested()
    }

    pub fn right_lamp(&self) -> bool {
        self.blink_on && self.right_requested()
    }
}

impl Ecu for BodyControlModule {
    fn kind(&self) -> EcuKind {
        EcuKind::Body
    }

    fn signal_value(&self, semantic: Semantic, state: &VehicleState) -> f64 {
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        match semantic {
            Semantic::LeftIndicatorLamp => flag(self.left_lamp()),
            Semantic::RightIndicatorLamp => flag(self.right_lamp()),
            Semantic::HeadlightsOn => flag(self.headlight_switch),
            Semantic::DoorsLocked => flag(self.doors_locked),
            other => other.sensor_value(state),
        }
    }

    fn on_message(&mut self, now: SimTime, spec: &MessageSpec, frame: &CanFrame) {
        if let Some(stalk) = spec.read(frame, Semantic::TurnStalk) {
            self.stalk = TurnStalk::from_code(stalk as u8);
            self.last_switches = Some(now);
        }
        if let Some(h) = spec.read(frame, Semantic::HazardSwitch) {
            self.hazard = h != 0.0;
        }
        if let Some(h) = spec.read(frame, Semantic::HeadlightSwitch) {
            self.headlight_switch = h != 0.0;
        }
        if let Some(h) = spec.read(frame, Semantic::HornSwitch) {
            self.horn_switch = h != 0.0;
        }
        // After a crash the doors open, so that help can get in, and stay open.
        for semantic in [Semantic::LongitudinalAccel, Semantic::LateralAccel] {
            if spec.read(frame, semantic).is_some_and(|a| a.abs() >= CRASH_MPS2) {
                self.crashed = true;
                self.doors_locked = false;
            }
        }
        if let Some(speed) = spec.read(frame, Semantic::VehicleSpeed) {
            if speed > f64::from(self.auto_lock_kph) && !self.crashed {
                self.doors_locked = true;
            }
        }
        if let Some(gear) = spec.read(frame, Semantic::GearPosition) {
            if Gear::from_code(gear as u8) == Some(Gear::Park) {
                self.doors_locked = false;
                self.crashed = false;
            }
        }
    }

    fn update(&mut self, now: SimTime, dt: Duration, _state: &VehicleState) {
        let stale = self.last_switches.is_none_or(|t| now - t > RX_TIMEOUT);
        if stale {
            self.stalk = TurnStalk::Off;
            self.hazard = false;
            self.horn_switch = false;
        }
        if self.horn_switch {
            self.honks += u32::from(!self.horn);
            self.horn = true;
            self.horn_off_since = None;
        } else if self.horn && now - *self.horn_off_since.get_or_insert(now) >= BLINK_CANCEL_DELAY {
            self.horn = false;
            self.horn_off_since = None;
        }
        if self.hazards() || self.stalk != TurnStalk::Off {
            self.held_stalk = self.stalk;
            self.held_hazard = self.hazards();
            self.off_since = None;
        } else if self.blinking() {
            let since = *self.off_since.get_or_insert(now);
            if now - since >= BLINK_CANCEL_DELAY {
                self.held_stalk = TurnStalk::Off;
                self.held_hazard = false;
                self.off_since = None;
            }
        }
        if self.blinking() {
            if !self.blink_active {
                // Starting to blink: the lamp lights at once.
                self.blink_active = true;
                self.blink_on = true;
                self.blink_timer = Duration::ZERO;
            }
            self.blink_timer += dt;
            if self.blink_timer >= BLINK_HALF_PERIOD {
                self.blink_timer -= BLINK_HALF_PERIOD;
                self.blink_on = !self.blink_on;
            }
        } else {
            self.blink_active = false;
            self.blink_on = false;
        }
    }

    fn setting(&self, setting: Setting) -> Option<u8> {
        match setting {
            Setting::AutoLockKph => Some(self.auto_lock_kph),
            Setting::KeyReadout => None,
        }
    }

    fn set_setting(&mut self, setting: Setting, value: u8) {
        match setting {
            Setting::AutoLockKph => self.auto_lock_kph = value,
            Setting::KeyReadout => {}
        }
    }

    fn report(&self, out: &mut VehicleOutputs) {
        out.left_indicator = self.left_lamp();
        out.right_indicator = self.right_lamp();
        out.left_blinking = self.left_requested();
        out.right_blinking = self.right_requested();
        out.headlights = self.headlight_switch;
        out.horn = self.horn;
        out.honks = self.honks;
        out.doors_locked = self.doors_locked;
        out.auto_lock_kph = self.auto_lock_kph;
        out.crashed = self.crashed;
    }
}

/// Instrument cluster: shows what it receives, and keeps the odometer by
/// integrating the speed it is told.
#[derive(Clone, Debug)]
pub struct InstrumentCluster {
    speed_kph: f64,
    rpm: f64,
    gear: Option<Gear>,
    last_speed: Option<SimTime>,
    odometer_km: f64,
    /// See [`Setting::KeyReadout`]. Cars leave the factory with it open.
    key_readout: u8,
}

impl InstrumentCluster {
    pub fn new(odometer_km: f64) -> Self {
        Self { speed_kph: 0.0, rpm: 0.0, gear: None, last_speed: None, odometer_km, key_readout: 1 }
    }
}

impl Ecu for InstrumentCluster {
    fn kind(&self) -> EcuKind {
        EcuKind::Cluster
    }

    fn signal_value(&self, semantic: Semantic, state: &VehicleState) -> f64 {
        match semantic {
            Semantic::Odometer => self.odometer_km,
            other => other.sensor_value(state),
        }
    }

    fn on_message(&mut self, now: SimTime, spec: &MessageSpec, frame: &CanFrame) {
        if let Some(speed) = spec.read(frame, Semantic::VehicleSpeed) {
            self.speed_kph = speed;
            self.last_speed = Some(now);
        }
        if let Some(rpm) = spec.read(frame, Semantic::EngineRpm) {
            self.rpm = rpm;
        }
        if let Some(gear) = spec.read(frame, Semantic::GearPosition) {
            self.gear = Gear::from_code(gear as u8);
        }
    }

    fn update(&mut self, now: SimTime, dt: Duration, _state: &VehicleState) {
        if self.last_speed.is_none_or(|t| now - t > RX_TIMEOUT) {
            self.speed_kph = 0.0;
        }
        self.odometer_km += self.speed_kph * dt.as_secs_f64() / 3600.0;
    }

    fn setting(&self, setting: Setting) -> Option<u8> {
        match setting {
            Setting::KeyReadout => Some(self.key_readout),
            Setting::AutoLockKph => None,
        }
    }

    fn set_setting(&mut self, setting: Setting, value: u8) {
        match setting {
            Setting::KeyReadout => self.key_readout = value,
            Setting::AutoLockKph => {}
        }
    }

    fn report(&self, out: &mut VehicleOutputs) {
        out.cluster_speed_kph = self.speed_kph;
        out.cluster_rpm = self.rpm;
        out.cluster_gear = self.gear;
        out.cluster_odometer_km = self.odometer_km;
    }
}

/// The standard ECU for each kind.
pub fn standard_ecu(kind: EcuKind, odometer_km: f64) -> Box<dyn Ecu> {
    match kind {
        EcuKind::Body => Box::new(BodyControlModule::new()),
        EcuKind::Cluster => Box::new(InstrumentCluster::new(odometer_km)),
        other => Box::new(SensorEcu::new(other)),
    }
}
