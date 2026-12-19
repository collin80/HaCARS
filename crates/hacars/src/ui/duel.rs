//! Lockdown: the page where it starts, and what the mission card says about the duel.

use bevy_egui::egui::{self, RichText, Ui};
use hacars_world::duel::{Defence, DuelCommand, DuelInfo, Opponent, Outcome, Stage};
use hacars_world::link::Command;

use super::palette::{bad, good, warn};
use super::title::entry;
use crate::game::{Game, Start};

/// On the title screen.
pub(super) fn page(ui: &mut Ui, game: &mut Game) {
    ui.heading("Lockdown");
    ui.label(
        "Two teams, two cars. First you choose how to protect yours, on a budget. Then you get a copy of the other \
         team's car, and they get one of yours. Whoever breaks into more of the other's systems wins.",
    );
    ui.add_space(4.0);
    ui.label("The cars are Kestrel Lanners, as in Act 5. Every tool is there, and so are the hints.");
    ui.add_space(8.0);
    let team = ui.add_enabled_ui(game.online.on, |ui| entry(ui, "Play against another team")).inner;
    if team.on_hover_text("The next team on this server that wants to play").clicked() {
        game.pending = Some(Start::Lockdown(Opponent::Team));
    }
    if entry(ui, "Practise alone").on_hover_text("Attack a car that the game has protected somehow").clicked() {
        game.pending = Some(Start::Lockdown(Opponent::Practice));
    }
    if !game.online.on {
        ui.weak("To play against another team, both join the same server first, each under its own team name.");
    }
}

/// "Defend, 9:41 left", for the top bar.
pub(super) fn clock(duel: &DuelInfo) -> String {
    let stage = match duel.stage {
        Stage::Waiting => "waiting for another team",
        Stage::Defend => "defend",
        Stage::Attack => "attack",
        Stage::Over => "over",
    };
    match duel.left {
        Some(left) => format!("{stage}, {}:{:02} left", left / 60, left % 60),
        None => stage.into(),
    }
}

fn hex(key: &[u8; 16]) -> String {
    key.map(|b| format!("{b:02X}")).join(" ")
}

/// At the top of the mission card.
pub(super) fn panel(ui: &mut Ui, duel: &DuelInfo, game: &mut Game) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let them = duel.opponent.as_deref().unwrap_or("the other team");
        ui.horizontal_wrapped(|ui| {
            ui.strong(match duel.stage {
                Stage::Waiting => "No other team yet. You can prepare your car already.".into(),
                Stage::Defend => format!("Protect your car against {them}."),
                Stage::Attack => format!("This is a copy of {them}'s car. Break in."),
                Stage::Over => "It's over.".into(),
            });
            if duel.left.is_some() {
                ui.colored_label(warn(), clock(duel));
            }
        });
        if duel.opponent_left && duel.stage != Stage::Over {
            ui.colored_label(warn(), format!("{them} left. You can still finish."));
        }
        match duel.stage {
            Stage::Waiting | Stage::Defend => defences(ui, duel, game),
            Stage::Attack => {
                known_key(ui, duel);
                score(ui, duel, them);
            }
            Stage::Over => {
                result(ui, duel, them);
                score(ui, duel, them);
            }
        }
        ui.add_space(4.0);
        buttons(ui, duel, game);
    });
    ui.add_space(6.0);
}

fn defences(ui: &mut Ui, duel: &DuelInfo, game: &mut Game) {
    let spent: u32 = duel.ours.iter().map(|d| duel.prices[d]).sum();
    ui.label(format!("{} of {} left to spend:", duel.budget.saturating_sub(spent), duel.budget));
    for defence in Defence::ALL {
        let price = duel.prices[&defence];
        let mut on = duel.ours.contains(&defence);
        let affordable = on || spent + price <= duel.budget;
        let label = format!("{} ({price})", defence.label());
        if ui
            .add_enabled(affordable, egui::Checkbox::new(&mut on, label))
            .on_hover_text(defence.describe())
            .on_disabled_hover_text(format!("You can't afford it. {}", defence.describe()))
            .changed()
        {
            let mut chosen = duel.ours.clone();
            chosen.retain(|d| *d != defence);
            if on {
                chosen.push(defence);
            }
            game.requests.push(Command::Duel(DuelCommand::Protect(chosen)));
        }
    }
    if duel.ours.contains(&Defence::PatchedCluster) && !duel.ours.contains(&Defence::NewKey) {
        ui.colored_label(warn(), "They know your car's factory key, so the patch alone doesn't keep them out.");
    }
    ui.weak("The targets below are theirs. Try them on your own car first: each change brings you a fresh one.");
}

fn known_key(ui: &mut Ui, duel: &DuelInfo) {
    let Some(key) = duel.known_key.as_ref().map(hex) else { return };
    ui.horizontal_wrapped(|ui| {
        ui.label("Its network key at the factory:");
        ui.monospace(&key);
        if ui.small_button("Copy").clicked() {
            ui.ctx().copy_text(key);
        }
    });
}

fn score(ui: &mut Ui, duel: &DuelInfo, them: &str) {
    let of = duel.points.iter().sum::<u32>();
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(good(), format!("You: {} of {of} points.", duel.score(&duel.hit)));
        if duel.against == Opponent::Team {
            ui.label(format!("{them}: {}.", duel.score(&duel.hit_by_them)));
        }
    });
}

fn result(ui: &mut Ui, duel: &DuelInfo, them: &str) {
    if let Some(result) = duel.result {
        let (color, text) = match result {
            Outcome::Won => (good(), "You won!".into()),
            Outcome::Lost => (bad(), format!("{them} won.")),
            Outcome::Draw => (warn(), "A draw.".into()),
        };
        ui.colored_label(color, RichText::new(text).strong().size(18.0));
    }
    let list = |defences: &[Defence]| match defences {
        [] => "nothing".into(),
        _ => defences.iter().map(|d| d.label()).collect::<Vec<_>>().join(", "),
    };
    if let Some(theirs) = &duel.theirs {
        ui.label(format!("Their car had: {}.", list(theirs)));
    }
    if duel.against == Opponent::Team {
        ui.label(format!("Yours had: {}.", list(&duel.ours)));
    }
}

fn buttons(ui: &mut Ui, duel: &DuelInfo, game: &mut Game) {
    ui.horizontal_wrapped(|ui| {
        if duel.stage == Stage::Over {
            if ui.button("Play again").clicked() {
                game.pending = Some(Start::Lockdown(duel.against));
            }
            return;
        }
        let what = if duel.stage == Stage::Attack { "We're finished" } else { "We're ready" };
        let mut ready = duel.ready;
        if duel.stage != Stage::Waiting
            && ui.checkbox(&mut ready, what).on_hover_text("When both teams are, it goes on at once").changed()
        {
            game.requests.push(Command::Duel(DuelCommand::Ready(ready)));
        }
        if ui
            .button("Fresh car")
            .on_hover_text("The same car, as it was at first. What you've hit still counts")
            .clicked()
        {
            game.requests.push(Command::Duel(DuelCommand::FreshCar));
        }
        if duel.opponent_ready {
            ui.weak("The other team is ready.");
        }
    });
}
