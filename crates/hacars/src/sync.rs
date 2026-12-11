//! Pulls the latest state and bus traffic from the sim thread once per frame.
//!
//! Every tap keeps its own capture. The one being viewed is the [`Capture`]
//! resource the tools work on; the others wait in [`OtherTaps`], still
//! recording, until the player switches to them.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use bevy::prelude::*;
use can_core::BusEvent;

use crate::sim::roads::RoadNetwork;
use crate::sim::runner::{BridgeStatus, SimControl, SimHandle};
use crate::sim::traffic::{CanLog, Diff, HISTORY, IdTable};
use crate::sim::transmit::TxJobView;
use crate::sim::world::{CarId, CarSnapshot, CarView};

/// Frames kept in the raw log.
pub const LOG_CAPACITY: usize = 50_000;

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
}

/// The most recent state, copied out of the sim thread.
#[derive(Resource)]
pub struct Latest {
    /// The tapped car being viewed (all zeros if there's none).
    pub car: CarSnapshot,
    /// Every car in the world, for drawing.
    pub cars: Vec<CarView>,
    pub taps: Vec<TapInfo>,
    /// The tap being viewed.
    pub active: Option<CarId>,
    pub control: SimControl,
    pub bridge: BridgeStatus,
    pub events_dropped: u64,
    /// Smoothed fraction of time the bus is busy.
    pub bus_load: f64,
    /// Smoothed frames per simulated second.
    pub frame_rate: f64,
    /// What really happened, sampled once per rendered frame, for plot overlays.
    pub trace: VecDeque<TraceSample>,
    /// The periodic transmit jobs currently running.
    pub tx_jobs: Vec<TxJobView>,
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

/// What the player's tap has recorded.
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

/// The captures of the taps not being viewed.
#[derive(Resource, Default)]
pub struct OtherTaps(pub HashMap<CarId, Capture>);

impl Latest {
    pub fn view(&self, id: CarId) -> Option<&CarView> {
        self.cars.iter().find(|c| c.id == id)
    }
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameSet {
    /// Copy state out of the sim thread.
    Pull,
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
            control: SimControl::default(),
            bridge: BridgeStatus::Disabled,
            events_dropped: 0,
            bus_load: 0.0,
            frame_rate: 0.0,
            trace: VecDeque::new(),
            tx_jobs: Vec::new(),
        })
        .insert_resource(Capture::default())
        .insert_resource(OtherTaps::default())
        .configure_sets(Update, (FrameSet::Pull, FrameSet::Apply).chain())
        .add_systems(Update, pull.in_set(FrameSet::Pull));
    }
}

fn pull(sim: Res<Sim>, mut latest: ResMut<Latest>, mut capture: ResMut<Capture>, mut others: ResMut<OtherTaps>) {
    let (car, cars, taps, active, control, bridge, events, dropped, tx_jobs) = {
        let mut g = sim.0.lock();
        let tx_jobs = g.world.active_full().map(|f| f.tx.views()).unwrap_or_default();
        let taps: Vec<TapInfo> =
            g.world.cars().iter().filter(|c| c.tapped()).map(|c| TapInfo { id: c.id, locked: c.locked }).collect();
        (
            g.world.active_snapshot(),
            g.world.views(),
            taps,
            g.world.active(),
            g.control.clone(),
            g.bridge.clone(),
            std::mem::take(&mut g.events),
            g.events_dropped,
            tx_jobs,
        )
    };

    // Switching taps: park the old capture, bring back the new one's.
    let switched = active != latest.active;
    if switched {
        if let Some(old) = latest.active {
            others.0.insert(old, std::mem::take(&mut *capture));
        }
        *capture = active.and_then(|id| others.0.remove(&id)).unwrap_or_default();
        latest.trace.clear();
    }
    others.0.retain(|id, _| taps.iter().any(|t| t.id == *id));

    let dt = (car.now - latest.car.now).as_secs_f64();
    if dt > 0.0 && !switched {
        let busy = (car.bus_busy.saturating_sub(latest.car.bus_busy)).as_secs_f64();
        let k = (dt / 0.5).min(1.0); // about 0.5 s of smoothing in sim time
        latest.bus_load += (busy / dt - latest.bus_load) * k;
        let seen = events.iter().filter(|(id, _)| Some(*id) == active).count();
        latest.frame_rate += (seen as f64 / dt - latest.frame_rate) * k;
    }

    for (id, event) in &events {
        if Some(*id) == active {
            capture.push(event);
        } else if taps.iter().any(|t| t.id == *id) {
            others.0.entry(*id).or_default().push(event);
        }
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
    latest.bridge = bridge;
    latest.events_dropped = dropped;
    latest.tx_jobs = tx_jobs;
}
