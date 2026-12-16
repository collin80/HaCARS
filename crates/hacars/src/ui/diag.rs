//! The UDS console: pick an ECU, send it diagnostic requests, read the
//! answers (`isotpsend` and `isotprecv` with the bytes explained).

use bevy_egui::egui::{self, RichText, Ui};
use can_core::uds::{self, did, hex, read_memory_request, read_request, sid, start_routine_request, write_request};
use vehicle_sim::lanner::{CLUSTER_FIRMWARE, CLUSTER_UPDATE_VERSION};

use super::{DIM, UiState, attacker, bad, good, warn};
use hacars_world::link::{DiagCommand, TxCommand};

use crate::game::Game;
use crate::mission::data::Mission;
use crate::sim::tester::{ADDRESSES, Entry, Target};
use crate::sync::Latest;

#[derive(Clone)]
pub(super) struct DiagDraft {
    target: Target,
    did: String,
    value: String,
    key: String,
    raw: String,
    mem_addr: String,
    mem_size: String,
    routine: String,
    /// The XOR calculator's two inputs.
    xor: [String; 2],
    /// In a challenge the tab suggests nothing, because finding out what to ask is the puzzle.
    challenge: bool,
}

impl Default for DiagDraft {
    fn default() -> Self {
        Self {
            target: Target::Ecu(0),
            did: "F190".into(),
            value: String::new(),
            key: String::new(),
            raw: "22 F1 90".into(),
            mem_addr: "20000410".into(),
            mem_size: "16".into(),
            routine: String::new(),
            xor: Default::default(),
            challenge: false,
        }
    }
}

impl DiagDraft {
    /// What the tab begins with.
    fn new(challenge: bool) -> Self {
        let suggested = Self { challenge, ..Self::default() };
        if !challenge {
            return suggested;
        }
        let [did, raw, mem_addr] = Default::default();
        Self { did, raw, mem_addr, ..suggested }
    }

    /// An example for an empty field.
    fn example(&self, text: &'static str) -> &'static str {
        if self.challenge { "hex" } else { text }
    }
}

/// "22 F1 90" or "22F190".
pub(super) fn parse_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> =
        text.chars().filter(|c| !c.is_whitespace()).map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    (!pairs.is_empty() && rest.is_empty()).then(|| pairs.iter().map(|[h, l]| h << 4 | l).collect())
}

fn parse_did(text: &str) -> Option<u16> {
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

fn parse_addr(text: &str) -> Option<u32> {
    u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

fn target_label(t: Target) -> String {
    match t {
        Target::Ecu(n) => format!("{}, answers on {:03X}", t.id(), uds::RESPONSE_BASE + u16::from(n)),
        Target::Everyone => format!("{}, every ECU", t.id()),
    }
}

fn hex_field(ui: &mut Ui, text: &mut String, width: f32, hint: &str) {
    ui.add(egui::TextEdit::singleline(text).desired_width(width).hint_text(hint).font(egui::TextStyle::Monospace));
}

/// What the conversation gets at least, if the tab has twice that: about seven lines.
const LOG_HEIGHT: f32 = 150.0;
/// The line between the controls and the conversation, with the space around it.
const DIVIDER: f32 = 16.0;

/// How high the controls may be in a tab of this height, so that the answers stay in sight.
fn controls_height(tab: f32) -> f32 {
    let tab = (tab - DIVIDER).max(0.0);
    tab - LOG_HEIGHT.min(tab / 2.0)
}

/// The controls, and below them the conversation.
pub(super) fn diag_view(ui: &mut Ui, latest: &Latest, state: &mut UiState, game: &Game, cmds: &mut Vec<TxCommand>) {
    // Whether the player has the maker's update for the Lanner's cluster.
    let update = game.has_cluster_update();
    let challenge = game.mission().is_some_and(Mission::is_challenge);
    if state.diag.challenge != challenge {
        state.diag = DiagDraft::new(challenge);
    }
    let most = controls_height(ui.available_height());
    ui.scope(|ui| {
        // A scroll bar that's always there shows that there are more controls.
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical()
            .id_salt("uds-controls")
            .max_height(most)
            .min_scrolled_height(0.0)
            .auto_shrink([false, true])
            .show(ui, |ui| controls(ui, latest, state, update, cmds));
    });
    ui.separator();
    conversation(ui, latest, challenge);
}

fn controls(ui: &mut Ui, latest: &Latest, state: &mut UiState, update: bool, cmds: &mut Vec<TxCommand>) {
    ui.label("Ask an ECU questions. It only speaks when spoken to, and long answers arrive in pieces (ISO-TP).");
    let d = &mut state.diag;
    let (did_example, address_example, request_example) =
        (d.example("F190"), d.example("20000410"), d.example("22 F1 90"));
    let mut ask = |request: Vec<u8>| cmds.push(TxCommand::Diag(DiagCommand::Request(d.target, request)));
    let mut target = d.target;
    let mut scans = Vec::new();
    ui.horizontal(|ui| {
        ui.label("Ask");
        egui::ComboBox::from_id_salt("uds-target").width(210.0).selected_text(target_label(target)).show_ui(ui, |ui| {
            for t in (0..ADDRESSES).map(Target::Ecu).chain([Target::Everyone]) {
                ui.selectable_value(&mut target, t, target_label(t));
            }
        });
        if ui.button("Anyone there?").on_hover_text("3E 00: tester present").clicked() {
            ask(vec![sid::TESTER_PRESENT, 0]);
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Session");
        if ui.button("Default").on_hover_text("10 01").clicked() {
            ask(vec![sid::SESSION_CONTROL, 1]);
        }
        if ui.button("Extended").on_hover_text("10 03. Ends after 5 s without a request").clicked() {
            ask(vec![sid::SESSION_CONTROL, 3]);
        }
        ui.separator();
        ui.label("Unlock");
        if ui.button("Get seed").on_hover_text("27 01, in an extended session").clicked() {
            ask(vec![sid::SECURITY_ACCESS, 1]);
        }
        hex_field(ui, &mut d.key, 60.0, "key");
        let key = parse_hex(&d.key);
        if ui.add_enabled(key.is_some(), egui::Button::new("Send key")).on_hover_text("27 02 and the key").clicked()
            && let Some(key) = key
        {
            ask([&[sid::SECURITY_ACCESS, 2], &key[..]].concat());
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label("Data ID");
        hex_field(ui, &mut d.did, 50.0, did_example);
        // It would name the answer to a challenge.
        if !d.challenge {
            egui::ComboBox::from_id_salt("uds-did").selected_text("standard").show_ui(ui, |ui| {
                for (name, id) in [
                    ("VIN", did::VIN),
                    ("Part number", did::PART_NUMBER),
                    ("Software version", did::SOFTWARE_VERSION),
                    ("Active session", did::ACTIVE_SESSION),
                ] {
                    if ui.selectable_label(false, format!("{id:04X}  {name}")).clicked() {
                        d.did = format!("{id:04X}");
                    }
                }
            });
        }
        let id = parse_did(&d.did);
        if ui.add_enabled(id.is_some(), egui::Button::new("Read")).on_hover_text("22 and the data ID").clicked()
            && let Some(id) = id
        {
            ask(read_request(id));
        }
        let page = id.map(|id| (id >> 8) as u8);
        let ecu = if let Target::Ecu(n) = d.target { Some(n) } else { None };
        let scan = ui.add_enabled(page.is_some() && ecu.is_some(), egui::Button::new("Scan"));
        let scan = scan.on_hover_text(format!(
            "Try all 256 data IDs from {0:02X}00 to {0:02X}FF and list those that exist. An intrusion \
             detection system will notice so many requests.",
            page.unwrap_or(0)
        ));
        if scan.on_disabled_hover_text("Pick one ECU first").clicked()
            && let (Some(page), Some(ecu)) = (page, ecu)
        {
            scans.push((ecu, page));
        }
        hex_field(ui, &mut d.value, 80.0, "value");
        let write = id.zip(parse_hex(&d.value));
        let button = ui.add_enabled(write.is_some(), egui::Button::new("Write"));
        if button.on_hover_text("2E, the data ID and the value (hex)").clicked()
            && let Some((id, value)) = write
        {
            ask(write_request(id, &value));
        }
    });
    ui.horizontal(|ui| {
        ui.label("Read memory");
        hex_field(ui, &mut d.mem_addr, 80.0, address_example);
        ui.label("for");
        ui.add(egui::TextEdit::singleline(&mut d.mem_size).desired_width(40.0).font(egui::TextStyle::Monospace));
        ui.label("bytes");
        let read = parse_addr(&d.mem_addr).zip(d.mem_size.trim().parse::<u16>().ok().filter(|&s| s > 0));
        let button = ui.add_enabled(read.is_some(), egui::Button::new("Read mem"));
        if button.on_hover_text("23 and an address: some ECUs leave memory wide open").clicked()
            && let Some((address, size)) = read
        {
            ask(read_memory_request(address, size));
        }
    });
    ui.horizontal(|ui| {
        ui.label("Routine");
        hex_field(ui, &mut d.routine, 50.0, "ID");
        let id = parse_did(&d.routine);
        let button = ui.add_enabled(id.is_some(), egui::Button::new("Start"));
        if button.on_hover_text("31 01 and the routine's ID: has the ECU do a job").clicked()
            && let Some(id) = id
        {
            ask(start_routine_request(id));
        }
    });
    let mut flash = None;
    if update {
        ui.horizontal(|ui| {
            ui.label("Update");
            ui.monospace(format!("{CLUSTER_UPDATE_VERSION}, {} bytes, signed by Kestrel", CLUSTER_FIRMWARE.size));
            let ecu = if let Target::Ecu(n) = d.target { Some(n) } else { None };
            let button = ui.add_enabled(ecu.is_some(), egui::Button::new("Flash"));
            let button =
                button.on_hover_text("34 to announce it, 36 for each block, 37 to finish. Needs an unlocked ECU");
            if button.on_disabled_hover_text("Pick one ECU first").clicked() {
                flash = ecu;
            }
        });
    }
    ui.horizontal(|ui| {
        ui.label("Or raw");
        hex_field(ui, &mut d.raw, 200.0, request_example);
        let raw = parse_hex(&d.raw);
        if ui.add_enabled(raw.is_some(), egui::Button::new("Send")).clicked()
            && let Some(raw) = raw
        {
            ask(raw);
        }
    });
    ui.horizontal(|ui| {
        ui.label("XOR calculator");
        hex_field(ui, &mut d.xor[0], 60.0, "12 34");
        ui.label("xor");
        hex_field(ui, &mut d.xor[1], 60.0, "AB CD");
        ui.label("=");
        match (parse_hex(&d.xor[0]), parse_hex(&d.xor[1])) {
            (Some(a), Some(b)) if a.len() == b.len() => {
                let x: Vec<u8> = a.iter().zip(&b).map(|(a, b)| a ^ b).collect();
                ui.monospace(hex(&x));
                if ui.small_button("Use as key").clicked() {
                    d.key = hex(&x);
                }
            }
            _ => _ = ui.weak("two hex numbers of the same length"),
        }
    });
    d.target = target;
    cmds.extend(scans.into_iter().map(|(ecu, page)| TxCommand::Diag(DiagCommand::Scan(ecu, page))));
    cmds.extend(flash.map(|ecu| TxCommand::Diag(DiagCommand::UpdateCluster(ecu))));
    ui.horizontal(|ui| {
        let keeping = latest.keeping_alive;
        let mut on = keeping.is_some();
        let label = match keeping {
            Some(t) => format!("Keeping {}'s session alive", t.id()),
            None => "Keep the session alive".into(),
        };
        if ui.checkbox(&mut on, label).on_hover_text("Sends 3E 80 every 2 s").changed() {
            cmds.push(TxCommand::Diag(DiagCommand::KeepAlive(on.then_some(target))));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Clear conversation").clicked() {
                cmds.push(TxCommand::Diag(DiagCommand::ClearLog));
            }
        });
    });
}

fn conversation(ui: &mut Ui, latest: &Latest, challenge: bool) {
    let area = egui::ScrollArea::vertical().id_salt("uds-log").min_scrolled_height(0.0);
    area.auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
        if latest.diag_log.is_empty() {
            ui.weak(match challenge {
                true => "Nothing said yet.",
                false => "Nothing said yet. Reading the VIN (F190) is a good first question.",
            });
        }
        for e in &latest.diag_log {
            let (color, bytes, meaning) = match &e.entry {
                Entry::Request(b) => (attacker(), hex(b), uds::describe(b)),
                Entry::Response(b) if b.first() == Some(&sid::NEGATIVE) => (warn(), hex(b), uds::describe(b)),
                Entry::Response(b) => (good(), hex(b), uds::describe(b)),
                Entry::Note(text) => (DIM, String::new(), text.clone()),
                Entry::Problem(why) => (bad(), String::new(), why.clone()),
            };
            ui.horizontal_wrapped(|ui| {
                ui.monospace(RichText::new(format!("{:9.3}", e.at.as_secs_f64())).color(DIM));
                ui.monospace(RichText::new(e.id.to_string()).color(color));
                ui.colored_label(color, meaning);
                ui.monospace(RichText::new(bytes).color(DIM));
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answers_keep_their_room() {
        for tab in [0.0, 10.0, 100.0, 250.0, 400.0, 900.0] {
            let controls = controls_height(tab);
            let log = tab - DIVIDER - controls;
            assert!(controls >= 0.0 && (tab < DIVIDER || log >= controls.min(LOG_HEIGHT)), "{tab}: {controls}, {log}");
        }
    }

    #[test]
    fn challenges_get_no_suggestions() {
        let d = DiagDraft::new(true);
        assert!(d.did.is_empty() && d.raw.is_empty() && d.mem_addr.is_empty() && d.example("F190") == "hex");
        let d = DiagDraft::new(false);
        assert!(d.did == "F190" && d.raw == "22 F1 90" && d.example("F190") == "F190");
    }

    #[test]
    fn hex_input() {
        assert_eq!(parse_hex("22 F1 90"), Some(vec![0x22, 0xF1, 0x90]));
        assert_eq!(parse_hex("22f190"), Some(vec![0x22, 0xF1, 0x90]));
        for bad in ["", " ", "2", "22 F", "xy", "+1"] {
            assert_eq!(parse_hex(bad), None, "{bad:?}");
        }
        assert_eq!(parse_did("0xF190"), Some(0xF190));
        assert_eq!(parse_did("1F190"), None);
        assert_eq!(parse_addr("20000410"), Some(0x2000_0410));
        assert_eq!(parse_addr("0x2000"), Some(0x2000));
    }
}
