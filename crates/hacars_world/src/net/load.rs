//! How many teams a computer can serve: a server, and clients that keep it busy.
//!
//! [`measure`] runs the clients on the same computer, over real connections. They take
//! processor time too, so what's measured is on the careful side. The server's own share is
//! counted apart, by the names of its threads.
//!
//! [`measure_remote`] runs them here and the server on another computer, as at an event: a
//! Raspberry Pi, say, started with `hacars_server --measured`. Its [`Health`] comes from a port
//! of its own ([`serve_health`]), next to the game's.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use can_core::SimTime;

use super::cars::Known;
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
    /// The server's processor at its hottest (°C), and its slowest clock (MHz): one that gets
    /// too hot slows down. Only known on Linux, and not on every computer.
    pub celsius: Option<f64>,
    pub mhz: Option<f64>,
    /// Whether a Raspberry Pi said that it was slowing down, to stay cool or because its power
    /// was too low. Only a Pi says.
    pub slowed: Option<bool>,
}

/// How the server's computer is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    /// Seconds of processor time that the server's threads have had, by thread name.
    /// Empty where that isn't known.
    pub busy: BTreeMap<String, f64>,
    /// The worlds that it runs.
    pub worlds: usize,
    pub cores: usize,
    pub celsius: Option<f64>,
    /// How fast its fastest core runs now (MHz).
    pub mhz: Option<f64>,
    /// A Raspberry Pi's firmware is slowing it down now: see [`slowed`].
    pub slowed: Option<bool>,
}

impl Health {
    /// This program's, on this computer.
    pub fn here() -> Self {
        let tasks = std::fs::read_dir("/proc/self/task").into_iter().flatten().flatten();
        let named = |t: &std::fs::DirEntry| std::fs::read_to_string(t.path().join("comm")).ok();
        Self {
            busy: busy().unwrap_or_default(),
            worlds: tasks.filter(|t| named(t).is_some_and(|n| n.trim() == WORLD_THREAD)).count(),
            cores: std::thread::available_parallelism().map_or(1, usize::from),
            celsius: celsius(),
            mhz: mhz(),
            slowed: slowed(),
        }
    }

    /// As it goes over the network: a line for each thing.
    fn to_text(&self) -> String {
        let mut text = format!("cores {}\nworlds {}\n", self.cores, self.worlds);
        if let Some(c) = self.celsius {
            text += &format!("celsius {c}\n");
        }
        if let Some(m) = self.mhz {
            text += &format!("mhz {m}\n");
        }
        if let Some(s) = self.slowed {
            text += &format!("slowed {s}\n");
        }
        for (name, seconds) in &self.busy {
            // The time first: a name can have spaces in it.
            text += &format!("busy {seconds} {name}\n");
        }
        text
    }

    fn from_text(text: &str) -> Option<Self> {
        let mut health = Self::default();
        for line in text.lines() {
            let (what, rest) = line.split_once(' ')?;
            match what {
                "cores" => health.cores = rest.parse().ok()?,
                "worlds" => health.worlds = rest.parse().ok()?,
                "celsius" => health.celsius = Some(rest.parse().ok()?),
                "mhz" => health.mhz = Some(rest.parse().ok()?),
                "slowed" => health.slowed = Some(rest.parse().ok()?),
                "busy" => {
                    let (seconds, name) = rest.split_once(' ')?;
                    health.busy.insert(name.into(), seconds.parse().ok()?);
                }
                _ => {} // from a newer server
            }
        }
        (health.cores > 0).then_some(health)
    }

    /// Asks the server at `at` (its health port).
    pub fn ask(at: SocketAddr) -> io::Result<Self> {
        let stream = TcpStream::connect_timeout(&at, Duration::from_secs(5))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut text = String::new();
        stream.take(MAX_HEALTH).read_to_string(&mut text)?;
        Self::from_text(&text).ok_or_else(|| io::Error::other(format!("{at} doesn't answer like a measured server")))
    }
}

/// The threads that run worlds and that talk with clients, as `runner.rs` and `server.rs` name them.
const WORLD_THREAD: &str = "hacars-sim";
const CLIENT_THREAD: &str = "hacars-client";
/// The most a health report may be (bytes).
const MAX_HEALTH: u64 = 64 * 1024;
/// How often the health of the server is looked at while it's measured.
const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How long a server measured from elsewhere may take to end the last worlds.
const EMPTY_WITHIN: Duration = Duration::from_secs(30);

/// Answers everybody who connects to `listener` with this program's [`Health`], until the
/// program ends. For `hacars_server --measured`.
pub fn serve_health(listener: TcpListener) -> io::Result<()> {
    std::thread::Builder::new().name("hacars-health".into()).spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
            let _ = stream.write_all(Health::here().to_text().as_bytes());
        }
    })?;
    Ok(())
}

/// `pick` of the two, or whichever there is.
fn either(a: Option<f64>, b: Option<f64>, pick: fn(f64, f64) -> f64) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(pick(a, b)),
        (a, b) => a.or(b),
    }
}

/// The processor's temperature (°C), from the first sensor that is the processor's.
fn celsius() -> Option<f64> {
    // A Pi's, Intel's, then anything else that says it's the processor's.
    let zones: Vec<(String, std::path::PathBuf)> = std::fs::read_dir("/sys/class/thermal")
        .ok()?
        .flatten()
        .filter(|z| z.file_name().to_string_lossy().starts_with("thermal_zone"))
        .filter_map(|z| Some((std::fs::read_to_string(z.path().join("type")).ok()?.trim().to_lowercase(), z.path())))
        .collect();
    let rank = |kind: &str| match kind {
        "cpu-thermal" | "cpu_thermal" => 0,
        "x86_pkg_temp" => 1,
        _ if kind.contains("cpu") || kind.contains("soc") => 2,
        _ => 3,
    };
    let (kind, zone) = zones.iter().min_by_key(|(kind, _)| rank(kind))?;
    if rank(kind) == 3 {
        return None;
    }
    let milli: f64 = std::fs::read_to_string(zone.join("temp")).ok()?.trim().parse().ok()?;
    Some(milli / 1000.0)
}

/// How fast the fastest processor core runs now (MHz). An idle one may run slower to save power,
/// but a busy one runs as fast as it may.
fn mhz() -> Option<f64> {
    let cores = std::fs::read_dir("/sys/devices/system/cpu").ok()?.flatten();
    let khz = cores.filter_map(|c| {
        std::fs::read_to_string(c.path().join("cpufreq/scaling_cur_freq")).ok()?.trim().parse::<f64>().ok()
    });
    Some(khz.fold(None::<f64>, |most, k| Some(most.map_or(k, |m| m.max(k))))? / 1000.0)
}

/// Whether a Raspberry Pi's firmware slows it down now: what `vcgencmd get_throttled` says, bits
/// 1 to 3 (power too low; clock held down; too hot). `None` on other computers.
fn slowed() -> Option<bool> {
    const NOW: u32 = 0b1110;
    let places =
        ["/sys/devices/platform/soc/soc:firmware/get_throttled", "/sys/devices/platform/soc:firmware/get_throttled"];
    let text = places.iter().find_map(|p| std::fs::read_to_string(p).ok())?;
    let text = text.trim();
    let bits = u32::from_str_radix(text.trim_start_matches("0x"), 16).ok()?;
    Some(bits & NOW != 0)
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
    drive(load, duration, server.addr(), &|| Ok(Health::here()))
}

/// Has the server at `server` serve `load` for a while, with the clients here. It has to be a
/// `hacars_server --measured`, with its [`Health`] at `health`. The worlds of the last
/// measurement have to end first.
pub fn measure_remote(load: Load, duration: Duration, server: SocketAddr, health: SocketAddr) -> io::Result<Measured> {
    let began = Instant::now();
    while Health::ask(health)?.worlds > 0 {
        if began.elapsed() > EMPTY_WITHIN {
            return Err(io::Error::other("the server still runs worlds: is somebody playing on it?"));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    drive(load, duration, server, &|| Health::ask(health))
}

/// Serves `load` with clients of its own, from the server at `server`, and asks `look` how
/// the server is doing.
fn drive(
    load: Load,
    duration: Duration,
    server: SocketAddr,
    look: &dyn Fn() -> io::Result<Health>,
) -> io::Result<Measured> {
    let stage = Stage::default();
    let mut before = None;
    let mut after = None;
    let (mut hottest, mut slowest, mut slowed) = (None::<f64>, None::<f64>, None::<bool>);
    let mut trouble = None;
    let mut took = Duration::ZERO;
    let seen = std::thread::scope(|s| {
        let clients = (0..load.teams).flat_map(|team| (0..load.clients).map(move |client| (team, client)));
        let threads = clients
            .map(|(team, client)| {
                let (stage, address) = (&stage, server.to_string());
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
            let mut note = |health: io::Result<Health>| match health {
                Ok(h) => {
                    hottest = either(hottest, h.celsius, f64::max);
                    slowest = either(slowest, h.mhz, f64::min);
                    slowed = match (slowed, h.slowed) {
                        (Some(a), Some(b)) => Some(a || b),
                        (a, b) => a.or(b),
                    };
                    Some(h.busy)
                }
                Err(e) => {
                    trouble = Some(e);
                    None
                }
            };
            before = note(look());
            while before.is_some() && after.is_none() {
                let left = duration.saturating_sub(began.elapsed());
                std::thread::sleep(left.min(LOOK_EVERY));
                let busy = note(look());
                if busy.is_none() || left <= LOOK_EVERY {
                    took = began.elapsed();
                    after = Some(busy);
                }
            }
        }
        stage.over.store(true, Ordering::Relaxed);
        let join = |t: io::Result<std::thread::ScopedJoinHandle<'_, io::Result<Seen>>>| {
            t?.join().unwrap_or_else(|_| Err(io::Error::other("a client panicked")))
        };
        // Every thread has to be waited for, also after an error.
        threads.into_iter().map(join).collect::<Vec<_>>()
    });
    let seen = seen.into_iter().collect::<io::Result<Vec<Seen>>>()?;
    if let Some(e) = trouble {
        return Err(io::Error::other(format!("couldn't ask the server how it's doing: {e}")));
    }
    let (Some(before), Some(Some(after))) = (before, after) else {
        return Err(io::Error::other("the teams didn't get going"));
    };

    let mut all = Measured {
        pace: f64::INFINITY,
        updates: f64::INFINITY,
        longest_wait: Duration::ZERO,
        bytes: 0.0,
        cores: (!before.is_empty()).then(|| {
            let cores = |thread: &str| {
                let ran = |at: &BTreeMap<String, f64>| at.get(thread).copied().unwrap_or(0.0);
                (ran(&after) - ran(&before)) / took.as_secs_f64()
            };
            (cores(WORLD_THREAD), cores(CLIENT_THREAD))
        }),
        celsius: hottest,
        mhz: slowest,
        slowed,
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
    let (_, _, mut out, mut incoming) = enter(&login, None, 0).map_err(|e| io::Error::other(e.into_text()))?;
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
    let mut known = Known::default();
    while !stage.over.load(Ordering::Relaxed) {
        let bytes = read_bytes(&mut incoming, MAX_TO_CLIENT)?;
        let ToClient::Update(update, cars, frames) = parse(&bytes)? else {
            return Err(io::Error::other("that's not an update"));
        };
        let update = known.unpack(update, cars, frames)?;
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
    fn health_goes_over_the_network() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        serve_health(listener).unwrap();
        let mut here = Health::here();
        here.busy.insert("a (b) c".into(), 1.5);
        assert_eq!(Health::from_text(&here.to_text()), Some(here));
        let asked = Health::ask(at).unwrap();
        assert!(asked.cores > 0);
        if cfg!(target_os = "linux") {
            assert!(asked.busy.contains_key("hacars-health"), "{asked:?}");
        }
        assert_eq!(Health::from_text("nonsense"), None);
    }

    #[test]
    fn a_load_is_served_from_another_computer() {
        // Here that's the same one, but it's asked over the network all the same.
        let config = Config { max_teams: 4, max_clients: 8, keep_team: Duration::ZERO, ..Config::default() };
        let server = Server::start(TcpListener::bind("127.0.0.1:0").unwrap(), config).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let health = listener.local_addr().unwrap();
        serve_health(listener).unwrap();
        let load = Load { teams: 2, clients: 1, taps: 1, speed: 1.0 };
        for _ in 0..2 {
            // The second time, the first one's worlds have to end first.
            let m = measure_remote(load, Duration::from_millis(1500), server.addr(), health).unwrap();
            assert!(m.updates > 5.0 && m.bytes > 10_000.0, "{m:?}");
            if cfg!(target_os = "linux") {
                assert!(m.cores.unwrap().0 > 0.0, "{m:?}");
            }
        }
    }

    #[test]
    fn reads_thread_times() {
        let line = "7 (a (b) c) S 1 2 3 4 5 6 7 8 9 10 120 30 0 0 20 0";
        assert_eq!(name_and_time(line), Some(("a (b) c", 1.5)));
        assert_eq!(name_and_time("nonsense"), None);
    }
}
