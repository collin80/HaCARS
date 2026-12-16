//! A competition on a server: who plays in it, with which makes, until when, and what
//! everybody has solved.
//!
//! An organizer writes the [`Plan`]. Each player, who may be a team, gets a session of
//! their own, and all of these share one [`Event`]. It keeps what has to outlive a session
//! in a file, the standings, which is written after every change.
//!
//! The makes come from a seed that's chosen when the standings are created. All the answers
//! can be worked out from it, so it stays here: [`Event::for_client`] takes it out of
//! whatever a client gets to see.

use std::collections::BTreeMap;
use std::fs;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::mission::data::{Campaign, ChallengeHints};
use crate::mission::progress::Progress;
use crate::mission::score;
use crate::net::clean_name;
use crate::net::secure::{CODE_LETTERS, FINGERPRINT_LETTERS, Keys};
use crate::sim::cities::City;

/// What the first to solve a challenge gets on top, in percent of its points.
const FIRST_PERCENT: u32 = 10;
/// More players than this are a mistake or a prank.
const MAX_PLAYERS: usize = 500;
const CODE_LENGTH: usize = 8;
const MAX_CODE: usize = 40;
/// If saving fails, it's tried again this often.
const RETRY_SAVING: Duration = Duration::from_secs(5);

/// What the organizer writes.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub name: String,
    /// What somebody needs to enter as a new player.
    pub code: String,
    /// By ID. All of them if it's left out.
    #[serde(default)]
    pub challenges: Vec<String>,
    /// Like "2026-12-20 10:00 +01:00". Without a start it's open at once, and without an
    /// end it stays open.
    #[serde(default)]
    pub starts: Option<String>,
    #[serde(default)]
    pub ends: Option<String>,
    /// How many computers a player may use at once.
    #[serde(default)]
    pub computers: Option<usize>,
    /// The file with the challenges' hints, next to this one. Without it there are none.
    #[serde(default)]
    pub hints: Option<PathBuf>,
    #[serde(default)]
    pub city: City,
}

/// Whether the challenges can be played.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// It opens in so many seconds.
    Before(u64),
    /// It closes in so many seconds, if ever.
    Open(Option<u64>),
    Over,
}

/// What a client gets to know about the event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventInfo {
    pub name: String,
    pub phase: Phase,
    /// The server's clock, in seconds since 1970. The player's may be wrong.
    pub now: u64,
    pub challenges: Vec<String>,
    pub player: String,
    /// Lets somebody in as this player, with the server's fingerprint at the end.
    pub team_code: String,
    /// The challenges that this player solved before anybody else.
    pub firsts: Vec<String>,
}

/// A line of the leaderboard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rank {
    pub name: String,
    pub points: u32,
    /// How many challenges they have solved, and when the last one, by [`Event::now`].
    pub solved: u32,
    pub reached: Option<u64>,
}

/// A player, as the standings have them.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    code: String,
    progress: Progress,
    /// Seconds for which a challenge takes no answers.
    #[serde(default)]
    waits: BTreeMap<String, u64>,
    /// When they solved something last, in milliseconds since 1970. It decides a tie.
    #[serde(default)]
    reached: u64,
}

#[derive(Serialize, Deserialize)]
struct Standings {
    seed: u64,
    /// What the server proves itself with. They stay the same, because the codes depend on them.
    #[serde(default = "Keys::generate")]
    keys: Keys,
    /// By name.
    players: BTreeMap<String, Record>,
    /// Who was first to solve each challenge.
    firsts: BTreeMap<String, String>,
}

struct State {
    standings: Standings,
    /// See [`Event::ranking`].
    ranking: Vec<Rank>,
    ranked: u64,
    unsaved: bool,
    closing: bool,
}

impl State {
    /// Puts the players in order. Who got to the same points earlier is ahead.
    fn rank(&mut self) {
        let mut players: Vec<(&String, &Record, u32)> =
            self.standings.players.iter().map(|(n, p)| (n, p, score::total(&p.progress.sheet))).collect();
        players.sort_by_key(|(_, p, points)| (std::cmp::Reverse(*points), p.reached));
        let rank = |(name, p, points): (&String, &Record, u32)| Rank {
            name: name.clone(),
            points,
            solved: p.progress.sheet.values().filter(|s| s.solved.is_some()).count() as u32,
            reached: (p.reached > 0).then_some(p.reached / 1000),
        };
        self.ranking = players.into_iter().map(rank).collect();
        self.ranked += 1;
    }
}

pub struct Event {
    plan: Plan,
    starts: Option<SystemTime>,
    ends: Option<SystemTime>,
    /// Only for whoever pays. Nothing but a [`Session`](crate::session::Session) may have them.
    hints: ChallengeHints,
    /// `None` only in tests.
    file: Option<PathBuf>,
    state: Mutex<State>,
    changed: Condvar,
}

/// Who a code lets in.
#[derive(Debug, PartialEq)]
pub enum Admission {
    Player(String),
    /// Somebody new, by this name. [`Event::enroll`] makes them a player.
    New(String),
}

impl Event {
    /// Reads a plan, and the standings next to it if the event has begun before.
    pub fn open(plan: &Path) -> Result<Self, String> {
        let at = |e: String| format!("{}: {e}", plan.display());
        let text = fs::read_to_string(plan).map_err(|e| at(e.to_string()))?;
        let parsed = ron::from_str(&text).map_err(|e| at(e.to_string()))?;
        let file = plan.with_extension("standings.ron");
        let standings = match fs::read_to_string(&file) {
            Ok(text) => Some(ron::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(format!("{}: {e}", file.display())),
        };
        let mut event = Self::new(parsed, standings, Some(file)).map_err(at)?;
        if let Some(name) = &event.plan.hints {
            let path = plan.with_file_name(name);
            let at = |e: String| format!("{}: {e}", path.display());
            let text = fs::read_to_string(&path).map_err(|e| at(e.to_string()))?;
            let hints = ron::from_str(&text).map_err(|e| at(e.to_string()))?;
            event.add_hints(hints).map_err(at)?;
        }
        // Better to find out now that it can't be written.
        event.save()?;
        Ok(event)
    }

    /// An event that's forgotten at the end.
    #[cfg(test)]
    pub(crate) fn unsaved(plan: Plan) -> Self {
        let mut event = Self::new(plan, None, None).unwrap();
        event.add_hints(crate::mission::data::test_hints()).unwrap();
        event
    }

    fn add_hints(&mut self, hints: ChallengeHints) -> Result<(), String> {
        Campaign::load()?.add_hints(&hints)?;
        if let Some(id) = self.plan.challenges.iter().find(|id| !hints.contains_key(*id)) {
            return Err(format!("there are no hints for {id}"));
        }
        self.hints = hints;
        Ok(())
    }

    pub(crate) fn hints(&self) -> &ChallengeHints {
        &self.hints
    }

    fn new(mut plan: Plan, standings: Option<Standings>, file: Option<PathBuf>) -> Result<Self, String> {
        plan.name = clean_name(&plan.name).ok_or("the event needs a name")?;
        plan.code = tidy_code(&plan.code);
        if plan.code.is_empty() {
            return Err("the event needs a code".into());
        }
        if plan.code.chars().count() > MAX_CODE {
            return Err(format!("the event's code is longer than {MAX_CODE} letters"));
        }
        let campaign = Campaign::load()?;
        if plan.challenges.is_empty() {
            plan.challenges = campaign.challenges.iter().map(|c| c.id.clone()).collect();
        }
        if let Some(id) = plan.challenges.iter().find(|id| !campaign.challenges.iter().any(|c| c.id == **id)) {
            let known: Vec<&str> = campaign.challenges.iter().map(|c| c.id.as_str()).collect();
            return Err(format!("there's no challenge {id:?}, only {}", known.join(", ")));
        }
        if plan.computers == Some(0) {
            return Err("with no computers, nobody could play".into());
        }
        let time = |text: &Option<String>| text.as_deref().map(parse_time).transpose();
        let (starts, ends) = (time(&plan.starts)?, time(&plan.ends)?);
        if starts.is_some() && ends.is_some() && ends <= starts {
            return Err("it would end before it starts".into());
        }
        let standings = standings.unwrap_or_else(|| Standings {
            seed: random().max(1),
            keys: Keys::generate(),
            players: BTreeMap::new(),
            firsts: BTreeMap::new(),
        });
        let mut state = State { standings, ranking: Vec::new(), ranked: 0, unsaved: false, closing: false };
        state.rank();
        Ok(Self { plan, starts, ends, hints: BTreeMap::new(), file, state: Mutex::new(state), changed: Condvar::new() })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn note(&self, state: &mut State) {
        state.unsaved = true;
        self.changed.notify_all();
    }

    pub fn plan(&self) -> &Plan {
        &self.plan
    }

    pub(crate) fn keys(&self) -> Keys {
        self.lock().standings.keys.clone()
    }

    /// What a new team has to type: the event's code and the server's fingerprint.
    pub fn invitation(&self) -> String {
        self.complete(&self.plan.code)
    }

    /// Puts the server's fingerprint behind a code, so that it's no use to anybody who only
    /// pretends to be this server.
    pub(crate) fn complete(&self, code: &str) -> String {
        complete_code(code, &self.keys().fingerprint())
    }

    pub fn players(&self) -> usize {
        self.lock().standings.players.len()
    }

    pub fn phase(&self) -> Phase {
        self.phase_at(SystemTime::now())
    }

    fn phase_at(&self, now: SystemTime) -> Phase {
        // The last second still counts as one.
        let left = |t: SystemTime| t.duration_since(now).ok().filter(|d| !d.is_zero()).map(|d| d.as_secs() + 1);
        if let Some(secs) = self.starts.and_then(left) {
            return Phase::Before(secs);
        }
        match self.ends {
            None => Phase::Open(None),
            Some(end) => left(end).map_or(Phase::Over, |secs| Phase::Open(Some(secs))),
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self.phase(), Phase::Open(_))
    }

    /// Whom `code` lets in. With the event's own, that's a new player called `name`. The
    /// error is for them to read.
    pub fn admit(&self, code: &str, name: &str) -> Result<Admission, String> {
        let code = tidy_code(code);
        let state = self.lock();
        let players = &state.standings.players;
        if let Some((name, _)) = players.iter().find(|(_, p)| p.code == code) {
            return Ok(Admission::Player(name.clone()));
        }
        let event = &self.plan.name;
        if code.is_empty() {
            return Err(format!("\u{201c}{event}\u{201d} is being played here. You need its code, or your team's."));
        }
        if code != self.plan.code {
            return Err("That's neither the event's code nor a team's.".into());
        }
        let name = clean_name(name).ok_or("A team name is needed.")?;
        if players.keys().any(|taken| taken.to_lowercase() == name.to_lowercase()) {
            return Err(format!("There's a team {name} already. To join it, enter the code that its members see."));
        }
        if self.phase() == Phase::Over {
            return Err(format!("\u{201c}{event}\u{201d} is over."));
        }
        if players.len() >= MAX_PLAYERS {
            return Err("The event has no room for another team.".into());
        }
        Ok(Admission::New(name))
    }

    /// Makes `name` a player with a code of their own. Returns whether they're new.
    pub fn enroll(&self, name: &str) -> bool {
        let mut state = self.lock();
        let Standings { seed, players, .. } = &mut state.standings;
        if players.contains_key(name) {
            return false;
        }
        let free = |code: &String| *code != self.plan.code && !players.values().any(|p| p.code == *code);
        let code = std::iter::repeat_with(new_code).find(free).expect("there are enough codes");
        let progress = Progress { name: name.into(), makes_seed: *seed, welcomed: true, ..Default::default() };
        let record = Record { code, progress, waits: BTreeMap::new(), reached: 0 };
        players.insert(name.into(), record);
        state.rank();
        self.note(&mut state);
        true
    }

    /// What lets others join this player.
    pub fn team_code(&self, player: &str) -> Option<String> {
        self.lock().standings.players.get(player).map(|p| p.code.clone())
    }

    /// Where a player left off.
    pub(crate) fn resume(&self, player: &str) -> Option<(Progress, Vec<(String, Duration)>)> {
        let state = self.lock();
        let record = state.standings.players.get(player)?;
        let waits = record.waits.iter().map(|(id, secs)| (id.clone(), Duration::from_secs(*secs)));
        Some((record.progress.clone(), waits.collect()))
    }

    /// Keeps how far a player is.
    pub(crate) fn keep(&self, player: &str, progress: &Progress, waits: BTreeMap<String, u64>) {
        let mut state = self.lock();
        let Some(record) = state.standings.players.get_mut(player) else { return };
        let before = score::total(&record.progress.sheet);
        (record.progress, record.waits) = (progress.clone(), waits);
        if score::total(&progress.sheet) != before {
            state.rank();
        }
        self.note(&mut state);
    }

    /// Notes that a player has just solved challenge `id`, which is worth `points`. Returns
    /// what that brings them if they are the first.
    pub(crate) fn solved(&self, player: &str, id: &str, points: u32) -> u32 {
        let mut state = self.lock();
        let first = state.standings.firsts.entry(id.into()).or_insert_with(|| player.into()) == player;
        if let Some(record) = state.standings.players.get_mut(player) {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            record.reached = now.as_millis() as u64;
        }
        self.note(&mut state);
        if first { points * FIRST_PERCENT / 100 } else { 0 }
    }

    pub(crate) fn info(&self, player: &str) -> EventInfo {
        let phase = self.phase();
        let state = self.lock();
        let Standings { players, firsts, keys, .. } = &state.standings;
        EventInfo {
            name: self.plan.name.clone(),
            phase,
            now: self.now(),
            challenges: self.plan.challenges.clone(),
            player: player.into(),
            team_code: players.get(player).map(|p| complete_code(&p.code, &keys.fingerprint())).unwrap_or_default(),
            firsts: firsts.iter().filter(|(_, who)| *who == player).map(|(id, _)| id.clone()).collect(),
        }
    }

    /// A save without what its player mustn't know.
    pub(crate) fn for_client(progress: &Progress) -> Progress {
        Progress { makes_seed: 0, ..progress.clone() }
    }

    /// Every player, the leader first, and a number that grows with every change to it.
    pub fn ranking(&self) -> (u64, Vec<Rank>) {
        let state = self.lock();
        (state.ranked, state.ranking.clone())
    }

    /// The server's clock, in seconds since 1970.
    pub fn now(&self) -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
    }

    /// Saves after every change until [`close`](Self::close) is called. Says when that
    /// doesn't work, and when it works again.
    pub(crate) fn keep_saving(&self, say: impl Fn(&str)) {
        let mut failing = false;
        loop {
            {
                let mut state = self.lock();
                while !state.unsaved && !state.closing {
                    state = self.changed.wait(state).unwrap_or_else(|poisoned| poisoned.into_inner());
                }
                if !state.unsaved {
                    return;
                }
            }
            match self.save() {
                Ok(()) if std::mem::take(&mut failing) => say("the standings are saved again"),
                Ok(()) => {}
                Err(e) => {
                    if !std::mem::replace(&mut failing, true) {
                        say(&format!("CAN'T SAVE THE STANDINGS, trying again: {e}"));
                    }
                    let state = self.lock();
                    if state.closing {
                        return;
                    }
                    drop(self.changed.wait_timeout_while(state, RETRY_SAVING, |s| !s.closing));
                }
            }
        }
    }

    pub(crate) fn close(&self) {
        self.lock().closing = true;
        self.changed.notify_all();
    }

    /// Writes the standings to a file next to the old one, which it then replaces. Nobody
    /// has to wait for the disk meanwhile.
    fn save(&self) -> Result<(), String> {
        let text = {
            let mut state = self.lock();
            state.unsaved = false;
            ron::ser::to_string_pretty(&state.standings, ron::ser::PrettyConfig::default())
        };
        let Some(path) = &self.file else { return Ok(()) };
        let written = text
            .map_err(|e| e.to_string())
            .and_then(|text| replace(path, text.as_bytes()).map_err(|e| format!("{}: {e}", path.display())));
        if written.is_err() {
            self.lock().unsaved = true;
        }
        written
    }
}

/// Replaces a file in one step, so that a power cut leaves the old one or the new one.
fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension("ron.tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        // The codes in it are nobody else's business.
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// A code the way it's compared: nobody has to mind capitals, spaces or hyphens.
fn tidy_code(code: &str) -> String {
    code.chars().filter(|c| !c.is_whitespace() && !c.is_control() && *c != '-').collect::<String>().to_uppercase()
}

/// "KESTREL-ABCD-EFGH-JKLM-NPQR".
fn complete_code(code: &str, fingerprint: &str) -> String {
    let letters: Vec<char> = fingerprint.chars().collect();
    let groups = letters.chunks(4).map(|group| group.iter().collect::<String>());
    std::iter::once(code.to_string()).chain(groups).collect::<Vec<_>>().join("-")
}

/// Takes a code as it was typed apart into what the server wants to hear, and the
/// fingerprint that the server must have. `None` if it isn't complete.
pub(crate) fn split_code(typed: &str) -> Option<(String, String)> {
    let code: Vec<char> = tidy_code(typed).chars().collect();
    let (code, fingerprint) = code.split_at_checked(code.len().checked_sub(FINGERPRINT_LETTERS)?)?;
    let known = |c: &char| u8::try_from(*c).is_ok_and(|c| CODE_LETTERS.contains(&c));
    (!code.is_empty() && fingerprint.iter().all(known)).then(|| (code.iter().collect(), fingerprint.iter().collect()))
}

fn new_code() -> String {
    let n = random();
    (0..CODE_LENGTH).map(|i| char::from(CODE_LETTERS[(n >> (5 * i)) as usize % CODE_LETTERS.len()])).collect()
}

/// A number that nobody can guess. (The standard library seeds its hashers at random.)
pub(crate) fn random() -> u64 {
    RandomState::new().build_hasher().finish()
}

/// "ends in 1 h 20 min".
pub fn phase_text(phase: Phase) -> String {
    match phase {
        Phase::Before(secs) => format!("begins in {}", span(secs)),
        Phase::Open(Some(secs)) => format!("ends in {}", span(secs)),
        Phase::Open(None) => "open".into(),
        Phase::Over => "over".into(),
    }
}

fn span(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs.div_ceil(60)),
        3600..172_800 => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        _ => format!("{} days", secs / 86_400),
    }
}

/// "12 min ago", for something that happened at `then`.
pub fn ago(now: u64, then: u64) -> String {
    match now.saturating_sub(then) / 60 {
        0 => "just now".into(),
        minutes @ 1..60 => format!("{minutes} min ago"),
        minutes @ 60..2880 => format!("{} h ago", minutes / 60),
        minutes => format!("{} days ago", minutes / 1440),
    }
}

/// Reads "2026-12-20 10:00 +01:00", or "2026-12-20 09:00 Z".
fn parse_time(text: &str) -> Result<SystemTime, String> {
    let wrong = || format!("{text:?} isn't a time like \"2026-12-20 10:00 +01:00\"");
    let digits = |s: &str, len: usize| -> Option<i64> {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let clock = |s: &str| -> Option<i64> {
        let (h, m) = s.split_once(':')?;
        let (h, m) = (digits(h, 2)?, digits(m, 2)?);
        (h < 24 && m < 60).then_some(h * 60 + m)
    };
    let read = || -> Option<i64> {
        let [date, time, zone] = text.split_whitespace().collect::<Vec<_>>()[..] else { return None };
        let [year, month, day] = date.split('-').collect::<Vec<_>>()[..] else { return None };
        let (year, month, day) = (digits(year, 4)?, digits(month, 2)?, digits(day, 2)?);
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let months = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let before = months.get(..usize::try_from(month - 1).ok()?)?;
        if year < 1970 || !(1..=*months.get(before.len())?).contains(&day) {
            return None;
        }
        let y = year - 1;
        let leaps = (y / 4 - y / 100 + y / 400) - (1969 / 4 - 1969 / 100 + 1969 / 400);
        let days = (year - 1970) * 365 + leaps + before.iter().sum::<i64>() + day - 1;
        let east = match zone {
            "Z" => 0,
            _ => match zone.split_at_checked(1)? {
                ("+", offset) => clock(offset)?,
                ("-", offset) => -clock(offset)?,
                _ => return None,
            },
        };
        Some((days * 24 * 60 + clock(time)? - east) * 60)
    };
    let secs = read().and_then(|s| u64::try_from(s).ok()).ok_or_else(wrong)?;
    Ok(UNIX_EPOCH + Duration::from_secs(secs))
}

#[cfg(test)]
pub(crate) fn test_plan() -> Plan {
    ron::from_str(r#"(name: "Test cup", code: "open sesame")"#).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission::progress::PlayerSignal;

    fn secs(text: &str) -> Option<u64> {
        Some(parse_time(text).ok()?.duration_since(UNIX_EPOCH).unwrap().as_secs())
    }

    #[test]
    fn times() {
        assert_eq!(secs("1970-01-01 00:00 Z"), Some(0));
        assert_eq!(secs("2000-03-01 00:00 Z"), Some(951_868_800));
        assert_eq!(secs("2026-12-20 10:00 +01:00"), Some(1_797_757_200));
        assert_eq!(secs("2026-12-20 04:30 -04:30"), Some(1_797_757_200));
        assert!(secs("2028-02-29 00:00 Z").is_some());
        for bad in [
            "",
            "2026-12-20",
            "2026-12-20 10:00",
            "2026-13-01 10:00 Z",
            "2026-00-01 10:00 Z",
            "2026-02-29 10:00 Z",
            "2026-12-00 10:00 Z",
            "2026-12-20 24:00 Z",
            "2026-12-20 10:00 CET",
            "2026-12-20 1é:00 Z",
            "1969-01-01 00:00 Z",
        ] {
            assert_eq!(secs(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn says_how_long() {
        assert_eq!([59, 61, 3540, 4800, 200_000].map(span), ["59 s", "2 min", "59 min", "1 h 20 min", "2 days"]);
        let said = [0, 59, 60, 3600, 200_000].map(|secs| ago(1_000_000, 1_000_000 - secs));
        assert_eq!(said, ["just now", "just now", "1 min ago", "1 h ago", "2 days ago"]);
        assert_eq!(ago(5, 10), "just now");
    }

    #[test]
    fn it_opens_and_closes() {
        let plan =
            Plan { starts: Some("2026-12-20 10:00 Z".into()), ends: Some("2026-12-20 12:00 Z".into()), ..test_plan() };
        let event = Event::unsaved(plan.clone());
        let at = |text: &str| event.phase_at(parse_time(text).unwrap());
        assert_eq!(at("2026-12-20 09:59 Z"), Phase::Before(61));
        assert_eq!(at("2026-12-20 10:00 Z"), Phase::Open(Some(7201)));
        assert_eq!(at("2026-12-20 12:00 Z"), Phase::Over);
        assert_eq!(Event::unsaved(test_plan()).phase(), Phase::Open(None));
        assert!(Event::new(Plan { ends: plan.starts.clone(), ..plan }, None, None).is_err());
    }

    #[test]
    fn plans_are_checked() {
        let wrong = |plan: Plan| Event::new(plan, None, None).err().unwrap();
        assert!(wrong(Plan { challenges: vec!["a1-speed".into()], ..test_plan() }).contains("c-brake"));
        assert!(wrong(Plan { code: " ".into(), ..test_plan() }).contains("code"));
        assert!(wrong(Plan { starts: Some("noon".into()), ..test_plan() }).contains("noon"));
        assert!(ron::from_str::<Plan>(r#"(name: "x", code: "y", end: "z")"#).is_err(), "a typo is noticed");
    }

    #[test]
    fn codes_have_the_fingerprint_behind_them() {
        let event = Event::unsaved(test_plan());
        let print = event.keys().fingerprint();
        let whole = event.invitation();
        assert!(whole.starts_with("OPENSESAME-") && whole.len() == 10 + 4 * 5, "{whole}");
        assert_eq!(split_code(&whole), Some(("OPENSESAME".into(), print.clone())));
        let typed = format!(" open sesame {}", print.to_lowercase());
        assert_eq!(split_code(&typed), Some(("OPENSESAME".into(), print.clone())));
        for incomplete in ["", "open sesame", print.as_str(), "open sesame \u{e9}BCD-EFGH-JKLM-NPQ"] {
            assert_eq!(split_code(incomplete), None, "{incomplete}");
        }
    }

    #[test]
    fn codes_let_people_in() {
        let event = Event::unsaved(test_plan());
        assert!(event.admit("", "Red").unwrap_err().contains("Test cup"));
        assert!(event.admit("guess", "Red").is_err());
        assert_eq!(event.admit("Open Sesame", " Red "), Ok(Admission::New("Red".into())));
        assert_eq!(event.players(), 0, "asking doesn't make a player");
        assert!(event.enroll("Red"));
        let code = event.team_code("Red").unwrap();
        assert!(event.admit("opensesame", "RED").unwrap_err().contains("already"));
        assert_eq!(event.admit(&code.to_lowercase(), "anything"), Ok(Admission::Player("Red".into())));
        assert!(!event.enroll("Red") && event.enroll("Blue"));
        assert_eq!(event.team_code("Red"), Some(code.clone()));
        assert_ne!(event.team_code("Blue"), Some(code));
    }

    #[test]
    fn the_first_gets_more_and_the_earlier_is_ahead() {
        let event = Event::unsaved(test_plan());
        for (name, points) in [("Red", 110), ("Blue", 110)] {
            event.enroll(name);
            let (mut progress, _) = event.resume(name).unwrap();
            progress.sheet.entry("c-brake".into()).or_default().solved = Some(points);
            assert_eq!(event.solved(name, "c-brake", 100), if name == "Red" { 10 } else { 0 });
            assert_eq!(event.solved(name, "c-brake", 100), if name == "Red" { 10 } else { 0 });
            event.keep(name, &progress, BTreeMap::new());
            std::thread::sleep(Duration::from_millis(3));
        }
        let (version, ranking) = event.ranking();
        let lines: Vec<_> = ranking.iter().map(|r| (r.name.as_str(), r.points, r.solved)).collect();
        assert_eq!(lines, [("Red", 110, 1), ("Blue", 110, 1)]);
        assert!(ranking.iter().all(|r| r.reached.is_some()));
        // Saving a signal doesn't make it new for everybody.
        let (progress, _) = event.resume("Red").unwrap();
        event.keep("Red", &progress, BTreeMap::new());
        assert_eq!(event.ranking().0, version);
        assert_eq!((event.info("Red").firsts.len(), event.info("Blue").firsts.len()), (1, 0));
    }

    #[test]
    fn the_standings_survive() {
        let dir = std::env::temp_dir().join(format!("hacars-event-{}-{}", std::process::id(), random()));
        fs::create_dir_all(&dir).unwrap();
        let plan = dir.join("cup.ron");
        fs::write(&plan, r#"(name: "Cup", code: "x")"#).unwrap();
        let event = Event::open(&plan).unwrap();
        let seed = event.lock().standings.seed;
        let invitation = event.invitation();
        event.enroll("Red \"and\" (Blue)");
        let code = event.team_code("Red \"and\" (Blue)").unwrap();
        let (mut progress, _) = event.resume("Red \"and\" (Blue)").unwrap();
        // Whatever a client sends mustn't make the file unreadable.
        for odd in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, f64::MIN_POSITIVE, -0.0] {
            let name = format!("\u{0}\\\" \u{1F697} {odd}");
            progress.signals.push(PlayerSignal { name, scale: odd, offset: odd, ..Default::default() });
        }
        event.keep("Red \"and\" (Blue)", &progress, BTreeMap::from([("c-brake".into(), 20)]));
        std::thread::scope(|s| {
            s.spawn(|| event.keep_saving(|e| panic!("{e}")));
            event.close();
        });
        drop(event);

        let again = Event::open(&plan).unwrap();
        assert_eq!(again.lock().standings.seed, seed);
        assert_eq!(again.invitation(), invitation, "old codes still fit");
        assert_eq!(again.admit(&code, ""), Ok(Admission::Player("Red \"and\" (Blue)".into())));
        let (kept, waits) = again.resume("Red \"and\" (Blue)").unwrap();
        assert_eq!(format!("{:?}", kept.signals), format!("{:?}", progress.signals));
        assert_eq!(waits, [("c-brake".into(), Duration::from_secs(20))]);

        // Never start over because of a broken file.
        fs::write(dir.join("cup.standings.ron"), "(").unwrap();
        assert!(Event::open(&plan).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
