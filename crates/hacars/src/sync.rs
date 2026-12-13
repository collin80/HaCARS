//! Pulls the latest state and bus traffic from the sim thread once per frame.
//!
//! Every bus of every tapped car keeps its own capture. The one being viewed is the [`Capture`]
//! resource the tools work on; the others wait in [`OtherTaps`], still
//! recording, until the player switches to them.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use can_core::{BusEvent, BusId};

use crate::sim::roads::RoadNetwork;
use crate::sim::runner::{BridgeStatus, SimControl, SimHandle};
use crate::sim::tester::{Exchange, Target};
use crate::sim::traffic::{BusMeter, CanLog, Diff, HISTORY, IdTable};
use crate::sim::transmit::TxJobView;
use crate::sim::world::{CarId, CarSnapshot, CarView};

/// Frames kept in the raw log.
pub const LOG_CAPACITY: usize = 50_000;
/// How often the rates on screen change, in real seconds.
const RATE_REFRESH_SECS: f32 = 0.5;

#[derive(Resource)]
pub struct Sim(pub SimHandle);

#[derive(Resource)]
pub struct NetRes(pub Arc<RoadNetwork>);

/// A tapped car, as the tap manager lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct TapInfo {
    pub id: CarId,
    /// A mission's tap, which can't be removed.
    pub locked: bool,
    /// The player isn't told which car it's on.
    pub anonymous: bool,
}

/// The most recent state, copied out of the sim thread.
#[derive(Resource)]
pub struct Latest {
    /// The tapped car being viewed (all zeros if there's none).
    pub car: CarSnapshot,
    /// Every car in the world, for drawing.
    pub cars: Vec<CarView>,
    pub taps: Vec<TapInfo>,
    /// The tap being viewed. (`car.bus` says which of its buses.)
    pub active: Option<CarId>,
    /// The car the camera follows when none is selected: normally the viewed one.
    pub watched: Option<CarId>,
    /// A getaway car has reached the expressway.
    pub escaped: bool,
    pub control: SimControl,
    pub bridges: Vec<BridgeStatus>,
    pub events_dropped: u64,
    /// Fraction of time the viewed bus is busy. This and the rates below are
    /// averages that change only twice a second, so they can be read.
    pub bus_load: f64,
    /// Frames per simulated second on the viewed bus.
    pub frame_rate: f64,
    /// The game's own frames per second.
    pub fps: f64,
    /// What really happened, sampled once per rendered frame, for plot overlays.
    pub trace: VecDeque<TraceSample>,
    /// The periodic transmit jobs running on the viewed bus.
    pub tx_jobs: Vec<TxJobView>,
    /// The UDS conversation on the viewed bus, and whose session is kept alive.
    pub diag_log: Vec<Exchange>,
    pub keeping_alive: Option<Target>,
}

/// The car's true state at one moment (things the player can observe from
/// outside or controls themselves, never what's on the bus).
#[derive(Clone, Copy, Debug, Default)]
pub struct TraceSample {
    pub t: f64,
    pub speed_kph: f64,
    pub steering_deg: f64,
    pub throttle_pct: f64,
    pub brake_pct: f64,
}

/// What the player's tap has recorded on one bus.
#[derive(Resource)]
pub struct Capture {
    pub log: CanLog,
    pub ids: IdTable,
    pub diff: Diff,
}

impl Default for Capture {
    fn default() -> Self {
        Self { log: CanLog::new(LOG_CAPACITY), ids: IdTable::default(), diff: Diff::default() }
    }
}

impl Capture {
    pub fn push(&mut self, event: &BusEvent) {
        self.ids.push(event);
        self.diff.push(event);
        self.log.push(*event);
    }
}

/// The captures of the buses not being viewed.
#[derive(Resource, Default)]
pub struct OtherTaps(pub HashMap<(CarId, BusId), Capture>);

impl Latest {
    /// The car and the bus being viewed.
    pub fn viewed(&self) -> Option<(CarId, BusId)> {
        self.active.map(|id| (id, self.car.bus))
    }

    pub fn view(&self, id: CarId) -> Option<&CarView> {
        self.cars.iter().find(|c| c.id == id)
    }
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameSet {
    /// Copy state out of the sim thread.
    Pull,
    /// Load what the player has chosen to play, and build its city if it's another one.
    Start,
    /// Everything that reads it: rendering, camera, input.
    Apply,
}

pub struct SyncPlugin;

impl Plugin for SyncPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Latest {
            car: CarSnapshot::default(),
            cars: Vec::new(),
            taps: Vec::new(),
            active: None,
            watched: None,
            escaped: false,
            control: SimControl::default(),
            bridges: Vec::new(),
            events_dropped: 0,
            bus_load: 0.0,
            frame_rate: 0.0,
            fps: 0.0,
            trace: VecDeque::new(),
            tx_jobs: Vec::new(),
            diag_log: Vec::new(),
            keeping_alive: None,
        })
        .insert_resource(Capture::default())
        .insert_resource(OtherTaps::default())
        .configure_sets(Update, (FrameSet::Pull, FrameSet::Start, FrameSet::Apply).chain())
        .add_systems(Update, pull.in_set(FrameSet::Pull));
    }
}

#[allow(clippy::too_many_arguments)]
fn pull(
    sim: Res<Sim>,
    time: Res<Time<Real>>,
    diagnostics: Res<DiagnosticsStore>,
    mut latest: ResMut<Latest>,
    mut capture: ResMut<Capture>,
    mut others: ResMut<OtherTaps>,
    mut meter: Local<BusMeter>,
    mut next_refresh: Local<f32>,
) {
    let (car, cars, taps, active, control, bridges, events, dropped, tx_jobs, (diag_log, keeping_alive)) = {
        let mut g = sim.0.lock();
        let tx_jobs = g.world.active_full().map(|f| f.viewed_tx().views()).unwrap_or_default();
        let tester = g.world.active_full().map(|f| &f.viewed_tx().tester);
        let diag = tester.map(|t| (t.log().cloned().collect(), t.keeping_alive())).unwrap_or_default();
        let anonymous = g.world.anonymous_taps();
        let taps: Vec<TapInfo> = g
            .world
            .cars()
            .iter()
            .filter(|c| c.tapped())
            .map(|c| TapInfo { id: c.id, locked: c.locked, anonymous })
            .collect();
        (latest.watched, latest.escaped) = (g.world.watched(), g.world.target_escaped());
        (
            g.world.active_snapshot(),
            g.world.views(),
            taps,
            g.world.active(),
            g.control.clone(),
            g.bridges.clone(),
            std::mem::take(&mut g.events),
            g.events_dropped,
            tx_jobs,
            diag,
        )
    };

    // Switching taps or buses: park the old capture, bring back the new one's.
    let viewed = active.map(|id| (id, car.bus));
    let switched = viewed != latest.viewed();
    if switched {
        if let Some(old) = latest.viewed() {
            others.0.insert(old, std::mem::take(&mut *capture));
        }
        *capture = viewed.and_then(|v| others.0.remove(&v)).unwrap_or_default();
    }
    // (With anonymous taps, what the player sees stays the same car.)
    if active != latest.active && !taps.iter().any(|t| t.anonymous) {
        latest.trace.clear();
    }
    others.0.retain(|(id, _), _| taps.iter().any(|t| t.id == *id));

    // Another bus, or a new mission's clock: start the averages over.
    let restarted = switched || car.now < latest.car.now;
    if restarted {
        *meter = BusMeter::default();
    }
    if restarted || car.now > latest.car.now {
        let seen = events.iter().filter(|(id, e)| Some((*id, e.bus)) == viewed).count();
        meter.push(car.now, car.bus_busy, seen);
    }

    for (id, event) in &events {
        if Some((*id, event.bus)) == viewed {
            capture.push(event);
        } else if taps.iter().any(|t| t.id == *id) {
            others.0.entry((*id, event.bus)).or_default().push(event);
        }
    }
    if time.elapsed_secs() >= *next_refresh {
        *next_refresh = time.elapsed_secs() + RATE_REFRESH_SECS;
        capture.ids.refresh_rates();
        (latest.bus_load, latest.frame_rate) = meter.read().unwrap_or_default();
        latest.fps = diagnostics.get(&FrameTimeDiagnosticsPlugin::FPS).and_then(|d| d.average()).unwrap_or(0.0);
    }
    if car.now < latest.car.now {
        latest.trace.clear(); // a new mission restarted the clock
    }
    if let Some(s) = &car.state {
        let t = car.now.as_secs_f64();
        if latest.trace.back().is_none_or(|last| t > last.t) {
            latest.trace.push_back(TraceSample {
                t,
                speed_kph: s.speed_kph(),
                steering_deg: s.steering_deg,
                throttle_pct: s.throttle * 100.0,
                brake_pct: s.brake * 100.0,
            });
        }
        while latest.trace.front().is_some_and(|f| t - f.t > HISTORY.as_secs_f64()) {
            latest.trace.pop_front();
        }
    }
    latest.car = car;
    latest.cars = cars;
    latest.taps = taps;
    latest.active = active;
    latest.control = control;
    latest.bridges = bridges;
    latest.events_dropped = dropped;
    latest.tx_jobs = tx_jobs;
    latest.diag_log = diag_log;
    latest.keeping_alive = keeping_alive;
}
