//! What the game shows about the event that a team takes part in.

use bevy_egui::egui::{self, RichText, Ui};
use hacars_world::event::{ago, phase_text};

use super::palette::{good, warn};
use crate::game::Game;
use crate::sync::Latest;

/// On the title screen: which event this is, how long it goes on, and how others join.
pub(super) fn banner(ui: &mut Ui, game: &mut Game, latest: &Latest) {
    let Some(event) = &latest.event else { return };
    ui.heading(&event.name);
    ui.horizontal(|ui| {
        ui.colored_label(warn(), phase_text(event.phase));
        if ui.small_button("Leaderboard").clicked() {
            game.show_ranking = !game.show_ranking;
        }
    });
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

/// The leaderboard.
pub(super) fn window(ctx: &egui::Context, game: &mut Game, latest: &Latest) {
    let Some(event) = &latest.event else { return };
    egui::Window::new(format!("Leaderboard: {}", event.name))
        .id("ranking".into())
        .open(&mut game.show_ranking)
        .collapsible(false)
        .default_width(460.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.colored_label(warn(), phase_text(event.phase));
            ui.separator();
            let height = ctx.viewport_rect().height() * 0.6;
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                egui::Grid::new("ranking").striped(true).num_columns(5).spacing([18.0, 6.0]).show(ui, |ui| {
                    for title in ["", "Team", "Points", "Solved", "Last"] {
                        ui.weak(title);
                    }
                    ui.end_row();
                    for (i, rank) in latest.ranking.iter().enumerate() {
                        let ours = rank.name == event.player;
                        let text = |text: String| {
                            let text = RichText::new(text);
                            if ours { text.strong().color(good()) } else { text }
                        };
                        let place = if rank.points > 0 { (i + 1).to_string() } else { "-".into() };
                        ui.label(text(place));
                        ui.label(text(rank.name.clone()));
                        ui.label(text(rank.points.to_string()));
                        ui.label(text(rank.solved.to_string()));
                        ui.label(text(rank.reached.map(|t| ago(event.now, t)).unwrap_or_default()));
                        ui.end_row();
                    }
                });
            });
            ui.weak("With the same points, whoever had them first is ahead.");
        });
}
