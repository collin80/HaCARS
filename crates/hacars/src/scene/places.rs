//! What stands beside the roads in the suburbs and in the country. The harbor city and the
//! one with the crossing expressways are built in `scene.rs` itself.

use super::*;
use crate::shine::{Finish, Finishes};
use crate::sim::land::{CROPS, GRASS, Ramps, THICK, half_width};
use crate::sim::lots::{self, Lot};
use crate::sim::roads::JUNCTION_HALF;

/// What these places have and a city doesn't: one mesh for each colour.
#[derive(Default)]
pub struct Land {
    /// Fields and lawns, by [`COLOURS`].
    crops: [MeshParts; CROPS],
    /// The furrows and rows in them.
    rows: MeshParts,
    ponds: MeshParts,
    hedges: MeshParts,
    barns: MeshParts,
    barn_roofs: MeshParts,
    bales: MeshParts,
    hills: MeshParts,
}

/// Wheat, ploughed earth, rape in flower, young green, and mown grass.
pub const COLOURS: [(f32, f32, f32); CROPS] =
    [(0.74, 0.66, 0.36), (0.42, 0.33, 0.24), (0.80, 0.75, 0.26), (0.27, 0.43, 0.17), (0.32, 0.46, 0.18)];
const FIELD_Y: f32 = 0.03;

impl Land {
    pub fn new(from: &Landscape, city: &mut CityParts) -> Self {
        let mut land = Self::default();
        for &(x, y, r) in &from.parks {
            land.crops[GRASS].prism(world(x, y, 0.0), r as f32, r as f32, FIELD_Y, 24);
        }
        for &(x, y, r) in &from.ponds {
            land.ponds.prism(world(x, y, 0.0), r as f32, r as f32, 0.04, 20);
        }
        for field in &from.fields {
            let (a, b) = (field.from, field.to);
            land.crops[field.crop].rect(a, b, FIELD_Y);
            if field.crop == GRASS {
                continue;
            }
            let long = if field.across { b.0 - a.0 } else { b.1 - a.1 };
            let mut k = 4.0;
            while k < long - 2.0 {
                let (from, to) = if field.across {
                    ((a.0 + k, a.1), (a.0 + k + 0.5, b.1))
                } else {
                    ((a.0, a.1 + k), (b.0, a.1 + k + 0.5))
                };
                land.rows.rect(from, to, FIELD_Y + 0.008);
                k += 5.0;
            }
        }
        for &((x, y), (w, h, d)) in &from.hedges {
            land.hedges.cuboid(world(x, y, 0.0), Vec3::new(w, h, d), 0.0);
        }
        for &(x, y) in &from.bales {
            land.bales.prism(world(x, y, 0.0), 0.9, 0.9, 1.3, 9);
        }
        for &(x, y, r) in &from.farmyards {
            land.crops[GRASS].prism(world(x, y, 0.0), r as f32, r as f32, FIELD_Y + 0.015, 18);
        }
        for &(x, y) in &from.barns {
            barn(&mut land, world(x + 8.0, y - 3.0, 0.0));
            let silo = world(x + 18.5, y - 1.0, 0.0);
            land.barn_roofs.prism(silo, 2.2, 2.2, 9.0, 12);
            land.barn_roofs.prism(silo + Vec3::Y * 9.0, 2.3, 0.0, 1.6, 12);
        }
        for &(x, y) in &from.churches {
            steeple(city, world(x, y, 0.0));
        }
        // All round, beyond where anybody can drive.
        for &(x, y, r, h) in &from.hills {
            let (at, h) = (world(x, y, -1.0), h as f32);
            land.hills.prism(at, r as f32, r as f32 * 0.55, h * 0.65, 11);
            land.hills.prism(at + Vec3::Y * h * 0.65, r as f32 * 0.55, 0.0, h * 0.35, 11);
        }
        land
    }

    pub fn spawn(
        self,
        commands: &mut Commands,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<StandardMaterial>,
        finishes: &mut Finishes,
        surfaces: &Surfaces,
    ) {
        for (parts, material) in self.crops.into_iter().zip(&surfaces.crops) {
            spawn_parts(commands, meshes, material.clone(), parts.laid_from_above(), false);
        }
        let water = materials.add(StandardMaterial {
            base_color: Color::srgb(0.20, 0.38, 0.50),
            perceptual_roughness: 0.2,
            ..default()
        });
        finishes.note(&water, Finish::Water);
        spawn_parts(commands, meshes, water, self.ponds, false);
        for (parts, (r, g, b), shadows) in [
            (self.rows, (0.30, 0.36, 0.20), false),
            (self.hedges, (0.22, 0.40, 0.18), true),
            (self.barns, (0.55, 0.17, 0.13), true),
            (self.barn_roofs, (0.40, 0.41, 0.43), true),
            (self.bales, (0.82, 0.71, 0.40), true),
            (self.hills, (0.31, 0.45, 0.25), false),
        ] {
            spawn_parts(commands, meshes, flat(materials, Color::srgb(r, g, b)), parts, shadows);
        }
    }
}

/// A car park: its ground, the lines between the stalls, and for a team's base a frame in the
/// colour of its van.
pub fn car_park(lot: &Lot, [asphalt, white]: [&mut MeshParts; 2], team: Option<&mut MeshParts>) {
    let yaw = lot.at.heading as f32;
    // `along` and `back` are its middle, from the middle of the car park.
    let slab = |parts: &mut MeshParts, (along, back): (f64, f64), (long, deep): (f64, f64), top: f32| {
        let (x, y) = lot.place(along, back);
        parts.cuboid(world(x, y, 0.0), Vec3::new(long as f32, top, deep as f32), yaw);
    };
    slab(asphalt, (0.0, 0.0), (lots::LENGTH, lots::DEPTH), ROAD_Y);
    // Over the pavement, to the street. Under the light of the street lamps there (0.02).
    slab(asphalt, (0.0, -(lots::DEPTH + SIDEWALK_WIDTH) / 2.0), (lots::LENGTH - 2.0, SIDEWALK_WIDTH), WALK_Y + 0.015);
    // Nothing painted may overlap at the same height, or it flickers: the lines end at the frame.
    let frame = if team.is_some() { 0.4 } else { 0.0 };
    let (front, back) = (lots::DEPTH / 2.0 - lots::STALL_DEPTH, lots::DEPTH / 2.0 - frame);
    for i in 0..=lots::STALLS {
        let along = (i as f64 - lots::STALLS as f64 / 2.0) * lots::STALL_WIDTH;
        slab(white, (along, (front + back) / 2.0), (0.12, back - front), MARK_Y);
    }
    if let Some(paint) = team {
        for side in [-0.5, 0.5] {
            slab(paint, (0.0, side * (lots::DEPTH - frame)), (lots::LENGTH, frame), MARK_Y);
            slab(paint, (side * (lots::LENGTH - frame), 0.0), (frame, lots::DEPTH - 2.0 * frame), MARK_Y);
        }
    }
}

/// A red barn with a pitched roof, its ridge along x.
fn barn(land: &mut Land, base: Vec3) {
    let (w, d, h) = (14.0, 9.0, 4.6);
    land.barns.cuboid(base, Vec3::new(w, h, d), 0.0);
    land.barns.hull(base, &[(-d / 2.0, h, w / 2.0), (d / 2.0, h, w / 2.0), (0.0, h + 3.2, w / 2.0)]);
    for side in [-1.0, 1.0] {
        let edge = side * (d / 2.0 + 0.5);
        let half = w / 2.0 + 0.5;
        land.barn_roofs
            .hull(base, &[(edge, h - 0.35, half), (edge, h - 0.1, half), (0.0, h + 3.5, half), (0.0, h + 3.25, half)]);
    }
}

fn steeple(city: &mut CityParts, base: Vec3) {
    let white = 2; // in the houses' palette
    let walls = &mut city.houses[white];
    walls.cuboid(base, Vec3::new(15.0, 6.0, 8.0), 0.0);
    walls.hull(base, &[(-4.0, 6.0, 7.5), (4.0, 6.0, 7.5), (0.0, 9.6, 7.5)]);
    let tower = base - Vec3::X * 9.5;
    walls.cuboid(tower, Vec3::new(4.4, 13.0, 4.4), 0.0);
    for side in [-1.0, 1.0] {
        let edge = side * 4.5;
        city.roof_tiles.hull(base, &[(edge, 5.6, 7.9), (edge, 5.85, 7.9), (0.0, 9.95, 7.9), (0.0, 9.7, 7.9)]);
    }
    city.roof_tiles.prism(tower + Vec3::Y * 13.0, 3.2, 0.0, 8.0, 4);
    city.glaze(base, (15.0, 8.0), (1.0, 5.0), Facade::Punched);
}

/// Whether a place at this height is on the deck of one of the expressways.
fn on_a_viaduct(net: &RoadNetwork, at: &Pose2, z: f64) -> bool {
    net.roads.iter().filter(|r| r.kind == RoadKind::Expressway).filter_map(|r| r.deck.as_ref()).any(|deck| {
        let d = deck.distance(at.x, at.y);
        let side = (at.x - deck.from.0) * deck.along.1 - (at.y - deck.from.1) * deck.along.0;
        side.abs() < half_width(net, deck, d) + 0.2 && (deck.height(d) - z).abs() < 3.0
    })
}

/// The surface and the markings of a ramp between two expressways.
pub fn ramp(net: &RoadNetwork, id: LaneId, asphalt: &mut MeshParts, white: &mut MeshParts, yellow: &mut MeshParts) {
    let path = &net.lanes[id].path;
    let n = (path.length() / 2.0).ceil() as usize;
    for (parts, (a, b), up) in [
        (asphalt, (HALF_LANE + 0.05, -HALF_LANE - SHOULDER), ROAD_Y),
        (white, (-HALF_LANE - 0.1, -HALF_LANE - 0.22), MARK_Y),
        (yellow, (HALF_LANE - 0.06, HALF_LANE - 0.18), MARK_Y),
    ] {
        let edge = |k: usize| {
            let s = path.length() * k as f64 / n as f64;
            let (p, z) = (path.pose_at(s), net.elevation(id, s).0 as f32 + up);
            let (l, r) = (p.shifted(a), p.shifted(b));
            (world(l.x, l.y, z), world(r.x, r.y, z))
        };
        for k in 0..n {
            let ((l0, r0), (l1, r1)) = (edge(k), edge(k + 1));
            let below = (l0 + r1) / 2.0 - Vec3::Y;
            parts.tri(l0, r0, r1, below);
            parts.tri(l0, r1, l1, below);
        }
    }
}

/// What carries the ramps: slabs, parapets and pillars.
fn ramp_decks(net: &RoadNetwork, concrete: &mut MeshParts) {
    let (left, right) = (HALF_LANE + 0.6, -HALF_LANE - SHOULDER);
    for (id, lane) in net.lanes.iter().enumerate().filter(|(_, l)| l.rise.is_some()) {
        let path = &lane.path;
        let n = (path.length() / 3.0).ceil() as usize;
        let section = |k: usize| {
            let s = path.length() * k as f64 / n as f64;
            (path.pose_at(s), net.elevation(id, s).0)
        };
        for k in 0..n {
            let ((p, z0), (q, z1)) = (section(k), section(k + 1));
            let at = |p: &Pose2, off: f64, z: f64| {
                let e = p.shifted(off);
                world(e.x, e.y, z as f32)
            };
            let free = |off: f64| !on_a_viaduct(net, &p.shifted(off), z0) && !on_a_viaduct(net, &q.shifted(off), z1);
            let middle = (at(&p, 0.0, z0 - THICK / 2.0) + at(&q, 0.0, z1 - THICK / 2.0)) / 2.0;
            if free(left) || free(right) {
                let (a, b) = (at(&p, left, z0 - THICK), at(&p, right, z0 - THICK));
                let (c, d) = (at(&q, right, z1 - THICK), at(&q, left, z1 - THICK));
                concrete.tri(a, b, c, middle);
                concrete.tri(a, c, d, middle);
            }
            for (edge, out) in [(left, 0.3), (right, -0.3)] {
                if !free(edge) {
                    continue;
                }
                let post = (at(&p, edge + out / 2.0, z0) + at(&q, edge + out / 2.0, z1)) / 2.0;
                let mut wall = |a: (f64, f64), b: (f64, f64)| {
                    let (a0, b0) = (at(&p, a.0, z0 + a.1), at(&p, b.0, z0 + b.1));
                    let (a1, b1) = (at(&q, a.0, z1 + a.1), at(&q, b.0, z1 + b.1));
                    concrete.tri(a0, b0, b1, post);
                    concrete.tri(a0, b1, a1, post);
                };
                wall((edge + out, -THICK), (edge + out, 0.85));
                wall((edge, 0.0), (edge, 0.85));
                wall((edge, 0.85), (edge + out, 0.85));
            }
        }
    }
}

/// The viaducts: deck, parapets and pillars. The lanes on top are drawn with all the others.
pub fn viaducts(net: &RoadNetwork, concrete: &mut MeshParts, dark: &mut MeshParts) {
    let ramps = Ramps::new(net);
    ramp_decks(net, concrete);
    for road in &net.roads {
        let Some(deck) = road.deck.as_ref().filter(|_| road.kind == RoadKind::Expressway) else { continue };
        let side = (deck.along.1, -deck.along.0);
        let at = |d: f64, off: f64, h: f64| {
            let (x, y) = (deck.from.0 + deck.along.0 * d, deck.from.1 + deck.along.1 * d);
            world(x + side.0 * off, y + side.1 * off, h as f32)
        };
        let step = 4.0;
        let n = ((deck.length() - JUNCTION_HALF) / step) as usize;
        let half = |d: f64| half_width(net, deck, d);
        for k in 0..n {
            let (d0, d1) = (JUNCTION_HALF + k as f64 * step, JUNCTION_HALF + (k + 1) as f64 * step);
            let (h0, h1) = (deck.height(d0), deck.height(d1));
            // Near the ground it's a ramp with solid sides.
            let foot = |h: f64| if h < 3.0 { -0.1 } else { h - THICK };
            let inside = (at(d0, 0.0, h0 - 0.5) + at(d1, 0.0, h1 - 0.5)) / 2.0;
            let quad = |parts: &mut MeshParts, [a, b, c, d]: [Vec3; 4], inside: Vec3| {
                parts.tri(a, b, c, inside);
                parts.tri(a, c, d, inside);
            };
            let (w0, w1) = (half(d0), half(d1));
            quad(dark, [at(d0, -w0, h0), at(d0, w0, h0), at(d1, w1, h1), at(d1, -w1, h1)], inside);
            let (f0, f1) = (foot(h0).min(foot(h1)), foot(h1).min(foot(h0)));
            if f0 > 0.0 {
                let below = inside + Vec3::Y * 0.2;
                quad(concrete, [at(d0, -w0, f0), at(d0, w0, f0), at(d1, w1, f1), at(d1, -w1, f1)], below);
            }
            let wall = if h0.max(h1) > 0.6 { 0.85 } else { 0.0 };
            for s in [-1.0, 1.0] {
                let (i0, i1, o0, o1) = (s * w0, s * w1, s * (w0 + 0.35), s * (w1 + 0.35));
                let post = (at(d0, (i0 + o0) / 2.0, h0) + at(d1, (i1 + o1) / 2.0, h1)) / 2.0;
                // Open where a ramp goes across the edge.
                let mouth = ramps.close_to((f64::from(post.x), f64::from(-post.z), (h0 + h1) / 2.0), 4.4);
                let wall = if mouth { 0.0 } else { wall };
                let (t0, t1) = (h0 + wall, h1 + wall);
                quad(concrete, [at(d0, o0, f0), at(d1, o1, f1), at(d1, o1, t1), at(d0, o0, t0)], post);
                quad(concrete, [at(d0, i0, f0), at(d1, i1, f1), at(d1, i1, t1), at(d0, i0, t0)], post);
                quad(concrete, [at(d0, i0, t0), at(d1, i1, t1), at(d1, o1, t1), at(d0, o0, t0)], post);
            }
        }
    }
    for pillar in &net.land().pillars {
        let r = pillar.radius as f32;
        concrete.prism(world(pillar.at.0, pillar.at.1, 0.0), r, r, pillar.height as f32, 8);
    }
    for beam in &net.land().beams {
        let size = if beam.along_x { Vec3::new(13.0, 0.8, 1.6) } else { Vec3::new(1.6, 0.8, 13.0) };
        concrete.cuboid(world(beam.at.0, beam.at.1, beam.bottom as f32), size, 0.0);
    }
}
