//! Developer tools: scripted screenshots, for checking the game's look
//! without anyone at the keyboard.
//!
//! ```sh
//! HACARS_SHOTS="6,chase,ids,/tmp/a.png;10,overview,log,/tmp/b.png" cargo run -p hacars
//! ```
//!
//! Each `;`-separated shot is `seconds,camera,tab,path`, where `camera` is
//! chase, orbit or overview, and `tab` is ids or log. The game exits one
//! second after the last shot.

use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};

use crate::camera::{CameraMode, CameraRig};
use crate::ui::{Tab, UiState};

pub struct DevToolsPlugin;

impl Plugin for DevToolsPlugin {
    fn build(&self, app: &mut App) {
        let Ok(spec) = std::env::var("HACARS_SHOTS") else {
            return;
        };
        match parse(&spec) {
            Ok(shots) => {
                app.insert_resource(ShotPlan { shots, next: 0 }).add_systems(Update, take_shots);
            }
            Err(e) => eprintln!("HACARS_SHOTS ignored: {e}"),
        }
    }
}

struct Shot {
    at_secs: f32,
    camera: CameraMode,
    tab: Tab,
    path: String,
}

#[derive(Resource)]
struct ShotPlan {
    shots: Vec<Shot>,
    next: usize,
}

fn parse(spec: &str) -> Result<Vec<Shot>, String> {
    spec.split(';')
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let parts: Vec<&str> = s.split(',').map(str::trim).collect();
            let [at, camera, tab, path] = parts[..] else {
                return Err(format!("expected seconds,camera,tab,path in {s:?}"));
            };
            Ok(Shot {
                at_secs: at.parse().map_err(|_| format!("bad seconds {at:?}"))?,
                camera: match camera {
                    "chase" => CameraMode::Chase,
                    "orbit" => CameraMode::Orbit,
                    "overview" => CameraMode::Overview,
                    _ => return Err(format!("bad camera {camera:?}")),
                },
                tab: match tab {
                    "ids" => Tab::Ids,
                    "log" => Tab::Log,
                    _ => return Err(format!("bad tab {tab:?}")),
                },
                path: path.to_string(),
            })
        })
        .collect()
}

fn take_shots(
    mut commands: Commands,
    time: Res<Time>,
    mut plan: ResMut<ShotPlan>,
    mut rig: ResMut<CameraRig>,
    mut ui: ResMut<UiState>,
    mut exit: MessageWriter<AppExit>,
) {
    let t = time.elapsed_secs();
    let Some(shot) = plan.shots.get(plan.next) else {
        if plan.shots.last().is_none_or(|s| t > s.at_secs + 1.0) {
            exit.write(AppExit::Success);
        }
        return;
    };
    // Switch camera and tab a second early, so the chase camera can settle.
    if t > shot.at_secs - 1.0 {
        rig.mode = shot.camera;
        ui.tab = shot.tab;
    }
    if t >= shot.at_secs {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(shot.path.clone()));
        plan.next += 1;
    }
}
