//! The driver's seat: controls for parked missions, over the 3-D view.

use bevy_egui::egui::{self, RichText, Vec2};
use vehicle_sim::{GearSelector, TurnStalk};

use hacars_world::link::Command;

use crate::game::DriverSeat;
use crate::sync::Latest;

/// Draws the controls in the bottom-left corner of `view` (the 3-D view).
pub(super) fn driver_seat(
    ctx: &egui::Context,
    view: egui::Rect,
    latest: &Latest,
    seat: &mut DriverSeat,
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
                    let driving = latest.seat.as_ref().and_then(|s| s.driver) == Some(latest.you);
                    if let Some(mate) = latest.other_driver() {
                        ui.label(format!("{} is driving", mate.name));
                    } else if driving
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
                let input = &mut seat.input;
                ui.horizontal(|ui| {
                    let brake = ui
                        .add(egui::Button::new("Brake").min_size(Vec2::new(70.0, 30.0)))
                        .on_hover_text("Hold (or hold the Down arrow)");
                    seat.ui_brake = brake.is_pointer_button_down_on();
                    let throttle = ui
                        .add(egui::Button::new("Throttle").min_size(Vec2::new(70.0, 30.0)))
                        .on_hover_text("Hold (or hold the Up arrow)");
                    seat.ui_throttle = throttle.is_pointer_button_down_on();
                    ui.label(format!("brake {:3.0}%  throttle {:3.0}%", input.brake * 100.0, input.throttle * 100.0));
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Steering");
                    ui.add(egui::Slider::new(&mut input.steering_deg, 540.0..=-540.0).suffix("°").text("(Left/Right)"));
                    if ui.small_button("Centre").clicked() {
                        input.steering_deg = 0.0;
                    }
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
                });
                ui.horizontal(|ui| {
                    ui.label("Indicator");
                    ui.selectable_value(&mut input.turn_stalk, TurnStalk::Left, "Left (Q)");
                    ui.selectable_value(&mut input.turn_stalk, TurnStalk::Off, "Off");
                    ui.selectable_value(&mut input.turn_stalk, TurnStalk::Right, "Right (E)");
                    ui.toggle_value(&mut input.hazard_switch, "Hazards (Z)");
                });
                if latest.car.speed_kph > 0.5 {
                    ui.small("You're rolling! Brake, then select P.");
                }
            });
        });
}
