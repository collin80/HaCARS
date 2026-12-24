//! The settings window.

use bevy_egui::egui::{self, Grid, RichText, Slider};

use super::UiState;
use super::palette::{DIM, bad};
use crate::game::Game;
use crate::mission::data::TimeOfDay;
use crate::settings::{FRAME_LIMITS, Quality, Settings, TEXT_SCALES};
use crate::weather::Weather;

/// What the window remembers while it's open.
#[derive(Default)]
pub struct SettingsDraft {
    pub open: bool,
    /// The player has pressed "Reset progress" and hasn't decided yet.
    resetting: bool,
    reset_signals: bool,
    /// There are changes that aren't in the file yet.
    unsaved: bool,
}

/// Draws the window and returns the settings as they are now.
pub(super) fn settings_window(
    ctx: &egui::Context,
    game: &mut Game,
    state: &mut UiState,
    settings: &Settings,
) -> Settings {
    let draft = &mut state.settings;
    let mut s = settings.clone();
    let mut open = draft.open;
    egui::Window::new("Settings")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(ctx.viewport_rect().height() * 0.75).show(ui, |ui| {
                Grid::new("settings").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                    ui.label("Text size");
                    ui.horizontal(|ui| {
                        for scale in TEXT_SCALES {
                            ui.selectable_value(&mut s.text_scale, scale, format!("{:.0}%", scale * 100.0));
                        }
                    });
                    ui.end_row();

                    ui.label("Graphics");
                    ui.horizontal(|ui| {
                        for quality in Quality::ALL {
                            ui.selectable_value(&mut s.quality, quality, quality.label());
                        }
                        ui.weak("shadows and smooth edges; High adds detail, Ultra reflections");
                    });
                    ui.end_row();

                    ui.label("Frame rate");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut s.frame_limit, None, "Display")
                            .on_hover_text("As many pictures per second as your display shows, and never more");
                        for limit in FRAME_LIMITS {
                            ui.selectable_value(&mut s.frame_limit, Some(limit), limit.to_string());
                        }
                        ui.weak("at most; less is cooler, quieter and saves battery");
                    });
                    ui.end_row();

                    for (label, level) in
                        [("Volume", &mut s.volume), ("Title music", &mut s.music), ("Game music", &mut s.game_music)]
                    {
                        ui.label(label);
                        ui.horizontal(|ui| {
                            let mut percent = *level * 100.0;
                            if ui.add(Slider::new(&mut percent, 0.0..=100.0).integer().suffix("%")).changed() {
                                *level = percent / 100.0;
                            }
                            if *level == 0.0 {
                                ui.weak("off");
                            }
                        });
                        ui.end_row();
                    }

                    ui.label("Colours");
                    ui.checkbox(&mut s.colour_blind, "Colour-blind friendly")
                        .on_hover_text("Blue, yellow and orange instead of green, amber and red");
                    ui.end_row();

                    ui.label("Minimap");
                    ui.checkbox(&mut s.minimap, "Show it over the city (M)");
                    ui.end_row();

                    ui.label("Weather");
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut s.weather, None, "Changing")
                            .on_hover_text("Another one each time you start something. It's only for the eye.");
                        for weather in Weather::ALL {
                            ui.selectable_value(&mut s.weather, Some(weather), weather.label());
                        }
                    });
                    ui.end_row();

                    ui.label("Sandbox time");
                    ui.horizontal(|ui| {
                        for time in TimeOfDay::ALL {
                            ui.selectable_value(&mut s.time, time, time.label());
                        }
                        ui.weak("missions have their own");
                    });
                    ui.end_row();
                });
                if game.at_title || game.sandbox() || game.challenge() || game.online.on {
                    return; // there's no campaign to reset, or it's the team's
                }
                ui.separator();
                if !draft.resetting {
                    if ui.button("Reset progress…").clicked() {
                        (draft.resetting, draft.reset_signals) = (true, false);
                    }
                    return;
                }
                let done = game.progress.completed.len();
                ui.label(RichText::new(format!("Start the campaign over? {done} finished missions are forgotten.")));
                ui.checkbox(
                    &mut draft.reset_signals,
                    format!("Also delete my {} saved signals", game.progress.signals.len()),
                );
                ui.colored_label(DIM, "The other makes of car stay the same. A backup of your save is kept.");
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Reset progress").color(bad())).clicked() {
                        game.reset_progress(draft.reset_signals);
                        draft.resetting = false;
                    }
                    if ui.button("Cancel").clicked() {
                        draft.resetting = false;
                    }
                });
            });
        });
    if !open {
        draft.resetting = false;
    }
    draft.open = open;
    draft.unsaved |= s != *settings;
    // Not while a number is being dragged.
    if draft.unsaved && !ctx.input(|i| i.pointer.any_down()) {
        draft.unsaved = false;
        if let Err(e) = s.save() {
            game.notice = Some(format!("Couldn't save your settings: {e}"));
        }
    }
    s
}
