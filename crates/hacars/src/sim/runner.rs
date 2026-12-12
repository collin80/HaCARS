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
//! Bevy systems lock [`SimShared`] once per frame to read a snapshot, take the
//! new bus events and change the controls. The sim thread holds the lock only
//! for the few microseconds a step takes.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use can_bridge::{BridgeStats, SocketCanBridge};
use can_core::{BusEvent, BusId, NodeId};

use super::world::{CarId, World};

pub const STEP: Duration = Duration::from_millis(1);
/// Most sim steps per loop iteration, so a long stall can't freeze the thread.
const MAX_CATCH_UP_STEPS: u32 = 250;
/// Most events buffered for the UI. Past this, the oldest are dropped.
const MAX_BUFFERED_EVENTS: usize = 200_000;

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
    shutdown: bool,
}

impl Default for SimControl {
    fn default() -> Self {
        Self { paused: false, speed: 1.0, pending_steps: 0, realtime_lock: false, shutdown: false }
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum BridgeStatus {
    Connected { iface: String, stats: BridgeStats },
    Unavailable { iface: String, error: String },
}

pub struct SimShared {
    pub world: World,
    pub control: SimControl,
    /// Bus events not yet taken by the UI, with the tapped car each came from.
    pub events: Vec<(CarId, BusEvent)>,
    pub events_dropped: u64,
    /// One per requested interface. Empty if the bridge is off.
    pub bridges: Vec<BridgeStatus>,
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
    pub fn spawn(world: World, ifaces: Vec<String>) -> Self {
        let (bridges, statuses) = ifaces
            .into_iter()
            .map(|iface| match SocketCanBridge::open(&iface) {
                Ok(b) => (Some(b), BridgeStatus::Connected { iface, stats: BridgeStats::default() }),
                Err(e) => (None, BridgeStatus::Unavailable { iface, error: e.to_string() }),
            })
            .unzip();
        let shared = Arc::new(Mutex::new(SimShared {
            world,
            control: SimControl::default(),
            events: Vec::new(),
            events_dropped: 0,
            bridges: statuses,
        }));
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("hacars-sim".into())
            .spawn(move || run(thread_shared, bridges))
            .expect("spawn sim thread");
        Self { shared, thread: Some(thread) }
    }

    pub fn lock(&self) -> MutexGuard<'_, SimShared> {
        lock(&self.shared)
    }

    /// Swaps in a new world (for a new mission), dropping traffic the UI
    /// hasn't taken yet. The bridges stay open.
    pub fn restart(&self, world: World) {
        let mut g = self.lock();
        g.world = world;
        g.events.clear();
        g.control.pending_steps = 0;
    }
}

impl Drop for SimHandle {
    fn drop(&mut self) {
        self.lock().control.shutdown = true;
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
    let mut owed = Duration::ZERO;
    let mut step_events = Vec::new();
    let mut bridged = Vec::new();
    let mut received = Vec::new();

    loop {
        std::thread::sleep(Duration::from_micros(500));
        let mut g = lock(&shared);
        if g.control.shutdown {
            return;
        }

        let now = Instant::now();
        let wall = now - last;
        last = now;
        let steps = if g.control.paused {
            owed = Duration::ZERO;
            std::mem::take(&mut g.control.pending_steps)
        } else {
            owed += wall.mul_f64(g.control.effective_speed());
            let n = (owed.as_nanos() / STEP.as_nanos()) as u32;
            owed -= STEP * n;
            if n > MAX_CATCH_UP_STEPS {
                owed = Duration::ZERO; // fell too far behind: skip ahead rather than spiral
            }
            n.min(MAX_CATCH_UP_STEPS)
        };

        for _ in 0..steps {
            let viewed = g.world.viewed();
            let count = bridges.len();
            for (i, slot) in bridges.iter_mut().enumerate() {
                let Some(b) = slot else { continue };
                let result = b.receive(&mut received);
                for frame in received.drain(..) {
                    if let Some((_, bus)) = viewed {
                        g.world.inject_active(bridged_bus(i, count, bus), frame, NodeId::EXTERNAL);
                    }
                }
                if let Err(e) = result {
                    g.bridges[i] = BridgeStatus::Unavailable { iface: b.iface().to_string(), error: e.to_string() };
                    *slot = None;
                }
            }

            // (Each tapped car's transmitter injects the player's frames
            // inside the step, so they compete with the ECUs' own frames.)
            g.world.step(STEP, &mut step_events);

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
    use crate::sim::roads::RoadNetwork;
    use crate::sim::scenario::Scenario;

    fn car() -> World {
        Scenario::Driving.build(&Arc::new(RoadNetwork::city(1)), 1, None, 5)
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
    fn thread_runs_pauses_and_steps() {
        let handle = SimHandle::spawn(car(), Vec::new());
        std::thread::sleep(Duration::from_millis(100));
        let t1 = {
            let mut g = handle.lock();
            assert!(!g.events.is_empty(), "traffic flows");
            g.control.paused = true;
            g.world.now()
        };
        std::thread::sleep(Duration::from_millis(50));
        let t2 = {
            let mut g = handle.lock();
            g.control.pending_steps = 10;
            g.world.now()
        };
        // The thread may have run one more batch before it saw the pause.
        assert!(t2 - t1 <= Duration::from_millis(MAX_CATCH_UP_STEPS as u64));
        std::thread::sleep(Duration::from_millis(50));
        let t3 = handle.lock().world.now();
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
    /// can-utils: `cargo test -p hacars vcan -- --ignored --nocapture`.
    /// cangen floods "left indicator" while the game's own traffic goes out.
    #[test]
    #[ignore]
    fn vcan_round_trip() {
        let world = Scenario::Parked.build(&Arc::new(RoadNetwork::city(1)), 3, None, 5);
        let handle = SimHandle::spawn(world, vec!["vcan0".into()]);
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
            lit += handle.lock().world.active_snapshot().outputs.left_blinking as u32;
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
