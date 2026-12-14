//! The kinds of city there are, and the street plan of each.
//!
//! A plan is a grid of lines, some of them bent, with some links missing. `roads.rs`
//! builds the lanes from it. Every plan has a Market Avenue, where missions park their
//! car, and an expressway along its southern edge, because missions speak of both.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use vehicle_sim::rng::SimRng;

use super::geom::{Path, Pose2};
use super::roads::{JUNCTION_HALF, RoadKind};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CityType {
    /// A dense grid with one expressway along the harbour.
    #[default]
    Harbor,
    /// Wide blocks, bent streets, stop signs.
    Suburbs,
    /// Long winding roads between fields, and a village.
    Country,
    /// A city in four quarters, with two more expressways crossing above its middle.
    Crossing,
}

impl CityType {
    pub const ALL: [Self; 4] = [Self::Harbor, Self::Suburbs, Self::Country, Self::Crossing];

    pub fn label(self) -> &'static str {
        match self {
            Self::Harbor => "Harbor city",
            Self::Suburbs => "Suburbs",
            Self::Country => "Country",
            Self::Crossing => "Expressway crossing",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Harbor => "A dense grid with traffic lights, and an expressway along the waterfront.",
            Self::Suburbs => "Wide blocks and bending streets, mostly houses, with stop signs and few lights.",
            Self::Country => "Long winding roads between fields and woods, a village, and an expressway.",
            Self::Crossing => {
                "Two expressways on viaducts meet in a cloverleaf above the city. A third follows the harbor."
            }
        }
    }

    /// The name on the command line.
    pub fn id(self) -> &'static str {
        match self {
            Self::Harbor => "harbor",
            Self::Suburbs => "suburbs",
            Self::Country => "country",
            Self::Crossing => "crossing",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    /// Is there water south of the expressway?
    pub fn by_the_sea(self) -> bool {
        self != Self::Country
    }
}

/// Which city: its type, and a number that decides everything else about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct City {
    pub kind: CityType,
    pub number: u64,
}

impl City {
    pub fn new(kind: CityType, number: u64) -> Self {
        Self { kind, number }
    }
}

impl Default for City {
    fn default() -> Self {
        1.into()
    }
}

impl From<u64> for City {
    fn from(number: u64) -> Self {
        Self::new(CityType::Harbor, number)
    }
}

/// One line of the grid: a street, or an expressway right across the city.
#[derive(Clone, Debug)]
pub(super) struct Line {
    pub at: f64,
    pub name: String,
    pub kind: RoadKind,
}

impl Line {
    pub fn expressway(&self) -> bool {
        self.kind == RoadKind::Expressway
    }
}

#[derive(Clone, Debug)]
pub(super) struct Plan {
    /// West to east, and south to north.
    pub columns: Vec<Line>,
    pub rows: Vec<Line>,
    /// How far each junction is off its lines: `[i][j]`.
    pub moved: Vec<Vec<(f64, f64)>>,
    /// The links that are missing, by their western or southern junction: `[i][j]`.
    pub no_east: Vec<Vec<bool>>,
    pub no_north: Vec<Vec<bool>>,
    /// How far roads swing out between junctions, as a share of their length.
    pub swing: f64,
    /// The row of Market Avenue.
    pub avenue: usize,
    pub lights: Lights,
}

/// Which junctions of three or more arms have lights. The others have stop signs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Lights {
    Everywhere,
    OnTheAvenue,
    Nowhere,
}

const ROWS: [&str; 6] = ["Water St", "Market Ave", "Union St", "Oak St", "Hill St", "Crest Ave"];
const COLUMNS: [&str; 8] = ["1st St", "2nd St", "3rd St", "4th St", "5th St", "6th St", "7th St", "8th St"];
const SUBURB_ROWS: [&str; 5] = ["Lakeside Dr", "Market Ave", "Orchard Rd", "Chestnut Dr", "Ridge Rd"];
const SUBURB_COLUMNS: [&str; 5] = ["Alder Ln", "Birch Ln", "Cedar Ln", "Dogwood Ln", "Elm Ln"];
const COUNTRY_ROWS: [&str; 4] = ["Creek Rd", "Market Ave", "Quarry Rd", "Old Forest Rd"];
const COUNTRY_COLUMNS: [&str; 4] = ["Windmill Rd", "Church Rd", "Barn Rd", "Hollow Rd"];

/// `n` lines with gaps from the ranges `gap` gives, centred on zero.
fn lines(rng: &mut SimRng, n: usize, gap: impl Fn(usize) -> (f64, f64)) -> Vec<f64> {
    let mut v = vec![0.0];
    for k in 1..n {
        let (lo, hi) = gap(k - 1);
        let last = v[k - 1];
        v.push(last + lo + rng.next_f64() * (hi - lo));
    }
    let mid = (v[0] + v[n - 1]) / 2.0;
    v.iter().map(|x| (x - mid).round()).collect()
}

fn streets(at: Vec<f64>, names: &[&str], kind: RoadKind) -> Vec<Line> {
    at.into_iter().zip(names).map(|(at, name)| Line { at, name: name.to_string(), kind }).collect()
}

impl Plan {
    pub fn new(kind: CityType, rng: &mut SimRng) -> Self {
        match kind {
            CityType::Harbor => Self::harbor(rng, 6, 4),
            CityType::Suburbs => Self::suburbs(rng),
            CityType::Country => Self::country(rng),
            CityType::Crossing => Self::crossing(rng),
        }
    }

    fn of(columns: Vec<Line>, rows: Vec<Line>, lights: Lights) -> Self {
        let (nx, ny) = (columns.len(), rows.len());
        Self {
            columns,
            rows,
            moved: vec![vec![(0.0, 0.0); ny]; nx],
            no_east: vec![vec![false; ny]; nx],
            no_north: vec![vec![false; ny]; nx],
            swing: 0.0,
            avenue: 1,
            lights,
        }
    }

    /// The first kind there was. Saves and servers count on every number of it staying the
    /// same city, so the dice are thrown in the order they always were.
    fn harbor(rng: &mut SimRng, nx: usize, ny: usize) -> Self {
        let xs = lines(rng, nx, |_| (115.0, 150.0));
        let ys = lines(rng, ny, |_| (100.0, 135.0));
        let mut rows = streets(ys, &ROWS, RoadKind::Street);
        rows[1].kind = RoadKind::Avenue;
        let mut plan = Self::of(streets(xs, &COLUMNS, RoadKind::Street), rows, Lights::Everywhere);
        // A few interior links are dropped for variety, as long as both ends keep three arms.
        let mut removed = 0;
        for _ in 0..40 {
            if removed >= 2 {
                break;
            }
            if rng.below(2) == 0 {
                let i = 1 + rng.below(nx as u64 - 3) as usize;
                let j = 1 + rng.below(ny as u64 - 2) as usize;
                if !plan.no_east[i][j] && plan.street_arms(i, j) >= 4 && plan.street_arms(i + 1, j) >= 4 {
                    plan.no_east[i][j] = true;
                    removed += 1;
                }
            } else {
                // A link between two interior rows.
                let i = 1 + rng.below(nx as u64 - 2) as usize;
                let j = 1 + rng.below(ny as u64 - 3) as usize;
                if !plan.no_north[i][j] && plan.street_arms(i, j) >= 4 && plan.street_arms(i, j + 1) >= 4 {
                    plan.no_north[i][j] = true;
                    removed += 1;
                }
            }
        }
        plan
    }

    fn suburbs(rng: &mut SimRng) -> Self {
        let (nx, ny) = (4 + rng.below(2) as usize, 4 + rng.below(2) as usize);
        let xs = lines(rng, nx, |_| (170.0, 240.0));
        let ys = lines(rng, ny, |_| (168.0, 220.0));
        let mut rows = streets(ys, &SUBURB_ROWS, RoadKind::Street);
        rows[1].kind = RoadKind::Avenue;
        let mut plan = Self::of(streets(xs, &SUBURB_COLUMNS, RoadKind::Street), rows, Lights::OnTheAvenue);
        plan.swing = 0.09;
        plan.move_junctions(rng, 14.0);
        let n = 1 + rng.below(nx as u64 + ny as u64 - 6) as usize;
        plan.thin(rng, n);
        plan
    }

    fn country(rng: &mut SimRng) -> Self {
        let (nx, ny) = (4, 3 + rng.below(2) as usize);
        let xs = lines(rng, nx, |_| (290.0, 400.0));
        let ys = lines(rng, ny, |_| (240.0, 330.0));
        let rows = streets(ys, &COUNTRY_ROWS, RoadKind::Country);
        let mut plan = Self::of(streets(xs, &COUNTRY_COLUMNS, RoadKind::Country), rows, Lights::Nowhere);
        plan.swing = 0.14;
        plan.move_junctions(rng, 45.0);
        let n = 1 + rng.below(3) as usize;
        plan.thin(rng, n);
        plan
    }

    /// The middle row and the middle column are expressways, with an interchange where they
    /// cross. Its blocks are wide enough for that. Only the expressways' ends are junctions:
    /// in between, the streets pass below.
    fn crossing(rng: &mut SimRng) -> Self {
        let (west, east) = (2 + rng.below(2) as usize, 2 + rng.below(2) as usize);
        let (south, north) = (2, 2 + rng.below(2) as usize);
        let (nx, ny) = (west + 1 + east, south + 1 + north);
        // The outermost blocks are long, so that the expressways can climb.
        let gaps = move |middle: usize, last: usize| {
            move |k: usize| match k {
                _ if k == 0 || k == last => (186.0, 200.0),
                _ if k + 1 == middle || k == middle => (172.0, 185.0),
                _ => (115.0, 145.0),
            }
        };
        let xs = lines(rng, nx, gaps(west, nx - 2));
        let ys = lines(rng, ny, gaps(south, ny - 2));
        let with_middle = |at: Vec<f64>, names: &[&str], middle: usize, name: &str| {
            let mut names: Vec<&str> = names.to_vec();
            names.insert(middle, name);
            let mut lines = streets(at, &names, RoadKind::Street);
            lines[middle].kind = RoadKind::Expressway;
            lines
        };
        let columns = with_middle(xs, &COLUMNS, west, "Crosstown");
        let mut rows = with_middle(ys, &ROWS, south, "Midtown");
        rows[1].kind = RoadKind::Avenue;
        let mut plan = Self::of(columns, rows, Lights::Everywhere);
        let n = 1 + rng.below(3) as usize;
        plan.thin(rng, n);
        plan
    }

    /// Whether there's a junction where these lines meet.
    pub fn has(&self, i: usize, j: usize) -> bool {
        let inside = |k: usize, n: usize| k > 0 && k + 1 < n;
        !(self.columns[i].expressway() && inside(j, self.rows.len())
            || self.rows[j].expressway() && inside(i, self.columns.len()))
    }

    /// The next junction east along the row, if there's a road to it.
    pub fn east(&self, i: usize, j: usize) -> Option<usize> {
        if self.no_east[i][j] || !self.has(i, j) {
            return None;
        }
        (i + 1..self.columns.len()).find(|&k| self.has(k, j))
    }

    /// The next junction north along the column, likewise.
    pub fn north(&self, i: usize, j: usize) -> Option<usize> {
        if self.no_north[i][j] || !self.has(i, j) {
            return None;
        }
        (j + 1..self.rows.len()).find(|&k| self.has(i, k))
    }

    pub fn place(&self, i: usize, j: usize) -> (f64, f64) {
        let (dx, dy) = self.moved[i][j];
        (self.columns[i].at + dx, self.rows[j].at + dy)
    }

    /// The streets between junctions, as their two ends.
    fn street_links(&self) -> Vec<[(usize, usize); 2]> {
        let mut links = Vec::new();
        for i in 0..self.columns.len() {
            for j in 0..self.rows.len() {
                if let Some(k) = self.east(i, j).filter(|_| !self.rows[j].expressway()) {
                    links.push([(i, j), (k, j)]);
                }
                if let Some(k) = self.north(i, j).filter(|_| !self.columns[i].expressway()) {
                    links.push([(i, j), (i, k)]);
                }
            }
        }
        links
    }

    fn street_arms(&self, i: usize, j: usize) -> usize {
        self.street_links().iter().flatten().filter(|&&at| at == (i, j)).count()
    }

    /// Every junction can be reached by street.
    fn connected(&self) -> bool {
        let links = self.street_links();
        let mut seen = BTreeSet::from([links[0][0]]);
        while let Some(&[a, b]) = links.iter().find(|[a, b]| seen.contains(a) != seen.contains(b)) {
            seen.extend([a, b]);
        }
        links.iter().flatten().all(|at| seen.contains(at))
    }

    /// Drops up to `n` streets. Every junction keeps two, and Market Avenue stays whole.
    /// Nobody turns round, so this is also what keeps every lane within reach of every other.
    fn thin(&mut self, rng: &mut SimRng, n: usize) {
        let mut removed = 0;
        for _ in 0..60 {
            if removed == n {
                break;
            }
            let links = self.street_links();
            let [(i, j), (i2, j2)] = links[rng.below(links.len() as u64) as usize];
            let east = j == j2;
            if east && j == self.avenue || self.street_arms(i, j) < 3 || self.street_arms(i2, j2) < 3 {
                continue;
            }
            let gone = if east { &mut self.no_east } else { &mut self.no_north };
            gone[i][j] = true;
            if self.connected() {
                removed += 1;
            } else {
                let gone = if east { &mut self.no_east } else { &mut self.no_north };
                gone[i][j] = false;
            }
        }
    }

    /// Moves every junction off the grid, except the two where the ramps begin.
    fn move_junctions(&mut self, rng: &mut SimRng, by: f64) {
        let corner = self.columns.len() - 1;
        for (i, column) in self.moved.iter_mut().enumerate() {
            for (j, at) in column.iter_mut().enumerate() {
                let mut dice = || ((rng.next_f64() * 2.0 - 1.0) * by).round();
                let moved = (dice(), dice());
                if j > 0 || (i > 0 && i < corner) {
                    // Nothing comes closer to the expressway.
                    *at = (moved.0, if j == 0 { moved.1.abs() } else { moved.1 });
                }
            }
        }
    }
}

/// How high an expressway's deck is along its length.
///
/// The road is straight, so the height follows from the place. The lanes themselves stay
/// flat paths, because nothing about the traffic depends on the height.
#[derive(Clone, Debug, PartialEq)]
pub struct Deck {
    /// Where it begins, and the direction it runs in.
    pub from: (f64, f64),
    pub along: (f64, f64),
    /// Distance and height. In between it rises smoothly.
    knots: Vec<(f64, f64)>,
}

/// Enough for a van below, and for the deck itself.
pub const DECK_HEIGHT: f64 = 6.6;
/// How long the climb from the ground to that is, at most.
const CLIMB: f64 = 150.0;
/// How wide the space is that a deck must leave free above a road.
const UNDERPASS: f64 = 13.0;

impl Deck {
    /// For an expressway `length` long. It's above what crosses it at `streets`, and twice
    /// as high at `above`, where it crosses another.
    pub(super) fn new(from: (f64, f64), along: (f64, f64), length: f64, streets: &[f64], above: Option<f64>) -> Self {
        let first = streets.iter().copied().fold(length / 2.0, f64::min) - UNDERPASS;
        let last = streets.iter().copied().fold(length / 2.0, f64::max) + UNDERPASS;
        let (start, end) = (JUNCTION_HALF, length - JUNCTION_HALF);
        let mut knots = vec![(start, 0.0), (first.min(start + CLIMB), DECK_HEIGHT)];
        if let Some(at) = above {
            let before = streets.iter().copied().filter(|&s| s < at).fold(knots[1].0, f64::max) + UNDERPASS;
            let after = streets.iter().copied().filter(|&s| s > at).fold(last.max(end - CLIMB), f64::min) - UNDERPASS;
            let top = 2.0 * DECK_HEIGHT;
            knots.extend([(before, DECK_HEIGHT), (at - UNDERPASS, top), (at + UNDERPASS, top), (after, DECK_HEIGHT)]);
        }
        knots.extend([(last.max(end - CLIMB), DECK_HEIGHT), (end, 0.0)]);
        Self { from, along, knots }
    }

    pub fn length(&self) -> f64 {
        self.knots[self.knots.len() - 1].0
    }

    /// How far along the deck a place is.
    pub fn distance(&self, x: f64, y: f64) -> f64 {
        (x - self.from.0) * self.along.0 + (y - self.from.1) * self.along.1
    }

    pub fn height_at(&self, at: &Pose2) -> f64 {
        self.height(self.distance(at.x, at.y))
    }

    /// The height `d` metres along.
    pub fn height(&self, d: f64) -> f64 {
        let k = self.knots.partition_point(|&(at, _)| at <= d);
        let Some(&(d1, h1)) = self.knots.get(k) else { return self.knots[k - 1].1 };
        let Some(&(d0, h0)) = k.checked_sub(1).and_then(|k| self.knots.get(k)) else { return h1 };
        let t = (d - d0) / (d1 - d0);
        h0 + (h1 - h0) * t * t * (3.0 - 2.0 * t)
    }
}

/// How high a ramp between two expressways is along its length. It begins on one deck and
/// ends on the other. As long as it's on them it has their height.
#[derive(Clone, Debug, PartialEq)]
pub struct Rise {
    from: Deck,
    to: Deck,
    /// Where it leaves the first deck and where it reaches the second, with the height and
    /// the slope there.
    ends: [(f64, f64, f64); 2],
}

impl Rise {
    pub(super) fn new(path: &Path, from: &Deck, to: &Deck, shared: f64) -> Self {
        let end = |deck: &Deck, s: f64| {
            let height = |s: f64| deck.height_at(&path.pose_at(s));
            (s, height(s), (height(s + 0.5) - height(s - 0.5)))
        };
        let ends = [end(from, shared), end(to, path.length() - shared)];
        Self { from: from.clone(), to: to.clone(), ends }
    }

    pub fn height(&self, path: &Path, s: f64) -> f64 {
        let [(s0, h0, m0), (s1, h1, m1)] = self.ends;
        if s <= s0 {
            return self.from.height_at(&path.pose_at(s));
        }
        if s >= s1 {
            return self.to.height_at(&path.pose_at(s));
        }
        // The smooth curve with these heights and slopes at its ends.
        let (len, t) = (s1 - s0, (s - s0) / (s1 - s0));
        let (t2, t3) = (t * t, t * t * t);
        h0 * (2.0 * t3 - 3.0 * t2 + 1.0)
            + m0 * len * (t3 - 2.0 * t2 + t)
            + h1 * (3.0 * t2 - 2.0 * t3)
            + m1 * len * (t3 - t2)
    }
}

/// The measures of an interchange: a cloverleaf. Distances along an expressway are from the
/// point where the two cross.
pub mod clover {
    /// The radius of the loops, which are for turning left.
    pub const LOOP: f64 = 33.0;
    /// The radius of the bends of the ramps for turning right, which go round the loops.
    pub const BEND: f64 = 60.0;
    /// From the middle of an expressway to the middle of the lane beside its right lane.
    pub const BESIDE: f64 = 9.0;
    /// Where a loop begins or ends.
    pub const LOOP_AT: f64 = BESIDE + LOOP;
    /// Where the line of a right-turn ramp would meet the lane beside the expressway.
    pub const CORNER: f64 = BESIDE + 2.0 * LOOP + std::f64::consts::SQRT_2 * (LOOP + 8.0);
    /// Where such a ramp begins or ends: earlier by the tangent of its bend.
    pub const TURN_AT: f64 = CORNER + BEND * 0.414_213_562_373_095_1;
    /// How long the moves are between the right lane and the one beside it.
    pub const LOOP_TAPER: f64 = 37.0;
    pub const TURN_TAPER: f64 = 45.0;
    /// How far an expressway's deck is wide enough for the lanes beside it.
    pub const REACH: f64 = TURN_AT + TURN_TAPER;
}
