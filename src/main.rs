#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod bleed;
mod clean;
mod colours;
mod even;
mod font;
mod image;
mod image_file;
mod logos;
mod marks;
mod page;
mod parts;
mod paste;
mod picture;
mod preview;
mod read;
mod settings;
mod sheet;
mod trace;
mod vector;
mod vector_mode;
mod vector_worker;
mod worker;
mod write;

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
    sync::{
        Arc,
        mpsc::{Receiver, Sender},
    },
};

use eframe::egui::{
    self, Button, Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, Frame, RichText, Slider, Stroke,
    StrokeKind, Ui, vec2,
};

use bleed::Fix;
use image_file::{is_image, is_pdf};
use logos::Logos;
use page::Page;
use parts::{
    Canvas, Checkers, Footer, Picked, Progress, Row, Status, View, WHOLE_SHEET, bleed_field, choose_files, hint, list, list_header,
    PASTE_HINT, message, primary, view_buttons,
};
use paste::{Pasted, paste};
use picture::Picture;
use settings::{Behind, SMALLEST_WINDOW, Settings};
use vector_mode::VectorMode;
use worker::{Command, Event, Mask, Original, ToSave};

const DEFAULT_BLEED: f32 = 0.6;
/// How much the bleed of a logo is evened out at first.
const DEFAULT_EVEN: f32 = 0.5;
/// How many pixels at the edge of a logo are cleaned at first, and at most.
const DEFAULT_CLEAN: usize = 2;
const MOST_CLEAN: usize = 5;

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
        .expect("the built-in icon is valid");
    let window = Settings::load().window;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(window.size)
            .with_maximized(window.maximised)
            .with_min_inner_size(SMALLEST_WINDOW)
            .with_icon(icon),
        ..Default::default()
    };
    // Files can also be dropped on the program's icon.
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    eframe::run_native(
        "Bleed Maker",
        options,
        Box::new(|cc| {
            let mut app = App::new(&cc.egui_ctx);
            app.drop_files(files);
            Ok(Box::new(app))
        }),
    )
}

struct Item {
    path: PathBuf,
    status: Status,
    /// Size and time of the file when it was opened, to notice changes.
    stamp: Option<Stamp>,
    before: Option<Picture>,
    logos: Option<Arc<Logos>>,
    /// What to do differently for some logos, in order.
    fixes: Vec<Fix>,
    after: Option<After>,
    mask: Option<Mask>,
    progress: Option<Progress>,
    /// When it was last looked at.
    used: u64,
}

type Stamp = (u64, SystemTime);

/// The artwork with this much bleed, and these fixes.
struct After {
    bleed: f32,
    fixes: Vec<Fix>,
    picture: Picture,
}

impl Item {
    /// Forgets what was opened if the file has changed since.
    fn check_file(&mut self) {
        if self.stamp.is_some() && self.stamp != stamp(&self.path) {
            self.close();
            self.fixes.clear();
        }
    }

    fn close(&mut self) {
        (self.before, self.logos, self.after, self.mask) = (None, None, None, None);
    }

    fn needs_work(&self, bleed: f32) -> bool {
        let ready = self.has_bleed(bleed) && self.after.as_ref().is_some_and(|after| after.fixes == self.fixes);
        !ready && !matches!(self.status, Status::Unreadable(_))
    }

    /// Whether there is something to show, even if a logo is being changed.
    fn has_bleed(&self, bleed: f32) -> bool {
        self.before.is_some() && self.after.as_ref().is_some_and(|after| after.bleed == bleed)
    }

    fn original(&self) -> Option<Original> {
        Some(Original { preview: self.before.as_ref()?.preview(), logos: self.logos.clone()? })
    }

    /// The fix for a logo that looks different from what is on screen.
    fn next_fix(&self, bleed: f32) -> Option<Fix> {
        let after = self.after.as_ref().filter(|after| after.bleed == bleed)?;
        let logos = self.fixes.iter().chain(&after.fixes).map(|fix| fix.logo);
        logos.map(|logo| fix_for(&self.fixes, logo)).find(|fix| *fix != fix_for(&after.fixes, fix.logo))
    }
}

fn fix_for(fixes: &[Fix], logo: usize) -> Fix {
    fixes.iter().find(|fix| fix.logo == logo).copied().unwrap_or(Fix::nothing(logo))
}

fn set_fix(fixes: &mut Vec<Fix>, new: Fix) {
    fixes.retain(|fix| fix.logo != new.logo);
    if new != Fix::nothing(new.logo) {
        fixes.push(new);
        fixes.sort_by_key(|fix| fix.logo);
    }
}

struct App {
    commands: Sender<Command>,
    events: Receiver<Event>,
    items: Vec<Item>,
    selected: Option<PathBuf>,
    /// The logo that was clicked in the selected file.
    logo: Option<usize>,
    bleed: f32,
    /// The bleed to show. Follows `bleed` once it isn't being dragged.
    wanted: f32,
    /// The file being opened right now.
    opening: Option<PathBuf>,
    /// How many files fit in memory.
    room: usize,
    shown: Shown,
    settings: Settings,
    /// The settings page, while it is open.
    page: Option<Page>,
    /// Asking whether to empty the list.
    clearing: bool,
    /// Why the settings couldn't be saved.
    problem: Option<String>,
    saving: bool,
    view: View,
    clock: u64,
    checkers: Checkers,
    mode: Mode,
    /// Images that were pasted, to clean up afterwards.
    pasted: Vec<PathBuf>,
    /// Whether the keys for pasting were already down.
    pasting: bool,
    /// Something to say for a moment.
    message: Option<(String, Instant)>,
    vectors: VectorMode,
}

#[derive(Clone, Copy, PartialEq)]
enum Shown {
    Bleed,
    Original,
    Mask,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Bleed,
    Vector,
}

impl App {
    fn new(ctx: &egui::Context) -> Self {
        set_style(ctx);
        let wake = ctx.clone();
        let (commands, events) = worker::start(move || wake.request_repaint());
        Self {
            commands,
            events,
            items: Vec::new(),
            selected: None,
            logo: None,
            bleed: DEFAULT_BLEED,
            wanted: DEFAULT_BLEED,
            opening: None,
            room: files_that_fit(),
            shown: Shown::Bleed,
            settings: Settings::load(),
            page: None,
            clearing: false,
            problem: None,
            saving: false,
            view: WHOLE_SHEET,
            clock: 0,
            checkers: Checkers::default(),
            mode: Mode::Bleed,
            pasted: Vec::new(),
            pasting: false,
            message: None,
            vectors: VectorMode::new(ctx, DEFAULT_BLEED, files_that_fit() * 3),
        }
    }

    /// Adds files to the list on screen.
    fn drop_files(&mut self, files: Vec<PathBuf>) {
        match self.mode {
            Mode::Bleed => self.add(files),
            Mode::Vector => self.vectors.add(files),
        }
    }

    /// Adds what is on the clipboard and shows it.
    fn paste(&mut self) {
        let files = match paste() {
            Ok(Pasted::Files(files)) => files,
            Ok(Pasted::Image(file)) => {
                self.pasted.push(file.clone());
                vec![file]
            }
            Err(why) => {
                self.message = Some((why, Instant::now()));
                return;
            }
        };
        let first = files[0].clone();
        self.drop_files(files);
        match self.mode {
            Mode::Vector => self.vectors.show(&first),
            Mode::Bleed => {
                if self.items.iter().any(|i| i.path == first && !matches!(i.status, Status::Unreadable(_))) {
                    self.select(first);
                }
            }
        }
    }

    /// Pastes when the keys go down, unless something is being typed.
    fn watch_paste_keys(&mut self, ui: &Ui) {
        let down = ui.input(|i| i.focused) && paste::keys_are_down();
        if down && !self.pasting && self.page.is_none() && !ui.ctx().text_edit_focused() {
            self.paste();
        }
        self.pasting = down;
    }

    fn show_message(&mut self, ui: &Ui) {
        const TIME: Duration = Duration::from_secs(4);
        if let Some((text, since)) = &self.message {
            match TIME.checked_sub(since.elapsed()) {
                Some(left) => {
                    message(ui, text);
                    ui.ctx().request_repaint_after(left);
                }
                None => self.message = None,
            }
        }
    }

    fn add(&mut self, files: Vec<PathBuf>) {
        self.clearing = false;
        for path in files {
            let status = match is_image(&path) || is_pdf(&path) {
                true => Status::Waiting,
                false => Status::Unreadable("This kind of file can't be used".into()),
            };
            if let Some(item) = self.items.iter_mut().find(|item| item.path == path) {
                item.check_file();
                item.status = status;
                continue;
            }
            self.items.push(Item { path, status, stamp: None, before: None, logos: None, fixes: Vec::new(), after: None, mask: None, progress: None, used: 0 });
        }
        if self.selected.is_none()
            && let Some(first) = self.items.iter().find(|i| !matches!(i.status, Status::Unreadable(_)))
        {
            self.select(first.path.clone());
        }
    }

    fn choose(&mut self) {
        if let Some(files) = choose_files("Choose artwork") {
            self.add(files);
        }
    }

    fn select(&mut self, path: PathBuf) {
        if self.selected.as_ref() == Some(&path) {
            return;
        }
        self.clock += 1;
        for item in &mut self.items {
            if item.path == path {
                item.used = self.clock;
                item.check_file();
            } else {
                // Only the file on screen needs the graphics card.
                item.before.iter_mut().for_each(Picture::leave_screen);
                item.after.iter_mut().for_each(|after| after.picture.leave_screen());
            }
        }
        self.selected = Some(path);
        self.logo = None;
        self.view = WHOLE_SHEET;
    }

    fn current(&self) -> Option<&Item> {
        self.items.iter().find(|item| Some(&item.path) == self.selected.as_ref())
    }

    /// Opens the file on screen first, then the others, so that they are ready
    /// when they are clicked.
    fn open_next(&mut self) {
        if self.opening.is_some() || self.saving {
            return;
        }
        let wanted = self.wanted;
        let mut open = self.items.iter().filter(|i| i.before.is_some()).count();
        let on_screen =
            self.items.iter().position(|i| Some(&i.path) == self.selected.as_ref() && i.needs_work(wanted));
        let next = on_screen.or_else(|| {
            self.items.iter().position(|i| i.needs_work(wanted) && (i.before.is_some() || open < self.room))
        });
        let Some(next) = next else { return };
        while self.items[next].before.is_none() && open >= self.room {
            // Make room by closing the one that was looked at longest ago.
            let oldest = self.items.iter_mut().filter(|i| i.before.is_some()).min_by_key(|i| i.used);
            if let Some(item) = oldest {
                item.close();
            }
            open -= 1;
        }
        let item = &mut self.items[next];
        if item.before.is_none() {
            item.stamp = stamp(&item.path);
        }
        self.opening = Some(item.path.clone());
        if let Some(fix) = item.next_fix(wanted)
            && let Some(before) = item.original()
        {
            let file = item.path.clone();
            let _ = self.commands.send(Command::Change { file, bleed: wanted, before, fix });
            return;
        }
        item.progress = match item.before {
            None => Progress::new("Opening…", 0.0, 0.65, 2.5),
            Some(_) => Progress::new("Adding bleed…", 0.0, 1.0, 0.7),
        };
        let _ = self.commands.send(Command::Prepare {
            file: item.path.clone(),
            bleed: wanted,
            fixes: item.fixes.clone(),
            before: item.original(),
            mask: item.mask.clone(),
        });
    }

    fn set_status(&mut self, path: &Path, status: Status) {
        if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
            item.progress = match status {
                Status::Saving if item.before.is_none() => Progress::new("Saving…", 0.0, 1.0, 4.0),
                Status::Saving => Progress::new("Saving…", 0.0, 1.0, 1.0),
                _ => None,
            };
            item.status = status;
        }
    }

    fn take_news(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Before(path, original) => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == path)
                        && item.before.is_none()
                    {
                        item.before = Some(Picture::new(original.preview));
                        item.logos = Some(original.logos);
                        item.progress = Progress::new("Tracing…", 0.65, 0.8, 0.5);
                    }
                }
                Event::After(path, bleed, fixes, preview) => {
                    self.opening = None;
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                        item.after = Some(After { bleed, fixes, picture: Picture::new(preview) });
                        item.progress = None;
                    }
                }
                Event::Changed { file, bleed, fix, patch } => {
                    self.opening = None;
                    if let Some(after) =
                        self.items.iter_mut().find(|i| i.path == file).and_then(|item| item.after.as_mut())
                        && after.bleed == bleed
                    {
                        after.picture.change(&patch);
                        set_fix(&mut after.fixes, fix);
                    }
                }
                Event::Mask(path, mask) => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.path == path) {
                        item.mask = Some(mask);
                        item.progress = Progress::new("Adding bleed…", 0.8, 1.0, 0.7);
                    }
                }
                Event::Unreadable(path, why) => {
                    self.opening = None;
                    self.set_status(&path, Status::Unreadable(why));
                }
                Event::Saving(path) => self.set_status(&path, Status::Saving),
                Event::Saved(path, to) => self.set_status(&path, Status::Saved(to)),
                Event::NotSaved(path, why) => self.set_status(&path, Status::NotSaved(why)),
                Event::SavingDone => self.saving = false,
            }
        }
    }

    fn save(&mut self) {
        let bleed = self.wanted;
        let mut files = Vec::new();
        for item in self.items.iter_mut().filter(|item| item.status.can_save()) {
            item.check_file();
            files.push(ToSave {
                file: item.path.clone(),
                fixes: item.fixes.clone(),
                before: item.original(),
                after: item.after.as_ref().filter(|_| !item.needs_work(bleed)).map(|after| after.picture.preview()),
                mask: item.mask.clone(),
            });
        }
        self.saving = true;
        let _ = self.commands.send(Command::Save { files, bleed, saving: self.settings.saving.clone() });
    }

    fn keep_settings(&mut self) {
        self.problem = self.settings.save().err().map(|e| format!("Couldn't save your settings: {e}"));
    }

    fn watch_window(&mut self, ui: &Ui) {
        let window = &mut self.settings.window;
        ui.input(|i| {
            let now = i.viewport();
            if now.minimized == Some(true) {
                return;
            }
            window.maximised = now.maximized == Some(true);
            if let Some(inner) = now.inner_rect.filter(|_| !window.maximised) {
                window.size = inner.size().max(SMALLEST_WINDOW.into()).into();
            }
        });
    }

    fn open_settings(&mut self) {
        self.page = Some(Page::new(self.settings.clone()));
    }

    fn settings_page(&mut self, ui: &mut Ui) {
        let Some(mut page) = self.page.take() else { return };
        let before = self.settings.clone();
        let example = Path::new(r"C:\Artwork\Cat - original.pdf");
        let on_screen = match self.mode {
            Mode::Bleed => self.current().map(|item| item.path.as_path()),
            Mode::Vector => self.vectors.selected(),
        };
        let artwork = on_screen.unwrap_or(example).to_owned();
        let close = page.show(ui, &mut self.settings, &artwork, self.problem.as_deref());
        if self.settings != before {
            self.keep_settings();
        }
        if !close {
            self.page = Some(page);
        } else if page.before.saving != self.settings.saving {
            self.save_again();
            self.vectors.save_again();
        }
    }

    /// Puts files that were already saved back in line.
    fn save_again(&mut self) {
        self.items.iter_mut().for_each(|item| item.status.save_again());
    }

    /// Empties the list. The files themselves stay where they are.
    fn clear(&mut self) {
        self.items.clear();
        (self.selected, self.logo, self.clearing, self.view) = (None, None, false, WHOLE_SHEET);
    }

    // --------------------------------------------------------------- screens

    fn welcome(&mut self, ui: &mut Ui) {
        let (title, about) = match self.mode {
            Mode::Bleed => ("Drop your artwork here", "PDFs or images, before any bleed is added."),
            Mode::Vector => ("Drop your images here", "PNG, JPG and other images, or PDFs, to turn into shapes."),
        };
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.26);
            ui.allocate_ui(vec2(300.0, 36.0), |ui| self.mode_switch(ui));
            ui.add_space(30.0);
            ui.label(RichText::new(title).size(22.0).strong());
            ui.add_space(4.0);
            ui.label(about);
            ui.add_space(18.0);
            if ui.add_sized([180.0, 42.0], primary(ui, "Choose files")).clicked() {
                match self.mode {
                    Mode::Bleed => self.choose(),
                    Mode::Vector => self.vectors.choose(),
                }
            }
            ui.add_space(2.0);
            if ui.add_sized([180.0, 36.0], Button::new("Paste")).on_hover_text(PASTE_HINT).clicked() {
                self.paste();
            }
            ui.add_space(6.0);
            if ui.add(Button::new("Settings").frame(false)).clicked() {
                self.open_settings();
            }
        });
    }

    fn mode_switch(&mut self, ui: &mut Ui) {
        ui.columns(2, |sides| {
            for (side, mode, name) in
                [(0, Mode::Bleed, "Add bleed"), (1, Mode::Vector, "Image to vector")]
            {
                let ui = &mut sides[side];
                let button = Button::selectable(self.mode == mode, name).min_size(vec2(ui.available_width(), 34.0));
                if ui.add(button.frame_when_inactive(true)).clicked() {
                    self.mode = mode;
                }
            }
        });
        ui.add_space(8.0);
    }

    fn side(&mut self, ui: &mut Ui) {
        let field = bleed_field(ui, &mut self.bleed, !self.saving);
        if (self.bleed - self.wanted).abs() > 0.04 && !field.dragged() {
            // Files already saved were made with the old width.
            self.wanted = self.bleed;
            if self.settings.saving.bleed.bleed {
                self.save_again();
            }
        }
        ui.add_space(10.0);
        if list_header(ui, self.items.len(), &mut self.clearing, self.saving) {
            self.clear();
        }
        ui.add_space(4.0);

        let saved = self.items.iter().rev().find_map(|i| match &i.status {
            Status::Saved(made) => made.first().cloned(),
            _ => None,
        });
        let footer = Footer {
            saving: self.saving,
            waiting: self.items.iter().filter(|item| item.status.can_save()).count(),
            output: &mut self.settings.saving.bleed,
            as_image: None,
            saved: saved.as_deref(),
        };
        let room = (ui.available_height() - footer.height()).max(60.0);
        let rows = self.items.iter().map(|item| Row {
            path: &item.path,
            status: &item.status,
            progress: item.progress.as_ref(),
            chosen: self.selected.as_ref() == Some(&item.path),
            ready: item.has_bleed(self.wanted) || matches!(item.status, Status::Unreadable(_)),
        });
        let picked = list(ui, room, rows);
        let pressed = footer.show(ui);
        match picked {
            Some(Picked::Select(path)) => self.select(path),
            Some(Picked::Remove(path)) if !self.saving => {
                self.items.retain(|item| item.path != path);
                if self.selected.as_ref() == Some(&path) {
                    (self.selected, self.logo) = (None, None);
                    self.add(Vec::new());
                }
            }
            _ => {}
        }
        if pressed.changed {
            self.keep_settings();
        }
        if pressed.again {
            self.save_again();
        }
        if pressed.settings {
            self.open_settings();
        }
        if pressed.add {
            self.choose();
        }
        if pressed.paste {
            self.paste();
        }
        if pressed.save {
            self.save();
        }
    }

    fn preview(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.shown, Shown::Bleed, "With bleed");
            ui.selectable_value(&mut self.shown, Shown::Mask, "Mask path")
                .on_hover_text(hint(self.settings.path));
            ui.selectable_value(&mut self.shown, Shown::Original, "Original")
                .on_hover_text(hint(self.settings.original));
            let item = self.current();
            if item.is_some_and(|item| !item.has_bleed(self.wanted) && !matches!(item.status, Status::Unreadable(_))) {
                ui.add_space(8.0);
                ui.spinner();
                let text = match item {
                    Some(Item { before: Some(_), mask: None, .. }) => "Tracing…",
                    Some(Item { before: Some(_), .. }) => "Adding bleed…",
                    _ => "Opening…",
                };
                ui.label(RichText::new(text).weak());
            }
            let size = item.and_then(|item| item.before.as_ref()).map(Picture::size);
            if self.shown == Shown::Bleed
                && self.logo.is_none()
                && item.is_some_and(|item| item.has_bleed(self.wanted))
            {
                ui.add_space(8.0);
                ui.label(RichText::new("Click a logo to clean its edge or smooth its bleed").weak());
            }
            view_buttons(ui, &mut self.view, size);
        });
        ui.add_space(8.0);

        let canvas = Canvas::new(ui);
        let shown_now = match () {
            () if canvas.held(ui, self.settings.original) => Shown::Original,
            () if canvas.held(ui, self.settings.path) => Shown::Mask,
            () => self.shown,
        };
        let behind = self.settings.behind_path;
        let with_bleed = shown_now == Shown::Bleed || shown_now == Shown::Mask && behind == Behind::Bleed;
        let Some(item) = self.items.iter_mut().find(|i| Some(&i.path) == self.selected.as_ref()) else {
            return canvas.say(ui, "Drop or paste files here");
        };
        let shown = match &mut item.after {
            Some(after) if with_bleed => &mut after.picture,
            _ => match &mut item.before {
                Some(before) => before,
                None => return,
            },
        };
        let sheet = shown.size();
        let spot = canvas.look(ui, &mut self.view, sheet, 16.0);
        let painter = canvas.painter(ui, &mut self.checkers, sheet, spot);
        let path_only = shown_now == Shown::Mask && item.mask.is_some() && behind == Behind::Nothing;
        if !path_only {
            shown.draw(&painter, spot.centre, spot.middle, spot.zoom);
        }
        if shown_now == Shown::Mask
            && let Some(mask) = &item.mask
        {
            picture::draw_path(&painter, mask, spot.centre, spot.middle, spot.zoom);
        }
        if shown_now != Shown::Bleed || item.after.is_none() || self.saving {
            return canvas.show_cursor(CursorIcon::Grab);
        }
        let Some(logos) = item.logos.clone() else { return canvas.show_cursor(CursorIcon::Grab) };

        // Click a logo to change its bleed, or beside them all to stop.
        let scale = ui.ctx().pixels_per_point();
        let logo_at = |pointer| {
            let place = spot.on_sheet(pointer, scale);
            logos.near(place.x, place.y)
        };
        let over = canvas.response.hover_pos().filter(|_| !canvas.response.dragged()).and_then(logo_at);
        if canvas.response.clicked()
            && let Some(pointer) = canvas.response.interact_pointer_pos()
        {
            self.logo = logo_at(pointer);
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.logo = None;
        }
        let around = |logo: usize| {
            let [left, top, right, bottom] = logos.area(logo).map(|v| v as f32);
            let room = self.wanted / 25.4 * sheet::DPI as f32;
            let corners = [vec2(left - room, top - room), vec2(right + room, bottom + room)];
            egui::Rect::from_points(&corners.map(|corner| spot.in_window(corner, scale))).expand(5.0)
        };
        let line = |logo: usize, width: f32, colour: Color32| {
            painter.rect_stroke(around(logo), 6.0, Stroke::new(width, colour), StrokeKind::Outside);
        };
        if let Some(logo) = over.filter(|_| over != self.logo) {
            line(logo, 1.5, Color32::from_white_alpha(150));
        }
        if let Some(logo) = self.logo {
            line(logo, 2.0, Color32::from_rgb(70, 150, 255));
            let before = fix_for(&item.fixes, logo);
            let after = canvas.bar(ui, |ui| fix_controls(ui, before));
            if after != before {
                set_fix(&mut item.fixes, after);
                if self.settings.saving.bleed.bleed {
                    item.status.save_again();
                }
                ui.ctx().request_repaint();
            }
        }
        canvas.show_cursor(if over.is_some() { CursorIcon::PointingHand } else { CursorIcon::Grab });
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Only the window, in case another copy of the app changed the rest.
        let _ = Settings { window: self.settings.window, ..Settings::load() }.save();
        for file in &self.pasted {
            let _ = std::fs::remove_file(file);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.watch_window(ui);
        self.take_news();
        self.open_next();
        self.vectors.work();
        let dropped: Vec<PathBuf> =
            ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.drop_files(dropped);
        }

        self.watch_paste_keys(ui);
        self.show_message(ui);

        let background = Frame::new().fill(ui.visuals().panel_fill);
        let empty = self.items.is_empty() && self.vectors.is_empty();
        if self.page.is_some() || empty {
            let frame = background.inner_margin(24);
            egui::CentralPanel::default().frame(frame).show(ui, |ui| match self.page {
                Some(_) => self.settings_page(ui),
                None => self.welcome(ui),
            });
            return;
        }
        let panel = background.inner_margin(18);
        egui::Panel::left("files").resizable(false).exact_size(324.0).frame(panel).show(ui, |ui| {
            self.mode_switch(ui);
            match self.mode {
                Mode::Bleed => self.side(ui),
                Mode::Vector => {
                    let wishes = self.vectors.side(ui, &mut self.settings);
                    if wishes.keep_settings {
                        self.keep_settings();
                    }
                    if wishes.settings {
                        self.open_settings();
                    }
                    if wishes.paste {
                        self.paste();
                    }
                }
            }
        });
        if self.mode == Mode::Vector {
            egui::Panel::right("controls")
                .resizable(false)
                .exact_size(290.0)
                .frame(panel)
                .show(ui, |ui| self.vectors.controls(ui));
        }
        egui::CentralPanel::default().frame(panel).show(ui, |ui| match self.mode {
            Mode::Bleed => self.preview(ui),
            Mode::Vector => self.vectors.preview(ui, &self.settings, &mut self.checkers),
        });
    }
}

// ---------------------------------------------------------------------- parts

/// What can be done for one logo: a tick for each, and a slider for how much.
fn fix_controls(ui: &mut Ui, before: Fix) -> Fix {
    let mut fix = before;
    egui::Grid::new("fix").num_columns(3).min_row_height(30.0).spacing(vec2(16.0, 2.0)).show(ui, |ui| {
        ui.spacing_mut().slider_width = 200.0;

        let mut on = fix.clean > 0;
        let tick = ui.checkbox(&mut on, "Clean edge");
        if tick.on_hover_text("Gives odd pixels on the edge the colour of the edge around them").changed() {
            fix.clean = if on { DEFAULT_CLEAN } else { 0 };
        }
        let mut depth = if on { fix.clean } else { DEFAULT_CLEAN };
        let slider = Slider::new(&mut depth, 1..=MOST_CLEAN).show_value(false);
        let slider = ui.add_enabled(on, slider).on_hover_text("How far in from the edge to clean");
        slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, on, "How far to clean"));
        if on {
            fix.clean = depth;
        }
        ui.add_enabled(on, egui::Label::new(format!("{depth} pixel{}", if depth == 1 { "" } else { "s" })));
        ui.end_row();

        let mut on = fix.even.is_some();
        let tick = ui.checkbox(&mut on, "Smooth bleed");
        if tick.on_hover_text("Takes the streaks out of the bleed").changed() {
            fix.even = on.then_some(DEFAULT_EVEN);
        }
        let mut amount = fix.even.unwrap_or(DEFAULT_EVEN);
        let slider = Slider::new(&mut amount, 0.0..=1.0).show_value(false);
        let slider = ui.add_enabled(on, slider).on_hover_text("Left follows the edge, right is one colour");
        slider.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, on, "Smoothness"));
        if on {
            fix.even = Some(amount);
        }
        // Wide enough for the longest, so that the bar keeps its size.
        ui.add_enabled_ui(on, |ui| {
            ui.set_min_width(68.0);
            ui.label(if amount > 0.995 { "One colour".into() } else { format!("{:.0} %", amount * 100.0) });
        });
        ui.end_row();
    });
    fix
}

fn stamp(file: &Path) -> Option<Stamp> {
    let info = std::fs::metadata(file).ok()?;
    Some((info.len(), info.modified().ok()?))
}

/// An open 70 x 50 cm sheet takes about 650 MB, with and without bleed together.
/// Use at most a quarter of the computer's memory for them.
fn files_that_fit() -> usize {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut memory = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the struct is valid and says how big it is.
    unsafe { GlobalMemoryStatusEx(&mut memory) };
    (memory.ullTotalPhys / 4 / 650_000_000).max(2) as usize
}

fn set_style(ctx: &egui::Context) {
    // Segoe UI comes with Windows. The built-in font stays as the fallback.
    let mut fonts = FontDefinitions::default();
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    if let Ok(bytes) = std::fs::read(Path::new(&windows).join(r"Fonts\segoeui.ttf")) {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    ctx.set_fonts(fonts);

    ctx.all_styles_mut(|style| {
        use egui::TextStyle::{Body, Button, Small};
        for (kind, size) in [(Body, 14.5), (Button, 14.5), (Small, 12.0)] {
            style.text_styles.insert(kind, FontId::proportional(size));
        }
        style.spacing.button_padding = vec2(14.0, 7.0);
        style.spacing.item_spacing = vec2(8.0, 6.0);
        let visuals = &mut style.visuals;
        let widgets = &mut visuals.widgets;
        for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            state.corner_radius = CornerRadius::same(6);
        }
        let (panel, ink, soft, line, row) = if visuals.dark_mode {
            (28, 240, 168, 58, 46)
        } else {
            (250, 20, 96, 214, 232)
        };
        visuals.panel_fill = Color32::from_gray(panel);
        visuals.faint_bg_color = Color32::from_gray(row);
        visuals.weak_text_color = Some(Color32::from_gray(soft));
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_gray(ink));
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_gray(line));
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, Color32::from_gray(ink));
        visuals.selection.bg_fill = Color32::from_gray(if visuals.dark_mode { 84 } else { 208 });
        visuals.selection.stroke = Stroke::new(1.0, Color32::from_gray(ink));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{preview::Preview, settings::Hold};
    use egui::{Event as Input, PointerButton, Pos2, Rect, Vec2};

    /// Runs one frame of the preview with these mouse events.
    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<Input>) {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)));
        let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
        let _ = ctx.run_ui(input, |ui| app.preview(ui));
    }

    fn button(pos: Pos2, button: PointerButton, pressed: bool) -> Input {
        Input::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE }
    }

    fn times_drawn(app: &App) -> (u64, u64) {
        let item = app.current().unwrap();
        (item.before.as_ref().unwrap().times_drawn(), item.after.as_ref().unwrap().picture.times_drawn())
    }

    fn open_app(ctx: &egui::Context) -> App {
        let mut app = App::new(ctx);
        app.settings = Settings::default();
        let picture = || Picture::new(Arc::new(Preview::new(sheet::Sheet::new(3000, 2000))));
        app.items.push(Item {
            path: "a.pdf".into(),
            status: Status::Waiting,
            stamp: None,
            before: Some(picture()),
            logos: None,
            fixes: Vec::new(),
            after: Some(After { bleed: DEFAULT_BLEED, fixes: Vec::new(), picture: picture() }),
            mask: None,
            progress: None,
            used: 0,
        });
        app.selected = Some("a.pdf".into());
        app
    }

    #[test]
    fn the_mouse_works_on_the_preview() {
        let ctx = egui::Context::default();
        let mut app = open_app(&ctx);
        app.view = View { middle: vec2(1500.0, 1000.0), zoom: Some(1.0) };
        let (here, there) = (Pos2::new(400.0, 300.0), Pos2::new(340.0, 280.0));

        frame(&ctx, &mut app, vec![Input::PointerMoved(here)]);
        frame(&ctx, &mut app, vec![]);
        assert_eq!(times_drawn(&app), (0, 2));

        // The original shows for as long as the right button is held.
        frame(&ctx, &mut app, vec![button(here, PointerButton::Secondary, true)]);
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        assert_eq!(times_drawn(&app), (3, 2));
        frame(&ctx, &mut app, vec![button(here, PointerButton::Secondary, false)]);
        assert_eq!(times_drawn(&app), (3, 3));

        // Dragging moves the sheet along with the mouse.
        frame(&ctx, &mut app, vec![button(here, PointerButton::Primary, true)]);
        frame(&ctx, &mut app, vec![Input::PointerMoved(there)]);
        assert_eq!(app.view.middle, vec2(1560.0, 1020.0));
        assert_eq!(times_drawn(&app), (3, 5));
    }

    #[test]
    fn the_bleed_of_a_clicked_logo_can_be_smoothed() {
        let ctx = egui::Context::default();
        let mut app = open_app(&ctx);
        let mut art = sheet::Sheet::new(3000, 2000);
        for (i, pixel) in art.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 3000, i / 3000);
            if (1400..1600).contains(&x) && (900..1100).contains(&y) {
                *pixel = [0, if x / 9 % 3 == 0 { 250 } else { 60 }, 0, 0, 255];
            }
        }
        let logos = Arc::new(Logos::find(&art));
        app.items[0].logos = Some(logos.clone());
        app.items[0].before = Some(Picture::new(Arc::new(Preview::new(art.clone()))));
        bleed::add_bleed(&mut art, DEFAULT_BLEED / 25.4 * 300.0, &logos, &[]);
        app.items[0].after.as_mut().unwrap().picture = Picture::new(Arc::new(Preview::new(art)));
        app.view = View { middle: vec2(1500.0, 1000.0), zoom: Some(1.0) };
        let click = |app: &mut App, at: Pos2| {
            frame(&ctx, app, vec![Input::PointerMoved(at)]);
            frame(&ctx, app, vec![button(at, PointerButton::Primary, true)]);
            frame(&ctx, app, vec![button(at, PointerButton::Primary, false)]);
        };
        click(&mut app, Pos2::new(400.0, 320.0));
        assert_eq!(app.logo, Some(0));
        assert!(!app.items[0].needs_work(DEFAULT_BLEED));

        // The change is made next to the window, and nothing else is.
        let bleed_row = |app: &App| {
            let preview = app.items[0].after.as_ref().unwrap().picture.preview();
            preview.sheet().pixels[896 * 3000 + 1400..][..200].to_vec()
        };
        let before = bleed_row(&app);
        let settle = |app: &mut App| {
            let start = Instant::now();
            while app.items[0].needs_work(DEFAULT_BLEED) {
                app.open_next();
                app.take_news();
                assert!(start.elapsed().as_secs() < 20);
            }
        };
        app.items[0].status = Status::Saved(Vec::new());
        app.items[0].fixes = vec![Fix { logo: 0, clean: 0, even: Some(0.5) }];
        settle(&mut app);
        let smooth = bleed_row(&app);
        let most = |row: &[sheet::Pixel]| row.windows(2).map(|p| p[0][1].abs_diff(p[1][1])).max().unwrap();
        assert!(most(&smooth) <= 5 && most(&before) > 100, "{} {}", most(&smooth), most(&before));
        app.items[0].fixes.clear();
        settle(&mut app);
        assert!(bleed_row(&app) == before);

        // Beside it, or with Escape, it is let go again.
        click(&mut app, Pos2::new(60.0, 560.0));
        assert_eq!(app.logo, None);
        click(&mut app, Pos2::new(400.0, 320.0));
        assert_eq!(app.logo, Some(0));
        let key = egui::Key::Escape;
        let modifiers = egui::Modifiers::NONE;
        frame(&ctx, &mut app, vec![Input::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        assert_eq!(app.logo, None);
    }

    #[test]
    fn the_chosen_keys_show_the_original_and_the_path() {
        let ctx = egui::Context::default();
        let mut app = open_app(&ctx);
        app.settings.original = Hold::Key(egui::Key::Q);
        app.settings.path = Hold::Mouse(PointerButton::Middle);
        let here = Pos2::new(400.0, 300.0);
        let key = |pressed| Input::Key {
            key: egui::Key::Q,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&ctx, &mut app, vec![Input::PointerMoved(here)]);
        frame(&ctx, &mut app, vec![]);
        assert_eq!(times_drawn(&app), (0, 2));
        frame(&ctx, &mut app, vec![key(true)]);
        assert_eq!(times_drawn(&app), (1, 2));
        frame(&ctx, &mut app, vec![key(false)]);
        assert_eq!(times_drawn(&app), (1, 3));
        // The path is drawn on the artwork with bleed, or on the original.
        app.items[0].mask = Some(Arc::new(Vec::new()));
        frame(&ctx, &mut app, vec![button(here, PointerButton::Middle, true)]);
        assert_eq!(times_drawn(&app), (1, 4));
        app.settings.behind_path = Behind::Original;
        frame(&ctx, &mut app, vec![]);
        assert_eq!(times_drawn(&app), (2, 4));
        frame(&ctx, &mut app, vec![button(here, PointerButton::Middle, false)]);
        // Or on its own, if that is chosen.
        app.settings.behind_path = Behind::Nothing;
        frame(&ctx, &mut app, vec![button(here, PointerButton::Middle, true)]);
        assert_eq!(times_drawn(&app), (2, 5));
        frame(&ctx, &mut app, vec![button(here, PointerButton::Middle, false)]);
        // The old button does nothing any more.
        frame(&ctx, &mut app, vec![button(here, PointerButton::Secondary, true)]);
        assert_eq!(times_drawn(&app), (2, 7));
    }

    #[test]
    fn the_sheet_can_leave_the_edges_but_not_the_view() {
        let ctx = egui::Context::default();
        let mut app = open_app(&ctx);
        let here = Pos2::new(400.0, 300.0);
        let drag = |app: &mut App, by: Vec2| {
            frame(&ctx, app, vec![Input::PointerMoved(here)]);
            frame(&ctx, app, vec![button(here, PointerButton::Primary, true)]);
            frame(&ctx, app, vec![Input::PointerMoved(here + by)]);
            frame(&ctx, app, vec![button(here + by, PointerButton::Primary, false)]);
            app.view
        };
        // From the whole sheet, straight past its left edge.
        app.view = WHOLE_SHEET;
        assert!(drag(&mut app, vec2(300.0, 0.0)).middle.x < 600.0);
        // At full size, as far as it goes: the sheet's last 60 points remain.
        app.view = View { middle: vec2(100.0, 100.0), zoom: Some(1.0) };
        let view = drag(&mut app, vec2(5000.0, 5000.0));
        assert!((-345.0..-325.0).contains(&view.middle.x), "{view:?}");
        app.view = View { middle: vec2(2900.0, 1900.0), zoom: Some(1.0) };
        let view = drag(&mut app, vec2(-5000.0, -5000.0));
        assert!((3325.0..3345.0).contains(&view.middle.x), "{view:?}");

        // Scrolling makes it smaller than the window, down to a limit.
        app.view = WHOLE_SHEET;
        frame(&ctx, &mut app, vec![Input::PointerMoved(here)]);
        for _ in 0..60 {
            let delta = vec2(0.0, -200.0);
            let (unit, modifiers) = (egui::MouseWheelUnit::Point, egui::Modifiers::NONE);
            let (phase, source) = (egui::TouchPhase::Move, egui::MouseWheelSource::Wheel);
            frame(&ctx, &mut app, vec![Input::MouseWheel { unit, delta, modifiers, phase, source }]);
        }
        let zoom = app.view.zoom.unwrap();
        assert!((0.04..0.06).contains(&zoom), "{zoom}");
    }
}
