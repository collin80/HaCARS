//! What the ground is made of: grass, asphalt, paving, gravel and fields.
//!
//! The textures are drawn here, once, when the game starts. Each can be repeated without a
//! seam, and has smaller versions of itself for the distance, or the road ahead would flicker.

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::math::Affine2;
use bevy::mesh::UvChannel;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use vehicle_sim::rng::SimRng;

use crate::shine::{Finish, Finishes};

/// The width and height of every texture.
const SIZE: usize = 512;
/// The second texture coordinates of the ground are in units of this many metres, before a
/// material's own scale. A texture 6 m wide is spread over 48 m by them.
pub const WIDER: f32 = 8.0;
/// How rough a wet road is where no water stands.
pub const DAMP: f32 = 0.66;
/// How wide a road's texture is.
const ASPHALT_METRES: f32 = 6.0;

pub type Rgb = [f32; 3];

const GRASS: Rgb = [0.25, 0.43, 0.13];
const ASPHALT: Rgb = [0.115, 0.115, 0.125];
/// Beside the lanes on a viaduct, where nobody drives.
const DECK: Rgb = [0.17, 0.17, 0.18];
const PAVING: Rgb = [0.60, 0.59, 0.56];
const GRAVEL: Rgb = [0.47, 0.43, 0.36];

/// The materials of the ground. Their meshes have texture coordinates in metres.
#[derive(Resource, Clone)]
pub struct Surfaces {
    pub grass: Handle<StandardMaterial>,
    pub asphalt: Handle<StandardMaterial>,
    pub deck: Handle<StandardMaterial>,
    pub paving: Handle<StandardMaterial>,
    pub gravel: Handle<StandardMaterial>,
    pub crops: [Handle<StandardMaterial>; crate::sim::land::CROPS],
}

pub fn draw_surfaces(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut finishes: ResMut<Finishes>,
) {
    let wet = images.add(puddles());
    let dry = images.add(texture(vec![[1.0; 3]; 4], (2, 2), true, false));
    // `bumps`: how rough it is to the touch. `soaks`: water goes into it and doesn't stand on it.
    let mut surface = |picture: Picture, metres: f32, bumps: f32, soaks: bool| {
        let [relief, wet_relief] = [bumps, bumps * 0.3].map(|bumps| images.add(picture.relief(bumps)));
        let puddles = (!soaks).then(|| wet.clone());
        let material = materials.add(StandardMaterial {
            base_color_texture: Some(images.add(picture.into_image())),
            uv_transform: Affine2::from_scale(Vec2::splat(1.0 / metres)),
            perceptual_roughness: 1.0,
            // The same everywhere. It's there because a road that gets its first texture for this
            // when it gets wet needs another shader, and isn't drawn until that's ready.
            metallic_roughness_texture: (!soaks).then(|| dry.clone()),
            metallic_roughness_channel: UvChannel::Uv1,
            // Seen at a low angle, anything that shines is as bright as the sky.
            reflectance: 0.08,
            ..default()
        });
        finishes.note(&material, Finish::Ground { relief, wet_relief, puddles });
        material
    };
    let crops = std::array::from_fn(|i| {
        let (r, g, b) = super::places::COLOURS[i];
        let color = [r, g, b];
        if i == crate::sim::land::GRASS {
            surface(grass(color, 2), 7.0, 1.0, true)
        } else {
            surface(field(color, i as u64), 9.0, 1.2, true)
        }
    });
    commands.insert_resource(Surfaces {
        grass: surface(grass(GRASS, 1), 9.0, 1.0, true),
        asphalt: surface(asphalt(ASPHALT, 3), ASPHALT_METRES, 0.9, false),
        deck: surface(asphalt(DECK, 4), ASPHALT_METRES, 0.9, false),
        paving: surface(paving(PAVING), 3.0, 2.2, false),
        gravel: surface(gravel(GRAVEL), 3.0, 1.6, true),
        crops,
    });
}

/// Random values between -1 and 1 on a grid that repeats, with smooth ways between them.
struct Noise {
    cells: usize,
    values: Vec<f32>,
}

impl Noise {
    fn new(rng: &mut SimRng, cells: usize) -> Self {
        Self { cells, values: (0..cells * cells).map(|_| rng.next_f64() as f32 * 2.0 - 1.0).collect() }
    }

    /// At `x` and `y` from 0 to 1, across the whole texture.
    fn at(&self, x: f32, y: f32) -> f32 {
        let (x, y) = (x * self.cells as f32, y * self.cells as f32);
        let (cx, cy) = (x.floor(), y.floor());
        let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
        let (tx, ty) = (smooth(x - cx), smooth(y - cy));
        let (cx, cy) = (cx as usize, cy as usize);
        let value = |dx: usize, dy: usize| self.values[(cy + dy) % self.cells * self.cells + (cx + dx) % self.cells];
        let top = value(0, 0) + (value(1, 0) - value(0, 0)) * tx;
        let bottom = value(0, 1) + (value(1, 1) - value(0, 1)) * tx;
        top + (bottom - top) * ty
    }
}

/// A texture while it's drawn.
struct Picture(Vec<Rgb>);

impl Picture {
    /// `shade` gives each pixel's color, as how many times brighter than `color` it is.
    fn new(color: Rgb, mut shade: impl FnMut(f32, f32) -> Rgb) -> Self {
        let mut pixels = Vec::with_capacity(SIZE * SIZE);
        for y in 0..SIZE {
            for x in 0..SIZE {
                let by = shade(x as f32 / SIZE as f32, y as f32 / SIZE as f32);
                pixels.push([0, 1, 2].map(|c| color[c] * by[c]));
            }
        }
        Self(pixels)
    }

    /// Tints one pixel. What's beyond an edge comes in on the other side.
    fn tint(&mut self, x: f32, y: f32, by: Rgb) {
        let wrap = |v: f32| (v.floor() as i32).rem_euclid(SIZE as i32) as usize;
        let pixel = &mut self.0[wrap(y) * SIZE + wrap(x)];
        for c in 0..3 {
            pixel[c] *= by[c];
        }
    }

    fn into_image(self) -> Image {
        image(self.0, (SIZE, SIZE), true)
    }

    /// The same as a relief, for a normal map: what's light stands out, as stones, slabs and
    /// blades do.
    fn relief(&self, bumps: f32) -> Image {
        let n = SIZE as i32;
        let wrap = |v: i32| v.rem_euclid(n) as usize;
        let light: Vec<f32> = self.0.iter().map(|p| p.iter().sum()).collect();
        let mean = light.iter().sum::<f32>() / light.len() as f32;
        // Single pixels would only glitter.
        let height = |x: i32, y: i32| {
            let around = [(0, 0, 0.4), (1, 0, 0.15), (-1, 0, 0.15), (0, 1, 0.15), (0, -1, 0.15)];
            around.iter().map(|&(dx, dy, share)| light[wrap(y + dy) * SIZE + wrap(x + dx)] * share).sum::<f32>() / mean
        };
        let normal = |i: usize| {
            let (x, y) = ((i % SIZE) as i32, (i / SIZE) as i32);
            let (dx, dy) = (height(x + 1, y) - height(x - 1, y), height(x, y + 1) - height(x, y - 1));
            let n = Vec3::new(-dx * bumps, -dy * bumps, 1.0).normalize();
            (n * 0.5 + 0.5).to_array()
        };
        texture((0..SIZE * SIZE).map(normal).collect(), (SIZE, SIZE), true, false)
    }
}

/// A texture, with smaller versions of itself for the distance. `repeats`: beyond its edges
/// it begins again.
pub fn image(pixels: Vec<Rgb>, size: (usize, usize), repeats: bool) -> Image {
    texture(pixels, size, repeats, true)
}

/// `colours`: whether that's what the numbers are, or measures of something else.
fn texture(pixels: Vec<Rgb>, (width, height): (usize, usize), repeats: bool, colours: bool) -> Image {
    let gamma = if colours { 2.2 } else { 1.0 };
    let (mut level, mut w, mut h) = (pixels, width, height);
    let mut data = Vec::new();
    let mut levels = 0;
    loop {
        for p in &level {
            data.extend(p.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8));
            data.push(255);
        }
        levels += 1;
        if w == 1 && h == 1 {
            break;
        }
        // Half as large: the mean of every four pixels, as light adds up.
        let (half_w, half_h) = ((w / 2).max(1), (h / 2).max(1));
        let mean = |x: usize, y: usize| {
            let four = [(0, 0), (1, 0), (0, 1), (1, 1)]
                .map(|(dx, dy)| level[(2 * y + dy).min(h - 1) * w + (2 * x + dx).min(w - 1)]);
            [0, 1, 2]
                .map(|c| (four.iter().map(|p| p[c].clamp(0.0, 1.0).powf(gamma)).sum::<f32>() / 4.0).powf(1.0 / gamma))
        };
        level = (0..half_w * half_h).map(|i| mean(i % half_w, i / half_w)).collect();
        (w, h) = (half_w, half_h);
    }
    let extent = Extent3d { width: width as u32, height: height as u32, depth_or_array_layers: 1 };
    let format = if colours { TextureFormat::Rgba8UnormSrgb } else { TextureFormat::Rgba8Unorm };
    let mut image = Image::new_uninit(extent, TextureDimension::D2, format, RenderAssetUsages::RENDER_WORLD);
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    let edge = if repeats { ImageAddressMode::Repeat } else { ImageAddressMode::ClampToEdge };
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: edge,
        address_mode_v: edge,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        anisotropy_clamp: 8,
        ..default()
    });
    image
}

/// Where water stands after rain.
pub struct Puddles([Noise; 3]);

impl Puddles {
    pub fn new() -> Self {
        let mut rng = SimRng::new(12);
        Self([9, 23, 90].map(|cells| Noise::new(&mut rng, cells)))
    }

    /// 0 where there's none and 1 in a puddle, at `x` and `y` from 0 to 1 in the picture.
    fn water(&self, x: f32, y: f32) -> f32 {
        let [wide, narrow, fine] = &self.0;
        let deep = 0.62 * wide.at(x, y) + 0.30 * narrow.at(x, y) + 0.08 * fine.at(x, y);
        let water = ((deep - 0.08) / 0.16).clamp(0.0, 1.0);
        water * water * (3.0 - 2.0 * water)
    }

    /// The same at a place on a road, as its asphalt shows it.
    pub fn under(&self, at: Vec3) -> f32 {
        let repeats = WIDER * ASPHALT_METRES;
        self.water((at.x / repeats).rem_euclid(1.0), (at.z / repeats).rem_euclid(1.0))
    }
}

/// How rough wet ground is, in green as materials want it: smooth where water stands, and
/// still shiny elsewhere.
fn puddles() -> Image {
    let puddles = Puddles::new();
    let roughness = |i: usize| {
        let (x, y) = ((i % SIZE) as f32 / SIZE as f32, (i / SIZE) as f32 / SIZE as f32);
        [1.0, DAMP + (0.05 - DAMP) * puddles.water(x, y), 1.0]
    };
    texture((0..SIZE * SIZE).map(roughness).collect(), (SIZE, SIZE), true, false)
}

/// Blades over darker ground, in patches that are fresher or drier.
fn grass(color: Rgb, seed: u64) -> Picture {
    let mut rng = SimRng::new(seed);
    let (patches, tufts) = (Noise::new(&mut rng, 7), Noise::new(&mut rng, 40));
    let mut picture = Picture::new(color, |x, y| {
        let light = 0.86 + 0.10 * tufts.at(x, y);
        let dry = 0.07 * patches.at(x, y);
        [light + 1.6 * dry, light + 0.3 * dry, light]
    });
    for _ in 0..9000 {
        let mut roll = || rng.next_f64() as f32;
        let (x, y, angle) = (roll() * SIZE as f32, roll() * SIZE as f32, roll() * std::f32::consts::TAU);
        let (long, light, dry) = (4.0 + roll() * 7.0, 0.80 + roll() * 0.55, roll() * 0.12);
        let (sin, cos) = angle.sin_cos();
        for k in 0..long as u32 {
            // Blades are lighter towards their tips.
            let by = 1.0 + (light - 1.0) * (0.4 + 0.6 * k as f32 / long);
            picture.tint(x + cos * k as f32, y + sin * k as f32, [by * (1.0 + dry), by, by * (1.0 - dry)]);
        }
    }
    picture
}

/// Stones of many greys in tar, a little uneven.
fn asphalt(color: Rgb, seed: u64) -> Picture {
    let mut rng = SimRng::new(seed);
    let (stains, grain) = (Noise::new(&mut rng, 6), Noise::new(&mut rng, 170));
    Picture::new(color, |x, y| {
        let stone = match rng.below(14) {
            0 => 0.55 + rng.next_f64() as f32 * 0.5,
            1 | 2 => -0.35,
            _ => 0.0,
        };
        [0.97 + 0.07 * stains.at(x, y) + 0.20 * grain.at(x, y) + stone * 0.8; 3]
    })
}

/// Slabs, four by four, each a little different, with dark joints.
fn paving(color: Rgb) -> Picture {
    let mut rng = SimRng::new(5);
    let slabs: Vec<f32> = (0..16).map(|_| 0.93 + rng.next_f64() as f32 * 0.12).collect();
    let grain = Noise::new(&mut rng, 130);
    Picture::new(color, |x, y| {
        let (x4, y4) = (x * 4.0, y * 4.0);
        let edge = x4.fract().min(1.0 - x4.fract()).min(y4.fract()).min(1.0 - y4.fract());
        let joint = if edge < 0.018 { 0.62 } else { 1.0 };
        [(slabs[y4 as usize * 4 + x4 as usize] + 0.05 * grain.at(x, y)) * joint; 3]
    })
}

fn gravel(color: Rgb) -> Picture {
    let mut rng = SimRng::new(6);
    let (stones, small) = (Noise::new(&mut rng, 90), Noise::new(&mut rng, 190));
    Picture::new(color, |x, y| [0.98 + 0.26 * stones.at(x, y) + 0.2 * small.at(x, y); 3])
}

/// Earth or what grows on it, from far enough away that one can't tell the plants apart.
fn field(color: Rgb, seed: u64) -> Picture {
    let mut rng = SimRng::new(60 + seed);
    let (patches, clumps, fine) = (Noise::new(&mut rng, 6), Noise::new(&mut rng, 50), Noise::new(&mut rng, 180));
    Picture::new(color, |x, y| {
        let light = 0.97 + 0.07 * patches.at(x, y) + 0.12 * clumps.at(x, y) + 0.14 * fine.at(x, y);
        [light, light, light * 0.96]
    })
}

/// Lawns and meadows as far as one can see, lighter here and darker there, so that nobody
/// notices the texture repeating.
pub fn meadow(centre: Vec3, size: f32) -> Mesh {
    const CELLS: u32 = 170;
    let mut rng = SimRng::new(9);
    let (wide, narrow) = (Noise::new(&mut rng, 24), Noise::new(&mut rng, 75));
    let (mut positions, mut colors, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for row in 0..=CELLS {
        for column in 0..=CELLS {
            let (u, v) = (column as f32 / CELLS as f32, row as f32 / CELLS as f32);
            let at = centre + Vec3::new((u - 0.5) * size, 0.0, (v - 0.5) * size);
            positions.push([at.x, at.y, at.z]);
            uvs.push([at.x, at.z]);
            let (light, dry) = (0.90 + 0.13 * wide.at(u, v) + 0.12 * narrow.at(u, v), 0.10 * narrow.at(v, u));
            colors.push([light + dry, light, light - 0.5 * dry, 1.0]);
            if row < CELLS && column < CELLS {
                let i = row * (CELLS + 1) + column;
                let below = i + CELLS + 1;
                indices.extend([i, below, i + 1, i + 1, below, below + 1]);
            }
        }
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    let tangents = vec![[1.0, 0.0, 0.0, -1.0]; positions.len()];
    Mesh::new(
        bevy::render::render_resource::PrimitiveTopology::TriangleList,
        RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD,
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
    .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
    .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
    .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
    .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
    .with_inserted_indices(bevy::mesh::Indices::U32(indices))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mean(picture: &Picture) -> Rgb {
        let n = picture.0.len() as f32;
        [0, 1, 2].map(|c| picture.0.iter().map(|p| p[c].clamp(0.0, 1.0)).sum::<f32>() / n)
    }

    #[test]
    fn the_road_stands_out_from_the_grass() {
        let (road, lawn) = (mean(&asphalt(ASPHALT, 3)), mean(&grass(GRASS, 1)));
        assert!(road.iter().all(|&c| c < 0.14), "dark: {road:?}");
        assert!(lawn[1] > 1.5 * lawn[0] && lawn[1] > 2.5 * lawn[2], "green: {lawn:?}");
        assert!(lawn[1] > 2.5 * road[1]);
    }

    #[test]
    fn a_relief_points_away_from_what_stands_out() {
        // A light stripe down the middle: its left side faces left, its right side right.
        let stripe = Picture::new([1.0; 3], |x, _| [if (x - 0.5).abs() < 0.1 { 1.0 } else { 0.5 }; 3]);
        let data = stripe.relief(1.0).data.unwrap();
        let red = |x: f32| data[(SIZE / 2 * SIZE + (x * SIZE as f32) as usize) * 4];
        assert!(red(0.4) < 100 && red(0.6) > 155, "{} {}", red(0.4), red(0.6));
        assert_eq!((red(0.5), red(0.1)), (128, 128), "flat");
    }

    #[test]
    fn textures_repeat_without_a_seam_and_get_smaller() {
        // The step from the last column to the first is like any other.
        let noise = Noise::new(&mut SimRng::new(1), 6);
        for k in 0..100 {
            let y = k as f32 / 100.0;
            assert!((noise.at(0.9999, y) - noise.at(0.0, y)).abs() < 0.01);
        }
        let image = gravel(GRAVEL).into_image();
        assert_eq!(image.texture_descriptor.mip_level_count, 10);
        let pixels: usize = (0..10).map(|k| (SIZE >> k) * (SIZE >> k)).sum();
        assert_eq!(image.data.unwrap().len(), pixels * 4);
    }
}
