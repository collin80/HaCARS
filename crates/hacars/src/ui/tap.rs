//! The two basic tap views: the ID view (like `cansniffer`) and the raw log
//! (like `candump`).

use bevy_egui::egui::{self, Color32, RichText, Ui};
use can_core::{BusEvent, CanId, NodeId, SimTime};

use super::{DIM, EXTERNAL, HOT, NORMAL, UiState, WARM, attacker};
use crate::sim::traffic::IdStats;
use crate::sync::Capture;

/// Byte colour by how long ago it last changed.
pub(super) fn byte_color(age: Option<std::time::Duration>) -> Color32 {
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

pub(super) fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)) as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// The ID view. Click an ID to select it for the other tools; with the
/// signal editor unlocked, click a byte to start a signal there.
pub(super) fn id_view(ui: &mut Ui, now: SimTime, capture: &Capture, state: &mut UiState, probe: bool) {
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
            let selected = state.editor.can_id();
            for (id, stats) in capture.ids.rows() {
                if let Some(action) = id_row(ui, *id, stats, now, selected == Some(*id), probe) {
                    state.select(*id);
                    if let RowClick::Byte(i) = action {
                        state.probe_byte(i);
                    }
                }
                ui.end_row();
            }
        });
    });
}

/// Long CAN FD frames wrap.
const BYTES_PER_ROW: usize = 16;

enum RowClick {
    Id,
    Byte(usize),
}

fn id_row(ui: &mut Ui, id: CanId, s: &IdStats, now: SimTime, selected: bool, probe: bool) -> Option<RowClick> {
    let mut click = None;
    // Silent IDs fade, so a stopped sender is easy to spot.
    let silent = (now - s.last_seen).as_secs_f32() > 2.0;
    let id_text = RichText::new(id.to_string()).monospace().strong();
    let id_text = if silent { id_text.color(DIM) } else { id_text };
    if ui.selectable_label(selected, id_text).on_hover_text("Select this ID for the other tools").clicked() {
        click = Some(RowClick::Id);
    }
    let rate = s.rate_hz().map_or_else(|| "–".into(), |hz| format!("{hz:6.1} Hz"));
    ui.monospace(rate).on_hover_text(s.period().map_or("".into(), |p| format!("every {:.1} ms", p * 1000.0)));
    ui.monospace(s.count.to_string());
    let len = ui.monospace(format!("[{}]{}", s.last.len(), if s.last.is_fd() { " FD" } else { "" }));
    if s.last.is_fd() {
        len.on_hover_text("CAN FD: up to 64 bytes, sent at a higher bit rate");
    }
    ui.vertical(|ui| {
        for (row, bytes) in s.last.data().chunks(BYTES_PER_ROW).enumerate() {
            if let Some(i) = byte_row(ui, row * BYTES_PER_ROW, bytes, s, now, probe) {
                click = Some(RowClick::Byte(i));
            }
        }
    });
    click
}

/// Some of a frame's bytes, the first being byte `first`. Returns the one clicked.
fn byte_row(ui: &mut Ui, first: usize, bytes: &[u8], s: &IdStats, now: SimTime, probe: bool) -> Option<usize> {
    let mut click = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, b) in (first..).zip(bytes) {
            let text = RichText::new(format!("{b:02X}")).monospace().color(byte_color(s.byte_age(i, now)));
            let hover = format!("byte {i} = {b} = 0b{b:08b}");
            if probe {
                let r = ui.add(egui::Label::new(text).sense(egui::Sense::click()));
                if r.on_hover_text(format!("{hover}\nClick to edit a signal on this byte")).clicked() {
                    click = Some(i);
                }
            } else {
                ui.label(text).on_hover_text(hover);
            }
        }
    });
    click
}

pub(super) fn parse_filter(filter: &str) -> Option<Vec<u32>> {
    let ids: Vec<u32> = filter
        .split([',', ' '])
        .filter(|s| !s.is_empty())
        .filter_map(|s| u32::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .collect();
    (!ids.is_empty()).then_some(ids)
}

pub(super) fn log_view(ui: &mut Ui, capture: &Capture, state: &mut UiState) {
    ui.horizontal(|ui| {
        let frozen = state.frozen.is_some();
        if ui.selectable_label(frozen, "Freeze").on_hover_text("Stop scrolling, to study a moment").clicked() {
            state.frozen = if frozen { None } else { Some(capture.log.iter().copied().collect()) };
        }
        ui.label("Filter IDs:");
        ui.add(egui::TextEdit::singleline(&mut state.filter).hint_text("e.g. 1A4, 25F").desired_width(140.0));
        ui.colored_label(EXTERNAL, "■ from real tools");
        ui.colored_label(attacker(), "■ from in-game tap");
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
    // Sideways too: a 64-byte frame is wider than the panel.
    let mut area = egui::ScrollArea::both().auto_shrink(false).stick_to_bottom(true);
    if std::mem::take(&mut state.scroll_to_end) {
        // The exact content height: egui's row maths overflows on f32::MAX.
        let end = rows.len() as f32 * (row_height + ui.spacing().item_spacing.y);
        area = area.vertical_scroll_offset(end);
    }
    area.show_rows(ui, row_height, rows.len(), |ui, range| {
        for e in &rows[range] {
            let color = match e.origin {
                NodeId::EXTERNAL => EXTERNAL,
                NodeId::ATTACKER => attacker(),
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
            ui.add(egui::Label::new(RichText::new(line).monospace().color(color)).extend());
        }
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
