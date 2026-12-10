//! Pulls the latest state and bus traffic from the sim thread once per frame.

use std::sync::Arc;

use bevy::prelude::*;

use crate::sim::car::CarSnapshot;
use crate::sim::runner::{BridgeStatus, SimControl, SimHandle};
use crate::sim::track::Track;
use crate::sim::traffic::{CanLog, IdTable};

/// Frames kept in the raw log.
pub const LOG_CAPACITY: usize = 50_000;

#[derive(Resource)]
pub struct Sim(pub SimHandle);

#[derive(Resource)]
pub struct TrackRes(pub Arc<Track>);

/// The most recent state, copied out of the sim thread.
#[derive(Resource)]
pub struct Latest {
    pub car: CarSnapshot,
    pub control: SimControl,
    pub bridge: BridgeStatus,
    pub events_dropped: u64,
    /// Smoothed fraction of time the bus is busy.
    pub bus_load: f64,
    /// Smoothed frames per simulated second.
    pub frame_rate: f64,
}

/// What the player's tap has recorded.
#[derive(Resource)]
pub struct Capture {
    pub log: CanLog,
    pub ids: IdTable,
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
            control: SimControl::default(),
            bridge: BridgeStatus::Disabled,
            events_dropped: 0,
            bus_load: 0.0,
            frame_rate: 0.0,
        })
        .insert_resource(Capture { log: CanLog::new(LOG_CAPACITY), ids: IdTable::default() })
        .configure_sets(Update, (FrameSet::Pull, FrameSet::Apply).chain())
        .add_systems(Update, pull.in_set(FrameSet::Pull));
    }
}

fn pull(sim: Res<Sim>, mut latest: ResMut<Latest>, mut capture: ResMut<Capture>) {
    let (car, control, bridge, events, dropped) = {
        let mut g = sim.0.lock();
        (g.car.snapshot(), g.control.clone(), g.bridge.clone(), std::mem::take(&mut g.events), g.events_dropped)
    };

    let dt = (car.now - latest.car.now).as_secs_f64();
    if dt > 0.0 {
        let busy = (car.bus_busy.saturating_sub(latest.car.bus_busy)).as_secs_f64();
        let k = (dt / 0.5).min(1.0); // about 0.5 s of smoothing in sim time
        latest.bus_load += (busy / dt - latest.bus_load) * k;
        latest.frame_rate += (events.len() as f64 / dt - latest.frame_rate) * k;
    }

    for event in &events {
        capture.ids.push(event);
        capture.log.push(*event);
    }
    latest.car = car;
    latest.control = control;
    latest.bridge = bridge;
    latest.events_dropped = dropped;
}
