//! The road the car drives on: a closed loop of straights and arcs.
//!
//! Pure 2-D geometry, no Bevy. Coordinates are a top-down map: `x` east, `y`
//! north, heading in radians counter-clockwise from east. Positive curvature
//! is a left turn. The rendering code maps map `y` to world `-z`.
//!
//! M1 has one hand-made loop. M4 replaces it with a generated lane graph.

use std::f64::consts::FRAC_PI_2;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose2 {
    pub x: f64,
    pub y: f64,
    pub heading: f64,
}

impl Pose2 {
    /// Unit vector pointing to the left of the heading.
    pub fn left(&self) -> (f64, f64) {
        (-self.heading.sin(), self.heading.cos())
    }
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
    pub name: &'static str,
    pub shape: Shape,
    pub length: f64,
    pub speed_limit_kph: f64,
    /// Distance along the loop where this segment starts.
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

    /// Centerline pose `d` metres into the segment.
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

/// A smooth move between lane offsets over a stretch of road.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LaneChange {
    pub start_s: f64,
    pub length: f64,
    pub from: f64,
    pub to: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    segments: Vec<Segment>,
    length: f64,
    pub lane_width: f64,
    /// Where the car stops for the traffic light.
    pub stop_line_s: f64,
    pub lane_changes: Vec<LaneChange>,
}

impl Track {
    /// Builds a track from `(name, shape, length, speed limit)` pieces,
    /// starting at `start`. Arc lengths are computed, so the length given for
    /// an arc is ignored.
    pub fn from_pieces(start: Pose2, pieces: &[(&'static str, Shape, f64, f64)]) -> Self {
        let mut segments = Vec::with_capacity(pieces.len());
        let mut pose = start;
        let mut s = 0.0;
        for &(name, shape, len, speed_limit_kph) in pieces {
            let length = match shape {
                Shape::Straight => len,
                Shape::Arc { radius, angle } => radius * angle.abs(),
            };
            let seg = Segment { name, shape, length, speed_limit_kph, start_s: s, start: pose };
            pose = seg.pose_at(length);
            s += length;
            segments.push(seg);
        }
        Self { segments, length: s, lane_width: 3.5, stop_line_s: 0.0, lane_changes: Vec::new() }
    }

    /// The M1 loop: an expressway along the south, city streets on the
    /// other three sides, a traffic light on East Street, and an overtaking
    /// lane change on the expressway. Driven counter-clockwise, in the right lane.
    pub fn demo_loop() -> Self {
        let corner = Shape::Arc { radius: 35.0, angle: FRAC_PI_2 };
        let mut track = Self::from_pieces(
            Pose2 { x: -200.0, y: -105.0, heading: 0.0 },
            &[
                ("Harbor Expressway", Shape::Straight, 400.0, 90.0),
                ("Harbor Ramp", corner, 0.0, 38.0),
                ("East Street", Shape::Straight, 140.0, 50.0),
                ("Fifth Corner", corner, 0.0, 38.0),
                ("Market Avenue", Shape::Straight, 400.0, 60.0),
                ("Market Corner", corner, 0.0, 38.0),
                ("West Street", Shape::Straight, 140.0, 50.0),
                ("Dock Corner", corner, 0.0, 38.0),
            ],
        );
        let half = track.lane_width / 2.0;
        track.stop_line_s = track.segments[2].start_s + 100.0;
        track.lane_changes = vec![
            LaneChange { start_s: 110.0, length: 60.0, from: -half, to: half },
            LaneChange { start_s: 270.0, length: 60.0, from: half, to: -half },
        ];
        track
    }

    pub fn length(&self) -> f64 {
        self.length
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn wrap(&self, s: f64) -> f64 {
        s.rem_euclid(self.length)
    }

    /// Distance driving forward from `from` to `to`, wrapping around the loop.
    pub fn ahead(&self, from: f64, to: f64) -> f64 {
        (to - from).rem_euclid(self.length)
    }

    pub fn segment_index(&self, s: f64) -> usize {
        let s = self.wrap(s);
        self.segments.partition_point(|seg| seg.start_s <= s).saturating_sub(1)
    }

    pub fn segment_at(&self, s: f64) -> &Segment {
        &self.segments[self.segment_index(s)]
    }

    pub fn centerline(&self, s: f64) -> Pose2 {
        let s = self.wrap(s);
        let seg = self.segment_at(s);
        seg.pose_at(s - seg.start_s)
    }

    pub fn curvature(&self, s: f64) -> f64 {
        self.segment_at(s).curvature()
    }

    pub fn speed_limit_kph(&self, s: f64) -> f64 {
        self.segment_at(s).speed_limit_kph
    }

    /// Lane offset from the centerline (positive is left), with its first and
    /// second derivatives with respect to `s`.
    pub fn lane_offset(&self, s: f64) -> (f64, f64, f64) {
        let s = self.wrap(s);
        let mut offset = -self.lane_width / 2.0;
        for lc in &self.lane_changes {
            let u = (s - lc.start_s) / lc.length;
            if u >= 1.0 {
                offset = lc.to;
            } else if u > 0.0 {
                let delta = lc.to - lc.from;
                let value = lc.from + delta * (3.0 * u * u - 2.0 * u * u * u);
                let d1 = delta * (6.0 * u - 6.0 * u * u) / lc.length;
                let d2 = delta * (6.0 - 12.0 * u) / (lc.length * lc.length);
                return (value, d1, d2);
            }
        }
        (offset, 0.0, 0.0)
    }

    /// Where the car is when it's at `s` in its lane.
    pub fn lane_pose(&self, s: f64) -> Pose2 {
        let c = self.centerline(s);
        let (l, dl, _) = self.lane_offset(s);
        let (nx, ny) = c.left();
        Pose2 { x: c.x + nx * l, y: c.y + ny * l, heading: c.heading + dl.atan() }
    }

    /// Curvature of the car's actual path (lane offset and lane changes included).
    pub fn path_curvature(&self, s: f64) -> f64 {
        let k = self.curvature(s);
        let (l, _, d2) = self.lane_offset(s);
        k / (1.0 - k * l) + d2
    }

    /// Metres of lane travelled per metre of centerline at `s`.
    pub fn lane_stretch(&self, s: f64) -> f64 {
        let (l, dl, _) = self.lane_offset(s);
        (1.0 - self.curvature(s) * l) * (1.0 + dl * dl).sqrt()
    }

    /// Distance to the start of the next arc, and its signed angle. `None`
    /// while on an arc.
    pub fn next_arc(&self, s: f64) -> Option<(f64, f64)> {
        let i = self.segment_index(s);
        if let Shape::Arc { .. } = self.segments[i].shape {
            return None;
        }
        (1..=self.segments.len()).find_map(|k| {
            let seg = &self.segments[(i + k) % self.segments.len()];
            match seg.shape {
                Shape::Arc { angle, .. } => Some((self.ahead(s, seg.start_s), angle)),
                Shape::Straight => None,
            }
        })
    }

    /// Centerline points every `step` metres, for building road meshes.
    pub fn sample(&self, step: f64) -> Vec<(f64, Pose2)> {
        let n = (self.length / step).ceil() as usize;
        (0..n)
            .map(|i| {
                let s = i as f64 * self.length / n as f64;
                (s, self.centerline(s))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, eps: f64) -> bool {
        (a - b).abs() < eps
    }

    #[test]
    fn demo_loop_closes() {
        let t = Track::demo_loop();
        let start = t.centerline(0.0);
        let end = t.segments().last().unwrap();
        let end_pose = end.pose_at(end.length);
        assert!(close(start.x, end_pose.x, 1e-6) && close(start.y, end_pose.y, 1e-6), "{end_pose:?}");
        assert!(close(end_pose.heading, std::f64::consts::TAU, 1e-9));
        assert!(close(t.length(), 2.0 * 400.0 + 2.0 * 140.0 + 4.0 * 35.0 * FRAC_PI_2, 1e-6));
    }

    #[test]
    fn corner_geometry() {
        let t = Track::demo_loop();
        let ramp = &t.segments()[1];
        let p = ramp.pose_at(ramp.length);
        // After the first left corner: 35 m east and 35 m north of its start, heading north.
        assert!(close(p.x, 235.0, 1e-6) && close(p.y, -70.0, 1e-6), "{p:?}");
        assert!(close(p.heading, FRAC_PI_2, 1e-9));
        assert!(t.curvature(ramp.start_s + 1.0) > 0.0, "left turn");
    }

    #[test]
    fn segment_lookup_and_wrap() {
        let t = Track::demo_loop();
        assert_eq!(t.segment_at(0.0).name, "Harbor Expressway");
        assert_eq!(t.segment_at(-1.0).name, "Dock Corner");
        assert_eq!(t.segment_at(t.length() + 1.0).name, "Harbor Expressway");
        assert!(close(t.ahead(t.length() - 5.0, 5.0), 10.0, 1e-9));
    }

    #[test]
    fn lanes_and_lane_changes() {
        let t = Track::demo_loop();
        let half = t.lane_width / 2.0;
        assert_eq!(t.lane_offset(50.0).0, -half, "right lane by default");
        assert!(close(t.lane_offset(200.0).0, half, 1e-9), "overtaking lane");
        assert_eq!(t.lane_offset(350.0).0, -half, "back to the right lane");
        let (mid, d1, _) = t.lane_offset(140.0);
        assert!(close(mid, 0.0, 1e-9) && d1 > 0.0);
        // The right lane is to the right of the centerline: south on the expressway.
        assert!(t.lane_pose(50.0).y < t.centerline(50.0).y);
    }

    #[test]
    fn next_arc_ahead() {
        let t = Track::demo_loop();
        let (d, angle) = t.next_arc(390.0).unwrap();
        assert!(close(d, 10.0, 1e-9) && angle > 0.0);
        assert!(t.next_arc(t.segments()[1].start_s + 1.0).is_none());
    }

    #[test]
    fn stop_line_on_east_street() {
        let t = Track::demo_loop();
        assert_eq!(t.segment_at(t.stop_line_s).name, "East Street");
    }
}
