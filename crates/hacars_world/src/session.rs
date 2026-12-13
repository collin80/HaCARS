//! One game: the world, its clock, and the mission being played in it.
//!
//! The session knows the answers and does the grading. Its players only hear how
//! it went (see [`link`](crate::link)).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, CanId, SimTime};
use vehicle_sim::lanner::{CLUSTER_FIRMWARE, cluster_update};
use vehicle_sim::{VehicleLayout, VehicleOutputs, VehicleState};

use crate::link::{Answer, Command, DiagCommand, News, Play, Start, TapInfo, TimeCommand, TxCommand};
use crate::mission::data::{Campaign, Check, Goal, Mission, semantic};
use crate::mission::grade::{self, Verdict};
use crate::mission::progress::PlayerSignal;
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::{Scenario, Setup};
use crate::sim::transmit::Transmitter;
use crate::sim::world::{CarId, World};

/// Milliseconds advanced by one press of the step key.
const STEP_MS: u32 = 10;

pub const SPEEDS: [f64; 6] = [0.1, 0.25, 0.5, 1.0, 2.0, 4.0];

#[derive(Clone, Debug, PartialEq)]
pub struct SimControl {
    pub paused: bool,
    /// Sim seconds per wall-clock second.
    pub speed: f64,
    /// Steps of 1 ms still to run while paused (single-step button).
    pub pending_steps: u32,
    /// Forces 1x speed, for exact timing with real tools.
    pub realtime_lock: bool,
}

impl Default for SimControl {
    fn default() -> Self {
        Self { paused: false, speed: 1.0, pending_steps: 0, realtime_lock: false }
    }
}

impl SimControl {
    pub fn effective_speed(&self) -> f64 {
        if self.realtime_lock { 1.0 } else { self.speed }
    }

    pub fn faster(&mut self) {
        if let Some(&s) = SPEEDS.iter().find(|&&s| s > self.speed + 1e-9) {
            self.speed = s;
        }
    }

    pub fn slower(&mut self) {
        if let Some(&s) = SPEEDS.iter().rev().find(|&&s| s < self.speed - 1e-9) {
            self.speed = s;
        }
    }

    pub fn apply(&mut self, command: TimeCommand) {
        match command {
            TimeCommand::Pause(on) => self.paused = on,
            TimeCommand::TogglePause => self.paused = !self.paused,
            TimeCommand::Step => {
                self.paused = true;
                self.pending_steps += STEP_MS;
            }
            TimeCommand::Faster => self.faster(),
            TimeCommand::Slower => self.slower(),
            TimeCommand::SetSpeed(s) => self.speed = s,
            TimeCommand::SetRealtimeLock(on) => self.realtime_lock = on,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Intrusion detection raised an alert in a mission that must stay quiet.
    Noticed,
    /// The getaway car reached the expressway.
    Escaped,
}

/// How far the player is in a mission.
#[derive(Clone, Debug, PartialEq)]
pub struct MissionState {
    pub id: String,
    pub done: Vec<bool>,
    /// What was wrong with the last answer to each objective.
    pub feedback: Vec<Option<String>>,
    /// Hints revealed per objective.
    pub hints: Vec<usize>,
    /// Seconds a `Cause` or `Resist` objective has been held so far.
    pub held: Vec<f32>,
    pub finished: bool,
    /// Set when the mission can't be finished any more. Only a restart helps.
    pub failed: Option<Failure>,
    /// The real definitions of the signals that were asked for, once it's finished.
    pub truths: Vec<String>,
}

impl MissionState {
    pub fn new(id: &str, objectives: usize) -> Self {
        Self {
            id: id.into(),
            done: vec![false; objectives],
            feedback: vec![None; objectives],
            hints: vec![0; objectives],
            held: vec![0.0; objectives],
            finished: false,
            failed: None,
            truths: Vec::new(),
        }
    }
}

/// The car that answers are graded against.
struct Truth {
    layout: VehicleLayout,
    vin: String,
    network_key: [u8; 16],
}

/// What the live objectives look at.
struct Scene<'a> {
    outputs: &'a VehicleOutputs,
    /// What the viewed car is really doing.
    state: Option<&'a VehicleState>,
    /// The car's intrusion detection has raised an alert.
    alerted: bool,
    /// The viewed car is the one the mission is about.
    on_target: bool,
    escaped: bool,
    /// The car is refusing forgeries that it would have believed before its key was changed.
    outdated: bool,
    /// Both ways to read the network key were refused when last tried.
    key_refused: bool,
    /// An ECU has installed a software update.
    updated: bool,
}

/// How long a refused forgery counts as "now".
const OUTDATED_FOR: Duration = Duration::from_millis(250);

pub struct Session {
    campaign: Campaign,
    pub world: World,
    pub control: SimControl,
    pub mission: Option<MissionState>,
    /// Counts the starts.
    pub run: u32,
    /// What the players haven't been told yet.
    pub news: Vec<News>,
    city: u64,
    truth: Option<Truth>,
    /// When the getaway car makes for the expressway. It stays known once it has.
    pub flees_at: Option<SimTime>,
    /// Whether the doors have been locked yet. Unlocking only counts after that.
    seen_locked: bool,
    /// The latest frame of every message on every tapped bus, for grading readings.
    frames: HashMap<(CarId, BusId, CanId), CanFrame>,
}

impl Session {
    /// Nothing but traffic, in the city `net`, which is number `city`.
    pub fn new(net: Arc<RoadNetwork>, city: u64, seed: u64, traffic: usize) -> Self {
        Self {
            campaign: Campaign::load().unwrap_or_else(|e| panic!("built-in missions are broken: {e}")),
            world: World::new(net, seed, traffic),
            control: SimControl::default(),
            mission: None,
            run: 0,
            news: Vec::new(),
            city,
            truth: None,
            flees_at: None,
            seen_locked: false,
            frames: HashMap::new(),
        }
    }

    /// Does what a player asks, if that's possible.
    pub fn handle(&mut self, command: Command) {
        match command {
            Command::Start(start) => self.start(start),
            Command::Time(time) => self.control.apply(time),
            Command::Drive(input) => self.world.set_player_input(input),
            Command::Tap(id) => {
                let tapped = if self.can_tap() {
                    self.world.tap(id)
                } else {
                    Err("This mission's tap stays on its car.".into())
                };
                match tapped {
                    Ok(()) => {
                        self.world.set_active(id);
                    }
                    Err(why) => self.news.push(News::Refused(why)),
                }
            }
            Command::Untap(id) => match self.world.untap(id) {
                Ok(()) => self.frames.retain(|(car, ..), _| *car != id),
                Err(why) => self.news.push(News::Refused(why)),
            },
            Command::View(id) => {
                self.world.set_active(id);
            }
            Command::ViewBus(bus) => {
                self.world.view_bus(bus);
            }
            Command::Transmit { car, bus, command } => {
                let now = self.world.now();
                if let Some(tx) = self.world.transmitter(car, bus) {
                    transmit(tx, now, command);
                }
            }
            Command::Answer { objective, answer } => self.answer(objective, answer),
            Command::Hint(objective) => self.hint(objective),
        }
    }

    /// Leaves the world for a fresh one. A mission that doesn't exist changes nothing.
    fn start(&mut self, start: Start) {
        let (setup, mission) = match &start.play {
            Play::Nothing => (None, None),
            Play::Sandbox { car, makes_seed } => (
                Some(Setup {
                    scenario: Scenario::Driving,
                    car: *car,
                    traffic: start.traffic,
                    makes_seed: *makes_seed,
                    ..Default::default()
                }),
                None,
            ),
            Play::Mission { id, makes_seed } => {
                let Some((_, m)) = self.campaign.mission(id) else { return };
                let state = MissionState::new(id, m.objectives.len());
                (Some(m.setup(start.traffic, *makes_seed)), Some(state))
            }
        };
        let net =
            if start.city == self.city { Arc::clone(&self.world.net) } else { Arc::new(RoadNetwork::city(start.city)) };
        self.city = start.city;
        self.world = match setup {
            Some(setup) => setup.build(&net, start.seed),
            None => World::new(net, start.seed, start.traffic),
        };
        if mission.is_none() {
            self.world.unlock_all(); // sandbox: the red hatchback is just a car
        }
        let graded = self.world.target().and_then(|id| self.world.car(id)?.full()).or(self.world.active_full());
        self.truth = graded.map(|full| Truth {
            layout: full.vehicle.layout().clone(),
            vin: full.vehicle.vin().to_string(),
            network_key: full.vehicle.network_key(),
        });
        self.flees_at = self.world.flees_at();
        if start.play == Play::Nothing {
            (self.control.paused, self.control.speed) = (false, 1.0);
        }
        self.control.pending_steps = 0;
        self.mission = mission;
        self.seen_locked = false;
        self.frames.clear();
        self.news.clear();
        self.run += 1;
    }

    /// Advances the world by `dt`, and appends the traffic of the tapped cars to `out`.
    pub fn step(&mut self, dt: Duration, out: &mut Vec<(CarId, BusEvent)>) {
        let before = out.len();
        self.world.step(dt, out);
        if self.mission.is_some() {
            self.frames.extend(out[before..].iter().map(|(id, e)| ((*id, e.bus, e.frame.id()), e.frame)));
        }
    }

    pub fn taps(&self) -> Vec<TapInfo> {
        let anonymous = self.world.anonymous_taps();
        let tapped = self.world.cars().iter().filter(|c| c.tapped());
        tapped.map(|c| TapInfo { id: c.id, locked: c.locked, anonymous }).collect()
    }

    /// The mission being played, as it's written.
    fn definition(&self) -> Option<&Mission> {
        Some(self.campaign.mission(&self.mission.as_ref()?.id)?.1)
    }

    /// Whether the player may tap cars of their own choosing.
    fn can_tap(&self) -> bool {
        self.definition().is_none_or(Mission::free_taps)
    }

    fn hint(&mut self, i: usize) {
        let Some(count) = self.definition().and_then(|m| m.objectives.get(i)).map(|o| o.hints.len()) else { return };
        let Some(active) = &mut self.mission else { return };
        if active.hints[i] < count {
            active.hints[i] += 1;
            self.news.push(News::Hint);
        }
    }

    /// Grades the player's answer to objective `i`. One that doesn't fit the question is ignored.
    fn answer(&mut self, i: usize, answer: Answer) {
        let Some(check) = self.definition().and_then(|m| m.objectives.get(i)).map(|o| o.check.clone()) else { return };
        let verdict = match (check, answer) {
            (check, Answer::Text(text)) => match self.grade_text(&check, &text) {
                Some(verdict) => verdict,
                None => return,
            },
            (Check::FindSignal(names), Answer::Signal(signal)) => {
                let Some(truth) = &self.truth else { return };
                let wanted: Vec<_> = names.iter().filter_map(|n| semantic(n)).collect();
                let verdict = grade::grade_signal(&truth.layout, &wanted, &signal);
                if verdict == Verdict::Correct {
                    self.news.push(News::Signal(PlayerSignal { make: truth.layout.make.clone(), ..signal }));
                }
                verdict
            }
            (check @ (Check::PickTap | Check::PickCar), Answer::Car(car)) => self.grade_car(&check, car),
            (Check::FlipBits(target), Answer::Bits(byte)) if byte == target => Verdict::Correct,
            _ => return,
        };
        self.record(i, verdict);
    }

    /// `None` if it isn't an objective that's answered by typing.
    fn grade_text(&self, check: &Check, text: &str) -> Option<Verdict> {
        let truth = self.truth.as_ref()?;
        Some(match check {
            Check::FindId(ids) => grade::grade_id(ids, text),
            Check::Number { answer, tolerance } => grade::grade_number(*answer, *tolerance, text),
            Check::ReadValue { signal, tolerance } => match semantic(signal) {
                Some(sem) => {
                    let (car, bus) = self.world.viewed()?;
                    let latest = |id| self.frames.get(&(car, bus, id)).copied();
                    grade::grade_reading(&truth.layout, sem, latest, *tolerance, text)
                }
                None => Verdict::Wrong("This objective is broken.".into()),
            },
            Check::IdSet(ids) => grade::grade_id_set(ids, text),
            Check::Text(answers) => grade::grade_text(answers, text),
            Check::Vin => grade::grade_text(&[&truth.vin], text),
            Check::ReadKey => grade::grade_key(&truth.network_key, text),
            _ => return None,
        })
    }

    fn grade_car(&self, check: &Check, car: Option<CarId>) -> Verdict {
        let wrong = |why: &str| Verdict::Wrong(why.into());
        let Some(id) = car else { return wrong("Select a car first.") };
        let tapped = self.world.car(id).is_some_and(|c| c.tapped());
        match check {
            Check::PickCar if !tapped => wrong("You haven't tapped that car, so how would you know?"),
            _ if Some(id) == self.world.target() => Verdict::Correct,
            Check::PickTap => wrong("No, that tap is on another car. Compare them when the blue sedan brakes."),
            _ => wrong("No, not that one. Read its value again, then try the next."),
        }
    }

    /// Marks objective `i` right or wrong, finishing the mission when all are right.
    fn record(&mut self, i: usize, verdict: Verdict) {
        let Some(active) = &mut self.mission else { return };
        if active.failed.is_some() {
            return; // only a restart helps
        }
        match verdict {
            Verdict::Correct => {
                if !std::mem::replace(&mut active.done[i], true) {
                    self.news.push(News::Solved);
                }
                active.feedback[i] = None;
            }
            Verdict::Wrong(why) => {
                active.feedback[i] = Some(why);
                self.news.push(News::Wrong);
            }
        }
        if !active.finished && active.done.iter().all(|&d| d) {
            active.finished = true;
            self.news.push(News::Finished);
            let truths = self.truths();
            if let Some(active) = &mut self.mission {
                active.truths = truths;
            }
        }
    }

    fn truths(&self) -> Vec<String> {
        let (Some(mission), Some(truth)) = (self.definition(), &self.truth) else { return Vec::new() };
        let asked = mission.objectives.iter().filter_map(|o| match &o.check {
            Check::FindSignal(names) => Some(names),
            _ => None,
        });
        let found = asked.flatten().filter_map(|n| semantic(n)).filter_map(|s| truth.layout.find(s));
        found.map(|(msg, def)| grade::describe(msg, def)).collect()
    }

    /// Solves everything, for the developer tools.
    pub fn solve(&mut self) {
        for i in 0..self.mission.as_ref().map_or(0, |m| m.done.len()) {
            self.record(i, Verdict::Correct);
        }
    }

    /// Advances live "make the car do X" objectives by `dt` of the player's time.
    pub fn tick(&mut self, dt: Duration) {
        if self.mission.is_none() || self.control.paused {
            return;
        }
        let car = self.world.active_snapshot();
        let (target, active) = (self.world.target(), self.world.active());
        let scene = Scene {
            outputs: &car.outputs,
            state: car.state.as_ref(),
            alerted: car.alerts.as_ref().is_some_and(|a| !a.is_empty()),
            on_target: target.is_none() || target == active,
            escaped: self.world.target_escaped(),
            outdated: car.stats.last_outdated.is_some_and(|t| car.now - t < OUTDATED_FOR),
            key_refused: car.stats.key_refusals.by_data_id && car.stats.key_refusals.by_address,
            updated: car.stats.updates_installed > 0,
        };
        // The player can give the car a new key, and that's then the right answer.
        let key = self.world.active_full().map(|f| f.vehicle.network_key());
        if let (true, Some(key), Some(truth)) = (scene.on_target, key, &mut self.truth) {
            truth.network_key = key;
        }
        self.tick_goals(&scene, dt.as_secs_f32());
    }

    /// Advances every `Cause` and `Resist` objective: grows its held timer while
    /// the car does what's asked, shrinks it otherwise, and marks it done once
    /// held long enough.
    fn tick_goals(&mut self, scene: &Scene, dt: f32) {
        let out = scene.outputs;
        let Some(mission) = self.definition().cloned() else { return };
        let Some(active) = self.mission.as_mut() else { return };
        if active.failed.is_some() {
            return;
        }
        if !active.finished {
            active.failed = match () {
                _ if scene.escaped => Some(Failure::Escaped),
                _ if mission.quiet && scene.alerted => Some(Failure::Noticed),
                _ => None,
            };
            if let Some(failure) = active.failed {
                self.news.push(News::Failed(failure));
                return;
            }
        }
        self.seen_locked |= out.doors_locked;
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
                && (*goal != Goal::DoorsUnlocked || self.seen_locked);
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
}

/// Applies a command to the player's transmitter on one bus.
fn transmit(tx: &mut Transmitter, now: SimTime, command: TxCommand) {
    match command {
        TxCommand::SendOnce(job) => tx.send_once(*job),
        TxCommand::Start(job) => tx.start(*job, now),
        TxCommand::Stop(i) => {
            if i < tx.jobs.len() {
                tx.jobs.remove(i);
            }
        }
        TxCommand::StopAll => {
            tx.jobs.clear();
            tx.replay = None;
            tx.once.clear();
        }
        TxCommand::Replay(frames) => tx.replay(frames, now),
        TxCommand::Diag(DiagCommand::Request(target, request)) => tx.tester.request(target, &request, now),
        TxCommand::Diag(DiagCommand::Scan(ecu, page)) => tx.tester.scan(ecu, DiagCommand::scanned(page), now),
        TxCommand::Diag(DiagCommand::UpdateCluster(ecu)) => {
            tx.tester.flash(ecu, CLUSTER_FIRMWARE.address, cluster_update(), now);
        }
        TxCommand::Diag(DiagCommand::KeepAlive(target)) => tx.tester.set_keepalive(target, now),
        TxCommand::Diag(DiagCommand::ClearLog) => tx.tester.clear_log(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::scenario::MissionCar;

    fn start(city: u64, play: Play) -> Command {
        Command::Start(Start { city, seed: 1, traffic: 5, play })
    }

    fn playing(id: &str) -> Session {
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1, 1, 0);
        session.handle(start(1, Play::Mission { id: id.into(), makes_seed: 1 }));
        assert!(session.mission.is_some(), "{id} exists");
        session
    }

    fn run(session: &mut Session, ms: u32) -> Vec<(CarId, BusEvent)> {
        let mut out = Vec::new();
        for _ in 0..ms {
            session.step(Duration::from_millis(1), &mut out);
        }
        out
    }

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

    #[test]
    fn speed_steps() {
        let mut c = SimControl::default();
        c.faster();
        assert_eq!(c.speed, 2.0);
        c.faster();
        c.faster();
        assert_eq!(c.speed, 4.0);
        for _ in 0..10 {
            c.slower();
        }
        assert_eq!(c.speed, 0.1);
        c.realtime_lock = true;
        assert_eq!(c.effective_speed(), 1.0);
    }

    #[test]
    fn unlocking_counts_only_after_the_doors_have_locked() {
        let mut session = playing("a3-quiet");
        let held = |g: &Session| g.mission.as_ref().unwrap().held[1];
        let locked = |doors_locked| VehicleOutputs { doors_locked, ..Default::default() };
        session.tick_goals(&scene(&locked(false)), 0.5);
        assert_eq!(held(&session), 0.0, "a car that hasn't locked its doors yet isn't a success");
        session.tick_goals(&scene(&locked(true)), 0.5);
        session.tick_goals(&scene(&locked(false)), 0.5);
        assert_eq!(held(&session), 0.5);
    }

    #[test]
    fn an_alert_ends_a_quiet_mission() {
        let mut session = playing("a3-quiet");
        session.tick_goals(&Scene { alerted: true, ..scene(&VehicleOutputs::default()) }, 0.1);
        // Going quiet again afterwards doesn't help, nor do right answers.
        session.tick_goals(&scene(&VehicleOutputs::default()), 0.1);
        session.record(0, Verdict::Correct);
        let active = session.mission.as_ref().unwrap();
        assert!(active.failed == Some(Failure::Noticed) && !active.done[0]);
        assert_eq!(session.news, [News::Failed(Failure::Noticed)], "heard once");
    }

    #[test]
    fn a_right_answer_is_heard_once() {
        let mut session = playing("a5-new-locks");
        session.record(0, Verdict::Wrong("no".into()));
        session.record(0, Verdict::Correct);
        session.record(0, Verdict::Correct);
        assert_eq!(session.news, [News::Wrong, News::Solved]);
    }

    /// Only a forgery that the old key would have got through counts, and the car
    /// mustn't believe it even once.
    #[test]
    fn resisting_takes_an_attack_that_used_to_work() {
        let mut session = playing("a5-new-locks");
        let held = |g: &Session| g.mission.as_ref().unwrap().held[1];
        let showing = |cluster_speed_kph| VehicleOutputs { cluster_speed_kph, ..Default::default() };
        let (calm, fooled) = (showing(0.0), showing(220.0));
        session.tick_goals(&scene(&calm), 1.0);
        assert_eq!(held(&session), 0.0, "no attack, no proof");
        session.tick_goals(&Scene { outdated: true, ..scene(&calm) }, 1.0);
        assert_eq!(held(&session), 1.0);
        session.tick_goals(&Scene { outdated: true, ..scene(&fooled) }, 0.1);
        assert_eq!(held(&session), 0.0, "it was believed");
        session.tick_goals(&Scene { outdated: true, ..scene(&calm) }, 10.0);
        assert!(session.mission.as_ref().unwrap().done[1]);
    }

    #[test]
    fn the_key_has_to_be_refused_not_just_unread() {
        let mut session = playing("a5-shut-the-hatch");
        let calm = VehicleOutputs::default();
        session.tick_goals(&scene(&calm), 1.0);
        assert!(!session.mission.as_ref().unwrap().done[1]);
        session.tick_goals(&Scene { key_refused: true, ..scene(&calm) }, 0.1);
        assert_eq!(session.mission.as_ref().unwrap().done, [false, true]);
    }

    #[test]
    fn the_update_comes_before_its_test() {
        let mut session = playing("a5-signed-off");
        let calm = VehicleOutputs::default();
        // Closing the setting gets the key refused too, but that isn't what's asked here.
        session.tick_goals(&Scene { key_refused: true, ..scene(&calm) }, 0.1);
        assert_eq!(session.mission.as_ref().unwrap().done, [false; 4]);
        session.tick_goals(&Scene { updated: true, ..scene(&calm) }, 0.1);
        session.tick_goals(&Scene { updated: true, key_refused: true, ..scene(&calm) }, 0.1);
        assert_eq!(session.mission.as_ref().unwrap().done, [false, true, true, false]);
    }

    #[test]
    fn the_drivers_own_indicator_is_no_hack() {
        let mut session = playing("a2-blink");
        let out = VehicleOutputs { left_blinking: true, ..Default::default() };
        let stalk = VehicleState { turn_stalk: vehicle_sim::TurnStalk::Left, ..VehicleState::parked(0.0) };
        session.tick_goals(&Scene { state: Some(&stalk), ..scene(&out) }, 0.5);
        assert_eq!(session.mission.as_ref().unwrap().held[0], 0.0);
        session.tick_goals(&Scene { state: Some(&VehicleState::parked(0.0)), ..scene(&out) }, 0.5);
        assert_eq!(session.mission.as_ref().unwrap().held[0], 0.5);
    }

    #[test]
    fn the_getaway_needs_the_right_car_in_time() {
        let mut session = playing("a4-getaway");
        let out = VehicleOutputs { left_blinking: true, right_blinking: true, ..Default::default() };
        session.tick_goals(&Scene { on_target: false, ..scene(&out) }, 0.5);
        let active = session.mission.as_ref().unwrap();
        assert!(active.held[0] == 0.0 && active.feedback[0].is_some());
        session.tick_goals(&scene(&out), 0.5);
        assert_eq!(session.mission.as_ref().unwrap().held[0], 0.5);
        session.tick_goals(&Scene { escaped: true, ..scene(&out) }, 0.5);
        assert_eq!(session.mission.as_ref().unwrap().failed, Some(Failure::Escaped));
    }

    #[test]
    fn reports_need_the_right_car_and_proof() {
        let mut session = playing("a4-odometer");
        let target = session.world.target();
        let other = session.world.cars().iter().map(|c| c.id).find(|&id| Some(id) != target);
        session.world.tap(other.unwrap()).unwrap();
        for car in [None, other, target] {
            session.answer(0, Answer::Car(car)); // the right one isn't tapped yet
            assert!(!session.mission.as_ref().unwrap().done[0], "{car:?}");
        }
        session.world.tap(target.unwrap()).unwrap();
        session.answer(0, Answer::Car(target));
        assert!(session.mission.as_ref().unwrap().done[0]);
    }

    #[test]
    fn readings_are_graded_by_what_the_tap_saw() {
        // A mission that asks for a live value, whichever that is now.
        let campaign = Campaign::load().unwrap();
        let asks = |m: &Mission| m.objectives.iter().position(|o| matches!(o.check, Check::ReadValue { .. }));
        let (id, i) = campaign.missions().find_map(|(_, m)| Some((m.id.clone(), asks(m)?))).unwrap();
        let mut session = playing(&id);
        let Check::ReadValue { signal, .. } = session.definition().unwrap().objectives[i].check.clone() else {
            panic!()
        };
        session.answer(i, Answer::Text("1".into()));
        assert!(session.mission.as_ref().unwrap().feedback[i].as_ref().unwrap().contains("hasn't seen"));

        let seen = run(&mut session, 3000);
        let layout = &session.truth.as_ref().unwrap().layout;
        let (msg, def) = layout.find(semantic(&signal).unwrap()).unwrap();
        let last = seen.iter().rev().find(|(_, e)| e.frame.id() == msg.def.id).unwrap().1.frame;
        let value = def.decode(last.data()).unwrap();
        session.answer(i, Answer::Text(value.to_string()));
        assert!(session.mission.as_ref().unwrap().done[i], "{value}");
    }

    /// The definitions come with the debrief and no sooner, and a signal for its real make.
    #[test]
    fn the_truth_comes_out_at_the_end() {
        let mut session = playing("a1-speed");
        session.answer(0, Answer::Signal(PlayerSignal { id: "7FF".into(), ..Default::default() }));
        let state = session.mission.as_ref().unwrap();
        assert!(!state.finished && state.truths.is_empty() && session.news == [News::Wrong]);
        session.solve();
        let state = session.mission.as_ref().unwrap();
        assert!(state.finished && !state.truths.is_empty());
        assert_eq!(session.news.last(), Some(&News::Finished));
    }

    #[test]
    fn hints_run_out() {
        let mut session = playing("a1-speed");
        for _ in 0..5 {
            session.handle(Command::Hint(0));
        }
        session.handle(Command::Hint(99));
        assert_eq!(session.mission.as_ref().unwrap().hints[0], 3);
        assert!(session.news.len() == 3 && session.news.iter().all(|n| *n == News::Hint));
    }

    #[test]
    fn taps_follow_the_missions_rules() {
        let mut session = playing("a1-speed");
        let other = session.world.cars().iter().find(|c| !c.tapped()).unwrap().id;
        session.handle(Command::Tap(other));
        assert!(matches!(session.news[..], [News::Refused(_)]) && session.taps().len() == 1);

        session.handle(start(2, Play::Sandbox { car: MissionCar::Merlin, makes_seed: 1 }));
        assert!(session.mission.is_none() && session.news.is_empty());
        let first = session.world.active().unwrap();
        let other = session.world.cars().iter().find(|c| !c.tapped()).unwrap().id;
        session.handle(Command::Tap(other));
        assert_eq!((session.world.active(), session.taps().len()), (Some(other), 2));
        session.handle(Command::Untap(first));
        assert_eq!(session.taps().len(), 1, "the sandbox's own car is just a car");
    }

    /// What's sent goes to the bus it was meant for, whatever is being viewed.
    #[test]
    fn transmitting_names_its_bus() {
        let mut session = playing("a1-speed");
        session.handle(start(1, Play::Sandbox { car: MissionCar::Merlin, makes_seed: 1 }));
        let car = session.world.active().unwrap();
        session.handle(Command::ViewBus(BusId(0)));
        let request = TxCommand::Diag(DiagCommand::Request(crate::sim::tester::Target::Everyone, vec![0x3E, 0]));
        session.handle(Command::Transmit { car, bus: BusId(2), command: request.clone() });
        session.handle(Command::Transmit { car, bus: BusId(9), command: request.clone() });
        session.handle(Command::Transmit { car: 9999, bus: BusId(0), command: request });
        let asked = |bus: usize| session.world.car(car).unwrap().full().unwrap().tx[bus].tester.log().count();
        assert_eq!([asked(0), asked(1)], [0, 0]);
        assert!(asked(2) > 0);
    }

    #[test]
    fn the_getaway_is_still_announced_once_it_has_begun() {
        let mut session = playing("a4-getaway");
        let at = session.flees_at.expect("it's going to flee");
        while session.world.now() <= at + Duration::from_secs(1) {
            session.world.step(Duration::from_millis(20), &mut Vec::new());
        }
        assert_eq!((session.world.flees_at(), session.flees_at), (None, Some(at)));
    }

    #[test]
    fn an_unknown_mission_changes_nothing() {
        let mut session = playing("a1-speed");
        session.handle(start(1, Play::Mission { id: "gone".into(), makes_seed: 1 }));
        assert_eq!((session.run, session.mission.unwrap().id.as_str()), (1, "a1-speed"));
    }

    #[test]
    fn the_title_screen_runs_at_normal_speed() {
        let mut session = playing("a1-speed");
        session.handle(Command::Time(TimeCommand::Step));
        session.handle(Command::Time(TimeCommand::SetSpeed(4.0)));
        session.handle(start(1, Play::Nothing));
        assert_eq!(session.control, SimControl::default());
        assert!(session.world.active().is_none());
    }
}
