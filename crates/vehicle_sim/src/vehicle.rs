//! A complete simulated car: physical state, ECUs, its CAN buses, and the
//! gateway that joins them.
//!
//! An ECU hears only the bus it's wired to. Whatever reaches it from another
//! bus came through the gateway, which forwards the IDs in its routing table
//! and nothing else. It copies frames without checking them, so a spoofed frame
//! is forwarded just like a real one, and arrives looking like the gateway sent it.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use can_core::auth::complete_freshness;
use can_core::uds::FUNCTIONAL_ID;
use can_core::{Bus, BusEvent, BusId, CanFrame, CanId, MacKey, NodeId, RollingCounter, SimTime};

use crate::assistant::{Assistant, Order};
use crate::diag::{Context, DiagServer, KeyRefusals, Routine};
use crate::diag_router::DiagRouter;
use crate::dynamics::{self, Ground, VehicleParams};
use crate::ecu::{Ecu, VehicleOutputs, standard_ecu};
use crate::ids::Ids;
use crate::layout::{EcuKind, GATEWAY_NODE, LayoutError, MessageSpec, SignalRole, VehicleLayout};
use crate::lockout::{Lockout, LockoutKind};
use crate::rng::SimRng;
use crate::state::{DriverInput, Gear, VehicleState};

/// Simulation resolution. Physics, ECU timers and the bus all advance in
/// steps of this size.
pub const SUBSTEP: Duration = Duration::from_millis(1);
/// How long the gateway takes to copy a frame to another bus.
pub const GATEWAY_DELAY: Duration = Duration::from_micros(250);

#[derive(Clone, Debug, PartialEq)]
pub struct VehicleConfig {
    /// Seeds message phase offsets and timing jitter.
    pub seed: u64,
    pub odometer_km: f64,
    pub params: VehicleParams,
    /// The simulation time the car's clock starts at. A car tapped part-way
    /// through a drive joins the world's clock rather than starting at zero.
    pub start: SimTime,
}

/// The most frames that wait for a bus. More than this from the player are lost.
const MAX_QUEUED: usize = 2000;

impl Default for VehicleConfig {
    fn default() -> Self {
        Self { seed: 0, odometer_km: 48_213.7, params: VehicleParams::default(), start: SimTime::ZERO }
    }
}

/// Why a receiver dropped a frame. Shown to the player as feedback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RejectReason {
    BadChecksum,
    StaleCounter,
    /// Made without the key, or a replay of an old frame.
    BadMac,
    WrongLength,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rejection {
    pub timestamp: SimTime,
    pub bus: BusId,
    pub id: CanId,
    pub origin: NodeId,
    pub reason: RejectReason,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VehicleStats {
    pub frames_sent_by_ecus: u64,
    /// Frames from the player, whether from the game's tools or real ones.
    pub frames_injected: u64,
    /// CAN FD frames the player tried to send on a classic bus. There, every
    /// other controller takes them for garbage and destroys them.
    pub frames_refused: u64,
    /// Copies the gateway made onto other buses.
    pub frames_forwarded: u64,
    /// Counted per bus: a bad frame the gateway forwards is rejected on both sides.
    pub frames_rejected: u64,
    pub last_rejection: Option<Rejection>,
    /// When the car last refused a frame from the player only because its key
    /// had been changed: with an earlier key it would have believed it.
    pub last_outdated: Option<SimTime>,
    /// What came of reading the network key over diagnostics.
    pub key_refusals: KeyRefusals,
    /// Software updates its ECUs have installed.
    pub updates_installed: u32,
}

#[derive(Clone, Debug)]
struct TxSchedule {
    /// The ideal next send time, kept free of jitter so jitter doesn't drift.
    nominal: SimTime,
    /// `nominal` plus this transmission's jitter.
    due: SimTime,
    counter: u64,
}

#[derive(Clone, Debug, Default)]
struct RxCheck {
    last_counter: Option<u64>,
    /// The lowest freshness value still accepted.
    freshness: u32,
}

/// A key the car no longer uses, and where its receivers stood at the time.
/// It decides nothing. It tells a forgery that a new key stopped from one that
/// never would have worked.
struct RetiredKey {
    key: MacKey,
    rx: Vec<Vec<RxCheck>>,
}

/// Only so many are remembered.
const MAX_RETIRED_KEYS: usize = 16;

fn draw_key(rng: &mut SimRng) -> MacKey {
    MacKey::new((u128::from(rng.next_u64()) << 64 | u128::from(rng.next_u64())).to_be_bytes())
}

pub struct Vehicle {
    layout: VehicleLayout,
    params: VehicleParams,
    state: VehicleState,
    /// Indexed by [`EcuKind::index`].
    ecus: Vec<Box<dyn Ecu>>,
    /// Indexed by [`BusId`].
    buses: Vec<Bus>,
    tx: Vec<TxSchedule>,
    /// Receiver state per bus, then per message. Each bus has its own, because
    /// its receivers may have seen different frames.
    rx: Vec<Vec<RxCheck>>,
    /// Indexed like `layout.diag`.
    diag: Vec<DiagServer>,
    /// Relays diagnostics between buses of different framing (CAN FD cars).
    router: DiagRouter,
    ids: Option<Ids>,
    /// Where somebody has fitted one.
    lockout: Option<Lockout>,
    assistant: Option<Assistant>,
    vin: String,
    /// Every ECU that sends or checks authenticated messages has this one key.
    key: MacKey,
    /// Oldest first.
    retired_keys: Vec<RetiredKey>,
    rng: SimRng,
    /// Separate, so diagnostics don't change the timing of everything else.
    diag_rng: SimRng,
    /// Separate too: new keys come from here.
    key_rng: SimRng,
    now: SimTime,
    outputs: VehicleOutputs,
    stats: VehicleStats,
}

impl Vehicle {
    pub fn new(layout: VehicleLayout, config: VehicleConfig) -> Result<Self, LayoutError> {
        layout.validate()?;
        let mut rng = SimRng::new(config.seed);
        let ecus = EcuKind::ALL.iter().map(|&k| standard_ecu(k, config.odometer_km)).collect();
        // Random phase offsets, so messages aren't all sent on the same millisecond.
        let mut auth_rng = SimRng::new(config.seed ^ 0x5EC0_C0DE);
        let key = draw_key(&mut auth_rng);
        let tx: Vec<TxSchedule> = layout
            .messages
            .iter()
            .map(|m| {
                let phase = config.start + Duration::from_nanos(rng.below(m.period.as_nanos() as u64));
                let mut counter = rng.below(16);
                if m.auth.is_some() {
                    // Freshness counts on from all the earlier drives.
                    counter += (256 + auth_rng.below(4096)) << 8;
                }
                TxSchedule { nominal: phase, due: phase, counter }
            })
            .collect();
        let first = tx.iter().map(|t| RxCheck { last_counter: None, freshness: t.counter as u32 }).collect();
        let rx = vec![first; layout.buses.len()];
        let buses = layout.buses.iter().enumerate().map(|(i, b)| Bus::with_id(BusId(i as u8), b.config)).collect();
        Ok(Self {
            params: VehicleParams { abs: layout.abs, ..config.params },
            state: VehicleState::parked(config.odometer_km),
            ecus,
            buses,
            tx,
            rx,
            diag: layout
                .diag
                .iter()
                .map(|d| {
                    let fd = layout.bus_of(d.ecu).is_some_and(|b| layout.buses[b.index()].fd);
                    DiagServer::new(d, fd)
                })
                .collect(),
            router: DiagRouter::new(&layout),
            ids: layout.ids.map(Ids::new),
            lockout: None,
            assistant: None,
            vin: make_vin(&layout.make, &layout.model, config.seed),
            key,
            retired_keys: Vec::new(),
            rng,
            diag_rng: SimRng::new(config.seed ^ 0xD1A6),
            key_rng: SimRng::new(config.seed ^ 0x4E3B_0411),
            now: config.start,
            outputs: VehicleOutputs::default(),
            stats: VehicleStats::default(),
            layout,
        })
    }

    /// Puts a freshly built car into motion: in Drive at `speed_mps`, the
    /// engine warm, the headlights on. For a car that was already driving
    /// before anyone tapped its bus. Call it before the first step.
    pub fn warm_start(&mut self, speed_mps: f64) {
        let s = &mut self.state;
        s.speed_mps = speed_mps.max(0.0);
        s.wheel_mps = s.speed_mps;
        s.coolant_c = 88.0;
        s.intake_air_c = 31.0;
        s.headlight_switch = true;
        let ratios = self.params.gear_ratios;
        let gear =
            (1..=5u8).find(|&n| self.params.engine_rpm_at(s.speed_mps, ratios[n as usize - 1]) < 2600.0).unwrap_or(5);
        s.gear = Gear::Drive(gear);
        s.engine_rpm = self.params.engine_rpm_at(s.speed_mps, ratios[gear as usize - 1]).max(self.params.idle_rpm);
    }

    /// Something outside changed its speed: it was hit, or is being pushed. `sideways_mps`
    /// is how much faster that makes it go to its left.
    pub fn knock(&mut self, speed_mps: f64, sideways_mps: f64) {
        let s = &mut self.state;
        s.jolt[0] += speed_mps - s.speed_mps;
        s.jolt[1] += sideways_mps;
        // The wheels keep slipping as they did: locked ones stay still.
        let slip = if s.speed_mps.abs() > 1e-6 { 1.0 - s.wheel_mps / s.speed_mps } else { 0.0 };
        s.speed_mps = speed_mps;
        s.wheel_mps = speed_mps * (1.0 - slip.clamp(0.0, 1.0));
    }

    /// It's on another kind of ground now.
    pub fn set_ground(&mut self, ground: Ground) {
        self.params.ground = ground;
    }

    /// How far its brake pedal goes, here, before the wheels lock: see
    /// [`VehicleParams::firmest_brake`].
    pub fn firmest_brake(&self) -> f64 {
        self.params.firmest_brake()
    }

    pub fn now(&self) -> SimTime {
        self.now
    }

    pub fn layout(&self) -> &VehicleLayout {
        &self.layout
    }

    pub fn state(&self) -> &VehicleState {
        &self.state
    }

    /// What the car visibly does: lamps, locks, the cluster display.
    pub fn outputs(&self) -> &VehicleOutputs {
        &self.outputs
    }

    pub fn stats(&self) -> &VehicleStats {
        &self.stats
    }

    /// The vehicle identification number, as the ECUs report it.
    pub fn vin(&self) -> &str {
        &self.vin
    }

    /// The secret behind its authenticated messages. Every car has its own.
    pub fn network_key(&self) -> [u8; 16] {
        self.key.bytes()
    }

    /// Gives every ECU a new network key. The receivers start afresh from where
    /// the real senders are, or after a forgery that ran ahead they'd go on
    /// refusing the real messages.
    fn rotate_network_key(&mut self) {
        let key = draw_key(&mut self.key_rng);
        let key = std::mem::replace(&mut self.key, key);
        if self.retired_keys.len() == MAX_RETIRED_KEYS {
            self.retired_keys.remove(0);
        }
        self.retired_keys.push(RetiredKey { key, rx: self.rx.clone() });
        for rx in &mut self.rx {
            for ((check, spec), tx) in rx.iter_mut().zip(&self.layout.messages).zip(&self.tx) {
                if spec.auth.is_some() {
                    *check = RxCheck { last_counter: None, freshness: tx.counter as u32 };
                }
            }
        }
    }

    /// How many frames are waiting for their turn on a bus.
    pub fn waiting(&self, bus: BusId) -> usize {
        self.buses.get(bus.index()).map_or(0, |b| b.pending_len())
    }

    /// Fits an ignition lockout, and turns the engine off. It has its own dice, so everything
    /// else in the car stays as it was. Call it before the first step.
    pub fn fit_lockout(&mut self, kind: LockoutKind, seed: u64) {
        self.lockout = Some(Lockout::new(kind, &self.layout, seed, self.now));
        (self.state.engine_on, self.state.engine_rpm) = (false, 0.0);
    }

    pub fn lockout(&self) -> Option<&Lockout> {
        self.lockout.as_ref()
    }

    /// Fits a parking assistant, after the lockout if there's one. Everything else in the car
    /// stays as it was.
    pub fn fit_assistant(&mut self, seed: u64) {
        let taken = self.lockout.as_ref().map(Lockout::ids).unwrap_or_default();
        self.assistant = Some(Assistant::new(&self.layout, &taken, seed, self.now));
    }

    pub fn assistant(&self) -> Option<&Assistant> {
        self.assistant.as_ref()
    }

    /// What its parking assistant does just now, against a driver who brakes this much. Whoever
    /// drives the car has to add it to the controls.
    pub fn ordered(&self, brake: f64) -> Option<Order> {
        self.assistant.as_ref()?.doing(self.now, brake)
    }

    /// Such boxes are wired to the engine's bus.
    pub fn lockout_bus(&self) -> BusId {
        self.layout.bus_of(EcuKind::Engine).unwrap_or_default()
    }

    /// Switches ECU `index` of `layout.diag` to new software.
    fn install_update(&mut self, index: usize, version: String) {
        self.layout.diag[index].update_software(&version);
        self.stats.key_refusals = KeyRefusals::default();
        self.stats.updates_installed += 1;
    }

    /// The car's intrusion detection, if it has any.
    pub fn ids(&self) -> Option<&Ids> {
        self.ids.as_ref()
    }

    /// The diagnostic state of each ECU that has any.
    pub fn diagnostics(&self) -> impl Iterator<Item = (EcuKind, &DiagServer)> {
        self.layout.diag.iter().map(|d| d.ecu).zip(&self.diag)
    }

    /// One of the car's buses, if it has that many.
    pub fn bus(&self, id: BusId) -> Option<&Bus> {
        self.buses.get(id.index())
    }

    /// Queues a frame from the player's tap on one bus. It goes out at the
    /// current time and has to win arbitration like any other frame. Does
    /// nothing if the car has no such bus.
    pub fn inject(&mut self, bus: BusId, frame: CanFrame) {
        self.inject_from(bus, frame, NodeId::ATTACKER);
    }

    /// Like [`inject`](Self::inject), with an explicit origin (e.g.
    /// [`NodeId::EXTERNAL`] for frames from real tools).
    pub fn inject_from(&mut self, bus: BusId, frame: CanFrame, origin: NodeId) {
        if frame.is_fd() && self.layout.buses.get(bus.index()).is_some_and(|b| !b.fd) {
            self.stats.frames_refused += 1;
            return;
        }
        let player = origin.is_player();
        if let Some(bus) = self.buses.get_mut(bus.index()) {
            // Like a real controller's queue, it's full at some point.
            if player && bus.pending_len() >= MAX_QUEUED {
                return;
            }
            bus.submit(frame, self.now, origin);
            if player {
                self.stats.frames_injected += 1;
            }
        }
    }

    /// Advances the simulation by `dt` with constant driver input, and appends
    /// every frame seen on any of its buses to `out`, in time order.
    pub fn advance(&mut self, dt: Duration, input: &DriverInput, out: &mut Vec<BusEvent>) {
        let end = self.now + dt;
        while self.now < end {
            let step = SUBSTEP.min(end - self.now);
            self.substep(step, input, out);
        }
    }

    fn substep(&mut self, step: Duration, input: &DriverInput, out: &mut Vec<BusEvent>) {
        let start = self.now;
        self.now += step;
        if self.lockout.is_some() {
            self.run_lockout(input.start);
        }
        if let Some((frame, origin)) = self.assistant.as_mut().and_then(|a| a.update(self.now, &self.state)) {
            let bus = self.lockout_bus();
            self.buses[bus.index()].submit(frame, self.now, origin);
        }
        dynamics::step(&mut self.state, input, &self.params, step.as_secs_f64());
        for ecu in &mut self.ecus {
            ecu.update(self.now, step, &self.state);
        }
        self.transmit_due_messages();

        // With several buses, run them together in slices no longer than the
        // gateway's delay. A frame forwarded during one slice is then due in a
        // later one, so it competes for its new bus at exactly the right time.
        let slice = if self.buses.len() > 1 { GATEWAY_DELAY } else { step };
        let mut t = start;
        while t < self.now {
            t = (t + slice).min(self.now);
            let first_new = out.len();
            for bus in &mut self.buses {
                bus.advance_to(t, out);
            }
            out[first_new..].sort_by_key(|e| e.timestamp);
            for event in &out[first_new..] {
                if let Some(ids) = &mut self.ids {
                    ids.watch(event, &self.layout);
                }
                self.forward(event);
                self.deliver(event);
                if (self.lockout.is_some() || self.assistant.is_some()) && event.bus == self.lockout_bus() {
                    self.lockout.iter_mut().for_each(|l| l.on_event(event));
                    self.assistant.iter_mut().for_each(|a| a.on_event(event));
                }
                self.diagnose(event);
                if !self.router.is_empty() {
                    self.router.on_frame(event.bus, &event.frame, event.timestamp);
                }
            }
        }
        self.send_diagnostics();

        let mut outputs = VehicleOutputs::default();
        for ecu in &self.ecus {
            ecu.report(&mut outputs);
        }
        outputs.engine_running = self.state.engine_on;
        self.outputs = outputs;
    }

    fn run_lockout(&mut self, start: bool) {
        let bus = self.lockout_bus();
        let Some(lockout) = &mut self.lockout else { return };
        let mut said = Vec::new();
        lockout.update(self.now, start, &mut said);
        self.state.engine_on = lockout.engine_on();
        for (frame, origin) in said {
            self.buses[bus.index()].submit(frame, self.now, origin);
        }
    }

    fn transmit_due_messages(&mut self) {
        for (spec, tx) in self.layout.messages.iter().zip(&mut self.tx) {
            while tx.due <= self.now {
                let ecu = &self.ecus[spec.sender.index()];
                let frame = build_frame(spec, ecu.as_ref(), &self.state, tx.counter, &self.key);
                let bus = self.layout.bus_of(spec.sender).expect("layout was validated");
                self.buses[bus.index()].submit(frame, tx.due, spec.sender.node_id());
                self.stats.frames_sent_by_ecus += 1;
                tx.counter = tx.counter.wrapping_add(1);
                tx.nominal += spec.period;
                let jitter = self.rng.below(spec.jitter.as_nanos() as u64 + 1);
                tx.due = tx.nominal + Duration::from_nanos(jitter);
            }
        }
    }

    /// The gateway: copies a frame to the buses its routes name. It doesn't
    /// hear its own frames, so routes in both directions can't loop.
    fn forward(&mut self, event: &BusEvent) {
        if event.origin == GATEWAY_NODE {
            return;
        }
        for r in self.layout.routes.iter().filter(|r| r.from == event.bus && r.id == event.frame.id()) {
            if self.router.handles(r.from, r.to, r.id) {
                continue; // a diagnostic relay re-segments this one, so don't copy it raw
            }
            self.buses[r.to.index()].submit(event.frame, event.timestamp + GATEWAY_DELAY, GATEWAY_NODE);
            self.stats.frames_forwarded += 1;
        }
    }

    /// Hands a frame to the diagnostic servers it's addressed to.
    fn diagnose(&mut self, event: &BusEvent) {
        let id = event.frame.id();
        let (mut started, mut installed) = (None, None);
        for (index, (spec, server)) in self.layout.diag.iter().zip(&mut self.diag).enumerate() {
            let addressed = id == spec.request || id == CanId::Standard(FUNCTIONAL_ID);
            if !addressed || self.layout.bus_of(spec.ecu) != Some(event.bus) {
                continue;
            }
            let mut ctx = Context {
                spec,
                ecu: self.ecus[spec.ecu.index()].as_mut(),
                state: &self.state,
                vin: &self.vin,
                key: &self.key.bytes(),
                rng: &mut self.diag_rng,
                started: None,
                key_refusals: &mut self.stats.key_refusals,
                installed: None,
            };
            server.on_frame(&event.frame, event.timestamp, &mut ctx);
            started = ctx.started.or(started);
            installed = ctx.installed.map(|version| (index, version)).or(installed);
        }
        if let Some((index, version)) = installed {
            self.install_update(index, version);
        }
        match started {
            Some(Routine::RotateNetworkKey) => self.rotate_network_key(),
            None => {}
        }
    }

    fn send_diagnostics(&mut self) {
        let mut frames = Vec::new();
        for (spec, server) in self.layout.diag.iter().zip(&mut self.diag) {
            server.poll(self.now, &mut frames);
            let bus = self.layout.bus_of(spec.ecu).expect("layout was validated");
            for frame in frames.drain(..) {
                self.buses[bus.index()].submit(frame, self.now, spec.ecu.node_id());
                self.stats.frames_sent_by_ecus += 1;
            }
        }
        if !self.router.is_empty() {
            let mut routed = Vec::new();
            self.router.poll(self.now, &mut routed);
            for (bus, frame) in routed {
                self.buses[bus.index()].submit(frame, self.now, GATEWAY_NODE);
                self.stats.frames_forwarded += 1;
            }
        }
    }

    /// Validates a frame from the receivers' point of view and hands it to
    /// every ECU on its bus except the sender.
    fn deliver(&mut self, event: &BusEvent) {
        let Some(index) = self.layout.message_index(event.frame.id()) else {
            return; // Nobody listens to this ID.
        };
        let spec = &self.layout.messages[index];
        if !self.layout.carried_on(spec, event.bus) {
            return; // Nobody on this bus expects it.
        }
        if spec.receiver_checks {
            if let Err(reason) = check_frame(spec, &event.frame, &self.key, &mut self.rx[event.bus.index()][index]) {
                self.stats.frames_rejected += 1;
                self.stats.last_rejection = Some(Rejection {
                    timestamp: event.timestamp,
                    bus: event.bus,
                    id: event.frame.id(),
                    origin: event.origin,
                    reason,
                });
                let forged = event.origin.is_player();
                if forged && spec.auth.is_some() {
                    let (bus, frame) = (event.bus.index(), &event.frame);
                    let believed =
                        |old: &mut RetiredKey| check_frame(spec, frame, &old.key, &mut old.rx[bus][index]).is_ok();
                    if self.retired_keys.iter_mut().any(believed) {
                        self.stats.last_outdated = Some(event.timestamp);
                    }
                }
                return;
            }
        }
        let wired = &self.layout.buses[event.bus.index()].ecus;
        for ecu in &mut self.ecus {
            if ecu.kind() != spec.sender && wired.contains(&ecu.kind()) {
                ecu.on_message(event.timestamp, spec, &event.frame);
            }
        }
    }
}

/// A made-up VIN: 17 characters without I, O or Q. No real maker's starts with 0.
fn make_vin(make: &str, model: &str, seed: u64) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPRSTUVWXYZ0123456789";
    let mut rng = SimRng::new(seed ^ 0x0056_494E);
    let two = |chars: &mut dyn Iterator<Item = char>| -> String {
        chars.take(2).map(|c| c.to_ascii_uppercase()).map(|c| if "IOQ".contains(c) { 'X' } else { c }).collect()
    };
    // "Kestrel Motors" is KM, "Corvane" is CR.
    let rest = make.chars().skip(1).filter(|c| c.is_alphabetic() && !"aeiou".contains(*c));
    let maker = match make.split_once(' ') {
        Some((a, b)) => two(&mut a.chars().take(1).chain(b.chars().take(1))),
        None => two(&mut make.chars().take(1).chain(rest)),
    };
    let code = two(&mut model.chars());
    let middle: String = (0..4).map(|_| LETTERS[rng.below(LETTERS.len() as u64) as usize] as char).collect();
    format!("0{maker}{code}{middle}TH{:06}", rng.below(1_000_000))
}

/// Fills a frame for `spec`: values first, then counter and constants, then
/// the MAC, and the checksum last.
pub fn build_frame(spec: &MessageSpec, ecu: &dyn Ecu, state: &VehicleState, counter: u64, key: &MacKey) -> CanFrame {
    let mut frame = spec.def.empty_frame().expect("layout was validated");
    let id = frame.id();
    let data = frame.data_mut();
    for (signal, role) in spec.def.signals.iter().zip(&spec.roles) {
        // Signals were validated to fit, so these can't fail.
        let _ = match *role {
            SignalRole::Value(semantic) => signal.encode(data, ecu.signal_value(semantic, state)),
            SignalRole::Counter => signal.insert_raw(data, counter),
            SignalRole::Constant(raw) => signal.insert_raw(data, raw),
            SignalRole::Checksum | SignalRole::Mac => Ok(()),
        };
    }
    if let Some(auth) = &spec.auth {
        auth.apply(key, id, data, counter as u32);
    }
    if let Some(checksum) = &spec.checksum {
        checksum.apply(data);
    }
    frame
}

fn check_frame(spec: &MessageSpec, frame: &CanFrame, key: &MacKey, rx: &mut RxCheck) -> Result<(), RejectReason> {
    if frame.len() != spec.def.len {
        return Err(RejectReason::WrongLength);
    }
    if let Some(checksum) = &spec.checksum {
        if !checksum.verify(frame.data()) {
            return Err(RejectReason::BadChecksum);
        }
    }
    if let Some(counter_sig) = spec.counter_signal() {
        let value = counter_sig.extract_raw(frame.data()).expect("length checked");
        let counter = RollingCounter::new(counter_sig.length);
        if let Some(prev) = rx.last_counter {
            if !counter.is_fresh(prev, value, spec.max_counter_delta) {
                return Err(RejectReason::StaleCounter);
            }
        }
        if let Some(auth) = &spec.auth {
            let freshness = complete_freshness(rx.freshness, value, counter_sig.length);
            if !auth.verify(key, frame.id(), frame.data(), freshness) {
                return Err(RejectReason::BadMac);
            }
            rx.freshness = freshness.wrapping_add(1);
        }
        rx.last_counter = Some(value);
    }
    Ok(())
}
