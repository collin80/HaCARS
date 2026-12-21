//! Ultra graphics: paint, glass and chrome that reflect what's around them.
//!
//! - **Reflections.** A small camera over the car on camera films its surroundings, one of
//!   six directions in each picture. Those are the sides of a cube, which Bevy blurs for rough
//!   surfaces and uses as the light from everywhere (`GeneratedEnvironmentMapLight`). So a
//!   side is up to six pictures old, and what's reflected in other cars is seen from this one.
//! - **Materials.** `Finishes` has the ones that get another finish on Ultra, and their usual
//!   one for the way back.
//! - **Panels.** A flat panel reflects a single spot of the sky. `Panels` has meshes that are
//!   shaded as if they were slightly domed, as those of real cars are.
//! - **Sky.** One with clouds, or there would be little to reflect.

use std::f32::consts::FRAC_PI_2;

use bevy::asset::RenderAssetUsages;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{Exposure, Hdr, ImageRenderTarget, RenderTarget};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::image::ImageSampler;
use bevy::light::{EnvironmentMapLight, GeneratedEnvironmentMapLight, Skybox};
use bevy::mesh::VertexAttributeValues;
use bevy::pbr::DistanceFog;
use bevy::prelude::*;
use bevy::render::extract_resource::{ExtractResource, ExtractResourcePlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    CommandEncoderDescriptor, Extent3d, Origin3d, TexelCopyTextureInfo, TextureAspect, TextureDimension, TextureFormat,
    TextureUsages, TextureViewDescriptor, TextureViewDimension,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::texture::GpuImage;
use bevy::render::{Render, RenderApp, RenderSystems};

use crate::camera::{Focus, MainCamera};
use crate::daylight::{Daylight, overcast};
use crate::mission::data::TimeOfDay;
use crate::scene::world;
use crate::settings::{Quality, Settings};
use crate::sync::Latest;
use crate::weather::Weather;

/// What only the player's camera sees: the pins and rings, which aren't really there.
pub const MARKERS: usize = 1;
/// Roads, which the camera for puddles doesn't see (`puddles.rs`).
pub const ROADS: usize = 2;
/// The car that the reflections are filmed from. It would tint everything around it, so that
/// camera doesn't see it. But puddles mirror it.
pub const OWN_CAR: usize = 3;
/// The glare of lamps, which only puddles show.
pub const FLARES: usize = 4;
/// The width of a side of the reflected cube, in pixels. It has to be a power of two.
const SIDE: u32 = 256;
/// The same for the sky.
const SKY_SIDE: u32 = 384;

pub struct ShinePlugin;

impl Plugin for ShinePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Finishes>()
            .init_resource::<Panels>()
            .init_resource::<Skies>()
            .add_plugins(ExtractResourcePlugin::<Mirror>::default())
            .add_systems(Startup, make_mirror)
            .add_systems(
                PostUpdate,
                (
                    (switch, aim).chain().before(TransformSystems::Propagate),
                    polish.run_if(
                        resource_changed::<Finishes>
                            .or_else(resource_changed::<Settings>)
                            .or_else(resource_changed::<Weather>),
                    ),
                    dome.run_if(resource_changed::<Panels>.or_else(resource_changed::<Settings>)),
                ),
            );
        if let Some(render) = app.get_sub_app_mut(RenderApp) {
            render.add_systems(Render, keep_side.after(RenderSystems::Render).before(RenderSystems::Cleanup));
        }
    }
}

/// How something looks up close.
#[derive(Clone, Debug)]
pub enum Finish {
    /// Lacquer over paint.
    Paint,
    CarGlass,
    Chrome,
    /// The cover of a lamp that's off.
    Lens,
    /// Plastic and rubber.
    Trim,
    Window,
    Water,
    /// Lines on the road.
    RoadPaint,
    /// What one drives and walks on: its bumps when it's dry and under a film of water, and
    /// where water stands on it, if it does.
    Ground {
        relief: Handle<Image>,
        wet_relief: Handle<Image>,
        puddles: Option<Handle<Image>>,
    },
}

impl Finish {
    fn apply(&self, m: &mut StandardMaterial, Look { ultra, wet }: Look) {
        if wet {
            self.soak(m);
        }
        if !ultra {
            if wet && matches!(self, Self::Ground { .. }) {
                m.reflectance *= 0.5; // with nothing to mirror, puddles are only pale
            }
            return;
        }
        match self {
            Self::RoadPaint => {}
            Self::Ground { relief, wet_relief, .. } => {
                m.normal_map_texture = Some(if wet { wet_relief } else { relief }.clone());
            }
            Self::Paint => {
                let c = m.base_color.to_linear();
                let brightest = c.red.max(c.green).max(c.blue);
                // Bright colours are plain paint. The others have metal flakes under the lacquer.
                (m.metallic, m.perceptual_roughness) = if brightest > 0.6 { (0.0, 0.5) } else { (0.6, 0.42) };
                m.reflectance = 0.5;
                (m.clearcoat, m.clearcoat_perceptual_roughness) = (1.0, 0.03);
            }
            Self::CarGlass => {
                m.base_color = Color::srgb(0.03, 0.04, 0.05);
                (m.metallic, m.perceptual_roughness, m.reflectance) = (0.0, 0.03, 0.75);
            }
            Self::Chrome => {
                m.base_color = Color::srgb(0.80, 0.81, 0.83);
                (m.metallic, m.perceptual_roughness) = (1.0, 0.18);
            }
            Self::Lens => {
                (m.metallic, m.perceptual_roughness) = (0.3, 0.25);
                (m.clearcoat, m.clearcoat_perceptual_roughness) = (1.0, 0.02);
            }
            Self::Trim => (m.perceptual_roughness, m.reflectance) = (0.45, 0.4),
            Self::Window => (m.metallic, m.perceptual_roughness, m.reflectance) = (0.55, 0.06, 0.8),
            Self::Water => (m.perceptual_roughness, m.reflectance) = (0.09, 0.5),
        }
    }
}

impl Finish {
    /// Water makes things darker and smoother. On every level of graphics.
    fn soak(&self, m: &mut StandardMaterial) {
        let darker = |c: Color, by: f32| {
            let c = c.to_linear();
            Color::linear_rgb(c.red * by, c.green * by, c.blue * by)
        };
        match self {
            Self::RoadPaint => {
                m.base_color = darker(m.base_color, 0.75);
                (m.perceptual_roughness, m.reflectance) = (0.5, 0.35);
            }
            Self::Ground { puddles: Some(puddles), .. } => {
                m.base_color = darker(m.base_color, 0.45);
                m.metallic_roughness_texture = Some(puddles.clone());
                m.metallic_roughness_channel = bevy::mesh::UvChannel::Uv1;
                m.reflectance = 0.35; // that of water
            }
            Self::Ground { .. } => {
                m.base_color = darker(m.base_color, 0.72);
                (m.perceptual_roughness, m.reflectance) = (0.6, 0.2);
            }
            _ => {}
        }
    }
}

/// What finishes depend on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Look {
    ultra: bool,
    wet: bool,
}

struct Finished {
    material: AssetId<StandardMaterial>,
    finish: Finish,
    look: Look,
    /// How it was made, once it has looked different.
    usual: Option<StandardMaterial>,
}

/// The materials that look different on Ultra.
#[derive(Resource, Default)]
pub struct Finishes(Vec<Finished>);

impl Finishes {
    pub fn note(&mut self, material: &Handle<StandardMaterial>, finish: Finish) {
        self.0.push(Finished { material: material.id(), finish, look: Look::default(), usual: None });
    }
}

pub fn polish(
    settings: Res<Settings>,
    weather: Res<Weather>,
    mut finishes: ResMut<Finishes>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let look = Look { ultra: settings.quality == Quality::Ultra, wet: weather.wet() };
    // This mustn't count as a change, or it would run in every picture.
    finishes.bypass_change_detection().0.retain_mut(|f| {
        if f.look == look {
            return materials.contains(f.material); // gone with its city, maybe
        }
        let Some(mut m) = materials.get_mut(f.material) else { return false };
        *m = f.usual.get_or_insert_with(|| m.clone()).clone();
        f.finish.apply(&mut m, look);
        f.look = look;
        true
    });
}

struct Panel {
    mesh: Handle<Mesh>,
    flat: Vec<[f32; 3]>,
    domed: Vec<[f32; 3]>,
}

/// The meshes of car bodies.
#[derive(Resource, Default)]
pub struct Panels(Vec<Panel>);

impl Panels {
    pub fn note(&mut self, handle: &Handle<Mesh>, mesh: &Mesh) {
        let values = |attribute| match mesh.attribute(attribute) {
            Some(VertexAttributeValues::Float32x3(values)) => values.clone(),
            _ => Vec::new(),
        };
        let (positions, flat) = (values(Mesh::ATTRIBUTE_POSITION), values(Mesh::ATTRIBUTE_NORMAL));
        let domed = domed(&positions, &flat);
        self.0.push(Panel { mesh: handle.clone(), flat, domed });
    }
}

/// Tilts normals away from the middle, the more the further out they are. Corners at the same
/// place in the same plane stay alike, so there's no seam between a panel's triangles.
fn domed(positions: &[[f32; 3]], normals: &[[f32; 3]]) -> Vec<[f32; 3]> {
    const TILT: Vec3 = Vec3::new(0.10, 0.14, 0.09);
    let at = || positions.iter().map(|&p| Vec3::from(p));
    let (low, high) = (at().fold(Vec3::MAX, Vec3::min), at().fold(Vec3::MIN, Vec3::max));
    let (middle, half) = ((low + high) / 2.0, ((high - low) / 2.0).max(Vec3::splat(0.01)));
    let tilted = at().zip(normals).map(|(p, &n)| {
        let n = Vec3::from(n);
        let out = (p - middle) / half * TILT;
        (n + out - n * out.dot(n)).normalize_or(n).into()
    });
    tilted.collect()
}

fn dome(
    settings: Res<Settings>,
    panels: Res<Panels>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut done: Local<(bool, usize)>,
) {
    let now = (settings.quality == Quality::Ultra, panels.0.len());
    if *done == now {
        return;
    }
    *done = now;
    for panel in &panels.0 {
        if let Some(mut mesh) = meshes.get_mut(&panel.mesh) {
            let normals = if now.0 { &panel.domed } else { &panel.flat };
            mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals.clone());
        }
    }
}

/// The camera that films the reflections.
#[derive(Component)]
pub struct MirrorCamera;

/// The picture it takes, and the cube it's a side of.
#[derive(Resource, Clone, ExtractResource)]
#[extract_app(RenderApp)]
struct Mirror {
    on: bool,
    picture: Handle<Image>,
    cube: Handle<Image>,
    side: u32,
}

fn cube(side: u32, format: TextureFormat, pixels: Vec<u8>) -> Image {
    let size = Extent3d { width: side, height: side, depth_or_array_layers: 6 };
    let mut image = Image::new(size, TextureDimension::D2, pixels, format, RenderAssetUsages::all());
    image.texture_view_descriptor =
        Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    image.sampler = ImageSampler::linear();
    image
}

fn make_mirror(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let format = TextureFormat::Rgba16Float;
    let mut picture = Image::new_target_texture(SIDE, SIDE, format, None);
    picture.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    let mut sides = cube(SIDE, format, vec![0; (SIDE * SIDE * 6 * 8) as usize]);
    sides.texture_descriptor.usage = TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST;
    commands.insert_resource(Mirror { on: false, picture: images.add(picture), cube: images.add(sides), side: 0 });
}

/// Where the camera looks for a side of the cube, and what's up there. A cube's sides are
/// numbered +X, -X, +Y, -Y, +Z, -Z, but its Z points the other way than the world's.
fn looking(side: u32) -> Transform {
    let (ahead, up) = [
        (Vec3::X, Vec3::Y),
        (Vec3::NEG_X, Vec3::Y),
        (Vec3::Y, Vec3::Z),
        (Vec3::NEG_Y, Vec3::NEG_Z),
        (Vec3::NEG_Z, Vec3::Y),
        (Vec3::Z, Vec3::Y),
    ][side as usize];
    Transform::IDENTITY.looking_to(ahead, up)
}

/// Puts in the final picture what a camera saw.
fn as_seen() -> f32 {
    1.0 / Exposure::default().exposure()
}

/// Turns it all on and off, and changes the sky with the time.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn switch(
    mut commands: Commands,
    settings: Res<Settings>,
    (daylight, weather): (Res<Daylight>, Res<Weather>),
    ambient: Res<GlobalAmbientLight>,
    mut mirror: ResMut<Mirror>,
    mut skies: ResMut<Skies>,
    mut images: ResMut<Assets<Image>>,
    main: Single<(Entity, Has<EnvironmentMapLight>, Has<AmbientLight>), With<MainCamera>>,
    cameras: Query<Entity, With<MirrorCamera>>,
) {
    let ultra = settings.quality == Quality::Ultra;
    let (main, lit, dimmed) = *main;
    let turned = ultra != mirror.on;
    if turned {
        mirror.on = ultra;
        if ultra {
            commands.entity(main).insert(GeneratedEnvironmentMapLight {
                environment_map: mirror.cube.clone(),
                intensity: as_seen(),
                ..default()
            });
            commands.spawn((
                MirrorCamera,
                RenderLayers::from_layers(&[0, ROADS]),
                Camera3d::default(),
                Camera { order: -1, ..default() },
                RenderTarget::Image(ImageRenderTarget { handle: mirror.picture.clone(), scale_factor: 1.0 }),
                Projection::Perspective(PerspectiveProjection { fov: FRAC_PI_2, aspect_ratio: 1.0, ..default() }),
                Hdr,
                Tonemapping::None,
                DebandDither::Disabled,
                Msaa::Off,
                DistanceFog::default(),
            ));
        } else {
            commands.entity(main).remove::<(GeneratedEnvironmentMapLight, EnvironmentMapLight, Skybox, AmbientLight)>();
            for camera in &cameras {
                commands.entity(camera).despawn();
            }
        }
    }
    if !ultra {
        return;
    }
    if turned || daylight.is_changed() || weather.is_changed() || cameras.iter().any(|c| Some(c) != skies.over) {
        let image = skies.get((daylight.0, *weather), &mut images);
        for camera in cameras.iter().chain([main]) {
            commands.entity(camera).insert(Skybox { image: Some(image.clone()), brightness: as_seen(), ..default() });
        }
        skies.over = cameras.iter().next();
    }
    // The light from the cube takes the place of most of the ambient light, but not where
    // the graphics chip can't work it out.
    if lit && (!dimmed || ambient.is_changed() || daylight.is_changed()) {
        let left = match daylight.0 {
            TimeOfDay::Day => 0.25,
            TimeOfDay::Evening => 0.5,
            TimeOfDay::Night => 0.8,
        };
        commands.entity(main).insert(AmbientLight {
            color: ambient.color,
            brightness: ambient.brightness * left,
            ..default()
        });
    }
}

/// Takes the camera to the car, and on to the next side.
#[allow(clippy::type_complexity)]
fn aim(
    latest: Res<Latest>,
    focus: Res<Focus>,
    clear: Res<ClearColor>,
    weather: Res<Weather>,
    mut mirror: ResMut<Mirror>,
    main: Single<&Transform, (With<MainCamera>, Without<MirrorCamera>)>,
    mut camera: Query<(&mut Transform, &mut DistanceFog), With<MirrorCamera>>,
) {
    for (mut place, mut fog) in &mut camera {
        mirror.side = (mirror.side + 1) % 6;
        let at = match focus.target(&latest).and_then(|id| latest.view(id)) {
            // From the middle of it. It's hidden from this camera (`hide_from_mirror`).
            Some(car) => world(car.x, car.y, car.z as f32 + 1.0),
            None => main.translation,
        };
        *place = looking(mirror.side).with_translation(at);
        *fog = DistanceFog { color: clear.0, falloff: weather.fog(270.0, 900.0), ..default() };
    }
}

/// Puts the picture that was just taken into the cube.
fn keep_side(
    mirror: Option<Res<Mirror>>,
    images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
) {
    let Some(mirror) = mirror.filter(|m| m.on) else { return };
    let (Some(from), Some(to)) = (images.get(&mirror.picture), images.get(&mirror.cube)) else { return };
    let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor { label: Some("reflections") });
    encoder.copy_texture_to_texture(
        from.texture.as_image_copy(),
        TexelCopyTextureInfo {
            texture: &to.texture,
            mip_level: 0,
            origin: Origin3d { x: 0, y: 0, z: mirror.side },
            aspect: TextureAspect::All,
        },
        Extent3d { width: SIDE, height: SIDE, depth_or_array_layers: 1 },
    );
    queue.submit([encoder.finish()]);
}

/// The skies that were painted so far.
#[derive(Resource, Default)]
struct Skies {
    painted: Vec<((TimeOfDay, Weather), Handle<Image>)>,
    /// The camera that has one.
    over: Option<Entity>,
}

impl Skies {
    fn get(&mut self, when: (TimeOfDay, Weather), images: &mut Assets<Image>) -> Handle<Image> {
        if let Some((_, image)) = self.painted.iter().find(|(w, _)| *w == when) {
            return image.clone();
        }
        let image = images.add(paint_sky(when.0, when.1));
        self.painted.push((when, image.clone()));
        image
    }
}

/// The colour of the sky straight up, and of its clouds. At the horizon it's that of the fog.
fn sky_colours(time: TimeOfDay) -> (Vec3, Vec3) {
    match time {
        TimeOfDay::Day => (Vec3::new(0.20, 0.42, 0.76), Vec3::new(0.97, 0.98, 1.0)),
        TimeOfDay::Evening => (Vec3::new(0.20, 0.22, 0.42), Vec3::new(0.95, 0.60, 0.46)),
        TimeOfDay::Night => (Vec3::new(0.012, 0.018, 0.045), Vec3::new(0.07, 0.085, 0.14)),
    }
}

fn paint_sky(time: TimeOfDay, weather: Weather) -> Image {
    let horizon = crate::daylight::horizon(time, weather).to_srgba().to_vec3();
    let (top, cloud) = sky_colours(time);
    let (top, cloud) = (overcast(top, weather), overcast(cloud, weather));
    // From where on the noise is a cloud.
    let cover = match weather {
        Weather::Clear => 0.50,
        Weather::AfterRain => 0.44,
        Weather::Cloudy => 0.28,
        Weather::Mist => 0.20,
        Weather::Rain => 0.12,
    };
    let edge = if cover < 0.4 { 1.8 } else { 4.0 };
    let mut pixels = Vec::with_capacity((SKY_SIDE * SKY_SIDE * 6 * 4) as usize);
    for side in 0..6 {
        let view = looking(side).rotation;
        for y in 0..SKY_SIDE {
            for x in 0..SKY_SIDE {
                let across = |i: u32| (i as f32 + 0.5) / SKY_SIDE as f32 * 2.0 - 1.0;
                let d = (view * Vec3::new(across(x), -across(y), -1.0)).normalize();
                let up = d.y.max(0.0);
                let mut c = horizon.lerp(top, (up * 1.6).min(1.0).powf(0.6));
                if up > 0.02 {
                    // Clouds lie in a layer, so they're closer together further away.
                    let at = Vec2::new(d.x, d.z) / (up + 0.12) * 1.3;
                    let thick = ((clouds(at) - cover) * edge).clamp(0.0, 1.0);
                    c = c.lerp(cloud, thick * 0.85 * ((up - 0.02) * 6.0).min(1.0));
                }
                pixels.extend(c.to_array().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
                pixels.push(255);
            }
        }
    }
    cube(SKY_SIDE, TextureFormat::Rgba8UnormSrgb, pixels)
}

/// From 0 to 1: smooth noise in four sizes.
fn clouds(at: Vec2) -> f32 {
    let corner = |x: f32, y: f32| {
        let mut h = (x as i32 as u32).wrapping_mul(0x8DA6_B343) ^ (y as i32 as u32).wrapping_mul(0xD816_3841);
        h = (h ^ (h >> 13)).wrapping_mul(0x5BD1_E995);
        ((h ^ (h >> 15)) & 0xFFFF) as f32 / 65535.0
    };
    let noise = |p: Vec2| {
        let (cell, t) = (p.floor(), p - p.floor());
        let t = t * t * (Vec2::splat(3.0) - 2.0 * t);
        let row = |y: f32| corner(cell.x, y).lerp(corner(cell.x + 1.0, y), t.x);
        row(cell.y).lerp(row(cell.y + 1.0), t.y)
    };
    let sizes = [(1.0, 0.5), (2.1, 0.27), (4.3, 0.15), (8.9, 0.08)];
    sizes.iter().map(|&(size, share)| noise(at * size + Vec2::splat(size * 17.0)) * share).sum()
}

/// What the player's camera sees, and what lights fall on: the world, and the `MARKERS`.
pub fn everything() -> RenderLayers {
    RenderLayers::from_layers(&[0, MARKERS, ROADS, OWN_CAR])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sides_of_the_cube_fit_together() {
        // By the rules for cubes: which way the first and second coordinate of a picture
        // point on each side, with Z the other way round than in the world.
        let sides: [(Vec3, Vec3, Vec3); 6] = [
            (Vec3::X, Vec3::NEG_Z, Vec3::NEG_Y),
            (Vec3::NEG_X, Vec3::Z, Vec3::NEG_Y),
            (Vec3::Y, Vec3::X, Vec3::Z),
            (Vec3::NEG_Y, Vec3::X, Vec3::NEG_Z),
            (Vec3::Z, Vec3::X, Vec3::NEG_Y),
            (Vec3::NEG_Z, Vec3::NEG_X, Vec3::NEG_Y),
        ];
        let flip = Vec3::new(1.0, 1.0, -1.0);
        for (side, (ahead, right, down)) in sides.into_iter().enumerate() {
            let t = looking(side as u32);
            assert!(t.forward().distance(ahead * flip) < 1e-5, "{side}");
            assert!(t.right().distance(right * flip) < 1e-5, "{side}");
            assert!(t.down().distance(down * flip) < 1e-5, "{side}");
        }
    }

    #[test]
    fn a_domed_panel_has_no_seams() {
        // A square of two triangles, a car's side: its corners are there twice.
        let p =
            [[1.0, 0.0, -2.0], [1.0, 1.0, -2.0], [1.0, 1.0, 2.0], [1.0, 0.0, -2.0], [1.0, 1.0, 2.0], [1.0, 0.0, 2.0]];
        let n = domed(&p, &[[1.0, 0.0, 0.0]; 6]);
        assert_eq!((n[0], n[2]), (n[3], n[4]));
        assert!(n[1][1] > 0.0 && n[0][1] < 0.0 && n[1][2] < 0.0 && n[2][2] > 0.0, "tilted outwards: {n:?}");
        assert!(n.iter().all(|&n| (Vec3::from(n).length() - 1.0).abs() < 1e-5 && n[0] > 0.95));
    }

    #[test]
    fn finishes_come_off_again() {
        let mut app = App::new();
        app.init_resource::<Finishes>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<Weather>()
            .insert_resource(Settings { quality: Quality::Ultra, ..default() })
            .add_systems(Update, polish);
        let paint = StandardMaterial { base_color: Color::srgb(0.5, 0.1, 0.1), metallic: 0.2, ..default() };
        let handle = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(paint);
        app.world_mut().resource_mut::<Finishes>().note(&handle, Finish::Paint);
        let look = |app: &App| {
            let m = app.world().resource::<Assets<StandardMaterial>>().get(&handle).unwrap();
            (m.metallic, m.clearcoat)
        };
        app.update();
        assert_eq!(look(&app), (0.6, 1.0));
        app.world_mut().resource_mut::<Settings>().quality = Quality::High;
        app.update();
        assert_eq!(look(&app), (0.2, 0.0));

        // And roads dry.
        let road = StandardMaterial { base_color: Color::WHITE, ..default() };
        let road = app.world_mut().resource_mut::<Assets<StandardMaterial>>().add(road);
        app.world_mut().resource_mut::<Finishes>().note(&road, Finish::RoadPaint);
        for (weather, white) in [(Weather::Rain, false), (Weather::AfterRain, false), (Weather::Cloudy, true)] {
            app.insert_resource(weather);
            app.update();
            let color = app.world().resource::<Assets<StandardMaterial>>().get(&road).unwrap().base_color;
            assert_eq!(color == Color::WHITE, white, "{weather:?}");
        }
    }
}
