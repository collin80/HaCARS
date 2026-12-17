//! Cars as solid bodies: what happens when two of them touch.
//!
//! Traffic follows its lanes as if on rails. A touch knocks a car [`Loose`]: from then on it's
//! a rigid body with a place beside its lane, a heading of its own, momentum and spin. Its tyres
//! roll forwards but grip sideways, and whoever drives it steers back to the lane. Once it's
//! there it's on rails again, so traffic that touches nothing drives as if this didn't exist.
//!
//! Contacts are between rectangles seen from above, solved with impulses: momentum is kept, and
//! a hit away from the middle turns a car. Nothing bends or breaks.

use vehicle_sim::dynamics::Ground;

use super::geom::{Pose2, heading_delta};
use super::world::Body;

/// How hard tyres can push sideways, and so how fast a slide ends (m/s²).
const GRIP: f64 = 9.0;
/// How fast they can change how a car turns (rad/s²).
const SPIN_GRIP: f64 = 6.0;
/// How much of the speed of a hit is given back. Cars crumple more than they bounce.
const BOUNCE: f64 = 0.15;
/// Below this speed (m/s) there's no bounce at all, so cars can lean on each other.
const BOUNCE_FROM: f64 = 1.0;
/// Friction between two bodies.
const RUB: f64 = 0.35;
/// The tightest a car can turn (1/m).
const FULL_LOCK: f64 = 0.24;
/// Overlap that's left alone, so that cars at rest stay in touch.
const SLOP: f64 = 0.01;

/// The part of a car's motion that isn't along its lane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loose {
    /// Where it is if its driver steers. Then it isn't bound to any lane, and `side` and `yaw`
    /// only say how it is to the nearest.
    pub free: Option<Pose2>,
    /// Metres left of where it would be on its lane.
    pub side: f64,
    /// Its heading, from the lane's.
    pub yaw: f64,
    /// Speed to its own left (m/s). Its speed forwards is the car's `v`.
    pub slip: f64,
    /// How fast it turns, to the left (rad/s).
    pub spin: f64,
    /// When something last touched it.
    pub touched: f64,
    /// Until when its driver only brakes, after a hit.
    pub shock_until: f64,
    /// Since when it can't go on, and until when it backs up because of that.
    pub stuck_since: Option<f64>,
    pub back_until: f64,
    pub at_wall: bool,
    /// It has left the road, and is on the ground beside it.
    pub open: bool,
    /// No lane is near, so it isn't in any one's way.
    pub away: bool,
    pub ground: Ground,
    /// How much higher it still is than what it's on, after driving off an edge.
    pub drop: f64,
    /// Nobody steers it any more, but it's too far from the road to find back: it brakes, and
    /// then it's put there.
    pub stranded: bool,
}

impl Loose {
    /// Whether others can't expect it to stay in its lane.
    pub fn off_line(&self) -> bool {
        self.side.abs() > 0.5 || self.yaw.abs() > 0.25
    }

    /// Back on the lane, and not about to leave it again.
    pub fn recovered(&self, t: f64) -> bool {
        self.free.is_none()
            && t - self.touched > 0.5
            && self.side.abs() < 0.03
            && self.yaw.abs() < 0.015
            && self.slip.abs() < 0.1
            && t >= self.back_until
    }

    /// The curvature its driver steers, to get back to a lane of curvature `lane`.
    pub fn steering(&self, v: f64, lane: f64) -> f64 {
        let ahead = v.abs().max(5.0);
        let aim = -(self.side / ahead).atan();
        let off = heading_delta(self.yaw, aim);
        let turn = 2.0 * off.clamp(-1.5, 1.5).sin() / ahead;
        // Backing up, the same wheel turns the car the other way.
        let turn = if v < 0.0 { -turn } else { turn };
        (lane + turn).clamp(-FULL_LOCK, FULL_LOCK)
    }

    /// What the tyres do to its slide and spin in `dt`. Returns its new speed forwards.
    fn tyres(&mut self, v: f64, curvature: f64, dt: f64) -> f64 {
        // Too fast for the bend, the front wheels slip and it goes wide.
        let grip = GRIP * self.ground.grip();
        let most = grip * 1.1 / v.abs().max(0.1);
        let turn = (v * curvature).clamp(-most, most);
        self.spin += (turn - self.spin).clamp(-SPIN_GRIP * dt, SPIN_GRIP * dt);
        self.slip -= self.slip.clamp(-grip * dt, grip * dt);
        // It turns under its own momentum, which keeps its direction.
        let (sin, cos) = (self.spin * dt).sin_cos();
        let (v, slip) = (v * cos + self.slip * sin, self.slip * cos - v * sin);
        self.slip = slip;
        v
    }

    /// The same for one whose driver steers: it moves over the map from `at`. Returns where to,
    /// and its new speed.
    pub fn drive(&mut self, at: Pose2, v: f64, curvature: f64, dt: f64) -> (Pose2, f64) {
        let v = self.tyres(v, curvature, dt);
        let heading = heading_delta(0.0, at.heading + self.spin * dt);
        let (sin, cos) = heading.sin_cos();
        let x = at.x + (v * cos - self.slip * sin) * dt;
        let y = at.y + (v * sin + self.slip * cos) * dt;
        (Pose2::new(x, y, heading), v)
    }

    /// Moves it on by `dt` with the wheels turned for `curvature`, at speed `v` forwards, beside
    /// a lane of curvature `lane`. Returns how far that is along the lane, and the new speed.
    pub fn roll(&mut self, v: f64, curvature: f64, lane: f64, dt: f64) -> (f64, f64) {
        let v = self.tyres(v, curvature, dt);
        let slip = self.slip;
        self.yaw += self.spin * dt;
        let (sin, cos) = self.yaw.sin_cos();
        let (along, across) = (v * cos - slip * sin, v * sin + slip * cos);
        self.side += across * dt;
        let ds = along * dt / (1.0 - lane * self.side).max(0.3);
        self.yaw = heading_delta(0.0, self.yaw - lane * ds);
        (ds, v)
    }
}

/// A car as the contacts see it: a rectangle on the move.
#[derive(Clone, Copy, Debug)]
pub struct Solid {
    pub at: Pose2,
    /// Half its length and width.
    pub half: (f64, f64),
    /// Velocity on the map (m/s), and turning speed (rad/s).
    pub velocity: (f64, f64),
    pub spin: f64,
    /// One over its mass, and over its moment of inertia. Zero for what can't be moved.
    pub inv_mass: f64,
    pub inv_inertia: f64,
}

/// Where two rectangles touch.
#[derive(Clone, Copy, Debug)]
pub struct Contact {
    pub point: (f64, f64),
    /// Unit vector from the first to the second.
    pub normal: (f64, f64),
    pub depth: f64,
}

/// Half the length and width of a body, and its mass in kg.
pub fn size(body: Body) -> ((f64, f64), f64) {
    match body {
        Body::Hatchback => ((2.0, 0.88), 1350.0),
        Body::Sedan => ((2.25, 0.88), 1500.0),
        Body::Wagon => ((2.3, 0.88), 1600.0),
        Body::Van => ((2.4, 0.95), 2000.0),
    }
}

fn dot(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.0 + a.1 * b.1
}

fn cross(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

impl Solid {
    pub fn new(body: Body, at: Pose2, forwards: f64, slip: f64, spin: f64) -> Self {
        let (half, mass) = size(body);
        let (f, l) = (at.forward(), at.left());
        let inertia = mass * (half.0 * half.0 + half.1 * half.1) / 3.0;
        Self {
            at,
            half,
            velocity: (f.0 * forwards + l.0 * slip, f.1 * forwards + l.1 * slip),
            spin,
            inv_mass: 1.0 / mass,
            inv_inertia: 1.0 / inertia,
        }
    }

    /// Its speed forwards and to its left.
    pub fn speeds(&self) -> (f64, f64) {
        (dot(self.velocity, self.at.forward()), dot(self.velocity, self.at.left()))
    }

    pub fn corners(&self) -> [(f64, f64); 4] {
        let (f, l) = (self.at.forward(), self.at.left());
        let (a, b) = self.half;
        [(a, b), (a, -b), (-a, -b), (-a, b)]
            .map(|(a, b)| (self.at.x + f.0 * a + l.0 * b, self.at.y + f.1 * a + l.1 * b))
    }

    /// How far it reaches from its middle in direction `n`.
    pub fn reach(&self, n: (f64, f64)) -> f64 {
        self.half.0 * dot(self.at.forward(), n).abs() + self.half.1 * dot(self.at.left(), n).abs()
    }

    fn contains(&self, p: (f64, f64)) -> bool {
        let d = (p.0 - self.at.x, p.1 - self.at.y);
        dot(d, self.at.forward()).abs() <= self.half.0 + 1e-6 && dot(d, self.at.left()).abs() <= self.half.1 + 1e-6
    }

    fn velocity_at(&self, r: (f64, f64)) -> (f64, f64) {
        (self.velocity.0 - self.spin * r.1, self.velocity.1 + self.spin * r.0)
    }

    fn push(&mut self, r: (f64, f64), impulse: (f64, f64)) {
        self.velocity.0 += impulse.0 * self.inv_mass;
        self.velocity.1 += impulse.1 * self.inv_mass;
        self.spin += cross(r, impulse) * self.inv_inertia;
    }
}

/// Whether two rectangles overlap, and how (the axis of least overlap).
pub fn contact(a: &Solid, b: &Solid) -> Option<Contact> {
    let d = (b.at.x - a.at.x, b.at.y - a.at.y);
    let mut best: Option<(f64, (f64, f64))> = None;
    for axis in [a.at.forward(), a.at.left(), b.at.forward(), b.at.left()] {
        let depth = a.reach(axis) + b.reach(axis) - dot(d, axis).abs();
        if depth <= 0.0 {
            return None;
        }
        if best.is_none_or(|(least, _)| depth < least - 1e-6) {
            let sign = if dot(d, axis) < 0.0 { -1.0 } else { 1.0 };
            best = Some((depth, (axis.0 * sign, axis.1 * sign)));
        }
    }
    let (depth, normal) = best?;
    // The middle of the corners that are inside the other one. None are when they form a cross.
    let inside =
        |of: &Solid, other: &Solid| of.corners().into_iter().filter(|&p| other.contains(p)).collect::<Vec<_>>();
    let mut points = inside(a, b);
    points.extend(inside(b, a));
    if points.is_empty() {
        points.push((a.at.x + d.0 / 2.0, a.at.y + d.1 / 2.0));
    }
    let n = points.len() as f64;
    let point = points.iter().fold((0.0, 0.0), |sum, p| (sum.0 + p.0 / n, sum.1 + p.1 / n));
    Some(Contact { point, normal, depth })
}

/// Changes the speeds of two bodies in touch so that they no longer move into each other.
pub fn collide(a: &mut Solid, b: &mut Solid, c: &Contact) {
    let ra = (c.point.0 - a.at.x, c.point.1 - a.at.y);
    let rb = (c.point.0 - b.at.x, c.point.1 - b.at.y);
    let relative = |a: &Solid, b: &Solid| {
        let (va, vb) = (a.velocity_at(ra), b.velocity_at(rb));
        (vb.0 - va.0, vb.1 - va.1)
    };
    let weight = |n: (f64, f64)| {
        a.inv_mass + b.inv_mass + cross(ra, n).powi(2) * a.inv_inertia + cross(rb, n).powi(2) * b.inv_inertia
    };
    let tangent = (-c.normal.1, c.normal.0);
    let (along_n, along_t) = (weight(c.normal), weight(tangent));
    let closing = -dot(relative(a, b), c.normal);
    if closing <= 0.0 {
        return;
    }
    let bounce = if closing > BOUNCE_FROM { BOUNCE } else { 0.0 };
    let hit = closing * (1.0 + bounce) / along_n;
    let push = (c.normal.0 * hit, c.normal.1 * hit);
    a.push(ra, (-push.0, -push.1));
    b.push(rb, push);
    let rub = (-dot(relative(a, b), tangent) / along_t).clamp(-RUB * hit, RUB * hit);
    let drag = (tangent.0 * rub, tangent.1 * rub);
    a.push(ra, (-drag.0, -drag.1));
    b.push(rb, drag);
}

/// How far to move each of two overlapping bodies apart, as vectors.
pub fn part(a: &Solid, b: &Solid, c: &Contact) -> [(f64, f64); 2] {
    let by = (c.depth - SLOP).max(0.0) * 0.5 / (a.inv_mass + b.inv_mass);
    let (da, db) = (-by * a.inv_mass, by * b.inv_mass);
    [(c.normal.0 * da, c.normal.1 * da), (c.normal.0 * db, c.normal.1 * db)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn car(x: f64, y: f64, heading: f64, v: f64) -> Solid {
        Solid::new(Body::Sedan, Pose2::new(x, y, heading), v, 0.0, 0.0)
    }

    fn momentum(a: &Solid, b: &Solid) -> (f64, f64, f64) {
        let part = |s: &Solid| {
            let m = 1.0 / s.inv_mass;
            let p = (s.velocity.0 * m, s.velocity.1 * m);
            (p.0, p.1, cross((s.at.x, s.at.y), p) + s.spin / s.inv_inertia)
        };
        let (a, b) = (part(a), part(b));
        (a.0 + b.0, a.1 + b.1, a.2 + b.2)
    }

    fn energy(s: &Solid) -> f64 {
        (dot(s.velocity, s.velocity) / s.inv_mass + s.spin * s.spin / s.inv_inertia) / 2.0
    }

    #[test]
    fn rectangles_touch_only_when_they_overlap() {
        assert!(contact(&car(0.0, 0.0, 0.0, 0.0), &car(4.6, 0.0, 0.0, 0.0)).is_none());
        assert!(contact(&car(0.0, 0.0, 0.0, 0.0), &car(0.0, 1.9, 0.0, 0.0)).is_none());
        let c = contact(&car(0.0, 0.0, 0.0, 0.0), &car(4.4, 0.0, 0.0, 0.0)).unwrap();
        assert!((c.depth - 0.1).abs() < 1e-9 && (c.normal.0 - 1.0).abs() < 1e-9 && c.point.1.abs() < 1e-9, "{c:?}");
        // Corner to corner they'd overlap as circles, or unturned.
        assert!(contact(&car(0.0, 0.0, 0.0, 0.0), &car(3.6, 2.4, -0.8, 0.0)).is_none());
    }

    #[test]
    fn a_hit_keeps_momentum_and_makes_no_energy() {
        for (b, what) in [
            (car(4.4, 0.0, 0.0, 0.0), "square from behind"),
            (car(4.4, 0.7, 0.1, 3.0), "off centre"),
            (car(3.0, 0.5, std::f64::consts::FRAC_PI_2, 9.0), "from the side"),
            (car(4.4, -0.3, std::f64::consts::PI, 12.0), "head on"),
        ] {
            let (mut a, mut b) = (car(0.0, 0.0, 0.0, 14.0), b);
            let (p0, e0) = (momentum(&a, &b), energy(&a) + energy(&b));
            let c = contact(&a, &b).expect(what);
            collide(&mut a, &mut b, &c);
            let (p1, e1) = (momentum(&a, &b), energy(&a) + energy(&b));
            assert!((p0.0 - p1.0).abs() + (p0.1 - p1.1).abs() + (p0.2 - p1.2).abs() < 1e-3, "{what}: {p0:?} {p1:?}");
            assert!(e1 < e0, "{what}: {e0} J became {e1} J");
        }
    }

    #[test]
    fn who_is_hit_from_behind_is_pushed_on_and_who_is_hit_off_centre_turns() {
        let (mut a, mut b) = (car(0.0, 0.0, 0.0, 10.0), car(4.4, 0.0, 0.0, 0.0));
        let c = contact(&a, &b).unwrap();
        collide(&mut a, &mut b, &c);
        assert!((b.velocity.0 - 5.75).abs() < 0.01 && (a.velocity.0 - 4.25).abs() < 0.01, "{a:?} {b:?}");
        assert!(a.spin.abs() < 1e-9 && b.spin.abs() < 1e-9);

        let (mut a, mut b) = (car(0.0, 0.0, 0.0, 10.0), car(4.4, 1.0, 0.0, 0.0));
        let c = contact(&a, &b).unwrap();
        collide(&mut a, &mut b, &c);
        assert!(b.spin > 0.2, "hit on the right of its tail: {b:?}");
    }

    #[test]
    fn a_loose_car_slides_to_a_halt_and_steers_back() {
        // Knocked sideways while standing.
        let mut l = Loose { slip: 5.0, ..Loose::default() };
        for _ in 0..2000 {
            l.roll(0.0, 0.0, 0.0, 0.001);
        }
        assert!((l.side - 25.0 / (2.0 * GRIP)).abs() < 0.05 && l.slip == 0.0, "{l:?}");
        // Then it drives back, also along a bend and from facing backwards.
        for (yaw, lane) in [(0.0, 0.0), (0.4, 1.0 / 40.0), (3.0, 0.0), (-2.0, -1.0 / 60.0)] {
            let mut l = Loose { side: 2.0, yaw, ..Loose::default() };
            let mut v = 5.0;
            for _ in 0..25_000 {
                let wheel = l.steering(v, lane);
                (_, v) = l.roll(v, wheel, lane, 0.001);
                v += (5.0 - v) * 0.001;
            }
            assert!(l.recovered(1.0), "from {yaw}: {l:?}");
        }
    }
}
