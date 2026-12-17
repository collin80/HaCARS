//! The static world, built from the road network whenever there's a new one: ground and
//! harbour, streets and junctions, the expressway, markings, traffic lights,
//! buildings, trees, street lights and billboards.
//!
//! No asset files: the ground's textures are drawn in code (`surfaces.rs`), and everything is primitives, merged into one mesh per
//! material, so a modest integrated GPU draws the whole city in a couple of
//! dozen draw calls. Only the traffic-light lamps are separate entities,
//! because they change colour.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};

use bevy::asset::RenderAssetUsages;
use bevy::ecs::schedule::ScheduleConfigs;
use bevy::ecs::system::ScheduleSystem;
use bevy::light::{CascadeShadowConfig, CascadeShadowConfigBuilder};
use bevy::mesh::Indices;
use bevy::prelude::*;
use bevy::render::render_resource::PrimitiveTopology;
use vehicle_sim::rng::SimRng;

use crate::daylight::{AfterDark, Sun};
use crate::sim::cities::CityType;
use crate::sim::geom::{Path, Pose2};
use crate::sim::roads::{
    Dir, JUNCTION_HALF, LANE_WIDTH, Lane, LaneId, LaneKind, Light, RoadKind, RoadNetwork, SIDEWALK_WIDTH,
    STREET_HALF_WIDTH,
};
use crate::sync::{FrameSet, Latest, NetRes};

mod billboards;
mod places;
mod surfaces;

use billboards::{Billboards, Built, Sites};
use surfaces::Surfaces;

const HALF_LANE: f64 = LANE_WIDTH / 2.0;
/// Expressway shoulder, right of the outer lane.
const SHOULDER: f64 = 1.5;
/// The road surface, above the ground (and above a deck).
const ROAD_Y: f32 = 0.05;
const MARK_Y: f32 = 0.07;
/// Where cars' tyres touch: just above the markings (the highest is a stop line, at
/// `MARK_Y + 0.003`), or the paint would cover their tyres wherever they stand on it.
pub const TYRE_Y: f32 = MARK_Y + 0.005;
/// Light lying on the road: above the paint, and below where tyres touch, or the bottoms of
/// tyres show through it and cars look sunk in the road.
pub const FILM_Y: f32 = MARK_Y + 0.004;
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
        app.add_systems(Startup, (spawn_sun, surfaces::draw_surfaces, billboards::paint_billboards))
            .add_systems(Update, build_city().in_set(FrameSet::Start).after(crate::game::follow))
            .add_systems(Update, update_traffic_lights.in_set(FrameSet::Apply));
    }
}

/// What's built from the road network, and goes when there's another.
#[derive(Component, Default)]
pub struct Scenery;

/// Clears the old city away and builds the new one, whenever there's a new road network.
fn build_city() -> ScheduleConfigs<ScheduleSystem> {
    (clear_city, (spawn_environment, spawn_roads, spawn_traffic_lights, spawn_city))
        .chain()
        .run_if(resource_changed::<NetRes>)
}

fn clear_city(mut commands: Commands, old: Query<Entity, With<Scenery>>) {
    for entity in &old {
        commands.entity(entity).despawn();
    }
}

/// Accumulates triangles into one mesh, so a whole class of scenery is a
/// single draw call.
#[derive(Default)]
pub struct MeshParts {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    /// Opacity per corner, for meshes made of light. Empty in all others.
    alphas: Vec<f32>,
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
        // Gentle bends need fewer pieces.
        let step = path.min_radius().map_or(length, |r| (r / 25.0).clamp(1.0, 4.0));
        let n = (length / step).ceil().max(1.0) as usize;
        let base = self.positions.len() as u32;
        for i in 0..=n {
            let s = s0 + length * i as f64 / n as f64;
            let p = path.pose_at(s);
            let (l, r) = (p.shifted(a), p.shifted(b));
            self.positions.push(world(l.x, l.y, height).into());
            self.positions.push(world(r.x, r.y, height).into());
            self.normals.extend([[0.0, 1.0, 0.0]; 2]);
            // In metres, across and along.
            self.uvs.extend([[a as f32, s as f32], [b as f32, s as f32]]);
        }
        for i in 0..n as u32 {
            let (l0, r0, l1, r1) = (base + 2 * i, base + 2 * i + 1, base + 2 * i + 2, base + 2 * i + 3);
            // Counter-clockwise seen from above.
            self.indices.extend([l0, r0, l1, r0, r1, l1]);
        }
    }

    /// Lays the texture over everything from above, in metres, whatever the parts are. Then
    /// there's no seam between them.
    fn laid_from_above(mut self) -> Self {
        self.uvs = self.positions.iter().map(|p| [p[0], p[2]]).collect();
        self
    }

    /// Lifts everything added since `first` onto the deck of `lane`'s road.
    fn lift(&mut self, first: usize, net: &RoadNetwork, lane: LaneId) {
        let Some(deck) = &net.roads[net.lanes[lane].road].deck else { return };
        for p in &mut self.positions[first..] {
            p[1] += deck.height(deck.distance(f64::from(p[0]), f64::from(-p[2]))) as f32;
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
            self.uvs.push([x as f32, -y as f32]);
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

    /// One flat-shaded triangle, wound to face away from `inside`.
    pub fn tri(&mut self, a: Vec3, b: Vec3, c: Vec3, inside: Vec3) {
        let mut n = (b - a).cross(c - a);
        let (b, c) = if n.dot((a + b + c) / 3.0 - inside) < 0.0 {
            n = -n;
            (c, b)
        } else {
            (b, c)
        };
        let n = n.normalize_or(Vec3::Y);
        let i = self.positions.len() as u32;
        for p in [a, b, c] {
            self.positions.push(p.into());
            self.normals.push(n.into());
            self.uvs.push([0.0, 0.0]);
        }
        self.indices.extend([i, i + 1, i + 2]);
    }

    /// A solid made by extruding a convex side profile across its width:
    /// each point is `(z, y, half_width)`, in order around the outline, so a
    /// half-width that shrinks with height makes sides that lean in. Built
    /// symmetric about x = `at.x`, then moved by `at`.
    pub fn hull(&mut self, at: Vec3, profile: &[(f32, f32, f32)]) {
        let side = |s: f32, (z, y, w): (f32, f32, f32)| at + Vec3::new(s * w, y, z);
        let n = profile.len();
        let inside = profile.iter().fold(Vec3::ZERO, |acc, &(z, y, _)| acc + Vec3::new(0.0, y, z)) / n as f32 + at;
        for s in [-1.0, 1.0] {
            for i in 1..n - 1 {
                self.tri(side(s, profile[0]), side(s, profile[i]), side(s, profile[i + 1]), inside);
            }
        }
        for i in 0..n {
            let (p, q) = (profile[i], profile[(i + 1) % n]);
            let (a, b, c, d) = (side(-1.0, p), side(1.0, p), side(1.0, q), side(-1.0, q));
            if (a - d).length_squared() + (b - c).length_squared() > 1e-8 {
                self.tri(a, b, c, inside);
                self.tri(a, c, d, inside);
            }
        }
    }

    /// A vertical panel standing just off a wall: centre, outward normal
    /// (horizontal), width and height.
    pub fn panel(&mut self, centre: Vec3, normal: Vec3, width: f32, height: f32) {
        let u = Vec3::Y.cross(normal).normalize() * (width / 2.0);
        let v = Vec3::Y * (height / 2.0);
        let i = self.positions.len() as u32;
        for p in [centre - u - v, centre + u - v, centre + u + v, centre - u + v] {
            self.positions.push(p.into());
            self.normals.push(normal.into());
            self.uvs.push([0.0, 0.0]);
        }
        // (u, v) spans the panel with u × v along the normal: counter-clockwise from outside.
        self.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
    }

    /// A panel with a picture on it.
    fn picture(&mut self, centre: Vec3, normal: Vec3, width: f32, height: f32) {
        self.panel(centre, normal, width, height);
        let first = self.uvs.len() - 4;
        self.uvs[first..].copy_from_slice(&[[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]);
    }

    /// An upright eight-sided plate, such as a stop sign's.
    fn octagon(&mut self, centre: Vec3, normal: Vec3, radius: f32) {
        let u = Vec3::Y.cross(normal).normalize();
        let corner = |k: i32| {
            let (sin, cos) = ((k as f32 + 0.5) / 8.0 * TAU).sin_cos();
            centre + (u * cos + Vec3::Y * sin) * radius
        };
        for k in 0..8 {
            self.tri(centre, corner(k), corner(k + 1), centre - normal);
        }
    }

    /// A round pool of light on the ground, fading to nothing at its rim.
    pub fn light_pool(&mut self, centre: Vec3, radius: f32) {
        self.light_pool_in_bands(centre, radius, Vec3::X, &[(f32::NEG_INFINITY, centre.y)]);
    }

    /// A pool of light on ground that is higher in some places than others: it's cut along
    /// lines at right angles to `across` (a unit vector on the ground). Each band is
    /// `(from, height)`: from `from` metres along `across` from the centre on, until the next
    /// band begins, the light lies at `height`.
    pub fn light_pool_in_bands(&mut self, centre: Vec3, radius: f32, across: Vec3, bands: &[(f32, f32)]) {
        const SIDES: u32 = 14;
        const RINGS: [(f32, f32); 3] = [(0.35, 0.8), (0.7, 0.3), (1.0, 0.0)];
        // The disc as triangles: where each corner is from the centre, and how bright.
        let ring = |k: usize, i: u32| {
            let (r, alpha) = RINGS[k];
            let (sin, cos) = (i as f32 / SIDES as f32 * TAU).sin_cos();
            (Vec3::new(cos, 0.0, -sin) * r * radius, alpha)
        };
        let mut triangles = Vec::new();
        for i in 0..SIDES {
            let j = (i + 1) % SIDES;
            triangles.push([(Vec3::ZERO, 1.0), ring(0, i), ring(0, j)]);
            for k in 0..RINGS.len() - 1 {
                triangles.push([ring(k, i), ring(k + 1, i), ring(k + 1, j)]);
                triangles.push([ring(k, i), ring(k + 1, j), ring(k, j)]);
            }
        }
        for (n, &(from, height)) in bands.iter().enumerate() {
            let to = bands.get(n + 1).map_or(f32::INFINITY, |b| b.0);
            for triangle in &triangles {
                // Keep what's between the two lines, and lay it at the band's height.
                let kept = clip(clip(triangle.to_vec(), across, from, 1.0), across, to, -1.0);
                if kept.len() < 3 {
                    continue;
                }
                let first = self.positions.len() as u32;
                for (at, alpha) in kept.iter() {
                    self.light(Vec3::new(centre.x + at.x, height, centre.z + at.z), *alpha);
                }
                for k in 1..kept.len() as u32 - 1 {
                    self.indices.extend([first, first + k, first + k + 1]);
                }
            }
        }
    }

    /// The glow round a lit lamp: an upright oval facing backwards (+Z), fading out at its rim.
    pub fn lamp_halo(&mut self, centre: Vec3, width: f32, height: f32) {
        const SIDES: u32 = 16;
        const RINGS: [(f32, f32); 2] = [(0.4, 0.55), (1.0, 0.0)];
        let first = self.positions.len() as u32;
        self.light(centre, 1.0);
        for (r, alpha) in RINGS {
            for i in 0..SIDES {
                let (sin, cos) = (i as f32 / SIDES as f32 * TAU).sin_cos();
                self.light(centre + Vec3::new(cos * width, sin * height, 0.0) * r * 0.5, alpha);
            }
        }
        for i in 0..SIDES {
            let j = (i + 1) % SIDES;
            self.indices.extend([first, first + 1 + i, first + 1 + j]);
            let (a, b) = (first + 1, first + 1 + SIDES);
            self.indices.extend([a + i, b + i, b + j, a + i, b + j, a + j]);
        }
    }

    /// What headlights draw on the road: a fan from `z` forwards (-Z).
    pub fn headlight_beam(&mut self, z: f32, height: f32) {
        // How far ahead, how wide to each side, how bright.
        const ROWS: [(f32, f32, f32); 5] =
            [(0.3, 0.9, 0.0), (4.0, 1.7, 0.8), (13.0, 3.3, 0.6), (25.0, 5.2, 0.3), (40.0, 7.0, 0.0)];
        const ACROSS: [(f32, f32); 5] = [(-1.0, 0.0), (-0.55, 0.8), (0.0, 1.0), (0.55, 0.8), (1.0, 0.0)];
        let first = self.positions.len() as u32;
        for (ahead, width, bright) in ROWS {
            for (side, part) in ACROSS {
                self.light(Vec3::new(side * width, height, z - ahead), bright * part);
            }
        }
        let n = ACROSS.len() as u32;
        for row in 0..ROWS.len() as u32 - 1 {
            for i in 0..n - 1 {
                let (a, b) = (first + row * n + i, first + (row + 1) * n + i);
                self.indices.extend([a, a + 1, b + 1, a, b + 1, b]);
            }
        }
    }

    /// One corner of something made of light, facing up.
    fn light(&mut self, at: Vec3, alpha: f32) {
        self.positions.push(at.into());
        self.normals.push([0.0, 1.0, 0.0]);
        self.uvs.push([0.0, 0.0]);
        self.alphas.push(alpha);
    }

    pub fn build(self) -> Mesh {
        let colors: Vec<[f32; 4]> = self.alphas.iter().map(|&a| [1.0, 1.0, 1.0, a]).collect();
        let mesh =
            Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD)
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, self.positions)
                .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, self.normals)
                .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, self.uvs)
                .with_inserted_indices(Indices::U32(self.indices));
        if colors.is_empty() { mesh } else { mesh.with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors) }
    }

    fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Cut into squares if it's spread over a large city, so that what's out of sight isn't
    /// drawn. Otherwise it stays one.
    fn tiles(self) -> Vec<Self> {
        const LARGE: f32 = 2200.0;
        const TILE: f32 = 450.0;
        let span = |k: usize| {
            let at = || self.positions.iter().map(|p| p[k]);
            at().fold(f32::NEG_INFINITY, f32::max) - at().fold(f32::INFINITY, f32::min)
        };
        if self.is_empty() || span(0).max(span(2)) < LARGE {
            return vec![self];
        }
        let mut tiles: std::collections::BTreeMap<(i32, i32), (Self, HashMap<u32, u32>)> = Default::default();
        for tri in self.indices.chunks(3) {
            let p = self.positions[tri[0] as usize];
            let (tile, known) = tiles.entry(((p[0] / TILE).floor() as i32, (p[2] / TILE).floor() as i32)).or_default();
            for &i in tri {
                let index = *known.entry(i).or_insert_with(|| {
                    let k = i as usize;
                    tile.positions.push(self.positions[k]);
                    tile.normals.push(self.normals[k]);
                    tile.uvs.push(self.uvs[k]);
                    tile.alphas.extend(self.alphas.get(k));
                    tile.positions.len() as u32 - 1
                });
                tile.indices.push(index);
            }
        }
        tiles.into_values().map(|(tile, _)| tile).collect()
    }
}

/// The part of a flat polygon (corners with a brightness) on one side of a line: where
/// `side * (at · across - line)` is at least 0.
fn clip(polygon: Vec<(Vec3, f32)>, across: Vec3, line: f32, side: f32) -> Vec<(Vec3, f32)> {
    if !line.is_finite() {
        return polygon;
    }
    let inside = |p: &(Vec3, f32)| side * (p.0.dot(across) - line);
    let mut kept = Vec::new();
    for (k, a) in polygon.iter().enumerate() {
        let b = &polygon[(k + 1) % polygon.len()];
        let (da, db) = (inside(a), inside(b));
        if da >= 0.0 {
            kept.push(*a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            kept.push((a.0.lerp(b.0, t), a.1 + (b.1 - a.1) * t));
        }
    }
    kept
}

pub fn flat(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial { base_color: color, perceptual_roughness: 0.95, ..default() })
}

/// Light falling on something: it's added to what's already drawn there.
pub fn light_film(materials: &mut Assets<StandardMaterial>, color: Color) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial {
        base_color: color,
        unlit: true,
        alpha_mode: AlphaMode::Add,
        fog_enabled: false,
        ..default()
    })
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
    for tile in parts.tiles() {
        let mut e = commands.spawn((Scenery, Mesh3d(meshes.add(tile.build())), MeshMaterial3d(material.clone())));
        if !shadows {
            e.insert(bevy::light::NotShadowCaster);
        }
    }
}

/// A part of the map: min x, min y, max x, max y.
type Area = (f64, f64, f64, f64);

fn within(area: Area, x: f64, y: f64) -> bool {
    x > area.0 && x < area.2 && y > area.1 && y < area.3
}

/// How far the land and the sea go.
fn land_size(net: &RoadNetwork) -> f64 {
    (net.grid.2 - net.grid.0 + 2200.0).max(3000.0)
}

/// Shadows up to `distance` metres away.
pub fn shadow_cascades(distance: f32) -> CascadeShadowConfig {
    CascadeShadowConfigBuilder { maximum_distance: distance, first_cascade_far_bound: 25.0, ..default() }.build()
}

fn spawn_sun(mut commands: Commands) {
    // `daylight.rs` sets the sky, the sun and the ambient light.
    commands.spawn((
        Sun,
        DirectionalLight { shadow_maps_enabled: true, ..default() },
        Transform::default(),
        shadow_cascades(220.0), // until the settings are applied
    ));
}

fn spawn_environment(
    mut commands: Commands,
    net: Res<NetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    surfaces: Res<Surfaces>,
) {
    let (cx, cy) = ((net.0.grid.0 + net.0.grid.2) / 2.0, (net.0.grid.1 + net.0.grid.3) / 2.0);
    let size = land_size(&net.0);
    commands.spawn((
        Scenery,
        Mesh3d(meshes.add(surfaces::meadow(world(cx, cy, 0.0), size as f32))),
        MeshMaterial3d(surfaces.grass.clone()),
    ));
    if !net.0.kind.by_the_sea() {
        return;
    }
    // The quay, then the harbour south of the expressway.
    let quay = net.0.expressway_y - (LANE_WIDTH * 2.0 + SHOULDER + 1.0);
    let mut concrete = MeshParts::default();
    concrete.rect((cx - size / 2.0, quay - 6.0), (cx + size / 2.0, quay), 0.04);
    spawn_parts(&mut commands, &mut meshes, flat(&mut materials, Color::srgb(0.58, 0.57, 0.54)), concrete, false);
    let water_depth = 1400.0;
    commands.spawn((
        Scenery,
        Mesh3d(meshes.add(Plane3d::default().mesh().size(size as f32, water_depth))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgb(0.16, 0.34, 0.50),
            perceptual_roughness: 0.25,
            ..default()
        })),
        Transform::from_translation(world(cx, quay - 6.0 - water_depth as f64 / 2.0, 0.03)),
    ));
}

/// How far the asphalt of one direction reaches into the other's. In a bend their edges
/// don't quite meet, and grass would show between them.
const OVERLAP: f64 = 0.05;
/// How far a country road's asphalt goes on beyond its edge line.
const VERGE: f64 = 0.4;

/// One lane of an expressway or a ramp. On a deck its markings need more pieces, to follow
/// the slope.
fn expressway_lane(net: &RoadNetwork, id: LaneId, deck: bool, [asphalt, white, yellow]: [&mut MeshParts; 3]) {
    let lane = &net.lanes[id];
    let p = &lane.path;
    let len = p.length();
    let strip = |parts: &mut MeshParts, (s0, s1): (f64, f64), across: (f64, f64), height: f32| {
        let n = if deck { ((s1 - s0) / 4.0).ceil().max(1.0) as usize } else { 1 };
        let at = |k: usize| s0 + (s1 - s0) * k as f64 / n as f64;
        for k in 0..n {
            parts.strip(p, (at(k), at(k + 1)), across, height);
        }
    };
    strip(asphalt, (0.0, len), (HALF_LANE + 0.05, -HALF_LANE - SHOULDER), ROAD_Y);
    // A ramp beside the right lane, between two expressways.
    let ramp = net.roads[lane.road].kind == RoadKind::Ramp;
    if ramp && !(lane.same_start.is_empty() && lane.same_end.is_empty()) {
        strip(white, (0.0, len), (-HALF_LANE - 0.1, -HALF_LANE - 0.22), MARK_Y);
        return;
    }
    // Markings stop where lanes part and join.
    let begins = if lane.begins_right { 62.0 } else { 0.0 };
    let ends = if lane.ends_left { 62.0 } else { 0.0 };
    if lane.lane_line_left {
        white.dashes(p, (begins, len - ends), (HALF_LANE + 0.06, HALF_LANE - 0.06), 3.0, 9.0);
    } else {
        strip(yellow, (0.0, len), (HALF_LANE - 0.06, HALF_LANE - 0.18), MARK_Y);
    }
    if ramp {
        strip(white, (0.0, len), (-HALF_LANE - 0.1, -HALF_LANE - 0.22), MARK_Y);
    }
    if lane.right_lane {
        let mouth = |same: &[LaneId]| if same.is_empty() { 0.0 } else { 45.0 };
        let from = if lane.begins_right { 60.0 } else { mouth(&lane.same_start) };
        let to = len - if lane.ends_left { 60.0 } else { mouth(&lane.same_end) };
        if to > from {
            strip(white, (from, to), (-HALF_LANE - 0.1, -HALF_LANE - 0.22), MARK_Y);
        }
    }
}

fn spawn_roads(
    mut commands: Commands,
    net: Res<NetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    surfaces: Res<Surfaces>,
) {
    let net = &net.0;
    let mut asphalt = MeshParts::default();
    let mut walk = MeshParts::default();
    let mut white = MeshParts::default();
    let mut yellow = MeshParts::default();

    let mut gravel = MeshParts::default();
    for (id, lane) in net.lanes.iter().enumerate() {
        let country = net.roads[lane.road].kind == RoadKind::Country;
        if lane.is_connector() {
            if matches!(lane.kind, LaneKind::Connector { junction, .. } if net.rural(&net.junctions[junction])) {
                // No box there, only the ways across.
                let width = HALF_LANE + VERGE;
                asphalt.strip(&lane.path, (0.0, lane.path.length()), (width, -width), ROAD_Y);
            }
            continue;
        }
        let p = &lane.path;
        if lane.rise.is_some() {
            places::ramp(net, id, &mut asphalt, &mut white, &mut yellow);
            continue;
        }
        if net.roads[lane.road].deck.is_some() {
            let first = [asphalt.positions.len(), white.positions.len(), yellow.positions.len()];
            expressway_lane(net, id, true, [&mut asphalt, &mut white, &mut yellow]);
            for (parts, first) in [&mut asphalt, &mut white, &mut yellow].into_iter().zip(first) {
                parts.lift(first, net, id);
            }
            continue;
        }
        if country {
            let len = p.length();
            asphalt.strip(p, (0.0, len), (HALF_LANE + OVERLAP, -HALF_LANE - VERGE), ROAD_Y);
            gravel.strip(p, (0.0, len), (-HALF_LANE - VERGE, -(STREET_HALF_WIDTH - HALF_LANE)), ROAD_Y);
            white.strip(p, (0.0, len), (-HALF_LANE + 0.05, -HALF_LANE - 0.07), MARK_Y);
            yellow.dashes(p, (2.0, len - 2.0), (HALF_LANE, HALF_LANE - 0.07), 3.0, 5.0);
            continue;
        }
        let len = p.length();
        match net.roads[lane.road].kind {
            RoadKind::Street | RoadKind::Avenue => {
                let kerb = -(STREET_HALF_WIDTH - HALF_LANE);
                // It goes on below the raised pavement, or grass shows under the kerb.
                asphalt.strip(p, (0.0, len), (HALF_LANE + OVERLAP, kerb - SIDEWALK_WIDTH + 0.3), ROAD_Y);
                walk.strip(p, (0.0, len), (kerb, kerb - SIDEWALK_WIDTH), WALK_Y);
                // Each direction paints its half of the double yellow centre line.
                yellow.strip(p, (0.0, len), (HALF_LANE - 0.06, HALF_LANE - 0.18), MARK_Y);
                // The edge of the travel lane, beside the parking strip.
                white.dashes(p, (1.0, len - 1.0), (-HALF_LANE + 0.06, -HALF_LANE - 0.06), 5.0, 1.0);
            }
            RoadKind::Expressway | RoadKind::Ramp => {
                expressway_lane(net, id, false, [&mut asphalt, &mut white, &mut yellow]);
            }
            RoadKind::Country => {}
        }
    }

    // Junction boxes: asphalt, raised corners, stop lines and crossings.
    let h = JUNCTION_HALF;
    let r = STREET_HALF_WIDTH;
    for jn in &net.junctions {
        let (x, y) = (jn.x, jn.y);
        if jn.signal.is_some() || jn.all_way_stop {
            for a in &jn.approaches {
                let p = &net.lanes[a.lane_in].path;
                let len = p.length();
                white.strip(p, (len - 0.5, len), (HALF_LANE, -HALF_LANE), MARK_Y + 0.003);
            }
        }
        if net.rural(jn) {
            continue;
        }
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
            if jn.signal.is_none() && !jn.all_way_stop {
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
    }

    let paint_white = flat(&mut materials, Color::srgb(0.92, 0.92, 0.88));
    let paint_yellow = flat(&mut materials, Color::srgb(0.90, 0.72, 0.18));
    spawn_parts(&mut commands, &mut meshes, surfaces.asphalt.clone(), asphalt.laid_from_above(), false);
    spawn_parts(&mut commands, &mut meshes, surfaces.paving.clone(), walk, false);
    spawn_parts(&mut commands, &mut meshes, paint_white, white, false);
    spawn_parts(&mut commands, &mut meshes, paint_yellow, yellow, false);
    spawn_parts(&mut commands, &mut meshes, surfaces.gravel.clone(), gravel.laid_from_above(), false);
    let (mut concrete, mut surface) = (MeshParts::default(), MeshParts::default());
    places::viaducts(net, &mut concrete, &mut surface);
    let grey = flat(&mut materials, Color::srgb(0.60, 0.60, 0.58));
    spawn_parts(&mut commands, &mut meshes, grey, concrete, true);
    spawn_parts(&mut commands, &mut meshes, surfaces.deck.clone(), surface.laid_from_above(), false);
}

/// One lamp in a traffic-light head.
#[derive(Component)]
#[require(Scenery)]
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
    let (mut red, mut plates) = (MeshParts::default(), MeshParts::default());
    for jn in net.0.junctions.iter().filter(|jn| jn.all_way_stop) {
        for a in &jn.approaches {
            let stop = net.0.lanes[a.lane_in].path.end();
            let side = stop.shifted(-(STREET_HALF_WIDTH - HALF_LANE + 0.8));
            let base = world(side.x, side.y, 0.0);
            let (fx, fy) = stop.forward();
            let to_driver = Vec3::new(-fx as f32, 0.0, fy as f32);
            metal.prism(base, 0.05, 0.05, 2.9, 5);
            plates.octagon(base + Vec3::Y * 2.5 + to_driver * 0.07, to_driver, 0.46);
            red.octagon(base + Vec3::Y * 2.5 + to_driver * 0.08, to_driver, 0.41);
            metal.octagon(base + Vec3::Y * 2.5 - to_driver * 0.06, -to_driver, 0.46);
            // Too small to read, but it's what the sign says.
            plates.panel(base + Vec3::Y * 2.5 + to_driver * 0.09, to_driver, 0.56, 0.16);
        }
    }
    for (parts, (r, g, b)) in [(red, (0.75, 0.08, 0.08)), (plates, (0.93, 0.93, 0.93))] {
        let m = flat(&mut materials, Color::srgb(r, g, b));
        spawn_parts(&mut commands, &mut meshes, m, parts, false);
    }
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
        Self::of(net, |_| true)
    }

    /// Of some of the lanes, and all junctions.
    fn of(net: &RoadNetwork, wanted: impl Fn(&Lane) -> bool) -> Self {
        let mut cells: HashMap<(i32, i32), Vec<Sample>> = HashMap::new();
        let mut add = |x: f64, y: f64, clear: f64| {
            cells.entry(((x / CELL).floor() as i32, (y / CELL).floor() as i32)).or_default().push((x, y, clear));
        };
        for lane in net.lanes.iter().filter(|l| wanted(l)) {
            let clear = match lane.kind {
                LaneKind::Connector { .. } => JUNCTION_HALF,
                LaneKind::Road => match net.roads[lane.road].kind {
                    RoadKind::Street | RoadKind::Avenue | RoadKind::Country => {
                        STREET_HALF_WIDTH - HALF_LANE + SIDEWALK_WIDTH
                    }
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

/// The city's building and tree meshes, one per material.
#[derive(Default)]
struct CityParts {
    walls: Vec<MeshParts>,
    houses: Vec<MeshParts>,
    windows: MeshParts,
    /// Rooms with the light on, in front of the windows: warm and cool.
    lit: [MeshParts; 2],
    curtain: MeshParts,
    frame: MeshParts,
    roof_tiles: MeshParts,
    plant: MeshParts,
    trunks: MeshParts,
    conifers: MeshParts,
    broadleaves: MeshParts,
    /// Where the buildings are, and the trees, which are drawn once the billboards are up.
    built: Vec<Built>,
    trees: Vec<Tree>,
}

struct Tree {
    base: Vec3,
    scale: f32,
    /// The radius of its crown, if it has leaves.
    crown: Option<f32>,
}

const FLOOR: f32 = 3.3;

/// How a building's façades are glazed.
#[derive(Clone, Copy, PartialEq)]
enum Facade {
    /// Office: a strip of glass along every floor.
    Ribbon,
    /// Flats: rows of separate windows.
    Punched,
    /// A glass tower with a band at every floor.
    Curtain,
}

impl CityParts {
    /// The four walls of a box at `base` (centre of its footprint), as
    /// (outward normal, centre of the wall at ground level, wall length).
    fn faces(base: Vec3, w: f32, d: f32) -> [(Vec3, Vec3, f32); 4] {
        [
            (Vec3::X, base + Vec3::X * (w / 2.0), d),
            (Vec3::NEG_X, base - Vec3::X * (w / 2.0), d),
            (Vec3::Z, base + Vec3::Z * (d / 2.0), w),
            (Vec3::NEG_Z, base - Vec3::Z * (d / 2.0), w),
        ]
    }

    /// Windows on every wall from `y0` up to `top`, a floor at a time.
    fn glaze(&mut self, base: Vec3, (w, d): (f32, f32), (y0, top): (f32, f32), facade: Facade) {
        for (n, centre, len) in Self::faces(base, w, d) {
            let c = centre + n * 0.03;
            let u = Vec3::Y.cross(n).normalize();
            let mut y = y0;
            while y + 2.2 < top {
                self.light_rooms(c + Vec3::Y * (y + 1.57), n, len, facade);
                match facade {
                    Facade::Ribbon => self.windows.panel(c + Vec3::Y * (y + 1.55), n, len - 1.4, 1.5),
                    Facade::Punched => {
                        let bays = ((len - 1.2) / 3.0).floor().max(1.0);
                        let pitch = (len - 1.2) / bays;
                        for b in 0..bays as i32 {
                            let along = -(len - 1.2) / 2.0 + pitch * (b as f32 + 0.5);
                            self.windows.panel(c + u * along + Vec3::Y * (y + 1.6), n, pitch.min(3.0) * 0.45, 1.5);
                        }
                    }
                    Facade::Curtain => {}
                }
                y += FLOOR;
            }
        }
    }

    /// Lights up some of the rooms behind one wall of one floor, whose windows are centred on `c`.
    fn light_rooms(&mut self, c: Vec3, n: Vec3, len: f32, facade: Facade) {
        // Dice of their own, thrown by place, so that the city itself stays as it was.
        let seed = [c.x, c.y, c.z].iter().fold(0x11F0, |h: u64, v| h.rotate_left(21) ^ u64::from(v.to_bits()));
        let mut dice = SimRng::new(seed);
        let u = Vec3::Y.cross(n).normalize();
        let (span, width, height) = match facade {
            Facade::Ribbon => (len - 1.4, 0.94, 1.4),
            Facade::Punched => (len - 1.2, 0.43, 1.42),
            Facade::Curtain => (len - 0.6, 0.94, 2.3),
        };
        let bays = (span / 3.0).floor().max(1.0);
        let pitch = span / bays;
        for b in 0..bays as i32 {
            let (on, cool) = (dice.below(100) < 32, dice.below(4) == 0);
            if on {
                let at = c + n * 0.02 + u * (pitch * (b as f32 + 0.5) - span / 2.0);
                self.lit[usize::from(cool)].panel(at, n, pitch.min(3.0) * width, height);
            }
        }
    }

    fn building(&mut self, rng: &mut SimRng, base: Vec3, (w, d, h): (f32, f32, f32), colour: usize, downtown: bool) {
        let facade = match rng.below(10) {
            _ if h > 30.0 && rng.below(2) == 0 => Facade::Curtain,
            0..=4 if downtown => Facade::Ribbon,
            0..=2 => Facade::Ribbon,
            _ => Facade::Punched,
        };
        self.note(base, (w, d, h), facade != Facade::Curtain);
        let size = Vec3::new(w, h, d);
        let mut start = 0.6;
        if facade == Facade::Curtain {
            self.curtain.cuboid(base, size, 0.0);
            let mut y = FLOOR;
            while y < h - 1.0 {
                self.frame.cuboid(base + Vec3::Y * y, Vec3::new(w + 0.12, 0.35, d + 0.12), 0.0);
                y += FLOOR;
            }
            for (n, centre, len) in Self::faces(base, w, d) {
                let mut y = 0.35;
                while y + FLOOR < h {
                    self.light_rooms(centre + n * 0.02 + Vec3::Y * (y + 1.5), n, len, facade);
                    y += FLOOR;
                }
            }
        } else {
            self.walls[colour].cuboid(base, size, 0.0);
            if downtown {
                // Shopfronts along the ground floor, under a fascia.
                for (n, centre, len) in Self::faces(base, w, d) {
                    self.windows.panel(centre + n * 0.03 + Vec3::Y * 1.65, n, len - 1.0, 2.7);
                }
                self.frame.cuboid(base + Vec3::Y * 3.3, Vec3::new(w + 0.16, 0.45, d + 0.16), 0.0);
                start = 4.0;
            }
            self.glaze(base, (w, d), (start, h), facade);
        }
        // A parapet round the roof, and what lives up there.
        let top = base + Vec3::Y * h;
        for (n, centre, len) in Self::faces(top, w, d) {
            let along = Vec3::Y.cross(n).abs();
            let size = along * len + n.abs() * 0.3 + Vec3::Y * 0.8;
            self.frame.cuboid(centre - n * 0.15, size, 0.0);
        }
        match rng.below(4) {
            0 | 1 if downtown => {
                self.plant.cuboid(top + Vec3::new(w * 0.1, 0.0, -d * 0.1), Vec3::new(w * 0.4, 2.6, d * 0.35), 0.0);
            }
            2 => {
                let at = top + Vec3::new(-w * 0.2, 0.0, d * 0.2);
                for (dx, dz) in [(-0.7, -0.7), (0.7, -0.7), (0.7, 0.7), (-0.7, 0.7)] {
                    self.frame.cuboid(at + Vec3::new(dx, 0.0, dz), Vec3::new(0.15, 1.6, 0.15), 0.0);
                }
                self.plant.prism(at + Vec3::Y * 1.6, 1.2, 1.2, 2.2, 8);
                self.plant.prism(at + Vec3::Y * 3.8, 1.25, 0.0, 0.7, 8);
            }
            3 if h > 30.0 => {
                self.frame.prism(top, 0.12, 0.05, 9.0, 4);
            }
            _ => {}
        }
    }

    /// A house with a pitched roof, its ridge along x.
    fn house(&mut self, rng: &mut SimRng, base: Vec3, (w, d): (f32, f32), colour: usize) {
        let (w, d) = if d > w { (d, w) } else { (w, d) };
        let h = 3.2 + rng.below(2) as f32 * FLOOR;
        self.note(base, (w, d, h), false);
        self.houses[colour].cuboid(base, Vec3::new(w, h, d), 0.0);
        let rise = d * 0.32;
        let overhang = 0.45;
        // The gable ends in wall colour, the roof planes in tiles over them.
        self.houses[colour].hull(base, &[(-d / 2.0, h, w / 2.0), (d / 2.0, h, w / 2.0), (0.0, h + rise, w / 2.0)]);
        let e = 0.04;
        self.roof_tiles.hull(
            base,
            &[
                (-d / 2.0 - overhang, h - 0.15, w / 2.0 + overhang),
                (-d / 2.0 - overhang, h - 0.15 + 0.2, w / 2.0 + overhang),
                (0.0, h + rise + 0.2 + e, w / 2.0 + overhang),
                (0.0, h + rise + e, w / 2.0 + overhang),
            ],
        );
        self.roof_tiles.hull(
            base,
            &[
                (d / 2.0 + overhang, h - 0.15, w / 2.0 + overhang),
                (d / 2.0 + overhang, h - 0.15 + 0.2, w / 2.0 + overhang),
                (0.0, h + rise + 0.2 + e, w / 2.0 + overhang),
                (0.0, h + rise + e, w / 2.0 + overhang),
            ],
        );
        self.frame.cuboid(base + Vec3::new(w * 0.25, h, -d * 0.15), Vec3::new(0.7, rise + 0.9, 0.7), 0.0);
        self.glaze(base, (w, d), (0.4, h + 0.5), Facade::Punched);
        // A front door on the -z side.
        self.frame.panel(base - Vec3::Z * (d / 2.0 + 0.04) + Vec3::new(-w * 0.2, 1.05, 0.0), Vec3::NEG_Z, 1.0, 2.1);
    }

    /// Remembers that something stands here.
    fn note(&mut self, base: Vec3, (w, d, h): (f32, f32, f32), plain: bool) {
        let [x, z, w, d, height] = [base.x, base.z, w, d, h].map(f64::from);
        self.built.push(Built { at: (x, -z), size: (w, d), height, plain });
    }

    fn tree(&mut self, rng: &mut SimRng, base: Vec3) {
        let scale = 0.8 + rng.next_f64() as f32 * 0.5;
        let crown = (rng.below(2) != 0).then(|| (1.6 + rng.next_f64() as f32 * 0.6) * scale);
        self.trees.push(Tree { base, scale, crown });
    }

    /// Draws the trees, but for those that would hide a billboard.
    fn plant_trees(&mut self, sites: &Sites) {
        for Tree { base, scale, crown } in std::mem::take(&mut self.trees) {
            if sites.hidden_by(f64::from(base.x), f64::from(-base.z)) {
                continue;
            }
            let Some(r) = crown else {
                self.trunks.prism(base, 0.22, 0.17, 2.0 * scale, 5);
                self.conifers.prism(base + Vec3::Y * 1.5 * scale, 1.9 * scale, 0.0, 3.6 * scale, 7);
                self.conifers.prism(base + Vec3::Y * 3.4 * scale, 1.4 * scale, 0.0, 3.0 * scale, 7);
                continue;
            };
            self.trunks.prism(base, 0.25, 0.18, 2.6 * scale, 5);
            let c = base + Vec3::Y * 2.0 * scale;
            self.broadleaves.prism(c, r * 0.55, r, r * 0.55, 7);
            self.broadleaves.prism(c + Vec3::Y * r * 0.55, r, r * 0.85, r * 0.6, 7);
            self.broadleaves.prism(c + Vec3::Y * r * 1.15, r * 0.85, 0.0, r * 0.75, 7);
        }
    }
}

/// Where blocks of buildings are: the streets around them, and how the high ones in the
/// middle are.
struct Blocks {
    grid: Area,
    /// How far trees go beyond that.
    margin: f64,
    /// How much of the width and the depth is high, on each side of the middle.
    middle: (f64, f64),
    /// The highest, above 16 m.
    tall: f64,
}

impl Blocks {
    fn all(net: &RoadNetwork) -> Self {
        Self { grid: net.grid, margin: 120.0, middle: (0.3, 0.35), tall: 34.0 }
    }
}

/// Blocks of buildings, high ones in the middle, with trees in the gaps.
fn fill_blocks(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, city: &mut CityParts, blocks: &Blocks) {
    let (gx0, gy0, gx1, gy1) = blocks.grid;
    let (cx, cy) = ((gx0 + gx1) / 2.0, (gy0 + gy1) / 2.0);
    let (x_min, x_max, y_max) = (gx0 - blocks.margin, gx1 + blocks.margin, gy1 + blocks.margin);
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
            let inside = !places::at_interchange(net, jx, jy)
                && jx > gx0 - 40.0
                && jx < gx1 + 40.0
                && jy > gy0 - 5.0
                && jy < gy1 + 40.0;
            let downtown =
                ((jx - cx) / (gx1 - gx0)).abs() < blocks.middle.0 && ((jy - cy) / (gy1 - gy0)).abs() < blocks.middle.1;
            let roll = rng.next_f64();
            if clear > 1.0 && inside && roll < if downtown { 0.9 } else { 0.7 } {
                let base = world(jx, jy, 0.0);
                let edge = !downtown && rng.below(5) < 2;
                if edge {
                    let k = rng.below(city.houses.len() as u64) as usize;
                    city.house(rng, base, (w as f32 * 0.8, d as f32 * 0.8), k);
                } else {
                    let h = if downtown { 16.0 + rng.next_f64() * blocks.tall } else { 7.0 + rng.next_f64() * 13.0 };
                    let k = rng.below(city.walls.len() as u64) as usize;
                    city.building(rng, base, (w as f32, d as f32, h as f32), k, downtown);
                }
            } else if index.clearance(jx, jy) > 2.5 && roll < 0.75 {
                for _ in 0..1 + rng.below(3) {
                    let tx = jx + (rng.next_f64() - 0.5) * 9.0;
                    let ty = jy + (rng.next_f64() - 0.5) * 9.0;
                    if index.clearance(tx, ty) < 2.0 || ty < y_min {
                        continue;
                    }
                    city.tree(rng, world(tx, ty, 0.0));
                }
            }
            x += cell;
        }
        y += cell;
    }
}

/// The colours of walls, and of houses.
const PALETTE: [(f32, f32, f32); 6] = [
    (0.70, 0.68, 0.64),
    (0.55, 0.57, 0.60),
    (0.78, 0.72, 0.60),
    (0.45, 0.47, 0.52),
    (0.66, 0.55, 0.48),
    (0.82, 0.82, 0.80),
];
const HOUSE_PALETTE: [(f32, f32, f32); 5] =
    [(0.86, 0.80, 0.64), (0.62, 0.34, 0.27), (0.90, 0.90, 0.87), (0.66, 0.74, 0.78), (0.80, 0.66, 0.52)];

/// What stands between the roads of a city, whatever its type.
fn fill_city(net: &RoadNetwork, index: &RoadIndex) -> (CityParts, places::Land) {
    let mut rng = SimRng::new(0xC17E);
    let mut city = CityParts {
        walls: PALETTE.iter().map(|_| MeshParts::default()).collect(),
        houses: HOUSE_PALETTE.iter().map(|_| MeshParts::default()).collect(),
        ..default()
    };

    let mut land = places::Land::default();
    // These have dice of their own, by place. In the harbor city every number always had the same.
    let mut own = SimRng::new(0xC17F ^ (net.grid.0.to_bits() ^ net.grid.3.to_bits().rotate_left(17)));
    match net.kind {
        CityType::Harbor => fill_blocks(net, index, &mut rng, &mut city, &Blocks::all(net)),
        CityType::Crossing => fill_blocks(net, index, &mut own, &mut city, &Blocks::all(net)),
        CityType::Suburbs => places::suburbs(net, index, &mut own, &mut city, &mut land),
        CityType::Country => places::country(net, index, &mut own, &mut city, &mut land),
        CityType::Metro => {
            if let Some([(x0, y0, x1, y1), _]) = net.zones {
                // To the outermost streets of downtown. What's behind those still belongs to it.
                let edge = 45.0;
                let grid = (x0 + edge, y0 + edge, x1 - edge, y1 - edge);
                let blocks = Blocks { grid, margin: edge, middle: (0.4, 0.42), tall: 62.0 };
                fill_blocks(net, index, &mut own, &mut city, &blocks);
            }
            places::suburbs(net, index, &mut own, &mut city, &mut land);
            places::country(net, index, &mut own, &mut city, &mut land);
        }
    }
    (city, land)
}

fn spawn_city(
    mut commands: Commands,
    net: Res<NetRes>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    surfaces: Res<Surfaces>,
    billboards: Res<Billboards>,
) {
    let net = &net.0;
    let index = RoadIndex::new(net);
    let (mut city, land) = fill_city(net, &index);
    let sites = Sites::new(net, &index, &city.built);
    city.plant_trees(&sites);
    sites.spawn(net, &mut commands, &mut meshes, &mut materials, &billboards);
    land.spawn(&mut commands, &mut meshes, &mut materials, &surfaces);

    // Street lights along the right-hand pavement, and along the expressway.
    let ramps = places::Ramps::new(net);
    let mut poles = MeshParts::default();
    let mut bulbs = MeshParts::default();
    let mut pools = MeshParts::default();
    for (id, lane) in net.lanes.iter().enumerate() {
        let (offset, every) = match (lane.kind, net.roads[lane.road].kind) {
            (LaneKind::Connector { .. }, _) => continue,
            (_, RoadKind::Street | RoadKind::Avenue) => (-(STREET_HALF_WIDTH - HALF_LANE + 0.7), 38.0),
            (_, RoadKind::Expressway) if lane.right_lane => (-(HALF_LANE + SHOULDER + 0.8), 45.0),
            _ => continue,
        };
        let len = lane.path.length();
        let mut s = 12.0;
        while s < len - 8.0 {
            let p: Pose2 = lane.path.pose_at(s);
            // Beyond the lanes beside this one, if there are any.
            let offset = offset - places::wider(net, lane, &p);
            let foot = p.shifted(offset);
            let s_here = s;
            s += every;
            let high = net.elevation(id, s_here).0 as f32;
            // Streets have pavements; expressways have shoulders and grass.
            let road_kind = &net.roads[lane.road];
            let street = matches!(road_kind.kind, RoadKind::Street | RoadKind::Avenue) && road_kind.deck.is_none();
            let blocked = match &net.roads[lane.road].deck {
                None => places::under_a_deck(net, &ramps, foot.x, foot.y),
                Some(_) => ramps.close_to((foot.x, foot.y, f64::from(high)), 4.5),
            };
            if blocked {
                continue;
            }
            let base = world(foot.x, foot.y, high);
            poles.prism(base, 0.09, 0.07, 6.0, 5);
            let arm = p.shifted(offset + 0.7);
            poles.cuboid(world(arm.x, arm.y, high + 5.9), Vec3::new(1.4, 0.15, 0.3), p.heading as f32 + FRAC_PI_2);
            let head = p.shifted(offset + 1.2);
            bulbs.cuboid(world(head.x, head.y, high + 5.82), Vec3::new(0.5, 0.08, 0.26), p.heading as f32 + FRAC_PI_2);
            let lit = p.shifted(offset + 2.0);
            let centre = world(lit.x, lit.y, high + FILM_Y);
            let road = high + FILM_Y;
            if street {
                // On the road it lies low, under the tyres; on the pavements on top of them.
                // The kerbs, measured from this lane's middle, and then from the pool's.
                let left = (world(p.shifted(1.0).x, p.shifted(1.0).y, 0.0) - world(p.x, p.y, 0.0)).normalize();
                let kerbs =
                    [HALF_LANE - STREET_HALF_WIDTH, HALF_LANE + STREET_HALF_WIDTH].map(|k| (k - offset - 2.0) as f32);
                let pavement = high + WALK_Y + 0.02;
                let bands = [(f32::NEG_INFINITY, pavement), (kerbs[0], road), (kerbs[1], pavement)];
                pools.light_pool_in_bands(centre, 11.0, left, &bands);
            } else {
                pools.light_pool(centre, if high > 0.0 { 7.0 } else { 11.0 });
            }
        }
    }

    for (parts, &(r, g, b)) in city.walls.into_iter().zip(&PALETTE).chain(city.houses.into_iter().zip(&HOUSE_PALETTE)) {
        let m = flat(&mut materials, Color::srgb(r, g, b));
        spawn_parts(&mut commands, &mut meshes, m, parts, true);
    }
    let [warm, cool] = city.lit;
    let sodium = Color::srgb(1.0, 0.78, 0.48);
    for (parts, material) in [
        (warm, glow(&mut materials, Color::srgb(0.98, 0.78, 0.46))),
        (cool, glow(&mut materials, Color::srgb(0.74, 0.84, 0.92))),
        (bulbs, glow(&mut materials, Color::srgb(1.0, 0.90, 0.68))),
        (pools, light_film(&mut materials, sodium.with_alpha(0.30))),
    ] {
        for tile in parts.tiles() {
            commands.spawn((
                AfterDark,
                Visibility::Hidden,
                Mesh3d(meshes.add(tile.build())),
                MeshMaterial3d(material.clone()),
                bevy::light::NotShadowCaster,
            ));
        }
    }
    let glass = |materials: &mut Assets<StandardMaterial>, (r, g, b): (f32, f32, f32)| {
        materials.add(StandardMaterial {
            base_color: Color::srgb(r, g, b),
            perceptual_roughness: 0.15,
            metallic: 0.4,
            reflectance: 0.6,
            ..default()
        })
    };
    let m = glass(&mut materials, (0.14, 0.19, 0.25));
    spawn_parts(&mut commands, &mut meshes, m, city.windows, false);
    let m = glass(&mut materials, (0.25, 0.36, 0.44));
    spawn_parts(&mut commands, &mut meshes, m, city.curtain, true);
    for (parts, (r, g, b)) in [
        (city.frame, (0.32, 0.33, 0.35)),
        (city.plant, (0.50, 0.51, 0.52)),
        (city.roof_tiles, (0.45, 0.22, 0.17)),
        (city.trunks, (0.36, 0.25, 0.16)),
        (city.conifers, (0.16, 0.36, 0.20)),
        (city.broadleaves, (0.32, 0.52, 0.22)),
        (poles, (0.35, 0.36, 0.38)),
    ] {
        let m = flat(&mut materials, Color::srgb(r, g, b));
        spawn_parts(&mut commands, &mut meshes, m, parts, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::cities::City;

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

    /// The scenery of a large city is cut up, and nothing of it gets lost.
    #[test]
    fn large_scenery_comes_in_tiles() {
        let mut parts = MeshParts::default();
        for k in 0..100 {
            parts.cuboid(Vec3::new(k as f32 * 30.0, 0.0, 5.0), Vec3::ONE, 0.0);
        }
        let (corners, triangles) = (parts.positions.len(), parts.indices.len());
        let tiles = parts.tiles();
        assert!(tiles.len() > 4, "{}", tiles.len());
        assert_eq!(tiles.iter().map(|t| t.positions.len()).sum::<usize>(), corners);
        assert_eq!(tiles.iter().map(|t| t.indices.len()).sum::<usize>(), triangles);
        assert!(tiles.iter().all(|t| t.indices.iter().all(|&i| (i as usize) < t.positions.len())));
        let mut small = MeshParts::default();
        small.cuboid(Vec3::ZERO, Vec3::ONE, 0.0);
        assert_eq!(small.tiles().len(), 1);
    }

    #[test]
    fn light_on_the_ground_faces_up_and_fades_out() {
        let mut parts = MeshParts::default();
        parts.light_pool(Vec3::ZERO, 5.0);
        parts.headlight_beam(-2.0, 0.1);
        for tri in parts.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(parts.positions[tri[k] as usize]));
            assert!((b - a).cross(c - a).y > 0.0);
        }
        assert_eq!(parts.alphas.len(), parts.positions.len());
        let rim = parts.positions.iter().zip(&parts.alphas).filter(|(p, _)| p[1] == 0.0 && p[0].hypot(p[2]) > 4.9);
        assert!(rim.clone().count() > 0 && rim.clone().all(|(_, &alpha)| alpha == 0.0));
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

    #[test]
    fn hull_and_panel_faces_point_outward() {
        let mut parts = MeshParts::default();
        // A car-like profile whose sides lean in towards the top.
        let at = Vec3::new(1.0, 0.0, 2.0);
        parts.hull(at, &[(-2.0, 0.3, 0.9), (2.0, 0.3, 0.9), (1.5, 1.4, 0.7), (-0.5, 1.4, 0.7)]);
        let centre = at + Vec3::new(0.0, 0.85, 0.0);
        for tri in parts.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(parts.positions[tri[k] as usize]));
            let n = (b - a).cross(c - a);
            assert!(n.dot((a + b + c) / 3.0 - centre) > 0.0, "inward face near {a}");
            assert!(Vec3::from(parts.normals[tri[0] as usize]).dot(n) > 0.0, "normal disagrees with winding");
        }
        let mut panel = MeshParts::default();
        panel.panel(Vec3::ZERO, Vec3::NEG_X, 2.0, 1.0);
        for tri in panel.indices.chunks(3) {
            let [a, b, c] = [0, 1, 2].map(|k| Vec3::from(panel.positions[tri[k] as usize]));
            assert!((b - a).cross(c - a).dot(Vec3::NEG_X) > 0.0);
        }
    }

    /// Moving to another city leaves nothing of the old one behind.
    #[test]
    fn another_city_replaces_the_old_one() {
        use std::sync::Arc;
        let mut app = App::new();
        app.init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Assets<Image>>();
        app.add_systems(Startup, (surfaces::draw_surfaces, billboards::paint_billboards));
        app.insert_resource(NetRes(Arc::new(RoadNetwork::city(1)))).add_systems(Update, build_city());
        let count = |app: &mut App| {
            app.update();
            let lamps = app.world_mut().query::<&TrafficLamp>().iter(app.world()).count();
            let all = app.world_mut().query_filtered::<(), With<Mesh3d>>().iter(app.world()).count();
            let marked = app.world_mut().query::<&Scenery>().iter(app.world()).count();
            assert_eq!(marked, all, "everything drawn has to be marked, or it stays");
            (all, lamps)
        };
        let first = count(&mut app);
        assert!(first.1 > 0);
        assert_eq!(count(&mut app), first, "built once");
        let others = CityType::ALL.map(|kind| City::new(kind, 2));
        for city in others.into_iter().chain([3.into(), 1.into()]) {
            app.insert_resource(NetRes(Arc::new(RoadNetwork::new(city))));
            let lamps: usize = RoadNetwork::new(city)
                .junctions
                .iter()
                .filter(|j| j.signal.is_some())
                .map(|j| j.approaches.len() * 3)
                .sum();
            assert_eq!(count(&mut app).1, lamps);
        }
        assert_eq!(count(&mut app), first);
    }
}
