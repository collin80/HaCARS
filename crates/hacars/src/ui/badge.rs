//! The badge on the title screen: the round part of a square picture.

use bevy::asset::RenderAssetUsages;
use bevy::image::{ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use bevy::render::render_resource::TextureFormat;
use bevy_egui::egui::{self, Color32, LayerId, Mesh, Pos2, Stroke, TextureId, pos2};
use bevy_egui::{EguiTextureHandle, EguiUserTextures};

pub(super) const FILE: &str = "images/BecauseWeCAN.jpeg";
/// How much of the picture's width the badge's radius takes. Its centre is the picture's.
const RADIUS: f32 = 0.432;
/// The colour of the badge's rim, which hides the cut edge.
const RIM: Color32 = Color32::from_rgb(120, 126, 130);

#[derive(Resource)]
pub struct Badge {
    file: Handle<Image>,
    /// What egui draws, once the file has been read.
    ready: Option<TextureId>,
}

pub fn load(mut commands: Commands, server: Res<AssetServer>) {
    commands.insert_resource(Badge { file: server.load(FILE), ready: None });
}

/// Makes the picture ready for egui as soon as it has been read.
pub fn prepare(mut badge: ResMut<Badge>, mut images: ResMut<Assets<Image>>, mut textures: ResMut<EguiUserTextures>) {
    if badge.ready.is_some() {
        return;
    }
    let Some(image) = images.get(&badge.file) else { return };
    let small = with_smaller_copies(image).unwrap_or_else(|| image.clone());
    badge.ready = Some(textures.add_image(EguiTextureHandle::Strong(images.add(small))));
    badge.file = Handle::default(); // the original isn't needed any more
}

/// The picture with copies of half its size, a quarter and so on (mipmaps). It's several
/// times larger than it's shown, and would flicker and look rough without them.
pub(super) fn with_smaller_copies(image: &Image) -> Option<Image> {
    let format = image.texture_descriptor.format;
    if !matches!(format, TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm) {
        return None;
    }
    let mut level = image.data.clone()?;
    let (mut w, mut h) = (image.width() as usize, image.height() as usize);
    let mut all = level.clone();
    let mut levels = 1;
    while w > 1 && h > 1 {
        let (half_w, half_h) = (w / 2, h / 2);
        let mut half = Vec::with_capacity(half_w * half_h * 4);
        for y in 0..half_h {
            for x in 0..half_w {
                let at = (2 * y * w + 2 * x) * 4;
                for c in at..at + 4 {
                    let sum = [c, c + 4, c + w * 4, c + w * 4 + 4].map(|i| u16::from(level[i])).iter().sum::<u16>();
                    half.push((sum / 4) as u8);
                }
            }
        }
        all.extend(&half);
        levels += 1;
        (level, w, h) = (half, half_w, half_h);
    }
    // A picture that isn't square has more levels, down to a line. They aren't needed.
    let mut new = Image::new_uninit(
        image.texture_descriptor.size,
        image.texture_descriptor.dimension,
        format,
        RenderAssetUsages::RENDER_WORLD,
    );
    new.data = Some(all);
    new.texture_descriptor.mip_level_count = levels;
    new.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        mipmap_filter: ImageFilterMode::Linear,
        ..ImageSamplerDescriptor::linear()
    });
    Some(new)
}

/// Draws the badge in the middle of `space`, behind everything else, if there's room for it.
pub fn draw(ctx: &egui::Context, badge: &Badge, space: egui::Rect) {
    let radius = (space.width().min(space.height()) * 0.40).min(380.0);
    let Some(texture) = badge.ready.filter(|_| radius > 90.0) else { return };
    let centre = space.center();
    let painter = ctx.layer_painter(LayerId::background());
    // A soft shadow lifts it off the city.
    for i in 0..10 {
        painter.circle_filled(centre, radius + 2.0 * i as f32, Color32::from_black_alpha(14));
    }
    let mut mesh = Mesh::with_texture(texture);
    let mut corner = |at: Pos2, uv: Pos2| {
        mesh.vertices.push(egui::epaint::Vertex { pos: at, uv, color: Color32::WHITE });
    };
    const SIDES: u32 = 128;
    corner(centre, pos2(0.5, 0.5));
    for i in 0..SIDES {
        let (sin, cos) = (i as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
        corner(pos2(centre.x + cos * radius, centre.y + sin * radius), pos2(0.5 + cos * RADIUS, 0.5 + sin * RADIUS));
    }
    for i in 0..SIDES {
        mesh.add_triangle(0, 1 + i, 1 + (i + 1) % SIDES);
    }
    painter.add(mesh);
    painter.circle_stroke(centre, radius, Stroke::new(2.0, RIM));
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::render::render_resource::{Extent3d, TextureDimension};

    #[test]
    fn the_file_is_there() {
        assert!(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(FILE).exists());
    }

    #[test]
    fn smaller_copies_are_averages() {
        let size = Extent3d { width: 4, height: 4, depth_or_array_layers: 1 };
        let pixels: Vec<u8> = (0..16).flat_map(|i| [i * 10, 100, 0, 255]).collect();
        let image =
            Image::new(size, TextureDimension::D2, pixels, TextureFormat::Rgba8UnormSrgb, RenderAssetUsages::default());
        let new = with_smaller_copies(&image).unwrap();
        let data = new.data.unwrap();
        assert_eq!(new.texture_descriptor.mip_level_count, 3);
        assert_eq!(data.len(), (16 + 4 + 1) * 4);
        assert_eq!(data[64..68], [25, 100, 0, 255], "pixels 0, 1, 4 and 5");
    }
}
