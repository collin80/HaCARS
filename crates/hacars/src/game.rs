//! Game state: the campaign, the player's progress, the mission being
//! played, and the driver's-seat controls for parked missions.
//!
//! Starting a mission puts a fresh car in the mission's scenario and clears
//! the tap, so every mission begins from the same place.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use bevy::prelude::*;
use bevy_egui::input::EguiWantsInput;
use can_core::CanId;
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DriverInput, GearSelector, TurnStalk, VehicleLayout};
use vehicle_sim::{VehicleOutputs, VehicleState};

use crate::audio::Cue;
use crate::camera::Focus;
use crate::mission::data::{Campaign, Check, Goal, Mission, Tool};
use crate::mission::grade::{self, Verdict};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::saves::{self, Slot};
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::{MissionCar, Scenario, Setup, TRAFFIC};
use crate::sim::world::{CarId, CarSnapshot, World};
use crate::sync::{Capture, FrameSet, Latest, NetRes, OtherTaps, Sim};
use crate::ui::title::{Page, TitleState};

pub struct GamePlugin {
    pub seed: u64,
    /// Cars in missions besides the player's, and in the sandbox.
    pub traffic: usize,
    pub free_traffic: usize,
    /// The player's car in the sandbox.
    pub car: MissionCar,
    /// The city that has been built already.
    pub city: u64,
    /// The save to go straight into. Without one, the game starts at the title screen.
    pub save: Option<(Slot, Progress)>,
    /// Something the player should know right away.
    pub notice: Option<String>,
}

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        let campaign = Campaign::load().unwrap_or_else(|e| panic!("built-in missions are broken: {e}"));
        let (slot, progress) = self.save.clone().unzip();
        let progress = progress.unwrap_or_default();
        let start = match std::env::var("HACARS_MISSION") {
            _ if slot.is_none() => Start::Title(Page::Main),
            Ok(id) if campaign.mission(&id).is_some() => Start::Mission(id),
            _ => Start::Sandbox,
        };
        app.insert_resource(Game {
            campaign,
            progress,
            slot,
            at_title: matches!(start, Start::Title(_)),
            show_menu: false,
            layout: kestrel_sparrow(),
            vin: String::new(),
            network_key: [0; 16],
            target: None,
            roster: Vec::new(),
            flees_at: None,
            active: None,
            seed: self.seed,
            traffic: self.traffic,
            free_traffic: self.free_traffic,
            car: self.car,
            city: self.city,
            built_city: self.city,
            pending: Some(start),
            show_missions: false,
            show_codex: false,
            show_story: false,
            show_ending: false,
            codex_selected: None,
            notice: self.notice.clone(),
            cues: Vec::new(),
        })
        .insert_resource(DriverSeat::default())
        .add_systems(
            Update,
            (
                start_pending.in_set(FrameSet::Start),
                (tick_goals, (driver_keys, push_driver_input).chain()).in_set(FrameSet::Apply),
            ),
        );
    }
}

/// What to load next.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    /// The title screen: the city, with nothing tapped. The save that was played is
    /// closed, except on the page where its missions are chosen.
    Title(Page),
    Mission(String),
    /// Driving around with every tool, no objectives.
    Sandbox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Intrusion detection raised an alert in a mission that must stay quiet.
    Noticed,
    /// The getaway car reached the expressway.
    Escaped,
}

/// What the live objectives look at.
pub struct Scene<'a> {
    pub outputs: &'a VehicleOutputs,
    /// What the viewed car is really doing.
    pub state: Option<&'a VehicleState>,
    /// The car's intrusion detection has raised an alert.
    pub alerted: bool,
    /// The viewed car is the one the mission is about.
    pub on_target: bool,
    pub escaped: bool,
    /// The car is refusing forgeries that it would have believed before its key was changed.
    pub outdated: bool,
    /// Both ways to read the network key were refused when last tried.
    pub key_refused: bool,
    /// An ECU has installed a software update.
    pub updated: bool,
}

/// How long a refused forgery counts as "now".
const OUTDATED_FOR: Duration = Duration::from_millis(250);

/// Where the player is in one mission.
#[derive(Clone, Debug)]
pub struct ActiveMission {
    pub id: String,
    pub done: Vec<bool>,
    /// What the player typed for each objective.
    pub answers: Vec<String>,
    pub feedback: Vec<Option<String>>,
    /// Hints revealed per objective.
    pub hints: Vec<usize>,
    /// Seconds a `Cause` or `Resist` objective has been held so far.
    pub held: Vec<f32>,
    pub finished: bool,
    pub show_debrief: bool,
    /// Set when the mission can't be finished any more. Only a restart helps.
    pub failed: Option<Failure>,
    /// Whether the doors have been locked yet. Unlocking only counts after that.
    pub seen_locked: bool,
}

#[derive(Resource)]
pub struct Game {
    pub campaign: Campaign,
    pub progress: Progress,
    /// Where `progress` is saved. `None` on the title screen.
    pub slot: Option<Slot>,
    pub at_title: bool,
    /// The pause menu.
    pub show_menu: bool,
    /// The true layout of the car, for grading. Never shown before a debrief.
    pub layout: VehicleLayout,
    /// Its VIN, likewise.
    pub vin: String,
    /// Its network key, for grading a key-read objective. Never shown.
    pub network_key: [u8; 16],
    /// The car a fleet mission is about.
    pub target: Option<CarId>,
    /// The cars a fleet mission lists for the player.
    pub roster: Vec<CarId>,
    /// When the getaway car makes for the expressway.
    pub flees_at: Option<can_core::SimTime>,
    /// `None` in the sandbox.
    pub active: Option<ActiveMission>,
    pub seed: u64,
    /// Cars in missions besides the player's, and in the sandbox.
    pub traffic: usize,
    pub free_traffic: usize,
    /// The player's car in the sandbox.
    pub car: MissionCar,
    /// Which generated city to play in, from the next start on.
    pub city: u64,
    /// The one that's there now.
    built_city: u64,
    pub pending: Option<Start>,
    pub show_missions: bool,
    pub show_codex: bool,
    /// The story so far.
    pub show_story: bool,
    pub show_ending: bool,
    pub codex_selected: Option<String>,
    /// A short message for the player (saves, exports, errors).
    pub notice: Option<String>,
    /// What the player should hear, until `audio.rs` plays it.
    pub cues: Vec<Cue>,
}

impl Game {
    pub fn mission(&self) -> Option<&Mission> {
        self.active.as_ref().and_then(|a| self.campaign.mission(&a.id)).map(|(_, m)| m)
    }

    /// Whether no mission is being played: every tool, any car, no objectives.
    pub fn sandbox(&self) -> bool {
        self.active.is_none()
    }

    pub fn tools(&self) -> BTreeSet<Tool> {
        if self.sandbox() {
            return Tool::ALL.into_iter().collect();
        }
        self.progress.tools(&self.campaign, self.active.as_ref().map(|a| a.id.as_str()))
    }

    /// Whether the player has Kestrel's update for the Lanner's cluster: in the
    /// mission it's for, and in the sandbox with that car.
    pub fn has_cluster_update(&self) -> bool {
        match self.mission() {
            Some(m) => m.objectives.iter().any(|o| o.check == Check::InstallUpdate),
            None => self.car == MissionCar::Lanner,
        }
    }

    /// Codex entries from finished missions and the current one (all of them in the sandbox).
    pub fn codex_unlocked(&self) -> Vec<&crate::mission::data::CodexEntry> {
        let current = self.active.as_ref().map(|a| a.id.as_str());
        let open: BTreeSet<&str> = self
            .campaign
            .missions()
            .flat_map(|(_, m)| {
                let done = self.progress.completed.contains(&m.id);
                let before = m.codex.iter().filter(move |_| done || Some(m.id.as_str()) == current);
                before.chain(m.codex_after.iter().filter(move |_| done))
            })
            .map(String::as_str)
            .collect();
        self.campaign.codex.iter().filter(|e| self.sandbox() || open.contains(e.id.as_str())).collect()
    }

    /// Switches to a save and starts something in it.
    pub fn open(&mut self, slot: Slot, progress: Progress, start: Start) {
        self.progress = Progress { played: saves::now(), ..progress }.with_makes();
        self.slot = Some(slot);
        self.city = self.progress.city.unwrap_or(1);
        self.pending = Some(start);
        self.save();
    }

    pub fn close(&mut self) {
        (self.slot, self.progress) = (None, Progress::default());
    }

    /// Goes on with a save's campaign: its next mission, or the choice of one.
    pub fn resume(&mut self, slot: Slot, progress: Progress) {
        let start = progress.next_up(&self.campaign).map_or(Start::Title(Page::Missions), Start::Mission);
        self.open(slot, progress, start);
    }

    pub fn save(&mut self) {
        let Some(slot) = self.slot else { return };
        if let Err(e) = saves::dir().and_then(|dir| saves::write(&dir, slot, &self.progress)) {
            self.notice = Some(format!("Couldn't save progress: {e}"));
        }
    }

    /// Answers a question the story asked.
    pub fn decide(&mut self, choice: String, option: String) {
        self.progress.choices.insert(choice, option);
        self.save();
    }

    /// Whether the campaign's last mission is done.
    pub fn ended(&self) -> bool {
        self.campaign.missions().last().is_some_and(|(_, m)| self.progress.completed.contains(&m.id))
    }

    /// Starts the campaign over, unless the old save can't be kept.
    pub fn reset_progress(&mut self, signals: bool) {
        let Some(slot) = self.slot else { return };
        match saves::dir().and_then(|dir| saves::back_up(&dir, slot)) {
            Err(e) => self.notice = Some(format!("Nothing was reset, because backing up your save failed: {e}")),
            Ok(copy) => {
                self.notice = copy.map(|c| format!("Progress reset. Your old save is now {}", c.display()));
                self.progress.reset(signals);
                self.pending = Some(Start::Title(Page::Missions));
                self.save();
            }
        }
    }

    /// Reveals the next hint for objective `i`.
    pub fn reveal_hint(&mut self, i: usize) {
        let Some(active) = &mut self.active else { return };
        active.hints[i] += 1;
        *self.progress.hints_used.entry(active.id.clone()).or_default() += 1;
        self.save();
    }

    /// Grades objective `i` with what the player has typed or built.
    pub fn check(
        &mut self,
        i: usize,
        signal: &PlayerSignal,
        latest_frame: impl Fn(CanId) -> Option<can_core::CanFrame>,
    ) {
        let Some(mission) = self.mission().cloned() else { return };
        let Some(active) = &self.active else { return };
        let answer = &active.answers[i];
        let verdict = match &mission.objectives[i].check {
            Check::FindId(ids) => grade::grade_id(ids, answer),
            Check::Number { answer: a, tolerance } => grade::grade_number(*a, *tolerance, answer),
            Check::FindSignal(names) => {
                let sems: Vec<_> = names.iter().filter_map(|n| crate::mission::data::semantic(n)).collect();
                grade::grade_signal(&self.layout, &sems, signal)
            }
            Check::ReadValue { signal: name, tolerance } => match crate::mission::data::semantic(name) {
                Some(sem) => grade::grade_reading(&self.layout, sem, latest_frame, *tolerance, answer),
                None => Verdict::Wrong("This objective is broken.".into()),
            },
            Check::IdSet(ids) => grade::grade_id_set(ids, answer),
            Check::Text(answers) => grade::grade_text(answers, answer),
            Check::Vin => grade::grade_text(&[&self.vin], answer),
            Check::ReadKey => grade::grade_key(&self.network_key, answer),
            Check::PickTap | Check::PickCar => return, // see report()
            Check::FlipBits(_) => return,              // checked live by the lesson widget
            Check::Cause { .. } | Check::Resist { .. } => return, // checked live by tick_goals
            Check::KeyReadRefused | Check::InstallUpdate => return, // likewise
        };
        let correct = verdict == Verdict::Correct;
        if correct && matches!(mission.objectives[i].check, Check::FindSignal(_)) {
            self.remember_signal(signal, &self.layout.make.clone());
        }
        self.record(i, verdict);
    }

    /// Grades "this is the car": `car` is the viewed tap's or the selected one.
    pub fn report(&mut self, i: usize, car: Option<CarId>, tapped: bool) {
        let Some(check) = self.mission().map(|m| m.objectives[i].check.clone()) else { return };
        let wrong = |why: &str| Verdict::Wrong(why.into());
        let verdict = match (car, check) {
            (None, _) => wrong("Select a car first."),
            (Some(_), Check::PickCar) if !tapped => wrong("You haven't tapped that car, so how would you know?"),
            (Some(id), _) if Some(id) == self.target => Verdict::Correct,
            (_, Check::PickTap) => wrong("No, that tap is on another car. Compare them when the blue sedan brakes."),
            _ => wrong("No, not that one. Read its value again, then try the next."),
        };
        self.record(i, verdict);
    }

    /// Whether the player may tap cars of their own choosing.
    pub fn can_tap(&self) -> bool {
        self.mission().is_none_or(|m| m.fleet.is_some_and(|f| f.free_taps()))
    }

    /// Marks objective `i` right or wrong, finishing the mission when all are right.
    pub fn record(&mut self, i: usize, verdict: Verdict) {
        let Some(active) = &mut self.active else { return };
        if active.failed.is_some() {
            return; // only a restart helps
        }
        match verdict {
            Verdict::Correct => {
                if !std::mem::replace(&mut active.done[i], true) {
                    self.cues.push(Cue::Solved);
                }
                active.feedback[i] = None;
            }
            Verdict::Wrong(why) => {
                active.feedback[i] = Some(why);
                self.cues.push(Cue::Wrong);
            }
        }
        if !active.finished && active.done.iter().all(|&d| d) {
            active.finished = true;
            active.show_debrief = true;
            self.cues.push(Cue::Finished);
            let id = active.id.clone();
            // Whoever plays it again may decide again.
            let choice = self.campaign.mission(&id).and_then(|(_, m)| m.choice.as_ref());
            if let Some(choice) = choice {
                self.progress.choices.remove(&choice.id);
            }
            self.progress.completed.insert(id);
            self.save();
        }
    }

    /// Advances every `Cause` and `Resist` objective: grows its held timer while
    /// the car does what's asked, shrinks it otherwise, and marks it done once
    /// held long enough.
    pub fn tick_goals(&mut self, scene: &Scene, dt: f32) {
        let out = scene.outputs;
        let Some(mission) = self.mission().cloned() else { return };
        let Some(active) = self.active.as_mut() else { return };
        let had_failed = active.failed.is_some();
        if mission.quiet && scene.alerted && !active.finished {
            active.failed = Some(Failure::Noticed);
        }
        if scene.escaped && !active.finished {
            active.failed = Some(Failure::Escaped);
        }
        if active.failed.is_some() {
            if !had_failed {
                self.cues.push(Cue::Failed);
            }
            return;
        }
        active.seen_locked |= out.doors_locked;
        let mut newly_done = Vec::new();
        // With an update to install, the test that counts is the one after it.
        let update_due =
            mission.objectives.iter().zip(&active.done).any(|(o, done)| o.check == Check::InstallUpdate && !done);
        for (i, objective) in mission.objectives.iter().enumerate() {
            let (goal, hold, resist) = match &objective.check {
                Check::Cause { goal, hold } => (goal, hold, false),
                Check::Resist { goal, hold } => (goal, hold, true),
                Check::KeyReadRefused => {
                    if scene.key_refused && scene.on_target && !update_due {
                        newly_done.push(i);
                    }
                    continue;
                }
                Check::InstallUpdate => {
                    if scene.updated && scene.on_target {
                        newly_done.push(i);
                    }
                    continue;
                }
                _ => continue,
            };
            if active.done[i] {
                continue;
            }
            // Decay rather than hard-reset: injected frames compete with the
            // real ECU's, so the effect flickers. The player has to *dominate*
            // the bus (meet the goal more than half the time), not hold a
            // perfect signal.
            let hold = *hold as f32;
            let met = goal.met(out)
                && !scene.state.is_some_and(|s| goal.genuine(s))
                && (*goal != Goal::DoorsUnlocked || active.seen_locked);
            if resist {
                // One success is all an attacker needs, so this starts over.
                active.held[i] = if met {
                    0.0
                } else if scene.outdated && scene.on_target {
                    (active.held[i] + dt).min(hold)
                } else {
                    (active.held[i] - dt).max(0.0)
                };
                if active.held[i] >= hold {
                    newly_done.push(i);
                }
                continue;
            }
            if met && !scene.on_target && *goal == Goal::Hazards {
                active.feedback[i] = Some("That car is flashing, but it's not the one you're after.".into());
            }
            if met && scene.on_target {
                active.held[i] = (active.held[i] + dt).min(hold);
                if active.held[i] >= hold {
                    newly_done.push(i);
                }
            } else {
                active.held[i] = (active.held[i] - dt).max(0.0);
            }
        }
        for i in newly_done {
            self.record(i, Verdict::Correct);
        }
    }

    /// Adds a signal to the player's database for cars of `make`.
    pub fn remember_signal(&mut self, signal: &PlayerSignal, make: &str) {
        self.progress.remember_signal(PlayerSignal { make: make.into(), ..signal.clone() });
        self.save();
    }

    /// The mission after the current one, if it's unlocked.
    pub fn next_mission(&self) -> Option<String> {
        let current = self.active.as_ref()?.id.as_str();
        let ids: Vec<&str> = self.campaign.missions().map(|(_, m)| m.id.as_str()).collect();
        let next = ids.iter().position(|&id| id == current).and_then(|i| ids.get(i + 1))?;
        self.progress.is_unlocked(&self.campaign, next).then(|| next.to_string())
    }
}

/// Advances live "make the car do X" objectives from the car's outputs.
fn tick_goals(mut game: ResMut<Game>, latest: Res<Latest>, time: Res<Time>) {
    if latest.control.paused {
        return;
    }
    let alerted = latest.car.alerts.as_ref().is_some_and(|a| !a.is_empty());
    let scene = Scene {
        outputs: &latest.car.outputs,
        state: latest.car.state.as_ref(),
        alerted,
        on_target: game.target.is_none() || game.target == latest.active,
        escaped: latest.escaped,
        outdated: latest.car.stats.last_outdated.is_some_and(|t| latest.car.now - t < OUTDATED_FOR),
        key_refused: latest.car.stats.key_refusals.by_data_id && latest.car.stats.key_refusals.by_address,
        updated: latest.car.stats.updates_installed > 0,
    };
    // The player can give the car a new key, and that's then the right answer.
    if scene.on_target
        && let Some(key) = latest.car.network_key
    {
        game.network_key = key;
    }
    game.tick_goals(&scene, time.delta_secs());
}

/// The player's controls, for missions where they sit in the parked car.
#[derive(Resource, Default)]
pub struct DriverSeat {
    pub input: DriverInput,
    /// Set by the UI each frame while its Brake / Throttle buttons are held.
    pub ui_brake: bool,
    pub ui_throttle: bool,
    sent: Option<DriverInput>,
}

/// Pedals move at this rate (full travel per second) rather than jumping,
/// so their signals ramp the way a real foot makes them.
const PEDAL_RATE: f64 = 2.5;
const STEER_RATE_DEG: f64 = 240.0;
const MAX_STEER_DEG: f64 = 540.0;

fn driver_keys(
    keys: Res<ButtonInput<KeyCode>>,
    egui: Res<EguiWantsInput>,
    time: Res<Time>,
    latest: Res<Latest>,
    mut seat: ResMut<DriverSeat>,
) {
    if !latest.car.player_driving {
        return;
    }
    let typing = egui.wants_keyboard_input();
    let held = |k: KeyCode| !typing && keys.pressed(k);
    let tapped = |k: KeyCode| !typing && keys.just_pressed(k);
    let dt = time.delta_secs_f64();
    let seat = &mut *seat;
    let input = &mut seat.input;

    let ramp = |v: &mut f64, on: bool| *v = (*v + if on { PEDAL_RATE } else { -PEDAL_RATE * 2.0 } * dt).clamp(0.0, 1.0);
    ramp(&mut input.brake, held(KeyCode::ArrowDown) || seat.ui_brake);
    ramp(&mut input.throttle, held(KeyCode::ArrowUp) || seat.ui_throttle);
    if held(KeyCode::ArrowLeft) {
        input.steering_deg += STEER_RATE_DEG * dt;
    }
    if held(KeyCode::ArrowRight) {
        input.steering_deg -= STEER_RATE_DEG * dt;
    }
    input.steering_deg = input.steering_deg.clamp(-MAX_STEER_DEG, MAX_STEER_DEG);

    if tapped(KeyCode::KeyH) {
        input.headlight_switch = !input.headlight_switch;
    }
    for (key, selector) in [
        (KeyCode::KeyP, GearSelector::Park),
        (KeyCode::KeyR, GearSelector::Reverse),
        (KeyCode::KeyN, GearSelector::Neutral),
        (KeyCode::KeyD, GearSelector::Drive),
    ] {
        if tapped(key) {
            input.selector = selector;
        }
    }
    for (key, stalk) in [(KeyCode::KeyQ, TurnStalk::Left), (KeyCode::KeyE, TurnStalk::Right)] {
        if tapped(key) {
            input.turn_stalk = if input.turn_stalk == stalk { TurnStalk::Off } else { stalk };
        }
    }
    if tapped(KeyCode::KeyZ) {
        input.hazard_switch = !input.hazard_switch;
    }
}

fn push_driver_input(sim: Res<Sim>, latest: Res<Latest>, mut seat: ResMut<DriverSeat>) {
    if !latest.car.player_driving || seat.sent.as_ref() == Some(&seat.input) {
        return;
    }
    sim.0.lock().world.set_player_input(seat.input.clone());
    seat.sent = Some(seat.input.clone());
}

/// Loads a mission (or the sandbox): a fresh car, an empty tap.
#[allow(clippy::too_many_arguments)]
pub fn start_pending(
    mut game: ResMut<Game>,
    sim: Res<Sim>,
    mut net: ResMut<NetRes>,
    mut capture: ResMut<Capture>,
    mut others: ResMut<OtherTaps>,
    mut latest: ResMut<Latest>,
    mut seat: ResMut<DriverSeat>,
    mut ui: ResMut<crate::ui::UiState>,
    mut focus: ResMut<Focus>,
    mut notes: ResMut<crate::ui::fleet::TapNotes>,
) {
    let Some(start) = game.pending.take() else { return };
    if game.built_city != game.city {
        // `scene.rs` sees the change and builds the rest of the city.
        net.0 = Arc::new(RoadNetwork::city(game.city));
        game.built_city = game.city;
    }
    let makes_seed = game.progress.makes_seed;
    let (setup, active) = match &start {
        Start::Title(_) => (None, None),
        Start::Sandbox => (
            Some(Setup {
                scenario: Scenario::Driving,
                car: game.car,
                traffic: game.free_traffic,
                makes_seed,
                ..Default::default()
            }),
            None,
        ),
        Start::Mission(id) => {
            let Some((_, m)) = game.campaign.mission(id) else { return };
            let n = m.objectives.len();
            let active = ActiveMission {
                id: id.clone(),
                done: vec![false; n],
                answers: vec![String::new(); n],
                feedback: vec![None; n],
                hints: vec![0; n],
                held: vec![0.0; n],
                finished: false,
                show_debrief: false,
                failed: None,
                seen_locked: false,
            };
            (Some(m.setup(game.traffic, makes_seed)), Some(active))
        }
    };
    let mut world = match setup {
        Some(setup) => setup.build(&net.0, game.seed),
        None => World::new(Arc::clone(&net.0), game.seed, TRAFFIC),
    };
    if game.at_title {
        ui.settings.open = false;
    }
    game.at_title = matches!(start, Start::Title(_));
    if !game.at_title {
        game.seed = game.seed.wrapping_add(1);
    }
    if active.is_none() {
        world.unlock_all(); // sandbox: the red hatchback is just a car
    }
    game.target = world.target();
    game.roster = world.roster().to_vec();
    game.flees_at = world.flees_at();
    let graded = game.target.and_then(|id| world.car(id)?.full()).or(world.active_full());
    if let Some(full) = graded {
        game.layout = full.vehicle.layout().clone();
        game.vin = full.vehicle.vin().to_string();
        game.network_key = full.vehicle.network_key();
    }
    let world_is_untapped = world.active().is_none();
    sim.0.restart(world);
    // What the old car did mustn't count for the new mission.
    latest.car = CarSnapshot::default();
    latest.escaped = false;
    latest.taps.clear(); // or the old ones would use up the first tap names
    *capture = Capture::default();
    others.0.clear();
    *focus = Focus::default();
    if world_is_untapped {
        // Nothing to follow yet: look at the first car on the list.
        focus.selected = game.roster.first().copied();
    }
    notes.reset();
    *seat = DriverSeat::default();
    ui.on_new_mission();
    game.active = active;
    game.show_menu = false;
    game.show_missions = false;
    if let Start::Title(page) = start {
        ui.title = TitleState::on(page, game.slot);
        if page != Page::Missions {
            game.close();
        }
        // Nothing of one save may show up in the next.
        (game.show_codex, game.show_story, game.show_ending) = (false, false, false);
        ui.leave_save();
        let mut g = sim.0.lock();
        (g.control.paused, g.control.speed) = (false, 1.0);
        return;
    }
    if let Start::Mission(id) = &start {
        game.progress.mission = Some(id.clone());
        game.progress.welcomed = true;
        game.save();
    }
    // Land on a tool the mission has.
    let tools = game.tools();
    if !tools.contains(&ui.tab.tool()) {
        ui.tab = crate::ui::Tab::Ids;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene(outputs: &VehicleOutputs) -> Scene<'_> {
        Scene {
            outputs,
            state: None,
            alerted: false,
            on_target: true,
            escaped: false,
            outdated: false,
            key_refused: false,
            updated: false,
        }
    }

    fn playing(id: &str) -> Game {
        let mut game = quiet_game();
        game.active.as_mut().unwrap().id = id.into();
        game
    }

    #[test]
    fn some_codex_entries_wait_for_the_end() {
        let mut game = playing("a4-mixed");
        let open = |game: &Game, id: &str| game.codex_unlocked().iter().any(|e| e.id == id);
        assert!(open(&game, "makes") && !open(&game, "disclosure"));
        game.progress.completed.insert("a4-mixed".into());
        assert!(open(&game, "disclosure"));
    }

    /// A game in the middle of "Quiet please". (It has no slot, so nothing is saved.)
    fn quiet_game() -> Game {
        Game {
            campaign: Campaign::load().unwrap(),
            progress: Progress::default(),
            slot: None,
            at_title: false,
            show_menu: false,
            layout: kestrel_sparrow(),
            vin: String::new(),
            network_key: [0; 16],
            target: None,
            roster: Vec::new(),
            flees_at: None,
            active: Some(ActiveMission {
                id: "a3-quiet".into(),
                done: vec![false; 2],
                answers: vec![String::new(); 2],
                feedback: vec![None; 2],
                hints: vec![0; 2],
                held: vec![0.0; 2],
                finished: false,
                show_debrief: false,
                failed: None,
                seen_locked: false,
            }),
            seed: 1,
            traffic: 0,
            free_traffic: 0,
            car: MissionCar::default(),
            city: 1,
            built_city: 1,
            pending: None,
            show_missions: false,
            show_codex: false,
            show_story: false,
            show_ending: false,
            codex_selected: None,
            notice: None,
            cues: Vec::new(),
        }
    }

    #[test]
    fn unlocking_counts_only_after_the_doors_have_locked() {
        let mut game = quiet_game();
        let held = |g: &Game| g.active.as_ref().unwrap().held[1];
        let locked = |doors_locked| VehicleOutputs { doors_locked, ..Default::default() };
        game.tick_goals(&scene(&locked(false)), 0.5);
        assert_eq!(held(&game), 0.0, "a car that hasn't locked its doors yet isn't a success");
        game.tick_goals(&scene(&locked(true)), 0.5);
        game.tick_goals(&scene(&locked(false)), 0.5);
        assert_eq!(held(&game), 0.5);
    }

    #[test]
    fn an_alert_ends_a_quiet_mission() {
        let mut game = quiet_game();
        game.tick_goals(&Scene { alerted: true, ..scene(&VehicleOutputs::default()) }, 0.1);
        // Going quiet again afterwards doesn't help, nor do right answers.
        game.tick_goals(&scene(&VehicleOutputs::default()), 0.1);
        game.record(0, Verdict::Correct);
        let active = game.active.as_ref().unwrap();
        assert!(active.failed == Some(Failure::Noticed) && !active.done[0]);
        assert_eq!(game.cues, [Cue::Failed], "heard once");
    }

    #[test]
    fn a_right_answer_is_heard_once() {
        let mut game = playing("a5-new-locks");
        game.record(0, Verdict::Wrong("no".into()));
        game.record(0, Verdict::Correct);
        game.record(0, Verdict::Correct);
        assert_eq!(game.cues, [Cue::Wrong, Cue::Solved]);
    }

    /// Only a forgery that the old key would have got through counts, and the car
    /// mustn't believe it even once.
    #[test]
    fn resisting_takes_an_attack_that_used_to_work() {
        let mut game = playing("a5-new-locks");
        let held = |g: &Game| g.active.as_ref().unwrap().held[1];
        let showing = |cluster_speed_kph| VehicleOutputs { cluster_speed_kph, ..Default::default() };
        let (calm, fooled) = (showing(0.0), showing(220.0));
        game.tick_goals(&scene(&calm), 1.0);
        assert_eq!(held(&game), 0.0, "no attack, no proof");
        game.tick_goals(&Scene { outdated: true, ..scene(&calm) }, 1.0);
        assert_eq!(held(&game), 1.0);
        game.tick_goals(&Scene { outdated: true, ..scene(&fooled) }, 0.1);
        assert_eq!(held(&game), 0.0, "it was believed");
        game.tick_goals(&Scene { outdated: true, ..scene(&calm) }, 10.0);
        assert!(game.active.as_ref().unwrap().done[1]);
    }

    #[test]
    fn the_key_has_to_be_refused_not_just_unread() {
        let mut game = playing("a5-shut-the-hatch");
        let calm = VehicleOutputs::default();
        game.tick_goals(&scene(&calm), 1.0);
        assert!(!game.active.as_ref().unwrap().done[1]);
        game.tick_goals(&Scene { key_refused: true, ..scene(&calm) }, 0.1);
        assert_eq!(game.active.as_ref().unwrap().done, [false, true]);
    }

    #[test]
    fn the_update_comes_before_its_test() {
        let mut game = playing("a5-signed-off");
        let active = game.active.as_mut().unwrap();
        (active.done, active.held) = (vec![false; 4], vec![0.0; 4]);
        active.feedback = vec![None; 4];
        assert!(game.has_cluster_update());
        let calm = VehicleOutputs::default();
        // Closing the setting gets the key refused too, but that isn't what's asked here.
        game.tick_goals(&Scene { key_refused: true, ..scene(&calm) }, 0.1);
        assert_eq!(game.active.as_ref().unwrap().done, [false; 4]);
        game.tick_goals(&Scene { updated: true, ..scene(&calm) }, 0.1);
        game.tick_goals(&Scene { updated: true, key_refused: true, ..scene(&calm) }, 0.1);
        assert_eq!(game.active.as_ref().unwrap().done, [false, true, true, false]);
        assert!(!playing("a5-shut-the-hatch").has_cluster_update());
    }

    /// The choice is heard in later lines, and the ending stays the same.
    #[test]
    fn a_choice_changes_what_people_say() {
        let mut game = playing("a5-signed-off");
        let outro = game.mission().unwrap().outro.clone();
        let heard = |game: &Game| -> Vec<String> {
            outro.iter().filter(|l| game.progress.hears(l)).map(|l| l.text.clone()).collect()
        };
        let undecided = heard(&game);
        game.progress.choices.insert("hilda".into(), "waited".into());
        let waited = heard(&game);
        game.progress.choices.insert("hilda".into(), "told-brandt".into());
        let told = heard(&game);
        assert!(undecided != waited && waited != told && told != undecided);
        assert_eq!((undecided.len(), waited.len()), (told.len(), told.len()));
        assert_eq!(undecided.last(), waited.last(), "John resigns either way");
        assert!(!game.ended());
        game.progress.completed.insert("a5-signed-off".into());
        assert!(game.ended());
    }

    #[test]
    fn the_drivers_own_indicator_is_no_hack() {
        let mut game = playing("a2-blink");
        let out = VehicleOutputs { left_blinking: true, ..Default::default() };
        let stalk = VehicleState { turn_stalk: vehicle_sim::TurnStalk::Left, ..VehicleState::parked(0.0) };
        game.tick_goals(&Scene { state: Some(&stalk), ..scene(&out) }, 0.5);
        assert_eq!(game.active.as_ref().unwrap().held[0], 0.0);
        game.tick_goals(&Scene { state: Some(&VehicleState::parked(0.0)), ..scene(&out) }, 0.5);
        assert_eq!(game.active.as_ref().unwrap().held[0], 0.5);
    }

    #[test]
    fn the_getaway_needs_the_right_car_in_time() {
        let mut game = playing("a4-getaway");
        let out = VehicleOutputs { left_blinking: true, right_blinking: true, ..Default::default() };
        game.tick_goals(&Scene { on_target: false, ..scene(&out) }, 0.5);
        let active = game.active.as_ref().unwrap();
        assert!(active.held[0] == 0.0 && active.feedback[0].is_some());
        game.tick_goals(&scene(&out), 0.5);
        assert_eq!(game.active.as_ref().unwrap().held[0], 0.5);
        game.tick_goals(&Scene { escaped: true, ..scene(&out) }, 0.5);
        assert_eq!(game.active.as_ref().unwrap().failed, Some(Failure::Escaped));
    }

    #[test]
    fn reports_need_the_right_car_and_proof() {
        let mut game = playing("a4-odometer");
        game.active.as_mut().unwrap().done = vec![false; 2]; // so that nothing is saved
        game.target = Some(7);
        for (car, tapped) in [(None, false), (Some(3), true), (Some(7), false)] {
            game.report(0, car, tapped);
            assert!(!game.active.as_ref().unwrap().done[0], "{car:?}");
        }
        game.report(0, Some(7), true);
        assert!(game.active.as_ref().unwrap().done[0]);
    }
}
