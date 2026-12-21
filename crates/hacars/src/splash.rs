//! Water on the move: drops that burst on the road, the spray behind wheels on a wet road,
//! and the splash when one goes through a puddle. Only for the eye and the ear, like the
//! weather it belongs to (`weather.rs`).

use std::collections::HashMap;

use bevy::camera::visibility::RenderLayers;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use vehicle_sim::rng::SimRng;

use crate::camera::{Focus, MainCamera};
use crate::daylight::Daylight;
use crate::mission::data::TimeOfDay;
use crate::scene::surfaces::Puddles;
use crate::scene::{FILM_Y, MeshParts, heading_rotation, world};
use crate::shine::MARKERS;
use crate::sim::world::CarId;
use crate::sync::{FrameSet, Latest};
use crate::weather::Weather;

/// What there is to hear of the water in this picture. `audio.rs` plays it.
#[derive(Resource, Default)]
pub struct Noises {
    /// The heaviest splash: where, and how heavy (0 to 1).
    pub splash: Option<(Vec3, f32)>,
    /// A wiper of the car on camera has begun a stroke.
    pub wiper: bool,
}

pub struct SplashPlugin;

impl Plugin for SplashPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Noises>()
            .add_systems(Startup, setup)
            .add_systems(Update, (tint, burst, spray).chain().in_set(FrameSet::Apply));
    }
}

/// Clouds of fine drops there can be at once. The oldest make way for new ones.
const PUFFS: usize = 420;
/// How many steps they fade away in.
const FADES: usize = 5;
/// Nobody sees spray further away than this (metres).
const FAR: f32 = 80.0;
/// Below this speed (m/s) wheels throw up nothing.
const SLOWEST: f32 = 5.0;
/// Metres a wheel rolls from one puff to the next.
const APART: f32 = 0.7;
/// Where a car's wheels are, near enough for all of them: to the side, and to the front and back.
const WHEELS: (f32, f32) = (0.82, 1.4);

/// Drops bursting at the same moment, `BURSTS` in one mesh.
const BURSTS: usize = 90;
const BURST_SECS: f32 = 0.16;
/// The ground they fall on: to the sides and ahead of the car on camera, in metres.
const GROUND: (f32, f32) = (10.0, 22.0);

#[derive(Component, Default)]
struct Puff {
    speed: Vec3,
    age: f32,
    /// 0 while it isn't used.
    life: f32,
    size: f32,
    /// How high the road is under it.
    ground: f32,
}

#[derive(Component)]
struct Burst {
    age: f32,
}

#[derive(Resource)]
struct Water {
    puddles: Puddles,
    fades: [Handle<StandardMaterial>; FADES],
    drops: Handle<StandardMaterial>,
    next: usize,
    puffs: Vec<Entity>,
    rng: SimRng,
}

impl Water {
    /// From -1 to 1.
    fn roll(&mut self) -> f32 {
        self.rng.next_f64() as f32 * 2.0 - 1.0
    }
}

fn setup(mut commands: Commands, mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let mut film =
        || materials.add(StandardMaterial { unlit: true, alpha_mode: AlphaMode::Blend, cull_mode: None, ..default() });
    let fades: [Handle<StandardMaterial>; FADES] = std::array::from_fn(|_| film());
    let drops = film();

    let mut cloud = MeshParts::default();
    cloud.light_pool(Vec3::ZERO, 1.0);
    let cloud = meshes.add(cloud.build());
    let puffs = (0..PUFFS)
        .map(|_| {
            commands
                .spawn((
                    Puff::default(),
                    RenderLayers::layer(MARKERS),
                    Mesh3d(cloud.clone()),
                    MeshMaterial3d(fades[0].clone()),
                    Transform::default(),
                    Visibility::Hidden,
                    NotShadowCaster,
                ))
                .id()
        })
        .collect();

    // Each drop throws up a little crown: three thin sheets round a point.
    let mut rng = SimRng::new(78);
    for k in 0..3 {
        let mut crowns = MeshParts::default();
        for _ in 0..BURSTS {
            let mut roll = || rng.next_f64() as f32 * 2.0 - 1.0;
            let at = Vec3::new(roll() * GROUND.0, 0.0, roll() * GROUND.1);
            let height = 0.055 + 0.02 * roll();
            let turn = roll() * std::f32::consts::PI;
            for sheet in 0..3 {
                let angle = turn + sheet as f32 * std::f32::consts::TAU / 3.0;
                let out = Vec3::new(angle.cos(), 0.0, angle.sin());
                crowns.panel(at + out * 0.025 + Vec3::Y * height / 2.0, out, 0.012, height);
            }
        }
        commands.spawn((
            // They take turns.
            Burst { age: BURST_SECS * k as f32 / 3.0 },
            RenderLayers::layer(MARKERS),
            Mesh3d(meshes.add(crowns.build())),
            MeshMaterial3d(drops.clone()),
            Transform::default(),
            Visibility::Hidden,
            NotShadowCaster,
        ));
    }
    commands.insert_resource(Water { puddles: Puddles::new(), fades, drops, next: 0, puffs, rng: SimRng::new(79) });
}

/// Water has the colour of the light that falls on it.
fn tint(daylight: Res<Daylight>, water: Res<Water>, mut materials: ResMut<Assets<StandardMaterial>>) {
    if !daylight.is_changed() {
        return;
    }
    let (r, g, b, dense) = match daylight.0 {
        TimeOfDay::Day => (0.80, 0.84, 0.88, 0.15),
        TimeOfDay::Evening => (0.66, 0.56, 0.58, 0.13),
        TimeOfDay::Night => (0.30, 0.31, 0.35, 0.12),
    };
    for (k, fade) in water.fades.iter().enumerate() {
        if let Some(mut m) = materials.get_mut(fade) {
            m.base_color = Color::srgba(r, g, b, dense * (1.0 - k as f32 / FADES as f32));
        }
    }
    if let Some(mut m) = materials.get_mut(&water.drops) {
        m.base_color = Color::srgba(r, g, b, dense * 3.3);
    }
}

/// Lets drops burst on the road round the car on camera, somewhere else every time.
fn burst(
    time: Res<Time>,
    latest: Res<Latest>,
    focus: Res<Focus>,
    weather: Res<Weather>,
    camera: Single<&Transform, (With<MainCamera>, Without<Burst>)>,
    mut water: ResMut<Water>,
    mut bursts: Query<(&mut Burst, &mut Transform, &mut Visibility)>,
) {
    let car = focus.target(&latest).and_then(|id| latest.view(id));
    let car = car.filter(|c| {
        let near = world(c.x, c.y, c.z as f32).distance(camera.translation) < 40.0;
        *weather == Weather::Rain && near
    });
    for (mut burst, mut place, mut visible) in &mut bursts {
        let Some(car) = car else {
            visible.set_if_neq(Visibility::Hidden);
            continue;
        };
        if !latest.control.paused {
            burst.age += time.delta_secs();
        }
        if burst.age >= BURST_SECS || *visible == Visibility::Hidden {
            burst.age %= BURST_SECS;
            // A deck is narrow, and there's nothing beside it for drops to fall on.
            let raised = car.z > 0.3;
            let turned = if water.roll() < 0.0 { std::f32::consts::PI } else { 0.0 };
            let along = heading_rotation(car.heading);
            let slope = Quat::from_rotation_x((car.slope as f32).atan());
            let aside = if raised { 0.0 } else { water.roll() * 2.0 };
            let ahead = water.roll() * 4.0;
            place.rotation = along * slope * Quat::from_rotation_y(turned);
            place.translation =
                world(car.x, car.y, car.z as f32 + FILM_Y) + along * slope * Vec3::new(aside, 0.0, ahead);
            place.scale.x = if raised { 0.3 } else { 1.0 };
        }
        // Up quickly, and down again.
        place.scale.y = (burst.age / BURST_SECS * std::f32::consts::PI).sin().max(0.05);
        visible.set_if_neq(Visibility::Visible);
    }
}

/// How far a car has rolled since its wheels last threw something up, and which of its front
/// wheels are in a puddle.
#[derive(Default)]
struct Rolled {
    metres: f32,
    wet_feet: [bool; 2],
}

/// How heavily a wheel splashes at `speed` (m/s): 0 to 1.
fn weight(speed: f32) -> f32 {
    ((speed - SLOWEST) / 20.0).clamp(0.0, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn spray(
    time: Res<Time>,
    latest: Res<Latest>,
    weather: Res<Weather>,
    camera: Single<&Transform, (With<MainCamera>, Without<Puff>)>,
    mut water: ResMut<Water>,
    mut noises: ResMut<Noises>,
    mut puffs: Query<(&mut Puff, &mut Transform, &mut Visibility, &mut MeshMaterial3d<StandardMaterial>)>,
    mut rolled: Local<HashMap<CarId, Rolled>>,
) {
    noises.splash = None;
    let dt = if latest.control.paused { 0.0 } else { time.delta_secs().min(0.05) };
    // A cloud is a disc that always faces the camera.
    let facing = camera.rotation * Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    for (mut puff, mut place, mut visible, mut material) in &mut puffs {
        if puff.life == 0.0 {
            continue;
        }
        puff.age += dt;
        if puff.age >= puff.life || !weather.wet() {
            puff.life = 0.0;
            visible.set_if_neq(Visibility::Hidden);
            continue;
        }
        let gone = puff.age / puff.life;
        // Air stops fine drops at once, and they sink slowly.
        let drag = (-3.0 * dt).exp();
        puff.speed = puff.speed * drag - Vec3::Y * 2.5 * dt;
        place.translation += puff.speed * dt;
        place.rotation = facing;
        let size = puff.size * (0.4 + 0.6 * gone.sqrt());
        place.scale = Vec3::splat(size);
        // The road would cut it off in a straight line.
        place.translation.y = place.translation.y.max(puff.ground + 0.8 * size);
        let fade = &water.fades[((gone * FADES as f32) as usize).min(FADES - 1)];
        if material.0 != *fade {
            material.0 = fade.clone();
        }
        visible.set_if_neq(Visibility::Visible);
    }
    if !weather.wet() {
        rolled.clear();
        return;
    }
    if dt == 0.0 {
        return;
    }
    rolled.retain(|&id, _| latest.view(id).is_some());

    // (where, how fast, how long, how big)
    let mut thrown: Vec<(Vec3, Vec3, f32, f32)> = Vec::new();
    let mut heaviest = 0.0;
    for car in &latest.cars {
        let speed = car.speed_kph as f32 / 3.6;
        let middle = world(car.x, car.y, car.z as f32 + FILM_Y);
        let distance = middle.distance(camera.translation);
        if speed < SLOWEST || distance > FAR {
            rolled.remove(&car.id);
            continue;
        }
        let heavy = weight(speed);
        let turned = heading_rotation(car.heading) * Quat::from_rotation_x((car.slope as f32).atan());
        let wheel = |side: f32, back: f32| middle + turned * Vec3::new(side * WHEELS.0, 0.05, back * WHEELS.1);
        let mine = rolled.entry(car.id).or_default();

        // Fine spray, from what the back wheels fling up behind them and the car drags along.
        mine.metres += speed * dt;
        if mine.metres >= APART {
            mine.metres %= APART;
            for side in [-1.0, 1.0] {
                let speed = Vec3::new(side * 0.3 + 0.4 * water.roll(), 0.8 + 1.2 * heavy, -0.35 * speed);
                let size = 0.35 + 0.65 * heavy + 0.1 * water.roll();
                let at = wheel(side, 1.25 + 0.25 * water.roll());
                thrown.push((at, turned * speed, 0.35 + 0.35 * heavy, size));
            }
        }
        // A sheet of water to the side, when a front wheel goes into a puddle.
        for (k, side) in [-1.0, 1.0].into_iter().enumerate() {
            let at = wheel(side, -1.0);
            let deep = water.puddles.under(at) > 0.6;
            if deep && !mine.wet_feet[k] {
                for _ in 0..6 {
                    let out = (1.2 + 2.2 * heavy) * (0.7 + 0.3 * water.roll());
                    let up = (1.0 + 1.8 * heavy) * (0.8 + 0.2 * water.roll());
                    let speed = Vec3::new(side * out, up, -speed * (0.45 + 0.2 * water.roll()));
                    // Beside the car, whose body would hide half of it.
                    let beside = at + turned * Vec3::new(side * 0.4, 0.0, 0.3 * water.roll());
                    thrown.push((beside, turned * speed, 0.55, 0.4 + 0.5 * heavy));
                }
                let loud = heavy.max(0.15) / distance.max(10.0);
                if loud > heaviest {
                    heaviest = loud;
                    noises.splash = Some((at, heavy));
                }
            }
            mine.wet_feet[k] = deep;
        }
    }
    for (at, speed, life, size) in thrown {
        let entity = water.puffs[water.next];
        water.next = (water.next + 1) % PUFFS;
        if let Ok((mut puff, mut place, _, _)) = puffs.get_mut(entity) {
            *puff = Puff { speed, age: 0.0, life, size, ground: at.y };
            place.translation = at;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moving_wheels_splash() {
        assert_eq!(weight(SLOWEST), 0.0);
        assert!(weight(14.0) > 0.3 && weight(50.0) == 1.0);
    }

    #[test]
    fn some_of_the_road_is_under_water() {
        let puddles = Puddles::new();
        let deep = (0..10_000).filter(|i| puddles.under(Vec3::new((i % 100) as f32, 0.0, (i / 100) as f32)) > 0.6);
        let share = deep.count() as f32 / 10_000.0;
        assert!((0.05..0.5).contains(&share), "{share}");
        // And the picture of it repeats, also to the west and north.
        let at = Vec3::new(13.0, 0.0, 29.0);
        let there = at - Vec3::new(96.0, 0.0, 48.0);
        assert!((puddles.under(at) - puddles.under(there)).abs() < 1e-3);
    }
}
