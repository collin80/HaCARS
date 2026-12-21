//! The Python tab: an editor, and what the program says.

use std::sync::Arc;

use bevy_egui::egui::{
    self, Color32, FontId, Key, Modifiers, RichText, TextBuffer, TextEdit, TextFormat, Ui, text::LayoutJob,
};

use super::{DIM, NORMAL, bad, good, warn};
use crate::programs::{Line, Programs, folder};
use crate::sync::Latest;

const INDENT: &str = "    ";
const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
    "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

pub(super) fn python_view(ui: &mut Ui, latest: &Latest, programs: &mut Programs) {
    let run_key = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F5));
    ui.horizontal_wrapped(|ui| {
        let label = if programs.running() { "▶ Run again (F5)" } else { "▶ Run (F5)" };
        let run = ui.button(RichText::new(label).strong()).on_hover_text("On the bus you're looking at");
        if run.clicked() || run_key {
            programs.run(latest);
        }
        if ui.add_enabled(programs.running(), egui::Button::new("⏹ Stop")).clicked() {
            programs.stop();
        }
        match programs.place() {
            None => ui.weak("not running"),
            Some(_) if latest.control.paused => ui.colored_label(warn(), "waiting: the game is paused"),
            Some(place) if Some(place) != latest.viewed() => {
                ui.colored_label(good(), "running").on_hover_text("On another bus than the one you're looking at");
                ui.weak("on another bus")
            }
            Some(_) => ui.colored_label(good(), "running"),
        };
        ui.separator();
        ui.menu_button("Open", |ui| {
            if ui.button("What this one began with").clicked() {
                programs.start_over();
                ui.close();
            }
            let others = programs.others();
            if !others.is_empty() {
                ui.separator();
                ui.weak("A copy of an earlier one:");
            }
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for name in others {
                    if ui.button(&name).clicked() {
                        if let Some(text) = programs.read(&name) {
                            programs.replace(text);
                        }
                        ui.close();
                    }
                }
            });
        });
        if programs.previous.is_some() {
            let back = ui.button("Undo open").on_hover_text("Bring back what was in the editor before");
            if back.clicked()
                && let Some(text) = programs.previous.take()
            {
                programs.text = text;
            }
        }
        let place = folder().map_or_else(String::new, |f| format!("It's kept in {}", f.display()));
        ui.weak(format!("{}.py", programs.name)).on_hover_text(place);
    });

    let height = ui.available_height();
    let editor = (height * 0.62).max(80.0);
    egui::ScrollArea::both().id_salt("program").max_height(editor).min_scrolled_height(editor).auto_shrink(false).show(
        ui,
        |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let count = programs.text.split('\n').count();
                let numbers: Vec<String> = (1..=count).map(|n| format!("{n:>3}")).collect();
                let numbers = RichText::new(numbers.join("\n")).font(font(ui)).color(DIM);
                ui.vertical(|ui| {
                    ui.add_space(2.0); // the margin of the editor
                    ui.add(egui::Label::new(numbers).selectable(false).extend());
                });
                code_editor(ui, &mut programs.text);
            });
        },
    );
    ui.separator();
    ui.horizontal(|ui| {
        ui.label("Output");
        if ui.small_button("Clear").clicked() {
            programs.clear();
        }
        if ui.small_button("Copy").clicked() {
            let lines: Vec<&str> = programs.output.iter().map(|(_, l)| l.as_str()).collect();
            ui.ctx().copy_text(lines.join("\n"));
        }
    });
    let row = ui.text_style_height(&egui::TextStyle::Monospace);
    let area = egui::ScrollArea::both().id_salt("output").auto_shrink(false).stick_to_bottom(true);
    area.show_rows(ui, row, programs.output.len(), |ui, range| {
        for (kind, line) in programs.output.range(range) {
            let colour = match kind {
                Line::Printed => NORMAL,
                Line::Problem => bad(),
                Line::Note => DIM,
            };
            ui.add(egui::Label::new(RichText::new(line).monospace().color(colour)).extend());
        }
    });
}

fn font(ui: &Ui) -> FontId {
    egui::TextStyle::Monospace.resolve(ui.style())
}

fn code_editor(ui: &mut Ui, text: &mut String) {
    let id = ui.id().with("code");
    if ui.memory(|m| m.has_focus(id)) {
        let cursor = TextEdit::load_state(ui.ctx(), id).and_then(|s| s.cursor.char_range());
        let at = cursor.map_or(0, |c| c.primary.index.into());
        let selected = cursor.is_some_and(|c| !c.is_empty());
        ui.input_mut(|i| python_keys(i, text, at, selected));
    }
    let font = font(ui);
    let mut layouter = |ui: &Ui, text: &dyn TextBuffer, _wrap: f32| -> Arc<egui::Galley> {
        let job = highlight(text.as_str(), &font);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let room = ui.available_size();
    ui.add(
        TextEdit::multiline(text)
            .id(id)
            .code_editor()
            .desired_width(f32::INFINITY)
            .min_size(room)
            .layouter(&mut layouter),
    );
}

/// Python cares about indentation: Tab makes spaces, Enter goes on where the line began (one
/// step further after a colon), and Backspace takes a whole step back.
fn python_keys(input: &mut egui::InputState, text: &str, at: usize, selected: bool) {
    let before: String = text.chars().take(at).collect();
    let line = before.rsplit('\n').next().unwrap_or_default();
    let indent: String = line.chars().take_while(|&c| c == ' ').collect();
    if input.consume_key(Modifiers::NONE, Key::Tab) {
        let step = INDENT.len() - line.chars().count() % INDENT.len();
        input.events.push(egui::Event::Text(" ".repeat(step)));
    }
    let deeper = line.trim_end().ends_with(':');
    if (deeper || !indent.is_empty()) && input.consume_key(Modifiers::NONE, Key::Enter) {
        let more = if deeper { INDENT } else { "" };
        input.events.push(egui::Event::Text(format!("\n{indent}{more}")));
    }
    let blank = !line.is_empty() && indent.len() == line.len();
    if blank && !selected && line.len().is_multiple_of(INDENT.len()) {
        let press = |e: &&egui::Event| matches!(e, egui::Event::Key { key: Key::Backspace, pressed: true, modifiers, .. } if modifiers.is_none());
        if let Some(event) = input.events.iter().find(press).cloned() {
            input.events.extend(std::iter::repeat_n(event, INDENT.len() - 1));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Token {
    Plain,
    Keyword,
    Text,
    Number,
    Comment,
}

/// Cuts a program into pieces by what they are. Good enough for colours.
fn tokens(source: &str) -> Vec<(Token, &str)> {
    let mut found = Vec::new();
    let mut rest = source;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    while let Some(first) = rest.chars().next() {
        let (kind, len) = match first {
            '#' => (Token::Comment, rest.find('\n').unwrap_or(rest.len())),
            '"' | '\'' => (Token::Text, string_length(rest, first)),
            c if c.is_ascii_digit() => (Token::Number, rest.find(|c: char| !word(c) && c != '.').unwrap_or(rest.len())),
            c if word(c) => {
                let len = rest.find(|c| !word(c)).unwrap_or(rest.len());
                let quote = rest[len..].chars().next().filter(|c| matches!(c, '"' | '\''));
                match quote {
                    // f"...", rb'...'
                    Some(q) if len <= 2 && rest[..len].chars().all(|c| "rRbBfFuU".contains(c)) => {
                        (Token::Text, len + string_length(&rest[len..], q))
                    }
                    _ if KEYWORDS.contains(&&rest[..len]) => (Token::Keyword, len),
                    _ => (Token::Plain, len),
                }
            }
            c => {
                let special = |c: char| word(c) || matches!(c, '#' | '"' | '\'');
                (Token::Plain, rest.find(special).unwrap_or(rest.len()).max(c.len_utf8()))
            }
        };
        found.push((kind, &rest[..len]));
        rest = &rest[len..];
    }
    found
}

/// How long the string is that `s` begins with, quotes included.
fn string_length(s: &str, quote: char) -> usize {
    let triple = quote.to_string().repeat(3);
    let (open, close) = if s.starts_with(&triple) { (3, triple.as_str()) } else { (1, &triple[..1]) };
    let mut escaped = false;
    for (i, c) in s.char_indices().skip(open) {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if s[i..].starts_with(close) {
            return i + close.len();
        } else if c == '\n' && open == 1 {
            return i;
        }
    }
    s.len()
}

fn highlight(source: &str, font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (kind, text) in tokens(source) {
        let colour = match kind {
            Token::Plain => NORMAL,
            Token::Keyword => Color32::from_rgb(110, 170, 245),
            Token::Text => Color32::from_rgb(225, 165, 110),
            Token::Number => Color32::from_rgb(170, 210, 150),
            Token::Comment => DIM,
        };
        job.append(text, 0.0, TextFormat::simple(font.clone(), colour));
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        let of = |source, kind| {
            let all = tokens(source);
            assert_eq!(all.iter().map(|t| t.1).collect::<String>(), source, "nothing gets lost");
            all.into_iter().filter(|t| t.0 == kind).map(|t| t.1).collect::<Vec<_>>()
        };
        let line = "for x in range(0x1F):  # don't \"stop\"\n    print(f\"{x:03X}\", 'a\\'b', format)";
        assert_eq!(of(line, Token::Keyword), ["for", "in"]);
        assert_eq!(of(line, Token::Number), ["0x1F"]);
        assert_eq!(of(line, Token::Comment), ["# don't \"stop\""]);
        assert_eq!(of(line, Token::Text), ["f\"{x:03X}\"", "'a\\'b'"]);
        assert_eq!(of("x = '''a\n'b' #''' + 1", Token::Text), ["'''a\n'b' #'''"]);
        // Half-written, and not ASCII.
        assert_eq!(of("s = 'é\nif ü: \"", Token::Text), ["'é", "\""]);
        assert_eq!(of("\"\"\"", Token::Text), ["\"\"\""]);
        assert_eq!(of("'\\", Token::Text), ["'\\"]);
    }

    /// Types `key` at the end of `text` and returns what's put in instead.
    fn typed(text: &str, key: Key) -> Vec<egui::Event> {
        let mut input = egui::InputState::default();
        input.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        python_keys(&mut input, text, text.chars().count(), false);
        input.events
    }

    #[test]
    fn indentation_follows() {
        let text = |t: &str| vec![egui::Event::Text(t.into())];
        assert_eq!(typed("while True:", Key::Enter), text("\n    "));
        assert_eq!(typed("é\n    x = 1", Key::Enter), text("\n    "));
        assert_eq!(typed("    if x:", Key::Enter), text("\n        "));
        assert_eq!(typed("", Key::Tab), text("    "));
        assert_eq!(typed("a\n  ", Key::Tab), text("  "));
        assert_eq!(typed("a\n        ", Key::Backspace).len(), 4);
        assert_eq!(typed("a\n    x", Key::Backspace).len(), 1);
        assert_eq!(typed("x = 1", Key::Enter).len(), 1, "egui does it by itself");
    }
}
