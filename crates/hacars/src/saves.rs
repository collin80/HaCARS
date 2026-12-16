//! The player's saves: one file each in `saves/`, named by number.
//!
//! The sandbox has a file there too, for when it's played without a save, and so do the
//! challenges. They're never listed. Backups and unreadable files that `store.rs` leaves there aren't either.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::mission::progress::Progress;
use crate::store::{self, Loaded};

/// Where a save is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Save(u32),
    Sandbox,
    /// The challenges, with their scores and the makes of this round.
    Practice,
}

impl Slot {
    fn file(self) -> String {
        match self {
            Self::Save(n) => n.to_string(),
            Self::Sandbox => "sandbox".into(),
            Self::Practice => "practice".into(),
        }
    }
}

/// The one file that held everything before there were several saves.
const OLD_FILE: &str = "progress";

pub fn dir() -> Result<PathBuf, String> {
    Ok(store::dir().ok_or("no home directory")?.join("saves"))
}

/// Seconds since 1970.
pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs())
}

/// Every save that can be read, the last played first, and what's wrong with the others.
pub fn list(dir: &Path) -> (Vec<(u32, Progress)>, Vec<String>) {
    let mut numbers: Vec<u32> = names(dir).iter().filter_map(|n| n.strip_suffix(".ron")?.parse().ok()).collect();
    numbers.sort_unstable();
    let (mut saves, mut notes) = (Vec::new(), Vec::new());
    for n in numbers {
        match store::load::<Progress>(dir, &Slot::Save(n).file()) {
            Loaded::Missing => {}
            Loaded::Read(progress) => saves.push((n, progress)),
            Loaded::SetAside { why, kept } => notes
                .push(format!("A save couldn't be read ({why}).\nNothing is lost: the file is now {}", kept.display())),
            Loaded::Stuck(why) => notes.push(format!("A save can't be read. {why}")),
        }
    }
    saves.sort_by_key(|(_, p)| std::cmp::Reverse(p.played));
    (saves, notes)
}

fn names(dir: &Path) -> Vec<String> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    files.filter_map(|f| f.file_name().into_string().ok()).collect()
}

/// A number for a new save. One that only a backup still uses isn't free.
pub fn unused(dir: &Path) -> u32 {
    let number = |name: &String| name.split(['.', '-']).next()?.parse::<u32>().ok();
    names(dir).iter().filter_map(number).max().map_or(1, |n| n.saturating_add(1))
}

pub fn write(dir: &Path, slot: Slot, progress: &Progress) -> Result<(), String> {
    store::save(dir, &slot.file(), progress)
}

/// Copies a save as it is on disk. Returns the copy, if there was a save.
pub fn back_up(dir: &Path, slot: Slot) -> Result<Option<PathBuf>, String> {
    store::back_up(dir, &slot.file())
}

pub fn delete(dir: &Path, n: u32) -> Result<(), String> {
    fs::remove_file(dir.join(format!("{}.ron", Slot::Save(n).file()))).map_err(|e| e.to_string())
}

/// What the sandbox remembers when it's played without a save.
pub fn sandbox(dir: &Path) -> Result<Progress, String> {
    unlisted(dir, Slot::Sandbox, "Sandbox")
}

/// The round of challenges being played.
pub fn practice(dir: &Path) -> Result<Progress, String> {
    unlisted(dir, Slot::Practice, PRACTICE)
}

/// What a round of challenges is called.
pub const PRACTICE: &str = "Challenges";

fn unlisted(dir: &Path, slot: Slot, name: &str) -> Result<Progress, String> {
    match store::load::<Progress>(dir, &slot.file()) {
        Loaded::Read(progress) => Ok(progress),
        Loaded::Missing | Loaded::SetAside { .. } => Ok(Progress::fresh(name, None)),
        Loaded::Stuck(why) => Err(why),
    }
}

/// Makes the one save from before there were several the first of them. The old file
/// stays where it is. Returns what went wrong, if anything did.
pub fn migrate(data: &Path, city: u64) -> Option<String> {
    let dir = data.join("saves");
    if dir.exists() {
        return None; // done before, even if the player has deleted that save since
    }
    match store::load::<Progress>(data, OLD_FILE) {
        Loaded::Missing => None,
        Loaded::Read(old) if !old.welcomed && old.completed.is_empty() && old.signals.is_empty() => None,
        Loaded::Read(old) => {
            let new = Progress { name: "My game".into(), city: Some(city), played: now(), ..old }.with_makes();
            let failed = write(&dir, Slot::Save(1), &new).err()?;
            // Leave nothing half done, so that it's tried again next time.
            let _ = fs::remove_file(dir.join("1.ron.tmp"));
            let _ = fs::remove_dir(&dir);
            Some(format!("Your progress couldn't be turned into a save: {failed}"))
        }
        Loaded::SetAside { why, kept } => Some(format!(
            "Your saved progress couldn't be read ({why}).\nNothing is lost: the old file is now {}",
            kept.display()
        )),
        Loaded::Stuck(why) => Some(format!("Can't read your saved progress. {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hacars-saves-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn played(name: &str, at: u64) -> Progress {
        Progress { played: at, ..Progress::fresh(name, Some(1.into())) }
    }

    #[test]
    fn lists_only_saves_and_the_last_played_first() {
        let dir = scratch("list");
        assert_eq!((list(&dir).0.len(), unused(&dir)), (0, 1));
        for (n, at) in [(1, 10), (2, 30), (3, 20)] {
            write(&dir, Slot::Save(n), &played("x", at)).unwrap();
        }
        write(&dir, Slot::Sandbox, &played("Sandbox", 99)).unwrap();
        back_up(&dir, Slot::Save(2)).unwrap().unwrap();
        fs::write(dir.join("4.ron"), "junk").unwrap();
        let (saves, notes) = list(&dir);
        assert_eq!(saves.iter().map(|(n, _)| *n).collect::<Vec<_>>(), [2, 3, 1]);
        assert_eq!(notes.len(), 1);
        assert!(dir.join("4-unreadable-1.ron").exists());
        assert!(list(&dir).1.is_empty(), "said once");
        delete(&dir, 2).unwrap();
        assert_eq!(list(&dir).0.len(), 2);
        // The set-aside file still goes by number 4.
        assert_eq!(unused(&dir), 5);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_old_save_becomes_the_first_one_once() {
        let data = scratch("migrate");
        assert_eq!(migrate(&data, 7), None);
        assert!(!data.exists());
        let old = r#"(completed: ["a1-first-tap"], hints_used: {}, welcomed: true, signals: [], makes_seed: 77)"#;
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("progress.ron"), old).unwrap();
        assert_eq!(migrate(&data, 7), None);
        let dir = data.join("saves");
        let (saves, _) = list(&dir);
        let (n, save) = &saves[0];
        assert_eq!((*n, save.makes_seed, save.city, save.completed.len()), (1, 77, Some(7), 1));
        assert_eq!(fs::read_to_string(data.join("progress.ron")).unwrap(), old);
        // Deleted is deleted.
        delete(&dir, 1).unwrap();
        assert_eq!(migrate(&data, 7), None);
        assert!(list(&dir).0.is_empty());
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_failed_migration_is_tried_again() {
        let data = scratch("retry");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("progress.ron"), "junk").unwrap();
        assert!(migrate(&data, 1).unwrap().contains("progress-unreadable-1.ron"));
        assert!(!data.join("saves").exists());
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn the_sandbox_keeps_its_makes() {
        let dir = scratch("sandbox");
        let first = sandbox(&dir).unwrap();
        assert_ne!(first.makes_seed, 0);
        write(&dir, Slot::Sandbox, &first).unwrap();
        assert_eq!(sandbox(&dir).unwrap(), first);
        fs::remove_dir_all(&dir).unwrap();
    }
}
