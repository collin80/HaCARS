//! 2-D road geometry: poses, and paths made of straights and arcs.
//!
//! Pure maths, no Bevy. Coordinates are a top-down map: `x` east, `y`
//! north, heading in radians counter-clockwise from east. Positive curvature
//! is a left turn. The rendering code maps map `y` to world `-z`.

use std::f64::consts::TAU;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose2 {
    pub x: f64,
    pub y: f64,
    pub heading: f64,
}

impl Pose2 {
    pub const fn new(x: f64, y: f64, heading: f64) -> Self {
        Self { x, y, heading }
    }

    /// Unit vector pointing to the left of the heading.
    pub fn left(&self) -> (f64, f64) {
        (-self.heading.sin(), self.heading.cos())
    }

    /// Unit vector along the heading.
    pub fn forward(&self) -> (f64, f64) {
        (self.heading.cos(), self.heading.sin())
    }

    /// This pose moved `d` metres to its left (negative: right).
    pub fn shifted(&self, d: f64) -> Self {
        let (nx, ny) = self.left();
        Self { x: self.x + nx * d, y: self.y + ny * d, heading: self.heading }
    }

    #[cfg(test)]
    pub fn distance(&self, other: &Pose2) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// The difference between two headings, wrapped into -π..π.
pub fn heading_delta(from: f64, to: f64) -> f64 {
    (to - from + std::f64::consts::PI).rem_euclid(TAU) - std::f64::consts::PI
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Straight,
    /// `angle` is signed: positive turns left.
    Arc {
        radius: f64,
        angle: f64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub shape: Shape,
    pub length: f64,
    /// Distance along the path where this segment starts.
    pub start_s: f64,
    pub start: Pose2,
}

impl Segment {
    pub fn curvature(&self) -> f64 {
        match self.shape {
            Shape::Straight => 0.0,
            Shape::Arc { radius, angle } => angle.signum() / radius,
        }
    }

    /// Pose `d` metres into the segment.
    pub fn pose_at(&self, d: f64) -> Pose2 {
        let p = self.start;
        let k = self.curvature();
        if k == 0.0 {
            Pose2 { x: p.x + d * p.heading.cos(), y: p.y + d * p.heading.sin(), heading: p.heading }
        } else {
            let h = p.heading + k * d;
            Pose2 { x: p.x + (h.sin() - p.heading.sin()) / k, y: p.y - (h.cos() - p.heading.cos()) / k, heading: h }
        }
    }
}

/// A smooth open path: straights and arcs joined end to end.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    segments: Vec<Segment>,
    length: f64,
}

impl Path {
    pub fn builder(start: Pose2) -> PathBuilder {
        PathBuilder { start, pose: start, s: 0.0, segments: Vec::new() }
    }

    pub fn length(&self) -> f64 {
        self.length
    }

    fn segment_at(&self, s: f64) -> &Segment {
        let i = self.segments.partition_point(|seg| seg.start_s <= s).saturating_sub(1);
        &self.segments[i]
    }

    /// Pose `s` metres along the path (clamped to the path; beyond the end it
    /// carries on straight, so a car overshooting slightly still has a pose).
    pub fn pose_at(&self, s: f64) -> Pose2 {
        if s > self.length {
            let end = self.end();
            let (fx, fy) = end.forward();
            let d = s - self.length;
            return Pose2 { x: end.x + fx * d, y: end.y + fy * d, heading: end.heading };
        }
        let seg = self.segment_at(s.max(0.0));
        seg.pose_at(s.max(0.0) - seg.start_s)
    }

    /// The path `d` metres to the left (negative: right). Arcs have to be wider than that.
    pub fn beside(&self, d: f64) -> Self {
        let first = self.segments.first().map_or_else(Pose2::default, |s| s.start);
        self.segments
            .iter()
            .fold(Self::builder(first.shifted(d)), |path, seg| match seg.shape {
                Shape::Straight => path.straight(seg.length),
                Shape::Arc { radius, angle } => path.arc(radius - d * angle.signum(), angle),
            })
            .build()
    }

    /// The same path from its end to its start.
    pub fn reversed(&self) -> Self {
        let end = self.end();
        let start = Pose2::new(end.x, end.y, end.heading + std::f64::consts::PI);
        self.segments
            .iter()
            .rev()
            .fold(Self::builder(start), |path, seg| match seg.shape {
                Shape::Straight => path.straight(seg.length),
                Shape::Arc { radius, angle } => path.arc(radius, -angle),
            })
            .build()
    }

    /// The place on the path nearest to a point: how far along it is, how far the point is to
    /// the left of it, and how far it is past the path's end or before its start.
    pub fn nearest(&self, x: f64, y: f64) -> (f64, f64, f64) {
        let mut best = (f64::MAX, 0.0, 0.0, 0.0);
        for seg in &self.segments {
            let (dx, dy) = (x - seg.start.x, y - seg.start.y);
            let d = match seg.shape {
                Shape::Straight => {
                    let (fx, fy) = seg.start.forward();
                    dx * fx + dy * fy
                }
                Shape::Arc { radius, angle } => {
                    let (lx, ly) = seg.start.left();
                    let sign = angle.signum();
                    // From the centre, how far round from the start.
                    let (cx, cy) = (dx - lx * radius * sign, dy - ly * radius * sign);
                    let from = (-ly * sign).atan2(-lx * sign);
                    let round = ((cy.atan2(cx) - from) * sign).rem_euclid(TAU);
                    let spare = TAU - angle.abs();
                    // In the part of the circle that isn't there, the closer end counts.
                    if round > angle.abs() + spare / 2.0 { 0.0 } else { round * radius }
                }
            };
            let d = d.clamp(0.0, seg.length);
            let p = seg.pose_at(d);
            let (ex, ey) = (x - p.x, y - p.y);
            let distance = ex.hypot(ey);
            if distance < best.0 {
                let ((fx, fy), (lx, ly)) = (p.forward(), p.left());
                best = (distance, seg.start_s + d, ex * lx + ey * ly, (ex * fx + ey * fy).abs());
            }
        }
        (best.1, best.2, best.3)
    }

    pub fn curvature_at(&self, s: f64) -> f64 {
        if s > self.length {
            return 0.0;
        }
        self.segment_at(s.max(0.0)).curvature()
    }

    #[cfg(test)]
    pub fn start(&self) -> Pose2 {
        self.segments.first().map_or_else(Pose2::default, |s| s.start)
    }

    pub fn end(&self) -> Pose2 {
        self.segments.last().map_or_else(Pose2::default, |s| s.pose_at(s.length))
    }

    /// The tightest radius on the path, `None` if it's straight.
    pub fn min_radius(&self) -> Option<f64> {
        self.segments
            .iter()
            .filter_map(|s| match s.shape {
                Shape::Arc { radius, .. } => Some(radius),
                Shape::Straight => None,
            })
            .reduce(f64::min)
    }

    /// Total signed change of heading from start to end.
    #[cfg(test)]
    pub fn turn_angle(&self) -> f64 {
        self.segments
            .iter()
            .map(|s| match s.shape {
                Shape::Arc { angle, .. } => angle,
                Shape::Straight => 0.0,
            })
            .sum()
    }

    /// Points every `step` metres or so, both ends included.
    pub fn sample(&self, step: f64) -> Vec<(f64, Pose2)> {
        let n = (self.length / step).ceil().max(1.0) as usize;
        (0..=n)
            .map(|i| {
                let s = self.length * i as f64 / n as f64;
                (s, self.pose_at(s))
            })
            .collect()
    }
}

pub struct PathBuilder {
    start: Pose2,
    pose: Pose2,
    s: f64,
    segments: Vec<Segment>,
}

impl PathBuilder {
    fn push(mut self, shape: Shape, length: f64) -> Self {
        if length <= 1e-9 {
            return self;
        }
        let seg = Segment { shape, length, start_s: self.s, start: self.pose };
        self.pose = seg.pose_at(length);
        self.s += length;
        self.segments.push(seg);
        self
    }

    pub fn straight(self, length: f64) -> Self {
        self.push(Shape::Straight, length)
    }

    /// An arc of `radius`, turning by `angle` (positive is left).
    pub fn arc(self, radius: f64, angle: f64) -> Self {
        self.push(Shape::Arc { radius, angle }, radius * angle.abs())
    }

    /// A smooth sideways move (two opposite arcs): `forward` metres ahead and
    /// `shift` metres to the left (negative: right), ending on the same heading.
    pub fn s_curve(self, forward: f64, shift: f64) -> Self {
        if shift.abs() < 1e-9 {
            return self.straight(forward);
        }
        let theta = 2.0 * (shift.abs() / forward).atan();
        let radius = forward / (2.0 * theta.sin());
        let sign = shift.signum();
        self.arc(radius, sign * theta).arc(radius, -sign * theta)
    }

    /// A straight to the point where the heading's line is closest to `(x, y)`.
    pub fn straight_to(self, x: f64, y: f64) -> Self {
        let (fx, fy) = self.pose.forward();
        let d = (x - self.pose.x) * fx + (y - self.pose.y) * fy;
        self.straight(d)
    }

    pub fn build(self) -> Path {
        if self.segments.is_empty() {
            // A zero-length path still needs a pose.
            let seg = Segment { shape: Shape::Straight, length: 0.0, start_s: 0.0, start: self.start };
            return Path { segments: vec![seg], length: 0.0 };
        }
        Path { length: self.s, segments: self.segments }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::FRAC_PI_2;

    use super::*;

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() < eps
    }

    #[test]
    fn arc_geometry() {
        let p = Path::builder(Pose2::new(0.0, 0.0, 0.0)).arc(35.0, FRAC_PI_2).build();
        let end = p.end();
        // A left quarter turn: 35 m east and 35 m north, heading north.
        assert!(close(end.x, 35.0, 1e-9) && close(end.y, 35.0, 1e-9), "{end:?}");
        assert!(close(end.heading, FRAC_PI_2, 1e-12));
        assert!(close(p.length(), 35.0 * FRAC_PI_2, 1e-9));
        assert!(p.curvature_at(1.0) > 0.0);
        assert!(close(p.turn_angle(), FRAC_PI_2, 1e-12));
    }

    #[test]
    fn s_curve_shifts_sideways() {
        let p = Path::builder(Pose2::new(10.0, 5.0, 0.0)).s_curve(60.0, -3.5).straight(10.0).build();
        let end = p.end();
        assert!(close(end.x, 80.0, 1e-9) && close(end.y, 1.5, 1e-9), "{end:?}");
        assert!(close(end.heading, 0.0, 1e-12));
        assert!(p.min_radius().unwrap() > 100.0, "gentle enough for 90 km/h");
    }

    #[test]
    fn pose_beyond_the_end_continues_straight() {
        let p = Path::builder(Pose2::new(0.0, 0.0, FRAC_PI_2)).straight(10.0).build();
        let q = p.pose_at(12.0);
        assert!(close(q.x, 0.0, 1e-9) && close(q.y, 12.0, 1e-9));
        assert!(close(p.pose_at(-3.0).y, 0.0, 1e-9), "clamped at the start");
    }

    #[test]
    fn shifts_and_deltas() {
        let p = Pose2::new(0.0, 0.0, 0.0).shifted(-1.75);
        assert!(close(p.y, -1.75, 1e-12), "right of an eastbound heading is south");
        assert!(close(heading_delta(0.1, TAU - 0.1), -0.2, 1e-12));
    }

    #[test]
    fn the_nearest_place_is_found_on_straights_and_bends() {
        let path = Path::builder(Pose2::new(3.0, -2.0, 0.7)).straight(30.0).arc(12.0, 4.0).arc(20.0, -1.2).build();
        for (s, p) in path.sample(1.3) {
            for side in [-3.0, 0.0, 2.5] {
                let at = p.shifted(side);
                let (s2, side2, beyond) = path.nearest(at.x, at.y);
                assert!(
                    (s - s2).abs() < 1e-6 && (side - side2).abs() < 1e-6 && beyond < 1e-6,
                    "{s} {side}: {s2} {side2}"
                );
            }
        }
        let (s, side, beyond) = path.nearest(3.0 - 5.0 * 0.7f64.cos(), -2.0 - 5.0 * 0.7f64.sin());
        assert!(s == 0.0 && side.abs() < 1e-9 && (beyond - 5.0).abs() < 1e-9);
    }
}
