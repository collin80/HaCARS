//! Puddles that mirror the street: the cars, their lamps, and what's behind them. Ultra only.
//!
//! A second camera stands as far below the road as the player's is above it, and sees the
//! world upside down. The road's material (`puddles.wesl`) shows that picture where water
//! stands, and smears it into streaks where it's only damp. This is exact for a flat road at
//! one height, that of the car on camera. Roads at other heights keep the reflections that
//! all of Ultra has (`shine.rs`), which know nothing of cars nearby.

use bevy::asset::embedded_asset;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraUpdateSystems, Hdr, ImageRenderTarget, RenderTarget};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::light::{EnvironmentMapLight, Skybox};
use bevy::math::{Affine3A, Mat3A};
use bevy::pbr::{DistanceFog, ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType, TextureFormat};
use bevy::shader::ShaderRef;

use crate::camera::{Focus, MainCamera};
use crate::scene::ROAD_Y;
use crate::scene::surfaces::DAMP;
use crate::settings::{Quality, Settings};
use crate::shine::{FLARES, MirrorCamera, OWN_CAR, polish};
use crate::sync::Latest;
use crate::weather::Weather;

/// A road that water can stand on. It's hidden from the camera below it, which would
/// otherwise draw what it's drawing on.
#[derive(Component)]
pub struct WetRoad;

/// From this high up (metres) nobody sees what puddles mirror.
const HIGHEST: f32 = 60.0;
/// The picture has this share of the window's pixels, across and down.
const SCALE: f32 = 0.5;

#[derive(Clone, Copy, Debug, ShaderType)]
struct Mirrored {
    eye: Vec3,
    height: f32,
    strength: f32,
    damp: f32,
}

/// Shows nothing of the picture.
const STILL: Mirrored = Mirrored { eye: Vec3::ZERO, height: 0.0, strength: 0.0, damp: DAMP };

#[derive(Asset, AsBindGroup, TypePath, Clone)]
struct Water {
    #[uniform(100)]
    mirrored: Mirrored,
    #[texture(101)]
    #[sampler(102)]
    picture: Handle<Image>,
}

impl MaterialExtension for Water {
    fn fragment_shader() -> ShaderRef {
        "embedded://hacars/puddles.wesl".into()
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }
}

type RoadMaterial = ExtendedMaterial<StandardMaterial, Water>;

/// The roads' materials on Ultra, each with the one it stands for.
#[derive(Resource, Default)]
struct Flood {
    roads: Vec<(Handle<StandardMaterial>, Handle<RoadMaterial>)>,
    picture: Handle<Image>,
    size: UVec2,
}

#[derive(Component)]
pub struct PuddleCamera;

pub struct PuddlesPlugin;

impl Plugin for PuddlesPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "puddles.wesl");
        app.add_plugins(MaterialPlugin::<RoadMaterial>::default()).init_resource::<Flood>().add_systems(
            PostUpdate,
            (flood.after(polish), look_up).chain().before(TransformSystems::Propagate).before(CameraUpdateSystems),
        );
    }
}

/// Gives the roads their material on Ultra, and while they're wet a camera for it. They have it
/// when they're dry too: whoever gets a new one isn't drawn until its shader is ready.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
fn flood(
    mut commands: Commands,
    settings: Res<Settings>,
    weather: Res<Weather>,
    mut flood: ResMut<Flood>,
    mut images: ResMut<Assets<Image>>,
    usual: Res<Assets<StandardMaterial>>,
    mut wet: ResMut<Assets<RoadMaterial>>,
    main: Single<&Camera, With<MainCamera>>,
    camera: Option<Single<Entity, With<PuddleCamera>>>,
    plain_roads: Query<(Entity, &MeshMaterial3d<StandardMaterial>), With<WetRoad>>,
    ultra_roads: Query<(Entity, &MeshMaterial3d<RoadMaterial>), With<WetRoad>>,
) {
    let ultra = settings.quality == Quality::Ultra;
    if ultra {
        for (road, material) in &plain_roads {
            let known = flood.roads.iter().find(|(u, _)| *u == material.0).map(|(_, w)| w.clone());
            let Some(water) = known.or_else(|| {
                let base = usual.get(&material.0)?.clone();
                let extension = Water { mirrored: STILL, picture: flood.picture.clone() };
                let water = wet.add(ExtendedMaterial { base, extension });
                flood.roads.push((material.0.clone(), water.clone()));
                Some(water)
            }) else {
                continue;
            };
            commands.entity(road).remove::<MeshMaterial3d<StandardMaterial>>().insert(MeshMaterial3d(water));
        }
    } else {
        for (road, material) in &ultra_roads {
            if let Some((plain, _)) = flood.roads.iter().find(|(_, w)| *w == material.0) {
                commands.entity(road).remove::<MeshMaterial3d<RoadMaterial>>().insert(MeshMaterial3d(plain.clone()));
            }
        }
    }
    // They look as wet as the ones they stand for (`shine::polish`).
    if ultra && (weather.is_changed() || settings.is_changed()) {
        for (plain, road) in &flood.roads {
            if let (Some(plain), Some(mut road)) = (usual.get(plain), wet.get_mut(road)) {
                road.base = plain.clone();
                road.extension.mirrored = STILL;
            }
        }
    }

    let size = main.physical_viewport_size().map(|s| (s.as_vec2() * SCALE).as_uvec2().max(UVec2::ONE));
    let Some(size) = size.filter(|_| ultra && weather.wet()) else {
        if let Some(camera) = camera {
            commands.entity(*camera).despawn();
        }
        return;
    };
    if flood.size == size && camera.is_some() {
        return;
    }
    if flood.size != size {
        flood.size = size;
        flood.picture = images.add(Image::new_target_texture(size.x, size.y, TextureFormat::Rgba16Float, None));
    }
    let target = RenderTarget::Image(ImageRenderTarget { handle: flood.picture.clone(), scale_factor: 1.0 });
    if let Some(camera) = camera {
        commands.entity(*camera).insert(target);
        return;
    }
    commands.spawn((
        PuddleCamera,
        // Everything that's really there except the road, and the car on camera too.
        RenderLayers::from_layers(&[0, OWN_CAR, FLARES]),
        Camera3d::default(),
        Camera { order: -2, invert_culling: true, ..default() },
        target,
        Hdr,
        Tonemapping::None,
        DebandDither::Disabled,
        Msaa::Off,
        DistanceFog::default(),
    ));
}

/// Where the camera below a road at `height` stands. All it sees is upside down, as in water.
fn below(eye: &Transform, height: f32) -> Transform {
    let flip = Affine3A::from_mat3_translation(Mat3::from_diagonal(Vec3::new(1.0, -1.0, 1.0)), Vec3::Y * 2.0 * height);
    Transform::from_matrix(Mat4::from(flip * eye.compute_affine()))
}

/// What's above the road, for the camera below it: a plane as `near_clip_plane` wants it.
fn above_road(eye: &Transform, height: f32) -> Vec4 {
    let down = Mat3A::from_quat(eye.rotation).transpose() * Vec3::NEG_Y;
    down.extend(height - eye.translation.y)
}

type Sees<'a> = (
    &'a Transform,
    &'a Projection,
    &'a DistanceFog,
    Option<&'a EnvironmentMapLight>,
    Option<&'a AmbientLight>,
    Option<&'a Skybox>,
);

/// Takes the camera below the road to where the player's now is, in the same light.
#[allow(clippy::type_complexity)]
fn look_up(
    mut commands: Commands,
    latest: Res<Latest>,
    focus: Res<Focus>,
    flood: Res<Flood>,
    mut wet: ResMut<Assets<RoadMaterial>>,
    main: Single<Sees, (With<MainCamera>, Without<PuddleCamera>, Without<MirrorCamera>)>,
    camera: Option<
        Single<(Entity, &mut Camera, &mut Transform, &mut Projection, &mut DistanceFog), With<PuddleCamera>>,
    >,
) {
    let Some(camera) = camera else { return };
    let (entity, mut camera, mut place, mut projection, mut fog) = camera.into_inner();
    let (eye, lens, their_fog, cube, ambient, sky) = *main;
    let car = focus.target(&latest).and_then(|id| latest.view(id));
    let height = car.map_or(0.0, |c| c.z as f32) + ROAD_Y;
    let climbs = car.map_or(0.0, |c| c.slope.abs() as f32);
    // On a slope there's no height that fits.
    let up = eye.translation.y - height;
    let strength = if (0.2..HIGHEST).contains(&up) { (1.0 - climbs / 0.03).max(0.0) } else { 0.0 };
    camera.is_active = strength > 0.0;
    *place = below(eye, height);
    if let Projection::Perspective(lens) = lens {
        // A little above the road, or what lies flat on it flickers.
        let near_clip_plane = above_road(eye, height + 0.01);
        *projection = Projection::Perspective(PerspectiveProjection { near_clip_plane, ..lens.clone() });
    }
    *fog = their_fog.clone();
    let mut camera = commands.entity(entity);
    if let Some(cube) = cube {
        camera.insert(cube.clone());
    }
    if let Some(ambient) = ambient {
        camera.insert(ambient.clone());
    }
    if let Some(sky) = sky {
        camera.insert(sky.clone());
    }
    for (_, road) in &flood.roads {
        if let Some(mut road) = wet.get_mut(road) {
            road.extension.picture = flood.picture.clone();
            road.extension.mirrored = Mirrored { eye: eye.translation, height, strength, damp: DAMP };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_below_sees_things_where_water_shows_them() {
        let eye = Transform::from_xyz(3.0, 5.0, 12.0).looking_at(Vec3::new(1.0, 1.0, -4.0), Vec3::Y);
        let height = 0.4;
        let camera = below(&eye, height);
        let from = |t: &Transform, p: Vec3| t.compute_affine().inverse().transform_point3(p);
        for p in [Vec3::new(0.0, 1.5, -3.0), Vec3::new(-4.0, 0.5, 2.0)] {
            let in_water = Vec3::new(p.x, 2.0 * height - p.y, p.z);
            assert!(from(&camera, p).distance(from(&eye, in_water)) < 1e-4);
            // Only what's above the road is let through.
            let plane = above_road(&eye, height);
            assert!((plane.dot(from(&camera, p).extend(1.0)) - (p.y - height)).abs() < 1e-4);
        }
    }
}
