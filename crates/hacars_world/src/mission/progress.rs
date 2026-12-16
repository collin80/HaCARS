//! What the player has done and built, saved between sessions.

use std::collections::{BTreeMap, BTreeSet};

use can_core::frame::fd_len_round_up;
use can_core::{ByteOrder, CanId, MessageDef, SignalDb, SignalDef, ValueType};
use serde::{Deserialize, Serialize};

use super::data::{Act, Campaign, Choice, ChoiceOption, StoryLine, Tool, When};
use super::score::ScoreSheet;
use crate::sim::cities::{City, CityType};

/// A signal as the player defines it in the signal editor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerSignal {
    /// The make of car it's for. An ID means something else in another make's cars.
    #[serde(default = "kestrel")]
    pub make: String,
    /// The message ID as typed (hex).
    pub id: String,
    pub name: String,
    /// DBC numbering: the LSB for little-endian, the MSB for big-endian.
    pub start_bit: u16,
    pub length: u8,
    pub big_endian: bool,
    pub signed: bool,
    pub scale: f64,
    pub offset: f64,
    pub unit: String,
}

/// Before there were other makes, every signal was for this one.
pub const KESTREL: &str = "Kestrel Motors";

fn kestrel() -> String {
    KESTREL.into()
}

impl Default for PlayerSignal {
    fn default() -> Self {
        Self {
            make: kestrel(),
            id: String::new(),
            name: "NewSignal".into(),
            start_bit: 0,
            length: 8,
            big_endian: false,
            signed: false,
            scale: 1.0,
            offset: 0.0,
            unit: String::new(),
        }
    }
}

impl PlayerSignal {
    pub fn can_id(&self) -> Option<CanId> {
        let raw = super::grade::parse_id(&self.id)?;
        if raw <= 0x7FF { CanId::standard(raw as u16).ok() } else { CanId::extended(raw).ok() }
    }

    /// The definition, if it fits inside a 64-byte frame.
    pub fn to_def(&self) -> Option<SignalDef> {
        if !(1..=64).contains(&self.length) {
            return None;
        }
        let order = if self.big_endian { ByteOrder::BigEndian } else { ByteOrder::LittleEndian };
        let mut def = SignalDef::new(self.name.clone(), self.start_bit, self.length, order)
            .scale_offset(self.scale, self.offset)
            .unit(self.unit.clone());
        if self.signed {
            def.value_type = ValueType::Signed;
        }
        def.fits(64).then_some(def)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub completed: BTreeSet<String>,
    /// Hints revealed, per mission.
    pub hints_used: BTreeMap<String, u32>,
    /// The player's own signal database.
    pub signals: Vec<PlayerSignal>,
    /// Decides which makes drive around in this player's city. It never changes,
    /// or the signals they've saved would stop being true. 0 means not chosen yet.
    #[serde(default)]
    pub makes_seed: u64,
    /// What the player decided in the story: the option picked, per choice.
    #[serde(default)]
    pub choices: BTreeMap<String, String>,
    /// Has the welcome screen been seen?
    pub welcomed: bool,
    /// What the player calls this save.
    #[serde(default)]
    pub name: String,
    /// The generated city the campaign happens in.
    #[serde(default)]
    pub city: Option<u64>,
    /// Which type of city that is.
    #[serde(default)]
    pub city_type: CityType,
    /// When it was last opened, in seconds since 1970.
    #[serde(default)]
    pub played: u64,
    /// The mission started last, to continue with.
    #[serde(default)]
    pub mission: Option<String>,
    /// How the challenges went.
    #[serde(default)]
    pub sheet: ScoreSheet,
}

impl Progress {
    /// A new save, with makes nobody else has.
    pub fn fresh(name: &str, city: Option<City>) -> Self {
        let (number, city_type) = (city.map(|c| c.number), city.map_or(CityType::default(), |c| c.kind));
        Self { name: name.into(), city: number, city_type, ..Default::default() }.with_makes()
    }

    pub fn city(&self) -> Option<City> {
        self.city.map(|number| City::new(self.city_type, number))
    }

    /// Chooses the makes, unless that has been done.
    pub fn with_makes(mut self) -> Self {
        if self.makes_seed == 0 {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            self.makes_seed = now.map_or(1, |t| t.as_nanos() as u64).max(1);
        }
        self
    }

    /// The mission to continue with: the one started last or, if that's done, the
    /// next one that's open and isn't.
    pub fn next_up(&self, campaign: &Campaign) -> Option<String> {
        let last = self.mission.as_ref()?;
        let from = campaign.missions().position(|(_, m)| m.id == *last)?;
        let to_do = |id: &&String| !self.completed.contains(*id);
        let next = campaign.missions().skip(from).map(|(_, m)| &m.id).find(to_do)?;
        // It can be behind a mission that came into the game after this player had passed there.
        let act = campaign.acts.iter().find(|a| a.missions.iter().any(|m| m.id == *next))?;
        let first = act.missions.iter().map(|m| &m.id).find(to_do).filter(|_| !self.is_unlocked(campaign, next));
        Some(first.unwrap_or(next).clone())
    }

    /// Forgets the campaign, and the saved signals too if asked. The makes stay, so
    /// that signals for them, kept here or exported, go on being true.
    pub fn reset(&mut self, signals: bool) {
        let kept = if signals { Vec::new() } else { std::mem::take(&mut self.signals) };
        *self = Self {
            signals: kept,
            makes_seed: self.makes_seed,
            name: std::mem::take(&mut self.name),
            city: self.city,
            city_type: self.city_type,
            played: self.played,
            ..Default::default()
        };
    }

    /// Whether a story line is meant for someone who decided what this player did.
    pub fn hears(&self, line: &StoryLine) -> bool {
        match &line.when {
            When::Always => true,
            When::Chose(option) => self.choices.values().any(|o| o == option),
            When::Undecided(choice) => !self.choices.contains_key(choice),
        }
    }

    /// The acts in which every mission is done, by number.
    pub fn finished_acts(&self, campaign: &Campaign) -> BTreeSet<u8> {
        let done = |a: &&Act| a.missions.iter().all(|m| self.completed.contains(&m.id));
        campaign.acts.iter().filter(done).map(|a| a.number).collect()
    }

    /// The player's answer to `choice`.
    pub fn chosen<'a>(&self, choice: &'a Choice) -> Option<&'a ChoiceOption> {
        let picked = self.choices.get(&choice.id)?;
        choice.options.iter().find(|o| o.id == *picked)
    }

    /// A mission is open if it's in Act 0 (the primer can be done in any
    /// order or skipped), if everything before it in its act is done, or if it was done itself.
    pub fn is_unlocked(&self, campaign: &Campaign, mission_id: &str) -> bool {
        if self.completed.contains(mission_id) {
            return true;
        }
        for act in &campaign.acts {
            for m in &act.missions {
                if m.id == mission_id {
                    return true;
                }
                if act.number > 0 && !self.completed.contains(&m.id) {
                    break;
                }
            }
        }
        false
    }

    /// Tools introduced by the current mission or any before it, plus any
    /// from finished missions.
    pub fn tools(&self, campaign: &Campaign, current: Option<&str>) -> BTreeSet<Tool> {
        let upto = current.and_then(|c| campaign.missions().position(|(_, m)| m.id == c));
        campaign
            .missions()
            .enumerate()
            .filter(|(i, (_, m))| self.completed.contains(&m.id) || upto.is_some_and(|u| *i <= u))
            .flat_map(|(_, (_, m))| m.tools.iter().copied())
            .collect()
    }

    /// Adds a signal, replacing one with the same name for the same make.
    pub fn remember_signal(&mut self, signal: PlayerSignal) {
        match self.signals.iter_mut().find(|s| s.name == signal.name && s.make == signal.make) {
            Some(existing) => *existing = signal,
            None => self.signals.push(signal),
        }
    }

    /// The player's signals for one make as a database, one message per ID, for DBC export.
    pub fn signal_db(&self, make: &str) -> SignalDb {
        let mut messages: Vec<MessageDef> = Vec::new();
        for s in self.signals.iter().filter(|s| s.make == make) {
            let (Some(id), Some(def)) = (s.can_id(), s.to_def()) else { continue };
            match messages.iter_mut().find(|m| m.id == id) {
                Some(m) => m.signals.push(def),
                None => messages.push(MessageDef::new(id, format!("MSG_{:X}", id.raw()), 8, "").with_signal(def)),
            }
        }
        // A signal past the eighth byte means CAN FD. The real frame may be longer still.
        for m in &mut messages {
            let end = m.signals.iter().flat_map(|s| s.bit_positions()).max().map_or(0, |bit| usize::from(bit) / 8 + 1);
            if end > 8 {
                m.len = fd_len_round_up(end).unwrap_or(64);
                m.fd = true;
            }
        }
        SignalDb { nodes: Vec::new(), messages }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlocking_follows_the_act() {
        let c = Campaign::load().unwrap();
        let act1: Vec<&str> = c.acts[1].missions.iter().map(|m| m.id.as_str()).collect();
        let mut p = Progress::default();
        assert!(p.is_unlocked(&c, &c.acts[0].missions.last().unwrap().id), "primer is open");
        assert!(p.is_unlocked(&c, act1[0]));
        assert!(!p.is_unlocked(&c, act1[1]));
        p.completed.insert(act1[0].to_string());
        assert!(p.is_unlocked(&c, act1[1]));
        assert!(!p.is_unlocked(&c, act1[2]));
    }

    /// *Honk* came into Act 2 later. Whoever was past it finds it open, and loses nothing.
    #[test]
    fn a_new_mission_among_finished_ones() {
        let c = Campaign::load().unwrap();
        let with = |done: &[&str], last: &str| Progress {
            completed: done.iter().map(|d| d.to_string()).collect(),
            mission: Some(last.into()),
            ..Default::default()
        };
        let halfway = with(&["a2-blink", "a2-hazards", "a2-counted"], "a2-counted");
        assert!(halfway.is_unlocked(&c, "a2-horn") && halfway.is_unlocked(&c, "a2-counted"));
        assert!(!halfway.is_unlocked(&c, "a2-sealed"));
        assert_eq!(halfway.next_up(&c).as_deref(), Some("a2-horn"));
        // In the middle of one that's locked now: the same.
        let sealed = with(&["a2-blink", "a2-hazards", "a2-counted"], "a2-sealed");
        assert_eq!(sealed.next_up(&c).as_deref(), Some("a2-horn"));
        // Acts are open anyway, so nobody is sent back from a later one.
        let act2 = ["a2-blink", "a2-hazards", "a2-counted", "a2-sealed", "a2-hazards-at-speed"];
        assert_eq!(with(&act2, "a2-hazards-at-speed").next_up(&c).as_deref(), Some("a3-segmented"));
        assert_eq!(with(&act2, "a3-segmented").next_up(&c).as_deref(), Some("a3-segmented"));
    }

    #[test]
    fn tools_accumulate_along_the_campaign() {
        let c = Campaign::load().unwrap();
        let p = Progress::default();
        let first = p.tools(&c, Some("a1-first-tap"));
        assert!(first.contains(&Tool::Diff) && !first.contains(&Tool::Plotter));
        // Act 1 unlocks the six analysis tools; Act 2 adds Transmit and the solver.
        let after_act1 = p.tools(&c, Some("a1-odometer"));
        assert!(after_act1.contains(&Tool::Plotter) && after_act1.contains(&Tool::SignalEditor));
        assert!(!after_act1.contains(&Tool::Transmit), "transmit waits for Act 2");
        assert!(p.tools(&c, Some("a2-hazards-at-speed")).contains(&Tool::Transmit));
        assert!(!p.tools(&c, Some("a3-segmented")).contains(&Tool::Diagnostics));
        let last = p.tools(&c, Some("a3-quiet"));
        assert!(Tool::ALL.iter().all(|t| last.contains(t)), "every tool has a mission that unlocks it");
    }

    #[test]
    fn saves_from_before_there_were_makes_still_load() {
        let old = r#"(completed: ["a1-first-tap"], hints_used: {}, welcomed: true, signals: [(id: "1A4", name: "Speed",
            start_bit: 7, length: 16, big_endian: true, signed: false, scale: 0.01, offset: 0.0, unit: "km/h")])"#;
        let p: Progress = ron::from_str(old).unwrap();
        assert_eq!((p.makes_seed, p.signals[0].make.as_str()), (0, KESTREL));
        assert_eq!(vehicle_sim::reference::kestrel_sparrow().make, KESTREL);
    }

    #[test]
    fn a_reset_keeps_the_makes() {
        let full = Progress {
            completed: BTreeSet::from(["a1-first-tap".into()]),
            hints_used: BTreeMap::from([("a1-first-tap".into(), 2)]),
            signals: vec![PlayerSignal::default()],
            makes_seed: 77,
            choices: BTreeMap::from([("hilda".into(), "waited".into())]),
            welcomed: true,
            name: "Mine".into(),
            city: Some(7),
            city_type: CityType::Country,
            played: 5,
            mission: Some("a1-first-tap".into()),
            sheet: [("c-brake".to_string(), Default::default())].into(),
        };
        let mut p = full.clone();
        let empty = Progress {
            makes_seed: 77,
            name: "Mine".into(),
            city: Some(7),
            city_type: CityType::Country,
            played: 5,
            ..Default::default()
        };
        p.reset(false);
        assert_eq!(p, Progress { signals: full.signals.clone(), ..empty.clone() });
        p.reset(true);
        assert_eq!(p, empty);
    }

    #[test]
    fn continues_where_the_player_was() {
        let c = Campaign::load().unwrap();
        let act1: Vec<&str> = c.acts[1].missions.iter().map(|m| m.id.as_str()).collect();
        let mut p = Progress::default();
        assert_eq!(p.next_up(&c), None);
        p.mission = Some(act1[0].into());
        assert_eq!(p.next_up(&c).as_deref(), Some(act1[0]));
        p.completed.insert(act1[0].into());
        assert_eq!(p.next_up(&c).as_deref(), Some(act1[1]));
        // At the end there's nothing left, and a mission from another version isn't known.
        p.completed.extend(c.missions().map(|(_, m)| m.id.clone()));
        assert_eq!(p.next_up(&c), None);
        assert_eq!(Progress { mission: Some("gone".into()), ..p }.next_up(&c), None);
    }

    #[test]
    fn round_trips_through_ron() {
        let mut p = Progress::default();
        p.completed.insert("a1-first-tap".into());
        p.signals.push(PlayerSignal { id: "1A4".into(), name: "Speed".into(), ..Default::default() });
        let text = ron::ser::to_string_pretty(&p, ron::ser::PrettyConfig::default()).unwrap();
        assert_eq!(ron::from_str::<Progress>(&text).unwrap(), p);
        // The same ID and name for another make is another signal.
        let other = PlayerSignal { make: "Corvane".into(), length: 12, ..p.signals[0].clone() };
        p.remember_signal(other.clone());
        p.remember_signal(other);
        assert_eq!(p.signals.len(), 2);
        let db = p.signal_db(KESTREL);
        assert_eq!((db.messages.len(), db.messages[0].signals.len()), (1, 1));
        assert!(can_core::dbc::to_dbc(&db).contains("SG_ Speed"));
        // Far out in a long frame: the message has to be long enough.
        p.remember_signal(PlayerSignal { id: "0B2".into(), name: "Far".into(), start_bit: 136, ..Default::default() });
        let db = p.signal_db(KESTREL);
        db.validate().unwrap();
        assert_eq!(db.messages.iter().map(|m| (m.len, m.fd)).collect::<Vec<_>>(), [(8, false), (20, true)]);
    }
}
