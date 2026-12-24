//! Mission and Codex definitions, loaded from RON.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vehicle_sim::{LockoutKind, Semantic};

use crate::sim::scenario::{FleetScene, MissionCar, Scenario, Setup};

/// A tool in the hacker's console. Tools unlock as missions introduce them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Tool {
    IdView,
    RawLog,
    Diff,
    BitView,
    SignalEditor,
    Plotter,
    /// Send frames onto the bus (once, periodically, or a replay).
    Transmit,
    /// Recover a message's rolling counter and checksum from observed frames.
    Solver,
    /// Talk to ECUs over UDS.
    Diagnostics,
    /// Write programs that read the bus and send on it.
    Python,
}

impl Tool {
    pub const ALL: [Tool; 10] = [
        Tool::IdView,
        Tool::RawLog,
        Tool::Diff,
        Tool::BitView,
        Tool::SignalEditor,
        Tool::Plotter,
        Tool::Transmit,
        Tool::Solver,
        Tool::Diagnostics,
        Tool::Python,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::IdView => "ID view",
            Self::RawLog => "Raw log",
            Self::Diff => "Diff",
            Self::BitView => "Bits",
            Self::SignalEditor => "Signals",
            Self::Plotter => "Plot",
            Self::Transmit => "Transmit",
            Self::Solver => "Crack",
            Self::Diagnostics => "UDS",
            Self::Python => "Python",
        }
    }
}

/// How light it is. It changes what the city looks like, and nothing on any bus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeOfDay {
    #[default]
    Day,
    Evening,
    Night,
}

impl TimeOfDay {
    pub const ALL: [Self; 3] = [Self::Day, Self::Evening, Self::Night];

    pub fn label(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Evening => "Evening",
            Self::Night => "Night",
        }
    }
}

/// An interactive widget shown with a primer lesson.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lesson {
    /// ECUs on a shared wire, with frames travelling between them.
    Bus,
    /// Eight switches, and their value in binary, hex and decimal.
    Bits,
    /// A live frame taken apart.
    Frame,
    /// Two bytes read both ways round.
    ByteOrder,
    /// Raw value → physical value.
    ScaleOffset,
    /// Which bits a signal covers, for a start bit, a length and a byte order.
    SignalLayout,
}

/// Something observable the player makes the car do, by injecting frames. The
/// game watches the car's outputs; no answer is typed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Goal {
    /// The left indicator is commanded to blink.
    LeftIndicator,
    RightIndicator,
    /// Both indicators blink (hazards).
    Hazards,
    Headlights,
    /// The horn sounds.
    Horn,
    /// The body module has locked the doors.
    DoorsLocked,
    /// The doors are unlocked (after having been locked).
    DoorsUnlocked,
    /// The instrument cluster shows at least this speed (km/h) — a lie, when the
    /// real car is slower.
    ClusterSpeedAtLeast(f64),
    /// The cluster shows at least this engine speed (rpm).
    ClusterRpmAtLeast(f64),
    /// The body module is set to lock the doors only at this speed (km/h) or above.
    AutoLockAtLeast(u8),
    /// The engine runs, in a car with an ignition lockout.
    EngineRunning,
}

impl Goal {
    /// Whether the car currently meets the goal.
    pub fn met(self, out: &vehicle_sim::VehicleOutputs) -> bool {
        match self {
            Self::LeftIndicator => out.left_blinking,
            Self::RightIndicator => out.right_blinking,
            Self::Hazards => out.left_blinking && out.right_blinking,
            Self::Headlights => out.headlights,
            Self::Horn => out.horn,
            Self::DoorsLocked => out.doors_locked,
            Self::DoorsUnlocked => !out.doors_locked,
            Self::ClusterSpeedAtLeast(v) => out.cluster_speed_kph >= v,
            Self::ClusterRpmAtLeast(v) => out.cluster_rpm >= v,
            Self::AutoLockAtLeast(v) => out.auto_lock_kph >= v,
            Self::EngineRunning => out.engine_running,
        }
    }
}

impl Goal {
    /// Whether the car would do this anyway, without any forged frames.
    pub fn genuine(self, s: &vehicle_sim::VehicleState) -> bool {
        use vehicle_sim::TurnStalk;
        match self {
            Self::LeftIndicator => s.hazard_switch || s.turn_stalk == TurnStalk::Left,
            Self::RightIndicator => s.hazard_switch || s.turn_stalk == TurnStalk::Right,
            Self::Hazards => s.hazard_switch,
            Self::Headlights => s.headlight_switch,
            Self::Horn => s.horn_switch,
            Self::ClusterSpeedAtLeast(v) => s.speed_kph() >= v,
            Self::ClusterRpmAtLeast(v) => s.engine_rpm >= v,
            Self::DoorsLocked | Self::DoorsUnlocked | Self::AutoLockAtLeast(_) | Self::EngineRunning => false,
        }
    }
}

/// How an objective is checked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Check {
    /// Type an ID (hex). Any of these is right.
    FindId(Vec<u32>),
    /// Type the ID of the message that carries this signal. The answer comes from the
    /// car's layout, so it's another for every make.
    FindMessage(String),
    /// Define a signal in the signal editor that matches one of these
    /// (by [`Semantic`] name) exactly: same bits, order, sign, scale and offset.
    FindSignal(Vec<String>),
    /// The same for a signal the player is told about, by its name in the car's layout. It
    /// needn't mean anything, so it can be a constant, whose value shows that it's right.
    PlaceSignal(String),
    /// Type the current value of a signal, read off the bus.
    ReadValue { signal: String, tolerance: f64 },
    /// Type a number (decimal, or hex with `0x`).
    Number { answer: f64, tolerance: f64 },
    /// Type these IDs (hex), all of them and no others, in any order.
    IdSet(Vec<u32>),
    /// Type any of these. Case and spaces don't matter.
    Text(Vec<String>),
    /// Type the car's VIN, which differs from game to game.
    Vin,
    /// Type the car's network key (16 bytes, hex), read out of its diagnostics.
    /// Like [`Vin`](Check::Vin), the answer differs from game to game.
    ReadKey,
    /// Report the tap being viewed as the one on the target car.
    PickTap,
    /// Report the selected car as the target.
    PickCar,
    /// Set the primer's bit switches to this byte.
    FlipBits(u8),
    /// Make the car do something, and hold it for `hold` seconds.
    Cause { goal: Goal, hold: f64 },
    /// The other way round: the car must withstand an attack for `hold` seconds.
    /// The player keeps forging with a key the car has since replaced, and the
    /// car mustn't meet `goal`. Frames it would never have believed don't count.
    Resist { goal: Goal, hold: f64 },
    /// Try to read the network key both ways, by data ID and by address, and be
    /// refused both times.
    KeyReadRefused,
    /// Install a software update in one of the car's ECUs.
    InstallUpdate,
    /// Do something at the wheel of the mission car.
    Drive(Feat),
}

/// Something a driver does, which the car shows only by what it really does.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Feat {
    /// Brake so hard that the wheels lock, at this speed (km/h) or more.
    LockWheels { from_kph: f64 },
    /// Drive at this speed (km/h) with the engine running.
    Reach { kph: f64 },
}

impl Feat {
    /// Whether the car is doing it now.
    pub fn done(self, s: &vehicle_sim::VehicleState) -> bool {
        match self {
            Self::LockWheels { from_kph } => s.wheels_locked && s.speed_kph() >= from_kph,
            Self::Reach { kph } => s.engine_on && s.speed_kph() >= kph,
        }
    }
}

impl Check {
    /// Whether it's answered from the signal editor.
    pub fn wants_signal(&self) -> bool {
        matches!(self, Self::FindSignal(_) | Self::PlaceSignal(_))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Objective {
    pub prompt: String,
    pub check: Check,
    /// A nudge, a method, then nearly the answer. A challenge has none, until
    /// [`Campaign::add_hints`] brings them.
    #[serde(default)]
    pub hints: Vec<String>,
}

/// Who says a story line. `docs/STORY.md` describes them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Speaker {
    /// Describes what happens. Shown without a name.
    Narrator,
    /// Runs the lab; the player's mentor.
    John,
    /// The ride-share company's operations manager.
    Anton,
    /// The police sergeant.
    Brandt,
    /// The car maker's official statements.
    Kestrel,
    /// The researcher who wrote the Codex. She makes contact openly in Act 5.
    Hilda,
    /// The messages nobody has put a name to.
    Unsigned,
}

impl Speaker {
    pub fn name(self) -> Option<&'static str> {
        match self {
            Self::Narrator => None,
            Self::John => Some("John"),
            Self::Anton => Some("Anton"),
            Self::Brandt => Some("Sgt. Brandt"),
            Self::Kestrel => Some("Kestrel"),
            Self::Hilda => Some("Hilda"),
            Self::Unsigned => Some("Unsigned message"),
        }
    }
}

/// One line of the story. Nothing needed to solve a mission goes in here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StoryLine {
    pub speaker: Speaker,
    pub text: String,
    #[serde(default)]
    pub when: When,
}

/// Which players hear a story line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum When {
    #[default]
    Always,
    /// Those who picked this [`ChoiceOption`].
    Chose(String),
    /// Those who haven't made this [`Choice`].
    Undecided(String),
}

/// A question the story asks the player. The answer changes later story lines and
/// nothing else, so it can be left open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub question: String,
    pub options: Vec<ChoiceOption>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChoiceOption {
    /// Unique in the whole campaign.
    pub id: String,
    pub label: String,
    /// What happens right away.
    pub reply: Vec<StoryLine>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mission {
    pub id: String,
    pub title: String,
    /// The story before the briefing.
    #[serde(default)]
    pub intro: Vec<StoryLine>,
    pub briefing: String,
    #[serde(default)]
    pub scenario: Scenario,
    #[serde(default)]
    pub time: TimeOfDay,
    #[serde(default)]
    pub car: MissionCar,
    /// Limit the tap to one of the car's buses, counted from 0.
    #[serde(default)]
    pub bus: Option<u8>,
    /// A workshop's tester is connected and unlocks the body module now and then.
    #[serde(default)]
    pub workshop: bool,
    /// Somebody has fitted one of these to the car, and its engine is off.
    #[serde(default)]
    pub lockout: Option<LockoutKind>,
    /// A mission about several cars. `car`, `bus`, `workshop` and `lockout` don't apply then.
    #[serde(default)]
    pub fleet: Option<FleetScene>,
    /// An intrusion alert fails the mission.
    #[serde(default)]
    pub quiet: bool,
    /// Start the car with this odometer reading.
    #[serde(default)]
    pub odometer_km: Option<f64>,
    #[serde(default)]
    pub lesson: Option<Lesson>,
    /// What it brings in a competition. Only challenges have points.
    #[serde(default)]
    pub points: u32,
    /// Tools this mission needs (and unlocks for good).
    #[serde(default)]
    pub tools: Vec<Tool>,
    /// The Python program that's there to begin with.
    #[serde(default)]
    pub script: Option<String>,
    /// Codex entries unlocked when the mission starts.
    #[serde(default)]
    pub codex: Vec<String>,
    /// Codex entries unlocked when the mission is done.
    #[serde(default)]
    pub codex_after: Vec<String>,
    pub objectives: Vec<Objective>,
    /// Shown when every objective is done: the answer, explained.
    pub debrief: String,
    /// The story after the debrief.
    #[serde(default)]
    pub outro: Vec<StoryLine>,
    /// Asked after the outro.
    #[serde(default)]
    pub choice: Option<Choice>,
}

impl Mission {
    /// Whether it's played for points, outside the campaign.
    pub fn is_challenge(&self) -> bool {
        self.points > 0
    }

    /// Whether the player may tap cars of their own choosing.
    pub fn free_taps(&self) -> bool {
        self.fleet.is_some_and(FleetScene::free_taps)
    }

    pub fn setup(&self, traffic: usize, makes_seed: u64) -> Setup {
        Setup {
            scenario: self.scenario,
            car: self.car,
            odometer_km: self.odometer_km,
            only_bus: self.bus,
            workshop: self.workshop,
            lockout: self.lockout,
            traffic,
            makes_seed,
            fleet: self.fleet,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Act {
    pub number: u8,
    /// It comes between two acts, and isn't counted. Its number only tells it from the others.
    #[serde(default)]
    pub interlude: bool,
    pub title: String,
    pub blurb: String,
    pub missions: Vec<Mission>,
    /// What people say about the player's work once every mission in the act is done.
    #[serde(default)]
    pub praise: Vec<StoryLine>,
    /// What became of everybody, for the act that ends the campaign.
    #[serde(default)]
    pub ending: Vec<StoryLine>,
}

impl Act {
    /// "Act 2"
    pub fn name(&self) -> String {
        if self.interlude { "Interlude".into() } else { format!("Act {}", self.number) }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexEntry {
    pub id: String,
    pub title: String,
    pub body: String,
    /// The real-world tool or command that does the same job.
    #[serde(default)]
    pub real_world: Option<String>,
}

/// Every act, in order, and the Codex.
pub struct Campaign {
    pub acts: Vec<Act>,
    /// Missions for points. They aren't part of the story, and all of them are open. No
    /// answer is in their file: it comes from the car, which is another in every round.
    pub challenges: Vec<Mission>,
    pub codex: Vec<CodexEntry>,
}

const ACT_FILES: [(&str, &str); 7] = [
    ("act0.ron", include_str!("../../missions/act0.ron")),
    ("act1.ron", include_str!("../../missions/act1.ron")),
    ("act2.ron", include_str!("../../missions/act2.ron")),
    ("interlude.ron", include_str!("../../missions/interlude.ron")),
    ("act3.ron", include_str!("../../missions/act3.ron")),
    ("act4.ron", include_str!("../../missions/act4.ron")),
    ("act5.ron", include_str!("../../missions/act5.ron")),
];
const CHALLENGE_FILE: &str = include_str!("../../missions/challenges.ron");
const CODEX_FILE: &str = include_str!("../../missions/codex.ron");

/// The text without the line ends of Windows, which git may have put into the files there.
/// Otherwise they'd be in the programs that the player edits.
fn unix(text: &str) -> String {
    text.replace('\r', "")
}

/// The hints of challenges, by ID and objective. They cost points, so no program has them:
/// an event's server reads them from a file.
pub type ChallengeHints = BTreeMap<String, Vec<Vec<String>>>;

impl Campaign {
    /// Gives challenges their hints. Fails if they don't fit, and nothing has changed then.
    pub fn add_hints(&mut self, hints: &ChallengeHints) -> Result<(), String> {
        for (id, objectives) in hints {
            let challenge =
                self.challenges.iter().find(|c| c.id == *id).ok_or_else(|| format!("there's no challenge {id:?}"))?;
            let count = challenge.objectives.len();
            if objectives.len() != count {
                return Err(format!("{id} has {count} objectives, and there are hints for {}", objectives.len()));
            }
            if objectives.iter().any(|o| o.len() != 3 || o.iter().any(|hint| hint.trim().is_empty())) {
                return Err(format!("every objective of {id} needs three hints"));
            }
        }
        for challenge in &mut self.challenges {
            for (objective, hints) in
                challenge.objectives.iter_mut().zip(hints.get(&challenge.id).into_iter().flatten())
            {
                objective.hints = hints.clone();
            }
        }
        Ok(())
    }

    /// A number that's different when anything in the mission files is. Two games that
    /// play together need the same files. Git may give them other line ends on Windows, which
    /// don't count.
    pub fn fingerprint() -> u64 {
        let texts = ACT_FILES.iter().map(|(_, text)| *text).chain([CHALLENGE_FILE, CODEX_FILE]);
        // FNV-1a
        texts
            .flat_map(str::bytes)
            .filter(|b| *b != b'\r')
            .fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3))
    }

    /// Loads the built-in campaign. Fails with the file name and RON error.
    pub fn load() -> Result<Self, String> {
        let acts = ACT_FILES
            .iter()
            .map(|(name, text)| ron::from_str::<Act>(&unix(text)).map_err(|e| format!("{name}: {e}")))
            .collect::<Result<Vec<_>, _>>()?;
        let codex = ron::from_str(&unix(CODEX_FILE)).map_err(|e| format!("codex.ron: {e}"))?;
        let challenges = ron::from_str(&unix(CHALLENGE_FILE)).map_err(|e| format!("challenges.ron: {e}"))?;
        let campaign = Self { acts, challenges, codex };
        campaign.validate()?;
        Ok(campaign)
    }

    pub fn missions(&self) -> impl Iterator<Item = (&Act, &Mission)> {
        self.acts.iter().flat_map(|a| a.missions.iter().map(move |m| (a, m)))
    }

    pub fn mission(&self, id: &str) -> Option<(&Act, &Mission)> {
        self.missions().find(|(_, m)| m.id == id)
    }

    /// A mission or a challenge.
    pub fn playable(&self, id: &str) -> Option<&Mission> {
        self.mission(id).map(|(_, m)| m).or_else(|| self.challenges.iter().find(|m| m.id == id))
    }

    pub fn codex_entry(&self, id: &str) -> Option<&CodexEntry> {
        self.codex.iter().find(|e| e.id == id)
    }

    pub fn choices(&self) -> impl Iterator<Item = &Choice> {
        self.missions().filter_map(|(_, m)| m.choice.as_ref())
    }

    /// Every story line: intros, outros, replies, praise and the ending.
    fn story_lines(&self) -> impl Iterator<Item = &StoryLine> {
        let replies = self.choices().flat_map(|c| &c.options).flat_map(|o| &o.reply);
        let missions = self.missions().flat_map(|(_, m)| m.intro.iter().chain(&m.outro));
        missions.chain(replies).chain(self.acts.iter().flat_map(|a| a.praise.iter().chain(&a.ending)))
    }

    /// Catches typos in mission files: unknown signals, Codex entries or choices, duplicates.
    fn validate(&self) -> Result<(), String> {
        let mut numbers = std::collections::BTreeSet::new();
        if let Some(act) = self.acts.iter().find(|a| !numbers.insert(a.number)) {
            return Err(format!("two acts have the number {}", act.number));
        }
        let mut ids = std::collections::BTreeSet::new();
        for m in self.missions().map(|(_, m)| m).chain(&self.challenges) {
            if !ids.insert(&m.id) {
                return Err(format!("duplicate mission id {}", m.id));
            }
            for c in m.codex.iter().chain(&m.codex_after) {
                if self.codex_entry(c).is_none() {
                    return Err(format!("{}: unknown codex entry {c}", m.id));
                }
            }
            for o in &m.objectives {
                let names: Vec<&String> = match &o.check {
                    Check::FindSignal(names) => names.iter().collect(),
                    Check::ReadValue { signal, .. } | Check::FindMessage(signal) => vec![signal],
                    _ => vec![],
                };
                for n in names {
                    if semantic(n).is_none() {
                        return Err(format!("{}: unknown signal {n}", m.id));
                    }
                }
            }
        }
        for line in self.story_lines() {
            let known = match &line.when {
                When::Always => true,
                When::Chose(id) => self.choices().flat_map(|c| &c.options).any(|o| o.id == *id),
                When::Undecided(id) => self.choices().any(|c| c.id == *id),
            };
            if !known {
                return Err(format!("unknown choice in {:?}", line.when));
            }
        }
        Ok(())
    }
}

/// Looks up a signal meaning by name, as written in mission files.
pub fn semantic(name: &str) -> Option<Semantic> {
    use Semantic::*;
    Some(match name {
        "EngineRpm" => EngineRpm,
        "ThrottlePosition" => ThrottlePosition,
        "EngineLoad" => EngineLoad,
        "CoolantTemp" => CoolantTemp,
        "IntakeAirTemp" => IntakeAirTemp,
        "GearPosition" => GearPosition,
        "VehicleSpeed" => VehicleSpeed,
        "BrakePedal" => BrakePedal,
        "LongitudinalAccel" => LongitudinalAccel,
        "LateralAccel" => LateralAccel,
        "SteeringAngle" => SteeringAngle,
        "TurnStalk" => TurnStalk,
        "HazardSwitch" => HazardSwitch,
        "HeadlightSwitch" => HeadlightSwitch,
        "HornSwitch" => HornSwitch,
        "LeftIndicatorLamp" => LeftIndicatorLamp,
        "RightIndicatorLamp" => RightIndicatorLamp,
        "HeadlightsOn" => HeadlightsOn,
        "DoorsLocked" => DoorsLocked,
        "Odometer" => Odometer,
        "FuelLevel" => FuelLevel,
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) fn test_hints() -> ChallengeHints {
    ron::from_str(include_str!("../../../../events/challenge-hints.ron")).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mission::progress::Progress;

    #[test]
    fn line_ends_of_windows_stay_out() {
        let campaign = Campaign::load().unwrap();
        let missions = campaign.missions().map(|(_, m)| m).chain(&campaign.challenges);
        let scripts: Vec<&String> = missions.filter_map(|m| m.script.as_ref()).collect();
        assert!(!scripts.is_empty() && scripts.iter().all(|s| !s.contains('\r')));
    }

    #[test]
    fn campaign_loads_and_validates() {
        let mut c = Campaign::load().unwrap();
        // Whoever plays has this, so it mustn't have what costs points.
        assert!(c.challenges.iter().flat_map(|m| &m.objectives).all(|o| o.hints.is_empty()));
        c.add_hints(&test_hints()).unwrap();
        assert!(c.acts.len() >= 2);
        assert!(c.missions().all(|(_, m)| !m.is_challenge()) && c.challenges.iter().all(Mission::is_challenge));
        for m in c.missions().map(|(_, m)| m).chain(&c.challenges) {
            assert!(m.objectives.iter().all(|o| !o.prompt.contains('→')) && !m.briefing.contains('→'), "{}", m.id);
            assert!(!m.objectives.is_empty(), "{} has no objectives", m.id);
            for o in &m.objectives {
                assert_eq!(o.hints.len(), 3, "{}: '{}' needs three hints", m.id, o.prompt);
            }
        }
    }

    #[test]
    fn hints_have_to_fit() {
        let mut c = Campaign::load().unwrap();
        let mut wrong = |change: &dyn Fn(&mut ChallengeHints)| {
            let mut hints = test_hints();
            change(&mut hints);
            let error = c.add_hints(&hints).unwrap_err();
            assert!(c.challenges[0].objectives[0].hints.is_empty());
            error
        };
        assert!(wrong(&|h| drop(h.insert("c-brakes".into(), vec![]))).contains("c-brakes"));
        assert!(wrong(&|h| h.get_mut("c-horn").unwrap().truncate(1)).contains("2 objectives"));
        assert!(wrong(&|h| h.get_mut("c-horn").unwrap()[1].truncate(2)).contains("three"));
        assert!(wrong(&|h| h.get_mut("c-horn").unwrap()[1][0] = " ".into()).contains("three"));
    }

    /// The limits from `docs/STORY.md`: story lines stay short.
    #[test]
    fn story_lines_are_short_and_printable() {
        /// Turning points, which may take twice as long.
        const LONG: [&str; 4] = ["a2-hazards-at-speed", "a4-getaway", "a4-mixed", "a5-signed-off"];
        let c = Campaign::load().unwrap();
        for id in LONG {
            assert!(c.mission(id).is_some(), "no mission {id}");
        }
        // What a player hears depends on their choices, so count every version.
        let mut players = vec![Progress::default()];
        for choice in c.choices() {
            players.extend(
                choice
                    .options
                    .iter()
                    .map(|o| Progress { choices: [(choice.id.clone(), o.id.clone())].into(), ..Default::default() }),
            );
        }
        assert!(players.len() > 2, "there's a choice with two answers");
        let check = |what: &str, lines: &[StoryLine], limit: usize| {
            for p in &players {
                let words = |l: &StoryLine| l.text.split_whitespace().count();
                let words: usize = lines.iter().filter(|l| p.hears(l)).map(words).sum();
                assert!(words <= limit, "{what} has {words} words for {:?}", p.choices);
                assert!(lines.is_empty() || words > 0, "{what} is empty for {:?}", p.choices);
            }
        };
        for (_, m) in c.missions() {
            let factor = if LONG.contains(&m.id.as_str()) { 2 } else { 1 };
            check(&format!("{}: the intro", m.id), &m.intro, 60 * factor);
            check(&format!("{}: the outro", m.id), &m.outro, 40 * factor);
            for o in m.choice.iter().flat_map(|c| &c.options) {
                check(&format!("{}: the reply to {}", m.id, o.id), &o.reply, 40);
            }
        }
        for a in &c.acts {
            assert!(a.praise.iter().any(|l| l.speaker == Speaker::John), "act {}: the boss says nothing", a.number);
            check(&format!("act {}: the praise", a.number), &a.praise, 60);
        }
        let last = c.acts.last().unwrap();
        assert!(!last.ending.is_empty(), "the campaign needs an ending");
        check("the ending", &last.ending, 150);
        for l in c.story_lines() {
            assert!(!l.text.trim().is_empty(), "an empty line by {:?}", l.speaker);
            assert!(!l.text.contains('→'), "the UI font has no arrow: {}", l.text);
        }
    }

    /// Whatever they answered, nobody hears two versions of the same news, or none.
    #[test]
    fn every_version_of_a_line_has_its_counterparts() {
        let c = Campaign::load().unwrap();
        let mut scenes: Vec<&[StoryLine]> = c.missions().flat_map(|(_, m)| [&m.intro[..], &m.outro[..]]).collect();
        scenes.extend(c.acts.iter().flat_map(|a| [&a.praise[..], &a.ending[..]]));
        for choice in c.choices() {
            for lines in &scenes {
                let count = |when: When| lines.iter().filter(|l| l.when == when).count();
                let undecided = count(When::Undecided(choice.id.clone()));
                let chose: Vec<usize> = choice.options.iter().map(|o| count(When::Chose(o.id.clone()))).collect();
                assert!(chose.iter().all(|&n| n == chose[0]), "{}: {chose:?} lines, {:?}", choice.id, lines[0].text);
                assert!(undecided <= chose[0]);
            }
        }
    }
}
