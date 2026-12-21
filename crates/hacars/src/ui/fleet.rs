//! The world around the tap: the selected car's card, the tap switcher, and
//! the tap manager.
//!
//! Click any car in the 3-D view to select it. Its card says what it is and
//! where, and offers to tap its bus. Each tap keeps recording while you look
//! at another. Selecting a tapped car shows its bus in the tools, and the
//! switcher above them selects the car of the tap it shows, so the camera, the
//! console and "Take the wheel" agree on the car. A car with several buses gets
//! a second row, to pick the bus.

use std::collections::BTreeMap;

use bevy::prelude::*;
use bevy_egui::egui::{self, RichText, Ui};
use can_core::BusId;
use hacars_world::link::{Command, TapInfo, TapNote};

use super::{DIM, MINE, NORMAL, attacker, good, warn};
use crate::camera::Focus;
use crate::sim::world::{CarId, CarView, MAX_TAPS};
use crate::sync::Latest;

/// The player's names and notes for their taps. The session has the originals.
#[derive(Resource, Default)]
pub struct TapNotes {
    notes: BTreeMap<CarId, TapNote>,
    /// The one being typed in. It mustn't change under the player's fingers.
    editing: Option<CarId>,
    /// The tap that the player wants to remove, though a teammate is looking at it.
    removing: Option<CarId>,
    pub show_manager: bool,
}

impl TapNotes {
    /// Takes over what the session has.
    pub fn update(&mut self, mut notes: BTreeMap<CarId, TapNote>) {
        if let Some(id) = self.editing
            && let (Some(mine), Some(theirs)) = (self.notes.remove(&id), notes.get_mut(&id))
        {
            *theirs = mine;
        }
        self.notes = notes;
    }

    pub fn name(&self, id: CarId) -> String {
        self.notes.get(&id).map_or_else(|| "Tap".into(), |n| n.name.clone())
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// A button to remove a tap, which asks again if a teammate is looking at it.
    fn remove_button(&mut self, ui: &mut Ui, latest: &Latest, tap: CarId, locked: bool) -> Option<Command> {
        let viewers = latest.teammates().filter(|c| c.viewing == Some(tap)).map(|c| c.name.as_str());
        let viewers = viewers.collect::<Vec<_>>().join(", ");
        let sure = self.removing == Some(tap);
        let label = if sure && !viewers.is_empty() { "Remove it anyway" } else { "Remove tap" };
        let button = ui.add_enabled(!locked, egui::Button::new(label));
        let button = button.on_disabled_hover_text("This mission's tap stays on its car");
        if sure && !viewers.is_empty() {
            ui.colored_label(warn(), format!("{viewers} is looking at it."));
        }
        if !button.clicked() {
            return None;
        }
        if !viewers.is_empty() && !sure {
            self.removing = Some(tap);
            return None;
        }
        self.removing = None;
        Some(Command::Untap(tap))
    }
}

pub(super) fn describe(v: &CarView) -> String {
    let mut d = v.look.describe();
    if let Some(first) = d.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    d
}

/// The selected car's card, at `at` (under the HUD).
#[allow(clippy::too_many_arguments)]
pub fn selection_card(
    ctx: &egui::Context,
    view: egui::Rect,
    at: egui::Pos2,
    latest: &Latest,
    focus: &mut Focus,
    notes: &mut TapNotes,
    can_tap: bool,
    commands: &mut Vec<Command>,
) {
    let Some(car) = focus.selected.and_then(|id| latest.view(id)) else { return };
    egui::Area::new("selected".into()).fixed_pos(at).constrain_to(view).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_max_width(300.0);
            ui.horizontal(|ui| {
                ui.weak("Selected");
                ui.label(RichText::new(describe(car)).strong());
                ui.monospace(&car.plate);
                if ui.small_button("×").on_hover_text("Deselect (Esc)").clicked() {
                    focus.selected = None;
                }
            });
            ui.label(format!("{} · {:.0} km/h", car.place, car.speed_kph));
            let target = latest.heist.as_ref().and_then(|h| h.targets.iter().find(|t| t.car == car.id));
            if let Some(t) = target {
                ui.label(format!("{} lockout, {} points", super::heist::lock_name(t.kind), t.points));
            }
            let tapped = latest.taps.iter().find(|t| t.id == car.id && !t.anonymous);
            match tapped {
                Some(tap) => {
                    let viewing = latest.active == Some(car.id);
                    ui.horizontal(|ui| {
                        ui.colored_label(good(), format!("Tapped: {}", notes.name(car.id)));
                        if viewing {
                            ui.weak("(in the console)");
                        } else if ui.button("View its bus").clicked() {
                            commands.push(Command::View(car.id));
                        }
                        if !tap.locked {
                            commands.extend(notes.remove_button(ui, latest, car.id, false));
                        }
                    });
                }
                None => {
                    let full = latest.taps.len() >= MAX_TAPS;
                    let button = ui.add_enabled(can_tap && !full, egui::Button::new("Tap its bus"));
                    let button = if !can_tap {
                        button.on_disabled_hover_text(
                            "This mission's tap stays on your car. The sandbox lets you tap any car.",
                        )
                    } else if full {
                        button.on_disabled_hover_text(format!("All {MAX_TAPS} taps are in use. Remove one first."))
                    } else {
                        button.on_hover_text("Splice into this car's CAN bus and watch it in the console")
                    };
                    if button.clicked() {
                        commands.push(Command::Tap(car.id));
                    }
                    // Its traffic isn't in the console, and it can't be driven.
                    if let Some(shown) = latest.active {
                        ui.colored_label(DIM, format!("Not tapped. The console shows {}.", notes.name(shown)));
                    }
                }
            }
        });
    });
}

/// The row of taps above the tools: click one to show its bus, and select its car.
pub fn tap_switcher(
    ui: &mut Ui,
    latest: &Latest,
    focus: &mut Focus,
    notes: &mut TapNotes,
    commands: &mut Vec<Command>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Taps:");
        for tap in &latest.taps {
            let Some(car) = latest.view(tap.id) else { continue };
            let active = latest.active == Some(tap.id);
            let text = RichText::new(notes.name(tap.id)).color(if active { MINE } else { NORMAL });
            let whose = if tap.anonymous {
                "On one of the five sedans. Which one?".into()
            } else {
                format!("{} {} on {}", describe(car), car.plate, car.place)
            };
            let r = ui
                .selectable_label(active, text)
                .on_hover_text(format!("{whose}\nClick to show this bus in the tools and select the car"));
            if r.clicked() {
                show(tap, active, latest.heist.is_some(), focus, commands);
            }
        }
        if ui.small_button("Manage…").on_hover_text("Rename, annotate and remove taps").clicked() {
            notes.show_manager = !notes.show_manager;
        }
    });
    let car = &latest.car;
    if car.buses.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.label("Bus:").on_hover_text(format!(
                "This {} has {} buses, joined by a gateway that forwards only some messages, one way.",
                car.model,
                car.buses.len()
            ));
            for (i, bus) in car.buses.iter().enumerate() {
                let id = BusId(i as u8);
                let active = car.bus == id;
                let text = RichText::new(&bus.name).color(if active { MINE } else { NORMAL });
                let r = ui.add_enabled(bus.reachable, egui::Button::selectable(active, text));
                let r = r.on_disabled_hover_text("Your tap doesn't reach this bus").on_hover_text(format!(
                    "{}\nClick to show this bus in the tools. Transmit sends on the bus shown.",
                    match bus.fd_bitrate {
                        Some(fast) => format!("CAN FD, {} kbit/s, data at {}", bus.bitrate / 1000, fast / 1000),
                        None => format!("{} kbit/s", bus.bitrate / 1000),
                    }
                ));
                if r.clicked() && !active {
                    commands.push(Command::ViewBus(id));
                }
                if bus.sending && !active {
                    ui.colored_label(attacker(), "sending").on_hover_text("You're still transmitting on this bus");
                }
            }
        });
    }
}

/// Shows a tap's bus in the tools and selects its car, unless the player isn't to know
/// which car it's on, or `drives_on` in another one and has to see the road.
fn show(tap: &TapInfo, active: bool, drives_on: bool, focus: &mut Focus, commands: &mut Vec<Command>) {
    if !active {
        commands.push(Command::View(tap.id));
    }
    if !tap.anonymous && !drives_on {
        focus.selected = Some(tap.id);
    }
}

/// The tap manager window.
pub fn tap_manager(
    ctx: &egui::Context,
    latest: &Latest,
    focus: &mut Focus,
    notes: &mut TapNotes,
    can_tap: bool,
    commands: &mut Vec<Command>,
) {
    let mut open = notes.show_manager;
    let mut editing = None;
    egui::Window::new("Taps").open(&mut open).default_width(420.0).show(ctx, |ui| {
        let more = if can_tap { " Click a car in the world to tap another." } else { "" };
        ui.label(format!("{} of {MAX_TAPS} taps in use.{more}", latest.taps.len()));
        ui.separator();
        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
            for tap in &latest.taps {
                let Some(car) = latest.view(tap.id) else { continue };
                let Some(mut note) = notes.notes.get(&tap.id).cloned() else { continue };
                let mut edits = Vec::new();
                let active = latest.active == Some(tap.id);
                ui.horizontal(|ui| {
                    edits.push(ui.add(egui::TextEdit::singleline(&mut note.name).desired_width(90.0)));
                    if tap.anonymous {
                        ui.weak("some sedan");
                    } else {
                        ui.label(describe(car));
                        ui.monospace(&car.plate);
                    }
                    if active {
                        ui.colored_label(MINE, "viewing");
                    }
                    for mate in latest.teammates().filter(|c| c.viewing == Some(tap.id)) {
                        ui.colored_label(DIM, format!("{} is viewing", mate.name));
                    }
                });
                if !tap.anonymous {
                    ui.colored_label(DIM, format!("{} · {:.0} km/h", car.place, car.speed_kph));
                }
                ui.horizontal(|ui| {
                    edits.push(
                        ui.add(
                            egui::TextEdit::singleline(&mut note.note)
                                .hint_text("notes…")
                                .desired_width((ui.available_width() - 210.0).max(60.0)),
                        ),
                    );
                    if edits.iter().any(|e| e.changed()) {
                        notes.notes.insert(tap.id, note.clone());
                        commands.push(Command::NoteTap(tap.id, note.clone()));
                    }
                    if edits.iter().any(|e| e.has_focus()) {
                        editing = Some(tap.id);
                    }
                    let view = ui.button("View").on_hover_text(if tap.anonymous {
                        "Show this bus in the tools"
                    } else {
                        "Show this bus in the tools and point the camera at its car"
                    });
                    if view.clicked() {
                        show(tap, active, latest.heist.is_some(), focus, commands);
                    }
                    commands.extend(notes.remove_button(ui, latest, tap.id, tap.locked));
                });
                ui.separator();
            }
        });
    });
    notes.show_manager = open;
    notes.editing = editing;
}
