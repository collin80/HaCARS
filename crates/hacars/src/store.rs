//! The files the game keeps between sessions: progress and settings.
//!
//! A file is replaced in one step, so a crash or a full disk leaves the old one.
//! One that can't be understood is set aside, never overwritten.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// `$HACARS_DATA_DIR`, else the system's place for an application's data:
/// `%APPDATA%\hacars` on Windows, `~/Library/Application Support/hacars` on macOS,
/// the XDG data directory elsewhere.
pub fn dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("HACARS_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(d.into());
    }
    Some(base()?.join("hacars"))
}

#[cfg(windows)]
fn base() -> Option<PathBuf> {
    // Windows has no $HOME as a rule. Roaming, like most games' settings.
    let home = || std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("AppData").join("Roaming"));
    std::env::var_os("APPDATA").filter(|d| !d.is_empty()).map(PathBuf::from).or_else(home)
}

#[cfg(target_os = "macos")]
fn base() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|h| !h.is_empty())?);
    let base = home.join("Library/Application Support");
    // Earlier versions used the XDG folder here too. Its saves move over the first time,
    // and if they can't, they stay in use where they are.
    let (old, new) = (home.join(".local/share/hacars"), base.join("hacars"));
    if old.is_dir() && !new.exists() {
        let moved = fs::create_dir_all(&base).and_then(|()| fs::rename(&old, &new));
        if moved.is_err() {
            return Some(home.join(".local/share"));
        }
    }
    Some(base)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn base() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
}

#[derive(Debug, PartialEq)]
pub enum Loaded<T> {
    Missing,
    Read(T),
    /// It isn't ours to understand. It was renamed to `kept`, so a new one can be written.
    SetAside {
        why: String,
        kept: PathBuf,
    },
    /// It's there, but out of reach. [`save`] won't replace it.
    Stuck(String),
}

/// Reads `name`.ron.
pub fn load<T: DeserializeOwned>(dir: &Path, name: &str) -> Loaded<T> {
    let path = dir.join(format!("{name}.ron"));
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Loaded::Missing,
        Err(e) => return Loaded::Stuck(format!("{}: {e}", path.display())),
    };
    let parsed = String::from_utf8(bytes).map_err(|e| e.to_string());
    match parsed.and_then(|text| ron::from_str(&text).map_err(|e| e.to_string())) {
        Ok(value) => Loaded::Read(value),
        Err(why) => {
            let kept = unused(dir, name, "unreadable");
            match fs::rename(&path, &kept) {
                Ok(()) => Loaded::SetAside { why, kept },
                Err(e) => Loaded::Stuck(format!("{}: {why}. It couldn't be set aside: {e}", path.display())),
            }
        }
    }
}

/// Writes `name`.ron: first all of it to a temporary file, which then takes the old one's place.
pub fn save<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<(), String> {
    let text = ron::ser::to_string_pretty(value, ron::ser::PrettyConfig::default()).map_err(|e| e.to_string())?;
    let (path, temporary) = (dir.join(format!("{name}.ron")), dir.join(format!("{name}.ron.tmp")));
    // What can't be read can't be judged worthless either.
    if let Err(e) = fs::File::open(&path)
        && e.kind() != ErrorKind::NotFound
    {
        return Err(format!("{} can't be read, so it isn't being replaced: {e}", path.display()));
    }
    let write = || {
        fs::create_dir_all(dir)?;
        let mut file = fs::File::create(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, &path)
    };
    write().map_err(|e: std::io::Error| e.to_string())
}

/// Copies `name`.ron next to itself. `None` if there isn't one.
pub fn back_up(dir: &Path, name: &str) -> Result<Option<PathBuf>, String> {
    let copy = unused(dir, name, "backup");
    match fs::copy(dir.join(format!("{name}.ron")), &copy) {
        Ok(_) => Ok(Some(copy)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// "progress-backup-1.ron", or the next number that isn't taken.
fn unused(dir: &Path, name: &str, what: &str) -> PathBuf {
    let path = |n: u32| dir.join(format!("{name}-{what}-{n}.ron"));
    (1..).map(path).find(|p| !p.exists()).expect("a free number")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hacars-store-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn saves_and_backs_up() {
        let dir = scratch("saves");
        assert_eq!(load::<u32>(&dir, "n"), Loaded::Missing);
        assert_eq!(back_up(&dir, "n"), Ok(None));
        save(&dir, "n", &1u32).unwrap();
        assert_eq!(back_up(&dir, "n"), Ok(Some(dir.join("n-backup-1.ron"))));
        // A temporary file from a crash is no obstacle.
        fs::write(dir.join("n.ron.tmp"), "hal").unwrap();
        save(&dir, "n", &2u32).unwrap();
        assert_eq!(load(&dir, "n"), Loaded::Read(2u32));
        assert_eq!(load(&dir, "n-backup-1"), Loaded::Read(1u32));
        assert!(!dir.join("n.ron.tmp").exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_never_lost() {
        let dir = scratch("unreadable");
        fs::create_dir_all(&dir).unwrap();
        for (n, junk) in [&b"(half a sa"[..], &[0xFF, 0xFE]].into_iter().enumerate() {
            fs::write(dir.join("n.ron"), junk).unwrap();
            let Loaded::SetAside { kept, .. } = load::<u32>(&dir, "n") else { panic!() };
            assert_eq!(kept, dir.join(format!("n-unreadable-{}.ron", n + 1)));
            save(&dir, "n", &3u32).unwrap();
            assert_eq!(fs::read(kept).unwrap(), junk);
        }
        // Not even a file: it can't be read, and nobody should try to replace it.
        fs::create_dir(dir.join("d.ron")).unwrap();
        assert!(matches!(load::<u32>(&dir, "d"), Loaded::Stuck(_)));
        assert!(save(&dir, "d", &1u32).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
