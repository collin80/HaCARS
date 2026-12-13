//! Runs the simulation on its own thread.
//!
//! The world is simulated in 1 ms steps, paced to wall-clock time and scaled
//! by the time controls. Bus timing therefore doesn't depend on the frame
//! rate, and frames reach the SocketCAN bridge with realistic spacing rather
//! than in bursts once per rendered frame.
//!
//! There can be several bridges, one per SocketCAN interface. A single one
//! carries whichever bus the console shows; with more, each interface carries
//! the bus of the same number on the car being viewed.
//!
//! [`SimHandle`] is the [`Link`] to a session in the same process. It locks the
//! session to pass on a command, and once per frame for an update. The sim thread
//! holds the lock only for the few microseconds a step takes.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use can_bridge::{BridgeStats, SocketCanBridge};
use can_core::{BusEvent, BusId, NodeId};

use crate::link::{BridgeStatus, Command, Link, Update};
use crate::session::Session;
use crate::sim::world::CarId;

pub const STEP: Duration = Duration::from_millis(1);
/// Most sim steps per loop iteration, so a long stall can't freeze the thread.
const MAX_CATCH_UP_STEPS: u32 = 250;
/// Most events buffered for the UI. Past this, the oldest are dropped.
const MAX_BUFFERED_EVENTS: usize = 200_000;

/// How often the mission looks at the car, in wall-clock time.
const GOAL_TICK: Duration = Duration::from_millis(10);
/// The longest time a mission counts at once, so that a stall proves nothing.
const MAX_GOAL_TICK: Duration = Duration::from_millis(250);

struct SimShared {
    session: Session,
    /// Bus events not yet taken by the UI, with the tapped car each came from.
    events: Vec<(CarId, BusEvent)>,
    events_dropped: u64,
    /// One per requested interface. Empty if the bridge is off.
    bridges: Vec<BridgeStatus>,
    shutdown: bool,
}

/// The bus that interface number `i` of `count` carries while `viewed` is the
/// one in the console.
pub fn bridged_bus(i: usize, count: usize, viewed: BusId) -> BusId {
    if count == 1 { viewed } else { BusId(i as u8) }
}

pub struct SimHandle {
    shared: Arc<Mutex<SimShared>>,
    thread: Option<JoinHandle<()>>,
}

impl SimHandle {
    /// Starts the sim thread. The viewed car's buses are bridged to `ifaces`
    /// (see [`bridged_bus`]); each status records how that went.
    pub fn spawn(session: Session, ifaces: Vec<String>) -> Self {
        let (bridges, statuses) = ifaces
            .into_iter()
            .map(|iface| match SocketCanBridge::open(&iface) {
                Ok(b) => (Some(b), BridgeStatus::Connected { iface, stats: BridgeStats::default() }),
                Err(e) => (None, BridgeStatus::Unavailable { iface, error: e.to_string() }),
            })
            .unzip();
        let shared = Arc::new(Mutex::new(SimShared {
            session,
            events: Vec::new(),
            events_dropped: 0,
            bridges: statuses,
            shutdown: false,
        }));
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("hacars-sim".into())
            .spawn(move || run(thread_shared, bridges))
            .expect("spawn sim thread");
        Self { shared, thread: Some(thread) }
    }

    fn lock(&self) -> MutexGuard<'_, SimShared> {
        lock(&self.shared)
    }

    /// A way round the link for developer tools, which know the answers.
    pub fn backdoor(&self) -> Backdoor {
        Backdoor(Arc::clone(&self.shared))
    }
}

impl Link for SimHandle {
    fn send(&self, command: Command) {
        let mut g = self.lock();
        let run = g.session.run;
        g.session.handle(command);
        if g.session.run != run {
            g.events.clear(); // they're from the world that was left
        }
    }

    fn update(&self) -> Update {
        let mut g = self.lock();
        let g = &mut *g;
        let world = &g.session.world;
        let tx = world.active_full().map(|f| f.viewed_tx());
        Update {
            run: g.session.run,
            car: world.active_snapshot(),
            cars: world.views(),
            taps: g.session.taps(),
            active: world.active(),
            watched: world.watched(),
            roster: world.roster().to_vec(),
            flees_at: g.session.flees_at,
            mission: g.session.mission.clone(),
            control: g.session.control.clone(),
            bridges: g.bridges.clone(),
            tx_jobs: tx.map(|tx| tx.views()).unwrap_or_default(),
            diag_log: tx.map(|tx| tx.tester.log().cloned().collect()).unwrap_or_default(),
            keeping_alive: tx.and_then(|tx| tx.tester.keeping_alive()),
            events: std::mem::take(&mut g.events),
            events_dropped: g.events_dropped,
            news: std::mem::take(&mut g.session.news),
        }
    }
}

/// See [`SimHandle::backdoor`].
pub struct Backdoor(Arc<Mutex<SimShared>>);

impl Backdoor {
    /// The network key of the viewed car.
    pub fn network_key(&self) -> Option<[u8; 16]> {
        lock(&self.0).session.world.active_full().map(|f| f.vehicle.network_key())
    }

    /// Solves every objective of the mission.
    pub fn solve(&self) {
        lock(&self.0).session.solve();
    }
}

impl Drop for SimHandle {
    fn drop(&mut self) {
        self.lock().shutdown = true;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lock(shared: &Mutex<SimShared>) -> MutexGuard<'_, SimShared> {
    // A panic elsewhere shouldn't take the simulation down with it.
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn run(shared: Arc<Mutex<SimShared>>, mut bridges: Vec<Option<SocketCanBridge>>) {
    let mut last = Instant::now();
    let mut uncounted = Duration::ZERO;
    let mut owed = Duration::ZERO;
    let mut step_events = Vec::new();
    let mut bridged = Vec::new();
    let mut received = Vec::new();

    loop {
        std::thread::sleep(Duration::from_micros(500));
        let mut g = lock(&shared);
        if g.shutdown {
            return;
        }

        let now = Instant::now();
        let wall = now - last;
        last = now;
        let steps = if g.session.control.paused {
            owed = Duration::ZERO;
            std::mem::take(&mut g.session.control.pending_steps)
        } else {
            owed += wall.mul_f64(g.session.control.effective_speed());
            let n = (owed.as_nanos() / STEP.as_nanos()) as u32;
            owed -= STEP * n;
            if n > MAX_CATCH_UP_STEPS {
                owed = Duration::ZERO; // fell too far behind: skip ahead rather than spiral
            }
            n.min(MAX_CATCH_UP_STEPS)
        };

        for _ in 0..steps {
            let viewed = g.session.world.viewed();
            let count = bridges.len();
            for (i, slot) in bridges.iter_mut().enumerate() {
                let Some(b) = slot else { continue };
                let result = b.receive(&mut received);
                for frame in received.drain(..) {
                    if let Some((_, bus)) = viewed {
                        g.session.world.inject_active(bridged_bus(i, count, bus), frame, NodeId::EXTERNAL);
                    }
                }
                if let Err(e) = result {
                    g.bridges[i] = BridgeStatus::Unavailable { iface: b.iface().to_string(), error: e.to_string() };
                    *slot = None;
                }
            }

            // (Each tapped car's transmitter injects the player's frames
            // inside the step, so they compete with the ECUs' own frames.)
            g.session.step(STEP, &mut step_events);

            for (i, slot) in bridges.iter_mut().enumerate() {
                let (Some(b), Some((car, bus))) = (&mut *slot, viewed) else { continue };
                let tap = (car, bridged_bus(i, count, bus));
                bridged.clear();
                bridged.extend(step_events.iter().filter(|(id, e)| (*id, e.bus) == tap).map(|(_, e)| *e));
                if let Err(e) = b.forward(&bridged) {
                    g.bridges[i] = BridgeStatus::Unavailable { iface: b.iface().to_string(), error: e.to_string() };
                    *slot = None;
                }
            }
            g.events.append(&mut step_events);
        }

        uncounted += wall;
        if uncounted >= GOAL_TICK {
            g.session.tick(uncounted.min(MAX_GOAL_TICK));
            uncounted = Duration::ZERO;
        }

        if g.events.len() > MAX_BUFFERED_EVENTS {
            let excess = g.events.len() - MAX_BUFFERED_EVENTS;
            g.events.drain(..excess);
            g.events_dropped += excess as u64;
        }
        for (bridge, status) in bridges.iter().zip(&mut g.bridges) {
            if let (Some(b), BridgeStatus::Connected { stats, .. }) = (bridge, status) {
                *stats = b.stats();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{Play, Start, TimeCommand};
    use crate::sim::roads::RoadNetwork;
    use crate::sim::scenario::MissionCar;

    fn playing(play: Play) -> Session {
        let mut session = Session::new(Arc::new(RoadNetwork::city(1)), 1, 1, 0);
        session.handle(Command::Start(Start { city: 1, seed: 3, traffic: 5, play }));
        session
    }

    fn car() -> Session {
        playing(Play::Sandbox { car: MissionCar::Sparrow, makes_seed: 0 })
    }

    /// Through the link and nothing else, as a player would.
    #[test]
    fn a_player_needs_only_the_link() {
        let handle = SimHandle::spawn(car(), Vec::new());
        let link: &dyn Link = &handle;
        std::thread::sleep(Duration::from_millis(100));
        let first = link.update();
        assert!(!first.events.is_empty() && first.active.is_some() && first.mission.is_none());
        let play = Play::Mission { id: "a1-first-tap".into(), makes_seed: 1 };
        link.send(Command::Time(TimeCommand::Pause(true)));
        std::thread::sleep(Duration::from_millis(20));
        link.send(Command::Start(Start { city: 1, seed: 3, traffic: 5, play }));
        link.send(Command::Hint(0));
        let next = link.update();
        assert!(next.run == first.run + 1 && next.events.is_empty() && next.control.paused);
        assert_eq!(next.mission.unwrap().hints[0], 1);
        assert_eq!(next.news, [crate::link::News::Hint]);
        assert!(link.update().news.is_empty(), "told once");
    }

    #[test]
    fn thread_runs_pauses_and_steps() {
        let handle = SimHandle::spawn(car(), Vec::new());
        std::thread::sleep(Duration::from_millis(100));
        let t1 = {
            let mut g = handle.lock();
            assert!(!g.events.is_empty(), "traffic flows");
            g.session.control.paused = true;
            g.session.world.now()
        };
        std::thread::sleep(Duration::from_millis(50));
        let t2 = {
            let mut g = handle.lock();
            g.session.control.pending_steps = 10;
            g.session.world.now()
        };
        // The thread may have run one more batch before it saw the pause.
        assert!(t2 - t1 <= Duration::from_millis(MAX_CATCH_UP_STEPS as u64));
        std::thread::sleep(Duration::from_millis(50));
        let t3 = handle.lock().session.world.now();
        assert_eq!(t3 - t2, Duration::from_millis(10), "single steps while paused");
    }

    #[test]
    fn missing_bridge_is_reported_not_fatal() {
        let handle = SimHandle::spawn(car(), vec!["hacarsnope0".into(), "hacarsnope1".into()]);
        let bridges = handle.lock().bridges.clone();
        assert_eq!(bridges.len(), 2);
        assert!(bridges.iter().all(|b| matches!(b, BridgeStatus::Unavailable { .. })));
    }

    #[test]
    fn one_interface_follows_the_view_and_several_are_fixed() {
        assert_eq!(bridged_bus(0, 1, BusId(2)), BusId(2));
        assert_eq!(bridged_bus(0, 3, BusId(2)), BusId(0));
        assert_eq!(bridged_bus(1, 3, BusId(2)), BusId(1));
    }

    /// The real bridge, end to end. Needs vcan0 (`scripts/setup-vcan.sh`) and
    /// can-utils: `cargo test -p hacars_world vcan -- --ignored --nocapture`.
    /// cangen floods "left indicator" while the game's own traffic goes out.
    #[test]
    #[ignore]
    fn vcan_round_trip() {
        let parked = playing(Play::Mission { id: "a1-lights".into(), makes_seed: 1 });
        let handle = SimHandle::spawn(parked, vec!["vcan0".into()]);
        std::thread::sleep(Duration::from_millis(500));
        assert!(matches!(handle.lock().bridges[0], BridgeStatus::Connected { .. }), "is vcan0 up?");
        handle.lock().events.clear();
        let mut cangen = std::process::Command::new("cangen")
            .args(["vcan0", "-I", "25F", "-L", "8", "-D", "0000010000000000", "-g", "2", "-n", "1000"])
            .spawn()
            .expect("cangen (can-utils) is installed");
        let (mut lit, mut samples) = (0u32, 0u32);
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(2200) {
            std::thread::sleep(Duration::from_millis(1));
            lit += handle.lock().session.world.active_snapshot().outputs.left_blinking as u32;
            samples += 1;
        }
        cangen.wait().unwrap();
        let g = handle.lock();
        let injected = g.events.iter().filter(|(_, e)| e.origin == NodeId::EXTERNAL).count();
        let BridgeStatus::Connected { stats, .. } = g.bridges[0] else { panic!("bridge dropped: {:?}", g.bridges) };
        println!("{stats:?}; {injected} injected frames on the bus; indicator held {}%", lit * 100 / samples);
        assert_eq!(injected, 1000, "every frame from cangen reaches the car's bus");
        assert_eq!(stats.dropped, 0);
        assert!(stats.sent > 400, "the game's own traffic goes out meanwhile");
        assert!(lit * 100 / samples > 90, "out-pacing the column module holds the indicator");
    }
}
