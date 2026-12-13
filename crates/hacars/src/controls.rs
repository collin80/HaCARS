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

use hacars_world::link::{Command, TimeCommand};

use crate::game::Game;
use crate::sync::{FrameSet, Latest, Sim};

pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, (keyboard, pause_for_menu).chain().in_set(FrameSet::Apply));
    }
}

/// Nothing moves behind the pause menu, unless teammates are playing. Afterwards it's as it was.
fn pause_for_menu(game: Res<Game>, latest: Res<Latest>, sim: Res<Sim>, mut before: Local<Option<bool>>) {
    if game.at_title {
        *before = None;
    } else if game.show_menu && before.is_none() && latest.teammates().next().is_none() {
        *before = Some(latest.control.paused);
        sim.0.send(Command::Time(TimeCommand::Pause(true)));
    } else if !game.show_menu
        && let Some(paused) = before.take()
    {
        sim.0.send(Command::Time(TimeCommand::Pause(paused)));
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
    for (_, command) in commands.into_iter().filter(|(key, _)| keys.just_pressed(*key)) {
        sim.0.send(Command::Time(command));
    }
}
