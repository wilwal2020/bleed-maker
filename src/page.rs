//! The settings page.

use std::path::Path;

use eframe::egui::{
    Align, Button, DragValue, Event, Role, WidgetInfo, Grid, Key, Label, Layout, PointerButton, Popup, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, TextEdit, TextStyle, Ui, UiBuilder, vec2,
};

use crate::{
    look::{self, bold, look},
    picker::colour_button,
    settings::{Behind, Hold, MOST_SIZES, NewLogos, Settings, fits_in_name},
    single::{LARGEST, SMALLEST, WIDEST},
    theme::{self, Chosen, LONGEST_NAME, Own, PARTS, READY},
};

const WIDTH: f32 = 620.0;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    General,
    Single,
    Colours,
}

/// What the page remembers while it is open.
pub struct Page {
    tab: Tab,
    /// The settings when it was opened.
    pub before: Settings,
    /// The setting that is waiting for a key.
    waiting: Option<Action>,
    /// The last frame that was waiting. A frame can be drawn twice, and Escape
    /// must not also close the page the second time.
    waited: Option<u64>,
    /// Changed since they were last saved.
    pub unsaved: bool,
    /// What is being typed for a colour of a theme.
    typed: Option<(usize, String)>,
    /// The version number was clicked, to see what is new.
    /// Whether to ask if the theme should really go.
    deleting: bool,
    /// For how many frames to scroll to the colours of a theme that was just chosen.
    /// Their size is only known after the first.
    scroll: u8,
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    Original,
    Path,
    Clean,
    Skip,
    Smooth,
    Auto,
    Before,
}

impl Action {
    const ALL: [Self; 7] =
        [Self::Original, Self::Path, Self::Before, Self::Clean, Self::Skip, Self::Smooth, Self::Auto];

    fn name(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Path => "Mask path",
            Self::Clean => "Clean edge",
            Self::Skip => "Skip edge",
            Self::Smooth => "Smooth bleed",
            Self::Auto => "Auto fix",
            Self::Before => "Logo without any fix",
        }
    }

    fn key(self, settings: &mut Settings) -> &mut Hold {
        match self {
            Self::Original => &mut settings.original,
            Self::Path => &mut settings.path,
            Self::Clean => &mut settings.clean,
            Self::Skip => &mut settings.skip,
            Self::Smooth => &mut settings.smooth,
            Self::Auto => &mut settings.auto,
            Self::Before => &mut settings.before,
        }
    }
}

impl Page {
    pub fn new(before: Settings) -> Self {
        Self {
            tab: Tab::General,
            before,
            waiting: None,
            waited: None,
            unsaved: false,
            typed: None,
            deleting: false,
            scroll: 0,
        }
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
        if self.waiting.is_some() || Popup::is_any_open(ui.ctx()) {
            self.waited = Some(frame);
        }
        self.take_key(ui, settings);
        let mut close = self.waited != Some(frame) && ui.input(|i| i.key_pressed(Key::Escape));

        ui.horizontal(|ui| {
            ui.label(bold("Settings", 22.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close |= ui.add(crate::parts::primary(ui, "Done")).clicked();
                ui.add_space(12.0);
                ui.label(RichText::new(concat!("Bleed Maker ", env!("CARGO_PKG_VERSION"))).weak());
            });
        });
        if let Some(problem) = problem {
            ui.colored_label(crate::parts::warning_colour(ui), problem);
        }
        ui.add_space(4.0);
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 36.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            for (tab, name) in [(Tab::General, "General"), (Tab::Single, "Single logo"), (Tab::Colours, "Colours")] {
                if look::tab(ui, name, self.tab == tab).clicked() {
                    // A key that is waited for could not be seen on the other one.
                    (self.tab, self.waiting) = (tab, None);
                }
            }
        });
        ui.spacing_mut().item_spacing.y = 0.0;
        line(ui);
        ui.spacing_mut().item_spacing.y = 6.0;
        let area = ScrollArea::vertical().id_salt(self.tab as u8).auto_shrink([false, false]);
        area.show(ui, |ui| {
            ui.add_space(12.0);
            match self.tab {
                Tab::Colours => return self.themes(ui, settings),
                Tab::Single => return new_logos(ui, &mut settings.new_logos),
                Tab::General => {}
            }
            self.folder(ui, settings);
            self.names(ui, settings, artwork);
            heading(ui, "Colours of RGB artwork");
            for (keep, name) in [(false, "Change to CMYK"), (true, "Keep as RGB")] {
                ui.radio_value(&mut settings.saving.keep_rgb, keep, name);
            }
            let about = "For images and PDFs that you add bleed to. Artwork that is CMYK always stays CMYK.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
            heading(ui, "Pantone colours");
            look::tick(ui, &mut settings.saving.pms_100_white, "PMS 100 is white");
            let about = "Pantone and other spot colours become CMYK. With this, the pale yellow PMS 100 becomes white instead, as customers often use it for white.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
            line_up(ui, settings);
            heading(ui, "Bad bleed list");
            look::tick(ui, &mut settings.bad.follow, "Keep the buttons and sliders in view");
            let about = "They move along while a part of the logo is on the screen, so that you don't have to scroll to them.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
            self.keys(ui, settings);
            heading(ui, "Files that are removed");
            look::tick(ui, &mut settings.remember_removed, "Remember what was done to them");
            let about = "When a file you removed from the list is added again, it keeps its crop, background, colours \
                         and groups. When this is off, it starts afresh.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
            heading(ui, "Updates");
            look::tick(ui, &mut settings.look_for_updates, "Look for a new version when Bleed Maker starts");
            let about = "Asks GitHub which version is the newest. If there is a newer one, a button at the top \
                         downloads it. Nothing about you or your files is sent.";
            ui.add(Label::new(RichText::new(about).weak()).wrap());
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

    fn themes(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let before = settings.theme;
        let ready = (0..READY.len()).map(Chosen::Ready);
        theme_cards(ui, &std::iter::once(Chosen::Windows).chain(ready).collect::<Vec<_>>(), settings);
        ui.add_space(4.0);
        ui.label(bold("Your own themes", 13.5));
        ui.add_space(6.0);
        theme_cards(ui, &(0..settings.own_themes.len()).map(Chosen::Own).collect::<Vec<_>>(), settings);
        let about = format!("Starts as a copy of {}", settings.theme.name(&settings.own_themes));
        if ui.button("New theme").on_hover_text(about).clicked() {
            let is_free = |name: &String| settings.own_themes.iter().all(|own| own.name != *name);
            let mut names = (1..).map(|n| if n == 1 { "My theme".into() } else { format!("My theme {n}") });
            let name = names.find(is_free).unwrap_or_default();
            settings.own_themes.push(Own::from_look(name, &look(ui)));
            settings.theme = Chosen::Own(settings.own_themes.len() - 1);
        }
        if settings.theme != before {
            (self.typed, self.deleting) = (None, false);
            if matches!(settings.theme, Chosen::Own(_)) {
                self.scroll = 3;
            }
            ui.ctx().request_repaint();
        }
        if let Chosen::Own(at) = settings.theme
            && at < settings.own_themes.len()
        {
            ui.add_space(8.0);
            self.change_theme(ui, settings, at);
        }
    }

    /// The name and the colours of a theme someone made.
    fn change_theme(&mut self, ui: &mut Ui, settings: &mut Settings, at: usize) {
        let own = &mut settings.own_themes[at];
        let before = own.clone();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(336.0);
                Grid::new("own theme").min_col_width(116.0).min_row_height(34.0).show(ui, |ui| {
                    let label = ui.label("Name").id;
                    let field = TextEdit::singleline(&mut own.name).char_limit(LONGEST_NAME).margin(vec2(10.0, 6.0));
                    ui.add_sized([196.0, 30.0], field).labelled_by(label);
                    ui.end_row();
                    for (part, (name, about)) in PARTS.iter().enumerate() {
                        ui.label(*name).on_hover_text(*about);
                        ui.horizontal(|ui| {
                            let colour = &mut own.colours[part];
                            colour_button(ui, vec2(94.0, 28.0), colour, name).on_hover_text(*about);
                            self.type_colour(ui, part, colour);
                        });
                        ui.end_row();
                    }
                });
            });
            ui.vertical(|ui| {
                let (place, _) = ui.allocate_exact_size(vec2(272.0, 163.0), Sense::hover());
                theme::sample(&ui.painter().with_clip_rect(place.intersect(ui.clip_rect())), place, &own.look());
                ui.painter().rect_stroke(place, 0.0, Stroke::new(1.0, look(ui).edge), StrokeKind::Outside);
                if let Some(problem) = own.problem() {
                    ui.add_space(6.0);
                    ui.colored_label(crate::parts::warning_colour(ui), problem);
                }
            });
        });
        own.name.retain(|c| !c.is_control());
        if *own != before {
            ui.ctx().request_repaint();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if !self.deleting {
                self.deleting = ui.button("Delete theme").clicked();
                return;
            }
            ui.label("Delete this theme?");
            if ui.button("Delete").clicked() {
                settings.own_themes.remove(at);
                settings.theme = Chosen::Ready(usize::from(!look(ui).is_dark()));
                (self.deleting, self.typed) = (false, None);
                ui.ctx().request_repaint();
            }
            if ui.button("Keep").clicked() {
                self.deleting = false;
            }
        });
        if self.scroll > 0 {
            self.scroll -= 1;
            ui.scroll_to_cursor(Some(Align::Max));
        }
    }

    /// A field for a colour as it is written in other programs, like #32B9F3.
    fn type_colour(&mut self, ui: &mut Ui, part: usize, colour: &mut [u8; 3]) {
        let typing = self.typed.as_ref().filter(|(of, _)| *of == part).map(|(_, text)| text.clone());
        let was_typing = typing.is_some();
        let mut text = typing.unwrap_or_else(|| theme::to_hex(*colour));
        let field = TextEdit::singleline(&mut text).char_limit(9).font(TextStyle::Monospace).margin(vec2(10.0, 7.0));
        let field = ui.add_sized([94.0, 28.0], field);
        if field.changed() {
            *colour = theme::from_hex(&text).unwrap_or(*colour);
        }
        if field.has_focus() {
            self.typed = Some((part, text));
        } else if was_typing {
            self.typed = None;
        }
    }

    fn folder(&mut self, ui: &mut Ui, settings: &mut Settings) {
        let saving = &mut settings.saving;
        title(ui, "Where files are saved");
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
            let mut dialog = crate::icon::dialog().set_title("Folder for finished files");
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
        ui.add_space(12.0);
        ui.label(RichText::new("A folder of its own for one way of working, instead of the above").weak());
        ui.add_space(2.0);
        for (at, name) in ["Add bleed", "Single logo", "Vector"].into_iter().enumerate() {
            let own = &mut saving.own_folders[at];
            let mut choose = false;
            ui.horizontal(|ui| {
                ui.add_sized([96.0, 24.0], Label::new(name));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    choose = ui.button(if own.is_some() { "Change" } else { "Choose" }).clicked();
                    if own.is_some() && ui.button("As above").on_hover_text("Saves where the others go").clicked() {
                        *own = None;
                    }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        let text = own.as_ref().map_or_else(|| "As above".to_string(), |folder| folder.display().to_string());
                        ui.add(Label::new(RichText::new(text).weak()).truncate());
                    });
                });
            });
            if choose {
                let mut dialog = crate::icon::dialog().set_title(format!("Folder for files from {name}"));
                if let Some(folder) = own.as_ref().or(saving.folder.as_ref()) {
                    dialog = dialog.set_directory(folder);
                }
                if let Some(folder) = dialog.pick_folder() {
                    saving.own_folders[at] = Some(folder);
                }
            }
        }
    }

    fn names(&mut self, ui: &mut Ui, settings: &mut Settings, artwork: &Path) {
        let saving = &mut settings.saving;
        heading(ui, "What is added to the name");
        for (text, ending) in [
            ("Bleed file", &mut saving.bleed_ending),
            ("Mask file", &mut saving.mask_ending),
            ("Original file", &mut saving.original_ending),
            ("All in one file", &mut saving.together_ending),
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
        ui.add_space(10.0);
        heading(ui, "Files from AI clean-up");
        let saving = &mut settings.saving;
        for (made, ending) in crate::settings::Made::ALL.into_iter().zip(saving.made_endings.iter_mut()) {
            row(ui, made.name(), |ui| {
                let label = ui.label(made.name()).id;
                let field = TextEdit::singleline(ending).char_limit(60).hint_text("Nothing");
                if ui.add_sized([236.0, 32.0], field.margin(vec2(10.0, 7.0))).labelled_by(label).changed() {
                    ending.retain(fits_in_name);
                }
            });
        }
        let example = crate::settings::made_name(artwork, crate::settings::Made::CleanedLogo, 1, "png");
        let example = format!("Put beside the file they are made from, such as {}", crate::parts::file_name(&example));
        ui.add(Label::new(RichText::new(example).weak()).wrap());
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
        let about = "After the first three, the mouse wheel moves the slider.";
        ui.add(Label::new(RichText::new(about).weak()).wrap());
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

/// The sizes that a logo starts with.
fn new_logos(ui: &mut Ui, new: &mut NewLogos) {
    title(ui, "Sizes of a new logo");
    ui.add(Label::new(RichText::new("How many sizes a logo has when you add it, and what those are.").weak()).wrap());
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for count in 1..=MOST_SIZES {
            let name = if count == 1 { "1 size".into() } else { format!("{count} sizes") };
            if look::choice(ui, &name, new.count == count).clicked() {
                new.count = count;
            }
        }
    });
    ui.add_space(14.0);
    let count = new.count;
    Grid::new("new sizes").spacing(vec2(18.0, 8.0)).min_row_height(34.0).show(ui, |ui| {
        for name in ["", "Size", "", "Bleed", ""] {
            ui.label(RichText::new(name).weak());
        }
        ui.end_row();
        for (at, size) in new.sizes.iter_mut().enumerate() {
            ui.label(bold(&format!("Size {}", at + 1), 13.5));
            ui.allocate_ui_with_layout(vec2(191.0, 30.0), Layout::left_to_right(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let automatic = if at == 0 { "As large as it is in its file" } else { "Half of the size before it" };
                if look::choice(ui, "Automatic", !size.fixed).on_hover_text(automatic).clicked() {
                    size.fixed = false;
                }
                for (tall, name, about) in [(true, "Tall", "Always this tall"), (false, "Wide", "Always this wide")] {
                    if look::choice(ui, name, size.fixed && size.tall == tall).on_hover_text(about).clicked() {
                        (size.fixed, size.tall) = (true, tall);
                    }
                }
            });
            if size.fixed {
                let field = DragValue::new(&mut size.cm).range(SMALLEST..=LARGEST).speed(0.05).fixed_decimals(1);
                let field = ui.add_sized([92.0, 28.0], field.update_while_editing(false).suffix(" cm"));
                field.widget_info(|| WidgetInfo::labeled(Role::SpinButton, true, format!("Size {} in cm", at + 1)));
            } else {
                ui.label(RichText::new(if at == 0 { "As in its file" } else { "Half as large" }).weak());
            }
            let field = DragValue::new(&mut size.bleed).range(0.0..=WIDEST).speed(0.02).fixed_decimals(1);
            let field = ui.add_sized([80.0, 28.0], field.update_while_editing(false).suffix(" mm"));
            field.widget_info(|| WidgetInfo::labeled(Role::SpinButton, true, format!("Bleed of size {}", at + 1)));
            ui.label(RichText::new(if at < count { "" } else { "When you add it" }).weak());
            ui.end_row();
        }
    });
    ui.add_space(10.0);
    let about = "Logos that are already in the list keep their sizes. A logo can't get larger than fits on a sheet, \
                 so a very large size can come out smaller.";
    ui.add(Label::new(RichText::new(about).weak()).wrap());
}

/// How to line up the mask with the artwork.
fn line_up(ui: &mut Ui, settings: &mut Settings) {
    heading(ui, "Lining up the mask with the artwork");
    let line_up = &mut settings.saving.line_up;
    look::tick(ui, &mut line_up.dots, "Tiny dots in two corners");
    look::tick(ui, &mut line_up.frame, "An empty frame around it, as large as the artwork");
    ui.add_enabled_ui(line_up.dots || line_up.frame, |ui| {
        look::tick(ui, &mut line_up.only_marked, "Only when the artwork has registration marks")
            .on_hover_text("Those that don't get any bleed. Other artwork gets a mask without dots or frame");
    });
    let about = "Only in Add bleed. Both make the mask as large as the artwork, so that they fit when you line up their edges. \
                 The mask itself stays the same. The dots are 0.05 mm and work in any program. The frame adds \
                 nothing that can be seen, but some programs may not count it.";
    ui.add(Label::new(RichText::new(about).weak()).wrap());
}

/// Themes to choose from, with small pictures.
fn theme_cards(ui: &mut Ui, all: &[Chosen], settings: &mut Settings) {
    const ACROSS: usize = 4;
    const GAP: f32 = 12.0;
    let width = ((ui.available_width() - 4.0 - GAP * (ACROSS - 1) as f32) / ACROSS as f32).floor();
    for line in all.chunks(ACROSS) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for &theme in line {
                let looks = theme.looks(&settings.own_themes);
                let looks = if theme == Chosen::Windows { &looks[..] } else { &looks[..1] };
                let name = theme.name(&settings.own_themes);
                let chosen = settings.theme == theme;
                let card = ui.push_id(format!("{theme:?}"), |ui| theme::card(ui, width, &name, looks, chosen));
                if card.inner.clicked() {
                    settings.theme = theme;
                }
            }
        });
        ui.add_space(6.0);
    }
}

fn heading(ui: &mut Ui, text: &str) {
    ui.add_space(14.0);
    line(ui);
    ui.add_space(8.0);
    title(ui, text);
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(bold(text, 14.5));
    ui.add_space(2.0);
}

fn line(ui: &mut Ui) {
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(line, 0.0, look(ui).line);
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
            ctx.run_ui(input, |ui| closed |= page.show(ui, settings, Path::new("cat.pdf"), None)).textures_delta.clear();
            assert!(page.waiting.is_none() && !closed);
            // Let go of everything again.
            let input = RawInput { focused: false, events: vec![Event::WindowFocused(false)], ..Default::default() };
            ctx.run_ui(input, |_| ()).textures_delta.clear();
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
