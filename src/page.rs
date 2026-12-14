//! The settings page.

use std::path::Path;

use eframe::egui::{
    Align, Button, Event, Key, Label, Layout, PointerButton, Rect, RichText, ScrollArea, TextEdit, Ui, UiBuilder, vec2,
};

use crate::settings::{Behind, Hold, Settings, fits_in_name};

const WIDTH: f32 = 620.0;

/// What the page remembers while it is open.
pub struct Page {
    /// The settings when it was opened.
    pub before: Settings,
    /// The setting that is waiting for a key.
    waiting: Option<Action>,
    /// The last frame that was waiting. A frame can be drawn twice, and Escape
    /// must not also close the page the second time.
    waited: Option<u64>,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Original,
    Path,
    Clean,
    Smooth,
    Auto,
}

impl Action {
    const ALL: [Self; 5] = [Self::Original, Self::Path, Self::Clean, Self::Smooth, Self::Auto];

    fn name(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Path => "Mask path",
            Self::Clean => "Clean edge",
            Self::Smooth => "Smooth bleed",
            Self::Auto => "Auto fix",
        }
    }

    fn key(self, settings: &mut Settings) -> &mut Hold {
        match self {
            Self::Original => &mut settings.original,
            Self::Path => &mut settings.path,
            Self::Clean => &mut settings.clean,
            Self::Smooth => &mut settings.smooth,
            Self::Auto => &mut settings.auto,
        }
    }
}

impl Page {
    pub fn new(before: Settings) -> Self {
        Self { before, waiting: None, waited: None }
    }

    /// Shows the page and changes the settings. Gives true when it should close.
    pub fn show(&mut self, ui: &mut Ui, settings: &mut Settings, artwork: &Path, problem: Option<&str>) -> bool {
        // A column in the middle of the window.
        let space = ui.available_rect_before_wrap();
        let width = space.width().min(WIDTH);
        let column = Rect::from_center_size(space.center(), vec2(width, space.height()));
        ui.scope_builder(UiBuilder::new().max_rect(column), |ui| self.column(ui, settings, artwork, problem)).inner
    }

    fn column(&mut self, ui: &mut Ui, settings: &mut Settings, artwork: &Path, problem: Option<&str>) -> bool {
        let frame = ui.ctx().cumulative_frame_nr();
        if self.waiting.is_some() {
            self.waited = Some(frame);
        }
        self.take_key(ui, settings);
        let mut close = self.waited != Some(frame) && ui.input(|i| i.key_pressed(Key::Escape));

        ui.horizontal(|ui| {
            ui.label(crate::look::bold("Settings", 22.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close |= ui.add(crate::parts::primary(ui, "Done")).clicked();
            });
        });
        if let Some(problem) = problem {
            ui.colored_label(crate::parts::warning_colour(ui), problem);
        }
        ui.add_space(10.0);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.folder(ui, settings);
            self.names(ui, settings, artwork);
            self.keys(ui, settings);
            heading(ui, "Behind the mask path");
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                for (behind, name) in Behind::ALL {
                    ui.radio_value(&mut settings.behind_path, behind, name);
                }
            });
        });
        close
    }

    fn folder(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let saving = &mut settings.saving;
        heading(ui, "Where files are saved");
        if ui.radio(saving.folder.is_none(), "Next to the artwork").clicked() {
            saving.folder = None;
        }
        if saving.folder.is_none() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                let pasted = format!("Pasted images: {}", crate::paste::folder_for_results().display());
                ui.add(Label::new(RichText::new(pasted).weak()).truncate());
            });
        }
        let mut choose = ui.radio(saving.folder.is_some(), "Always in this folder").clicked() && saving.folder.is_none();
        if let Some(folder) = &saving.folder {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                // The button keeps its place when the path is long.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    choose |= ui.button("Change").clicked();
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        ui.add(Label::new(RichText::new(folder.display().to_string()).weak()).truncate());
                    });
                });
            });
        }
        if choose {
            let mut dialog = rfd::FileDialog::new().set_title("Folder for finished files");
            if let Some(folder) = &saving.folder {
                dialog = dialog.set_directory(folder);
            }
            if let Some(folder) = dialog.pick_folder() {
                saving.folder = Some(folder);
            }
        }
        ui.add_space(8.0);
        ui.radio_value(&mut saving.grouped, false, "All files together");
        ui.radio_value(&mut saving.grouped, true, "A folder for each artwork, with its files inside");
    }

    fn names(&mut self, ui: &mut Ui, settings: &mut Settings, artwork: &Path) {
        let saving = &mut settings.saving;
        heading(ui, "What is added to the name");
        for (text, ending) in [
            ("Bleed file", &mut saving.bleed_ending),
            ("Mask file", &mut saving.mask_ending),
            ("Both in one file", &mut saving.together_ending),
        ] {
            row(ui, text, |ui| {
                let label = ui.label(text).id;
                let field = TextEdit::singleline(ending).char_limit(60).hint_text("Nothing");
                if ui.add_sized([236.0, 32.0], field.margin(vec2(10.0, 7.0))).labelled_by(label).changed() {
                    ending.retain(fits_in_name);
                }
            });
        }
        ui.add_space(6.0);
        let example = RichText::new(format!("{} is saved as:", crate::parts::file_name(artwork))).weak();
        ui.add(Label::new(example).wrap());
        let [bleed, mask, together] = [&saving.bleed_ending, &saving.mask_ending, &saving.together_ending]
            .map(|ending| saving.place(artwork, ending, 1));
        for path in [&bleed, &mask] {
            ui.add(Label::new(path.display().to_string()).wrap());
        }
        ui.add(Label::new(format!("{}, when it's one file", together.display())).wrap());
        if bleed.as_os_str().eq_ignore_ascii_case(mask.as_os_str()) {
            let text = "Both files have the same name, so the mask gets a number after it.";
            ui.colored_label(crate::parts::warning_colour(ui), text);
        }
        ui.label(RichText::new("If the name is taken by a file this app didn't make, a number is added.").weak());
    }

    fn keys(&mut self, ui: &mut Ui, settings: &mut Settings) {
        heading(ui, "Hold to show");
        for action in Action::ALL {
            if action == Action::Clean {
                heading(ui, "Press on a logo to turn on or off");
            }
            let (text, hold) = (action.name(), *action.key(settings));
            row(ui, text, |ui| {
                ui.label(text);
                let waiting = self.waiting == Some(action);
                let name = if waiting { "Press a key or mouse button" } else { hold.name() };
                let button = Button::new(name).min_size(vec2(236.0, 32.0)).selected(waiting);
                let button = ui.add(button).on_hover_text("Click to change");
                button.widget_info(|| {
                    eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Button, true, format!("{text}: {name}"))
                });
                if button.clicked() {
                    self.waiting = Some(action);
                }
            });
        }
        ui.add_space(6.0);
        ui.label(RichText::new("After the first two, the mouse wheel moves the slider.").weak());
        let mut standard = Settings::default();
        let changed = Action::ALL.iter().any(|action| action.key(settings) != action.key(&mut standard));
        if changed && ui.button("Use the standard keys").clicked() {
            for action in Action::ALL {
                *action.key(settings) = *action.key(&mut standard);
            }
        }
    }

    /// Gives the waiting setting the key that is pressed. Escape and the left
    /// mouse button cancel.
    fn take_key(&mut self, ui: &Ui, settings: &mut Settings) {
        let Some(action) = self.waiting else { return };
        let pressed = ui.input_mut(|input| {
            let at = input.events.iter().position(|event| {
                matches!(
                    event,
                    Event::Key { pressed: true, repeat: false, .. } | Event::PointerButton { pressed: true, .. }
                )
            })?;
            Some(match input.events.remove(at) {
                Event::Key { key: Key::Escape, .. } => None,
                Event::PointerButton { button: PointerButton::Primary, .. } => None,
                Event::Key { key, .. } => Some(Hold::Key(key)),
                Event::PointerButton { button, .. } => Some(Hold::Mouse(button)),
                _ => None,
            })
        });
        let Some(pressed) = pressed else { return };
        self.waiting = None;
        if let Some(new) = pressed {
            // A key can only do one thing, so they trade places.
            let old = std::mem::replace(action.key(settings), new);
            for other in Action::ALL {
                if other != action && *other.key(settings) == new {
                    *other.key(settings) = old;
                }
            }
        }
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), eframe::egui::Sense::hover());
    ui.painter().rect_filled(line, 0.0, crate::look::look(ui).line);
    ui.add_space(8.0);
    ui.label(crate::look::bold(text, 14.5));
    ui.add_space(2.0);
}

/// A line with room for a name on the left.
fn row(ui: &mut Ui, id: &str, content: impl FnOnce(&mut Ui)) {
    eframe::egui::Grid::new(id).min_col_width(130.0).min_row_height(36.0).show(ui, content);
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, Modifiers, Pos2, RawInput};

    #[test]
    fn a_pressed_key_becomes_the_setting() {
        let ctx = Context::default();
        let mut settings = Settings::default();
        let mut page = Page::new(settings.clone());
        let mut press = |settings: &mut Settings, action, event| {
            page.waiting = Some(action);
            let input = RawInput { events: vec![event], focused: true, ..Default::default() };
            let mut closed = false;
            let _ = ctx.run_ui(input, |ui| closed |= page.show(ui, settings, Path::new("cat.pdf"), None));
            assert!(page.waiting.is_none() && !closed);
            // Let go of everything again.
            let input = RawInput { focused: false, events: vec![Event::WindowFocused(false)], ..Default::default() };
            let _ = ctx.run_ui(input, |_| ());
        };
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let click = |button| Event::PointerButton {
            pos: Pos2::new(5.0, 5.0),
            button,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        press(&mut settings, Action::Original, key(Key::Q));
        assert_eq!(settings.original, Hold::Key(Key::Q));
        press(&mut settings, Action::Path, click(PointerButton::Middle));
        assert_eq!(settings.path, Hold::Mouse(PointerButton::Middle));
        // Escape and the left button leave it as it was.
        press(&mut settings, Action::Path, key(Key::Escape));
        press(&mut settings, Action::Path, click(PointerButton::Primary));
        assert_eq!(settings.path, Hold::Mouse(PointerButton::Middle));
        // A key that is already used trades places.
        press(&mut settings, Action::Path, key(Key::Q));
        assert_eq!(settings.path, Hold::Key(Key::Q));
        assert_eq!(settings.original, Hold::Mouse(PointerButton::Middle));
        press(&mut settings, Action::Smooth, key(Key::Q));
        assert_eq!([settings.smooth, settings.path], [Hold::Key(Key::Q), Hold::Key(Key::S)]);
        assert_eq!(settings.clean, Hold::Key(Key::C));
    }
}
