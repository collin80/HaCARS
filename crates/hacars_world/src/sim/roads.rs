//! The road network: a procedurally generated grid city, and an expressway
//! along the harbour joined to it by ramps.
//!
//! Everything is a **lane graph**. Each [`Lane`] is one directed lane with
//! its own path; it lists the lanes a car can continue into. Streets have one
//! lane each way. Junctions are boxes crossed by *connector* lanes (straight
//! on, left, right). A junction with three or more arms has traffic lights,
//! one green phase per approach in turn, so movements from different
//! approaches never cross on green. The expressway has two lanes each way:
//! the right lane splits off after the on-ramp and merges back (giving way)
//! before the off-ramp.
//!
//! Pure 2-D geometry, no Bevy. Right-hand traffic.

use std::f64::consts::{FRAC_PI_2, PI};

use vehicle_sim::rng::SimRng;

use super::geom::{Path, Pose2, heading_delta};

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
    Expressway,
    Ramp,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Road {
    pub name: String,
    pub kind: RoadKind,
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
    /// `None` for a plain bend, which needs no lights.
    pub signal: Option<SignalPlan>,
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
    pub lanes: Vec<Lane>,
    pub junctions: Vec<Junction>,
    pub roads: Vec<Road>,
    /// The city grid's extent: (min x, min y, max x, max y) of junction centres.
    pub grid: (f64, f64, f64, f64),
    /// The expressway's centreline y; the harbour starts south of it.
    pub expressway_y: f64,
    /// Where a mission's parked car waits: on Market Avenue, mid-block.
    pub parking: ParkingSpot,
    /// Where a mission's car starts a drive.
    pub drive_start: ParkingSpot,
}

const ROW_NAMES: [&str; 6] = ["Water St", "Market Ave", "Union St", "Oak St", "Hill St", "Crest Ave"];
const COLUMN_NAMES: [&str; 8] = ["1st St", "2nd St", "3rd St", "4th St", "5th St", "6th St", "7th St", "8th St"];

/// Turn speed for a connector of this radius.
fn turn_speed_kph(radius: f64) -> f64 {
    (TURN_LATERAL_ACCEL * radius).sqrt() * 3.6
}

impl RoadNetwork {
    /// The standard city: 6 × 4 junctions.
    pub fn city(seed: u64) -> Self {
        Self::generate(seed, 6, 4)
    }

    /// Generates a city of `nx` × `ny` junctions (at least 3 × 2) from `seed`.
    pub fn generate(seed: u64, nx: usize, ny: usize) -> Self {
        assert!((3..=COLUMN_NAMES.len()).contains(&nx) && (2..=ROW_NAMES.len()).contains(&ny));
        let mut rng = SimRng::new(seed ^ 0x5EED_C17E);
        let mut spacing = |n: usize, lo: f64, hi: f64| -> Vec<f64> {
            let mut v = vec![0.0];
            for _ in 1..n {
                let last = *v.last().unwrap();
                v.push(last + lo + rng.next_f64() * (hi - lo));
            }
            let mid = (v[0] + v[n - 1]) / 2.0;
            v.iter().map(|x| (x - mid).round()).collect()
        };
        let xs = spacing(nx, 115.0, 150.0);
        let ys = spacing(ny, 100.0, 135.0);

        // Which grid links exist. A few interior links are dropped for
        // variety, as long as both ends keep three arms.
        let mut h_link = vec![vec![true; ny]; nx - 1]; // (i,j)–(i+1,j)
        let mut v_link = vec![vec![true; ny - 1]; nx]; // (i,j)–(i,j+1)
        let arms_at = |h: &Vec<Vec<bool>>, v: &Vec<Vec<bool>>, i: usize, j: usize| {
            let mut n = 0;
            if i > 0 && h[i - 1][j] {
                n += 1;
            }
            if i + 1 < nx && h[i][j] {
                n += 1;
            }
            if j > 0 && v[i][j - 1] {
                n += 1;
            }
            if j + 1 < ny && v[i][j] {
                n += 1;
            }
            n
        };
        let mut removed = 0;
        for _ in 0..40 {
            if removed >= 2 || nx < 4 || ny < 3 {
                break;
            }
            if rng.below(2) == 0 {
                let i = 1 + rng.below(nx as u64 - 3) as usize;
                let j = 1 + rng.below(ny as u64 - 2) as usize;
                if h_link[i][j] && arms_at(&h_link, &v_link, i, j) >= 4 && arms_at(&h_link, &v_link, i + 1, j) >= 4 {
                    h_link[i][j] = false;
                    removed += 1;
                }
            } else if ny >= 4 {
                // A link between two interior rows.
                let i = 1 + rng.below(nx as u64 - 2) as usize;
                let j = 1 + rng.below(ny as u64 - 3) as usize;
                if v_link[i][j] && arms_at(&h_link, &v_link, i, j) >= 4 && arms_at(&h_link, &v_link, i, j + 1) >= 4 {
                    v_link[i][j] = false;
                    removed += 1;
                }
            }
        }

        let mut roads: Vec<Road> = Vec::new();
        let avenue_row = 1.min(ny - 1);
        for (j, name) in ROW_NAMES.iter().take(ny).enumerate() {
            let kind = if j == avenue_row { RoadKind::Avenue } else { RoadKind::Street };
            roads.push(Road { name: name.to_string(), kind });
        }
        for name in COLUMN_NAMES.iter().take(nx) {
            roads.push(Road { name: name.to_string(), kind: RoadKind::Street });
        }
        let row_road = |j: usize| j;
        let col_road = |i: usize| ny + i;
        let expressway = roads.len();
        roads.push(Road { name: "Harbor Expressway".into(), kind: RoadKind::Expressway });
        let ramp_w = roads.len();
        roads.push(Road { name: "Dock Ramp".into(), kind: RoadKind::Ramp });
        let ramp_e = roads.len();
        roads.push(Road { name: "Pier Ramp".into(), kind: RoadKind::Ramp });
        let limit = |road: usize| match roads[road].kind {
            RoadKind::Street => 50.0,
            RoadKind::Avenue => 60.0,
            RoadKind::Expressway => 90.0,
            RoadKind::Ramp => 60.0,
        };

        // Junctions and their arms. The two southern corners also have an arm
        // down to the expressway.
        let jid = |i: usize, j: usize| j * nx + i;
        let mut junctions = Vec::with_capacity(nx * ny);
        for j in 0..ny {
            for i in 0..nx {
                let mut arms = Vec::new();
                if j + 1 < ny && v_link[i][j] {
                    arms.push(Dir::North);
                }
                if i + 1 < nx && h_link[i][j] {
                    arms.push(Dir::East);
                }
                if (j > 0 && v_link[i][j - 1]) || (j == 0 && (i == 0 || i == nx - 1)) {
                    arms.push(Dir::South);
                }
                if i > 0 && h_link[i - 1][j] {
                    arms.push(Dir::West);
                }
                let cross = if j == 0 && (i == 0 || i == nx - 1) {
                    if i == 0 { "Dock Ramp" } else { "Pier Ramp" }
                } else {
                    ROW_NAMES[j]
                };
                let name = if j == 0 && (i == 0 || i == nx - 1) {
                    format!("{} & {}", COLUMN_NAMES[i], cross)
                } else {
                    format!("{} & {}", COLUMN_NAMES[i], ROW_NAMES[j])
                };
                let signal = (arms.len() >= 3).then(|| SignalPlan {
                    green: 9.0 + rng.next_f64() * 4.0,
                    amber: 3.0,
                    all_red: 2.0,
                    offset: rng.next_f64() * 60.0,
                });
                junctions.push(Junction { x: xs[i], y: ys[j], arms, approaches: Vec::new(), signal, name });
            }
        }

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
                    (i + 1 < nx && h_link[i][j], Dir::East, (i + 1, j), row_road(j)),
                    (j + 1 < ny && v_link[i][j], Dir::North, (i, j + 1), col_road(i)),
                ];
                for (exists, d, (i2, j2), road) in links {
                    if !exists {
                        continue;
                    }
                    let (a, b) = (jid(i, j), jid(i2, j2));
                    let back = opposite(d);
                    for (from, to, dir) in [(a, b, d), (b, a, back)] {
                        let start = out_pose(&junctions[from], dir);
                        let end = in_pose(&junctions[to], opposite(dir));
                        let path = Path::builder(start).straight_to(end.x, end.y).build();
                        let id = add(&mut lanes, path, LaneKind::Road, road, limit(road));
                        out_lane[from][arm_index(dir)] = Some(id);
                        in_lane[to][arm_index(opposite(dir))] = Some(id);
                    }
                }
            }
        }

        // The expressway and its ramps.
        let (x0, x1) = (xs[0], xs[nx - 1]);
        let y0 = ys[0];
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
        // mid-city as it runs), and a drive starting from 2nd Street.
        let mut columns: Vec<usize> = (0..nx - 1).collect();
        columns.sort_by_key(|&i| (i as i64 - (nx as i64 / 2 - 1)).abs());
        let parking = columns
            .iter()
            .find_map(|&i| out_lane[jid(i, avenue_row)][arm_index(Dir::East)])
            .map(|lane| ParkingSpot { lane, s: lanes[lane].path.length() * 0.45 })
            .expect("Market Avenue's edge blocks are never removed");
        let start_j = jid(1, 0);
        let drive_start = out_lane[start_j][arm_index(Dir::North)]
            .or(out_lane[start_j][arm_index(Dir::East)])
            .map(|lane| ParkingSpot { lane, s: 20.0 })
            .expect("Water Street is never cut");

        Self {
            lanes,
            junctions,
            roads,
            grid: (xs[0], ys[0], xs[nx - 1], ys[ny - 1]),
            expressway_y: ye,
            parking,
            drive_start,
        }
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

    #[test]
    fn lanes_join_up_smoothly() {
        for seed in 0..20 {
            let net = RoadNetwork::city(seed);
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
        for seed in 0..20 {
            let net = RoadNetwork::city(seed);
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
