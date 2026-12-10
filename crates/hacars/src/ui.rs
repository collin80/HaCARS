//! The hacker's console (egui), and the 3-D viewport that fills the space
//! left over.
//!
//! - **Top bar**: time controls, bridge status, bus statistics.
//! - **Tap panel** (right):
//!   - **ID view**: one row per CAN ID, bytes coloured by how recently they
//!     changed, like `cansniffer`.
//!   - **Raw log**: every frame, like `candump`. Freeze it, filter it, and see
//!     which frames came from real tools.
//! - **HUD** over the 3-D view: what you can see of the car from outside.

use bevy::camera::visibility::RenderLayers;
use bevy::camera::{CameraOutputMode, Viewport};
use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use bevy::render::render_resource::BlendState;
use bevy::window::PrimaryWindow;
use bevy_egui::egui::{self, Color32, LayerId, RichText, Ui, UiBuilder};
use bevy_egui::{EguiContexts, EguiGlobalSettings, EguiPrimaryContextPass, PrimaryEguiContext};
use can_core::{BusEvent, CanId, NodeId, SimTime};

use crate::camera::{CameraRig, MainCamera};
use crate::controls::{self, TimeCommand};
use crate::sim::runner::{BridgeStatus, SPEEDS};
use crate::sim::traffic::IdStats;
use crate::sync::{Capture, Latest, Sim};

pub struct UiPlugin;

impl Plugin for UiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(FrameTimeDiagnosticsPlugin::default())
            .insert_resource(UiState::default())
            .add_systems(Startup, spawn_ui_camera)
            .add_systems(EguiPrimaryContextPass, draw_ui);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Ids,
    Log,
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
}

impl Default for UiState {
    fn default() -> Self {
        Self { tab: Tab::Ids, frozen: None, filter: String::new(), scroll_to_end: false, last_tab: Tab::Ids }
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

const DIM: Color32 = Color32::from_gray(110);
const NORMAL: Color32 = Color32::from_gray(215);
const HOT: Color32 = Color32::from_rgb(255, 225, 60);
const WARM: Color32 = Color32::from_rgb(255, 150, 40);
const EXTERNAL: Color32 = Color32::from_rgb(90, 210, 255);
const ATTACKER: Color32 = Color32::from_rgb(255, 110, 200);
const GOOD: Color32 = Color32::from_rgb(110, 220, 120);
const WARN: Color32 = Color32::from_rgb(240, 190, 70);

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
    diagnostics: Res<DiagnosticsStore>,
) -> Result {
    let ctx = contexts.ctx_mut()?.clone();
    let mut root = Ui::new(
        ctx.clone(),
        "root".into(),
        UiBuilder::new().layer_id(LayerId::background()).max_rect(ctx.viewport_rect()),
    );
    let mut commands = Vec::new();

    let fps = diagnostics.get(&FrameTimeDiagnosticsPlugin::FPS).and_then(|d| d.smoothed()).unwrap_or(0.0);
    let top =
        egui::Panel::top("time").show(&mut root, |ui| top_bar(ui, &latest, fps, &mut commands)).response.rect.height();
    let mut clear = false;
    let right = egui::Panel::right("tap")
        .resizable(true)
        // Sized from the current window every frame, so it adapts when a tiling
        // window manager resizes the window after start-up.
        .default_size((ctx.viewport_rect().width() * 0.42).clamp(300.0, 720.0))
        .size_range(300.0_f32.min(ctx.viewport_rect().width() * 0.5)..=ctx.viewport_rect().width() * 0.6)
        .show(&mut root, |ui| tap_panel(ui, &latest, &capture, &mut state, &mut clear))
        .response
        .rect
        .width();

    if clear {
        capture.log.clear();
        capture.ids.clear();
        state.frozen = None;
    }
    if !commands.is_empty() {
        let mut g = sim.0.lock();
        for c in commands {
            controls::apply(&mut g.control, c);
        }
    }

    hud(&ctx, top, &latest, &rig);

    // Give the 3-D camera whatever the panels left.
    let scale = window.scale_factor();
    let pos = UVec2::new(0, (top * scale) as u32);
    let size = UVec2::new(window.physical_width(), window.physical_height())
        .saturating_sub(pos + UVec2::new((right * scale) as u32, 0))
        .max(UVec2::ONE);
    camera.viewport = Some(Viewport { physical_position: pos, physical_size: size, ..default() });
    Ok(())
}

fn top_bar(ui: &mut Ui, latest: &Latest, fps: f64, commands: &mut Vec<TimeCommand>) {
    let c = &latest.control;
    ui.horizontal_wrapped(|ui| {
        ui.heading("HaCARs");
        ui.separator();
        ui.monospace(format!("t = {:>9.3} s", latest.car.now.as_secs_f64()));
        let label = if c.paused { "▶ Run" } else { "⏸ Pause" };
        if ui.button(label).on_hover_text("Space").clicked() {
            commands.push(TimeCommand::TogglePause);
        }
        if ui.add_enabled(true, egui::Button::new("Step 10 ms")).on_hover_text(". (pauses first)").clicked() {
            commands.push(TimeCommand::Step);
        }
        ui.separator();
        ui.add_enabled_ui(!c.realtime_lock, |ui| {
            ui.label("Speed:").on_hover_text("[ and ] change speed");
            for s in SPEEDS {
                let text = if s < 1.0 { format!("{s}×") } else { format!("{s:.0}×") };
                if ui.selectable_label((c.speed - s).abs() < 1e-9, text).clicked() {
                    commands.push(TimeCommand::SetSpeed(s));
                }
            }
        });
        let mut lock = c.realtime_lock;
        if ui
            .checkbox(&mut lock, "Lock to real time")
            .on_hover_text("Keep the sim at 1× so timings seen by real tools are exact")
            .changed()
        {
            commands.push(TimeCommand::SetRealtimeLock(lock));
        }
        ui.separator();
        bridge_label(ui, latest);
        ui.separator();
        ui.label(format!("Bus load {:.0}%", latest.bus_load * 100.0));
        ui.label(format!("{:.0} frames/s", latest.frame_rate));
        ui.separator();
        ui.label(format!("{fps:.0} fps"));
        if latest.events_dropped > 0 {
            ui.colored_label(WARN, format!("{} frames dropped by UI", latest.events_dropped));
        }
    });
}

fn bridge_label(ui: &mut Ui, latest: &Latest) {
    match &latest.bridge {
        BridgeStatus::Disabled => {
            ui.colored_label(DIM, "Bridge off");
        }
        BridgeStatus::Connected { iface, stats } => {
            ui.colored_label(GOOD, format!("Bridged: {iface}")).on_hover_text(format!(
                "Bridged to SocketCAN {iface}.\nSent {} · received {} · dropped {}\n\
                     Try: candump -ta {iface}\n     cansend {iface} 25F#0000010000000000",
                stats.sent, stats.received, stats.dropped
            ));
            ui.label(format!("{} in", stats.received));
            if latest.control.effective_speed() != 1.0 || latest.control.paused {
                ui.colored_label(WARN, "(real tools see sim time)").on_hover_text(
                    "While paused or at speeds other than 1×, real tools see the traffic stretched or squeezed.",
                );
            }
        }
        BridgeStatus::Unavailable { iface, error } => {
            ui.colored_label(WARN, format!("No bridge ({iface})")).on_hover_text(format!(
                "{error}\n\nCreate it with scripts/setup-vcan.sh {iface}, then restart the game."
            ));
        }
    }
}

fn tap_panel(ui: &mut Ui, latest: &Latest, capture: &Capture, state: &mut UiState, clear: &mut bool) {
    ui.horizontal(|ui| {
        ui.heading("CAN tap");
        ui.label(format!("{} IDs · {} frames captured", capture.ids.len(), capture.log.total()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Clear").on_hover_text("Forget everything captured so far").clicked() {
                *clear = true;
            }
        });
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut state.tab, Tab::Ids, "ID view");
        ui.selectable_value(&mut state.tab, Tab::Log, "Raw log");
    });
    ui.separator();
    if state.tab != state.last_tab {
        state.last_tab = state.tab;
        state.scroll_to_end = state.tab == Tab::Log;
    }
    match state.tab {
        Tab::Ids => id_view(ui, latest.car.now, capture),
        Tab::Log => log_view(ui, capture, state),
    }
}

/// Byte colour by how long ago it last changed.
fn byte_color(age: Option<std::time::Duration>) -> Color32 {
    match age.map(|a| a.as_secs_f32()) {
        None => DIM,
        Some(a) if a < 0.15 => HOT,
        Some(a) if a < 1.5 => {
            let t = (a - 0.15) / 1.35;
            lerp(WARM, NORMAL, t)
        }
        Some(_) => NORMAL,
    }
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

fn id_view(ui: &mut Ui, now: SimTime, capture: &Capture) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Byte colours:");
        ui.colored_label(HOT, "just changed");
        ui.colored_label(WARM, "changed recently");
        ui.colored_label(NORMAL, "changed earlier");
        ui.colored_label(DIM, "never changed");
    });
    ui.add_space(4.0);
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Grid::new("ids").striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
            for h in ["ID", "Rate", "Count", "Len", "Data"] {
                ui.strong(h);
            }
            ui.end_row();
            for (id, stats) in capture.ids.rows() {
                id_row(ui, *id, stats, now);
                ui.end_row();
            }
        });
    });
}

fn id_row(ui: &mut Ui, id: CanId, s: &IdStats, now: SimTime) {
    // Silent IDs fade, so a stopped sender is easy to spot.
    let silent = (now - s.last_seen).as_secs_f32() > 2.0;
    let id_text = RichText::new(id.to_string()).monospace().strong();
    ui.label(if silent { id_text.color(DIM) } else { id_text });
    let rate = s.rate_hz().map_or_else(|| "–".into(), |hz| format!("{hz:6.1} Hz"));
    ui.monospace(rate).on_hover_text(s.period.map_or("".into(), |p| format!("every {:.1} ms", p * 1000.0)));
    ui.monospace(s.count.to_string());
    ui.monospace(format!("[{}]", s.last.len()));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, b) in s.last.data().iter().enumerate() {
            let text = RichText::new(format!("{b:02X}")).monospace().color(byte_color(s.byte_age(i, now)));
            ui.label(text).on_hover_text(format!("byte {i} = {b} = 0b{b:08b}"));
        }
    });
}

fn parse_filter(filter: &str) -> Option<Vec<u32>> {
    let ids: Vec<u32> = filter
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .filter_map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .collect();
    (!ids.is_empty()).then_some(ids)
}

fn log_view(ui: &mut Ui, capture: &Capture, state: &mut UiState) {
    ui.horizontal(|ui| {
        let frozen = state.frozen.is_some();
        if ui.selectable_label(frozen, "Freeze").on_hover_text("Stop scrolling, to study a moment").clicked() {
            state.frozen = if frozen { None } else { Some(capture.log.iter().copied().collect()) };
        }
        ui.label("Filter IDs:");
        ui.add(egui::TextEdit::singleline(&mut state.filter).hint_text("e.g. 1A4, 25F").desired_width(140.0));
        ui.colored_label(EXTERNAL, "■ from real tools");
        ui.colored_label(ATTACKER, "■ from in-game tap");
    });

    let filter = parse_filter(&state.filter);
    let source: Vec<&BusEvent> = match &state.frozen {
        Some(frozen) => frozen.iter().collect(),
        None => capture.log.iter().collect(),
    };
    let rows: Vec<&BusEvent> = match &filter {
        Some(ids) => source.into_iter().filter(|e| ids.contains(&e.frame.id().raw())).collect(),
        None => source,
    };

    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    let mut area = egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true);
    if std::mem::take(&mut state.scroll_to_end) {
        // The exact content height: egui's row maths overflows on f32::MAX.
        let end = rows.len() as f32 * (row_height + ui.spacing().item_spacing.y);
        area = area.vertical_scroll_offset(end);
    }
    area.show_rows(ui, row_height, rows.len(), |ui, range| {
        for e in &rows[range] {
            let color = match e.origin {
                NodeId::EXTERNAL => EXTERNAL,
                NodeId::ATTACKER => ATTACKER,
                _ => NORMAL,
            };
            let data: Vec<String> = e.frame.data().iter().map(|b| format!("{b:02X}")).collect();
            let line = format!(
                "{:>12.6}  {:>8}  [{:>2}]  {}",
                e.timestamp.as_secs_f64(),
                e.frame.id().to_string(),
                e.frame.len(),
                data.join(" ")
            );
            ui.label(RichText::new(line).monospace().color(color));
        }
    });
}

fn hud(ctx: &egui::Context, top: f32, latest: &Latest, rig: &CameraRig) {
    let car = &latest.car;
    egui::Area::new("hud".into()).fixed_pos(egui::pos2(12.0, top + 10.0)).interactable(false).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.label(RichText::new(format!("Radar gun: {:5.1} km/h", car.speed_kph)).monospace().size(18.0))
                .on_hover_text("The car's true speed, measured from outside");
            ui.label(format!("On: {} · lap {}", car.segment, car.lap + 1));
            ui.label(format!("Camera: {}", rig.mode.label()));
            ui.small("[C] camera   [Space] pause   [.] step   [ ] speed");
            if latest.control.paused {
                ui.colored_label(WARN, RichText::new("PAUSED").strong().size(16.0));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_parsing() {
        assert_eq!(parse_filter("1A4, 25F"), Some(vec![0x1A4, 0x25F]));
        assert_eq!(parse_filter("0x0C4"), Some(vec![0xC4]));
        assert_eq!(parse_filter("  "), None);
        assert_eq!(parse_filter("zz"), None);
    }

    #[test]
    fn byte_colours_fade() {
        use std::time::Duration;
        assert_eq!(byte_color(None), DIM);
        assert_eq!(byte_color(Some(Duration::from_millis(50))), HOT);
        assert_eq!(byte_color(Some(Duration::from_secs(10))), NORMAL);
    }
}
