//! The client's side: a [`Link`] to a session on a server.
//!
//! One thread keeps the connection and takes the updates, and another sends. The game
//! gets whatever has come by the time it asks, so a slow network never stops it. A lost
//! connection is tried again by itself.

use std::collections::VecDeque;
use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::bridge::ClientBridges;
use super::cars::Known;
use super::secure::{self, Receiver as Incoming, Sender as Outgoing};
use super::smooth::Smoother;
use super::{
    Hello, MAX_HELLO, MAX_TO_CLIENT, PING_EVERY, PORT, Pass, SILENCE, ToClient, ToServer, VERSION, greet, greeted,
    read_message, write_message,
};
use crate::event::split_code;
use crate::link::{Command, Link, LinkStatus, Update};
use crate::mission::data::Campaign;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_EVERY: Duration = Duration::from_secs(1);
/// After this long without a connection, it's given up.
const GIVE_UP: Duration = Duration::from_secs(120);
/// Most frames kept for a game that doesn't take them.
const MAX_WAITING: usize = 200_000;

/// Where to go, and as whom.
#[derive(Clone, Debug, PartialEq)]
pub struct Login {
    /// "host" or "host:port".
    pub server: String,
    pub name: String,
    pub team: String,
    /// Only for an event: its code to enter as a new team, or the team's own to join it. It
    /// ends with the fingerprint of the only server that it's sent to.
    pub code: String,
}

/// Adds the usual port to an address that has none.
pub fn with_port(server: &str) -> String {
    let server = server.trim();
    let bare_v6 = server.matches(':').count() > 1 && !server.starts_with('[');
    match server.rsplit_once(':') {
        _ if bare_v6 => format!("[{server}]:{PORT}"),
        Some((_, port)) if port.parse::<u16>().is_ok() => server.into(),
        _ => format!("{server}:{PORT}"),
    }
}

/// A connection being made in the background.
pub struct Connecting(Mutex<Receiver<Result<NetLink, String>>>);

impl Connecting {
    /// The bridges to `ifaces` are opened once it's connected.
    pub fn begin(login: Login, ifaces: Vec<String>) -> Self {
        let (done, result) = channel();
        std::thread::spawn(move || {
            let _ = done.send(NetLink::connect(login, ifaces));
        });
        Self(Mutex::new(result))
    }

    /// The result, once there is one.
    pub fn poll(&self) -> Option<Result<NetLink, String>> {
        match self.0.lock().unwrap_or_else(|e| e.into_inner()).try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("It went wrong while connecting.".into())),
        }
    }
}

struct State {
    /// How things are, with everything that the game hasn't taken yet.
    latest: Update,
    /// Frames lost here, on top of those that the server counts.
    lost: u64,
    smoother: Smoother,
    status: LinkStatus,
    /// What's to be sent.
    outbox: VecDeque<ToServer>,
    closing: bool,
}

struct Shared {
    /// In an event, with the team's own code.
    login: Login,
    state: Mutex<State>,
    /// Told when there's something to send.
    ready: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Queues a command, unless it would arrive long after it was meant.
    fn send(&self, command: Command) {
        let mut state = self.lock();
        if matches!(state.status, LinkStatus::Online { .. }) && !state.closing {
            state.outbox.push_back(ToServer::Command(Box::new(command)));
            self.ready.notify_one();
        }
    }

    fn online(&self) -> LinkStatus {
        LinkStatus::Online { server: self.login.server.clone(), team: self.login.team.clone() }
    }
}

/// A link to a session on a server. Dropping it leaves the team.
pub struct NetLink {
    shared: Arc<Shared>,
    bridges: Arc<ClientBridges>,
    thread: Option<JoinHandle<()>>,
}

impl NetLink {
    /// Connects, and waits for the first update. The error is for the player to read.
    pub fn connect(login: Login, ifaces: Vec<String>) -> Result<Self, String> {
        let login = Login { server: with_port(&login.server), ..login };
        let (ticket, pass, stream, mut incoming) = enter(&login, None, 0).map_err(|e| e.into_text())?;
        let login = match pass {
            Some(Pass { team, code }) => Login { team, code, ..login },
            None => login,
        };
        let mut known = Known::default();
        let first = next_update(&mut incoming, &mut known).map_err(|e| format!("{} hung up: {e}", login.server))?;
        let now = Instant::now();
        let mut smoother = Smoother::new(now);
        smoother.take(&first, now);
        let status = LinkStatus::Online { server: login.server.clone(), team: login.team.clone() };
        let state = State { latest: first, lost: 0, smoother, status, outbox: VecDeque::new(), closing: false };
        let shared = Arc::new(Shared { login, state: Mutex::new(state), ready: Condvar::new() });
        let bridges = {
            let shared = Arc::clone(&shared);
            Arc::new(ClientBridges::open(ifaces, move |command| shared.send(command)))
        };
        let thread = {
            let (shared, bridges) = (Arc::clone(&shared), Arc::clone(&bridges));
            std::thread::Builder::new()
                .name("hacars-net".into())
                .spawn(move || stay(&shared, &bridges, ticket, (stream, incoming, known)))
                .map_err(|e| e.to_string())?
        };
        Ok(Self { shared, bridges, thread: Some(thread) })
    }
}

impl NetLink {
    /// As whom we're there. In an event the server has put the team's name and code in.
    pub fn login(&self) -> Login {
        self.shared.login.clone()
    }
}

impl Link for NetLink {
    fn send(&self, command: Command) {
        self.shared.send(command);
    }

    fn update(&self) -> Update {
        let mut state = self.shared.lock();
        let events = std::mem::take(&mut state.latest.events);
        let news = std::mem::take(&mut state.latest.news);
        let notebook = state.latest.notebook.take();
        let ranking = state.latest.ranking.take();
        let mut update = state.latest.clone();
        (update.events, update.news, update.notebook, update.ranking) = (events, news, notebook, ranking);
        update.events_dropped += state.lost;
        state.smoother.apply(&mut update, Instant::now());
        drop(state);
        Update { bridges: self.bridges.statuses(), ..update }
    }

    fn status(&self) -> LinkStatus {
        self.shared.lock().status.clone()
    }
}

impl Drop for NetLink {
    fn drop(&mut self) {
        let online = {
            let mut state = self.shared.lock();
            state.closing = true;
            state.outbox.push_back(ToServer::Bye);
            matches!(state.status, LinkStatus::Online { .. })
        };
        self.shared.ready.notify_all();
        // Wait until the goodbye is out, but not for a connection that's being tried again.
        if let Some(thread) = self.thread.take().filter(|_| online) {
            let _ = thread.join();
        }
    }
}

/// Why we didn't get in.
pub(super) enum Failed {
    /// Trying again may help.
    Network(String),
    Refused(String),
}

impl Failed {
    pub(super) fn into_text(self) -> String {
        match self {
            Self::Network(why) | Self::Refused(why) => why,
        }
    }
}

type Entered = (u64, Option<Pass>, Outgoing, Incoming);

pub(super) fn enter(login: &Login, ticket: Option<u64>, seen: u64) -> Result<Entered, Failed> {
    let server = &login.server;
    let code = match login.code.trim() {
        "" => None,
        typed => Some(split_code(typed).ok_or_else(|| {
            Failed::Refused(
                "That code isn't complete. It ends with four groups of four letters, like ABCD-EFGH-JKLM-NPQR. \
                 They make sure that this is the right server."
                    .into(),
            )
        })?),
    };
    let network = |e: io::Error| Failed::Network(format!("Can't reach {server}: {e}"));
    let mut tried = Err(io::Error::other("there's no such computer"));
    for address in server.to_socket_addrs().map_err(network)? {
        tried = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT);
        if tried.is_ok() {
            break;
        }
    }
    let mut stream = tried.map_err(network)?;
    stream.set_nodelay(true).map_err(network)?;
    stream.set_read_timeout(Some(SILENCE)).map_err(network)?;
    stream.set_write_timeout(Some(SILENCE)).map_err(network)?;
    greet(&mut stream).map_err(network)?;
    match greeted(&mut stream).map_err(network)? {
        Some(VERSION) => {}
        Some(other) => {
            return Err(Failed::Refused(format!(
                "The server speaks version {other} and this game version {VERSION}. Both need the same one."
            )));
        }
        None => return Err(Failed::Refused(format!("{server} isn't a HaCARs server."))),
    }
    let (mut out, mut incoming, key) = secure::connect(&stream).map_err(network)?;
    // Before anything is said that another server could use.
    if code.as_ref().is_some_and(|(_, fingerprint)| *fingerprint != secure::fingerprint(&key)) {
        // Trying again may help: the right one could be back by then.
        return Err(Failed::Network(format!(
            "{server} isn't the server that this code is for, so it wasn't sent. Check both. If they're right, \
             somebody may be pretending to be the server: tell the organizers."
        )));
    }
    let Login { name, team, .. } = login.clone();
    let code = code.map(|(code, _)| code).unwrap_or_default();
    let hello = Hello { missions: Campaign::fingerprint(), name, team, code, ticket, seen };
    write_message(&mut out, &hello).map_err(network)?;
    match read_message(&mut incoming, MAX_HELLO).map_err(network)? {
        ToClient::Welcome { ticket, pass } => Ok((ticket, pass, out, incoming)),
        ToClient::Refused(why) => Err(Failed::Refused(why)),
        ToClient::Update(..) => Err(Failed::Refused("The server said something unexpected.".into())),
    }
}

/// The next update, with its cars made whole by what this connection `known`s.
fn next_update(stream: &mut Incoming, known: &mut Known) -> io::Result<Update> {
    match read_message(stream, MAX_TO_CLIENT)? {
        ToClient::Update(update, cars, frames) => known.unpack(update, cars, frames),
        _ => Err(io::Error::other("it said something unexpected")),
    }
}

/// Keeps the connection, and makes it again when it's lost.
fn stay(shared: &Shared, bridges: &ClientBridges, mut ticket: u64, mut streams: (Outgoing, Incoming, Known)) {
    loop {
        talk(shared, bridges, streams);
        {
            let mut state = shared.lock();
            if state.closing {
                return;
            }
            state.outbox.clear();
            let Login { server, team, .. } = shared.login.clone();
            state.status = LinkStatus::Lost { server, team };
        }
        let lost = Instant::now();
        streams = loop {
            std::thread::sleep(RETRY_EVERY);
            let (closing, seen) = {
                let state = shared.lock();
                (state.closing, state.latest.seen)
            };
            if closing {
                return;
            }
            let why = match enter(&shared.login, Some(ticket), seen) {
                Ok((new, _, out, incoming)) => {
                    ticket = new;
                    // A new connection knows nothing yet.
                    break (out, incoming, Known::default());
                }
                Err(Failed::Refused(why)) => why,
                Err(Failed::Network(_)) if lost.elapsed() < GIVE_UP => continue,
                Err(Failed::Network(why)) => why,
            };
            shared.lock().status = LinkStatus::Closed(why);
            return;
        };
    }
}

/// Sends and receives until the connection is gone.
fn talk(shared: &Shared, bridges: &ClientBridges, (mut out, mut incoming, mut known): (Outgoing, Incoming, Known)) {
    let over = Mutex::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            send_all(shared, &mut out, &over);
            out.shutdown(); // so that the reader ends too
        });
        while let Ok(update) = next_update(&mut incoming, &mut known) {
            bridges.forward(&update);
            take(shared, update);
        }
        *over.lock().unwrap_or_else(|e| e.into_inner()) = true;
        shared.ready.notify_all();
    });
}

fn send_all(shared: &Shared, out: &mut Outgoing, over: &Mutex<bool>) {
    let mut pinged = Instant::now();
    loop {
        let messages = {
            let mut state = shared.lock();
            if state.outbox.is_empty() {
                (state, _) =
                    shared.ready.wait_timeout(state, PING_EVERY).unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            // However much the player does, the server has to hear what has arrived.
            let ping = (pinged.elapsed() >= PING_EVERY).then(|| {
                pinged = Instant::now();
                ToServer::Ping(state.latest.seen)
            });
            ping.into_iter().chain(state.outbox.pop_front()).collect::<Vec<_>>()
        };
        for message in messages {
            if *over.lock().unwrap_or_else(|e| e.into_inner()) || write_message(out, &message).is_err() {
                return;
            }
            if matches!(message, ToServer::Bye) {
                return;
            }
        }
        if *over.lock().unwrap_or_else(|e| e.into_inner()) {
            return;
        }
    }
}

/// Adds an update to what the game hasn't taken yet.
fn take(shared: &Shared, mut new: Update) {
    let now = Instant::now();
    let mut state = shared.lock();
    state.status = shared.online();
    state.smoother.take(&new, now);
    let State { latest: old, lost, .. } = &mut *state;
    // What was before another start, or on another server, is of no use any more.
    if (old.run, old.you) == (new.run, new.you) {
        let mut events = std::mem::take(&mut old.events);
        events.append(&mut new.events);
        let extra = events.len().saturating_sub(MAX_WAITING);
        events.drain(..extra);
        *lost += extra as u64;
        new.events = events;
        let mut news = std::mem::take(&mut old.news);
        news.append(&mut new.news);
        new.news = news;
        new.notebook = new.notebook.or_else(|| old.notebook.take());
    }
    new.ranking = new.ranking.or_else(|| old.ranking.take());
    *old = new;
}
