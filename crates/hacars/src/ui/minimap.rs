//! The minimap: the streets around the car on camera, over the top right of the 3-D view.
//!
//! North is up, as in the overview camera. It's only painted, so the mouse works on the city
//! behind it. It shows the car on camera and the cars with a pin, and no others: which car
//! an anonymous tap is on, or which one gets away, is for the player to find out.

use bevy::prelude::*;
use bevy_egui::EguiContexts;
use bevy_egui::egui::epaint::TextShape;
use bevy_egui::egui::{self, Align2, Color32, FontId, LayerId, Order, Pos2, Shape, Stroke};

use super::fleet::TapNotes;
use crate::camera::{CameraMode, CameraRig, Focus, MainCamera};
use crate::controls::GameKeys;
use crate::game::Game;
use crate::settings::Settings;
use crate::sim::roads::{LANE_WIDTH, RoadKind, RoadNetwork};
use crate::sync::{Latest, NetRes};

/// How far the map reaches from its middle, in metres.
const REACH: f32 = 220.0;
/// A road has its name written on it again after this many metres.
const NAME_EVERY: f32 = 170.0;
const PAPER: Color32 = Color32::from_rgba_unmultiplied_const(12, 18, 24, 190);
const STREET: Color32 = Color32::from_gray(150);
const EXPRESSWAY: Color32 = Color32::from_rgb(190, 150, 70);
const TAP: Color32 = Color32::from_rgb(60, 220, 255);

/// The roads as lines, in metres: x to the east, y to the north.
#[derive(Default)]
pub(super) struct Chart {
    lines: Vec<(Vec<Vec2>, bool)>,
    /// Where names go: the place, the way the road runs there, and the name.
    names: Vec<(Vec2, f32, String)>,
}

impl Chart {
    fn new(net: &RoadNetwork) -> Self {
        let mut chart = Self::default();
        for lane in &net.lanes {
            let road = &net.roads[lane.road];
            let fast = matches!(road.kind, RoadKind::Expressway | RoadKind::Ramp);
            // Junctions are small: their connectors only close the gaps.
            let points = lane.path.sample(12.0).into_iter().map(|(_, p)| Vec2::new(p.x as f32, p.y as f32));
            chart.lines.push((points.collect(), fast));
            if lane.is_connector() || road.kind == RoadKind::Ramp || lane.path.length() < 40.0 {
                continue;
            }
            let n = (lane.path.length() / f64::from(NAME_EVERY)).ceil() as usize;
            for i in 0..n {
                let p = lane.path.pose_at(lane.path.length() * (i as f64 + 0.5) / n as f64);
                let at = Vec2::new(p.x as f32, p.y as f32);
                if chart.names.iter().all(|(other, _, name)| *name != road.name || other.distance(at) > NAME_EVERY) {
                    chart.names.push((at, upright(p.heading as f32), road.name.clone()));
                }
            }
        }
        // Expressways go over the streets.
        chart.lines.sort_by_key(|(_, fast)| *fast);
        chart
    }
}

/// The angle for writing along `heading`, clockwise as egui counts, so that it can be read
/// without standing on one's head.
fn upright(heading: f32) -> f32 {
    use std::f32::consts::{FRAC_PI_2, PI};
    let angle = (-heading).rem_euclid(PI);
    if angle > FRAC_PI_2 + 0.01 { angle - PI } else { angle }
}

/// The nearest place to `p` inside `map`, and whether that's somewhere else.
fn at_the_edge(map: egui::Rect, p: Pos2) -> (Pos2, bool) {
    let inside = map.shrink(7.0);
    (inside.clamp(p), !inside.contains(p))
}

/// M shows or hides it, and the settings remember.
pub(super) fn toggle(
    keys: Res<GameKeys>,
    egui: Res<bevy_egui::input::EguiWantsInput>,
    mut game: ResMut<Game>,
    mut settings: ResMut<Settings>,
) {
    if !keys.just_pressed(KeyCode::KeyM) || egui.wants_keyboard_input() || game.at_title || game.show_menu {
        return;
    }
    settings.minimap = !settings.minimap;
    if let Err(e) = settings.save() {
        game.notice = Some(format!("Couldn't save your settings: {e}"));
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    mut contexts: EguiContexts,
    game: Res<Game>,
    settings: Res<Settings>,
    net: Res<NetRes>,
    latest: Res<Latest>,
    focus: Res<Focus>,
    rig: Res<CameraRig>,
    notes: Res<TapNotes>,
    camera: Single<&Camera, With<MainCamera>>,
    mut chart: Local<Chart>,
) -> Result {
    if net.is_changed() || chart.lines.is_empty() {
        *chart = Chart::new(&net.0);
    }
    // The overview is a map already.
    if game.at_title || !settings.minimap || rig.mode == CameraMode::Overview {
        return Ok(());
    }
    let Some(car) = focus.target(&latest).and_then(|id| latest.view(id)) else { return Ok(()) };
    let Some(view) = camera.logical_viewport_rect() else { return Ok(()) };
    let ctx = contexts.ctx_mut()?.clone();
    let zoom = ctx.zoom_factor();
    let (right, top) = (view.max.x / zoom, view.min.y / zoom);
    let (width, height) = (view.width() / zoom, view.height() / zoom);
    let size = (width * 0.3).min(height * 0.35).clamp(110.0, 230.0);
    let map = egui::Rect::from_min_size(Pos2::new(right - size - 10.0, top + 10.0), egui::Vec2::splat(size));
    let painter = ctx.layer_painter(LayerId::new(Order::Background, egui::Id::new("minimap"))).with_clip_rect(map);

    let scale = size / (2.0 * REACH);
    let middle = Vec2::new(car.x as f32, car.y as f32);
    let place = |p: Vec2| {
        let d = (p - middle) * scale;
        map.center() + egui::vec2(d.x, -d.y)
    };
    painter.rect_filled(map, 6.0, PAPER);
    let wide = (LANE_WIDTH as f32 * 1.6 * scale).max(2.0);
    for (points, fast) in &chart.lines {
        let points: Vec<Pos2> = points.iter().map(|p| place(*p)).collect();
        if egui::Rect::from_points(&points).expand(wide).intersects(map) {
            painter.add(Shape::line(points, Stroke::new(wide, if *fast { EXPRESSWAY } else { STREET })));
        }
    }
    for (at, angle, name) in &chart.names {
        let at = place(*at);
        if !map.expand(50.0).contains(at) {
            continue;
        }
        let text = |color| painter.layout_no_wrap(name.clone(), FontId::proportional(9.5), color);
        for (shift, color) in [(1.0, Color32::BLACK), (0.0, Color32::WHITE)] {
            let galley = text(color);
            // It turns about its middle, which has to be in the right place first.
            let corner = at - galley.size() / 2.0 + egui::Vec2::splat(shift);
            let shape = TextShape::new(corner, galley, color);
            painter.add(shape.with_angle_and_anchor(*angle, Align2::CENTER_CENTER));
        }
    }
    for tap in latest.cars.iter().filter(|c| c.tapped && c.id != car.id && latest.heist.is_none()) {
        let (at, beyond) = at_the_edge(map, place(Vec2::new(tap.x as f32, tap.y as f32)));
        painter.circle(at, if beyond { 4.5 } else { 6.5 }, TAP, Stroke::new(1.0, Color32::BLACK));
        if !beyond {
            let name = notes.name(tap.id);
            let name: String = name.strip_prefix("Tap ").unwrap_or(&name).chars().take(2).collect();
            painter.text(at, Align2::CENTER_CENTER, name, FontId::proportional(9.0), Color32::BLACK);
        }
    }
    for (at, color, always) in latest.heist.iter().flat_map(|h| super::heist::dots(h, &latest, &net)) {
        let (at, beyond) = at_the_edge(map, place(at));
        if always || !beyond {
            painter.circle(at, if always { 5.5 } else { 4.0 }, color, Stroke::new(1.0, Color32::BLACK));
        }
    }
    // The car on camera: an arrow the way it's heading.
    let (sin, cos) = (car.heading as f32).sin_cos();
    let corner =
        |ahead: f32, left: f32| map.center() + egui::vec2(cos * ahead - sin * left, -(sin * ahead + cos * left));
    // Two halves, because egui only fills convex shapes.
    let (tip, notch) = (corner(9.0, 0.0), corner(-3.5, 0.0));
    let wings = [corner(-7.0, 5.5), corner(-7.0, -5.5)];
    painter.add(Shape::closed_line(vec![tip, wings[0], notch, wings[1]], Stroke::new(2.5, Color32::BLACK)));
    for wing in wings {
        painter.add(Shape::convex_polygon(vec![tip, wing, notch], super::HOT, Stroke::NONE));
    }
    painter.text(
        map.center_top() + egui::vec2(0.0, 2.0),
        Align2::CENTER_TOP,
        "N",
        FontId::proportional(11.0),
        super::HOT,
    );
    painter.rect_stroke(map, 6.0, Stroke::new(1.0, Color32::from_white_alpha(70)), egui::StrokeKind::Inside);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::f32::consts::{FRAC_PI_2, PI};

    use super::*;
    use crate::sim::cities::{City, CityType};

    #[test]
    fn every_city_has_a_chart_with_its_street_names() {
        for kind in CityType::ALL {
            let net = RoadNetwork::new(City::new(kind, 1));
            let chart = Chart::new(&net);
            assert_eq!(chart.lines.len(), net.lanes.len());
            assert!(chart.names.iter().any(|n| n.2 == "Market Ave"), "{kind:?}");
            assert!(chart.names.len() < 250, "{kind:?}: {} names", chart.names.len());
        }
    }

    #[test]
    fn names_are_never_upside_down() {
        for i in 0..64 {
            let angle = upright(i as f32 * PI / 16.0 - 2.0 * PI);
            assert!(angle.abs() <= FRAC_PI_2 + 0.02, "{i}: {angle}");
        }
        assert!(upright(PI).abs() < 1e-5 && upright(0.0).abs() < 1e-5);
    }

    #[test]
    fn far_cars_are_shown_at_the_edge() {
        let map = egui::Rect::from_min_size(Pos2::ZERO, egui::Vec2::splat(100.0));
        assert_eq!(at_the_edge(map, Pos2::new(50.0, 40.0)), (Pos2::new(50.0, 40.0), false));
        assert_eq!(at_the_edge(map, Pos2::new(500.0, 40.0)), (Pos2::new(93.0, 40.0), true));
    }
}
