//! Game state: the campaign, the player's progress, the mission being
//! played, and the driver's-seat controls for parked missions.
//!
//! The mission itself runs in the session (`hacars_world::session`), which also
//! knows the answers. What's here is the player's side of it: what they've typed,
//! how far the session says they are, and the save.

use std::collections::BTreeSet;
use std::sync::Arc;

use bevy::prelude::*;
use bevy_egui::input::EguiWantsInput;
use hacars_world::heist::{Opponent, Stage};
use hacars_world::link::{self, Answer, Command, LinkStatus, News, Play};
use hacars_world::net::client::Login;
use hacars_world::session::MissionState;
use vehicle_sim::{DriverInput, GearSelector, TurnStalk};

use crate::audio::Cue;
use crate::mission::data::{Act, Campaign, Check, Mission, Tool};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::online::Online;
use crate::saves::{self, Slot};
use crate::sim::cities::City;
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::{MissionCar, TRAFFIC};
use crate::sync::{FrameSet, Latest, NetRes, Sim};
use crate::ui::title::{Page, TitleState};

pub struct GamePlugin {
    pub seed: u64,
    /// Cars in missions besides the player's, and in the sandbox.
    pub traffic: usize,
    pub free_traffic: usize,
    /// The player's car in the sandbox.
    pub car: MissionCar,
    /// The city that has been built already.
    pub city: City,
    /// The save to go straight into. Without one, the game starts at the title screen.
    pub save: Option<(Slot, Progress)>,
    /// Something the player should know right away.
    pub notice: Option<String>,
    /// The team to join right away.
    pub join: Option<Login>,
}

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        let campaign = Campaign::load().unwrap_or_else(|e| panic!("built-in missions are broken: {e}"));
        let (slot, progress) = self.save.clone().unzip();
        let progress = progress.map(Progress::with_makes).unwrap_or_default();
        let start = match std::env::var("HACARS_MISSION") {
            _ if slot.is_none() => Start::Title(Page::Main),
            Ok(id) if id == "heist" => Start::Heist(Opponent::Practice),
            Ok(id) if campaign.playable(&id).is_some() => Start::Mission(id),
            _ => Start::Sandbox,
        };
        app.insert_resource(Game {
            campaign,
            opened: slot.map(|slot| (progress.makes_seed, slot)),
            progress,
            slot,
            online: Online { join: self.join.clone(), ..Default::default() },
            at_title: matches!(start, Start::Title(_)),
            show_menu: false,
            active: None,
            heist: false,
            bulletins: Vec::new(),
            seed: self.seed,
            traffic: self.traffic,
            free_traffic: self.free_traffic,
            car: self.car,
            city: self.city,
            built_city: self.city,
            pending: Some(start),
            asked: None,
            reset: false,
            show_missions: false,
            show_codex: false,
            show_ranking: false,
            show_story: false,
            show_ending: false,
            show_act: None,
            codex_selected: None,
            notice: self.notice.clone(),
            cues: Vec::new(),
            team_news: None,
            requests: Vec::new(),
        })
        .insert_resource(DriverSeat::default())
        .add_systems(
            Update,
            (
                (follow, hear_news, ask_to_start).chain().in_set(FrameSet::Start),
                (driver_keys, push_driver_input).chain().in_set(FrameSet::Apply),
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
    /// Stealing parked cars, against another team or the clock.
    Heist(Opponent),
}

/// The player's side of the mission being played.
#[derive(Clone, Debug)]
pub struct ActiveMission {
    /// How far it is, by what the session said last.
    pub state: MissionState,
    /// What the player typed for each objective.
    pub answers: Vec<String>,
    pub show_debrief: bool,
    /// The act that was finished by finishing this mission, until that has been celebrated.
    pub ends_act: Option<u8>,
}

impl ActiveMission {
    fn new(mission: &Mission) -> Self {
        let n = mission.objectives.len();
        Self { state: MissionState::new(mission), answers: vec![String::new(); n], show_debrief: false, ends_act: None }
    }
}

#[derive(Resource)]
pub struct Game {
    pub campaign: Campaign,
    pub progress: Progress,
    /// Where `progress` is saved. `None` on the title screen.
    pub slot: Option<Slot>,
    /// The save opened last, by its makes. Whenever the session plays with it, it's
    /// written there, whoever in the team started that.
    opened: Option<(u64, Slot)>,
    pub online: Online,
    pub at_title: bool,
    /// The pause menu.
    pub show_menu: bool,
    /// `None` in the sandbox and in a heist.
    pub active: Option<ActiveMission>,
    /// Whether it's a heist that's being played.
    pub heist: bool,
    /// The last things that happened in it, and when they're old news.
    pub bulletins: Vec<(String, f32)>,
    pub seed: u64,
    /// Cars in missions besides the player's, and in the sandbox.
    pub traffic: usize,
    pub free_traffic: usize,
    /// The player's car in the sandbox.
    pub car: MissionCar,
    /// Which generated city to play in, from the next start on.
    pub city: City,
    /// The one that's there now.
    built_city: City,
    pub pending: Option<Start>,
    /// What the session has been asked to start, until it has.
    asked: Option<Start>,
    /// The save was reset, so what the session still says about it is out of date.
    reset: bool,
    pub show_missions: bool,
    pub show_codex: bool,
    /// The event's leaderboard.
    pub show_ranking: bool,
    /// The story so far.
    pub show_story: bool,
    pub show_ending: bool,
    /// The act whose end is being celebrated.
    pub show_act: Option<u8>,
    pub codex_selected: Option<String>,
    /// A short message for the player (saves, exports, errors).
    pub notice: Option<String>,
    /// What the player should hear, until `audio.rs` plays it.
    pub cues: Vec<Cue>,
    /// What a teammate did last, and when it's old news (in seconds since the start).
    pub team_news: Option<(String, f32)>,
    /// What the player asked the session, until it's sent.
    pub requests: Vec<Command>,
}

impl Game {
    pub fn mission(&self) -> Option<&Mission> {
        self.active.as_ref().and_then(|a| self.campaign.playable(&a.state.id))
    }

    /// Whether it's a challenge that's being played.
    pub fn challenge(&self) -> bool {
        self.mission().is_some_and(Mission::is_challenge)
    }

    /// Whether what's being played belongs to the campaign.
    pub fn in_campaign(&self) -> bool {
        !(self.sandbox() || self.challenge() || self.heist)
    }

    /// The page of the title screen where what's being played was chosen.
    pub fn list_page(&self) -> Page {
        if self.heist {
            return Page::Heist;
        }
        if self.challenge() { Page::Challenges } else { Page::Missions }
    }

    /// Whether nothing in particular is being played: every tool, any car, no objectives.
    pub fn sandbox(&self) -> bool {
        self.active.is_none() && !self.heist
    }

    pub fn tools(&self) -> BTreeSet<Tool> {
        if !self.in_campaign() {
            return Tool::ALL.into_iter().collect();
        }
        self.progress.tools(&self.campaign, self.active.as_ref().map(|a| a.state.id.as_str()))
    }

    /// Whether the player has Kestrel's update for the Lanner's cluster: in the
    /// mission it's for, and in the sandbox with that car.
    pub fn has_cluster_update(&self) -> bool {
        match self.mission() {
            Some(m) => m.objectives.iter().any(|o| o.check == Check::InstallUpdate),
            None => self.car == MissionCar::Lanner,
        }
    }

    /// Codex entries from finished missions and the current one (all of them in the sandbox and in challenges).
    pub fn codex_unlocked(&self) -> Vec<&crate::mission::data::CodexEntry> {
        let current = self.active.as_ref().map(|a| a.state.id.as_str());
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
        self.campaign.codex.iter().filter(|e| !self.in_campaign() || open.contains(e.id.as_str())).collect()
    }

    /// Whether something is about to be started.
    pub fn busy(&self) -> bool {
        self.pending.is_some() || self.asked.is_some()
    }

    /// The city that has been built.
    pub fn city_shown(&self) -> City {
        self.built_city
    }

    /// Another session takes the place of the one so far. Its save isn't ours.
    pub fn change_session(&mut self, online: bool) {
        self.close();
        self.opened = None;
        (self.pending, self.asked, self.team_news) = (None, None, None);
        self.requests.clear();
        self.show_ranking = false;
        self.online = Online { on: online, ..Default::default() };
    }

    /// Ends what the team is playing.
    pub fn end_for_all(&mut self) {
        let (city, seed, progress) = (self.city, self.seed, Progress::default());
        self.requests.push(Command::Start(link::Start { city, seed, traffic: TRAFFIC, progress, play: Play::Nothing }));
    }

    /// Writes the team's progress to a save of one's own from now on.
    pub fn keep_copy(&mut self) {
        match saves::dir() {
            Ok(dir) => {
                let slot = Slot::Save(saves::unused(&dir));
                (self.slot, self.opened) = (Some(slot), Some((self.progress.makes_seed, slot)));
                self.save();
                self.notice.get_or_insert("The team's progress is now saved on this computer too.".into());
            }
            Err(e) => self.notice = Some(format!("Saving isn't possible: {e}")),
        }
    }

    /// Switches to a save and starts something in it.
    pub fn open(&mut self, slot: Slot, progress: Progress, start: Start) {
        self.progress = Progress { played: saves::now(), ..progress }.with_makes();
        self.slot = Some(slot);
        self.opened = Some((self.progress.makes_seed, slot));
        self.city = self.progress.city().unwrap_or_default();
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
        self.requests.push(Command::Decide { choice, option });
    }

    /// Whether the campaign's last mission is done.
    pub fn ended(&self) -> bool {
        self.campaign.missions().last().is_some_and(|(_, m)| self.progress.completed.contains(&m.id))
    }

    /// Remembers that the mission just finished also finished its act. `before` are the
    /// acts that were finished until then, so playing a mission again isn't celebrated.
    fn note_act(&mut self, before: &BTreeSet<u8>) {
        let Some(active) = &mut self.active else { return };
        let Some((act, _)) = self.campaign.mission(&active.state.id) else { return };
        if !before.contains(&act.number) && self.progress.finished_acts(&self.campaign).contains(&act.number) {
            active.ends_act = Some(act.number);
        }
    }

    /// Celebrates the end of an act, once the debrief (and the Codex, which can be opened
    /// from there) has been read.
    pub fn celebrate(&mut self) {
        let Some(active) = self.active.as_mut().filter(|a| !a.show_debrief && !self.show_codex) else { return };
        if let Some(act) = active.ends_act.take() {
            self.show_act = Some(act);
            self.cues.push(Cue::ActDone);
        }
    }

    /// Where to go on after act `number`: the first mission of the next one that isn't done.
    pub fn after_act(&self, number: u8) -> Option<(&Act, &Mission)> {
        let next = self.campaign.acts.iter().skip_while(|a| a.number != number).nth(1)?;
        let to_do = next.missions.iter().find(|m| !self.progress.completed.contains(&m.id));
        Some((next, to_do.or(next.missions.first())?))
    }

    /// Starts the campaign over, unless the old save can't be kept.
    pub fn reset_progress(&mut self, signals: bool) {
        let Some(slot) = self.slot else { return };
        match saves::dir().and_then(|dir| saves::back_up(&dir, slot)) {
            Err(e) => self.notice = Some(format!("Nothing was reset, because backing up your save failed: {e}")),
            Ok(copy) => {
                self.notice = copy.map(|c| format!("Progress reset. Your old save is now {}", c.display()));
                self.progress.reset(signals);
                self.reset = true;
                self.pending = Some(Start::Title(Page::Missions));
                self.save();
            }
        }
    }

    /// Asks for objective `i`'s next hint.
    pub fn ask_hint(&mut self, i: usize) {
        self.requests.push(Command::Hint(i));
    }

    /// Hands in an answer to objective `i`.
    pub fn answer(&mut self, i: usize, answer: Answer) {
        self.requests.push(Command::Answer { objective: i, answer });
    }

    /// Hands in what's been typed for objective `i`.
    pub fn answer_typed(&mut self, i: usize) {
        if let Some(text) = self.active.as_ref().and_then(|a| a.answers.get(i)).cloned() {
            self.answer(i, Answer::Text(text));
        }
    }

    /// Whether the player may tap cars of their own choosing.
    pub fn can_tap(&self) -> bool {
        self.mission().is_none_or(Mission::free_taps)
    }

    /// Takes note of something that happened in the session, `now` seconds after the start.
    fn hear(&mut self, news: News, now: f32) {
        match news {
            News::Solved => self.cues.push(Cue::Solved),
            News::Wrong => self.cues.push(Cue::Wrong),
            News::Failed(_) => self.cues.push(Cue::Failed),
            News::Refused(why) => {
                self.notice = Some(why);
                self.asked = None; // it may have been that
            }
            News::Teammate(what) => {
                if self.heist {
                    self.bulletins.push((what.clone(), now + BULLETIN_SECS));
                    let old = self.bulletins.len().saturating_sub(MAX_BULLETINS);
                    self.bulletins.drain(..old);
                }
                self.team_news = Some((what, now + TEAM_NEWS_SECS));
            }
            News::Heist(stage) => {
                self.cues.push(if stage == Stage::Over { Cue::Finished } else { Cue::Solved });
                self.notice = match stage {
                    Stage::Waiting => None,
                    Stage::Running => Some("There's another team. Get going!".into()),
                    Stage::Over => Some("It's over. The panel on the right has the result.".into()),
                };
            }
            News::Finished => {
                self.cues.push(Cue::Finished);
                if let Some(active) = &mut self.active {
                    active.show_debrief = true;
                }
            }
        }
    }

    /// The save that the session plays with, which may be a teammate's.
    fn adopt(&mut self, theirs: &Progress) {
        self.slot = self.opened.filter(|(makes, _)| *makes == theirs.makes_seed).map(|(_, slot)| slot);
        if self.progress.makes_seed != theirs.makes_seed {
            self.progress = theirs.clone();
        }
    }

    /// Takes over what the session has written in the save. One with other makes is
    /// somebody else's, and must not replace it.
    fn note_progress(&mut self, progress: Progress) {
        if self.progress != progress && self.progress.makes_seed == progress.makes_seed {
            self.progress = progress;
            self.save();
        }
    }

    /// Adds a signal to the player's database for cars of `make`.
    pub fn remember_signal(&mut self, signal: &PlayerSignal, make: &str) {
        self.requests.push(Command::KeepSignal(PlayerSignal { make: make.into(), ..signal.clone() }));
    }

    pub fn forget_signal(&mut self, signal: PlayerSignal) {
        self.requests.push(Command::ForgetSignal(signal));
    }

    /// The mission after the current one, if it's unlocked.
    pub fn next_mission(&self) -> Option<String> {
        // The end of an act comes first, and has its own way on.
        let active = self.active.as_ref().filter(|a| a.ends_act.is_none())?;
        let current = active.state.id.as_str();
        let ids: Vec<&str> = self.campaign.missions().map(|(_, m)| m.id.as_str()).collect();
        let next = ids.iter().position(|&id| id == current).and_then(|i| ids.get(i + 1))?;
        self.progress.is_unlocked(&self.campaign, next).then(|| next.to_string())
    }
}

/// How long the status bar shows what a teammate did.
const TEAM_NEWS_SECS: f32 = 6.0;
/// What happens in a heist stays in its panel for longer.
const BULLETIN_SECS: f32 = 40.0;
const MAX_BULLETINS: usize = 4;

/// Brings the player's side of the mission up to date with the session.
fn hear_news(
    mut game: ResMut<Game>,
    mut latest: ResMut<Latest>,
    mut notes: ResMut<crate::ui::fleet::TapNotes>,
    time: Res<Time<Real>>,
) {
    let acts = game.progress.finished_acts(&game.campaign);
    if latest.event.is_some()
        && let Some(notebook) = latest.notebook.take()
    {
        // Nobody else's could come here, and it's never saved on this computer.
        (game.slot, game.progress) = (None, notebook.progress);
        notes.update(notebook.taps);
    }
    // On the title screen a save may have been opened or closed since.
    if let Some(notebook) = latest.notebook.take().filter(|_| !game.at_title && !game.reset) {
        game.note_progress(notebook.progress);
        notes.update(notebook.taps);
    }
    if let (Some(active), Some(state)) = (&mut game.active, &latest.mission) {
        active.state.clone_from(state);
    }
    let now = time.elapsed_secs();
    if game.bulletins.iter().any(|(_, until)| *until < now) {
        game.bulletins.retain(|(_, until)| *until >= now);
    }
    for news in std::mem::take(&mut latest.news) {
        let finished = news == News::Finished;
        game.hear(news, now);
        if finished {
            game.note_act(&acts);
        }
    }
    game.team_news.take_if(|(_, until)| *until < now);
}

/// The player's controls, for missions where they sit in the parked car.
#[derive(Resource, Default)]
pub struct DriverSeat {
    pub input: DriverInput,
    /// Set by the UI each frame while its Brake / Throttle / Horn / Start buttons are held.
    pub ui_brake: bool,
    pub ui_throttle: bool,
    pub ui_horn: bool,
    pub ui_start: bool,
    /// The wheel was last turned with the keys, not with the slider.
    pub by_keys: bool,
    /// What the session was told last. A car begins with the controls at rest.
    sent: DriverInput,
    /// The car it's in. Taking the wheel of another starts with that one's controls.
    car: Option<crate::sim::world::CarId>,
}

impl DriverSeat {
    /// With the controls the way they are in the car.
    fn with(seat: Option<&link::Seat>) -> Self {
        let input = seat.map(|s| s.input.clone()).unwrap_or_default();
        Self { sent: input.clone(), input, car: seat.map(|s| s.car), ..Default::default() }
    }

    /// Lets somebody else drive. The feet leave the pedals, and the hands the horn.
    pub fn leave(&mut self) {
        (self.input.brake, self.input.throttle) = (0.0, 0.0);
        (self.input.horn, self.input.start) = (false, false);
        self.sent = self.input.clone();
    }
}

/// Pedals move at this rate (full travel per second) rather than jumping,
/// so their signals ramp the way a real foot makes them.
const PEDAL_RATE: f64 = 2.5;
/// How fast a key turns the wheel, at most, and how long it takes at least to get as far as the
/// tyres can take. At speed that isn't far, and a tap has to stay a small correction.
const STEER_RATE_DEG: f64 = 600.0;
const STEER_SECS: f64 = 0.2;
const MAX_STEER_DEG: f64 = 540.0;
/// A key is either pressed or not, so on the move it only turns the wheel as far as the tyres
/// can take (m/s² sideways).
const KEY_GRIP: f64 = 8.5;
/// How fast the wheel goes back by itself at speed, when no key is held.
const SELF_CENTRE_DEG: f64 = 400.0;

/// Where a pedal at `at` is after `dt`, on its way to `to`. A foot lets go faster than it presses.
fn press(at: f64, to: f64, dt: f64) -> f64 {
    let rate = if to > at { PEDAL_RATE } else { PEDAL_RATE * 2.0 };
    (at + (to - at).clamp(-rate * dt, rate * dt)).clamp(0.0, 1.0)
}

/// Where the steering wheel is after `dt` with the keys pressed to the left (1), to the right
/// (-1) or not at all (0), at `v` m/s. A standing car's stays where it's left.
fn turn_wheel(deg: f64, turn: f64, v: f64, dt: f64) -> f64 {
    use crate::sim::autopilot::steering_wheel_deg;
    let most = if v < 1.5 { MAX_STEER_DEG } else { steering_wheel_deg(KEY_GRIP / (v * v)).min(MAX_STEER_DEG) };
    let turn_in = STEER_RATE_DEG.min(most / STEER_SECS);
    let (aim, rate) = match turn {
        0.0 => (0.0, SELF_CENTRE_DEG * (v / 5.0).min(1.0)),
        // Straightening up is quicker than turning in.
        _ if deg * turn < 0.0 => (turn * most, turn_in * 2.0),
        _ => (turn * most, turn_in),
    };
    deg + (aim - deg).clamp(-rate * dt, rate * dt)
}

fn driver_keys(
    keys: Res<crate::controls::GameKeys>,
    egui: Res<EguiWantsInput>,
    time: Res<Time>,
    latest: Res<Latest>,
    windows: Query<&Window>,
    mut seat: ResMut<DriverSeat>,
    mut focus: ResMut<crate::camera::Focus>,
) {
    if seat.car != latest.seat.as_ref().map(|s| s.car) {
        *seat = DriverSeat::with(latest.seat.as_ref());
    }
    if latest.other_driver().is_some() {
        return;
    }
    let Some(hands) = latest.hands() else {
        // Looking at another car: no hands on this one, or it would keep its foot down.
        (seat.input.throttle, seat.input.brake) = (0.0, 0.0);
        (seat.input.horn, seat.input.start) = (false, false);
        return;
    };
    let typing = egui.wants_keyboard_input();
    let held = |k: KeyCode| !typing && keys.pressed(k);
    let tapped = |k: KeyCode| !typing && keys.just_pressed(k);
    let dt = time.delta_secs_f64();
    let seat = &mut *seat;
    let input = &mut seat.input;

    // The brake stops short of locking the wheels, unless Shift stamps on it.
    let stamp = held(KeyCode::ShiftLeft) || held(KeyCode::ShiftRight);
    let firm = if stamp { 1.0 } else { hands.firmest_brake };
    let braking = held(KeyCode::ArrowDown) || seat.ui_brake;
    input.brake = press(input.brake, if braking { firm } else { 0.0 }, dt);
    input.throttle = press(input.throttle, if held(KeyCode::ArrowUp) || seat.ui_throttle { 1.0 } else { 0.0 }, dt);
    let keep_lane = tapped(KeyCode::KeyK);
    let turn = f64::from(i8::from(held(KeyCode::ArrowLeft)) - i8::from(held(KeyCode::ArrowRight)));
    if latest.heist.is_some() && focus.selected.is_some() && (input.throttle > 0.0 || turn != 0.0) {
        focus.selected = None; // whoever drives has to see where to
    }
    if turn != 0.0 {
        seat.by_keys = true;
    }
    if !input.steers && (turn != 0.0 || keep_lane) {
        if hands.speed_kph > 0.5 {
            // From where the car had the wheel.
            input.steering_deg = hands.steering_deg;
        }
        (input.steers, seat.by_keys) = (true, true);
    } else if keep_lane {
        input.steers = false;
    }
    if input.steers && seat.by_keys {
        input.steering_deg = turn_wheel(input.steering_deg, turn, hands.speed_kph / 3.6, dt);
    }

    // Whoever switches to another window mustn't leave it honking.
    // (The button says so again in every frame it's drawn.)
    input.horn = (held(KeyCode::KeyB) || std::mem::take(&mut seat.ui_horn)) && windows.iter().any(|w| w.focused);

    input.start = held(KeyCode::KeyT) || std::mem::take(&mut seat.ui_start);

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
    if let (Some(_), Some(theirs)) = (latest.other_driver(), &latest.seat) {
        // Ours follow, so that nothing jumps when we take over.
        (seat.input, seat.sent) = (theirs.input.clone(), theirs.input.clone());
        return;
    }
    if !(latest.car.player_driving || latest.driving()) || seat.sent == seat.input {
        return;
    }
    sim.0.send(Command::Drive(seat.input.clone()));
    seat.sent = seat.input.clone();
}

/// Asks the session for what's next. [`follow`] does the rest, once it's there.
fn ask_to_start(mut game: ResMut<Game>, sim: Res<Sim>, latest: Res<Latest>, mut ui: ResMut<crate::ui::UiState>) {
    let Some(start) = game.pending.take() else { return };
    if game.heist {
        game.notice = None; // it was about that
    }
    if game.online.on {
        match &start {
            // The team's session goes on without us, or hasn't begun.
            Start::Title(page) if game.at_title => {
                ui.title = TitleState::on(*page, game.slot);
                return;
            }
            Start::Title(Page::Missions | Page::Challenges) => {
                (game.show_missions, game.show_menu) = (true, false);
                return;
            }
            Start::Title(page) => {
                game.online.leave = Some(*page);
                return;
            }
            _ if !matches!(latest.link, LinkStatus::Online { .. }) => {
                game.notice = Some("There's no connection to the server just now.".into());
                return;
            }
            _ => {}
        }
    }
    let (play, traffic) = match &start {
        Start::Title(_) => (Play::Nothing, TRAFFIC),
        Start::Sandbox => (Play::Sandbox(game.car), game.free_traffic),
        Start::Heist(against) => {
            game.close(); // it has nothing to do with any save
            (Play::Heist(*against), TRAFFIC)
        }
        Start::Mission(id) => {
            if game.campaign.playable(id).is_none() {
                return;
            }
            game.progress.mission = Some(id.clone());
            game.progress.welcomed = true;
            game.save();
            (Play::Mission(id.clone()), game.traffic)
        }
    };
    game.requests.clear(); // they were for what's being left
    let (city, seed, progress) = (game.city, game.seed, game.progress.clone());
    sim.0.send(Command::Start(link::Start { city, seed, traffic, progress, play }));
    if !matches!(start, Start::Title(_)) {
        game.seed = game.seed.wrapping_add(1);
    }
    game.asked = Some(start);
}

/// Goes where the session is: to what we asked for, what a teammate started, or what the
/// team was already playing. `sync.rs` has emptied the captures.
#[allow(clippy::too_many_arguments)]
pub fn follow(
    mut game: ResMut<Game>,
    mut latest: ResMut<Latest>,
    mut net: ResMut<NetRes>,
    mut seat: ResMut<DriverSeat>,
    mut ui: ResMut<crate::ui::UiState>,
    mut notes: ResMut<crate::ui::fleet::TapNotes>,
    mut programs: ResMut<crate::programs::Programs>,
) {
    if std::mem::take(&mut game.online.back) {
        // What was asked or pressed meanwhile never arrived.
        game.asked = None;
        *seat = DriverSeat::with(latest.seat.as_ref());
    }
    if !std::mem::take(&mut latest.entered) {
        return;
    }
    let asked = game.asked.take();
    if latest.play == Play::Nothing && game.pending.is_some() {
        return; // we're on our way out of here
    }
    game.city = latest.city.without_lots(); // those belong to a heist
    if game.built_city != latest.city {
        // `scene.rs` sees the change and builds the rest of the city.
        net.0 = Arc::new(RoadNetwork::new(latest.city));
        game.built_city = latest.city;
    }
    if game.at_title {
        ui.settings.open = false;
    }
    game.reset = false;
    notes.reset();
    *seat = DriverSeat::with(latest.seat.as_ref());
    ui.on_new_mission();
    (game.show_menu, game.show_missions) = (false, false);
    game.show_act = None;
    game.at_title = latest.play == Play::Nothing;
    game.heist = matches!(latest.play, Play::Heist(_));
    game.bulletins.clear();
    game.active = match &latest.play {
        Play::Mission(id) => game.campaign.playable(id).map(ActiveMission::new),
        Play::Sandbox(car) => {
            game.car = *car;
            None
        }
        Play::Heist(_) | Play::Nothing => None,
    };
    if game.at_title {
        let page = match asked {
            Some(Start::Title(page)) => page,
            _ if latest.event.is_some() => Page::Challenges,
            _ => Page::Main,
        };
        ui.title = TitleState::on(page, game.slot);
        if !page.has_save() && latest.event.is_none() {
            game.close();
        }
        // Nothing of one save may show up in the next.
        (game.show_codex, game.show_story, game.show_ending) = (false, false, false);
        ui.leave_save();
        return;
    }
    if let Some(notebook) = &latest.notebook {
        game.adopt(&notebook.progress);
    }
    programs.enter(&game);
    if game.mission().is_some_and(|m| m.script.is_some()) {
        ui.tab = crate::ui::Tab::Python;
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

    #[test]
    fn the_brake_key_stops_short_of_locking_unless_shift_stamps() {
        let firm = vehicle_sim::dynamics::VehicleParams::default().firmest_brake();
        let hold = |mut at: f64, to: f64, secs: f64| {
            for _ in 0..(secs * 60.0) as usize {
                at = press(at, to, 1.0 / 60.0);
            }
            at
        };
        // Down alone presses until just short of locking, and stays there.
        let pressed = hold(0.0, firm, 2.0);
        assert!((pressed - firm).abs() < 1e-9 && firm < 1.0, "{pressed}");
        // With Shift, all the way. Letting go of Shift eases it back.
        assert_eq!(hold(pressed, 1.0, 1.0), 1.0);
        assert!((hold(1.0, firm, 1.0) - firm).abs() < 1e-9);
        // It takes a moment to press, as a foot does.
        assert!(hold(0.0, 1.0, 0.1) < 0.3);
    }

    /// A game in the middle of a mission. (It has no slot, so nothing is saved.)
    fn playing(id: &str) -> Game {
        let campaign = Campaign::load().unwrap();
        let active = ActiveMission::new(campaign.mission(id).unwrap().1);
        Game {
            campaign,
            progress: Progress::default(),
            slot: None,
            at_title: false,
            show_menu: false,
            active: Some(active),
            heist: false,
            bulletins: Vec::new(),
            seed: 1,
            traffic: 0,
            free_traffic: 0,
            car: MissionCar::default(),
            city: 1.into(),
            built_city: 1.into(),
            pending: None,
            asked: None,
            opened: None,
            online: Online::default(),
            reset: false,
            show_missions: false,
            show_codex: false,
            show_ranking: false,
            show_story: false,
            show_ending: false,
            show_act: None,
            codex_selected: None,
            notice: None,
            cues: Vec::new(),
            team_news: None,
            requests: Vec::new(),
        }
    }

    #[test]
    fn keys_turn_the_wheel_and_let_it_go_back() {
        let hold = |mut deg: f64, turn: f64, v: f64, secs: f64| {
            for _ in 0..(secs * 60.0) as u32 {
                deg = turn_wheel(deg, turn, v, 1.0 / 60.0);
            }
            deg
        };
        assert!((hold(0.0, 1.0, 0.0, 10.0) - MAX_STEER_DEG).abs() < 1e-9, "to the end while parked");
        assert_eq!(hold(120.0, 0.0, 0.0, 5.0), 120.0, "and there it stays");
        let (town, fast) = (hold(0.0, -1.0, 8.0, 5.0), hold(0.0, -1.0, 30.0, 5.0));
        assert!(town < -150.0 && fast < -5.0 && fast > -35.0, "{town} {fast}");
        assert_eq!(hold(town, 0.0, 8.0, 2.0), 0.0, "it goes back on the move");
    }

    /// Holding a key has to be enough for a corner in town.
    #[test]
    fn keys_turn_sharp_corners() {
        use crate::sim::autopilot::{STEERING_RATIO, WHEELBASE_M};
        use crate::sim::bump::Loose;
        use crate::sim::geom::Pose2;
        // How far ahead and aside a car gets before it has turned by 90 degrees.
        let corner = |kph: f64| {
            let (mut loose, mut at, mut deg, dt) = (Loose::default(), Pose2::new(0.0, 0.0, 0.0), 0.0, 0.002);
            let v = kph / 3.6;
            while at.heading < std::f64::consts::FRAC_PI_2 {
                deg = turn_wheel(deg, 1.0, v, dt);
                let curvature = (deg / STEERING_RATIO).to_radians().tan() / WHEELBASE_M;
                at = loose.drive(at, v, curvature, dt).0;
            }
            (at.x, at.y)
        };
        for (kph, most) in [(15.0, 6.5), (25.0, 9.5), (35.0, 15.0), (50.0, 27.0)] {
            let (ahead, aside) = corner(kph);
            println!("TURN {kph} km/h: {ahead:.1} m ahead, {aside:.1} m aside");
            assert!(ahead < most, "{kph} km/h: {ahead:.1} m");
        }
    }

    #[test]
    fn some_codex_entries_wait_for_the_end() {
        let mut game = playing("a4-mixed");
        let open = |game: &Game, id: &str| game.codex_unlocked().iter().any(|e| e.id == id);
        assert!(open(&game, "makes") && !open(&game, "disclosure"));
        game.progress.completed.insert("a4-mixed".into());
        assert!(open(&game, "disclosure"));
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
    fn the_cluster_update_belongs_to_its_mission() {
        assert!(playing("a5-signed-off").has_cluster_update());
        assert!(!playing("a5-shut-the-hatch").has_cluster_update());
    }

    #[test]
    fn only_this_save_is_kept_up_to_date() {
        let mut game = playing("a1-speed");
        game.progress = Progress::fresh("Mine", None);
        let mine = game.progress.clone();
        game.note_progress(Progress::default());
        assert_eq!(game.progress, mine);
        let mut further = mine;
        further.completed.insert("a1-speed".into());
        game.note_progress(further.clone());
        assert_eq!(game.progress, further);
    }

    /// A teammate's save is shown, but never written over one's own.
    #[test]
    fn only_the_save_that_was_opened_is_written() {
        let mut game = playing("a1-speed");
        let mine = Progress { makes_seed: 5, ..Default::default() };
        game.progress = mine.clone();
        (game.slot, game.opened) = (Some(Slot::Save(1)), Some((5, Slot::Save(1))));
        game.adopt(&Progress { makes_seed: 6, ..Default::default() });
        assert_eq!((game.slot, game.progress.makes_seed), (None, 6));
        game.adopt(&mine);
        assert_eq!((game.slot, game.progress.makes_seed), (Some(Slot::Save(1)), 5));
        // In another session it may be an older copy of it.
        game.change_session(true);
        game.adopt(&mine);
        assert_eq!(game.slot, None);
    }

    /// Once, after the debrief, whichever mission of the act was the last to be done.
    #[test]
    fn the_end_of_an_act_is_celebrated() {
        let mut game = playing("a2-horn");
        let finish = |game: &mut Game| {
            let before = game.progress.finished_acts(&game.campaign);
            game.progress.completed.insert("a2-horn".into());
            game.hear(News::Finished, 0.0);
            game.note_act(&before);
            game.celebrate();
            assert_eq!(game.show_act, None, "the debrief comes first");
            game.active.as_mut().unwrap().show_debrief = false;
            game.celebrate();
            game.show_act.take()
        };
        assert_eq!(finish(&mut game), None, "there's more to do in the act");
        game.progress.completed = game.campaign.acts[2].missions.iter().map(|m| m.id.clone()).collect();
        game.progress.completed.remove("a2-horn");
        assert_eq!(finish(&mut game), Some(2));
        assert_eq!(game.cues.last(), Some(&Cue::ActDone));
        assert_eq!(finish(&mut game), None, "playing it again");
        assert_eq!(game.after_act(2).unwrap().1.id, "py-first");
        assert_eq!(game.after_act(20).unwrap().1.id, "a3-segmented");
        assert!(game.after_act(5).is_none());
    }

    #[test]
    fn what_happens_in_the_session_is_heard() {
        let mut game = playing("a5-signed");
        game.hear(News::Wrong, 0.0);
        game.hear(News::Teammate("Ann paused".into()), 10.0);
        assert!(!game.active.as_ref().unwrap().show_debrief);
        game.hear(News::Solved, 0.0);
        game.hear(News::Finished, 0.0);
        assert!(game.active.as_ref().unwrap().show_debrief);
        assert_eq!(game.cues, [Cue::Wrong, Cue::Solved, Cue::Finished]);
        assert_eq!(game.team_news, Some(("Ann paused".into(), 10.0 + TEAM_NEWS_SECS)));
    }
}
