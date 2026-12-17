//! Billboards beside the expressways and on the walls of buildings. What they say is in
//! `billboards.ron`.
//!
//! They're put up after the buildings, wherever there's room, so they change nothing else
//! about a city. Only trees right in front of one are left out.

use bevy_egui::egui::epaint::text::{FontDefinitions, FontId, Fonts, TextOptions};
use bevy_egui::egui::{Color32, ColorImage};
use serde::Deserialize;

use super::surfaces::{Rgb, image};
use super::*;

/// The size of the pictures, and of the units in the file.
const PIXELS: (usize, usize) = (1152, 384);
const UNITS: (f32, f32) = (300.0, 100.0);
const SCALE: f32 = PIXELS.0 as f32 / UNITS.0;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ad {
    background: String,
    items: Vec<Item>,
}

/// See `billboards.ron`.
#[derive(Deserialize)]
enum Item {
    Text { at: (f32, f32), size: f32, color: String, text: String },
    Box { from: (f32, f32), to: (f32, f32), color: String },
    Oval { at: (f32, f32), size: (f32, f32), color: String },
    Shape { points: Vec<(f32, f32)>, color: String },
    Line { points: Vec<(f32, f32)>, width: f32, color: String },
}

fn ads() -> Vec<Ad> {
    ron::from_str(include_str!("billboards.ron")).unwrap_or_else(|e| panic!("billboards.ron: {e}"))
}

/// "FF8000".
fn parse_color(text: &str) -> Option<Rgb> {
    let value = u32::from_str_radix(text, 16).ok().filter(|_| text.len() == 6)?;
    Some([16, 8, 0].map(|shift| (value >> shift & 0xFF) as f32 / 255.0))
}

/// Something that's obviously wrong, if the file has a typo in it.
fn color(text: &str) -> Rgb {
    parse_color(text).unwrap_or([1.0, 0.0, 1.0])
}

/// A picture while it's painted. Everything here is in pixels.
struct Canvas {
    pixels: Vec<Rgb>,
}

impl Canvas {
    fn blend(&mut self, (x, y): (usize, usize), color: Rgb, part: f32) {
        let pixel = &mut self.pixels[y * PIXELS.0 + x];
        for c in 0..3 {
            pixel[c] += (color[c] - pixel[c]) * part;
        }
    }

    /// Fills what's `inside`, looking only between two corners, with smooth edges.
    fn fill(&mut self, from: Vec2, to: Vec2, color: Rgb, inside: impl Fn(Vec2) -> bool) {
        let range = |a: f32, b: f32, most: usize| a.max(0.0) as usize..(b.max(0.0).ceil() as usize).min(most);
        for y in range(from.y, to.y, PIXELS.1) {
            for x in range(from.x, to.x, PIXELS.0) {
                let parts = [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)];
                let hit = parts.iter().filter(|(dx, dy)| inside(Vec2::new(x as f32 + dx, y as f32 + dy))).count();
                self.blend((x, y), color, hit as f32 / 4.0);
            }
        }
    }

    fn paint(&mut self, item: &Item, letters: &mut Letters) {
        let px = |(x, y): (f32, f32)| Vec2::new(x, y) * SCALE;
        let corners = |points: &[Vec2], margin: f32| {
            let least = points.iter().copied().fold(Vec2::INFINITY, Vec2::min);
            let most = points.iter().copied().fold(Vec2::NEG_INFINITY, Vec2::max);
            (least - margin, most + margin)
        };
        match item {
            Item::Box { from, to, color: c } => {
                let (from, to) = (px(*from), px(*to));
                self.fill(from, to, color(c), |p| p.cmpge(from).all() && p.cmple(to).all());
            }
            Item::Oval { at, size, color: c } => {
                let (at, half) = (px(*at), px(*size) / 2.0);
                self.fill(at - half, at + half, color(c), |p| ((p - at) / half).length_squared() <= 1.0);
            }
            Item::Shape { points, color: c } => {
                let points: Vec<Vec2> = points.iter().copied().map(px).collect();
                let (from, to) = corners(&points, 0.0);
                self.fill(from, to, color(c), |p| {
                    // An odd number of edges to the right of it.
                    let edges = points.iter().zip(points.iter().cycle().skip(1));
                    let crossed = edges.filter(|(a, b)| {
                        (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x)
                    });
                    crossed.count() % 2 == 1
                });
            }
            Item::Line { points, width, color: c } => {
                let points: Vec<Vec2> = points.iter().copied().map(px).collect();
                let half = width * SCALE / 2.0;
                let (from, to) = corners(&points, half);
                self.fill(from, to, color(c), |p| {
                    points.windows(2).any(|ends| {
                        let along = ends[1] - ends[0];
                        let t = ((p - ends[0]).dot(along) / along.length_squared().max(1e-6)).clamp(0.0, 1.0);
                        p.distance_squared(ends[0] + along * t) <= half * half
                    })
                });
            }
            Item::Text { at, size, color: c, text } => {
                let color = color(c);
                let (middle, ink) = (px(*at), letters.write(text, size * SCALE));
                let corner = (middle - Vec2::new(ink.width as f32, ink.height() as f32) / 2.0).round();
                for (i, &part) in ink.parts.iter().enumerate().filter(|(_, part)| **part > 0.0) {
                    let at = corner + Vec2::new((i % ink.width) as f32, (i / ink.width) as f32);
                    if at.cmpge(Vec2::ZERO).all() && at.x < PIXELS.0 as f32 && at.y < PIXELS.1 as f32 {
                        self.blend((at.x as usize, at.y as usize), color, part);
                    }
                }
            }
        }
    }
}

/// A line of text, as how much of each pixel it covers.
struct Ink {
    width: usize,
    parts: Vec<f32>,
}

impl Ink {
    fn height(&self) -> usize {
        self.parts.len() / self.width
    }
}

/// The font of the windows, made bolder: it's a light one, and signs are read from afar.
struct Letters(Fonts);

impl Letters {
    fn new() -> Self {
        Self(Fonts::new(TextOptions { max_texture_side: 4096, ..default() }, FontDefinitions::default()))
    }

    fn write(&mut self, text: &str, size: f32) -> Ink {
        let mut fonts = self.0.with_pixels_per_point(1.0);
        let galley = fonts.layout_no_wrap(text.into(), FontId::proportional(size), Color32::WHITE);
        let atlas: ColorImage = fonts.image();
        let bold = size * 0.032;
        let margin = bold.ceil() as usize + 1;
        let width = galley.rect.width().ceil() as usize + 2 * margin;
        let height = galley.rect.height().ceil() as usize + 2 * margin;
        let mut thin = vec![0.0f32; width * height];
        for row in &galley.rows {
            for glyph in &row.glyphs {
                let uv = glyph.uv_rect;
                let at = row.pos + glyph.pos.to_vec2() + uv.offset;
                let (left, top) = (at.x.round() as i32 + margin as i32, at.y.round() as i32 + margin as i32);
                for y in uv.min[1]..uv.max[1] {
                    for x in uv.min[0]..uv.max[0] {
                        let (px, py) = (left + i32::from(x - uv.min[0]), top + i32::from(y - uv.min[1]));
                        if (0..width as i32).contains(&px) && (0..height as i32).contains(&py) {
                            let part = f32::from(atlas.pixels[usize::from(y) * atlas.size[0] + usize::from(x)].a());
                            let pixel = &mut thin[py as usize * width + px as usize];
                            *pixel = pixel.max(part / 255.0);
                        }
                    }
                }
            }
        }
        // Every bit of ink spreads out to a small disc.
        let reach = bold.ceil() as i32;
        let mut disc = Vec::new();
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let part = (bold + 0.5 - (dx as f32).hypot(dy as f32)).clamp(0.0, 1.0);
                if part > 0.0 {
                    disc.push((dy as isize * width as isize + dx as isize, part));
                }
            }
        }
        let mut parts = vec![0.0f32; thin.len()];
        for (i, &ink) in thin.iter().enumerate().filter(|(_, ink)| **ink > 0.0) {
            for &(step, part) in &disc {
                if let Some(pixel) = i.checked_add_signed(step).and_then(|k| parts.get_mut(k)) {
                    *pixel = pixel.max(ink * part);
                }
            }
        }
        Ink { width, parts }
    }
}

/// The painted signs: one material for the daylight, and one for when their lamps are on.
#[derive(Resource)]
pub struct Billboards(Vec<[Handle<StandardMaterial>; 2]>);

pub fn paint_billboards(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut letters = Letters::new();
    let painted = ads().into_iter().map(|ad| {
        let mut canvas = Canvas { pixels: vec![color(&ad.background); PIXELS.0 * PIXELS.1] };
        for item in &ad.items {
            canvas.paint(item, &mut letters);
        }
        let picture = images.add(image(canvas.pixels, PIXELS, false));
        let day = StandardMaterial {
            // The sun stands overhead, so upright things get little of it. Signs are to be read.
            base_color: Color::linear_rgb(2.1, 2.1, 2.1),
            base_color_texture: Some(picture.clone()),
            perceptual_roughness: 0.9,
            reflectance: 0.1,
            ..default()
        };
        let dark = StandardMaterial {
            base_color: Color::srgb(0.86, 0.84, 0.78),
            base_color_texture: Some(picture),
            unlit: true,
            ..default()
        };
        [materials.add(day), materials.add(dark)]
    });
    commands.insert_resource(Billboards(painted.collect()));
}

/// What has been built: the middle of its footprint on the map, its size, and whether it has
/// plain walls to hang something on.
#[derive(Clone, Copy, Debug)]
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
    fn between(&self, from: (f64, f64), to: (f64, f64)) -> bool {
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

fn free(built: &[Built], x: f64, y: f64, margin: f64) -> bool {
    built.iter().all(|b| b.distance(x, y) > margin)
}

/// A sign on a post beside an expressway.
#[derive(Debug)]
struct Roadside {
    /// The foot of the post.
    post: Pose2,
    /// The middle of the sign, with the heading of the traffic that it's for.
    middle: Pose2,
    /// The height of its lower edge.
    bottom: f64,
}

/// A sign on a wall: the middle of it, and where the wall looks, on the map.
#[derive(Debug)]
struct OnWall {
    at: (f64, f64),
    normal: (f64, f64),
    middle: f64,
    width: f64,
}

const WIDTH: f64 = 13.0;
/// From the middle of the outer lane to the near edge of the sign, and to the post.
const EDGE: f64 = 6.7;
const POST: f64 = 8.7;
const BOTTOM: f64 = 5.0;
const DEPTH: f32 = 1.2;
/// How far they're apart, at least, on both sides of the road together.
const APART: f64 = 130.0;
/// How far a sign is turned towards the road.
const TURNED: f32 = 0.14;
const MOST_WALLS: usize = 9;

/// Where the signs of a city are.
pub struct Sites {
    roadside: Vec<Roadside>,
    walls: Vec<OnWall>,
}

impl Sites {
    pub fn new(net: &RoadNetwork, index: &RoadIndex, built: &[Built]) -> Self {
        let roadside = Self::beside_the_expressways(net, index, built);
        let walls = Self::on_walls(net, index, built, &roadside);
        Self { roadside, walls }
    }

    fn beside_the_expressways(net: &RoadNetwork, index: &RoadIndex, built: &[Built]) -> Vec<Roadside> {
        let mut signs: Vec<Roadside> = Vec::new();
        let ramps = places::Ramps::new(net);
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
                let (post, middle) = (p.shifted(-POST), p.shifted(-EDGE - WIDTH / 2.0));
                let apart =
                    signs.iter().map(|other| &other.middle).all(|o| (o.x - middle.x).hypot(o.y - middle.y) > APART);
                // From edge to edge. The traffic on streets below a viaduct fits under it.
                let mut across = (0..=6).map(|k| p.shifted(-EDGE - WIDTH * f64::from(k) / 6.0));
                let room = across.all(|q| {
                    let over_a_road = if high > 4.0 {
                        places::under_a_deck(net, &ramps, q.x, q.y) || places::at_interchange(net, q.x, q.y)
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

    fn on_walls(net: &RoadNetwork, index: &RoadIndex, built: &[Built], roadside: &[Roadside]) -> Vec<OnWall> {
        let mut dice = SimRng::new(0xAD5 ^ net.grid.0.to_bits() ^ net.grid.3.to_bits().rotate_left(9));
        // Where drivers are, where they look, and how much that counts: missions begin on the
        // avenue, and most traffic is there and on expressways.
        let weight = |lane: &Lane| match net.roads[lane.road].kind {
            RoadKind::Avenue => 4.0,
            RoadKind::Expressway => 2.0,
            _ => 1.0,
        };
        let drivers: Vec<(Pose2, f64)> = net
            .lanes
            .iter()
            .filter(|lane| !lane.is_connector())
            .flat_map(|lane| lane.path.sample(10.0).into_iter().map(move |(_, p)| (p, weight(lane))))
            .collect();
        let mut found: Vec<(f64, OnWall)> = Vec::new();
        for (i, b) in built.iter().enumerate().filter(|(_, b)| b.plain) {
            for normal in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                let luck = dice.next_f64();
                let (out, long) = if normal.0 != 0.0 { b.size } else { (b.size.1, b.size.0) };
                let width = (long - 1.6).min(WIDTH);
                let high = width * f64::from(UNITS.1 / UNITS.0);
                let middle = (b.height - 1.0 - high / 2.0).min(9.0 + 3.0 * luck);
                if width < 7.5 || middle - high / 2.0 < 4.5 {
                    continue;
                }
                let at = (b.at.0 + normal.0 * out / 2.0, b.at.1 + normal.1 * out / 2.0);
                let ends = [-0.5, 0.5].map(|k| (at.0 - normal.1 * width * k, at.1 + normal.0 * width * k));
                let sees = |(p, _): &&(Pose2, f64)| {
                    let (dx, dy) = (at.0 - p.x, at.1 - p.y);
                    let (far, (fx, fy)) = (dx.hypot(dy), p.forward());
                    (18.0..90.0).contains(&far)
                        && (dx * fx + dy * fy) > 0.88 * far
                        && -(dx * normal.0 + dy * normal.1) > 0.55 * far
                        && ends
                            .iter()
                            .all(|&end| !built.iter().enumerate().any(|(j, o)| j != i && o.between((p.x, p.y), end)))
                };
                let seen: f64 = drivers.iter().filter(sees).map(|(_, weight)| weight).sum();
                if seen >= 3.0 && index.clearance(at.0 + normal.0, at.1 + normal.1) > 0.0 {
                    found.push((seen + 3.0 * luck, OnWall { at, normal, middle, width }));
                }
            }
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut walls: Vec<OnWall> = Vec::new();
        for (_, wall) in found {
            let near = |x: f64, y: f64, by: f64| (wall.at.0 - x).hypot(wall.at.1 - y) < by;
            if walls.len() < MOST_WALLS
                && !walls.iter().any(|w| near(w.at.0, w.at.1, 60.0))
                && !roadside.iter().any(|r| near(r.middle.x, r.middle.y, 30.0))
            {
                walls.push(wall);
            }
        }
        walls
    }

    /// Whether a tree here would hide one of the signs from those who it's for.
    pub fn hidden_by(&self, x: f64, y: f64) -> bool {
        self.roadside.iter().any(|sign| {
            let (fx, fy) = sign.middle.forward();
            let (dx, dy) = (x - sign.middle.x, y - sign.middle.y);
            let (before, aside) = (-(dx * fx + dy * fy), (dx * fy - dy * fx).abs());
            (-4.0..45.0).contains(&before) && aside < WIDTH / 2.0 + 2.5
        })
    }

    pub fn spawn(
        &self,
        net: &RoadNetwork,
        commands: &mut Commands,
        meshes: &mut Assets<Mesh>,
        materials: &mut Assets<StandardMaterial>,
        billboards: &Billboards,
    ) {
        // Shuffled, then dealt out in turn. The backs come last, as they matter least.
        let mut dice = SimRng::new(0xAD ^ net.grid.0.to_bits().rotate_left(7) ^ net.grid.2.to_bits());
        let mut deck: Vec<usize> = (0..billboards.0.len()).collect();
        for k in (1..deck.len()).rev() {
            deck.swap(k, dice.below(k as u64 + 1) as usize);
        }
        let Some(_) = deck.first() else { return };
        let mut faces: Vec<(Vec3, Vec3, f32)> = Vec::new();
        let mut backs = Vec::new();
        let (mut steel, mut frames, mut lamps) = (MeshParts::default(), MeshParts::default(), MeshParts::default());
        let mut hang = |at: Vec3, normal: Vec3, width: f32, depth: f32| {
            let high = width * UNITS.1 / UNITS.0;
            let yaw = normal.x.atan2(normal.z);
            let size = Vec3::new(width + 0.4, high + 0.4, depth);
            frames.cuboid(at - Vec3::Y * size.y / 2.0, size, yaw);
        };
        let mut light = |at: Vec3, normal: Vec3, width: f32| {
            // Lamps on arms, below the sign.
            let (u, yaw) = (Vec3::Y.cross(normal), normal.x.atan2(normal.z));
            let below = at - Vec3::Y * (width * UNITS.1 / UNITS.0 / 2.0 + 0.25);
            for k in [-0.36, -0.12, 0.12, 0.36] {
                let arm = below + u * (width * k);
                steel.cuboid(arm + normal * 0.6, Vec3::new(0.07, 0.07, 1.2), yaw);
                steel.cuboid(arm + normal * 1.2, Vec3::new(0.55, 0.16, 0.24), yaw);
                lamps.cuboid(arm + normal * 1.2 + Vec3::Y * 0.16, Vec3::new(0.45, 0.03, 0.18), yaw);
            }
        };
        for sign in &self.roadside {
            let high = WIDTH as f32 * UNITS.1 / UNITS.0;
            let at = world(sign.middle.x, sign.middle.y, sign.bottom as f32 + high / 2.0);
            let (fx, fy) = sign.middle.forward();
            let to_driver = Vec3::new(-fx as f32, 0.0, fy as f32);
            // To the left of the traffic is the road.
            let normal = Quat::from_rotation_y(-TURNED) * to_driver;
            hang(at, normal, WIDTH as f32, DEPTH);
            light(at + normal * (DEPTH / 2.0), normal, WIDTH as f32);
            light(at - normal * (DEPTH / 2.0), -normal, WIDTH as f32);
            faces.push((at + normal * (DEPTH / 2.0 + 0.03), normal, WIDTH as f32));
            backs.push((at - normal * (DEPTH / 2.0 + 0.03), -normal, WIDTH as f32));
        }
        for wall in &self.walls {
            let normal = world(wall.normal.0, wall.normal.1, 0.0);
            let at = world(wall.at.0, wall.at.1, wall.middle as f32);
            hang(at + normal * 0.15, normal, wall.width as f32, 0.3);
            light(at + normal * 0.3, normal, wall.width as f32);
            faces.push((at + normal * 0.33, normal, wall.width as f32));
        }
        for sign in &self.roadside {
            steel.prism(world(sign.post.x, sign.post.y, 0.0), 0.42, 0.36, sign.bottom as f32, 10);
            // A plinth, so that it doesn't just stick in the grass.
            steel.prism(world(sign.post.x, sign.post.y, 0.0), 0.9, 0.9, 0.35, 10);
        }
        faces.append(&mut backs);

        let mut by_ad: Vec<[MeshParts; 2]> = billboards.0.iter().map(|_| Default::default()).collect();
        for (&ad, (at, normal, width)) in deck.iter().cycle().zip(faces) {
            let high = width * UNITS.1 / UNITS.0;
            by_ad[ad][0].picture(at, normal, width, high);
            by_ad[ad][1].picture(at + normal * 0.02, normal, width, high);
        }
        for ([day, dark], [daylight, lit]) in by_ad.into_iter().zip(&billboards.0) {
            if day.is_empty() {
                continue;
            }
            spawn_parts(commands, meshes, daylight.clone(), day, false);
            commands.spawn((
                AfterDark,
                Visibility::Hidden,
                Mesh3d(meshes.add(dark.build())),
                MeshMaterial3d(lit.clone()),
                bevy::light::NotShadowCaster,
            ));
        }
        spawn_parts(commands, meshes, flat(materials, Color::srgb(0.30, 0.32, 0.34)), steel, true);
        spawn_parts(commands, meshes, flat(materials, Color::srgb(0.20, 0.21, 0.23)), frames, true);
        if !lamps.is_empty() {
            commands.spawn((
                AfterDark,
                Visibility::Hidden,
                Mesh3d(meshes.add(lamps.build())),
                MeshMaterial3d(glow(materials, Color::srgb(1.0, 0.95, 0.82))),
                bevy::light::NotShadowCaster,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::cities::City;

    #[test]
    fn everything_in_the_file_can_be_painted() {
        let mut letters = Letters::new();
        assert!(!ads().is_empty());
        for ad in ads() {
            assert!(parse_color(&ad.background).is_some(), "background {:?}", ad.background);
            for item in &ad.items {
                let (Item::Text { color, .. }
                | Item::Box { color, .. }
                | Item::Oval { color, .. }
                | Item::Shape { color, .. }
                | Item::Line { color, .. }) = item;
                assert!(parse_color(color).is_some(), "color {color:?}");
                let Item::Text { at, size, text, .. } = item else { continue };
                assert!(letters.0.has_glyphs(&FontId::proportional(*size), text), "the font can't write {text:?}");
                let half = letters.write(text, size * SCALE).width as f32 / SCALE / 2.0;
                assert!(at.0 - half > 2.0 && at.0 + half < UNITS.0 - 2.0, "{text:?} is {} wide", half * 2.0);
            }
        }
    }

    #[test]
    fn letters_have_ink() {
        let ink = Letters::new().write("CAN", 100.0);
        let covered = ink.parts.iter().sum::<f32>() / ink.parts.len() as f32;
        assert!((0.1..0.6).contains(&covered), "{covered}");
        assert!(ink.width > 100 && ink.height() > 90);
    }

    #[test]
    fn buildings_hide_what_is_behind_them() {
        let b = Built { at: (10.0, 0.0), size: (4.0, 6.0), height: 9.0, plain: true };
        assert!(b.between((0.0, 0.0), (20.0, 0.0)) && b.between((0.0, -5.0), (20.0, 5.0)));
        assert!(!b.between((0.0, 0.0), (7.0, 0.0)) && !b.between((0.0, 4.0), (20.0, 4.0)));
        assert!(!b.between((0.0, 0.0), (20.0, 20.0)));
    }

    #[test]
    fn signs_stand_where_there_is_room() {
        for kind in CityType::ALL {
            for number in 1..=6 {
                let net = RoadNetwork::new(City::new(kind, number));
                let index = RoadIndex::new(&net);
                let (city, _) = fill_city(&net, &index);
                let sites = Sites::new(&net, &index, &city.built);
                let what = format!("{kind:?} {number}: {} and {}", sites.roadside.len(), sites.walls.len());
                assert!(sites.roadside.len() >= 3, "{what}");
                if matches!(kind, CityType::Harbor | CityType::Crossing) {
                    assert!(sites.walls.len() >= 4, "{what}");
                }
                for sign in &sites.roadside {
                    assert!(index.clearance(sign.post.x, sign.post.y) > 0.0, "{what}: a post on a road");
                    assert!(free(&city.built, sign.middle.x, sign.middle.y, 2.0), "{what}");
                }
            }
        }
    }
}
