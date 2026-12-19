//! The server's side: a session for each team, and a pair of threads for each client.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::cars::Known;
use super::check::check;
use super::secure::{self, Keys, Receiver};
use super::{
    Hello, MAX_HELLO, MAX_TO_SERVER, Pass, SILENCE, ToClient, ToServer, UPDATE_EVERY, VERSION, clean_name, greet,
    greeted, read_message, write_message,
};
use crate::duel::{Lobby, Rules};
use crate::event::{Admission, Event, random};
use crate::link::Link;
use crate::mission::data::Campaign;
use crate::runner::{LocalLink, SimHandle};
use crate::session::Session;
use crate::sim::cities::City;
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::TRAFFIC;

#[derive(Clone)]
pub struct Config {
    /// Connections at the same time.
    pub max_clients: usize,
    /// Teams, each with a world of its own.
    pub max_teams: usize,
    /// How long a lost client's place is kept.
    pub keep_client: Duration,
    /// How long the game of a team is kept when nobody is there.
    pub keep_team: Duration,
    /// Whether to print who comes and goes.
    pub log: bool,
    /// The competition being held here. Without one, anybody can make a team and play anything.
    pub event: Option<Arc<Event>>,
    /// The numbers for teams that play Lockdown.
    pub lockdown: Rules,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_clients: 32,
            max_teams: 8,
            keep_client: Duration::from_secs(120),
            keep_team: Duration::from_secs(4 * 3600),
            log: false,
            event: None,
            lockdown: Rules::default(),
        }
    }
}

/// A client may send this many commands a second, and this many at once. After that it's
/// read more slowly.
const COMMANDS_PER_SEC: f64 = 1000.0;
const BURST: f64 = 2000.0;

/// How often the listener looks for somebody new.
const ACCEPT_EVERY: Duration = Duration::from_millis(20);

/// How long somebody who wasn't let in waits for the answer, so that codes can't be guessed.
const THINK_IT_OVER: Duration = Duration::from_millis(500);

/// A client's place in its team. It outlives a lost connection for a while.
struct Place {
    ticket: u64,
    name: String,
    link: Arc<LocalLink>,
    /// Which connection has it now, and the stream to end that with.
    connection: u64,
    stream: TcpStream,
    lost: Option<Instant>,
}

struct Team {
    sim: SimHandle,
    places: Vec<Place>,
    /// Since when nobody has been there.
    empty: Option<Instant>,
}

#[derive(Default)]
struct State {
    teams: BTreeMap<String, Team>,
    /// Every connection, also those that haven't said who they are.
    connections: HashMap<u64, TcpStream>,
    last_connection: u64,
}

struct Shared {
    config: Config,
    /// An event's, or new ones every time.
    keys: Keys,
    missions: u64,
    lobby: Arc<Lobby>,
    stop: AtomicBool,
    state: Mutex<State>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn log(&self, what: &str) {
        if self.config.log {
            println!("{what}");
        }
    }
}

/// A running server. It ends when this is dropped.
pub struct Server {
    addr: SocketAddr,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// Writes the event's standings.
    keeper: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start(listener: TcpListener, config: Config) -> io::Result<Self> {
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let keys = config.event.as_ref().map_or_else(Keys::generate, |e| e.keys());
        let shared = Arc::new(Shared {
            lobby: Arc::new(Lobby::new(config.lockdown.clone())),
            config,
            keys,
            missions: Campaign::fingerprint(),
            stop: AtomicBool::new(false),
            state: Mutex::default(),
        });
        let keeper = match &shared.config.event {
            Some(event) => {
                let (event, shared) = (Arc::clone(event), Arc::clone(&shared));
                let keep = move || event.keep_saving(|what| shared.log(what));
                Some(std::thread::Builder::new().name("hacars-standings".into()).spawn(keep)?)
            }
            None => None,
        };
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new().name("hacars-server".into()).spawn(move || listen(&listener, &shared))?
        };
        Ok(Self { addr, shared, thread: Some(thread), keeper })
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Waits until the server ends, which it doesn't by itself.
    pub fn wait(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Cuts every connection, as a bad network would.
    #[cfg(test)]
    pub(super) fn cut(&self) {
        for stream in self.shared.lock().connections.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    #[cfg(test)]
    pub(super) fn connections(&self) -> usize {
        self.shared.lock().connections.len()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let state = std::mem::take(&mut *self.shared.lock());
        for stream in state.connections.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        drop(state); // and with it the sessions, so nothing changes any more
        if let Some(event) = &self.shared.config.event {
            event.close();
        }
        if let Some(keeper) = self.keeper.take() {
            let _ = keeper.join();
        }
    }
}

fn listen(listener: &TcpListener, shared: &Arc<Shared>) {
    let mut tidied = Instant::now();
    while !shared.stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, from)) => {
                if let Err(e) = admit(stream, from, shared) {
                    shared.log(&format!("{from}: {e}"));
                }
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => shared.log(&format!("can't accept a connection: {e}")),
        }
        if tidied.elapsed() > Duration::from_millis(500) {
            tidied = Instant::now();
            tidy(shared);
        }
        std::thread::sleep(ACCEPT_EVERY);
    }
}

/// Gives a new connection a thread.
fn admit(stream: TcpStream, from: SocketAddr, shared: &Arc<Shared>) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(SILENCE))?;
    stream.set_write_timeout(Some(SILENCE))?;
    let id = {
        let mut state = shared.lock();
        // A few more get in, to be told that it's full.
        if state.connections.len() >= shared.config.max_clients + 8 {
            return Err(io::Error::other("turned away, there are too many connections"));
        }
        state.last_connection += 1;
        let id = state.last_connection;
        state.connections.insert(id, stream.try_clone()?);
        id
    };
    let guard = Connection { id, shared: Arc::clone(shared) };
    std::thread::Builder::new().name("hacars-client".into()).spawn(move || {
        if let Err(e) = serve(stream, &guard) {
            guard.shared.log(&format!("{from}: {e}"));
        }
    })?;
    Ok(())
}

/// Takes a connection off the list when its thread ends, however that happens.
struct Connection {
    id: u64,
    shared: Arc<Shared>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.connections.remove(&self.id);
        for team in state.teams.values_mut() {
            for place in team.places.iter_mut().filter(|p| p.connection == self.id && p.lost.is_none()) {
                place.lost = Some(Instant::now());
                place.link.set_away(true);
            }
        }
    }
}

/// Forgets clients and teams that have been gone for too long.
fn tidy(shared: &Shared) {
    let mut gone = Vec::new();
    {
        let mut state = shared.lock();
        let config = &shared.config;
        for (name, team) in &mut state.teams {
            team.places.retain(|p| {
                let keep = p.lost.is_none_or(|t| t.elapsed() < config.keep_client);
                if !keep {
                    shared.log(&format!("{} of team {name:?} didn't come back", p.name));
                }
                keep
            });
            if !team.places.is_empty() {
                team.empty = None;
            } else if team.empty.is_none() {
                team.empty = Some(Instant::now());
            }
        }
        let over = |t: &Team| t.empty.is_some_and(|since| since.elapsed() >= config.keep_team);
        let names: Vec<String> = state.teams.iter().filter(|(_, t)| over(t)).map(|(n, _)| n.clone()).collect();
        for name in names {
            shared.log(&format!("team {name:?} is gone"));
            gone.extend(state.teams.remove(&name));
        }
    }
    drop(gone); // this waits for their threads, so not while everybody waits for the lock
}

/// Talks with one client until it leaves.
fn serve(mut stream: TcpStream, me: &Connection) -> io::Result<()> {
    let shared = &*me.shared;
    greet(&mut stream)?;
    let Some(version) = greeted(&mut stream)? else { return Err(io::Error::other("that's not a HaCARs game")) };
    if version != VERSION {
        return Err(io::Error::other(format!("has version {version}, and this is {VERSION}")));
    }
    let (mut out, mut incoming) = secure::accept(&stream, &shared.keys)?;
    let hello: Hello = read_message(&mut incoming, MAX_HELLO)?;
    let Entered { ticket, pass, name, team, link, connection } = match enter(&hello, &stream, me) {
        Ok(entered) => entered,
        Err(why) => {
            std::thread::sleep(THINK_IT_OVER);
            write_message(&mut out, &ToClient::Refused(why.clone()))?;
            return Err(io::Error::other(why));
        }
    };
    write_message(&mut out, &ToClient::Welcome { ticket, pass })?;

    let over = AtomicBool::new(false);
    let result = std::thread::scope(|s| {
        let (over, updates) = (&over, Arc::clone(&link));
        s.spawn(move || {
            let mut known = Known::default();
            while !over.load(Ordering::Relaxed) && !shared.stop.load(Ordering::Relaxed) {
                let began = Instant::now();
                let Some(update) = updates.update_over(connection) else { break };
                if write_message(&mut out, &known.pack(update)).is_err() {
                    break;
                }
                std::thread::sleep(UPDATE_EVERY.saturating_sub(began.elapsed()));
            }
            out.shutdown(); // so that the reader ends too
        });
        // However this ends, the writer has to as well.
        let _end = OnDrop(|| {
            over.store(true, Ordering::Relaxed);
            let _ = stream.shutdown(Shutdown::Both);
        });
        obey(&mut incoming, &link, shared)
    });
    {
        let mut state = shared.lock();
        if !state.teams.values().any(|t| t.places.iter().any(|p| p.connection == me.id)) {
            return Ok(()); // it's back already, on another connection
        }
        if matches!(result, Ok(Parting::ForGood)) {
            for team in state.teams.values_mut() {
                team.places.retain(|p| p.connection != me.id);
            }
        }
    }
    shared.log(&match result {
        Ok(Parting::ForGood) => format!("{name} left team {team:?}"),
        Ok(Parting::Cut) => format!("{name} of team {team:?} lost the connection"),
        Err(e) => format!("{name} of team {team:?} lost the connection: {e}"),
    });
    Ok(())
}

struct OnDrop<F: FnMut()>(F);

impl<F: FnMut()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        (self.0)();
    }
}

/// How a client went away.
enum Parting {
    ForGood,
    Cut,
}

/// Somebody who has been let in.
struct Entered {
    ticket: u64,
    pass: Option<Pass>,
    name: String,
    team: String,
    link: Arc<LocalLink>,
    connection: u32,
}

/// Finds the place that a client asks for, or makes one.
fn enter(hello: &Hello, stream: &TcpStream, me: &Connection) -> Result<Entered, String> {
    let shared = &*me.shared;
    if hello.missions != shared.missions {
        return Err("The server has other missions than this game. Both need the same version.".into());
    }
    let name = clean_name(&hello.name).ok_or("A name is needed.")?;
    let stream = stream.try_clone().map_err(|e| e.to_string())?;
    let event = shared.config.event.as_ref();
    let mut state = shared.lock();
    let team_name = match event.map(|e| e.admit(&hello.code, &hello.team)).transpose()? {
        Some(Admission::Player(team) | Admission::New(team)) => team,
        None => clean_name(&hello.team).ok_or("A team name is needed.")?,
    };
    let pass = |team: &str| event.and_then(|e| Some(Pass { team: team.into(), code: e.complete(&e.team_code(team)?) }));

    let known = state.teams.get_mut(&team_name).map(|t| &mut t.places);
    if let Some(place) = known.and_then(|places| places.iter_mut().find(|p| Some(p.ticket) == hello.ticket)) {
        // It may be back before we noticed that it had gone.
        let _ = place.stream.shutdown(Shutdown::Both);
        (place.connection, place.stream, place.lost) = (me.id, stream, None);
        place.link.set_away(true);
        place.link.set_away(false);
        shared.log(&format!("{} of team {team_name:?} is back", place.name));
        let connection = place.link.resume(Some(hello.seen));
        let (ticket, name, link) = (place.ticket, place.name.clone(), Arc::clone(&place.link));
        return Ok(Entered { ticket, pass: pass(&team_name), name, team: team_name, link, connection });
    }
    let places: usize = state.teams.values().map(|t| t.places.len()).sum();
    if places >= shared.config.max_clients {
        return Err("The server is full.".into());
    }
    let mut evicted = None;
    let mut replaced = None;
    if let (Some(most), Some(team)) = (event.and_then(|e| e.plan().computers), state.teams.get_mut(&team_name)) {
        if team.places.len() >= most {
            // The place of one that has gone can be had.
            let gone = team.places.iter().position(|p| p.lost.is_some());
            let why = || format!("Team {team_name} is already playing on as many computers as it may ({most}).");
            replaced = Some(team.places.remove(gone.ok_or_else(why)?));
        }
    }
    if !state.teams.contains_key(&team_name) {
        if state.teams.len() >= shared.config.max_teams {
            let deserted = state.teams.iter().filter_map(|(n, t)| Some((t.empty?, n))).min();
            let Some(oldest) = deserted.map(|(_, n)| n.clone()) else {
                return Err("The server has no room for another team.".into());
            };
            shared.log(&format!("team {oldest:?} makes room for another"));
            evicted = state.teams.remove(&oldest);
        }
        let city = event.map_or(City::from(1), |e| e.plan().city);
        let mut session = Session::new(Arc::new(RoadNetwork::new(city)), city, 1, TRAFFIC);
        session.enter_lobby(Arc::clone(&shared.lobby), &team_name);
        if let Some(event) = event {
            // Only now, or the name of somebody who didn't get in would be taken.
            if event.enroll(&team_name) {
                shared.log(&format!("team {team_name:?} has entered the event"));
            }
            session.enter_event(Arc::clone(event), &team_name);
        }
        let sim = SimHandle::spawn(session, Vec::new());
        state.teams.insert(team_name.clone(), Team { sim, places: Vec::new(), empty: None });
    }
    let team = state.teams.get_mut(&team_name).expect("it's there by now");
    team.empty = None;
    let taken = |n: &str| team.places.iter().any(|p| p.name == n);
    let name = std::iter::once(name.clone())
        .chain((2..).map(|i| format!("{name} {i}")))
        .find(|n| !taken(n))
        .expect("there's always another number");
    let link = Arc::new(team.sim.connect(&name));
    let ticket = random();
    shared.log(&format!("{name} joined team {team_name:?}"));
    let place = Place { ticket, name: name.clone(), link: Arc::clone(&link), connection: me.id, stream, lost: None };
    team.places.push(place);
    drop(state);
    drop((evicted, replaced));
    let connection = link.resume(None);
    Ok(Entered { ticket, pass: pass(&team_name), name, team: team_name, link, connection })
}

/// Does what the client says until it's gone.
fn obey(incoming: &mut Receiver, link: &LocalLink, shared: &Shared) -> io::Result<Parting> {
    let mut allowance = BURST;
    let mut last = Instant::now();
    loop {
        let message = match read_message(incoming, MAX_TO_SERVER) {
            Ok(message) => message,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(Parting::Cut),
            Err(e) => return Err(e),
        };
        match message {
            ToServer::Ping(seen) => link.confirm(seen),
            ToServer::Bye => return Ok(Parting::ForGood),
            ToServer::Command(mut command) => match check(&mut command) {
                Ok(()) => link.send(*command),
                Err(why) => shared.log(&format!("ignored a command: {why}")),
            },
        }
        allowance = (allowance + last.elapsed().as_secs_f64() * COMMANDS_PER_SEC).min(BURST) - 1.0;
        last = Instant::now();
        if allowance < 0.0 {
            std::thread::sleep(Duration::from_secs_f64(-allowance / COMMANDS_PER_SEC));
        }
    }
}
