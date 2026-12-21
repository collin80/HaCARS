//! Cameras, and picking cars with the mouse.
//!
//! The camera follows the **focus**: the car the player last clicked, or,
//! with nothing selected, the tap the console is showing. Selecting a tapped
//! car also shows its bus in the console (`ui/mod.rs`), and picking a tap in
//! the console selects its car, so the camera, the console and the driver's
//! seat are about the same car. Modes: chase, orbit around the car, and an
//! overview of the whole city.
//!
//! | input | action |
//! |---|---|
//! | click a car | select it (and follow it; a tapped one's bus goes to the console) |
//! | click empty ground, Esc | clear the selection (back to the viewed tap) |
//! | Esc with nothing selected | the pause menu |
//! | Tab | select the next tapped car |
//! | C | cycle camera |

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::input::EguiWantsInput;

use crate::controls::GameKeys;
use crate::game::Game;
use crate::scene::{heading_rotation, world};
use crate::sim::world::CarId;
use crate::sync::{FrameSet, Latest, NetRes};
use crate::ui::UiState;
use crate::weather::Weather;

pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CameraRig::default())
            .insert_resource(Focus::default())
            .add_systems(Startup, spawn_camera)
            .add_systems(Update, (pick, update_camera).chain().in_set(FrameSet::Apply));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CameraMode {
    Chase,
    Orbit,
    Overview,
}

impl CameraMode {
    pub fn next(self) -> Self {
        match self {
            Self::Chase => Self::Orbit,
            Self::Orbit => Self::Overview,
            Self::Overview => Self::Chase,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Chase => "Chase",
            Self::Orbit => "Orbit (drag to rotate, scroll to zoom)",
            Self::Overview => "Overview (drag to pan, scroll to zoom)",
        }
    }
}

#[derive(Resource)]
pub struct CameraRig {
    pub mode: CameraMode,
    yaw: f32,
    pitch: f32,
    distance: f32,
    /// Overview: 1 fits the whole city; smaller is closer.
    zoom: f32,
    /// Overview: how far the view is panned from the city centre (world units).
    pan: Vec3,
}

impl CameraRig {
    /// Points the orbit camera (for scripted screenshots).
    pub fn aim(&mut self, yaw: f32, pitch: f32, distance: f32) {
        (self.yaw, self.pitch, self.distance) = (yaw, pitch, distance);
    }
}

impl Default for CameraRig {
    fn default() -> Self {
        Self { mode: CameraMode::Chase, yaw: 0.8, pitch: 0.35, distance: 14.0, zoom: 1.0, pan: Vec3::ZERO }
    }
}

/// Which car the player is looking at.
#[derive(Resource, Default)]
pub struct Focus {
    /// Clicked on. `None` follows the viewed tap.
    pub selected: Option<CarId>,
    /// Where the left button went down, to tell a click from an orbit drag.
    press: Option<Vec2>,
    /// `selected` when `newly_selected` last looked.
    seen: Option<CarId>,
}

impl Focus {
    /// The selection, if it changed since the last call. However it changed: a click,
    /// Tab, a button, a script.
    pub fn newly_selected(&mut self) -> Option<CarId> {
        let changed = self.selected != self.seen;
        self.seen = self.selected;
        self.selected.filter(|_| changed)
    }

    /// The car the camera follows.
    pub fn target(&self, latest: &Latest) -> Option<CarId> {
        self.selected.filter(|&id| latest.view(id).is_some()).or(latest.watched)
    }
}

/// The 3-D world camera (the egui overlay has its own).
#[derive(Component)]
pub struct MainCamera;

fn spawn_camera(mut commands: Commands) {
    commands.spawn((
        MainCamera,
        crate::shine::everything(),
        Camera3d::default(),
        Transform::from_xyz(0.0, 6.0, 30.0).looking_at(Vec3::ZERO, Vec3::Y),
        DistanceFog { falloff: FogFalloff::Linear { start: 250.0, end: 900.0 }, ..default() },
    ));
}

/// Cars closer than this to the cursor on screen (logical px) can be clicked.
const PICK_RADIUS: f32 = 28.0;

#[allow(clippy::too_many_arguments)]
fn pick(
    buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<GameKeys>,
    egui: Res<EguiWantsInput>,
    latest: Res<Latest>,
    mut focus: ResMut<Focus>,
    mut game: ResMut<Game>,
    mut ui: ResMut<UiState>,
    window: Single<&Window, With<PrimaryWindow>>,
    camera: Single<(&Camera, &GlobalTransform), With<MainCamera>>,
) {
    if game.at_title {
        return;
    }
    if !egui.wants_keyboard_input() {
        if keys.just_pressed(KeyCode::Escape) {
            // One thing at a time, the topmost first.
            if game.show_menu && !ui.settings.open {
                game.show_menu = false;
            } else if ui.settings.open {
                ui.settings.open = false;
            } else if focus.selected.take().is_none() {
                game.show_menu = true;
            }
        }
        if game.show_menu {
            return;
        }
        if keys.just_pressed(KeyCode::Tab) && latest.taps.iter().any(|t| !t.anonymous) {
            let current = focus.target(&latest);
            let i = latest.taps.iter().position(|t| Some(t.id) == current).map_or(0, |i| i + 1);
            focus.selected = Some(latest.taps[i % latest.taps.len()].id);
        }
    }
    let cursor = window.cursor_position();
    if buttons.just_pressed(MouseButton::Left) {
        focus.press = cursor.filter(|_| !egui.is_pointer_over_area() && !egui.wants_pointer_input());
    }
    if !buttons.just_released(MouseButton::Left) {
        return;
    }
    let (Some(down), Some(up)) = (focus.press.take(), cursor) else { return };
    if down.distance(up) > 5.0 {
        return; // a drag, not a click
    }
    let (camera, transform) = *camera;
    let hit = latest
        .cars
        .iter()
        .filter_map(|v| {
            let p = world(v.x, v.y, v.z as f32 + 0.8);
            let screen = camera.world_to_viewport(transform, p).ok()?;
            let d = screen.distance(up);
            (d < PICK_RADIUS).then(|| (v.id, d + transform.translation().distance(p) * 0.01))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1));
    focus.selected = hit.map(|(id, _)| id);
}

#[allow(clippy::too_many_arguments)]
fn update_camera(
    time: Res<Time>,
    latest: Res<Latest>,
    net: Res<NetRes>,
    focus: Res<Focus>,
    game: Res<Game>,
    mut rig: ResMut<CameraRig>,
    keys: Res<GameKeys>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    egui: Res<EguiWantsInput>,
    weather: Res<Weather>,
    mut camera: Single<(&mut Transform, &mut DistanceFog, &Camera), With<MainCamera>>,
) {
    if game.at_title {
        // A slow flight around the city.
        let (x0, y0, x1, y1) = net.0.zones.map_or(net.0.grid, |[town, _]| town);
        let centre = world((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0.0);
        let angle = 0.6 + time.elapsed_secs() * 0.025;
        let radius = ((x1 - x0).max(y1 - y0) as f32 * 0.45).max(120.0);
        let (camera, fog, _) = &mut *camera;
        **camera = Transform::from_translation(centre + Vec3::new(angle.sin() * radius, 75.0, angle.cos() * radius))
            .looking_at(centre, Vec3::Y);
        fog.falloff = FogFalloff::Linear { start: 250.0, end: 1200.0 };
        return;
    }
    if game.show_menu {
        return;
    }
    if keys.just_pressed(KeyCode::KeyC) && !egui.wants_keyboard_input() {
        rig.mode = rig.mode.next();
    }
    let (camera, fog, cam) = &mut *camera;
    let aspect = cam.logical_viewport_size().map_or(1.5, |s| s.x / s.y.max(1.0));
    let dragging = buttons.pressed(MouseButton::Left) && !egui.wants_pointer_input();
    let scrolled = if egui.is_pointer_over_area() {
        0.0
    } else {
        match scroll.unit {
            MouseScrollUnit::Line => scroll.delta.y,
            MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
        }
    };
    let target = focus.target(&latest).and_then(|id| latest.view(id));
    let (car_pos, car_rot) = match target {
        Some(v) => (world(v.x, v.y, v.z as f32), heading_rotation(v.heading)),
        None => (world(latest.car.x, latest.car.y, 0.0), heading_rotation(latest.car.heading)),
    };
    let dt = time.delta_secs();
    // The overview sets its own, further down.
    fog.falloff = weather.fog(270.0, 900.0);

    match rig.mode {
        CameraMode::Chase => {
            let desired = car_pos + car_rot * Vec3::new(0.0, 3.2, 9.5);
            let look = car_pos + car_rot * Vec3::new(0.0, 1.0, -5.0);
            // Exponential smoothing, independent of frame rate.
            let k = 1.0 - (-dt * 5.0).exp();
            camera.translation = camera.translation.lerp(desired, k);
            let target = camera.looking_at(look, Vec3::Y).rotation;
            camera.rotation = camera.rotation.slerp(target, k);
        }
        CameraMode::Orbit => {
            if dragging {
                rig.yaw -= motion.delta.x * 0.006;
                rig.pitch = (rig.pitch + motion.delta.y * 0.004).clamp(0.05, 1.45);
            }
            rig.distance = (rig.distance * (1.0 - scrolled * 0.1)).clamp(4.0, 200.0);
            let (yaw, pitch, d) = (rig.yaw, rig.pitch, rig.distance);
            let offset = Vec3::new(d * pitch.cos() * yaw.sin(), d * pitch.sin(), d * pitch.cos() * yaw.cos());
            let k = 1.0 - (-dt * 8.0).exp();
            let centre = camera.translation - offset;
            camera.translation = centre.lerp(car_pos, k) + offset;
            let look = camera.translation - offset + Vec3::Y;
            camera.look_at(look, Vec3::Y);
        }
        CameraMode::Overview => {
            // Nearly top-down, sized so the whole city and the expressway
            // fit the viewport at zoom 1.
            let (x0, _, x1, y1) = net.0.grid;
            let y0 = net.0.expressway_y - 10.0;
            let (w, h) = ((x1 - x0) as f32 + 60.0, (y1 - y0) as f32 + 60.0);
            let tan = (std::f32::consts::FRAC_PI_4 / 2.0).tan(); // half of the 45° field of view
            let fit = (h / 2.0 / tan).max(w / 2.0 / (tan * aspect));
            rig.zoom = (rig.zoom * (1.0 - scrolled * 0.1)).clamp(0.08, 1.2);
            let height = fit * rig.zoom;
            let far = (fit * 5.0).max(4000.0);
            fog.falloff = FogFalloff::Linear { start: far * 0.3, end: far };
            if dragging {
                let per_pixel = 2.0 * height * tan / cam.logical_viewport_size().map_or(600.0, |s| s.y);
                rig.pan += Vec3::new(-motion.delta.x, 0.0, -motion.delta.y) * per_pixel;
            }
            let limit = Vec3::new(w / 2.0, 0.0, h / 2.0);
            rig.pan = rig.pan.clamp(-limit, limit);
            let centre = world((x0 + x1) / 2.0, (y0 + y1) / 2.0, 0.0) + rig.pan;
            camera.translation = centre + Vec3::new(0.0, height, height * 0.12);
            camera.look_at(centre, Vec3::Y);
        }
    }
}
