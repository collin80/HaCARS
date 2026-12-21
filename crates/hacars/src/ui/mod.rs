//! The hacker's console (egui), and the 3-D viewport that fills the space
//! left over.
//!
//! - **Top bar**: missions and Codex, time controls, bridge status, bus statistics.
//! - **Right panel**: the current mission (briefing, objectives, hints, the
//!   primer's lesson widgets), then the tap's tools:
//!   - **ID view** (`cansniffer`) and **Raw log** (`candump`), in `tap.rs`;
//!   - **Diff**, **Bits**, **Signals**, **Plot**, **Transmit** and **Crack**, in `tools.rs`;
//!   - **UDS**, in `diag.rs`.
//! - **Over the 3-D view**: the HUD, the selected car's card (`fleet.rs`), and
//!   the driver's seat in parked missions.
//! - **Windows**: mission list, debrief, Codex (`mission.rs`), settings (`settings.rs`),
//!   the story so far and the ending (`story.rs`, with the faces from `faces.rs`).
//!
//! The title screen and the pause menu are in `title.rs`.

mod badge;
mod diag;
mod event;
mod faces;
pub mod fleet;
mod heist;
mod lessons;
mod minimap;
mod mission;
mod palette;
mod pins;
mod python;
mod seat;
mod settings;
mod story;
mod tap;
pub mod title;
mod tools;

use palette::*;
pub(crate) use tools::crack_selected;

use bevy::asset::AssetEventSystems;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraOutputMode, Viewport};
use bevy::diagnostic::FrameTimeDiagnosticsPlugin;
use bevy::prelude::*;
use bevy::render::render_resource::BlendState;
use bevy::window::PrimaryWindow;
use bevy_egui::egui::output::OutputEvent;
use bevy_egui::egui::{self, LayerId, RichText, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiGlobalSettings, EguiPostUpdateSet, EguiPrimaryContextPass, PrimaryEguiContext};
use can_core::{BusEvent, CanId};
use hacars_world::link::{BridgeStatus, ClientInfo, Command, LinkStatus, TimeCommand, TxCommand};
use hacars_world::runner::bridged_bus;
use hacars_world::session::SPEEDS;
use vehicle_sim::ids::{Alert, AlertKind};

use crate::audio::Cue;
use crate::camera::{CameraRig, Focus, MainCamera};
use crate::game::{DriverSeat, Game};
use crate::mission::data::Tool;
use crate::mission::progress::PlayerSignal;
use crate::programs::Programs;
use crate::settings::Settings;
use crate::sync::{Capture, FrameSet, Latest, Sim};

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(FrameTimeDiagnosticsPlugin::default())
            .insert_resource(UiState::default())
            .insert_resource(fleet::TapNotes::default())
            .add_systems(Startup, (spawn_ui_camera, badge::load, faces::load))
            .add_systems(Update, (badge::prepare, faces::prepare, minimap::toggle.in_set(FrameSet::Apply)))
            .add_systems(
                EguiPrimaryContextPass,
                (draw_ui, (pins::draw, heist::marks, minimap::draw).chain().after(draw_ui)),
            )
            // bevy_egui leaves this order open. When egui's font texture grows or starts again,
            // the new one would reach the graphics chip a frame after it's first used, and for
            // that frame the whole interface is missing: a flash.
            .configure_sets(PostUpdate, EguiPostUpdateSet::PostProcessOutput.before(AssetEventSystems));
    }
}

/// What the tools below the mission card get at least while the UDS console or a program is open.
const UDS_HEIGHT: f32 = 480.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Ids,
    Log,
    Diff,
    Bits,
    Signals,
    Plot,
    Tx,
    Solve,
    Uds,
    Python,
}

impl Tab {
    const ALL: [Tab; 10] =
        [Tab::Ids, Tab::Log, Tab::Diff, Tab::Bits, Tab::Signals, Tab::Plot, Tab::Tx, Tab::Solve, Tab::Uds, Tab::Python];

    pub fn tool(self) -> Tool {
        match self {
            Self::Ids => Tool::IdView,
            Self::Log => Tool::RawLog,
            Self::Diff => Tool::Diff,
            Self::Bits => Tool::BitView,
            Self::Signals => Tool::SignalEditor,
            Self::Plot => Tool::Plotter,
            Self::Tx => Tool::Transmit,
            Self::Solve => Tool::Solver,
            Self::Uds => Tool::Diagnostics,
            Self::Python => Tool::Python,
        }
    }
}

/// What the plot draws next to the player's signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlotRef {
    None,
    RadarSpeed,
    Steering,
    Throttle,
    Brake,
}

#[derive(Resource)]
pub struct UiState {
    pub tab: Tab,
    /// A copy of the log taken when "Freeze" was pressed.
    frozen: Option<Vec<BusEvent>>,
    filter: String,
    /// Jump the raw log to its newest frame on the next draw.
    scroll_to_end: bool,
    last_tab: Tab,
    /// The signal being edited. Its ID is also the ID the Bits and Plot tabs show.
    pub editor: PlayerSignal,
    plot_secs: f64,
    plot_ref: PlotRef,
    /// The Transmit tool's working frame and options.
    tx: tools::TxDraft,
    /// The last result from the checksum/counter solver.
    solve: tools::SolveState,
    /// What the UDS console has typed into it.
    diag: diag::DiagDraft,
    lesson: lessons::LessonState,
    /// Share of the right panel's height given to the mission card.
    pub card_fraction: f32,
    /// Scroll the mission card to the current task on the next draw.
    show_task: bool,
    pub settings: settings::SettingsDraft,
    pub title: title::TitleState,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            tab: Tab::Ids,
            frozen: None,
            filter: String::new(),
            scroll_to_end: false,
            last_tab: Tab::Ids,
            editor: PlayerSignal::default(),
            plot_secs: 20.0,
            plot_ref: PlotRef::RadarSpeed,
            tx: tools::TxDraft::default(),
            solve: tools::SolveState::default(),
            diag: diag::DiagDraft::default(),
            lesson: lessons::LessonState::default(),
            card_fraction: 0.5,
            show_task: false,
            settings: settings::SettingsDraft::default(),
            title: title::TitleState::default(),
        }
    }
}

impl UiState {
    /// Clears per-mission view state. The signal editor keeps its work.
    pub fn on_new_mission(&mut self) {
        self.frozen = None;
        self.scroll_to_end = true;
        self.lesson = lessons::LessonState::default();
    }

    /// Forgets everything about the save that was played, for the title screen.
    pub fn leave_save(&mut self) {
        let (title, card_fraction) = (std::mem::take(&mut self.title), self.card_fraction);
        *self = Self { title, card_fraction, ..Self::default() };
    }

    /// Makes `id` the one the Bits, Signals and Plot tabs work on.
    fn select(&mut self, id: CanId) {
        self.editor.id = format!("{:03X}", id.raw());
    }

    /// Starts a plain 8-bit signal on byte `i` of the selected ID.
    fn probe_byte(&mut self, i: usize) {
        self.editor.start_bit = (i * 8) as u16;
        self.editor.length = 8;
        self.editor.big_endian = false;
        self.editor.signed = false;
        self.editor.scale = 1.0;
        self.editor.offset = 0.0;
    }
}

/// The egui overlay gets its own camera, so the 3-D camera can use a
/// viewport that excludes the panels (as in bevy_egui's side_panel example).
fn spawn_ui_camera(mut commands: Commands, mut settings: ResMut<EguiGlobalSettings>) {
    settings.auto_create_primary_context = false;
    commands.spawn((
        PrimaryEguiContext,
        Camera2d,
        RenderLayers::none(),
        Camera {
            order: 1,
            output_mode: CameraOutputMode::Write {
                blend_state: Some(BlendState::ALPHA_BLENDING),
                clear_color: ClearColorConfig::None,
            },
            clear_color: ClearColorConfig::Custom(Color::NONE),
            ..default()
        },
    ));
}

#[allow(clippy::too_many_arguments)]
fn draw_ui(
    mut contexts: EguiContexts,
    mut camera: Single<&mut Camera, With<MainCamera>>,
    window: Single<&Window, With<PrimaryWindow>>,
    latest: Res<Latest>,
    mut capture: ResMut<Capture>,
    sim: Res<Sim>,
    mut state: ResMut<UiState>,
    rig: Res<CameraRig>,
    mut game: ResMut<Game>,
    mut seat: ResMut<DriverSeat>,
    mut focus: ResMut<Focus>,
    mut notes: ResMut<fleet::TapNotes>,
    mut settings: ResMut<Settings>,
    badge: Res<badge::Badge>,
    mut programs: ResMut<Programs>,
    mut exit: MessageWriter<AppExit>,
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    ctx.set_zoom_factor(settings.text_scale);
    use_colour_blind(settings.colour_blind);
    if game.at_title {
        let (game, state) = (&mut *game, &mut *state);
        let mut edited = settings.clone();
        if title::title_screen(&ctx, game, &latest, &mut state.title, &mut edited, &mut state.settings.open, &badge) {
            exit.write(AppExit::Success);
        }
        let edited = settings::settings_window(&ctx, game, state, &edited);
        settings.set_if_neq(edited);
        event::window(&ctx, game, &latest);
        note_and_click(&ctx, game);
        camera.viewport = None;
        return Ok(());
    }
    // egui moves the keyboard to a widget on Tab, which in the game means the next car.
    let tab_is_ours =
        !game.show_menu && ctx.memory(|m| m.focused().is_none()) && ctx.input(|i| i.key_pressed(egui::Key::Tab));
    let mut root = Ui::new(
        ctx.clone(),
        "root".into(),
        UiBuilder::new().layer_id(LayerId::background()).max_rect(ctx.viewport_rect()),
    );
    let mut commands = Vec::new();
    let state = &mut *state;
    let game = &mut *game;

    let top = egui::Panel::top("time")
        .show(&mut root, |ui| top_bar(ui, &latest, game, &mut state.settings.open, &mut commands))
        .response
        .rect
        .height();
    let bottom =
        egui::Panel::bottom("status").show(&mut root, |ui| status_bar(ui, &latest, game)).response.rect.height();
    let mut clear = false;
    let mut tx_commands = Vec::new();
    let mut world_commands = Vec::new();
    let right = egui::Panel::right("tap")
        .resizable(true)
        // Sized from the current window every frame, so it adapts when a tiling
        // window manager resizes the window after start-up.
        .default_size((ctx.viewport_rect().width() * 0.42).clamp(300.0, 720.0))
        .size_range(300.0_f32.min(ctx.viewport_rect().width() * 0.5)..=ctx.viewport_rect().width() * 0.6)
        .show(&mut root, |ui| {
            // Mission above, tools below, with a draggable split.
            let height = ui.available_height();
            // The sandbox has little to say.
            let share = if game.sandbox() { state.card_fraction.min(0.2) } else { state.card_fraction };
            // The UDS console has many controls, and the answers below them need room too.
            let roomy = matches!(state.tab, Tab::Uds | Tab::Python);
            let most = if roomy { (height - UDS_HEIGHT).max(height * 0.35) } else { height };
            let card = (height * share).min(most).max(40.0);
            ui.allocate_ui(egui::Vec2::new(ui.available_width(), card), |ui| {
                ui.set_height(card);
                match &latest.heist {
                    Some(heist) => heist::panel(ui, heist, &latest, game, &mut focus),
                    None => mission::mission_card(ui, card, game, state, &capture, &latest, &mut focus, &notes),
                }
            });
            let (handle, drag) =
                ui.allocate_exact_size(egui::Vec2::new(ui.available_width(), 8.0), egui::Sense::drag());
            let stroke = if drag.hovered() || drag.dragged() { NORMAL } else { DIM };
            ui.painter().hline(handle.x_range(), handle.center().y, egui::Stroke::new(2.0, stroke));
            let drag = drag.on_hover_cursor(egui::CursorIcon::ResizeVertical);
            if drag.dragged() {
                // From where it's drawn, or it wouldn't follow the pointer at first.
                let from = state.card_fraction.min(most / height);
                state.card_fraction = (from + drag.drag_delta().y / height).clamp(0.08, 0.85);
            }
            fleet::tap_switcher(ui, &latest, &mut focus, &mut notes, &mut world_commands);
            tap_panel(ui, &latest, &mut capture, state, game, &mut programs, &mut clear, &mut tx_commands);
        })
        .response
        .rect
        .width();

    if clear {
        let diff = std::mem::take(&mut capture.diff);
        *capture = Capture { diff, ..Capture::default() };
        state.frozen = None;
    }
    let screen = ctx.viewport_rect();
    let view = egui::Rect::from_min_max(
        egui::pos2(screen.left(), screen.top() + top),
        egui::pos2(screen.right() - right, screen.bottom() - bottom),
    );
    let hud_bottom = hud(&ctx, top, &latest, &rig, game, &notes);
    let card_at = egui::pos2(view.left() + 12.0, hud_bottom + 6.0);
    fleet::selection_card(&ctx, view, card_at, &latest, &mut focus, &mut notes, game.can_tap(), &mut world_commands);
    fleet::tap_manager(&ctx, &latest, &mut focus, &mut notes, game.can_tap(), &mut world_commands);
    // Selecting a tapped car shows its bus, so that the console, the camera and the
    // driver's seat are about the same car. (Only when the selection changes: the player
    // may then pick another tap in the console, which selects that car.)
    if let Some(id) = focus.newly_selected()
        && latest.active != Some(id)
        && latest.known_tap(id)
        && !world_commands.iter().any(|c| matches!(c, Command::View(_)))
    {
        world_commands.push(Command::View(id));
    }

    if !world_commands.is_empty() {
        state.frozen = None; // it belongs to the bus being left
    }
    for command in commands {
        sim.0.send(Command::Time(command));
    }
    if let Some((car, bus)) = latest.viewed() {
        for command in tx_commands {
            sim.0.send(Command::Transmit { car, bus, command });
        }
    }
    for command in world_commands.into_iter().chain(game.requests.drain(..)) {
        sim.0.send(command);
    }

    // The primer's lessons don't need the pedals.
    if latest.hands().is_some() && game.mission().is_none_or(|m| m.lesson.is_none()) {
        let ours = latest.heist.as_ref().is_some_and(|h| latest.seat.as_ref().is_some_and(|s| s.car != h.us.van));
        let (sandbox, lockout) = (game.sandbox(), ours || game.mission().is_some_and(|m| m.lockout.is_some()));
        seat::driver_seat(&ctx, view, &latest, &mut seat, sandbox, lockout, &mut game.requests);
    } else if game.sandbox() {
        seat::take_the_wheel(&ctx, view, &latest, &mut focus, &mut game.requests);
    }
    mission::windows(&ctx, game, &latest);
    story::windows(&ctx, game);
    event::window(&ctx, game, &latest);
    let edited = settings::settings_window(&ctx, game, state, &settings);
    settings.set_if_neq(edited);
    if title::pause_menu(&ctx, game, &latest, &mut state.title.ending, &mut state.settings.open) {
        exit.write(AppExit::Success);
    }
    note_and_click(&ctx, game);
    if tab_is_ours && let Some(id) = ctx.memory(|m| m.focused()) {
        // Left there, it would keep every key from the car until the next click.
        ctx.memory_mut(|m| m.surrender_focus(id));
    }

    // Give the 3-D camera whatever the panels left.
    let scale = ctx.pixels_per_point();
    let pos = UVec2::new(0, (top * scale) as u32);
    let size = UVec2::new(window.physical_width(), window.physical_height())
        .saturating_sub(pos + UVec2::new((right * scale) as u32, (bottom * scale) as u32))
        .max(UVec2::ONE);
    camera.viewport = Some(Viewport { physical_position: pos, physical_size: size, ..default() });
    Ok(())
}

/// What every screen ends with: the note for the player, and the sound of a click.
fn note_and_click(ctx: &egui::Context, game: &mut Game) {
    if let Some(note) = game.notice.clone() {
        let mut open = true;
        egui::Window::new("Note")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -20.0])
            .show(ctx, |ui| ui.label(note));
        if !open {
            game.notice = None;
        }
    }

    let clicked = ctx.output(|o| {
        o.events.iter().any(|e| matches!(e, OutputEvent::Clicked(w) if w.typ != egui::WidgetType::TextEdit))
    });
    if clicked {
        game.cues.push(Cue::Click);
    }
}

#[allow(clippy::too_many_arguments)]
fn tap_panel(
    ui: &mut Ui,
    latest: &Latest,
    capture: &mut Capture,
    state: &mut UiState,
    game: &mut Game,
    programs: &mut Programs,
    clear: &mut bool,
    tx_commands: &mut Vec<TxCommand>,
) {
    let tools = game.tools();
    ui.horizontal(|ui| {
        ui.heading("CAN tap");
        ui.label(format!("{} IDs · {} frames", capture.ids.len(), capture.log.total()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Clear").on_hover_text("Forget everything captured so far").clicked() {
                *clear = true;
            }
        });
    });
    ui.horizontal_wrapped(|ui| {
        for tab in Tab::ALL {
            if tools.contains(&tab.tool()) {
                ui.selectable_value(&mut state.tab, tab, tab.tool().label());
            }
        }
        let locked = Tool::ALL.iter().filter(|t| !tools.contains(t)).count();
        if locked > 0 {
            ui.weak(format!("+{locked} more as you progress"));
        }
    });
    ui.separator();
    if state.tab != state.last_tab {
        state.last_tab = state.tab;
        state.scroll_to_end = state.tab == Tab::Log;
    }
    let probe = tools.contains(&Tool::SignalEditor);
    match state.tab {
        Tab::Ids => tap::id_view(ui, latest.car.now, capture, state, probe),
        Tab::Log => tap::log_view(ui, capture, state),
        Tab::Diff => tools::diff_view(ui, capture, state, &tools),
        Tab::Bits => tools::bit_view(ui, latest.car.now, capture, state),
        Tab::Signals => tools::signal_view(ui, latest, capture, state, game),
        Tab::Plot => tools::plot_view(ui, latest, capture, state),
        Tab::Tx => tools::transmit_view(ui, latest, capture, state, game, tx_commands),
        Tab::Solve => tools::solver_view(ui, capture, state),
        Tab::Uds => diag::diag_view(ui, latest, state, game, tx_commands),
        Tab::Python => python::python_view(ui, latest, programs),
    }
}

fn top_bar(ui: &mut Ui, latest: &Latest, game: &mut Game, settings_open: &mut bool, commands: &mut Vec<TimeCommand>) {
    let c = &latest.control;
    ui.horizontal_wrapped(|ui| {
        ui.heading("HaCARs");
        if ui.button("Menu").on_hover_text("Esc").clicked() {
            game.show_menu = true;
        }
        let campaign = !game.sandbox();
        let list = if game.challenge() { "Challenges" } else { "Missions" };
        if campaign && !game.heist && ui.button(list).clicked() {
            game.show_missions = !game.show_missions;
        }
        if latest.event.is_some() && ui.button("Leaderboard").clicked() {
            game.show_ranking = !game.show_ranking;
        }
        if ui.button("Codex").on_hover_text("Everything you've learned, with real-world commands").clicked() {
            game.show_codex = !game.show_codex;
        }
        if game.in_campaign() && ui.button("Story").on_hover_text("What people have told you so far").clicked() {
            game.show_story = !game.show_story;
        }
        if ui.button("Settings").clicked() {
            *settings_open = !*settings_open;
        }
        match game.mission() {
            Some(m) => ui.label(RichText::new(&m.title).strong()),
            None if game.heist => ui.label(RichText::new("Heist").strong()),
            None => ui.weak("Sandbox"),
        };
        ui.separator();
        ui.monospace(format!("{:>8.2} s", latest.car.now.as_secs_f64())).on_hover_text("Simulation time");
        if let Some(heist) = &latest.heist {
            // Nobody can stop that one.
            ui.colored_label(warn(), heist::clock(heist));
            return;
        }
        let label = if c.paused { "▶ Run" } else { "⏸ Pause" };
        if ui.button(label).on_hover_text("Space").clicked() {
            commands.push(TimeCommand::TogglePause);
        }
        if ui.add_enabled(true, egui::Button::new("Step 10 ms")).on_hover_text(". (pauses first)").clicked() {
            commands.push(TimeCommand::Step);
        }
        ui.separator();
        ui.add_enabled_ui(!c.realtime_lock, |ui| {
            for s in SPEEDS {
                let text = if s < 1.0 { format!("{s}") } else { format!("{s:.0}×") };
                if ui.selectable_label((c.speed - s).abs() < 1e-9, text).clicked() {
                    commands.push(TimeCommand::SetSpeed(s));
                }
            }
        });
        let mut lock = c.realtime_lock;
        if ui
            .checkbox(&mut lock, "Real time")
            .on_hover_text("Keep the sim at 1× so timings seen by real tools are exact")
            .changed()
        {
            commands.push(TimeCommand::SetRealtimeLock(lock));
        }
    });
}

/// The tapped car's instrument cluster and door locks, as the car's own ECUs
fn status_bar(ui: &mut Ui, latest: &Latest, game: &Game) {
    ui.horizontal_wrapped(|ui| {
        bridge_labels(ui, latest);
        ui.separator();
        ui.label(format!("Bus load {:.0}%", latest.bus_load * 100.0));
        ui.label(format!("{:.0} frames/s", latest.frame_rate));
        ui.separator();
        ui.label(format!("{} cars · {} tapped", latest.cars.len(), latest.taps.len()));
        ui.separator();
        ui.label(format!("{:.0} fps", latest.fps));
        team_labels(ui, latest);
        if let Some((what, _)) = &game.team_news {
            ui.colored_label(MINE, what);
        }
        if latest.events_dropped > 0 {
            ui.colored_label(warn(), format!("{} frames dropped by UI", latest.events_dropped));
        }
    });
}

/// Where the session is, and who else is in it.
fn team_labels(ui: &mut Ui, latest: &Latest) {
    match &latest.link {
        LinkStatus::Local | LinkStatus::Closed(_) => {}
        LinkStatus::Online { server, team } => {
            ui.separator();
            ui.label(format!("Team {team}")).on_hover_text(format!("On {server}"));
            if let Some(info) = &latest.event {
                ui.separator();
                ui.label(format!("{}: {}", info.name, hacars_world::event::phase_text(info.phase)))
                    .on_hover_text(format!("Your team's code is {}", info.team_code));
            }
        }
        LinkStatus::Lost { server, .. } => {
            ui.separator();
            ui.colored_label(bad(), format!("No connection to {server}, trying again…"));
        }
    }
    let name = |c: &ClientInfo| if c.away { format!("{} (away)", c.name) } else { c.name.clone() };
    let team: Vec<String> = latest.teammates().map(name).collect();
    if !team.is_empty() {
        ui.separator();
        ui.label(format!("With {}", team.join(", ")));
    }
}

fn bridge_labels(ui: &mut Ui, latest: &Latest) {
    if latest.bridges.is_empty() {
        ui.colored_label(DIM, "Bridge off");
    }
    let count = latest.bridges.len();
    for (i, status) in latest.bridges.iter().enumerate() {
        let bus = latest.car.buses.get(bridged_bus(i, count, latest.car.bus).index()).filter(|b| b.reachable);
        bridge_label(ui, status, bus.map(|b| b.name.as_str()));
    }
    let connected = latest.bridges.iter().any(|b| matches!(b, BridgeStatus::Connected { .. }));
    if connected && (latest.control.effective_speed() != 1.0 || latest.control.paused) {
        ui.colored_label(warn(), "(real tools see sim time)").on_hover_text(
            "While paused or at speeds other than 1×, real tools see the traffic stretched or squeezed.",
        );
    }
}

/// One interface and the bus it carries (`None`: this car doesn't have that many).
fn bridge_label(ui: &mut Ui, status: &BridgeStatus, bus: Option<&str>) {
    match status {
        BridgeStatus::Connected { iface, stats } => {
            let (color, what) = match bus {
                Some(name) => (good(), format!("{name}: {iface}")),
                None => (DIM, format!("{iface}: no bus")),
            };
            ui.colored_label(color, what).on_hover_text(format!(
                "Bridged to SocketCAN {iface}.\nSent {} · received {} · dropped {}\n\
                     Try: candump -ta {iface}\n     cansend {iface} 25F#0000010000000000",
                stats.sent, stats.received, stats.dropped
            ));
            ui.label(format!("{} in", stats.received));
        }
        BridgeStatus::Unavailable { iface, error } => {
            ui.colored_label(warn(), format!("No bridge ({iface})")).on_hover_text(format!(
                "{error}\n\nCreate it with scripts/setup-vcan.sh {iface}, then restart the game."
            ));
        }
    }
}

/// Every picture, for the tests.
#[cfg(test)]
pub fn pictures() -> impl Iterator<Item = &'static str> {
    faces::FILES.into_iter().map(|(_, file)| file).chain([badge::FILE])
}

/// The HUD over the top-left of the 3-D view. Returns its bottom edge.
fn hud(ctx: &egui::Context, top: f32, latest: &Latest, rig: &CameraRig, game: &Game, notes: &fleet::TapNotes) -> f32 {
    let car = &latest.car;
    let keys = "Keys: C camera · M map · Space pause · . step · [ ] speed\n\
        Click a car to select it · Tab next tap · Esc back to your tap, then the menu";
    let anonymous = latest.taps.iter().any(|t| t.anonymous);
    let area = egui::Area::new("hud".into()).fixed_pos(egui::pos2(12.0, top + 10.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            let tap = latest.active;
            // In a heist one listens to one car from another. This is about the first.
            let shown = if latest.heist.is_some() { tap } else { latest.watched };
            let Some(view) = shown.and_then(|id| latest.view(id)) else {
                ui.label("No tap. Click a car, then \"Tap its bus\".");
                ui.small(keys);
                return;
            };
            ui.horizontal(|ui| {
                let title = if tap == Some(view.id) && !anonymous {
                    format!("{}: {}", notes.name(view.id), view.look.describe())
                } else {
                    format!("Watching the {}", view.look.describe())
                };
                ui.label(RichText::new(title).strong());
                ui.small(format!("{} camera", rig.mode.label().split(' ').next().unwrap_or("")))
                    .on_hover_text(format!("{}\n\n{keys}", rig.mode.label()));
            });
            ui.small(&car.model);
            ui.label(RichText::new(format!("Radar gun: {:5.1} km/h", car.speed_kph)).monospace().size(17.0))
                .on_hover_text("The car's true speed, measured from outside");
            if car.dashboard {
                cluster_readout(ui, latest);
            }
            if !anonymous {
                ids_readout(ui, latest);
            }
            ui.label(format!("On: {}", car.place));
            if let Some(m) = game.mission() {
                ui.small(m.scenario.label());
            }
            if latest.control.paused {
                ui.colored_label(warn(), RichText::new("PAUSED").strong().size(16.0));
            }
        });
    });
    area.response.rect.bottom()
}

/// What the gateway's intrusion detection makes of it all. A real attacker
/// wouldn't get to see this.
fn ids_readout(ui: &mut Ui, latest: &Latest) {
    let car = &latest.car;
    let Some(alerts) = &car.alerts else { return };
    let bus = |a: &Alert| car.buses.get(a.bus.index()).map_or("?", |b| b.name.as_str()).to_string();
    let history: Vec<String> = alerts
        .iter()
        .rev()
        .take(8)
        .map(|a| format!("{:.1} s  {} on {}: {}", a.at.as_secs_f64(), a.id, bus(a), alert_text(a)))
        .collect();
    let response = match alerts.last() {
        None => ui.colored_label(DIM, "IDS: nothing noticed"),
        Some(a) if car.now - a.at < IDS_HOT => {
            ui.colored_label(bad(), RichText::new(format!("IDS ALERT: {} on {}", a.id, bus(a))).strong())
        }
        Some(_) if alerts.len() == 1 => ui.colored_label(warn(), "IDS: 1 alert"),
        Some(_) => ui.colored_label(warn(), format!("IDS: {} alerts", alerts.len())),
    };
    response.on_hover_text(format!(
        "The gateway's intrusion detection counts how often each ID is sent.\n{}",
        if history.is_empty() { "It has seen nothing unusual.".into() } else { history.join("\n") }
    ));
}

/// How long an alert stays red in the HUD.
const IDS_HOT: std::time::Duration = std::time::Duration::from_secs(5);

fn alert_text(a: &Alert) -> String {
    match a.kind {
        AlertKind::TooFast => format!("sent too often (limit {}/s)", a.limit),
        AlertKind::Impostor => "only the gateway should send this here".into(),
        AlertKind::UnknownId => "IDs this bus doesn't use".into(),
        AlertKind::Diagnostics => format!("too many diagnostic frames (limit {}/s)", a.limit),
    }
}

/// The tapped car's instrument cluster and door locks, as its own ECUs believe
/// them. When a spoofed frame makes the cluster disagree with the radar gun, the
/// mismatch is called out in red — that is the "gauge lies" payoff.
fn cluster_readout(ui: &mut Ui, latest: &Latest) {
    let o = &latest.car.outputs;
    let gear = match o.cluster_gear {
        Some(vehicle_sim::Gear::Park) => "P".to_string(),
        Some(vehicle_sim::Gear::Reverse) => "R".to_string(),
        Some(vehicle_sim::Gear::Neutral) => "N".to_string(),
        Some(vehicle_sim::Gear::Drive(n)) => format!("D{n}"),
        None => "–".to_string(),
    };
    // The car works out its speed from its wheels. When they slide, it's honestly wrong.
    let skid = latest.car.state.as_ref().and_then(|s| {
        if s.wheels_locked {
            Some(("wheels locked", "The brakes hold the wheels still, so they say the car stands"))
        } else if s.abs_active {
            Some(("ABS", "The ABS lets the brakes off whenever the wheels begin to lock"))
        } else {
            None
        }
    });
    // A lie if the cluster and the true (radar) speed disagree by a lot.
    let lying = skid.is_none() && (o.cluster_speed_kph - latest.car.speed_kph).abs() > 8.0;
    ui.separator();
    ui.horizontal(|ui| {
        let speed = RichText::new(format!("Cluster: {:5.0} km/h", o.cluster_speed_kph)).monospace().size(15.0);
        ui.label(if lying { speed.color(bad()) } else { speed.color(NORMAL) })
            .on_hover_text("What the dashboard shows, decoded from the bus");
        if lying {
            ui.colored_label(bad(), "LIE");
        }
        if let Some((what, why)) = skid {
            ui.colored_label(warn(), what).on_hover_text(why);
        }
    });
    ui.label(
        RichText::new(format!("{:5.0} rpm · {gear} · {:.1} km", o.cluster_rpm, o.cluster_odometer_km))
            .monospace()
            .color(DIM),
    );
    ui.horizontal(|ui| {
        if o.doors_locked {
            ui.colored_label(warn(), "🔒 locked");
        } else {
            ui.colored_label(DIM, "🔓 unlocked");
        }
        if o.headlights {
            ui.colored_label(HOT, "lights");
        }
    });
}
