//! Trees. Where they stand is decided in `sim/land.rs`.
//!
//! From afar a tree is a few flat-shaded cones, and all those in a square of the city are one
//! mesh. Near the camera, on High and Ultra, a square's trees are single ones instead, with
//! branches and leaves. There are only a few kinds of those, turned and stretched, so the
//! graphics chip draws them together however many there are.
//!
//! A twig with its leaves is a picture on a flat card. The cards are lit as if they were the
//! surface of the whole crown, or each would be bright or dark by itself.

use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use vehicle_sim::rng::SimRng;

use super::{MeshParts, Scenery, world};
use crate::camera::MainCamera;
use crate::settings::Settings;
use crate::sim::land::Tree;

/// The side of a square whose trees change together.
const SQUARE: f64 = 60.0;
/// How near the camera a square has to come for that, and how far it has to go to change back.
const FINE: (f32, f32) = (190.0, 205.0);
/// How many squares change in one picture, so that none takes long.
const AT_ONCE: usize = 3;
/// How many kinds there are with leaves, and how many with needles.
const KINDS: usize = 5;
/// The radius of the crown that the kinds with leaves are modelled with.
const CROWN: f32 = 1.9;

const BARK: Color = Color::srgb(0.36, 0.25, 0.16);
const NEEDLES: Color = Color::srgb(0.16, 0.36, 0.20);
const LEAVES: Color = Color::srgb(0.32, 0.52, 0.22);
/// The side of the pictures of twigs, in pixels.
const SIDE: usize = 256;

struct Square {
    /// Where its trees are, seen from above: the corners of the smallest rectangle.
    area: Rect,
    trees: Vec<Tree>,
    plain: Entity,
    fine: Vec<Entity>,
}

/// The trees of this city.
#[derive(Resource, Default)]
pub struct Woods(Vec<Square>);

struct Kind {
    wood: Handle<Mesh>,
    leaves: Handle<Mesh>,
}

/// The detailed trees.
#[derive(Resource)]
pub struct Kinds {
    broadleaves: Vec<Kind>,
    conifers: Vec<Kind>,
    bark: Handle<StandardMaterial>,
    leaves: Handle<StandardMaterial>,
    needles: Handle<StandardMaterial>,
}

/// What a tree looks like from afar.
fn plain(tree: &Tree, [wood, needles, leaves]: &mut [MeshParts; 3]) {
    let (base, scale) = (world(tree.at.0, tree.at.1, 0.0), tree.scale);
    let Some(r) = tree.crown else {
        wood.prism(base, 0.22, 0.17, 2.0 * scale, 5);
        needles.prism(base + Vec3::Y * 1.5 * scale, 1.9 * scale, 0.0, 3.6 * scale, 7);
        needles.prism(base + Vec3::Y * 3.4 * scale, 1.4 * scale, 0.0, 3.0 * scale, 7);
        return;
    };
    wood.prism(base, 0.25, 0.18, 2.6 * scale, 5);
    let c = base + Vec3::Y * 2.0 * scale;
    leaves.prism(c, r * 0.55, r, r * 0.55, 7);
    leaves.prism(c + Vec3::Y * r * 0.55, r, r * 0.85, r * 0.6, 7);
    leaves.prism(c + Vec3::Y * r * 1.15, r * 0.85, 0.0, r * 0.75, 7);
}

/// One mesh of parts in several colours.
fn in_colours(parts: impl IntoIterator<Item = (MeshParts, Color)>) -> Mesh {
    let (mut all, mut colours) = (MeshParts::default(), Vec::new());
    for (part, colour) in parts {
        let first = all.positions.len() as u32;
        colours.extend(vec![colour.to_linear().to_f32_array(); part.positions.len()]);
        all.positions.extend(part.positions);
        all.normals.extend(part.normals);
        all.uvs.extend(part.uvs);
        all.indices.extend(part.indices.iter().map(|i| first + i));
    }
    all.build().with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colours)
}

/// Plants the trees as they look from afar.
pub fn plant(
    trees: &[Tree],
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) {
    let mut squares: BTreeMap<(i32, i32), Vec<Tree>> = BTreeMap::new();
    for tree in trees {
        let at = ((tree.at.0 / SQUARE).floor() as i32, (tree.at.1 / SQUARE).floor() as i32);
        squares.entry(at).or_default().push(tree.clone());
    }
    let material = super::flat(materials, Color::WHITE);
    let squares = squares.into_values().map(|trees| {
        let mut parts = <[MeshParts; 3]>::default();
        trees.iter().for_each(|t| plain(t, &mut parts));
        let mesh = meshes.add(in_colours(parts.into_iter().zip([BARK, NEEDLES, LEAVES])));
        let at = |t: &Tree| world(t.at.0, t.at.1, 0.0).xz();
        let area = trees.iter().map(|t| Rect::from_center_size(at(t), Vec2::ZERO)).reduce(|a, b| a.union(b));
        let plain = commands.spawn((Scenery, Mesh3d(mesh), MeshMaterial3d(material.clone()))).id();
        Square { area: area.unwrap_or_default(), trees, plain, fine: Vec::new() }
    });
    let woods = Woods(squares.collect());
    commands.insert_resource(woods);
}

/// Changes the trees near the camera into detailed ones, and those it has left behind back.
pub fn refine(
    mut commands: Commands,
    settings: Res<Settings>,
    kinds: Res<Kinds>,
    camera: Single<&GlobalTransform, With<MainCamera>>,
    woods: Option<ResMut<Woods>>,
    mut visible: Query<&mut Visibility>,
) {
    let Some(mut woods) = woods else { return };
    let eye = camera.translation();
    let mut left = AT_ONCE;
    for square in &mut woods.0 {
        let beside = square.area.min.max(eye.xz()).min(square.area.max.max(square.area.min)) - eye.xz();
        let away = beside.length().hypot((eye.y - 4.0).max(0.0));
        let is_fine = !square.fine.is_empty();
        let fine = settings.quality.detailed() && away < if is_fine { FINE.1 } else { FINE.0 };
        // One that was planted in this picture isn't there yet.
        let Ok(mut plain) = visible.get_mut(square.plain) else { continue };
        if fine == is_fine {
            continue;
        }
        if fine {
            square.fine = square.trees.iter().flat_map(|t| kinds.spawn(t, &mut commands)).collect();
            *plain = Visibility::Hidden;
        } else {
            square.fine.drain(..).for_each(|e| commands.entity(e).despawn());
            *plain = Visibility::Inherited;
        }
        left -= 1;
        if left == 0 {
            return;
        }
    }
}

impl Kinds {
    fn spawn(&self, tree: &Tree, commands: &mut Commands) -> [Entity; 2] {
        // Dice of its own, thrown by place, so that a tree is always the same one.
        let mut dice = SimRng::new(tree.at.0.to_bits().rotate_left(17) ^ tree.at.1.to_bits());
        let (kinds, leaves, wide) = match tree.crown {
            Some(r) => (&self.broadleaves, &self.leaves, r / CROWN),
            None => (&self.conifers, &self.needles, tree.scale),
        };
        let kind = &kinds[dice.below(kinds.len() as u64) as usize];
        let place = Transform::from_translation(world(tree.at.0, tree.at.1, 0.0))
            .with_rotation(Quat::from_rotation_y(dice.next_f64() as f32 * TAU))
            .with_scale(Vec3::new(wide, tree.scale, wide));
        [(&kind.wood, &self.bark), (&kind.leaves, leaves)].map(|(mesh, material)| {
            commands.spawn((Scenery, Mesh3d(mesh.clone()), MeshMaterial3d(material.clone()), place)).id()
        })
    }
}

/// Makes the detailed trees, once.
pub fn grow_kinds(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let mut kinds = |grow: fn(&mut SimRng) -> (MeshParts, Cards), seed: u64| {
        let one = |k: usize| {
            let (wood, leaves) = grow(&mut SimRng::new(seed + k as u64));
            Kind { wood: meshes.add(wood.build()), leaves: meshes.add(leaves.build()) }
        };
        (0..KINDS).map(one).collect::<Vec<_>>()
    };
    let (broadleaves, conifers) = (kinds(broadleaf, 700), kinds(conifer, 800));
    let mut foliage = |picture: Image| {
        materials.add(StandardMaterial {
            base_color_texture: Some(images.add(picture)),
            alpha_mode: AlphaMode::AlphaToCoverage,
            // Both sides of a card are lit like the crown it's part of.
            cull_mode: None,
            double_sided: false,
            perceptual_roughness: 0.9,
            reflectance: 0.25,
            ..default()
        })
    };
    let (leaves, needles) = (foliage(twig_with_leaves()), foliage(twig_with_needles()));
    commands.insert_resource(Kinds { broadleaves, conifers, bark: super::flat(&mut materials, BARK), leaves, needles });
}

/// Flat pieces with a picture on them, each corner with a colour of its own.
#[derive(Default)]
struct Cards {
    parts: MeshParts,
    colours: Vec<[f32; 4]>,
}

impl Cards {
    /// From its stalk at the lower edge, by `right` and `up` to its other corners. `lit` is the
    /// normal at a place.
    fn add(&mut self, foot: Vec3, right: Vec3, up: Vec3, (v0, v1): (f32, f32), look: impl Fn(Vec3) -> (Vec3, Color)) {
        let first = self.parts.positions.len() as u32;
        for (across, along) in [(-0.5, 0.0), (0.5, 0.0), (0.5, 1.0), (-0.5, 1.0)] {
            let at = foot + right * across + up * along;
            let (normal, colour) = look(at);
            self.parts.positions.push(at.into());
            self.parts.normals.push(normal.into());
            self.parts.uvs.push([across + 0.5, 1.0 - (v0 + (v1 - v0) * along)]);
            self.colours.push(colour.to_linear().to_f32_array());
        }
        self.parts.indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
    }

    fn build(self) -> Mesh {
        self.parts.build().with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, self.colours)
    }
}

fn between(dice: &mut SimRng, from: f32, to: f32) -> f32 {
    from + (to - from) * dice.next_f64() as f32
}

fn direction(dice: &mut SimRng) -> Vec3 {
    let (y, a) = (between(dice, -1.0, 1.0), between(dice, 0.0, TAU));
    let r = (1.0 - y * y).sqrt();
    Vec3::new(r * a.cos(), y, r * a.sin())
}

fn shaded(colour: Color, by: f32) -> Color {
    let c = colour.to_linear();
    Color::linear_rgb(c.red * by, c.green * by, c.blue * by)
}

/// A piece of wood from one place to another, round and getting thinner.
fn limb(wood: &mut MeshParts, (from, r0): (Vec3, f32), (to, r1): (Vec3, f32), sides: usize) {
    let turn = Quat::from_rotation_arc(Vec3::Y, (to - from).normalize_or(Vec3::Y));
    let at = |i: usize, (p, r): (Vec3, f32)| {
        let (sin, cos) = (i as f32 / sides as f32 * TAU).sin_cos();
        let out = turn * Vec3::new(cos, 0.0, sin);
        (p + out * r, out)
    };
    for i in 0..sides {
        wood.smooth([at(i, (from, r0)), at(i + 1, (from, r0)), at(i + 1, (to, r1)), at(i, (to, r1))]);
    }
}

/// A trunk through several places, without gaps where it bends.
fn bole(wood: &mut MeshParts, through: &[(Vec3, f32)]) {
    const SIDES: usize = 9;
    let at = |i: usize, (p, r): (Vec3, f32)| {
        let (sin, cos) = (i as f32 / SIDES as f32 * TAU).sin_cos();
        let out = Vec3::new(cos, 0.0, sin);
        (p + out * r, out)
    };
    for pair in through.windows(2) {
        for i in 0..SIDES {
            wood.smooth([at(i, pair[0]), at(i + 1, pair[0]), at(i + 1, pair[1]), at(i, pair[1])]);
        }
    }
}

/// As large as a plain one with a scale of 1 and a crown of `CROWN`.
fn broadleaf(dice: &mut SimRng) -> (MeshParts, Cards) {
    let (mut wood, mut leaves) = (MeshParts::default(), Cards::default());
    let middle = Vec3::new(0.0, 3.75, 0.0);
    let size = Vec3::new(CROWN, 1.85, CROWN);
    // The trunk widens at the ground and leans a little.
    let mut lean = |y: f32| Vec3::new(between(dice, -0.07, 0.07), y, between(dice, -0.07, 0.07));
    let trunk = [(Vec3::ZERO, 0.34), (lean(0.35), 0.23), (lean(1.5), 0.19), (lean(2.6), 0.15), (lean(3.9), 0.07)];
    bole(&mut wood, &trunk);
    // Clumps of leaves round the middle, each on a branch.
    let tint = Vec3::new(between(dice, 0.85, 1.2), between(dice, 0.92, 1.08), between(dice, 0.8, 1.1));
    let green = LEAVES.to_linear();
    let green = Color::linear_rgb(green.red * tint.x, green.green * tint.y, green.blue * tint.z);
    let clumps = 9;
    let mut centres = vec![(middle + Vec3::Y * 0.95, 0.95)];
    for k in 0..clumps {
        // Spread evenly over a ball, and shaken.
        let y = 0.75 - 1.3 * (k as f32 + 0.5) / clumps as f32;
        let a = k as f32 * PI * (3.0 - 5f32.sqrt()) + between(dice, -0.3, 0.3);
        let out = Vec3::new(a.cos() * (1.0 - y * y).sqrt(), y, a.sin() * (1.0 - y * y).sqrt());
        centres.push((middle + out * size * between(dice, 0.50, 0.62), between(dice, 0.72, 0.98)));
    }
    for &(centre, r) in &centres {
        let fork = Vec3::Y * between(dice, 1.9, 2.8);
        let elbow = fork.lerp(centre, 0.5) + Vec3::Y * -0.12;
        limb(&mut wood, (fork, 0.085), (elbow, 0.055), 5);
        limb(&mut wood, (elbow, 0.055), (centre, 0.02), 5);
        for _ in 0..24 {
            let out = direction(dice);
            let at = centre + out * r * between(dice, 0.45, 0.85);
            // Any way round, but rather facing out.
            let facing = (out + direction(dice) * 0.8).normalize_or(Vec3::Y);
            let up = facing.cross(direction(dice)).normalize_or(facing.any_orthonormal_vector());
            let side = between(dice, 0.75, 1.05);
            let bright = between(dice, 0.88, 1.12);
            leaves.add(at - up * side * 0.5, up.cross(facing) * side, up * side, (0.0, 1.0), |p| {
                let from_middle = (p - middle) / size;
                let normal =
                    (from_middle.normalize_or(Vec3::Y) + (p - centre).normalize_or(Vec3::Y) * 0.6 + Vec3::Y * 0.25)
                        .normalize_or(Vec3::Y);
                // Less light gets inside, and below.
                let open = (0.35 + 0.65 * from_middle.length().min(1.1)) * (0.86 + 0.24 * from_middle.y);
                (normal, shaded(green, open * bright * 1.5))
            });
        }
    }
    (wood, leaves)
}

/// As large as a plain one with a scale of 1.
fn conifer(dice: &mut SimRng) -> (MeshParts, Cards) {
    let (mut wood, mut needles) = (MeshParts::default(), Cards::default());
    const TOP: f32 = 6.5;
    bole(&mut wood, &[(Vec3::ZERO, 0.27), (Vec3::Y * 0.4, 0.19), (Vec3::Y * TOP * 0.95, 0.02)]);
    let tint = between(dice, 0.85, 1.2);
    let green = shaded(NEEDLES, tint * 1.75);
    let rings = 15;
    let mut turn = 0.0;
    for ring in 0..rings {
        let t = ring as f32 / (rings - 1) as f32; // 0 at the lowest
        let y = 1.05 + (TOP - 1.35) * t.powf(0.92);
        let reach = 0.22 + 1.75 * (1.0 - t).powf(0.85);
        let branches = 9 - (4.0 * t) as usize;
        turn += between(dice, 0.3, 0.6);
        for k in 0..branches {
            let a = turn + (k as f32 + between(dice, -0.22, 0.22)) / branches as f32 * TAU;
            let out = Vec3::new(a.cos(), 0.0, a.sin());
            let along = Vec3::new(-a.sin(), 0.0, a.cos());
            let length = reach * between(dice, 0.85, 1.1);
            // Low ones hang, those at the top reach up. All bend up at their tips.
            let slope = -0.42 + 0.85 * t + between(dice, -0.08, 0.08);
            let foot = Vec3::Y * (y + between(dice, -0.08, 0.08));
            let knee = foot + (out + Vec3::Y * slope).normalize() * length * 0.55;
            let tip = (out + Vec3::Y * (slope + 0.28)).normalize() * length * 0.45;
            let wide = (length * 0.85).clamp(0.4, 1.15);
            // Two cards that cross along the branch.
            for roll in [0.45f32, -0.45] {
                let across = (along * roll.cos() + Vec3::Y * roll.sin()) * wide;
                let look = |p: Vec3| {
                    let far = (p.x.hypot(p.z) / reach).min(1.0);
                    let normal = (out * 0.75 + Vec3::Y * 0.65 + (p - knee) * 0.3).normalize_or(Vec3::Y);
                    (normal, shaded(green, 0.45 + 0.65 * far))
                };
                needles.add(foot, across, knee - foot, (0.0, 0.55), look);
                needles.add(knee, across, tip, (0.55, 1.0), look);
            }
        }
    }
    // The leader.
    for a in [0.0, PI / 2.0] {
        let across = Vec3::new(f32::cos(a), 0.0, f32::sin(a)) * 0.35;
        needles.add(Vec3::Y * (TOP - 0.85), across, Vec3::Y * 0.95, (0.0, 1.0), |_| (Vec3::Y, green));
    }
    (wood, needles)
}

/// A picture with holes: brightness, and whether there's anything.
struct Cutout(Vec<(f32, f32)>);

impl Cutout {
    fn new() -> Self {
        Self(vec![(0.8, 0.0); SIDE * SIDE])
    }

    /// Paints a leaf from its stalk to its tip, in parts of the picture's side. `shade` says how
    /// bright it is, from where on it one is: across from -1 to 1, and along from 0 to 1.
    fn leaf(&mut self, from: Vec2, to: Vec2, width: f32, shade: impl Fn(f32, f32) -> f32) {
        let axis = to - from;
        let length = axis.length().max(1e-4);
        let side = axis.perp() / length;
        let (low, high) = (from.min(to) - width, from.max(to) + width);
        let pixels = |v: f32| (v * SIDE as f32).clamp(0.0, SIDE as f32 - 1.0) as usize;
        for y in pixels(low.y)..=pixels(high.y) {
            for x in pixels(low.x)..=pixels(high.x) {
                let p = (Vec2::new(x as f32, y as f32) + 0.5) / SIDE as f32 - from;
                let t = p.dot(axis) / (length * length);
                if !(0.0..=1.0).contains(&t) {
                    continue;
                }
                // Widest before the middle, and pointed.
                let half = width * (PI * t.powf(0.8)).sin().max(0.0);
                let across = p.dot(side) / half.max(1e-5);
                if across.abs() <= 1.0 {
                    self.0[y * SIDE + x] = (shade(across, t), 1.0);
                }
            }
        }
    }

    /// With smaller versions for the distance, which mustn't look thinner than this one.
    fn into_image(self) -> Image {
        let covered = |level: &[(f32, f32)], by: f32| {
            level.iter().filter(|p| p.1 * by >= 0.5).count() as f32 / level.len() as f32
        };
        let whole = covered(&self.0, 1.0);
        let (mut level, mut side, mut levels, mut data) = (self.0, SIDE, 0, Vec::new());
        loop {
            // As much more opaque as it takes to cover the same part.
            let more = (0..30).map(|k| 1.0 + 0.1 * k as f32).find(|&by| covered(&level, by) >= whole).unwrap_or(1.0);
            for &(bright, opaque) in &level {
                let grey = (bright.clamp(0.0, 1.0) * 255.0) as u8;
                data.extend([grey, grey, grey, ((opaque * more).min(1.0) * 255.0) as u8]);
            }
            levels += 1;
            if side == 1 {
                break;
            }
            let half = side / 2;
            level = (0..half * half)
                .map(|i| {
                    let (x, y) = (2 * (i % half), 2 * (i / half));
                    let four = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dy)| level[(y + dy) * side + x + dx]);
                    let opaque: f32 = four.iter().map(|p| p.1).sum();
                    // What isn't there has no say in the colour.
                    let bright = four.iter().map(|p| p.0 * (p.1 + 1e-3)).sum::<f32>() / (opaque + 4e-3);
                    (bright, opaque / 4.0)
                })
                .collect();
            side = half;
        }
        let extent = Extent3d { width: SIDE as u32, height: SIDE as u32, depth_or_array_layers: 1 };
        let format = TextureFormat::Rgba8UnormSrgb;
        let mut image = Image::new_uninit(extent, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
        image.data = Some(data);
        image.texture_descriptor.mip_level_count = levels;
        image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
            mag_filter: ImageFilterMode::Linear,
            min_filter: ImageFilterMode::Linear,
            mipmap_filter: ImageFilterMode::Linear,
            ..default()
        });
        image
    }
}

fn twig_with_leaves() -> Image {
    let mut picture = Cutout::new();
    let mut dice = SimRng::new(31);
    let middle = Vec2::splat(0.5);
    for k in 0..64 {
        // The outer ones first, so that the inner ones lie on them.
        let far = 0.36 * (1.0 - k as f32 / 64.0).sqrt();
        let a = k as f32 * 2.4 + between(&mut dice, -0.4, 0.4);
        let from = middle + Vec2::from_angle(a) * far;
        let to = from + Vec2::from_angle(a + between(&mut dice, -0.9, 0.9)) * between(&mut dice, 0.11, 0.15);
        let bright = between(&mut dice, 0.68, 0.95);
        picture.leaf(from, to, between(&mut dice, 0.038, 0.052), |across, _| {
            // A bright rib, and one half turned away from the light.
            bright
                + if across.abs() < 0.12 {
                    0.08
                } else if across > 0.0 {
                    -0.07
                } else {
                    0.0
                }
        });
    }
    picture.into_image()
}

/// A twig from the middle of the lower edge to that of the upper one.
fn twig_with_needles() -> Image {
    let mut picture = Cutout::new();
    let mut dice = SimRng::new(32);
    let mut spray = |from: Vec2, along: Vec2, length: f32, needle: f32| {
        let n = (length / 0.011) as usize;
        for k in 0..n {
            let t = k as f32 / n as f32;
            for side in [-1.0, 1.0] {
                let foot = from + along * length * t;
                let turn = Vec2::from_angle(side * between(&mut dice, 0.6, 1.0));
                let long = needle * (1.0 - 0.5 * t) * between(&mut dice, 0.8, 1.15);
                let bright = between(&mut dice, 0.62, 0.98);
                picture.leaf(foot, foot + turn.rotate(along) * long, 0.0062, |_, _| bright);
            }
        }
        picture.leaf(from, from + along * length, 0.007, |_, _| 0.55);
    };
    let foot = Vec2::new(0.5, 0.995);
    for k in 0..11 {
        let t = k as f32 / 11.0;
        for side in [-1.0f32, 1.0] {
            let from = foot - Vec2::Y * (0.03 + 0.86 * t + if side > 0.0 { 0.035 } else { 0.0 });
            let out = Vec2::from_angle(side * 0.95).rotate(Vec2::NEG_Y);
            spray(from, out, 0.46 * (1.0 - t).powf(0.7) + 0.05, 0.075);
        }
    }
    spray(foot, Vec2::NEG_Y, 0.93, 0.07);
    picture.into_image()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both kinds of model have to be the same size, or trees grow when one comes nearer.
    #[test]
    fn detailed_trees_are_as_large_as_plain_ones() {
        for (crown, grow) in [(Some(CROWN), broadleaf as fn(&mut SimRng) -> _), (None, conifer)] {
            let mut parts = <[MeshParts; 3]>::default();
            plain(&Tree { at: (0.0, 0.0), scale: 1.0, crown }, &mut parts);
            let size = |parts: &MeshParts| {
                let at = || parts.positions.iter().map(|&p| Vec3::from(p));
                let wide = at().map(|p| p.x.hypot(p.z)).fold(0.0, f32::max);
                (wide, at().map(|p| p.y).fold(0.0, f32::max))
            };
            let plain = size(if crown.is_some() { &parts[2] } else { &parts[1] });
            for seed in 0..KINDS as u64 {
                let (wood, leaves) = grow(&mut SimRng::new(seed));
                let fine = size(&leaves.parts);
                assert!((0.85..1.3).contains(&(fine.0 / plain.0)), "{crown:?}: {fine:?}, not {plain:?}");
                assert!((0.85..1.2).contains(&(fine.1 / plain.1)), "{crown:?}: {fine:?}, not {plain:?}");
                assert!(wood.is_sound() && leaves.parts.is_sound());
                assert!(wood.triangles() + leaves.parts.triangles() < 1200);
            }
        }
    }

    #[test]
    fn leaves_dont_thin_out_in_the_distance() {
        for image in [twig_with_leaves(), twig_with_needles()] {
            assert_eq!(image.texture_descriptor.mip_level_count, 9);
            let data = image.data.unwrap();
            let covered = |from: usize, side: usize| {
                let alphas = data[from..from + side * side * 4].iter().skip(3).step_by(4);
                alphas.filter(|&&a| a >= 127).count() as f32 / (side * side) as f32
            };
            let whole = covered(0, SIDE);
            assert!((0.25..0.8).contains(&whole), "{whole}");
            let mut from = 0;
            for side in [256, 128, 64, 32, 16] {
                let part = covered(from, side);
                assert!((part - whole).abs() < 0.15, "{side}: {part} of {whole}");
                from += side * side * 4;
            }
        }
    }
}
