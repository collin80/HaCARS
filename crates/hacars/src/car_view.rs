//! The tapped car's 3-D model: a low-poly body, wheels that roll and
//! steer, and lamps driven by what the car's ECUs decided. When a spoofed
//! frame turns the indicators on, this is where the player sees it.

use std::f32::consts::{FRAC_PI_2, PI};

use bevy::prelude::*;

use crate::camera::{CameraMode, CameraRig};
use crate::scene::world;
use crate::sync::{FrameSet, Latest};

pub struct CarViewPlugin;

impl Plugin for CarViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_car)
            .add_systems(Update, (place_car, update_lamps, place_beacon).in_set(FrameSet::Apply));
    }
}

#[derive(Component)]
pub struct CarRoot;

#[derive(Component)]
struct SteerPivot;

/// A big marker over the car, shown in the overview camera so you can find it.
#[derive(Component)]
struct Beacon;

#[derive(Component)]
struct Wheel;

#[derive(Component, Clone, Copy, PartialEq, Eq)]
enum Lamp {
    Head,
    IndicatorLeft,
    IndicatorRight,
    Brake,
}

#[derive(Resource)]
struct LampMaterials {
    head_on: Handle<StandardMaterial>,
    head_off: Handle<StandardMaterial>,
    amber_on: Handle<StandardMaterial>,
    amber_off: Handle<StandardMaterial>,
    red_on: Handle<StandardMaterial>,
    red_tail: Handle<StandardMaterial>,
}

fn glow(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, unlit: true, ..default() })
}

fn matte(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.6, ..default() })
}

// Car-local axes (Bevy convention): forward is -Z, right is +X, up is +Y.
const WHEEL_RADIUS: f32 = 0.33;
const TRACK_HALF: f32 = 0.82;
const AXLE_Z: f32 = 1.3;
const NOSE_Z: f32 = -2.11;

fn spawn_car(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let lamps = LampMaterials {
        head_on: glow(&mut materials, Color::srgb(1.0, 0.97, 0.85)),
        head_off: matte(&mut materials, Color::srgb(0.75, 0.75, 0.72)),
        amber_on: glow(&mut materials, Color::srgb(1.0, 0.55, 0.0)),
        amber_off: matte(&mut materials, Color::srgb(0.45, 0.28, 0.05)),
        red_on: glow(&mut materials, Color::srgb(1.0, 0.05, 0.05)),
        red_tail: matte(&mut materials, Color::srgb(0.45, 0.04, 0.04)),
    };

    let paint = materials.add(StandardMaterial {
        base_color: Color::srgb(0.75, 0.16, 0.12),
        perceptual_roughness: 0.35,
        metallic: 0.2,
        ..default()
    });
    let glass = matte(&mut materials, Color::srgb(0.10, 0.13, 0.17));
    let rubber = matte(&mut materials, Color::srgb(0.05, 0.05, 0.05));
    let hub = matte(&mut materials, Color::srgb(0.65, 0.66, 0.68));

    let body = meshes.add(Cuboid::new(1.8, 0.6, 4.2));
    let cabin = meshes.add(Cuboid::new(1.6, 0.55, 2.1));
    let tyre = meshes.add(Cylinder::new(WHEEL_RADIUS, 0.24));
    let cap = meshes.add(Cuboid::new(0.26, 0.12, 0.12));
    let big_lamp = meshes.add(Cuboid::new(0.4, 0.14, 0.04));
    let small_lamp = meshes.add(Cuboid::new(0.14, 0.1, 0.04));

    let root = commands.spawn((CarRoot, Transform::default(), Visibility::default())).id();
    commands.spawn((Mesh3d(body), MeshMaterial3d(paint), Transform::from_xyz(0.0, 0.6, 0.0), ChildOf(root)));
    commands.spawn((Mesh3d(cabin), MeshMaterial3d(glass), Transform::from_xyz(0.0, 1.17, 0.25), ChildOf(root)));

    // Wheels. A steering pivot for the front pair, then the spinning wheel.
    for (x, z, front) in [
        (-TRACK_HALF, -AXLE_Z, true),
        (TRACK_HALF, -AXLE_Z, true),
        (-TRACK_HALF, AXLE_Z, false),
        (TRACK_HALF, AXLE_Z, false),
    ] {
        let mut pivot = commands.spawn((Transform::from_xyz(x, WHEEL_RADIUS, z), Visibility::default(), ChildOf(root)));
        if front {
            pivot.insert(SteerPivot);
        }
        let pivot = pivot.id();
        commands
            .spawn((
                Wheel,
                Mesh3d(tyre.clone()),
                MeshMaterial3d(rubber.clone()),
                Transform::from_rotation(Quat::from_rotation_z(FRAC_PI_2)),
                ChildOf(pivot),
            ))
            .with_children(|w| {
                // An off-centre hub cap, so you can see the wheel turn.
                w.spawn((Mesh3d(cap.clone()), MeshMaterial3d(hub.clone()), Transform::from_xyz(0.1, 0.0, 0.0)));
            });
    }

    let lamp = |commands: &mut Commands, kind: Lamp, mesh: &Handle<Mesh>, x: f32, y: f32, z: f32| {
        let material = match kind {
            Lamp::Head => lamps.head_off.clone(),
            Lamp::IndicatorLeft | Lamp::IndicatorRight => lamps.amber_off.clone(),
            Lamp::Brake => lamps.red_tail.clone(),
        };
        commands.spawn((
            kind,
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material),
            Transform::from_xyz(x, y, z),
            ChildOf(root),
        ));
    };
    for side in [-1.0, 1.0] {
        let indicator = if side < 0.0 { Lamp::IndicatorLeft } else { Lamp::IndicatorRight };
        lamp(&mut commands, Lamp::Head, &big_lamp, side * 0.55, 0.72, NOSE_Z);
        lamp(&mut commands, indicator, &small_lamp, side * 0.83, 0.62, NOSE_Z);
        lamp(&mut commands, Lamp::Brake, &big_lamp, side * 0.55, 0.75, -NOSE_Z);
        lamp(&mut commands, indicator, &small_lamp, side * 0.83, 0.6, -NOSE_Z);
    }
    commands.insert_resource(lamps);

    // Upside-down cone: a map pin pointing at the car.
    commands.spawn((
        Beacon,
        Mesh3d(meshes.add(Cone::new(5.0, 14.0))),
        MeshMaterial3d(glow(&mut materials, Color::srgb(1.0, 0.85, 0.1))),
        Transform::from_rotation(Quat::from_rotation_x(PI)),
        Visibility::Hidden,
    ));
}

fn place_beacon(
    latest: Res<Latest>,
    rig: Res<CameraRig>,
    mut beacon: Single<(&mut Transform, &mut Visibility), With<Beacon>>,
) {
    let (transform, visibility) = &mut *beacon;
    transform.translation = world(latest.car.x, latest.car.y, 60.0);
    **visibility = if rig.mode == CameraMode::Overview { Visibility::Visible } else { Visibility::Hidden };
}

/// Disjoint filters, so the root, pivot and wheel transforms can be borrowed together.
type PivotFilter = (With<SteerPivot>, Without<CarRoot>, Without<Wheel>);
type WheelFilter = (With<Wheel>, Without<CarRoot>, Without<SteerPivot>);

fn place_car(
    latest: Res<Latest>,
    mut root: Single<&mut Transform, With<CarRoot>>,
    mut pivots: Query<&mut Transform, PivotFilter>,
    mut wheels: Query<&mut Transform, WheelFilter>,
) {
    let car = &latest.car;
    root.translation = world(car.x, car.y, 0.0);
    // Map heading 0 (east) is world +X, so turn the model's -Z forward by heading - 90°.
    root.rotation = Quat::from_rotation_y(car.heading as f32 - FRAC_PI_2);
    for mut t in &mut pivots {
        t.rotation = Quat::from_rotation_y(car.road_wheel_angle as f32);
    }
    // Rolling forward turns the top of the wheel toward -Z: negative about +X.
    let spin = Quat::from_rotation_x(-(car.wheel_spin as f32) % (2.0 * PI));
    for mut t in &mut wheels {
        t.rotation = spin * Quat::from_rotation_z(FRAC_PI_2);
    }
}

fn update_lamps(
    latest: Res<Latest>,
    mats: Res<LampMaterials>,
    mut lamps: Query<(&Lamp, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let o = &latest.car.outputs;
    for (lamp, mut material) in &mut lamps {
        let handle = match lamp {
            Lamp::Head if o.headlights => &mats.head_on,
            Lamp::Head => &mats.head_off,
            Lamp::IndicatorLeft if o.left_indicator => &mats.amber_on,
            Lamp::IndicatorRight if o.right_indicator => &mats.amber_on,
            Lamp::IndicatorLeft | Lamp::IndicatorRight => &mats.amber_off,
            Lamp::Brake if latest.car.brake > 0.02 => &mats.red_on,
            Lamp::Brake => &mats.red_tail,
        };
        if material.0 != *handle {
            material.0 = handle.clone();
        }
    }
}
