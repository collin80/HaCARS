//! Keyboard shortcuts for the time controls.
//!
//! | key | action |
//! |---|---|
//! | Space | pause / resume |
//! | `.` | step 10 ms (pauses first) |
//! | `[` / `]` | slower / faster |
//! | C | cycle camera (see `camera.rs`) |

use bevy::prelude::*;
use bevy_egui::input::EguiWantsInput;

use crate::game::Game;
use crate::sim::runner::SimControl;
use crate::sync::{FrameSet, Latest, Sim};

/// Milliseconds advanced by one press of the step key.
pub const STEP_MS: u32 = 10;

pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (keyboard, pause_for_menu).chain().in_set(FrameSet::Apply));
    }
}

/// A change to the time controls, from a key press or a UI button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimeCommand {
    TogglePause,
    Step,
    Faster,
    Slower,
    SetSpeed(f64),
    SetRealtimeLock(bool),
}

pub fn apply(control: &mut SimControl, command: TimeCommand) {
    match command {
        TimeCommand::TogglePause => control.paused = !control.paused,
        TimeCommand::Step => {
            control.paused = true;
            control.pending_steps += STEP_MS;
        }
        TimeCommand::Faster => control.faster(),
        TimeCommand::Slower => control.slower(),
        TimeCommand::SetSpeed(s) => control.speed = s,
        TimeCommand::SetRealtimeLock(on) => control.realtime_lock = on,
    }
}

/// Nothing moves behind the pause menu. Afterwards it's as it was.
fn pause_for_menu(game: Res<Game>, latest: Res<Latest>, sim: Res<Sim>, mut before: Local<Option<bool>>) {
    if game.at_title {
        *before = None;
    } else if game.show_menu && before.is_none() {
        *before = Some(latest.control.paused);
        sim.0.lock().control.paused = true;
    } else if !game.show_menu
        && let Some(paused) = before.take()
    {
        sim.0.lock().control.paused = paused;
    }
}

fn keyboard(keys: Res<ButtonInput<KeyCode>>, egui: Res<EguiWantsInput>, game: Res<Game>, sim: Res<Sim>) {
    if egui.wants_keyboard_input() || game.at_title || game.show_menu {
        return; // typing in a text box, or nothing to control
    }
    let commands = [
        (KeyCode::Space, TimeCommand::TogglePause),
        (KeyCode::Period, TimeCommand::Step),
        (KeyCode::BracketRight, TimeCommand::Faster),
        (KeyCode::BracketLeft, TimeCommand::Slower),
    ];
    let pressed: Vec<TimeCommand> =
        commands.iter().filter(|(key, _)| keys.just_pressed(*key)).map(|&(_, c)| c).collect();
    if !pressed.is_empty() {
        let mut g = sim.0.lock();
        for c in pressed {
            apply(&mut g.control, c);
        }
    }
}
