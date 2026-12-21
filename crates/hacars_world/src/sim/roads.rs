//! The road network: a procedurally generated city, and its expressways. `cities.rs` has the
//! street plans.
//!
//! Everything is a **lane graph**. Each [`Lane`] is one directed lane with
//! its own path; it lists the lanes a car can continue into. Streets have one
//! lane each way. Junctions are boxes crossed by *connector* lanes (straight
//! on, left, right). A junction with three or more arms has traffic lights,
//! one green phase per approach in turn, so movements from different
//! approaches never cross on green, or stop signs, where one car goes at a time.
//! An expressway has two lanes each way:
//! the right lane splits off after the on-ramp and merges back (giving way)
//! before the off-ramp.
//!
//! Pure 2-D geometry, no Bevy. Right-hand traffic. Only a [`Deck`] knows about heights.

use std::f64::consts::{FRAC_PI_2, PI};
use std::sync::OnceLock;

use vehicle_sim::rng::SimRng;

use super::cities::{City, CityType, Deck, Lights, Plan, Rise, Zone, clover, exit};
use super::geom::{Path, Pose2, heading_delta};
use super::land::Landscape;
use super::lots::{self, Lot};

pub type LaneId = usize;
pub type JunctionId = usize;

pub const LANE_WIDTH: f64 = 3.5;
/// Street centreline to kerb: a lane, plus a parking strip.
pub const STREET_HALF_WIDTH: f64 = 5.5;
pub const SIDEWALK_WIDTH: f64 = 3.0;
/// Junction centre to the edge of its box (where stop lines are).
pub const JUNCTION_HALF: f64 = STREET_HALF_WIDTH + SIDEWALK_WIDTH;
/// Where a parked car sits, measured from its lane's centre (to the right).
pub const CURB_OFFSET: f64 = 2.6;
/// Sideways acceleration drivers accept in turns (m/s²).
const TURN_LATERAL_ACCEL: f64 = 3.0;
/// Expressway corner radius, inner lane.
const RAMP_RADIUS: f64 = 40.0;
/// Distance from the city's south edge to the expressway's centreline.
const EXPRESSWAY_GAP: f64 = 72.0;

/// Compass direction of a junction arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dir {
    North,
    East,
    South,
    West,
}

impl Dir {
    pub const ALL: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];

    pub fn heading(self) -> f64 {
        match self {
            Self::East => 0.0,
            Self::North => FRAC_PI_2,
            Self::West => PI,
            Self::South => -FRAC_PI_2,
        }
    }

    pub fn vector(self) -> (f64, f64) {
        match self {
            Self::East => (1.0, 0.0),
            Self::North => (0.0, 1.0),
            Self::West => (-1.0, 0.0),
            Self::South => (0.0, -1.0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Turn {
    Straight,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoadKind {
    Street,
    Avenue,
    /// Without pavements, kerbs or lamps.
    Country,
    Expressway,
    Ramp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Road {
    pub name: String,
    pub kind: RoadKind,
    /// For an expressway that leaves the ground.
    pub deck: Option<Deck>,
}

impl Road {
    fn new(name: &str, kind: RoadKind) -> Self {
        Self { name: name.into(), kind, deck: None }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaneKind {
    /// A lane of a street, ramp or the expressway.
    Road,
    /// A path across a junction box from one approach to an exit.
    Connector { junction: JunctionId, approach: usize, turn: Turn },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lane {
    pub path: Path,
    pub kind: LaneKind,
    /// Index into [`RoadNetwork::roads`]. A connector belongs to the road it exits onto.
    pub road: usize,
    pub speed_limit_kph: f64,
    /// Lanes a car can continue into from the end of this one.
    pub next: Vec<LaneId>,
    /// Where this lane merges into another, the lanes whose traffic it gives way to.
    pub yield_to: Vec<LaneId>,
    /// The junction approach this lane ends at, if it ends at a junction.
    pub approach: Option<(JunctionId, usize)>,
    /// Draw a lane line along this lane's left edge (between same-direction lanes).
    pub lane_line_left: bool,
    /// The right lane of an expressway, or a piece of it.
    pub right_lane: bool,
    /// It begins or ends with a move sideways, which drivers signal.
    pub begins_right: bool,
    pub ends_left: bool,
    /// Lanes with the same beginning or the same end, where lanes part and join. Whoever is
    /// within `shared` metres of it is in the way on both.
    pub same_start: Vec<LaneId>,
    pub same_end: Vec<LaneId>,
    pub shared: f64,
    /// A ramp between two expressways that aren't on the ground.
    pub rise: Option<Rise>,
}

impl Lane {
    pub fn is_connector(&self) -> bool {
        matches!(self.kind, LaneKind::Connector { .. })
    }

    pub fn turn(&self) -> Option<Turn> {
        match self.kind {
            LaneKind::Connector { turn, .. } => Some(turn),
            LaneKind::Road => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Approach {
    /// The arm traffic arrives from.
    pub arm: Dir,
    pub lane_in: LaneId,
    /// The connectors from this approach.
    pub connectors: Vec<LaneId>,
}

/// Fixed-time traffic lights: each approach gets the green in turn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SignalPlan {
    pub green: f64,
    pub amber: f64,
    /// Everyone red, so the box can clear before the next approach goes.
    pub all_red: f64,
    /// Shifts this junction's cycle, so neighbours aren't in lockstep.
    pub offset: f64,
}

impl SignalPlan {
    fn slot(&self) -> f64 {
        self.green + self.amber + self.all_red
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    Green,
    Amber,
    Red,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Junction {
    pub x: f64,
    pub y: f64,
    pub arms: Vec<Dir>,
    pub approaches: Vec<Approach>,
    /// `None` for a plain bend, which needs no lights, and where there are stop signs.
    pub signal: Option<SignalPlan>,
    /// Everyone stops here, and then one car goes at a time.
    pub all_way_stop: bool,
    /// The names of the roads that meet here, for describing places.
    pub name: String,
}

impl Junction {
    /// The light shown to approach `i` at sim time `t` (seconds). Green when
    /// there are no lights.
    pub fn light(&self, i: usize, t: f64) -> Light {
        let Some(plan) = self.signal else { return Light::Green };
        let n = self.approaches.len() as f64;
        let cycle = plan.slot() * n;
        let u = (t + plan.offset).rem_euclid(cycle);
        let phase = (u / plan.slot()).floor() as usize;
        if phase != i {
            return Light::Red;
        }
        let within = u - phase as f64 * plan.slot();
        if within < plan.green {
            Light::Green
        } else if within < plan.green + plan.amber {
            Light::Amber
        } else {
            Light::Red
        }
    }
}

/// A place a car can be parked: a lane, a distance along it, and the kerb side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParkingSpot {
    pub lane: LaneId,
    pub s: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RoadNetwork {
    pub kind: CityType,
    pub lanes: Vec<Lane>,
    pub junctions: Vec<Junction>,
    pub roads: Vec<Road>,
    /// The city grid's extent: (min x, min y, max x, max y) of junction centres.
    pub grid: (f64, f64, f64, f64),
    /// The expressway's centreline y; the harbour starts south of it.
    pub expressway_y: f64,
    /// Where a mission's parked car waits: on Market Avenue, mid-block.
    pub parking: ParkingSpot,
    /// Where two expressways cross, with ramps between them.
    pub interchange: Option<(f64, f64)>,
    /// Where a mission's car starts a drive.
    pub drive_start: ParkingSpot,
    /// Where expressways across the city have exits: the road, and the place on it.
    pub exits: Vec<(usize, (f64, f64))>,
    /// The edges between downtown, the suburbs and the country, if there are any: the boxes
    /// (min x, min y, max x, max y) that the first two are in.
    pub zones: Option<[(f64, f64, f64, f64); 2]>,
    /// Car parks, in a city for a heist.
    pub lots: Vec<Lot>,
    /// What stands beside the roads, once somebody has asked.
    land: OnceLock<Box<Landscape>>,
    /// The boxes that the lanes are in: min x, min y, max x, max y.
    boxes: Vec<(f64, f64, f64, f64)>,
}

/// How far two lanes are in each other's way where one moves out of the other: an
/// expressway's right lane, and a ramp of an interchange, which moves faster.
const SHARED_TAPER: f64 = 38.0;
const SHARED_RAMP: f64 = 27.0;

/// Two lanes with the same beginning.
fn part(lanes: &mut [Lane], a: LaneId, b: LaneId, shared: f64) {
    for (lane, other) in [(a, b), (b, a)] {
        lanes[lane].same_start.push(other);
        lanes[lane].shared = shared;
    }
}

/// Two lanes with the same end.
fn join(lanes: &mut [Lane], a: LaneId, b: LaneId, shared: f64) {
    for (lane, other) in [(a, b), (b, a)] {
        lanes[lane].same_end.push(other);
        lanes[lane].shared = shared;
    }
}

/// Turn speed for a connector of this radius.
fn turn_speed_kph(radius: f64) -> f64 {
    (TURN_LATERAL_ACCEL * radius).sqrt() * 3.6
}

impl RoadNetwork {
    pub fn new(city: City) -> Self {
        // Harbor cities have had these dice from the beginning.
        let salt = match city.kind {
            CityType::Harbor => 0x5EED_C17E,
            CityType::Suburbs => 0x5B0B_0001,
            CityType::Country => 0xC0C0_0002,
            CityType::Crossing => 0xC405_0003,
            CityType::Metro => 0x3E70_0004,
        };
        let mut rng = SimRng::new(city.number ^ salt);
        let plan = Plan::new(city.kind, &mut rng);
        let mut net = Self::build(city.kind, &plan, &mut rng);
        if city.lots {
            net.lots = lots::choose(&net, city.number);
        }
        net
    }

    /// A harbor city.
    pub fn city(number: u64) -> Self {
        Self::new(number.into())
    }

    fn build(kind: CityType, plan: &Plan, rng: &mut SimRng) -> Self {
        let (nx, ny) = (plan.columns.len(), plan.rows.len());
        let mut roads: Vec<Road> = Vec::new();
        for line in plan.rows.iter().chain(&plan.columns) {
            // An expressway across the city gets its lanes' roads further down.
            roads.push(Road::new(&line.name, line.kind));
        }
        let row_road = |j: usize| j;
        let col_road = |i: usize| ny + i;
        let expressway = roads.len();
        roads.push(Road::new(
            if kind == CityType::Country { "Valley Expressway" } else { "Harbor Expressway" },
            RoadKind::Expressway,
        ));
        let ramp_w = roads.len();
        roads.push(Road::new(if kind == CityType::Country { "West Ramp" } else { "Dock Ramp" }, RoadKind::Ramp));
        let ramp_e = roads.len();
        roads.push(Road::new(if kind == CityType::Country { "East Ramp" } else { "Pier Ramp" }, RoadKind::Ramp));
        // Those across the city: which line each is on, the road and its ramps.
        let mut across = Vec::new();
        for (line, row) in (0..ny).map(|j| (j, true)).chain((0..nx).map(|i| (i, false))) {
            let (lines, others, road) = if row {
                (&plan.rows, &plan.columns, row_road(line))
            } else {
                (&plan.columns, &plan.rows, col_road(line))
            };
            if !lines[line].expressway() {
                continue;
            }
            let start = others[0].at;
            let passed = others.iter().filter(|o| !o.expressway()).map(|o| o.at - start);
            let length = others[others.len() - 1].at - start;
            let streets: Vec<f64> = passed.filter(|&d| d > 0.0 && d < length).collect();
            let other = others.iter().find(|o| o.expressway()).map(|o| o.at - start);
            let (from, along) =
                if row { ((start, lines[line].at), (1.0, 0.0)) } else { ((lines[line].at, start), (0.0, 1.0)) };
            let deck = Deck::new(from, along, length, &streets, other.filter(|_| !row));
            let name = lines[line].name.clone();
            let ramp = roads.len();
            roads[road] =
                Road { name: format!("{name} Expressway"), kind: RoadKind::Expressway, deck: Some(deck.clone()) };
            roads.push(Road { name: format!("{name} Ramp"), kind: RoadKind::Ramp, deck: Some(deck) });
            across.push((line, row, road, ramp));
        }
        let between = roads.len();
        if !across.is_empty() {
            roads.push(Road::new("Interchange Ramp", RoadKind::Ramp));
        }
        // Where a street goes on as a country road, that's a road of its own.
        let twins = roads.len();
        if plan.zones.is_some() {
            for line in plan.rows.iter().chain(&plan.columns) {
                roads.push(Road::new(&line.name, RoadKind::Country));
            }
        }
        // The expressway's road, and the street's line.
        let exit_road = |on_row: bool| across.iter().find(|a| a.1 == on_row).expect("exits are on an expressway");
        let exits: Vec<(usize, usize)> = plan
            .exits
            .iter()
            .map(|exit| {
                let street = if exit.on_row { &plan.columns[exit.at] } else { &plan.rows[exit.at] };
                roads.push(Road::new(&format!("{} Exit Ramp", street.name), RoadKind::Ramp));
                (exit_road(exit.on_row).2, roads.len() - 1)
            })
            .collect();
        let limit = |road: usize| match roads[road].kind {
            RoadKind::Street => 50.0,
            RoadKind::Avenue | RoadKind::Country => 60.0,
            RoadKind::Expressway => 90.0,
            RoadKind::Ramp => 60.0,
        };

        // Junctions and their arms. The two southern corners also have an arm
        // down to the expressway.
        let mut ids = vec![vec![None; ny]; nx];
        let jid = |ids: &Vec<Vec<Option<usize>>>, i: usize, j: usize| ids[i][j].expect("links join junctions");
        let mut junctions = Vec::with_capacity(nx * ny);
        for j in 0..ny {
            for i in 0..nx {
                if !plan.has(i, j) {
                    continue;
                }
                let corner = j == 0 && (i == 0 || i == nx - 1);
                let mut arms = Vec::new();
                // Ramps of an exit beside this junction.
                let exit = |d: Dir| {
                    let (ahead, along) = match d {
                        Dir::North => (plan.rows.get(j + 1), i),
                        Dir::South => (j.checked_sub(1).map(|k| &plan.rows[k]), i),
                        Dir::East => (plan.columns.get(i + 1), j),
                        Dir::West => (i.checked_sub(1).map(|k| &plan.columns[k]), j),
                    };
                    let on_row = matches!(d, Dir::North | Dir::South);
                    ahead.is_some_and(|l| l.expressway())
                        && plan.exits.iter().any(|e| e.on_row == on_row && e.at == along)
                };
                if plan.north(i, j).is_some() || exit(Dir::North) {
                    arms.push(Dir::North);
                }
                if plan.east(i, j).is_some() || exit(Dir::East) {
                    arms.push(Dir::East);
                }
                if corner || (0..j).any(|k| plan.north(i, k) == Some(j)) || exit(Dir::South) {
                    arms.push(Dir::South);
                }
                if (0..i).any(|k| plan.east(k, j) == Some(i)) || exit(Dir::West) {
                    arms.push(Dir::West);
                }
                let at_exit = Dir::ALL.into_iter().any(exit);
                let ramp = match corner {
                    true if i == 0 => Some(ramp_w),
                    true => Some(ramp_e),
                    false => None,
                };
                let name = |road: usize| match across.iter().find(|a| a.2 == road) {
                    Some(&(.., ramp)) => &roads[ramp].name,
                    None => &roads[road].name,
                };
                let name = format!("{} & {}", name(col_road(i)), name(ramp.unwrap_or(row_road(j))));
                let controlled = arms.len() >= 3;
                let expressway = plan.rows[j].expressway() || plan.columns[i].expressway();
                let lights = match plan.lights {
                    Lights::Everywhere => true,
                    Lights::OnTheAvenue => j == plan.avenue || expressway,
                    Lights::Nowhere => false,
                    Lights::ByZone => match plan.zone(i, j) {
                        Zone::Downtown => true,
                        Zone::Suburb => j == plan.avenue || expressway || at_exit,
                        Zone::Country => expressway,
                    },
                };
                let signal = (controlled && lights).then(|| SignalPlan {
                    green: 9.0 + rng.next_f64() * 4.0,
                    amber: 3.0,
                    all_red: 2.0,
                    offset: rng.next_f64() * 60.0,
                });
                let (x, y) = plan.place(i, j);
                let all_way_stop = controlled && signal.is_none();
                ids[i][j] = Some(junctions.len());
                junctions.push(Junction { x, y, arms, approaches: Vec::new(), signal, all_way_stop, name });
            }
        }
        let jid = |i: usize, j: usize| jid(&ids, i, j);

        let half = LANE_WIDTH / 2.0;
        // A lane leaving junction `j` along arm `d`, at the box edge.
        let out_pose = |jn: &Junction, d: Dir| {
            let (dx, dy) = d.vector();
            Pose2::new(jn.x + dx * JUNCTION_HALF, jn.y + dy * JUNCTION_HALF, d.heading()).shifted(-half)
        };
        // A lane arriving at junction `j` from arm `d`, at the stop line.
        let in_pose = |jn: &Junction, d: Dir| {
            let (dx, dy) = d.vector();
            Pose2::new(jn.x + dx * JUNCTION_HALF, jn.y + dy * JUNCTION_HALF, d.heading() + PI).shifted(-half)
        };

        let mut lanes: Vec<Lane> = Vec::new();
        let add = |lanes: &mut Vec<Lane>, path: Path, kind: LaneKind, road: usize, speed: f64| {
            lanes.push(Lane {
                path,
                kind,
                road,
                speed_limit_kph: speed,
                next: Vec::new(),
                yield_to: Vec::new(),
                approach: None,
                lane_line_left: false,
                right_lane: false,
                begins_right: false,
                ends_left: false,
                same_start: Vec::new(),
                same_end: Vec::new(),
                shared: 0.0,
                rise: None,
            });
            lanes.len() - 1
        };
        // in_lane[junction][arm] and out_lane[junction][arm].
        let mut in_lane = vec![[None::<LaneId>; 4]; junctions.len()];
        let mut out_lane = vec![[None::<LaneId>; 4]; junctions.len()];
        let arm_index = |d: Dir| Dir::ALL.iter().position(|&x| x == d).unwrap();

        // Street lanes between neighbouring junctions.
        for j in 0..ny {
            for i in 0..nx {
                let links = [
                    (plan.east(i, j).map(|k| (k, j)), Dir::East, row_road(j)),
                    (plan.north(i, j).map(|k| (i, k)), Dir::North, col_road(i)),
                ];
                for (to, d, road) in links {
                    let Some((i2, j2)) = to else { continue };
                    if roads[road].kind == RoadKind::Expressway {
                        continue;
                    }
                    let road = if plan.rural((i, j), (i2, j2)) { twins + road } else { road };
                    let (a, b) = (jid(i, j), jid(i2, j2));
                    let back = opposite(d);
                    let bent = bent_road(&junctions[a], &junctions[b], d, plan.swing_between((i, j), (i2, j2)), rng);
                    for (from, to, dir) in [(a, b, d), (b, a, back)] {
                        let start = out_pose(&junctions[from], dir);
                        let end = in_pose(&junctions[to], opposite(dir));
                        let path = match &bent {
                            Some(middle) if dir == d => middle.beside(-half),
                            Some(middle) => middle.reversed().beside(-half),
                            None => Path::builder(start).straight_to(end.x, end.y).build(),
                        };
                        // Nobody is thrown out of a bend.
                        let speed = path.min_radius().map_or(limit(road), |r| turn_speed_kph(r).min(limit(road)));
                        let id = add(&mut lanes, path, LaneKind::Road, road, speed);
                        out_lane[from][arm_index(dir)] = Some(id);
                        in_lane[to][arm_index(opposite(dir))] = Some(id);
                    }
                }
            }
        }

        // The expressway and its ramps.
        let (x0, x1) = (plan.columns[0].at, plan.columns[nx - 1].at);
        let y0 = plan.rows[0].at;
        let ye = y0 - EXPRESSWAY_GAP;
        let (sw, se) = (jid(0, 0), jid(nx - 1, 0));
        let r_in = RAMP_RADIUS; // eastbound corners (left turns, outside)
        let r_out = RAMP_RADIUS - LANE_WIDTH; // westbound corners (right turns, inside)
        let arc_y = ye - half + r_in; // where both carriageways' corners start/end
        let x_w = x0 - half + r_in; // west corners' expressway end
        let x_e = x1 + half - r_in; // east corners' expressway end
        let lead = 30.0; // straight before a split / after a merge
        let taper = 60.0; // length of the sideways move into or out of the right lane
        let exp_limit = limit(expressway);

        // Eastbound: down Dock Ramp, along the south carriageway, up Pier Ramp.
        let p = Path::builder(out_pose(&junctions[sw], Dir::South))
            .straight_to(x0 - half, arc_y)
            .arc(r_in, FRAC_PI_2)
            .straight(lead)
            .build();
        let eb_ramp = add(&mut lanes, p, LaneKind::Road, ramp_w, limit(ramp_w));
        out_lane[sw][arm_index(Dir::South)] = Some(eb_ramp);
        let start = lanes[eb_ramp].path.end();
        let eb_inner = add(
            &mut lanes,
            Path::builder(start).straight_to(x_e - lead, 0.0).build(),
            LaneKind::Road,
            expressway,
            exp_limit,
        );
        let p = Path::builder(start)
            .s_curve(taper, -LANE_WIDTH)
            .straight_to(x_e - lead - taper, 0.0)
            .s_curve(taper, LANE_WIDTH)
            .build();
        let eb_outer = add(&mut lanes, p, LaneKind::Road, expressway, exp_limit);
        let start = lanes[eb_inner].path.end();
        let end = in_pose(&junctions[se], Dir::South);
        let p = Path::builder(start).straight_to(x_e, 0.0).arc(r_in, FRAC_PI_2).straight_to(end.x, end.y).build();
        let eb_exit = add(&mut lanes, p, LaneKind::Road, ramp_e, limit(ramp_e));
        in_lane[se][arm_index(Dir::South)] = Some(eb_exit);

        // Westbound: down Pier Ramp, along the north carriageway, up Dock Ramp.
        let p = Path::builder(out_pose(&junctions[se], Dir::South))
            .straight_to(x1 - half, arc_y)
            .arc(r_out, -FRAC_PI_2)
            .straight(lead)
            .build();
        let wb_ramp = add(&mut lanes, p, LaneKind::Road, ramp_e, limit(ramp_e));
        out_lane[se][arm_index(Dir::South)] = Some(wb_ramp);
        let start = lanes[wb_ramp].path.end();
        let wb_inner = add(
            &mut lanes,
            Path::builder(start).straight_to(x_w + lead, 0.0).build(),
            LaneKind::Road,
            expressway,
            exp_limit,
        );
        let p = Path::builder(start)
            .s_curve(taper, -LANE_WIDTH)
            .straight_to(x_w + lead + taper, 0.0)
            .s_curve(taper, LANE_WIDTH)
            .build();
        let wb_outer = add(&mut lanes, p, LaneKind::Road, expressway, exp_limit);
        let start = lanes[wb_inner].path.end();
        let end = in_pose(&junctions[sw], Dir::South);
        let p = Path::builder(start).straight_to(x_w, 0.0).arc(r_out, -FRAC_PI_2).straight_to(end.x, end.y).build();
        let wb_exit = add(&mut lanes, p, LaneKind::Road, ramp_w, limit(ramp_w));
        in_lane[sw][arm_index(Dir::South)] = Some(wb_exit);

        for (ramp, inner, outer, exit) in
            [(eb_ramp, eb_inner, eb_outer, eb_exit), (wb_ramp, wb_inner, wb_outer, wb_exit)]
        {
            lanes[ramp].next = vec![inner, outer];
            lanes[inner].next = vec![exit];
            lanes[outer].next = vec![exit];
            lanes[outer].yield_to = vec![inner];
            lanes[inner].lane_line_left = false;
            lanes[outer].lane_line_left = true;
            (lanes[outer].right_lane, lanes[outer].begins_right, lanes[outer].ends_left) = (true, true, true);
            part(&mut lanes, inner, outer, SHARED_TAPER);
            join(&mut lanes, inner, outer, SHARED_TAPER);
        }

        // The expressways across the city, each from a junction straight to another.
        #[derive(Clone, Copy)]
        enum Slip {
            Clover(usize),
            /// The exit, its junction on this side, and the arm of that.
            Off(usize, JunctionId, Dir),
            On(usize, JunctionId, Dir),
        }
        let mut clovers: Vec<(Dir, usize, [LaneId; 4])> = Vec::new();
        let mut exit_slips = Vec::new();
        for &(line, row, road, ramp) in &across {
            let ends = if row { [jid(0, line), jid(nx - 1, line)] } else { [jid(line, 0), jid(line, ny - 1)] };
            let d = if row { Dir::East } else { Dir::North };
            for (from, to, dir) in [(ends[0], ends[1], d), (ends[1], ends[0], opposite(d))] {
                let start = out_pose(&junctions[from], dir);
                let end = in_pose(&junctions[to], opposite(dir));
                let whole = Path::builder(start).straight_to(end.x, end.y).build().length();
                // Room to pick up speed, and to slow down for the lights.
                let (on, off) = (45.0, 80.0);
                let p = Path::builder(start).straight(on).build();
                let at = p.end();
                let entry = add(&mut lanes, p, LaneKind::Road, ramp, limit(ramp));
                let p = Path::builder(at).straight(whole - on - off).build();
                let inner = add(&mut lanes, p, LaneKind::Road, road, limit(road));
                let exit = {
                    let p = Path::builder(lanes[inner].path.end()).straight_to(end.x, end.y).build();
                    add(&mut lanes, p, LaneKind::Road, ramp, limit(ramp))
                };
                lanes[inner].next = vec![exit];
                // The right lane is in pieces, because ramps leave and join it. At the
                // interchange there are four: to the right, from the loop, into the loop, from
                // the right. Each exit has one off and one on.
                let middle = if row { plan.columns.iter() } else { plan.rows.iter() }
                    .find(|l| l.expressway())
                    .map(|l| if row { (l.at - start.x).abs() } else { (l.at - start.y).abs() })
                    .expect("there are two, and they cross");
                let beside = clover::BESIDE - 1.5 * LANE_WIDTH;
                let on_outer = |s: f64| {
                    let (fx, fy) = start.forward();
                    Pose2::new(start.x + fx * s, start.y + fy * s, start.heading).shifted(-LANE_WIDTH)
                };
                let slow = 70.0;
                // Where a lane leaves the right one, or has joined it, and what that is.
                let mut joints = vec![
                    (middle - clover::REACH, Slip::Clover(0)),
                    (middle - clover::LOOP_AT + clover::LOOP_TAPER, Slip::Clover(1)),
                    (middle + clover::LOOP_AT - clover::LOOP_TAPER, Slip::Clover(2)),
                    (middle + clover::REACH, Slip::Clover(3)),
                ];
                for (e, exit) in plan.exits.iter().enumerate().filter(|(_, e)| e.on_row == row) {
                    // The junction is on the right of the traffic.
                    let before = if row { dir == Dir::East } else { dir == Dir::South };
                    let beside = if before { line - 1 } else { line + 1 };
                    let (jn, arm) = if row {
                        (jid(exit.at, beside), if before { Dir::North } else { Dir::South })
                    } else {
                        (jid(beside, exit.at), if beside > line { Dir::West } else { Dir::East })
                    };
                    let at = if row { (junctions[jn].x - start.x).abs() } else { (junctions[jn].y - start.y).abs() };
                    let reach = half + exit::BEND + exit::TAPER;
                    joints.push((at - reach, Slip::Off(e, jn, arm)));
                    joints.push((at + reach, Slip::On(e, jn, arm)));
                }
                joints.sort_by(|a, b| a.0.total_cmp(&b.0));
                let (nearest, furthest) = (joints[0].0, joints[joints.len() - 1].0);
                let first = Path::builder(at).s_curve(taper, -LANE_WIDTH).straight(nearest - on - taper).build();
                let mut pieces = vec![add(&mut lanes, first, LaneKind::Road, road, limit(road))];
                for pair in joints.windows(2) {
                    let p = Path::builder(on_outer(pair[0].0)).straight(pair[1].0 - pair[0].0).build();
                    // Slow between the ramps of one junction, but not on the way to the next.
                    let open = matches!(pair[0].1, Slip::On(..) | Slip::Clover(3));
                    pieces.push(add(&mut lanes, p, LaneKind::Road, road, if open { limit(road) } else { slow }));
                }
                let p = Path::builder(on_outer(furthest))
                    .straight(whole - off - taper - furthest)
                    .s_curve(taper, LANE_WIDTH)
                    .build();
                pieces.push(add(&mut lanes, p, LaneKind::Road, road, limit(road)));
                for &piece in &pieces {
                    (lanes[piece].right_lane, lanes[piece].lane_line_left) = (true, true);
                }
                (lanes[pieces[0]].begins_right, lanes[pieces[joints.len()]].ends_left) = (true, true);
                let last = pieces[joints.len()];
                lanes[entry].next = vec![inner, pieces[0]];
                lanes[last].next = vec![exit];
                lanes[last].yield_to = vec![inner];
                part(&mut lanes, inner, pieces[0], SHARED_TAPER);
                join(&mut lanes, inner, last, SHARED_TAPER);
                for k in 0..joints.len() {
                    lanes[pieces[k]].next = vec![pieces[k + 1]];
                }
                let mut slips = [0; 4];
                for (k, &(joint, slip)) in joints.iter().enumerate() {
                    let (length, speed) = match slip {
                        Slip::Clover(0 | 3) => (clover::TURN_TAPER, 60.0),
                        Slip::Clover(_) => (clover::LOOP_TAPER, 50.0),
                        Slip::Off(..) | Slip::On(..) => (exit::TAPER, 60.0),
                    };
                    let leaves = matches!(slip, Slip::Clover(0 | 2) | Slip::Off(..));
                    let p = if leaves {
                        Path::builder(on_outer(joint)).s_curve(length, -beside).build()
                    } else {
                        Path::builder(on_outer(joint - length).shifted(-beside)).s_curve(length, beside).build()
                    };
                    let id = add(&mut lanes, p, LaneKind::Road, ramp, speed);
                    match slip {
                        Slip::Clover(n) => slips[n] = id,
                        Slip::Off(e, jn, arm) => exit_slips.push((e, jn, arm, true, id)),
                        Slip::On(e, jn, arm) => exit_slips.push((e, jn, arm, false, id)),
                    }
                    let (before, after) = (pieces[k], pieces[k + 1]);
                    if leaves {
                        lanes[before].next.push(id);
                        lanes[id].begins_right = true;
                        part(&mut lanes, after, id, SHARED_RAMP);
                    } else {
                        lanes[id].next = vec![after];
                        lanes[id].ends_left = true;
                        lanes[id].yield_to = vec![before];
                        join(&mut lanes, before, id, SHARED_RAMP);
                    }
                }
                clovers.push((dir, ramp, slips));
                out_lane[from][arm_index(dir)] = Some(entry);
                in_lane[to][arm_index(opposite(dir))] = Some(exit);
            }
        }

        // The ramps between them. Each way has one to the right, and a loop that turns right
        // by three quarters to go left.
        let mut interchange = None;
        if !clovers.is_empty() {
            let at = |lines: &[super::cities::Line]| lines.iter().find(|l| l.expressway()).map_or(0.0, |l| l.at);
            interchange = Some((at(&plan.columns), at(&plan.rows)));
        }
        for &(dir, ramp, [off_right, _, off_loop, _]) in &clovers {
            for &(to, to_ramp, [_, on_loop, _, on_right]) in &clovers {
                let delta = heading_delta(dir.heading(), to.heading());
                if delta.abs() < 0.1 || delta.abs() > 3.0 {
                    continue;
                }
                let (from, onto, shared) =
                    if delta < 0.0 { (off_right, on_right, 32.0) } else { (off_loop, on_loop, 24.0) };
                let p = Path::builder(lanes[from].path.end());
                let p = if delta < 0.0 {
                    let straight = std::f64::consts::SQRT_2 * (clover::CORNER - clover::BESIDE)
                        - 2.0 * (clover::TURN_AT - clover::CORNER);
                    p.arc(clover::BEND, -FRAC_PI_2 / 2.0).straight(straight).arc(clover::BEND, -FRAC_PI_2 / 2.0)
                } else {
                    p.arc(clover::LOOP, -3.0 * FRAC_PI_2)
                };
                let p = p.build();
                let speed = p.min_radius().map_or(60.0, turn_speed_kph);
                let deck = |ramp: usize| roads[ramp].deck.as_ref().expect("both are on viaducts");
                let rise = Rise::new(&p, Some(deck(ramp)), Some(deck(to_ramp)), shared);
                let id = add(&mut lanes, p, LaneKind::Road, between, speed);
                lanes[id].rise = Some(rise);
                lanes[id].next = vec![onto];
                lanes[from].next = vec![id];
            }
        }

        // The ramps of the exits, between the lane beside the expressway and the street.
        for (e, jn, arm, off, slip) in exit_slips {
            let (over, road) = exits[e];
            let deck = roads[over].deck.as_ref();
            let (p, rise) = if off {
                let end = in_pose(&junctions[jn], arm);
                let p = Path::builder(lanes[slip].path.end()).arc(exit::BEND, -FRAC_PI_2);
                let p = p.straight_to(end.x, end.y).build();
                let rise = Rise::new(&p, deck, None, exit::SHARED);
                (p, rise)
            } else {
                let (start, to) = (out_pose(&junctions[jn], arm), lanes[slip].path.pose_at(0.0));
                // As far as the bend to the right begins.
                let bend = Pose2 { heading: to.heading, ..to }.shifted(-exit::BEND);
                let (fx, fy) = to.forward();
                let p = Path::builder(start).straight_to(bend.x - fx * exit::BEND, bend.y - fy * exit::BEND);
                let p = p.arc(exit::BEND, -FRAC_PI_2).build();
                let rise = Rise::new(&p, None, deck, exit::SHARED);
                (p, rise)
            };
            let speed = p.min_radius().map_or(40.0, turn_speed_kph);
            let id = add(&mut lanes, p, LaneKind::Road, road, speed);
            lanes[id].rise = Some(rise);
            if off {
                lanes[slip].next = vec![id];
                in_lane[jn][arm_index(arm)] = Some(id);
            } else {
                lanes[id].next = vec![slip];
                out_lane[jn][arm_index(arm)] = Some(id);
            }
        }

        // Connectors across each junction, and its approaches.
        for (jn_id, jn) in junctions.iter_mut().enumerate() {
            let arms = jn.arms.clone();
            for &a in &arms {
                let Some(lane_in) = in_lane[jn_id][arm_index(a)] else { continue };
                let approach = jn.approaches.len();
                let mut connectors = Vec::new();
                for &b in &arms {
                    if b == a {
                        continue;
                    }
                    let Some(lane_out) = out_lane[jn_id][arm_index(b)] else { continue };
                    let start = in_pose(jn, a);
                    let end = out_pose(jn, b);
                    let delta = heading_delta(start.heading, end.heading);
                    let (path, turn) = if delta.abs() < 0.1 {
                        (Path::builder(start).straight_to(end.x, end.y).build(), Turn::Straight)
                    } else if delta > 0.0 {
                        (Path::builder(start).arc(JUNCTION_HALF + half, FRAC_PI_2).build(), Turn::Left)
                    } else {
                        (Path::builder(start).arc(JUNCTION_HALF - half, -FRAC_PI_2).build(), Turn::Right)
                    };
                    let road = lanes[lane_out].road;
                    let speed = match path.min_radius() {
                        Some(r) => turn_speed_kph(r).min(limit(road)),
                        None => limit(road).min(limit(lanes[lane_in].road)),
                    };
                    let kind = LaneKind::Connector { junction: jn_id, approach, turn };
                    let id = add(&mut lanes, path, kind, road, speed);
                    lanes[id].next = vec![lane_out];
                    connectors.push(id);
                }
                lanes[lane_in].next = connectors.clone();
                lanes[lane_in].approach = Some((jn_id, approach));
                jn.approaches.push(Approach { arm: a, lane_in, connectors });
            }
        }

        // The mission spots: parked on Market Avenue (eastbound, as near
        // mid-city as it runs, but not below a viaduct), and a drive starting
        // from the next street.
        let mut columns: Vec<usize> = (0..nx - 1).collect();
        columns.sort_by_key(|&i| (i as i64 - plan.centre as i64).abs());
        let parking = columns
            .iter()
            .filter(|&&i| plan.east(i, plan.avenue) == Some(i + 1))
            .find_map(|&i| out_lane[jid(i, plan.avenue)][arm_index(Dir::East)])
            .map(|lane| ParkingSpot { lane, s: lanes[lane].path.length() * 0.45 })
            .expect("Market Avenue's edge blocks are never removed");
        let start_j = jid(plan.start, 0);
        let drive_start = out_lane[start_j][arm_index(Dir::North)]
            .or(out_lane[start_j][arm_index(Dir::East)])
            .map(|lane| ParkingSpot { lane, s: 20.0 })
            .expect("a junction has two streets");

        let xs = || junctions.iter().map(|j| j.x);
        let ys = || junctions.iter().map(|j| j.y);
        let grid = (
            xs().fold(f64::INFINITY, f64::min),
            ys().fold(f64::INFINITY, f64::min),
            xs().fold(f64::NEG_INFINITY, f64::max),
            ys().fold(f64::NEG_INFINITY, f64::max),
        );
        let around = |lane: &Lane| {
            // A bend can't get further out between two samples than this.
            let spare = 1.0;
            let start = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            let (x0, y0, x1, y1) = lane
                .path
                .sample(2.0)
                .iter()
                .fold(start, |b, (_, p)| (b.0.min(p.x), b.1.min(p.y), b.2.max(p.x), b.3.max(p.y)));
            (x0 - spare, y0 - spare, x1 + spare, y1 + spare)
        };
        let boxes = lanes.iter().map(around).collect();
        let zones = plan.zones.as_ref().map(|(columns, rows)| {
            // Around everything that's no further out, and the gardens behind it.
            [(Zone::Downtown, 45.0), (Zone::Suburb, 60.0)].map(|(zone, margin)| {
                let span = |zones: &[Zone], lines: &[super::cities::Line]| {
                    let at = || zones.iter().zip(lines).filter(|(z, _)| **z <= zone).map(|(_, l)| l.at);
                    (at().fold(f64::INFINITY, f64::min) - margin, at().fold(f64::NEG_INFINITY, f64::max) + margin)
                };
                let ((x0, x1), (y0, y1)) = (span(columns, &plan.columns), span(rows, &plan.rows));
                (x0, y0, x1, y1)
            })
        });
        let exits = plan.exits.iter().zip(&exits).map(|(exit, &(road, _))| {
            let line = across.iter().find(|a| a.2 == road).expect("it's one of them").0;
            let place = if exit.on_row { plan.place(exit.at, line) } else { plan.place(line, exit.at) };
            (road, place)
        });
        let exits = exits.collect();
        Self {
            kind,
            lanes,
            junctions,
            roads,
            grid,
            expressway_y: ye,
            lots: Vec::new(),
            parking,
            interchange,
            drive_start,
            exits,
            zones,
            land: OnceLock::new(),
            boxes,
        }
    }

    /// The height of a lane `s` metres along it, and how steeply it climbs there.
    pub fn elevation(&self, lane: LaneId, s: f64) -> (f64, f64) {
        let l = &self.lanes[lane];
        if let Some(rise) = &l.rise {
            let height = |s: f64| rise.height(&l.path, s);
            return (height(s), (height(s + 1.0) - height(s - 1.0)) / 2.0);
        }
        let Some(deck) = self.roads[l.road].deck.as_ref().filter(|_| !l.is_connector()) else { return (0.0, 0.0) };
        let at = l.path.pose_at(s);
        let (d, (fx, fy)) = (deck.distance(at.x, at.y), at.forward());
        let slope = (deck.height(d + 1.0) - deck.height(d - 1.0)) / 2.0;
        (deck.height(d), slope * (fx * deck.along.0 + fy * deck.along.1))
    }

    /// The lanes that can be within `reach` of a place.
    pub fn lanes_near(&self, x: f64, y: f64, reach: f64) -> impl Iterator<Item = (LaneId, &Lane)> {
        let near =
            move |b: &(f64, f64, f64, f64)| x > b.0 - reach && x < b.2 + reach && y > b.1 - reach && y < b.3 + reach;
        self.boxes.iter().enumerate().filter(move |(_, b)| near(b)).map(|(id, _)| (id, &self.lanes[id]))
    }

    /// What stands beside the roads. The first to ask has to wait a little.
    pub fn land(&self) -> &Landscape {
        self.land.get_or_init(|| Box::new(Landscape::new(self)))
    }

    /// How much drivers like to go there. In a city with country around it most stay in town.
    pub fn pull(&self, lane: LaneId) -> f64 {
        let rural = self.zones.is_some() && self.roads[self.lanes[lane].road].kind == RoadKind::Country;
        if rural { 0.4 } else { 1.0 }
    }

    /// Whether only country roads meet at a junction, so it has no pavements.
    pub fn rural(&self, junction: &Junction) -> bool {
        let street =
            |a: &Approach| matches!(self.roads[self.lanes[a.lane_in].road].kind, RoadKind::Street | RoadKind::Avenue);
        self.kind == CityType::Country || self.zones.is_some() && !junction.approaches.iter().any(street)
    }

    pub fn lane(&self, id: LaneId) -> &Lane {
        &self.lanes[id]
    }

    pub fn road_name(&self, lane: LaneId) -> &str {
        &self.roads[self.lanes[lane].road].name
    }

    /// Where a lane's traffic is, described for a person: "5th St", or
    /// "crossing 5th St & Market Ave".
    pub fn describe(&self, lane: LaneId) -> String {
        match self.lanes[lane].kind {
            LaneKind::Connector { junction, .. } => format!("crossing {}", self.junctions[junction].name),
            LaneKind::Road => self.road_name(lane).to_string(),
        }
    }

    pub fn on_expressway(&self, lane: LaneId) -> bool {
        self.roads[self.lanes[lane].road].kind == RoadKind::Expressway
    }

    /// For every lane, how many lanes away the expressway is. Every lane leads there.
    pub fn steps_to_expressway(&self) -> Vec<usize> {
        let mut steps: Vec<usize> =
            (0..self.lanes.len()).map(|l| if self.on_expressway(l) { 0 } else { usize::MAX }).collect();
        loop {
            let mut changed = false;
            for (l, lane) in self.lanes.iter().enumerate() {
                let via = lane.next.iter().map(|&n| steps[n]).min().unwrap_or(usize::MAX).saturating_add(1);
                if via < steps[l] {
                    steps[l] = via;
                    changed = true;
                }
            }
            if !changed {
                return steps;
            }
        }
    }

    /// Whether a car on each lane can keep to the streets for ever.
    pub fn can_stay_in_town(&self) -> Vec<bool> {
        let street = |l: &Lane| !matches!(self.roads[l.road].kind, RoadKind::Expressway | RoadKind::Ramp);
        let mut ok: Vec<bool> = self.lanes.iter().map(street).collect();
        loop {
            let stuck = (0..ok.len()).find(|&l| ok[l] && !self.lanes[l].next.iter().any(|&n| ok[n]));
            match stuck {
                Some(l) => ok[l] = false,
                None => return ok,
            }
        }
    }

    /// The light at the end of `lane` at time `t`, if the lane ends at lights.
    #[cfg(test)]
    pub fn light_at_end(&self, lane: LaneId, t: f64) -> Option<Light> {
        let (j, i) = self.lanes[lane].approach?;
        let jn = &self.junctions[j];
        jn.signal.map(|_| jn.light(i, t))
    }

    /// Lanes that cars may be spawned on: streets and the expressway, not
    /// junction connectors.
    pub fn road_lanes(&self) -> impl Iterator<Item = LaneId> + '_ {
        self.lanes.iter().enumerate().filter(|(_, l)| !l.is_connector()).map(|(i, _)| i)
    }
}

/// The middle of a road between two junctions that aren't in line, or that swings out on its
/// way. `None` if it's simply straight.
fn bent_road(a: &Junction, b: &Junction, d: Dir, swing: f64, rng: &mut SimRng) -> Option<Path> {
    if swing == 0.0 {
        return None;
    }
    let (dx, dy) = d.vector();
    let start = Pose2::new(a.x + dx * JUNCTION_HALF, a.y + dy * JUNCTION_HALF, d.heading());
    let (fx, fy) = (b.x - a.x, b.y - a.y);
    let length = fx * dx + fy * dy - 2.0 * JUNCTION_HALF;
    let aside = fy * dx - fx * dy;
    // Straight at both ends, where cars wait and turn in.
    let lead = 14.0;
    let half = (length - 2.0 * lead) / 2.0;
    // As far as it can without getting tight.
    let room = (0.28 * half - aside.abs() / 2.0).max(0.0);
    let out = aside / 2.0 + (rng.next_f64() * 2.0 - 1.0) * (swing * length).min(room);
    let middle = Path::builder(start).straight(lead).s_curve(half, out).s_curve(half, aside - out).straight(lead);
    Some(middle.build())
}

fn opposite(d: Dir) -> Dir {
    match d {
        Dir::North => Dir::South,
        Dir::South => Dir::North,
        Dir::East => Dir::West,
        Dir::West => Dir::East,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, VecDeque};

    use super::*;

    fn close(a: &Pose2, b: &Pose2) -> bool {
        a.distance(b) < 1e-6 && heading_delta(a.heading, b.heading).abs() < 1e-9
    }

    /// The first `n` cities of every type.
    fn cities(n: u64) -> impl Iterator<Item = (String, RoadNetwork)> {
        let every = CityType::ALL.into_iter().flat_map(move |kind| (0..n).map(move |i| City::new(kind, i)));
        every.map(|city| (format!("{city:?}"), RoadNetwork::new(city)))
    }

    /// Saves and servers count on it: a harbor city is today what it was when there were
    /// no other types.
    #[test]
    fn harbor_cities_have_not_changed() {
        let net = RoadNetwork::city(7);
        let places: Vec<(i64, i64)> = net.junctions.iter().map(|j| (j.x as i64, j.y as i64)).collect();
        assert_eq!((net.lanes.len(), net.junctions.len()), (240, 24));
        assert_eq!([places[0], places[9], places[23]], [(-310, -196), (63, -67), (310, 196)]);
        let total: f64 = net.lanes.iter().map(|l| l.path.length()).sum();
        assert_eq!(total.round(), 12626.0);
    }

    /// What every mission needs, whatever the city.
    #[test]
    fn every_city_has_what_missions_need() {
        for (seed, net) in cities(60) {
            assert_eq!(net.road_name(net.parking.lane), "Market Ave", "{seed}");
            let (town, steps) = (net.can_stay_in_town(), net.steps_to_expressway());
            assert!(!net.lane(net.drive_start.lane).is_connector() && town[net.drive_start.lane], "{seed}");
            assert!(steps.iter().all(|&s| s < 60), "{seed}: everyone can get to the expressway");
            let streets = |l: &&Lane| !matches!(net.roads[l.road].kind, RoadKind::Expressway | RoadKind::Ramp);
            assert!(net.lanes.iter().filter(streets).all(|l| l.speed_limit_kph <= 60.0), "{seed}: see the getaway");
            // Parked under the sky, with some room.
            let (lane, at) = (net.lane(net.parking.lane), net.lane(net.parking.lane).path.pose_at(net.parking.s));
            assert!(lane.path.length() > 90.0, "{seed}");
            for deck in net.roads.iter().filter(|r| r.kind == RoadKind::Expressway).filter_map(|r| r.deck.as_ref()) {
                let d = deck.distance(at.x, at.y);
                let side = (at.x - deck.from.0) * deck.along.1 - (at.y - deck.from.1) * deck.along.0;
                assert!(side.abs() > 25.0 || d < 0.0 || d > deck.length(), "{seed}: parked below a viaduct");
            }
        }
    }

    /// Roads only meet at junctions and ramps. Anywhere else there's room between them, or
    /// height.
    #[test]
    fn roads_keep_apart() {
        for (seed, net) in cities(25) {
            let mut points = Vec::new();
            for (id, lane) in net.lanes.iter().enumerate().filter(|(_, l)| !l.is_connector()) {
                for (s, p) in lane.path.sample(6.0) {
                    if s > 12.0 && s < lane.path.length() - 12.0 {
                        points.push((id, lane.road, p, net.elevation(id, s).0));
                    }
                }
            }
            let name = |road: usize| net.roads[road].name.split(' ').next().unwrap_or_default().to_string();
            for (k, (a, road_a, p, za)) in points.iter().enumerate() {
                for (b, road_b, q, zb) in &points[k + 1..] {
                    if road_a == road_b || p.distance(q) > 12.0 || (za - zb).abs() > 5.0 {
                        continue;
                    }
                    let ramps = [*road_a, *road_b].map(|r| net.roads[r].kind);
                    let one_road = name(*road_a) == name(*road_b)
                        || ramps.iter().all(|k| matches!(k, RoadKind::Ramp | RoadKind::Expressway));
                    assert!(
                        one_road,
                        "{seed}: {} and {} at {p:?}, {za:.1} and {zb:.1} m",
                        net.describe(*a),
                        net.describe(*b)
                    );
                }
            }
        }
    }

    #[test]
    fn bends_and_climbs_are_gentle() {
        for (seed, net) in cities(100) {
            let mut highest = 0.0f64;
            for (id, lane) in net.lanes.iter().enumerate().filter(|(_, l)| !l.is_connector()) {
                let r = lane.path.min_radius().unwrap_or(f64::INFINITY);
                let ramp = net.roads[lane.road].kind == RoadKind::Ramp;
                let (tightest, slowest) = if ramp { (32.0, 35.0) } else { (35.0, 40.0) };
                assert!(
                    r > tightest && lane.speed_limit_kph >= slowest,
                    "{seed}: {} bends with {r:.0} m",
                    net.describe(id)
                );
                for (s, _) in lane.path.sample(2.0) {
                    let (z, slope) = net.elevation(id, s);
                    highest = highest.max(z);
                    assert!(slope.abs() < 0.11, "{seed}: {} climbs {slope:.3}", net.describe(id));
                }
                let length = lane.path.length();
                for &next in &lane.next {
                    let (a, b) = (net.elevation(id, length), net.elevation(next, 0.0));
                    assert!(
                        (a.0 - b.0).abs() < 0.01,
                        "{seed}: a step from {} to {}",
                        net.describe(id),
                        net.describe(next)
                    );
                }
                if lane.approach.is_some() {
                    assert_eq!(net.elevation(id, length).0, 0.0, "{seed}: junctions are on the ground");
                }
            }
            let crossing = matches!(net.kind, CityType::Crossing | CityType::Metro);
            assert_eq!(highest > 12.0, crossing, "{seed}: {highest}");
        }
    }

    /// From each of the four ways one can get to each of the others but back.
    #[test]
    fn the_interchange_joins_every_way_to_every_other() {
        for (kind, number) in (0..60).map(|n| ([CityType::Crossing, CityType::Metro][n % 2], n as u64 / 2)) {
            let net = RoadNetwork::new(City::new(kind, number));
            let (cx, cy) = net.interchange.unwrap();
            let interchange = |l: &&Lane| l.rise.is_some() && net.roads[l.road].name == "Interchange Ramp";
            let ramps: Vec<&Lane> = net.lanes.iter().filter(interchange).collect();
            assert_eq!(ramps.len(), 8);
            let mut ways = BTreeSet::new();
            for ramp in ramps {
                let round = |h: f64| (h / FRAC_PI_2).round() as i64 & 3;
                let (from, to) = (round(ramp.path.start().heading), round(ramp.path.end().heading));
                assert_eq!((to - from) & 1, 1, "{number}");
                ways.insert((from, to));
                // Its ends are beside the expressways, near the crossing.
                for p in [ramp.path.start(), ramp.path.end()] {
                    let (dx, dy) = ((p.x - cx).abs(), (p.y - cy).abs());
                    assert!(
                        (dx.min(dy) - clover::BESIDE).abs() < 0.01 && dx.max(dy) < clover::REACH,
                        "{number}: {p:?}"
                    );
                }
            }
            assert_eq!(ways.len(), 8, "{number}");
        }
    }

    /// A metropolis has a centre, suburbs and country, and its expressways have exits to both
    /// sides, with ramps down to the ground.
    #[test]
    fn a_metropolis_has_zones_and_exits() {
        for number in 0..60 {
            let net = RoadNetwork::new(City::new(CityType::Metro, number));
            let [town, suburbs] = net.zones.unwrap();
            let inside = |b: (f64, f64, f64, f64), x: f64, y: f64| x > b.0 && x < b.2 && y > b.1 && y < b.3;
            let parked = net.lane(net.parking.lane).path.pose_at(net.parking.s);
            assert!(inside(town, parked.x, parked.y), "{number}: missions start downtown");
            let zone =
                |j: &&Junction| if inside(town, j.x, j.y) { 0 } else { 1 + usize::from(!inside(suburbs, j.x, j.y)) };
            let mut count = [0; 3];
            net.junctions.iter().for_each(|j| count[zone(&j)] += 1);
            assert!(count[0] >= 16 && count[1] >= 15 && count[2] >= 8, "{number}: {count:?}");
            assert!(
                net.junctions.iter().filter(|j| zone(j) == 0 && j.arms.len() > 2).all(|j| j.signal.is_some()),
                "{number}: lights"
            );
            assert!((3..=5).contains(&net.exits.len()), "{number}: {:?}", net.exits);
            let west = net.exits.iter().filter(|e| e.1.0 < net.interchange.unwrap().0 - 1.0).count();
            assert!(west > 0 && west < net.exits.len() - 1, "{number}: exits on both sides of the interchange");
            let ramps: Vec<&Lane> = net
                .lanes
                .iter()
                .filter(|l| l.rise.is_some() && net.roads[l.road].name.ends_with("Exit Ramp"))
                .collect();
            assert_eq!(ramps.len(), 4 * net.exits.len(), "{number}");
            let on_country_roads = net.lanes.iter().filter(|l| net.roads[l.road].kind == RoadKind::Country);
            assert!(on_country_roads.map(|l| l.path.length()).sum::<f64>() > 5_000.0, "{number}");
        }
    }

    /// Draws a city, to look at: `HACARS_MAP=/tmp/city.svg cargo test ... draw_map -- --ignored`
    #[test]
    #[ignore = "writes a file"]
    fn draw_map() {
        let number = std::env::var("HACARS_MAP_CITY").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
        let net = RoadNetwork::new(City::new(CityType::Metro, number));
        let mut svg = String::from("<svg xmlns='http://www.w3.org/2000/svg' viewBox='-2300 -1500 4600 3000'>");
        svg += "<rect x='-2300' y='-1500' width='4600' height='3000' fill='white'/>";
        for lane in &net.lanes {
            let color = match net.roads[lane.road].kind {
                RoadKind::Street => "black",
                RoadKind::Avenue => "purple",
                RoadKind::Expressway => "blue",
                RoadKind::Ramp => "red",
                RoadKind::Country => "green",
            };
            let points: Vec<String> =
                lane.path.sample(4.0).iter().map(|(_, p)| format!("{:.1},{:.1}", p.x, -p.y)).collect();
            svg += &format!("<polyline fill='none' stroke='{color}' stroke-width='3' points='{}'/>", points.join(" "));
        }
        std::fs::write(std::env::var("HACARS_MAP").expect("HACARS_MAP is a file"), svg + "</svg>").unwrap();
    }

    #[test]
    fn types_differ() {
        for number in 0..20 {
            let of = |kind| RoadNetwork::new(City::new(kind, number));
            let expressways = |net: &RoadNetwork| net.roads.iter().filter(|r| r.kind == RoadKind::Expressway).count();
            let size = |net: &RoadNetwork| net.grid.2 - net.grid.0;
            let [harbor, suburbs, country, crossing, metro] = CityType::ALL.map(of);
            assert!(size(&metro) > 3.0 * size(&harbor) && expressways(&metro) == 3, "{number}: {}", size(&metro));
            assert_eq!([&harbor, &suburbs, &country, &crossing].map(expressways), [1, 1, 1, 3]);
            let stops = |net: &RoadNetwork| net.junctions.iter().filter(|j| j.all_way_stop).count();
            assert!(stops(&harbor) + stops(&crossing) == 0 && stops(&suburbs) > 2 && stops(&country) > 1);
            assert!(size(&country) / 3.0 > 270.0 && country.junctions.iter().all(|j| j.signal.is_none()));
            assert!(size(&suburbs) / 4.0 > size(&harbor) / 6.0, "wider blocks");
        }
        for kind in CityType::ALL {
            let plans: BTreeSet<String> =
                (0..20).map(|n| format!("{:?}", RoadNetwork::new(City::new(kind, n)).grid)).collect();
            assert_eq!(plans.len(), 20, "every number is another place");
        }
    }

    #[test]
    fn lanes_join_up_smoothly() {
        for (seed, net) in cities(20) {
            for (i, lane) in net.lanes.iter().enumerate() {
                assert!(!lane.next.is_empty(), "seed {seed}: lane {i} ({}) is a dead end", net.describe(i));
                for &n in &lane.next {
                    let (end, start) = (lane.path.end(), net.lanes[n].path.start());
                    assert!(close(&end, &start), "seed {seed}: lane {i} → {n}: {end:?} vs {start:?}");
                }
                assert!(lane.path.length() > 1.0, "seed {seed}: lane {i} has no length");
            }
        }
    }

    /// Every lane can reach every other: no part of the city is a trap.
    #[test]
    fn strongly_connected() {
        for (seed, net) in cities(20) {
            let reach = |from: LaneId, forward: bool| {
                let mut seen = BTreeSet::from([from]);
                let mut queue = VecDeque::from([from]);
                while let Some(l) = queue.pop_front() {
                    let nbrs: Vec<LaneId> = if forward {
                        net.lanes[l].next.clone()
                    } else {
                        (0..net.lanes.len()).filter(|&k| net.lanes[k].next.contains(&l)).collect()
                    };
                    for n in nbrs {
                        if seen.insert(n) {
                            queue.push_back(n);
                        }
                    }
                }
                seen.len()
            };
            assert_eq!(reach(0, true), net.lanes.len(), "seed {seed}");
            assert_eq!(reach(0, false), net.lanes.len(), "seed {seed}");
        }
    }

    #[test]
    fn one_green_at_a_time() {
        let net = RoadNetwork::city(3);
        let signalled: Vec<&Junction> = net.junctions.iter().filter(|j| j.signal.is_some()).collect();
        assert!(signalled.len() >= 16, "{} junctions with lights", signalled.len());
        for jn in signalled {
            let mut greens_seen = vec![false; jn.approaches.len()];
            for k in 0..2000 {
                let t = k as f64 * 0.1;
                let go: Vec<usize> = (0..jn.approaches.len()).filter(|&i| jn.light(i, t) != Light::Red).collect();
                assert!(go.len() <= 1, "{}: {go:?} at {t}", jn.name);
                for i in go {
                    greens_seen[i] = true;
                }
            }
            assert!(greens_seen.iter().all(|&g| g), "{}: every approach gets a turn", jn.name);
        }
    }

    #[test]
    fn turns_are_classified_and_slow() {
        let net = RoadNetwork::city(1);
        let mut kinds = BTreeSet::new();
        for lane in &net.lanes {
            if let LaneKind::Connector { turn, .. } = lane.kind {
                kinds.insert(format!("{turn:?}"));
                match turn {
                    Turn::Left => assert!(lane.path.turn_angle() > 1.5 && (15.0..25.0).contains(&lane.speed_limit_kph)),
                    Turn::Right => {
                        assert!(lane.path.turn_angle() < -1.5 && (12.0..20.0).contains(&lane.speed_limit_kph))
                    }
                    Turn::Straight => assert!(lane.path.turn_angle().abs() < 1e-9),
                }
            }
        }
        assert_eq!(kinds.len(), 3);
    }

    #[test]
    fn expressway_has_two_lanes_each_way() {
        let net = RoadNetwork::city(5);
        let exp: Vec<&Lane> = net.lanes.iter().filter(|l| net.roads[l.road].kind == RoadKind::Expressway).collect();
        assert_eq!(exp.len(), 4);
        assert_eq!(exp.iter().filter(|l| !l.yield_to.is_empty()).count(), 2, "each right lane merges back");
        assert!(exp.iter().all(|l| l.speed_limit_kph == 90.0 && l.path.length() > 300.0));
        // The carriageways sit either side of the expressway's centreline.
        let mid = net.lanes.iter().find(|l| l.yield_to.is_empty() && net.roads[l.road].kind == RoadKind::Expressway);
        let y = mid.unwrap().path.pose_at(100.0).y;
        assert!((y - net.expressway_y).abs() - LANE_WIDTH / 2.0 < 1e-6);
    }

    #[test]
    fn generation_is_deterministic_and_varies() {
        assert_eq!(RoadNetwork::city(9), RoadNetwork::city(9));
        assert_ne!(RoadNetwork::city(9).grid, RoadNetwork::city(10).grid);
    }

    #[test]
    fn mission_spots() {
        let net = RoadNetwork::city(1);
        assert_eq!(net.road_name(net.parking.lane), "Market Ave");
        assert!(!net.lane(net.drive_start.lane).is_connector());
    }
}
