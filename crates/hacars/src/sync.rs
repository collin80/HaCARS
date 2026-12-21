//! Pulls the latest state and bus traffic from the sim thread once per frame.
//!
//! Every bus of every tapped car keeps its own capture. The one being viewed is the [`Capture`]
//! resource the tools work on; the others wait in [`OtherTaps`], still
//! recording, until the player switches to them.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use can_core::{BusEvent, BusId, SimTime};
use hacars_world::event::{EventInfo, Rank};
use hacars_world::heist::HeistInfo;
use hacars_world::link::{
    BridgeStatus, ClientId, ClientInfo, Link, LinkStatus, News, Notebook, Play, Seat, TapInfo, Update as SimUpdate,
};
use hacars_world::session::{MissionState, SimControl};

use vehicle_sim::dynamics::VehicleParams;

use crate::camera::Focus;
use crate::programs::Programs;
use crate::sim::autopilot::STEERING_RATIO;
use crate::sim::cities::City;
use crate::sim::roads::RoadNetwork;
use crate::sim::tester::{Exchange, Target};
use crate::sim::traffic::{BusMeter, CanLog, Diff, HISTORY, IdTable};
use crate::sim::transmit::TxJobView;
use crate::sim::world::{CarId, CarSnapshot, CarView, EngineView};

/// Frames kept in the raw log.
pub const LOG_CAPACITY: usize = 50_000;
/// How often the rates on screen change, in real seconds.
const RATE_REFRESH_SECS: f32 = 0.5;

/// The session being played, wherever it runs.
#[derive(Resource)]
pub struct Sim(pub Box<dyn Link>);

#[derive(Resource)]
pub struct NetRes(pub Arc<RoadNetwork>);

/// The most recent state, as the session told it.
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
    /// The cars a fleet mission lists for the player.
    pub roster: Vec<CarId>,
    /// When the getaway car makes for the expressway.
    pub flees_at: Option<SimTime>,
    /// How far the mission is, and what has happened in it. `game.rs` takes both.
    pub mission: Option<MissionState>,
    pub news: Vec<News>,
    /// The save and the tap notes, if they have changed. `game.rs` takes this too.
    pub notebook: Option<Box<Notebook>>,
    /// How it stands in a heist.
    pub heist: Option<HeistInfo>,
    /// The competition this is part of.
    pub event: Option<EventInfo>,
    pub ranking: Vec<Rank>,
    /// Everyone connected to the session, and which of them this is.
    pub clients: Vec<ClientInfo>,
    pub you: ClientId,
    pub seat: Option<Seat>,
    /// What's being played and in which city.
    pub play: Play,
    pub city: City,
    /// Where the session is.
    pub link: LinkStatus,
    /// Which game this is (see [`SimUpdate::run`]), and as which client.
    run: Option<(u32, ClientId)>,
    /// It has just become another one. `game.rs` takes this.
    pub entered: bool,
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

/// How the car is that the player has their hands on.
#[derive(Clone, Copy, Debug)]
pub struct Hands {
    pub speed_kph: f64,
    pub steering_deg: f64,
    /// How far the brake pedal can go before the wheels lock.
    pub firmest_brake: f64,
    pub engine_on: bool,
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
    /// The next update is from another session.
    pub fn forget(&mut self) {
        self.run = None;
    }

    /// The car and the bus being viewed.
    pub fn viewed(&self) -> Option<(CarId, BusId)> {
        self.active.map(|id| (id, self.car.bus))
    }

    /// The others in the team.
    pub fn teammates(&self) -> impl Iterator<Item = &ClientInfo> {
        self.clients.iter().filter(|c| c.id != self.you)
    }

    /// Whether we're the one in the driver's seat.
    pub fn driving(&self) -> bool {
        self.seat.as_ref().is_some_and(|s| s.driver == Some(self.you))
    }

    /// Which game this is, counted by the session.
    pub fn run(&self) -> Option<u32> {
        self.run.map(|(run, _)| run)
    }

    /// The car the player can drive now. That's the one in the console, except in a heist: there
    /// one drives whatever one sits in, and listens to another car meanwhile.
    pub fn hands(&self) -> Option<Hands> {
        if self.car.player_driving {
            return Some(Hands {
                speed_kph: self.car.speed_kph,
                steering_deg: self.car.state.as_ref().map_or(0.0, |s| s.steering_deg),
                firmest_brake: self.car.firmest_brake.unwrap_or(1.0),
                engine_on: self.car.outputs.engine_running,
            });
        }
        let seat = self.seat.as_ref().filter(|_| self.heist.is_some() && self.driving())?;
        let car = self.view(seat.car)?;
        Some(Hands {
            speed_kph: car.speed_kph,
            steering_deg: car.road_wheel_angle.to_degrees() * STEERING_RATIO,
            firmest_brake: VehicleParams::default().firmest_brake(),
            engine_on: matches!(car.engine, EngineView::Real { rpm, .. } if rpm > 0.0),
        })
    }

    /// The teammate in the driver's seat, if there's one.
    pub fn other_driver(&self) -> Option<&ClientInfo> {
        let driver = self.seat.as_ref()?.driver?;
        self.teammates().find(|c| c.id == driver)
    }

    /// Whether `id` is tapped, and the player knows which car the tap is on. (An anonymous
    /// tap is on one of several cars, and which one is for them to find out.)
    pub fn known_tap(&self, id: CarId) -> bool {
        self.taps.iter().any(|t| t.id == id && !t.anonymous)
    }

    pub fn view(&self, id: CarId) -> Option<&CarView> {
        self.cars.iter().find(|c| c.id == id)
    }
}

#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum FrameSet {
    /// Get the latest from the session.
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
            roster: Vec::new(),
            flees_at: None,
            mission: None,
            news: Vec::new(),
            notebook: None,
            heist: None,
            event: None,
            ranking: Vec::new(),
            clients: Vec::new(),
            you: ClientId(0),
            seat: None,
            play: Play::Nothing,
            city: 0.into(),
            link: LinkStatus::Local,
            run: None,
            entered: false,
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
pub fn pull(
    sim: Res<Sim>,
    time: Res<Time<Real>>,
    diagnostics: Res<DiagnosticsStore>,
    mut latest: ResMut<Latest>,
    mut capture: ResMut<Capture>,
    mut others: ResMut<OtherTaps>,
    mut focus: ResMut<Focus>,
    mut programs: ResMut<Programs>,
    mut meter: Local<BusMeter>,
    mut next_refresh: Local<f32>,
) {
    let update = sim.0.update();
    let SimUpdate { car, taps, active, events, .. } = update;
    let run = Some((update.run, update.you));
    if run != latest.run {
        (latest.run, latest.entered) = (run, true);
        // What the old cars did mustn't count for the new game.
        (latest.car, latest.active) = (CarSnapshot::default(), None);
        latest.trace.clear();
        latest.news.clear();
        latest.notebook = None;
        *capture = Capture::default();
        others.0.clear();
        programs.abandon();
        *focus = Focus::default();
        if active.is_none() {
            // Nothing to follow yet: look at the first car on the list.
            focus.selected = update.roster.first().copied();
        }
    }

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
    let tapped = programs.place().is_none_or(|(id, _)| taps.iter().any(|t| t.id == id));
    programs.feed(car.now, &events, tapped);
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
    latest.taps = taps;
    latest.active = active;
    latest.cars = update.cars;
    latest.watched = update.watched;
    latest.roster = update.roster;
    latest.flees_at = update.flees_at;
    latest.mission = update.mission;
    latest.heist = update.heist;
    latest.event = update.event;
    if let Some(ranking) = update.ranking {
        latest.ranking = ranking;
    }
    latest.news.extend(update.news);
    if update.notebook.is_some() {
        latest.notebook = update.notebook;
    }
    (latest.clients, latest.you, latest.seat) = (update.clients, update.you, update.seat);
    (latest.play, latest.city, latest.link) = (update.play, update.city, sim.0.status());
    latest.control = update.control;
    latest.bridges = update.bridges;
    latest.events_dropped = update.events_dropped;
    latest.tx_jobs = update.tx_jobs;
    latest.diag_log = update.diag_log;
    latest.keeping_alive = update.keeping_alive;
}
