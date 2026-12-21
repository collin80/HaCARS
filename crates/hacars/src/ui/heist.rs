//! A heist: the page where it starts, the panel with the cars to steal, and the marks on them
//! in the 3-D view.

use bevy::prelude::*;
use bevy_egui::EguiContexts;
use bevy_egui::egui::{self, Align2, Color32, FontId, LayerId, Order, Pos2, RichText, Ui};
use hacars_world::heist::{HeistCommand, HeistInfo, Opponent, Outcome, Stage, Status, TargetInfo, TeamInfo};
use hacars_world::link::Command;
use vehicle_sim::LockoutKind;

use super::fleet::describe;
use super::palette::{DIM, NORMAL, bad, good, warn};
use super::title::entry;
use crate::camera::{CameraMode, CameraRig, Focus, MainCamera};
use crate::game::{Game, Start};
use crate::scene::world;
use crate::sim::world::CarView;
use crate::sync::{Latest, NetRes};

/// The colours of the two teams: that of their vans, and of the paint in their car parks.
pub const TEAMS: [Color32; 2] = [Color32::from_rgb(240, 140, 50), Color32::from_rgb(110, 160, 255)];
/// How far away a car's price can be read, in metres.
const READABLE_M: f64 = 160.0;

/// On the title screen.
pub(super) fn page(ui: &mut Ui, game: &mut Game) {
    ui.heading("Heist");
    ui.label(
        "Two teams in one city, and twenty parked cars. Drive your van up to one, tap it, defeat its ignition \
         lockout, get in, and drive it to your base. The harder the lockout, the more it's worth.",
    );
    ui.add_space(4.0);
    ui.label(
        "No two cars speak the same language. And whoever is driving one home can still be hacked: by you, or by \
         them.",
    );
    ui.add_space(8.0);
    let team = ui.add_enabled_ui(game.online.on, |ui| entry(ui, "Play against another team")).inner;
    if team.on_hover_text("The next team on this server that wants to play").clicked() {
        game.pending = Some(Start::Heist(Opponent::Team));
    }
    if entry(ui, "Practise alone").on_hover_text("The same city and cars, against the clock").clicked() {
        game.pending = Some(Start::Heist(Opponent::Practice));
    }
    if !game.online.on {
        ui.weak("To play against another team, both join the same server first, each under its own team name.");
    }
}

/// "9:41 left", for the top bar.
pub(super) fn clock(heist: &HeistInfo) -> String {
    match (heist.stage, heist.left) {
        (Stage::Waiting, _) => "waiting for another team".into(),
        (Stage::Over, _) => "over".into(),
        (Stage::Running, left) => {
            let left = left.unwrap_or_default();
            format!("{}:{:02} left", left / 60, left % 60)
        }
    }
}

pub(super) fn lock_name(kind: LockoutKind) -> &'static str {
    match kind {
        LockoutKind::Code => "Code",
        LockoutKind::Question => "Question",
        LockoutKind::Batch => "Batch",
        LockoutKind::Serial => "Serial",
        LockoutKind::Relay => "Relay",
    }
}

fn lock_help(kind: LockoutKind) -> &'static str {
    match kind {
        LockoutKind::Code => {
            "Wants a code from 0 to 999, as two bytes, the high one first. Codes that come less than 4 ms apart are \
             ignored."
        }
        LockoutKind::Question => {
            "Asks a 16-bit number (bytes 2 and 3 of what it says) and wants it times 5 plus 4660, in 16 bits. A \
             question stands for half a second, and only the first answer to it counts."
        }
        LockoutKind::Batch => {
            "The same, but with another factor and another number to add. A second box with its key talks on the same \
             bus, 16 IDs further up, so you can listen to questions and right answers and work out both."
        }
        LockoutKind::Serial => {
            "Mixes the question with a secret 16-bit serial number: x = question ^ serial, and then four times \
             x = x * 0x6D + serial and x ^= x >> 7, all in 16 bits. A second box with its key talks 16 IDs further \
             up. Listen to it and try all 65536 serials. It goes on asking while you drive, so your program has to go \
             on answering."
        }
        LockoutKind::Relay => {
            "Real cryptography. But its key is on the same bus, 16 IDs further up, and answers whoever asks. Pass \
             the questions on to it and its answers back, for as long as you drive."
        }
    }
}

/// How somebody is told where a car is: "120 m".
fn distance(latest: &Latest, car: &CarView) -> Option<f64> {
    let me = latest.watched.and_then(|id| latest.view(id))?;
    Some((me.x - car.x).hypot(me.y - car.y))
}

/// In place of the mission card.
pub(super) fn panel(ui: &mut Ui, heist: &HeistInfo, latest: &Latest, game: &mut Game, focus: &mut Focus) {
    ui.horizontal_wrapped(|ui| {
        ui.heading("Heist");
        ui.colored_label(warn(), clock(heist));
    });
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            score(ui, &heist.us, if heist.them.is_some() { " (you)" } else { "" });
            if let Some(them) = &heist.them {
                ui.label("against");
                score(ui, them, if them.gone { " (gone)" } else { "" });
            }
        });
        match (heist.stage, heist.result) {
            (Stage::Waiting, _) => {
                ui.label("No other team yet. Have a look around: when they come, both start from their bases.");
            }
            (Stage::Over, result) => {
                let (color, text) = match result {
                    Some(Outcome::Won) => (good(), "It's over, and you won!"),
                    Some(Outcome::Lost) => (bad(), "It's over. They got more."),
                    Some(Outcome::Draw) => (warn(), "It's over, and nobody won."),
                    None => (good(), "It's over."),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(color, RichText::new(text).strong());
                    if ui.button("Play again").clicked() {
                        game.pending = Some(Start::Heist(heist.against));
                    }
                });
            }
            _ => {}
        }
        ui.add_space(4.0);
        seat(ui, heist, latest, game);
        for (what, _) in game.bulletins.iter().rev() {
            ui.colored_label(NORMAL, what);
        }
        ui.add_space(6.0);
        targets(ui, heist, latest, game, focus);
        ui.add_space(6.0);
        help(ui, heist);
    });
}

fn score(ui: &mut Ui, team: &TeamInfo, who: &str) {
    let color = TEAMS[team.base.min(1)];
    ui.label(RichText::new(format!("{}{who}: {}", team.name, team.score)).color(color).strong());
}

/// Where the player sits, and what they can do there.
fn seat(ui: &mut Ui, heist: &HeistInfo, latest: &Latest, game: &mut Game) {
    let van = heist.us.van;
    let car = latest.seat.as_ref().map(|s| s.car);
    ui.horizontal_wrapped(|ui| match car {
        Some(car) if car == van => {
            ui.label("You're in your van.");
        }
        Some(car) => {
            let what = latest.view(car).map_or_else(|| "a car".into(), |c| format!("the {}", c.look.describe()));
            ui.label(format!("You're in {what}. Bring it to your base and stop there."));
            if ui.button("Leave it").on_hover_text("Stop, and go back to your van").clicked() {
                game.requests.push(Command::TakeWheel(van));
            }
            match heist.sweep {
                Some(left) => {
                    ui.colored_label(warn(), format!("Searching… {left:.0} s"));
                }
                None => {
                    let search = ui.button("Search it").on_hover_text(
                        "Stand still for a few seconds to find the other team's tap, if there's one, and throw it out",
                    );
                    if search.clicked() {
                        game.requests.push(Command::Heist(HeistCommand::Sweep));
                    }
                }
            }
        }
        None => {
            ui.label("You aren't in any car.");
            if ui.button("Get into the van").clicked() {
                game.requests.push(Command::TakeWheel(van));
            }
        }
    });
}

/// What's to be stolen: first what one is at, and then the nearest.
fn targets(ui: &mut Ui, heist: &HeistInfo, latest: &Latest, game: &mut Game, focus: &mut Focus) {
    let mut rows: Vec<(&TargetInfo, &CarView, f64)> = heist
        .targets
        .iter()
        .filter(|t| !matches!(t.status, Status::Home { .. }))
        .filter_map(|t| {
            let car = latest.view(t.car)?;
            Some((t, car, distance(latest, car).unwrap_or(0.0)))
        })
        .collect();
    let first = |t: &TargetInfo| (!t.tapped, t.status != Status::Taken { ours: false }, !t.near);
    rows.sort_by(|a, b| first(a.0).cmp(&first(b.0)).then(a.2.total_cmp(&b.2)));
    let home = heist.targets.len() - rows.len();
    ui.horizontal_wrapped(|ui| {
        ui.strong("Cars to steal");
        ui.weak(format!("{home} of {} are home · {} of {} taps used", heist.targets.len(), heist.taps, heist.max_taps));
    });
    let mine = latest.seat.as_ref().map(|s| s.car);
    egui::Grid::new("targets").striped(true).spacing([10.0, 4.0]).show(ui, |ui| {
        for (t, car, metres) in rows {
            let look = ui.selectable_label(focus.selected == Some(t.car), describe(car));
            if look.on_hover_text(format!("{} · click to look at it", car.place)).clicked() {
                focus.selected = Some(t.car);
            }
            ui.label(lock_name(t.kind)).on_hover_text(lock_help(t.kind));
            ui.label(format!("{} points", t.points));
            ui.label(format!("{metres:.0} m"));
            ui.horizontal(|ui| match t.status {
                _ if mine == Some(t.car) => {
                    ui.colored_label(good(), "You're in it");
                }
                status if t.tapped => {
                    if status == (Status::Taken { ours: false }) {
                        ui.colored_label(bad(), "Theirs");
                    }
                    let get_in = ui.add_enabled(t.released && t.near, egui::Button::new("Get in"));
                    let get_in = get_in.on_disabled_hover_text(if t.released {
                        "Drive up to it first"
                    } else {
                        "Its lockout still holds. Look for it on the bus, and answer it."
                    });
                    if get_in.clicked() {
                        game.requests.push(Command::TakeWheel(t.car));
                        focus.selected = None;
                    }
                    if t.released {
                        ui.colored_label(good(), "unlocked");
                    }
                    if latest.active != Some(t.car) && ui.button("Bus").on_hover_text("Show its bus").clicked() {
                        game.requests.push(Command::View(t.car));
                    }
                    if ui.button("Untap").clicked() {
                        game.requests.push(Command::Untap(t.car));
                    }
                }
                status => {
                    match status {
                        Status::Taken { ours: true } => ui.colored_label(good(), "Yours"),
                        Status::Taken { ours: false } => ui.colored_label(bad(), "Theirs"),
                        _ => ui.weak("Parked"),
                    };
                    let ready = t.near && heist.stage == Stage::Running;
                    let tap = ui.add_enabled(ready, egui::Button::new("Tap"));
                    let tap = tap.on_disabled_hover_text(format!("Get within {:.0} m of it", heist.reach));
                    if tap.clicked() {
                        game.requests.push(Command::Tap(t.car));
                    }
                }
            });
            ui.end_row();
        }
    });
}

fn help(ui: &mut Ui, heist: &HeistInfo) {
    egui::CollapsingHeader::new("How to get in").id_salt("heist in").show(ui, |ui| {
        ui.label(
            "Somewhere on the bus is a box that isn't the maker's. It says 8 bytes at least twice a second: whether \
             it's released (0 or 1), a count, and the question if it has one. It hears answers on the next ID up. \
             Its IDs are different in every car, and are between 290 and 39F.",
        );
        for kind in
            [LockoutKind::Code, LockoutKind::Question, LockoutKind::Batch, LockoutKind::Serial, LockoutKind::Relay]
        {
            ui.label(RichText::new(lock_name(kind)).strong());
            ui.label(lock_help(kind));
        }
        ui.label("When it's released, get in and press Start (T).");
    });
    egui::CollapsingHeader::new("How to stop them").id_salt("heist stop").show(ui, |ui| {
        ui.label(format!(
            "Get within {:.0} m of the car they're driving, and tap it. The tap goes on working when they're far away.",
            heist.reach
        ));
        ui.label(RichText::new("Lock it again").strong());
        ui.label(
            "Any lockout locks when it hears eight bytes FF on the ID it takes answers on. The engine stops, and they \
             have to defeat it once more. It doesn't listen to that for 20 seconds after it was released.",
        );
        ui.label(RichText::new("Take the wheel").strong());
        ui.label(
            "Every car has a parking assistant. Twenty times a second it says what the wheel and the pedals are \
             doing: a signed 16-bit angle, throttle and brake in half percents, a count, and a byte that's always 0. \
             Where each of them is, and the scale of the angle, differ from car to car. Its ID is in the same range. Send the same format on the next ID up with a 1 in \
             that last byte, and it does what you say for a fifth of a second. The driver can steer against it, and \
             their brake beats its throttle.",
        );
        ui.label(RichText::new("If they do it to you").strong());
        ui.label("Have your program ready to answer the lockout again, or stop and search the car.");
    });
}

/// Puts names on the bases and prices on the cars, as far as they can be read.
pub(super) fn marks(
    mut contexts: EguiContexts,
    game: Res<Game>,
    latest: Res<Latest>,
    net: Res<NetRes>,
    rig: Res<CameraRig>,
    camera: Single<(&Camera, &GlobalTransform), With<MainCamera>>,
) -> Result {
    let Some(heist) = latest.heist.as_ref().filter(|_| !game.at_title) else { return Ok(()) };
    let ctx = contexts.ctx_mut()?.clone();
    let (camera, eye) = *camera;
    let Some(view) = camera.logical_viewport_rect() else { return Ok(()) };
    let zoom = ctx.zoom_factor();
    let to_egui = |p: Vec2| Pos2::new(p.x / zoom, p.y / zoom);
    let clip = egui::Rect::from_min_max(to_egui(view.min), to_egui(view.max));
    let painter = ctx.layer_painter(LayerId::new(Order::Background, egui::Id::new("heist"))).with_clip_rect(clip);
    // Cars side by side would have their prices on top of each other: then they're stacked.
    let mut written: Vec<egui::Rect> = Vec::new();
    let mut write = |at: Vec3, text: &str, size: f32, color: Color32| {
        let Ok(p) = camera.world_to_viewport(eye, at) else { return };
        let galley = painter.layout_no_wrap(text.into(), FontId::proportional(size), color);
        let mut rect = Align2::CENTER_BOTTOM.anchor_size(to_egui(p), galley.size());
        while let Some(below) = written.iter().find(|r| r.intersects(rect)) {
            rect = rect.translate(egui::vec2(0.0, below.top() - rect.bottom() - 1.0));
        }
        written.push(rect.expand2(egui::vec2(5.0, 2.0)));
        painter.rect_filled(rect.expand2(egui::vec2(5.0, 2.0)), 4.0, Color32::from_black_alpha(170));
        painter.galley(rect.min, galley, color);
    };
    for (team, whose) in [(Some(&heist.us), "Your base"), (heist.them.as_ref(), "Their base")] {
        if let Some((team, lot)) = team.and_then(|t| Some((t, net.0.lots.get(t.base)?))) {
            write(world(lot.at.x, lot.at.y, 5.0), whose, 15.0, TEAMS[team.base.min(1)]);
        }
    }
    let overview = rig.mode == CameraMode::Overview;
    for t in &heist.targets {
        let color = match t.status {
            Status::Home { .. } => continue,
            Status::Taken { ours: true } => good(),
            Status::Taken { ours: false } => bad(),
            Status::Parked if t.near => warn(),
            Status::Parked => NORMAL,
        };
        let Some(car) = latest.view(t.car) else { continue };
        if !overview && distance(&latest, car).is_none_or(|d| d > READABLE_M) {
            continue;
        }
        write(world(car.x, car.y, 2.4), &t.points.to_string(), 12.0, color);
    }
    Ok(())
}

/// What the minimap shows of a heist: where, in which colour, and whether it's shown at the
/// edge when it's further away.
pub(super) fn dots(heist: &HeistInfo, latest: &Latest, net: &NetRes) -> Vec<(Vec2, Color32, bool)> {
    let teams = [Some(&heist.us), heist.them.as_ref()].into_iter().flatten();
    let bases = teams.filter_map(|t| {
        let lot = net.0.lots.get(t.base)?;
        Some((Vec2::new(lot.at.x as f32, lot.at.y as f32), TEAMS[t.base.min(1)], true))
    });
    let cars = heist.targets.iter().filter_map(|t| {
        let car = latest.view(t.car)?;
        let (color, always) = match t.status {
            Status::Home { .. } => return None,
            Status::Taken { ours: false } => (bad(), true),
            Status::Taken { ours: true } => (good(), true),
            Status::Parked => (if t.near { warn() } else { DIM.gamma_multiply(2.0) }, false),
        };
        Some((Vec2::new(car.x as f32, car.y as f32), color, always))
    });
    cars.chain(bases).collect()
}
