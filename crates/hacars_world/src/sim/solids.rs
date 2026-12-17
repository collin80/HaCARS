//! Where a car that has left the road can't go: buildings, trees, pillars, the sides of
//! viaducts and ramps, water, and the end of the map.

use std::collections::HashMap;

use super::bump::{Contact, Solid};
use super::geom::Pose2;
use super::land::{Area, HALF, Landscape, THICK, half_width};
use super::roads::{JUNCTION_HALF, LANE_WIDTH, RoadKind, RoadNetwork};

/// How far beyond the outermost junctions one can go.
const BEYOND: f64 = 300.0;
/// The quay is this wide, from the edge of the expressway to the water.
const QUAY: f64 = 7.0;
/// A car climbs over what's lower than this, and fits under what's higher than that.
pub const STEP: f64 = 0.6;
const CAR_HEIGHT: f64 = 2.2;
const CELL: f64 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    Disc(f64),
    /// Half its length and width.
    Box(f64, f64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Block {
    at: Pose2,
    shape: Shape,
    bottom: f64,
    top: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Solids {
    blocks: Vec<Block>,
    /// Which of them are in each square of the map.
    cells: HashMap<(i32, i32), Vec<u32>>,
    /// The end of the map.
    pub bounds: Area,
}

impl Solids {
    pub fn new(net: &RoadNetwork, land: &Landscape) -> Self {
        let (x0, _, x1, y1) = net.grid;
        let south = if net.kind.by_the_sea() { net.expressway_y - HALF - QUAY } else { net.expressway_y - BEYOND };
        let bounds = (x0 - BEYOND, south, x1 + BEYOND, y1 + BEYOND);
        let mut solids = Self { bounds, ..Self::default() };
        let axis = |(x, y): (f64, f64)| Pose2::new(x, y, 0.0);
        for b in &land.buildings {
            let (w, d, h) = b.size;
            solids.wall(axis(b.at), (w.into(), d.into()), (0.0, h.into()));
        }
        for h in &land.houses {
            solids.wall(axis(h.at), (h.size.0.into(), h.size.1.into()), (0.0, h.height.into()));
        }
        for &(x, y) in &land.churches {
            solids.wall(axis((x, y)), (15.0, 8.0), (0.0, 9.0));
            solids.wall(axis((x - 9.5, y)), (4.4, 4.4), (0.0, 13.0));
        }
        for &(x, y) in &land.barns {
            solids.wall(axis((x + 8.0, y - 3.0)), (14.0, 9.0), (0.0, 8.0));
            solids.disc((x + 18.5, y - 1.0), 2.2, 9.0);
        }
        // Their trunks. One can drive below the branches.
        land.trees.iter().for_each(|t| solids.disc(t.at, 0.25 * f64::from(t.scale).max(1.0), 4.0));
        land.bales.iter().for_each(|&at| solids.disc(at, 0.9, 1.3));
        land.pillars.iter().for_each(|p| solids.disc(p.at, p.radius, p.height));
        land.signs.iter().for_each(|s| solids.disc((s.post.x, s.post.y), 0.45, s.bottom));
        // Nobody drives on water, nor up the hills.
        land.ponds.iter().for_each(|&(x, y, r)| solids.disc((x, y), r, 2.0));
        land.hills.iter().for_each(|&(x, y, r, h)| solids.disc((x, y), r, h));
        solids.viaducts(net);
        solids.ramps(net);
        for (i, block) in solids.blocks.iter().enumerate() {
            for cell in cells(block.at, block.reach()) {
                solids.cells.entry(cell).or_default().push(i as u32);
            }
        }
        solids
    }

    fn disc(&mut self, (x, y): (f64, f64), radius: f64, top: f64) {
        self.blocks.push(Block { at: Pose2::new(x, y, 0.0), shape: Shape::Disc(radius), bottom: 0.0, top });
    }

    fn wall(&mut self, at: Pose2, (length, width): (f64, f64), (bottom, top): (f64, f64)) {
        self.blocks.push(Block { at, shape: Shape::Box(length / 2.0, width / 2.0), bottom, top });
    }

    /// Where an expressway comes down to the ground, one can't drive in from the side.
    fn viaducts(&mut self, net: &RoadNetwork) {
        for road in net.roads.iter().filter(|r| r.kind == RoadKind::Expressway) {
            let Some(deck) = &road.deck else { continue };
            let step = 4.0;
            for k in 0..((deck.length() - JUNCTION_HALF) / step) as usize {
                let d = JUNCTION_HALF + (k as f64 + 0.5) * step;
                let (from, to) = (deck.height(d - step / 2.0), deck.height(d + step / 2.0));
                let (low, high) = (from.min(to), from.max(to));
                let bottom = if low < 3.0 { 0.0 } else { low - THICK };
                if high > STEP && bottom < CAR_HEIGHT {
                    let at = (deck.from.0 + deck.along.0 * d, deck.from.1 + deck.along.1 * d);
                    let at = Pose2::new(at.0, at.1, deck.along.1.atan2(deck.along.0));
                    self.wall(at, (step, 2.0 * half_width(net, deck, d) + 0.7), (bottom, low));
                }
            }
        }
    }

    /// The same for ramps, which have a parapet down to the street.
    fn ramps(&mut self, net: &RoadNetwork) {
        let (left, right) = (LANE_WIDTH / 2.0 + 0.6, LANE_WIDTH / 2.0 + 1.5);
        for (id, lane) in net.lanes.iter().enumerate().filter(|(_, l)| l.rise.is_some()) {
            let step = 2.0;
            let mut s = step / 2.0;
            while s < lane.path.length() {
                let (p, z) = (lane.path.pose_at(s), net.elevation(id, s).0);
                let bottom = if z < 3.0 { 0.0 } else { z - THICK };
                if bottom < CAR_HEIGHT {
                    self.wall(p.shifted((left - right) / 2.0), (step, left + right), (bottom, z));
                    self.wall(p.shifted(-right - 0.15), (step, 0.3), (bottom, z + 0.85));
                }
                s += step;
            }
        }
    }

    /// Where a car at height `z` runs into something, each as seen from the car.
    pub fn touching(&self, car: &Solid, z: f64) -> Vec<Contact> {
        let mut found = self.at_the_end(car);
        let mut seen: Vec<u32> = Vec::new();
        for cell in cells(car.at, car.half.0.hypot(car.half.1)) {
            for &i in self.cells.get(&cell).into_iter().flatten() {
                if seen.contains(&i) {
                    continue;
                }
                seen.push(i);
                let block = &self.blocks[i as usize];
                if block.top > z + STEP && block.bottom < z + CAR_HEIGHT {
                    found.extend(block.contact(car));
                }
            }
        }
        found
    }

    /// The end of the map, as walls.
    fn at_the_end(&self, car: &Solid) -> Vec<Contact> {
        let b = self.bounds;
        let sides = [((-1.0, 0.0), -b.0), ((1.0, 0.0), b.2), ((0.0, -1.0), -b.1), ((0.0, 1.0), b.3)];
        let beyond = |(normal, limit): ((f64, f64), f64)| {
            let out = |p: (f64, f64)| p.0 * normal.0 + p.1 * normal.1 - limit;
            let depth = out((car.at.x, car.at.y)) + car.reach(normal);
            (depth > 0.0).then(|| {
                // The furthest corner, or the middle of two that are as far.
                let far: Vec<_> = car.corners().into_iter().filter(|&p| out(p) > depth - 0.02).collect();
                let n = far.len().max(1) as f64;
                let point = far.iter().fold((0.0, 0.0), |sum, p| (sum.0 + p.0 / n, sum.1 + p.1 / n));
                Contact { point, normal, depth }
            })
        };
        sides.into_iter().filter_map(beyond).collect()
    }
}

/// The squares of the map within `reach` of a place.
fn cells(at: Pose2, reach: f64) -> impl Iterator<Item = (i32, i32)> {
    let cell = |v: f64| (v / CELL).floor() as i32;
    let (x0, x1, y0, y1) = (cell(at.x - reach), cell(at.x + reach), cell(at.y - reach), cell(at.y + reach));
    (x0..=x1).flat_map(move |i| (y0..=y1).map(move |j| (i, j)))
}

impl Block {
    fn reach(&self) -> f64 {
        match self.shape {
            Shape::Disc(r) => r,
            Shape::Box(a, b) => a.hypot(b),
        }
    }

    fn contact(&self, car: &Solid) -> Option<Contact> {
        let (radius, half) = match self.shape {
            Shape::Box(a, b) => (0.0, (a, b)),
            Shape::Disc(r) => (r, (0.0, 0.0)),
        };
        if radius == 0.0 {
            return super::bump::contact(car, &Solid { at: self.at, half, ..*car });
        }
        // The place in the car that's closest to the middle of the disc.
        let (f, l) = (car.at.forward(), car.at.left());
        let (dx, dy) = (self.at.x - car.at.x, self.at.y - car.at.y);
        let (a, b) = (dx * f.0 + dy * f.1, dx * l.0 + dy * l.1);
        let (ca, cb) = (a.clamp(-car.half.0, car.half.0), b.clamp(-car.half.1, car.half.1));
        let apart = (a - ca).hypot(b - cb);
        if apart >= radius {
            return None;
        }
        let (na, nb, depth) = if apart > 1e-6 {
            ((a - ca) / apart, (b - cb) / apart, radius - apart)
        } else if car.half.0 - a.abs() < car.half.1 - b.abs() {
            // Its middle is inside the car: out by the nearest side.
            (if a < 0.0 { -1.0 } else { 1.0 }, 0.0, radius + car.half.0 - a.abs())
        } else {
            (0.0, if b < 0.0 { -1.0 } else { 1.0 }, radius + car.half.1 - b.abs())
        };
        let on_map = |a: f64, b: f64| (f.0 * a + l.0 * b, f.1 * a + l.1 * b);
        let p = on_map(ca, cb);
        Some(Contact { point: (car.at.x + p.0, car.at.y + p.1), normal: on_map(na, nb), depth })
    }
}
