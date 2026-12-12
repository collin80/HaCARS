//! The settings window.

use bevy_egui::egui::{self, DragValue, Grid, RichText, Slider};

use super::UiState;
use super::palette::{DIM, bad};
use crate::game::{Game, Start};
use crate::mission::data::TimeOfDay;
use crate::settings::{Quality, Settings, TEXT_SCALES};
use crate::sim::scenario::MissionCar;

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
                        ui.weak("shadows and smooth edges");
                    });
                    ui.end_row();

                    ui.label("Volume");
                    ui.horizontal(|ui| {
                        let mut percent = s.volume * 100.0;
                        if ui.add(Slider::new(&mut percent, 0.0..=100.0).integer().suffix("%")).changed() {
                            s.volume = percent / 100.0;
                        }
                        if s.volume == 0.0 {
                            ui.weak("off");
                        }
                    });
                    ui.end_row();

                    ui.label("Colours");
                    ui.checkbox(&mut s.colour_blind, "Colour-blind friendly")
                        .on_hover_text("Blue, yellow and orange instead of green, amber and red");
                    ui.end_row();

                    ui.label("Free-play car");
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            for (car, label) in [
                                (MissionCar::Sparrow, "Sparrow (one bus)"),
                                (MissionCar::Merlin, "Merlin (three buses)"),
                                (MissionCar::Lanner, "Lanner (CAN FD)"),
                            ] {
                                if ui.selectable_value(&mut game.next_car, car, label).clicked() {
                                    s.car = car;
                                }
                            }
                        });
                        if !game.free_play() {
                            ui.weak("For the next time you start free play.");
                        } else if game.next_car != game.car && ui.button("Restart free play in it").clicked() {
                            game.pending = Some(Start::FreePlay);
                        }
                    });
                    ui.end_row();

                    ui.label("Free-play time");
                    ui.horizontal(|ui| {
                        for time in TimeOfDay::ALL {
                            ui.selectable_value(&mut s.time, time, time.label());
                        }
                        ui.weak("missions have their own");
                    });
                    ui.end_row();

                    ui.label("City");
                    ui.vertical(|ui| {
                        ui.add(DragValue::new(&mut s.city).speed(0.1))
                            .on_hover_text("Every number is another city. Missions happen there too.");
                        if s.city != game.city {
                            ui.weak(format!("You're in city {}. Restart the game to move.", game.city));
                        }
                    });
                    ui.end_row();
                });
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
