//! Cameras: chase the car, orbit around it, or look at the whole loop.

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use bevy_egui::input::EguiWantsInput;

use crate::scene::{SKY_COLOR, world};
use crate::sync::{FrameSet, Latest};

pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CameraRig::default())
            .add_systems(Startup, spawn_camera)
            .add_systems(Update, update_camera.in_set(FrameSet::Apply));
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
            Self::Overview => "Overview",
        }
    }
}

#[derive(Resource)]
pub struct CameraRig {
    pub mode: CameraMode,
    yaw: f32,
    pitch: f32,
    distance: f32,
}

impl Default for CameraRig {
    fn default() -> Self {
        Self { mode: CameraMode::Chase, yaw: 0.8, pitch: 0.35, distance: 14.0 }
    }
}

/// The 3-D world camera (the egui overlay has its own).
#[derive(Component)]
pub struct MainCamera;

fn spawn_camera(mut commands: Commands) {
    commands.spawn((
        MainCamera,
        Camera3d::default(),
        Transform::from_xyz(-215.0, 6.0, 115.0).looking_at(world(-200.0, -105.0, 0.0), Vec3::Y),
        DistanceFog { color: SKY_COLOR, falloff: FogFalloff::Linear { start: 250.0, end: 900.0 }, ..default() },
    ));
}

#[allow(clippy::too_many_arguments)]
fn update_camera(
    time: Res<Time>,
    latest: Res<Latest>,
    mut rig: ResMut<CameraRig>,
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    egui: Res<EguiWantsInput>,
    mut camera: Single<&mut Transform, With<MainCamera>>,
) {
    if keys.just_pressed(KeyCode::KeyC) && !egui.wants_keyboard_input() {
        rig.mode = rig.mode.next();
    }
    let car = &latest.car;
    let car_pos = world(car.x, car.y, 0.0);
    let car_rot = Quat::from_rotation_y(car.heading as f32 - std::f32::consts::FRAC_PI_2);
    let dt = time.delta_secs();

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
            if buttons.pressed(MouseButton::Left) && !egui.wants_pointer_input() {
                rig.yaw -= motion.delta.x * 0.006;
                rig.pitch = (rig.pitch + motion.delta.y * 0.004).clamp(0.05, 1.45);
            }
            if !egui.is_pointer_over_area() {
                let lines = match scroll.unit {
                    MouseScrollUnit::Line => scroll.delta.y,
                    MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
                };
                rig.distance = (rig.distance * (1.0 - lines * 0.1)).clamp(4.0, 120.0);
            }
            let (yaw, pitch, d) = (rig.yaw, rig.pitch, rig.distance);
            let offset = Vec3::new(d * pitch.cos() * yaw.sin(), d * pitch.sin(), d * pitch.cos() * yaw.cos());
            camera.translation = car_pos + offset;
            camera.look_at(car_pos + Vec3::Y, Vec3::Y);
        }
        CameraMode::Overview => {
            // Nearly top-down, so buildings don't hide the loop.
            camera.translation = Vec3::new(0.0, 560.0, 150.0);
            camera.look_at(Vec3::new(0.0, 0.0, -5.0), Vec3::Y);
        }
    }
}
