//! Which keys are meant for the game ([`GameKeys`]), and the shortcuts for the time controls.
//!
//! | key | action |
//! |---|---|
//! | Space | pause / resume |
//! | `.` | step 10 ms (pauses first) |
//! | `[` / `]` | slower / faster |
//! | C | cycle camera (see `camera.rs`) |
//! | M | show or hide the minimap (see `ui/minimap.rs`) |

use bevy::input::InputSystems;
use bevy::prelude::*;
use bevy_egui::input::EguiWantsInput;

use hacars_world::link::{Command, TimeCommand};

use crate::game::Game;
use crate::sync::{FrameSet, Latest, Sim};

pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GameKeys>()
            .add_systems(PreUpdate, read_keys.after(InputSystems))
            .add_systems(Update, (keyboard, pause_for_menu).chain().in_set(FrameSet::Apply));
    }
}

/// The keyboard as the game should read it: without the keys pressed while Ctrl, Alt or Super was
/// held, because Ctrl+C copies and Alt+Tab changes windows. A key that was down before, such as
/// the throttle's, stays down.
#[derive(Resource, Default, Deref)]
pub struct GameKeys(ButtonInput<KeyCode>);

impl GameKeys {
    fn follow(&mut self, keys: &ButtonInput<KeyCode>) {
        const MODIFIERS: [KeyCode; 6] = [
            KeyCode::ControlLeft,
            KeyCode::ControlRight,
            KeyCode::AltLeft,
            KeyCode::AltRight,
            KeyCode::SuperLeft,
            KeyCode::SuperRight,
        ];
        self.0.clear();
        // In a slow frame the modifier can be up again already.
        if !keys.any_pressed(MODIFIERS) && !keys.any_just_released(MODIFIERS) {
            for key in keys.get_just_pressed() {
                self.0.press(*key);
            }
        }
        let up: Vec<KeyCode> = self.0.get_pressed().copied().filter(|k| !keys.pressed(*k)).collect();
        for key in up {
            self.0.release(key);
        }
    }
}

fn read_keys(keys: Res<ButtonInput<KeyCode>>, mut ours: ResMut<GameKeys>) {
    ours.follow(&keys);
}

/// Nothing moves behind the pause menu, unless teammates are playing. Afterwards it's as it was.
fn pause_for_menu(game: Res<Game>, latest: Res<Latest>, sim: Res<Sim>, mut before: Local<Option<bool>>) {
    if game.at_title {
        *before = None;
    } else if game.show_menu && before.is_none() && latest.teammates().next().is_none() && !game.heist {
        *before = Some(latest.control.paused);
        sim.0.send(Command::Time(TimeCommand::Pause(true)));
    } else if !game.show_menu
        && let Some(paused) = before.take()
    {
        sim.0.send(Command::Time(TimeCommand::Pause(paused)));
    }
}

fn keyboard(keys: Res<GameKeys>, egui: Res<EguiWantsInput>, game: Res<Game>, sim: Res<Sim>) {
    if egui.wants_keyboard_input() || game.at_title || game.show_menu || game.heist {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combinations_are_not_for_the_game() {
        for modifier in [KeyCode::ControlLeft, KeyCode::ControlRight, KeyCode::AltLeft, KeyCode::SuperLeft] {
            let (mut raw, mut ours) = (ButtonInput::default(), GameKeys::default());
            raw.press(modifier);
            ours.follow(&raw);
            raw.clear();
            raw.press(KeyCode::KeyC);
            ours.follow(&raw);
            assert!(!ours.just_pressed(KeyCode::KeyC), "{modifier:?}");

            // Nor does it begin to count when the modifier is let go first.
            raw.clear();
            raw.release(modifier);
            ours.follow(&raw);
            raw.clear();
            ours.follow(&raw);
            assert!(!ours.pressed(KeyCode::KeyC), "{modifier:?}");

            raw.release(KeyCode::KeyC);
            raw.clear();
            raw.press(KeyCode::KeyC);
            ours.follow(&raw);
            assert!(ours.just_pressed(KeyCode::KeyC), "{modifier:?}");
        }
    }

    #[test]
    fn a_held_key_stays_down_during_a_combination() {
        let (mut raw, mut ours) = (ButtonInput::default(), GameKeys::default());
        raw.press(KeyCode::ArrowUp);
        ours.follow(&raw);
        raw.clear();
        raw.press(KeyCode::ControlLeft);
        raw.press(KeyCode::KeyC);
        ours.follow(&raw);
        assert!(ours.pressed(KeyCode::ArrowUp) && !ours.pressed(KeyCode::KeyC));
        raw.clear();
        raw.release(KeyCode::ArrowUp);
        ours.follow(&raw);
        assert!(!ours.pressed(KeyCode::ArrowUp));
    }

    #[test]
    fn a_tap_within_one_frame_counts() {
        let (mut raw, mut ours) = (ButtonInput::default(), GameKeys::default());
        raw.press(KeyCode::KeyC);
        raw.release(KeyCode::KeyC);
        ours.follow(&raw);
        assert!(ours.just_pressed(KeyCode::KeyC) && !ours.pressed(KeyCode::KeyC));
    }
}
