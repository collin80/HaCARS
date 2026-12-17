//! What stands beside the roads in the suburbs and in the country. The harbor city and the
//! one with the crossing expressways are built in `scene.rs` itself.

use super::*;
use std::collections::HashMap;

use crate::sim::cities::{Deck, clover, exit};
use crate::sim::roads::JUNCTION_HALF;

/// What these places have and a city doesn't: one mesh for each colour.
#[derive(Default)]
pub struct Land {
    /// Fields and lawns, by [`CROPS`].
    crops: [MeshParts; CROPS.len()],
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
pub const CROPS: [(f32, f32, f32); 5] =
    [(0.74, 0.66, 0.36), (0.42, 0.33, 0.24), (0.80, 0.75, 0.26), (0.27, 0.43, 0.17), (0.32, 0.46, 0.18)];
pub const GRASS: usize = 4;
const FIELD_Y: f32 = 0.03;

/// A disc on the ground that's free of roads, or will be kept free of buildings.
type Disc = (f64, f64, f64);

fn inside(discs: &[Disc], x: f64, y: f64, margin: f64) -> bool {
    discs.iter().any(|&(cx, cy, r)| (x - cx).hypot(y - cy) < r + margin)
}

impl Land {
    fn pond(&mut self, (x, y, r): Disc) {
        self.ponds.prism(world(x, y, 0.0), r as f32, r as f32, 0.04, 20);
    }

    pub fn spawn(
        self,
        commands: &mut Commands,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<StandardMaterial>,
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

/// Places for houses along the streets, on both sides, at most about `every` metres apart.
fn plots(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, every: f64) -> Vec<(f64, f64)> {
    let mut plots: Vec<(f64, f64)> = Vec::new();
    for lane in net.lanes.iter().filter(|l| !l.is_connector()) {
        if matches!(net.roads[lane.road].kind, RoadKind::Expressway | RoadKind::Ramp) {
            continue;
        }
        let mut s = 8.0;
        while s < lane.path.length() - 8.0 {
            let back = STREET_HALF_WIDTH - HALF_LANE + SIDEWALK_WIDTH + 10.0 + rng.next_f64() * 4.0;
            let at = lane.path.pose_at(s).shifted(-back);
            let apart = plots.iter().all(|&(x, y)| (x - at.x).abs().max((y - at.y).abs()) > 15.5);
            if apart && index.clearance(at.x, at.y) > 9.0 {
                plots.push((at.x, at.y));
            }
            s += every * (0.8 + rng.next_f64() * 0.5);
        }
    }
    plots
}

/// Houses with gardens, some parks, and shops around the middle of Market Avenue.
pub fn suburbs(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, city: &mut CityParts, land: &mut Land) {
    // Everywhere, or around downtown.
    let here = |x: f64, y: f64| net.zones.is_none_or(|[town, all]| within(all, x, y) && !within(town, x, y));
    let (gx0, gy0, gx1, gy1) = net.zones.map_or(net.grid, |[_, all]| all);
    let y_min = net.expressway_y + LANE_WIDTH * 2.0 + SHOULDER + 4.0;
    let most = if net.zones.is_some() { 9 } else { 4 };
    let mut parks: Vec<Disc> = Vec::new();
    for _ in 0..50 * most {
        if parks.len() == most {
            break;
        }
        let (x, y) = (gx0 + rng.next_f64() * (gx1 - gx0), gy0 + rng.next_f64() * (gy1 - gy0));
        let r = 26.0 + rng.next_f64() * 16.0;
        // The index only knows about what's near, so look all around the edge.
        let free = (0..24).all(|k| {
            let (sin, cos) = (f64::from(k) / 24.0 * std::f64::consts::TAU).sin_cos();
            [0.5, 1.0].iter().all(|part| index.clearance(x + cos * r * part, y + sin * r * part) > 4.0)
        });
        if free && here(x, y) && !at_interchange(net, x, y) && !inside(&parks, x, y, r + 60.0) {
            parks.push((x, y, r));
        }
    }
    for &(x, y, r) in &parks {
        land.crops[GRASS].prism(world(x, y, 0.0), r as f32, r as f32, FIELD_Y, 24);
        land.pond((x + r * 0.2, y - r * 0.15, r * 0.35));
        for _ in 0..(r * 0.6) as usize {
            let (angle, far) = (rng.next_f64() * std::f64::consts::TAU, r * (0.65 + rng.next_f64() * 0.3));
            city.tree(rng, world(x + angle.cos() * far, y + angle.sin() * far, 0.0));
        }
    }
    let shops = net.lane(net.parking.lane).path.pose_at(net.parking.s);
    let colours = city.houses.len() as u64;
    let mut houses: Vec<Disc> = Vec::new();
    for (x, y) in plots(net, index, rng, 18.0) {
        if !here(x, y) || inside(&parks, x, y, 9.0) || y < y_min + 8.0 || rng.below(12) == 0 {
            continue;
        }
        houses.push((x, y, 8.0));
        let (w, d) = (9.0 + rng.next_f64() as f32 * 3.0, 7.5 + rng.next_f64() as f32 * 2.0);
        let base = world(x, y, 0.0);
        if (x - shops.x).abs() < 130.0 && (y - shops.y).abs() < 45.0 {
            let k = rng.below(city.walls.len() as u64) as usize;
            let h = 5.0 + rng.below(3) as f32 * FLOOR;
            city.building(rng, base, (w, d, h), k, true);
        } else {
            let k = rng.below(colours) as usize;
            city.house(rng, base, (w, d), k);
            if rng.below(3) == 0 {
                land.hedges.cuboid(world(x, y - 7.0, 0.0), Vec3::new(w, 1.1, 0.8), 0.0);
            }
        }
    }
    // Gardens behind them, and trees everywhere.
    let cell = 15.0;
    let mut y = y_min;
    while y < gy1 + 120.0 {
        let mut x = gx0 - 120.0;
        while x < gx1 + 120.0 {
            let (tx, ty) = (x + (rng.next_f64() - 0.5) * 13.0, y + (rng.next_f64() - 0.5) * 13.0);
            let wanted = rng.below(10) < 6;
            x += cell;
            if wanted
                && here(tx, ty)
                && index.clearance(tx, ty) > 2.0
                && !inside(&houses, tx, ty, 1.0)
                && !inside(&parks, tx, ty, 0.0)
            {
                city.tree(rng, world(tx, ty, 0.0));
            }
        }
        y += cell;
    }
}

/// Fields, woods and farms, and a village around the middle of Market Avenue.
pub fn country(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, city: &mut CityParts, land: &mut Land) {
    let (gx0, _, gx1, gy1) = net.grid;
    // Towards the sea there's only the expressway.
    let sea = net.kind.by_the_sea();
    let south = if sea { net.expressway_y + HALF + 4.0 } else { net.expressway_y - 330.0 };
    let (x0, y0, x1, y1) = (gx0 - 330.0, south, gx1 + 330.0, gy1 + 330.0);
    // What isn't country: the city, with the gardens behind the last houses.
    let city_area = net.zones.map(|[_, all]| all);
    let in_city = |x: f64, y: f64| city_area.is_some_and(|all| within(all, x, y));
    let mut villages: Vec<Disc> = Vec::new();
    if let Some(all) = city_area {
        // At crossroads, away from the city and from each other.
        let mut spots: Vec<_> = net.junctions.iter().filter(|j| net.rural(j) && j.arms.len() > 2).collect();
        while !spots.is_empty() && villages.len() < 3 {
            let j = spots.swap_remove(rng.below(spots.len() as u64) as usize);
            let near = (all.0 - 130.0, all.1 - 130.0, all.2 + 130.0, all.3 + 130.0);
            if !within(near, j.x, j.y) && j.y > south + 130.0 && !inside(&villages, j.x, j.y, 400.0) {
                villages.push((j.x, j.y, 110.0));
            }
        }
    } else {
        let middle = net.lane(net.parking.lane).path.pose_at(net.parking.s);
        villages.push((middle.x, middle.y, 125.0));
    }

    // Woods are where a slow wave is high, so they have irregular edges.
    let phase = [rng.next_f64() * 9.0, rng.next_f64() * 9.0, rng.next_f64() * 9.0];
    let wooded = |x: f64, y: f64| {
        (x / 95.0 + phase[0]).sin() + (y / 80.0 + phase[1]).sin() + ((x + y) / 130.0 + phase[2]).sin() > 1.35
    };

    // A patchwork: each field has a crop, and some of them hedges or bales.
    let mut farms: Vec<Disc> = Vec::new();
    let mut y = y0;
    while y < y1 {
        let deep = 70.0 + rng.next_f64() * 60.0;
        let mut x = x0 - rng.next_f64() * 60.0;
        while x < x1 {
            let wide = 60.0 + rng.next_f64() * 90.0;
            let (a, b) = ((x + 2.0, y + 2.0), (x + wide - 2.0, y + deep - 2.0));
            let (cx, cy) = (x + wide / 2.0, y + deep / 2.0);
            let crop = rng.below(CROPS.len() as u64) as usize;
            let (hedge, bales, farm) = (rng.below(3) == 0, rng.below(3) == 0, rng.below(9) == 0);
            let free = index.clearance(cx, cy) > 10.0 && !inside(&villages, cx, cy, 20.0);
            let overlaps = city_area.is_some_and(|all| a.0 < all.2 && b.0 > all.0 && a.1 < all.3 && b.1 > all.1);
            if !overlaps && !inside(&villages, cx, cy, 10.0) {
                land.crops[crop].rect(a, b, FIELD_Y);
                if crop != GRASS {
                    // Roads run over the rows, as they do over the field.
                    let across = rng.below(2) == 0;
                    let mut k = 4.0;
                    while k < if across { wide } else { deep } - 6.0 {
                        let (from, to) = if across {
                            ((a.0 + k, a.1), (a.0 + k + 0.5, b.1))
                        } else {
                            ((a.0, a.1 + k), (b.0, a.1 + k + 0.5))
                        };
                        land.rows.rect(from, to, FIELD_Y + 0.008);
                        k += 5.0;
                    }
                }
                if hedge {
                    let mut k = 2.0;
                    while k < wide - 4.0 {
                        if index.clearance(a.0 + k, b.1) > 2.0 {
                            land.hedges.cuboid(world(a.0 + k, b.1, 0.0), Vec3::new(4.2, 1.5, 1.4), 0.0);
                        }
                        k += 4.0;
                    }
                }
                if crop == 0 && bales {
                    for _ in 0..7 {
                        let (bx, by) =
                            (x + 8.0 + rng.next_f64() * (wide - 16.0), y + 8.0 + rng.next_f64() * (deep - 16.0));
                        if index.clearance(bx, by) > 2.0 && !wooded(bx, by) {
                            land.bales.prism(world(bx, by, 0.0), 0.9, 0.9, 1.3, 9);
                        }
                    }
                }
                if farm && free && !wooded(cx, cy) && inside_area(net, cx, cy) {
                    farms.push((cx, cy, 24.0));
                }
            }
            x += wide;
        }
        y += deep;
    }
    for &(x, y, r) in &farms {
        land.crops[GRASS].prism(world(x, y, 0.0), r as f32, r as f32, FIELD_Y + 0.015, 18);
        let k = rng.below(city.houses.len() as u64) as usize;
        if index.clearance(x - 11.0, y + 6.0) > 8.0 {
            city.house(rng, world(x - 11.0, y + 6.0, 0.0), (11.0, 8.0), k);
        }
        if index.clearance(x + 8.0, y - 3.0) > 11.0 {
            barn(land, world(x + 8.0, y - 3.0, 0.0));
            city.note(world(x + 11.0, y - 3.0, 0.0), (20.0, 10.0, 8.0), false);
            let silo = world(x + 18.5, y - 1.0, 0.0);
            land.barn_roofs.prism(silo, 2.2, 2.2, 9.0, 12);
            land.barn_roofs.prism(silo + Vec3::Y * 9.0, 2.3, 0.0, 1.6, 12);
        }
    }

    // The villages: houses along their roads, and a church.
    let colours = city.houses.len() as u64;
    let mut built: Vec<Disc> = Vec::new();
    let mut churches: Vec<Option<Disc>> = vec![None; villages.len()];
    for (x, y) in plots(net, index, rng, 18.0) {
        let Some(n) = villages.iter().position(|&village| inside(&[village], x, y, 0.0)) else { continue };
        let first = !built.iter().any(|b| inside(&villages[n..=n], b.0, b.1, 0.0));
        if first && index.clearance(x, y) > 11.0 && inside(&villages[n..=n], x, y, -60.0) {
            steeple(city, world(x, y, 0.0));
            churches[n] = Some((x - 2.5, y, 15.0));
            built.extend(churches[n]);
        } else if !inside(churches[n].as_slice(), x, y, 7.0) && rng.below(8) > 0 {
            let k = rng.below(colours) as usize;
            let size = (9.0 + rng.next_f64() as f32 * 3.0, 7.5);
            city.house(rng, world(x, y, 0.0), size, k);
            built.push((x, y, 8.0));
        }
    }
    let cell = 18.0;
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let (jx, jy) = (x + (rng.next_f64() - 0.5) * 9.0, y + (rng.next_f64() - 0.5) * 9.0);
            let roll = rng.next_f64();
            x += cell;
            let clear = index.clearance(jx, jy);
            let base = world(jx, jy, 0.0);
            if in_city(jx, jy) {
                continue;
            }
            if inside(&villages, jx, jy, 0.0) {
                if clear > 2.5 && roll < 0.35 && !inside(&built, jx, jy, 1.0) {
                    city.tree(rng, base);
                }
            } else if clear > 2.5 && !inside(&farms, jx, jy, 2.0) {
                let trees = if wooded(jx, jy) { 3 } else { u64::from(roll < 0.05) };
                for _ in 0..trees {
                    let (tx, ty) = (jx + (rng.next_f64() - 0.5) * 16.0, jy + (rng.next_f64() - 0.5) * 16.0);
                    if index.clearance(tx, ty) > 2.0 && !inside(&villages, tx, ty, 0.0) && !in_city(tx, ty) {
                        city.tree(rng, world(tx, ty, 0.0));
                    }
                }
            }
        }
        y += cell;
    }

    // Hills all round, beyond where anybody can drive.
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    for k in 0..26 {
        let angle = (f64::from(k) + rng.next_f64() * 0.6) / 26.0 * std::f64::consts::TAU;
        let r = 150.0 + rng.next_f64() * 110.0;
        let (far_x, far_y) = ((x1 - x0) / 2.0 * 1.42 + r, (y1 - y0) / 2.0 * 1.42 + r);
        let at = world(cx + angle.cos() * far_x, cy + angle.sin() * far_y, -1.0);
        let h = 24.0 + rng.next_f64() as f32 * 42.0;
        if sea && cy + angle.sin() * far_y < net.expressway_y + r {
            continue;
        }
        land.hills.prism(at, r as f32, r as f32 * 0.55, h * 0.65, 11);
        land.hills.prism(at + Vec3::Y * h * 0.65, r as f32 * 0.55, 0.0, h * 0.35, 11);
    }
}

/// Close enough to the roads for somebody to live there.
fn inside_area(net: &RoadNetwork, x: f64, y: f64) -> bool {
    let (x0, _, x1, y1) = net.grid;
    x > x0 - 90.0 && x < x1 + 90.0 && y > net.expressway_y - 90.0 && y < y1 + 90.0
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
    city.note(base - Vec3::X * 2.5, (20.0, 9.0, 13.0), false);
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

/// Half the width of an expressway's deck, and how thick any deck is.
const HALF: f64 = LANE_WIDTH * 2.0 + SHOULDER;
const THICK: f64 = 1.1;
/// How much wider it is at an interchange, on each side.
const WIDER: f64 = 4.6;

/// Half the width of `deck`, `d` metres along it.
fn half_width(net: &RoadNetwork, deck: &Deck, d: f64) -> f64 {
    let part = |(x, y): (f64, f64), reach: f64| {
        let from_middle = (d - deck.distance(x, y)).abs();
        ((reach + 15.0 - from_middle) / 15.0).clamp(0.0, 1.0)
    };
    let exits = net.exits.iter().filter(|(road, _)| net.roads[*road].deck.as_ref() == Some(deck));
    let parts = net.interchange.map(|at| part(at, clover::REACH)).into_iter();
    HALF + WIDER * parts.chain(exits.map(|&(_, at)| part(at, exit::REACH))).fold(0.0, f64::max)
}

/// How much further right the edge of the deck is here than usual.
pub fn wider(net: &RoadNetwork, lane: &Lane, at: &Pose2) -> f64 {
    let deck = net.roads[lane.road].deck.as_ref();
    deck.map_or(0.0, |deck| half_width(net, deck, deck.distance(at.x, at.y)) - HALF)
}

/// Whether a place is taken by the ramps of an interchange.
pub fn at_interchange(net: &RoadNetwork, x: f64, y: f64) -> bool {
    net.interchange.is_some_and(|(cx, cy)| {
        let (dx, dy) = ((x - cx).abs(), (y - cy).abs());
        dx.max(dy) < clover::TURN_AT && dx + dy < clover::CORNER + clover::BESIDE + 22.0
    })
}

/// Points along the ramps beside and between expressways, with their height, by place.
pub struct Ramps(HashMap<(i64, i64), Vec<Point>>);

/// A place and its height.
type Point = (f64, f64, f64);

impl Ramps {
    /// The size of a cell, and the furthest one can ask for.
    const CELL: f64 = 8.0;

    pub fn new(net: &RoadNetwork) -> Self {
        let mut cells: HashMap<_, Vec<_>> = HashMap::new();
        for (id, lane) in net.lanes.iter().enumerate().filter(|(_, l)| l.rise.is_some()) {
            for (s, p) in lane.path.sample(2.0) {
                cells.entry(Self::cell(p.x, p.y)).or_default().push((p.x, p.y, net.elevation(id, s).0));
            }
        }
        Self(cells)
    }

    fn cell(x: f64, y: f64) -> (i64, i64) {
        ((x / Self::CELL).floor() as i64, (y / Self::CELL).floor() as i64)
    }

    /// The heights of the points nearer than that.
    fn near(&self, x: f64, y: f64, near: f64) -> impl Iterator<Item = f64> + '_ {
        let (i, j) = Self::cell(x, y);
        let cells = (i - 1..=i + 1).flat_map(move |i| (j - 1..=j + 1).map(move |j| (i, j)));
        let points = cells.filter_map(|cell| self.0.get(&cell)).flatten();
        points.filter(move |(px, py, _)| (px - x).hypot(py - y) < near).map(|p| p.2)
    }

    /// Whether one is near, and about as high.
    pub fn close_to(&self, (x, y, z): (f64, f64, f64), near: f64) -> bool {
        self.near(x, y, near).any(|pz| (pz - z).abs() < 3.0)
    }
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
        let others = RoadIndex::of(net, |other| !std::ptr::eq(other, lane));
        let mut s = 14.0;
        while s < path.length() - 10.0 {
            let p = path.pose_at(s);
            let high = net.elevation(id, s).0 - THICK;
            if others.clearance(p.x, p.y) > 0.8 && high > 2.0 {
                concrete.prism(world(p.x, p.y, 0.0), 0.75, 0.75, high as f32, 8);
                s += 22.0;
            } else {
                s += 3.0;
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
        // Pillars, wherever no other road is in the way.
        let others = RoadIndex::of(net, |lane| lane.is_connector() || net.roads[lane.road].deck.as_ref() != Some(deck));
        let mut d = 30.0;
        while d < deck.length() - 20.0 {
            let h = deck.height(d);
            if h > 3.4 {
                // A little further along, if it has to be.
                let clear = |d: f64, off: f64| {
                    let p = at(d, off, 0.0);
                    others.clearance(f64::from(p.x), f64::from(-p.z)) > 0.6
                };
                let spot = [0.0, 5.0, -5.0, 9.0, -9.0].iter().map(|e| d + e).find(|&e| clear(e, -5.0) && clear(e, 5.0));
                if let Some(e) = spot {
                    for off in [-5.0, 5.0] {
                        concrete.prism(at(e, off, 0.0), 0.7, 0.7, (deck.height(e) - THICK) as f32, 8);
                    }
                    let size = if side.0 != 0.0 { Vec3::new(13.0, 0.8, 1.6) } else { Vec3::new(1.6, 0.8, 13.0) };
                    concrete.cuboid(at(e, 0.0, deck.height(e) - THICK - 0.75), size, 0.0);
                }
            }
            d += 27.0;
        }
    }
}

/// Whether there's a deck above (or at) this place, too low for a lamp post below it.
pub fn under_a_deck(net: &RoadNetwork, ramps: &Ramps, x: f64, y: f64) -> bool {
    let below_a_ramp = ramps.near(x, y, 6.0).next().is_some();
    below_a_ramp
        || net.roads.iter().filter_map(|r| r.deck.as_ref()).any(|deck| {
            let d = deck.distance(x, y);
            let side = (x - deck.from.0) * deck.along.1 - (y - deck.from.1) * deck.along.0;
            (0.0..deck.length()).contains(&d) && side.abs() < half_width(net, deck, d) + 2.0
        })
}
