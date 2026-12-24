//! Every car's 3-D model: a body in one of four shapes, wheels that roll and
//! steer, and lamps. It's low-poly, but near the camera on High and Ultra it has
//! the detailed meshes of `car_view/fine.rs`. A tapped car's lamps come from its own body
//! module, so when a spoofed frame turns the indicators on, this is where the
//! player sees it. Untapped cars light theirs from what their driver is doing.
//!
//! After dark, lit headlights draw a beam on the road. For the cars nearest the
//! camera a real light goes with it, so it falls on whatever is in front.
//!
//! Markers: a cyan pin over every tapped car, a ring under the selected one,
//! and in the overview camera, tall beacons so they can be found at all.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, PI};

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use crate::camera::{CameraMode, CameraRig, Focus, MainCamera};
use crate::daylight::Daylight;
use crate::scene::{FILM_Y, MeshParts, TYRE_Y, heading_rotation, light_film, world};
use crate::settings::{Quality, Settings};
use crate::shine::{FLARES, Finish, Finishes, MARKERS, OWN_CAR, Panels};
use crate::sim::world::{Body, CarId, CarLook, CarView, EngineView};
use crate::splash::Noises;
use crate::sync::{FrameSet, Latest};
use crate::weather::Weather;

mod fine;

/// How a car is turned: its heading, and nose up where the road climbs.
fn attitude(car: &CarView) -> Quat {
    heading_rotation(car.heading) * Quat::from_rotation_x((car.slope as f32).atan())
}

pub struct CarViewPlugin;

impl Plugin for CarViewPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(CarModels::default()).add_systems(Startup, setup).add_systems(
            Update,
            (sync_cars, (refine, wipe, place_markers, aim_headlights, hide_from_mirror))
                .chain()
                .in_set(FrameSet::Apply),
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lamp {
    Head,
    IndicatorLeft,
    IndicatorRight,
    Brake,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Glow {
    Off,
    /// A tail lamp after dark, with the brakes off.
    Dim,
    On,
}

/// The glare of a pair of lamps, which puddles mirror. Lamps themselves are only as bright as
/// paint can be.
#[derive(Component)]
struct Flare;

/// One of the real headlights, shared out among the cars.
#[derive(Component)]
struct Headlight;

/// A mesh for the distance, and one for up close.
#[derive(Clone)]
struct Meshes {
    plain: Handle<Mesh>,
    fine: Handle<Mesh>,
}

struct CarModel {
    look: CarLook,
    root: Entity,
    /// What there are two meshes for, and whether it has the fine ones.
    parts: Vec<(Entity, Meshes)>,
    fine: bool,
    pivots: Vec<Entity>,
    wheels: Vec<Entity>,
    lamps: Vec<(Entity, Lamp, Glow)>,
    wipers: Vec<(Entity, Wiper)>,
    /// How far through a stroke and back they are: 0 at rest, and up to 1.
    wipe: f32,
    beam: Entity,
    halo: Entity,
    road_glow: Entity,
    shade: Entity,
    /// At the front, at the back when it brakes, and there in the dark.
    flares: [Entity; 3],
    /// Its headlights are lighting the road.
    shining: bool,
    tap_pin: Entity,
    beacon: Entity,
}

/// The cone over a tapped car (or its beacon from above), which the UI writes the tap's name in.
#[derive(Component)]
pub struct TapPin {
    pub car: CarId,
    /// The cone's size, in metres.
    pub radius: f32,
    pub height: f32,
}

#[derive(Resource, Default)]
struct CarModels(HashMap<CarId, CarModel>);

/// Shared meshes and materials, so every car draws from the same few.
#[derive(Resource)]
struct CarAssets {
    shapes: HashMap<Body, Shape>,
    tyre: Meshes,
    rim: Meshes,
    spokes: Meshes,
    wiper: Handle<Mesh>,
    pin: Handle<Mesh>,
    beacon: Handle<Mesh>,
    glass: Handle<StandardMaterial>,
    trim: Handle<StandardMaterial>,
    plate: Handle<StandardMaterial>,
    rubber: Handle<StandardMaterial>,
    hub: Handle<StandardMaterial>,
    tap_glow: Handle<StandardMaterial>,
    head_on: Handle<StandardMaterial>,
    head_off: Handle<StandardMaterial>,
    amber_on: Handle<StandardMaterial>,
    amber_off: Handle<StandardMaterial>,
    red_on: Handle<StandardMaterial>,
    red_tail: Handle<StandardMaterial>,
    red_dim: Handle<StandardMaterial>,
    red_halo: Handle<StandardMaterial>,
    head_flare: Handle<StandardMaterial>,
    brake_flare: Handle<StandardMaterial>,
    tail_flare: Handle<StandardMaterial>,
    red_road: Handle<StandardMaterial>,
    shade: Handle<StandardMaterial>,
    beam: Handle<StandardMaterial>,
    paints: HashMap<[u32; 3], Handle<StandardMaterial>>,
}

/// A body style: its meshes by material, and where the moving parts go.
/// Car-local axes: forward is -Z, right +X, up +Y.
struct Shape {
    beam: Handle<Mesh>,
    /// The glow round the brake lamps, and the red they throw on the road after dark.
    halo: Handle<Mesh>,
    head_flare: Handle<Mesh>,
    road_glow: Handle<Mesh>,
    /// What a car hides from a wet road, which would mirror the sky there.
    shade: Handle<Mesh>,
    paint: Meshes,
    glass: Meshes,
    trim: Meshes,
    plate: Meshes,
    bright: Meshes,
    /// Headlamp, indicator, brake lamp and indicator, on the left and on the right.
    lamps: [[Meshes; 4]; 2],
    axle_z: f32,
    /// Lamp positions: (height, z) on the nose and on the tail.
    front_lamp: (f32, f32),
    rear_lamp: (f32, f32),
    /// Lateral centres of the head/tail lamps and of the indicators.
    lamp_x: f32,
    indicator_x: f32,
    wipers: Vec<Wiper>,
    roof_y: f32,
}

/// A wiper: a blade that turns round its lower end, flat on a window.
#[derive(Clone, Copy)]
struct Wiper {
    at: Vec3,
    /// How the window stands: Y up along the glass, Z out of it.
    window: Quat,
    length: f32,
    /// Its angles at rest and at the other end of its stroke. 0 is straight up.
    rest: f32,
    end: f32,
}

impl Wiper {
    /// Where it is when it's `wipe` through its stroke and back.
    fn pose(&self, wipe: f32) -> Transform {
        let out = 0.5 - 0.5 * (wipe * 2.0 * PI).cos();
        let angle = self.rest + (self.end - self.rest) * out;
        Transform::from_translation(self.at)
            .with_rotation(self.window * Quat::from_rotation_z(angle))
            .with_scale(Vec3::new(1.0, self.length, 1.0))
    }
}

/// Seconds for a stroke and back.
const WIPE_SECS: f32 = 1.25;

/// One body style's geometry, before it becomes meshes.
struct Design {
    /// Side profile of the lower body, (z, y), around the outline.
    lower: Vec<(f32, f32)>,
    /// The glasshouse: bottom from `z0` to `z1` at the belt line, top from
    /// `t0` to `t1` at the roof.
    belt: f32,
    roof: f32,
    glass: (f32, f32, f32, f32),
    /// Where the pillars between the side windows stand.
    pillars: Vec<f32>,
    /// A van's tall load box behind the cab: (z from, z to).
    load_box: Option<(f32, f32)>,
    half_width: f32,
    axle_z: f32,
    front_lamp: (f32, f32),
    rear_lamp: (f32, f32),
}

impl Design {
    fn of(body: Body) -> Self {
        match body {
            Body::Hatchback => Design {
                lower: vec![
                    (-1.95, 0.30),
                    (1.95, 0.30),
                    (2.0, 0.45),
                    (2.0, 0.92),
                    (1.9, 1.0),
                    (-0.75, 1.0),
                    (-1.9, 0.84),
                    (-2.02, 0.72),
                    (-2.0, 0.40),
                ],
                belt: 0.99,
                roof: 1.49,
                glass: (-0.72, 1.86, -0.05, 1.58),
                pillars: vec![0.62],
                load_box: None,
                half_width: 0.86,
                axle_z: 1.25,
                front_lamp: (0.64, -2.04),
                rear_lamp: (0.80, 2.02),
            },
            Body::Sedan => Design {
                lower: vec![
                    (-2.2, 0.30),
                    (2.2, 0.30),
                    (2.27, 0.45),
                    (2.25, 0.88),
                    (2.1, 0.97),
                    (-0.85, 0.97),
                    (-2.15, 0.82),
                    (-2.27, 0.70),
                    (-2.25, 0.40),
                ],
                belt: 0.96,
                roof: 1.43,
                glass: (-0.85, 1.48, -0.12, 0.98),
                pillars: vec![0.42],
                load_box: None,
                half_width: 0.87,
                axle_z: 1.4,
                front_lamp: (0.64, -2.29),
                rear_lamp: (0.80, 2.28),
            },
            Body::Wagon => Design {
                lower: vec![
                    (-2.25, 0.30),
                    (2.25, 0.30),
                    (2.3, 0.45),
                    (2.3, 0.92),
                    (2.2, 1.0),
                    (-1.0, 1.0),
                    (-2.18, 0.84),
                    (-2.32, 0.72),
                    (-2.3, 0.40),
                ],
                belt: 0.99,
                roof: 1.50,
                glass: (-0.98, 2.2, -0.28, 2.06),
                pillars: vec![0.42, 1.38],
                load_box: None,
                half_width: 0.87,
                axle_z: 1.45,
                front_lamp: (0.64, -2.34),
                rear_lamp: (0.82, 2.32),
            },
            Body::Van => Design {
                lower: vec![
                    (-2.35, 0.36),
                    (2.35, 0.36),
                    (2.4, 0.5),
                    (2.4, 1.25),
                    (-1.75, 1.25),
                    (-2.3, 1.05),
                    (-2.42, 0.86),
                    (-2.4, 0.46),
                ],
                belt: 1.24,
                roof: 2.02,
                glass: (-1.74, -0.4, -1.12, -0.4),
                pillars: vec![],
                load_box: Some((-0.42, 2.4)),
                half_width: 0.92,
                axle_z: 1.55,
                front_lamp: (0.74, -2.44),
                rear_lamp: (1.0, 2.42),
            },
        }
    }

    /// Two on the windscreen, and one on a tailgate that's steep enough to get dirty.
    fn wipers(&self) -> Vec<Wiper> {
        let (z0, z1, t0, t1) = self.glass;
        let (front, back) = (-1.0, 1.0);
        let on = |x: f32, (low, high): (f32, f32), faces: f32, rest: f32, end: f32| {
            let glass = Vec3::new(0.0, self.roof - self.belt, high - low);
            let up = glass.normalize();
            let right = Vec3::X * faces; // as seen by someone looking at the window
            let out = right.cross(up);
            Wiper {
                at: Vec3::new(x, self.belt, low) + up * 0.04 + out * 0.025,
                window: Quat::from_mat3(&Mat3::from_cols(right, up, out)),
                // No further than the glass is flat: the corners of detailed cars are round.
                length: (glass.length() * 0.8).min(self.half_width - 0.2),
                rest,
                end,
            }
        };
        let left = -0.78 * (self.half_width - 0.06);
        let mut wipers = [left, 0.02].map(|x| on(x, (z0, t0), front, 1.47, -0.05)).to_vec();
        if self.load_box.is_none() && z1 - t1 < 0.4 {
            wipers.push(on(0.0, (z1, t1), back, 1.47, -1.1));
        }
        wipers
    }

    /// The body's meshes: paint, glass, dark trim, number plates and bright metal.
    fn parts(&self) -> [MeshParts; 5] {
        let [mut paint, mut glass, mut trim, mut plate, mut bright] = std::array::from_fn(|_| MeshParts::default());
        let w = self.half_width;
        let flat = |pts: &[(f32, f32)], w: f32| pts.iter().map(|&(z, y)| (z, y, w)).collect::<Vec<_>>();
        paint.hull(Vec3::ZERO, &flat(&self.lower, w));

        // The glasshouse leans in towards the roof.
        let (z0, z1, t0, t1) = self.glass;
        let (wb, wt) = (w - 0.06, w - 0.17);
        glass.hull(Vec3::ZERO, &[(z0, self.belt, wb), (z1, self.belt, wb), (t1, self.roof, wt), (t0, self.roof, wt)]);
        // Roof panel, pillars between the windows, and a van's load box.
        let r = self.roof;
        paint.hull(
            Vec3::ZERO,
            &[
                (t0 - 0.03, r - 0.02, wt + 0.01),
                (t1 + 0.03, r - 0.02, wt + 0.01),
                (t1 + 0.01, r + 0.04, wt - 0.01),
                (t0 - 0.01, r + 0.04, wt - 0.01),
            ],
        );
        for &z in &self.pillars {
            let (b, t) = (wb + 0.015, wt + 0.015);
            paint.hull(
                Vec3::ZERO,
                &[(z - 0.07, self.belt, b), (z + 0.07, self.belt, b), (z + 0.07, r, t), (z - 0.07, r, t)],
            );
        }
        if let Some((a, b)) = self.load_box {
            paint.hull(
                Vec3::ZERO,
                &flat(&[(a, self.belt), (b, self.belt), (b, r + 0.08), (b - 0.06, r + 0.12), (a, r + 0.12)], w),
            );
        }

        let front = self.lower.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let back = self.lower.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        let low = self.lower[0].1;
        // Bumpers, a grille, plates.
        for (z, dir) in [(front, -1.0), (back, 1.0)] {
            trim.cuboid(Vec3::new(0.0, low - 0.04, z + dir * 0.02), Vec3::new(2.0 * w + 0.02, 0.22, 0.14), 0.0);
            plate.cuboid(Vec3::new(0.0, low + 0.03, z + dir * 0.1), Vec3::new(0.52, 0.12, 0.02), 0.0);
        }
        bright.cuboid(Vec3::new(-0.48, low - 0.03, back), Vec3::new(0.06, 0.05, 0.2), 0.0);
        trim.cuboid(
            Vec3::new(0.0, self.front_lamp.0 - 0.1, self.front_lamp.1 + 0.005),
            Vec3::new(0.62, 0.16, 0.04),
            0.0,
        );
        // Wheel arches: dark flares over each wheel.
        for z in [-self.axle_z, self.axle_z] {
            trim.hull(
                Vec3::new(0.0, 0.0, z),
                &[
                    (-0.5, low, w + 0.025),
                    (0.5, low, w + 0.025),
                    (0.43, 0.6, w + 0.025),
                    (0.2, 0.74, w + 0.025),
                    (-0.2, 0.74, w + 0.025),
                    (-0.43, 0.6, w + 0.025),
                ],
            );
        }
        // Mirrors at the foot of the windscreen, door handles.
        for side in [-1.0, 1.0] {
            paint.cuboid(Vec3::new(side * (w + 0.08), self.belt - 0.02, z0 + 0.25), Vec3::new(0.16, 0.12, 0.2), 0.0);
            trim.cuboid(Vec3::new(side * (w + 0.15), self.belt - 0.01, z0 + 0.3), Vec3::new(0.02, 0.1, 0.12), 0.0);
            let doors = if self.load_box.is_some() {
                vec![z0 + 0.9]
            } else {
                self.pillars
                    .iter()
                    .map(|p| p - 0.35)
                    .chain([self.pillars.last().copied().unwrap_or(0.0) + 0.6])
                    .collect()
            };
            for z in doors {
                trim.cuboid(Vec3::new(side * (w + 0.005), self.belt - 0.12, z), Vec3::new(0.03, 0.04, 0.16), 0.0);
            }
        }
        [paint, glass, trim, plate, bright]
    }
}

#[derive(Component)]
struct SelectionRing;

#[derive(Component)]
struct SelectionBeacon;

const WHEEL_RADIUS: f32 = 0.33;
/// The radius and height of the cone over a tapped car, and of its beacon in the overview.
const PIN: (f32, f32) = (0.35, 0.8);
const BEACON: (f32, f32) = (6.0, 18.0);
const TRACK_HALF: f32 = 0.82;

fn glow(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, unlit: true, ..default() })
}

/// Far brighter than white.
fn flare(materials: &mut Assets<StandardMaterial>, color: LinearRgba) -> Handle<StandardMaterial> {
    light_film(materials, Color::LinearRgba(color))
}

fn matte(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.6, ..default() })
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut finishes: ResMut<Finishes>,
    mut panels: ResMut<Panels>,
) {
    let [big_lamp, small_lamp] = [(0.34, 0.13), (0.12, 0.09)].map(|(w, h)| meshes.add(Cuboid::new(w, h, 0.05)));
    let shapes = [Body::Hatchback, Body::Sedan, Body::Wagon, Body::Van]
        .into_iter()
        .map(|body| {
            let d = Design::of(body);
            let parts = d.parts().map(|p| p.build());
            let plain = parts.clone().map(|p| meshes.add(p));
            panels.note(&plain[0], &parts[0]);
            panels.note(&plain[1], &parts[1]);
            let fine = fine::body(&d);
            let up_close = [fine.paint, fine.glass, fine.trim, fine.plate, fine.bright];
            let mut up_close = up_close.into_iter().map(|p| meshes.add(p.build()));
            let [paint, glass, trim, plate, bright] =
                plain.map(|plain| Meshes { plain, fine: up_close.next().expect("as many of both") });
            let [[l0, r0], [l1, r1], [l2, r2], [l3, r3]] =
                [fine.head, fine.front_indicator, fine.brake, fine.rear_indicator];
            let lamps = [[l0, l1, l2, l3], [r0, r1, r2, r3]].map(|side| {
                let mut plain = [&big_lamp, &small_lamp, &big_lamp, &small_lamp].into_iter().cloned();
                side.map(|lamp| Meshes {
                    plain: plain.next().expect("as many of both"),
                    fine: meshes.add(lamp.build()),
                })
            });
            let mut beam = MeshParts::default();
            beam.headlight_beam(d.front_lamp.1, FILM_Y - TYRE_Y);
            let (ry, rz) = d.rear_lamp;
            let mut halo = MeshParts::default();
            for side in [-1.0, 1.0] {
                halo.lamp_halo(Vec3::new(side * (d.half_width - 0.33), ry, rz + 0.04), 0.85, 0.45);
            }
            let mut head_flare = MeshParts::default();
            for side in [-1.0, 1.0] {
                let (y, z) = d.front_lamp;
                head_flare.lamp_halo(Vec3::new(side * (d.half_width - 0.33), y, 0.04 - z), 0.75, 0.5);
            }
            let head_flare = head_flare.build().rotated_by(Quat::from_rotation_y(PI));
            let mut road_glow = MeshParts::default();
            road_glow.light_pool(Vec3::new(0.0, FILM_Y - TYRE_Y, rz + 0.8), 2.0);
            let mut shade = MeshParts::default();
            shade.light_pool(Vec3::new(0.0, FILM_Y - TYRE_Y, 0.0), 1.0);
            let shade = shade.build().scaled_by(Vec3::new(d.half_width * 1.7, 1.0, d.rear_lamp.1 * 1.5));
            let shape = Shape {
                shade: meshes.add(shade),
                beam: meshes.add(beam.build()),
                halo: meshes.add(halo.build()),
                head_flare: meshes.add(head_flare),
                road_glow: meshes.add(road_glow.build()),
                paint,
                glass,
                trim,
                plate,
                bright,
                lamps,
                axle_z: d.axle_z,
                front_lamp: d.front_lamp,
                rear_lamp: d.rear_lamp,
                lamp_x: d.half_width - 0.33,
                indicator_x: d.half_width - 0.08,
                wipers: d.wipers(),
                roof_y: d.roof + if d.load_box.is_some() { 0.12 } else { 0.05 },
            };
            (body, shape)
        })
        .collect();
    // A rim on each face of the tyre, with spokes so you can see it turn.
    // Wheel-local: the axle is +Y (the tyre is a Y cylinder turned on its side).
    let mut spokes = MeshParts::default();
    for y in [0.135, -0.15] {
        for k in 0..3 {
            spokes.cuboid(Vec3::Y * y, Vec3::new(0.38, 0.015, 0.05), k as f32 * PI / 3.0);
        }
        spokes.cuboid(Vec3::Y * (y - 0.005), Vec3::new(0.09, 0.025, 0.09), PI / 4.0);
    }
    let [tyre, rim, dark] = fine::wheel().map(|p| meshes.add(p.build()));
    let assets = CarAssets {
        shapes,
        tyre: Meshes { plain: meshes.add(Cylinder::new(WHEEL_RADIUS, 0.24).mesh().resolution(14)), fine: tyre },
        rim: {
            let mesh = Cylinder::new(0.21, 0.27).mesh().resolution(10).build();
            let handle = meshes.add(mesh.clone());
            panels.note(&handle, &mesh);
            Meshes { plain: handle, fine: rim }
        },
        spokes: Meshes { plain: meshes.add(spokes.build()), fine: dark },
        wiper: meshes.add(Cuboid::new(0.03, 1.0, 0.02).mesh().build().translated_by(Vec3::Y * 0.5)),
        pin: meshes.add(Cone::new(PIN.0, PIN.1)),
        beacon: meshes.add(Cone::new(BEACON.0, BEACON.1)),
        glass: materials.add(StandardMaterial {
            base_color: Color::srgb(0.08, 0.11, 0.15),
            perceptual_roughness: 0.12,
            metallic: 0.3,
            reflectance: 0.6,
            ..default()
        }),
        trim: matte(&mut materials, Color::srgb(0.09, 0.09, 0.10)),
        plate: matte(&mut materials, Color::srgb(0.93, 0.92, 0.85)),
        rubber: matte(&mut materials, Color::srgb(0.05, 0.05, 0.05)),
        hub: matte(&mut materials, Color::srgb(0.65, 0.66, 0.68)),
        tap_glow: glow(&mut materials, Color::srgb(0.2, 0.9, 1.0)),
        head_on: glow(&mut materials, Color::srgb(1.0, 0.97, 0.85)),
        head_off: matte(&mut materials, Color::srgb(0.75, 0.75, 0.72)),
        amber_on: glow(&mut materials, Color::srgb(1.0, 0.55, 0.0)),
        amber_off: matte(&mut materials, Color::srgb(0.45, 0.28, 0.05)),
        // Past 1.0 for brightness, but not so far that the tonemapper bleaches it pink.
        red_on: glow(&mut materials, Color::LinearRgba(LinearRgba::rgb(2.2, 0.0, 0.0))),
        red_tail: matte(&mut materials, Color::srgb(0.45, 0.04, 0.04)),
        red_dim: glow(&mut materials, Color::srgb(0.50, 0.03, 0.03)),
        red_halo: light_film(&mut materials, Color::srgba(1.0, 0.08, 0.04, 0.85)),
        head_flare: flare(&mut materials, LinearRgba::rgb(7.0, 6.2, 4.6)),
        brake_flare: flare(&mut materials, LinearRgba::rgb(5.0, 0.10, 0.04)),
        tail_flare: flare(&mut materials, LinearRgba::rgb(1.4, 0.02, 0.01)),
        red_road: light_film(&mut materials, Color::srgba(1.0, 0.05, 0.03, 0.12)),
        beam: light_film(&mut materials, Color::srgba(1.0, 0.95, 0.80, 0.30)),
        shade: materials.add(StandardMaterial {
            base_color: Color::srgba(0.0, 0.0, 0.0, 0.85),
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            ..default()
        }),
        paints: HashMap::new(),
    };
    for (material, finish) in [
        (&assets.glass, Finish::CarGlass),
        (&assets.trim, Finish::Trim),
        (&assets.rubber, Finish::Trim),
        (&assets.hub, Finish::Chrome),
        (&assets.head_off, Finish::Lens),
        (&assets.amber_off, Finish::Lens),
        (&assets.red_tail, Finish::Lens),
    ] {
        finishes.note(material, finish);
    }
    commands.insert_resource(assets);
    for _ in 0..Quality::High.headlights() {
        commands.spawn((
            Headlight,
            crate::shine::everything(),
            SpotLight {
                color: Color::srgb(1.0, 0.95, 0.82),
                intensity: 1_600_000.0,
                range: 70.0,
                inner_angle: 0.15,
                outer_angle: 0.42,
                ..default()
            },
            Transform::default(),
            Visibility::Hidden,
        ));
    }

    // A ring around the selected car, a little above the ground.
    commands.spawn((
        SelectionRing,
        RenderLayers::layer(MARKERS),
        Mesh3d(meshes.add(Annulus::new(3.0, 3.5).mesh().resolution(32))),
        MeshMaterial3d(glow(&mut materials, Color::srgb(1.0, 0.85, 0.1))),
        Transform::from_rotation(Quat::from_rotation_x(-FRAC_PI_2)),
        Visibility::Hidden,
        bevy::light::NotShadowCaster,
    ));
    // Upside-down cone: a map pin over the selected car, in the overview.
    commands.spawn((
        SelectionBeacon,
        RenderLayers::layer(MARKERS),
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
    finishes: &mut Finishes,
    color: [f32; 3],
) -> Handle<StandardMaterial> {
    let key = color.map(f32::to_bits);
    assets
        .paints
        .entry(key)
        .or_insert_with(|| {
            let paint = materials.add(StandardMaterial {
                base_color: Color::srgb(color[0], color[1], color[2]),
                perceptual_roughness: 0.35,
                metallic: 0.2,
                ..default()
            });
            finishes.note(&paint, Finish::Paint);
            paint
        })
        .clone()
}

fn spawn_model(
    commands: &mut Commands,
    assets: &mut CarAssets,
    materials: &mut Assets<StandardMaterial>,
    finishes: &mut Finishes,
    view: &CarView,
) -> CarModel {
    let paint = paint(assets, materials, finishes, view.look.color);
    let a = &*assets;
    let shape = &a.shapes[&view.look.body];
    let root = commands.spawn((Transform::default(), Visibility::default())).id();
    let mut parts = Vec::new();
    for (mesh, material) in [
        (&shape.paint, paint),
        (&shape.glass, a.glass.clone()),
        (&shape.trim, a.trim.clone()),
        (&shape.plate, a.plate.clone()),
        (&shape.bright, a.hub.clone()),
    ] {
        let part = (Mesh3d(mesh.plain.clone()), MeshMaterial3d(material), Transform::default(), ChildOf(root));
        parts.push((commands.spawn(part).id(), mesh.clone()));
    }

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
                Mesh3d(a.tyre.plain.clone()),
                MeshMaterial3d(a.rubber.clone()),
                Transform::from_rotation(Quat::from_rotation_z(FRAC_PI_2)),
                ChildOf(pivot),
            ))
            .id();
        parts.push((wheel, a.tyre.clone()));
        for (mesh, material) in [(&a.rim, &a.hub), (&a.spokes, &a.rubber)] {
            let part =
                (Mesh3d(mesh.plain.clone()), MeshMaterial3d(material.clone()), Transform::default(), ChildOf(wheel));
            parts.push((commands.spawn(part).id(), mesh.clone()));
        }
        wheels.push(wheel);
    }

    let mut lamps = Vec::new();
    let ((fy, fz), (ry, rz)) = (shape.front_lamp, shape.rear_lamp);
    let (lx, ix) = (shape.lamp_x, shape.indicator_x);
    for (side, [head, front, brake, rear]) in [-1.0, 1.0].into_iter().zip(&shape.lamps) {
        let indicator = if side < 0.0 { Lamp::IndicatorLeft } else { Lamp::IndicatorRight };
        for (kind, mesh, x, y, z) in [
            (Lamp::Head, head, side * lx, fy, fz),
            (indicator, front, side * ix, fy, fz),
            (Lamp::Brake, brake, side * lx, ry, rz),
            (indicator, rear, side * ix, ry - 0.13, rz),
        ] {
            let material = lamp_material(a, kind, Glow::Off);
            let e = commands
                .spawn((
                    Mesh3d(mesh.plain.clone()),
                    MeshMaterial3d(material),
                    Transform::from_xyz(x, y, z),
                    ChildOf(root),
                ))
                .id();
            parts.push((e, mesh.clone()));
            lamps.push((e, kind, Glow::Off));
        }
    }
    let wipers = shape.wipers.iter().map(|&wiper| {
        let blade = (Mesh3d(a.wiper.clone()), MeshMaterial3d(a.trim.clone()), wiper.pose(0.0), ChildOf(root));
        (commands.spawn((blade, bevy::light::NotShadowCaster)).id(), wiper)
    });
    let wipers = wipers.collect();
    let beam = commands
        .spawn((
            Mesh3d(shape.beam.clone()),
            MeshMaterial3d(a.beam.clone()),
            Transform::default(),
            Visibility::Hidden,
            ChildOf(root),
            bevy::light::NotShadowCaster,
        ))
        .id();
    let films = [(&shape.halo, &a.red_halo), (&shape.road_glow, &a.red_road), (&shape.shade, &a.shade)];
    let [halo, road_glow, shade] = films.map(|(mesh, material)| {
        commands
            .spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(material.clone()),
                Transform::default(),
                Visibility::Hidden,
                ChildOf(root),
                bevy::light::NotShadowCaster,
            ))
            .id()
    });
    let flares = [(&shape.head_flare, &a.head_flare), (&shape.halo, &a.brake_flare), (&shape.halo, &a.tail_flare)];
    let flares = flares.map(|(mesh, material)| {
        let glare = (Flare, RenderLayers::layer(FLARES), Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()));
        let place = (Transform::default(), Visibility::Hidden, ChildOf(root), bevy::light::NotShadowCaster);
        commands.spawn((glare, place)).id()
    });
    let tap_pin = commands
        .spawn((
            RenderLayers::layer(MARKERS),
            Mesh3d(a.pin.clone()),
            MeshMaterial3d(a.tap_glow.clone()),
            TapPin { car: view.id, radius: PIN.0, height: PIN.1 },
            Transform::from_xyz(0.0, shape.roof_y + 1.0, 0.0).with_rotation(Quat::from_rotation_x(PI)),
            Visibility::Hidden,
            ChildOf(root),
            bevy::light::NotShadowCaster,
        ))
        .id();
    let beacon = commands
        .spawn((
            RenderLayers::layer(MARKERS),
            Mesh3d(a.beacon.clone()),
            MeshMaterial3d(a.tap_glow.clone()),
            TapPin { car: view.id, radius: BEACON.0, height: BEACON.1 },
            Transform::from_rotation(Quat::from_rotation_x(PI)),
            Visibility::Hidden,
            bevy::light::NotShadowCaster,
        ))
        .id();
    CarModel {
        look: view.look.clone(),
        root,
        parts,
        fine: false,
        pivots,
        wheels,
        lamps,
        wipers,
        wipe: 0.0,
        beam,
        halo,
        road_glow,
        shade,
        flares,
        shining: false,
        tap_pin,
        beacon,
    }
}

fn lamp_material(a: &CarAssets, kind: Lamp, glow: Glow) -> Handle<StandardMaterial> {
    match (kind, glow) {
        (Lamp::Head, Glow::On) => a.head_on.clone(),
        (Lamp::Head, _) => a.head_off.clone(),
        (Lamp::IndicatorLeft | Lamp::IndicatorRight, Glow::On) => a.amber_on.clone(),
        (Lamp::IndicatorLeft | Lamp::IndicatorRight, _) => a.amber_off.clone(),
        (Lamp::Brake, Glow::On) => a.red_on.clone(),
        (Lamp::Brake, Glow::Dim) => a.red_dim.clone(),
        (Lamp::Brake, Glow::Off) => a.red_tail.clone(),
    }
}

/// Spawns models for new cars, removes those that are gone, and poses the rest.
#[allow(clippy::too_many_arguments)]
fn sync_cars(
    mut commands: Commands,
    latest: Res<Latest>,
    rig: Res<CameraRig>,
    (daylight, weather): (Res<Daylight>, Res<Weather>),
    mut models: ResMut<CarModels>,
    mut assets: ResMut<CarAssets>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut finishes: ResMut<Finishes>,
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
        let model = models
            .0
            .entry(view.id)
            .or_insert_with(|| spawn_model(&mut commands, &mut assets, &mut materials, &mut finishes, view));
        if let Ok(mut t) = transforms.get_mut(model.root) {
            t.translation = world(view.x, view.y, view.z as f32 + TYRE_Y);
            t.rotation = attitude(view);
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
        // Nobody drives in the dark without lights. But a car that's really simulated
        // shows what it does, or the player couldn't see the switch work.
        let head = l.head || (daylight.dark() || weather.dim()) && !view.real_lamps;
        model.shining = head && daylight.dark();
        for (entity, kind, shown) in &mut model.lamps {
            let on = match kind {
                Lamp::Head => head,
                Lamp::IndicatorLeft => l.left,
                Lamp::IndicatorRight => l.right,
                Lamp::Brake => l.brake,
            };
            let glow = match kind {
                _ if on => Glow::On,
                Lamp::Brake if model.shining => Glow::Dim,
                _ => Glow::Off,
            };
            if glow != *shown
                && let Ok(mut m) = lamp_mats.get_mut(*entity)
            {
                m.0 = lamp_material(&assets, *kind, glow);
                *shown = glow;
            }
        }
        let show = |v: bool| if v { Visibility::Inherited } else { Visibility::Hidden };
        if let Ok(mut vis) = visibility.get_mut(model.beam) {
            vis.set_if_neq(show(model.shining));
        }
        if let Ok(mut vis) = visibility.get_mut(model.halo) {
            vis.set_if_neq(show(l.brake));
        }
        if let Ok(mut vis) = visibility.get_mut(model.road_glow) {
            vis.set_if_neq(show(l.brake && daylight.dark()));
        }
        let glare = [head, l.brake, model.shining && !l.brake].map(|lit| lit && weather.wet());
        for (flare, lit) in model.flares.into_iter().zip(glare) {
            if let Ok(mut vis) = visibility.get_mut(flare) {
                vis.set_if_neq(show(lit));
            }
        }
        if let Ok(mut vis) = visibility.get_mut(model.shade) {
            vis.set_if_neq(show(weather.wet()));
        }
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

/// Within how many metres of the camera cars are detailed. A little further away they stay so,
/// or those at the limit would change all the time.
const FINE: (f32, f32) = (75.0, 85.0);

/// Gives the cars near the camera their detailed meshes, on High and Ultra.
fn refine(
    latest: Res<Latest>,
    settings: Res<Settings>,
    camera: Single<&GlobalTransform, With<MainCamera>>,
    mut models: ResMut<CarModels>,
    mut meshes: Query<&mut Mesh3d>,
) {
    for car in &latest.cars {
        let Some(model) = models.0.get_mut(&car.id) else { continue };
        let limit = if model.fine { FINE.1 } else { FINE.0 };
        let near = world(car.x, car.y, car.z as f32).distance(camera.translation()) < limit;
        let fine = near && settings.quality.detailed();
        if fine == model.fine {
            continue;
        }
        model.fine = fine;
        for (part, both) in &model.parts {
            if let Ok(mut mesh) = meshes.get_mut(*part) {
                mesh.0 = if fine { &both.fine } else { &both.plain }.clone();
            }
        }
    }
}

/// Moves the wipers while it rains. They're no part of any bus, so they tell nothing about it.
fn wipe(
    time: Res<Time>,
    latest: Res<Latest>,
    focus: Res<Focus>,
    weather: Res<Weather>,
    mut models: ResMut<CarModels>,
    mut noises: ResMut<Noises>,
    mut transforms: Query<&mut Transform>,
) {
    noises.wiper = false;
    if latest.control.paused {
        return;
    }
    let target = focus.target(&latest);
    for car in &latest.cars {
        let Some(model) = models.0.get_mut(&car.id) else { continue };
        let driven = match car.engine {
            EngineView::Real { rpm, .. } => rpm > 0.0,
            // Simulated simply, and parked.
            EngineView::Pulling(_) => !(car.real_lamps && car.speed_kph == 0.0),
        };
        let on = *weather == Weather::Rain && driven;
        if !on && model.wipe == 0.0 {
            continue;
        }
        // No two cars keep the same time.
        let secs = WIPE_SECS * (1.0 + (car.id % 7) as f32 * 0.04);
        let before = model.wipe;
        model.wipe += time.delta_secs() / secs;
        // It begins at rest, and turns round half way.
        let stroke = on && (before == 0.0 || model.wipe >= 1.0) || before < 0.5 && model.wipe >= 0.5;
        if stroke && target == Some(car.id) {
            noises.wiper = true;
        }
        if model.wipe >= 1.0 {
            // Switched off, they still finish the stroke.
            model.wipe = if on { model.wipe % 1.0 } else { 0.0 };
        }
        for (blade, wiper) in &model.wipers {
            if let Ok(mut place) = transforms.get_mut(*blade) {
                *place = wiper.pose(model.wipe);
            }
        }
    }
}

/// Takes the car on camera out of its own reflections.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn hide_from_mirror(
    mut commands: Commands,
    latest: Res<Latest>,
    focus: Res<Focus>,
    settings: Res<Settings>,
    models: Res<CarModels>,
    children: Query<&Children>,
    parts: Query<(), (With<Mesh3d>, Without<TapPin>, Without<Flare>)>,
    mut hidden: Local<Option<Entity>>,
) {
    let target = focus.target(&latest).filter(|_| settings.quality == Quality::Ultra);
    let root = target.and_then(|id| models.0.get(&id)).map(|m| m.root);
    if *hidden == root {
        return;
    }
    // A model that was just made has its parts from the next picture on.
    if root.is_some_and(|r| !children.contains(r)) {
        return;
    }
    for (car, hide) in [(hidden.take(), false), (root, true)] {
        let Some(car) = car else { continue };
        for part in children.iter_descendants(car).filter(|&e| parts.contains(e)) {
            if hide {
                commands.entity(part).insert(RenderLayers::layer(OWN_CAR));
            } else {
                commands.entity(part).remove::<RenderLayers>();
            }
        }
    }
    *hidden = root;
}

/// Gives the real lights to the shining cars nearest the camera.
fn aim_headlights(
    latest: Res<Latest>,
    models: Res<CarModels>,
    assets: Res<CarAssets>,
    settings: Res<Settings>,
    camera: Single<&Transform, (With<MainCamera>, Without<Headlight>)>,
    mut lights: Query<(&mut Transform, &mut Visibility), With<Headlight>>,
) {
    let mut near: Vec<(f32, &CarView)> = latest
        .cars
        .iter()
        .filter(|v| models.0.get(&v.id).is_some_and(|m| m.shining))
        .map(|v| (world(v.x, v.y, v.z as f32).distance_squared(camera.translation), v))
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut near = near.into_iter().take(settings.quality.headlights());
    for (mut place, mut visible) in &mut lights {
        let Some((_, car)) = near.next() else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        visible.set_if_neq(Visibility::Visible);
        let (height, z) = assets.shapes[&car.look.body].front_lamp;
        let ahead = attitude(car);
        let lamp = world(car.x, car.y, car.z as f32 + TYRE_Y) + ahead * Vec3::new(0.0, height, z - 0.1);
        // Dipped a little, like a low beam.
        *place = Transform::from_translation(lamp).looking_to(ahead * Vec3::new(0.0, -0.06, -1.0), Vec3::Y);
    }
}

type Marker<'a> = (&'a mut Transform, &'a mut Visibility);

/// How much the selection ring grows and shrinks (a fraction of its size), and how often (Hz).
const RING_PULSE: (f32, f32) = (0.08, 0.8);
/// How high it floats, in metres: over pavements, kerbs and the slope of a ramp, which would
/// cover parts of it.
const RING_HEIGHT: f32 = 0.5;

fn place_markers(
    time: Res<Time>,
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
            t.translation = world(v.x, v.y, v.z as f32 + RING_HEIGHT);
            let (size, hz) = RING_PULSE;
            t.scale = Vec3::splat(1.0 + size * (time.elapsed_secs() * hz * std::f32::consts::TAU).sin());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wipers_stay_on_their_window() {
        for body in [Body::Hatchback, Body::Sedan, Body::Wagon, Body::Van] {
            let d = Design::of(body);
            let wipers = d.wipers();
            assert_eq!(wipers.len(), if matches!(body, Body::Hatchback | Body::Wagon) { 3 } else { 2 });
            for (k, wiper) in wipers.iter().enumerate() {
                for step in 0..=20 {
                    let tip = wiper.pose(step as f32 / 20.0).transform_point(Vec3::Y);
                    let up = (tip.y - d.belt) / (d.roof - d.belt);
                    // The window is narrower at the top.
                    let half = d.half_width - 0.06 - 0.11 * up;
                    assert!((0.0..0.95).contains(&up) && tip.x.abs() < half, "{k} {step}: {tip}");
                    // Just off the glass, on the outside.
                    let (z0, z1, t0, t1) = d.glass;
                    let glass = if k < 2 { z0 + (t0 - z0) * up } else { z1 + (t1 - z1) * up };
                    let outside = if k < 2 { glass - tip.z } else { tip.z - glass };
                    assert!((0.01..0.08).contains(&outside), "{k} {step}: {outside}");
                }
            }
        }
    }
}
