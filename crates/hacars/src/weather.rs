//! The weather: clear, cloudy, raining, misty, or the sun coming out after rain.
//!
//! Only for the eye, like the time of day: roads aren't slippery, and nothing changes on any
//! bus. It's chosen at random whenever something else is played, and everyone in a team gets the
//! same. `daylight.rs` has what it does to the light, `shine.rs` what it does to the ground.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use vehicle_sim::rng::SimRng;

use crate::camera::MainCamera;
use crate::daylight::Daylight;
use crate::mission::data::TimeOfDay;
use crate::scene::MeshParts;
use crate::settings::Settings;
use crate::shine::MARKERS;
use crate::sync::{FrameSet, Latest};

#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Weather {
    #[default]
    Clear,
    Cloudy,
    Rain,
    /// The sun is back, and the roads are still wet.
    AfterRain,
    Mist,
}

impl Weather {
    pub const ALL: [Self; 5] = [Self::Clear, Self::Cloudy, Self::Rain, Self::AfterRain, Self::Mist];

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "Clear",
            Self::Cloudy => "Cloudy",
            Self::Rain => "Rain",
            Self::AfterRain => "After rain",
            Self::Mist => "Mist",
        }
    }

    /// How often it's like that, in tenths.
    fn share(self) -> u64 {
        match self {
            Self::Clear => 4,
            Self::Cloudy | Self::Rain => 2,
            Self::AfterRain | Self::Mist => 1,
        }
    }

    fn roll(dice: u64) -> Self {
        let mut left = dice % Self::ALL.iter().map(|w| w.share()).sum::<u64>();
        for weather in Self::ALL {
            if left < weather.share() {
                return weather;
            }
            left -= weather.share();
        }
        Self::Clear
    }

    pub fn wet(self) -> bool {
        matches!(self, Self::Rain | Self::AfterRain)
    }

    /// Whether one drives with one's lights on by day.
    pub fn dim(self) -> bool {
        matches!(self, Self::Rain | Self::Mist)
    }

    /// How far one sees, as a share of a clear day.
    pub fn sight(self) -> f32 {
        match self {
            Self::Clear | Self::AfterRain => 1.0,
            Self::Cloudy => 0.9,
            Self::Rain => 0.6,
            Self::Mist => 0.35,
        }
    }

    /// The fog on the street, from where it begins to where one sees nothing else.
    pub fn fog(self, start: f32, end: f32) -> FogFalloff {
        // Mist begins close by, not a third of the way out.
        let near = if self == Self::Mist { 0.08 } else { self.sight() };
        FogFalloff::Linear { start: start * near, end: end * self.sight() }
    }
}

pub struct WeatherPlugin;

impl Plugin for WeatherPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Weather>()
            .add_systems(Startup, make_rain)
            .add_systems(Update, choose.after(FrameSet::Start).before(crate::daylight::light_scene))
            .add_systems(PostUpdate, fall.before(TransformSystems::Propagate));
    }
}

/// `dice`: this hour, the city and how many games there were before. Whoever joins a team that
/// has just begun gets the weather the others have.
fn choose(
    latest: Res<Latest>,
    settings: Res<Settings>,
    mut weather: ResMut<Weather>,
    mut rolled: Local<Option<(Option<u32>, Weather)>>,
) {
    let run = latest.run();
    if rolled.is_none_or(|(r, _)| r != run) {
        // Screenshots and measurements are to be comparable.
        let set = |name| std::env::var_os(name).is_some();
        let scripted = (set("HACARS_SHOTS") || set("HACARS_FPS")) && !set("HACARS_ANY_WEATHER");
        let hour = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs() / 3600);
        let mut dice = DefaultHasher::new();
        (hour, run, latest.city.number).hash(&mut dice);
        *rolled = Some((run, if scripted { Weather::Clear } else { Weather::roll(dice.finish()) }));
    }
    let by_chance = rolled.map_or(Weather::Clear, |(_, w)| w);
    weather.set_if_neq(settings.weather.unwrap_or(by_chance));
}

/// A block of falling drops: its width and height in metres. Blocks lie side by side, so each
/// one has to go on where the next begins.
const BLOCK: Vec3 = Vec3::new(12.0, 10.0, 12.0);
const DROPS: usize = 420;
/// Metres per second.
const SPEED: f32 = 9.0;

/// One of the blocks around the camera, by its place among them.
#[derive(Component)]
struct RainBlock(Vec3);

#[derive(Resource)]
struct RainMaterial(Handle<StandardMaterial>);

fn make_rain(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut rng = SimRng::new(77);
    let mut drops = MeshParts::default();
    for _ in 0..DROPS {
        let mut roll = || rng.next_f64() as f32;
        let at = Vec3::new(roll(), roll(), roll()) * BLOCK;
        let angle = roll() * std::f32::consts::TAU;
        drops.panel(at, Vec3::new(angle.cos(), 0.0, angle.sin()), 0.009, 0.35 + 0.3 * roll());
    }
    let mesh = meshes.add(drops.build());
    let material =
        materials.add(StandardMaterial { unlit: true, alpha_mode: AlphaMode::Blend, cull_mode: None, ..default() });
    for x in -1..=1 {
        for y in 0..=2 {
            for z in -1..=1 {
                commands.spawn((
                    RainBlock(Vec3::new(x as f32, y as f32, z as f32)),
                    RenderLayers::layer(MARKERS), // not in reflections, where it would stand still
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    Transform::default(),
                    Visibility::Hidden,
                    bevy::light::NotShadowCaster,
                ));
            }
        }
    }
    commands.insert_resource(RainMaterial(material));
}

/// Keeps the rain falling, wherever the camera goes. It stops while the game is paused.
#[allow(clippy::too_many_arguments)]
fn fall(
    time: Res<Time>,
    latest: Res<Latest>,
    weather: Res<Weather>,
    daylight: Res<Daylight>,
    material: Res<RainMaterial>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    camera: Single<&Transform, (With<MainCamera>, Without<RainBlock>)>,
    mut blocks: Query<(&RainBlock, &mut Transform, &mut Visibility)>,
    mut fallen: Local<f32>,
) {
    let eye = camera.translation;
    // From high above one doesn't see drops.
    let shown = *weather == Weather::Rain && eye.y < 60.0;
    if shown
        && (weather.is_changed() || daylight.is_changed())
        && let Some(mut m) = materials.get_mut(&material.0)
    {
        m.base_color = match daylight.0 {
            TimeOfDay::Day => Color::srgba(0.86, 0.90, 0.95, 0.34),
            TimeOfDay::Evening => Color::srgba(0.80, 0.72, 0.74, 0.24),
            TimeOfDay::Night => Color::srgba(0.55, 0.62, 0.75, 0.15),
        };
    }
    if shown && !latest.control.paused {
        *fallen = (*fallen + time.delta_secs() * SPEED) % BLOCK.y;
    }
    let base = (eye / BLOCK).floor() * BLOCK - Vec3::Y * *fallen;
    for (block, mut place, mut visible) in &mut blocks {
        visible.set_if_neq(if shown { Visibility::Visible } else { Visibility::Hidden });
        if shown {
            place.translation = base + block.0 * BLOCK;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_weather_comes_up_and_clear_most_often() {
        let mut seen = [0; 5];
        for dice in 0..1000 {
            seen[Weather::ALL.iter().position(|&w| w == Weather::roll(dice)).unwrap()] += 1;
        }
        assert_eq!(seen, [400, 200, 200, 100, 100]);
    }

    #[test]
    fn one_can_still_see_the_next_junction() {
        for weather in Weather::ALL {
            let FogFalloff::Linear { start, end } = weather.fog(270.0, 900.0) else { panic!() };
            assert!(start < end && end > 300.0, "{weather:?}");
        }
    }
}
