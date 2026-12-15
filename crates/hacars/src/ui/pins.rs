//! The name of each tap, written in the cone over its car.

use bevy::prelude::*;
use bevy::transform::helper::TransformHelper;
use bevy_egui::EguiContexts;
use bevy_egui::egui::{self, Align2, Color32, FontId, LayerId, Order, Pos2};

use super::fleet::TapNotes;
use crate::camera::MainCamera;
use crate::car_view::TapPin;
use crate::game::Game;

/// The smallest and largest text, in screen pixels: far cones get a label bigger than
/// themselves, so it can still be read.
const TEXT_PX: (f32, f32) = (12.0, 40.0);

pub(super) fn draw(
    mut contexts: EguiContexts,
    game: Res<Game>,
    notes: Res<TapNotes>,
    camera: Single<(Entity, &Camera), With<MainCamera>>,
    pins: Query<(Entity, &TapPin, &ViewVisibility)>,
    // The egui pass may run before transforms are propagated: without this, the
    // labels would trail their cones by a frame, and a whole view after a cut.
    places: TransformHelper,
) -> Result {
    if game.at_title {
        return Ok(());
    }
    let ctx = contexts.ctx_mut()?.clone();
    let (eye, camera) = *camera;
    let eye = places.compute_global_transform(eye)?;
    let Some(view) = camera.logical_viewport_rect() else { return Ok(()) };
    let zoom = ctx.zoom_factor();
    // `world_to_viewport` counts from the window's corner, as egui does.
    let to_egui = |p: Vec2| Pos2::new(p.x / zoom, p.y / zoom);
    let clip = egui::Rect::from_min_max(to_egui(view.min), to_egui(view.max));
    let painter = ctx.layer_painter(LayerId::new(Order::Background, egui::Id::new("tap pins"))).with_clip_rect(clip);
    let right = eye.right().as_vec3();
    let mut labels: Vec<_> = pins
        .iter()
        .filter(|(_, _, seen)| seen.get())
        .filter_map(|(entity, pin, _)| {
            let at = places.compute_global_transform(entity).ok()?;
            // The cone stands on its point, so its wide part is near the top.
            let centre = at.translation() + Vec3::Y * pin.height * 0.3;
            let wide = pin.radius * 0.8;
            let middle = camera.world_to_viewport(&eye, centre).ok()?;
            let edge = camera.world_to_viewport(&eye, centre + right * wide).ok()?;
            let distance = eye.translation().distance(centre);
            Some((distance, pin.car, middle, middle.distance(edge)))
        })
        .collect();
    // From above, a car has both its pin and its beacon: name only the bigger.
    labels.sort_by(|a, b| a.1.cmp(&b.1).then(b.3.total_cmp(&a.3)));
    labels.dedup_by_key(|l| l.1);
    // The nearest last, so it's on top.
    labels.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (_, car, middle, radius) in labels {
        let name = notes.name(car);
        let text = name.strip_prefix("Tap ").unwrap_or(&name);
        let px = (radius * 1.3).clamp(TEXT_PX.0, TEXT_PX.1);
        let font = FontId::proportional(px / zoom);
        let at = to_egui(middle);
        // A rim the colour of the cone, so the text reads over the city as well.
        let rim = Color32::from_rgb(60, 220, 255);
        let step = (px / 14.0).max(1.0) / zoom;
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
            painter.text(at + egui::vec2(dx * step, dy * step), Align2::CENTER_CENTER, text, font.clone(), rim);
        }
        painter.text(at, Align2::CENTER_CENTER, text, font, Color32::from_rgb(5, 25, 40));
    }
    Ok(())
}
