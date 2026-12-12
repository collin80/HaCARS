//! The console's colours. Those that carry a meaning come in two sets.

use std::sync::atomic::{AtomicBool, Ordering};

use bevy_egui::egui::Color32;

pub const DIM: Color32 = Color32::from_gray(110);
pub const NORMAL: Color32 = Color32::from_gray(215);
pub const HOT: Color32 = Color32::from_rgb(255, 225, 60);
pub const WARM: Color32 = Color32::from_rgb(255, 150, 40);
pub const EXTERNAL: Color32 = Color32::from_rgb(90, 210, 255);
/// The player's own signal, wherever it's drawn.
pub const MINE: Color32 = Color32::from_rgb(120, 200, 255);

/// Whether the player asked for the colour-blind set. `draw_ui` sets it from the settings.
static COLOUR_BLIND: AtomicBool = AtomicBool::new(false);

pub fn use_colour_blind(on: bool) {
    COLOUR_BLIND.store(on, Ordering::Relaxed);
}

/// The second set was picked by simulating red-, green- and blue-blind sight: there,
/// the first set's green and amber look nearly alike.
fn pick(usual: [u8; 3], colour_blind: [u8; 3]) -> Color32 {
    let [r, g, b] = if COLOUR_BLIND.load(Ordering::Relaxed) { colour_blind } else { usual };
    Color32::from_rgb(r, g, b)
}

pub fn good() -> Color32 {
    pick([110, 220, 120], [80, 160, 255])
}

pub fn warn() -> Color32 {
    pick([240, 190, 70], [245, 215, 60])
}

pub fn bad() -> Color32 {
    pick([240, 110, 100], [230, 95, 20])
}

/// Frames the player sends.
pub fn attacker() -> Color32 {
    pick([255, 110, 200], [220, 120, 200])
}
