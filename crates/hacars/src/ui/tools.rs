//! The analysis tools: capture and compare (Diff), the bit view, the
//! signal editor with the player's own database, and the plotter.
//!
//! All of them work on the signal in the editor: its ID is the one the bit
//! view and plot show, and clicking around in them edits it.

use std::collections::BTreeSet;
use std::time::Duration;

use bevy_egui::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use can_core::auth::complete_freshness;
use can_core::log::parse_frame;
use can_core::{
    AuthSpec, ByteOrder, CanFrame, CanId, ChecksumAlgorithm, ChecksumGuess, ChecksumSpec, CounterGuess, MacKey,
    SignalDef, SimTime,
};
use hacars_world::link::{Answer, TxCommand};
use vehicle_sim::RejectReason;

use super::diag::parse_hex;
use super::tap::lerp;
use super::{DIM, HOT, MINE, NORMAL, PlotRef, Tab, UiState, attacker, bad, good, warn};
use crate::game::Game;
use crate::mission::data::Tool;
use crate::mission::progress::{KESTREL, PlayerSignal, Progress};
use crate::sim::traffic::{DiffHit, DiffPhase};
use crate::sim::transmit::{AutoAuth, AutoCounter, TxJob};
use crate::sync::{Capture, Latest};

/// A row of buttons for the IDs seen so far; picks the editor's ID.
fn id_picker(ui: &mut Ui, capture: &Capture, state: &mut UiState) {
    ui.horizontal_wrapped(|ui| {
        ui.label("ID:");
        let selected = state.editor.can_id();
        let ids: Vec<CanId> = capture.ids.rows().map(|(id, _)| *id).collect();
        for id in ids {
            if ui.selectable_label(selected == Some(id), RichText::new(id.to_string()).monospace()).clicked() {
                state.select(id);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Diff

pub(super) fn diff_view(ui: &mut Ui, capture: &mut Capture, state: &mut UiState, tools: &BTreeSet<Tool>) {
    ui.label("Capture and compare: record normal traffic, then do one thing and see only what's different.");
    ui.add_space(4.0);
    let diff = &mut capture.diff;
    ui.horizontal_wrapped(|ui| match diff.phase {
        DiffPhase::Idle => {
            let label = if diff.has_baseline() { "New baseline" } else { "1. Record baseline" };
            if ui.button(label).clicked() {
                diff.start_baseline();
            }
            if diff.has_baseline() && ui.button("Watch again").clicked() {
                diff.start_watching();
            }
        }
        DiffPhase::Baseline => {
            ui.colored_label(warn(), format!("Recording baseline: {} frames.", diff.baseline_frames));
            ui.label("Don't touch anything.");
            let ready = diff.baseline_frames >= 500;
            if ui
                .add_enabled(ready, egui::Button::new("2. Watch for changes"))
                .on_disabled_hover_text("Record a few seconds first")
                .clicked()
            {
                diff.start_watching();
            }
        }
        DiffPhase::Watching => {
            ui.colored_label(good(), format!("Watching: {} frames.", diff.watch_frames));
            ui.label("Now do the thing!");
            if ui.button("Stop").clicked() {
                diff.stop();
            }
        }
    });
    ui.checkbox(&mut diff.ignore_counters, "Hide counters").on_hover_text(
        "Hide bits that sit above an already-changing bit in the same byte: the upper bits of a counter, \
         which move too slowly to show up in a short baseline.",
    );
    ui.separator();

    if diff.phase == DiffPhase::Baseline || (!diff.has_baseline()) {
        ui.weak("Results appear here once you start watching.");
        return;
    }
    let hits = diff.hits();
    if hits.is_empty() {
        ui.weak("Nothing different from the baseline yet.");
        return;
    }
    ui.label(format!("{} differences (click one to inspect it):", hits.len()));
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for hit in hits {
            match hit {
                DiffHit::NewId(id) => {
                    if ui
                        .selectable_label(
                            false,
                            RichText::new(format!("{id}  new ID, never seen in the baseline")).monospace(),
                        )
                        .clicked()
                    {
                        state.select(id);
                        state.tab = Tab::Ids;
                    }
                }
                DiffHit::Bit { id, pos, value } => {
                    let text =
                        format!("{id}  byte {} bit {}  (bit {pos:>2})  became {}", pos / 8, pos % 8, u8::from(value));
                    if ui.selectable_label(false, RichText::new(text).monospace().color(HOT)).clicked() {
                        state.select(id);
                        state.editor.start_bit = pos;
                        state.editor.length = 1;
                        if tools.contains(&Tool::BitView) {
                            state.tab = Tab::Bits;
                        }
                    }
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Bit view

/// Where a bit comes in the order a signal runs through the frame: up the bit numbers in
/// little-endian, and down each byte from its bit 7 in big-endian. It's its own inverse.
fn place(bit: u16, big_endian: bool) -> u16 {
    if big_endian { bit ^ 7 } else { bit }
}

/// The start bit and length of a signal with its ends at these two bits, whichever comes first.
pub(super) fn span(from: u16, to: u16, big_endian: bool) -> (u16, u8) {
    let (from, to) = (place(from, big_endian), place(to, big_endian));
    // No signal is longer than 64 bits. The end it was begun at stays.
    let to = to.clamp(from.saturating_sub(63), from + 63);
    (place(from.min(to), big_endian), (from.abs_diff(to) + 1) as u8)
}

/// The start bit that keeps a signal on the same bits when its byte order becomes
/// `big_endian`. `None` if no signal of that order covers them, or it doesn't exist.
fn start_after_switch(start: u16, length: u8, big_endian: bool) -> Option<u16> {
    let order = if big_endian { ByteOrder::LittleEndian } else { ByteOrder::BigEndian };
    let def = SignalDef::new("x", start, length, order);
    if !def.fits(64) {
        return None;
    }
    let first = def.bit_positions().map(|b| place(b, big_endian)).min()?;
    let last = def.bit_positions().map(|b| place(b, big_endian)).max()?;
    (last - first + 1 == u16::from(length)).then(|| place(first, big_endian))
}

/// Lets the player pick the byte order. The signal stays on the same bits if it can, so
/// its start bit moves to the other end.
pub(super) fn byte_order_choice(ui: &mut Ui, start: &mut u16, length: u8, big_endian: &mut bool) {
    let before = *big_endian;
    ui.radio_value(big_endian, false, "Little-endian (Intel)");
    ui.radio_value(big_endian, true, "Big-endian (Motorola)");
    if *big_endian != before {
        *start = start_after_switch(*start, length, *big_endian).unwrap_or(*start);
    }
}

/// The cells of a grid of bits, for marking a signal by dragging from one end to the other.
#[derive(Default)]
pub(super) struct BitCells {
    cells: Vec<(Rect, u16)>,
    from: Option<u16>,
}

impl BitCells {
    /// Makes room for the cell of `bit`.
    pub fn add(&mut self, ui: &mut Ui, bit: u16) -> (Rect, egui::Response) {
        let (rect, response) = ui.allocate_exact_size(Vec2::new(34.0, 28.0), Sense::click_and_drag());
        if response.is_pointer_button_down_on() || response.clicked() || response.drag_stopped() {
            self.from = Some(bit);
        }
        self.cells.push((rect, bit));
        (rect, response)
    }

    /// The bit the mouse button went down on, and the one nearest to the pointer now.
    pub fn marked(&self, ui: &Ui) -> Option<(u16, u16)> {
        let from = self.from?;
        let at = ui.input(|i| i.pointer.interact_pos())?;
        let distance = |r: &Rect| r.distance_sq_to_pos(at);
        let nearest = self.cells.iter().min_by(|(a, _), (b, _)| distance(a).total_cmp(&distance(b)))?;
        Some((from, nearest.1))
    }
}

/// The editor's signal for display, if it decodes.
fn editor_bits(editor: &PlayerSignal) -> Vec<u16> {
    editor.to_def().map(|d| d.bit_positions().collect()).unwrap_or_default()
}

pub(super) fn bit_view(ui: &mut Ui, now: SimTime, capture: &Capture, state: &mut UiState) {
    id_picker(ui, capture, state);
    let Some(id) = state.editor.can_id() else {
        ui.weak("Pick an ID above (or click one in the ID view).");
        return;
    };
    let Some(stats) = capture.ids.get(id) else {
        ui.weak(format!("ID {id} hasn't been seen yet."));
        return;
    };
    let e = &mut state.editor;
    ui.horizontal_wrapped(|ui| byte_order_choice(ui, &mut e.start_bit, e.length, &mut e.big_endian));
    let drag = if e.big_endian {
        "Press on the most significant bit (M) and drag to the least significant (L)."
    } else {
        "Press on the least significant bit (L) and drag to the most significant (M)."
    };
    ui.label(format!("To mark your signal: {drag}"));
    ui.small("Each row is a byte, bit 7 on the left. Bits glow when they flip. Shift-click moves the signal's end.");
    ui.horizontal_wrapped(|ui| {
        match decode_live(&state.editor, capture) {
            Ok((raw, ..)) => {
                let e = &state.editor;
                let text = format!("start bit {}, length {}: raw 0x{raw:X} = {raw}", e.start_bit, e.length);
                ui.label(RichText::new(text).monospace().size(15.0).color(MINE));
            }
            Err(why) => {
                ui.colored_label(warn(), why);
            }
        }
        let next = ui.small_button("Open Signals");
        if next.on_hover_text("Name this signal, scale it and submit it there").clicked() {
            state.tab = Tab::Signals;
        }
    });
    ui.add_space(4.0);

    let data = stats.last.data();
    let selected = editor_bits(&state.editor);
    let (lsb, msb) = (selected.first().copied(), selected.last().copied());
    let shift = ui.input(|i| i.modifiers.shift);
    let mut clicked = None;
    let mut cells = BitCells::default();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        egui::Grid::new("bits").spacing([3.0, 3.0]).show(ui, |ui| {
            ui.small("byte");
            for bit in (0..8).rev() {
                ui.centered_and_justified(|ui| ui.small(bit.to_string()));
            }
            ui.small("  hex  dec");
            ui.end_row();
            for (byte, &b) in data.iter().enumerate() {
                ui.monospace(format!("{byte:>2}"));
                for bit in (0..8).rev() {
                    let pos = byte * 8 + bit;
                    let value = (b >> bit) & 1;
                    let flips = stats.bit_flips.get(pos).copied().unwrap_or(0);
                    let (rect, response) = cells.add(ui, pos as u16);
                    let bg = match stats.bit_age(pos, now).map(|a| a.as_secs_f32()) {
                        Some(a) if a < 1.5 => lerp(Color32::from_rgb(150, 120, 20), Color32::from_gray(55), a / 1.5),
                        _ if flips > 0 => Color32::from_gray(55),
                        _ => Color32::from_gray(32),
                    };
                    let p = ui.painter();
                    p.rect_filled(rect, 3.0, bg);
                    let pos16 = pos as u16;
                    if selected.contains(&pos16) {
                        p.rect_stroke(rect, 3.0, Stroke::new(2.0, MINE), StrokeKind::Inside);
                    }
                    let text_color = if flips > 0 { NORMAL } else { DIM };
                    p.text(rect.center(), Align2::CENTER_CENTER, value, FontId::monospace(15.0), text_color);
                    p.text(
                        rect.left_top() + Vec2::new(3.0, 1.0),
                        Align2::LEFT_TOP,
                        pos,
                        FontId::proportional(8.5),
                        DIM,
                    );
                    let mark = if Some(pos16) == lsb && Some(pos16) == msb {
                        ""
                    } else if Some(pos16) == lsb {
                        "L"
                    } else if Some(pos16) == msb {
                        "M"
                    } else {
                        ""
                    };
                    p.text(
                        rect.right_bottom() - Vec2::new(3.0, 1.0),
                        Align2::RIGHT_BOTTOM,
                        mark,
                        FontId::proportional(9.0),
                        MINE,
                    );
                    let response = response
                        .on_hover_text(format!("bit {pos} (byte {byte}, bit {bit}) = {value}\nflipped {flips} times"));
                    if response.clicked() {
                        clicked = Some(pos16);
                    }
                }
                ui.monospace(format!("  {b:02X}  {b:>3}"));
                ui.end_row();
            }
        });
    });

    let e = &mut state.editor;
    if shift {
        if let Some(pos) = clicked {
            (e.start_bit, e.length) = span(e.start_bit, pos, e.big_endian);
        }
    } else if let Some((from, to)) = cells.marked(ui) {
        (e.start_bit, e.length) = span(from, to, e.big_endian);
    }
}

// ---------------------------------------------------------------------------
// Signal editor

/// Raw and physical value of the editor's signal in the latest frame.
fn decode_live(editor: &PlayerSignal, capture: &Capture) -> Result<(u64, f64, String), String> {
    let id = editor.can_id().ok_or("Set a message ID (hex).")?;
    let def = editor.to_def().ok_or("This signal can't exist: check the start bit and length.")?;
    let stats = capture.ids.get(id).ok_or(format!("ID {id} hasn't been seen yet."))?;
    let data = stats.last.data();
    let raw = def
        .extract_raw(data)
        .ok_or(format!("It doesn't fit in ID {id}'s {}-byte frame: check the start bit and length.", data.len()))?;
    Ok((raw, def.raw_to_physical(raw), def.unit))
}

fn format_value(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { format!("{v:.0}") } else { format!("{v:.3}") }
}

pub(super) fn signal_view(ui: &mut Ui, latest: &Latest, capture: &Capture, state: &mut UiState, game: &mut Game) {
    let make = latest.car.make.as_str();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.strong("Signal editor");
        let e = &mut state.editor;
        egui::Grid::new("editor").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label("Message ID");
            ui.add(egui::TextEdit::singleline(&mut e.id).hint_text("hex, e.g. 1A4").desired_width(80.0));
            ui.end_row();
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut e.name).desired_width(160.0));
            ui.end_row();
            ui.label("Start bit").on_hover_text(
                "Little-endian: the least significant bit. Big-endian: the most significant bit (DBC convention).",
            );
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut e.start_bit).range(0..=511).speed(0.1));
                ui.label("Length");
                ui.add(egui::DragValue::new(&mut e.length).range(1..=64).speed(0.1));
                ui.label("bits");
            });
            ui.end_row();
            ui.label("Byte order");
            ui.horizontal(|ui| {
                byte_order_choice(ui, &mut e.start_bit, e.length, &mut e.big_endian);
            });
            ui.end_row();
            ui.label("Signed");
            ui.checkbox(&mut e.signed, "two's complement");
            ui.end_row();
            ui.label("Scale, offset");
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut e.scale).speed(0.001).max_decimals(6));
                ui.label("× raw +");
                ui.add(egui::DragValue::new(&mut e.offset).speed(0.1).max_decimals(4));
            });
            ui.end_row();
            ui.label("Unit");
            ui.add(egui::TextEdit::singleline(&mut e.unit).desired_width(80.0));
            ui.end_row();
        });

        ui.add_space(6.0);
        match decode_live(&state.editor, capture) {
            Ok((raw, value, unit)) => {
                ui.label(
                    RichText::new(format!("raw 0x{raw:X} = {raw}  →  {} {unit}", format_value(value)))
                        .monospace()
                        .size(17.0)
                        .color(MINE),
                );
                let bits = editor_bits(&state.editor);
                ui.small(format!("Bits, most significant first: {:?}", bits.iter().rev().collect::<Vec<_>>()));
            }
            Err(why) => {
                ui.colored_label(warn(), why);
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let target = game.active.as_ref().and_then(|a| {
                let m = game.mission()?;
                (0..m.objectives.len()).find(|&i| !a.state.done[i] && m.objectives[i].check.wants_signal())
            });
            let wait = game.active.as_ref().map_or(0.0, |a| a.state.wait);
            if let Some(i) = target
                && ui
                    .add_enabled(wait <= 0.0, egui::Button::new(RichText::new("Submit as answer").strong()))
                    .on_hover_text("Check this signal against the objective")
                    .clicked()
            {
                game.answer(i, Answer::Signal(state.editor.clone()));
            }
            let save = ui.add_enabled(!make.is_empty(), egui::Button::new("Save to my signals"));
            if save.on_disabled_hover_text("Tap a car first").clicked() {
                game.remember_signal(&state.editor, make);
            }
            if ui.button("New").on_hover_text("Start a fresh signal on the same ID").clicked() {
                state.editor = PlayerSignal { id: state.editor.id.clone(), ..PlayerSignal::default() };
            }
        });
        if let Some(a) = &game.active {
            super::mission::wait_note(ui, a.state.wait);
            for (i, fb) in a.state.feedback.iter().enumerate() {
                let is_signal = game.mission().is_some_and(|m| m.objectives[i].check.wants_signal());
                if let (true, Some(fb)) = (is_signal, fb) {
                    ui.colored_label(bad(), fb);
                }
            }
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.strong(if make.is_empty() { "My signals".into() } else { format!("My signals for {make} cars") });
            let export = ui.add_enabled(!make.is_empty(), egui::Button::new("Export DBC"));
            if export.on_hover_text("Write them as a DBC file for real tools").clicked() {
                game.notice = Some(export_dbc(&game.progress, make));
            }
        });
        let here = game.progress.signals.iter().filter(|s| s.make == make).count();
        let elsewhere = game.progress.signals.len() - here;
        if here == 0 {
            ui.weak("Signals you save (or get right) are kept here, with their live values.");
        }
        if elsewhere > 0 {
            ui.weak(format!("{elsewhere} more for other makes. They show when you look at one of those cars."));
        }
        let mut load = None;
        let mut delete = None;
        egui::Grid::new("my-signals").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for (i, s) in game.progress.signals.iter().enumerate().filter(|(_, s)| s.make == make) {
                ui.label(&s.name);
                ui.monospace(&s.id);
                let value =
                    decode_live(s, capture).map_or_else(|_| "–".into(), |(_, v, u)| format!("{} {u}", format_value(v)));
                ui.monospace(value);
                if ui.small_button("Edit").clicked() {
                    load = Some(i);
                }
                if ui.small_button("Delete").clicked() {
                    delete = Some(i);
                }
                ui.end_row();
            }
        });
        if let Some(i) = load {
            state.editor = game.progress.signals[i].clone();
        }
        if let Some(i) = delete {
            game.forget_signal(game.progress.signals[i].clone());
        }
    });
}

/// "my_signals.dbc" for Kestrels, "my_signals_tamarin_auto.dbc" for a Tamarin Auto.
fn dbc_name(make: &str) -> String {
    if make == KESTREL {
        return "my_signals.dbc".into();
    }
    format!("my_signals_{}.dbc", make.to_lowercase().replace(' ', "_"))
}

fn export_dbc(progress: &Progress, make: &str) -> String {
    let Some(dir) = crate::store::dir() else { return "No home directory to export to.".into() };
    let path = dir.join(dbc_name(make));
    let text = can_core::dbc::to_dbc(&progress.signal_db(make));
    match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, text)) {
        Ok(()) => format!(
            "Exported to {}\nTry: candump vcan0 | python3 -m cantools decode {}",
            path.display(),
            path.display()
        ),
        Err(e) => format!("Couldn't export: {e}"),
    }
}

// ---------------------------------------------------------------------------
// Plotter

const REF_COLOR: Color32 = Color32::from_rgb(255, 170, 60);

pub(super) fn plot_view(ui: &mut Ui, latest: &Latest, capture: &Capture, state: &mut UiState) {
    ui.horizontal_wrapped(|ui| {
        ui.label("Show the last");
        for secs in [10.0, 20.0, 60.0] {
            ui.selectable_value(&mut state.plot_secs, secs, format!("{secs:.0} s"));
        }
        ui.separator();
        ui.label("Compare with");
        egui::ComboBox::from_id_salt("plot-ref").selected_text(ref_label(state.plot_ref)).show_ui(ui, |ui| {
            for r in [PlotRef::RadarSpeed, PlotRef::Steering, PlotRef::Throttle, PlotRef::Brake, PlotRef::None] {
                ui.selectable_value(&mut state.plot_ref, r, ref_label(r));
            }
        });
    });

    let def = state.editor.to_def();
    let stats = state.editor.can_id().and_then(|id| capture.ids.get(id));
    let (Some(def), Some(stats)) = (def, stats) else {
        ui.weak("Plots the signal in the Signals tab. Pick an ID and bits there (or click a byte in the ID view).");
        return;
    };
    ui.horizontal(|ui| {
        ui.colored_label(MINE, format!("■ {} ({} bits from {})", state.editor.name, def.length, def.start_bit));
        if state.plot_ref != PlotRef::None {
            ui.colored_label(REF_COLOR, format!("■ {}", ref_label(state.plot_ref)));
        }
    });

    let now = latest.car.now.as_secs_f64();
    let from = now - state.plot_secs;
    let mine: Vec<(f64, f64)> = stats
        .history
        .iter()
        .map(|(t, f)| (t.as_secs_f64(), f))
        .filter(|(t, _)| *t >= from)
        .filter_map(|(t, f)| def.decode(f.data()).map(|v| (t, v)))
        .collect();
    let reference: Vec<(f64, f64)> = latest
        .trace
        .iter()
        .filter(|s| s.t >= from)
        .filter_map(|s| {
            Some((
                s.t,
                match state.plot_ref {
                    PlotRef::None => return None,
                    PlotRef::RadarSpeed => s.speed_kph,
                    PlotRef::Steering => s.steering_deg,
                    PlotRef::Throttle => s.throttle_pct,
                    PlotRef::Brake => s.brake_pct,
                },
            ))
        })
        .collect();

    let size = Vec2::new(ui.available_width(), (ui.available_height() - 8.0).max(160.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, Color32::from_gray(22));
    let plot = rect.shrink2(Vec2::new(64.0, 18.0));
    for i in 0..=4 {
        let y = plot.top() + plot.height() * i as f32 / 4.0;
        p.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, Color32::from_gray(40)),
        );
    }
    let x_of = |t: f64| plot.left() + ((t - from) / state.plot_secs) as f32 * plot.width();
    let font = FontId::monospace(11.0);
    p.text(
        Pos2::new(plot.left(), rect.bottom() - 2.0),
        Align2::LEFT_BOTTOM,
        format!("-{:.0} s", state.plot_secs),
        font.clone(),
        DIM,
    );
    p.text(Pos2::new(plot.right(), rect.bottom() - 2.0), Align2::RIGHT_BOTTOM, "now", font.clone(), DIM);

    // The reference goes underneath, wide and faint, so a perfect match still shows both.
    if let Some((lo, hi)) = draw_series(&p, plot, &reference, REF_COLOR.gamma_multiply(0.6), 4.0, x_of) {
        p.text(
            Pos2::new(rect.right() - 4.0, plot.top()),
            Align2::RIGHT_CENTER,
            format!("{hi:.1}"),
            font.clone(),
            REF_COLOR,
        );
        p.text(
            Pos2::new(rect.right() - 4.0, plot.bottom()),
            Align2::RIGHT_CENTER,
            format!("{lo:.1}"),
            font.clone(),
            REF_COLOR,
        );
    }
    if let Some((lo, hi)) = draw_series(&p, plot, &mine, MINE, 1.6, x_of) {
        p.text(Pos2::new(rect.left() + 4.0, plot.top()), Align2::LEFT_CENTER, format_value(hi), font.clone(), MINE);
        p.text(Pos2::new(rect.left() + 4.0, plot.bottom()), Align2::LEFT_CENTER, format_value(lo), font.clone(), MINE);
    } else {
        p.text(plot.center(), Align2::CENTER_CENTER, "no frames in this window", font.clone(), DIM);
    }

    // Read-out under the pointer.
    if let Some(pos) = response.hover_pos().filter(|p| plot.x_range().contains(p.x)) {
        let t = from + f64::from((pos.x - plot.left()) / plot.width()) * state.plot_secs;
        p.line_segment([Pos2::new(pos.x, plot.top()), Pos2::new(pos.x, plot.bottom())], Stroke::new(1.0, DIM));
        let nearest =
            |s: &[(f64, f64)]| s.iter().min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs())).map(|x| x.1);
        let mut text = format!("t = {t:.2} s");
        if let Some(v) = nearest(&mine) {
            text += &format!("\nyours: {}", format_value(v));
        }
        if let Some(v) = nearest(&reference) {
            text += &format!("\n{}: {v:.1}", ref_label(state.plot_ref));
        }
        p.text(pos + Vec2::new(8.0, -8.0), Align2::LEFT_BOTTOM, text, font, NORMAL);
    }
}

fn ref_label(r: PlotRef) -> &'static str {
    match r {
        PlotRef::None => "nothing",
        PlotRef::RadarSpeed => "radar gun speed (km/h)",
        PlotRef::Steering => "steering wheel (deg)",
        PlotRef::Throttle => "throttle pedal (%)",
        PlotRef::Brake => "brake pedal (%)",
    }
}

/// Draws a series scaled to its own range as steps (CAN values hold until
/// the next frame). Returns the range, or `None` if there's nothing to draw.
fn draw_series(
    p: &egui::Painter,
    plot: Rect,
    series: &[(f64, f64)],
    color: Color32,
    width: f32,
    x_of: impl Fn(f64) -> f32,
) -> Option<(f64, f64)> {
    let (lo, hi) = series.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &(_, v)| (lo.min(v), hi.max(v)));
    if !lo.is_finite() {
        return None;
    }
    let (lo, hi) = if hi - lo < 1e-9 { (lo - 1.0, hi + 1.0) } else { (lo, hi) };
    let y_of = |v: f64| plot.bottom() - ((v - lo) / (hi - lo)) as f32 * plot.height();
    // Thin out to about one point per pixel column.
    let step = (series.len() / (plot.width() as usize).max(1)).max(1);
    let mut points: Vec<Pos2> = Vec::with_capacity(series.len() / step * 2 + 2);
    for (i, &(t, v)) in series.iter().enumerate().step_by(step) {
        let pos = Pos2::new(x_of(t), y_of(v));
        if i > 0
            && let Some(prev) = points.last().copied()
        {
            points.push(Pos2::new(pos.x, prev.y));
        }
        points.push(pos);
    }
    if let Some(&(_, v)) = series.last() {
        points.push(Pos2::new(plot.right(), y_of(v)));
    }
    p.line(points, Stroke::new(width, color));
    Some((lo, hi))
}

// ---------------------------------------------------------------------------
// Transmit

/// The Transmit tool's working frame and injection options.
#[derive(Clone)]
pub(super) struct TxDraft {
    /// The frame in cansend notation, e.g. `25F#0000010000000000`.
    pub raw: String,
    pub period_ms: f64,
    pub counter_on: bool,
    pub counter_start_bit: u16,
    pub counter_len: u8,
    pub counter_step: u64,
    /// Seed the counter from the value last seen on the bus, so the first frame
    /// looks fresh to the receiver.
    pub seed_counter: bool,
    pub checksum_on: bool,
    pub checksum_algo: ChecksumAlgorithm,
    pub checksum_byte: usize,
    pub checksum_data_id_on: bool,
    pub checksum_data_id: u16,
    pub auth_on: bool,
    pub auth: AuthSpec,
    /// In hex, as typed. Crack uses it too.
    pub auth_key: String,
    /// Why the last send didn't go out.
    pub problem: Option<String>,
    /// Index into the player's saved signals, for the frame builder.
    pub build_signal: usize,
    pub build_value: f64,
}

impl Default for TxDraft {
    fn default() -> Self {
        Self {
            raw: "25F#0000010000000000".into(),
            period_ms: 10.0,
            counter_on: false,
            counter_start_bit: 48,
            counter_len: 4,
            counter_step: 1,
            seed_counter: true,
            checksum_on: false,
            checksum_algo: ChecksumAlgorithm::Xor8,
            checksum_byte: 7,
            checksum_data_id_on: false,
            checksum_data_id: 0,
            auth_on: false,
            auth: AuthSpec { first: 2, mac_len: 4 },
            auth_key: String::new(),
            problem: None,
            build_signal: 0,
            build_value: 0.0,
        }
    }
}

const CS_PRESETS: &[(&str, ChecksumAlgorithm)] = &[
    ("XOR-8", ChecksumAlgorithm::Xor8),
    ("SUM-8", ChecksumAlgorithm::Sum8),
    ("CRC-8/SAE-J1850", ChecksumAlgorithm::CRC8_SAE_J1850),
    ("CRC-8/SMBUS", ChecksumAlgorithm::CRC8_SMBUS),
    ("CRC-16/CCITT-FALSE", ChecksumAlgorithm::CRC16_CCITT_FALSE),
];

fn algo_name(a: ChecksumAlgorithm) -> String {
    if let Some((name, _)) = CS_PRESETS.iter().find(|(_, p)| *p == a) {
        return (*name).to_string();
    }
    match a {
        ChecksumAlgorithm::Crc8 { poly, init, xor_out } => {
            format!("CRC-8 (poly {poly:02X}, init {init:02X}, xor {xor_out:02X})")
        }
        ChecksumAlgorithm::Crc16 { poly, init, xor_out } => {
            format!("CRC-16 (poly {poly:04X}, init {init:04X}, xor {xor_out:04X})")
        }
        _ => "checksum".to_string(),
    }
}

/// The counter field as a signal definition, if the draft has a valid one.
fn draft_counter_def(d: &TxDraft) -> SignalDef {
    SignalDef::little_endian("counter", d.counter_start_bit, d.counter_len.clamp(1, 32))
}

fn draft_checksum(d: &TxDraft) -> ChecksumSpec {
    ChecksumSpec {
        algorithm: d.checksum_algo,
        byte_index: d.checksum_byte,
        data_id: d.checksum_data_id_on.then_some(d.checksum_data_id),
    }
}

/// Builds a send from the draft, or says what's wrong with it. With a MAC, the
/// freshness value still has to be [found](find_freshness).
fn build_from_draft(d: &TxDraft, capture: &Capture) -> Result<TxJob, String> {
    let frame = parse_frame(&d.raw).map_err(|e| e.to_string())?;
    let counter = if d.counter_on {
        let def = draft_counter_def(d);
        if !def.fits(frame.len()) {
            return Err("The counter field doesn't fit in this frame.".into());
        }
        let step = d.counter_step.max(1);
        let seen = capture.ids.get(frame.id()).and_then(|s| def.extract_raw(s.last.data()));
        let value = seen.filter(|_| d.seed_counter).map_or(0, |seen| seen + step);
        Some(AutoCounter { def, value, step })
    } else {
        None
    };
    let checksum = d.checksum_on.then(|| draft_checksum(d));
    if checksum.is_some_and(|c| c.bytes().end > frame.len()) {
        return Err("The checksum byte is outside this frame.".into());
    }
    let auth = if d.auth_on {
        let key = parse_key(&d.auth_key).ok_or("The MAC needs a key of 16 bytes (32 hex digits).")?;
        if counter.is_none() {
            return Err("The MAC needs the counter too: turn on Auto counter.".into());
        }
        if d.auth.mac_start(frame.len()).is_none() {
            return Err("The MAC doesn't fit in this frame.".into());
        }
        Some(AutoAuth { spec: d.auth, key })
    } else {
        None
    };
    let period = Duration::from_secs_f64((d.period_ms / 1000.0).max(0.001));
    Ok(TxJob { frame, period, next_due: SimTime::ZERO, counter, checksum, auth, sent: 0, serial: 0 })
}

/// A key as the UDS tab shows it, with or without the 3 bytes before it in the answer.
fn parse_key(text: &str) -> Option<MacKey> {
    let bytes = parse_hex(text)?;
    let key = if bytes.len() == 19 && bytes[0] == 0x62 { &bytes[3..] } else { &bytes[..] };
    key.try_into().ok().map(MacKey::new)
}

/// The freshness value of a recently captured frame. It's only to be found
/// with the right key. Slow if the key is wrong, so not for every frame.
fn find_freshness(auth: &AutoAuth, id: CanId, counter: &SignalDef, capture: &Capture) -> Option<u32> {
    // Not just the last one: it might be a frame that somebody forged badly.
    let recent = capture.ids.get(id)?.history.iter().rev().take(3);
    recent.into_iter().find_map(|(_, f)| auth.spec.find_freshness(&auth.key, id, f.data(), counter))
}

/// The same for a key that the car has replaced since: the freshness value of
/// the last captured frame it fits, if the log goes back far enough. A retired
/// key should fail at the car, not here.
fn find_old_freshness(auth: &AutoAuth, id: CanId, counter: &SignalDef, capture: &Capture) -> Option<u32> {
    let mut frames = capture.log.iter().map(|e| e.frame).filter(|f| f.id() == id);
    let mut last = auth.spec.find_freshness(&auth.key, id, frames.next()?.data(), counter)?;
    for f in frames {
        let Some(sent) = counter.extract_raw(f.data()) else { continue };
        let next = complete_freshness(last, sent, counter.length);
        if auth.spec.verify(&auth.key, id, f.data(), next) {
            last = next;
        }
    }
    Some(last)
}

/// Gives a send with a MAC its freshness value.
fn freshen(job: &mut TxJob, capture: &Capture) -> Result<(), String> {
    let (Some(auth), Some(counter)) = (&job.auth, &mut job.counter) else { return Ok(()) };
    let id = job.frame.id();
    let found = find_freshness(auth, id, &counter.def, capture)
        .or_else(|| find_old_freshness(auth, id, &counter.def, capture))
        .ok_or_else(|| format!("Not sent: no captured {id} frame has a MAC this key could have made."))?;
    counter.value = u64::from(found) + counter.step;
    Ok(())
}

pub(super) fn transmit_view(
    ui: &mut Ui,
    latest: &Latest,
    capture: &Capture,
    state: &mut UiState,
    game: &mut Game,
    cmds: &mut Vec<TxCommand>,
) {
    ui.label(
        "Send frames onto the bus. Receivers act on the latest valid frame, so a single send only \
         flickers — send repeating, faster than the real ECU, to make it stick.",
    );
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let d = &mut state.tx;

        ui.horizontal(|ui| {
            ui.label("Frame");
            ui.add(egui::TextEdit::singleline(&mut d.raw).desired_width(220.0).font(egui::TextStyle::Monospace))
                .on_hover_text(
                    "cansend notation: ID#DATA in hex, e.g. 25F#0000010000000000. \
                     Two # and a 1 make it CAN FD: 0B2##1 and then the data.",
                );
            let last = state.editor.can_id().and_then(|id| capture.ids.get(id)).map(|s| s.last);
            let copy = ui.add_enabled(last.is_some(), egui::Button::new("Copy latest"));
            let copy = copy.on_hover_text("Start from the latest frame of the ID selected in the other tools");
            if copy.on_disabled_hover_text("Select an ID in the ID view first").clicked()
                && let Some(frame) = last
            {
                d.raw = frame.to_string();
            }
        });
        match parse_frame(&d.raw) {
            Ok(f) => ui.small(
                RichText::new(format!("{} · {} bytes{}", f.id(), f.len(), if f.is_fd() { " · CAN FD" } else { "" }))
                    .color(DIM),
            ),
            Err(e) => ui.colored_label(warn(), e.to_string()),
        };

        // --- Frame builder ---------------------------------------------------
        let id = parse_frame(&d.raw).ok().map(|f| f.id());
        egui::CollapsingHeader::new("Build it from a signal").default_open(false).show(ui, |ui| {
            let matching: Vec<(usize, &PlayerSignal)> = game
                .progress
                .signals
                .iter()
                .enumerate()
                .filter(|(_, s)| s.can_id() == id && s.make == latest.car.make)
                .collect();
            if matching.is_empty() {
                ui.weak("Save a signal for this ID in the Signals tab, then set its value here.");
                return;
            }
            if !matching.iter().any(|(i, _)| *i == d.build_signal) {
                d.build_signal = matching[0].0;
            }
            egui::ComboBox::from_id_salt("tx-build")
                .selected_text(game.progress.signals.get(d.build_signal).map_or("", |s| s.name.as_str()))
                .show_ui(ui, |ui| {
                    for (i, s) in &matching {
                        ui.selectable_value(&mut d.build_signal, *i, &s.name);
                    }
                });
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(&mut d.build_value).speed(0.5));
                if let Some(sig) = game.progress.signals.get(d.build_signal) {
                    ui.weak(&sig.unit);
                    if ui.button("Write into frame").clicked()
                        && let (Ok(mut frame), Some(def)) = (parse_frame(&d.raw), sig.to_def())
                        && def.encode(frame.data_mut(), d.build_value).is_ok()
                    {
                        d.raw = frame.to_string();
                    }
                }
            });
        });

        // --- Integrity -------------------------------------------------------
        let in_use = d.counter_on || d.checksum_on || d.auth_on;
        egui::CollapsingHeader::new("Rolling counter & checksum").default_open(in_use).show(ui, |ui| {
            ui.checkbox(&mut d.counter_on, "Auto counter")
                .on_hover_text("Writes an incrementing value each send, so a counter check sees a fresh frame.");
            if d.counter_on {
                ui.horizontal(|ui| {
                    ui.label("start bit");
                    ui.add(egui::DragValue::new(&mut d.counter_start_bit).range(0..=511));
                    ui.label("len");
                    ui.add(egui::DragValue::new(&mut d.counter_len).range(1..=16));
                    ui.label("step");
                    ui.add(egui::DragValue::new(&mut d.counter_step).range(1..=15));
                });
                ui.checkbox(&mut d.seed_counter, "Continue the sequence seen on the bus");
            }
            ui.add_space(4.0);
            ui.checkbox(&mut d.checksum_on, "Auto checksum")
                .on_hover_text("Recomputes the checksum byte after everything else, so a checksum check passes.");
            if d.checksum_on {
                egui::ComboBox::from_id_salt("tx-cs").selected_text(algo_name(d.checksum_algo)).show_ui(ui, |ui| {
                    for (name, algo) in CS_PRESETS {
                        ui.selectable_value(&mut d.checksum_algo, *algo, *name);
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("byte");
                    ui.add(egui::DragValue::new(&mut d.checksum_byte).range(0..=63));
                    ui.checkbox(&mut d.checksum_data_id_on, "data ID");
                    if d.checksum_data_id_on {
                        let digits = d.checksum_algo.width() * 2;
                        ui.add(egui::DragValue::new(&mut d.checksum_data_id).hexadecimal(digits, false, true));
                    }
                });
                ui.small("The Crack tab can work these out for you and fill them in.");
            }
            // Only the newest cars authenticate messages, and they use CAN FD for it.
            if d.auth_on || parse_frame(&d.raw).is_ok_and(|f| f.is_fd()) {
                ui.add_space(4.0);
                ui.checkbox(&mut d.auth_on, "Auto MAC").on_hover_text(MAC_HELP);
                if d.auth_on {
                    ui.horizontal(|ui| {
                        ui.label("key");
                        key_field(ui, &mut d.auth_key);
                    });
                    ui.horizontal(|ui| {
                        ui.label("covers from byte");
                        ui.add(egui::DragValue::new(&mut d.auth.first).range(0..=63));
                        ui.label("· MAC bytes at the end");
                        ui.add(egui::DragValue::new(&mut d.auth.mac_len).range(1..=16));
                    });
                }
            }
        });

        // --- Send controls ---------------------------------------------------
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("every");
            ui.add(egui::DragValue::new(&mut d.period_ms).range(1.0..=2000.0).suffix(" ms"));
        });
        let built = build_from_draft(&state.tx, capture);
        ui.horizontal_wrapped(|ui| {
            match &built {
                Ok(job) => {
                    let mut send = |command: fn(Box<TxJob>) -> TxCommand| {
                        let mut job = Box::new(job.clone());
                        state.tx.problem = freshen(&mut job, capture).err();
                        if state.tx.problem.is_none() {
                            cmds.push(command(job));
                        }
                    };
                    if ui.button("Send once").clicked() {
                        send(TxCommand::SendOnce);
                    }
                    if ui
                        .button(RichText::new("Send repeating").strong())
                        .on_hover_text("Inject this frame at the period above until you stop it")
                        .clicked()
                    {
                        send(TxCommand::Start);
                    }
                }
                Err(why) => {
                    ui.colored_label(warn(), why);
                }
            }
            if !latest.tx_jobs.is_empty() && ui.button("Stop all").clicked() {
                cmds.push(TxCommand::StopAll);
            }
        });

        if let Some(why) = &state.tx.problem {
            ui.colored_label(warn(), why);
        }

        // --- Replay ----------------------------------------------------------
        if ui
            .button("Replay the log")
            .on_hover_text("Re-send every captured frame, keeping its original timing (like canplayer)")
            .clicked()
        {
            let frames = replay_frames(capture);
            if !frames.is_empty() {
                cmds.push(TxCommand::Replay(frames));
            }
        }

        // --- Running jobs ----------------------------------------------------
        if !latest.tx_jobs.is_empty() {
            ui.separator();
            ui.strong("Sending now");
            for job in &latest.tx_jobs {
                ui.horizontal(|ui| {
                    ui.colored_label(attacker(), RichText::new(job.id.to_string()).monospace());
                    ui.label(format!("every {:.0} ms", job.period.as_secs_f64() * 1000.0));
                    ui.weak(format!("{} sent", job.sent));
                    if job.has_counter {
                        ui.small("+counter");
                    }
                    if job.has_checksum {
                        ui.small("+checksum");
                    }
                    if job.has_mac {
                        ui.small("+MAC");
                    }
                    if ui.small_button("Stop").clicked() {
                        cmds.push(TxCommand::Stop(job.serial));
                    }
                });
            }
        }

        // --- Feedback --------------------------------------------------------
        ui.separator();
        let st = &latest.car.stats;
        ui.label(format!("Injected {} · rejected {}", st.frames_injected, st.frames_rejected));
        if st.frames_refused > 0 {
            ui.colored_label(bad(), format!("CAN FD frames lost on a classic bus: {}", st.frames_refused))
                .on_hover_text(
                    "The controllers on a classic CAN bus don't know CAN FD. They take such a frame for an error and \
                 destroy it. Send classic frames there.",
                );
        }
        if let Some(r) = st.last_rejection {
            let reason = match r.reason {
                RejectReason::BadChecksum => "bad checksum",
                RejectReason::StaleCounter => "stale counter",
                RejectReason::BadMac => "wrong MAC",
                RejectReason::WrongLength => "wrong length",
            };
            let on = match &latest.car.buses[..] {
                [_] => String::new(),
                buses => buses.get(r.bus.index()).map_or(String::new(), |b| format!(" on {}", b.name)),
            };
            ui.colored_label(bad(), format!("Last rejected: {}{on} — {reason}", r.id)).on_hover_text(match r.reason {
                RejectReason::BadMac => {
                    "Counter and checksum were fine, but the message authentication code wasn't: whoever sent \
                         this doesn't have the key, or it's a recording."
                }
                _ => "A receiver dropped this frame. Fix the counter or checksum and try again.",
            });
        }
    });
}

/// Captured frames as `(offset from the first, frame)`, for replay.
fn replay_frames(capture: &Capture) -> Vec<(Duration, CanFrame)> {
    let mut iter = capture.log.iter();
    let Some(first) = iter.next() else { return Vec::new() };
    let start = first.timestamp;
    std::iter::once(first).chain(iter).map(|e| (e.timestamp - start, e.frame)).collect()
}

// ---------------------------------------------------------------------------
// Checksum / counter solver ("Crack")

#[derive(Default)]
pub(super) struct SolveState {
    id: Option<CanId>,
    counters: Vec<CounterGuess>,
    checksums: Vec<ChecksumGuess>,
    /// How many bytes at the end change every time.
    noisy_tail: usize,
    /// The last key tried: the MAC's place and the freshness value if it fits.
    key: Option<Option<(AuthSpec, u32)>>,
    ran: bool,
}

impl SolveState {
    fn analyse(id: CanId, samples: &[Vec<u8>]) -> Self {
        let refs: Vec<&[u8]> = samples.iter().map(Vec::as_slice).collect();
        Self {
            id: Some(id),
            counters: can_core::find_counters(&refs),
            checksums: can_core::find_checksums(&refs),
            noisy_tail: can_core::auth::noisy_tail(&refs),
            key: None,
            ran: true,
        }
    }

    /// The counter that goes into the MAC as the visible part of the freshness value.
    fn auth_counter(&self) -> Option<SignalDef> {
        let c = self.counters.iter().find(|c| c.length == 8)?;
        Some(SignalDef::little_endian("counter", c.start_bit, c.length))
    }

    fn try_key(&mut self, key: MacKey, counter: &SignalDef, capture: &Capture) {
        let Some(id) = self.id else { return };
        let first = self.checksums.first().filter(|g| g.spec.byte_index == 0).map_or(0, |g| g.spec.bytes().end);
        let spec = AuthSpec { first, mac_len: self.noisy_tail };
        self.key = Some(find_freshness(&AutoAuth { spec, key }, id, counter, capture).map(|f| (spec, f)));
    }
}

/// The latest frames of one ID, oldest first.
fn recent_samples(capture: &Capture, id: CanId) -> Vec<Vec<u8>> {
    let history = capture.ids.get(id).map(|s| s.history.iter().rev().take(128).rev());
    history.into_iter().flatten().map(|(_, f)| f.data().to_vec()).collect()
}

/// Analyses the selected ID and fills in `key`, as a player would. For screenshots.
pub(crate) fn crack_selected(capture: &Capture, state: &mut UiState, key: [u8; 16]) {
    let Some(id) = state.editor.can_id() else { return };
    state.solve = SolveState::analyse(id, &recent_samples(capture, id));
    state.tx.auth_key = can_core::uds::hex(&key);
    if let Some(counter) = state.solve.auth_counter() {
        state.solve.try_key(MacKey::new(key), &counter, capture);
    }
    if let Some(frame) = capture.ids.get(id).map(|s| s.last) {
        state.tx.raw = frame.to_string();
    }
    if let Some(Some((spec, _))) = state.solve.key {
        let d = &mut state.tx;
        (d.auth_on, d.auth) = (true, spec);
        if let Some(c) = state.solve.auth_counter() {
            (d.counter_on, d.counter_start_bit, d.counter_len) = (true, c.start_bit, c.length);
        }
        if let Some(g) = state.solve.checksums.first() {
            (d.checksum_on, d.checksum_algo, d.checksum_byte) = (true, g.spec.algorithm, g.spec.byte_index);
            (d.checksum_data_id_on, d.checksum_data_id) = (g.spec.data_id.is_some(), g.spec.data_id.unwrap_or(0));
        }
    }
}

pub(super) fn solver_view(ui: &mut Ui, capture: &Capture, state: &mut UiState) {
    ui.label(
        "Protected messages carry a rolling counter and a checksum. Capture a stretch of one ID, \
         then let this work them out from the frames, the way a script would.",
    );
    id_picker(ui, capture, state);
    let Some(id) = state.editor.can_id() else {
        ui.weak("Pick an ID above.");
        return;
    };
    let samples = recent_samples(capture, id);

    ui.horizontal(|ui| {
        if ui
            .add_enabled(samples.len() >= 8, egui::Button::new("Analyse"))
            .on_disabled_hover_text("Capture at least 8 frames of this ID first")
            .clicked()
        {
            state.solve = SolveState::analyse(id, &samples);
        }
        ui.weak(format!("{} frames captured", samples.len()));
    });

    if state.solve.id != Some(id) || !state.solve.ran {
        ui.add_space(6.0);
        ui.weak("Results appear here after you analyse.");
        return;
    }

    ui.separator();
    ui.strong("Rolling counter");
    if state.solve.counters.is_empty() {
        ui.weak("No obvious counter. (A short capture may not show one.)");
    } else {
        let counters = state.solve.counters.clone();
        for c in counters.iter().take(3) {
            ui.horizontal(|ui| {
                ui.monospace(format!(
                    "byte {} {} · +{} · {:.0}% clean",
                    c.start_bit / 8,
                    if c.length == 4 {
                        if c.start_bit % 8 == 0 { "low nibble" } else { "high nibble" }
                    } else {
                        "whole byte"
                    },
                    c.step,
                    c.confidence * 100.0
                ));
                if ui.small_button("Use in Transmit").clicked() {
                    let d = &mut state.tx;
                    d.counter_on = true;
                    d.counter_start_bit = c.start_bit;
                    d.counter_len = c.length;
                    d.counter_step = c.step.max(1);
                    d.seed_counter = true;
                    state.tab = Tab::Tx;
                }
            });
        }
    }

    ui.add_space(4.0);
    ui.strong("Checksum");
    if state.solve.checksums.is_empty() {
        ui.weak("No checksum found. Capture more frames, or it may be unprotected.");
    } else {
        let checksums = state.solve.checksums.clone();
        for g in checksums.iter().take(4) {
            ui.horizontal(|ui| {
                let width = g.spec.algorithm.width();
                let data_id = g.spec.data_id.map_or(String::new(), |d| format!(" · data ID {d:0w$X}", w = width * 2));
                let at = g.spec.byte_index;
                let place = if width == 1 { format!("byte {at}") } else { format!("bytes {at} and {}", at + 1) };
                ui.monospace(format!("{} · {place}{data_id}", g.name));
                if ui.small_button("Use in Transmit").clicked() {
                    let d = &mut state.tx;
                    d.checksum_on = true;
                    d.checksum_algo = g.spec.algorithm;
                    d.checksum_byte = g.spec.byte_index;
                    d.checksum_data_id_on = g.spec.data_id.is_some();
                    d.checksum_data_id = g.spec.data_id.unwrap_or(0);
                    state.tab = Tab::Tx;
                }
            });
        }
        let xor = |g: &&ChecksumGuess| g.spec.algorithm == can_core::ChecksumAlgorithm::Xor8;
        if checksums.iter().filter(xor).count() > 1 {
            ui.small(
                "With XOR, every byte is the XOR of all the others, so they all fit. The real one is usually \
                 the last byte or the first, and means nothing by itself.",
            );
        }
        ui.small("Several algorithms can fit a short sample. Send a frame and watch for rejections to confirm.");
    }
    if state.solve.noisy_tail >= 3 {
        ui.add_space(4.0);
        mac_section(ui, capture, state);
    }
}

const MAC_HELP: &str = "A message authentication code proves that the sender knows a secret key. Here it's AES-128-CMAC \
    over the CAN ID (4 bytes), the data between the CRC and the MAC, and the freshness value (4 bytes), all big-endian. \
    Only its first bytes are sent.\n\nThe freshness value counts every frame ever sent. The rolling counter is its \
    lowest byte; with the key, the rest can be found from a captured frame.";

fn key_field(ui: &mut Ui, key: &mut String) {
    let hint = "16 bytes in hex";
    ui.add(egui::TextEdit::singleline(key).desired_width(390.0).hint_text(hint).font(egui::TextStyle::Monospace));
}

/// Shown for messages that end in bytes no checksum explains.
fn mac_section(ui: &mut Ui, capture: &Capture, state: &mut UiState) {
    let solve = &mut state.solve;
    ui.strong("Authentication").on_hover_text(MAC_HELP);
    ui.label(format!(
        "The last {} bytes look random and change in every frame. That's the mark of a message authentication \
         code. No amount of capturing will break it: making one takes the car's secret key.",
        solve.noisy_tail
    ));
    let key = parse_key(&state.tx.auth_key);
    // It's checked together with the counter, whose value goes into it.
    let counter = solve.auth_counter();
    ui.horizontal(|ui| {
        ui.label("Key");
        key_field(ui, &mut state.tx.auth_key);
        let ready = key.is_some() && counter.is_some();
        let button = ui.add_enabled(ready, egui::Button::new("Try it"));
        let button = button.on_hover_text("Check the key against the frames captured so far");
        if button.on_disabled_hover_text("Needs a key of 16 bytes, and a counter above").clicked()
            && let (Some(key), Some(counter)) = (key, &counter)
        {
            solve.try_key(key, counter, capture);
        }
    });
    match solve.key {
        None => {}
        Some(None) => _ = ui.colored_label(bad(), "That key didn't make these frames."),
        Some(Some((spec, freshness))) => {
            ui.horizontal(|ui| {
                ui.colored_label(good(), "The key fits.");
                ui.monospace(format!("{} bytes · freshness was {freshness:08X}", spec.mac_len));
                if ui.small_button("Use in Transmit").clicked() {
                    state.tx.auth_on = true;
                    state.tx.auth = spec;
                    state.tab = Tab::Tx;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals_are_marked_from_end_to_end() {
        // Bytes 2 and 3: little-endian from the right of one row to the left of the next...
        assert_eq!(span(16, 31, false), (16, 16));
        // ...and big-endian from the left of one to the right of the next.
        assert_eq!(span(23, 24, true), (23, 16));
        // Begun at the other end, it's the same signal.
        assert_eq!((span(31, 16, false), span(24, 23, true)), ((16, 16), (23, 16)));
        assert_eq!((span(19, 19, false), span(19, 19, true)), ((19, 1), (19, 1)));
        // Dragged the way of the other order, it isn't what was meant, and looks it.
        assert_eq!(span(16, 31, true), (16, 2));
        assert_eq!(span(0, 500, false), (0, 64));
        assert_eq!(span(500, 0, false), (437, 64));
        for (from, to) in [(7, 8), (3, 40), (500, 2)] {
            let (start, length) = span(from, to, true);
            assert_eq!(SignalDef::big_endian("x", start, length).bit_positions().count(), usize::from(length));
            assert!(SignalDef::big_endian("x", start, length).bit_positions().any(|b| b == from));
        }
    }

    #[test]
    fn switching_the_order_keeps_the_bits() {
        assert_eq!(start_after_switch(16, 16, true), Some(23));
        assert_eq!(start_after_switch(23, 16, false), Some(16));
        assert_eq!(start_after_switch(36, 3, true), Some(38), "within a byte");
        assert_eq!(start_after_switch(19, 1, true), Some(19));
        // No big-endian signal covers these, such as when the start bit was typed first.
        assert_eq!(start_after_switch(23, 16, true), None);
        assert_eq!(start_after_switch(4, 12, true), None);
        assert_eq!(start_after_switch(511, 16, true), None);
    }

    #[test]
    fn every_make_has_its_own_dbc() {
        assert_eq!(dbc_name(KESTREL), "my_signals.dbc");
        assert_eq!(dbc_name("Tamarin Auto"), "my_signals_tamarin_auto.dbc");
    }

    #[test]
    fn keys_may_be_pasted_with_the_answer_around_them() {
        let bare = "00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F";
        let key = parse_key(bare).unwrap();
        assert_eq!(key.bytes(), std::array::from_fn(|i| i as u8));
        assert_eq!(parse_key(&format!("62 04 10 {bare}")), Some(key));
        assert_eq!(parse_key("00 01"), None);
        assert_eq!(parse_key(&format!("{bare} 10")), None);
    }

    /// Transmit needs a counter and a fitting key before it sends with a MAC.
    #[test]
    fn a_wrong_key_sends_nothing() {
        let (key, spec) = ([7; 16], AuthSpec { first: 2, mac_len: 4 });
        let id = CanId::Standard(0x0B2);
        let mut frame = CanFrame::fd(id, &[0; 16], true).unwrap();
        frame.data_mut()[2] = 0x21;
        spec.apply(&MacKey::new(key), id, frame.data_mut(), 0x4321);
        let mut capture = Capture::default();
        let (timestamp, bus, origin) = (SimTime::ZERO, can_core::BusId(0), can_core::NodeId(1));
        capture.push(&can_core::BusEvent { timestamp, bus, frame, origin });

        let mut d = TxDraft { raw: frame.to_string(), auth_on: true, auth_key: "07".repeat(16), ..Default::default() };
        (d.counter_start_bit, d.counter_len) = (16, 8);
        assert!(build_from_draft(&d, &capture).is_err(), "no counter");
        d.counter_on = true;
        let mut job = build_from_draft(&d, &capture).unwrap();
        freshen(&mut job, &capture).unwrap();
        assert_eq!(job.counter.unwrap().value, 0x4322);
        d.auth_key = "08".repeat(16);
        let mut job = build_from_draft(&d, &capture).unwrap();
        assert!(freshen(&mut job, &capture).is_err());
        d.auth_key.clear();
        assert!(build_from_draft(&d, &capture).is_err());
    }

    /// After a re-key the old key still sends, for the car to refuse.
    #[test]
    fn a_retired_key_goes_on_where_it_left_off() {
        let spec = AuthSpec { first: 2, mac_len: 4 };
        let id = CanId::Standard(0x0B2);
        let mut capture = Capture::default();
        for n in 0x43F0..0x4420u32 {
            let key = MacKey::new(if n < 0x4405 { [7; 16] } else { [8; 16] });
            let mut frame = CanFrame::fd(id, &[0; 16], true).unwrap();
            frame.data_mut()[2] = n as u8;
            spec.apply(&key, id, frame.data_mut(), n);
            let (timestamp, bus, origin) = (SimTime::ZERO, can_core::BusId(0), can_core::NodeId(1));
            capture.push(&can_core::BusEvent { timestamp, bus, frame, origin });
        }
        let counter = SignalDef::little_endian("counter", 16, 8);
        let find = |key| find_old_freshness(&AutoAuth { spec, key: MacKey::new(key) }, id, &counter, &capture);
        assert_eq!(find([7; 16]), Some(0x4404));
        assert_eq!(find([9; 16]), None);
    }

    #[test]
    fn values_format_cleanly() {
        assert_eq!(format_value(750.0), "750");
        assert_eq!(format_value(12.345678), "12.346");
    }
}
