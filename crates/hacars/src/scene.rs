//! The static world, built from the road network at start-up: ground and
//! harbour, streets and junctions, the expressway, markings, traffic lights,
//! buildings, trees and street lights.
//!
//! No asset files: everything is primitives, merged into one mesh per
//! material, so a modest integrated GPU draws the whole city in a couple of
//! dozen draw calls. Only the traffic-light lamps are separate entities,
//! because they change colour.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};

use bevy::asset::RenderAssetUsages;
use bevy::light::CascadeShadowConfigBuilder;
use bevy::mesh::Indices;
use bevy::prelude::*;
use bevy::render::render_resource::PrimitiveTopology;
use vehicle_sim::rng::SimRng;

use crate::sim::geom::{Path, Pose2};
use crate::sim::roads::{
    Dir, JUNCTION_HALF, LANE_WIDTH, LaneKind, Light, RoadKind, RoadNetwork, SIDEWALK_WIDTH, STREET_HALF_WIDTH,
};
use crate::sync::{FrameSet, Latest, NetRes};

pub const SKY_COLOR: Color = Color::srgb(0.62, 0.76, 0.90);

const HALF_LANE: f64 = LANE_WIDTH / 2.0;
/// Expressway shoulder, right of the outer lane.
const SHOULDER: f64 = 1.5;
const ROAD_Y: f32 = 0.05;
const MARK_Y: f32 = 0.07;
const WALK_Y: f32 = 0.14;

/// Converts map coordinates (x east, y north) to Bevy world coordinates.
pub fn world(x: f64, y: f64, height: f32) -> Vec3 {
    Vec3::new(x as f32, height, -y as f32)
}

/// Rotation that turns a model's forward (-Z) to a map heading.
pub fn heading_rotation(heading: f64) -> Quat {
    Quat::from_rotation_y(heading as f32 - FRAC_PI_2)
}

pub struct ScenePlugin;

impl Plugin for ScenePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, (spawn_environment, spawn_roads, spawn_traffic_lights, spawn_city))
            .add_systems(Update, update_traffic_lights.in_set(FrameSet::Apply));
    }
}

/// Accumulates triangles into one mesh, so a whole class of scenery is a
/// single draw call.
#[derive(Default)]
pub struct MeshParts {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    indices: Vec<u32>,
}

impl MeshParts {
    /// A flat strip along `path` from `s0` to `s1`, between lateral offsets
    /// `(a, b)` (left edge, right edge; positive is left), at `height`.
    fn strip(&mut self, path: &Path, (s0, s1): (f64, f64), (a, b): (f64, f64), height: f32) {
        let length = s1 - s0;
        if length <= 0.0 {
            return;
        }
        let step = if path.min_radius().is_some() { 1.0 } else { length };
        let n = (length / step).ceil().max(1.0) as usize;
        let base = self.positions.len() as u32;
        for i in 0..=n {
            let s = s0 + length * i as f64 / n as f64;
            let p = path.pose_at(s);
            let (l, r) = (p.shifted(a), p.shifted(b));
            self.positions.push(world(l.x, l.y, height).into());
            self.positions.push(world(r.x, r.y, height).into());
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

    /// Dashes along a path: `dash` metres painted, then `gap` metres not.
    fn dashes(&mut self, path: &Path, (s0, s1): (f64, f64), offsets: (f64, f64), dash: f64, gap: f64) {
        let mut s = s0;
        while s + dash <= s1 {
            self.strip(path, (s, s + dash), offsets, MARK_Y);
            s += dash + gap;
        }
    }

    /// A flat axis-aligned rectangle in map coordinates.
    fn rect(&mut self, (x0, y0): (f64, f64), (x1, y1): (f64, f64), height: f32) {
        let base = self.positions.len() as u32;
        for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
            self.positions.push(world(x, y, height).into());
            self.normals.push([0.0, 1.0, 0.0]);
            self.uvs.push([x as f32 / 4.0, y as f32 / 4.0]);
        }
        // Counter-clockwise seen from above (world +Y).
        self.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// A box with its base centred on `base`, turned by `yaw` about the vertical.
    pub fn cuboid(&mut self, base: Vec3, size: Vec3, yaw: f32) {
        let rot = Quat::from_rotation_y(yaw);
        let h = size / 2.0;
        let centre = base + Vec3::Y * h.y;
        // Each face: normal, and two axes spanning it.
        let faces = [
            (Vec3::X, Vec3::NEG_Z, Vec3::Y),
            (Vec3::NEG_X, Vec3::Z, Vec3::Y),
            (Vec3::Y, Vec3::Z, Vec3::X),
            (Vec3::NEG_Y, Vec3::X, Vec3::Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
        ];
        for (n, u, v) in faces {
            let base_i = self.positions.len() as u32;
            let c = n * h;
            let (du, dv) = (u * h, v * h);
            for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let p = centre + rot * (c + du * su + dv * sv);
                self.positions.push(p.into());
                self.normals.push((rot * n).into());
                self.uvs.push([(su + 1.0) / 2.0, (sv + 1.0) / 2.0]);
            }
            // u × v = n for every face above, so this winding faces outward.
            self.indices.extend([base_i, base_i + 1, base_i + 2, base_i, base_i + 2, base_i + 3]);
        }
    }

    /// A low-poly upright prism or cone (flat-shaded sides, and a top cap
    /// unless it comes to a point).
    pub fn prism(&mut self, base: Vec3, r_bottom: f32, r_top: f32, height: f32, sides: u32) {
        let ring = |i: u32, r: f32, y: f32| {
            let a = i as f32 / sides as f32 * TAU;
            base + Vec3::new(a.cos() * r, y, a.sin() * r)
        };
        for i in 0..sides {
            let (b0, b1) = (ring(i, r_bottom, 0.0), ring(i + 1, r_bottom, 0.0));
            let (t0, t1) = (ring(i, r_top, height), ring(i + 1, r_top, height));
            let n = (b1 - b0).cross(t0 - b0).normalize_or(Vec3::Y);
            let n = if n.dot(b0 - base) < 0.0 { -n } else { n };
            let i0 = self.positions.len() as u32;
            for p in [b0, b1, t1, t0] {
                self.positions.push(p.into());
                self.normals.push(n.into());
                self.uvs.push([0.0, 0.0]);
            }
            // Outward-facing winding, seen from outside.
            self.indices.extend([i0, i0 + 2, i0 + 1, i0, i0 + 3, i0 + 2]);
        }
        if r_top > 0.0 {
            let c = self.positions.len() as u32;
            self.positions.push((base + Vec3::Y * height).into());
            self.normals.push([0.0, 1.0, 0.0]);
            self.uvs.push([0.0, 0.0]);
            for i in 0..=sides {
                self.positions.push(ring(i, r_top, height).into());
                self.normals.push([0.0, 1.0, 0.0]);
                self.uvs.push([0.0, 0.0]);
            }
            for i in 0..sides {
                self.indices.extend([c, c + 2 + i, c + 1 + i]);
            }
        }
    }

    pub fn build(self) -> Mesh {
        Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD)
            .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.positions)
            .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals)
            .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uvs)
            .with_inserted_indices(Indices::U32(self.indices))
    }

    fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

pub fn flat(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.95, ..default() })
}

fn glow(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, unlit: true, ..default() })
}

fn spawn_parts(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    material: Handle<StandardMaterial>,
    parts: MeshParts,
    shadows: bool,
) {
    if parts.is_empty() {
        return;
    }
    let mut e = commands.spawn((Mesh3d(meshes.add(parts.build())), MeshMaterial3d(material)));
    if !shadows {
        e.insert(bevy::light::NotShadowCaster);
    }
}

/// The city's extent, with a margin: (min x, min y, max x, max y).
fn extent(net: &RoadNetwork) -> (f64, f64, f64, f64) {
    let (x0, _, x1, y1) = net.grid;
    (x0 - 120.0, net.expressway_y - 40.0, x1 + 120.0, y1 + 120.0)
}

fn spawn_environment(
    mut commands: Commands,
    net: Res<NetRes>,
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
        CascadeShadowConfigBuilder { maximum_distance: 220.0, first_cascade_far_bound: 25.0, ..default() }.build(),
    ));
    commands.insert_resource(GlobalAmbientLight { color: Color::WHITE, brightness: 450.0, ..default() });

    let (cx, cy) = ((net.0.grid.0 + net.0.grid.2) / 2.0, (net.0.grid.1 + net.0.grid.3) / 2.0);
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(3000.0, 3000.0))),
        MeshMaterial3d(flat(&mut materials, Color::srgb(0.42, 0.50, 0.36))),
        Transform::from_translation(world(cx, cy, 0.0)),
    ));
    // The quay, then the harbour south of the expressway.
    let quay = net.0.expressway_y - (LANE_WIDTH * 2.0 + SHOULDER + 1.0);
    let mut concrete = MeshParts::default();
    concrete.rect((cx - 1500.0, quay - 6.0), (cx + 1500.0, quay), 0.04);
    spawn_parts(&mut commands, &mut meshes, flat(&mut materials, Color::srgb(0.58, 0.57, 0.54)), concrete, false);
    let water_depth = 1400.0;
    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(3000.0, water_depth))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.16, 0.34, 0.50),
            perceptual_roughness: 0.25,
            ..default()
        })),
        Transform::from_translation(world(cx, quay - 6.0 - water_depth as f64 / 2.0, 0.03)),
    ));
}

fn spawn_roads(
    mut commands: Commands,
    net: Res<NetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let net = &net.0;
    let mut asphalt = MeshParts::default();
    let mut walk = MeshParts::default();
    let mut white = MeshParts::default();
    let mut yellow = MeshParts::default();

    for lane in &net.lanes {
        if lane.is_connector() {
            continue;
        }
        let p = &lane.path;
        let len = p.length();
        match net.roads[lane.road].kind {
            RoadKind::Street | RoadKind::Avenue => {
                let kerb = -(STREET_HALF_WIDTH - HALF_LANE);
                asphalt.strip(p, (0.0, len), (HALF_LANE, kerb), ROAD_Y);
                walk.strip(p, (0.0, len), (kerb, kerb - SIDEWALK_WIDTH), WALK_Y);
                // Each direction paints its half of the double yellow centre line.
                yellow.strip(p, (0.0, len), (HALF_LANE - 0.06, HALF_LANE - 0.18), MARK_Y);
                // The edge of the travel lane, beside the parking strip.
                white.dashes(p, (1.0, len - 1.0), (-HALF_LANE + 0.06, -HALF_LANE - 0.06), 5.0, 1.0);
            }
            RoadKind::Expressway | RoadKind::Ramp => {
                asphalt.strip(p, (0.0, len), (HALF_LANE + 0.05, -HALF_LANE - SHOULDER), ROAD_Y);
                if lane.lane_line_left {
                    white.dashes(p, (62.0, len - 62.0), (HALF_LANE + 0.06, HALF_LANE - 0.06), 3.0, 9.0);
                } else {
                    yellow.strip(p, (0.0, len), (HALF_LANE - 0.06, HALF_LANE - 0.18), MARK_Y);
                }
                if lane.yield_to.is_empty() && net.roads[lane.road].kind == RoadKind::Ramp {
                    white.strip(p, (0.0, len), (-HALF_LANE - 0.1, -HALF_LANE - 0.22), MARK_Y);
                }
                if !lane.yield_to.is_empty() {
                    white.strip(p, (60.0, len - 60.0), (-HALF_LANE - 0.1, -HALF_LANE - 0.22), MARK_Y);
                }
            }
        }
    }

    // Junction boxes: asphalt, raised corners, stop lines and crossings.
    let h = JUNCTION_HALF;
    let r = STREET_HALF_WIDTH;
    for jn in &net.junctions {
        let (x, y) = (jn.x, jn.y);
        asphalt.rect((x - h, y - h), (x + h, y + h), ROAD_Y);
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let (ax, bx) = if sx > 0.0 { (x + r, x + h) } else { (x - h, x - r) };
            let (ay, by) = if sy > 0.0 { (y + r, y + h) } else { (y - h, y - r) };
            walk.rect((ax, ay), (bx, by), WALK_Y);
        }
        for d in Dir::ALL {
            let (dx, dy) = d.vector();
            if !jn.arms.contains(&d) {
                // No road this way: pavement across the gap.
                let (cx, cy) = (x + dx * (r + h) / 2.0, y + dy * (r + h) / 2.0);
                let (hx, hy) = if dx != 0.0 { ((h - r) / 2.0, r) } else { (r, (h - r) / 2.0) };
                walk.rect((cx - hx, cy - hy), (cx + hx, cy + hy), WALK_Y);
                continue;
            }
            if jn.signal.is_none() {
                continue;
            }
            // Zebra crossing across the arm, in the box.
            let mut k = -r + 0.6;
            while k + 0.5 < r {
                let along = (h - 2.6, h - 0.4);
                let (x0, x1, y0, y1) = if dx != 0.0 {
                    let a = (x + dx * along.0, x + dx * along.1);
                    (a.0.min(a.1), a.0.max(a.1), y + k, y + k + 0.5)
                } else {
                    let a = (y + dy * along.0, y + dy * along.1);
                    (x + k, x + k + 0.5, a.0.min(a.1), a.0.max(a.1))
                };
                white.rect((x0, y0), (x1, y1), MARK_Y);
                k += 1.1;
            }
        }
        if jn.signal.is_some() {
            for a in &jn.approaches {
                let p = &net.lanes[a.lane_in].path;
                let len = p.length();
                white.strip(p, (len - 0.5, len), (HALF_LANE, -HALF_LANE), MARK_Y + 0.003);
            }
        }
    }

    let road = flat(&mut materials, Color::srgb(0.17, 0.17, 0.19));
    let pavement = flat(&mut materials, Color::srgb(0.62, 0.61, 0.58));
    let paint_white = flat(&mut materials, Color::srgb(0.92, 0.92, 0.88));
    let paint_yellow = flat(&mut materials, Color::srgb(0.90, 0.72, 0.18));
    spawn_parts(&mut commands, &mut meshes, road, asphalt, false);
    spawn_parts(&mut commands, &mut meshes, pavement, walk, false);
    spawn_parts(&mut commands, &mut meshes, paint_white, white, false);
    spawn_parts(&mut commands, &mut meshes, paint_yellow, yellow, false);
}

/// One lamp in a traffic-light head.
#[derive(Component)]
struct TrafficLamp {
    junction: usize,
    approach: usize,
    color: Light,
}

#[derive(Resource)]
struct TrafficLampMaterials {
    red_on: Handle<StandardMaterial>,
    amber_on: Handle<StandardMaterial>,
    green_on: Handle<StandardMaterial>,
    off: Handle<StandardMaterial>,
}

fn spawn_traffic_lights(
    mut commands: Commands,
    net: Res<NetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mats = TrafficLampMaterials {
        red_on: glow(&mut materials, Color::srgb(1.0, 0.1, 0.05)),
        amber_on: glow(&mut materials, Color::srgb(1.0, 0.65, 0.0)),
        green_on: glow(&mut materials, Color::srgb(0.1, 1.0, 0.3)),
        off: flat(&mut materials, Color::srgb(0.08, 0.08, 0.08)),
    };
    let mut metal = MeshParts::default();
    let lamp = meshes.add(Sphere::new(0.15).mesh().ico(1).expect("small icosphere"));
    for (j, jn) in net.0.junctions.iter().enumerate() {
        if jn.signal.is_none() {
            continue;
        }
        for (i, a) in jn.approaches.iter().enumerate() {
            // On the near-side corner, facing the drivers who stop here.
            let stop = net.0.lanes[a.lane_in].path.end();
            let side = stop.shifted(-(STREET_HALF_WIDTH - HALF_LANE + 1.2));
            let base = world(side.x, side.y, 0.0);
            let facing = Quat::from_rotation_y(stop.heading as f32 + FRAC_PI_2);
            metal.prism(base, 0.12, 0.10, 4.4, 6);
            metal.cuboid(base + Vec3::Y * 4.0, Vec3::new(0.5, 1.5, 0.4), stop.heading as f32 + FRAC_PI_2);
            for (color, dy) in [(Light::Red, 0.45), (Light::Amber, 0.0), (Light::Green, -0.45)] {
                let pos = base + Vec3::Y * (4.75 + dy) + facing * Vec3::new(0.0, 0.0, -0.21);
                commands.spawn((
                    Mesh3d(lamp.clone()),
                    MeshMaterial3d(mats.off.clone()),
                    Transform::from_translation(pos),
                    TrafficLamp { junction: j, approach: i, color },
                    bevy::light::NotShadowCaster,
                ));
            }
        }
    }
    let dark = flat(&mut materials, Color::srgb(0.12, 0.12, 0.13));
    spawn_parts(&mut commands, &mut meshes, dark, metal, true);
    commands.insert_resource(mats);
}

fn update_traffic_lights(
    latest: Res<Latest>,
    net: Res<NetRes>,
    mats: Res<TrafficLampMaterials>,
    mut lamps: Query<(&TrafficLamp, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let t = latest.car.now.as_secs_f64();
    for (lamp, mut material) in &mut lamps {
        let lit = net.0.junctions[lamp.junction].light(lamp.approach, t) == lamp.color;
        let handle = match (lit, lamp.color) {
            (false, _) => &mats.off,
            (true, Light::Red) => &mats.red_on,
            (true, Light::Amber) => &mats.amber_on,
            (true, Light::Green) => &mats.green_on,
        };
        if material.0 != *handle {
            material.0 = handle.clone();
        }
    }
}

/// A road sample point (x, y) and the clearance it needs.
type Sample = (f64, f64, f64);

/// Road sample points in 25 m cells, each with the clearance it needs.
struct RoadIndex {
    cells: HashMap<(i32, i32), Vec<Sample>>,
}

const CELL: f64 = 25.0;
const MAX_CLEARANCE: f64 = 12.0;

impl RoadIndex {
    fn new(net: &RoadNetwork) -> Self {
        let mut cells: HashMap<(i32, i32), Vec<Sample>> = HashMap::new();
        let mut add = |x: f64, y: f64, clear: f64| {
            cells.entry(((x / CELL).floor() as i32, (y / CELL).floor() as i32)).or_default().push((x, y, clear));
        };
        for lane in &net.lanes {
            let clear = match lane.kind {
                LaneKind::Connector { .. } => JUNCTION_HALF,
                LaneKind::Road => match net.roads[lane.road].kind {
                    RoadKind::Street | RoadKind::Avenue => STREET_HALF_WIDTH - HALF_LANE + SIDEWALK_WIDTH,
                    RoadKind::Expressway | RoadKind::Ramp => HALF_LANE + SHOULDER + 3.0,
                },
            };
            for (_, p) in lane.path.sample(3.0) {
                add(p.x, p.y, clear);
            }
        }
        for jn in &net.junctions {
            add(jn.x, jn.y, JUNCTION_HALF * 1.42);
        }
        Self { cells }
    }

    /// How far a circle at (x, y) is clear of every road's verge (negative: overlapping).
    fn clearance(&self, x: f64, y: f64) -> f64 {
        let (cx, cy) = ((x / CELL).floor() as i32, (y / CELL).floor() as i32);
        let mut best = f64::INFINITY;
        for dx in -1..=1 {
            for dy in -1..=1 {
                for &(px, py, clear) in self.cells.get(&(cx + dx, cy + dy)).into_iter().flatten() {
                    best = best.min((px - x).hypot(py - y) - clear);
                }
            }
        }
        best.min(CELL - MAX_CLEARANCE)
    }
}

fn spawn_city(
    mut commands: Commands,
    net: Res<NetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let net = &net.0;
    let index = RoadIndex::new(net);
    let mut rng = SimRng::new(0xC17E);
    let palette = [
        (0.70, 0.68, 0.64),
        (0.55, 0.57, 0.60),
        (0.78, 0.72, 0.60),
        (0.45, 0.47, 0.52),
        (0.66, 0.55, 0.48),
        (0.82, 0.82, 0.80),
    ];
    let mut buildings: Vec<MeshParts> = palette.iter().map(|_| MeshParts::default()).collect();
    let mut roofs = MeshParts::default();
    let mut trunks = MeshParts::default();
    let mut crowns = MeshParts::default();

    let (gx0, gy0, gx1, gy1) = net.grid;
    let (cx, cy) = ((gx0 + gx1) / 2.0, (gy0 + gy1) / 2.0);
    let (x_min, _, x_max, y_max) = extent(net);
    let y_min = net.expressway_y + LANE_WIDTH * 2.0 + SHOULDER + 4.0;
    let cell = 21.0;
    let mut y = y_min;
    while y < y_max {
        let mut x = x_min;
        while x < x_max {
            let jx = x + (rng.next_f64() - 0.5) * 5.0;
            let jy = y + (rng.next_f64() - 0.5) * 5.0;
            let w = 9.0 + rng.next_f64() * 8.0;
            let d = 8.0 + rng.next_f64() * 8.0;
            let footprint = w.max(d) * 0.71;
            let clear = index.clearance(jx, jy) - footprint;
            let inside = jx > gx0 - 40.0 && jx < gx1 + 40.0 && jy > gy0 - 5.0 && jy < gy1 + 40.0;
            let downtown = ((jx - cx) / (gx1 - gx0)).abs() < 0.3 && ((jy - cy) / (gy1 - gy0)).abs() < 0.35;
            let roll = rng.next_f64();
            if clear > 1.0 && inside && roll < if downtown { 0.9 } else { 0.7 } {
                let h = if downtown { 16.0 + rng.next_f64() * 34.0 } else { 6.0 + rng.next_f64() * 14.0 };
                let k = rng.below(palette.len() as u64) as usize;
                let base = world(jx, jy, 0.0);
                buildings[k].cuboid(base, Vec3::new(w as f32, h as f32, d as f32), 0.0);
                if downtown && rng.below(2) == 0 {
                    // A plant room on the roof.
                    roofs.cuboid(base + Vec3::Y * h as f32, Vec3::new(w as f32 * 0.4, 2.5, d as f32 * 0.4), 0.0);
                }
            } else if index.clearance(jx, jy) > 2.5 && roll < 0.75 {
                for _ in 0..1 + rng.below(3) {
                    let tx = jx + (rng.next_f64() - 0.5) * 9.0;
                    let ty = jy + (rng.next_f64() - 0.5) * 9.0;
                    if index.clearance(tx, ty) < 2.0 || ty < y_min {
                        continue;
                    }
                    let scale = 0.8 + rng.next_f64() as f32 * 0.5;
                    let base = world(tx, ty, 0.0);
                    trunks.prism(base, 0.25, 0.2, 2.0 * scale, 5);
                    crowns.prism(base + Vec3::Y * 1.7 * scale, 1.8 * scale, 0.0, 4.5 * scale, 6);
                }
            }
            x += cell;
        }
        y += cell;
    }

    // Street lights along the right-hand pavement, and along the expressway.
    let mut poles = MeshParts::default();
    for lane in &net.lanes {
        let (offset, every) = match (lane.kind, net.roads[lane.road].kind) {
            (LaneKind::Connector { .. }, _) => continue,
            (_, RoadKind::Street | RoadKind::Avenue) => (-(STREET_HALF_WIDTH - HALF_LANE + 0.7), 38.0),
            (_, RoadKind::Expressway) if !lane.yield_to.is_empty() => (-(HALF_LANE + SHOULDER + 0.8), 45.0),
            _ => continue,
        };
        let len = lane.path.length();
        let mut s = 12.0;
        while s < len - 8.0 {
            let p: Pose2 = lane.path.pose_at(s);
            let foot = p.shifted(offset);
            let base = world(foot.x, foot.y, 0.0);
            poles.prism(base, 0.09, 0.07, 6.0, 5);
            let arm = p.shifted(offset + 0.7);
            poles.cuboid(world(arm.x, arm.y, 5.9), Vec3::new(1.4, 0.15, 0.3), p.heading as f32 + FRAC_PI_2);
            s += every;
        }
    }

    for (parts, &(r, g, b)) in buildings.into_iter().zip(&palette) {
        let m = flat(&mut materials, Color::srgb(r, g, b));
        spawn_parts(&mut commands, &mut meshes, m, parts, true);
    }
    let m = flat(&mut materials, Color::srgb(0.40, 0.41, 0.43));
    spawn_parts(&mut commands, &mut meshes, m, roofs, true);
    let m = flat(&mut materials, Color::srgb(0.36, 0.25, 0.16));
    spawn_parts(&mut commands, &mut meshes, m, trunks, true);
    let m = flat(&mut materials, Color::srgb(0.20, 0.42, 0.20));
    spawn_parts(&mut commands, &mut meshes, m, crowns, true);
    let m = flat(&mut materials, Color::srgb(0.35, 0.36, 0.38));
    spawn_parts(&mut commands, &mut meshes, m, poles, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buildings_stay_off_the_roads() {
        let net = RoadNetwork::city(1);
        let index = RoadIndex::new(&net);
        let jn = &net.junctions[7];
        assert!(index.clearance(jn.x, jn.y) < 0.0, "a junction is not a building site");
        assert!(index.clearance(jn.x + 60.0, jn.y + 50.0) > 3.0, "mid-block is");
    }

    #[test]
    fn flat_parts_face_up() {
        let mut parts = MeshParts::default();
        parts.rect((0.0, 0.0), (2.0, 3.0), 0.0);
        let path = Path::builder(Pose2::new(0.0, 0.0, 1.0)).arc(10.0, 1.0).build();
        parts.strip(&path, (0.0, 5.0), (1.0, -1.0), 0.0);
        for tri in parts.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(parts.positions[tri[k] as usize]));
            assert!((b - a).cross(c - a).y > 0.0);
        }
    }

    #[test]
    fn cuboid_faces_point_outward() {
        let mut parts = MeshParts::default();
        parts.cuboid(Vec3::ZERO, Vec3::ONE, 0.3);
        for tri in parts.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(parts.positions[tri[k] as usize]));
            let n = (b - a).cross(c - a);
            let centre = (a + b + c) / 3.0 - Vec3::Y * 0.5;
            assert!(n.dot(centre) > 0.0, "inward face at {centre}");
        }
    }

    #[test]
    fn prism_faces_point_outward() {
        let mut parts = MeshParts::default();
        parts.prism(Vec3::ZERO, 1.0, 0.5, 2.0, 6);
        for tri in parts.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(parts.positions[tri[k] as usize]));
            let n = (b - a).cross(c - a);
            let centre = (a + b + c) / 3.0 - Vec3::Y * 1.0;
            assert!(n.dot(centre) > 0.0, "inward face at {centre}");
        }
    }
}
