//! Parts of the window that both modes use.

use std::{
    path::{Path, PathBuf},
    process::Command as Process,
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Align, Button, Color32, CursorIcon, Frame, Label, Layout, Margin, Painter, Pos2, Rect, Response,
    RichText, ScrollArea, Sense, Stroke, TextureHandle, Ui, Vec2, vec2,
};

use crate::{
    image_file::KINDS,
    settings::{Hold, Output},
};

// ----------------------------------------------------------------------- list

pub enum Status {
    Waiting,
    Saving,
    Saved(Vec<PathBuf>),
    /// The file can't be used at all.
    Unreadable(String),
    NotSaved(String),
}

impl Status {
    pub fn can_save(&self) -> bool {
        matches!(self, Self::Waiting | Self::NotSaved(_))
    }

    /// Puts a file that was already saved back in line.
    pub fn save_again(&mut self) {
        if matches!(self, Self::Saved(_)) {
            *self = Self::Waiting;
        }
    }
}

/// How far along a file is, from 0 to 1. Only the steps are known, so in between
/// the bar moves along by how long the step usually takes.
pub struct Progress {
    pub step: &'static str,
    from: f32,
    to: f32,
    seconds: f32,
    pub since: Instant,
}

impl Progress {
    pub fn new(step: &'static str, from: f32, to: f32, seconds: f32) -> Option<Self> {
        Some(Self { step, from, to, seconds, since: Instant::now() })
    }

    /// Slows down towards the end of the step, and never gets past it.
    pub fn part(&self) -> f32 {
        let time = self.since.elapsed().as_secs_f32() / self.seconds;
        self.from + (self.to - self.from) * (1.0 - (-1.8 * time).exp())
    }
}

/// A file in the list.
pub struct Row<'a> {
    pub path: &'a Path,
    pub status: &'a Status,
    pub progress: Option<&'a Progress>,
    pub chosen: bool,
    /// Opened and worked out.
    pub ready: bool,
}

/// Asks for images and PDFs.
pub fn choose_files(title: &str) -> Option<Vec<PathBuf>> {
    let kinds: Vec<&str> = KINDS.into_iter().chain(["pdf"]).collect();
    rfd::FileDialog::new().set_title(title).add_filter("Images and PDFs", &kinds).pick_files()
}

/// What was done with the list.
pub enum Picked {
    Select(PathBuf),
    Remove(PathBuf),
}

pub fn list<'a>(ui: &mut Ui, height: f32, rows: impl Iterator<Item = Row<'a>>) -> Option<Picked> {
    let mut picked = None;
    ScrollArea::vertical().max_height(height).auto_shrink([false, false]).show(ui, |ui| {
        for row in rows {
            let response = draw_row(ui, &row);
            if response.clicked() {
                picked = Some(Picked::Select(row.path.to_owned()));
            }
            response.context_menu(|ui| {
                if ui.button("Remove from the list").clicked() {
                    picked = Some(Picked::Remove(row.path.to_owned()));
                    ui.close();
                }
            });
        }
    });
    picked
}

fn draw_row(ui: &mut Ui, item: &Row) -> Response {
    let fill = if item.chosen { ui.visuals().faint_bg_color } else { Color32::TRANSPARENT };
    let frame = Frame::new().fill(fill).corner_radius(6).inner_margin(Margin::symmetric(10, 8));
    let row = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(Label::new(RichText::new(file_name(item.path)).strong()).truncate().selectable(false));
        // Leave room for the check mark.
        let room = vec2(ui.available_width() - 24.0, 0.0);
        let text = ui.allocate_ui(room, |ui| {
            match item.status {
                Status::Waiting | Status::Saving => {
                    let text = match item.progress {
                        Some(progress) => progress.step,
                        None if !item.ready => "Waiting to open",
                        None => "Ready to save",
                    };
                    ui.label(RichText::new(text).weak());
                }
                Status::Saved(made) => {
                    let names: Vec<String> = made.iter().map(|to| file_name(to)).collect();
                    let text = RichText::new(format!("Saved as {}", names.join(" and ")));
                    ui.add(Label::new(text.color(good_colour(ui))).wrap());
                }
                Status::Unreadable(why) | Status::NotSaved(why) => {
                    ui.colored_label(warning_colour(ui), why);
                }
            }
        });
        text.response.rect.center().y
    });
    let place = row.response.rect;
    let check = match item.status {
        Status::Saved(_) => Some(good_colour(ui)),
        Status::Waiting if item.ready => Some(ui.visuals().weak_text_color()),
        _ => None,
    };
    if let Some(progress) = item.progress {
        draw_bar(ui, place, progress.part());
    } else if let Some(colour) = check {
        draw_check(ui, egui::pos2(place.right() - 18.0, row.inner), colour);
    }
    let row = row.response.interact(Sense::click()).on_hover_text(item.path.display().to_string());
    row.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListItem, true, item.chosen, file_name(item.path)));
    row
}

/// The number of files, and the button to empty the list. Gives true when the
/// list should be emptied.
pub fn list_header(ui: &mut Ui, files: usize, clearing: &mut bool, saving: bool) -> bool {
    let count = match files {
        0 => "No files".to_string(),
        1 => "1 file".to_string(),
        n => format!("{n} files"),
    };
    let size = vec2(ui.available_width(), 30.0);
    let mut clear = false;
    ui.allocate_ui_with_layout(size, Layout::left_to_right(Align::Center), |ui| {
        let text = if *clearing { format!("Clear {count}?") } else { count };
        ui.label(RichText::new(text).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if files == 0 {
                return;
            }
            if !*clearing {
                let button = ui.add_enabled(!saving, Button::new("Clear files"));
                let button = button.on_hover_text("Empties this list. Nothing is deleted from your computer");
                *clearing = button.clicked();
                return;
            }
            if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) || saving {
                *clearing = false;
            }
            clear = ui.add(primary(ui, "Yes, clear")).clicked();
        });
    });
    clear
}

// --------------------------------------------------------------------- footer

/// Everything below the list.
pub struct Footer<'a> {
    pub saving: bool,
    /// Number of files that can be saved.
    pub waiting: usize,
    pub output: &'a mut Output,
    /// Whether vector artwork is saved as an image.
    pub as_image: Option<&'a mut bool>,
    /// The last file that was made.
    pub saved: Option<&'a Path>,
}

#[derive(Default)]
pub struct Pressed {
    pub save: bool,
    pub settings: bool,
    pub add: bool,
    pub paste: bool,
    /// Something about what to save was changed.
    pub changed: bool,
    /// What was saved before isn't all that is wanted now.
    pub again: bool,
}

/// For the buttons that paste.
pub const PASTE_HINT: &str = "A copied image, or files copied in a folder. Ctrl+V does the same";

const LINE: f32 = 34.0;
const GAP: f32 = 8.0;

impl Footer<'_> {
    pub fn height(&self) -> f32 {
        let lines = if self.as_image.is_some() { 4.0 } else { 3.0 };
        42.0 + lines * (LINE + GAP) + 12.0
    }

    pub fn show(mut self, ui: &mut Ui) -> Pressed {
        let mut pressed = Pressed::default();
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            let wide = ui.available_width();
            let line = |ui: &mut Ui, content: &mut dyn FnMut(&mut Ui)| {
                ui.allocate_ui_with_layout(vec2(wide, LINE), Layout::left_to_right(Align::Center), |ui| content(ui));
            };
            let text = match (self.saving, self.waiting) {
                (true, _) => "Saving…".to_string(),
                (_, 0 | 1) => "Save".to_string(),
                (_, n) => format!("Save all {n}"),
            };
            ui.spacing_mut().item_spacing.y = GAP;
            let wanted = self.output.bleed || self.output.mask;
            let button = primary(ui, &text).min_size(vec2(wide, 42.0));
            pressed.save = ui.add_enabled(!self.saving && wanted && self.waiting > 0, button).clicked();
            ui.add_space(4.0);

            let (before, output) = (*self.output, &mut *self.output);
            line(ui, &mut |ui| {
                let both = output.bleed && output.mask;
                ui.add_enabled(!self.saving && both, egui::Checkbox::new(&mut output.together, "Both in one file"))
                    .on_hover_text("One PDF with two layers: the artwork with bleed, and the mask path under it")
                    .on_disabled_hover_text("For when both the bleed file and the mask file are ticked");
            });
            line(ui, &mut |ui| {
                ui.add_enabled_ui(!self.saving, |ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    ui.checkbox(&mut output.bleed, "Bleed file");
                    ui.checkbox(&mut output.mask, "Mask file");
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    pressed.settings = ui.add_enabled(!self.saving, Button::new("Settings")).clicked();
                });
            });
            if let Some(as_image) = &mut self.as_image {
                let was = **as_image;
                let on = !self.saving && output.bleed;
                line(ui, &mut |ui| {
                    ui.label("Save as");
                    ui.add_enabled_ui(on, |ui| {
                        ui.spacing_mut().item_spacing.x = 14.0;
                        ui.radio_value(*as_image, false, "Vector").on_hover_text("Shapes, sharp at any size");
                        ui.radio_value(*as_image, true, "Image").on_hover_text("Pixels, 300 per inch");
                    });
                });
                pressed.changed |= was != **as_image;
                pressed.again |= was != **as_image;
            }
            pressed.changed |= before != *output;
            pressed.again |= output.bleed && !before.bleed
                || output.mask && !before.mask
                || output.one_file() != before.one_file();
            line(ui, &mut |ui| {
                pressed.add = ui.button("Add files").clicked();
                pressed.paste = ui.button("Paste").on_hover_text(PASTE_HINT).clicked();
                if let Some(to) = self.saved
                    && ui.button("Show in folder").clicked()
                {
                    show_in_folder(to);
                }
            });
        });
        pressed
    }
}

/// The field for the width of the bleed, in millimetres.
pub fn bleed_field(ui: &mut Ui, bleed: &mut f32, enabled: bool) -> Response {
    millimetres(ui, "Bleed", bleed, 0.1..=5.0, 0.02, enabled)
}

/// A name with a field for millimetres on the right.
pub fn millimetres(
    ui: &mut Ui,
    name: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    speed: f32,
    enabled: bool,
) -> Response {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let field = egui::DragValue::new(value)
                .range(range)
                .speed(speed)
                .fixed_decimals(1)
                .update_while_editing(false)
                .suffix(" mm");
            let response = ui.add_enabled(enabled, field);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::SpinButton, true, name));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.label(RichText::new(name).strong()));
            response
        })
        .inner
    })
    .inner
}

/// A message at the bottom of the window.
pub fn message(ui: &Ui, text: &str) {
    let place = egui::Area::new(egui::Id::unique("message")).order(egui::Order::Tooltip);
    place.anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -28.0)).interactable(false).show(ui.ctx(), |ui| {
        Frame::popup(ui.style()).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.add(Label::new(text).extend());
        });
    });
}

// --------------------------------------------------------------------- canvas

/// Where the preview is looking.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Sheet pixel in the middle.
    pub middle: Vec2,
    /// Screen pixels per sheet pixel, or nothing to fit the whole sheet.
    pub zoom: Option<f32>,
}

pub const WHOLE_SHEET: View = View { middle: Vec2::ZERO, zoom: None };

/// Width of two squares of the background pattern, in screen pixels.
const CHECKER: f32 = 20.0;
/// How far out to zoom, compared to fitting the whole sheet.
const FURTHEST: f32 = 0.2;
/// How much of the sheet always stays in view, in points.
const IN_VIEW: f32 = 60.0;

/// The part of the window that shows the sheet.
pub struct Canvas {
    space: Rect,
    pub response: Response,
}

/// Where the sheet is drawn.
#[derive(Clone, Copy)]
pub struct Spot {
    pub centre: Pos2,
    /// Sheet pixel that ends up there.
    pub middle: Vec2,
    pub zoom: f32,
}

impl Spot {
    /// The place in the window of a sheet pixel.
    pub fn in_window(&self, pixel: Vec2, scale: f32) -> Pos2 {
        self.centre + (pixel - self.middle) * self.zoom / scale
    }

    /// The sheet pixel at a place in the window.
    pub fn on_sheet(&self, place: Pos2, scale: f32) -> Vec2 {
        self.middle + (place - self.centre) * scale / self.zoom
    }
}

impl Canvas {
    pub fn new(ui: &mut Ui) -> Self {
        let (space, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        Self { space, response }
    }

    /// For when there is nothing to show.
    pub fn say(&self, ui: &Ui, text: &str) {
        let colour = ui.visuals().weak_text_color();
        let font = egui::FontId::proportional(16.0);
        ui.painter().text(self.space.center(), egui::Align2::CENTER_CENTER, text, font, colour);
    }

    pub fn held(&self, ui: &Ui, hold: Hold) -> bool {
        let ready = match hold {
            Hold::Key(_) => ui.memory(|m| m.focused().is_none()),
            Hold::Mouse(_) => self.response.is_pointer_button_down_on(),
        };
        ready && ui.input(|i| hold.is_held(i))
    }

    /// Moves the view with the mouse. Zooms in until a sheet pixel is this many
    /// screen pixels.
    pub fn look(&self, ui: &Ui, view: &mut View, sheet: Vec2, closest: f32) -> Spot {
        let (space, response) = (self.space, &self.response);
        let scale = ui.ctx().pixels_per_point();
        let screen = space.size() * scale;
        let fit = (screen.x / sheet.x).min(screen.y / sheet.y);
        let mut zoom = view.zoom.unwrap_or(fit);
        let mut middle = if view.zoom.is_some() { view.middle } else { sheet / 2.0 };

        if let Some(pointer) = response.hover_pos() {
            let (wheel, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let change = (wheel * 0.006).exp() * pinch;
            if change != 1.0 {
                // Keep the spot under the pointer where it is.
                let off = (pointer - space.center()) * scale;
                let spot = middle + off / zoom;
                zoom = (zoom * change).clamp(fit * FURTHEST, closest.max(fit));
                middle = spot - off / zoom;
                view.zoom = Some(zoom);
            }
        }
        if response.dragged() {
            middle -= response.drag_delta() * scale / zoom;
            view.zoom = Some(zoom);
            // Keep drawing without waiting for the next mouse message.
            ui.ctx().request_repaint_after(Duration::from_millis(4));
        }
        // The sheet can go past the edges, but never out of sight.
        let half = screen / zoom / 2.0;
        let keep = |v: f32, half: f32, size: f32| {
            let part = (IN_VIEW * scale / zoom).min(size).min(half);
            v.clamp(part - half, size + half - part)
        };
        middle = vec2(keep(middle.x, half.x, sheet.x), keep(middle.y, half.y, sheet.y));
        view.middle = middle;
        Spot { centre: space.center(), middle, zoom }
    }

    /// Something to press at the bottom of the picture.
    pub fn bar<R>(&self, ui: &Ui, show: impl FnOnce(&mut Ui) -> R) -> R {
        let area = egui::Area::new(egui::Id::unique("bar")).pivot(egui::Align2::CENTER_BOTTOM);
        let area = area.fixed_pos(self.space.center_bottom() - vec2(0.0, 16.0)).constrain_to(self.space);
        area.show(ui.ctx(), |ui| {
            let frame = Frame::popup(ui.style()).inner_margin(Margin::symmetric(14, 10));
            frame.show(ui, show).inner
        })
        .inner
    }

    /// Draws the pattern that shows which parts are empty. The painter only
    /// draws on the sheet.
    pub fn painter(&self, ui: &Ui, checkers: &mut Checkers, sheet: Vec2, spot: Spot) -> Painter {
        let scale = ui.ctx().pixels_per_point();
        let corner = spot.centre - spot.middle * spot.zoom / scale;
        let area = Rect::from_min_size(corner, sheet * spot.zoom / scale).intersect(self.space);
        let painter = ui.painter().with_clip_rect(area);
        // The pattern moves along with the sheet.
        let squares = Rect::from_min_size(
            ((area.min - corner) * scale / CHECKER).to_pos2(),
            area.size() * scale / CHECKER,
        );
        painter.image(checkers.texture(ui), area, squares, Color32::WHITE);
        painter
    }

    pub fn show_cursor(self, over: CursorIcon) {
        let cursor = if self.response.dragged() { CursorIcon::Grabbing } else { over };
        self.response.on_hover_cursor(cursor);
    }
}

/// The pattern behind the sheet, and whether it is the dark one.
#[derive(Default)]
pub struct Checkers(Option<(bool, TextureHandle)>);

impl Checkers {
    fn texture(&mut self, ui: &Ui) -> egui::TextureId {
        let dark = ui.visuals().dark_mode;
        if self.0.as_ref().is_none_or(|(d, _)| *d != dark) {
            let (a, b) = if dark { (92, 104) } else { (206, 222) };
            let pattern = egui::ColorImage::from_gray([2, 2], &[a, b, b, a]);
            let options =
                egui::TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..egui::TextureOptions::NEAREST };
            self.0 = Some((dark, ui.ctx().load_texture("checkers", pattern, options)));
        }
        self.0.as_ref().expect("made above").1.id()
    }
}

/// The buttons that put the view back, for the right end of a line.
pub fn view_buttons(ui: &mut Ui, view: &mut View, sheet: Option<Vec2>) {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.button("100%").clicked() {
            if view.zoom.is_none()
                && let Some(size) = sheet
            {
                view.middle = size / 2.0;
            }
            view.zoom = Some(1.0);
        }
        if ui.button("Fit").on_hover_text("Show the whole sheet").clicked() {
            *view = WHOLE_SHEET;
        }
    });
}

// ---------------------------------------------------------------------- small

pub fn hint(hold: Hold) -> String {
    match hold {
        Hold::Key(key) => format!("Or hold {}", key.name()),
        Hold::Mouse(_) => format!("Or hold the {} on the picture", hold.name().to_lowercase()),
    }
}

pub fn primary<'a>(ui: &Ui, text: &str) -> Button<'a> {
    let (fill, ink) = if ui.visuals().dark_mode {
        (Color32::from_gray(238), Color32::from_gray(18))
    } else {
        (Color32::from_gray(24), Color32::WHITE)
    };
    Button::new(RichText::new(text).strong().color(ink)).fill(fill)
}

/// A thin bar along the bottom of a row.
fn draw_bar(ui: &Ui, row: Rect, part: f32) {
    let line = Rect::from_min_max(
        egui::pos2(row.left() + 10.0, row.bottom() - 5.0),
        egui::pos2(row.right() - 10.0, row.bottom() - 2.0),
    );
    let mut done = line;
    done.set_width(line.width() * part);
    ui.painter().rect_filled(line, 1.5, ui.visuals().widgets.noninteractive.bg_stroke.color);
    ui.painter().rect_filled(done, 1.5, good_colour(ui));
    ui.ctx().request_repaint_after(Duration::from_millis(16));
}

fn draw_check(ui: &Ui, middle: Pos2, colour: Color32) {
    let points = [vec2(-5.5, 0.0), vec2(-1.5, 4.0), vec2(6.0, -4.5)].map(|off| middle + off);
    ui.painter().add(egui::Shape::line(points.to_vec(), Stroke::new(2.0, colour)));
}

pub fn warning_colour(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(255, 150, 120) } else { Color32::from_rgb(176, 48, 24) }
}

pub fn good_colour(ui: &Ui) -> Color32 {
    if ui.visuals().dark_mode { Color32::from_rgb(120, 210, 150) } else { Color32::from_rgb(22, 110, 62) }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn show_in_folder(file: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = Process::new("explorer").raw_arg(format!("/select,\"{}\"", file.display())).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_keeps_moving_but_waits_for_the_step() {
        let mut progress = Progress::new("", 0.2, 0.6, 1.0).unwrap();
        let mut last = progress.part();
        assert!((0.2..0.21).contains(&last));
        for _ in 0..4 {
            progress.since -= Duration::from_millis(500);
            assert!(progress.part() > last && progress.part() < 0.6);
            last = progress.part();
        }
    }
}
