//! What goes between a session and whoever plays it.
//!
//! The player's side sends [`Command`]s and gets an [`Update`] for each frame it
//! draws. Nothing else crosses, so the two needn't share a computer. An update
//! must not give away an answer the player is still looking for.

use std::ops::RangeInclusive;
use std::time::Duration;

use can_bridge::BridgeStats;
use can_core::{BusEvent, BusId, CanFrame, SimTime};
use vehicle_sim::DriverInput;

use crate::mission::progress::PlayerSignal;
use crate::session::{Failure, MissionState, SimControl};
use crate::sim::scenario::MissionCar;
use crate::sim::tester::{Exchange, Target};
use crate::sim::transmit::{TxJob, TxJobView};
use crate::sim::world::{CarId, CarSnapshot, CarView};

/// The player's end of the connection to a session.
pub trait Link: Send + Sync {
    fn send(&self, command: Command);

    /// How things are now, and what has happened since the last call.
    fn update(&self) -> Update;
}

/// Everything a player can ask of a session.
#[derive(Clone, Debug)]
pub enum Command {
    /// Leave what's being played for something else.
    Start(Start),
    Time(TimeCommand),
    /// The controls of the car the player sits in.
    Drive(DriverInput),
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
    Answer {
        objective: usize,
        answer: Answer,
    },
    /// Reveal an objective's next hint.
    Hint(usize),
}

/// What to play next, in which city.
#[derive(Clone, Debug, PartialEq)]
pub struct Start {
    pub city: u64,
    /// For the traffic and the bus timing.
    pub seed: u64,
    /// Cars around besides the player's.
    pub traffic: usize,
    pub play: Play,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Play {
    /// Nothing is tapped: the city behind the title screen.
    Nothing,
    /// Every tool and any car, with no objectives.
    Sandbox {
        car: MissionCar,
        makes_seed: u64,
    },
    Mission {
        id: String,
        makes_seed: u64,
    },
}

/// A change to the time controls.
#[derive(Clone, Copy, Debug, PartialEq)]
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
#[derive(Clone, Debug)]
pub enum TxCommand {
    SendOnce(Box<TxJob>),
    Start(Box<TxJob>),
    Stop(usize),
    StopAll,
    Replay(Vec<(Duration, CanFrame)>),
    Diag(DiagCommand),
}

/// Something for the UDS tester on one bus.
#[derive(Clone, Debug, PartialEq)]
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
#[derive(Clone, Debug, PartialEq)]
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
#[derive(Clone, Debug, PartialEq)]
pub enum News {
    Solved,
    Wrong,
    /// The mission is done.
    Finished,
    Failed(Failure),
    /// A hint was revealed.
    Hint,
    /// This signal is right, with the make it's true for.
    Signal(PlayerSignal),
    /// Something couldn't be done.
    Refused(String),
}

/// A tapped car, as the tap manager lists it.
#[derive(Clone, Debug, PartialEq)]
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

/// Everything a player gets to know.
#[derive(Clone, Debug)]
pub struct Update {
    /// Counts the [`Start`]s, so that one game isn't mistaken for the next.
    pub run: u32,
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
    pub control: SimControl,
    pub bridges: Vec<BridgeStatus>,
    /// The periodic transmit jobs running on the viewed bus.
    pub tx_jobs: Vec<TxJobView>,
    /// The UDS conversation on the viewed bus, and whose session is kept alive.
    pub diag_log: Vec<Exchange>,
    pub keeping_alive: Option<Target>,
    /// The traffic on every tapped bus since the last update.
    pub events: Vec<(CarId, BusEvent)>,
    /// Frames lost because nobody took them, in total.
    pub events_dropped: u64,
    pub news: Vec<News>,
}
