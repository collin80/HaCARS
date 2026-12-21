//! The mission card, and the mission list, debrief and Codex windows.

use bevy_egui::egui::{self, RichText, Ui};
use hacars_world::event::{EventInfo, Phase};

use super::fleet::{TapNotes, describe as describe_car};
use super::story::{choice, story};
use super::{DIM, Tab, UiState, bad, duel, good, lessons, warn};
use hacars_world::duel::{LOCKDOWN, Stage};
use hacars_world::link::Answer;
use hacars_world::session::Failure;

use crate::camera::Focus;
use crate::game::{Game, Start};
use crate::mission::data::{Act, Check, Feat, Goal, Mission};
use crate::mission::score::{self, Sheet};
use crate::sim::world::CarId;
use crate::sync::{Capture, Latest};

/// Things the card asks for, applied once drawing is done.
enum Action {
    Check(usize),
    Answer(usize, Answer),
    Select(CarId),
    Hint(usize),
    OpenTab(Tab),
    Debrief,
    Start(Start),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn mission_card(
    ui: &mut Ui,
    height: f32,
    game: &mut Game,
    state: &mut UiState,
    capture: &Capture,
    latest: &Latest,
    focus: &mut Focus,
    notes: &TapNotes,
) {
    let Some(mission) = game.mission().cloned() else {
        ui.heading("Sandbox");
        ui.label(
            "Every tool is unlocked and the city is yours. Click any car to select it, then tap its bus (up to six at once) and switch between taps above the tools. Not every car is a Kestrel: each make has its own messages, and which makes you meet is different for every player.",
        );
        return;
    };
    let Some(active) = game.active.as_mut() else { return };
    let mut answers = std::mem::take(&mut active.answers);
    let active = active.state.clone();
    let sheet = game.progress.sheet.get(&mission.id).cloned().unwrap_or_default();
    let ready = active.wait <= 0.0;
    let mut actions = Vec::new();

    let title = ui.heading(&mission.title).rect.height();
    // The objective to do next, and whether it's below what can be seen.
    let next = active.done.iter().position(|d| !d);
    let mut below = false;
    let over = latest.duel.as_ref().is_some_and(|d| d.stage == Stage::Over);
    let scroll_to_task = std::mem::take(&mut state.show_task);
    // A scroll bar that's always there shows that there's more to read.
    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
    let card = egui::ScrollArea::vertical().max_height(height - title - 8.0).auto_shrink(false).show(ui, |ui| {
        if let Some(duel) = &latest.duel {
            duel::panel(ui, duel, game);
        }
        if !mission.intro.is_empty() {
            egui::CollapsingHeader::new("Story").id_salt(("story", &mission.id)).default_open(true).show(ui, |ui| {
                story(ui, &game.progress, &mission.intro);
            });
        }
        egui::CollapsingHeader::new("Briefing").id_salt(("briefing", &mission.id)).default_open(true).show(ui, |ui| {
            ui.label(&mission.briefing);
        });
        if let Some(lesson) = mission.lesson {
            ui.add_space(4.0);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                lessons::show(ui, lesson, &mut state.lesson, capture, latest);
            });
        }
        ui.add_space(6.0);
        if mission.is_challenge() && !active.finished {
            ui.label(match sheet.solved {
                Some(points) => format!("You've solved this one before, for {points} points."),
                None => format!("Worth {} of {} points.", sheet.worth(&mission), mission.points),
            });
            ui.add_space(6.0);
        }
        if let Some(failure) = active.failed {
            let (what, why) = match failure {
                Failure::Noticed => (
                    "You were noticed.",
                    "The intrusion detection raised an alert (hover over it, top left, to see why).",
                ),
                Failure::Escaped => ("It got away.", "The getaway car reached the expressway."),
            };
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(bad(), RichText::new(what).strong());
                ui.label(why);
                if ui.button("Try again").clicked() {
                    actions.push(Action::Start(Start::Mission(mission.id.clone())));
                }
            });
            ui.add_space(6.0);
        }
        if let Some(at) = latest.flees_at.filter(|_| active.failed.is_none() && !active.finished) {
            let left = at.as_secs_f64() - latest.car.now.as_secs_f64();
            if left > 0.0 {
                let left = left.ceil() as u32;
                ui.label(format!("It makes for the expressway in about {}:{:02}.", left / 60, left % 60));
            } else {
                ui.colored_label(bad(), "It's on its way to the expressway!");
            }
        }
        if !latest.roster.is_empty() {
            roster(ui, &latest.roster, latest, focus, &mut actions);
            ui.add_space(6.0);
        }
        for (i, objective) in mission.objectives.iter().enumerate() {
            let done = active.done[i];
            let task = ui.horizontal_wrapped(|ui| {
                if done {
                    ui.colored_label(good(), RichText::new("Done").strong());
                } else {
                    ui.colored_label(warn(), RichText::new(format!("{}.", i + 1)).strong());
                }
                ui.label(RichText::new(&objective.prompt).strong());
                if let Some(points) = latest.duel.as_ref().and_then(|d| d.points.get(i)) {
                    ui.weak(format!("{points} points"));
                }
            });
            if next == Some(i) {
                // The answer goes on the line after it.
                below = task.response.rect.bottom() + 20.0 > ui.clip_rect().bottom();
                if scroll_to_task {
                    task.response.scroll_to_me(Some(egui::Align::Center));
                }
            }
            if !done {
                match &objective.check {
                    Check::FindId(_)
                    | Check::FindMessage(_)
                    | Check::IdSet(_)
                    | Check::Text(_)
                    | Check::Vin
                    | Check::ReadKey
                    | Check::Number { .. }
                    | Check::ReadValue { .. } => {
                        ui.horizontal(|ui| {
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut answers[i])
                                    .desired_width(180.0)
                                    .hint_text("your answer"),
                            );
                            let enter = edit.lost_focus() && ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                            if ui.add_enabled(ready, egui::Button::new("Check")).clicked() || (enter && ready) {
                                actions.push(Action::Check(i));
                            }
                        });
                    }
                    Check::FindSignal(_) | Check::PlaceSignal(_) => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Mark its bits in the Bits tab, then submit it in the Signals tab.");
                            if ui.small_button("Open Bits").clicked() {
                                actions.push(Action::OpenTab(Tab::Bits));
                            }
                            if ui.small_button("Open Signals").clicked() {
                                actions.push(Action::OpenTab(Tab::Signals));
                            }
                        });
                    }
                    Check::PickTap => {
                        ui.horizontal_wrapped(|ui| {
                            let Some(id) = latest.active else { return };
                            ui.label(format!("The console shows {}.", notes.name(id)));
                            if ui.button("This one is on the blue sedan").clicked() {
                                actions.push(Action::Answer(i, Answer::Car(Some(id))));
                            }
                        });
                    }
                    Check::PickCar => {
                        let car = focus.selected.and_then(|id| latest.view(id));
                        ui.horizontal_wrapped(|ui| {
                            match car {
                                Some(car) => ui.label(format!("Selected: {} {}", describe_car(car), car.plate)),
                                None => ui.weak("No car selected"),
                            };
                            if ui.add_enabled(car.is_some(), egui::Button::new("Report this car")).clicked() {
                                actions.push(Action::Answer(i, Answer::Car(car.map(|c| c.id))));
                            }
                        });
                    }
                    Check::FlipBits(target) => {
                        if state.lesson.byte == *target {
                            actions.push(Action::Answer(i, Answer::Bits(*target)));
                        }
                        ui.weak("Use the switches above.");
                    }
                    Check::Cause { goal, hold } => {
                        ui.horizontal_wrapped(|ui| {
                            let (tool, tab) = match goal {
                                Goal::AutoLockAtLeast(_) => ("UDS", Tab::Uds),
                                // (In the interlude for sending too. Later on, whatever they like.)
                                Goal::EngineRunning => ("Python", Tab::Python),
                                _ if mission.script.is_some() => ("Python", Tab::Python),
                                _ => ("Transmit", Tab::Tx),
                            };
                            ui.label(format!("Make it happen with the {tool} tool."));
                            if ui.small_button(format!("Open {tool}")).clicked() {
                                actions.push(Action::OpenTab(tab));
                            }
                        });
                        let frac = (active.held[i] / *hold as f32).clamp(0.0, 1.0);
                        ui.add(egui::ProgressBar::new(frac).desired_height(14.0).text(format!(
                            "{}: hold {:.1}/{}s",
                            goal_label(*goal),
                            active.held[i].min(*hold as f32),
                            hold
                        )));
                    }
                    Check::Drive(Feat::LockWheels { from_kph }) => {
                        ui.weak(format!(
                            "You have the pedals (Shift+Down to stamp on the brake). Done when the wheels lock at {from_kph:.0} km/h or more."
                        ));
                    }
                    Check::Drive(Feat::Reach { kph }) => {
                        ui.weak(format!(
                            "You have the pedals: Start (T), then D, then Up. Done at {kph:.0} km/h with the engine running."
                        ));
                    }
                    Check::InstallUpdate => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("The update is in the UDS tab.");
                            if ui.small_button("Open UDS").clicked() {
                                actions.push(Action::OpenTab(Tab::Uds));
                            }
                        });
                    }
                    Check::KeyReadRefused => {
                        let refused = latest.car.stats.key_refusals;
                        ui.horizontal_wrapped(|ui| {
                            for (way, refused) in
                                [("By data ID", refused.by_data_id), ("By address", refused.by_address)]
                            {
                                ui.label(format!("{way}:"));
                                if refused {
                                    ui.colored_label(good(), "refused");
                                } else {
                                    ui.weak("not refused yet");
                                }
                            }
                            if ui.small_button("Open UDS").clicked() {
                                actions.push(Action::OpenTab(Tab::Uds));
                            }
                        });
                    }
                    Check::Resist { goal, hold } => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Keep sending with the old key. Frames that were never any good don't count.");
                            for (name, tab) in [("UDS", Tab::Uds), ("Transmit", Tab::Tx)] {
                                if ui.small_button(format!("Open {name}")).clicked() {
                                    actions.push(Action::OpenTab(tab));
                                }
                            }
                        });
                        let frac = (active.held[i] / *hold as f32).clamp(0.0, 1.0);
                        ui.add(egui::ProgressBar::new(frac).desired_height(14.0).text(format!(
                            "refusing the {}: {:.1}/{}s",
                            goal_label(*goal),
                            active.held[i].min(*hold as f32),
                            hold
                        )));
                    }
                }
                if let Some(fb) = &active.feedback[i] {
                    ui.colored_label(bad(), fb);
                }
                if next == Some(i) {
                    wait_note(ui, active.wait);
                }
            }
            for (n, hint) in active.hints[i].iter().enumerate() {
                ui.label(RichText::new(format!("Hint {}: {hint}", n + 1)).italics().color(DIM));
            }
            let (shown, hints) = (active.hints[i].len(), active.hint_counts[i]);
            if !done && shown < hints {
                let mut label = format!("Hint ({}/{hints})", shown + 1);
                if mission.is_challenge() && sheet.solved.is_none() {
                    label += &format!(" for {} points", sheet.next_hint(&mission, i));
                }
                if ui.small_button(label).clicked() {
                    actions.push(Action::Hint(i));
                }
            }
            ui.add_space(4.0);
        }
        if active.finished {
            ui.horizontal(|ui| {
                ui.colored_label(good(), RichText::new(finished_text(&mission, &sheet)).strong());
                if ui.button("Debrief").clicked() {
                    actions.push(Action::Debrief);
                }
                if let Some(next) = game.next_mission()
                    && ui.button("Next mission").clicked()
                {
                    actions.push(Action::Start(Start::Mission(next)));
                }
            });
        }
    });
    if let Some(i) = next.filter(|_| below && active.failed.is_none() && !over) {
        // Over the bottom of the briefing, so the layout stays the same when it goes.
        let mut strip = card.inner_rect;
        strip.set_top(strip.bottom() - 24.0);
        ui.painter().rect_filled(strip, 0.0, ui.visuals().panel_fill);
        let task = RichText::new(format!("Your task: {}", mission.objectives[i].prompt)).color(warn());
        let button = egui::Button::new(task).truncate();
        if ui.put(strip, button).on_hover_text("Scroll down to it").clicked() {
            state.show_task = true;
        }
    }

    if let Some(a) = game.active.as_mut() {
        a.answers = answers;
    }
    for action in actions {
        match action {
            Action::Check(i) => game.answer_typed(i),
            Action::Answer(i, answer) => game.answer(i, answer),
            Action::Select(id) => focus.selected = Some(id),
            Action::Hint(i) => game.ask_hint(i),
            Action::OpenTab(tab) => state.tab = tab,
            Action::Debrief => {
                if let Some(a) = game.active.as_mut() {
                    a.show_debrief = true;
                }
            }
            Action::Start(s) => game.pending = Some(s),
        }
    }
}

/// "Challenge solved: 140 points".
fn finished_text(mission: &Mission, sheet: &Sheet) -> String {
    if mission.is_challenge() {
        format!("Challenge solved: {} points", sheet.worth(mission))
    } else if mission.id == LOCKDOWN {
        "Every target hit!".into()
    } else {
        "Mission complete!".into()
    }
}

/// Says how long no answers are taken, if that's so.
pub(super) fn wait_note(ui: &mut Ui, wait: f32) {
    if wait > 0.0 {
        ui.colored_label(warn(), format!("Next try in {:.0} s.", wait.ceil()));
    }
}

/// The cars the mission is about, to select with a click.
fn roster(ui: &mut Ui, cars: &[CarId], latest: &Latest, focus: &Focus, actions: &mut Vec<Action>) {
    egui::Grid::new("roster").striped(true).spacing([10.0, 3.0]).show(ui, |ui| {
        for car in cars.iter().filter_map(|&id| latest.view(id)) {
            let selected = focus.selected == Some(car.id);
            if ui.selectable_label(selected, describe_car(car)).on_hover_text("Select it and follow it").clicked() {
                actions.push(Action::Select(car.id));
            }
            ui.monospace(&car.plate);
            ui.monospace(format!("{:3.0} km/h", car.speed_kph));
            ui.weak(&car.place);
            if car.tapped {
                ui.colored_label(good(), "tapped");
            }
            ui.end_row();
        }
    });
}

/// A short description of what the player is trying to make the car do.
fn goal_label(goal: Goal) -> &'static str {
    match goal {
        Goal::LeftIndicator => "left indicator blinking",
        Goal::RightIndicator => "right indicator blinking",
        Goal::Hazards => "hazards flashing",
        Goal::Headlights => "headlights on",
        Goal::Horn => "horn sounding",
        Goal::DoorsLocked => "doors locked",
        Goal::DoorsUnlocked => "doors unlocked",
        Goal::ClusterSpeedAtLeast(_) => "fake speed on the cluster",
        Goal::ClusterRpmAtLeast(_) => "fake rpm on the cluster",
        Goal::AutoLockAtLeast(_) => "new door-lock speed",
        Goal::EngineRunning => "engine running",
    }
}

pub(super) fn windows(ctx: &egui::Context, game: &mut Game, latest: &Latest) {
    missions_window(ctx, game, latest);
    debrief_window(ctx, game);
    codex_window(ctx, game);
}

/// For someone who hasn't started a mission yet.
pub(super) const WELCOME: &str = "You've got a tap on a car's CAN bus: the network its computers use to talk to each \
    other. Your job is to work out what all that traffic means, and later to talk back.\n\n\
    New to all this? Start with the Act 0 primer. Already know hex and byte order? Jump into Act 1.";

/// Every mission by act, with a button for those that are open. Returns the one clicked.
pub(super) fn mission_list(ui: &mut Ui, game: &Game, height: f32) -> Option<String> {
    let mut start = None;
    egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
        for act in &game.campaign.acts {
            ui.heading(format!("{}: {}", act.name(), act.title));
            ui.label(&act.blurb);
            egui::Grid::new(("act", act.number)).spacing([12.0, 4.0]).show(ui, |ui| {
                for m in &act.missions {
                    let unlocked = game.progress.is_unlocked(&game.campaign, &m.id);
                    if game.progress.completed.contains(&m.id) {
                        ui.colored_label(good(), "done");
                    } else if unlocked {
                        ui.colored_label(warn(), "open");
                    } else {
                        ui.colored_label(DIM, "locked");
                    }
                    ui.label(&m.title);
                    let current = game.active.as_ref().is_some_and(|a| a.state.id == m.id);
                    let label = if current { "Restart" } else { "Start" };
                    if ui
                        .add_enabled(unlocked, egui::Button::new(label))
                        .on_disabled_hover_text("Finish the missions before it first")
                        .clicked()
                    {
                        start = Some(m.id.clone());
                    }
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
        }
    });
    start
}

/// Every challenge, and what it brought or would bring. Returns the one clicked.
/// In an event, those that are part of it.
pub(super) fn challenge_list(ui: &mut Ui, game: &Game, event: Option<&EventInfo>, height: f32) -> Option<String> {
    let mut start = None;
    let listed = |c: &&Mission| event.is_none_or(|e| e.challenges.contains(&c.id));
    let challenges: Vec<&Mission> = game.campaign.challenges.iter().filter(listed).collect();
    let most: u32 = challenges.iter().map(|c| c.points).sum();
    ui.strong(format!("{} of {most} points", score::total(&game.progress.sheet)));
    let open = event.is_none_or(|e| matches!(e.phase, Phase::Open(_)));
    egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
        egui::Grid::new("challenges").spacing([12.0, 4.0]).show(ui, |ui| {
            for c in challenges {
                let sheet = game.progress.sheet.get(&c.id).cloned().unwrap_or_default();
                if sheet.solved.is_some() {
                    ui.colored_label(good(), "solved");
                } else {
                    ui.colored_label(warn(), "open");
                }
                ui.label(&c.title);
                let first = event.is_some_and(|e| e.firsts.contains(&c.id));
                let first = if first { ", first!" } else { "" };
                ui.label(format!("{} of {}{first}", sheet.worth(c), c.points));
                let current = game.active.as_ref().is_some_and(|a| a.state.id == c.id);
                let button = egui::Button::new(if current { "Restart" } else { "Start" });
                if ui.add_enabled(open, button).clicked() {
                    start = Some(c.id.clone());
                }
                ui.end_row();
            }
        });
    });
    start
}

pub(super) fn missions_done(game: &Game) -> String {
    format!("{} of {} missions done", game.progress.completed.len(), game.campaign.missions().count())
}

/// The list as a window, for changing to another mission from within one.
fn missions_window(ctx: &egui::Context, game: &mut Game, latest: &Latest) {
    let mut open = game.show_missions;
    let mut start = None;
    egui::Window::new(if game.challenge() { "Challenges" } else { "Missions" })
        .id("missions".into())
        .open(&mut open)
        .collapsible(false)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let height = ctx.viewport_rect().height() * 0.6;
            if game.challenge() {
                start = challenge_list(ui, game, latest.event.as_ref(), height);
                return;
            }
            start = mission_list(ui, game, height);
            ui.separator();
            ui.weak(missions_done(game));
        });
    game.show_missions = open && start.is_none();
    if let Some(id) = start {
        game.pending = Some(Start::Mission(id));
    }
}

fn debrief_window(ctx: &egui::Context, game: &mut Game) {
    let Some(active) = &game.active else { return };
    if !active.show_debrief {
        return;
    }
    let Some(mission) = game.mission().cloned() else { return };
    let sheet = game.progress.sheet.get(&mission.id).cloned().unwrap_or_default();
    let hints = if mission.is_challenge() {
        sheet.hints.iter().sum::<usize>() as u32
    } else {
        game.progress.hints_used.get(&mission.id).copied().unwrap_or(0)
    };
    let truths = active.state.truths.clone();
    let next = game.next_mission();
    let ends_act = active.ends_act.and_then(|n| game.campaign.acts.iter().find(|a| a.number == n)).map(Act::name);
    let mut open = true;
    let mut close = false;
    let mut read = None;
    let mut decided = None;
    let mut end = false;
    let mut start = None;
    egui::Window::new(format!("Debrief: {}", mission.title))
        .open(&mut open)
        .collapsible(false)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.colored_label(good(), RichText::new(finished_text(&mission, &sheet)).strong().size(18.0));
            ui.add_space(4.0);
            ui.label(&mission.debrief);
            if !truths.is_empty() {
                ui.add_space(6.0);
                ui.strong("The real definition");
                for t in &truths {
                    ui.monospace(t);
                }
            }
            if !mission.outro.is_empty() {
                ui.add_space(8.0);
                story(ui, &game.progress, &mission.outro);
            }
            if let Some(c) = &mission.choice {
                decided = choice(ui, &game.progress, c).map(|option| (c.id.clone(), option));
            }
            for entry in mission.codex_after.iter().filter_map(|id| game.campaign.codex_entry(id)) {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("New in the Codex:");
                    if ui.button(&entry.title).clicked() {
                        read = Some(entry.id.clone());
                    }
                });
            }
            ui.add_space(6.0);
            ui.weak(match hints {
                0 => "No hints used. Nice work.".to_string(),
                1 => "1 hint used.".to_string(),
                n => format!("{n} hints used."),
            });
            ui.separator();
            ui.horizontal(|ui| {
                // That comes next, and leads on from there.
                if let Some(act) = &ends_act {
                    close = ui.button(RichText::new(format!("Finish {act}")).strong()).clicked();
                    return;
                }
                if let Some(next) = &next
                    && ui.button(RichText::new("Next mission").strong()).clicked()
                {
                    start = Some(Start::Mission(next.clone()));
                }
                if next.is_none() && game.ended() {
                    end = ui.button(RichText::new("How it ends").strong()).clicked();
                }
                if ui.button("Keep exploring").on_hover_text("Stay with this car").clicked() {
                    close = true;
                }
                let list = if mission.is_challenge() { "Challenges" } else { "Mission list" };
                if mission.id != LOCKDOWN && ui.button(list).clicked() {
                    close = true;
                    game.show_missions = true;
                }
            });
        });
    if let Some((choice, option)) = decided {
        game.decide(choice, option);
    }
    if end {
        close = true;
        game.show_ending = true;
    }
    if read.is_some() {
        close = true; // the Codex would open behind the debrief
        game.show_codex = true;
        game.codex_selected = read;
    }
    if (!open || close || start.is_some())
        && let Some(a) = game.active.as_mut()
    {
        a.show_debrief = false;
    }
    if start.is_some() {
        game.pending = start;
    }
}

/// Splits "command    # what it does" in two. The comment has at least two spaces before it.
fn split_comment(line: &str) -> (&str, Option<&str>) {
    match line.find("  #") {
        Some(i) => (line[..i].trim_end(), Some(line[i..].trim())),
        None => (line, None),
    }
}

fn codex_window(ctx: &egui::Context, game: &mut Game) {
    let mut open = game.show_codex;
    let entries: Vec<_> = game.codex_unlocked().into_iter().cloned().collect();
    let total = game.campaign.codex.len();
    let mut selected = game.codex_selected.clone();
    egui::Window::new("Codex").open(&mut open).default_size([640.0, 420.0]).show(ctx, |ui| {
        if entries.is_empty() {
            ui.label("Entries appear here as missions introduce them.");
            return;
        }
        if game.ended() {
            ui.label("By Hilda Achterberg, with a page by John Solberg"); // as the ending says
        }
        ui.weak(format!("{} of {total} entries unlocked", entries.len()));
        ui.columns(2, |cols| {
            egui::ScrollArea::vertical().id_salt("codex-list").show(&mut cols[0], |ui| {
                for e in &entries {
                    if ui.selectable_label(selected.as_deref() == Some(e.id.as_str()), &e.title).clicked() {
                        selected = Some(e.id.clone());
                    }
                }
            });
            let ui = &mut cols[1];
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            let entry = selected.as_ref().and_then(|id| entries.iter().find(|e| &e.id == id)).unwrap_or(&entries[0]);
            egui::ScrollArea::vertical().id_salt("codex-entry").show(ui, |ui| {
                // Columns justify their contents; text reads better ragged.
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.heading(&entry.title);
                    ui.label(&entry.body);
                    if let Some(cmd) = &entry.real_world {
                        ui.add_space(6.0);
                        ui.strong("In the real world");
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            // Lines wrap, so a gap shows where the next one starts.
                            ui.spacing_mut().item_spacing.y = 6.0;
                            for (command, comment) in cmd.lines().map(split_comment) {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.monospace(command);
                                    if let Some(comment) = comment {
                                        ui.label(RichText::new(comment).monospace().color(DIM));
                                    }
                                });
                            }
                        });
                    }
                });
            });
        });
    });
    game.show_codex = open;
    game.codex_selected = selected;
}

#[cfg(test)]
mod tests {
    use super::split_comment;

    #[test]
    fn comments_come_off_commands() {
        assert_eq!(split_comment("candump vcan0      # watch # it"), ("candump vcan0", Some("# watch # it")));
        assert_eq!(split_comment("cansend vcan0 1A4#00"), ("cansend vcan0 1A4#00", None));
        assert_eq!(split_comment("#    start|length"), ("#    start|length", None));
    }
}
