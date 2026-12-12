//! What the player has done and built, saved between sessions.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use can_core::{ByteOrder, CanId, MessageDef, SignalDb, SignalDef, ValueType};
use serde::{Deserialize, Serialize};

use super::data::{Campaign, Tool};

/// A signal as the player defines it in the signal editor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerSignal {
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

impl Default for PlayerSignal {
    fn default() -> Self {
        Self {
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
    /// Has the welcome screen been seen?
    pub welcomed: bool,
}

impl Progress {
    /// Where progress lives: `$HACARS_DATA_DIR`, else the XDG data directory.
    pub fn dir() -> Option<PathBuf> {
        if let Some(d) = std::env::var_os("HACARS_DATA_DIR") {
            return Some(d.into());
        }
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
        Some(base.join("hacars"))
    }

    /// Loads saved progress. Missing or unreadable files start fresh.
    pub fn load() -> Self {
        Self::dir()
            .and_then(|d| std::fs::read_to_string(d.join("progress.ron")).ok())
            .and_then(|text| ron::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<PathBuf, String> {
        let dir = Self::dir().ok_or("no home directory")?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let text = ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default()).map_err(|e| e.to_string())?;
        let path = dir.join("progress.ron");
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(path)
    }

    /// A mission is open if it's in Act 0 (the primer can be done in any
    /// order or skipped), or if everything before it in its act is done.
    pub fn is_unlocked(&self, campaign: &Campaign, mission_id: &str) -> bool {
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

    /// The player's signals as a database, one message per ID, for DBC export.
    pub fn signal_db(&self) -> SignalDb {
        let mut messages: Vec<MessageDef> = Vec::new();
        for s in &self.signals {
            let (Some(id), Some(def)) = (s.can_id(), s.to_def()) else { continue };
            match messages.iter_mut().find(|m| m.id == id) {
                Some(m) => m.signals.push(def),
                None => messages.push(MessageDef::new(id, format!("MSG_{:X}", id.raw()), 8, "").with_signal(def)),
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
    fn round_trips_through_ron() {
        let mut p = Progress::default();
        p.completed.insert("a1-first-tap".into());
        p.signals.push(PlayerSignal { id: "1A4".into(), name: "Speed".into(), ..Default::default() });
        let text = ron::ser::to_string_pretty(&p, ron::ser::PrettyConfig::default()).unwrap();
        assert_eq!(ron::from_str::<Progress>(&text).unwrap(), p);
        let db = p.signal_db();
        assert_eq!(db.messages.len(), 1);
        assert!(can_core::dbc::to_dbc(&db).contains("SG_ Speed"));
    }
}
