//! Lockdown: two teams protect a car each, and then attack a copy of the other's.
//!
//! Each team has its own session and its own world, so nobody can get in anybody's way. What
//! the two share is a [`Duel`]: the clock, what each team spent on its car, and which targets
//! it has hit. Both cars come from seeds that only the duel knows.
//!
//! The clock is the wall's. A team may pause its world, but not the duel.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use can_core::{ByteOrder, ValueType};
use serde::{Deserialize, Serialize};
use vehicle_sim::diag::KeyAlgorithm;
use vehicle_sim::lanner::{Hardening, hardened_lanner, kestrel_lanner};
use vehicle_sim::layout::SignalRole;
use vehicle_sim::rng::SimRng;

use crate::event::random;
use crate::mission::progress::PlayerSignal;
use crate::sim::roads::RoadNetwork;
use crate::sim::scenario::{MissionCar, Scenario, Setup, TRAFFIC};
use crate::sim::world::World;

/// The mission with the targets.
pub const LOCKDOWN: &str = "lockdown";
const RULES: &str = include_str!("../missions/lockdown-rules.ron");
/// The rule that unlocks every ECU of a car nobody has touched: the last hex digit goes to
/// the front.
pub const FACTORY_CODE: KeyAlgorithm = KeyAlgorithm { rotate: 12, xor: 0x1414 };
/// The other side when there's nobody to play against.
const HOUSE: &str = "The Range";

/// Something a team can have done to its car.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Defence {
    /// The other team knows the key that the car left the factory with.
    NewKey,
    /// Only an unlocked tester may read the key.
    ClosedReadout,
    /// Another rule for unlocking ECUs. It takes a workshop's visits, which can be overheard.
    NewCodes,
    SignedEngine,
    /// Nobody can read the key any more.
    PatchedCluster,
}

impl Defence {
    pub const ALL: [Self; 5] =
        [Self::NewKey, Self::ClosedReadout, Self::NewCodes, Self::SignedEngine, Self::PatchedCluster];

    pub fn label(self) -> &'static str {
        match self {
            Self::NewKey => "New network key",
            Self::ClosedReadout => "Closed key readout",
            Self::NewCodes => "New workshop codes",
            Self::SignedEngine => "Signed engine message",
            Self::PatchedCluster => "Patched cluster",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::NewKey => "The other team has your car's factory key. This makes it worthless.",
            Self::ClosedReadout => "The cluster gives the key only to a tester that has unlocked it.",
            Self::NewCodes => {
                "The factory's rule no longer unlocks anything. But a workshop now visits every 15 seconds, and \
                 whoever listens can work out the new one."
            }
            Self::SignedEngine => "The revs can't be forged without the network key either.",
            Self::PatchedCluster => {
                "The key is gone from the cluster's diagnostics for good. It doesn't help against a key they know already."
            }
        }
    }
}

/// The numbers, which an organizer can change.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Rules {
    pub defend_secs: u64,
    pub attack_secs: u64,
    pub budget: u32,
    pub prices: BTreeMap<Defence, u32>,
    /// For each target.
    pub points: Vec<u32>,
}

impl Default for Rules {
    fn default() -> Self {
        Self::parse(RULES).unwrap_or_else(|e| panic!("the built-in rules are broken: {e}"))
    }
}

impl Rules {
    /// How many targets there are. (A test compares this with the mission.)
    const TARGETS: usize = 5;

    pub fn parse(text: &str) -> Result<Self, String> {
        let rules: Self = ron::from_str(text).map_err(|e| e.to_string())?;
        if rules.points.len() != Self::TARGETS {
            return Err(format!("there are {} targets, and points for {}", Self::TARGETS, rules.points.len()));
        }
        if let Some(d) = Defence::ALL.into_iter().find(|d| !rules.prices.contains_key(d)) {
            return Err(format!("{d:?} has no price"));
        }
        let most = 24 * 3600;
        if ![rules.defend_secs, rules.attack_secs].iter().all(|s| (1..=most).contains(s)) {
            return Err(format!("each part takes 1 to {most} seconds"));
        }
        Ok(rules)
    }

    pub fn open(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn cost(&self, defences: &[Defence]) -> u32 {
        defences.iter().map(|d| self.prices[d]).fold(0, u32::saturating_add)
    }
}

/// The rules for practising in a game without a server: the file named in `HACARS_LOCKDOWN`,
/// or the usual ones.
pub fn practice_rules() -> Result<Rules, String> {
    std::env::var_os("HACARS_LOCKDOWN").map_or_else(|| Ok(Rules::default()), |file| Rules::open(file.as_ref()))
}

/// Who to play against.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Opponent {
    /// Nobody: a car that the game has protected somehow.
    Practice,
    /// The next team on this server that wants to.
    Team,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stage {
    /// There's no other team yet. One's own car can be prepared already.
    Waiting,
    Defend,
    Attack,
    Over,
}

/// What a team asks of its duel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DuelCommand {
    /// Have exactly this done to our car.
    Protect(Vec<Defence>),
    /// We needn't use the rest of the time, or want to after all.
    Ready(bool),
    /// Start over with the car as it was. What has been hit stays hit.
    FreshCar,
}

/// What a team gets to know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuelInfo {
    pub stage: Stage,
    /// Seconds until this stage ends. `None` while waiting, and when it's over.
    pub left: Option<u32>,
    pub against: Opponent,
    /// The other team, once there is one.
    pub opponent: Option<String>,
    pub opponent_left: bool,
    pub budget: u32,
    pub prices: BTreeMap<Defence, u32>,
    pub ours: Vec<Defence>,
    pub ready: bool,
    pub opponent_ready: bool,
    /// What each target brings, and which of them each team has hit on the other's car.
    pub points: Vec<u32>,
    pub hit: Vec<bool>,
    pub hit_by_them: Vec<bool>,
    /// The key their car had at the factory. Only during and after the attack.
    pub known_key: Option<[u8; 16]>,
    /// What they had done to their car, when it's over.
    pub theirs: Option<Vec<Defence>>,
    pub result: Option<Outcome>,
}

impl DuelInfo {
    /// What somebody has who hit these targets.
    pub fn score(&self, hit: &[bool]) -> u32 {
        self.points.iter().zip(hit).filter(|(_, hit)| **hit).map(|(p, _)| p).sum()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Won,
    Lost,
    Draw,
}

struct Side {
    team: String,
    /// Decides the car and its traffic. What can be seen of those leads back to it.
    seed: u64,
    /// Decides the keys and the new codes, so it mustn't follow from the seed.
    secret: u64,
    defences: Vec<Defence>,
    ready: bool,
    gone: bool,
    hit: Vec<bool>,
    /// When it last hit something. With the same points, the earlier one wins.
    last_hit: Option<Instant>,
}

impl Side {
    fn new(team: &str, rules: &Rules) -> Self {
        Self {
            team: team.into(),
            seed: random(),
            secret: random(),
            defences: Vec::new(),
            ready: false,
            gone: false,
            hit: vec![false; rules.points.len()],
            last_hit: None,
        }
    }

    fn score(&self, rules: &Rules) -> u32 {
        rules.points.iter().zip(&self.hit).filter(|(_, hit)| **hit).map(|(p, _)| p).sum()
    }
}

struct State {
    stage: Stage,
    ends: Option<Instant>,
    sides: Vec<Side>,
}

impl State {
    /// Moves on when it's time to, or when nobody needs the time.
    fn advance(&mut self, rules: &Rules) {
        let late = self.ends.is_some_and(|t| Instant::now() >= t);
        let done = self.sides.iter().all(|s| s.ready || s.gone);
        let lasts = |secs| Some(Instant::now() + Duration::from_secs(secs));
        (self.stage, self.ends) = match self.stage {
            Stage::Waiting if self.sides.len() == 2 => (Stage::Defend, lasts(rules.defend_secs)),
            Stage::Defend if late || done => {
                for side in &mut self.sides {
                    side.ready = false;
                }
                (Stage::Attack, lasts(rules.attack_secs))
            }
            Stage::Attack if late || done => (Stage::Over, None),
            _ => return,
        };
    }
}

struct Duel {
    rules: Rules,
    against: Opponent,
    state: Mutex<State>,
}

impl Duel {
    fn new(rules: Rules, against: Opponent, team: &str) -> Self {
        let side = Side::new(team, &rules);
        Self { rules, against, state: Mutex::new(State { stage: Stage::Waiting, ends: None, sides: vec![side] }) }
    }

    /// How things are by now.
    fn now(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.advance(&self.rules);
        state
    }
}

/// Where teams find each other.
#[derive(Default)]
pub struct Lobby {
    pub rules: Rules,
    waiting: Mutex<Option<Arc<Duel>>>,
}

impl Lobby {
    pub fn new(rules: Rules) -> Self {
        Self { rules, waiting: Mutex::default() }
    }

    /// Puts a team against the one that's waiting, or has it wait.
    pub fn enter(&self, team: &str) -> Seat {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(duel) = waiting.take() {
            let mut state = duel.now();
            if !state.sides[0].gone {
                // Whoever had their car ready already may change it, now that it matters.
                state.sides[0].ready = false;
                state.sides.push(Side::new(team, &duel.rules));
                state.advance(&duel.rules);
                drop(state);
                return Seat { duel, us: 1 };
            }
        }
        let duel = Arc::new(Duel::new(self.rules.clone(), Opponent::Team, team));
        *waiting = Some(Arc::clone(&duel));
        Seat { duel, us: 0 }
    }

    /// Puts a team against nobody.
    pub fn practice(&self, team: &str) -> Seat {
        let duel = Duel::new(self.rules.clone(), Opponent::Practice, team);
        let mut house = Side::new(HOUSE, &self.rules);
        house.defences = some_defences(&self.rules, house.secret);
        house.gone = true; // it never keeps anybody waiting
        duel.now().sides.push(house);
        Seat { duel: Arc::new(duel), us: 0 }
    }
}

/// Spends the budget on whatever comes.
fn some_defences(rules: &Rules, seed: u64) -> Vec<Defence> {
    let mut rng = SimRng::new(seed ^ 0x00DE_FE4D);
    let (mut left, mut bought) = (Defence::ALL.to_vec(), Vec::new());
    while !left.is_empty() {
        bought.push(left.swap_remove(rng.below(left.len() as u64) as usize));
        if rules.cost(&bought) > rules.budget {
            bought.pop();
        }
    }
    bought.sort();
    bought
}

/// A team's place in a duel. Dropping it gives up.
pub struct Seat {
    duel: Arc<Duel>,
    us: usize,
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.duel.now().sides[self.us].gone = true;
    }
}

impl Seat {
    pub fn stage(&self) -> Stage {
        self.duel.now().stage
    }

    pub fn protect(&self, mut defences: Vec<Defence>) -> Result<(), String> {
        defences.sort();
        defences.dedup();
        let mut state = self.duel.now();
        if !matches!(state.stage, Stage::Waiting | Stage::Defend) {
            return Err("It's too late to change your car.".into());
        }
        if self.duel.rules.cost(&defences) > self.duel.rules.budget {
            return Err("That's more than you can spend.".into());
        }
        state.sides[self.us].defences = defences;
        Ok(())
    }

    pub fn ready(&self, ready: bool) {
        self.duel.now().sides[self.us].ready = ready;
    }

    /// Notes that target `i` has been hit. It counts only on the other team's car.
    pub fn hit(&self, i: usize) {
        let mut state = self.duel.now();
        if state.stage != Stage::Attack {
            return;
        }
        let side = &mut state.sides[self.us];
        if side.hit.get(i) == Some(&false) {
            side.hit[i] = true;
            side.last_hit = Some(Instant::now());
        }
    }

    pub fn info(&self) -> DuelInfo {
        let state = self.duel.now();
        let rules = &self.duel.rules;
        let (us, them) = (&state.sides[self.us], state.sides.get(1 - self.us));
        let over = state.stage == Stage::Over;
        let practice = self.duel.against == Opponent::Practice;
        let attacking = matches!(state.stage, Stage::Attack | Stage::Over);
        let result = them.filter(|_| over && !practice).map(|them| {
            let rank = |s: &Side| (s.score(rules), s.last_hit.map(std::cmp::Reverse));
            match rank(us).cmp(&rank(them)) {
                std::cmp::Ordering::Greater => Outcome::Won,
                std::cmp::Ordering::Less => Outcome::Lost,
                std::cmp::Ordering::Equal => Outcome::Draw,
            }
        });
        DuelInfo {
            stage: state.stage,
            left: state.ends.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u32),
            against: self.duel.against,
            opponent: them.map(|s| s.team.clone()),
            opponent_left: !practice && them.is_some_and(|s| s.gone),
            budget: rules.budget,
            prices: rules.prices.clone(),
            ours: us.defences.clone(),
            ready: us.ready,
            opponent_ready: them.is_some_and(|s| s.ready),
            points: rules.points.clone(),
            hit: us.hit.clone(),
            hit_by_them: them.map_or_else(|| vec![false; rules.points.len()], |s| s.hit.clone()),
            known_key: them.filter(|_| attacking).map(|s| keys(s.secret)[0]),
            theirs: them.filter(|_| over).map(|s| s.defences.clone()),
            result,
        }
    }

    /// A world with the car to work on now: ours, or a copy of theirs. `attempt` is another
    /// number each time, so that what an ECU asked last time can't simply be answered again.
    pub fn world(&self, net: &Arc<RoadNetwork>, attempt: u32) -> World {
        let state = self.duel.now();
        let attacking = matches!(state.stage, Stage::Attack | Stage::Over);
        let side = if attacking { &state.sides[1 - self.us] } else { &state.sides[self.us] };
        let (seed, secret, defences) = (side.seed, side.secret, side.defences.clone());
        drop(state); // it takes a moment, and the other team needn't wait for it
        car(net, seed, secret, &defences, attempt)
    }
}

fn setup(seed: u64) -> Setup {
    Setup {
        scenario: Scenario::Driving,
        car: MissionCar::Lanner,
        traffic: TRAFFIC,
        makes_seed: seed,
        ..Default::default()
    }
}

/// The key a car has at the factory, and its next one. (They don't follow from the seed
/// that the traffic comes from, because the traffic can be seen.)
fn keys(secret: u64) -> [[u8; 16]; 2] {
    [0x00FA_C708, 0x0000_4E3B].map(|salt| {
        let key = [random_from(secret, salt), random_from(secret, salt + 1)].map(u64::to_be_bytes);
        std::array::from_fn(|i| key[i / 8][i % 8])
    })
}

/// Hashed, so that somebody who knows one of these can't work out the others.
fn random_from(secret: u64, what: u64) -> u64 {
    let mut hash = std::hash::DefaultHasher::new();
    (secret, what).hash(&mut hash);
    hash.finish()
}

fn car(net: &Arc<RoadNetwork>, seed: u64, secret: u64, defences: &[Defence], attempt: u32) -> World {
    let has = |d| defences.contains(&d);
    let mut world = setup(seed).build(net, seed);
    let mut rng = SimRng::new(random_from(secret, 0xC0DE));
    let new_code = KeyAlgorithm { rotate: 4 * rng.below(4) as u32, xor: 1 + rng.below(0xFFFF) as u16 };
    world.refit(hardened_lanner(Hardening {
        service_code: if has(Defence::NewCodes) { new_code } else { FACTORY_CODE },
        patched_cluster: has(Defence::PatchedCluster),
        signed_engine: has(Defence::SignedEngine),
    }));
    if let Some(full) = world.active_full_mut() {
        let keys = keys(secret);
        let used = if has(Defence::NewKey) { &keys[..] } else { &keys[..1] };
        full.vehicle.service(used, has(Defence::ClosedReadout), random_from(secret, 0xD1CE_0000 + u64::from(attempt)));
    }
    if has(Defence::NewCodes) {
        world.connect_workshop();
    }
    world
}

/// What the maker's papers say about the Lanner's messages, for the Signals tab.
pub fn papers() -> Vec<PlayerSignal> {
    let layout = kestrel_lanner();
    let messages = layout.messages.iter();
    let signals = messages.flat_map(|m| m.def.signals.iter().zip(&m.roles).map(move |(s, role)| (m.def.id, s, role)));
    let known = signals.filter(|(.., role)| matches!(role, SignalRole::Value(_)));
    known
        .map(|(id, s, _)| PlayerSignal {
            make: layout.make.clone(),
            id: format!("{:03X}", id.raw()),
            name: s.name.clone(),
            start_bit: s.start_bit,
            length: s.length,
            big_endian: s.byte_order == ByteOrder::BigEndian,
            signed: s.value_type == ValueType::Signed,
            scale: s.scale,
            offset: s.offset,
            unit: s.unit.clone(),
        })
        .collect()
}

/// A car with these defences, and the key it had at the factory.
#[cfg(test)]
pub(crate) fn test_car(net: &Arc<RoadNetwork>, seed: u64, defences: &[Defence]) -> (World, [u8; 16]) {
    (car(net, seed, seed ^ 0xABCD, defences, 0), keys(seed ^ 0xABCD)[0])
}
