//! A panel with the colours of the shapes in a PDF, to change one into another: a white
//! that was made yellow to be seen on screen, for one.

use std::path::Path;

use eframe::egui::{self, Color32, CursorIcon, Label, RichText, Sense, Stroke, StrokeKind, Ui, vec2};

use crate::{
    edit::{self, Edits},
    look::{self, bold},
    preview::screen,
    vector_mode::{from_screen, in_words},
};

/// How many are shown before Show all.
const TOP: usize = 10;

#[derive(Default)]
pub struct ColourPanel {
    pub open: bool,
    /// Every colour, not only the most used.
    all: bool,
    /// The colour that is being changed.
    picked: Option<[u8; 4]>,
    /// Changes that are made once the colour is let go.
    waiting: Option<(Vec<([u8; 4], [u8; 4])>, bool)>,
}

impl ColourPanel {
    /// Gives true when the file should be drawn again.
    pub fn show(&mut self, ui: &mut Ui, file: &Path) -> bool {
        ui.horizontal(|ui| {
            ui.label(bold("Colours", 14.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Close").clicked() {
                    self.open = false;
                }
            });
        });
        let Some(found) = edit::colours_of(file) else {
            ui.add(Label::new(RichText::new("This file has no shapes with colours to change").weak()).wrap());
            return false;
        };
        let edits = edit::of(file);
        let (mut recolour, mut white) = self.waiting.clone().unwrap_or_else(|| (edits.recolour.clone(), edits.white));
        let total: usize = found.all.iter().map(|(_, count)| count).sum::<usize>().max(1);
        let shown = if self.all { found.all.len() } else { found.all.len().min(TOP) };
        ui.label(RichText::new(format!("The {shown} most used of {}", found.all.len())).weak());
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let make = ui.add_enabled(!white, egui::Button::new("Make all white").small());
            let about = "Turns everything in this file white, also colour blends and pictures, for logos that should all be white";
            if make.on_hover_text(about).clicked() {
                (white, recolour) = (true, Vec::new());
            }
            if (white || !recolour.is_empty()) && ui.small_button("All as in the file").clicked() {
                (white, recolour) = (false, Vec::new());
            }
        });
        ui.add_space(6.0);
        let on_screen = |ink: [u8; 4]| {
            let [r, g, b] = if found.rgb { std::array::from_fn(|i| 255.0 - f32::from(ink[i])) } else { screen(ink) };
            Color32::from_rgb(r as u8, g as u8, b as u8)
        };
        let to_ink = |colour: Color32| match found.rgb {
            true => [255 - colour.r(), 255 - colour.g(), 255 - colour.b(), 0],
            false => from_screen([colour.r(), colour.g(), colour.b()]),
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (number, &(ink, count)) in found.all.iter().take(shown).enumerate() {
                let now = if white { Some(WHITE) } else { recolour.iter().find(|(from, _)| *from == ink).map(|(_, to)| *to) };
                let picked = self.picked == Some(ink);
                let row = ui.horizontal(|ui| {
                    swatch(ui, on_screen(ink));
                    if let Some(to) = now {
                        ui.label("→");
                        swatch(ui, on_screen(to));
                    }
                    ui.add(Label::new(RichText::new(in_words(now.unwrap_or(ink))).small()).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let share = count as f64 * 100.0 / total as f64;
                        let share = if share < 1.0 { "<1 %".to_string() } else { format!("{share:.0} %") };
                        ui.label(RichText::new(share).weak());
                    });
                });
                let row = ui.interact(row.response.rect, ui.scope_id().with(("colour", number)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                if picked {
                    ui.painter().rect_stroke(row.rect.expand(2.0), 3.0, Stroke::new(1.0, look::look(ui).accent), StrokeKind::Outside);
                }
                if row.on_hover_text("Click to change this colour").clicked() {
                    self.picked = if picked { None } else { Some(ink) };
                }
                if !picked {
                    continue;
                }
                // What it becomes.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let mut colour = on_screen(now.unwrap_or(ink));
                    let picker = egui::color_picker::color_edit_button_srgba(ui, &mut colour, egui::color_picker::Alpha::Opaque);
                    let mut new = picker.on_hover_text("Pick a colour").changed().then(|| to_ink(colour));
                    for (name, preset) in [("White", [0, 0, 0, 0]), ("Black", [0, 0, 0, 255])] {
                        let preset = if found.rgb && name == "Black" { [255, 255, 255, 0] } else { preset };
                        if ui.small_button(name).clicked() {
                            new = Some(preset);
                        }
                    }
                    if now.is_some() && ui.small_button("As in the file").clicked() {
                        recolour.retain(|(from, _)| *from != ink);
                    }
                    if new.is_some() && white {
                        // One of them changed again: the rest stay white.
                        (white, recolour) = (false, all_white(&found));
                    }
                    if let Some(new) = new {
                        recolour.retain(|(from, _)| *from != ink);
                        if new != ink {
                            recolour.push((ink, new));
                        }
                    }
                });
                ui.add_space(4.0);
            }
            if found.all.len() > TOP {
                let text = if self.all { format!("Show the {TOP} most used") } else { format!("Show all {}", found.all.len()) };
                if ui.small_button(text).clicked() {
                    self.all = !self.all;
                }
            }
            ui.add_space(8.0);
            let about = "Changes every shape in this colour. Pictures inside the file keep their colours, unless all is made white";
            ui.add(Label::new(RichText::new(about).small().weak()).wrap());
        });
        if recolour == edits.recolour && white == edits.white {
            self.waiting = None;
            return false;
        }
        // Not for every step of a colour that is being dragged.
        if ui.input(|i| i.pointer.any_down()) {
            self.waiting = Some((recolour, white));
            return false;
        }
        self.waiting = None;
        edit::set(file, Edits { recolour, white, ..edits })
    }
}

/// White, as ink: none of any ink, also in a file in RGB, whose numbers are kept turned around.
const WHITE: [u8; 4] = [0, 0, 0, 0];

/// The changes that turn every colour of the file white.
fn all_white(found: &edit::Colours) -> Vec<([u8; 4], [u8; 4])> {
    found.all.iter().map(|&(ink, _)| ink).filter(|&ink| ink != WHITE).map(|ink| (ink, WHITE)).collect()
}

fn swatch(ui: &mut Ui, colour: Color32) {
    let (place, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
    ui.painter().rect(place, 2.0, colour, Stroke::new(1.0, ui.visuals().weak_text_color()), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn make_all_white_turns_every_colour_but_white_white() {
        let found = edit::Colours { all: vec![([0, 0, 0, 255], 9), (WHITE, 4), ([0, 100, 100, 0], 2)], rgb: false };
        assert_eq!(all_white(&found), vec![([0, 0, 0, 255], WHITE), ([0, 100, 100, 0], WHITE)]);
        for (from, to) in all_white(&found) {
            assert_eq!(edit::recoloured(&all_white(&found), from.map(f32::from)), Some(to.map(f32::from)));
        }
    }
}
