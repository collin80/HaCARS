//! HaCARs: the game.
//!
//! A generated city full of traffic. The player taps cars' CAN buses and
//! works on them in the console: pause, slow down or step time, decode,
//! inject. The viewed bus is bridged to a SocketCAN interface (vcan0 by
//! default), so real tools see exactly what the game shows.

// A game started from the Start menu has no use for a console window. Release builds on
// Windows have none, so what they print isn't seen: a debug build shows it.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audio;
mod camera;
mod car_view;
mod controls;
mod daylight;
mod devtools;
mod engine_sound;
mod game;
mod online;
mod pack;
mod programs;
mod puddles;
mod saves;
mod scene;
mod settings;
mod shine;
mod splash;
mod store;
mod sync;
mod ui;
mod weather;

use std::sync::Arc;

use bevy::app::TaskPoolOptions;
use bevy::prelude::*;
use bevy_egui::EguiPlugin;
use hacars_world::{mission, sim};
use mission::progress::Progress;
use saves::Slot;
use sim::cities::{City, CityType};
use sim::roads::RoadNetwork;
use sim::scenario::{MissionCar, TRAFFIC};

const HELP: &str = "\
hacars: an educational game about reverse engineering CAN bus traffic

USAGE:
    hacars [OPTIONS]

OPTIONS:
        --vcan <IFACES> Bridge to these SocketCAN interfaces (default vcan0). One
                        interface carries the bus shown in the console. Several,
                        separated by commas, carry the car's first, second...
                        bus: --vcan vcan0,vcan1,vcan2
        --no-bridge     Don't bridge to SocketCAN
        --connect <HOST[:PORT]>
                        Join a team on this computer, where hacars_server runs
        --name <NAME>   Your name there (default: the one used last)
        --team <TEAM>   The team to join. Whoever names the same one plays together
        --code <CODE>   If an event is held there: its code to enter with a new team,
                        or your team's to join it
    These go straight into the sandbox, with the save last played if there is one:
        --seed <N>      Random seed for traffic and bus timing (default 1)
        --city <N>      Which generated city to play in, whatever the save says
        --city-type <TYPE>
                        What kind of city: harbor, suburbs, country, crossing or metro
        --traffic <N>   Cars driving around besides yours (default 40; a metropolis has twice as many)
        --car <CAR>     Your car in the sandbox, whatever the settings say:
                        sparrow, merlin, or lanner (CAN FD)
    -h, --help          Show this help

Create vcan0 once with scripts/setup-vcan.sh. Then candump, cansend,
SavvyCAN and friends can see and talk to the car while you play.
";

/// Threads that Bevy shares its systems' work among, at most. It would take nearly all there
/// are, but the pieces are so small that many threads spend more time waking up and fighting
/// over them than working: on a processor with 24, 16 of them make half the frames 4 do.
const WORKERS: usize = 4;

fn threads() -> TaskPoolOptions {
    let mut options = TaskPoolOptions::default();
    options.compute.max_threads = WORKERS;
    options
}

struct Args {
    vcan: Vec<String>,
    seed: Option<u64>,
    city: Option<u64>,
    city_type: Option<CityType>,
    traffic: Option<usize>,
    car: Option<MissionCar>,
    connect: Option<String>,
    name: Option<String>,
    team: Option<String>,
    code: Option<String>,
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        vcan: vec!["vcan0".into()],
        seed: None,
        city: None,
        city_type: None,
        traffic: None,
        car: None,
        connect: None,
        name: None,
        team: None,
        code: None,
    };
    fn number<T: std::str::FromStr>(flag: &str, v: Option<String>) -> Result<T, String> {
        let v = v.ok_or(format!("{flag} needs a value"))?;
        v.parse().map_err(|_| format!("invalid {flag} value {v:?}"))
    }
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--vcan" => {
                let v = it.next().ok_or("--vcan needs an interface name")?;
                args.vcan = v.split(',').map(|s| s.trim().to_string()).collect();
                if args.vcan.iter().any(String::is_empty) {
                    return Err(format!("empty interface name in {v:?}"));
                }
            }
            "--no-bridge" => args.vcan = Vec::new(),
            "--seed" => args.seed = Some(number("--seed", it.next())?),
            "--city" => args.city = Some(number("--city", it.next())?),
            "--city-type" => {
                let v = it.next().ok_or("--city-type needs a value")?;
                let kinds = CityType::ALL.map(CityType::id).join(", ");
                args.city_type = Some(CityType::parse(&v).ok_or(format!("unknown city type {v:?} ({kinds})"))?);
            }
            "--car" => {
                let v = it.next().ok_or("--car needs a value")?;
                let car = MissionCar::parse(&v).ok_or(format!("unknown car {v:?} (sparrow, merlin or lanner)"))?;
                args.car = Some(car);
            }
            "--connect" => args.connect = Some(it.next().ok_or("--connect needs an address")?),
            "--name" => args.name = Some(it.next().ok_or("--name needs a value")?),
            "--team" => args.team = Some(it.next().ok_or("--team needs a value")?),
            "--code" => args.code = Some(it.next().ok_or("--code needs a value")?),
            "--traffic" => args.traffic = Some(number("--traffic", it.next())?),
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

    let (mut settings, settings_note) = settings::Settings::load();
    let saves_dir = saves::dir();
    let migrated = store::dir().and_then(|data| saves::migrate(&data, settings.city));
    let (mut list, unreadable) = saves_dir.as_deref().map_or_else(|_| Default::default(), saves::list);
    let notes: Vec<String> = [migrated, settings_note].into_iter().flatten().chain(unreadable).collect();
    for note in &notes {
        eprintln!("{note}");
    }
    let notice = (!notes.is_empty()).then(|| notes.join("\n\n"));

    // Scripts, and whoever says what they want to play, skip the title screen.
    let asked = args.seed.is_some()
        || args.city.is_some()
        || args.city_type.is_some()
        || args.traffic.is_some()
        || args.car.is_some();
    let join = args.connect.map(|server| {
        let pick = |given: Option<String>, last: &str, usual: &str| {
            given.unwrap_or_else(|| if last.is_empty() { usual.into() } else { last.into() })
        };
        settings.server = server;
        settings.player = pick(args.name, &settings.player, "Player");
        settings.team = pick(args.team, &settings.team, "Team");
        settings.code = args.code.unwrap_or_else(|| std::mem::take(&mut settings.code));
        settings.login()
    });
    let scripted = ["HACARS_MISSION", "HACARS_SHOTS", "HACARS_FPS"].iter().any(|v| std::env::var_os(v).is_some());
    let last = (!list.is_empty()).then(|| list.remove(0)).map(|(n, save)| (Slot::Save(n), save));
    let usual = City::new(settings.city_type, settings.city);
    let mut city = last.as_ref().and_then(|(_, save)| save.city()).unwrap_or(usual);
    (city.kind, city.number) = (args.city_type.unwrap_or(city.kind), args.city.unwrap_or(city.number));
    let save = ((asked || scripted) && join.is_none()).then(|| {
        last.unwrap_or_else(|| {
            let kept = saves_dir.as_deref().ok().and_then(|dir| saves::sandbox(dir).ok());
            (Slot::Sandbox, kept.unwrap_or_else(|| Progress::fresh("Sandbox", None)))
        })
    });
    let (seed, traffic) = (args.seed.unwrap_or(1), args.traffic.unwrap_or(TRAFFIC));
    let net = Arc::new(RoadNetwork::new(city));
    let connector = online::Connector::new(args.vcan);
    let (link, sim) = connector.local(Arc::clone(&net), city, seed, traffic);

    let game = game::GamePlugin {
        seed,
        traffic,
        free_traffic: args.traffic.unwrap_or(settings.traffic),
        car: args.car.unwrap_or(settings.car),
        city,
        save,
        notice,
        join,
    };

    let shortcut = devtools::Shortcut(Some(sim.backdoor()));
    let teammate = devtools::Teammate::asked_for(&sim);
    drop(sim); // it ends with its links
    let mut app = App::new();
    pack::open(&mut app);
    if let Some(teammate) = teammate {
        app.insert_resource(teammate);
    }
    app.insert_resource(settings)
        .add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "HaCARs".into(),
                        // The desktop finds the icon by this: it's the name of the .desktop file.
                        name: Some("hacars".into()),
                        resolution: (1600u32, 900u32).into(),
                        ..default()
                    }),
                    ..default()
                })
                .set(TaskPoolPlugin { task_pool_options: threads() })
                .set(AssetPlugin { file_path: pack::assets_dir(), ..default() }),
        )
        .add_plugins(EguiPlugin::default())
        .insert_resource(shortcut)
        .insert_resource(connector)
        .insert_resource(sync::Sim(Box::new(link)))
        .insert_resource(sync::NetRes(net))
        .add_plugins((
            (sync::SyncPlugin, online::OnlinePlugin, programs::ProgramsPlugin),
            scene::ScenePlugin,
            (
                daylight::DaylightPlugin,
                weather::WeatherPlugin,
                splash::SplashPlugin,
                shine::ShinePlugin,
                puddles::PuddlesPlugin,
            ),
            car_view::CarViewPlugin,
            camera::CameraPlugin,
            audio::AudioPlugin,
            controls::ControlsPlugin,
            ui::UiPlugin,
            devtools::DevToolsPlugin,
            game,
            settings::SettingsPlugin,
        ))
        .run()
}
