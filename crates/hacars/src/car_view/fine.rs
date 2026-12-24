//! What cars look like up close on High and Ultra: the same four designs, with curved panels,
//! real wheel arches, lamps that follow the body, shut lines and proper wheels.
//!
//! The lower body is one surface, `Skin`. Its first coordinate goes round the car from the
//! middle of the nose along the right-hand side to the middle of the tail, in metres. The other
//! goes up. Lamps, grille, plates and shut lines are patches of the same surface, a little
//! further out, so they fit wherever it bends. The left-hand side is a mirror image.

use std::f32::consts::{FRAC_PI_2, TAU};

use bevy::prelude::*;

use super::{Design, WHEEL_RADIUS};
use crate::scene::MeshParts;

/// Wheel arches: their radius, and how far out their edges are, just over the tyres.
const ARCH: f32 = 0.395;
const ARCH_X: f32 = 0.918;
/// How far in the wells of the wheels go.
const WELL_X: f32 = 0.60;
/// The radii of the corners seen from above, front and back.
const CORNERS: (f32, f32) = (0.36, 0.28);
/// How far the middle of the nose and of the tail stand out.
const BOW: (f32, f32) = (0.07, 0.04);
/// The height of the rounded edge along the top of the sides.
const EDGE: f32 = 0.08;

type Corner = (Vec3, Vec3);

/// The meshes of a body, and of its lamps for the left and the right-hand side.
pub struct Fine {
    pub paint: MeshParts,
    pub glass: MeshParts,
    pub trim: MeshParts,
    pub plate: MeshParts,
    pub bright: MeshParts,
    /// Relative to where the lamps are placed.
    pub head: [MeshParts; 2],
    pub front_indicator: [MeshParts; 2],
    pub brake: [MeshParts; 2],
    pub rear_indicator: [MeshParts; 2],
}

/// Between corners, straight lines. `points` go up in their first number.
fn along(points: &[(f32, f32)], at: f32) -> f32 {
    let Some(k) = points.iter().position(|p| p.0 >= at) else { return points[points.len() - 1].1 };
    if k == 0 {
        return points[0].1;
    }
    let (a, b) = (points[k - 1], points[k]);
    a.1 + (b.1 - a.1) * (at - a.0) / (b.0 - a.0).max(1e-6)
}

fn smoothstep(from: f32, to: f32, at: f32) -> f32 {
    let t = ((at - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Half of a rectangle with round corners, seen from above: from the middle of its front to the
/// middle of its back.
struct Outline {
    front: f32,
    back: f32,
    half: f32,
    radii: (f32, f32),
    bow: (f32, f32),
}

impl Outline {
    /// Where the front, its corner, the side and the other corner end.
    fn ends(&self) -> [f32; 5] {
        let (f, r) = self.radii;
        let lengths = [self.half - f, f * FRAC_PI_2, self.back - self.front - f - r, r * FRAC_PI_2, self.half - r];
        let mut at = 0.0;
        lengths.map(|l| {
            at += l;
            at
        })
    }

    /// The place on the side at `z`.
    fn side(&self, z: f32) -> f32 {
        self.ends()[1] + z - self.front - self.radii.0
    }

    /// A place (x, z), and which way is out.
    fn at(&self, u: f32) -> (Vec2, Vec2) {
        let (f, r) = self.radii;
        let [a, b, c, d, _] = self.ends();
        let (p, out) = if u < a {
            (Vec2::new(u, self.front), Vec2::NEG_Y)
        } else if u < b {
            let (sin, cos) = ((u - a) / f).sin_cos();
            (Vec2::new(self.half - f + f * sin, self.front + f - f * cos), Vec2::new(sin, -cos))
        } else if u < c {
            (Vec2::new(self.half, self.front + f + u - b), Vec2::X)
        } else if u < d {
            let (sin, cos) = ((u - c) / r).sin_cos();
            (Vec2::new(self.half - r + r * cos, self.back - r + r * sin), Vec2::new(cos, sin))
        } else {
            (Vec2::new(self.half - r - (u - d), self.back), Vec2::Y)
        };
        let bow = if out.y < 0.0 { self.bow.0 } else { -self.bow.1 };
        (p + Vec2::Y * bow * (p.x / self.half).powi(2) * out.y * out.y, out)
    }
}

/// Where on a side one is: on the wall at a height, or that far (0 to 1) over its upper edge.
#[derive(Clone, Copy)]
enum Up {
    Wall(f32),
    Edge(f32),
}

struct Skin<'a> {
    design: &'a Design,
    outline: Outline,
    low: f32,
    /// How far the nose and the tail stand back at a height.
    nose: Vec<(f32, f32)>,
    tail: Vec<(f32, f32)>,
    /// The height of bonnet and boot, by z.
    top: Vec<(f32, f32)>,
}

impl<'a> Skin<'a> {
    fn new(design: &'a Design) -> Self {
        let lower = &design.lower;
        let n = lower.len();
        let front = lower.iter().map(|p| p.0).fold(f32::MAX, f32::min);
        let back = lower.iter().map(|p| p.0).fold(f32::MIN, f32::max);
        let nose = [0, n - 1, n - 2].map(|k| (lower[k].1, lower[k].0 - front)).to_vec();
        let tail = lower[1..4].iter().filter(|p| p.0 > 0.0).map(|p| (p.1, back - p.0)).collect();
        let (scuttle, lip) = (lower[n - 4], lower[n - 3]);
        let boot = lower[n - 5].1;
        Self {
            design,
            outline: Outline { front, back, half: design.half_width, radii: CORNERS, bow: BOW },
            low: lower[0].1,
            nose,
            tail,
            top: vec![(front, lip.1 - 0.035), (lip.0, lip.1), (scuttle.0, scuttle.1), (back, boot)],
        }
    }

    /// The height of the top at `z`, without kinks, and with some tension in the bonnet.
    fn top(&self, z: f32) -> f32 {
        let mean = (-3..=3).map(|k| along(&self.top, z + k as f32 * 0.05)).sum::<f32>() / 7.0;
        let (front, screen) = (self.outline.front, self.top[2].0);
        let t = ((z - front) / (screen - front)).clamp(0.0, 1.0);
        mean + 0.022 * (t * PI_F).sin()
    }

    /// The lower edge at `z`: the sill, or a wheel arch.
    fn bottom(&self, z: f32) -> f32 {
        let from = z.abs() - self.design.axle_z;
        if from.abs() >= ARCH - 1e-4 {
            return self.low;
        }
        (WHEEL_RADIUS + (ARCH * ARCH - from * from).sqrt()).max(self.low)
    }

    fn inset(&self, y: f32, z: f32, out: Vec2) -> f32 {
        let end = along(if out.y < 0.0 { &self.nose } else { &self.tail }, y);
        let belly = 0.045 * ((0.56 - y) / 0.26).max(0.0).powi(2);
        let shoulder = 0.022 * ((y - 0.56) / 0.4).clamp(0.0, 1.0).powi(2);
        // A line along the doors.
        let line = 0.014 * smoothstep(0.745, 0.775, y);
        let side = belly + shoulder + line;
        // Wings that swell over the wheels.
        let r = (z.abs() - self.design.axle_z).hypot(y - WHEEL_RADIUS);
        let wing = 1.0 - smoothstep(ARCH + 0.03, ARCH + 0.27, r);
        let side = side + (self.design.half_width - ARCH_X - side) * wing;
        end * out.y * out.y + side * out.x * out.x
    }

    fn at(&self, u: f32, up: Up) -> Vec3 {
        let (p, out) = self.outline.at(u);
        let edge = self.top(p.y) - EDGE;
        let (y, over) = match up {
            Up::Wall(y) => (y, 0.0),
            Up::Edge(t) => (edge, t),
        };
        let (sin, cos) = (over * FRAC_PI_2).sin_cos();
        let round = 0.075 + 0.075 * out.y * out.y;
        let p = p - out * (self.inset(y, p.y, out) + round * (1.0 - cos));
        Vec3::new(p.x, y + EDGE * sin, p.y)
    }

    fn corner(&self, u: f32, up: Up) -> Corner {
        const D: f32 = 0.008;
        let end = self.outline.ends()[4];
        let round = self.at((u + D).min(end), up) - self.at((u - D).max(0.0), up);
        let (above, below) = match up {
            Up::Wall(y) => (Up::Wall(y + D), Up::Wall(y - D)),
            Up::Edge(t) => (Up::Edge((t + 0.05).min(1.0)), Up::Edge((t - 0.05).max(0.0))),
        };
        let n = (self.at(u, above) - self.at(u, below)).cross(round).normalize_or(Vec3::Y);
        (self.at(u, up), n)
    }

    /// The bonnet and what's behind it: `across` is 0 in the middle and 1 at the edge.
    fn lid(&self, u: f32, across: f32) -> Corner {
        const CROWN: f32 = 0.035;
        let (p, _) = self.outline.at(u);
        let edge = self.at(u, Up::Edge(1.0));
        let slope = (self.top(p.y + 0.02) - self.top(p.y - 0.02)) / 0.04;
        let wide = (edge.x / 0.3).min(1.0); // it comes to a point in the middle of nose and tail
        // Rising from the edges at the front and back as well.
        let rise = |z: f32| {
            smoothstep(0.0, 0.4, z - self.outline.front - 0.1) * smoothstep(0.0, 0.4, self.outline.back - 0.1 - z)
        };
        let wide = wide * rise(edge.z);
        let hump = CROWN * wide * (1.0 - across * across).powi(2);
        let slope =
            slope + CROWN * (1.0 - across * across).powi(2) * (rise(edge.z + 0.02) - rise(edge.z - 0.02)) / 0.04;
        let lean = 4.0 * CROWN * wide * across * (1.0 - across * across) / edge.x.max(0.05);
        (Vec3::new(edge.x * across, edge.y + hump, edge.z), Vec3::new(lean, 1.0, -slope).normalize())
    }

    fn columns(&self) -> Vec<f32> {
        let [a, b, c, d, e] = self.outline.ends();
        let steps = |from: f32, to: f32, n: usize| (0..n).map(move |k| from + (to - from) * k as f32 / n as f32);
        let mut all: Vec<f32> = steps(0.0, a, 5).chain(steps(a, b, 9)).chain(steps(c, d, 8)).collect();
        all.extend(steps(d, e, 5));
        all.push(e);
        // Along the side, closer together round the arches.
        let axle = self.design.axle_z;
        let mut side = vec![b];
        for z in [-axle, axle] {
            side.extend((0..=16).map(|k| self.outline.side(z - ARCH * (k as f32 / 16.0 * PI_F).cos())));
            side.extend([-0.08, -0.17, 0.08, 0.17].map(|d: f32| self.outline.side(z + d + ARCH * d.signum())));
        }
        side.extend(steps(self.outline.side(-axle + 0.6), self.outline.side(axle - 0.6), 9));
        side.retain(|&u| u >= b && u < c);
        all.extend(side);
        all.sort_by(f32::total_cmp);
        all.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
        all
    }
}

const PI_F: f32 = std::f32::consts::PI;

fn mirrored((p, n): Corner) -> Corner {
    (p * Vec3::new(-1.0, 1.0, 1.0), n * Vec3::new(-1.0, 1.0, 1.0))
}

/// On both sides of the car.
fn both(parts: &mut MeshParts, corners: [Corner; 4]) {
    parts.smooth(corners);
    parts.smooth(corners.map(mirrored));
}

/// A piece of a surface, given by two numbers from 0 to 1, `out` metres above it. It has edges
/// going down to the surface if it's thick enough to show them.
fn patch(parts: &mut MeshParts, (nu, nv): (usize, usize), out: f32, on: impl Fn(f32, f32) -> Corner) {
    let at = |i: usize, j: usize| {
        let (a, b) = (i as f32 / nu as f32, j as f32 / nv as f32);
        let (p, n) = on(a, b);
        (p + n * out, n)
    };
    for i in 0..nu {
        for j in 0..nv {
            parts.smooth([at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)]);
        }
    }
    if out < 0.004 {
        return;
    }
    let mut edge = |a: Corner, b: Corner, away: Vec3| {
        let away = away.normalize_or(Vec3::Y);
        let down = |(p, n): Corner| (p - n * (out + 0.004), away);
        parts.smooth([(a.0, away), (b.0, away), down(b), down(a)]);
    };
    for i in 0..nu {
        edge(at(i, 0), at(i + 1, 0), at(i, 0).0 - at(i, 1).0);
        edge(at(i, nv), at(i + 1, nv), at(i, nv).0 - at(i, nv - 1).0);
    }
    for j in 0..nv {
        edge(at(0, j), at(0, j + 1), at(0, j).0 - at(1, j).0);
        edge(at(nu, j), at(nu, j + 1), at(nu, j).0 - at(nu - 1, j).0);
    }
}

/// Turns an outline `(radius, along)` round an axis.
fn lathe(parts: &mut MeshParts, centre: Vec3, axis: Quat, sides: usize, outline: &[(f32, f32)]) {
    let normal = |k: usize| {
        let (a, b) = (outline[k.saturating_sub(1)], outline[(k + 1).min(outline.len() - 1)]);
        Vec2::new(b.1 - a.1, a.0 - b.0).normalize_or(Vec2::Y)
    };
    let at = |i: usize, k: usize| {
        let (sin, cos) = (i as f32 / sides as f32 * TAU).sin_cos();
        let turn = |r: f32, y: f32| axis * Vec3::new(r * cos, y, r * sin);
        let n = normal(k);
        (centre + turn(outline[k].0, outline[k].1), turn(n.x, n.y))
    };
    for i in 0..sides {
        for k in 0..outline.len() - 1 {
            parts.smooth([at(i, k), at(i + 1, k), at(i + 1, k + 1), at(i, k + 1)]);
        }
    }
}

pub fn body(d: &Design) -> Fine {
    let skin = Skin::new(d);
    let part = MeshParts::default;
    let mut fine = Fine {
        paint: part(),
        glass: part(),
        trim: part(),
        plate: part(),
        bright: part(),
        head: [part(), part()],
        front_indicator: [part(), part()],
        brake: [part(), part()],
        rear_indicator: [part(), part()],
    };
    lower_body(&skin, &mut fine);
    glasshouse(d, &mut fine);
    if let Some((from, to)) = d.load_box {
        load_box(d, &skin, (from, to), &mut fine.paint);
    }
    lamps(&skin, &mut fine);
    ends(&skin, &mut fine);
    doors(&skin, &mut fine);
    mirrors(d, &mut fine);
    if d.load_box.is_none() {
        let (_, _, t0, t1) = d.glass;
        // An aerial like a fin, and rails on the longest roof.
        let fin = Vec3::new(0.0, d.roof + 0.05, t1 - 0.22);
        fine.trim.hull(fin, &[(-0.09, 0.0, 0.022), (0.08, 0.0, 0.022), (0.07, 0.06, 0.004), (0.03, 0.06, 0.004)]);
        if d.pillars.len() > 1 {
            let (length, middle) = (t1 - t0 - 0.35, (t0 + t1) / 2.0);
            for x in [-1.0, 1.0].map(|s| s * (d.half_width - 0.29)) {
                fine.bright.cuboid(Vec3::new(x, d.roof + 0.07, middle), Vec3::new(0.03, 0.025, length), 0.0);
                for z in [-0.48, 0.0, 0.48].map(|k| middle + k * length) {
                    fine.trim.cuboid(Vec3::new(x, d.roof + 0.02, z), Vec3::new(0.035, 0.055, 0.09), 0.0);
                }
            }
        }
    }
    fine
}

fn lower_body(skin: &Skin, fine: &mut Fine) {
    let columns = skin.columns();
    let skirt = skin.low + 0.07;
    let mut rows = vec![
        skin.low,
        skin.low + 0.035,
        skirt,
        0.40,
        0.44,
        0.47,
        0.5,
        0.53,
        0.56,
        0.62,
        0.69,
        0.745,
        0.76,
        0.775,
        0.84,
        0.92,
        1.0,
        1.08,
        1.17,
    ];
    rows.sort_by(f32::total_cmp);
    let highest = columns.iter().map(|&u| skin.top(skin.outline.at(u).0.y)).fold(0.0, f32::max);
    rows.push(highest);
    let wall = |u: f32, y: f32| {
        let z = skin.outline.at(u).0.y;
        skin.corner(u, Up::Wall(y.max(skin.bottom(z)).min(skin.top(z) - EDGE)))
    };
    for c in columns.windows(2) {
        let (a, b) = (c[0], c[1]);
        for r in rows.windows(2) {
            let parts = if r[1] <= skirt { &mut fine.trim } else { &mut fine.paint };
            both(parts, [wall(a, r[0]), wall(b, r[0]), wall(b, r[1]), wall(a, r[1])]);
        }
        for k in 0..5 {
            let (from, to) = (Up::Edge(k as f32 / 5.0), Up::Edge((k + 1) as f32 / 5.0));
            both(&mut fine.paint, [skin.corner(a, from), skin.corner(b, from), skin.corner(b, to), skin.corner(a, to)]);
        }
        for k in 0..6 {
            let (from, to) = (k as f32 / 6.0, (k + 1) as f32 / 6.0);
            both(&mut fine.paint, [skin.lid(a, from), skin.lid(b, from), skin.lid(b, to), skin.lid(a, to)]);
        }
        // Below: a floor, and round the wheels their wells.
        let (pa, pb) = (wall(a, 0.0).0, wall(b, 0.0).0);
        let middle = (skin.outline.at(a).0.y + skin.outline.at(b).0.y) / 2.0;
        let arch = middle.abs() - skin.design.axle_z;
        let flat = |p: Vec3, x: f32| (Vec3::new(x, skin.low, p.z), Vec3::NEG_Y);
        if arch.abs() < ARCH && pa.x > WELL_X {
            let hub = Vec3::new(0.0, WHEEL_RADIUS, skin.design.axle_z * middle.signum());
            let inward = |p: Vec3, x: f32| {
                let at = Vec3::new(x, p.y, p.z);
                (at, ((hub - at) * Vec3::new(0.0, 1.0, 1.0)).normalize_or(Vec3::NEG_Y))
            };
            both(&mut fine.trim, [inward(pa, pa.x), inward(pb, pb.x), inward(pb, WELL_X), inward(pa, WELL_X)]);
            let end = |p: Vec3, y: f32| (Vec3::new(WELL_X, y, p.z), Vec3::X);
            both(&mut fine.trim, [end(pa, skin.low), end(pb, skin.low), end(pb, pb.y), end(pa, pa.y)]);
            both(&mut fine.trim, [flat(pa, 0.0), flat(pb, 0.0), flat(pb, WELL_X), flat(pa, WELL_X)]);
        } else {
            both(&mut fine.trim, [flat(pa, 0.0), flat(pb, 0.0), flat(pb, pb.x), flat(pa, pa.x)]);
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stuff {
    Paint,
    Glass,
    Trim,
}

/// A ring of columns from the middle of the front to the middle of the back, at several heights,
/// each `(at the bottom, at the top)`, and what's between a column and the next.
struct Ring {
    columns: Vec<(Vec2, Vec2, Stuff)>,
    heights: (f32, f32),
    /// How far the sides swell.
    barrel: f32,
}

impl Ring {
    /// Walls of `rows` (0 to 1, and what's from there to the next), a rounded edge and a roof.
    fn build(&self, rows: &[(f32, Option<Stuff>)], edge: (f32, f32), crown: f32, fine: &mut Fine) {
        let mut grid: Vec<Vec<Vec3>> = Vec::new();
        let (y0, y1) = self.heights;
        for &(t, _) in rows {
            let swell = self.barrel * 4.0 * t * (1.0 - t);
            grid.push(
                self.columns
                    .iter()
                    .map(|&(b, a, _)| {
                        let p = b.lerp(a, t);
                        let side = smoothstep(0.75, 0.97, p.x / self.columns.iter().map(|c| c.0.x).fold(0.0, f32::max));
                        Vec3::new(p.x + swell * side, y0 + (y1 - y0) * t, p.y)
                    })
                    .collect(),
            );
        }
        let tops: Vec<Vec2> = self.columns.iter().map(|c| c.1).collect();
        let n = tops.len();
        let outward: Vec<Vec2> = (0..n)
            .map(|k| {
                let d = tops[(k + 1).min(n - 1)] - tops[k.saturating_sub(1)];
                let out = Vec2::new(d.y, -d.x).normalize_or(Vec2::X);
                if k == 0 || k == n - 1 { Vec2::new(0.0, out.y.signum()) } else { out }
            })
            .collect();
        let walls = grid.len();
        for k in 1..=4 {
            let (sin, cos) = (k as f32 / 4.0 * FRAC_PI_2).sin_cos();
            let at = |(p, out): (&Vec2, &Vec2)| {
                let p = *p - *out * edge.0 * (1.0 - cos);
                Vec3::new(p.x.max(0.0), y1 + edge.1 * sin, p.y)
            };
            grid.push(tops.iter().zip(&outward).map(at).collect());
        }
        let rim = grid[grid.len() - 1].clone();
        for k in 1..=5 {
            let across = 1.0 - k as f32 / 5.0;
            // Highest in the middle, and nothing at the edges.
            let (front, back) = (rim[0].z, rim[n - 1].z);
            let widest = rim.iter().map(|p| p.x).fold(0.01, f32::max);
            let hump = |p: &Vec3| {
                let (x, z) = (p.x * across / widest, (2.0 * p.z - front - back) / (back - front));
                crown * (1.0 - x * x) * (1.0 - z.clamp(-1.0, 1.0).powi(4))
            };
            grid.push(rim.iter().map(|p| Vec3::new(p.x * across, p.y + hump(p), p.z)).collect());
        }
        // Normals: the mean of what's around, as if the other half were there too.
        let mut normals = vec![vec![Vec3::ZERO; n]; grid.len()];
        for j in 0..grid.len() - 1 {
            for i in 0..n - 1 {
                let flat = (grid[j + 1][i + 1] - grid[j][i]).cross(grid[j][i + 1] - grid[j + 1][i]);
                for (j, i) in [(j, i), (j, i + 1), (j + 1, i), (j + 1, i + 1)] {
                    normals[j][i] += flat;
                }
            }
        }
        let last = grid.len() - 1;
        for (j, row) in normals.iter_mut().enumerate() {
            for (i, normal) in row.iter_mut().enumerate() {
                if i == 0 || i == n - 1 || j == last {
                    normal.x = 0.0;
                }
                *normal = normal.normalize_or(Vec3::Y);
            }
        }
        for j in 0..last {
            for (i, column) in self.columns[..n - 1].iter().enumerate() {
                let stuff = match rows.get(j) {
                    Some(&(_, all)) if j < walls - 1 => all.unwrap_or(column.2),
                    _ => Stuff::Paint,
                };
                let parts = match stuff {
                    Stuff::Paint => &mut fine.paint,
                    Stuff::Glass => &mut fine.glass,
                    Stuff::Trim => &mut fine.trim,
                };
                let at = |j: usize, i: usize| (grid[j][i], normals[j][i]);
                both(parts, [at(j, i), at(j, i + 1), at(j + 1, i + 1), at(j + 1, i)]);
            }
        }
    }
}

/// Where the glass at the front bends.
const SCREEN_BOW: f32 = 0.03;

fn glasshouse_ring(d: &Design) -> Ring {
    let (z0, z1, t0, t1) = d.glass;
    let (wb, wt) = (d.half_width - 0.06, d.half_width - 0.17);
    let radii = (0.09, 0.12);
    let bottom = Outline { front: z0, back: z1, half: wb, radii, bow: (SCREEN_BOW, 0.03) };
    let top = Outline { front: t0, back: t1, half: wt, radii, bow: (SCREEN_BOW, 0.03) };
    let (eb, et) = (bottom.ends(), top.ends());
    let mut columns = Vec::new();
    let mut add = |b: f32, t: f32, stuff: Stuff| columns.push((bottom.at(b).0, top.at(t).0, stuff));
    let seal = 0.018;
    // The windscreen, up to its pillars.
    for k in 0..6 {
        let t = k as f32 / 6.0;
        add((eb[0] - seal) * t, (et[0] - seal) * t, Stuff::Glass);
    }
    add(eb[0] - seal, et[0] - seal, Stuff::Trim);
    let arc = |from: usize, k: usize, n: usize| {
        let t = k as f32 / n as f32;
        (eb[from] + (eb[from + 1] - eb[from]) * t, et[from] + (et[from + 1] - et[from]) * t)
    };
    for k in 0..5 {
        let (b, t) = arc(0, k, 5);
        add(b, t, Stuff::Paint);
    }
    // The side: windows between upright pillars, at the same z above and below.
    let mut marks = vec![(z0 + radii.0, t0 + radii.0, Stuff::Trim)];
    marks.push((z0 + radii.0 + seal, t0 + radii.0 + seal, Stuff::Glass));
    for &p in &d.pillars {
        marks.push((p - 0.05, p - 0.05, Stuff::Trim));
        marks.push((p + 0.05, p + 0.05, Stuff::Glass));
    }
    marks.push((z1 - radii.1 - 0.06 - seal, t1 - radii.1 - 0.06 - seal, Stuff::Trim));
    marks.push((z1 - radii.1 - 0.06, t1 - radii.1 - 0.06, Stuff::Paint));
    for (z, t, stuff) in marks {
        add(bottom.side(z), top.side(t), stuff);
    }
    for k in 0..6 {
        let (b, t) = arc(2, k, 6);
        add(b, t, Stuff::Paint);
    }
    add(eb[3], et[3], Stuff::Trim);
    for k in 0..=5 {
        let t = k as f32 / 5.0;
        add(eb[3] + seal + (eb[4] - eb[3] - seal) * t, et[3] + seal + (et[4] - et[3] - seal) * t, Stuff::Glass);
    }
    Ring { columns, heights: (d.belt - 0.05, d.roof - 0.02), barrel: 0.02 }
}

fn glasshouse(d: &Design, fine: &mut Fine) {
    let rows = [
        (0.0, Some(Stuff::Trim)),
        (0.13, None),
        (0.3, None),
        (0.5, None),
        (0.7, None),
        (0.88, Some(Stuff::Trim)),
        (0.91, Some(Stuff::Paint)),
        (1.0, None),
    ];
    glasshouse_ring(d).build(&rows, (0.09, 0.06), 0.025, fine);
}

/// A van's box, with rounded edges.
fn load_box(d: &Design, skin: &Skin, (from, to): (f32, f32), paint: &mut MeshParts) {
    let half = d.half_width - 0.034;
    let outline = Outline { front: from, back: to - 0.005, half, radii: (0.07, 0.09), bow: (0.0, 0.02) };
    let ends = outline.ends();
    let mut stops = vec![0.0, 0.4, ends[0]];
    stops.extend((1..5).map(|k| ends[0] + (ends[1] - ends[0]) * k as f32 / 4.0));
    stops.extend((0..8).map(|k| ends[1] + (ends[2] - ends[1]) * (k as f32 + 0.5) / 8.0));
    stops.extend((0..5).map(|k| ends[2] + (ends[3] - ends[2]) * k as f32 / 4.0));
    stops.extend([ends[3] + 0.4, ends[4]]);
    let columns = stops.iter().map(|&u| (outline.at(u).0, outline.at(u).0, Stuff::Paint)).collect();
    let bottom = skin.top(0.5) - EDGE;
    let ring = Ring { columns, heights: (bottom, d.roof + 0.05), barrel: 0.0 };
    let mut box_ = Fine {
        paint: std::mem::take(paint),
        glass: MeshParts::default(),
        trim: MeshParts::default(),
        plate: MeshParts::default(),
        bright: MeshParts::default(),
        head: Default::default(),
        front_indicator: Default::default(),
        brake: Default::default(),
        rear_indicator: Default::default(),
    };
    ring.build(&[(0.0, None), (0.5, None), (1.0, None)], (0.08, 0.07), 0.02, &mut box_);
    *paint = box_.paint;
}

/// A region of the wall: from `u.0` to `u.1` round the car, and its lower and upper edge at
/// both of these ends.
#[derive(Clone, Copy)]
struct Region {
    u: (f32, f32),
    low: (f32, f32),
    high: (f32, f32),
}

impl Region {
    fn grown(self, by: f32) -> Self {
        Self {
            u: (self.u.0 - by, self.u.1 + by),
            low: (self.low.0 - by, self.low.1 - by),
            high: (self.high.0 + by, self.high.1 + by),
        }
    }

    fn level(u: (f32, f32), y: (f32, f32)) -> Self {
        Self { u, low: (y.0, y.0), high: (y.1, y.1) }
    }

    fn at(&self, skin: &Skin, a: f32, b: f32) -> Corner {
        let mix = |(from, to): (f32, f32), t: f32| from + (to - from) * t;
        let u = mix(self.u, a).clamp(0.0, skin.outline.ends()[4]);
        skin.corner(u, Up::Wall(mix((mix(self.low, a), mix(self.high, a)), b)))
    }
}

/// On both sides, or only where `side` says (0 left, 1 right).
fn sided(parts: &mut MeshParts, size: (usize, usize), out: f32, side: usize, on: impl Fn(f32, f32) -> Corner) {
    patch(parts, size, out, |a, b| if side == 0 { mirrored(on(a, b)) } else { on(a, b) });
}

fn lamps(skin: &Skin, fine: &mut Fine) {
    let d = skin.design;
    let end = skin.outline.ends()[4];
    let ((fy, fz), (ry, rz)) = (d.front_lamp, d.rear_lamp);
    let (lamp_x, indicator_x) = (d.half_width - 0.33, d.half_width - 0.08);
    // Swept up towards the sides.
    let head = Region { u: (0.36, 0.78), low: (fy - 0.055, fy - 0.035), high: (fy + 0.035, fy + 0.07) };
    let blink = Region { u: (0.795, 0.92), low: (fy - 0.034, fy - 0.012), high: (fy + 0.071, fy + 0.075) };
    let brake = Region { u: (end - 0.38, end - 0.88), low: (ry - 0.05, ry - 0.045), high: (ry + 0.05, ry + 0.075) };
    let turn = Region { u: (end - 0.46, end - 0.80), low: (ry - 0.125, ry - 0.12), high: (ry - 0.062, ry - 0.057) };
    for side in 0..2 {
        let s = [-1.0, 1.0][side];
        for (region, x, y, z, parts) in [
            (head, lamp_x, fy, fz, &mut fine.head[side]),
            (blink, indicator_x, fy, fz, &mut fine.front_indicator[side]),
            (brake, lamp_x, ry, rz, &mut fine.brake[side]),
            (turn, indicator_x, ry - 0.13, rz, &mut fine.rear_indicator[side]),
        ] {
            let place = Vec3::new(s * x, y, z);
            // A little domed.
            let lens = |a: f32, b: f32| {
                let (p, n) = region.at(skin, a, b);
                let (a, b) = (2.0 * a - 1.0, 2.0 * b - 1.0);
                (p + n * 0.012 * (1.0 - a * a) * (1.0 - b * b), n)
            };
            sided(parts, (12, 4), 0.011, side, |a, b| {
                let (p, n) = lens(a, b);
                (p - place * Vec3::new(s, 1.0, 1.0), n)
            });
        }
        for region in [Region { u: (head.u.0, blink.u.1), ..head }, brake, turn] {
            let mut bezel = region;
            if region.u.0 > region.u.1 {
                bezel = Region { u: (region.u.1, region.u.0), low: swap(region.low), high: swap(region.high) };
            }
            sided(&mut fine.trim, (12, 4), 0.0065, side, |a, b| bezel.grown(0.012).at(skin, a, b));
        }
        // Reflectors behind the headlamp's glass.
        for a in [0.25, 0.62] {
            let (p, n) = head.at(skin, a, 0.5);
            let (p, n) = if side == 0 { mirrored((p, n)) } else { (p, n) };
            let axis = Quat::from_rotation_arc(Vec3::Y, n);
            let ring = [(0.034, 0.012), (0.034, 0.0235), (0.026, 0.0245), (0.022, 0.021)];
            lathe(&mut fine.bright, p, axis, 14, &ring);
        }
    }
}

fn swap((a, b): (f32, f32)) -> (f32, f32) {
    (b, a)
}

/// Grille, plates, bumpers and exhaust.
fn ends(skin: &Skin, fine: &mut Fine) {
    let end = skin.outline.ends()[4];
    let (low, (fy, _)) = (skin.low, skin.design.front_lamp);
    for side in 0..2 {
        let add = |parts: &mut MeshParts, region: Region, out: f32| {
            let n = ((region.u.1 - region.u.0).abs() / 0.06).ceil().max(1.0) as usize;
            let m = ((region.high.0 - region.low.0) / 0.03).ceil().max(1.0) as usize;
            sided(parts, (n, m), out, side, |a, b| region.at(skin, a, b));
        };
        let grille = Region { u: (0.0, 0.335), low: (fy - 0.075, fy - 0.06), high: (fy + 0.04, fy + 0.045) };
        add(&mut fine.trim, grille, 0.005);
        for k in 0..4 {
            let y = fy - 0.052 + 0.026 * k as f32;
            add(&mut fine.bright, Region::level((0.0, 0.31), (y, y + 0.007)), 0.011);
        }
        // The lower intake, and what's behind the plates.
        add(&mut fine.trim, Region::level((0.0, 0.62), (low + 0.06, low + 0.17)), 0.007);
        add(&mut fine.trim, Region::level((end - 0.62, end), (low + 0.06, low + 0.19)), 0.007);
        add(&mut fine.plate, Region::level((0.0, 0.26), (low + 0.065, low + 0.175)), 0.016);
        add(&mut fine.plate, Region::level((end - 0.26, end), (low + 0.07, low + 0.18)), 0.016);
        // Where the bumpers end.
        let ends = skin.outline.ends();
        let seam = low + 0.235;
        add(&mut fine.trim, Region::level((0.0, ends[1]), (seam, seam + 0.007)), 0.002);
        add(&mut fine.trim, Region::level((ends[2], end), (seam, seam + 0.007)), 0.002);
        // The bonnet's edges.
        let screen = skin.outline.side(skin.design.glass.0 + 0.05);
        sided(&mut fine.trim, (12, 1), 0.002, side, |a, b| {
            let u = ends[1] * 0.75 + (screen - ends[1] * 0.75) * a;
            skin.lid(u, 0.90 + 0.008 * b)
        });
        // And those of what opens at the back.
        let edge = (end - 0.60, end - 0.593);
        add(&mut fine.trim, Region::level(edge, (seam, seam + 0.24)), 0.002);
    }
    let (p, n) = skin.corner(0.0, Up::Wall(fy + 0.075));
    lathe(&mut fine.bright, p, Quat::from_rotation_arc(Vec3::Y, n), 16, &[(0.036, 0.0), (0.036, 0.008), (0.0, 0.011)]);
    let (p, _) = skin.corner(end, Up::Wall(low));
    let pipe = [(0.034, -0.16), (0.034, 0.0), (0.028, 0.002), (0.026, -0.06), (0.0, -0.06)];
    let back = Quat::from_rotation_x(FRAC_PI_2);
    lathe(&mut fine.bright, Vec3::new(-0.48, low - 0.005, p.z + 0.01), back, 14, &pipe);
}

/// Lines round the doors, and handles.
fn doors(skin: &Skin, fine: &mut Fine) {
    let d = skin.design;
    let first = (d.glass.0 + 0.03).max(-d.axle_z + ARCH + 0.05);
    let mut lines = vec![first];
    if let Some((from, _)) = d.load_box {
        lines.extend([from, from + 1.15]);
    } else {
        lines.extend(&d.pillars[..1]);
        if d.pillars.len() > 1 || d.pillars[0] < 0.5 {
            lines.push(d.pillars[0] + 0.72);
        }
    }
    for side in 0..2 {
        for (k, &z) in lines.iter().enumerate() {
            let u = skin.outline.side(z);
            let top = skin.top(z) - EDGE;
            let bottom = (skin.low + 0.085).max(skin.bottom(z) + 0.015);
            let line = Region::level((u, u + 0.008), (bottom, top));
            sided(&mut fine.trim, (1, 44), 0.0025, side, |a, b| line.at(skin, a, b));
            sided(&mut fine.trim, (1, 4), 0.002, side, |a, b| skin.corner(u + 0.008 * a, Up::Edge(b)));
            if k == 0 {
                continue;
            }
            // Along the bottom, and a handle at the rear edge.
            let from = skin.outline.side(lines[k - 1]);
            let to = u.min(skin.outline.side(d.axle_z - ARCH));
            let sill = Region::level((from, to), (skin.low + 0.085, skin.low + 0.092));
            sided(&mut fine.trim, (12, 1), 0.002, side, |a, b| sill.at(skin, a, b));
            let y = d.belt.min(1.1) - 0.13;
            let grip = Region::level((u - 0.25, u - 0.07), (y - 0.013, y + 0.013));
            sided(&mut fine.trim, (4, 1), 0.003, side, |a, b| grip.grown(0.012).at(skin, a, b));
            sided(&mut fine.bright, (8, 2), 0.012, side, |a, b| {
                let (p, n) = grip.at(skin, a, b);
                (p + n * 0.018 * (a * PI_F).sin().max(0.0).sqrt(), n)
            });
        }
    }
}

fn mirrors(d: &Design, fine: &mut Fine) {
    let at = Vec3::new(d.half_width + 0.085, d.belt + 0.07, d.glass.0 + 0.30);
    let size = Vec3::new(0.10, 0.062, 0.10);
    let on = |a: f32, b: f32| {
        // The front half of an egg.
        let ((sa, ca), (sb, cb)) = ((a * TAU).sin_cos(), (b * FRAC_PI_2).sin_cos());
        let round = cb.max(0.0).powf(0.6); // rounding can take it below zero
        // Squarish, seen from the front.
        let square = |v: f32| v.signum() * v.abs().powf(0.65);
        let ball = Vec3::new(square(ca) * round, square(sa) * round, -sb);
        (at + ball * size, (ball / size).normalize())
    };
    for side in 0..2 {
        sided(&mut fine.paint, (16, 6), 0.0, side, on);
        let face = |a: f32, b: f32, scale: f32, z: f32| {
            let (sin, cos) = (a * TAU).sin_cos();
            let [sin, cos] = [sin, cos].map(|v| v.signum() * v.abs().powf(0.65));
            (at + Vec3::new(cos * size.x * scale * b, sin * size.y * scale * b, z), Vec3::Z)
        };
        sided(&mut fine.trim, (16, 1), 0.0, side, |a, b| face(a, b, 1.0, 0.0));
        sided(&mut fine.bright, (16, 1), 0.0, side, |a, b| face(a, b, 0.86, 0.004));
        let x = [-1.0, 1.0][side] * (d.half_width - 0.01);
        fine.trim.cuboid(Vec3::new(x, d.belt - 0.03, at.z - 0.02), Vec3::new(0.16, 0.045, 0.06), 0.0);
    }
}

/// A tyre, its rim and what's dark behind it. The axle is the Y axis, and both sides are alike,
/// because the same wheel is on the left and on the right.
pub fn wheel() -> [MeshParts; 3] {
    let [mut tyre, mut rim, mut dark] = std::array::from_fn(|_| MeshParts::default());
    let r = WHEEL_RADIUS;
    let flip = Quat::from_rotation_x(PI_F);
    let groove = r - 0.009;
    lathe(
        &mut tyre,
        Vec3::ZERO,
        Quat::IDENTITY,
        36,
        &[
            (r - 0.012, -0.078),
            (r - 0.002, -0.066),
            (r, -0.05),
            (r, -0.034),
            (groove, -0.032),
            (groove, -0.024),
            (r, -0.022),
            (r, -0.005),
            (groove, -0.004),
            (groove, 0.004),
            (r, 0.005),
            (r, 0.022),
            (groove, 0.024),
            (groove, 0.032),
            (r, 0.034),
            (r, 0.05),
            (r - 0.002, 0.066),
            (r - 0.012, 0.078),
        ],
    );
    const SPOKES: usize = 5;
    for turn in [Quat::IDENTITY, flip] {
        let wall = [(r - 0.012, 0.078), (r - 0.04, 0.090), (r - 0.075, 0.091), (0.228, 0.082), (0.222, 0.07)];
        lathe(&mut tyre, Vec3::ZERO, turn, 36, &wall);
        let lip = [(0.229, 0.080), (0.226, 0.088), (0.218, 0.089), (0.211, 0.082), (0.206, 0.055), (0.204, 0.022)];
        lathe(&mut rim, Vec3::ZERO, turn, 36, &lip);
        // The brake's disc, in front of nothing but darkness.
        lathe(&mut dark, Vec3::ZERO, turn, 24, &[(0.150, 0.018), (0.148, 0.026), (0.07, 0.026)]);
        lathe(&mut dark, Vec3::ZERO, turn, 24, &[(0.206, 0.016), (0.0, 0.016)]);
        lathe(&mut rim, Vec3::ZERO, turn, 20, &[(0.058, 0.03), (0.056, 0.064), (0.045, 0.070), (0.028, 0.071)]);
        lathe(&mut dark, Vec3::ZERO, turn, 12, &[(0.028, 0.071), (0.024, 0.075), (0.0, 0.077)]);
        for k in 0..SPOKES {
            let spoke = turn * Quat::from_rotation_y(k as f32 / SPOKES as f32 * TAU);
            // Each is forked: two bars from the hub to the rim.
            for fork in [-1.0, 1.0] {
                let bar = |t: f32, across: f32, y: f32| {
                    let side = fork * (0.013 + 0.034 * t) + across * (0.013 - 0.003 * t);
                    spoke * Vec3::new(0.045 + 0.166 * t, y, side)
                };
                let front = |t: f32| 0.066 + 0.014 * t;
                let inside = (bar(0.5, 0.0, 0.05) + bar(0.5, 0.0, 0.06)) / 2.0;
                for (t0, t1) in [(0.0, 0.5), (0.5, 1.0)] {
                    for (a, b) in [
                        ((-0.7, 0.0), (0.7, 0.0)), // its face, and then its sides
                        ((0.7, 0.0), (1.0, -0.03)),
                        ((-0.7, 0.0), (-1.0, -0.03)),
                    ] {
                        let at = |t: f32, (across, y): (f32, f32)| bar(t, across, front(t) + y);
                        rim.tri(at(t0, a), at(t1, a), at(t1, b), inside);
                        rim.tri(at(t0, a), at(t1, b), at(t0, b), inside);
                    }
                }
            }
            let nut = Quat::from_rotation_y((k as f32 + 0.5) / SPOKES as f32 * TAU);
            lathe(
                &mut dark,
                turn * nut * Vec3::new(0.042, 0.0, 0.0),
                turn,
                6,
                &[(0.006, 0.07), (0.005, 0.076), (0.0, 0.077)],
            );
        }
    }
    [tyre, rim, dark]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::world::Body;

    const BODIES: [Body; 4] = [Body::Hatchback, Body::Sedan, Body::Wagon, Body::Van];

    #[test]
    fn detailed_cars_stay_affordable() {
        for body in BODIES {
            let fine = super::body(&Design::of(body));
            let parts = [&fine.paint, &fine.glass, &fine.trim, &fine.plate, &fine.bright];
            assert!(parts.iter().all(|p| p.triangles() > 0), "{body:?} lacks something");
            // A single number that isn't one, and the whole mesh is never drawn.
            assert!(parts.iter().all(|p| p.is_sound()), "{body:?}");
            let lamps = [&fine.head, &fine.front_indicator, &fine.brake, &fine.rear_indicator];
            assert!(lamps.iter().all(|pair| pair.iter().all(|p| p.triangles() > 0 && p.is_sound())), "{body:?}");
            let all: usize = parts.iter().map(|p| p.triangles()).sum();
            assert!((3_000..20_000).contains(&all), "{body:?}: {all}");
        }
        let wheel: usize = wheel().iter().map(|p| p.triangles()).sum();
        assert!(wheel < 6_000, "{wheel}");
    }

    /// The wheels turn in their arches, and nothing of the body is in their way.
    #[test]
    fn arches_leave_room_for_the_wheels() {
        for body in BODIES {
            let d = Design::of(body);
            let skin = Skin::new(&d);
            for z in [-d.axle_z, d.axle_z] {
                assert!(skin.bottom(z) > 2.0 * WHEEL_RADIUS + 0.03);
                let edge = skin.corner(skin.outline.side(z), Up::Wall(skin.bottom(z))).0;
                assert!((edge.x - ARCH_X).abs() < 0.01 && edge.x > super::super::TRACK_HALF + 0.091, "{body:?} {edge}");
            }
        }
    }

    /// The wipers belong to both models, so the curved windscreen has to be where the flat one is.
    #[test]
    fn wipers_clear_the_curved_windscreen() {
        for body in BODIES {
            let d = Design::of(body);
            let ring = glasshouse_ring(&d);
            let (y0, y1) = ring.heights;
            for wiper in &d.wipers()[..2] {
                for step in 0..=20 {
                    let tip = wiper.pose(step as f32 / 20.0).transform_point(Vec3::Y);
                    let t = (tip.y - y0) / (y1 - y0);
                    let row: Vec<Vec2> = ring.columns.iter().map(|c| c.0.lerp(c.1, t)).collect();
                    let k = row.iter().position(|p| p.x > tip.x.abs()).expect("beside the glass");
                    let (a, b) = (row[k - 1], row[k]);
                    let glass = a.y + (b.y - a.y) * (tip.x.abs() - a.x) / (b.x - a.x);
                    // Straight out of the glass, which leans.
                    let steep = (d.roof - d.belt).atan2(d.glass.2 - d.glass.0).sin();
                    let off = (glass - tip.z) * steep;
                    assert!((0.005..0.08).contains(&off), "{body:?} {step}: {off}");
                }
            }
        }
    }
}
