//! What goes between a session and whoever plays it.
//!
//! A session can have several clients: one person on two computers, or a team that
//! plays as one. They share the world, the mission and the save. Each has its own
//! view, and its own copy of the traffic.
//!
//! The player's side sends [`Command`]s and gets an [`Update`] for each frame it
//! draws. Nothing else crosses, so the two needn't share a computer. An update
//! must not give away an answer the player is still looking for.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::time::Duration;

use can_bridge::BridgeStats;
use can_core::{BusEvent, BusId, CanFrame, SimTime};
use vehicle_sim::DriverInput;

use crate::event::{EventInfo, Rank};
use crate::heist::{HeistCommand, HeistInfo, Opponent, Stage};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::session::{Failure, MissionState, SimControl};
use crate::sim::cities::City;
use crate::sim::scenario::MissionCar;
use crate::sim::tester::{Exchange, Target};
use crate::sim::transmit::{TxJob, TxJobView};
use crate::sim::world::{CarId, CarSnapshot, CarView};

/// Tells the clients of a session apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ClientId(pub u32);

/// A client's end of the connection to a session.
pub trait Link: Send + Sync {
    fn send(&self, command: Command);

    /// How things are now, and what has happened since the last call.
    fn update(&self) -> Update;

    fn status(&self) -> LinkStatus {
        LinkStatus::Local
    }
}

/// Where the session is, and whether it can be reached.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkStatus {
    /// In this process.
    Local,
    /// On a server.
    Online { server: String, team: String },
    /// The connection was lost, and is being tried again.
    Lost { server: String, team: String },
    /// It's over, and this is why.
    Closed(String),
}

/// Everything a client can ask of its session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Command {
    /// Leave what's being played for something else.
    Start(Start),
    Time(TimeCommand),
    /// The controls of the car the player sits in. Whoever comes first gets the seat.
    Drive(DriverInput),
    /// Let somebody else drive. In the sandbox that's the autopilot. In a heist the car stays
    /// where it is.
    LeaveSeat,
    /// Drive a tapped car in place of the autopilot, in the sandbox, or get into one in a heist.
    TakeWheel(CarId),
    /// Tap a car, and show its bus.
    Tap(CarId),
    Untap(CarId),
    /// Show a tapped car's bus.
    View(CarId),
    /// Show another bus of that car.
    ViewBus(BusId),
    /// Something for the player's transmitter on one bus.
    Transmit {
        car: CarId,
        bus: BusId,
        command: TxCommand,
    },
    /// Frames from real tools on the client's computer.
    Inject {
        car: CarId,
        bus: BusId,
        frames: Vec<CanFrame>,
    },
    Answer {
        objective: usize,
        answer: Answer,
    },
    /// Reveal an objective's next hint.
    Hint(usize),
    /// Keep a signal in the save. It replaces one with the same name and make.
    KeepSignal(PlayerSignal),
    ForgetSignal(PlayerSignal),
    /// What the player decided in the story.
    Decide {
        choice: String,
        option: String,
    },
    /// Rename a tap, or write something about it.
    NoteTap(CarId, TapNote),
    Heist(HeistCommand),
}

/// What to play next, in which city.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Start {
    pub city: City,
    /// For the traffic and the bus timing.
    pub seed: u64,
    /// Cars around besides the player's.
    pub traffic: usize,
    /// The save it's played with. The session keeps it up to date.
    pub progress: Progress,
    pub play: Play,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Play {
    /// Nothing is tapped: the city behind the title screen.
    Nothing,
    /// Every tool and any car, with no objectives.
    Sandbox(MissionCar),
    Mission(String),
    /// Two teams steal as many parked cars as they can: see [`heist`](crate::heist).
    Heist(Opponent),
}

/// A change to the time controls.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum TimeCommand {
    Pause(bool),
    TogglePause,
    Step,
    Faster,
    Slower,
    SetSpeed(f64),
    SetRealtimeLock(bool),
}

/// Something for the transmitter on one bus.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum TxCommand {
    SendOnce(Box<TxJob>),
    Start(Box<TxJob>),
    /// The periodic job with this number.
    Stop(u32),
    StopAll,
    Replay(Vec<(Duration, CanFrame)>),
    Diag(DiagCommand),
    /// What a program of the player's sends, and when by its own clock. The order and the gaps
    /// count, not the times: they arrive when they're already over.
    Script(Vec<(SimTime, CanFrame)>),
}

/// Something for the UDS tester on one bus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DiagCommand {
    Request(Target, Vec<u8>),
    /// Read all 256 data IDs with this high byte.
    Scan(u8, u8),
    /// Send this ECU the maker's update for the Lanner's cluster.
    UpdateCluster(u8),
    KeepAlive(Option<Target>),
    ClearLog,
}

impl DiagCommand {
    /// The data IDs that a [`Scan`](Self::Scan) of `page` reads.
    pub fn scanned(page: u8) -> RangeInclusive<u16> {
        let first = u16::from(page) << 8;
        first..=first | 0xFF
    }
}

/// The player's answer to an objective.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Answer {
    /// An ID, a number, a key..., as typed.
    Text(String),
    Signal(PlayerSignal),
    /// "This is the car."
    Car(Option<CarId>),
    /// The primer's bit switches.
    Bits(u8),
}

/// Something that happened, told once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum News {
    Solved,
    Wrong,
    /// The mission is done.
    Finished,
    Failed(Failure),
    /// Something this client asked for couldn't be done.
    Refused(String),
    /// What somebody else in the team did.
    Teammate(String),
    /// A heist has got this far.
    Heist(Stage),
}

/// Somebody connected to the session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub id: ClientId,
    pub name: String,
    /// Its connection was lost. It may come back.
    pub away: bool,
    /// The tapped car they're looking at.
    pub viewing: Option<CarId>,
}

/// The seat of a car that a player can drive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seat {
    pub car: CarId,
    /// Whoever sits in it.
    pub driver: Option<ClientId>,
    pub input: DriverInput,
}

/// The name of a tap, and what the player wrote about it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TapNote {
    pub name: String,
    pub note: String,
}

/// What a team writes together.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Notebook {
    /// The save.
    pub progress: Progress,
    pub taps: BTreeMap<CarId, TapNote>,
}

/// A tapped car, as the tap manager lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TapInfo {
    pub id: CarId,
    /// A mission's tap, which can't be removed.
    pub locked: bool,
    /// The player isn't told which car it's on.
    pub anonymous: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BridgeStatus {
    Connected { iface: String, stats: BridgeStats },
    Unavailable { iface: String, error: String },
}

/// Everything a client gets to know.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Update {
    /// Counts the [`Start`]s, so that one game isn't mistaken for the next.
    pub run: u32,
    /// What's being played, in which city, and who started it.
    pub play: Play,
    pub city: City,
    pub started_by: Option<ClientId>,
    /// Which of the clients this is for.
    pub you: ClientId,
    pub clients: Vec<ClientInfo>,
    /// `None` if there's no car for the player to drive.
    pub seat: Option<Seat>,
    /// Only when it has changed, and something is being played. (In an event it's there from
    /// the start, and without the makes' seed.)
    pub notebook: Option<Box<Notebook>>,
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
    /// `None` in the sandbox.
    pub mission: Option<MissionState>,
    /// How it stands between the two teams in a [`Play::Heist`].
    pub heist: Option<HeistInfo>,
    /// The competition that this is part of.
    pub event: Option<EventInfo>,
    /// Its leaderboard, only when that has changed.
    pub ranking: Option<Vec<Rank>>,
    pub control: SimControl,
    /// Each client has its own, so they're not sent.
    #[serde(skip)]
    pub bridges: Vec<BridgeStatus>,
    /// The periodic transmit jobs running on the viewed bus.
    pub tx_jobs: Vec<TxJobView>,
    /// The UDS conversation on the viewed bus, and whose session is kept alive.
    pub diag_log: Vec<Exchange>,
    pub keeping_alive: Option<Target>,
    /// The traffic on every tapped bus since the last update.
    pub events: Vec<(CarId, BusEvent)>,
    /// How many frames have gone by up to here. Whoever returns after a lost connection
    /// says how far they got.
    pub seen: u64,
    /// Frames this client lost because it didn't take them in time, in total.
    pub events_dropped: u64,
    pub news: Vec<News>,
}
