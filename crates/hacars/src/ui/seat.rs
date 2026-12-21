//! The driver's seat: controls for parked missions, over the 3-D view.

use bevy_egui::egui::{self, RichText, Vec2};
use vehicle_sim::{GearSelector, TurnStalk};

use hacars_world::link::Command;

use super::{DIM, good, warn};
use crate::camera::Focus;
use crate::game::DriverSeat;
use crate::sync::Latest;

/// A button to hold down. One that only senses clicks lets go after 0.8 s, or when the mouse
/// moves a little, because it can't be a click any more.
fn pedal(text: &str) -> egui::Button<'_> {
    egui::Button::new(text).sense(egui::Sense::click_and_drag())
}

/// In the sandbox, in the same corner: a button to drive the car on camera, which is
/// the selected one or else the one in the console. Only a tapped car can be driven.
pub(super) fn take_the_wheel(
    ctx: &egui::Context,
    view: egui::Rect,
    latest: &Latest,
    focus: &mut Focus,
    commands: &mut Vec<Command>,
) {
    let Some(car) = focus.target(latest).and_then(|id| latest.view(id)) else { return };
    let tapped = latest.known_tap(car.id);
    egui::Area::new("wheel".into())
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(view.left_bottom() + egui::vec2(10.0, -10.0))
        .constrain_to(view)
        .show(ctx, |ui| {
            let why_not = match latest.other_driver() {
                Some(mate) => Some(format!("{} is driving already", mate.name)),
                None if !tapped => Some("You can only drive a car whose bus you've tapped".to_string()),
                None => None,
            };
            ui.horizontal(|ui| {
                let button = egui::Button::new("Take the wheel").min_size(Vec2::new(120.0, 30.0));
                let response = ui
                    .add_enabled(why_not.is_none(), button)
                    .on_hover_text(format!("Drive the {} yourself instead of the autopilot", car.look.describe()))
                    .on_disabled_hover_text(why_not.unwrap_or_default());
                if response.clicked() {
                    commands.push(Command::TakeWheel(car.id));
                    // Keep the camera on it, whatever the console shows next.
                    focus.selected = Some(car.id);
                }
                if !tapped {
                    ui.colored_label(DIM, "Tap this car to drive it");
                }
            });
        });
}

/// Draws the controls in the bottom-left corner of `view` (the 3-D view).
pub(super) fn driver_seat(
    ctx: &egui::Context,
    view: egui::Rect,
    latest: &Latest,
    seat: &mut DriverSeat,
    sandbox: bool,
    lockout: bool,
    commands: &mut Vec<Command>,
) {
    egui::Area::new("seat".into())
        .pivot(egui::Align2::LEFT_BOTTOM)
        .fixed_pos(view.left_bottom() + egui::vec2(10.0, -10.0))
        .constrain_to(view)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(view.width() - 40.0);
                ui.spacing_mut().slider_width = (view.width() - 280.0).clamp(60.0, 200.0);
                ui.horizontal(|ui| {
                    ui.strong("Driver's seat");
                    if let Some(mate) = latest.other_driver() {
                        ui.label(format!("{} is driving", mate.name));
                    } else if sandbox {
                        let button = ui.small_button("Leave it").on_hover_text("Let the autopilot drive on");
                        if button.clicked() {
                            seat.leave();
                            commands.push(Command::LeaveSeat);
                        }
                    } else if latest.heist.is_some() {
                        ui.weak("(the car you sit in)");
                    } else if latest.driving()
                        && latest.teammates().next().is_some()
                        && ui.small_button("Leave it").on_hover_text("Let a teammate drive").clicked()
                    {
                        seat.leave();
                        commands.push(Command::LeaveSeat);
                    }
                });
                if latest.other_driver().is_some() {
                    ui.disable();
                }
                if lockout {
                    ui.horizontal(|ui| {
                        let start = ui
                            .add(pedal("Start (T)").min_size(Vec2::new(70.0, 30.0)))
                            .on_hover_text("Press (or press T) to start the engine, if the lockout lets you");
                        seat.ui_start = start.is_pointer_button_down_on();
                        if latest.hands().is_some_and(|h| h.engine_on) {
                            ui.colored_label(good(), "The engine is running");
                        } else {
                            ui.colored_label(warn(), "The engine is off");
                        }
                    });
                }
                let input = &mut seat.input;
                ui.horizontal(|ui| {
                    let brake = ui
                        .add(pedal("Brake (Down)").min_size(Vec2::new(70.0, 30.0)))
                        .on_hover_text(
                            "Hold (or hold the Down arrow) to brake as hard as you can without locking the wheels. \
                             Hold Shift as well to stamp on it.",
                        );
                    seat.ui_brake = brake.is_pointer_button_down_on();
                    let throttle = ui
                        .add(pedal("Throttle (Up)").min_size(Vec2::new(70.0, 30.0)))
                        .on_hover_text("Hold (or hold the Up arrow)");
                    seat.ui_throttle = throttle.is_pointer_button_down_on();
                    ui.label(format!("brake {:3.0}%  throttle {:3.0}%", input.brake * 100.0, input.throttle * 100.0));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Steering");
                    // While the car steers, the slider shows what it does.
                    let shown = latest.hands().filter(|_| !input.steers).map(|h| h.steering_deg);
                    let mut deg = shown.unwrap_or(input.steering_deg).round();
                    let slider = egui::Slider::new(&mut deg, 540.0..=-540.0).suffix("°").text("(Left/Right)");
                    if ui.add(slider).changed() {
                        (input.steering_deg, input.steers, seat.by_keys) = (deg, true, false);
                    }
                    if ui.small_button("Centre").clicked() {
                        (input.steering_deg, input.steers, seat.by_keys) = (0.0, true, false);
                    }
                    let mut keeps = !input.steers;
                    ui.toggle_value(&mut keeps, "Keep lane (K)")
                        .on_hover_text("The car follows its lane by itself until you turn the wheel");
                    input.steers = !keeps;
                });
                ui.horizontal(|ui| {
                    ui.label("Gear");
                    for (sel, name) in [
                        (GearSelector::Park, "P"),
                        (GearSelector::Reverse, "R"),
                        (GearSelector::Neutral, "N"),
                        (GearSelector::Drive, "D"),
                    ] {
                        ui.selectable_value(&mut input.selector, sel, RichText::new(name).monospace().strong());
                    }
                    ui.separator();
                    ui.toggle_value(&mut input.headlight_switch, "Headlights (H)");
                    let horn = ui.add(pedal("Horn (B)")).on_hover_text("Hold (or hold B)");
                    seat.ui_horn = horn.is_pointer_button_down_on();
                });
                ui.horizontal(|ui| {
                    ui.label("Indicator");
                    ui.selectable_value(&mut input.turn_stalk, TurnStalk::Left, "Left (Q)");
                    ui.selectable_value(&mut input.turn_stalk, TurnStalk::Off, "Off");
                    ui.selectable_value(&mut input.turn_stalk, TurnStalk::Right, "Right (E)");
                    ui.toggle_value(&mut input.hazard_switch, "Hazards (Z)");
                });
                // (Always there in the sandbox, so that the buttons stay under the mouse.)
                let sandbox = sandbox || latest.heist.is_some();
                if sandbox || latest.car.speed_kph > 0.5 {
                    ui.small(if sandbox && input.steers {
                        "You steer, on the road or off it. K has the car find its lane again, or puts it back on the road."
                    } else if sandbox {
                        "The car keeps to its lane until you steer. Others brake for you, and if you hit them, you push them."
                    } else {
                        "You're rolling! Brake, then select P."
                    });
                }
            });
        });
}
