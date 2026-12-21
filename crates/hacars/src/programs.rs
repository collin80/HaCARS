//! The player's Python programs: the files they're kept in, and the one that runs.
//!
//! It runs on the player's own computer, wherever the session is, and reaches the car only
//! through the same commands as the other tools. `hacars_script` has the interpreter.

use std::collections::VecDeque;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use can_core::{BusEvent, BusId, SimTime};
use hacars_script::{Ending, Script};
use hacars_world::link::{Command, TxCommand};

use crate::game::Game;
use crate::store;
use crate::sync::{FrameSet, Latest, Sim};

/// Lines of output that are kept, and the longest that one gets.
const MAX_LINES: usize = 5000;
const MAX_LINE: usize = 2000;
/// How long after the last change a program is saved, in real seconds.
const SAVE_AFTER: f32 = 3.0;
/// The program outside of missions.
const SANDBOX: &str = "sandbox";

/// Where there's no other to begin with.
const STARTER: &str = r#"import can
import time

bus = can.Bus()   # the bus you're looking at

# Print everything for a second.
end = time.time() + 1
while time.time() < end:
    message = bus.recv()
    print(f"{message.arbitration_id:03X}", message.data.hex(" "))

# bus.send(can.Message(arbitration_id=0x123, data=[1, 2, 3], is_extended_id=False))
"#;

const HEIST: &str = "heist";
/// The start of what's needed in a heist: it finds the lockout.
const HEIST_STARTER: &str = r#"import can
import time

bus = can.Bus()   # the bus you're looking at

# A lockout says 8 bytes: released (0 or 1), a count, and its question.
# What else is on these IDs? Listen for two seconds.
seen = {}
end = time.time() + 2
while time.time() < end:
    message = bus.recv()
    if 0x290 <= message.arbitration_id < 0x3A0:
        seen.setdefault(message.arbitration_id, []).append(message.data.hex(" "))

for number, says in sorted(seen.items()):
    print(f"{number:03X}: {len(says)} times, the last was {says[-1]}")

# Then answer on the next ID up:
# bus.send(can.Message(arbitration_id=number + 1, data=[0x01, 0x23], is_extended_id=False))
"#;

pub struct ProgramsPlugin;

impl Plugin for ProgramsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Programs::default())
            .add_systems(Update, (send, autosave).in_set(FrameSet::Apply))
            .add_systems(Last, save_at_exit.run_if(on_message::<AppExit>));
    }
}

/// What a line of the output is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Line {
    /// The program printed it.
    Printed,
    /// What went wrong.
    Problem,
    /// The game says so.
    Note,
}

/// A program that was started, and on which bus.
struct Running {
    script: Script,
    car: crate::sim::world::CarId,
    bus: BusId,
    /// It has ended, but the last of what it sent is still to go.
    ended: bool,
}

#[derive(Resource, Default)]
pub struct Programs {
    /// The name of the program in the editor. Its file is called that too.
    pub name: String,
    pub text: String,
    /// What's in the file.
    saved: String,
    changed_at: Option<f32>,
    /// What was there before it was replaced by something else.
    pub previous: Option<String>,
    /// What the mission has to begin with.
    starter: String,
    running: Option<Running>,
    pub output: VecDeque<(Line, String)>,
    /// The last line of the output isn't finished.
    open_line: bool,
}

impl Programs {
    pub fn running(&self) -> bool {
        self.running.as_ref().is_some_and(|r| !r.ended)
    }

    /// The car and bus the running program is on.
    pub fn place(&self) -> Option<(crate::sim::world::CarId, BusId)> {
        self.running.as_ref().filter(|r| !r.ended).map(|r| (r.car, r.bus))
    }

    /// Runs what's in the editor on the bus being viewed, in place of what ran before.
    pub fn run(&mut self, latest: &Latest) {
        self.save();
        self.running = None;
        self.clear();
        let Some((car, bus)) = latest.viewed() else {
            return self.say(Line::Note, "There's no bus to run it on. Tap a car first.");
        };
        self.running = Some(Running { script: Script::start(&self.text, latest.car.now), car, bus, ended: false });
    }

    pub fn stop(&mut self) {
        if let Some(running) = &self.running {
            running.script.stop();
        }
    }

    pub fn clear(&mut self) {
        self.output.clear();
        self.open_line = false;
    }

    /// Another game has begun. Its clock and its cars have nothing to do with the last one's.
    pub fn abandon(&mut self) {
        if self.running.take().is_some_and(|r| !r.ended) {
            self.say(Line::Note, "Stopped, because the game it was for is over.");
        }
    }

    /// Hands the program what has happened since the last picture.
    pub fn feed(&mut self, now: SimTime, events: &[(crate::sim::world::CarId, BusEvent)], still_tapped: bool) {
        let Some(running) = &self.running else { return };
        if running.ended {
            if running.script.idle() {
                self.running = None;
            }
            return;
        }
        let (car, bus) = (running.car, running.bus);
        running.script.feed(now, events.iter().filter(|(id, e)| *id == car && e.bus == bus).map(|(_, e)| e));
        // In this order, or the last thing it said would be lost.
        let ending = running.script.ending();
        let output = running.script.take_output();
        match ending {
            None => self.print(&output),
            Some(Ending::Failed) => {
                // What it printed itself comes before its traceback.
                let at = ["Traceback (most recent call last):", "  File \"program.py\""]
                    .iter()
                    .filter_map(|start| output.rfind(start))
                    .min();
                let (printed, problem) = output.split_at(at.unwrap_or(0));
                self.print(printed);
                self.open_line = false;
                problem.lines().for_each(|l| self.say(Line::Problem, l));
            }
            Some(Ending::Finished) => {
                self.print(&output);
                self.say(Line::Note, "Finished.");
            }
            Some(Ending::Stopped) => {
                self.print(&output);
                self.say(Line::Note, "Stopped.");
            }
        }
        if let (Some(running), Some(_)) = (&mut self.running, ending) {
            running.ended = true;
        } else if !still_tapped {
            self.running = None;
            self.say(Line::Note, "Stopped, because the tap it was on is gone.");
        }
    }

    fn print(&mut self, text: &str) {
        for part in text.split_inclusive('\n') {
            let line = part.trim_end_matches('\n');
            if !self.open_line {
                self.say(Line::Printed, "");
            }
            self.open_line = !part.ends_with('\n');
            if let Some((_, last)) = self.output.back_mut() {
                let room = MAX_LINE.saturating_sub(last.len());
                last.extend(line.char_indices().take_while(|(i, _)| *i < room).map(|(_, c)| c));
            }
        }
    }

    fn say(&mut self, kind: Line, text: &str) {
        self.open_line = false;
        self.output.push_back((kind, text.to_owned()));
        if self.output.len() > MAX_LINES {
            self.output.pop_front();
        }
    }

    /// Opens the program for what's being played now.
    pub fn enter(&mut self, game: &Game) {
        self.save();
        self.abandon();
        self.clear();
        let usual = if game.heist { (HEIST, HEIST_STARTER) } else { (SANDBOX, STARTER) };
        self.name = game.active.as_ref().map_or(usual.0, |a| a.state.id.as_str()).to_owned();
        self.starter = game.mission().and_then(|m| m.script.clone()).unwrap_or_else(|| usual.1.into());
        self.text = self.read(&self.name).unwrap_or_else(|| self.starter.clone());
        self.saved.clone_from(&self.text);
        (self.previous, self.changed_at) = (None, None);
    }

    /// Puts something else into the editor. [`Self::previous`] has what was there.
    pub fn replace(&mut self, text: String) {
        if text != self.text {
            self.previous = Some(std::mem::replace(&mut self.text, text));
        }
    }

    pub fn start_over(&mut self) {
        self.replace(self.starter.clone());
    }

    /// The names of all other programs there are.
    pub fn others(&self) -> Vec<String> {
        let entries = folder().and_then(|f| fs::read_dir(f).ok()).into_iter().flatten().flatten();
        let mut names: Vec<String> = entries
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".py")?.to_owned()))
            .filter(|n| *n != self.name)
            .collect();
        names.sort();
        names
    }

    pub fn read(&self, name: &str) -> Option<String> {
        let bytes = fs::read(folder()?.join(format!("{name}.py"))).ok()?;
        // An editor on Windows may have been at it.
        Some(String::from_utf8_lossy(&bytes).replace("\r\n", "\n"))
    }

    fn save(&mut self) {
        self.changed_at = None;
        if self.text == self.saved || self.name.is_empty() {
            return;
        }
        let Some(folder) = folder() else { return };
        match write(&folder, &self.name, &self.text) {
            Ok(()) => self.saved.clone_from(&self.text),
            Err(e) => self.say(Line::Note, &format!("Your program couldn't be saved: {e}")),
        }
    }
}

/// Every program is a file of its own, for all saves: what you've written, you know.
pub fn folder() -> Option<PathBuf> {
    Some(store::dir()?.join("programs"))
}

/// All of it or nothing, like the saves.
fn write(folder: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let (path, temporary) = (folder.join(format!("{name}.py")), folder.join(format!("{name}.py.tmp")));
    fs::create_dir_all(folder)?;
    fs::write(&temporary, text)?;
    fs::rename(&temporary, &path).or_else(|e| match e.kind() {
        ErrorKind::NotFound => Err(e),
        _ => fs::remove_file(&temporary).and(Err(e)),
    })
}

/// Passes on what the program has sent.
fn send(sim: Res<Sim>, programs: Res<Programs>) {
    let Some(running) = &programs.running else { return };
    let frames = running.script.take_sent();
    if !frames.is_empty() {
        let command = TxCommand::Script(frames);
        sim.0.send(Command::Transmit { car: running.car, bus: running.bus, command });
    }
}

fn autosave(time: Res<Time<Real>>, mut programs: ResMut<Programs>) {
    let now = time.elapsed_secs();
    if programs.text == programs.saved {
        return;
    }
    let since = *programs.changed_at.get_or_insert(now);
    if now - since >= SAVE_AFTER {
        programs.save();
    }
}

fn save_at_exit(mut programs: ResMut<Programs>) {
    programs.save();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_comes_in_pieces() {
        let mut p = Programs::default();
        for piece in ["a", "b\nc", "\n\nd"] {
            p.print(piece);
        }
        let lines: Vec<&str> = p.output.iter().map(|(_, l)| l.as_str()).collect();
        assert_eq!(lines, ["ab", "c", "", "d"]);
        p.say(Line::Note, "x");
        p.print("e");
        assert_eq!(p.output.back().unwrap().1, "e");
        p.print(&"é\n".repeat(MAX_LINES + 5));
        p.print(&"é".repeat(MAX_LINE));
        assert!(p.output.len() == MAX_LINES && p.output.back().unwrap().1.len() <= MAX_LINE + 2);
    }

    #[test]
    fn a_replaced_program_can_be_had_back() {
        let mut p = Programs { text: "mine".into(), starter: "theirs".into(), ..Default::default() };
        p.start_over();
        assert_eq!((p.text.as_str(), p.previous.as_deref()), ("theirs", Some("mine")));
        p.start_over();
        assert_eq!(p.previous.as_deref(), Some("mine"), "nothing was replaced");
    }

    #[test]
    fn programs_are_files() {
        let folder = std::env::temp_dir().join(format!("hacars-programs-{}", std::process::id()));
        write(&folder, "x", "print(1)").unwrap();
        write(&folder, "x", "print(2)").unwrap();
        assert_eq!(fs::read_to_string(folder.join("x.py")).unwrap(), "print(2)");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "no temporary file stays");
        fs::remove_dir_all(folder).unwrap();
    }
}
