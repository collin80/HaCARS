//! What the player hears: the car on camera (engine, tyres, indicators, horn, wipers), crashes and
//! splashes near it, the rain, and the
//! console (clicks, right and wrong answers), with quiet music behind it.
//!
//! It must be the car **on camera**, never the viewed tap: in the fleet missions
//! which tap belongs to which car is the question.
//!
//! The engine is made live (see `engine_sound.rs`). The other sounds are files in
//! `assets/sounds/`, made by `scripts/make-sounds.py`. The game works without them, and without a sound device.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::audio::{AddAudioSource, Volume};
use bevy::prelude::*;
use vehicle_sim::dynamics::VehicleParams;
use vehicle_sim::rng::SimRng;

use crate::camera::{Focus, MainCamera};
use crate::engine_sound::{Controls, EngineSound};
use crate::game::Game;
use crate::scene::world;
use crate::settings::Settings;
use crate::sim::world::{Body, CarId, EngineView, HornView, KnockView};
use crate::splash::Noises;
use crate::sync::{FrameSet, Latest};
use crate::weather::Weather;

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
    /// And with it, its act.
    ActDone,
    /// The mission can't be finished any more.
    Failed,
}

impl Cue {
    const ALL: [Self; 8] = [
        Self::Click,
        Self::IndicatorOn,
        Self::IndicatorOff,
        Self::Solved,
        Self::Wrong,
        Self::Finished,
        Self::ActDone,
        Self::Failed,
    ];

    fn file(self) -> &'static str {
        match self {
            Self::Click => "sounds/click.wav",
            Self::IndicatorOn => "sounds/indicator_on.wav",
            Self::IndicatorOff => "sounds/indicator_off.wav",
            Self::Solved => "sounds/solved.wav",
            Self::Wrong => "sounds/wrong.wav",
            Self::Finished => "sounds/finished.wav",
            Self::ActDone => "sounds/act_done.wav",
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
/// What plays during the game, and how loud. They're mastered up to 7 dB apart; with these
/// they're equally loud (-20 LUFS), and well below the title screen's song.
const TRACKS: [(&str, f32); 4] = [
    ("sounds/99instrumentals-acoustic-guitar-648253.mp3", 0.62),
    ("sounds/ebunny-celtic-dream-guitar-loop-647116.mp3", 0.72),
    ("sounds/musicdream-emotional-dramatic-chamber-strings-648291.mp3", 0.50),
    ("sounds/osynthw-80s-vice-synthwave-647709.mp3", 0.31),
];
/// How long it takes to fade in or out.
const FADE_SECS: f32 = 1.2;

/// The music, and the order the game's tracks are played in.
#[derive(Resource)]
struct Music {
    song: Handle<AudioSource>,
    tracks: [Handle<AudioSource>; TRACKS.len()],
    order: Shuffle,
}

/// Plays all the tracks in a random order, then all of them in another.
struct Shuffle {
    rng: SimRng,
    left: Vec<usize>,
    last: Option<usize>,
}

impl Shuffle {
    fn new(seed: u64) -> Self {
        Self { rng: SimRng::new(seed), left: Vec::new(), last: None }
    }

    /// The next track, never the one that has just been played.
    fn next(&mut self) -> usize {
        if self.left.is_empty() {
            self.left = (0..TRACKS.len()).collect();
        }
        let choices: Vec<usize> = (0..self.left.len()).filter(|&i| Some(self.left[i]) != self.last).collect();
        let pick = choices[self.rng.below(choices.len() as u64) as usize];
        let track = self.left.swap_remove(pick);
        self.last = Some(track);
        track
    }
}

/// A piece of music while it plays.
#[derive(Component)]
struct Playing {
    /// The title screen's song, not one of the game's tracks.
    title: bool,
    loudness: f32,
    /// How far it has faded in.
    faded: f32,
}

/// Plays the song on the title screen, again and again, and the tracks during the game.
/// What doesn't belong where the player is now fades out.
///
/// Not with `PlaybackSettings::LOOP`: that keeps all of it decoded in memory.
fn play_music(
    mut commands: Commands,
    time: Res<Time<Real>>,
    game: Res<Game>,
    settings: Res<Settings>,
    mut music: ResMut<Music>,
    mut playing: Query<(Entity, &mut Playing, Option<&mut AudioSink>)>,
) {
    let title = game.at_title;
    // One that has ended is gone, and then the next begins.
    if !playing.iter().any(|(_, p, _)| p.title == title) {
        let (source, loudness) = if title {
            (music.song.clone(), SONG_LOUDNESS)
        } else {
            let track = music.order.next();
            (music.tracks[track].clone(), TRACKS[track].1)
        };
        let quiet = PlaybackSettings::DESPAWN.with_volume(Volume::SILENT);
        commands.spawn((Playing { title, loudness, faded: 0.0 }, AudioPlayer::new(source), quiet));
    }
    for (entity, mut piece, sink) in &mut playing {
        let wanted = piece.title == title;
        let step = time.delta_secs() / FADE_SECS;
        piece.faded = (piece.faded + if wanted { step } else { -step }).clamp(0.0, 1.0);
        if !wanted && piece.faded == 0.0 {
            commands.entity(entity).despawn();
        } else if let Some(mut sink) = sink {
            let slider = if piece.title { settings.music } else { settings.game_music };
            let volume = piece.loudness * slider * slider * master(&settings);
            sink.set_volume(Volume::Linear(piece.faded * volume));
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

/// Even the shortest honk is heard for this long.
const SHORTEST_HONK_SECS: f32 = 0.15;
/// An ordinary horn fades this fast, or it would end with a click.
const HORN_FADE_SECS: f32 = 0.03;
const HORN_LOUDNESS: f32 = 0.8;

const BODIES: [Body; 4] = [Body::Hatchback, Body::Sedan, Body::Wagon, Body::Van];

fn horn_file(body: Body) -> &'static str {
    match body {
        Body::Hatchback => "sounds/horn_hatchback.wav",
        Body::Sedan => "sounds/horn_sedan.wav",
        Body::Wagon => "sounds/horn_wagon.wav",
        Body::Van => "sounds/horn_van.wav",
    }
}

/// A van has a musical horn, which plays its tune to the end. The others sound for as long
/// as they're told to.
fn plays_a_tune(body: Body) -> bool {
    body == Body::Van
}

#[derive(Resource)]
struct Horns([Handle<AudioSource>; 4]);

/// A horn while it sounds, and how far it has faded out.
#[derive(Component)]
struct Honking {
    car: CarId,
    tune: bool,
    left: f32,
}

/// Decides when the horn of the car on camera begins, and until when it's held.
#[derive(Default)]
struct HornEar {
    car: Option<CarId>,
    honks: u32,
    /// How long the last honk still has to be heard, at least.
    held: f32,
}

impl HornEar {
    /// Whether the horn is to be heard now. A honk that has come and gone since the last
    /// look counts, but not one from before the camera was on this car.
    fn listen(&mut self, car: Option<(CarId, HornView)>, dt: f32) -> bool {
        self.held = (self.held - dt).max(0.0);
        let Some((id, horn)) = car else {
            *self = Self::default();
            return false;
        };
        if self.car != Some(id) {
            *self = Self { car: Some(id), honks: horn.honks, held: 0.0 };
        }
        // Fewer than before: the car was untapped or the game began again.
        if horn.honks > self.honks {
            self.held = SHORTEST_HONK_SECS;
        }
        self.honks = horn.honks;
        horn.sounding || self.held > 0.0
    }
}

/// Sounds the horn of the car on camera. Which horn it is depends on the body: the bus only
/// says that it's pressed.
#[allow(clippy::too_many_arguments)]
fn hear_horn(
    mut commands: Commands,
    time: Res<Time<Real>>,
    latest: Res<Latest>,
    focus: Res<Focus>,
    settings: Res<Settings>,
    horns: Res<Horns>,
    camera: Single<&Transform, With<MainCamera>>,
    mut ear: Local<HornEar>,
    mut sounding: Query<(Entity, &mut Honking, Option<&mut AudioSink>)>,
) {
    let car = focus.target(&latest).and_then(|id| latest.view(id));
    let paused = latest.control.paused;
    let dt = if paused { 0.0 } else { time.delta_secs() };
    let on = ear.listen(car.map(|c| (c.id, c.horn)), dt);
    let near = car.map_or(0.0, |c| nearness(world(c.x, c.y, c.z as f32).distance(camera.translation)));

    let mut busy = false;
    for (entity, mut honk, sink) in &mut sounding {
        if car.map(|c| c.id) != Some(honk.car) {
            commands.entity(entity).despawn();
            continue;
        }
        if !honk.tune {
            let step = dt / HORN_FADE_SECS;
            honk.left = if on { 1.0 } else { honk.left - step };
            if honk.left <= 0.0 {
                commands.entity(entity).despawn();
                continue;
            }
        }
        busy = true;
        if let Some(mut sink) = sink {
            sink.set_volume(Volume::Linear(honk.left * near * HORN_LOUDNESS * master(&settings)));
            if paused { sink.pause() } else { sink.play() }
        }
    }
    if let Some(car) = car.filter(|_| on && !busy && !paused) {
        let tune = plays_a_tune(car.look.body);
        // The tune's entity goes when it's over, and then it can begin again.
        let playback = if tune { PlaybackSettings::DESPAWN } else { PlaybackSettings::LOOP };
        let volume = Volume::Linear(near * HORN_LOUDNESS * master(&settings));
        let source = horns.0[car.look.body as usize].clone();
        let honk = Honking { car: car.id, tune, left: 1.0 };
        commands.spawn((honk, AudioPlayer::new(source), playback.with_volume(volume)));
    }
}

/// A crash, and a bump that's hardly more than a touch.
const CRASH: &str = "sounds/crash.wav";
const BUMP: &str = "sounds/bump.wav";
/// From this change of speed (m/s) on it's a crash, and at this one it's as loud as it gets.
const CRASH_MPS: f32 = 3.0;
const LOUDEST_MPS: f32 = 6.0;
const CRASH_LOUDNESS: f32 = 1.0;
/// Two cars that hit each other make one sound, and so does a car that bumps along a wall.
const CRASH_APART_SECS: f32 = 0.12;

#[derive(Resource)]
struct Crashes {
    crash: Handle<AudioSource>,
    bump: Handle<AudioSource>,
}

/// Counts the knocks of every car, to notice new ones.
#[derive(Default)]
struct KnockEar {
    counts: HashMap<CarId, u32>,
    rest: f32,
}

impl KnockEar {
    /// The loudest new knock: how hard it was, and how near. `cars` are all there are, each
    /// with how near it is. One that's seen for the first time isn't news.
    fn listen(&mut self, cars: impl Iterator<Item = (CarId, KnockView, f32)>, dt: f32) -> Option<(f32, f32)> {
        self.rest = (self.rest - dt).max(0.0);
        let mut loudest: Option<(f32, f32)> = None;
        let mut counts = HashMap::new();
        for (id, knock, near) in cars {
            let news = self.counts.get(&id).is_some_and(|&before| knock.count > before);
            if news && near > 0.0 && loudest.is_none_or(|(s, n)| knock.strength * near > s * n) {
                loudest = Some((knock.strength, near));
            }
            counts.insert(id, knock.count);
        }
        self.counts = counts;
        let heard = loudest.filter(|_| self.rest == 0.0);
        if heard.is_some() {
            self.rest = CRASH_APART_SECS;
        }
        heard
    }
}

/// Lets crashes be heard, anybody's, by how hard and how near they are.
fn hear_crashes(
    mut commands: Commands,
    time: Res<Time<Real>>,
    latest: Res<Latest>,
    settings: Res<Settings>,
    crashes: Res<Crashes>,
    camera: Single<&Transform, With<MainCamera>>,
    mut ear: Local<KnockEar>,
) {
    let near = |c: &crate::sim::world::CarView| nearness(world(c.x, c.y, c.z as f32).distance(camera.translation));
    let cars = latest.cars.iter().map(|c| (c.id, c.knocks, near(c)));
    let Some((strength, near)) = ear.listen(cars, time.delta_secs()) else { return };
    let source = if strength < CRASH_MPS { &crashes.bump } else { &crashes.crash };
    let force = (strength / LOUDEST_MPS).clamp(0.15, 1.0).sqrt();
    let volume = force * near * CRASH_LOUDNESS * master(&settings);
    if volume < 0.005 {
        return;
    }
    // Harder hits sound deeper, and no two quite the same.
    let pitch = 1.15 - 0.25 * force + (strength * 37.0).sin() * 0.06;
    let playback = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(volume)).with_speed(pitch);
    commands.spawn((AudioPlayer::new(source.clone()), playback));
}

/// Tyres sliding under hard braking. Heard from any car near the camera, like crashes.
/// (Only someone at the wheel brakes so hard: the traffic never does, so it gives
/// nothing away about which car is tapped.)
const SCREECH: &str = "sounds/screech.wav";
const SCREECH_LOUDNESS: f32 = 0.75;

#[derive(Component)]
struct Screech;

/// How loud tyres squeal (0 to 1) that slip by `slip` (see `CarView::tyre_slip`) at
/// `speed_kph`, and how fast to play it.
fn squeal(slip: f32, speed_kph: f32) -> (f32, f32) {
    // Tyres always slip a little. They squeal past that, so ABS makes them chatter.
    let sliding = ((slip - 0.05) / 0.2).clamp(0.0, 1.0);
    let fast = (speed_kph / 60.0).clamp(0.0, 1.0);
    (sliding * fast.sqrt(), 0.85 + 0.25 * fast)
}

fn hear_screech(
    time: Res<Time>,
    latest: Res<Latest>,
    settings: Res<Settings>,
    camera: Single<&Transform, With<MainCamera>>,
    mut sinks: Query<&mut AudioSink, With<Screech>>,
    mut now: Local<f32>,
) {
    let (loud, pitch) = latest
        .cars
        .iter()
        .filter(|c| c.tyre_slip > 0.0)
        .map(|c| {
            let (loud, pitch) = squeal(c.tyre_slip, c.speed_kph as f32);
            (loud * nearness(world(c.x, c.y, c.z as f32).distance(camera.translation)), pitch)
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or((0.0, 1.0));
    let loud = if latest.control.paused { 0.0 } else { loud };
    // It starts at once and dies away a little more slowly.
    let rate = if loud > *now { 40.0 } else { 12.0 };
    *now += (loud - *now) * (time.delta_secs() * rate).min(1.0);
    for mut sink in &mut sinks {
        sink.set_volume(Volume::Linear(*now * SCREECH_LOUDNESS * master(&settings)));
        sink.set_speed(pitch);
    }
}

/// Rain, everywhere, and the hiss of the wet road under the car on camera. Both never stop.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
enum Wet {
    Rain,
    Road,
}

const RAIN: &str = "sounds/rain.wav";
const WET_ROAD: &str = "sounds/wet_road.wav";
/// Splashes through a puddle, each a little different, or one hears that they repeat.
const SPLASHES: [&str; 4] =
    ["sounds/splash_1.wav", "sounds/splash_2.wav", "sounds/splash_3.wav", "sounds/splash_4.wav"];
/// One stroke of a wiper.
const WIPER: &str = "sounds/wiper.wav";
const RAIN_LOUDNESS: f32 = 0.30;
const WET_ROAD_LOUDNESS: f32 = 0.34;
const SPLASH_LOUDNESS: f32 = 0.48;
const WIPER_LOUDNESS: f32 = 0.16;
/// Puddles come one after the other, and their splashes run into each other. Closer together
/// they'd sound like a beat.
const SPLASH_APART_SECS: f32 = 0.45;

#[derive(Resource)]
struct Splashes {
    splashes: [Handle<AudioSource>; 4],
    wiper: Handle<AudioSource>,
}

/// How loud it rains for someone `height` metres up: quieter from far above the roofs.
fn rain_at(height: f32) -> f32 {
    (40.0 / height.max(40.0)).max(0.25)
}

/// How loud the wet road is (0 to 1) at `speed_kph`, and how fast to play it.
fn hiss(speed_kph: f32) -> (f32, f32) {
    let fast = (speed_kph / 110.0).clamp(0.0, 1.0);
    // Only a little faster, or it gets shrill.
    (fast.powf(0.9), 0.92 + 0.16 * fast)
}

#[allow(clippy::too_many_arguments)]
fn hear_water(
    mut commands: Commands,
    time: Res<Time>,
    latest: Res<Latest>,
    focus: Res<Focus>,
    settings: Res<Settings>,
    weather: Res<Weather>,
    noises: Res<Noises>,
    splashes: Res<Splashes>,
    camera: Single<&Transform, With<MainCamera>>,
    mut sinks: Query<(&Wet, &mut AudioSink)>,
    mut now: Local<[f32; 2]>,
    (mut rest, mut last): (Local<f32>, Local<usize>),
) {
    let near = |at: Vec3| nearness(at.distance(camera.translation));
    let car = focus.target(&latest).and_then(|id| latest.view(id));
    let car = car.map(|c| (c.speed_kph as f32, near(world(c.x, c.y, c.z as f32))));
    let dt = time.delta_secs();
    for (wet, mut sink) in &mut sinks {
        let (loud, speed) = match wet {
            Wet::Rain if *weather == Weather::Rain => (RAIN_LOUDNESS * rain_at(camera.translation.y), 1.0),
            Wet::Road if weather.wet() => car.map_or((0.0, 1.0), |(kph, near)| {
                let (loud, speed) = hiss(kph);
                (loud * near * WET_ROAD_LOUDNESS, speed)
            }),
            _ => (0.0, 1.0),
        };
        let loud = if latest.control.paused { 0.0 } else { loud };
        let now = &mut now[*wet as usize];
        *now += (loud - *now) * (dt * 6.0).min(1.0);
        sink.set_volume(Volume::Linear(*now * master(&settings)));
        sink.set_speed(speed);
    }

    *rest = (*rest - dt).max(0.0);
    let mut once = |source: &Handle<AudioSource>, loud: f32, speed: f32| {
        let volume = loud * master(&settings);
        if volume > 0.005 {
            let playback = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(volume)).with_speed(speed);
            commands.spawn((AudioPlayer::new(source.clone()), playback));
        }
    };
    if let Some((at, heavy)) = noises.splash.filter(|_| *rest == 0.0) {
        *rest = SPLASH_APART_SECS;
        // Heavier ones are deeper, and none is like the one before.
        let chance = (at.x * 7.0 + at.z * 3.0).sin();
        let speed = 1.05 - 0.2 * heavy + 0.06 * chance;
        *last = (*last + 1 + usize::from(chance > 0.0)) % SPLASHES.len();
        once(&splashes.splashes[*last], (0.25 + 0.75 * heavy) * near(at) * SPLASH_LOUDNESS, speed);
    }
    if noises.wiper {
        once(&splashes.wiper, car.map_or(0.0, |(_, near)| near) * WIPER_LOUDNESS, 1.0);
    }
}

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
            Hum::Engine => (0.28 * (self.rpm / 400.0).clamp(0.0, 1.0), 1.0),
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
        app.add_systems(Startup, load).add_systems(
            Update,
            (
                (hear_car.in_set(FrameSet::Apply), play_cues).chain(),
                (hear_horn, hear_crashes, hear_screech, hear_water).in_set(FrameSet::Apply),
                play_music,
            ),
        );
    }
}

fn load(mut commands: Commands, server: Res<AssetServer>, mut engines: ResMut<Assets<EngineSound>>) {
    commands.insert_resource(Sounds(Cue::ALL.into_iter().map(|c| (c, server.load(c.file()))).collect()));
    commands.insert_resource(Horns(BODIES.map(|b| server.load(horn_file(b)))));
    commands.insert_resource(Crashes { crash: server.load(CRASH), bump: server.load(BUMP) });
    // The order has nothing to do with the world, so it may differ every time.
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_nanos() as u64);
    commands.insert_resource(Music {
        song: server.load(SONG),
        tracks: TRACKS.map(|(file, _)| server.load(file)),
        order: Shuffle::new(seed),
    });
    let road = PlaybackSettings::LOOP.with_volume(Volume::SILENT);
    commands.spawn((Hum::Road, AudioPlayer::new(server.load(ROAD)), road));
    commands.insert_resource(Splashes { splashes: SPLASHES.map(|file| server.load(file)), wiper: server.load(WIPER) });
    for (wet, file) in [(Wet::Rain, RAIN), (Wet::Road, WET_ROAD)] {
        commands.spawn((wet, AudioPlayer::new(server.load(file)), road));
    }
    let screech = PlaybackSettings::LOOP.with_volume(Volume::SILENT);
    commands.spawn((Screech, AudioPlayer::new(server.load(SCREECH)), screech));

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
    let near = car.map_or(0.0, |c| nearness(world(c.x, c.y, c.z as f32).distance(camera.translation)));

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

/// All that belongs to a car or the weather.
#[cfg(test)]
const OUTSIDE: [&str; 7] = [ROAD, SCREECH, CRASH, BUMP, RAIN, WET_ROAD, WIPER];

/// Every sound and song, for the tests.
#[cfg(test)]
pub fn files() -> impl Iterator<Item = &'static str> {
    let effects = Cue::ALL.map(Cue::file).into_iter().chain(BODIES.map(horn_file)).chain(OUTSIDE).chain(SPLASHES);
    effects.chain([SONG]).chain(TRACKS.map(|(file, _)| file))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn every_sound_has_a_file() {
        for file in Cue::ALL.map(Cue::file).into_iter().chain(BODIES.map(horn_file)).chain(OUTSIDE).chain(SPLASHES) {
            let data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(file)).expect(file);
            assert_eq!((&data[..4], &data[8..12]), (&b"RIFF"[..], &b"WAVE"[..]), "{file}");
        }
    }

    #[test]
    fn every_body_has_its_own_horn() {
        for (i, body) in BODIES.into_iter().enumerate() {
            assert_eq!(body as usize, i);
        }
    }

    #[test]
    fn horns_are_heard_once_each() {
        let horn = |sounding, honks| Some((7, HornView { sounding, honks }));
        let mut ear = HornEar::default();
        assert!(!ear.listen(horn(false, 3), 0.02), "those were before the camera came");
        assert!(ear.listen(horn(false, 4), 0.02), "it came and went between two looks");
        assert!(ear.listen(horn(false, 4), 0.1) && !ear.listen(horn(false, 4), 0.1));
        assert!(ear.listen(horn(true, 5), 0.02) && ear.listen(horn(true, 5), 10.0), "as long as it's held");
        assert!(!ear.listen(horn(false, 5), 0.02));
        assert!(!ear.listen(horn(false, 0), 0.02), "tapped again");
        assert!(ear.listen(Some((8, HornView { sounding: true, honks: 1 })), 0.02), "it was honking already");
        assert!(!ear.listen(None, 0.02));
    }

    #[test]
    fn a_crash_is_heard_once() {
        let knock = |count, strength| KnockView { count, strength };
        let mut ear = KnockEar::default();
        assert_eq!(ear.listen([(1, knock(4, 9.0), 1.0)].into_iter(), 0.02), None, "before the camera came");
        let both = [(1, knock(5, 5.0), 1.0), (2, knock(1, 6.0), 0.9)];
        assert_eq!(ear.listen([(1, knock(4, 9.0), 1.0), (2, knock(0, 0.0), 0.9)].into_iter(), 0.02), None);
        assert_eq!(ear.listen(both.into_iter(), 0.02), Some((6.0, 0.9)), "two cars, one sound");
        assert_eq!(ear.listen(both.into_iter(), 0.5), None);
        assert_eq!(ear.listen([(1, knock(6, 2.0), 0.0)].into_iter(), 0.02), None, "too far away");
    }

    #[test]
    fn the_music_can_be_decoded() {
        use bevy::audio::Decodable;
        for file in TRACKS.map(|(file, _)| file).into_iter().chain([SONG]) {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join(file);
            let music = AudioSource { bytes: std::fs::read(path).expect(file).into() };
            assert!(music.decoder().skip(44_100 * 2 * 5).take(44_100 * 2).any(|s| s.abs() > 0.02), "{file}");
        }
    }

    #[test]
    fn tracks_are_shuffled() {
        let mut orders = std::collections::HashSet::new();
        for seed in 0..50 {
            let mut shuffle = Shuffle::new(seed);
            let played: Vec<usize> = (0..TRACKS.len() * 5).map(|_| shuffle.next()).collect();
            assert!(played.windows(2).all(|w| w[0] != w[1]), "twice in a row: {played:?}");
            for round in played.chunks(TRACKS.len()) {
                let mut round = round.to_vec();
                round.sort_unstable();
                assert_eq!(round, (0..TRACKS.len()).collect::<Vec<_>>(), "each once before any again");
            }
            orders.insert(played);
        }
        assert!(orders.len() > 40);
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
