//! What stands on the land between the roads: buildings, trees, fields, pillars and
//! billboards. The game draws it from here, and the world uses it to say where a car can't go,
//! so the two always agree. Like the roads it all follows from the city's number.

use std::collections::HashMap;

use vehicle_sim::dynamics::Ground;
use vehicle_sim::rng::SimRng;

use super::cities::{CityType, Deck, clover, exit};
use super::geom::Pose2;
use super::lots::{self, Lot};
use super::roads::{
    JUNCTION_HALF, LANE_WIDTH, Lane, LaneKind, RoadKind, RoadNetwork, SIDEWALK_WIDTH, STREET_HALF_WIDTH,
};
use super::solids::Solids;

const HALF_LANE: f64 = LANE_WIDTH / 2.0;
/// Expressway shoulder, right of the outer lane.
pub const SHOULDER: f64 = 1.5;
/// The height of a floor.
pub const FLOOR: f32 = 3.3;
/// How many colours walls have, and houses.
pub const WALL_COLOURS: u64 = 6;
pub const HOUSE_COLOURS: u64 = 5;
/// Wheat, ploughed earth, rape in flower, young green, and mown grass.
pub const CROPS: usize = 5;
pub const GRASS: usize = 4;

/// The size of a billboard beside an expressway, and how high its lower edge is above the road.
pub const SIGN_WIDTH: f64 = 13.0;
const BOTTOM: f64 = 5.0;
/// From the middle of the outer lane to the near edge of the sign, and to the post.
const EDGE: f64 = 6.7;
const POST: f64 = 8.7;
/// How far they're apart, at least, on both sides of the road together.
const APART: f64 = 130.0;

/// A block of flats, an office or a shop.
#[derive(Clone, Debug, PartialEq)]
pub struct Building {
    pub at: (f64, f64),
    /// Along x, along y, and upwards.
    pub size: (f32, f32, f32),
    pub colour: usize,
    pub downtown: bool,
    pub facade: Facade,
    /// What's on the roof, of four things.
    pub roof: u64,
}

/// A house with a pitched roof, its ridge along x.
#[derive(Clone, Debug, PartialEq)]
pub struct House {
    pub at: (f64, f64),
    pub size: (f32, f32),
    /// Up to the roof.
    pub height: f32,
    pub colour: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    pub at: (f64, f64),
    pub scale: f32,
    /// The radius of its crown, if it has leaves.
    pub crown: Option<f32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// Which of the [`CROPS`].
    pub crop: usize,
    pub from: (f64, f64),
    pub to: (f64, f64),
    /// Its rows go north.
    pub across: bool,
}

/// What carries a viaduct or a ramp.
#[derive(Clone, Debug, PartialEq)]
pub struct Pillar {
    pub at: (f64, f64),
    pub radius: f64,
    pub height: f64,
}

/// What lies across two pillars.
#[derive(Clone, Debug, PartialEq)]
pub struct Beam {
    pub at: (f64, f64),
    pub bottom: f64,
    /// It lies along x.
    pub along_x: bool,
}

/// Where, and the size along x, upwards and along y.
pub type Hedge = ((f64, f64), (f32, f32, f32));

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Landscape {
    pub buildings: Vec<Building>,
    pub houses: Vec<House>,
    /// But for those that would hide a billboard.
    pub trees: Vec<Tree>,
    pub parks: Vec<Disc>,
    pub ponds: Vec<Disc>,
    pub fields: Vec<Field>,
    pub hedges: Vec<Hedge>,
    pub bales: Vec<(f64, f64)>,
    pub farmyards: Vec<Disc>,
    /// The middle of the farmyard that a barn and its silo are in.
    pub barns: Vec<(f64, f64)>,
    pub churches: Vec<(f64, f64)>,
    /// Where, the radius and the height.
    pub hills: Vec<(f64, f64, f64, f64)>,
    pub pillars: Vec<Pillar>,
    pub beams: Vec<Beam>,
    pub signs: Vec<Roadside>,
    pub lots: Vec<Lot>,
    /// The footprints of everything that has walls, for the billboards.
    pub built: Vec<Built>,
    /// What stops a car.
    pub solids: Solids,
}

impl Landscape {
    /// What stands between the roads of a city, whatever its type.
    pub fn new(net: &RoadNetwork) -> Self {
        let index = RoadIndex::new(net);
        let mut rng = SimRng::new(0xC17E);
        let mut land = Self::default();
        // These have dice of their own, by place. In the harbor city every number always had the same.
        let mut own = SimRng::new(0xC17F ^ (net.grid.0.to_bits() ^ net.grid.3.to_bits().rotate_left(17)));
        match net.kind {
            CityType::Harbor => fill_blocks(net, &index, &mut rng, &mut land, &Blocks::all(net)),
            CityType::Crossing => fill_blocks(net, &index, &mut own, &mut land, &Blocks::all(net)),
            CityType::Suburbs => suburbs(net, &index, &mut own, &mut land),
            CityType::Country => country(net, &index, &mut own, &mut land),
            CityType::Metro => {
                if let Some([(x0, y0, x1, y1), _]) = net.zones {
                    // To the outermost streets of downtown. What's behind those still belongs to it.
                    let edge = 45.0;
                    let grid = (x0 + edge, y0 + edge, x1 - edge, y1 - edge);
                    let blocks = Blocks { grid, margin: edge, middle: (0.4, 0.42), tall: 62.0 };
                    fill_blocks(net, &index, &mut own, &mut land, &blocks);
                }
                suburbs(net, &index, &mut own, &mut land);
                country(net, &index, &mut own, &mut land);
            }
        }
        lots::clear(&net.lots, &mut land);
        land.lots.clone_from(&net.lots);
        land.signs = beside_the_expressways(net, &index, &land.built);
        land.signs.retain(|s| !net.lots.iter().any(|l| l.holds(s.post.x, s.post.y, 2.0)));
        let mut trees = std::mem::take(&mut land.trees);
        trees.retain(|tree| !land.hidden_by(f64::from(tree.at.0 as f32), f64::from(tree.at.1 as f32)));
        land.trees = trees;
        pillars(net, &mut land);
        land.solids = Solids::new(net, &land);
        land
    }

    fn building(&mut self, rng: &mut SimRng, at: (f64, f64), size: (f32, f32, f32), colour: usize, downtown: bool) {
        let h = size.2;
        let facade = match rng.below(10) {
            _ if h > 30.0 && rng.below(2) == 0 => Facade::Curtain,
            0..=4 if downtown => Facade::Ribbon,
            0..=2 => Facade::Ribbon,
            _ => Facade::Punched,
        };
        self.note(at, size, facade != Facade::Curtain);
        self.buildings.push(Building { at, size, colour, downtown, facade, roof: rng.below(4) });
    }

    fn house(&mut self, rng: &mut SimRng, at: (f64, f64), (w, d): (f32, f32), colour: usize) {
        let (w, d) = if d > w { (d, w) } else { (w, d) };
        let height = 3.2 + rng.below(2) as f32 * FLOOR;
        self.note(at, (w, d, height), false);
        self.houses.push(House { at, size: (w, d), height, colour });
    }

    fn tree(&mut self, rng: &mut SimRng, at: (f64, f64)) {
        let scale = 0.8 + rng.next_f64() as f32 * 0.5;
        let crown = (rng.below(2) != 0).then(|| (1.6 + rng.next_f64() as f32 * 0.6) * scale);
        self.trees.push(Tree { at, scale, crown });
    }

    /// What a car drives on, where there's no road.
    pub fn ground(&self, x: f64, y: f64) -> Ground {
        if let Some(paved) = lots::ground(&self.lots, x, y) {
            return paved;
        }
        let sown = |f: &Field| f.crop != GRASS && x > f.from.0 && x < f.to.0 && y > f.from.1 && y < f.to.1;
        if self.fields.iter().any(sown) { Ground::Field } else { Ground::Grass }
    }

    /// Remembers that something stands here.
    fn note(&mut self, (x, y): (f64, f64), (w, d, h): (f32, f32, f32), plain: bool) {
        let [x, y, w, d, height] = [x as f32, y as f32, w, d, h].map(f64::from);
        self.built.push(Built { at: (x, y), size: (w, d), height, plain });
    }

    /// Whether a tree here would hide one of the signs from those who it's for.
    fn hidden_by(&self, x: f64, y: f64) -> bool {
        self.signs.iter().any(|sign| {
            let (fx, fy) = sign.middle.forward();
            let (dx, dy) = (x - sign.middle.x, y - sign.middle.y);
            let (before, aside) = (-(dx * fx + dy * fy), (dx * fy - dy * fx).abs());
            (-4.0..45.0).contains(&before) && aside < SIGN_WIDTH / 2.0 + 2.5
        })
    }
}

/// A part of the map: min x, min y, max x, max y.
pub type Area = (f64, f64, f64, f64);

pub fn within(area: Area, x: f64, y: f64) -> bool {
    x > area.0 && x < area.2 && y > area.1 && y < area.3
}

/// A road sample point (x, y) and the clearance it needs.
type Sample = (f64, f64, f64);

/// Road sample points in 25 m cells, each with the clearance it needs.
pub struct RoadIndex {
    cells: HashMap<(i32, i32), Vec<Sample>>,
}

const CELL: f64 = 25.0;
const MAX_CLEARANCE: f64 = 12.0;

impl RoadIndex {
    pub fn new(net: &RoadNetwork) -> Self {
        Self::of(net, |_| true)
    }

    /// Of some of the lanes, and all junctions.
    pub fn of(net: &RoadNetwork, wanted: impl Fn(&Lane) -> bool) -> Self {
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
    pub fn clearance(&self, x: f64, y: f64) -> f64 {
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

/// A disc on the ground that's free of roads, or will be kept free of buildings.
pub type Disc = (f64, f64, f64);

fn inside(discs: &[Disc], x: f64, y: f64, margin: f64) -> bool {
    discs.iter().any(|&(cx, cy, r)| (x - cx).hypot(y - cy) < r + margin)
}

/// Half the width of an expressway's deck, and how thick any deck is.
pub const HALF: f64 = LANE_WIDTH * 2.0 + SHOULDER;
pub const THICK: f64 = 1.1;
/// How much wider it is at an interchange, on each side.
const WIDER: f64 = 4.6;

/// Half the width of `deck`, `d` metres along it.
pub fn half_width(net: &RoadNetwork, deck: &Deck, d: f64) -> f64 {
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

/// What has been built: the middle of its footprint on the map, its size, and whether it has
/// plain walls to hang something on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Built {
    pub at: (f64, f64),
    pub size: (f64, f64),
    pub height: f64,
    pub plain: bool,
}

impl Built {
    /// How far a place is from its walls.
    fn distance(&self, x: f64, y: f64) -> f64 {
        ((x - self.at.0).abs() - self.size.0 / 2.0).max((y - self.at.1).abs() - self.size.1 / 2.0)
    }

    /// Whether it stands in the way from one place to another.
    pub fn between(&self, from: (f64, f64), to: (f64, f64)) -> bool {
        let (mut begin, mut end) = (0.0f64, 1.0f64);
        for (a, b, at, size) in [(from.0, to.0, self.at.0, self.size.0), (from.1, to.1, self.at.1, self.size.1)] {
            let (low, high) = (at - size / 2.0, at + size / 2.0);
            if (b - a).abs() < 1e-9 {
                if a < low || a > high {
                    return false;
                }
                continue;
            }
            let (t0, t1) = ((low - a) / (b - a), (high - a) / (b - a));
            (begin, end) = (begin.max(t0.min(t1)), end.min(t0.max(t1)));
        }
        begin < end
    }
}

pub fn free(built: &[Built], x: f64, y: f64, margin: f64) -> bool {
    built.iter().all(|b| b.distance(x, y) > margin)
}

/// A sign on a post beside an expressway.
#[derive(Clone, Debug, PartialEq)]
pub struct Roadside {
    /// The foot of the post.
    pub post: Pose2,
    /// The middle of the sign, with the heading of the traffic that it's for.
    pub middle: Pose2,
    /// The height of its lower edge.
    pub bottom: f64,
}

/// How a building's façades are glazed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Facade {
    /// Office: a strip of glass along every floor.
    Ribbon,
    /// Flats: rows of separate windows.
    Punched,
    /// A glass tower with a band at every floor.
    Curtain,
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
fn fill_blocks(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, land: &mut Landscape, blocks: &Blocks) {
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
            let inside =
                !at_interchange(net, jx, jy) && jx > gx0 - 40.0 && jx < gx1 + 40.0 && jy > gy0 - 5.0 && jy < gy1 + 40.0;
            let downtown =
                ((jx - cx) / (gx1 - gx0)).abs() < blocks.middle.0 && ((jy - cy) / (gy1 - gy0)).abs() < blocks.middle.1;
            let roll = rng.next_f64();
            if clear > 1.0 && inside && roll < if downtown { 0.9 } else { 0.7 } {
                let base = (jx, jy);
                let edge = !downtown && rng.below(5) < 2;
                if edge {
                    let k = rng.below(HOUSE_COLOURS) as usize;
                    land.house(rng, base, (w as f32 * 0.8, d as f32 * 0.8), k);
                } else {
                    let h = if downtown { 16.0 + rng.next_f64() * blocks.tall } else { 7.0 + rng.next_f64() * 13.0 };
                    let k = rng.below(WALL_COLOURS) as usize;
                    land.building(rng, base, (w as f32, d as f32, h as f32), k, downtown);
                }
            } else if index.clearance(jx, jy) > 2.5 && roll < 0.75 {
                for _ in 0..1 + rng.below(3) {
                    let tx = jx + (rng.next_f64() - 0.5) * 9.0;
                    let ty = jy + (rng.next_f64() - 0.5) * 9.0;
                    if index.clearance(tx, ty) < 2.0 || ty < y_min {
                        continue;
                    }
                    land.tree(rng, (tx, ty));
                }
            }
            x += cell;
        }
        y += cell;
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
pub fn suburbs(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, land: &mut Landscape) {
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
        land.parks.push((x, y, r));
        land.ponds.push((x + r * 0.2, y - r * 0.15, r * 0.35));
        for _ in 0..(r * 0.6) as usize {
            let (angle, far) = (rng.next_f64() * std::f64::consts::TAU, r * (0.65 + rng.next_f64() * 0.3));
            land.tree(rng, (x + angle.cos() * far, y + angle.sin() * far));
        }
    }
    let shops = net.lane(net.parking.lane).path.pose_at(net.parking.s);
    let colours = HOUSE_COLOURS;
    let mut houses: Vec<Disc> = Vec::new();
    for (x, y) in plots(net, index, rng, 18.0) {
        if !here(x, y) || inside(&parks, x, y, 9.0) || y < y_min + 8.0 || rng.below(12) == 0 {
            continue;
        }
        houses.push((x, y, 8.0));
        let (w, d) = (9.0 + rng.next_f64() as f32 * 3.0, 7.5 + rng.next_f64() as f32 * 2.0);
        let base = (x, y);
        if (x - shops.x).abs() < 130.0 && (y - shops.y).abs() < 45.0 {
            let k = rng.below(WALL_COLOURS) as usize;
            let h = 5.0 + rng.below(3) as f32 * FLOOR;
            land.building(rng, base, (w, d, h), k, true);
        } else {
            let k = rng.below(colours) as usize;
            land.house(rng, base, (w, d), k);
            if rng.below(3) == 0 {
                land.hedges.push(((x, y - 7.0), (w, 1.1, 0.8)));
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
                land.tree(rng, (tx, ty));
            }
        }
        y += cell;
    }
}

/// Fields, woods and farms, and a village around the middle of Market Avenue.
pub fn country(net: &RoadNetwork, index: &RoadIndex, rng: &mut SimRng, land: &mut Landscape) {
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
            let crop = rng.below(CROPS as u64) as usize;
            let (hedge, bales, farm) = (rng.below(3) == 0, rng.below(3) == 0, rng.below(9) == 0);
            let free = index.clearance(cx, cy) > 10.0 && !inside(&villages, cx, cy, 20.0);
            let overlaps = city_area.is_some_and(|all| a.0 < all.2 && b.0 > all.0 && a.1 < all.3 && b.1 > all.1);
            if !overlaps && !inside(&villages, cx, cy, 10.0) {
                // Roads run over the rows, as they do over the field.
                let across = crop != GRASS && rng.below(2) == 0;
                land.fields.push(Field { crop, from: a, to: b, across });
                if hedge {
                    let mut k = 2.0;
                    while k < wide - 4.0 {
                        if index.clearance(a.0 + k, b.1) > 2.0 {
                            land.hedges.push(((a.0 + k, b.1), (4.2, 1.5, 1.4)));
                        }
                        k += 4.0;
                    }
                }
                if crop == 0 && bales {
                    for _ in 0..7 {
                        let (bx, by) =
                            (x + 8.0 + rng.next_f64() * (wide - 16.0), y + 8.0 + rng.next_f64() * (deep - 16.0));
                        if index.clearance(bx, by) > 2.0 && !wooded(bx, by) {
                            land.bales.push((bx, by));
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
        land.farmyards.push((x, y, r));
        let k = rng.below(HOUSE_COLOURS) as usize;
        if index.clearance(x - 11.0, y + 6.0) > 8.0 {
            land.house(rng, (x - 11.0, y + 6.0), (11.0, 8.0), k);
        }
        if index.clearance(x + 8.0, y - 3.0) > 11.0 {
            land.barns.push((x, y));
            land.note((x + 11.0, y - 3.0), (20.0, 10.0, 8.0), false);
        }
    }

    // The villages: houses along their roads, and a church.
    let colours = HOUSE_COLOURS;
    let mut built: Vec<Disc> = Vec::new();
    let mut churches: Vec<Option<Disc>> = vec![None; villages.len()];
    for (x, y) in plots(net, index, rng, 18.0) {
        let Some(n) = villages.iter().position(|&village| inside(&[village], x, y, 0.0)) else { continue };
        let first = !built.iter().any(|b| inside(&villages[n..=n], b.0, b.1, 0.0));
        if first && index.clearance(x, y) > 11.0 && inside(&villages[n..=n], x, y, -60.0) {
            land.churches.push((x, y));
            let middle = f64::from(x as f32 - 2.5);
            land.note((middle, y), (20.0, 9.0, 13.0), false);
            churches[n] = Some((x - 2.5, y, 15.0));
            built.extend(churches[n]);
        } else if !inside(churches[n].as_slice(), x, y, 7.0) && rng.below(8) > 0 {
            let k = rng.below(colours) as usize;
            let size = (9.0 + rng.next_f64() as f32 * 3.0, 7.5);
            land.house(rng, (x, y), size, k);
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
            let base = (jx, jy);
            if in_city(jx, jy) {
                continue;
            }
            if inside(&villages, jx, jy, 0.0) {
                if clear > 2.5 && roll < 0.35 && !inside(&built, jx, jy, 1.0) {
                    land.tree(rng, base);
                }
            } else if clear > 2.5 && !inside(&farms, jx, jy, 2.0) {
                let trees = if wooded(jx, jy) { 3 } else { u64::from(roll < 0.05) };
                for _ in 0..trees {
                    let (tx, ty) = (jx + (rng.next_f64() - 0.5) * 16.0, jy + (rng.next_f64() - 0.5) * 16.0);
                    if index.clearance(tx, ty) > 2.0 && !inside(&villages, tx, ty, 0.0) && !in_city(tx, ty) {
                        land.tree(rng, (tx, ty));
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
        let (x, y) = (cx + angle.cos() * far_x, cy + angle.sin() * far_y);
        let h = 24.0 + rng.next_f64() as f32 * 42.0;
        if sea && y < net.expressway_y + r {
            continue;
        }
        land.hills.push((x, y, r, f64::from(h)));
    }
}

/// Close enough to the roads for somebody to live there.
fn inside_area(net: &RoadNetwork, x: f64, y: f64) -> bool {
    let (x0, _, x1, y1) = net.grid;
    x > x0 - 90.0 && x < x1 + 90.0 && y > net.expressway_y - 90.0 && y < y1 + 90.0
}

/// Places for billboards: wherever there's room, so they change nothing else about a city.
fn beside_the_expressways(net: &RoadNetwork, index: &RoadIndex, built: &[Built]) -> Vec<Roadside> {
    let mut signs: Vec<Roadside> = Vec::new();
    let ramps = Ramps::new(net);
    for (id, lane) in net.lanes.iter().enumerate() {
        let road = &net.roads[lane.road];
        if lane.is_connector() || road.kind != RoadKind::Expressway || !lane.right_lane {
            continue;
        }
        let mut s = 45.0;
        while s < lane.path.length() - 30.0 {
            let p = lane.path.pose_at(s);
            let high = net.elevation(id, s).0;
            s += 8.0;
            let (post, middle) = (p.shifted(-POST), p.shifted(-EDGE - SIGN_WIDTH / 2.0));
            let apart = signs.iter().map(|other| &other.middle).all(|o| (o.x - middle.x).hypot(o.y - middle.y) > APART);
            // From edge to edge. The traffic on streets below a viaduct fits under it.
            let mut across = (0..=6).map(|k| p.shifted(-EDGE - SIGN_WIDTH * f64::from(k) / 6.0));
            let room = across.all(|q| {
                let over_a_road = if high > 4.0 {
                    under_a_deck(net, &ramps, q.x, q.y) || at_interchange(net, q.x, q.y)
                } else {
                    index.clearance(q.x, q.y) < 0.0
                };
                !over_a_road && free(built, q.x, q.y, 2.5)
            });
            if apart && room && index.clearance(post.x, post.y) > 0.8 {
                signs.push(Roadside { post, middle, bottom: high + BOTTOM });
            }
        }
    }
    signs
}

/// The pillars of the viaducts and the ramps, wherever no other road is in the way.
fn pillars(net: &RoadNetwork, land: &mut Landscape) {
    for (id, lane) in net.lanes.iter().enumerate().filter(|(_, l)| l.rise.is_some()) {
        let path = &lane.path;
        let others = RoadIndex::of(net, |other| !std::ptr::eq(other, lane));
        let mut s = 14.0;
        while s < path.length() - 10.0 {
            let p = path.pose_at(s);
            let height = net.elevation(id, s).0 - THICK;
            if others.clearance(p.x, p.y) > 0.8 && height > 2.0 {
                land.pillars.push(Pillar { at: (p.x, p.y), radius: 0.75, height });
                s += 22.0;
            } else {
                s += 3.0;
            }
        }
    }
    for road in &net.roads {
        let Some(deck) = road.deck.as_ref().filter(|_| road.kind == RoadKind::Expressway) else { continue };
        let side = (deck.along.1, -deck.along.0);
        let at = |d: f64, off: f64| {
            let (x, y) = (deck.from.0 + deck.along.0 * d, deck.from.1 + deck.along.1 * d);
            (x + side.0 * off, y + side.1 * off)
        };
        let others = RoadIndex::of(net, |lane| lane.is_connector() || net.roads[lane.road].deck.as_ref() != Some(deck));
        let mut d = 30.0;
        while d < deck.length() - 20.0 {
            if deck.height(d) > 3.4 {
                // A little further along, if it has to be.
                let clear = |d: f64, off: f64| {
                    let (x, y) = at(d, off);
                    others.clearance(f64::from(x as f32), f64::from(y as f32)) > 0.6
                };
                let spot = [0.0, 5.0, -5.0, 9.0, -9.0].iter().map(|e| d + e).find(|&e| clear(e, -5.0) && clear(e, 5.0));
                if let Some(e) = spot {
                    let height = deck.height(e) - THICK;
                    land.pillars.extend([-5.0, 5.0].map(|off| Pillar { at: at(e, off), radius: 0.7, height }));
                    land.beams.push(Beam { at: at(e, 0.0), bottom: height - 0.75, along_x: side.0 != 0.0 });
                }
            }
            d += 27.0;
        }
    }
}
