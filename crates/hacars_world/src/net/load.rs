//! How many teams this computer can serve: a server, and clients that keep it busy.
//!
//! The clients run on the same computer, over real connections. They take processor time
//! too, so what's measured is on the careful side. The server's own share is counted
//! apart, by the names of its threads.

use std::collections::BTreeMap;
use std::io;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use can_core::SimTime;

use super::client::{Login, enter};
use super::server::{Config, Server};
use super::{MAX_TO_CLIENT, PING_EVERY, ToClient, ToServer, UPDATE_EVERY, parse, read_bytes, write_message};
use crate::link::{Command, Play, Start, TimeCommand, Update};
use crate::mission::progress::Progress;
use crate::sim::scenario::{MissionCar, TRAFFIC};

/// How long the teams may take to get going.
const PREPARE: Duration = Duration::from_secs(30);
/// Then it runs for a moment before it counts.
const SETTLE: Duration = Duration::from_secs(1);

/// What the server has to do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    pub teams: usize,
    /// In each team.
    pub clients: usize,
    /// Tapped cars in each team's world, up to [`MAX_TAPS`](crate::sim::world::MAX_TAPS).
    pub taps: usize,
    /// One of [`SPEEDS`](crate::session::SPEEDS).
    pub speed: f64,
}

/// How it did.
#[derive(Clone, Copy, Debug)]
pub struct Measured {
    /// The slowest world's speed, as a share of what it should have been.
    pub pace: f64,
    /// Updates a second that the worst-served client got.
    pub updates: f64,
    /// The longest that any client waited for one.
    pub longest_wait: Duration,
    /// Bytes a second to all clients together.
    pub bytes: f64,
    /// Processor cores kept busy by the worlds, and by talking with the clients. Only
    /// known on Linux.
    pub cores: Option<(f64, f64)>,
}

impl Measured {
    /// Whether nobody would notice that the server is busy.
    pub fn keeps_up(&self) -> bool {
        self.pace > 0.98 && self.updates > 0.9 / UPDATE_EVERY.as_secs_f64()
    }
}

/// Where the clients are, for all of them to see.
#[derive(Default)]
struct Stage {
    ready: AtomicUsize,
    counting: AtomicBool,
    over: AtomicBool,
}

/// What one client saw while it counted.
#[derive(Default)]
struct Seen {
    first: Option<(Instant, SimTime)>,
    last: Option<(Instant, SimTime)>,
    updates: u32,
    bytes: usize,
    longest_wait: Duration,
}

/// Serves `load` for a while. It starts a server of its own, on a free port.
///
/// With far too much to do, clients can't even get in, or lose their connection. That's an
/// error.
pub fn measure(load: Load, duration: Duration) -> io::Result<Measured> {
    let config = Config { max_clients: load.teams * load.clients, max_teams: load.teams, ..Config::default() };
    let server = Server::start(TcpListener::bind("127.0.0.1:0")?, config)?;
    let stage = Stage::default();
    let mut before = None;
    let mut after = None;
    let mut took = Duration::ZERO;
    let seen = std::thread::scope(|s| {
        let clients = (0..load.teams).flat_map(|team| (0..load.clients).map(move |client| (team, client)));
        let threads = clients
            .map(|(team, client)| {
                let (stage, address) = (&stage, server.addr().to_string());
                std::thread::Builder::new()
                    .name("hacars-load".into())
                    .spawn_scoped(s, move || play(&address, team, client, load, stage))
            })
            .collect::<Vec<_>>();
        let began = Instant::now();
        // None of them ends by itself, unless something went wrong.
        let gave_up = || threads.iter().flatten().any(|t| t.is_finished());
        while stage.ready.load(Ordering::Relaxed) < threads.len() && began.elapsed() < PREPARE && !gave_up() {
            std::thread::sleep(Duration::from_millis(10));
        }
        if stage.ready.load(Ordering::Relaxed) == threads.len() {
            std::thread::sleep(SETTLE);
            stage.counting.store(true, Ordering::Relaxed);
            let began = Instant::now();
            before = busy();
            std::thread::sleep(duration);
            after = busy();
            took = began.elapsed();
        }
        stage.over.store(true, Ordering::Relaxed);
        let join = |t: io::Result<std::thread::ScopedJoinHandle<'_, io::Result<Seen>>>| {
            t?.join().unwrap_or_else(|_| Err(io::Error::other("a client panicked")))
        };
        // Every thread has to be waited for, also after an error.
        threads.into_iter().map(join).collect::<Vec<_>>()
    });
    let seen = seen.into_iter().collect::<io::Result<Vec<Seen>>>()?;
    if took.is_zero() {
        return Err(io::Error::other("the teams didn't get going"));
    }

    let mut all = Measured {
        pace: f64::INFINITY,
        updates: f64::INFINITY,
        longest_wait: Duration::ZERO,
        bytes: 0.0,
        cores: before.zip(after).map(|(before, after)| {
            let cores = |thread: &str| {
                let ran = |at: &BTreeMap<String, f64>| at.get(thread).copied().unwrap_or(0.0);
                (ran(&after) - ran(&before)) / took.as_secs_f64()
            };
            (cores("hacars-sim"), cores("hacars-client"))
        }),
    };
    for client in seen {
        // Somebody who got nothing at all was served as badly as can be.
        let span = client.first.zip(client.last).filter(|(first, last)| last.0 > first.0);
        let (pace, updates) = span.map_or((0.0, 0.0), |(first, last)| {
            let wall = (last.0 - first.0).as_secs_f64();
            ((last.1 - first.1).as_secs_f64() / wall / load.speed, f64::from(client.updates) / wall)
        });
        all.pace = all.pace.min(pace);
        all.updates = all.updates.min(updates);
        all.longest_wait = all.longest_wait.max(client.longest_wait);
        all.bytes += client.bytes as f64 / took.as_secs_f64();
    }
    Ok(all)
}

/// One client. The first in each team starts the sandbox and taps the cars.
fn play(address: &str, team: usize, client: usize, load: Load, stage: &Stage) -> io::Result<Seen> {
    let login = Login {
        server: address.into(),
        name: format!("Client {client}"),
        team: format!("Team {team}"),
        code: String::new(),
    };
    let (_, _, mut stream) = enter(&login, None, 0).map_err(|e| io::Error::other(e.into_text()))?;
    let mut out = stream.get_ref().try_clone()?;
    let mut send = |message| write_message(&mut out, &message);
    let order = |command| ToServer::Command(Box::new(command));
    if client == 0 {
        let progress = Progress { makes_seed: 1, ..Default::default() };
        let play = Play::Sandbox(MissionCar::Merlin);
        send(order(Command::Start(Start { city: 1.into(), seed: team as u64, traffic: TRAFFIC, progress, play })))?;
    }
    let mut asked = client != 0;
    let mut ready = false;
    let mut pinged = Instant::now();
    let mut seen = Seen::default();
    while !stage.over.load(Ordering::Relaxed) {
        let bytes = read_bytes(&mut stream, MAX_TO_CLIENT)?;
        let ToClient::Update(update) = parse(&bytes)? else { return Err(io::Error::other("that's not an update")) };
        let now = Instant::now();
        if pinged.elapsed() >= PING_EVERY {
            pinged = now;
            send(ToServer::Ping(update.seen))?;
        }
        if !asked && update.play != Play::Nothing {
            asked = true;
            let others = update.cars.iter().filter(|c| !c.tapped).map(|c| c.id);
            for car in others.take(load.taps.saturating_sub(update.taps.len())) {
                send(order(Command::Tap(car)))?;
            }
            send(order(Command::Time(TimeCommand::SetSpeed(load.speed))))?;
        }
        if !ready && is_going(&update, load) {
            ready = true;
            stage.ready.fetch_add(1, Ordering::Relaxed);
        }
        if stage.counting.load(Ordering::Relaxed) {
            // The first one only starts the clock.
            if let Some((last, _)) = seen.last {
                seen.updates += 1;
                seen.bytes += bytes.len();
                seen.longest_wait = seen.longest_wait.max(now - last);
            }
            seen.last = Some((now, update.car.now));
            seen.first = seen.first.or(seen.last);
        }
    }
    send(ToServer::Bye)?;
    Ok(seen)
}

fn is_going(update: &Update, load: Load) -> bool {
    update.play != Play::Nothing && update.taps.len() == load.taps && update.control.speed == load.speed
}

/// The seconds of processor time that this program's threads have had, by thread name.
/// Those that have ended aren't in it.
fn busy() -> Option<BTreeMap<String, f64>> {
    let mut all = BTreeMap::new();
    for task in std::fs::read_dir("/proc/self/task").ok()?.flatten() {
        let read = |file: &str| std::fs::read_to_string(task.path().join(file));
        // A thread can end in the meantime.
        let Ok(stat) = read("stat") else { continue };
        let (name, coarse) = name_and_time(&stat)?;
        // Hundreds of threads that do a little each hide in `stat`'s rounding. This has
        // nanoseconds, but not every kernel has this.
        let exact = read("schedstat").ok().and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok());
        *all.entry(name.to_string()).or_default() += exact.map_or(coarse, |ns| ns as f64 / 1e9);
    }
    Some(all)
}

/// From a line such as `7 (name) S 1 ...`. The name can have spaces and brackets in it.
fn name_and_time(stat: &str) -> Option<(&str, f64)> {
    /// What Linux counts in here, whatever the kernel does inside.
    const TICKS_PER_SEC: f64 = 100.0;
    let (start, rest) = stat.rsplit_once(')')?;
    let (_, name) = start.split_once('(')?;
    // The time in the program and in the kernel: fields 14 and 15, and the rest begins at 3.
    let mut times = rest.split_whitespace().skip(11).map(|t| t.parse::<u64>().ok());
    Some((name, (times.next()?? + times.next()??) as f64 / TICKS_PER_SEC))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_load_is_served() {
        let load = Load { teams: 2, clients: 2, taps: 2, speed: 2.0 };
        let m = measure(load, Duration::from_millis(1500)).unwrap();
        // Other tests run at the same time, so it needn't keep up.
        assert!(m.pace > 0.3 && m.pace < 1.2 && m.updates > 5.0 && m.bytes > 10_000.0, "{m:?}");
        if cfg!(target_os = "linux") {
            let (worlds, talking) = m.cores.unwrap();
            assert!(worlds > 0.0 && talking > 0.0, "{m:?}");
        }
    }

    #[test]
    fn reads_thread_times() {
        let line = "7 (a (b) c) S 1 2 3 4 5 6 7 8 9 10 120 30 0 0 20 0";
        assert_eq!(name_and_time(line), Some(("a (b) c", 1.5)));
        assert_eq!(name_and_time("nonsense"), None);
    }
}
