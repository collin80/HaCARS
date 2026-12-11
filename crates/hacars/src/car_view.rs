//! Every car's 3-D model: a low-poly body in one of four shapes, wheels that
//! roll and steer, and lamps. A tapped car's lamps come from its own body
//! module, so when a spoofed frame turns the indicators on, this is where the
//! player sees it. Untapped cars light theirs from what their driver is doing.
//!
//! Markers: a cyan pin over every tapped car, a ring under the selected one,
//! and in the overview camera, tall beacons so they can be found at all.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI};

use bevy::prelude::*;

use crate::camera::{CameraMode, CameraRig, Focus};
use crate::scene::{heading_rotation, world};
use crate::sim::world::{Body, CarId, CarLook, CarView};
use crate::sync::{FrameSet, Latest};

pub struct CarViewPlugin;

impl Plugin for CarViewPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CarModels::default())
            .add_systems(Startup, setup)
            .add_systems(Update, (sync_cars, place_markers).chain().in_set(FrameSet::Apply));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lamp {
    Head,
    IndicatorLeft,
    IndicatorRight,
    Brake,
}

struct CarModel {
    look: CarLook,
    root: Entity,
    pivots: Vec<Entity>,
    wheels: Vec<Entity>,
    lamps: Vec<(Entity, Lamp, bool)>,
    tap_pin: Entity,
    beacon: Entity,
}

#[derive(Resource, Default)]
struct CarModels(HashMap<CarId, CarModel>);

/// Shared meshes and materials, so every car draws from the same few.
#[derive(Resource)]
struct CarAssets {
    shapes: HashMap<Body, Shape>,
    tyre: Handle<Mesh>,
    cap: Handle<Mesh>,
    big_lamp: Handle<Mesh>,
    small_lamp: Handle<Mesh>,
    pin: Handle<Mesh>,
    beacon: Handle<Mesh>,
    glass: Handle<StandardMaterial>,
    rubber: Handle<StandardMaterial>,
    hub: Handle<StandardMaterial>,
    tap_glow: Handle<StandardMaterial>,
    head_on: Handle<StandardMaterial>,
    head_off: Handle<StandardMaterial>,
    amber_on: Handle<StandardMaterial>,
    amber_off: Handle<StandardMaterial>,
    red_on: Handle<StandardMaterial>,
    red_tail: Handle<StandardMaterial>,
    paints: HashMap<[u32; 3], Handle<StandardMaterial>>,
}

/// A body style's dimensions. Car-local axes: forward is -Z, right +X, up +Y.
struct Shape {
    body: Handle<Mesh>,
    body_y: f32,
    cabin: Handle<Mesh>,
    cabin_y: f32,
    cabin_z: f32,
    nose_z: f32,
    axle_z: f32,
    lamp_y: f32,
    roof_y: f32,
}

#[derive(Component)]
struct SelectionRing;

#[derive(Component)]
struct SelectionBeacon;

const WHEEL_RADIUS: f32 = 0.33;
const TRACK_HALF: f32 = 0.82;

fn glow(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, unlit: true, ..default() })
}

fn matte(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.6, ..default() })
}

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    // (body w, h, l, y), (cabin w, h, l, y, z), axle z
    let specs = [
        (Body::Hatchback, (1.8, 0.6, 4.0, 0.6), (1.6, 0.55, 2.0, 1.17, 0.35), 1.25),
        (Body::Sedan, (1.8, 0.56, 4.5, 0.6), (1.6, 0.5, 2.1, 1.13, 0.15), 1.4),
        (Body::Wagon, (1.8, 0.6, 4.6, 0.6), (1.6, 0.55, 2.9, 1.17, 0.55), 1.45),
        (Body::Van, (1.9, 0.9, 4.8, 0.75), (1.86, 0.85, 3.7, 1.62, 0.45), 1.55),
    ];
    let shapes = specs
        .into_iter()
        .map(|(body, (bw, bh, bl, by), (cw, ch, cl, cy, cz), axle)| {
            let shape = Shape {
                body: meshes.add(Cuboid::new(bw, bh, bl)),
                body_y: by,
                cabin: meshes.add(Cuboid::new(cw, ch, cl)),
                cabin_y: cy,
                cabin_z: cz,
                nose_z: -bl / 2.0 - 0.01,
                axle_z: axle,
                lamp_y: by + bh / 2.0 - 0.15,
                roof_y: cy + ch / 2.0,
            };
            (body, shape)
        })
        .collect();
    commands.insert_resource(CarAssets {
        shapes,
        tyre: meshes.add(Cylinder::new(WHEEL_RADIUS, 0.24)),
        cap: meshes.add(Cuboid::new(0.26, 0.12, 0.12)),
        big_lamp: meshes.add(Cuboid::new(0.4, 0.14, 0.04)),
        small_lamp: meshes.add(Cuboid::new(0.14, 0.1, 0.04)),
        pin: meshes.add(Cone::new(0.35, 0.8)),
        beacon: meshes.add(Cone::new(6.0, 18.0)),
        glass: matte(&mut materials, Color::srgb(0.10, 0.13, 0.17)),
        rubber: matte(&mut materials, Color::srgb(0.05, 0.05, 0.05)),
        hub: matte(&mut materials, Color::srgb(0.65, 0.66, 0.68)),
        tap_glow: glow(&mut materials, Color::srgb(0.2, 0.9, 1.0)),
        head_on: glow(&mut materials, Color::srgb(1.0, 0.97, 0.85)),
        head_off: matte(&mut materials, Color::srgb(0.75, 0.75, 0.72)),
        amber_on: glow(&mut materials, Color::srgb(1.0, 0.55, 0.0)),
        amber_off: matte(&mut materials, Color::srgb(0.45, 0.28, 0.05)),
        red_on: glow(&mut materials, Color::srgb(1.0, 0.05, 0.05)),
        red_tail: matte(&mut materials, Color::srgb(0.45, 0.04, 0.04)),
        paints: HashMap::new(),
    });

    // A ring on the road under the selected car.
    commands.spawn((
        SelectionRing,
        Mesh3d(meshes.add(Annulus::new(3.0, 3.5).mesh().resolution(32))),
        MeshMaterial3d(glow(&mut materials, Color::srgb(1.0, 0.85, 0.1))),
        Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2)),
        Visibility::Hidden,
        bevy::light::NotShadowCaster,
    ));
    // Upside-down cone: a map pin over the selected car, in the overview.
    commands.spawn((
        SelectionBeacon,
        Mesh3d(meshes.add(Cone::new(7.0, 22.0))),
        MeshMaterial3d(glow(&mut materials, Color::srgb(1.0, 0.85, 0.1))),
        Transform::from_rotation(Quat::from_rotation_x(PI)),
        Visibility::Hidden,
        bevy::light::NotShadowCaster,
    ));
}

fn paint(
    assets: &mut CarAssets,
    materials: &mut Assets<StandardMaterial>,
    color: [f32; 3],
) -> Handle<StandardMaterial> {
    let key = color.map(f32::to_bits);
    assets
        .paints
        .entry(key)
        .or_insert_with(|| {
            materials.add(StandardMaterial {
                base_color: Color::srgb(color[0], color[1], color[2]),
                perceptual_roughness: 0.35,
                metallic: 0.2,
                ..default()
            })
        })
        .clone()
}

fn spawn_model(
    commands: &mut Commands,
    assets: &mut CarAssets,
    materials: &mut Assets<StandardMaterial>,
    view: &CarView,
) -> CarModel {
    let paint = paint(assets, materials, view.look.color);
    let a = &*assets;
    let shape = &a.shapes[&view.look.body];
    let root = commands.spawn((Transform::default(), Visibility::default())).id();
    commands.spawn((
        Mesh3d(shape.body.clone()),
        MeshMaterial3d(paint),
        Transform::from_xyz(0.0, shape.body_y, 0.0),
        ChildOf(root),
    ));
    commands.spawn((
        Mesh3d(shape.cabin.clone()),
        MeshMaterial3d(a.glass.clone()),
        Transform::from_xyz(0.0, shape.cabin_y, shape.cabin_z),
        ChildOf(root),
    ));

    let mut pivots = Vec::new();
    let mut wheels = Vec::new();
    for (x, z) in [(-TRACK_HALF, -1.0), (TRACK_HALF, -1.0), (-TRACK_HALF, 1.0), (TRACK_HALF, 1.0)] {
        let z = z * shape.axle_z;
        let pivot =
            commands.spawn((Transform::from_xyz(x, WHEEL_RADIUS, z), Visibility::default(), ChildOf(root))).id();
        if z < 0.0 {
            pivots.push(pivot);
        }
        let wheel = commands
            .spawn((
                Mesh3d(a.tyre.clone()),
                MeshMaterial3d(a.rubber.clone()),
                Transform::from_rotation(Quat::from_rotation_z(FRAC_PI_2)),
                ChildOf(pivot),
            ))
            .id();
        // An off-centre hub cap, so you can see the wheel turn.
        commands.spawn((
            Mesh3d(a.cap.clone()),
            MeshMaterial3d(a.hub.clone()),
            Transform::from_xyz(0.1, 0.0, 0.0),
            ChildOf(wheel),
        ));
        wheels.push(wheel);
    }

    let mut lamps = Vec::new();
    let (ny, nz) = (shape.lamp_y, shape.nose_z);
    for side in [-1.0, 1.0] {
        let indicator = if side < 0.0 { Lamp::IndicatorLeft } else { Lamp::IndicatorRight };
        for (kind, mesh, x, y, z) in [
            (Lamp::Head, &a.big_lamp, side * 0.55, ny, nz),
            (indicator, &a.small_lamp, side * 0.83, ny - 0.1, nz),
            (Lamp::Brake, &a.big_lamp, side * 0.55, ny + 0.03, -nz),
            (indicator, &a.small_lamp, side * 0.83, ny - 0.12, -nz),
        ] {
            let material = lamp_material(a, kind, false);
            let e = commands
                .spawn((Mesh3d(mesh.clone()), MeshMaterial3d(material), Transform::from_xyz(x, y, z), ChildOf(root)))
                .id();
            lamps.push((e, kind, false));
        }
    }
    let tap_pin = commands
        .spawn((
            Mesh3d(a.pin.clone()),
            MeshMaterial3d(a.tap_glow.clone()),
            Transform::from_xyz(0.0, shape.roof_y + 1.0, 0.0).with_rotation(Quat::from_rotation_x(PI)),
            Visibility::Hidden,
            ChildOf(root),
            bevy::light::NotShadowCaster,
        ))
        .id();
    let beacon = commands
        .spawn((
            Mesh3d(a.beacon.clone()),
            MeshMaterial3d(a.tap_glow.clone()),
            Transform::from_rotation(Quat::from_rotation_x(PI)),
            Visibility::Hidden,
            bevy::light::NotShadowCaster,
        ))
        .id();
    CarModel { look: view.look.clone(), root, pivots, wheels, lamps, tap_pin, beacon }
}

fn lamp_material(a: &CarAssets, kind: Lamp, on: bool) -> Handle<StandardMaterial> {
    match (kind, on) {
        (Lamp::Head, true) => a.head_on.clone(),
        (Lamp::Head, false) => a.head_off.clone(),
        (Lamp::IndicatorLeft | Lamp::IndicatorRight, true) => a.amber_on.clone(),
        (Lamp::IndicatorLeft | Lamp::IndicatorRight, false) => a.amber_off.clone(),
        (Lamp::Brake, true) => a.red_on.clone(),
        (Lamp::Brake, false) => a.red_tail.clone(),
    }
}

/// Spawns models for new cars, removes those that are gone, and poses the rest.
#[allow(clippy::too_many_arguments)]
fn sync_cars(
    mut commands: Commands,
    latest: Res<Latest>,
    rig: Res<CameraRig>,
    mut models: ResMut<CarModels>,
    mut assets: ResMut<CarAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut transforms: Query<&mut Transform>,
    mut lamp_mats: Query<&mut MeshMaterial3d<StandardMaterial>>,
    mut visibility: Query<&mut Visibility>,
) {
    // A new mission builds a new world: its cars can reuse old ids.
    models.0.retain(|id, model| {
        let keep = latest.view(*id).is_some_and(|v| v.look == model.look);
        if !keep {
            commands.entity(model.root).despawn();
            commands.entity(model.beacon).despawn();
        }
        keep
    });
    let overview = rig.mode == CameraMode::Overview;
    for view in &latest.cars {
        let model =
            models.0.entry(view.id).or_insert_with(|| spawn_model(&mut commands, &mut assets, &mut materials, view));
        if let Ok(mut t) = transforms.get_mut(model.root) {
            t.translation = world(view.x, view.y, 0.0);
            t.rotation = heading_rotation(view.heading);
        }
        for &pivot in &model.pivots {
            if let Ok(mut t) = transforms.get_mut(pivot) {
                t.rotation = Quat::from_rotation_y(view.road_wheel_angle as f32);
            }
        }
        // Rolling forward turns the top of the wheel toward -Z: negative about +X.
        let spin = Quat::from_rotation_x(-(view.wheel_spin as f32) % (2.0 * PI)) * Quat::from_rotation_z(FRAC_PI_2);
        for &wheel in &model.wheels {
            if let Ok(mut t) = transforms.get_mut(wheel) {
                t.rotation = spin;
            }
        }
        let l = view.lamps;
        for (entity, kind, shown) in &mut model.lamps {
            let on = match kind {
                Lamp::Head => l.head,
                Lamp::IndicatorLeft => l.left,
                Lamp::IndicatorRight => l.right,
                Lamp::Brake => l.brake,
            };
            if on != *shown
                && let Ok(mut m) = lamp_mats.get_mut(*entity)
            {
                m.0 = lamp_material(&assets, *kind, on);
                *shown = on;
            }
        }
        let show = |v: bool| if v { Visibility::Inherited } else { Visibility::Hidden };
        if let Ok(mut vis) = visibility.get_mut(model.tap_pin) {
            vis.set_if_neq(show(view.tapped));
        }
        if let Ok(mut vis) = visibility.get_mut(model.beacon) {
            vis.set_if_neq(show(view.tapped && overview));
        }
        if view.tapped
            && overview
            && let Ok(mut t) = transforms.get_mut(model.beacon)
        {
            t.translation = world(view.x, view.y, 40.0);
        }
    }
}

type Marker<'a> = (&'a mut Transform, &'a mut Visibility);

fn place_markers(
    latest: Res<Latest>,
    focus: Res<Focus>,
    rig: Res<CameraRig>,
    mut ring: Single<Marker, (With<SelectionRing>, Without<SelectionBeacon>)>,
    mut beacon: Single<Marker, (With<SelectionBeacon>, Without<SelectionRing>)>,
) {
    let selected = focus.selected.and_then(|id| latest.view(id));
    let (t, vis) = &mut *ring;
    match selected {
        Some(v) => {
            t.translation = world(v.x, v.y, 0.09);
            vis.set_if_neq(Visibility::Visible);
        }
        None => {
            vis.set_if_neq(Visibility::Hidden);
        }
    }
    let (t, vis) = &mut *beacon;
    match selected.filter(|_| rig.mode == CameraMode::Overview) {
        Some(v) => {
            t.translation = world(v.x, v.y, 60.0);
            vis.set_if_neq(Visibility::Visible);
        }
        None => {
            vis.set_if_neq(Visibility::Hidden);
        }
    }
}
