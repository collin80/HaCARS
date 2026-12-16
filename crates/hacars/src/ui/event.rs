//! What the game shows about the event that a team takes part in.

use bevy_egui::egui::{RichText, Ui};
use hacars_world::event::Phase;

use super::palette::warn;
use crate::sync::Latest;

/// On the title screen: which event this is, how long it goes on, and how others join.
pub(super) fn banner(ui: &mut Ui, latest: &Latest) {
    let Some(event) = &latest.event else { return };
    ui.heading(&event.name);
    ui.colored_label(warn(), phase(event.phase));
    ui.horizontal(|ui| {
        ui.label("Your team's code:");
        ui.monospace(RichText::new(&event.team_code).strong());
        if ui.small_button("Copy").clicked() {
            ui.ctx().copy_text(event.team_code.clone());
        }
    });
    ui.weak("Whoever has it plays in your team, and you need it to come back from another computer.");
    ui.add_space(8.0);
}

/// "ends in 1 h 20 min".
pub(super) fn phase(phase: Phase) -> String {
    match phase {
        Phase::Before(secs) => format!("begins in {}", span(secs)),
        Phase::Open(Some(secs)) => format!("ends in {}", span(secs)),
        Phase::Open(None) => "open".into(),
        Phase::Over => "over".into(),
    }
}

fn span(secs: u64) -> String {
    match secs {
        0..60 => format!("{secs} s"),
        60..3600 => format!("{} min", secs.div_ceil(60)),
        3600..172_800 => format!("{} h {} min", secs / 3600, secs % 3600 / 60),
        _ => format!("{} days", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_how_long() {
        assert_eq!([59, 61, 3540, 4800, 200_000].map(span), ["59 s", "2 min", "59 min", "1 h 20 min", "2 days"]);
    }
}
