//! What time it is in the city: the sky, the sun or moon, and the fog.
//!
//! Only for the eye. The simulation doesn't know the time: if drivers switched
//! their lights on when it gets dark, every mission's traffic would change.
//!
//! The lit windows and street lamps (`scene.rs`) are always there and shown when
//! it's dark. Headlight beams are in `car_view.rs`.

use bevy::pbr::DistanceFog;
use bevy::prelude::*;

use crate::game::Game;
use crate::mission::data::TimeOfDay;
use crate::scene::Scenery;
use crate::settings::Settings;
use crate::sync::{FrameSet, NetRes};

/// The time the scene is lit for.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Daylight(pub TimeOfDay);

impl Daylight {
    /// Whether lamps are on.
    pub fn dark(self) -> bool {
        self.0 != TimeOfDay::Day
    }
}

/// Scenery that's only there when lamps are on.
#[derive(Component)]
#[require(Scenery)]
pub struct AfterDark;

/// The sun, or the moon.
#[derive(Component)]
pub struct Sun;

struct Sky {
    color: Color,
    /// Where the sun or moon stands, seen from the city.
    sun_at: Vec3,
    sun_color: Color,
    sun_lux: f32,
    ambient_color: Color,
    ambient: f32,
}

fn sky(time: TimeOfDay) -> Sky {
    match time {
        TimeOfDay::Day => Sky {
            color: Color::srgb(0.62, 0.76, 0.90),
            sun_at: Vec3::new(0.6, 100.0, 0.9),
            sun_color: Color::WHITE,
            sun_lux: bevy::light::light_consts::lux::AMBIENT_DAYLIGHT,
            ambient_color: Color::WHITE,
            ambient: 450.0,
        },
        TimeOfDay::Evening => Sky {
            color: Color::srgb(0.66, 0.45, 0.42),
            sun_at: Vec3::new(80.0, 24.0, 35.0),
            sun_color: Color::srgb(1.0, 0.62, 0.38),
            sun_lux: 2500.0,
            ambient_color: Color::srgb(0.78, 0.74, 1.0),
            ambient: 220.0,
        },
        TimeOfDay::Night => Sky {
            color: Color::srgb(0.035, 0.05, 0.10),
            sun_at: Vec3::new(-40.0, 80.0, 30.0),
            sun_color: Color::srgb(0.62, 0.72, 1.0),
            sun_lux: 420.0,
            ambient_color: Color::srgb(0.60, 0.70, 1.0),
            ambient: 190.0,
        },
    }
}

pub struct DaylightPlugin;

impl Plugin for DaylightPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Daylight>()
            .add_systems(
                Update,
                (
                    choose_time,
                    light_scene.run_if(|time: Res<Daylight>, net: Res<NetRes>| time.is_changed() || net.is_changed()),
                )
                    .chain()
                    .after(FrameSet::Start),
            )
            .configure_sets(Update, FrameSet::Apply.after(light_scene));
    }
}

/// A mission has its own time. In the sandbox it's the player's choice.
fn choose_time(game: Res<Game>, settings: Res<Settings>, mut daylight: ResMut<Daylight>) {
    daylight.set_if_neq(Daylight(game.mission().map_or(settings.time, |m| m.time)));
}

fn light_scene(
    daylight: Res<Daylight>,
    mut clear: ResMut<ClearColor>,
    mut ambient: ResMut<GlobalAmbientLight>,
    mut sun: Single<(&mut DirectionalLight, &mut Transform), With<Sun>>,
    mut fog: Query<&mut DistanceFog>,
    mut lamps: Query<&mut Visibility, With<AfterDark>>,
) {
    let sky = sky(daylight.0);
    clear.0 = sky.color;
    (ambient.color, ambient.brightness) = (sky.ambient_color, sky.ambient);
    let (light, place) = &mut *sun;
    (light.color, light.illuminance) = (sky.sun_color, sky.sun_lux);
    **place = Transform::from_translation(sky.sun_at).looking_at(Vec3::ZERO, Vec3::Y);
    for mut fog in &mut fog {
        fog.color = sky.color;
    }
    for mut visible in &mut lamps {
        *visible = if daylight.dark() { Visibility::Inherited } else { Visibility::Hidden };
    }
}
