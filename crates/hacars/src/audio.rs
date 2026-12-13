//! What the player hears: the car on camera (engine, tyres, indicators) and the
//! console (clicks, right and wrong answers).
//!
//! It must be the car **on camera**, never the viewed tap: in the fleet missions
//! which tap belongs to which car is the question.
//!
//! The engine is made live (see `engine_sound.rs`). The other sounds are files in
//! `assets/sounds/`, made by `scripts/make-sounds.py`. The game works without them, and without a sound device.

use std::collections::HashMap;
use std::path::Path;

use bevy::audio::{AddAudioSource, Volume};
use bevy::prelude::*;
use vehicle_sim::dynamics::VehicleParams;

use crate::camera::{Focus, MainCamera};
use crate::engine_sound::{Controls, EngineSound};
use crate::game::Game;
use crate::scene::world;
use crate::settings::Settings;
use crate::sim::world::{CarId, EngineView};
use crate::sync::{FrameSet, Latest};

/// Something the player should hear about. They're collected in `Game::cues`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cue {
    Click,
    IndicatorOn,
    IndicatorOff,
    /// An objective is done.
    Solved,
    Wrong,
    /// The whole mission is done.
    Finished,
    /// The mission can't be finished any more.
    Failed,
}

impl Cue {
    const ALL: [Self; 7] =
        [Self::Click, Self::IndicatorOn, Self::IndicatorOff, Self::Solved, Self::Wrong, Self::Finished, Self::Failed];

    fn file(self) -> &'static str {
        match self {
            Self::Click => "sounds/click.wav",
            Self::IndicatorOn => "sounds/indicator_on.wav",
            Self::IndicatorOff => "sounds/indicator_off.wav",
            Self::Solved => "sounds/solved.wav",
            Self::Wrong => "sounds/wrong.wav",
            Self::Finished => "sounds/finished.wav",
            Self::Failed => "sounds/failed.wav",
        }
    }

    fn loudness(self) -> f32 {
        match self {
            Self::Click => 0.25,
            Self::IndicatorOn | Self::IndicatorOff => 0.5,
            _ => 0.6,
        }
    }

    /// The cues worth hearing out of one frame's. The last objective also finishes
    /// the mission, and most things happen because a button was clicked.
    fn worth_hearing(cues: &[Cue]) -> impl Iterator<Item = Cue> {
        let has = |c| cues.contains(&c);
        let drowned_out = move |c: Cue| match c {
            Cue::Click => cues.iter().any(|&c| c != Cue::Click),
            Cue::Solved => has(Cue::Finished),
            _ => false,
        };
        Self::ALL.into_iter().filter(move |&c| has(c) && !drowned_out(c))
    }
}

/// The title screen's song.
const SONG: &str = "sounds/Two_Magic_Wires.mp3";
/// The song is mastered far louder than the other sounds are made.
const SONG_LOUDNESS: f32 = 0.6;
/// How long it takes to fade in or out.
const FADE_SECS: f32 = 1.2;

#[derive(Resource)]
struct Song(Handle<AudioSource>);

/// The song while it plays, and how far it has faded in.
#[derive(Component, Default)]
struct Playing(f32);

/// Plays the song on the title screen, again and again, and fades it out when it's left.
///
/// Not with `PlaybackSettings::LOOP`: that keeps all of it decoded in memory.
fn play_song(
    mut commands: Commands,
    time: Res<Time<Real>>,
    game: Res<Game>,
    settings: Res<Settings>,
    song: Res<Song>,
    mut playing: Query<(Entity, &mut Playing, Option<&mut AudioSink>)>,
) {
    if game.at_title && playing.is_empty() {
        let quiet = PlaybackSettings::DESPAWN.with_volume(Volume::SILENT);
        commands.spawn((Playing::default(), AudioPlayer::new(song.0.clone()), quiet));
    }
    for (entity, mut faded, sink) in &mut playing {
        let step = time.delta_secs() / FADE_SECS;
        faded.0 = (faded.0 + if game.at_title { step } else { -step }).clamp(0.0, 1.0);
        if !game.at_title && faded.0 == 0.0 {
            commands.entity(entity).despawn();
        } else if let Some(mut sink) = sink {
            let volume = SONG_LOUDNESS * settings.music * settings.music * master(&settings);
            sink.set_volume(Volume::Linear(faded.0 * volume));
        }
    }
}

/// The sounds that never stop, only get louder and quieter.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
enum Hum {
    Engine,
    Road,
}

const ROAD: &str = "sounds/road.wav";

/// What there is to hear of a car.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Heard {
    rpm: f32,
    /// 0 to 1.
    throttle: f32,
    speed_kph: f32,
}

impl Heard {
    /// How loud a hum is, 0 to 1, and how fast it plays.
    fn mix(self, hum: Hum) -> (f32, f32) {
        match hum {
            // Its synth does the rest, from the revs and the throttle.
            Hum::Engine => (0.65, 1.0),
            Hum::Road => {
                let fast = (self.speed_kph / 110.0).clamp(0.0, 1.0);
                (0.7 * fast.powf(1.3), 0.7 + 0.6 * fast)
            }
        }
    }
}

/// Guesses at the engine of a car that's only simulated simply, by driving the
/// same automatic gearbox at its speed.
#[derive(Clone, Copy, Debug)]
struct Gearbox {
    gear: usize,
    rpm: f32,
}

impl Default for Gearbox {
    fn default() -> Self {
        Self { gear: 0, rpm: VehicleParams::default().idle_rpm as f32 }
    }
}

impl Gearbox {
    fn hear(&mut self, speed_kph: f64, accel: f64, dt: f32) -> Heard {
        let p = VehicleParams::default();
        let v = speed_kph / 3.6;
        let force = p.mass_kg * accel + p.drag_coeff * v * v + p.rolling_resistance_n;
        let limit = (p.max_power_w / v.max(1.0)).min(p.max_drive_force_n);
        let throttle = if v < 0.1 && accel <= 0.0 { 0.0 } else { (force / limit).clamp(0.0, 1.0) };
        let rpm_in = |gear: usize| p.engine_rpm_at(v, p.gear_ratios[gear]);
        while self.gear + 1 < p.gear_ratios.len() && rpm_in(self.gear) > 2200.0 + throttle * 3500.0 {
            self.gear += 1;
        }
        while self.gear > 0 && rpm_in(self.gear) < 1300.0 {
            self.gear -= 1;
        }
        let rpm = rpm_in(self.gear).max(p.idle_rpm + throttle * 1500.0).min(p.redline_rpm) as f32;
        self.rpm += (rpm - self.rpm) * (dt * 8.0).min(1.0);
        Heard { rpm: self.rpm, throttle: throttle as f32, speed_kph: speed_kph as f32 }
    }
}

/// How loud a car is from `distance` metres away. The chase camera is 10 m behind.
fn nearness(distance: f32) -> f32 {
    ((12.0 / distance.max(12.0)) - 0.04).max(0.0)
}

/// The master volume for a slider position. Squared, because ears aren't linear.
fn master(settings: &Settings) -> f32 {
    settings.volume * settings.volume
}

#[derive(Resource)]
struct Sounds(HashMap<Cue, Handle<AudioSource>>);

/// Tells the engine's synth what the car on camera is doing.
#[derive(Resource)]
struct Engine(Controls);

/// What was last heard of the car on camera.
#[derive(Default)]
struct Ear {
    car: Option<CarId>,
    gearbox: Gearbox,
    indicating: bool,
    /// How loud the car was, for changing it smoothly.
    loudness: HashMap<u8, f32>,
}

pub struct AudioPlugin;

impl Plugin for AudioPlugin {
    fn build(&self, app: &mut App) {
        // Scripted screenshots run with nobody there to listen (see `devtools.rs`).
        if std::env::var_os("HACARS_SHOTS").is_some() && std::env::var_os("HACARS_SOUND").is_none() {
            return;
        }
        app.add_audio_source::<EngineSound>();
        app.add_systems(Startup, load)
            .add_systems(Update, ((hear_car.in_set(FrameSet::Apply), play_cues).chain(), play_song));
    }
}

/// Where the asset files are: next to the program, or in the source tree while developing.
pub fn assets_dir() -> String {
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("assets")));
    match beside {
        Some(dir) if dir.is_dir() => dir.to_string_lossy().into_owned(),
        _ => Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").to_string_lossy().into_owned(),
    }
}

fn load(mut commands: Commands, server: Res<AssetServer>, mut engines: ResMut<Assets<EngineSound>>) {
    commands.insert_resource(Sounds(Cue::ALL.into_iter().map(|c| (c, server.load(c.file()))).collect()));
    commands.insert_resource(Song(server.load(SONG)));
    let road = PlaybackSettings::LOOP.with_volume(Volume::SILENT);
    commands.spawn((Hum::Road, AudioPlayer::new(server.load(ROAD)), road));

    let controls = Controls::new(VehicleParams::default().idle_rpm as f32, 0.0);
    // Not `LOOP`: it never ends by itself.
    let engine = PlaybackSettings::ONCE.with_volume(Volume::SILENT);
    commands.spawn((Hum::Engine, AudioPlayer(engines.add(EngineSound(controls.clone()))), engine));
    commands.insert_resource(Engine(controls));
}

#[allow(clippy::too_many_arguments)]
fn hear_car(
    time: Res<Time>,
    latest: Res<Latest>,
    focus: Res<Focus>,
    settings: Res<Settings>,
    engine: Res<Engine>,
    camera: Single<&Transform, With<MainCamera>>,
    mut ear: Local<Ear>,
    mut game: ResMut<Game>,
    mut hums: Query<(&Hum, &mut AudioSink)>,
) {
    let car = focus.target(&latest).and_then(|id| latest.view(id));
    let dt = time.delta_secs();
    if ear.car != car.map(|c| c.id) {
        ear.car = car.map(|c| c.id);
        ear.gearbox = Gearbox::default();
        ear.indicating = car.is_some_and(|c| c.lamps.left || c.lamps.right);
    }
    let heard = car.map(|c| match c.engine {
        EngineView::Real { rpm, throttle } => {
            Heard { rpm: rpm as f32, throttle: throttle as f32, speed_kph: c.speed_kph as f32 }
        }
        EngineView::Pulling(accel) => ear.gearbox.hear(c.speed_kph, accel, dt),
    });
    if let Some(heard) = heard {
        engine.0.set(heard.rpm, heard.throttle);
    }
    let near = car.map_or(0.0, |c| nearness(world(c.x, c.y, 0.0).distance(camera.translation)));

    if let Some(car) = car {
        let indicating = car.lamps.left || car.lamps.right;
        if indicating != ear.indicating {
            ear.indicating = indicating;
            if near > 0.3 {
                game.cues.push(if indicating { Cue::IndicatorOn } else { Cue::IndicatorOff });
            }
        }
    }

    for (hum, mut sink) in &mut hums {
        let (mut loud, speed) = heard.map_or((0.0, 1.0), |h| h.mix(*hum));
        loud *= near;
        if latest.control.paused {
            loud = 0.0;
        }
        let now = ear.loudness.entry(*hum as u8).or_default();
        *now += (loud - *now) * (dt * 10.0).min(1.0);
        sink.set_volume(Volume::Linear(*now * master(&settings)));
        sink.set_speed(speed.clamp(0.1, 4.0));
    }
}

fn play_cues(
    mut commands: Commands,
    mut game: ResMut<Game>,
    settings: Res<Settings>,
    server: Res<AssetServer>,
    sounds: Res<Sounds>,
) {
    if game.cues.is_empty() {
        return;
    }
    let cues = std::mem::take(&mut game.cues);
    let volume = master(&settings);
    if volume == 0.0 {
        return;
    }
    for cue in Cue::worth_hearing(&cues) {
        let sound = &sounds.0[&cue];
        if server.is_loaded(sound) {
            let settings = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(cue.loudness() * volume));
            commands.spawn((AudioPlayer::new(sound.clone()), settings));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_has_a_file() {
        for file in Cue::ALL.map(Cue::file).into_iter().chain([ROAD]) {
            let data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(file)).expect(file);
            assert_eq!((&data[..4], &data[8..12]), (&b"RIFF"[..], &b"WAVE"[..]), "{file}");
        }
    }

    #[test]
    fn the_song_can_be_decoded() {
        use bevy::audio::Decodable;
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(SONG);
        let song = AudioSource { bytes: std::fs::read(file).unwrap().into() };
        assert!(song.decoder().skip(44_100 * 2 * 5).take(44_100).any(|s| s.abs() > 0.05));
    }

    /// A tapped car must sound like an untapped one that drives the same way.
    #[test]
    fn the_guessed_engine_matches_the_real_one() {
        use vehicle_sim::{DriverInput, GearSelector, VehicleState, dynamics};
        let p = VehicleParams::default();
        let mut s = VehicleState::parked(0.0);
        let mut guess = Gearbox::default();
        let (mut off, mut n) = (0.0, 0);
        for ms in 0..40_000 {
            let (throttle, brake) = match ms {
                0..15_000 => (0.4, 0.0),
                15_000..25_000 => (0.1, 0.0),
                _ => (0.0, 0.15),
            };
            let input = DriverInput { selector: GearSelector::Drive, throttle, brake, ..Default::default() };
            let before = s.speed_mps;
            dynamics::step(&mut s, &input, &p, 0.001);
            if ms % 16 == 0 {
                let heard = guess.hear(s.speed_kph(), (s.speed_mps - before) / 0.001, 0.016);
                off += (f64::from(heard.rpm) - s.engine_rpm).abs();
                n += 1;
            }
        }
        let off = off / f64::from(n);
        assert!(off < 150.0, "{off:.0} rpm off on average");
    }

    #[test]
    fn a_standing_car_has_no_tyre_noise() {
        let heard = Heard { rpm: 750.0, throttle: 0.0, speed_kph: 0.0 };
        assert_eq!(heard.mix(Hum::Road).0, 0.0);
        assert!(heard.mix(Hum::Engine).0 > 0.0);
    }

    #[test]
    fn the_overview_is_quiet() {
        assert!(nearness(10.0) > 0.9 && nearness(40.0) > 0.2 && nearness(400.0) == 0.0);
    }

    #[test]
    fn one_thing_at_a_time() {
        let hear = |cues: &[Cue]| Cue::worth_hearing(cues).collect::<Vec<_>>();
        assert_eq!(hear(&[Cue::Click]), [Cue::Click]);
        assert_eq!(hear(&[Cue::Click, Cue::Wrong]), [Cue::Wrong]);
        assert_eq!(hear(&[Cue::Click, Cue::Solved, Cue::Finished]), [Cue::Finished]);
    }
}
