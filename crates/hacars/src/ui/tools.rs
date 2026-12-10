//! The analysis tools: capture and compare (Diff), the bit view, the
//! signal editor with the player's own database, and the plotter.
//!
//! All of them work on the signal in the editor: its ID is the one the bit
//! view and plot show, and clicking around in them edits it.

use std::collections::BTreeSet;

use bevy_egui::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2};
use can_core::{CanId, SignalDef, SimTime};

use super::tap::lerp;
use super::{BAD, DIM, GOOD, HOT, MINE, NORMAL, PlotRef, Tab, UiState, WARN};
use crate::game::Game;
use crate::mission::data::{Check, Tool};
use crate::mission::progress::{PlayerSignal, Progress};
use crate::sim::traffic::{DiffHit, DiffPhase};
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
            ui.colored_label(WARN, format!("Recording baseline: {} frames.", diff.baseline_frames));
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
            ui.colored_label(GOOD, format!("Watching: {} frames.", diff.watch_frames));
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

/// The editor's signal for display, if it decodes.
fn editor_bits(editor: &PlayerSignal) -> Vec<u16> {
    editor.to_def().map(|d| d.bit_positions().collect()).unwrap_or_default()
}

/// Big-endian length that puts the signal's LSB at `lsb`, if any.
fn big_endian_length_to(start: u16, lsb: u16) -> Option<u8> {
    (1..=64u8).find(|&len| SignalDef::big_endian("x", start, len).bit_positions().next() == Some(lsb))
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
    ui.small(
        "Each row is a byte, bit 7 on the left. Bits glow when they flip. Click a bit to start your signal there; \
         shift-click to set its other end. Outlined bits are in your signal: L marks its least significant bit, \
         M its most significant.",
    );
    ui.add_space(4.0);

    let data = stats.last.data();
    let selected = editor_bits(&state.editor);
    let (lsb, msb) = (selected.first().copied(), selected.last().copied());
    let shift = ui.input(|i| i.modifiers.shift);
    let mut clicked = None;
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
                    let (rect, response) = ui.allocate_exact_size(Vec2::new(34.0, 28.0), Sense::click());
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

    if let Some(pos) = clicked {
        let e = &mut state.editor;
        if shift {
            if e.big_endian {
                if let Some(len) = big_endian_length_to(e.start_bit, pos) {
                    e.length = len;
                }
            } else {
                let (lo, hi) = (e.start_bit.min(pos), e.start_bit.max(pos));
                e.start_bit = lo;
                e.length = (hi - lo + 1).min(64) as u8;
            }
        } else {
            e.start_bit = pos;
            e.length = 1;
        }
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

pub(super) fn signal_view(ui: &mut Ui, capture: &Capture, state: &mut UiState, game: &mut Game) {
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
                ui.radio_value(&mut e.big_endian, false, "Little-endian (Intel)");
                ui.radio_value(&mut e.big_endian, true, "Big-endian (Motorola)");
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
                ui.colored_label(WARN, why);
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let target = game.active.as_ref().and_then(|a| {
                let m = game.campaign.mission(&a.id)?.1;
                (0..m.objectives.len()).find(|&i| !a.done[i] && matches!(m.objectives[i].check, Check::FindSignal(_)))
            });
            if let Some(i) = target
                && ui
                    .button(RichText::new("Submit as answer").strong())
                    .on_hover_text("Check this signal against the objective")
                    .clicked()
            {
                game.check(i, &state.editor, |id| capture.ids.get(id).map(|s| s.last));
            }
            if ui.button("Save to my signals").clicked() {
                game.remember_signal(&state.editor);
            }
            if ui.button("New").on_hover_text("Start a fresh signal on the same ID").clicked() {
                state.editor = PlayerSignal { id: state.editor.id.clone(), ..PlayerSignal::default() };
            }
        });
        if let Some(a) = &game.active {
            for (i, fb) in a.feedback.iter().enumerate() {
                let is_signal = game.mission().is_some_and(|m| matches!(m.objectives[i].check, Check::FindSignal(_)));
                if let (true, Some(fb)) = (is_signal, fb) {
                    ui.colored_label(BAD, fb);
                }
            }
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("My signals");
            if ui.button("Export DBC").on_hover_text("Write them as a DBC file for real tools").clicked() {
                game.notice = Some(export_dbc(&game.progress));
            }
        });
        if game.progress.signals.is_empty() {
            ui.weak("Signals you save (or get right) are kept here, with their live values.");
        }
        let mut load = None;
        let mut delete = None;
        egui::Grid::new("my-signals").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
            for (i, s) in game.progress.signals.iter().enumerate() {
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
            game.progress.signals.remove(i);
            game.save();
        }
    });
}

fn export_dbc(progress: &Progress) -> String {
    let Some(dir) = Progress::dir() else { return "No home directory to export to.".into() };
    let path = dir.join("my_signals.dbc");
    let text = can_core::dbc::to_dbc(&progress.signal_db());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_endian_shift_click_length() {
        // Speed: MSB at bit 7, LSB at bit 8 (byte 1, bit 0) → 16 bits.
        assert_eq!(big_endian_length_to(7, 8), Some(16));
        assert_eq!(big_endian_length_to(7, 0), Some(8));
        assert_eq!(big_endian_length_to(7, 7), Some(1));
    }

    #[test]
    fn values_format_cleanly() {
        assert_eq!(format_value(750.0), "750");
        assert_eq!(format_value(12.345678), "12.346");
    }
}
