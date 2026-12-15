//! A vehicle make's CAN layout: which buses the car has and which ECUs sit on
//! them, which messages exist, who sends them, how often, and what each signal
//! means.
//!
//! A car with more than one bus has a **gateway** that joins them. It copies a
//! message from one bus to another only if a [`Route`] says so, and routes are
//! one-way: that's what keeps the infotainment system from talking to the engine.
//!
//! This is the **ground truth** the player is trying to reverse engineer.
//! [`VehicleLayout::signal_db`] exports it as a plain [`SignalDb`] (and from
//! there as DBC) for validation and the post-mission debrief.

use std::fmt;
use std::time::Duration;

use can_core::uds::FUNCTIONAL_ID;
use can_core::{
    AuthSpec, BusConfig, BusId, CanFrame, CanId, ChecksumSpec, DbError, MessageDef, NodeId, SignalDb, SignalDef,
};

use crate::diag::DiagSpec;
use crate::ids::IdsSpec;
use crate::state::VehicleState;

/// The gateway, as the origin of the frames it forwards.
pub const GATEWAY_NODE: NodeId = NodeId(0x100);

/// The ECUs a car can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EcuKind {
    Engine,
    Abs,
    SteeringColumn,
    Body,
    Cluster,
    Infotainment,
}

impl EcuKind {
    pub const ALL: [EcuKind; 6] =
        [Self::Engine, Self::Abs, Self::SteeringColumn, Self::Body, Self::Cluster, Self::Infotainment];

    /// Short node name as used in DBC files.
    pub fn code(self) -> &'static str {
        match self {
            Self::Engine => "ENG",
            Self::Abs => "ABS",
            Self::SteeringColumn => "SCM",
            Self::Body => "BCM",
            Self::Cluster => "IC",
            Self::Infotainment => "INF",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.code() == code)
    }

    pub fn node_id(self) -> NodeId {
        NodeId(self as u16)
    }

    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

/// What a signal means, regardless of where a given make puts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Semantic {
    EngineRpm,
    /// %
    ThrottlePosition,
    /// %
    EngineLoad,
    /// °C
    CoolantTemp,
    /// °C
    IntakeAirTemp,
    /// See [`crate::Gear::code`].
    GearPosition,
    /// km/h
    VehicleSpeed,
    /// km/h. Wheel 0..=3: FL, FR, RL, RR. They differ in a bend.
    WheelSpeed(u8),
    /// %
    BrakePedal,
    /// m/s², forwards positive: what an accelerometer in the car feels. A crash is a sharp
    /// pulse of several g.
    LongitudinalAccel,
    /// m/s², to the left positive.
    LateralAccel,
    /// Degrees, positive is left.
    SteeringAngle,
    /// See [`crate::TurnStalk::code`].
    TurnStalk,
    HazardSwitch,
    HeadlightSwitch,
    /// 1 while the horn is pressed.
    HornSwitch,
    LeftIndicatorLamp,
    RightIndicatorLamp,
    HeadlightsOn,
    DoorsLocked,
    /// Door 0..=3: FL, FR, RL, RR.
    DoorOpen(u8),
    /// km
    Odometer,
    /// %
    FuelLevel,
}

impl Semantic {
    /// The value a sensor wired straight to the physical car would read.
    /// ECUs that compute values themselves (lamps, odometer) override this.
    pub fn sensor_value(self, s: &VehicleState) -> f64 {
        let flag = |b: bool| if b { 1.0 } else { 0.0 };
        match self {
            Self::EngineRpm => s.engine_rpm,
            Self::ThrottlePosition => s.throttle * 100.0,
            Self::EngineLoad => s.engine_load_pct,
            Self::CoolantTemp => s.coolant_c,
            Self::IntakeAirTemp => s.intake_air_c,
            Self::GearPosition => f64::from(s.gear.code()),
            // Worked out from the wheels, as real cars do: a locked wheel says the car stands.
            Self::VehicleSpeed => s.wheel_kph(),
            Self::WheelSpeed(i) => {
                // Positive steering is left, where the left wheels are on the inside.
                let outside = if i % 2 == 0 { -1.0 } else { 1.0 };
                s.wheel_kph() * (1.0 + outside * s.steering_deg * 0.0004)
            }
            Self::BrakePedal => s.brake * 100.0,
            Self::LongitudinalAccel => s.accel[0],
            Self::LateralAccel => s.accel[1],
            Self::SteeringAngle => s.steering_deg,
            Self::TurnStalk => f64::from(s.turn_stalk.code()),
            Self::HazardSwitch => flag(s.hazard_switch),
            Self::HeadlightSwitch => flag(s.headlight_switch),
            Self::HornSwitch => flag(s.horn_switch),
            Self::DoorOpen(i) => flag(s.doors_open.get(i as usize).copied().unwrap_or(false)),
            Self::Odometer => s.odometer_km,
            Self::FuelLevel => s.fuel_pct,
            Self::LeftIndicatorLamp | Self::RightIndicatorLamp | Self::HeadlightsOn | Self::DoorsLocked => 0.0,
        }
    }
}

/// How the transmitting ECU fills a signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalRole {
    Value(Semantic),
    /// Rolling counter, incremented each transmission.
    Counter,
    /// Written by the message's [`ChecksumSpec`] after everything else.
    Checksum,
    /// The authentication code, written by the message's [`AuthSpec`] just before the checksum.
    Mac,
    /// Always this raw value. Noise for the player to rule out.
    Constant(u64),
}

/// A message as one make sends it.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageSpec {
    pub def: MessageDef,
    pub sender: EcuKind,
    pub period: Duration,
    /// Each transmission is delayed by a random 0..=jitter.
    pub jitter: Duration,
    /// One role per signal in `def.signals`.
    pub roles: Vec<SignalRole>,
    pub checksum: Option<ChecksumSpec>,
    /// How the message proves who sent it. The counter is then the visible
    /// part of the freshness value.
    pub auth: Option<AuthSpec>,
    /// Whether receivers reject frames with a bad checksum, a stale counter
    /// or the wrong length.
    pub receiver_checks: bool,
    /// Largest counter jump receivers accept as fresh.
    pub max_counter_delta: u64,
}

impl MessageSpec {
    pub fn new(id: CanId, name: &str, len: usize, sender: EcuKind, period: Duration) -> Self {
        Self {
            def: MessageDef::new(id, name, len, sender.code()),
            sender,
            period,
            jitter: Duration::ZERO,
            roles: Vec::new(),
            checksum: None,
            auth: None,
            receiver_checks: false,
            max_counter_delta: 2,
        }
    }

    pub fn signal(mut self, def: SignalDef, role: SignalRole) -> Self {
        self.def.signals.push(def);
        self.roles.push(role);
        self
    }

    pub fn jitter(mut self, jitter: Duration) -> Self {
        self.jitter = jitter;
        self
    }

    pub fn checksum(mut self, spec: ChecksumSpec) -> Self {
        self.checksum = Some(spec);
        self
    }

    pub fn auth(mut self, spec: AuthSpec) -> Self {
        self.auth = Some(spec);
        self
    }

    pub fn receiver_checks(mut self, enabled: bool) -> Self {
        self.receiver_checks = enabled;
        self
    }

    fn signals_with_roles(&self) -> impl Iterator<Item = (&SignalDef, SignalRole)> {
        self.def.signals.iter().zip(self.roles.iter().copied())
    }

    /// The signal carrying `semantic`, if this message has one.
    pub fn find(&self, semantic: Semantic) -> Option<&SignalDef> {
        self.signals_with_roles().find(|(_, r)| *r == SignalRole::Value(semantic)).map(|(s, _)| s)
    }

    pub fn counter_signal(&self) -> Option<&SignalDef> {
        self.signals_with_roles().find(|(_, r)| *r == SignalRole::Counter).map(|(s, _)| s)
    }

    /// Decodes `semantic` from a frame of this message.
    pub fn read(&self, frame: &CanFrame, semantic: Semantic) -> Option<f64> {
        self.find(semantic)?.decode(frame.data())
    }

    pub fn carries(&self, semantic: Semantic) -> bool {
        self.find(semantic).is_some()
    }
}

/// One of a car's buses.
#[derive(Clone, Debug, PartialEq)]
pub struct BusSpec {
    pub name: String,
    pub config: BusConfig,
    /// The ECUs wired to it. (The gateway is on every bus.)
    pub ecus: Vec<EcuKind>,
    /// Whether they understand CAN FD. On a classic bus, one FD frame is an error to all of them.
    pub fd: bool,
}

impl BusSpec {
    pub fn new(name: &str, bitrate: u32, ecus: &[EcuKind]) -> Self {
        Self {
            name: name.into(),
            config: BusConfig { nominal_bitrate: bitrate, ..Default::default() },
            ecus: ecus.to_vec(),
            fd: false,
        }
    }

    /// A CAN FD bus, with data at 2 Mbit/s.
    pub fn fd(mut self) -> Self {
        self.fd = true;
        self
    }
}

/// A gateway rule: copy `id` from one bus to another. One-way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Route {
    pub id: CanId,
    pub from: BusId,
    pub to: BusId,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutError {
    Db(DbError),
    /// An ECU that sends messages isn't wired to any bus, or an ECU is wired to several.
    BadWiring {
        ecu: EcuKind,
    },
    /// A route names a bus the car doesn't have, goes nowhere, or is listed twice.
    BadRoute(Route),
    /// A CAN FD message is sent on, or forwarded to, a classic bus.
    FdOnClassicBus {
        message: String,
    },
    /// A diagnostic ECU isn't wired up, or its IDs are already taken.
    BadDiag {
        ecu: EcuKind,
    },
    RoleCountMismatch {
        message: String,
    },
    /// The checksum signal has to be exactly the bytes the spec writes.
    ChecksumMismatch {
        message: String,
    },
    /// The MAC signal has to be exactly the bytes the spec writes, after the
    /// checksum, in a message with a counter.
    AuthMismatch {
        message: String,
    },
    BadCounter {
        message: String,
    },
    ZeroPeriod {
        message: String,
    },
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Db(e) => e.fmt(f),
            Self::BadWiring { ecu } => write!(f, "{}: must be wired to exactly one bus", ecu.code()),
            Self::BadDiag { ecu } => write!(f, "{}: bad diagnostic interface", ecu.code()),
            Self::BadRoute(r) => write!(f, "bad route for {} from bus {} to bus {}", r.id, r.from.0, r.to.0),
            Self::FdOnClassicBus { message } => write!(f, "{message}: a CAN FD message on a classic bus"),
            Self::RoleCountMismatch { message } => write!(f, "{message}: signal and role counts differ"),
            Self::ChecksumMismatch { message } => {
                write!(f, "{message}: checksum signal and checksum spec disagree")
            }
            Self::AuthMismatch { message } => write!(f, "{message}: MAC signal and authentication spec disagree"),
            Self::BadCounter { message } => write!(f, "{message}: counter must be 1..=32 bits"),
            Self::ZeroPeriod { message } => write!(f, "{message}: period must be non-zero"),
        }
    }
}

impl std::error::Error for LayoutError {}

impl From<DbError> for LayoutError {
    fn from(e: DbError) -> Self {
        Self::Db(e)
    }
}

/// Every message of one (fictional) make and model.
#[derive(Clone, Debug, PartialEq)]
pub struct VehicleLayout {
    pub make: String,
    pub model: String,
    /// Indexed by [`BusId`].
    pub buses: Vec<BusSpec>,
    pub messages: Vec<MessageSpec>,
    /// What the gateway forwards. Empty in a car with one bus.
    pub routes: Vec<Route>,
    /// The ECUs that answer diagnostic requests.
    pub diag: Vec<DiagSpec>,
    /// The gateway's intrusion detection, if it has any.
    pub ids: Option<IdsSpec>,
    /// Whether its brakes have ABS. Without it, a hard stop locks the wheels.
    pub abs: bool,
}

impl VehicleLayout {
    /// The ground truth as a plain signal database (exportable as DBC).
    pub fn signal_db(&self) -> SignalDb {
        let mut nodes: Vec<EcuKind> = self.messages.iter().map(|m| m.sender).collect();
        nodes.sort();
        nodes.dedup();
        SignalDb {
            nodes: nodes.into_iter().map(|k| k.code().to_string()).collect(),
            messages: self.messages.iter().map(|m| m.def.clone()).collect(),
        }
    }

    pub fn message_index(&self, id: CanId) -> Option<usize> {
        self.messages.iter().position(|m| m.def.id == id)
    }

    /// The bus an ECU is wired to.
    pub fn bus_of(&self, ecu: EcuKind) -> Option<BusId> {
        self.buses.iter().position(|b| b.ecus.contains(&ecu)).map(|i| BusId(i as u8))
    }

    /// Whether a message normally appears on `bus`: its sender is there, or
    /// the gateway forwards it there. ECUs ignore it on any other bus.
    pub fn carried_on(&self, message: &MessageSpec, bus: BusId) -> bool {
        self.bus_of(message.sender) == Some(bus) || self.routes.iter().any(|r| r.id == message.def.id && r.to == bus)
    }

    /// The message and signal carrying `semantic`.
    pub fn find(&self, semantic: Semantic) -> Option<(&MessageSpec, &SignalDef)> {
        self.messages.iter().find_map(|m| m.find(semantic).map(|s| (m, s)))
    }

    /// The message and signal with this name, whatever it's for.
    pub fn find_named(&self, name: &str) -> Option<(&MessageSpec, &SignalDef)> {
        self.messages.iter().find_map(|m| m.def.signals.iter().find(|s| s.name == name).map(|s| (m, s)))
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        self.signal_db().validate()?;
        for ecu in EcuKind::ALL {
            let buses = self.buses.iter().flat_map(|b| &b.ecus).filter(|&&e| e == ecu).count();
            let sends = self.messages.iter().any(|m| m.sender == ecu);
            if buses > 1 || (sends && buses == 0) {
                return Err(LayoutError::BadWiring { ecu });
            }
        }
        for (i, r) in self.routes.iter().enumerate() {
            let missing = r.from.index().max(r.to.index()) >= self.buses.len();
            if missing || r.from == r.to || self.routes[..i].contains(r) {
                return Err(LayoutError::BadRoute(*r));
            }
        }
        let mut taken: Vec<CanId> = self.messages.iter().map(|m| m.def.id).collect();
        taken.push(CanId::Standard(FUNCTIONAL_ID));
        for d in &self.diag {
            for id in [d.request, d.response] {
                if self.bus_of(d.ecu).is_none() || taken.contains(&id) {
                    return Err(LayoutError::BadDiag { ecu: d.ecu });
                }
                taken.push(id);
            }
        }
        for m in &self.messages {
            let message = m.def.name.clone();
            if m.def.fd && self.buses.iter().enumerate().any(|(i, b)| !b.fd && self.carried_on(m, BusId(i as u8))) {
                return Err(LayoutError::FdOnClassicBus { message });
            }
            if m.roles.len() != m.def.signals.len() {
                return Err(LayoutError::RoleCountMismatch { message });
            }
            if m.period.is_zero() {
                return Err(LayoutError::ZeroPeriod { message });
            }
            let checksum_signal = m.signals_with_roles().find(|(_, r)| *r == SignalRole::Checksum).map(|(s, _)| s);
            match (checksum_signal, &m.checksum) {
                (None, None) => {}
                (Some(sig), Some(spec)) => {
                    let own = spec.bytes();
                    if !sig.bit_positions().map(usize::from).eq(own.start * 8..own.end * 8) {
                        return Err(LayoutError::ChecksumMismatch { message });
                    }
                }
                _ => return Err(LayoutError::ChecksumMismatch { message }),
            }
            let mac_signal = m.signals_with_roles().find(|(_, r)| *r == SignalRole::Mac).map(|(s, _)| s);
            let mac_fits = match (mac_signal, &m.auth) {
                (None, None) => true,
                (Some(sig), Some(spec)) => {
                    let checksum_first = m.checksum.is_none_or(|c| c.bytes().end <= spec.first);
                    let own = spec.mac_start(m.def.len).map(|at| at * 8..m.def.len * 8);
                    checksum_first
                        && m.counter_signal().is_some()
                        && own.is_some_and(|own| sig.bit_positions().map(usize::from).eq(own))
                }
                _ => false,
            };
            if !mac_fits {
                return Err(LayoutError::AuthMismatch { message });
            }
            if let Some(c) = m.counter_signal() {
                if c.length > 32 {
                    return Err(LayoutError::BadCounter { message });
                }
            }
        }
        Ok(())
    }
}

/// Adds routes so every ECU can be diagnosed from any bus. Convenient for the
/// workshop, and a way past the gateway for everyone else.
pub(crate) fn open_to_diagnostics(layout: &mut VehicleLayout) {
    let buses: Vec<BusId> = (0..layout.buses.len() as u8).map(BusId).collect();
    for &from in &buses {
        for &to in buses.iter().filter(|&&to| to != from) {
            layout.routes.push(Route { id: CanId::Standard(FUNCTIONAL_ID), from, to });
            for d in &layout.diag {
                if layout.bus_of(d.ecu) == Some(to) {
                    layout.routes.push(Route { id: d.request, from, to });
                }
                if layout.bus_of(d.ecu) == Some(from) {
                    layout.routes.push(Route { id: d.response, from, to });
                }
            }
        }
    }
}
