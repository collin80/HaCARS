//! Interactive widgets for the lessons: the Act 0 primer, and "Start bits" in Act 1.

use bevy_egui::egui::{self, Align2, Color32, FontId, Pos2, RichText, Sense, Stroke, Ui, Vec2};
use can_core::{ByteOrder, CanId, SignalDef};

use super::tools::{BitCells, byte_order_choice, span};
use super::{DIM, HOT, MINE, NORMAL};
use crate::mission::data::Lesson;
use crate::sync::{Capture, Latest};

pub(super) struct LessonState {
    /// The bit switches.
    pub byte: u8,
    /// The byte-order widget's two bytes.
    pair: [u8; 2],
    /// The scale-and-offset calculator.
    raw: u32,
    scale: f64,
    offset: f64,
    /// The frame-anatomy widget's ID.
    frame_id: Option<CanId>,
    /// The signal in the layout widget.
    start_bit: u16,
    length: u8,
    big_endian: bool,
}

impl Default for LessonState {
    fn default() -> Self {
        Self {
            byte: 0,
            pair: [0x12, 0x34],
            raw: 3000,
            scale: 0.25,
            offset: 0.0,
            frame_id: None,
            start_bit: 8,
            length: 16,
            big_endian: false,
        }
    }
}

pub(super) fn show(ui: &mut Ui, lesson: Lesson, state: &mut LessonState, capture: &Capture, latest: &Latest) {
    match lesson {
        Lesson::Bus => bus(ui, capture, latest),
        Lesson::Bits => bits(ui, state),
        Lesson::Frame => frame(ui, state, capture),
        Lesson::ByteOrder => byte_order(ui, state),
        Lesson::ScaleOffset => scale_offset(ui, state),
        Lesson::SignalLayout => signal_layout(ui, state),
    }
}

/// ECUs hanging off a two-wire bus, with recent frames shown as pulses that
/// travel out from their sender.
fn bus(ui: &mut Ui, capture: &Capture, latest: &Latest) {
    const ECUS: [(&str, &[u32]); 6] = [
        ("Engine", &[0x0C4, 0x12E]),
        ("ABS", &[0x1A4]),
        ("Steering", &[0x25F]),
        ("Body", &[0x3D1]),
        ("Cluster", &[0x4F0]),
        ("Radio", &[0x6B0]),
    ];
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 120.0), Sense::hover());
    let p = ui.painter_at(rect);
    let bus_y = rect.center().y + 18.0;
    let left = rect.left() + 10.0;
    let right = rect.right() - 10.0;
    p.line_segment(
        [Pos2::new(left, bus_y - 3.0), Pos2::new(right, bus_y - 3.0)],
        Stroke::new(2.0, Color32::from_rgb(220, 200, 80)),
    );
    p.line_segment(
        [Pos2::new(left, bus_y + 3.0), Pos2::new(right, bus_y + 3.0)],
        Stroke::new(2.0, Color32::from_rgb(90, 160, 90)),
    );
    p.text(Pos2::new(left, bus_y + 8.0), Align2::LEFT_TOP, "CAN high / CAN low", FontId::proportional(10.0), DIM);

    let now = latest.car.now;
    let spacing = (right - left) / ECUS.len() as f32;
    for (i, (name, ids)) in ECUS.iter().enumerate() {
        let x = left + spacing * (i as f32 + 0.5);
        let box_rect = egui::Rect::from_center_size(Pos2::new(x, rect.top() + 26.0), Vec2::new(spacing - 12.0, 30.0));
        // Light up when the ECU sent something in the last 60 ms.
        let recent = ids
            .iter()
            .filter_map(|&id| CanId::standard(id as u16).ok())
            .filter_map(|id| capture.ids.get(id))
            .map(|s| (now - s.last_seen).as_secs_f32())
            .fold(f32::INFINITY, f32::min);
        let glow = (1.0 - recent / 0.06).clamp(0.0, 1.0);
        let fill = super::tap::lerp(Color32::from_gray(45), Color32::from_rgb(120, 100, 20), glow);
        p.rect_filled(box_rect, 4.0, fill);
        p.text(box_rect.center(), Align2::CENTER_CENTER, name, FontId::proportional(12.0), NORMAL);
        p.line_segment(
            [Pos2::new(x, box_rect.bottom()), Pos2::new(x, bus_y - 3.0)],
            Stroke::new(1.5, Color32::from_gray(120)),
        );
        // A pulse spreading along the bus from the sender.
        if recent < 0.06 {
            let r = recent / 0.06 * spacing * 1.2;
            for dir in [-1.0, 1.0] {
                let px = (x + dir * r).clamp(left, right);
                p.circle_filled(Pos2::new(px, bus_y), 4.0, HOT);
            }
        }
    }
    ui.small("Each box is an ECU. It flashes, and a pulse runs along the bus, every time it sends a frame. Every other ECU hears it.");
}

fn bits(ui: &mut Ui, state: &mut LessonState) {
    ui.horizontal(|ui| {
        for bit in (0..8).rev() {
            ui.vertical(|ui| {
                ui.small(format!("bit {bit}"));
                let on = state.byte & (1 << bit) != 0;
                let text = RichText::new(if on { "1" } else { "0" }).monospace().size(20.0);
                if ui.add(egui::Button::new(text).selected(on).min_size(Vec2::new(34.0, 34.0))).clicked() {
                    state.byte ^= 1 << bit;
                }
                ui.small(format!("{}", 1u32 << bit));
            });
        }
    });
    let b = state.byte;
    ui.label(
        RichText::new(format!("binary {:04b} {:04b}   hex 0x{b:02X}   decimal {b}", b >> 4, b & 0xF))
            .monospace()
            .size(16.0)
            .color(MINE),
    );
    if ui.small_button("All off").clicked() {
        state.byte = 0;
    }
}

fn frame(ui: &mut Ui, state: &mut LessonState, capture: &Capture) {
    let ids: Vec<CanId> = capture.ids.rows().map(|(id, _)| *id).collect();
    if ids.is_empty() {
        ui.weak("Waiting for traffic...");
        return;
    }
    let id = *state.frame_id.get_or_insert(ids[0]);
    ui.horizontal_wrapped(|ui| {
        ui.label("Take apart:");
        for i in &ids {
            if ui.selectable_label(*i == id, RichText::new(i.to_string()).monospace()).clicked() {
                state.frame_id = Some(*i);
            }
        }
    });
    let Some(stats) = capture.ids.get(id) else { return };
    let f = &stats.last;
    egui::Grid::new("anatomy").spacing([14.0, 2.0]).show(ui, |ui| {
        ui.label(RichText::new(id.to_string()).monospace().size(20.0).color(HOT));
        ui.label(RichText::new(format!("[{}]", f.len())).monospace().size(20.0).color(MINE));
        ui.horizontal(|ui| {
            for b in f.data() {
                ui.label(RichText::new(format!("{b:02X}")).monospace().size(20.0));
            }
        });
        ui.end_row();
        ui.small("ID (11-bit)");
        ui.small("length");
        ui.horizontal(|ui| {
            for i in 0..f.len() {
                ui.label(RichText::new(format!("b{i} ")).monospace().size(13.0).color(DIM));
            }
        });
        ui.end_row();
    });
    let hz = stats.rate_hz().map_or("–".into(), |hz| format!("{hz:.0}"));
    ui.small(format!(
        "In candump this reads: {}#{}   (arrives {hz} times a second)",
        id,
        f.data().iter().map(|b| format!("{b:02X}")).collect::<String>()
    ));
}

fn byte_order(ui: &mut Ui, state: &mut LessonState) {
    ui.horizontal(|ui| {
        ui.label("Byte 0:");
        ui.add(egui::DragValue::new(&mut state.pair[0]).hexadecimal(2, false, true));
        ui.label("Byte 1:");
        ui.add(egui::DragValue::new(&mut state.pair[1]).hexadecimal(2, false, true));
    });
    let [a, b] = state.pair;
    let be = u16::from_be_bytes([a, b]);
    let le = u16::from_le_bytes([a, b]);
    ui.label(RichText::new(format!("big-endian:    0x{a:02X}{b:02X} = {be}")).monospace().size(15.0).color(MINE));
    ui.label(RichText::new(format!("little-endian: 0x{b:02X}{a:02X} = {le}")).monospace().size(15.0).color(HOT));
    ui.small("Drag the values, or double-click to type in hex.");
}

fn scale_offset(ui: &mut Ui, state: &mut LessonState) {
    ui.horizontal(|ui| {
        ui.label("raw");
        ui.add(egui::DragValue::new(&mut state.raw).range(0..=65535));
        ui.label("× scale");
        ui.add(egui::DragValue::new(&mut state.scale).speed(0.01).max_decimals(4));
        ui.label("+ offset");
        ui.add(egui::DragValue::new(&mut state.offset).speed(0.5));
    });
    let value = f64::from(state.raw) * state.scale + state.offset;
    ui.label(RichText::new(format!("= {value}")).monospace().size(16.0).color(MINE));
    let low = (state.raw & 0xFF) as u8;
    ui.small(format!("Low byte 0x{low:02X}: {low} unsigned, {} signed (two's complement)", low as i8));
}

/// The bytes of the layout widget, which looks like the Bits tab.
const SAMPLE: [u8; 4] = [0x12, 0x34, 0x56, 0x78];

/// A made-up frame's bits. The player marks a signal in it the way they do in the Bits tab,
/// and sees in which order its bits are read.
fn signal_layout(ui: &mut Ui, state: &mut LessonState) {
    ui.horizontal_wrapped(|ui| byte_order_choice(ui, &mut state.start_bit, state.length, &mut state.big_endian));
    let order = if state.big_endian { ByteOrder::BigEndian } else { ByteOrder::LittleEndian };
    let def = SignalDef::new("example", state.start_bit, state.length, order);
    // From the least significant bit to the most.
    let bits: Vec<u16> = def.bit_positions().collect();

    let mut cells = BitCells::default();
    egui::Grid::new("layout").spacing([3.0, 3.0]).show(ui, |ui| {
        for (byte, value) in SAMPLE.iter().enumerate() {
            ui.small(format!("byte {byte}"));
            for bit in (0..8).rev() {
                let pos = (byte * 8 + bit) as u16;
                let (rect, _) = cells.add(ui, pos);
                let rank = bits.iter().position(|&b| b == pos);
                let fill = rank.map_or(Color32::from_gray(32), |rank| {
                    let share = (rank + 1) as f32 / bits.len() as f32;
                    super::tap::lerp(Color32::from_rgb(45, 50, 60), Color32::from_rgb(40, 105, 150), share)
                });
                let p = ui.painter();
                p.rect_filled(rect, 3.0, fill);
                if pos == state.start_bit {
                    p.rect_stroke(rect, 3.0, Stroke::new(2.0, HOT), egui::StrokeKind::Inside);
                }
                let color = if rank.is_some() { NORMAL } else { DIM };
                let middle = rect.center() - Vec2::new(4.0, 2.0);
                p.text(middle, Align2::CENTER_CENTER, pos, FontId::monospace(14.0), color);
                let mark = match rank {
                    _ if bits.len() == 1 => "",
                    Some(0) => "L",
                    Some(rank) if rank + 1 == bits.len() => "M",
                    _ => "",
                };
                let corner = rect.right_bottom() - Vec2::new(3.0, 1.0);
                p.text(corner, Align2::RIGHT_BOTTOM, mark, FontId::proportional(10.0), MINE);
            }
            ui.monospace(format!("  {value:02X}"));
            ui.end_row();
        }
    });
    if let Some((from, to)) = cells.marked(ui) {
        (state.start_bit, state.length) = span(from, to, state.big_endian);
    }

    if let Some(raw) = def.extract_raw(&SAMPLE) {
        let text = format!("start bit {}, length {}: 0x{raw:X} = {raw}", state.start_bit, state.length);
        ui.label(RichText::new(text).monospace().size(14.0).color(MINE));
    }
    let drag = if state.big_endian { "M to L" } else { "L to M" };
    ui.small(format!(
        "Press on a bit and drag, from {drag}. The start bit has a yellow frame. The brighter a bit, the more it's worth."
    ));
}
