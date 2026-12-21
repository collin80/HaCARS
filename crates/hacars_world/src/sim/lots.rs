//! Car parks beside the streets. Only a city for a heist has them ([`City::with_lots`]), and
//! there they take the place of whatever would stand there.
//!
//! [`City::with_lots`]: super::cities::City::with_lots

use vehicle_sim::dynamics::Ground;
use vehicle_sim::rng::SimRng;

use super::geom::Pose2;
use super::land::{Landscape, RoadIndex, at_interchange};
use super::roads::{LANE_WIDTH, RoadKind, RoadNetwork, SIDEWALK_WIDTH, STREET_HALF_WIDTH};

/// How many cars fit in one.
pub const STALLS: usize = 9;
pub const STALL_WIDTH: f64 = 2.9;
pub const STALL_DEPTH: f64 = 5.2;
/// Along the street, and away from it.
pub const LENGTH: f64 = STALLS as f64 * STALL_WIDTH + 1.6;
pub const DEPTH: f64 = 14.0;
/// How many a city has.
pub const LOTS: usize = 8;
/// How far from the middle of the lane one begins: behind the pavement.
const BEHIND: f64 = STREET_HALF_WIDTH - LANE_WIDTH / 2.0 + SIDEWALK_WIDTH;
/// How far apart they are, at least, and how far from the middle of Market Avenue at most.
const APART: f64 = 85.0;
const REACH: f64 = 800.0;
/// How much the street may bend in front of one (1/m).
const MOST_CURVED: f64 = 0.007;

/// A row of stalls at the back, and room to turn in front of it, open to the street.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lot {
    /// Its middle, with the heading of the lane in front of it. The street is to its left.
    pub at: Pose2,
}

impl Lot {
    /// A place in it: `along` metres on in the direction of the traffic, `back` metres away
    /// from the street, both from the middle.
    pub fn place(&self, along: f64, back: f64) -> (f64, f64) {
        let (f, l) = (self.at.forward(), self.at.left());
        (self.at.x + f.0 * along - l.0 * back, self.at.y + f.1 * along - l.1 * back)
    }

    /// Where the car in stall `i` stands, its nose to the street.
    pub fn stall(&self, i: usize) -> Pose2 {
        let along = (i as f64 - (STALLS as f64 - 1.0) / 2.0) * STALL_WIDTH;
        let (x, y) = self.place(along, (DEPTH - STALL_DEPTH) / 2.0);
        Pose2::new(x, y, self.at.heading + std::f64::consts::FRAC_PI_2)
    }

    /// Whether a place is in it, or closer to it than `margin`.
    pub fn holds(&self, x: f64, y: f64, margin: f64) -> bool {
        let (f, l) = (self.at.forward(), self.at.left());
        let (dx, dy) = (x - self.at.x, y - self.at.y);
        (dx * f.0 + dy * f.1).abs() < LENGTH / 2.0 + margin && (dx * l.0 + dy * l.1).abs() < DEPTH / 2.0 + margin
    }

    /// Whether a box on the map, by its middle and size, reaches into it.
    fn overlaps(&self, (x, y): (f64, f64), (w, d): (f64, f64)) -> bool {
        // Both ways round, as neither has to be along the axes for the other.
        let (f, l) = (self.at.forward(), self.at.left());
        let (dx, dy) = (x - self.at.x, y - self.at.y);
        let reach = |n: (f64, f64)| (n.0 * w).abs() / 2.0 + (n.1 * d).abs() / 2.0;
        let own =
            |n: (f64, f64)| LENGTH / 2.0 * (f.0 * n.0 + f.1 * n.1).abs() + DEPTH / 2.0 * (l.0 * n.0 + l.1 * n.1).abs();
        [f, l, (1.0, 0.0), (0.0, 1.0)].into_iter().all(|n| (dx * n.0 + dy * n.1).abs() < reach(n) + own(n) + 0.8)
    }

    fn free_of_roads(&self, net: &RoadNetwork, index: &RoadIndex) -> bool {
        (0..=10).all(|i| {
            (0..=5).all(|k| {
                let along = LENGTH * (f64::from(i) / 10.0 - 0.5);
                let (x, y) = self.place(along, 0.4 + (DEPTH - 0.4) * (f64::from(k) / 5.0 - 0.5));
                index.clearance(x, y) > 0.0 && !at_interchange(net, x, y)
            })
        })
    }
}

/// Chooses them. The first two are the furthest apart: two teams have their bases there.
pub fn choose(net: &RoadNetwork, number: u64) -> Vec<Lot> {
    let mut rng = SimRng::new(number ^ 0x1075_0F7E);
    let index = RoadIndex::new(net);
    let middle = net.lane(net.parking.lane).path.pose_at(net.parking.s);
    let mut places = Vec::new();
    for lane in &net.lanes {
        let road = &net.roads[lane.road];
        let street = matches!(road.kind, RoadKind::Street | RoadKind::Avenue | RoadKind::Country);
        if lane.is_connector() || !street || road.deck.is_some() || lane.rise.is_some() {
            continue;
        }
        let half = LENGTH / 2.0;
        let mut s = 12.0 + half;
        while s < lane.path.length() - 12.0 - half {
            let p = lane.path.pose_at(s);
            let straight = [-half, 0.0, half].iter().all(|d| lane.path.curvature_at(s + d).abs() < MOST_CURVED);
            if straight && p.distance(&middle) < REACH {
                places.push(Lot { at: p.shifted(-(BEHIND + DEPTH / 2.0)) });
            }
            s += 9.0;
        }
    }
    let mut lots: Vec<Lot> = Vec::new();
    while lots.len() < LOTS && !places.is_empty() {
        let lot = places.swap_remove(rng.below(places.len() as u64) as usize);
        if lots.iter().all(|l| l.at.distance(&lot.at) > APART) && lot.free_of_roads(net, &index) {
            lots.push(lot);
        }
    }
    let pairs = (0..lots.len()).flat_map(|i| (i + 1..lots.len()).map(move |j| (i, j)));
    let far = |&(i, j): &(usize, usize)| lots[i].at.distance(&lots[j].at);
    if let Some((i, j)) = pairs.max_by(|a, b| far(a).total_cmp(&far(b))) {
        lots.swap(0, i);
        // (If the second was in the first place, it has just moved.)
        lots.swap(1, if j == 0 { i } else { j });
    }
    lots
}

/// Makes room for them.
pub fn clear(lots: &[Lot], land: &mut Landscape) {
    let taken = |at, (w, d): (f32, f32)| lots.iter().any(|l| l.overlaps(at, (w.into(), d.into())));
    let near = |(x, y): (f64, f64), margin| lots.iter().any(|l| l.holds(x, y, margin));
    land.buildings.retain(|b| !taken(b.at, (b.size.0, b.size.1)));
    land.houses.retain(|h| !taken(h.at, h.size));
    land.built.retain(|b| !taken(b.at, (b.size.0 as f32, b.size.1 as f32)));
    land.trees.retain(|t| !near(t.at, 1.5));
    land.hedges.retain(|h| !near(h.0, 2.5));
    land.bales.retain(|b| !near(*b, 1.5));
    land.churches.retain(|c| !near(*c, 14.0));
    land.barns.retain(|b| !near(*b, 21.0));
    land.ponds.retain(|&(x, y, r)| !near((x, y), r + 1.0));
    land.hills.retain(|&(x, y, r, _)| !near((x, y), r));
}

/// What they're paved with, or `None` outside of them.
pub fn ground(lots: &[Lot], x: f64, y: f64) -> Option<Ground> {
    lots.iter().any(|l| l.holds(x, y, 0.5)).then_some(Ground::Road)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::bump::Solid;
    use crate::sim::cities::{City, CityType};
    use crate::sim::world::Body;

    #[test]
    fn every_city_can_have_them_and_no_other_changes() {
        for kind in CityType::ALL {
            for number in 1..5 {
                let city = City::new(kind, number);
                let (plain, net) = (RoadNetwork::new(city), RoadNetwork::new(city.with_lots()));
                assert!(plain.lots.is_empty() && plain.lanes == net.lanes);
                assert!(net.lots.len() >= 6, "{kind:?} {number}: {}", net.lots.len());
                let apart = net.lots[0].at.distance(&net.lots[1].at);
                assert!(apart > 200.0, "{kind:?} {number}: the bases are {apart:.0} m apart");
                for lot in &net.lots {
                    // A car can stand in every stall, and get from there to the street.
                    for i in 0..STALLS {
                        let at = lot.stall(i);
                        assert_eq!(net.land().ground(at.x, at.y), Ground::Road);
                        for ahead in 0..5 {
                            let (f, d) = (at.forward(), f64::from(ahead) * 3.0);
                            let at = Pose2::new(at.x + f.0 * d, at.y + f.1 * d, at.heading);
                            let car = Solid::new(Body::Van, at, 0.0, 0.0, 0.0);
                            let hit = net.land().solids.touching(&car, 0.0);
                            assert!(hit.is_empty(), "{kind:?} {number}: stall {i}, {d} m on: {hit:?}");
                        }
                    }
                }
            }
        }
    }
}
