//! What the player has set up: how the game looks, and what the sandbox starts with.
//!
//! Kept apart from the saves, and shared by all of them.

use std::time::{Duration, Instant};

use bevy::light::{CascadeShadowConfig, DirectionalLightShadowMap};
use bevy::prelude::*;
use bevy::window::{PresentMode, PrimaryWindow};
use hacars_world::net::client::Login;
use serde::{Deserialize, Serialize};

use crate::mission::data::TimeOfDay;
use crate::scene::shadow_cascades;
use crate::sim::cities::CityType;
pub use crate::sim::scenario::MAX_TRAFFIC;
use crate::sim::scenario::{MissionCar, TRAFFIC};
use crate::store::{self, Loaded};
use crate::weather::Weather;

const FILE: &str = "settings";

/// Text sizes to choose from.
pub const TEXT_SCALES: [f32; 6] = [0.8, 0.9, 1.0, 1.15, 1.3, 1.5];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    /// No shadows, no smoothing.
    Low,
    #[default]
    Normal,
    /// Sharper shadows that reach further, and detailed cars and trees.
    High,
    /// And materials that reflect what's around them (`shine.rs`).
    Ultra,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Low, Self::Normal, Self::High, Self::Ultra];

    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Normal => "Normal",
            Self::High => "High",
            Self::Ultra => "Ultra",
        }
    }

    /// How many cars' headlights really light what's in front of them. The others
    /// only get a beam drawn on the road.
    pub fn headlights(self) -> usize {
        match self {
            Self::Low => 2,
            Self::Normal => 6,
            Self::High | Self::Ultra => 12,
        }
    }

    /// Whether cars and trees near the camera are finely modelled.
    pub fn detailed(self) -> bool {
        matches!(self, Self::High | Self::Ultra)
    }

    /// How far shadows reach in metres, and the size of their maps.
    fn shadows(self) -> Option<(f32, usize)> {
        match self {
            Self::Low => None,
            Self::Normal => Some((220.0, 2048)),
            Self::High | Self::Ultra => Some((350.0, 4096)),
        }
    }
}

#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)] // a setting the file doesn't have yet keeps its default
pub struct Settings {
    pub text_scale: f32,
    pub quality: Quality,
    /// Pictures per second at most. The display's own rate is the limit in any case.
    pub frame_limit: Option<u32>,
    /// 0 (silent) to 1.
    pub volume: f32,
    /// The title screen's song, 0 to 1, on top of the volume.
    pub music: f32,
    /// The music during the game, likewise.
    pub game_music: f32,
    /// Status colours that don't need red and green told apart.
    pub colour_blind: bool,
    /// The map over the 3-D view.
    pub minimap: bool,
    /// The player's car in the sandbox.
    pub car: MissionCar,
    /// The time of day in the sandbox.
    pub time: TimeOfDay,
    /// The weather everywhere, or a different one each time.
    pub weather: Option<Weather>,
    /// The sandbox's city. Each save has its own.
    pub city: u64,
    pub city_type: CityType,
    /// Cars driving around in the sandbox, besides the player's.
    pub traffic: usize,
    /// The server joined last, and as whom.
    pub server: String,
    pub player: String,
    pub team: String,
    /// What let us into an event there: the team's own code, once it has one.
    pub code: String,
}

impl Settings {
    /// Where to go and as whom, by what was typed last.
    pub fn login(&self) -> Login {
        let or = |typed: &str, usual: &str| if typed.trim().is_empty() { usual.into() } else { typed.to_string() };
        Login {
            server: self.server.clone(),
            name: or(&self.player, "Player"),
            team: or(&self.team, "Team"),
            code: self.code.clone(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            text_scale: 1.0,
            quality: Quality::default(),
            frame_limit: None,
            volume: 0.7,
            music: 0.8,
            game_music: 0.6,
            colour_blind: false,
            minimap: true,
            car: MissionCar::default(),
            time: TimeOfDay::default(),
            weather: None,
            city: 1,
            city_type: CityType::default(),
            traffic: TRAFFIC,
            server: String::new(),
            player: String::new(),
            team: String::new(),
            code: String::new(),
        }
    }
}

impl Settings {
    /// Loads the settings, or the defaults and what went wrong.
    pub fn load() -> (Self, Option<String>) {
        let Some(dir) = store::dir() else { return Default::default() };
        match store::load::<Self>(&dir, FILE) {
            Loaded::Missing => Default::default(),
            Loaded::Read(settings) => (settings.sane(), None),
            Loaded::SetAside { why, kept } => {
                let note = format!("Your settings couldn't be read, so they're back to the defaults ({why}).");
                (Self::default(), Some(format!("{note}\nThe old file is now {}", kept.display())))
            }
            Loaded::Stuck(why) => (Self::default(), Some(format!("Can't read your settings: {why}"))),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        store::save(&store::dir().ok_or("no home directory")?, FILE, self)
    }

    /// A number typed into the file mustn't make the game unusable.
    fn sane(mut self) -> Self {
        let (min, max) = (TEXT_SCALES[0], TEXT_SCALES[TEXT_SCALES.len() - 1]);
        self.text_scale = if self.text_scale.is_finite() { self.text_scale.clamp(min, max) } else { 1.0 };
        self.volume = if self.volume.is_finite() { self.volume.clamp(0.0, 1.0) } else { Self::default().volume };
        self.music = if self.music.is_finite() { self.music.clamp(0.0, 1.0) } else { Self::default().music };
        self.game_music =
            if self.game_music.is_finite() { self.game_music.clamp(0.0, 1.0) } else { Self::default().game_music };
        self.traffic = self.traffic.min(MAX_TRAFFIC);
        self.frame_limit = self.frame_limit.map(|limit| limit.max(FRAME_LIMITS[0]));
        self
    }
}

pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, apply_quality.run_if(resource_changed::<Settings>)).add_systems(Last, limit_frames);
    }
}

/// The limits to choose from, besides that of the display.
pub const FRAME_LIMITS: [u32; 4] = [30, 60, 90, 120];

/// How long to wait before the next picture, and when that's due. One that's late isn't made up
/// for by hurrying the next ones.
fn pace(due: Option<Instant>, now: Instant, limit: u32) -> (Duration, Instant) {
    // A hair faster than asked for: on a display with the same rate, that sets the pace, and
    // pictures don't miss their turn by a little.
    let period = Duration::from_secs_f64(0.99 / f64::from(limit));
    let due = due.map_or(now, |due| due.max(now)).min(now + period);
    (due - now, due + period)
}

/// Waits at the end of a picture, so that the next one begins with fresh input.
fn limit_frames(
    settings: Res<Settings>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut due: Local<Option<Instant>>,
) {
    // `HACARS_FPS` measures without any limit.
    let unleashed = windows.iter().any(|w| w.present_mode == PresentMode::AutoNoVsync);
    let Some(limit) = settings.frame_limit.filter(|_| !unleashed) else {
        *due = None;
        return;
    };
    let (wait, next) = pace(*due, Instant::now(), limit);
    std::thread::sleep(wait);
    *due = Some(next);
}

fn apply_quality(
    settings: Res<Settings>,
    mut map: ResMut<DirectionalLightShadowMap>,
    mut sun: Query<(&mut DirectionalLight, &mut CascadeShadowConfig)>,
    // Cameras that draw to the same window have to agree on this.
    mut cameras: Query<&mut Msaa, (Without<crate::shine::MirrorCamera>, Without<crate::puddles::PuddleCamera>)>,
) {
    let shadows = settings.quality.shadows();
    for (mut light, mut cascades) in &mut sun {
        light.shadow_maps_enabled = shadows.is_some();
        if let Some((distance, size)) = shadows {
            *cascades = shadow_cascades(distance);
            map.size = size;
        }
    }
    let msaa = if settings.quality == Quality::Low { Msaa::Off } else { Msaa::Sample4 };
    for mut camera in &mut cameras {
        camera.set_if_neq(msaa);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_from_other_versions_load() {
        // Fewer settings than now, and one nobody knows any more.
        let s: Settings = ron::from_str("(car: Lanner, gone: 3)").unwrap();
        assert_eq!(s, Settings { car: MissionCar::Lanner, ..Default::default() });
        let text = ron::ser::to_string_pretty(&s, ron::ser::PrettyConfig::default()).unwrap();
        assert_eq!(ron::from_str::<Settings>(&text).unwrap(), s);
    }

    #[test]
    fn a_limit_spaces_pictures_evenly() {
        let start = Instant::now();
        let work = Duration::from_millis(4);
        let (mut now, mut due) = (start, None);
        for _ in 0..61 {
            let (wait, next) = pace(due, now, 60);
            (now, due) = (now + wait + work, Some(next));
        }
        let secs = (now - work - start).as_secs_f64();
        assert!((0.97..1.0).contains(&secs), "{secs}");
        // After a long one, the next comes at once, and the one after that in its time.
        let (wait, next) = pace(due, now + Duration::from_secs(1), 60);
        assert_eq!(wait, Duration::ZERO);
        assert!(next > now + Duration::from_secs(1));
    }

    #[test]
    fn silly_text_sizes_are_corrected() {
        for (typed, used) in [(0.0, 0.8), (99.0, 1.5), (1.15, 1.15), (f32::NAN, 1.0)] {
            assert_eq!(Settings { text_scale: typed, ..Default::default() }.sane().text_scale, used);
        }
    }

    #[test]
    fn silly_volumes_are_corrected() {
        for (typed, used) in [(-1.0, 0.0), (50.0, 1.0), (0.3, 0.3), (f32::NAN, 0.7)] {
            assert_eq!(Settings { volume: typed, ..Default::default() }.sane().volume, used);
        }
    }
}
