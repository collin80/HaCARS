//! Game state: the campaign, the player's progress, the mission being
//! played, and the driver's-seat controls for parked missions.
//!
//! Starting a mission puts a fresh car in the mission's scenario and clears
//! the tap, so every mission begins from the same place.

use std::collections::BTreeSet;

use bevy::prelude::*;
use bevy_egui::input::EguiWantsInput;
use can_core::CanId;
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{DriverInput, GearSelector, TurnStalk, VehicleLayout};

use crate::camera::Focus;
use crate::mission::data::{Campaign, Check, Goal, Mission, Tool};
use crate::mission::grade::{self, Verdict};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::sim::scenario::{Scenario, Setup};
use crate::sim::world::CarSnapshot;
use crate::sync::{Capture, FrameSet, Latest, NetRes, OtherTaps, Sim};

pub struct GamePlugin {
    pub seed: u64,
    /// Cars in the world besides the player's.
    pub traffic: usize,
}

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        let campaign = Campaign::load().unwrap_or_else(|e| panic!("built-in missions are broken: {e}"));
        let progress = Progress::load();
        let start = match std::env::var("HACARS_MISSION") {
            Ok(id) if campaign.mission(&id).is_some() => Some(Start::Mission(id)),
            _ => None,
        };
        let welcome = !progress.welcomed && start.is_none();
        app.insert_resource(Game {
            campaign,
            progress,
            layout: kestrel_sparrow(),
            vin: String::new(),
            active: None,
            seed: self.seed,
            traffic: self.traffic,
            pending: start,
            show_missions: welcome,
            show_codex: false,
            codex_selected: None,
            notice: None,
        })
        .insert_resource(DriverSeat::default())
        .add_systems(
            Update,
            (start_pending, tick_goals, (driver_keys, push_driver_input).chain()).in_set(FrameSet::Apply),
        );
    }
}

/// What to load next.
#[derive(Clone, Debug, PartialEq)]
pub enum Start {
    Mission(String),
    /// Driving around with every tool, no objectives.
    FreePlay,
}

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
    /// Seconds a `Cause` objective's goal has been held so far.
    pub held: Vec<f32>,
    pub finished: bool,
    pub show_debrief: bool,
    /// Intrusion detection raised an alert in a mission that must stay quiet.
    pub caught: bool,
    /// Whether the doors have been locked yet. Unlocking only counts after that.
    pub seen_locked: bool,
}

#[derive(Resource)]
pub struct Game {
    pub campaign: Campaign,
    pub progress: Progress,
    /// The true layout of the car, for grading. Never shown before a debrief.
    pub layout: VehicleLayout,
    /// Its VIN, likewise.
    pub vin: String,
    /// `None` in free play.
    pub active: Option<ActiveMission>,
    pub seed: u64,
    pub traffic: usize,
    pub pending: Option<Start>,
    pub show_missions: bool,
    pub show_codex: bool,
    pub codex_selected: Option<String>,
    /// A short message for the player (saves, exports, errors).
    pub notice: Option<String>,
}

impl Game {
    pub fn mission(&self) -> Option<&Mission> {
        self.active.as_ref().and_then(|a| self.campaign.mission(&a.id)).map(|(_, m)| m)
    }

    pub fn free_play(&self) -> bool {
        self.active.is_none()
    }

    pub fn tools(&self) -> BTreeSet<Tool> {
        if self.free_play() {
            return Tool::ALL.into_iter().collect();
        }
        self.progress.tools(&self.campaign, self.active.as_ref().map(|a| a.id.as_str()))
    }

    /// Codex entries from finished missions and the current one (all of them in free play).
    pub fn codex_unlocked(&self) -> Vec<&crate::mission::data::CodexEntry> {
        let current = self.active.as_ref().map(|a| a.id.as_str());
        let open: BTreeSet<&str> = self
            .campaign
            .missions()
            .filter(|(_, m)| self.progress.completed.contains(&m.id) || Some(m.id.as_str()) == current)
            .flat_map(|(_, m)| m.codex.iter().map(String::as_str))
            .collect();
        self.campaign.codex.iter().filter(|e| self.free_play() || open.contains(e.id.as_str())).collect()
    }

    pub fn save(&mut self) {
        if let Err(e) = self.progress.save() {
            self.notice = Some(format!("Couldn't save progress: {e}"));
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
            Check::FlipBits(_) => return,  // checked live by the lesson widget
            Check::Cause { .. } => return, // checked live by tick_goals
        };
        let correct = verdict == Verdict::Correct;
        if correct && matches!(mission.objectives[i].check, Check::FindSignal(_)) {
            self.remember_signal(signal);
        }
        self.record(i, verdict);
    }

    /// Marks objective `i` right or wrong, finishing the mission when all are right.
    pub fn record(&mut self, i: usize, verdict: Verdict) {
        let Some(active) = &mut self.active else { return };
        if active.caught {
            return; // only a restart helps
        }
        match verdict {
            Verdict::Correct => {
                active.done[i] = true;
                active.feedback[i] = None;
            }
            Verdict::Wrong(why) => active.feedback[i] = Some(why),
        }
        if !active.finished && active.done.iter().all(|&d| d) {
            active.finished = true;
            active.show_debrief = true;
            let id = active.id.clone();
            self.progress.completed.insert(id);
            self.save();
        }
    }

    /// Advances every `Cause` objective: grows its held timer while the car
    /// meets the goal, resets it otherwise, and marks it done once held long
    /// enough. Returns the fraction held (0..=1) per objective, for the UI.
    /// `alerted`: whether the car's intrusion detection has raised an alert.
    pub fn tick_goals(&mut self, out: &vehicle_sim::VehicleOutputs, alerted: bool, dt: f32) {
        let Some(mission) = self.mission().cloned() else { return };
        let Some(active) = self.active.as_mut() else { return };
        if mission.quiet && alerted && !active.finished {
            active.caught = true;
        }
        if active.caught {
            return;
        }
        active.seen_locked |= out.doors_locked;
        let mut newly_done = Vec::new();
        for (i, objective) in mission.objectives.iter().enumerate() {
            let Check::Cause { goal, hold } = &objective.check else { continue };
            if active.done[i] {
                continue;
            }
            // Decay rather than hard-reset: injected frames compete with the
            // real ECU's, so the effect flickers. The player has to *dominate*
            // the bus (meet the goal more than half the time), not hold a
            // perfect signal.
            let hold = *hold as f32;
            if goal.met(out) && (*goal != Goal::DoorsUnlocked || active.seen_locked) {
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

    /// Adds a signal to the player's database, replacing one with the same name.
    pub fn remember_signal(&mut self, signal: &PlayerSignal) {
        let signals = &mut self.progress.signals;
        match signals.iter_mut().find(|s| s.name == signal.name) {
            Some(existing) => *existing = signal.clone(),
            None => signals.push(signal.clone()),
        }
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
    game.tick_goals(&latest.car.outputs, alerted, time.delta_secs());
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

/// Loads a mission (or free play): a fresh car, an empty tap.
#[allow(clippy::too_many_arguments)]
fn start_pending(
    mut game: ResMut<Game>,
    sim: Res<Sim>,
    net: Res<NetRes>,
    mut capture: ResMut<Capture>,
    mut others: ResMut<OtherTaps>,
    mut latest: ResMut<Latest>,
    mut seat: ResMut<DriverSeat>,
    mut ui: ResMut<crate::ui::UiState>,
    mut focus: ResMut<Focus>,
    mut notes: ResMut<crate::ui::fleet::TapNotes>,
) {
    let Some(start) = game.pending.take() else { return };
    let (setup, active) = match &start {
        Start::FreePlay => (Setup { scenario: Scenario::Driving, traffic: game.traffic, ..Default::default() }, None),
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
                caught: false,
                seen_locked: false,
            };
            (m.setup(game.traffic), Some(active))
        }
    };
    game.seed = game.seed.wrapping_add(1);
    let mut world = setup.build(&net.0, game.seed);
    if active.is_none() {
        world.unlock_all(); // free play: the red hatchback is just a car
    }
    if let Some(full) = world.active_full() {
        game.layout = full.vehicle.layout().clone();
        game.vin = full.vehicle.vin().to_string();
    }
    sim.0.restart(world);
    // What the old car did mustn't count for the new mission.
    latest.car = CarSnapshot::default();
    *capture = Capture::default();
    others.0.clear();
    *focus = Focus::default();
    notes.reset();
    *seat = DriverSeat::default();
    ui.on_new_mission();
    game.active = active;
    game.show_missions = false;
    if !game.progress.welcomed {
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
    use vehicle_sim::VehicleOutputs;

    use super::*;

    /// A game in the middle of "Quiet please". (Nothing here finishes it, so nothing is saved.)
    fn quiet_game() -> Game {
        Game {
            campaign: Campaign::load().unwrap(),
            progress: Progress::default(),
            layout: kestrel_sparrow(),
            vin: String::new(),
            active: Some(ActiveMission {
                id: "a3-quiet".into(),
                done: vec![false; 2],
                answers: vec![String::new(); 2],
                feedback: vec![None; 2],
                hints: vec![0; 2],
                held: vec![0.0; 2],
                finished: false,
                show_debrief: false,
                caught: false,
                seen_locked: false,
            }),
            seed: 1,
            traffic: 0,
            pending: None,
            show_missions: false,
            show_codex: false,
            codex_selected: None,
            notice: None,
        }
    }

    #[test]
    fn unlocking_counts_only_after_the_doors_have_locked() {
        let mut game = quiet_game();
        let held = |g: &Game| g.active.as_ref().unwrap().held[1];
        let locked = |doors_locked| VehicleOutputs { doors_locked, ..Default::default() };
        game.tick_goals(&locked(false), false, 0.5);
        assert_eq!(held(&game), 0.0, "a car that hasn't locked its doors yet isn't a success");
        game.tick_goals(&locked(true), false, 0.5);
        game.tick_goals(&locked(false), false, 0.5);
        assert_eq!(held(&game), 0.5);
    }

    #[test]
    fn an_alert_ends_a_quiet_mission() {
        let mut game = quiet_game();
        game.tick_goals(&VehicleOutputs::default(), true, 0.1);
        // Going quiet again afterwards doesn't help, nor do right answers.
        game.tick_goals(&VehicleOutputs::default(), false, 0.1);
        game.record(0, Verdict::Correct);
        let active = game.active.as_ref().unwrap();
        assert!(active.caught && !active.done[0]);
    }
}
