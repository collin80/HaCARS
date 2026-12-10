//! HaCARs: the game.
//!
//! M1: one car drives a looped road through a small city. The player
//! watches its CAN bus in the tap panel and can pause, slow down or step
//! time. The same traffic is bridged to a SocketCAN interface (vcan0 by
//! default), so real tools see exactly what the game shows.

mod camera;
mod car_view;
mod controls;
mod devtools;
mod game;
mod mission;
mod scene;
mod sim;
mod sync;
mod ui;

use std::sync::Arc;

use bevy::prelude::*;
use bevy_egui::EguiPlugin;
use vehicle_sim::reference::kestrel_sparrow;
use vehicle_sim::{Vehicle, VehicleConfig};

use sim::car::CarSim;
use sim::runner::SimHandle;
use sim::track::Track;

const HELP: &str = "\
hacars: an educational game about reverse engineering CAN bus traffic

USAGE:
    hacars [OPTIONS]

OPTIONS:
        --vcan <IFACE>  Bridge the car's bus to this SocketCAN interface (default vcan0)
        --no-bridge     Don't bridge to SocketCAN
        --seed <N>      Random seed for the car's timing jitter (default 1)
    -h, --help          Show this help

Create vcan0 once with scripts/setup-vcan.sh. Then candump, cansend,
SavvyCAN and friends can see and talk to the car while you play.
";

struct Args {
    vcan: Option<String>,
    seed: u64,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args { vcan: Some("vcan0".into()), seed: 1 };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--vcan" => args.vcan = Some(it.next().ok_or("--vcan needs an interface name")?),
            "--no-bridge" => args.vcan = None,
            "--seed" => {
                let v = it.next().ok_or("--seed needs a value")?;
                args.seed = v.parse().map_err(|_| format!("invalid seed {v:?}"))?;
            }
            other => return Err(format!("unknown argument {other:?} (try --help)")),
        }
    }
    Ok(Some(args))
}

fn main() -> AppExit {
    let args = match parse_args() {
        Ok(Some(args)) => args,
        Ok(None) => {
            print!("{HELP}");
            return AppExit::Success;
        }
        Err(e) => {
            eprintln!("error: {e}");
            return AppExit::from_code(2);
        }
    };

    let track = Arc::new(Track::demo_loop());
    let vehicle = Vehicle::new(kestrel_sparrow(), VehicleConfig { seed: args.seed, ..Default::default() })
        .expect("reference layout is valid");
    let sim = SimHandle::spawn(CarSim::new(vehicle, Arc::clone(&track)), args.vcan);

    App::new()
        .insert_resource(ClearColor(scene::SKY_COLOR))
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window { title: "HaCARs".into(), resolution: (1600u32, 900u32).into(), ..default() }),
            ..default()
        }))
        .add_plugins(EguiPlugin::default())
        .insert_resource(sync::Sim(sim))
        .insert_resource(sync::TrackRes(track))
        .add_plugins((
            sync::SyncPlugin,
            scene::ScenePlugin,
            car_view::CarViewPlugin,
            camera::CameraPlugin,
            controls::ControlsPlugin,
            ui::UiPlugin,
            devtools::DevToolsPlugin,
            game::GamePlugin { seed: args.seed },
        ))
        .run()
}
