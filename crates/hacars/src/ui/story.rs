//! The story outside the mission card: its lines, the player's choices, the
//! window where everything said so far can be read again, the end of an act, and the ending.

use bevy_egui::egui::{self, RichText, Ui};

use super::faces;
use super::palette::{good, warn};
use super::title::Page;
use crate::game::{Game, Start};
use crate::mission::data::{Choice, StoryLine};
use crate::mission::progress::Progress;

/// Story lines, boxed to set them apart from the technical text. Leaves out those
/// that don't fit what the player decided.
pub(super) fn story(ui: &mut Ui, progress: &Progress, lines: &[StoryLine]) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        for (i, line) in lines.iter().filter(|l| progress.hears(l)).enumerate() {
            if i > 0 {
                ui.add_space(4.0);
            }
            match line.speaker.name() {
                Some(name) => faces::beside(ui, line.speaker, |ui| {
                    ui.colored_label(warn(), RichText::new(name).strong());
                    ui.label(&line.text);
                }),
                // Without a name above it, the text goes beside the middle of the picture.
                None => faces::beside(ui, line.speaker, |ui| {
                    let text = egui::WidgetText::from(RichText::new(&line.text).italics());
                    let text = text.into_galley(ui, None, ui.available_width(), egui::TextStyle::Body);
                    ui.add_space(((faces::SIZE - text.size().y) / 2.0).max(0.0));
                    ui.label(text);
                }),
            }
        }
    });
}

/// The question, or what the player answered. Returns the option clicked now.
pub(super) fn choice(ui: &mut Ui, progress: &Progress, choice: &Choice) -> Option<String> {
    let mut clicked = None;
    ui.add_space(6.0);
    match progress.chosen(choice) {
        Some(option) => {
            ui.horizontal_wrapped(|ui| {
                ui.weak("You decided:");
                ui.label(&option.label);
            });
            story(ui, progress, &option.reply);
        }
        None => {
            ui.label(RichText::new(&choice.question).strong());
            ui.horizontal_wrapped(|ui| {
                for option in &choice.options {
                    if ui.button(&option.label).clicked() {
                        clicked = Some(option.id.clone());
                    }
                }
            });
            ui.weak("It changes what people say later, not the missions.");
        }
    }
    clicked
}

pub(super) fn windows(ctx: &egui::Context, game: &mut Game) {
    story_window(ctx, game);
    act_window(ctx, game);
    ending_window(ctx, game);
}

/// Everything said so far. A mission's end is only here once it's done.
fn story_window(ctx: &egui::Context, game: &mut Game) {
    let mut open = game.show_story;
    let mut decided = None;
    let mut ending = false;
    egui::Window::new("The story so far").open(&mut open).default_size([520.0, 480.0]).show(ctx, |ui| {
        let current = game.active.as_ref().map(|a| a.state.id.as_str());
        let progress = &game.progress;
        let told = |id: &str| progress.completed.contains(id) || current == Some(id);
        let has_story = |m: &crate::mission::data::Mission| !m.intro.is_empty() || !m.outro.is_empty();
        let acts: Vec<_> =
            game.campaign.acts.iter().filter(|a| a.missions.iter().any(|m| told(&m.id) && has_story(m))).collect();
        let finished = progress.finished_acts(&game.campaign);
        if acts.is_empty() {
            ui.label("What people tell you in the missions is kept here.");
            return;
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (i, act) in acts.iter().enumerate() {
                let title = format!("Act {}: {}", act.number, act.title);
                let latest = i + 1 == acts.len();
                egui::CollapsingHeader::new(title).default_open(latest).show(ui, |ui| {
                    for m in act.missions.iter().filter(|m| told(&m.id) && has_story(m)) {
                        ui.strong(&m.title);
                        if !m.intro.is_empty() {
                            story(ui, progress, &m.intro);
                        }
                        if progress.completed.contains(&m.id) {
                            if !m.outro.is_empty() {
                                story(ui, progress, &m.outro);
                            }
                            if let Some(c) = &m.choice
                                && let Some(option) = choice(ui, progress, c)
                            {
                                decided = Some((c.id.clone(), option));
                            }
                        }
                        ui.add_space(8.0);
                    }
                    if finished.contains(&act.number) && !act.praise.is_empty() {
                        ui.strong(format!("Act {} complete", act.number));
                        story(ui, progress, &act.praise);
                        ui.add_space(8.0);
                    }
                });
            }
            if game.ended() && ui.button("How it ended").clicked() {
                ending = true;
            }
        });
    });
    game.show_story = open && !ending;
    game.show_ending |= ending;
    if let Some((choice, option)) = decided {
        game.decide(choice, option);
    }
}

/// Well done, from the people the player works for.
fn act_window(ctx: &egui::Context, game: &mut Game) {
    game.celebrate();
    let Some(act) = game.show_act.and_then(|n| game.campaign.acts.iter().find(|a| a.number == n)) else { return };
    let next = game.after_act(act.number).map(|(a, m)| (format!("On to Act {}: {}", a.number, a.title), m.id.clone()));
    let mut open = true;
    let (mut start, mut ending, mut missions, mut close) = (None, false, false, false);
    egui::Window::new(format!("Act {}: {}", act.number, act.title))
        .id(egui::Id::new("act-complete"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(6.0);
                let title = format!("Act {} complete", act.number);
                ui.label(RichText::new(title).size(30.0).strong().color(good()));
                let hints: u32 = act.missions.iter().filter_map(|m| game.progress.hints_used.get(&m.id)).sum();
                let hints = match hints {
                    0 => "without a single hint".to_string(),
                    1 => "with 1 hint".to_string(),
                    n => format!("with {n} hints"),
                };
                ui.weak(format!("All {} missions done, {hints}", act.missions.len()));
                ui.add_space(8.0);
            });
            story(ui, &game.progress, &act.praise);
            ui.add_space(6.0);
            ui.separator();
            ui.horizontal(|ui| {
                match &next {
                    Some((label, id)) => {
                        if ui.button(RichText::new(label).strong()).clicked() {
                            start = Some(Start::Mission(id.clone()));
                        }
                    }
                    None => ending = ui.button(RichText::new("How it ends").strong()).clicked(),
                }
                close = ui.button("Keep exploring").on_hover_text("Stay with this car").clicked();
                missions = ui.button("Mission list").clicked();
            });
        });
    if !open || close || ending || missions || start.is_some() {
        game.show_act = None;
    }
    game.show_ending |= ending;
    game.show_missions |= missions;
    if start.is_some() {
        game.pending = start;
    }
}

fn ending_window(ctx: &egui::Context, game: &mut Game) {
    if !game.show_ending {
        return;
    }
    let mut open = true;
    let mut close = false;
    egui::Window::new("The end")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(560.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let height = ctx.viewport_rect().height() * 0.7;
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.vertical_centered(|ui| ui.heading(RichText::new("HaCARs").size(28.0)));
                for act in &game.campaign.acts {
                    if !act.ending.is_empty() {
                        story(ui, &game.progress, &act.ending);
                    }
                }
                ui.add_space(8.0);
                let total = game.campaign.missions().count();
                let done = game.campaign.missions().filter(|(_, m)| game.progress.completed.contains(&m.id)).count();
                let hints: u32 = game.progress.hints_used.values().sum();
                let signals = game.progress.signals.len();
                if done == total {
                    ui.colored_label(good(), format!("All {total} missions done"));
                } else {
                    ui.label(format!("{done} of {total} missions done"));
                }
                ui.label(format!(
                    "{hints} hint{} used · {signals} signal{} in your database",
                    if hints == 1 { "" } else { "s" },
                    if signals == 1 { "" } else { "s" },
                ));
                ui.add_space(6.0);
                ui.label(
                    "The cars here are made up. The methods aren't: candump, cantools and SavvyCAN work on \
                     real buses the way they do here. Use them on a car you own, or with its owner's permission.",
                );
                ui.separator();
                ui.horizontal(|ui| {
                    if !game.online.on
                        && ui
                            .button(RichText::new("Sandbox").strong())
                            .on_hover_text("Three other makes are out there, different for every player")
                            .clicked()
                    {
                        game.pending = Some(Start::Title(Page::Sandbox));
                        close = true;
                    }
                    if ui.button("The story so far").clicked() {
                        game.show_story = true;
                        close = true;
                    }
                    if ui.button("Mission list").clicked() {
                        game.show_missions = true;
                        close = true;
                    }
                });
            });
        });
    game.show_ending = open && !close;
}
