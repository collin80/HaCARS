//! The static world: ground, harbour, road and markings, the traffic light,
//! buildings and trees. Everything is built from primitives at startup (no
//! asset files) and kept low-poly so modest GPUs can run it.

use bevy::asset::RenderAssetUsages;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::mesh::Indices;
use bevy::prelude::*;
use bevy::render::render_resource::PrimitiveTopology;
use vehicle_sim::rng::SimRng;

use crate::sim::track::Track;
use crate::sync::{FrameSet, Latest, TrackRes};

pub const SKY_COLOR: Color = Color::srgb(0.62, 0.76, 0.90);

/// Half the paved width: two 3.5 m lanes plus 0.5 m shoulders.
const ROAD_HALF_WIDTH: f64 = 4.0;
const SIDEWALK_WIDTH: f64 = 3.0;
/// Map y south of which the harbour water starts.
const HARBOUR_EDGE_Y: f64 = -122.0;

/// Converts map coordinates (x east, y north) to Bevy world coordinates.
pub fn world(x: f64, y: f64, height: f32) -> Vec3 {
    Vec3::new(x as f32, height, -y as f32)
}

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (spawn_environment, spawn_road, spawn_traffic_light, spawn_city))
            .add_systems(Update, update_traffic_light.in_set(FrameSet::Apply));
    }
}

/// Accumulates quads into one mesh, so markings and strips are a single draw call.
#[derive(Default)]
struct MeshParts {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

impl MeshParts {
    /// A flat strip following the track from `s0` for `length` metres, between
    /// lateral offsets `(a, b)` (left edge, right edge), at `height`.
    fn strip(&mut self, track: &Track, s0: f64, length: f64, (a, b): (f64, f64), height: f32, step: f64) {
        let n = (length / step).ceil().max(1.0) as usize;
        let base = self.positions.len() as u32;
        for i in 0..=n {
            let s = s0 + length * i as f64 / n as f64;
            let p = track.centerline(s);
            let (nx, ny) = p.left();
            self.positions.push(world(p.x + nx * a, p.y + ny * a, height).into());
            self.positions.push(world(p.x + nx * b, p.y + ny * b, height).into());
            self.normals.extend([[0.0, 1.0, 0.0]; 2]);
            let v = (s / 4.0) as f32;
            self.uvs.extend([[0.0, v], [1.0, v]]);
        }
        for i in 0..n as u32 {
            let (l0, r0, l1, r1) = (base + 2 * i, base + 2 * i + 1, base + 2 * i + 2, base + 2 * i + 3);
            // Counter-clockwise seen from above.
            self.indices.extend([l0, r0, l1, r0, r1, l1]);
        }
    }

    fn build(self) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uvs)
            .with_inserted_indices(Indices::U32(self.indices))
    }
}

fn flat(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.95, ..default() })
}

fn spawn_environment(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        DirectionalLight {
            illuminance: bevy::light::light_consts::lux::AMBIENT_DAYLIGHT,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(0.0, 100.0, 0.0).looking_at(Vec3::new(-0.6, 0.0, -0.9), Vec3::Y),
        CascadeShadowConfigBuilder { maximum_distance: 250.0, first_cascade_far_bound: 25.0, ..default() }.build(),
    ));
    commands.insert_resource(GlobalAmbientLight { color: Color::WHITE, brightness: 450.0, ..default() });

    // Land, and the harbour south of the expressway.
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(1400.0, 1400.0))),
        MeshMaterial3d(flat(&mut materials, Color::srgb(0.42, 0.50, 0.36))),
    ));
    let water_depth = 600.0;
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(1400.0, water_depth))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.16, 0.34, 0.50),
            perceptual_roughness: 0.25,
            ..default()
        })),
        Transform::from_translation(world(0.0, HARBOUR_EDGE_Y - water_depth as f64 / 2.0, 0.02)),
    ));
}

fn spawn_road(
    mut commands: Commands,
    track: Res<TrackRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let t = &track.0;
    let len = t.length();
    let mut spawn = |parts: MeshParts, color: Color| {
        commands.spawn((Mesh3d(meshes.add(parts.build())), MeshMaterial3d(flat(&mut materials, color))));
    };

    let mut asphalt = MeshParts::default();
    asphalt.strip(t, 0.0, len, (ROAD_HALF_WIDTH, -ROAD_HALF_WIDTH), 0.05, 1.0);
    spawn(asphalt, Color::srgb(0.17, 0.17, 0.19));

    let mut sidewalk = MeshParts::default();
    let outer = ROAD_HALF_WIDTH + SIDEWALK_WIDTH;
    sidewalk.strip(t, 0.0, len, (outer, ROAD_HALF_WIDTH), 0.12, 1.0);
    sidewalk.strip(t, 0.0, len, (-ROAD_HALF_WIDTH, -outer), 0.12, 1.0);
    spawn(sidewalk, Color::srgb(0.62, 0.61, 0.58));

    let mut white = MeshParts::default();
    // Edge lines.
    white.strip(t, 0.0, len, (3.65, 3.5), 0.07, 1.0);
    white.strip(t, 0.0, len, (-3.5, -3.65), 0.07, 1.0);
    // Dashed centre line: 3 m dashes, 6 m gaps.
    let mut s = 0.0;
    while s + 3.0 < len {
        white.strip(t, s, 3.0, (0.08, -0.08), 0.07, 1.0);
        s += 9.0;
    }
    // Stop line across the right lane, before the traffic light.
    white.strip(t, t.stop_line_s, 0.5, (0.0, -3.5), 0.075, 0.5);
    spawn(white, Color::srgb(0.92, 0.92, 0.88));
}

/// One of the two lamps in the traffic-light head.
#[derive(Component)]
struct TrafficLamp {
    red: bool,
}

#[derive(Resource)]
struct TrafficLampMaterials {
    red_on: Handle<StandardMaterial>,
    green_on: Handle<StandardMaterial>,
    off: Handle<StandardMaterial>,
}

fn glow(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, unlit: true, ..default() })
}

fn spawn_traffic_light(
    mut commands: Commands,
    track: Res<TrackRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let t = &track.0;
    let p = t.centerline(t.stop_line_s + 1.0);
    let (nx, ny) = p.left();
    let side = -(ROAD_HALF_WIDTH + 0.8);
    let base = world(p.x + nx * side, p.y + ny * side, 0.0);
    // The head faces oncoming traffic, back along the road.
    let facing = Quat::from_rotation_y(p.heading as f32 + std::f32::consts::FRAC_PI_2);

    let mats = TrafficLampMaterials {
        red_on: glow(&mut materials, Color::srgb(1.0, 0.1, 0.05)),
        green_on: glow(&mut materials, Color::srgb(0.1, 1.0, 0.3)),
        off: flat(&mut materials, Color::srgb(0.08, 0.08, 0.08)),
    };
    let dark = flat(&mut materials, Color::srgb(0.12, 0.12, 0.13));
    commands.spawn((
        Mesh3d(meshes.add(Cylinder::new(0.12, 4.6))),
        MeshMaterial3d(dark.clone()),
        Transform::from_translation(base + Vec3::Y * 2.3),
    ));
    let head = commands
        .spawn((
            Mesh3d(meshes.add(Cuboid::new(0.5, 1.2, 0.4))),
            MeshMaterial3d(dark),
            Transform::from_translation(base + Vec3::Y * 4.9).with_rotation(facing),
        ))
        .id();
    let lamp = meshes.add(Sphere::new(0.17));
    for (red, y) in [(true, 0.28), (false, -0.28)] {
        commands.spawn((
            Mesh3d(lamp.clone()),
            MeshMaterial3d(mats.off.clone()),
            Transform::from_xyz(0.0, y, -0.2),
            TrafficLamp { red },
            ChildOf(head),
        ));
    }
    commands.insert_resource(mats);
}

fn update_traffic_light(
    latest: Res<Latest>,
    mats: Res<TrafficLampMaterials>,
    mut lamps: Query<(&TrafficLamp, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let red = latest.car.light_red;
    for (lamp, mut material) in &mut lamps {
        let handle = match (lamp.red, red) {
            (true, true) => &mats.red_on,
            (false, false) => &mats.green_on,
            _ => &mats.off,
        };
        if material.0 != *handle {
            material.0 = handle.clone();
        }
    }
}

/// Distance from a map point to the road centerline (sampled).
fn distance_to_road(samples: &[(f64, f64)], x: f64, y: f64) -> f64 {
    samples.iter().map(|&(sx, sy)| (sx - x).hypot(sy - y)).fold(f64::INFINITY, f64::min)
}

fn spawn_city(
    mut commands: Commands,
    track: Res<TrackRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let samples: Vec<(f64, f64)> = track.0.sample(4.0).into_iter().map(|(_, p)| (p.x, p.y)).collect();
    let mut rng = SimRng::new(0xC17E);
    let cube = meshes.add(Cuboid::new(1.0, 1.0, 1.0));
    let palette: Vec<Handle<StandardMaterial>> = [
        (0.70, 0.68, 0.64),
        (0.55, 0.57, 0.60),
        (0.78, 0.72, 0.60),
        (0.45, 0.47, 0.52),
        (0.66, 0.55, 0.48),
        (0.82, 0.82, 0.80),
    ]
    .iter()
    .map(|&(r, g, b)| flat(&mut materials, Color::srgb(r, g, b)))
    .collect();
    let trunk = meshes.add(Cylinder::new(0.25, 2.0));
    let crown = meshes.add(Cone::new(1.8, 4.5));
    let bark = flat(&mut materials, Color::srgb(0.36, 0.25, 0.16));
    let leaves = flat(&mut materials, Color::srgb(0.20, 0.42, 0.20));

    let cell = 22.0;
    let mut y = HARBOUR_EDGE_Y + 30.0;
    while y < 360.0 {
        let mut x = -430.0;
        while x < 430.0 {
            let jx = x + (rng.next_f64() - 0.5) * 6.0;
            let jy = y + (rng.next_f64() - 0.5) * 6.0;
            let w = 9.0 + rng.next_f64() * 9.0;
            let d = 8.0 + rng.next_f64() * 9.0;
            let clearance = distance_to_road(&samples, jx, jy) - (w.max(d) * 0.71);
            let downtown = jx.abs() < 230.0 && jy.abs() < 100.0;
            let roll = rng.next_f64();
            if clearance > ROAD_HALF_WIDTH + SIDEWALK_WIDTH + 2.0 && roll < if downtown { 0.85 } else { 0.55 } {
                let h = if downtown { 14.0 + rng.next_f64() * 34.0 } else { 6.0 + rng.next_f64() * 16.0 };
                let material = palette[rng.below(palette.len() as u64) as usize].clone();
                commands.spawn((
                    Mesh3d(cube.clone()),
                    MeshMaterial3d(material),
                    Transform::from_translation(world(jx, jy, h as f32 / 2.0))
                        .with_scale(Vec3::new(w as f32, h as f32, d as f32)),
                ));
            } else if clearance > 3.0 && roll < 0.8 {
                // A small group of trees in the gap.
                for _ in 0..1 + rng.below(3) {
                    let tx = jx + (rng.next_f64() - 0.5) * 8.0;
                    let ty = jy + (rng.next_f64() - 0.5) * 8.0;
                    if distance_to_road(&samples, tx, ty) < ROAD_HALF_WIDTH + SIDEWALK_WIDTH + 2.0 {
                        continue;
                    }
                    commands.spawn((
                        Mesh3d(trunk.clone()),
                        MeshMaterial3d(bark.clone()),
                        Transform::from_translation(world(tx, ty, 1.0)),
                    ));
                    commands.spawn((
                        Mesh3d(crown.clone()),
                        MeshMaterial3d(leaves.clone()),
                        Transform::from_translation(world(tx, ty, 4.2)),
                    ));
                }
            }
            x += cell;
        }
        y += cell;
    }

    // Street lights along the right-hand sidewalk.
    let pole = meshes.add(Cylinder::new(0.08, 6.0));
    let lamp_head = meshes.add(Cuboid::new(0.3, 0.15, 1.2));
    let metal = flat(&mut materials, Color::srgb(0.35, 0.36, 0.38));
    let t = &track.0;
    let mut s = 10.0;
    while s < t.length() {
        let p = t.centerline(s);
        let (nx, ny) = p.left();
        let off = -(ROAD_HALF_WIDTH + 1.0);
        let base = world(p.x + nx * off, p.y + ny * off, 0.0);
        let rot = Quat::from_rotation_y(p.heading as f32);
        commands.spawn((
            Mesh3d(pole.clone()),
            MeshMaterial3d(metal.clone()),
            Transform::from_translation(base + Vec3::Y * 3.0),
        ));
        commands.spawn((
            Mesh3d(lamp_head.clone()),
            MeshMaterial3d(metal.clone()),
            // Local -Z points across the road, toward the lanes.
            Transform::from_translation(base + Vec3::Y * 6.0 + rot * Vec3::new(0.0, 0.0, -0.6)).with_rotation(rot),
        ));
        s += 40.0;
    }
}
