//! The SocketCAN bridge on a client's own computer.
//!
//! The traffic arrives in bunches, 30 times a second. Real tools should see it the way
//! it was on the bus, so each frame waits until as much time has passed as there was
//! between it and the first.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use can_bridge::{BridgeStats, SocketCanBridge};
use can_core::{BusEvent, BusId, CanFrame, SimTime};

use crate::link::{BridgeStatus, Command, Update};
use crate::runner::bridged_bus;
use crate::sim::world::CarId;

/// How far the frames may be behind or ahead before their clock is set again.
const MAX_LAG: Duration = Duration::from_millis(150);

/// What an update holds for the bridges.
struct Bunch {
    viewed: Option<(CarId, BusId)>,
    speed: f64,
    events: Vec<BusEvent>,
}

/// The bridges of a client. They end when this is dropped.
pub struct ClientBridges {
    bunches: Sender<Bunch>,
    statuses: Arc<Mutex<Vec<BridgeStatus>>>,
}

impl ClientBridges {
    /// Opens the interfaces. Frames from them go to `send` as commands.
    pub fn open(ifaces: Vec<String>, send: impl Fn(Command) + Send + 'static) -> Self {
        let (bridges, statuses): (Vec<_>, Vec<_>) = ifaces.into_iter().map(open).unzip();
        let statuses = Arc::new(Mutex::new(statuses));
        let (bunches, incoming) = channel();
        if bridges.iter().any(Option::is_some) {
            let statuses = Arc::clone(&statuses);
            std::thread::Builder::new()
                .name("hacars-bridge".into())
                .spawn(move || run(bridges, &incoming, &statuses, send))
                .expect("spawn bridge thread");
        }
        Self { bunches, statuses }
    }

    pub fn statuses(&self) -> Vec<BridgeStatus> {
        self.statuses.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Passes on the traffic of the car being viewed.
    pub fn forward(&self, update: &Update) {
        let viewed = update.active.map(|id| (id, update.car.bus));
        let events = update.events.iter().filter(|(id, _)| Some(*id) == update.active).map(|(_, e)| *e);
        let bunch = Bunch { viewed, speed: update.control.effective_speed(), events: events.collect() };
        let _ = self.bunches.send(bunch); // it fails if there's no bridge
    }
}

fn open(iface: String) -> (Option<SocketCanBridge>, BridgeStatus) {
    match SocketCanBridge::open(&iface) {
        Ok(b) => (Some(b), BridgeStatus::Connected { iface, stats: BridgeStats::default() }),
        Err(e) => (None, BridgeStatus::Unavailable { iface, error: e.to_string() }),
    }
}

/// Says when each frame is due.
#[derive(Default)]
struct Pace {
    /// A moment on the bus, and when that is here.
    start: Option<(SimTime, Instant)>,
    speed: f64,
}

impl Pace {
    /// When a frame from `at` is due, hearing of it `now`.
    fn due(&mut self, at: SimTime, speed: f64, now: Instant) -> Instant {
        if let Some((t0, start)) = self.start.filter(|(t0, _)| *t0 <= at && self.speed == speed) {
            let due = start + (at - t0).div_f64(speed.max(0.01));
            if due + MAX_LAG >= now && due <= now + MAX_LAG {
                return due;
            }
        }
        (self.start, self.speed) = (Some((at, now)), speed);
        now
    }
}

fn run(
    mut bridges: Vec<Option<SocketCanBridge>>,
    incoming: &Receiver<Bunch>,
    statuses: &Mutex<Vec<BridgeStatus>>,
    send: impl Fn(Command),
) {
    let count = bridges.len();
    let mut viewed = None;
    let mut waiting: VecDeque<(Instant, BusEvent)> = VecDeque::new();
    let mut pace = Pace::default();
    let mut received: Vec<CanFrame> = Vec::new();
    loop {
        loop {
            match incoming.try_recv() {
                Ok(bunch) => {
                    if viewed != bunch.viewed {
                        waiting.clear(); // they're from the bus being left
                        viewed = bunch.viewed;
                    }
                    let now = Instant::now();
                    waiting.extend(bunch.events.into_iter().map(|e| (pace.due(e.timestamp, bunch.speed, now), e)));
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let now = Instant::now();
        let ready = waiting.iter().take_while(|(at, _)| *at <= now).count();
        let due: Vec<BusEvent> = waiting.drain(..ready).map(|(_, e)| e).collect();
        for (i, slot) in bridges.iter_mut().enumerate() {
            let Some(b) = slot else { continue };
            let mut result = b.receive(&mut received);
            if let Some((car, bus)) = viewed {
                let bus = bridged_bus(i, count, bus);
                if !received.is_empty() {
                    send(Command::Inject { car, bus, frames: std::mem::take(&mut received) });
                }
                let events: Vec<BusEvent> = due.iter().filter(|e| e.bus == bus).copied().collect();
                result = result.and_then(|()| b.forward(&events));
            }
            received.clear();
            let iface = b.iface().to_string();
            let status = match result {
                Ok(()) => BridgeStatus::Connected { iface, stats: b.stats() },
                Err(e) => {
                    *slot = None;
                    BridgeStatus::Unavailable { iface, error: e.to_string() }
                }
            };
            statuses.lock().unwrap_or_else(|e| e.into_inner())[i] = status;
        }
        std::thread::sleep(Duration::from_micros(500));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_keep_their_distance() {
        let ms = Duration::from_millis;
        let now = Instant::now();
        let mut pace = Pace::default();
        assert_eq!(pace.due(SimTime::from_millis(1000), 1.0, now), now);
        assert_eq!(pace.due(SimTime::from_millis(1030), 1.0, now), now + ms(30));
        // The next bunch is a bit late or early, which doesn't show.
        assert_eq!(pace.due(SimTime::from_millis(1033), 1.0, now + ms(40)), now + ms(33));
        // After a pause the clock starts again, as it does in a new mission or at another speed.
        assert_eq!(pace.due(SimTime::from_millis(1066), 1.0, now + ms(5000)), now + ms(5000));
        assert_eq!(pace.due(SimTime::from_millis(5), 1.0, now + ms(5001)), now + ms(5001));
        assert_eq!(pace.due(SimTime::from_millis(6), 0.5, now + ms(5002)), now + ms(5002));
        assert_eq!(pace.due(SimTime::from_millis(16), 0.5, now + ms(5002)), now + ms(5022));
    }
}
