//! Runs the simulation on its own thread.
//!
//! The car is simulated in 1 ms steps, paced to wall-clock time and scaled
//! by the time controls. Bus timing therefore doesn't depend on the frame
//! rate, and frames reach the SocketCAN bridge with realistic spacing rather
//! than in bursts once per rendered frame.
//!
//! Bevy systems lock [`SimShared`] once per frame to read a snapshot, take the
//! new bus events and change the controls. The sim thread holds the lock only
//! for the few microseconds a step takes.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use can_bridge::{BridgeStats, SocketCanBridge};
use can_core::{BusEvent, NodeId};

use super::car::CarSim;
use super::transmit::Transmitter;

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
    Disabled,
    Connected { iface: String, stats: BridgeStats },
    Unavailable { iface: String, error: String },
}

pub struct SimShared {
    pub car: CarSim,
    pub control: SimControl,
    /// What the player is transmitting onto the car's bus.
    pub tx: Transmitter,
    /// Bus events not yet taken by the UI.
    pub events: Vec<BusEvent>,
    pub events_dropped: u64,
    pub bridge: BridgeStatus,
}

pub struct SimHandle {
    shared: Arc<Mutex<SimShared>>,
    thread: Option<JoinHandle<()>>,
}

impl SimHandle {
    /// Starts the sim thread. With `bridge_iface`, the car's bus is bridged to
    /// that SocketCAN interface, or the status records why it couldn't be.
    pub fn spawn(car: CarSim, bridge_iface: Option<String>) -> Self {
        let (bridge, status) = match bridge_iface {
            None => (None, BridgeStatus::Disabled),
            Some(iface) => match SocketCanBridge::open(&iface) {
                Ok(b) => (Some(b), BridgeStatus::Connected { iface, stats: BridgeStats::default() }),
                Err(e) => (None, BridgeStatus::Unavailable { iface, error: e.to_string() }),
            },
        };
        let shared = Arc::new(Mutex::new(SimShared {
            car,
            control: SimControl::default(),
            tx: Transmitter::default(),
            events: Vec::new(),
            events_dropped: 0,
            bridge: status,
        }));
        let thread_shared = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("hacars-sim".into())
            .spawn(move || run(thread_shared, bridge))
            .expect("spawn sim thread");
        Self { shared, thread: Some(thread) }
    }

    pub fn lock(&self) -> MutexGuard<'_, SimShared> {
        lock(&self.shared)
    }

    /// Swaps in a new car (for a new mission), dropping traffic the UI
    /// hasn't taken yet. The bridge stays open.
    pub fn restart(&self, car: CarSim) {
        let mut g = self.lock();
        g.car = car;
        g.tx = Transmitter::default();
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

fn run(shared: Arc<Mutex<SimShared>>, mut bridge: Option<SocketCanBridge>) {
    let mut last = Instant::now();
    let mut owed = Duration::ZERO;
    let mut step_events = Vec::new();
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
            if let Some(b) = &mut bridge {
                let result = b.receive(&mut received);
                for frame in received.drain(..) {
                    g.car.vehicle.inject_from(frame, NodeId::EXTERNAL);
                }
                if let Err(e) = result {
                    g.bridge = BridgeStatus::Unavailable { iface: b.iface().to_string(), error: e.to_string() };
                    bridge = None;
                }
            }

            // Inject the player's transmitted frames at this instant, so they
            // compete for the bus with the ECUs' own frames in this step.
            {
                let shared = &mut *g;
                shared.tx.pump(&mut shared.car.vehicle);
            }

            g.car.step(STEP, &mut step_events);

            if let Some(b) = &mut bridge
                && let Err(e) = b.forward(&step_events)
            {
                g.bridge = BridgeStatus::Unavailable { iface: b.iface().to_string(), error: e.to_string() };
                bridge = None;
            }
            g.events.append(&mut step_events);
        }

        if g.events.len() > MAX_BUFFERED_EVENTS {
            let excess = g.events.len() - MAX_BUFFERED_EVENTS;
            g.events.drain(..excess);
            g.events_dropped += excess as u64;
        }
        if let (Some(b), BridgeStatus::Connected { stats, .. }) = (&bridge, &mut g.bridge) {
            *stats = b.stats();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::track::Track;
    use vehicle_sim::reference::kestrel_sparrow;
    use vehicle_sim::{Vehicle, VehicleConfig};

    fn car() -> CarSim {
        let vehicle = Vehicle::new(kestrel_sparrow(), VehicleConfig::default()).unwrap();
        CarSim::new(vehicle, Arc::new(Track::demo_loop()))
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
        let handle = SimHandle::spawn(car(), None);
        std::thread::sleep(Duration::from_millis(100));
        let t1 = {
            let mut g = handle.lock();
            assert!(!g.events.is_empty(), "traffic flows");
            g.control.paused = true;
            g.car.vehicle.now()
        };
        std::thread::sleep(Duration::from_millis(50));
        let t2 = {
            let mut g = handle.lock();
            g.control.pending_steps = 10;
            g.car.vehicle.now()
        };
        // The thread may have run one more batch before it saw the pause.
        assert!(t2 - t1 <= Duration::from_millis(MAX_CATCH_UP_STEPS as u64));
        std::thread::sleep(Duration::from_millis(50));
        let t3 = handle.lock().car.vehicle.now();
        assert_eq!(t3 - t2, Duration::from_millis(10), "single steps while paused");
    }

    #[test]
    fn missing_bridge_is_reported_not_fatal() {
        let handle = SimHandle::spawn(car(), Some("hacarsnope0".into()));
        assert!(matches!(handle.lock().bridge, BridgeStatus::Unavailable { .. }));
    }
}
