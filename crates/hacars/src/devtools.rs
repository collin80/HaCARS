//! Developer tools: scripted screenshots, for checking the game's look
//! without anyone at the keyboard.
//!
//! ```sh
//! HACARS_SHOTS="6,chase,ids,/tmp/a.png;10,overview,log,/tmp/b.png" cargo run -p hacars
//! ```
//!
//! Each `;`-separated shot is `seconds,camera,tab,path`, where `camera` is
//! chase, orbit or overview, and `tab` is ids, log, diff, bits, signals,
//! plot or python, or `codex`, `settings`, `story`, `ending`, `act` (the end of the mission's act) or `menu` (opens that window) or `debrief` (completes the mission).
//! `title`, `new`, `missions`, `load`, `sandbox`, `heist`, `join` and `credits` go to the title screen and that page of it;
//! `continue` then goes on with the last save, and `elsewhere` starts the sandbox in the next city.
//! `ranking` opens the leaderboard, if it's an event's.
//! The game exits one second after the last shot.
//!
//! `HACARS_FPS="20,chase"` measures the frame rate from that camera instead: at
//! 1920x1080, without waiting for the screen, for 20 seconds after it has
//! settled. Use a release build, and leave the window uncovered. `20,chase,480x270`
//! has another size: what a tiny picture still takes isn't the graphics chip's doing.
//! `HACARS_GPU=1` with it lists what the graphics chip spends on each pass, and how much
//! there is to draw. Measuring that takes a little time itself.
//!
//! Also handy for checks:
//! - `HACARS_MISSION=a1-speed` starts that mission (see `game.rs`), `heist` a heist for
//!   practice and with `--connect` `heist-team` one against the next team there;
//! - `HACARS_DRAFT="1A4,7,16,be,u,0.01,0"` fills the signal editor with
//!   `id,start,length,le|be,u|s,scale,offset`;
//! - `HACARS_CODEX=isotp` selects that entry for `codex` shots;
//! - `HACARS_DATA_DIR=/tmp/x` keeps progress away from the real save;
//! - `HACARS_CARD=0.8` gives the mission card that share of the panel;
//! - `HACARS_TAP=3` (sandbox) taps the three cars nearest yours after two
//!   seconds and selects the last; a shot with tab `taps` opens the tap manager;
//! - `HACARS_BUS=2` then shows the third bus of that car, if it has one;
//! - `HACARS_UDS="0:22F190;2:1003"` then sends those requests from the viewed
//!   bus (ECU number, or `*` for all, then hex), half a second apart;
//!   `3:0004` scans ECU 3's data IDs 0400 to 04FF instead;
//! - `HACARS_PYTHON=/tmp/x.py` runs that program after three seconds, on the viewed bus;
//! - `HACARS_CRACK=1` runs Crack on the drafted ID after six seconds and gives it
//!   and Transmit the car's key;
//! - `HACARS_FLOOD="25F#0000010000000000"` then sends that frame every 5 ms;
//! - `HACARS_SOUND=1` plays sound, which scripted runs otherwise don't;
//! - `HACARS_WHEEL=1` (sandbox, with `HACARS_TAP`) then takes the wheel of the car in the console;
//! - `HACARS_INPUT="4,click,0.05,0.9;5,press,ArrowUp;9,release,ArrowUp"` does what a person
//!   would, through the same messages as the real keyboard and mouse (`click` takes shares of
//!   the window's width and height, `hold` is one without letting go, and
//!   `drag,0.1,0.5,0.2,0.5` goes from one place to another);
//! - `HACARS_TEAMMATE=1` connects a second client, Ann. After 3 s she takes the driver's
//!   seat (or looks at the first tap) and doubles the speed.
//! - `HACARS_ANY_WEATHER=1` leaves the weather to chance, as when somebody plays. Scripted runs
//!   otherwise have it clear, or as in the settings;
//! - `HACARS_FOLLOW=Midtown` selects the first car found on a road with that in its name;
//! - `HACARS_ORBIT="2.4,0.25,7"` aims the orbit camera (yaw, pitch, distance).

use std::collections::VecDeque;
use std::time::Duration;

use bevy::diagnostic::DiagnosticsStore;
use bevy::input::ButtonState;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input::mouse::MouseButtonInput;
use bevy::prelude::*;
use bevy::render::diagnostic::RenderDiagnosticsPlugin;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use bevy::window::{CursorMoved, PresentMode, PrimaryWindow, WindowEvent};

use crate::programs::Programs;
use can_core::log::parse_frame;
use hacars_world::link::{Command, DiagCommand, Link, TimeCommand, TxCommand};
use hacars_world::runner::{Backdoor, LocalLink, SimHandle};

use crate::camera::{CameraMode, CameraRig, Focus};
use crate::game::{Game, Start};
use crate::mission::progress::PlayerSignal;
use crate::sim::tester::Target;
use crate::sim::transmit::TxJob;
use crate::sync::{Capture, Latest, Sim};
use crate::ui::fleet::TapNotes;
use crate::ui::title::Page;
use crate::ui::{Tab, UiState, crack_selected};

/// The way to the answers, for tools that need to show a solved mission. There's none
/// to those on a server.
#[derive(Resource)]
pub struct Shortcut(pub Option<Backdoor>);

/// The scripted second client, and whether it has done its part.
#[derive(Resource)]
pub struct Teammate(LocalLink, bool);

impl Teammate {
    pub fn asked_for(sim: &SimHandle) -> Option<Self> {
        std::env::var_os("HACARS_TEAMMATE").map(|_| Self(sim.connect("Ann"), false))
    }
}

fn teammate(time: Res<Time>, mut mate: ResMut<Teammate>) {
    let now = mate.0.update();
    if mate.1 || time.elapsed_secs() < 3.0 {
        return;
    }
    mate.1 = true;
    if let Some(seat) = now.seat {
        mate.0.send(Command::Drive(vehicle_sim::DriverInput { headlight_switch: true, ..seat.input }));
    }
    if let Some(tap) = now.taps.first() {
        mate.0.send(Command::View(tap.id));
    }
    mate.0.send(Command::Time(TimeCommand::SetSpeed(2.0)));
}

/// What a person does, and when.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Deed {
    Key(KeyCode, ButtonState),
    Point(Vec2),
    Button(ButtonState),
}

/// The deeds still to do.
#[derive(Resource)]
struct Script(VecDeque<(f32, Deed)>);

fn parse_input(spec: &str) -> Option<VecDeque<(f32, Deed)>> {
    let key = |name: &str| {
        Some(match name {
            "ArrowUp" => KeyCode::ArrowUp,
            "ArrowDown" => KeyCode::ArrowDown,
            "ArrowLeft" => KeyCode::ArrowLeft,
            "ArrowRight" => KeyCode::ArrowRight,
            "Tab" => KeyCode::Tab,
            "Enter" => KeyCode::Enter,
            "Ctrl" => KeyCode::ControlLeft,
            "Alt" => KeyCode::AltLeft,
            "B" => KeyCode::KeyB,
            "C" => KeyCode::KeyC,
            "D" => KeyCode::KeyD,
            "H" => KeyCode::KeyH,
            "K" => KeyCode::KeyK,
            "M" => KeyCode::KeyM,
            "P" => KeyCode::KeyP,
            "T" => KeyCode::KeyT,
            _ => return None,
        })
    };
    let mut deeds = VecDeque::new();
    for part in spec.split(';') {
        let words: Vec<&str> = part.split(',').collect();
        let at = words.first()?.parse().ok()?;
        match words[1..] {
            ["press", name] => deeds.push_back((at, Deed::Key(key(name)?, ButtonState::Pressed))),
            ["release", name] => deeds.push_back((at, Deed::Key(key(name)?, ButtonState::Released))),
            [deed @ ("click" | "hold"), x, y] => {
                // egui has to see the pointer there before it's pressed.
                deeds.push_back((at, Deed::Point(Vec2::new(x.parse().ok()?, y.parse().ok()?))));
                deeds.push_back((at + 0.1, Deed::Button(ButtonState::Pressed)));
                if deed == "click" {
                    deeds.push_back((at + 0.2, Deed::Button(ButtonState::Released)));
                }
            }
            ["drag", x, y, to_x, to_y] => {
                let point = |x: &str, y: &str| Some(Deed::Point(Vec2::new(x.parse().ok()?, y.parse().ok()?)));
                deeds.push_back((at, point(x, y)?));
                deeds.push_back((at + 0.1, Deed::Button(ButtonState::Pressed)));
                deeds.push_back((at + 0.2, point(to_x, to_y)?));
                deeds.push_back((at + 0.3, Deed::Button(ButtonState::Released)));
            }
            _ => return None,
        }
    }
    Some(deeds)
}

fn act(
    time: Res<Time<Real>>,
    mut script: ResMut<Script>,
    window: Single<(Entity, &Window), With<PrimaryWindow>>,
    mut keys: MessageWriter<KeyboardInput>,
    mut moves: MessageWriter<CursorMoved>,
    mut buttons: MessageWriter<MouseButtonInput>,
    // egui reads the mouse from these.
    mut events: MessageWriter<WindowEvent>,
) {
    let (entity, window) = window.into_inner();
    while let Some(&(at, deed)) = script.0.front() {
        if time.elapsed_secs() < at {
            return;
        }
        script.0.pop_front();
        match deed {
            Deed::Key(key_code, state) => {
                let logical_key = match key_code {
                    KeyCode::ArrowUp => Key::ArrowUp,
                    KeyCode::ArrowDown => Key::ArrowDown,
                    KeyCode::ArrowLeft => Key::ArrowLeft,
                    KeyCode::ArrowRight => Key::ArrowRight,
                    KeyCode::Tab => Key::Tab,
                    KeyCode::Enter => Key::Enter,
                    KeyCode::ControlLeft => Key::Control,
                    KeyCode::AltLeft => Key::Alt,
                    KeyCode::KeyB => Key::Character("b".into()),
                    KeyCode::KeyC => Key::Character("c".into()),
                    KeyCode::KeyD => Key::Character("d".into()),
                    KeyCode::KeyH => Key::Character("h".into()),
                    KeyCode::KeyM => Key::Character("m".into()),
                    _ => Key::Character("p".into()),
                };
                keys.write(KeyboardInput { key_code, logical_key, state, text: None, repeat: false, window: entity });
            }
            Deed::Point(share) => {
                let position = share * window.size();
                let moved = CursorMoved { window: entity, position, delta: None };
                events.write(moved.clone().into());
                moves.write(moved);
            }
            Deed::Button(state) => {
                let button = MouseButtonInput { button: MouseButton::Left, state, window: entity };
                events.write(button.into());
                buttons.write(button);
            }
        }
    }
}

/// The road to find a car on.
#[derive(Resource)]
struct Follow(String);

fn follow_on(follow: Res<Follow>, latest: Res<Latest>, mut focus: ResMut<Focus>) {
    if focus.selected.is_some() || latest.car.now.as_secs_f64() < 2.0 {
        return;
    }
    if let Some(car) = latest.cars.iter().find(|c| c.place.contains(follow.0.as_str())) {
        focus.selected = Some(car.id);
    }
}

pub struct DevToolsPlugin;

impl Plugin for DevToolsPlugin {
    fn build(&self, app: &mut App) {
        if let Ok(spec) = std::env::var("HACARS_FPS") {
            let mut parts = spec.split(',');
            let secs = parts.next().and_then(|s| s.trim().parse().ok());
            let camera = parse_camera(parts.next().unwrap_or("chase")).ok();
            let size = parts.next().map_or(Some((1920, 1080)), |s| {
                let (w, h) = s.split_once('x')?;
                Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
            });
            match (secs, camera, size) {
                (Some(secs), Some(camera), Some(size)) => {
                    app.insert_resource(FrameTimes { secs, camera, size, taken: Vec::new() })
                        .add_systems(Startup, unleash)
                        .add_systems(Update, measure);
                    if std::env::var_os("HACARS_GPU").is_some() {
                        app.add_plugins(RenderDiagnosticsPlugin).add_systems(Last, count);
                    }
                }
                _ => eprintln!("HACARS_FPS ignored: expected seconds,camera,size, got {spec:?}"),
            }
        }
        app.add_systems(Update, teammate.run_if(resource_exists::<Teammate>));
        if let Ok(road) = std::env::var("HACARS_FOLLOW") {
            app.insert_resource(Follow(road)).add_systems(Update, follow_on);
        }
        let input = std::env::var("HACARS_INPUT").ok();
        if input.as_deref().is_some_and(|s| parse_input(s).is_none()) {
            eprintln!("HACARS_INPUT ignored: there's a key or an action in it that isn't known");
        }
        if let Some(script) = input.and_then(|s| parse_input(&s)) {
            app.insert_resource(Script(script)).add_systems(First, act);
        }
        let Ok(spec) = std::env::var("HACARS_SHOTS") else {
            return;
        };
        if let Some(f) = std::env::var("HACARS_CARD").ok().and_then(|f| f.parse::<f32>().ok()) {
            app.add_systems(Startup, move |mut ui: ResMut<UiState>| ui.card_fraction = f);
        }
        if let Some(draft) = std::env::var("HACARS_DRAFT").ok().and_then(|d| parse_draft(&d)) {
            app.add_systems(Startup, move |mut ui: ResMut<UiState>| ui.editor = draft.clone());
        }
        if let Some(n) = std::env::var("HACARS_TAP").ok().and_then(|n| n.parse::<usize>().ok()) {
            app.insert_resource(AutoTap(n)).add_systems(Update, auto_tap);
        }
        if let Some(plan) = std::env::var("HACARS_UDS").ok().and_then(|s| parse_uds(&s)) {
            app.insert_resource(AutoUds(plan, 3.0)).add_systems(Update, auto_uds);
        }
        if let Some(text) = std::env::var_os("HACARS_PYTHON").and_then(|path| std::fs::read_to_string(path).ok()) {
            app.add_systems(Update, auto_python(text));
        }
        if std::env::var_os("HACARS_CRACK").is_some() {
            app.add_systems(Update, auto_crack);
        }
        if let Some([yaw, pitch, distance]) = std::env::var("HACARS_ORBIT").ok().and_then(|o| {
            let v: Vec<f32> = o.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            <[f32; 3]>::try_from(v).ok()
        }) {
            app.add_systems(Startup, move |mut rig: ResMut<CameraRig>| rig.aim(yaw, pitch, distance));
        }
        match parse(&spec) {
            Ok(shots) => {
                app.insert_resource(ShotPlan { shots, next: 0, moved: false }).add_systems(Update, take_shots);
            }
            Err(e) => eprintln!("HACARS_SHOTS ignored: {e}"),
        }
    }
}

#[derive(Resource)]
struct FrameTimes {
    secs: f32,
    camera: CameraMode,
    size: (u32, u32),
    /// Milliseconds each.
    taken: Vec<f32>,
}

/// The same size whatever the screen's scale, and as many frames as the machine can do.
fn unleash(
    times: Res<FrameTimes>,
    mut updates: ResMut<bevy::winit::WinitSettings>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    // Without the focus, it would only get 60.
    *updates = bevy::winit::WinitSettings::continuous();
    window.present_mode = PresentMode::AutoNoVsync;
    window.resolution.set_scale_factor_override(Some(1.0));
    let (w, h) = times.size;
    window.resolution.set_physical_resolution(w, h);
}

fn measure(
    time: Res<Time<Real>>,
    window: Single<&Window, With<PrimaryWindow>>,
    mut times: ResMut<FrameTimes>,
    mut rig: ResMut<CameraRig>,
    mut exit: MessageWriter<AppExit>,
) {
    const SETTLE: f32 = 6.0;
    rig.mode = times.camera;
    let t = time.elapsed_secs();
    if t < SETTLE {
        return;
    }
    times.taken.push(time.delta_secs() * 1000.0);
    if t < SETTLE + times.secs {
        return;
    }
    let mut ms = std::mem::take(&mut times.taken);
    ms.sort_by(f32::total_cmp);
    let mean = ms.iter().sum::<f32>() / ms.len() as f32;
    let at = |part: f32| ms[((ms.len() - 1) as f32 * part) as usize];
    println!(
        "{}x{}: {:.0} fps, {mean:.2} ms a frame (median {:.2}, 99% under {:.2}, worst {:.2})",
        window.physical_width(),
        window.physical_height(),
        1000.0 / mean,
        at(0.5),
        at(0.99),
        at(1.0)
    );
    exit.write(AppExit::Success);
}

/// Says at the end what each pass took, and how many things there were.
fn count(
    exit: MessageReader<AppExit>,
    diagnostics: Res<DiagnosticsStore>,
    entities: Query<()>,
    meshes: Query<(&ViewVisibility, Ref<GlobalTransform>), With<Mesh3d>>,
) {
    if exit.is_empty() {
        return;
    }
    let mut passes: Vec<(f64, String)> = diagnostics
        .iter()
        .filter(|d| d.path().as_str().ends_with("elapsed_gpu"))
        .filter_map(|d| Some((d.average()?, d.path().to_string())))
        .collect();
    passes.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("graphics chip: {:.2} ms", passes.iter().map(|p| p.0).sum::<f64>());
    for (ms, pass) in passes.iter().filter(|p| p.0 >= 0.01) {
        println!("  {ms:.2} ms {pass}");
    }
    let seen = meshes.iter().filter(|(v, _)| v.get()).count();
    let moved = meshes.iter().filter(|(_, at)| at.is_changed()).count();
    println!(
        "{} entities; {} meshes, of which {seen} are in some camera's view and {moved} have just moved",
        entities.iter().count(),
        meshes.iter().count()
    );
}

struct Shot {
    at_secs: f32,
    camera: CameraMode,
    view: View,
    path: String,
}

enum View {
    Tab(Tab),
    Codex,
    Debrief,
    Taps,
    Settings,
    Story,
    Ranking,
    Ending,
    Act,
    Menu,
    Title(Page),
    Continue,
    Elsewhere,
}

#[derive(Resource)]
struct AutoTap(usize);

fn auto_tap(
    mut commands: Commands,
    time: Res<Time>,
    tap: Option<Res<AutoTap>>,
    sim: Res<Sim>,
    latest: Res<Latest>,
    mut focus: ResMut<Focus>,
) {
    let Some(tap) = tap else { return };
    if time.elapsed_secs() < 2.0 || latest.cars.is_empty() {
        return;
    }
    let (x, y) = (latest.car.x, latest.car.y);
    let mut near: Vec<_> = latest.cars.iter().filter(|c| !c.tapped).collect();
    if let Some(heist) = &latest.heist {
        near.retain(|c| heist.targets.iter().any(|t| t.car == c.id));
    }
    near.sort_by(|a, b| (a.x - x).hypot(a.y - y).total_cmp(&(b.x - x).hypot(b.y - y)));
    for car in near.iter().take(tap.0) {
        sim.0.send(Command::Tap(car.id));
        focus.selected = Some(car.id);
    }
    // Tapping shows the new car's bus, but the console stays with the old one.
    if let Some(id) = latest.active {
        sim.0.send(Command::View(id));
    }
    let mut viewed = latest.viewed();
    if let (Some(bus), Some(id)) = (std::env::var("HACARS_BUS").ok().and_then(|b| b.parse().ok()), focus.selected) {
        let bus = can_core::BusId(bus);
        sim.0.send(Command::View(id));
        sim.0.send(Command::ViewBus(bus));
        viewed = Some((id, bus));
    }
    let flood = std::env::var("HACARS_FLOOD").ok().and_then(|f| parse_frame(&f).ok());
    if let (Some(frame), Some((car, bus))) = (flood, viewed) {
        let (period, next_due) = (Duration::from_millis(5), latest.car.now);
        let job = TxJob { frame, period, next_due, counter: None, checksum: None, auth: None, sent: 0, serial: 0 };
        sim.0.send(Command::Transmit { car, bus, command: TxCommand::Start(Box::new(job)) });
    }
    if let Some((car, _)) = viewed.filter(|_| std::env::var_os("HACARS_WHEEL").is_some()) {
        sim.0.send(Command::TakeWheel(car));
    }
    commands.remove_resource::<AutoTap>();
}

/// Requests still to send, and when the next one is due.
#[derive(Resource)]
struct AutoUds(VecDeque<(Target, Vec<u8>)>, f32);

fn parse_uds(spec: &str) -> Option<VecDeque<(Target, Vec<u8>)>> {
    spec.split(';')
        .map(|s| {
            let (to, bytes) = s.split_once(':')?;
            let target = if to == "*" { Target::Everyone } else { Target::Ecu(to.parse().ok()?) };
            let bytes = (0..bytes.len()).step_by(2).map(|i| u8::from_str_radix(bytes.get(i..i + 2)?, 16).ok());
            Some((target, bytes.collect::<Option<_>>()?))
        })
        .collect()
}

fn auto_crack(
    time: Res<Time>,
    door: Res<Shortcut>,
    capture: Res<Capture>,
    mut ui: ResMut<UiState>,
    mut done: Local<bool>,
) {
    if *done || time.elapsed_secs() < 6.0 {
        return;
    }
    *done = true;
    if let Some(key) = door.0.as_ref().and_then(Backdoor::network_key) {
        crack_selected(&capture, &mut ui, key);
    }
}

fn auto_python(text: String) -> impl FnMut(Res<Time>, Res<Latest>, ResMut<Programs>) {
    let mut text = Some(text);
    move |time, latest, mut programs| {
        if time.elapsed_secs() > 3.0
            && latest.viewed().is_some()
            && let Some(text) = text.take()
        {
            programs.replace(text);
            programs.run(&latest);
        }
    }
}

fn auto_uds(time: Res<Time>, mut plan: ResMut<AutoUds>, sim: Res<Sim>, latest: Res<Latest>) {
    if time.elapsed_secs() < plan.1 {
        return;
    }
    plan.1 = time.elapsed_secs() + 0.5;
    let Some((target, request)) = plan.0.pop_front() else { return };
    let Some((car, bus)) = latest.viewed() else { return };
    let command = match (target, &request[..]) {
        (Target::Ecu(ecu), &[0, page]) => DiagCommand::Scan(ecu, page),
        _ => DiagCommand::Request(target, request),
    };
    sim.0.send(Command::Transmit { car, bus, command: TxCommand::Diag(command) });
}

#[derive(Resource)]
struct ShotPlan {
    shots: Vec<Shot>,
    next: usize,
    /// The `elsewhere` shot has moved to the next city.
    moved: bool,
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
                camera: parse_camera(camera)?,
                view: match tab {
                    "ids" => View::Tab(Tab::Ids),
                    "log" => View::Tab(Tab::Log),
                    "diff" => View::Tab(Tab::Diff),
                    "bits" => View::Tab(Tab::Bits),
                    "signals" => View::Tab(Tab::Signals),
                    "plot" => View::Tab(Tab::Plot),
                    "tx" => View::Tab(Tab::Tx),
                    "solve" => View::Tab(Tab::Solve),
                    "uds" => View::Tab(Tab::Uds),
                    "python" => View::Tab(Tab::Python),
                    "codex" => View::Codex,
                    "debrief" => View::Debrief,
                    "taps" => View::Taps,
                    "settings" => View::Settings,
                    "story" => View::Story,
                    "ending" => View::Ending,
                    "act" => View::Act,
                    "menu" => View::Menu,
                    "ranking" => View::Ranking,
                    "title" => View::Title(Page::Main),
                    "new" => View::Title(Page::NewGame),
                    "missions" => View::Title(Page::Missions),
                    "challenges" => View::Title(Page::Challenges),
                    "load" => View::Title(Page::Load),
                    "sandbox" => View::Title(Page::Sandbox),
                    "credits" => View::Title(Page::Credits),
                    "heist" => View::Title(Page::Heist),
                    "join" => View::Title(Page::Join),
                    "continue" => View::Continue,
                    "elsewhere" => View::Elsewhere,
                    _ => return Err(format!("bad tab {tab:?}")),
                },
                path: path.to_string(),
            })
        })
        .collect()
}

fn parse_camera(name: &str) -> Result<CameraMode, String> {
    Ok(match name.trim() {
        "chase" => CameraMode::Chase,
        "orbit" => CameraMode::Orbit,
        "overview" => CameraMode::Overview,
        _ => return Err(format!("bad camera {name:?}")),
    })
}

fn parse_draft(spec: &str) -> Option<PlayerSignal> {
    let p: Vec<&str> = spec.split(',').map(str::trim).collect();
    let [id, start, len, order, sign, scale, offset] = p[..] else { return None };
    Some(PlayerSignal {
        id: id.into(),
        name: "Draft".into(),
        start_bit: start.parse().ok()?,
        length: len.parse().ok()?,
        big_endian: order == "be",
        signed: sign == "s",
        scale: scale.parse().ok()?,
        offset: offset.parse().ok()?,
        ..PlayerSignal::default()
    })
}

#[allow(clippy::too_many_arguments)]
fn take_shots(
    mut commands: Commands,
    time: Res<Time>,
    mut plan: ResMut<ShotPlan>,
    mut rig: ResMut<CameraRig>,
    mut ui: ResMut<UiState>,
    mut game: ResMut<Game>,
    mut notes: ResMut<TapNotes>,
    door: Res<Shortcut>,
    mut exit: MessageWriter<AppExit>,
) {
    let t = time.elapsed_secs();
    let plan = &mut *plan;
    let Some(shot) = plan.shots.get(plan.next) else {
        if plan.shots.last().is_none_or(|s| t > s.at_secs + 1.0) {
            exit.write(AppExit::Success);
        }
        return;
    };
    // Switch camera and tab a second early, so the chase camera can settle.
    if t > shot.at_secs - 1.0 {
        rig.mode = shot.camera;
        match shot.view {
            View::Tab(tab) => ui.tab = tab,
            View::Codex => {
                game.show_codex = true;
                game.codex_selected = std::env::var("HACARS_CODEX").ok();
            }
            View::Taps => notes.show_manager = true,
            View::Settings => ui.settings.open = true,
            View::Story => game.show_story = true,
            View::Ranking => game.show_ranking = true,
            View::Ending => game.show_ending = true,
            View::Act => {
                let act = game.active.as_ref().and_then(|a| game.campaign.mission(&a.state.id)).map(|(a, _)| a.number);
                game.show_act = act;
            }
            View::Menu => game.show_menu = true,
            View::Title(page) => {
                if !game.at_title && !game.busy() {
                    game.pending = Some(Start::Title(page));
                }
                ui.title.page = page;
            }
            View::Continue if game.at_title && !game.busy() => {
                let saves = crate::saves::dir().map(|dir| crate::saves::list(&dir).0).unwrap_or_default();
                if let Some((n, save)) = saves.into_iter().next() {
                    game.resume(crate::saves::Slot::Save(n), save);
                }
            }
            View::Continue => {}
            View::Elsewhere => {
                if !plan.moved {
                    game.city.number += 1;
                    game.pending = Some(Start::Sandbox);
                }
                plan.moved = true;
            }
            View::Debrief => {
                if let Some(door) = &door.0 {
                    door.solve();
                }
            }
        }
    }
    if t >= shot.at_secs {
        commands.spawn(Screenshot::primary_window()).observe(save_to_disk(shot.path.clone()));
        plan.next += 1;
    }
}
