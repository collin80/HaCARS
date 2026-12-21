//! One game: the world, its clock, and the mission being played in it.
//!
//! The session knows the answers and does the grading. Its players only hear how
//! it went (see [`link`](crate::link)).
//!
//! Several clients can be connected. What they share is in [`Session`], and what
//! each has for itself in `Client`.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Duration;

use can_core::{BusEvent, BusId, CanFrame, CanId, NodeId, SimTime};
use vehicle_sim::lanner::{CLUSTER_FIRMWARE, cluster_update};
use vehicle_sim::{DriverInput, VehicleOutputs, VehicleState};

use crate::event::{Event, Phase};
use crate::heist::{self, Lobby, Opponent};
use crate::link::{
    Answer, ClientId, ClientInfo, Command, DiagCommand, News, Notebook, Play, Seat, Start, TapInfo, TapNote,
    TimeCommand, TxCommand, Update,
};
use crate::mission::data::{Campaign, Check, Choice, Goal, Mission, semantic};
use crate::mission::grade::{self, Verdict};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::mission::score::Sheet;
use crate::sim::cities::City;
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::{Scenario, Setup, TRAFFIC};
use crate::sim::tester::{Exchange, Target};
use crate::sim::transmit::{Transmitter, TxJobView};
use crate::sim::world::{CarId, FullCar, World};

/// Most frames kept for a client that doesn't take them. Past this, it loses the oldest.
const MAX_WAITING: usize = 200_000;
/// Milliseconds advanced by one press of the step key.
const STEP_MS: u32 = 10;
const MAX_PENDING_STEPS: u32 = 1000;
/// Limits on what a team can keep going. Nobody should meet them.
const MAX_JOBS: usize = 100;
const MAX_ONCE: usize = 1000;
/// Frames of a program that are waiting. (It sends no more than fit on the bus.)
const MAX_SCRIPTED: usize = 5000;
pub const MAX_SIGNALS: usize = 5000;

/// For whoever goes on playing.
const OVER: &str = "The event is over.";

pub const SPEEDS: [f64; 6] = [0.1, 0.25, 0.5, 1.0, 2.0, 4.0];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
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
                self.pending_steps = (self.pending_steps + STEP_MS).min(MAX_PENDING_STEPS);
            }
            TimeCommand::Faster => self.faster(),
            TimeCommand::Slower => self.slower(),
            TimeCommand::SetSpeed(s) => self.speed = s,
            TimeCommand::SetRealtimeLock(on) => self.realtime_lock = on,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// Intrusion detection raised an alert in a mission that must stay quiet.
    Noticed,
    /// The getaway car reached the expressway.
    Escaped,
}

/// How far the player is in a mission.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MissionState {
    pub id: String,
    pub done: Vec<bool>,
    /// What was wrong with the last answer to each objective.
    pub feedback: Vec<Option<String>>,
    /// The hints revealed per objective, and how many there are. The rest of the text never
    /// leaves the session, because it may cost points.
    pub hints: Vec<Vec<String>>,
    pub hint_counts: Vec<usize>,
    /// Seconds a `Cause` or `Resist` objective has been held so far.
    pub held: Vec<f32>,
    pub finished: bool,
    /// Set when the mission can't be finished any more. Only a restart helps.
    pub failed: Option<Failure>,
    /// The real definitions of the signals that were asked for, once it's finished.
    pub truths: Vec<String>,
    /// Seconds until the next answer is taken, after a wrong one in a challenge.
    pub wait: f32,
}

impl MissionState {
    pub fn new(mission: &Mission) -> Self {
        let objectives = mission.objectives.len();
        Self {
            id: mission.id.clone(),
            done: vec![false; objectives],
            feedback: vec![None; objectives],
            hints: vec![Vec::new(); objectives],
            hint_counts: mission.objectives.iter().map(|o| o.hints.len()).collect(),
            held: vec![0.0; objectives],
            finished: false,
            failed: None,
            truths: Vec::new(),
            wait: 0.0,
        }
    }
}

/// What the live objectives look at.
struct Scene<'a> {
    /// What the car that the mission is about does, and what it's really doing.
    outputs: &'a VehicleOutputs,
    state: Option<&'a VehicleState>,
    /// Its intrusion detection has raised an alert.
    alerted: bool,
    escaped: bool,
    /// It's refusing forgeries that it would have believed before its key was changed.
    outdated: bool,
    /// Both ways to read the network key were refused when last tried.
    key_refused: bool,
    /// An ECU has installed a software update.
    updated: bool,
    /// The player is making some other car flash its hazards.
    wrong_car_flashes: bool,
}

/// How long a refused forgery counts as "now".
const OUTDATED_FOR: Duration = Duration::from_millis(250);

/// What a team is sending on one bus, as an update tells it.
#[derive(Default)]
struct Sending {
    jobs: Vec<TxJobView>,
    diag_log: Vec<Exchange>,
    keeping_alive: Option<Target>,
}

impl Sending {
    fn on(tx: &Transmitter) -> Self {
        Self {
            jobs: tx.views(),
            diag_log: tx.tester.log().cloned().collect(),
            keeping_alive: tx.tester.keeping_alive(),
        }
    }
}

/// One computer connected to the session.
struct Client {
    id: ClientId,
    name: String,
    /// It lost its connection, and may come back.
    away: bool,
    /// The tapped car it's looking at. If the tap is gone, it sees the first one there is.
    car: Option<CarId>,
    /// The bus it looks at on each car, if not the usual one.
    buses: HashMap<CarId, BusId>,
    /// How many frames it has seen go by, whether it took them or lost them.
    read: u64,
    lost: u64,
    /// How many have surely arrived. The rest are kept, in case they have to be sent again.
    confirmed: u64,
    /// Whether it says what has arrived. In this process, everything does.
    confirms: bool,
    /// Counts its connections. Only the last may take updates.
    connection: u32,
    /// What it hasn't been told yet.
    news: Vec<News>,
    /// The version of the notebook it has, and of the leaderboard.
    notebook: u64,
    ranking: u64,
}

pub struct Session {
    campaign: Campaign,
    pub world: World,
    pub control: SimControl,
    mission: Option<MissionState>,
    /// Counts the starts.
    run: u32,
    play: Play,
    started_by: Option<ClientId>,
    city: City,
    /// The car that the mission is about, and that answers are graded against.
    subject: Option<CarId>,
    /// When the getaway car makes for the expressway. It stays known once it has.
    flees_at: Option<SimTime>,
    /// Whether the doors have been locked yet. Unlocking only counts after that.
    seen_locked: bool,
    /// The latest frame of every message on every tapped bus, for grading readings.
    frames: HashMap<(CarId, BusId, CanId), CanFrame>,
    /// How long each challenge takes no answers, in the player's time. Starting it again
    /// doesn't shorten that.
    waits: HashMap<String, Duration>,

    clients: Vec<Client>,
    last_client: u32,
    /// Who sits in the driver's seat.
    driver: Option<ClientId>,
    notebook: Notebook,
    /// Whether the notebook is anybody's: nothing is written while nothing is played.
    playing: bool,
    /// Grows with every change to the notebook.
    notebook_version: u64,
    taps_named: u32,
    /// The traffic that some client hasn't seen yet, and how many frames came before it.
    waiting: VecDeque<(CarId, BusEvent)>,
    gone: u64,
    /// The same count when this game began.
    began: u64,
    /// The competition this is part of, and as which player.
    event: Option<(Arc<Event>, String)>,
    /// Where the other teams on this server are, and what they know this one as.
    lobby: Option<(Arc<Lobby>, String)>,
    /// The place in a heist. Its world is then the one that's played in, and `world` only
    /// stands in the background.
    heist: Option<heist::Seat>,
}

impl Session {
    /// Nothing but traffic, in the city `net`, which is number `city`.
    pub fn new(net: Arc<RoadNetwork>, city: City, seed: u64, traffic: usize) -> Self {
        Self {
            campaign: Campaign::load().unwrap_or_else(|e| panic!("built-in missions are broken: {e}")),
            world: World::new(net, seed, traffic),
            control: SimControl::default(),
            mission: None,
            run: 0,
            play: Play::Nothing,
            started_by: None,
            city,
            subject: None,
            flees_at: None,
            seen_locked: false,
            frames: HashMap::new(),
            waits: HashMap::new(),
            clients: Vec::new(),
            last_client: 0,
            driver: None,
            notebook: Notebook::default(),
            playing: false,
            notebook_version: 1,
            taps_named: 0,
            waiting: VecDeque::new(),
            gone: 0,
            began: 0,
            event: None,
            lobby: None,
            heist: None,
        }
    }

    /// Lets this team, by its name, play against the others on its server.
    pub fn enter_lobby(&mut self, lobby: Arc<Lobby>, team: &str) {
        self.lobby = Some((lobby, team.into()));
    }

    /// Makes this the session of a player in a competition, and takes up what they have
    /// done in it. From now on the event's rules apply, whatever a client asks for.
    pub fn enter_event(&mut self, event: Arc<Event>, player: &str) {
        if let Some((progress, waits)) = event.resume(player) {
            self.waits = waits.into_iter().collect();
            self.write(|n| n.progress = progress);
        }
        if let Err(e) = self.campaign.add_hints(event.hints()) {
            unreachable!("the event has checked them: {e}");
        }
        self.event = Some((event, player.into()));
    }

    /// What somebody may start in a competition, or why they can't. Only the choice of a
    /// challenge is theirs. The save is the event's, or they could bring points along.
    fn by_the_rules(&self, event: &Event, start: &Start) -> Result<Start, String> {
        if let Play::Mission(id) = &start.play {
            if !event.plan().challenges.contains(id) {
                return Err("That isn't part of this event.".into());
            }
            match event.phase() {
                Phase::Before(_) => return Err("The event hasn't begun yet.".into()),
                Phase::Over => return Err(OVER.into()),
                Phase::Open(_) => {}
            }
        } else if start.play != Play::Nothing {
            return Err("An event has only challenges.".into());
        }
        let progress = self.notebook.progress.clone();
        // Another try has other traffic and other random numbers, so that nothing an ECU
        // said in the last one can simply be repeated. Hashed, because traffic can be seen,
        // and mustn't lead back to the makes.
        let mut seed = DefaultHasher::new();
        (progress.makes_seed, self.run).hash(&mut seed);
        let seed = seed.finish();
        Ok(Start { city: event.plan().city, seed, traffic: TRAFFIC, progress, play: start.play.clone() })
    }

    /// Whether answers, hints and goals count now. Outside of events they always do.
    fn is_open(&self) -> bool {
        self.event.as_ref().is_none_or(|(event, _)| event.is_open())
    }

    /// Gives the event what has changed.
    fn report(&self) {
        if let Some((event, player)) = &self.event {
            let waits: BTreeMap<String, u64> =
                self.waits.iter().map(|(id, left)| (id.clone(), left.as_secs())).collect();
            event.keep(player, &self.notebook.progress, waits);
        }
    }

    /// Connects a client. It sees the traffic from now on.
    pub fn join(&mut self, name: &str) -> ClientId {
        self.last_client += 1;
        let id = ClientId(self.last_client);
        self.clients.push(Client {
            id,
            name: name.into(),
            away: false,
            car: self.world.active(),
            buses: HashMap::new(),
            read: self.gone + self.waiting.len() as u64,
            lost: 0,
            confirmed: self.gone + self.waiting.len() as u64,
            confirms: false,
            connection: 0,
            news: Vec::new(),
            notebook: 0,
            ranking: 0,
        });
        self.tell_others(id, "joined");
        id
    }

    /// Disconnects a client. What it was sending goes on.
    pub fn leave(&mut self, id: ClientId) {
        self.leave_seat(id);
        self.tell_others(id, "left");
        self.clients.retain(|c| c.id != id);
        self.forget_seen();
    }

    /// Notes that a client's connection was lost, or that it's back. It keeps its view,
    /// and the traffic waits for it.
    pub fn set_away(&mut self, id: ClientId, away: bool) {
        let Some(client) = self.client_mut(id).filter(|c| c.away != away) else { return };
        client.away = away;
        // What was on its way to it may be lost.
        (client.notebook, client.ranking) = (0, 0);
        if away {
            self.leave_seat(id);
        }
        self.tell_others(id, if away { "lost the connection" } else { "is back" });
    }

    /// Begins a connection over which things can get lost, for a client that has got as
    /// far as frame `seen`. Returns the connection's number, for [`update_over`](Self::update_over).
    pub fn resume(&mut self, id: ClientId, seen: Option<u64>) -> u32 {
        let began = self.began;
        let Some(client) = self.client_mut(id) else { return 0 };
        client.confirms = true;
        if let Some(seen) = seen {
            client.read = seen.max(began).min(client.read);
        }
        client.connection += 1;
        client.connection
    }

    /// Notes that a client has got every frame up to number `seen`.
    pub fn confirm(&mut self, id: ClientId, seen: u64) {
        if let Some(client) = self.client_mut(id) {
            client.confirmed = seen.min(client.read).max(client.confirmed);
        }
        self.forget_seen();
    }

    /// An [`update`](Self::update) for a connection, unless there has been a newer one.
    pub fn update_over(&mut self, id: ClientId, connection: u32) -> Option<Update> {
        self.client(id).filter(|c| c.connection == connection)?;
        self.update(id)
    }

    /// Whether nobody is there to play. The world waits for them.
    pub fn deserted(&self) -> bool {
        self.clients.iter().all(|c| c.away)
    }

    /// Tells everybody else what `who` did, like "paused".
    fn tell_others(&mut self, who: ClientId, what: &str) {
        let Some(name) = self.client(who).map(|c| c.name.clone()) else { return };
        for other in self.clients.iter_mut().filter(|c| c.id != who) {
            other.news.push(News::Teammate(format!("{name} {what}")));
        }
    }

    fn tell_all(&mut self, news: News) {
        for client in &mut self.clients {
            client.news.push(news.clone());
        }
    }

    fn refuse(&mut self, who: ClientId, why: String) {
        if let Some(client) = self.client_mut(who) {
            client.news.push(News::Refused(why));
        }
    }

    fn client(&self, id: ClientId) -> Option<&Client> {
        self.clients.iter().find(|c| c.id == id)
    }

    fn client_mut(&mut self, id: ClientId) -> Option<&mut Client> {
        self.clients.iter_mut().find(|c| c.id == id)
    }

    /// The car and the bus that a client is looking at.
    pub fn viewed(&self, id: ClientId) -> Option<(CarId, BusId)> {
        self.view_of(self.client(id)?)
    }

    fn view_of(&self, client: &Client) -> Option<(CarId, BusId)> {
        if let Some(heist) = &self.heist {
            return heist.view_of(client.car, &client.buses);
        }
        let tapped = |id: CarId| Some((id, self.world.car(id)?.full()?));
        let (car, full) = client.car.and_then(tapped).or_else(|| tapped(*self.world.taps().first()?))?;
        let bus = client.buses.get(&car).copied().filter(|&bus| full.reaches(bus));
        Some((car, bus.unwrap_or(full.bus)))
    }

    /// Does what a client asks, if that's possible.
    pub fn handle(&mut self, from: ClientId, command: Command) {
        if self.client(from).is_none() {
            return;
        }
        let Some(command) = self.handle_heist(from, command) else { return };
        match command {
            Command::Start(start) => self.start(from, start),
            Command::Time(time) => {
                let before = self.control.clone();
                self.control.apply(time);
                if self.control != before {
                    let what = describe_time(&before, &self.control);
                    self.tell_others(from, &what);
                }
            }
            Command::Drive(input) => {
                if self.driver.is_none() && self.world.player_input().is_some() {
                    self.driver = Some(from);
                    self.tell_others(from, "took the driver's seat");
                }
                if self.driver == Some(from) {
                    self.world.set_player_input(input);
                }
            }
            Command::LeaveSeat => self.leave_seat(from),
            Command::TakeWheel(id) => self.take_wheel(from, id),
            Command::Tap(id) => {
                let tapped = if self.can_tap() {
                    self.world.tap(id)
                } else {
                    Err("This mission's tap stays on its car.".into())
                };
                match tapped {
                    Ok(()) => {
                        self.name_taps();
                        self.look(from, id);
                    }
                    Err(why) => self.refuse(from, why),
                }
            }
            Command::Untap(id) => {
                let viewers = self.clients.iter().filter(|c| self.view_of(c).is_some_and(|(car, _)| car == id));
                let viewers: Vec<ClientId> = viewers.map(|c| c.id).filter(|&c| c != from).collect();
                match self.world.untap(id) {
                    Ok(()) => {
                        if self.world.player_car().is_none() {
                            self.driver = None;
                        }
                        self.frames.retain(|(car, ..), _| *car != id);
                        self.name_taps();
                        let name = self.client(from).map_or_else(String::new, |c| c.name.clone());
                        for viewer in viewers {
                            self.refuse(viewer, format!("{name} removed the tap you were looking at."));
                        }
                    }
                    Err(why) => self.refuse(from, why),
                }
            }
            Command::View(id) => self.look(from, id),
            Command::ViewBus(bus) => {
                let Some((car, _)) = self.viewed(from) else { return };
                let reaches = self.world.car(car).and_then(|c| c.full()).is_some_and(|f| f.reaches(bus));
                if let Some(client) = self.client_mut(from).filter(|_| reaches) {
                    client.buses.insert(car, bus);
                }
            }
            Command::Transmit { car, bus, command } => {
                let now = self.world.now();
                let Some(tx) = self.world.transmitter(car, bus) else { return };
                if !transmit(tx, now, command) {
                    self.refuse(from, TOO_MUCH.into());
                }
            }
            Command::Inject { car, bus, frames } => self.inject(car, bus, frames),
            Command::Heist(_) => {}
            Command::Answer { objective, answer } => self.answer(from, objective, answer),
            Command::Hint(objective) => self.hint(from, objective),
            Command::KeepSignal(_) if self.notebook.progress.signals.len() >= MAX_SIGNALS => {
                self.refuse(from, "There are too many saved signals.".into());
            }
            Command::KeepSignal(signal) => self.write(|n| n.progress.remember_signal(signal)),
            Command::ForgetSignal(signal) => self.write(|n| n.progress.signals.retain(|s| *s != signal)),
            Command::Decide { choice, option } => {
                let asked = |c: &Choice| c.id == choice && c.options.iter().any(|o| o.id == option);
                if self.campaign.missions().filter_map(|(_, m)| m.choice.as_ref()).any(asked) {
                    self.write(|n| {
                        n.progress.choices.insert(choice, option);
                    });
                }
            }
            Command::NoteTap(id, note) => {
                if self.notebook.taps.contains_key(&id) {
                    self.write(|n| {
                        n.taps.insert(id, note);
                    });
                }
            }
        }
    }

    /// The same in a heist, where the world is another. Returns the commands that are nothing
    /// special there.
    fn handle_heist(&mut self, from: ClientId, command: Command) -> Option<Command> {
        let Some(heist) = &self.heist else { return Some(command) };
        let done = match command {
            // It's the other team's time too.
            Command::Time(_) => Err("A heist can't be stopped, nor sped up.".into()),
            Command::Drive(input) => {
                heist.drive(from, input);
                Ok(())
            }
            Command::LeaveSeat => {
                self.leave_seat(from);
                Ok(())
            }
            Command::TakeWheel(car) => heist.get_in(from, car),
            Command::Tap(car) => heist.tap(car).map(|()| {
                self.name_taps();
                self.look(from, car);
            }),
            Command::Untap(car) => heist.untap(car).map(|()| self.name_taps()),
            Command::ViewBus(bus) => {
                let car = self.viewed(from).map(|(car, _)| car).filter(|&car| heist.reaches(car, bus));
                if let (Some(car), Some(client)) = (car, self.client_mut(from)) {
                    client.buses.insert(car, bus);
                }
                Ok(())
            }
            Command::Transmit { car, bus, command } => {
                match heist.transmit(car, bus, |tx, now| transmit(tx, now, command)) {
                    Some(false) => Err(TOO_MUCH.into()),
                    _ => Ok(()),
                }
            }
            Command::Heist(command) => heist.command(from, command),
            command => return Some(command),
        };
        if let Err(why) = done {
            self.refuse(from, why);
        }
        None
    }

    /// Puts frames from real tools on a bus of a tapped car.
    pub fn inject(&mut self, car: CarId, bus: BusId, frames: impl IntoIterator<Item = CanFrame>) {
        if let Some(heist) = &self.heist {
            return heist.inject(car, bus, frames);
        }
        for frame in frames {
            self.world.inject(car, bus, frame, NodeId::EXTERNAL);
        }
    }

    /// Changes the notebook, and has everybody told.
    fn write(&mut self, change: impl FnOnce(&mut Notebook)) {
        change(&mut self.notebook);
        self.notebook_version += 1;
        self.report();
    }

    /// Turns a client to a tapped car.
    fn look(&mut self, who: ClientId, car: CarId) {
        let tapped = match &self.heist {
            Some(heist) => heist.taps().iter().any(|t| t.id == car),
            None => self.world.car(car).is_some_and(|c| c.tapped()),
        };
        if let Some(client) = self.client_mut(who).filter(|_| tapped) {
            client.car = Some(car);
        }
    }

    /// Names new taps "Tap 1", "Tap 2"…, and forgets removed ones.
    fn name_taps(&mut self) {
        let taps: Vec<CarId> = self.taps().iter().map(|t| t.id).collect();
        let van = self.heist.as_ref().map(heist::Seat::van);
        let mut count = self.taps_named;
        self.write(|n| {
            n.taps.retain(|id, _| taps.contains(id));
            for id in taps {
                n.taps.entry(id).or_insert_with(|| {
                    if Some(id) == van {
                        return TapNote { name: "Van".into(), note: String::new() };
                    }
                    count += 1;
                    TapNote { name: format!("Tap {count}"), note: String::new() }
                });
            }
        });
        self.taps_named = count;
    }

    fn in_sandbox(&self) -> bool {
        matches!(self.play, Play::Sandbox(_))
    }

    /// Has a client drive a tapped car instead of the autopilot.
    fn take_wheel(&mut self, who: ClientId, id: CarId) {
        if !self.in_sandbox() {
            return self.refuse(who, "You can only take the wheel in the sandbox.".into());
        }
        if let Some(mate) = self.driver.filter(|&d| d != who).and_then(|d| self.client(d)) {
            let why = format!("{} is driving already.", mate.name);
            return self.refuse(who, why);
        }
        match self.world.take_wheel(id) {
            Ok(()) => {
                self.look(who, id);
                if self.driver.replace(who).is_none() {
                    self.tell_others(who, "took the wheel");
                }
            }
            Err(why) => self.refuse(who, why),
        }
    }

    /// Frees the driver's seat if `who` sits in it. Nobody's foot is on a pedal then, and in
    /// the sandbox, where the car is out in the traffic, the autopilot takes over.
    fn leave_seat(&mut self, who: ClientId) {
        if let Some(heist) = &self.heist {
            if heist.get_out(who) {
                self.tell_others(who, "got out");
            }
            return;
        }
        if self.driver != Some(who) {
            return;
        }
        self.driver = None;
        if self.in_sandbox() {
            self.world.release_wheel();
        } else if let Some(input) = self.world.player_input().cloned() {
            self.world.set_player_input(DriverInput {
                throttle: 0.0,
                brake: 0.0,
                horn: false,
                start: false,
                steers: false,
                ..input
            });
        }
        self.tell_others(who, "left the driver's seat");
    }

    /// How things are for one client, and what has happened since it last asked.
    /// `None` if it isn't connected. (The bridges aren't the session's.)
    pub fn update(&mut self, id: ClientId) -> Option<Update> {
        let view = self.viewed(id);
        let end = self.gone + self.waiting.len() as u64;
        let client = self.clients.iter_mut().find(|c| c.id == id)?;
        let skip = client.read.saturating_sub(self.gone) as usize;
        client.lost += self.gone.saturating_sub(client.read);
        client.read = end;
        if !client.confirms {
            client.confirmed = end;
        }
        let events = self.waiting.range(skip..).copied().collect();
        let news = std::mem::take(&mut client.news);
        let events_dropped = client.lost;
        // An empty notebook must never reach someone who'd save it over a real one.
        let changed = (self.playing || self.event.is_some())
            && std::mem::replace(&mut client.notebook, self.notebook_version) != self.notebook_version;
        let ranking = self.event.as_ref().and_then(|(event, _)| {
            let (version, ranking) = event.ranking();
            (std::mem::replace(&mut client.ranking, version) != version).then_some(ranking)
        });
        self.forget_seen();

        let world = &self.world;
        let active = view.map(|(car, _)| car);
        let sending = match (&self.heist, view) {
            (Some(heist), Some((car, bus))) => heist.transmit(car, bus, |tx, _| Sending::on(tx)),
            (None, Some((car, bus))) => world.car(car).and_then(|c| c.full()?.tx.get(bus.index())).map(Sending::on),
            (_, None) => None,
        }
        .unwrap_or_default();
        let (heist, car, cars, seat, watched) = match &self.heist {
            Some(heist) => {
                let view = heist.view(id, view);
                let seat = view.seat.map(|(car, input)| Seat { car, driver: Some(id), input });
                // Whatever is in the console, the camera stays with whoever drives.
                let watched = seat.as_ref().map(|s| s.car).or(active);
                (Some(view.info), view.car, view.cars, seat, watched)
            }
            None => {
                let input = world.player_car().zip(world.player_input());
                let seat = input.map(|(car, input)| Seat { car, driver: self.driver, input: input.clone() });
                (None, world.snapshot(view), world.views(), seat, world.watched_from(active))
            }
        };
        Some(Update {
            run: self.run,
            play: self.play.clone(),
            city: self.city,
            started_by: self.started_by,
            you: id,
            clients: self.clients.iter().map(|c| self.describe(c)).collect(),
            seat,
            notebook: changed.then(|| Box::new(self.notebook_for_clients())),
            car,
            cars,
            taps: self.taps(),
            active,
            watched,
            roster: world.roster().to_vec(),
            flees_at: self.flees_at,
            mission: self.mission.clone(),
            heist,
            event: self.event.as_ref().map(|(event, player)| event.info(player)),
            ranking,
            control: self.control.clone(),
            bridges: Vec::new(),
            tx_jobs: sending.jobs,
            diag_log: sending.diag_log,
            keeping_alive: sending.keeping_alive,
            events,
            seen: end,
            events_dropped,
            news,
        })
    }

    fn notebook_for_clients(&self) -> Notebook {
        match self.event {
            Some(_) => {
                Notebook { progress: Event::for_client(&self.notebook.progress), taps: self.notebook.taps.clone() }
            }
            None => self.notebook.clone(),
        }
    }

    fn describe(&self, client: &Client) -> ClientInfo {
        ClientInfo {
            id: client.id,
            name: client.name.clone(),
            away: client.away,
            viewing: self.view_of(client).map(|(car, _)| car),
        }
    }

    /// Drops the traffic that has reached every client, and the oldest if there's too much.
    fn forget_seen(&mut self) {
        let end = self.gone + self.waiting.len() as u64;
        let seen = self.clients.iter().map(|c| c.confirmed).min().unwrap_or(end);
        let n = (seen.saturating_sub(self.gone) as usize).max(self.waiting.len().saturating_sub(MAX_WAITING));
        self.waiting.drain(..n);
        self.gone += n as u64;
    }

    /// Leaves the world for a fresh one. A mission that doesn't exist changes nothing.
    fn start(&mut self, from: ClientId, mut start: Start) {
        if let Some((event, _)) = &self.event {
            start = match self.by_the_rules(event, &start) {
                Ok(start) => start,
                Err(why) => return self.refuse(from, why),
            };
        }
        let makes_seed = start.progress.makes_seed;
        let (setup, mission) = match &start.play {
            Play::Nothing => (None, None),
            Play::Sandbox(car) => (
                Some(Setup {
                    scenario: Scenario::Driving,
                    car: *car,
                    traffic: start.traffic,
                    makes_seed,
                    ..Default::default()
                }),
                None,
            ),
            Play::Mission(id) => {
                let Some(m) = self.campaign.playable(id) else { return };
                let state = MissionState::new(m);
                (Some(m.setup(start.traffic, makes_seed)), Some(state))
            }
            Play::Heist(against) => return self.start_heist(from, *against, start.city),
        };
        self.heist = None;
        start.city = start.city.without_lots();
        let net =
            if start.city == self.city { Arc::clone(&self.world.net) } else { Arc::new(RoadNetwork::new(start.city)) };
        let world = match setup {
            Some(setup) => setup.build(&net, start.seed),
            None => World::new(net, start.seed, start.traffic),
        };
        self.enter_world(start, world, mission);
        self.started_by = Some(from);
        let what = match (&self.play, self.definition()) {
            (Play::Mission(_), Some(m)) => format!("started \u{201c}{}\u{201d}", m.title),
            (Play::Sandbox(_), _) => "opened the sandbox".into(),
            _ => "ended the game".into(),
        };
        self.tell_others(from, &what);
    }

    /// Puts everybody into a fresh world.
    fn enter_world(&mut self, start: Start, world: World, mission: Option<MissionState>) {
        (self.city, self.world) = (start.city, world);
        if mission.is_none() {
            self.world.unlock_all(); // sandbox: the red hatchback is just a car
        }
        self.subject = self.world.target().or(self.world.active());
        self.flees_at = self.world.flees_at();
        if start.play == Play::Nothing {
            (self.control.paused, self.control.speed) = (false, 1.0);
        }
        self.control.pending_steps = 0;
        self.mission = mission;
        self.seen_locked = false;
        self.frames.clear();
        self.driver = None;
        self.gone += self.waiting.len() as u64;
        self.waiting.clear();
        self.began = self.gone;
        for client in &mut self.clients {
            client.car = self.world.active();
            (client.read, client.confirmed) = (self.gone, self.gone);
            client.buses.clear();
            client.news.clear();
        }
        let mut progress = start.progress;
        let ours = &mut self.notebook.progress;
        if self.playing && ours.makes_seed == progress.makes_seed {
            // The same save goes on. A teammate may have written in it a moment ago.
            (ours.mission, ours.welcomed) = (progress.mission, progress.welcomed);
            progress = std::mem::take(ours);
        } else if self.event.is_none() {
            self.waits.clear();
        }
        self.playing = start.play != Play::Nothing;
        self.notebook = Notebook { progress, ..Default::default() };
        self.resume_sheet();
        self.taps_named = 0;
        self.name_taps();
        self.run += 1;
        self.play = start.play;
    }

    /// Takes a place in a heist.
    fn start_heist(&mut self, from: ClientId, against: Opponent, city: City) {
        let seat = match (against, &self.lobby) {
            (Opponent::Team, None) => {
                return self.refuse(from, "To play against another team, both have to join the same server.".into());
            }
            (Opponent::Team, Some((lobby, team))) => {
                self.heist = None; // so that we don't meet ourselves
                lobby.enter(team, city)
            }
            (Opponent::Practice, Some((lobby, team))) => lobby.practice(team, city),
            (Opponent::Practice, None) => match heist::practice_rules() {
                Ok(rules) => Lobby::new(rules).practice("You", city),
                Err(why) => return self.refuse(from, why),
            },
        };
        self.playing = false;
        let progress = Progress { name: "Heist".into(), ..Default::default() }.with_makes();
        self.control = SimControl::default();
        // This one only has to be there.
        let world = World::new(seat.net(), 0, 0);
        let city = seat.city();
        seat.board(from);
        self.heist = Some(seat);
        self.enter_world(Start { city, seed: 0, traffic: 0, progress, play: Play::Heist(against) }, world, None);
        self.started_by = Some(from);
        self.tell_others(from, "started a heist");
    }

    /// Advances the world by `dt`, and appends the traffic of the tapped cars to `out`.
    pub fn step(&mut self, dt: Duration, out: &mut Vec<(CarId, BusEvent)>) {
        let before = out.len();
        match &self.heist {
            Some(heist) => heist.step(dt, out),
            None => self.world.step(dt, out),
        }
        if self.mission.is_some() {
            self.frames.extend(out[before..].iter().map(|(id, e)| ((*id, e.bus, e.frame.id()), e.frame)));
        }
        if !self.clients.is_empty() {
            self.waiting.extend(&out[before..]);
            if self.waiting.len() > MAX_WAITING {
                self.forget_seen();
            }
        }
    }

    pub fn taps(&self) -> Vec<TapInfo> {
        if let Some(heist) = &self.heist {
            return heist.taps();
        }
        let anonymous = self.world.anonymous_taps();
        let tapped = self.world.cars().iter().filter(|c| c.tapped());
        tapped.map(|c| TapInfo { id: c.id, locked: c.locked, anonymous }).collect()
    }

    /// The car that the mission is about, if it's tapped.
    fn subject(&self) -> Option<&FullCar> {
        self.world.car(self.subject?)?.full()
    }

    /// The mission being played, as it's written.
    fn definition(&self) -> Option<&Mission> {
        self.campaign.playable(&self.mission.as_ref()?.id)
    }

    /// Whether the player may tap cars of their own choosing.
    fn can_tap(&self) -> bool {
        self.definition().is_none_or(Mission::free_taps)
    }

    fn hint(&mut self, from: ClientId, i: usize) {
        if !self.is_open() {
            return self.refuse(from, OVER.into());
        }
        let Some(shown) = self.mission.as_ref().and_then(|m| m.hints.get(i)).map(Vec::len) else { return };
        let next = self.definition().and_then(|m| m.objectives.get(i)?.hints.get(shown)).cloned();
        if let (Some(active), Some(text)) = (&mut self.mission, next) {
            active.hints[i].push(text);
            let id = active.id.clone();
            if self.definition().is_some_and(Mission::is_challenge) {
                // After it's solved, they're free.
                return self.mark(|sheet| sheet.reveal(i));
            }
            self.write(|n| {
                let used = n.progress.hints_used.entry(id).or_default();
                *used = used.saturating_add(1);
            });
        }
    }

    /// Grades the player's answer to objective `i`. One that doesn't fit the question is ignored.
    fn answer(&mut self, from: ClientId, i: usize, answer: Answer) {
        if !self.is_open() {
            return self.refuse(from, OVER.into());
        }
        let Some(check) = self.definition().and_then(|m| m.objectives.get(i)).map(|o| o.check.clone()) else { return };
        if self.mission.as_ref().is_some_and(|m| m.wait > 0.0 || (self.scores() && m.done[i])) {
            return; // the player sees how long they have to wait
        }
        let verdict = match (check, answer) {
            (check, Answer::Text(text)) => match self.grade_text(&check, &text, self.viewed(from)) {
                Some(verdict) => verdict,
                None => return,
            },
            (check, Answer::Signal(signal)) if check.wants_signal() => {
                let Some(layout) = self.subject().map(|f| f.vehicle.layout()) else { return };
                let verdict = match check {
                    Check::PlaceSignal(name) => grade::grade_placement(layout, &name, &signal),
                    Check::FindSignal(names) => {
                        let wanted: Vec<_> = names.iter().filter_map(|n| semantic(n)).collect();
                        grade::grade_signal(layout, &wanted, &signal)
                    }
                    _ => return,
                };
                if verdict == Verdict::Correct {
                    let signal = PlayerSignal { make: layout.make.clone(), ..signal };
                    self.write(|n| n.progress.remember_signal(signal));
                }
                verdict
            }
            (check @ (Check::PickTap | Check::PickCar), Answer::Car(car)) => self.grade_car(&check, car),
            (Check::FlipBits(target), Answer::Bits(byte)) if byte == target => Verdict::Correct,
            _ => return,
        };
        self.record(i, verdict);
    }

    /// Grades what somebody looking at `view` typed. `None` if the objective isn't
    /// answered by typing.
    fn grade_text(&self, check: &Check, text: &str, view: Option<(CarId, BusId)>) -> Option<Verdict> {
        Some(match check {
            Check::FindId(ids) => grade::grade_id(ids, text),
            Check::FindMessage(_) | Check::ReadValue { .. } | Check::Vin | Check::ReadKey
                if self.subject().is_none() =>
            {
                Verdict::Unclear("Tap the car first.".into())
            }
            Check::Number { answer, tolerance } => grade::grade_number(*answer, *tolerance, text),
            Check::IdSet(ids) => grade::grade_id_set(ids, text),
            Check::Text(answers) => grade::grade_text(answers, text),
            Check::FindMessage(_) | Check::ReadValue { .. } | Check::Vin | Check::ReadKey => {
                let car = &self.subject()?.vehicle;
                match check {
                    Check::FindMessage(signal) => {
                        let (message, _) = car.layout().find(semantic(signal)?)?;
                        grade::grade_id(&[message.def.id.raw()], text)
                    }
                    Check::ReadValue { signal, tolerance } => {
                        let sem = semantic(signal)?;
                        let latest = |id| view.and_then(|(car, bus)| self.frames.get(&(car, bus, id))).copied();
                        grade::grade_reading(car.layout(), sem, latest, *tolerance, text)
                    }
                    // The player can give the car a new key, and that's then the right answer.
                    Check::ReadKey => grade::grade_key(&car.network_key(), text),
                    _ => grade::grade_text(&[car.vin()], text),
                }
            }
            _ => return None,
        })
    }

    fn grade_car(&self, check: &Check, car: Option<CarId>) -> Verdict {
        let wrong = |why: &str| Verdict::Wrong(why.into());
        let unclear = |why: &str| Verdict::Unclear(why.into());
        let Some(id) = car else { return unclear("Select a car first.") };
        let tapped = self.world.car(id).is_some_and(|c| c.tapped());
        match check {
            Check::PickCar if !tapped => unclear("You haven't tapped that car, so how would you know?"),
            _ if Some(id) == self.world.target() => Verdict::Correct,
            Check::PickTap => wrong("No, that tap is on another car. Compare them when the blue sedan brakes."),
            _ => wrong("No, not that one. Read its value again, then try the next."),
        }
    }

    /// Marks objective `i` right or wrong, finishing the mission when all are right.
    fn record(&mut self, i: usize, verdict: Verdict) {
        let held_against = matches!(verdict, Verdict::Wrong(_)) && self.scores();
        let Some(active) = &mut self.mission else { return };
        if active.failed.is_some() {
            return; // only a restart helps
        }
        let news = match verdict {
            Verdict::Correct => {
                active.feedback[i] = None;
                (!std::mem::replace(&mut active.done[i], true)).then_some(News::Solved)
            }
            Verdict::Wrong(why) | Verdict::Unclear(why) => {
                active.feedback[i] = Some(why);
                Some(News::Wrong)
            }
        };
        let finished = !active.finished && active.done.iter().all(|&d| d);
        let id = active.id.clone();
        if let Some(news) = news {
            self.tell_all(news);
        }
        if held_against {
            self.mark(|sheet| sheet.wrong = sheet.wrong.saturating_add(1));
            self.wait(&id);
        }
        if finished {
            self.finish(id);
        }
    }

    /// Whether what happens now counts for points: in a challenge that isn't solved yet.
    fn scores(&self) -> bool {
        self.definition().is_some_and(|m| m.is_challenge() && self.sheet().is_none_or(|s| s.solved.is_none()))
    }

    /// How the challenge being played has gone, if anything has happened in it.
    fn sheet(&self) -> Option<&Sheet> {
        self.notebook.progress.sheet.get(&self.mission.as_ref()?.id)
    }

    /// Writes something on that sheet, unless it's closed.
    fn mark(&mut self, change: impl FnOnce(&mut Sheet)) {
        if let Some(id) = self.mission.as_ref().map(|m| m.id.clone()).filter(|_| self.scores()) {
            self.write(|n| change(n.progress.sheet.entry(id).or_default()));
        }
    }

    /// Takes no answers to challenge `id` for a while.
    fn wait(&mut self, id: &str) {
        let wait = self.sheet().map_or(Duration::ZERO, Sheet::wait);
        self.waits.insert(id.into(), wait);
        if let Some(active) = &mut self.mission {
            active.wait = wait.as_secs_f32();
        }
        self.report();
    }

    /// Takes up a challenge where it was left: what has been paid for, and the wait.
    fn resume_sheet(&mut self) {
        let bought = self.sheet().map(|s| s.hints.clone()).unwrap_or_default();
        let objectives = self.definition().into_iter().flat_map(|m| &m.objectives);
        let paid = objectives.zip(bought).map(|(o, n)| o.hints.iter().take(n).cloned().collect());
        let paid: Vec<Vec<String>> = paid.collect();
        let Some(active) = &mut self.mission else { return };
        for (shown, paid) in active.hints.iter_mut().zip(paid) {
            *shown = paid;
        }
        active.wait = self.waits.get(&active.id).map_or(0.0, Duration::as_secs_f32);
    }

    /// Lets `dt` of the player's time go by for everybody who has to wait.
    fn tick_waits(&mut self, dt: Duration) {
        self.waits.retain(|_, left| {
            *left = left.saturating_sub(dt);
            !left.is_zero()
        });
        if let Some(active) = &mut self.mission {
            active.wait = self.waits.get(&active.id).map_or(0.0, Duration::as_secs_f32);
        }
    }

    fn finish(&mut self, id: String) {
        let truths = self.truths();
        if let Some(active) = &mut self.mission {
            (active.finished, active.truths) = (true, truths);
        }
        if let Some(challenge) = self.definition().filter(|m| m.is_challenge()).cloned() {
            let first = match &self.event {
                Some((event, player)) if self.scores() => event.solved(player, &challenge.id, challenge.points),
                _ => 0,
            };
            self.mark(|sheet| sheet.solved = Some(sheet.worth(&challenge) + first));
            return self.tell_all(News::Finished);
        }
        // Whoever plays it again may decide again.
        let choice = self.definition().and_then(|m| m.choice.as_ref()).map(|c| c.id.clone());
        self.write(|n| {
            if let Some(choice) = choice {
                n.progress.choices.remove(&choice);
            }
            n.progress.completed.insert(id);
        });
        self.tell_all(News::Finished);
    }

    fn truths(&self) -> Vec<String> {
        let (Some(mission), Some(car)) = (self.definition(), self.subject()) else { return Vec::new() };
        let layout = car.vehicle.layout();
        let found = mission.objectives.iter().flat_map(|o| match &o.check {
            Check::FindSignal(names) => {
                names.iter().filter_map(|n| semantic(n)).filter_map(|s| layout.find(s)).collect()
            }
            Check::FindMessage(name) => semantic(name).and_then(|s| layout.find(s)).into_iter().collect(),
            Check::PlaceSignal(name) => layout.find_named(name).into_iter().collect(),
            _ => Vec::new(),
        });
        found.map(|(msg, def)| grade::describe(msg, def)).collect()
    }

    /// Solves everything, for the developer tools.
    pub fn solve(&mut self) {
        for i in 0..self.mission.as_ref().map_or(0, |m| m.done.len()) {
            self.record(i, Verdict::Correct);
        }
    }

    /// Passes on what has happened in the heist, which the other team can bring about too.
    fn follow_heist(&mut self) {
        let news = self.heist.as_ref().map(heist::Seat::take_news).unwrap_or_default();
        if news.is_empty() {
            return;
        }
        // A tap may be gone.
        self.name_taps();
        for news in news {
            self.tell_all(news);
        }
    }

    /// Advances live "make the car do X" objectives by `dt` of the player's time.
    pub fn tick(&mut self, dt: Duration) {
        // Pausing the world doesn't pause this, nor makes speeding it up any shorter.
        self.tick_waits(dt);
        self.follow_heist();
        if self.mission.is_none() || self.control.paused || !self.is_open() {
            return;
        }
        // It doesn't matter who is looking at which car: only what the mission's one does.
        let bus = self.subject().map(|f| f.bus);
        let car = self.world.snapshot(self.subject.zip(bus));
        let (subject, world) = (self.subject, &self.world);
        let scene = Scene {
            outputs: &car.outputs,
            state: car.state.as_ref(),
            alerted: car.alerts.as_ref().is_some_and(|a| !a.is_empty()),
            escaped: world.target_escaped(),
            outdated: car.stats.last_outdated.is_some_and(|t| car.now - t < OUTDATED_FOR),
            key_refused: car.stats.key_refusals.by_data_id && car.stats.key_refusals.by_address,
            updated: car.stats.updates_installed > 0,
            wrong_car_flashes: world
                .cars()
                .iter()
                .filter(|c| Some(c.id) != subject)
                .filter_map(|c| c.full())
                .any(|f| Goal::Hazards.met(f.vehicle.outputs()) && !Goal::Hazards.genuine(f.vehicle.state())),
        };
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
                self.tell_all(News::Failed(failure));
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
                    if scene.key_refused && !update_due {
                        newly_done.push(i);
                    }
                    continue;
                }
                Check::InstallUpdate => {
                    if scene.updated {
                        newly_done.push(i);
                    }
                    continue;
                }
                Check::Drive(feat) => {
                    if !active.done[i] && scene.state.is_some_and(|s| feat.done(s)) {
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
                } else if scene.outdated {
                    (active.held[i] + dt).min(hold)
                } else {
                    (active.held[i] - dt).max(0.0)
                };
                if active.held[i] >= hold {
                    newly_done.push(i);
                }
                continue;
            }
            if !met && scene.wrong_car_flashes && *goal == Goal::Hazards {
                active.feedback[i] = Some("That car is flashing, but it's not the one you're after.".into());
            }
            if met {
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

/// What somebody did to the time controls, like "paused".
fn describe_time(before: &SimControl, after: &SimControl) -> String {
    match () {
        _ if after.pending_steps != before.pending_steps => format!("stepped {STEP_MS} ms"),
        _ if after.paused && !before.paused => "paused".into(),
        _ if before.paused && !after.paused => "resumed".into(),
        _ if after.realtime_lock != before.realtime_lock => {
            format!("turned real time {}", if after.realtime_lock { "on" } else { "off" })
        }
        _ => format!("set the speed to {}×", after.speed),
    }
}

const TOO_MUCH: &str = "Too much is being sent on this bus already.";

/// Applies a command to the player's transmitter on one bus, unless it's too busy.
fn transmit(tx: &mut Transmitter, now: SimTime, command: TxCommand) -> bool {
    let full = match &command {
        TxCommand::Start(_) => tx.jobs.len() >= MAX_JOBS,
        TxCommand::SendOnce(_) => tx.once.len() >= MAX_ONCE,
        TxCommand::Script(frames) => tx.scripted.len() + frames.len() > MAX_SCRIPTED,
        _ => false,
    };
    if full {
        return false;
    }
    match command {
        TxCommand::SendOnce(job) => tx.send_once(*job),
        TxCommand::Start(job) => tx.start(*job, now),
        TxCommand::Stop(serial) => tx.stop(serial),
        TxCommand::StopAll => {
            tx.jobs.clear();
            tx.replay = None;
            tx.once.clear();
            tx.scripted.clear();
        }
        TxCommand::Script(frames) => tx.follow_script(&frames, now),
        TxCommand::Replay(frames) => tx.replay(frames, now),
        TxCommand::Diag(DiagCommand::Request(target, request)) => tx.tester.request(target, &request, now),
        TxCommand::Diag(DiagCommand::Scan(ecu, page)) => tx.tester.scan(ecu, DiagCommand::scanned(page), now),
        TxCommand::Diag(DiagCommand::UpdateCluster(ecu)) => {
            tx.tester.flash(ecu, CLUSTER_FIRMWARE.address, cluster_update(), now);
        }
        TxCommand::Diag(DiagCommand::KeepAlive(target)) => tx.tester.set_keepalive(target, now),
        TxCommand::Diag(DiagCommand::ClearLog) => tx.tester.clear_log(),
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Plan, test_plan};
    use crate::mission::data::test_hints;
    use crate::sim::scenario::MissionCar;
    use crate::sim::tester::Target;

    /// The first client to join.
    const ME: ClientId = ClientId(1);

    fn start(city: impl Into<City>, play: Play) -> Command {
        let progress = Progress { makes_seed: 1, ..Default::default() };
        Command::Start(Start { city: city.into(), seed: 1, traffic: 5, progress, play })
    }

    fn news(session: &Session) -> &[News] {
        &session.client(ME).unwrap().news
    }

    /// A team's session in an event, with one client.
    fn in_event(event: &Arc<Event>, team: &str) -> Session {
        event.enroll(team);
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
        session.enter_event(Arc::clone(event), team);
        assert_eq!(session.join("Me"), ME);
        session
    }

    fn challenge(id: &str) -> Command {
        start(1, Play::Mission(id.into()))
    }

    /// The right answer to "First contact".
    fn brake_id(session: &Session) -> String {
        let layout = session.subject().unwrap().vehicle.layout();
        format!("{:X}", layout.find(semantic("BrakePedal").unwrap()).unwrap().0.def.id.raw())
    }

    fn say(session: &mut Session, text: String) {
        session.handle(ME, Command::Answer { objective: 0, answer: Answer::Text(text) });
    }

    #[test]
    fn an_event_has_its_own_rules() {
        let event = Arc::new(Event::unsaved(Plan { challenges: vec!["c-brake".into()], ..test_plan() }));
        let (mut red, mut blue) = (in_event(&event, "Red"), in_event(&event, "Blue"));
        for play in ["c-papers", "a1-speed"].map(|id| Play::Mission(id.into())) {
            red.handle(ME, start(1, play));
            assert!(matches!(news(&red).last(), Some(News::Refused(_))) && red.mission.is_none());
        }
        red.handle(ME, start(1, Play::Sandbox(MissionCar::Merlin)));
        assert!(matches!(news(&red).last(), Some(News::Refused(_))) && red.play == Play::Nothing);

        for session in [&mut red, &mut blue] {
            session.handle(ME, challenge("c-brake"));
        }
        let id = brake_id(&red);
        assert_eq!(brake_id(&blue), id, "the puzzles are the same for everyone");
        red.handle(ME, Command::Hint(0));
        say(&mut red, id.clone());
        std::thread::sleep(Duration::from_millis(3)); // the earlier one is ahead
        say(&mut blue, id.clone());
        // 10 for the hint, and 10 for being first.
        let points = || event.ranking().1.into_iter().map(|r| (r.name, r.points)).collect::<Vec<_>>();
        assert_eq!(points(), [("Red".into(), 100), ("Blue".into(), 100)]);
        // Everybody hears of it, once.
        assert_eq!(blue.update(ME).unwrap().ranking.unwrap().len(), 2);
        assert!(blue.update(ME).unwrap().ranking.is_none());
        assert_eq!(event.info("Red").firsts, ["c-brake"]);

        // Nothing is paid twice, and leaving the game loses nothing.
        red.handle(ME, start(1, Play::Nothing));
        red.handle(ME, challenge("c-brake"));
        say(&mut red, id);
        assert_eq!(points()[0], ("Red".into(), 100));
    }

    #[test]
    fn nothing_counts_before_or_after_an_event() {
        let plan =
            |starts: &str, ends: &str| Plan { starts: Some(starts.into()), ends: Some(ends.into()), ..test_plan() };
        for (starts, ends) in
            [("2020-01-01 00:00 Z", "2020-01-02 00:00 Z"), ("2999-01-01 00:00 Z", "2999-01-02 00:00 Z")]
        {
            let mut session = in_event(&Arc::new(Event::unsaved(plan(starts, ends))), "Red");
            session.handle(ME, challenge("c-brake"));
            assert!(session.mission.is_none() && matches!(news(&session)[..], [News::Refused(_)]));
        }
        // It ends while somebody is playing.
        let mut session = in_event(&Arc::new(Event::unsaved(test_plan())), "Red");
        session.handle(ME, challenge("c-brake"));
        let over = Arc::new(Event::unsaved(plan("2020-01-01 00:00 Z", "2020-01-02 00:00 Z")));
        over.enroll("Red");
        session.event = Some((over, "Red".into()));
        let id = brake_id(&session);
        say(&mut session, id);
        session.handle(ME, Command::Hint(0));
        session.tick(Duration::from_secs(1));
        let state = session.mission.as_ref().unwrap();
        assert!(!state.done[0] && state.hints[0].is_empty());
        assert!(session.sheet().is_none());
    }

    /// Everything that a client is sent while all the challenges are played, searched for
    /// what would give an answer away.
    #[test]
    fn an_event_keeps_its_secrets() {
        let event = Arc::new(Event::unsaved(test_plan()));
        event.enroll("Blue");
        let mut session = in_event(&event, "Red");
        let seed = session.notebook.progress.makes_seed;
        assert_ne!(seed, 0);
        let has = |bytes: &[u8], secret: &[u8]| bytes.windows(secret.len()).any(|w| w == secret);
        let mut notebooks = 0;
        for id in event.plan().challenges.clone() {
            session.handle(ME, challenge(&id));
            assert!(session.mission.is_some(), "{id}");
            let car = &session.subject().unwrap().vehicle;
            let mut secrets = vec![
                ("the seed", postcard::to_extend(&seed, Vec::new()).unwrap()),
                ("the seed as it is", seed.to_le_bytes().to_vec()),
                ("the VIN", car.vin().as_bytes().to_vec()),
                ("the network key", car.network_key().to_vec()),
                ("the server's private key", event.keys().private().to_vec()),
                ("the event's code", event.plan().code.clone().into_bytes()),
                ("another team's code", event.team_code("Blue").unwrap().into_bytes()),
            ];
            secrets.extend(session.truths().into_iter().map(|t| ("a definition", t.into_bytes())));
            let mut hints = event.hints()[&id].iter().flatten().cloned();
            let paid = hints.next().unwrap();
            secrets.extend(hints.map(|h| ("a hint that isn't paid for", h.into_bytes())));
            let before = postcard::to_extend(&session.update(ME).unwrap(), Vec::new()).unwrap();
            assert!(!has(&before, paid.as_bytes()), "{id}: nothing is paid for yet");
            session.handle(ME, Command::Hint(0));
            session.handle(ME, Command::KeepSignal(PlayerSignal::default()));
            say(&mut session, "7FF".into());
            for _ in 0..40 {
                for _ in 0..50 {
                    session.step(Duration::from_millis(1), &mut Vec::new());
                }
                session.tick(Duration::from_millis(50));
                let update = session.update(ME).unwrap();
                notebooks += usize::from(update.notebook.is_some());
                let sent = postcard::to_extend(&update, Vec::new()).unwrap();
                assert!(has(&sent, paid.as_bytes()), "{id}: what was paid for");
                for (what, secret) in &secrets {
                    assert!(!has(&sent, secret), "{id}: {what}");
                }
            }
        }
        assert!(notebooks >= 6, "there was something to search");
    }

    fn playing(id: &str) -> Session {
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
        session.campaign.add_hints(&test_hints()).unwrap();
        assert_eq!(session.join("Me"), ME);
        session.handle(ME, start(1, Play::Mission(id.into())));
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
            escaped: false,
            outdated: false,
            key_refused: false,
            updated: false,
            wrong_car_flashes: false,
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
    fn locking_the_wheels_counts_when_it_really_happens() {
        use vehicle_sim::{DriverInput, GearSelector};
        let mut session = playing("a1-skid");
        let done = |g: &Session| g.mission.as_ref().unwrap().done[0];
        let run = |session: &mut Session, ms: u32| {
            for _ in 0..ms / 10 {
                run(session, 10);
                session.tick(Duration::from_millis(10));
            }
        };
        let pedals =
            |throttle, brake| DriverInput { selector: GearSelector::Drive, throttle, brake, ..Default::default() };
        // Stood still, the pedal down is nothing.
        session.handle(ME, Command::Drive(pedals(0.0, 1.0)));
        run(&mut session, 2000);
        assert!(!done(&session));
        session.handle(ME, Command::Drive(pedals(1.0, 0.0)));
        run(&mut session, 12_000);
        session.handle(ME, Command::Drive(pedals(0.0, 1.0)));
        run(&mut session, 2000);
        assert!(done(&session), "done once the tyres screech");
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
        assert_eq!(*news(&session), [News::Failed(Failure::Noticed)], "heard once");
    }

    #[test]
    fn a_right_answer_is_heard_once() {
        let mut session = playing("a5-new-locks");
        session.record(0, Verdict::Wrong("no".into()));
        session.record(0, Verdict::Correct);
        session.record(0, Verdict::Correct);
        assert_eq!(*news(&session), [News::Wrong, News::Solved]);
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
        session.tick_goals(&Scene { wrong_car_flashes: true, ..scene(&VehicleOutputs::default()) }, 0.5);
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
            session.answer(ME, 0, Answer::Car(car)); // the right one isn't tapped yet
            assert!(!session.mission.as_ref().unwrap().done[0], "{car:?}");
        }
        session.world.tap(target.unwrap()).unwrap();
        session.answer(ME, 0, Answer::Car(target));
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
        session.answer(ME, i, Answer::Text("1".into()));
        assert!(session.mission.as_ref().unwrap().feedback[i].as_ref().unwrap().contains("hasn't seen"));

        let seen = run(&mut session, 3000);
        let layout = session.subject().unwrap().vehicle.layout();
        let (msg, def) = layout.find(semantic(&signal).unwrap()).unwrap();
        let last = seen.iter().rev().find(|(_, e)| e.frame.id() == msg.def.id).unwrap().1.frame;
        let value = def.decode(last.data()).unwrap();
        session.answer(ME, i, Answer::Text(value.to_string()));
        assert!(session.mission.as_ref().unwrap().done[i], "{value}");
    }

    /// The definitions come with the debrief and no sooner, and a signal for its real make.
    #[test]
    fn the_truth_comes_out_at_the_end() {
        let mut session = playing("a1-speed");
        session.answer(ME, 0, Answer::Signal(PlayerSignal { id: "7FF".into(), ..Default::default() }));
        let state = session.mission.as_ref().unwrap();
        assert!(!state.finished && state.truths.is_empty() && *news(&session) == [News::Wrong]);
        session.solve();
        let state = session.mission.as_ref().unwrap();
        assert!(state.finished && !state.truths.is_empty());
        assert_eq!(news(&session).last(), Some(&News::Finished));
    }

    /// Signals the player is told about are answered from the editor like those they find.
    #[test]
    fn placed_signals_are_graded_and_kept() {
        let mut session = playing("a1-start-bits");
        let build = |start_bit| PlayerSignal {
            id: "6B0".into(),
            name: "Build".into(),
            start_bit,
            length: 16,
            big_endian: true,
            ..Default::default()
        };
        session.answer(ME, 1, Answer::Signal(build(16)));
        assert!(session.mission.as_ref().unwrap().feedback[1].is_some());
        assert!(session.notebook.progress.signals.is_empty());
        session.answer(ME, 1, Answer::Signal(build(23)));
        assert!(session.mission.as_ref().unwrap().done[1]);
        assert_eq!(session.notebook.progress.signals.len(), 1);
        session.solve();
        assert_eq!(session.mission.as_ref().unwrap().truths.len(), 2);
    }

    fn type_in(session: &mut Session, text: &str) {
        session.handle(ME, Command::Answer { objective: 0, answer: Answer::Text(text.into()) });
    }

    /// Starts `id` again with the save as it is now.
    fn again(session: &mut Session, id: &str) {
        let progress = session.notebook.progress.clone();
        let play = Play::Mission(id.into());
        session.handle(ME, Command::Start(Start { city: 1.into(), seed: 2, traffic: 5, progress, play }));
    }

    #[test]
    fn a_challenge_brings_what_the_hints_left_of_it() {
        let mut session = playing("c-papers");
        let vin = session.subject().unwrap().vehicle.vin().to_string();
        for _ in 0..2 {
            session.handle(ME, Command::Hint(0));
        }
        again(&mut session, "c-papers");
        let hints = &test_hints()["c-papers"][0];
        assert_eq!(session.mission.as_ref().unwrap().hints, [&hints[..2]], "they're paid for, so they stay");
        let vin_now = session.subject().unwrap().vehicle.vin().to_string();
        assert_ne!(vin, vin_now, "another car of the make");
        type_in(&mut session, &vin_now);
        assert!(session.mission.as_ref().unwrap().finished);
        let progress = &session.notebook.progress;
        assert_eq!(progress.sheet["c-papers"].solved, Some(70));
        assert!(progress.completed.is_empty() && progress.hints_used.is_empty(), "it's not in the campaign");

        // It's only solved once, and costs nothing any more.
        again(&mut session, "c-papers");
        session.handle(ME, Command::Hint(0));
        type_in(&mut session, "wrong");
        type_in(&mut session, "also wrong");
        let sheet = session.sheet().unwrap();
        assert_eq!((sheet.solved, sheet.wrong, &sheet.hints[..]), (Some(70), 0, &[2][..]));
        assert_eq!(session.mission.as_ref().unwrap().wait, 0.0);
    }

    #[test]
    fn guessing_takes_time() {
        let mut session = playing("c-brake");
        let id = {
            let layout = session.subject().unwrap().vehicle.layout();
            layout.find(vehicle_sim::Semantic::BrakePedal).unwrap().0.def.id.to_string()
        };
        let wait = |s: &Session| s.mission.as_ref().unwrap().wait;
        let wrong = |s: &Session| s.sheet().map_or(0, |s| s.wrong);
        type_in(&mut session, "not an ID");
        assert_eq!((wait(&session), wrong(&session)), (0.0, 0), "a typing mistake is no guess");
        type_in(&mut session, "7FF");
        assert_eq!((wait(&session), wrong(&session)), (10.0, 1));
        type_in(&mut session, &id);
        assert!(!session.mission.as_ref().unwrap().done[0], "too early");

        // Neither a fresh start nor another challenge is a way round it, and a pause is no help.
        again(&mut session, "c-speed");
        assert_eq!(wait(&session), 0.0);
        again(&mut session, "c-brake");
        session.handle(ME, Command::Time(TimeCommand::Pause(true)));
        session.tick(Duration::from_secs(4));
        assert_eq!(wait(&session), 6.0);
        session.tick(Duration::from_secs(6));
        type_in(&mut session, "7FE");
        assert_eq!((wait(&session), wrong(&session)), (20.0, 2));
        session.tick(Duration::from_secs(20));
        type_in(&mut session, &id);
        assert_eq!(session.sheet().unwrap().solved, Some(100), "guesses cost time, not points");
    }

    #[test]
    fn the_campaign_never_makes_anyone_wait() {
        let mut session = playing("a1-start-bits");
        session.handle(ME, Command::Answer { objective: 2, answer: Answer::Text("1".into()) });
        let state = session.mission.as_ref().unwrap();
        assert!(state.feedback[2].is_some() && state.wait == 0.0 && session.notebook.progress.sheet.is_empty());
    }

    /// On one's own computer. The same hints cost points in an event.
    #[test]
    fn without_an_event_challenges_have_no_hints() {
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
        session.join("Me");
        session.handle(ME, start(1, Play::Mission("c-brake".into())));
        session.handle(ME, Command::Hint(0));
        let state = session.mission.as_ref().unwrap();
        assert!(state.hints == [Vec::<String>::new()] && state.hint_counts == [0]);
        assert!(session.sheet().is_none_or(|s| s.hints.is_empty()), "and it costs nothing to ask");
    }

    #[test]
    fn hints_run_out() {
        let mut session = playing("a1-speed");
        for _ in 0..5 {
            session.handle(ME, Command::Hint(0));
        }
        session.handle(ME, Command::Hint(99));
        assert_eq!(session.mission.as_ref().unwrap().hints[0].len(), 3);
        assert_eq!(session.notebook.progress.hints_used["a1-speed"], 3);
    }

    #[test]
    fn taps_follow_the_missions_rules() {
        let mut session = playing("a1-speed");
        let other = session.world.cars().iter().find(|c| !c.tapped()).unwrap().id;
        session.handle(ME, Command::Tap(other));
        assert!(matches!(news(&session)[..], [News::Refused(_)]) && session.taps().len() == 1);

        session.handle(ME, start(2, Play::Sandbox(MissionCar::Merlin)));
        assert!(session.mission.is_none() && news(&session).is_empty());
        let first = session.viewed(ME).unwrap().0;
        let other = session.world.cars().iter().find(|c| !c.tapped()).unwrap().id;
        session.handle(ME, Command::Tap(other));
        assert_eq!((session.viewed(ME).unwrap().0, session.taps().len()), (other, 2));
        session.handle(ME, Command::Untap(first));
        assert_eq!(session.taps().len(), 1, "the sandbox's own car is just a car");
    }

    /// What's sent goes to the bus it was meant for, whatever is being viewed.
    #[test]
    fn transmitting_names_its_bus() {
        let mut session = playing("a1-speed");
        session.handle(ME, start(1, Play::Sandbox(MissionCar::Merlin)));
        let car = session.world.active().unwrap();
        session.handle(ME, Command::ViewBus(BusId(0)));
        let request = TxCommand::Diag(DiagCommand::Request(Target::Everyone, vec![0x3E, 0]));
        session.handle(ME, Command::Transmit { car, bus: BusId(2), command: request.clone() });
        session.handle(ME, Command::Transmit { car, bus: BusId(9), command: request.clone() });
        session.handle(ME, Command::Transmit { car: 9999, bus: BusId(0), command: request });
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
        session.handle(ME, start(1, Play::Mission("gone".into())));
        assert_eq!((session.run, session.mission.unwrap().id.as_str()), (1, "a1-speed"));
    }

    #[test]
    fn the_title_screen_runs_at_normal_speed() {
        let mut session = playing("a1-speed");
        session.handle(ME, Command::Time(TimeCommand::Step));
        session.handle(ME, Command::Time(TimeCommand::SetSpeed(4.0)));
        session.handle(ME, start(1, Play::Nothing));
        assert_eq!(session.control, SimControl::default());
        assert!(session.world.active().is_none());
    }

    /// Two people on one team, each with a computer.
    fn team(play: Play) -> (Session, ClientId, ClientId) {
        let mut session = playing("a1-speed");
        session.handle(ME, start(1, play));
        let ann = session.join("Ann");
        for id in [ME, ann] {
            session.update(id).unwrap();
        }
        (session, ME, ann)
    }

    #[test]
    fn everyone_has_a_view_of_their_own() {
        let (mut session, me, ann) = team(Play::Sandbox(MissionCar::Merlin));
        let first = session.viewed(ann).unwrap().0;
        let other = session.world.cars().iter().find(|c| !c.tapped()).unwrap().id;
        session.handle(me, Command::Tap(other));
        session.handle(ann, Command::ViewBus(BusId(2)));
        session.handle(ann, Command::ViewBus(BusId(9))); // there's no such bus
        let sent = run(&mut session, 200);
        let (mine, hers) = (session.update(me).unwrap(), session.update(ann).unwrap());
        assert_eq!((mine.active, mine.car.bus), (Some(other), BusId(0)));
        assert_eq!((hers.active, hers.car.bus), (Some(first), BusId(2)));
        // Both get all the traffic, each once, and the same tap names.
        assert!(!sent.is_empty() && mine.events == sent && hers.events == sent);
        assert!(session.update(me).unwrap().events.is_empty() && session.waiting.is_empty());
        assert_eq!(mine.notebook.unwrap().taps, hers.notebook.unwrap().taps);
        assert_eq!(mine.clients.iter().map(|c| c.viewing).collect::<Vec<_>>(), [Some(other), Some(first)]);
    }

    #[test]
    fn a_removed_tap_takes_its_viewers_elsewhere() {
        let (mut session, me, ann) = team(Play::Sandbox(MissionCar::Merlin));
        let first = session.viewed(me).unwrap().0;
        let other = session.world.cars().iter().find(|c| !c.tapped()).unwrap().id;
        session.handle(me, Command::Tap(other));
        session.handle(me, Command::Untap(first));
        let hers = session.update(ann).unwrap();
        assert_eq!(hers.active, Some(other));
        assert_eq!(hers.news, [News::Refused("Me removed the tap you were looking at.".into())]);
        session.handle(ann, Command::Untap(other));
        assert_eq!(session.update(me).unwrap().active, None, "nothing left to see");
        session.handle(ann, Command::Tap(first));
        assert_eq!(session.update(me).unwrap().active, Some(first));
    }

    /// A slow client loses the oldest frames, and costs nobody else any.
    #[test]
    fn latecomers_and_slow_clients() {
        let (mut session, me, _ann) = team(Play::Sandbox(MissionCar::Merlin));
        let sent = run(&mut session, 50);
        let ben = session.join("Ben");
        assert_eq!(session.update(me).unwrap().events, sent);
        assert!(session.update(ben).unwrap().events.is_empty(), "it starts when he joins");
        let (car, event) = sent[0];
        session.waiting.extend(std::iter::repeat_n((car, event), MAX_WAITING));
        session.forget_seen();
        assert_eq!(session.waiting.len(), MAX_WAITING);
        assert_eq!(session.update(me).unwrap().events_dropped, 0);
        session.leave(ben);
        let hers = session.update(ClientId(2)).unwrap();
        assert_eq!((hers.events.len(), hers.events_dropped), (MAX_WAITING, sent.len() as u64));
    }

    #[test]
    fn one_person_drives_at_a_time() {
        let (mut session, me, ann) = team(Play::Mission("a1-lights".into()));
        let lights =
            |on| Command::Drive(DriverInput { headlight_switch: on, throttle: 1.0, horn: true, ..Default::default() });
        session.handle(ann, lights(true));
        session.handle(me, lights(false));
        let seat = session.update(me).unwrap().seat.unwrap();
        assert!(seat.driver == Some(ann) && seat.input.headlight_switch, "she was first");
        // When she's gone the lights stay on, but nobody is on the throttle or the horn.
        session.leave(ann);
        let seat = session.update(me).unwrap().seat.unwrap();
        assert!(seat.driver.is_none() && seat.input.headlight_switch && seat.input.throttle == 0.0 && !seat.input.horn);
        session.handle(me, lights(false));
        assert_eq!(session.driver, Some(me));
        session.handle(me, Command::LeaveSeat);
        assert_eq!(session.driver, None);
    }

    #[test]
    fn the_wheel_in_the_sandbox() {
        let (mut session, me, ann) = team(Play::Sandbox(MissionCar::Sparrow));
        let car = session.world.active().unwrap();
        let seat = |s: &mut Session| s.update(ME).unwrap().seat;
        assert!(seat(&mut session).is_none(), "the autopilot drives");
        session.handle(me, Command::Drive(DriverInput::default()));
        assert!(session.driver.is_none(), "there's no seat to take");
        session.handle(me, Command::TakeWheel(car));
        let mine = seat(&mut session).unwrap();
        assert_eq!((mine.car, mine.driver), (car, Some(me)));
        assert_eq!(mine.input.selector, vehicle_sim::GearSelector::Drive, "the autopilot was still in Park");
        session.handle(ann, Command::TakeWheel(car));
        assert!(session.update(ann).unwrap().news.iter().any(|n| matches!(n, News::Refused(_))));
        // When the driver is gone, however that happens, the car doesn't stand in the road.
        session.set_away(me, true);
        assert!(session.driver.is_none() && session.world.player_car().is_none());
        session.handle(ann, Command::TakeWheel(car));
        assert_eq!(session.driver, Some(ann));
        session.handle(ann, Command::Untap(car));
        assert!(session.driver.is_none() && session.world.player_car().is_none());

        let (mut session, me, _) = team(Play::Mission("a1-speed".into()));
        let car = session.world.active().unwrap();
        session.handle(me, Command::TakeWheel(car));
        assert!(session.world.player_car().is_none(), "missions decide who drives");
    }

    #[test]
    fn a_mission_is_solved_together() {
        let (mut session, me, ann) = team(Play::Mission("a1-speed".into()));
        session.handle(me, Command::Hint(0));
        let layout = session.subject().unwrap().vehicle.layout();
        let (msg, def) = layout.find(semantic("VehicleSpeed").unwrap()).unwrap();
        let signal = PlayerSignal {
            id: format!("{:03X}", msg.def.id.raw()),
            name: "Speed".into(),
            start_bit: def.start_bit,
            length: def.length,
            big_endian: def.byte_order == can_core::ByteOrder::BigEndian,
            scale: def.scale,
            offset: def.offset,
            ..Default::default()
        };
        session.handle(ann, Command::Answer { objective: 0, answer: Answer::Signal(signal) });
        for id in [me, ann] {
            let update = session.update(id).unwrap();
            assert!(update.mission.unwrap().finished);
            assert_eq!(update.news, [News::Solved, News::Finished]);
            let progress = update.notebook.unwrap().progress;
            assert!(progress.completed.contains("a1-speed") && progress.signals.len() == 1);
            assert_eq!(progress.hints_used["a1-speed"], 1);
        }
        let kept = session.notebook.progress.signals[0].clone();
        session.handle(me, Command::ForgetSignal(kept));
        assert!(session.update(ann).unwrap().notebook.unwrap().progress.signals.is_empty());
        assert!(session.update(ann).unwrap().notebook.is_none(), "only when it has changed");
    }

    /// Whoever looks elsewhere doesn't hold up, or undo, what a teammate does.
    #[test]
    fn goals_dont_depend_on_who_is_looking() {
        let (mut session, me, ann) = team(Play::Mission("a4-getaway".into()));
        let target = session.world.target().unwrap();
        let other = session.world.cars().iter().find(|c| c.id != target).unwrap().id;
        session.handle(ann, Command::Tap(target));
        session.handle(me, Command::Tap(other));
        let layout = session.subject().unwrap().vehicle.layout().clone();
        let flash = |session: &mut Session, car| {
            let (msg, hazards) = layout.find(semantic("HazardSwitch").unwrap()).unwrap();
            let mut data = [0; 8];
            hazards.encode(&mut data, 1.0).unwrap();
            let frame = CanFrame::classic(msg.def.id, &data[..msg.def.len]).unwrap();
            let bus = layout.bus_of(msg.sender).unwrap();
            let period = Duration::from_millis(2);
            let next_due = SimTime::ZERO;
            let job = crate::sim::transmit::TxJob {
                frame,
                period,
                next_due,
                counter: None,
                checksum: None,
                auth: None,
                sent: 0,
                serial: 0,
            };
            session.handle(ME, Command::Transmit { car, bus, command: TxCommand::Start(Box::new(job)) });
        };
        let play = |session: &mut Session, secs: u32| {
            for _ in 0..secs * 100 {
                run(session, 10);
                session.tick(Duration::from_millis(10));
            }
        };
        flash(&mut session, other);
        play(&mut session, 2);
        let state = session.mission.as_ref().unwrap();
        assert!(state.held[0] == 0.0 && state.feedback[0].is_some(), "{state:?}");
        flash(&mut session, target);
        play(&mut session, 8);
        assert!(session.mission.as_ref().unwrap().finished, "{:?}", session.mission);
    }

    /// Whoever connects before a game has begun must not save the empty notebook.
    #[test]
    fn no_notebook_while_nothing_is_played() {
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1.into(), 1, 0);
        session.join("Me");
        assert!(session.update(ME).unwrap().notebook.is_none());
        session.handle(ME, start(1, Play::Nothing));
        assert!(session.update(ME).unwrap().notebook.is_none());
        session.handle(ME, start(1, Play::Sandbox(MissionCar::Merlin)));
        assert_eq!(session.update(ME).unwrap().notebook.unwrap().progress.makes_seed, 1);
    }

    #[test]
    fn teammates_hear_what_was_done() {
        let (mut session, me, ann) = team(Play::Sandbox(MissionCar::Merlin));
        session.handle(ann, Command::Time(TimeCommand::TogglePause));
        session.handle(ann, Command::Time(TimeCommand::Pause(true))); // it already is
        session.handle(ann, Command::Time(TimeCommand::SetSpeed(2.0)));
        let said = |s: &str| News::Teammate(s.into());
        assert_eq!(session.update(me).unwrap().news, [said("Ann paused"), said("Ann set the speed to 2×")]);
        assert!(session.update(ann).unwrap().news.is_empty());
        // A job is stopped by its number, so two people can't stop each other's by accident.
        let car = session.viewed(me).unwrap().0;
        let (_, e) = run(&mut session, 100)[0];
        let job = crate::sim::transmit::TxJob {
            frame: e.frame,
            period: Duration::from_millis(50),
            next_due: SimTime::ZERO,
            counter: None,
            checksum: None,
            auth: None,
            sent: 0,
            serial: 0,
        };
        let send = |command| Command::Transmit { car, bus: BusId(0), command };
        for _ in 0..3 {
            session.handle(me, send(TxCommand::Start(Box::new(job.clone()))));
        }
        for id in [me, ann] {
            session.handle(id, send(TxCommand::Stop(1)));
        }
        let left: Vec<u32> = session.update(me).unwrap().tx_jobs.iter().map(|j| j.serial).collect();
        assert_eq!(left, [2, 3]);
    }
}
