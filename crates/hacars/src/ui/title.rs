//! The title screen and its pages, and the pause menu.

use bevy_egui::egui::{self, Align2, Button, ComboBox, DragValue, Grid, RichText, ScrollArea, Slider, TextEdit, Ui};

use super::badge::{self, Badge};
use super::mission::{WELCOME, mission_list, missions_done};
use super::palette::{DIM, NORMAL, bad};
use crate::game::{Game, Start};
use crate::mission::data::TimeOfDay;
use crate::mission::progress::Progress;
use crate::saves::{self, Slot};
use crate::settings::{MAX_TRAFFIC, Settings};
use crate::sim::scenario::MissionCar;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Main,
    NewGame,
    /// The missions of the save that's open.
    Missions,
    Load,
    Sandbox,
    Credits,
}

/// What the title screen remembers while it's shown.
pub struct TitleState {
    pub page: Page,
    /// The saves, the last played first. Read again when `stale`.
    list: Vec<(u32, Progress)>,
    stale: bool,
    /// The new game's name and city.
    name: String,
    city: u64,
    /// The save the player has pressed "Delete" on and hasn't decided yet.
    deleting: Option<u32>,
    /// The save whose makes and signals the sandbox uses.
    source: Option<u32>,
}

impl Default for TitleState {
    fn default() -> Self {
        Self {
            page: Page::Main,
            list: Vec::new(),
            stale: true,
            name: String::new(),
            city: 1,
            deleting: None,
            source: None,
        }
    }
}

impl TitleState {
    /// Opens on `page`, after playing `slot`. The sandbox's page offers that save's makes.
    pub fn on(page: Page, slot: Option<Slot>) -> Self {
        let source = match slot {
            Some(Slot::Save(n)) if page == Page::Sandbox => Some(n),
            _ => None,
        };
        Self { page, source, ..Default::default() }
    }
}

/// Draws the title screen, and returns whether the player wants to quit.
pub(super) fn title_screen(
    ctx: &egui::Context,
    game: &mut Game,
    title: &mut TitleState,
    settings: &mut Settings,
    settings_open: &mut bool,
    badge: &Badge,
) -> bool {
    if std::mem::take(&mut title.stale) {
        match saves::dir() {
            Ok(dir) => {
                let (list, notes) = saves::list(&dir);
                title.list = list;
                if !notes.is_empty() {
                    game.notice = Some(notes.join("\n\n"));
                }
            }
            Err(e) => game.notice = Some(format!("Saving isn't possible: {e}")),
        }
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        if *settings_open {
            *settings_open = false;
        } else {
            title.page = Page::Main;
        }
    }
    if title.page != Page::Load {
        title.deleting = None;
    }
    if title.page != Page::Missions && game.slot.is_some() && game.pending.is_none() {
        // Back from the missions: this save isn't being played after all.
        game.close();
        title.stale = true;
    }
    let mut quit = false;
    let screen = ctx.viewport_rect();
    let width = (screen.width() - 80.0).clamp(200.0, 460.0);
    let panel =
        egui::Area::new("title".into()).anchor(Align2::LEFT_CENTER, [screen.width() * 0.06, 0.0]).show(ctx, |ui| {
            let frame = egui::Frame::popup(ui.style()).fill(ui.visuals().panel_fill.gamma_multiply(0.97));
            frame.inner_margin(24.0).show(ui, |ui| {
                ui.set_width(width);
                // The usual grey is hard to read with a city behind it.
                ui.visuals_mut().weak_text_color = Some(egui::Color32::from_gray(165));
                ui.label(RichText::new("HaCARs").size(52.0).strong());
                ui.label(RichText::new("Every car talks. Learn to listen.").color(NORMAL));
                ui.add_space(16.0);
                match title.page {
                    Page::Main => quit = main_page(ui, game, title, settings_open),
                    Page::NewGame => new_game(ui, game, title),
                    Page::Missions => missions(ui, screen.height(), game),
                    Page::Load => load_game(ui, screen.height(), game, title),
                    Page::Sandbox => sandbox(ui, game, title, settings),
                    Page::Credits => credits(ui, screen.height()),
                }
                if title.page != Page::Main {
                    ui.add_space(12.0);
                    if ui.button("Back").on_hover_text("Esc").clicked() {
                        title.page = Page::Main;
                    }
                }
            });
        });
    let right = egui::Rect::from_min_max(egui::pos2(panel.response.rect.right(), screen.top()), screen.max);
    badge::draw(ctx, badge, right);
    quit
}

/// One entry of a menu.
fn entry(ui: &mut Ui, text: &str) -> egui::Response {
    ui.add_sized([ui.available_width(), 34.0], Button::new(RichText::new(text).size(17.0)))
}

fn main_page(ui: &mut Ui, game: &mut Game, title: &mut TitleState, settings_open: &mut bool) -> bool {
    if let Some((n, save)) = title.list.first() {
        if entry(ui, "Continue").clicked() {
            game.resume(Slot::Save(*n), save.clone());
        }
        ui.weak(format!("{}: {}", save.name, summary(game, save)));
        ui.add_space(6.0);
    }
    for (text, page) in [
        ("New game", Page::NewGame),
        ("Load game", Page::Load),
        ("Sandbox", Page::Sandbox),
        ("Settings", Page::Main),
        ("Credits", Page::Credits),
    ] {
        if page == Page::Load && title.list.is_empty() {
            continue;
        }
        if entry(ui, text).clicked() {
            title.page = page;
            *settings_open = page == Page::Main;
        }
    }
    entry(ui, "Quit").clicked()
}

fn new_game(ui: &mut Ui, game: &mut Game, title: &mut TitleState) {
    ui.heading("New game");
    let number = saves::dir().map_or(1, |dir| saves::unused(&dir));
    let usual = format!("Game {number}");
    let mut go = false;
    Grid::new("new game").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
        ui.label("Name");
        let name = ui.add(TextEdit::singleline(&mut title.name).hint_text(&usual).char_limit(40));
        go = name.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.end_row();
        ui.label("City");
        ui.add(DragValue::new(&mut title.city).speed(0.1))
            .on_hover_text("Every number is another city. The missions are the same in all of them.");
        ui.end_row();
    });
    ui.weak("Your progress, your signals and the other makes of car belong to this game.");
    ui.add_space(8.0);
    if entry(ui, "Start").clicked() || go {
        let name = title.name.trim();
        let save = Progress::fresh(if name.is_empty() { &usual } else { name }, Some(title.city));
        game.open(Slot::Save(number), save, Start::Title(Page::Missions));
    }
}

fn missions(ui: &mut Ui, height: f32, game: &mut Game) {
    ui.heading(&game.progress.name);
    if game.progress.welcomed {
        ui.weak(missions_done(game));
    } else {
        ui.label(WELCOME);
    }
    ui.separator();
    if let Some(id) = mission_list(ui, game, height * 0.45) {
        game.pending = Some(Start::Mission(id));
    }
}

fn load_game(ui: &mut Ui, height: f32, game: &mut Game, title: &mut TitleState) {
    ui.heading("Load game");
    if title.list.is_empty() {
        ui.label("There are no saves.");
    }
    let mut delete = None;
    ScrollArea::vertical().max_height(height * 0.5).show(ui, |ui| {
        for (n, save) in &title.list {
            ui.separator();
            ui.label(RichText::new(&save.name).strong());
            ui.weak(summary(game, save));
            ui.horizontal(|ui| {
                if title.deleting == Some(*n) {
                    ui.label("Delete it for good?");
                    if ui.button(RichText::new("Delete").color(bad())).clicked() {
                        delete = Some(*n);
                    }
                    if ui.button("Keep").clicked() {
                        title.deleting = None;
                    }
                    return;
                }
                if ui.button("Load").clicked() {
                    game.resume(Slot::Save(*n), save.clone());
                }
                if ui.button("Delete…").clicked() {
                    title.deleting = Some(*n);
                }
            });
        }
    });
    if let Some(n) = delete {
        if let Err(e) = saves::dir().and_then(|dir| saves::delete(&dir, n)) {
            game.notice = Some(format!("Couldn't delete it: {e}"));
        }
        (title.deleting, title.stale) = (None, true);
        title.source = title.source.filter(|&source| source != n);
    }
}

fn sandbox(ui: &mut Ui, game: &mut Game, title: &mut TitleState, settings: &mut Settings) {
    ui.heading("Sandbox");
    ui.label("Every tool, any car, no objectives. Nothing here unlocks missions.");
    ui.add_space(8.0);
    let s = settings;
    Grid::new("sandbox").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
        ui.label("Your car");
        ui.vertical(|ui| {
            for (car, label) in [
                (MissionCar::Sparrow, "Sparrow (one bus)"),
                (MissionCar::Merlin, "Merlin (three buses)"),
                (MissionCar::Lanner, "Lanner (CAN FD)"),
            ] {
                ui.radio_value(&mut s.car, car, label);
            }
        });
        ui.end_row();
        ui.label("City");
        ui.add(DragValue::new(&mut s.city).speed(0.1)).on_hover_text("Every number is another city.");
        ui.end_row();
        ui.label("Traffic");
        ui.add(Slider::new(&mut s.traffic, 0..=MAX_TRAFFIC).suffix(" cars"));
        ui.end_row();
        ui.label("Time");
        ui.horizontal(|ui| {
            for time in TimeOfDay::ALL {
                ui.selectable_value(&mut s.time, time, time.label());
            }
        });
        ui.end_row();
        ui.label("Makes");
        let name = |source: Option<u32>| {
            let save = source.and_then(|n| title.list.iter().find(|(m, _)| *m == n));
            save.map_or("The sandbox's own".to_string(), |(_, p)| format!("From \"{}\"", p.name))
        };
        let mut source = title.source;
        ComboBox::from_id_salt("makes")
            .selected_text(name(source))
            .show_ui(ui, |ui| {
                for choice in std::iter::once(None).chain(title.list.iter().map(|(n, _)| Some(*n))) {
                    ui.selectable_value(&mut source, choice, name(choice));
                }
            })
            .response
            .on_hover_text("Which other makes are on the road, and where the signals you find are kept.");
        title.source = source;
        ui.end_row();
    });
    ui.add_space(8.0);
    if !entry(ui, "Start").clicked() {
        return;
    }
    let chosen = title.source.and_then(|n| title.list.iter().find(|(m, _)| *m == n)).cloned();
    let opened = match chosen {
        Some((n, save)) => Ok((Slot::Save(n), save)),
        None => saves::dir().and_then(|dir| saves::sandbox(&dir)).map(|save| (Slot::Sandbox, save)),
    };
    match opened {
        Ok((slot, save)) => {
            game.open(slot, save, Start::Sandbox);
            (game.car, game.city, game.free_traffic) = (s.car, s.city, s.traffic);
            if let Err(e) = s.save() {
                game.notice = Some(format!("Couldn't save your settings: {e}"));
            }
        }
        Err(e) => game.notice = Some(format!("Can't open the sandbox's save: {e}")),
    }
}

/// What the game uses itself, and the licence of each. (A test compares this with `Cargo.toml`.)
const LIBRARIES: [(&str, &str, &str); 7] = [
    ("bevy", "the game engine", "MIT or Apache 2.0"),
    ("bevy_egui", "egui inside Bevy", "MIT"),
    ("egui", "the console and menus", "MIT or Apache 2.0"),
    ("serde", "reading and writing data", "MIT or Apache 2.0"),
    ("ron", "missions and saves", "MIT or Apache 2.0"),
    ("socketcan", "the bridge to real CAN tools, on Linux", "MIT"),
    ("libc", "the same", "MIT or Apache 2.0"),
];

fn credits(ui: &mut Ui, height: f32) {
    ui.heading("Credits");
    ScrollArea::vertical().max_height(height * 0.5).show(ui, |ui| {
        ui.label("HaCARs was made by Collin Kidder.");
        ui.label("All cars, makes, IDs and algorithms in it are made up.");
        ui.add_space(8.0);
        ui.strong("Built with");
        ui.label("Rust, and these libraries, which in turn use many more:");
        for (name, what, licence) in LIBRARIES {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(name);
                ui.label(what);
                ui.weak(format!("({licence})"));
            });
        }
        ui.add_space(8.0);
        ui.strong("Music and picture");
        ui.label("The song \"Two Magic Wires\" and the badge were generated with Google Gemini.");
        ui.add_space(8.0);
        ui.strong("Sounds");
        ui.label("Made for HaCARs by a script, or by the game while it runs. CC0.");
        ui.add_space(8.0);
        ui.strong("Fonts");
        ui.label("Those that come with egui: Ubuntu Light, Hack, Noto Emoji and emoji-icon-font.");
    });
}

/// "12 of 32 missions, 3 signals, played yesterday".
fn summary(game: &Game, save: &Progress) -> String {
    let total = game.campaign.missions().count();
    let signals = save.signals.len();
    let s = if signals == 1 { "" } else { "s" };
    let when = ago(saves::now().saturating_sub(save.played));
    format!("{} of {total} missions, {signals} signal{s}, played {when}", save.completed.len())
}

fn ago(seconds: u64) -> String {
    let (n, unit) = match seconds {
        0..120 => return "just now".into(),
        120..7200 => (seconds / 60, "minutes"),
        7200..172_800 => (seconds / 3600, "hours"),
        _ => (seconds / 86_400, "days"),
    };
    format!("{n} {unit} ago")
}

/// The pause menu. Returns whether the player wants to quit. It waits behind the
/// settings while they're open.
pub(super) fn pause_menu(ctx: &egui::Context, game: &mut Game, settings_open: &mut bool) -> bool {
    if !game.show_menu || *settings_open {
        return false;
    }
    let mut quit = false;
    egui::Modal::new("menu".into()).show(ctx, |ui| {
        ui.set_width(260.0);
        ui.vertical_centered(|ui| ui.heading("Paused"));
        ui.add_space(8.0);
        if entry(ui, "Resume").on_hover_text("Esc").clicked() {
            game.show_menu = false;
        }
        if entry(ui, "Settings").clicked() {
            *settings_open = true;
        }
        if game.sandbox() {
            if entry(ui, "Change car or city").clicked() {
                game.pending = Some(Start::Title(Page::Sandbox));
            }
        } else if entry(ui, "Missions").clicked() {
            game.pending = Some(Start::Title(Page::Missions));
        }
        if entry(ui, "Main menu").clicked() {
            game.pending = Some(Start::Title(Page::Main));
        }
        quit = entry(ui, "Quit").clicked();
        ui.add_space(4.0);
        ui.colored_label(
            DIM,
            if game.active.as_ref().is_some_and(|a| !a.state.finished) {
                "Your progress is saved, but a mission you leave starts over."
            } else {
                "Your progress is saved."
            },
        );
    });
    quit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_library_is_credited() {
        let manifests = [include_str!("../../Cargo.toml"), include_str!("../../../can_bridge/Cargo.toml")];
        for manifest in manifests {
            let mut dependencies = false;
            for line in manifest.lines() {
                if line.starts_with('[') {
                    dependencies = line.contains("dependencies");
                } else if dependencies && let Some((name, _)) = line.split_once([' ', '.', '=']) {
                    let ours = line.contains("workspace") || line.contains("path");
                    assert!(ours || LIBRARIES.iter().any(|l| l.0 == name), "{name} isn't in the credits");
                }
            }
        }
    }

    #[test]
    fn says_when() {
        let said = [5, 600, 7200, 90_000, 200_000].map(ago);
        assert_eq!(said, ["just now", "10 minutes ago", "2 hours ago", "25 hours ago", "2 days ago"]);
    }
}
